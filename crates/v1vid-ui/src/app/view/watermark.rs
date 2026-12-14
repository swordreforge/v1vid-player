//! The watermark layer itself: a canvas above the window material and below
//! the page content.
//!
//! Full-bleed pages are excluded on purpose. The wall is a mosaic of covers,
//! the stage is a scene shader, and wallpaper mode must keep its transparent
//! surface and input region; none of them has a background the mark belongs on.

use iced::widget::canvas;
use iced::{Element, Length};

use crate::ui_theme;
use crate::watermark::WatermarkProgram;

use super::super::{App, Message, View, WindowMode};

impl App {
    pub(crate) fn watermark_layer(&self) -> Option<Element<'_, Message>> {
        if self.window_mode == WindowMode::Wallpaper || !self.watermark.draws() {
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
