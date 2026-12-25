use std::path::{Path, PathBuf};

use tauri::{AppHandle, UserAttentionType, WebviewWindow};
use tauri_plugin_notification::{ActionPerformed, NotificationExt};
use tauri_plugin_opener::OpenerExt;

/// The action id the notification plugin reports for a click on the notification itself.
const TAP_ACTION: &str = "tap";

/// Extra key that carries the downloaded file's path in a download notification.
const DOWNLOAD_PATH_EXTRA: &str = "downloadPath";

/// Runs in the main frame only. Replaces the Web Notification API, which the
/// webviews (WKWebView in particular) do not provide for embedded pages, so that
/// KanbanFlow notifications (e.g. an ended Pomodoro) become system notifications.
/// Runs after the shim of the notification plugin and overrides it, so the page
/// only needs the app's own `notify` command. Desktop apps need no permission
/// from the page, hence it is always granted.
pub const NOTIFICATION_SCRIPT: &str = r#"
window.Notification = class Notification extends EventTarget {
  static get permission() {
    return 'granted';
  }

  static requestPermission(callback) {
    callback?.('granted');
    return Promise.resolve('granted');
  }

  constructor(title, options = {}) {
    super();
    this.title = String(title);
    this.body = options.body ?? '';
    window.__TAURI_INTERNALS__.invoke('notify', { title: this.title, body: this.body });
  }

  close() {}
};
"#;

#[tauri::command]
pub fn notify(app: AppHandle, window: WebviewWindow, title: String, body: String) {
    let shown = app.notification().builder().title(title).body(body).show();
    if let Err(err) = shown {
        eprintln!("showing notification failed: {err}");
    }
    if !window.is_focused().unwrap_or(false) {
        let _ = window.request_user_attention(Some(UserAttentionType::Informational));
    }
}

/// Brings the main window to the front when a notification is clicked.
pub fn focus_main_window_on_click(app: &AppHandle) -> tauri_plugin_notification::Result<()> {
    let handle = app.clone();
    app.notification()
        .on_action(move |action| focus_main_window_on_tap(&handle, action))
}

fn focus_main_window_on_tap(app: &AppHandle, action: &ActionPerformed) {
    if action.action_id() != TAP_ACTION {
        return;
    }
    if let Some(path) = downloaded_file(action) {
        reveal_download(app, &path);
    }
    crate::focus_main_window(app);
}

/// The file a clicked download notification refers to, if it has one.
fn downloaded_file(action: &ActionPerformed) -> Option<PathBuf> {
    let path = action.notification()?.extra().get(DOWNLOAD_PATH_EXTRA)?;
    path.as_str().map(PathBuf::from)
}

fn reveal_download(app: &AppHandle, path: &Path) {
    if let Err(err) = app.opener().reveal_item_in_dir(path) {
        eprintln!("revealing the downloaded file failed: {err}");
    }
}

/// Shows a system notification about a finished download. When the saved path is known,
/// clicking the notification reveals the file in the file manager.
pub fn notify_download(app: &AppHandle, path: Option<&Path>, success: bool) {
    let path = path.map(local_path);
    let (title, body) = download_message(path.as_deref(), success);
    let mut notification = app.notification().builder().title(title).body(body);
    if let Some(path) = path.filter(|_| success) {
        notification = notification.extra(DOWNLOAD_PATH_EXTRA, path.to_string_lossy());
    }
    if let Err(err) = notification.show() {
        eprintln!("showing download notification failed: {err}");
    }
}

/// WebKitGTK reports the download destination as a `file://` URI, other backends as a path.
fn local_path(path: &Path) -> PathBuf {
    path.to_str()
        .filter(|text| text.starts_with("file://"))
        .and_then(|uri| tauri::Url::parse(uri).ok())
        .and_then(|uri| uri.to_file_path().ok())
        .unwrap_or_else(|| path.to_path_buf())
}

/// Title and text of the notification for a finished download.
pub fn download_message(path: Option<&Path>, success: bool) -> (String, String) {
    let file_name = path
        .and_then(Path::file_name)
        .map(|name| name.to_string_lossy());
    match (success, path, file_name) {
        (true, Some(path), Some(name)) => (
            "Download finished".to_owned(),
            format!("Saved {name} to {}", path.display()),
        ),
        (true, _, _) => (
            "Download finished".to_owned(),
            "The file was saved to the downloads folder.".to_owned(),
        ),
        (false, _, Some(name)) => (
            "Download failed".to_owned(),
            format!("{name} could not be downloaded."),
        ),
        (false, _, None) => (
            "Download failed".to_owned(),
            "The file could not be downloaded.".to_owned(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn successful_download_names_the_saved_file_and_path() {
        let (title, body) =
            download_message(Some(Path::new("/home/user/Downloads/report (1).pdf")), true);

        assert_eq!(title, "Download finished");
        assert_eq!(
            body,
            "Saved report (1).pdf to /home/user/Downloads/report (1).pdf"
        );
    }

    #[test]
    fn successful_download_without_path_mentions_the_downloads_folder() {
        assert_eq!(
            download_message(None, true),
            (
                "Download finished".to_owned(),
                "The file was saved to the downloads folder.".to_owned()
            )
        );
    }

    #[test]
    fn successful_download_with_a_path_without_file_name_uses_the_generic_message() {
        assert_eq!(
            download_message(Some(Path::new("/")), true).1,
            "The file was saved to the downloads folder."
        );
    }

    #[test]
    fn failed_download_reports_the_failure() {
        assert_eq!(
            download_message(None, false),
            (
                "Download failed".to_owned(),
                "The file could not be downloaded.".to_owned()
            )
        );
    }

    #[test]
    fn failed_download_with_path_names_the_file() {
        assert_eq!(
            download_message(Some(Path::new("/home/user/Downloads/export.csv")), false),
            (
                "Download failed".to_owned(),
                "export.csv could not be downloaded.".to_owned()
            )
        );
    }

    #[test]
    fn file_uri_destinations_become_local_paths() {
        assert_eq!(
            local_path(Path::new("file:///home/user/Downloads/my%20report.pdf")),
            PathBuf::from("/home/user/Downloads/my report.pdf")
        );
    }

    #[test]
    fn plain_destinations_stay_unchanged() {
        assert_eq!(
            local_path(Path::new("/home/user/Downloads/report.pdf")),
            PathBuf::from("/home/user/Downloads/report.pdf")
        );
    }
}
