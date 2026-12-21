//! Shared widgets for the settings form sections.

use iced::widget::{button, column, row, slider, text};
use iced::{Alignment, Color, Element, Length};

use v1vid_core::model::DsdForm;

use crate::app::{FontEntry, Message};
use crate::typography;

/// Width of one choice in a settings row, wide enough for "跟上次一样".
const OPTION_WIDTH: f32 = 124.0;

/// Label + slider + value, the shape every numeric watermark control uses.
/// The value is committed by the caller's `on_release`, so the canvas is not
/// rebuilt for every intermediate position.
#[allow(clippy::too_many_arguments)]
pub(super) fn slide_row(
    label: &'static str,
    value: String,
    range: std::ops::RangeInclusive<f32>,
    current: f32,
    step: f32,
    on_input: impl Fn(f32) -> Message + 'static,
    on_release: Message,
    label_size: f32,
    hint_size: f32,
    muted: Color,
) -> Element<'static, Message> {
    column![
        label_row(label, value, label_size, hint_size, muted),
        slider(range, current, on_input)
            .on_release(on_release)
            .step(step)
            .width(Length::Fill),
    ]
    .spacing(4)
    .into()
}

pub(super) fn scope(title: &'static str, accent: Color, size: f32) -> Element<'static, Message> {
    text(title)
        .font(typography::ui_font())
        .size(size)
        .color(accent)
        .into()
}

/// One label per form; the converted form never reads as plain native.
pub(super) fn dsd_form_label(form: DsdForm) -> &'static str {
    match form {
        DsdForm::Native => "原生 DSD",
        DsdForm::Converted => "原生 DSD（转换版）",
        DsdForm::Pcm => "PCM",
    }
}

pub(super) fn dsd_max_label(max: u32) -> &'static str {
    match max {
        64 => "DSD64",
        128 => "DSD128",
        256 => "DSD256",
        512 => "DSD512",
        _ => "DSD1024",
    }
}

pub(super) fn label_row(
    label: &'static str,
    hint: impl iced::widget::text::IntoFragment<'static>,
    label_size: f32,
    hint_size: f32,
    muted: Color,
) -> Element<'static, Message> {
    row![
        text(label).font(typography::ui_font()).size(label_size),
        text(hint)
            .font(typography::ui_font())
            .size(hint_size)
            .color(muted),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

pub(super) fn note(
    message: impl iced::widget::text::IntoFragment<'static>,
    size: f32,
    muted: Color,
) -> Element<'static, Message> {
    text(message)
        .font(typography::ui_font())
        .size(size)
        .color(muted)
        .into()
}

pub(super) fn option(
    label: &'static str,
    selected: bool,
    message: Message,
    accent: Color,
    muted: Color,
    size: f32,
) -> Element<'static, Message> {
    choice(
        label,
        selected,
        message,
        accent,
        muted,
        size,
        Length::Fixed(OPTION_WIDTH),
    )
}

/// One search result, rendered in the family it names. A family without Latin
/// glyphs shows tofu for its own name; that is the honest coverage signal and is
/// not something the picker should hide behind a fallback font.
pub(super) fn font_choice(
    entry: &FontEntry,
    selected: bool,
    message: Message,
    accent: Color,
    muted: Color,
    size: f32,
) -> Element<'static, Message> {
    button(
        row![
            text(entry.name.clone())
                .size(size)
                .font(entry.font)
                .width(Length::Fill)
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .on_press(message)
    .width(Length::Fill)
    .padding(8)
    .style(crate::glass::glass_selected(accent, muted, 6.0, selected))
    .into()
}

pub(super) fn choice(
    label: &str,
    selected: bool,
    message: Message,
    accent: Color,
    muted: Color,
    size: f32,
    width: Length,
) -> Element<'static, Message> {
    button(
        text(label.to_string())
            .font(typography::ui_font())
            .size(size),
    )
    .on_press(message)
    .width(width)
    .padding(8)
    .style(crate::glass::glass_selected(accent, muted, 6.0, selected))
    .into()
}
