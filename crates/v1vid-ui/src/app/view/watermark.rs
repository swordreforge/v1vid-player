//! The watermark layer itself: a canvas above the window material and below
//! the page content.
//!
//! Full-bleed pages are excluded on purpose. The wall is a mosaic of covers
//! and the stage is a scene shader, so neither has a background the mark
//! belongs on. In wallpaper mode the ordinary pages still paint the UI
//! background, so the mark belongs there too; only `View::Wallpaper` (the
//! `壁纸` tab, which exists to show the desktop through) keeps its clear
//! surface and input region.

use iced::widget::canvas;
use iced::{Element, Length};

use crate::ui_theme;
use crate::watermark::WatermarkProgram;

use super::super::{App, Message, View};

impl App {
    pub(crate) fn watermark_layer(&self) -> Option<Element<'_, Message>> {
        if !self.watermark.draws() {
            return None;
        }
        if matches!(self.view, View::Wallpaper | View::Stage | View::Library) {
            return None;
        }
        if self.watermark.kind == crate::watermark::WatermarkKind::Image
            && self.watermark_image.is_none()
        {
            // A configured but unreadable image already has a notice; an empty
            // full-window canvas would only add a layer that draws nothing.
            return None;
        }

        let color = self
            .watermark
            .color
            .as_deref()
            .and_then(ui_theme::parse_color)
            .unwrap_or_else(|| self.text_color());

        Some(
            canvas::Canvas::new(WatermarkProgram {
                config: &self.watermark,
                color,
                font: self.watermark_font,
                image: self.watermark_image.as_ref(),
                cache: &self.watermark_cache,
            })
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
        )
    }

    /// Why the configured image is not drawn, for the settings page.
    pub(crate) fn watermark_notice(&self) -> Option<&str> {
        self.watermark_notice.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::WindowMode;
    use crate::watermark::WatermarkConfig;

    fn app() -> App {
        let mut app = App::default();
        app.watermark = WatermarkConfig {
            enabled: true,
            ..WatermarkConfig::default()
        };
        app.watermark_draft = app.watermark.clone();
        app
    }

    #[test]
    fn wallpaper_mode_keeps_the_mark_except_on_the_wallpaper_tab() {
        let mut app = app();
        app.window_mode = WindowMode::Wallpaper;

        // Wallpaper mode paints the UI background on ordinary pages, so the
        // mark belongs there just like in window mode.
        app.view = View::Player;
        assert!(app.watermark_layer().is_some());

        // The 壁纸 tab is the one page that exists to show the desktop through
        // a clear surface; it must not gain a mark (or an input region).
        app.view = View::Wallpaper;
        assert!(app.watermark_layer().is_none());
    }
}
