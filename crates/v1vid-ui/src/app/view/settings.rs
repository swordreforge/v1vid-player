//! General settings page.
//!
//! Kept as a form like the device page: the top bar floats and the body sits
//! below its inset, so both non-full-bleed pages read the same way.

use iced::widget::{button, column, row, scrollable, text};
use iced::{Alignment, Color, Element, Length};

use super::super::{App, Message, View};

/// Width of one choice in a settings row, wide enough for "跟上次一样".
const OPTION_WIDTH: f32 = 124.0;

impl App {
    pub(crate) fn settings_page(&self) -> Element<'_, Message> {
        let accent = self.accent();
        let muted = self.muted();

        let mut rows: Vec<Element<'_, Message>> = vec![
            row![
                text("设置").size(24).color(accent),
                text("常规").size(12).color(muted),
            ]
            .spacing(12)
            .align_y(Alignment::Center)
            .into(),
            text("主窗口").size(16).color(accent).into(),
            row![
                text("冷启动默认页面").size(13),
                text("打开主窗口时停在哪一页").size(11).color(muted),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        ];

        let mut choices: Vec<Element<'_, Message>> = vec![choice(
            "跟上次一样",
            self.default_view.is_none(),
            None,
            accent,
            muted,
        )];

        for view in [View::Player, View::Library, View::Device, View::Settings] {
            choices.push(choice(
                view.label(),
                self.default_view == Some(view),
                Some(view),
                accent,
                muted,
            ));
        }

        rows.push(row(choices).spacing(6).into());
        rows.push(
            column![
                text("「跟上次一样」记住最后停留的页面；固定页面则每次冷启动都从这里开始。")
                    .size(11)
                    .color(muted),
                text("设置写入 ui.json，歌词悬浮层不受影响。")
                    .size(11)
                    .color(muted),
            ]
            .spacing(4)
            .into(),
        );

        scrollable(column(rows).spacing(10))
            .height(Length::Fill)
            .into()
    }
}

fn choice<'a>(
    label: &'a str,
    selected: bool,
    view: Option<View>,
    accent: Color,
    muted: Color,
) -> Element<'a, Message> {
    button(text(label).size(12))
        .on_press(Message::SetDefaultView(view))
        .width(Length::Fixed(OPTION_WIDTH))
        .padding(8)
        .style(crate::glass::glass_selected(accent, muted, 6.0, selected))
        .into()
}
