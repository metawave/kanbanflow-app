use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

mod notification;
mod updater;
mod window_title;

use serde::{Deserialize, Serialize};
use tauri::menu::{Menu, MenuBuilder, MenuEvent, MenuItemBuilder, SubmenuBuilder};
use tauri::webview::{DownloadEvent, NewWindowResponse, PageLoadEvent};
use tauri::{AppHandle, Manager, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder, Wry};
use tauri_plugin_opener::OpenerExt;
use tauri_plugin_window_state::StateFlags;

use notification::NOTIFICATION_SCRIPT;
use updater::{Trigger, UpdateCheckState};
use window_title::WindowTitle;

pub(crate) const MAIN_WINDOW: &str = "main";
const START_URL: &str = "https://kanbanflow.com";
const APP_HOST: &str = "kanbanflow.com";
const PROJECT_URL: &str = "https://github.com/metawave/kanbanflow-app";

/// Zoom steps (same as common browsers)
const ZOOM_LEVELS: [f64; 15] = [
    0.25, 0.33, 0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0,
];
const DEFAULT_ZOOM_INDEX: usize = 7;

/// Runs in the main frame only. Links that leave both the current host and
/// `kanbanflow.com` / `*.kanbanflow.com` are routed through `window.open`,
/// which ends up in the new-window handler and is opened in the system
/// browser. Same-host links stay in the webview so server-side redirects
/// (e.g. SSO logins) keep working.
const EXTERNAL_LINK_SCRIPT: &str = r#"
document.addEventListener('click', (event) => {
  const link = event.target instanceof Element ? event.target.closest('a[href]') : null;
  if (!link) return;
  const url = new URL(link.href, location.href);
  const isWeb = url.protocol === 'http:' || url.protocol === 'https:';
  const isAppHost = url.hostname === 'APP_HOST' || url.hostname.endsWith('.APP_HOST');
  const isSameHost = url.host === location.host;
  const isExternal = isWeb ? !isAppHost && !isSameHost : url.protocol === 'mailto:' || url.protocol === 'tel:';
  if (!isExternal) return;
  event.preventDefault();
  window.open(url.href, '_blank');
}, true);
"#;

/// Runs in the main frame only. Menu accelerators are bound to physical keys,
/// but `+` sits on a different key per layout (US: Shift+=, German: its own
/// key, Swiss: Shift+1), so Cmd/Ctrl + `+` is forwarded to the zoom from here.
/// Handling it in the page also prevents the menu from zooming a second time.
const ZOOM_IN_PLUS_SCRIPT: &str = r#"
window.addEventListener('keydown', (event) => {
  if (!event.CMD_OR_CTRL_KEY || event.altKey || event.key !== '+') return;
  event.preventDefault();
  window.__TAURI_INTERNALS__.invoke('zoom_in');
}, true);
"#;

#[cfg(target_os = "macos")]
const CMD_OR_CTRL_KEY: &str = "metaKey";
#[cfg(not(target_os = "macos"))]
const CMD_OR_CTRL_KEY: &str = "ctrlKey";

/// Settings that are not covered by the window-state plugin.
#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    zoom: f64,
    /// Last KanbanFlow page that finished loading, restored on the next start.
    last_url: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            zoom: ZOOM_LEVELS[DEFAULT_ZOOM_INDEX],
            last_url: None,
        }
    }
}

struct SettingsState(Mutex<Settings>);

fn settings_path(app: &AppHandle) -> Option<PathBuf> {
    app.path()
        .app_config_dir()
        .ok()
        .map(|dir| dir.join("settings.json"))
}

fn load_settings(app: &AppHandle) -> Settings {
    settings_path(app)
        .and_then(|path| fs::read_to_string(path).ok())
        .and_then(|data| serde_json::from_str(&data).ok())
        .unwrap_or_default()
}

fn save_settings(app: &AppHandle, settings: &Settings) {
    let Some(path) = settings_path(app) else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(data) = serde_json::to_string_pretty(settings) {
        let _ = fs::write(path, data);
    }
}

fn is_web_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
}

fn is_app_host(url: &Url) -> bool {
    is_web_url(url)
        && url
            .host_str()
            .is_some_and(|host| host == APP_HOST || host.ends_with(&format!(".{APP_HOST}")))
}

fn default_start_url() -> Url {
    Url::parse(START_URL).expect("valid start url")
}

/// The page to load on start: the last KanbanFlow page, or the start page if none is stored
/// or the stored one is not a KanbanFlow page (e.g. an SSO login of another host).
fn start_url(settings: &Settings) -> Url {
    settings
        .last_url
        .as_deref()
        .and_then(|stored| Url::parse(stored).ok())
        .filter(is_app_host)
        .unwrap_or_else(default_start_url)
}

/// Stores a finished KanbanFlow page so the next start can restore it.
fn remember_last_url(app: &AppHandle, url: &Url) {
    if !is_app_host(url) {
        return;
    }
    let state = app.state::<SettingsState>();
    let mut settings = state.0.lock().unwrap();
    if settings.last_url.as_deref() == Some(url.as_str()) {
        return;
    }
    settings.last_url = Some(url.as_str().to_owned());
    save_settings(app, &settings);
}

/// Brings the main window to the front, including when it was hidden or minimized.
pub(crate) fn focus_main_window(app: &AppHandle) {
    let Some(window) = app.get_webview_window(MAIN_WINDOW) else {
        return;
    };
    let _ = window.show();
    let _ = window.unminimize();
    let _ = window.set_focus();
}

fn is_allowed_external_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https" | "mailto" | "tel")
}

fn navigate_main_window(handle: &AppHandle, url: Url) {
    if let Some(window) = handle.get_webview_window(MAIN_WINDOW) {
        let _ = window.navigate(url);
    }
}

fn open_external_url(handle: &AppHandle, url: &Url) {
    if is_allowed_external_url(url) {
        let _ = handle.opener().open_url(url.as_str(), None::<&str>);
    }
}

/// `blob:` URLs created by a KanbanFlow page, e.g. `blob:https://kanbanflow.com/<id>`.
fn is_app_blob_url(url: &Url) -> bool {
    url.scheme() == "blob"
        && Url::parse(url.path())
            .ok()
            .is_some_and(|origin| is_app_host(&origin))
}

/// New windows are never created: internal KanbanFlow URLs (including `blob:` URLs
/// of KanbanFlow pages, which are often downloads) load in the main window,
/// allowed external schemes go to the system browser, everything else is dropped.
fn handle_new_window(handle: &AppHandle, url: Url) -> NewWindowResponse<Wry> {
    if is_app_host(&url) || is_app_blob_url(&url) {
        navigate_main_window(handle, url);
    } else {
        open_external_url(handle, &url);
    }
    NewWindowResponse::Deny
}

fn create_main_window(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    let (zoom, url) = {
        let settings = app.state::<SettingsState>();
        let settings = settings.0.lock().unwrap();
        (settings.zoom, start_url(&settings))
    };
    let handle = app.clone();
    let title_handle = app.clone();
    let download_handle = app.clone();
    let page_load_handle = app.clone();

    let window = WebviewWindowBuilder::new(app, MAIN_WINDOW, WebviewUrl::External(url))
        .title(window_title::DEFAULT_WINDOW_TITLE)
        .inner_size(1440.0, 900.0)
        .visible(false)
        .initialization_script(EXTERNAL_LINK_SCRIPT.replace("APP_HOST", APP_HOST))
        .initialization_script(ZOOM_IN_PLUS_SCRIPT.replace("CMD_OR_CTRL_KEY", CMD_OR_CTRL_KEY))
        .initialization_script(NOTIFICATION_SCRIPT)
        .on_new_window(move |url, _features| handle_new_window(&handle, url))
        .on_document_title_changed(move |window, document_title| {
            title_handle
                .state::<WindowTitle>()
                .follow_document_title(&window, &document_title);
        })
        .on_download(move |_webview, event| {
            if let DownloadEvent::Finished { path, success, .. } = event {
                notification::notify_download(&download_handle, path.as_deref(), success);
            }
            // keep the default destination and save behavior
            true
        })
        .on_page_load(move |_window, payload| {
            if payload.event() == PageLoadEvent::Finished {
                remember_last_url(&page_load_handle, payload.url());
            }
        })
        .build()?;

    window.set_zoom(zoom)?;
    window.show()?;
    Ok(window)
}

fn build_menu(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let reload = MenuItemBuilder::with_id("reload", "Reload Webapp")
        .accelerator("CmdOrCtrl+R")
        .build(app)?;
    let zoom_in = MenuItemBuilder::with_id("zoom_in", "Zoom In")
        .accelerator("CmdOrCtrl+=")
        .build(app)?;
    let zoom_out = MenuItemBuilder::with_id("zoom_out", "Zoom Out")
        .accelerator("CmdOrCtrl+-")
        .build(app)?;
    let zoom_reset = MenuItemBuilder::with_id("zoom_reset", "Reset Zoom")
        .accelerator("CmdOrCtrl+0")
        .build(app)?;
    let back = MenuItemBuilder::with_id("back", "Back")
        .accelerator(BACK_ACCELERATOR)
        .build(app)?;
    let forward = MenuItemBuilder::with_id("forward", "Forward")
        .accelerator(FORWARD_ACCELERATOR)
        .build(app)?;
    let go_to_start = MenuItemBuilder::with_id("go_to_start", "Go to Start Page").build(app)?;
    let open_in_browser =
        MenuItemBuilder::with_id("open_in_browser", "Open Current Page in Browser").build(app)?;
    let about = MenuItemBuilder::with_id("about", "About").build(app)?;
    let check_updates =
        MenuItemBuilder::with_id("check_updates", "Check for Updates…").build(app)?;

    let mut file = SubmenuBuilder::new(app, "File").item(&reload);
    if cfg!(target_os = "macos") {
        // quit lives in the app menu, closing only hides the window
        file = file.separator().close_window();
    } else {
        let quit = MenuItemBuilder::with_id("quit", "Quit")
            .accelerator("CmdOrCtrl+Q")
            .build(app)?;
        file = file.item(&quit);
    }

    let edit = SubmenuBuilder::new(app, "Edit")
        .undo()
        .redo()
        .separator()
        .cut()
        .copy()
        .paste()
        .select_all()
        .build()?;

    let view = SubmenuBuilder::new(app, "View")
        .item(&zoom_in)
        .item(&zoom_out)
        .separator()
        .item(&zoom_reset)
        .build()?;

    let navigate = SubmenuBuilder::new(app, "Navigate")
        .item(&back)
        .item(&forward)
        .separator()
        .item(&go_to_start)
        .item(&open_in_browser)
        .build()?;

    let mut help = SubmenuBuilder::new(app, "Help").item(&about);
    // on macOS the update check lives in the app menu
    if !cfg!(target_os = "macos") {
        help = help.item(&check_updates);
    }

    let mut menu = MenuBuilder::new(app);
    if cfg!(target_os = "macos") {
        let app_menu = SubmenuBuilder::new(app, app.package_info().name.clone())
            .item(&check_updates)
            .separator()
            .hide()
            .hide_others()
            .show_all()
            .separator()
            .quit()
            .build()?;
        menu = menu.item(&app_menu);
    }
    menu = menu
        .item(&file.build()?)
        .item(&edit)
        .item(&view)
        .item(&navigate);
    if cfg!(target_os = "macos") {
        let window = SubmenuBuilder::new(app, "Window")
            .minimize()
            .maximize()
            .separator()
            .fullscreen()
            .separator()
            .bring_all_to_front()
            .build()?;
        menu = menu.item(&window);
    }
    menu.item(&help.build()?).build()
}

enum ZoomChange {
    In,
    Out,
    Reset,
}

/// A zoom that is not one of the steps (e.g. edited settings) counts as the default.
fn next_zoom(current: f64, change: ZoomChange) -> f64 {
    let current = ZOOM_LEVELS
        .iter()
        .position(|level| (level - current).abs() < 0.001)
        .unwrap_or(DEFAULT_ZOOM_INDEX);
    match change {
        ZoomChange::In => ZOOM_LEVELS[(current + 1).min(ZOOM_LEVELS.len() - 1)],
        ZoomChange::Out => ZOOM_LEVELS[current.saturating_sub(1)],
        ZoomChange::Reset => ZOOM_LEVELS[DEFAULT_ZOOM_INDEX],
    }
}

/// muda 0.22.2 accepts `[` / `]` and `Left` / `Right`; Tauri drops unknown strings silently.
#[cfg(target_os = "macos")]
const BACK_ACCELERATOR: &str = "Cmd+[";
#[cfg(not(target_os = "macos"))]
const BACK_ACCELERATOR: &str = "Alt+Left";
#[cfg(target_os = "macos")]
const FORWARD_ACCELERATOR: &str = "Cmd+]";
#[cfg(not(target_os = "macos"))]
const FORWARD_ACCELERATOR: &str = "Alt+Right";

fn open_current_page_in_browser(app: &AppHandle, window: &WebviewWindow) {
    let Ok(url) = window.url() else {
        return;
    };
    if is_web_url(&url) {
        let _ = app.opener().open_url(url.as_str(), None::<&str>);
    }
}

fn change_zoom(app: &AppHandle, window: &WebviewWindow, change: ZoomChange) {
    let state = app.state::<SettingsState>();
    let mut settings = state.0.lock().unwrap();

    settings.zoom = next_zoom(settings.zoom, change);

    let _ = window.set_zoom(settings.zoom);
    save_settings(app, &settings);
}

#[tauri::command]
fn zoom_in(app: AppHandle, window: WebviewWindow) {
    change_zoom(&app, &window, ZoomChange::In);
}

fn handle_menu_event(app: &AppHandle, event: MenuEvent) {
    let Some(window) = app.get_webview_window(MAIN_WINDOW) else {
        return;
    };
    match event.id().as_ref() {
        "reload" => {
            let _ = window.reload();
        }
        "back" => {
            let _ = window.eval("window.history.back()");
        }
        "forward" => {
            let _ = window.eval("window.history.forward()");
        }
        "go_to_start" => {
            let _ = window.navigate(default_start_url());
        }
        "open_in_browser" => open_current_page_in_browser(app, &window),
        "quit" => app.exit(0),
        "zoom_in" => change_zoom(app, &window, ZoomChange::In),
        "zoom_out" => change_zoom(app, &window, ZoomChange::Out),
        "zoom_reset" => change_zoom(app, &window, ZoomChange::Reset),
        "about" => {
            let _ = app.opener().open_url(PROJECT_URL, None::<&str>);
        }
        "check_updates" => updater::spawn_check(app, Trigger::Manual),
        _ => {}
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default();

    // A second launch must exit before windows or other plugins initialize.
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
        focus_main_window(app);
    }));

    builder
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(
            tauri_plugin_window_state::Builder::new()
                .with_state_flags(StateFlags::SIZE | StateFlags::POSITION | StateFlags::MAXIMIZED)
                .build(),
        )
        .invoke_handler(tauri::generate_handler![zoom_in, notification::notify])
        .setup(|app| {
            let handle = app.handle();
            app.manage(SettingsState(Mutex::new(load_settings(handle))));
            app.manage(UpdateCheckState::default());
            app.manage(WindowTitle::default());

            app.set_menu(build_menu(handle)?)?;
            app.on_menu_event(handle_menu_event);
            notification::focus_main_window_on_click(handle)?;

            create_main_window(handle)?;

            updater::spawn_check(handle, Trigger::Startup);
            Ok(())
        })
        .on_window_event(|window, event| {
            // macOS: closing the window keeps the app running, the dock icon brings it back
            #[cfg(target_os = "macos")]
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
            #[cfg(not(target_os = "macos"))]
            let _ = (window, event);
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|_app, _event| {
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = _event {
                focus_main_window(_app);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEFAULT_ZOOM: f64 = ZOOM_LEVELS[DEFAULT_ZOOM_INDEX];
    const MIN_ZOOM: f64 = ZOOM_LEVELS[0];
    const MAX_ZOOM: f64 = ZOOM_LEVELS[ZOOM_LEVELS.len() - 1];

    fn is_app_url(url: &str) -> bool {
        is_app_host(&Url::parse(url).expect("valid test url"))
    }

    fn is_app_blob(url: &str) -> bool {
        is_app_blob_url(&Url::parse(url).expect("valid test url"))
    }

    #[test]
    fn blob_urls_of_kanbanflow_pages_stay_in_the_app() {
        assert!(is_app_blob(
            "blob:https://kanbanflow.com/0b6c2f7e-1111-2222-3333-444455556666"
        ));
        assert!(is_app_blob(
            "blob:https://app.kanbanflow.com/0b6c2f7e-1111-2222-3333-444455556666"
        ));
    }

    #[test]
    fn blob_urls_of_other_origins_are_not_app_blobs() {
        assert!(!is_app_blob("blob:https://example.com/0b6c2f7e"));
        assert!(!is_app_blob(
            "blob:https://kanbanflow.com.example.com/0b6c2f7e"
        ));
        assert!(!is_app_blob("blob:null/0b6c2f7e"));
    }

    #[test]
    fn non_blob_urls_are_not_app_blobs() {
        assert!(!is_app_blob("https://kanbanflow.com/board"));
        assert!(!is_app_blob("data:text/plain,kanbanflow.com"));
    }

    fn is_openable_in_browser(url: &str) -> bool {
        is_web_url(&Url::parse(url).expect("valid test url"))
    }

    #[test]
    fn app_host_is_recognized() {
        assert!(is_app_url("https://kanbanflow.com/board"));
    }

    #[test]
    fn app_subdomains_are_recognized() {
        assert!(is_app_url("https://www.kanbanflow.com"));
        assert!(is_app_url("https://static.eu.kanbanflow.com/app.js"));
    }

    #[test]
    fn plain_http_counts_as_app_host() {
        assert!(is_app_url("http://kanbanflow.com"));
    }

    #[test]
    fn hosts_merely_ending_with_the_app_host_are_external() {
        assert!(!is_app_url("https://evilkanbanflow.com"));
        assert!(!is_app_url("https://kanbanflow.com.evil.example"));
    }

    #[test]
    fn other_hosts_are_external() {
        assert!(!is_app_url("https://github.com/metawave/kanbanflow-app"));
    }

    #[test]
    fn non_web_schemes_are_external() {
        assert!(!is_app_url("ftp://kanbanflow.com"));
        assert!(!is_app_url("mailto:support@kanbanflow.com"));
    }

    fn is_allowed_external(url: &str) -> bool {
        is_allowed_external_url(&Url::parse(url).expect("valid test url"))
    }

    #[test]
    fn http_and_https_are_allowed_external_urls() {
        assert!(is_allowed_external("http://example.com"));
        assert!(is_allowed_external("https://example.com/path"));
    }

    #[test]
    fn mailto_and_tel_are_allowed_external_urls() {
        assert!(is_allowed_external("mailto:support@example.com"));
        assert!(is_allowed_external("tel:+15551212"));
    }

    #[test]
    fn unexpected_schemes_are_rejected_as_external_urls() {
        assert!(!is_allowed_external("file:///etc/passwd"));
        assert!(!is_allowed_external("javascript:alert(1)"));
        assert!(!is_allowed_external("smb://server/share"));
        assert!(!is_allowed_external("about:blank"));
        assert!(!is_allowed_external("ftp://example.com"));
    }

    #[test]
    fn http_and_https_urls_can_open_in_the_browser() {
        assert!(is_openable_in_browser("http://kanbanflow.com"));
        assert!(is_openable_in_browser("https://kanbanflow.com/board"));
        assert!(is_openable_in_browser("https://login.example.com/sso"));
    }

    #[test]
    fn non_web_schemes_cannot_open_in_the_browser() {
        assert!(!is_openable_in_browser("file:///tmp/index.html"));
        assert!(!is_openable_in_browser("about:blank"));
        assert!(!is_openable_in_browser("javascript:alert(1)"));
        assert!(!is_openable_in_browser("mailto:support@kanbanflow.com"));
    }

    #[test]
    fn zoom_in_goes_to_the_next_step() {
        assert_eq!(next_zoom(1.0, ZoomChange::In), 1.1);
    }

    #[test]
    fn zoom_out_goes_to_the_previous_step() {
        assert_eq!(next_zoom(1.0, ZoomChange::Out), 0.9);
    }

    #[test]
    fn zoom_in_stops_at_the_maximum() {
        assert_eq!(next_zoom(MAX_ZOOM, ZoomChange::In), MAX_ZOOM);
    }

    #[test]
    fn zoom_out_stops_at_the_minimum() {
        assert_eq!(next_zoom(MIN_ZOOM, ZoomChange::Out), MIN_ZOOM);
    }

    #[test]
    fn zoom_reset_returns_to_the_default() {
        assert_eq!(next_zoom(MAX_ZOOM, ZoomChange::Reset), DEFAULT_ZOOM);
    }

    #[test]
    fn stored_zoom_close_to_a_step_counts_as_that_step() {
        assert_eq!(next_zoom(0.3304, ZoomChange::In), 0.5);
    }

    #[test]
    fn unknown_stored_zoom_falls_back_to_the_default_step() {
        assert_eq!(next_zoom(1.23, ZoomChange::In), 1.1);
        assert_eq!(next_zoom(1.23, ZoomChange::Out), 0.9);
    }

    #[test]
    fn default_zoom_is_100_percent() {
        assert_eq!(Settings::default().zoom, 1.0);
    }

    #[test]
    fn missing_settings_fields_use_the_default() {
        let settings: Settings = serde_json::from_str("{}").expect("valid settings");

        assert_eq!(settings.zoom, DEFAULT_ZOOM);
    }

    fn restored_start_url(stored: Option<&str>) -> String {
        let settings = Settings {
            last_url: stored.map(str::to_owned),
            ..Settings::default()
        };
        start_url(&settings).to_string()
    }

    #[test]
    fn start_without_a_stored_page_loads_the_start_page() {
        assert_eq!(restored_start_url(None), "https://kanbanflow.com/");
    }

    #[test]
    fn start_restores_a_stored_board_url() {
        assert_eq!(
            restored_start_url(Some("https://kanbanflow.com/board/abc123")),
            "https://kanbanflow.com/board/abc123"
        );
    }

    #[test]
    fn start_restores_a_stored_url_on_a_subdomain() {
        assert_eq!(
            restored_start_url(Some("https://www.kanbanflow.com/reports?range=week")),
            "https://www.kanbanflow.com/reports?range=week"
        );
    }

    #[test]
    fn start_ignores_a_stored_page_on_a_foreign_host() {
        assert_eq!(
            restored_start_url(Some(
                "https://login.example.com/sso?redirect=kanbanflow.com"
            )),
            "https://kanbanflow.com/"
        );
        assert_eq!(
            restored_start_url(Some("https://kanbanflow.com.example.com/board")),
            "https://kanbanflow.com/"
        );
    }

    #[test]
    fn start_ignores_an_invalid_stored_url() {
        assert_eq!(
            restored_start_url(Some("not a url")),
            "https://kanbanflow.com/"
        );
        assert_eq!(restored_start_url(Some("")), "https://kanbanflow.com/");
    }

    #[test]
    fn start_ignores_a_stored_url_with_a_non_web_scheme() {
        assert_eq!(
            restored_start_url(Some("file:///home/user/kanbanflow.com/index.html")),
            "https://kanbanflow.com/"
        );
        assert_eq!(
            restored_start_url(Some("about:blank")),
            "https://kanbanflow.com/"
        );
        assert_eq!(
            restored_start_url(Some("javascript:alert(1)")),
            "https://kanbanflow.com/"
        );
    }

    #[test]
    fn old_settings_without_last_url_are_readable() {
        let settings: Settings = serde_json::from_str(r#"{"zoom": 1.5}"#).expect("valid settings");

        assert_eq!(settings.zoom, 1.5);
        assert_eq!(settings.last_url, None);
        assert_eq!(start_url(&settings).as_str(), "https://kanbanflow.com/");
    }

    #[test]
    fn last_url_survives_a_settings_round_trip() {
        let settings = Settings {
            last_url: Some("https://kanbanflow.com/board/abc123".into()),
            ..Settings::default()
        };

        let data = serde_json::to_string(&settings).expect("serializable settings");
        let restored: Settings = serde_json::from_str(&data).expect("valid settings");

        assert_eq!(restored.last_url, settings.last_url);
        assert_eq!(restored.zoom, settings.zoom);
    }

    #[test]
    fn stored_zoom_is_read_from_settings() {
        let settings: Settings = serde_json::from_str(r#"{"zoom": 1.5}"#).expect("valid settings");

        assert_eq!(settings.zoom, 1.5);
    }
}
