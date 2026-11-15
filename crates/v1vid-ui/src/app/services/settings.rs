//! Settings-page actions: persisting UI-only preferences.

use super::super::{App, View, save_default_view};

impl App {
    /// Stores the cold-start page. `None` restores "follow the last page".
    pub(crate) fn set_default_view(&mut self, view: Option<View>) {
        save_default_view(view);
        self.default_view = view;
        self.status = match view {
            Some(view) => format!("冷启动页面：{}", view.label()),
            None => "冷启动页面：跟上次一样".into(),
        };
    }
}
