use std::sync::Mutex;

use tauri::WebviewWindow;

pub const DEFAULT_WINDOW_TITLE: &str = "KanbanFlow";

/// The window title for a page title: the page title itself, or "KanbanFlow" if it is blank.
pub fn window_title(document_title: &str) -> String {
    let title = document_title.trim();
    if title.is_empty() {
        DEFAULT_WINDOW_TITLE.to_owned()
    } else {
        title.to_owned()
    }
}

#[derive(Debug, PartialEq, Eq)]
struct TitleState {
    /// Title of the current page, shown whenever no update status is displayed.
    base: String,
    /// Number of update statuses currently displayed (usually 0 or 1).
    statuses: usize,
}

impl Default for TitleState {
    fn default() -> Self {
        Self {
            base: DEFAULT_WINDOW_TITLE.to_owned(),
            statuses: 0,
        }
    }
}

impl TitleState {
    /// Records a new page title. Returns the title to show, or `None` while a status is displayed.
    fn follow_document_title(&mut self, document_title: &str) -> Option<String> {
        self.base = window_title(document_title);
        (self.statuses == 0).then(|| self.base.clone())
    }

    fn begin_status(&mut self, status: &str) -> String {
        self.statuses += 1;
        self.status_title(status)
    }

    fn status_title(&self, status: &str) -> String {
        format!("{} – {status}", self.base)
    }

    /// Ends a status. Returns the base title to restore once no status is displayed anymore.
    fn end_status(&mut self) -> Option<String> {
        self.statuses = self.statuses.saturating_sub(1);
        (self.statuses == 0).then(|| self.base.clone())
    }
}

/// Shared current window title, so the page title and the updater's status display agree.
#[derive(Default)]
pub struct WindowTitle(Mutex<TitleState>);

impl WindowTitle {
    fn update<T>(&self, change: impl FnOnce(&mut TitleState) -> T) -> T {
        change(&mut self.0.lock().unwrap())
    }

    pub fn follow_document_title(&self, window: &WebviewWindow, document_title: &str) {
        if let Some(title) = self.update(|state| state.follow_document_title(document_title)) {
            let _ = window.set_title(&title);
        }
    }

    /// Shows `status` in the window title, prefixed with the current page title.
    pub fn show_status(&self, window: &WebviewWindow, status: &str) {
        let title = self.update(|state| state.begin_status(status));
        let _ = window.set_title(&title);
    }

    /// Replaces the displayed status, keeping the current page title as prefix.
    pub fn set_status(&self, window: &WebviewWindow, status: &str) {
        let title = self.update(|state| state.status_title(status));
        let _ = window.set_title(&title);
    }

    /// Stops showing a status and restores the page title as it is now.
    pub fn hide_status(&self, window: &WebviewWindow) {
        if let Some(title) = self.update(TitleState::end_status) {
            let _ = window.set_title(&title);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_title_becomes_the_window_title() {
        assert_eq!(
            window_title("Sprint Board – KanbanFlow"),
            "Sprint Board – KanbanFlow"
        );
    }

    #[test]
    fn empty_page_title_falls_back_to_kanbanflow() {
        assert_eq!(window_title(""), "KanbanFlow");
    }

    #[test]
    fn blank_page_title_falls_back_to_kanbanflow() {
        assert_eq!(window_title("   "), "KanbanFlow");
        assert_eq!(window_title("\n\t "), "KanbanFlow");
    }

    #[test]
    fn surrounding_whitespace_is_removed_from_the_page_title() {
        assert_eq!(window_title("  Reports  "), "Reports");
    }

    #[test]
    fn initial_title_is_kanbanflow() {
        assert_eq!(TitleState::default().base, "KanbanFlow");
    }

    #[test]
    fn page_title_changes_are_shown_without_a_status() {
        let mut state = TitleState::default();

        assert_eq!(
            state.follow_document_title("Board – KanbanFlow"),
            Some("Board – KanbanFlow".to_owned())
        );
        assert_eq!(state.base, "Board – KanbanFlow");
    }

    #[test]
    fn status_is_prefixed_with_the_current_page_title() {
        let mut state = TitleState::default();
        state.follow_document_title("Board – KanbanFlow");

        assert_eq!(
            state.begin_status("Checking for updates…"),
            "Board – KanbanFlow – Checking for updates…"
        );
    }

    #[test]
    fn page_title_changes_during_a_status_are_recorded_but_not_shown() {
        let mut state = TitleState::default();
        state.begin_status("Checking for updates…");

        assert_eq!(state.follow_document_title("Reports – KanbanFlow"), None);
        assert_eq!(
            state.status_title("Downloading update… 50 %"),
            "Reports – KanbanFlow – Downloading update… 50 %"
        );
    }

    #[test]
    fn ending_a_status_restores_the_latest_page_title() {
        let mut state = TitleState::default();
        state.follow_document_title("Board – KanbanFlow");
        state.begin_status("Checking for updates…");
        state.follow_document_title("Reports – KanbanFlow");

        assert_eq!(state.end_status(), Some("Reports – KanbanFlow".to_owned()));
    }

    #[test]
    fn ending_a_status_without_page_changes_restores_the_previous_title() {
        let mut state = TitleState::default();
        state.follow_document_title("Board – KanbanFlow");
        state.begin_status("Checking for updates…");

        assert_eq!(state.end_status(), Some("Board – KanbanFlow".to_owned()));
    }

    #[test]
    fn nested_statuses_restore_the_title_only_when_the_last_one_ends() {
        let mut state = TitleState::default();
        state.begin_status("Checking for updates…");
        state.begin_status("Downloading update…");
        state.follow_document_title("");

        assert_eq!(state.end_status(), None);
        assert_eq!(state.end_status(), Some("KanbanFlow".to_owned()));
    }

    #[test]
    fn ending_a_status_that_was_never_shown_keeps_the_base_title() {
        let mut state = TitleState::default();

        assert_eq!(state.end_status(), Some("KanbanFlow".to_owned()));
        assert_eq!(
            state.follow_document_title("Board"),
            Some("Board".to_owned())
        );
    }
}
