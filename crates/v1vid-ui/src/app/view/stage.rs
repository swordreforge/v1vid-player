//! Lyrics stage page: the canvas and what feeds it.
//!
//! The page owns no animation state yet. It hands the current line and cursor
//! to the canvas, which caches the measured layout between frames.

use iced::widget::canvas;
use iced::{Element, Length};

use super::super::{App, Message};

impl App {
    pub(crate) fn stage_page(&self) -> Element<'_, Message> {
        let position_ms = self.display_position() as i64;
        let cursor = self.stage.cursor(position_ms);
        let line = cursor.and_then(|cursor| self.stage.line(cursor.line_index));

        canvas(crate::stage::render::StageProgram {
            line,
            cursor,
            scene: self.stage.scene(),
            font: self.default_font,
            accent: self.accent(),
            muted: self.muted(),
            background: self.background(),
            scale: self.text_scale.factor(),
        })
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }
}
