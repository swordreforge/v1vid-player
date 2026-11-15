//! Settings-page actions: persisting UI-only preferences.

use super::super::{App, View, save_default_view, save_natural_scroll};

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

    /// Stores the wheel gesture direction; the wall and lyric handlers read it
    /// through `scroll_sign` on the next wheel event.
    pub(crate) fn set_natural_scroll(&mut self, enabled: bool) {
        save_natural_scroll(enabled);
        self.natural_scroll = enabled;
        self.status = if enabled {
            "滚动手势：自然".into()
        } else {
            "滚动手势：传统".into()
        };
    }

    /// `-1.0` when the custom gestures should follow the fingers.
    pub(crate) fn scroll_sign(&self) -> f32 {
        if self.natural_scroll { -1.0 } else { 1.0 }
    }
}
