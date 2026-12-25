use std::sync::atomic::{AtomicBool, Ordering};

use tauri::{AppHandle, Manager, WebviewWindow};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::window_title::WindowTitle;
use crate::MAIN_WINDOW;

/// Why an update check was started. Only the manual check reports "nothing to do" and errors.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    Startup,
    Manual,
}

/// Prevents two update checks (or an update download) from running at the same time.
#[derive(Default)]
pub struct UpdateCheckState(AtomicBool);

struct RunningCheck<'a>(&'a AtomicBool);

impl<'a> RunningCheck<'a> {
    fn start(flag: &'a AtomicBool) -> Option<Self> {
        (!flag.swap(true, Ordering::SeqCst)).then_some(Self(flag))
    }
}

impl Drop for RunningCheck<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

pub fn spawn_check(app: &AppHandle, trigger: Trigger) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move { run_check(app, trigger).await });
}

async fn run_check(app: AppHandle, trigger: Trigger) {
    let state = app.state::<UpdateCheckState>();
    let Some(_running) = RunningCheck::start(&state.0) else {
        if trigger == Trigger::Manual {
            show_message(
                &app,
                MessageDialogKind::Info,
                "An update check is already in progress.".into(),
            );
        }
        return;
    };

    let status = StatusTitle::show(&app, "Checking for updates…");
    let result = check_for_update(&app).await;
    drop(status);

    match (result, trigger) {
        (Ok(Some(update)), _) => offer_update(&app, update).await,
        (Ok(None), Trigger::Manual) => show_message(
            &app,
            MessageDialogKind::Info,
            up_to_date_message(&app.package_info().version.to_string()),
        ),
        (Ok(None), Trigger::Startup) => {}
        (Err(err), Trigger::Manual) => show_message(
            &app,
            MessageDialogKind::Error,
            failure_message("Checking for updates", &err.to_string()),
        ),
        (Err(err), Trigger::Startup) => eprintln!("update check failed: {err}"),
    }
}

async fn check_for_update(app: &AppHandle) -> tauri_plugin_updater::Result<Option<Update>> {
    app.updater()?.check().await
}

async fn offer_update(app: &AppHandle, update: Update) {
    if !confirm_install(app, &update).await {
        return;
    }
    match install(app, &update).await {
        Ok(()) => app.restart(),
        Err(err) => show_message(
            app,
            MessageDialogKind::Error,
            failure_message("Installing the update", &err.to_string()),
        ),
    }
}

async fn confirm_install(app: &AppHandle, update: &Update) -> bool {
    let (sender, mut receiver) = tauri::async_runtime::channel(1);
    app.dialog()
        .message(format!(
            "Version {} is available (installed: {}).\n\nInstall now and restart?",
            update.version, update.current_version
        ))
        .title("Update available")
        .buttons(MessageDialogButtons::OkCancelCustom(
            "Install".into(),
            "Later".into(),
        ))
        .show(move |accepted| {
            let _ = sender.try_send(accepted);
        });
    receiver.recv().await.unwrap_or(false)
}

async fn install(app: &AppHandle, update: &Update) -> tauri_plugin_updater::Result<()> {
    let status = StatusTitle::show(app, "Downloading update…");
    let mut progress = DownloadProgress::default();
    let mut shown_label = String::new();

    let on_chunk = |chunk_length: usize, content_length: Option<u64>| {
        progress.advance(chunk_length, content_length);
        let label = progress.label();
        if label != shown_label {
            status.set(&label);
            shown_label = label;
        }
    };
    let on_finished = || status.set("Installing update…");

    update.download_and_install(on_chunk, on_finished).await
}

fn show_message(app: &AppHandle, kind: MessageDialogKind, message: String) {
    app.dialog()
        .message(message)
        .title("Updates")
        .kind(kind)
        .show(|_| {});
}

fn up_to_date_message(version: &str) -> String {
    format!("You are using the latest version ({version}).")
}

fn failure_message(action: &str, reason: &str) -> String {
    format!("{action} failed.\n\n{reason}")
}

#[derive(Default)]
struct DownloadProgress {
    downloaded: u64,
    total: Option<u64>,
}

impl DownloadProgress {
    fn advance(&mut self, chunk_length: usize, content_length: Option<u64>) {
        self.downloaded += chunk_length as u64;
        self.total = content_length.filter(|total| *total > 0);
    }

    fn label(&self) -> String {
        match self.total {
            Some(total) => {
                let percent = (self.downloaded * 100 / total).min(100);
                format!("Downloading update… {percent} %")
            }
            None => format!(
                "Downloading update… {:.1} MB",
                self.downloaded as f64 / 1_000_000.0
            ),
        }
    }
}

/// Shows the update status in the main window title, prefixed with the current page title,
/// and restores the page title (as it is when the status ends) on drop.
struct StatusTitle {
    app: AppHandle,
    window: Option<WebviewWindow>,
}

impl StatusTitle {
    fn show(app: &AppHandle, status: &str) -> Self {
        let window = app.get_webview_window(MAIN_WINDOW);
        if let Some(window) = &window {
            app.state::<WindowTitle>().show_status(window, status);
        }
        Self {
            app: app.clone(),
            window,
        }
    }

    fn set(&self, status: &str) {
        if let Some(window) = &self.window {
            self.app.state::<WindowTitle>().set_status(window, status);
        }
    }
}

impl Drop for StatusTitle {
    fn drop(&mut self) {
        if let Some(window) = &self.window {
            self.app.state::<WindowTitle>().hide_status(window);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_check_runs_at_a_time() {
        let flag = AtomicBool::new(false);

        let first = RunningCheck::start(&flag);
        assert!(first.is_some());
        assert!(RunningCheck::start(&flag).is_none());

        drop(first);
        assert!(RunningCheck::start(&flag).is_some());
    }

    #[test]
    fn up_to_date_message_names_the_version() {
        assert_eq!(
            up_to_date_message("2.0.0"),
            "You are using the latest version (2.0.0)."
        );
    }

    #[test]
    fn failure_message_names_action_and_reason() {
        assert_eq!(
            failure_message("Checking for updates", "404 Not Found"),
            "Checking for updates failed.\n\n404 Not Found"
        );
    }

    #[test]
    fn progress_label_shows_percent_when_size_is_known() {
        let mut progress = DownloadProgress::default();
        progress.advance(250, Some(1000));
        progress.advance(250, Some(1000));

        assert_eq!(progress.label(), "Downloading update… 50 %");
    }

    #[test]
    fn progress_label_never_exceeds_100_percent() {
        let mut progress = DownloadProgress::default();
        progress.advance(1500, Some(1000));

        assert_eq!(progress.label(), "Downloading update… 100 %");
    }

    #[test]
    fn progress_label_shows_megabytes_when_size_is_unknown() {
        let mut progress = DownloadProgress::default();
        progress.advance(2_500_000, None);

        assert_eq!(progress.label(), "Downloading update… 2.5 MB");
    }

    #[test]
    fn progress_label_ignores_a_zero_content_length() {
        let mut progress = DownloadProgress::default();
        progress.advance(1_000_000, Some(0));

        assert_eq!(progress.label(), "Downloading update… 1.0 MB");
    }
}
