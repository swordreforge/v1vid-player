//! Clipboard actions shared by path displays in the UI.

use iced::Task;

use crate::app::{App, Message};

impl App {
    /// Copies `path` to the system clipboard and records a short status line.
    pub(crate) fn copy_path(&mut self, path: String) -> Task<Message> {
        self.set_status(format!("已复制路径：{path}"));
        iced::clipboard::write(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_path_records_status_and_produces_clipboard_task() {
        let mut app = App::default();
        let task = app.copy_path("/music/Album/01.flac".into());
        drop(task);
        assert!(
            app.status.contains("/music/Album/01.flac"),
            "{}",
            app.status
        );
    }
}
