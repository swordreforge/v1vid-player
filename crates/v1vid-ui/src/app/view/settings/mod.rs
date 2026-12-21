//! General settings page.
//!
//! Kept as a form like the device page: the top bar floats and the body sits
//! below its inset, so both non-full-bleed pages read the same way.
//!
//! Sections are split into sibling modules by concern; all sections build the
//! same `rows` vector in the original display order.

mod appearance;
mod audio;
mod form;
mod lyrics;
mod themes;
mod window;

use iced::widget::{column, row, scrollable, text};
use iced::{Alignment, Color, Element, Length};

use crate::app::{App, Message};
use crate::typography;

impl App {
    pub(crate) fn settings_page_owned(&self) -> Element<'static, Message> {
        let accent = self.accent();
        let muted = self.muted();
        let warning = Color::from_rgb(1.0, 0.62, 0.35);

        let mut rows: Vec<Element<'static, Message>> = vec![
            row![
                text("设置")
                    .font(typography::ui_font())
                    .size(self.px(typography::HEADING))
                    .color(accent),
                text("常规")
                    .font(typography::ui_font())
                    .size(self.px(typography::LABEL))
                    .color(muted),
            ]
            .spacing(12)
            .align_y(Alignment::Center)
            .into(),
        ];

        window::push(self, accent, muted, &mut rows);
        appearance::push(self, accent, muted, &mut rows);
        audio::push(self, accent, muted, &mut rows);
        themes::push(self, accent, muted, warning, &mut rows);
        lyrics::push(self, accent, muted, &mut rows);

        scrollable(column(rows).spacing(10))
            .height(Length::Fill)
            .into()
    }
}
