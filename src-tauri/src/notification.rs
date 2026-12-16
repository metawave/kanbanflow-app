use tauri::{AppHandle, Manager, UserAttentionType, WebviewWindow};
use tauri_plugin_notification::{ActionPerformed, NotificationExt};

use crate::MAIN_WINDOW;

/// The action id the notification plugin reports for a click on the notification itself.
const TAP_ACTION: &str = "tap";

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
    if let Some(window) = app.get_webview_window(MAIN_WINDOW) {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}
