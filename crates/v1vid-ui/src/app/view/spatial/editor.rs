//! Static per-channel band list and selected-band editor for the spatial
//! advanced view.

use iced::widget::{button, column, container, row, slider, text};
use iced::{Alignment, Background, Border, Color, Element, Length};

use v1vid_core::eq::FilterKind;
use v1vid_core::spatial::SpatialEqBand;

use crate::app::eq::{MAX_FREQ, MIN_FREQ};
use crate::app::view::eq::format::format_freq;
use crate::app::view::eq::{WARNING_COLOR, kind_label};
use crate::app::view::spatial::format::format_gain;
use crate::app::{App, Message, SpatialMessage};
use crate::typography;

struct SliderStyle {
    label: f32,
    value: f32,
    muted: Color,
    text: Color,
}

pub(super) fn selected_spatial_band_editor<'a>(
    app: &'a App,
    accent: Color,
    muted: Color,
    text_color: Color,
) -> Element<'a, Message> {
    let editor = &app.spatial_editor;
    let Some(index) = editor.selected_band else {
        return note(
            "选择一个频段后调整类型、频率、增益和 Q。",
            app.px(typography::LABEL),
            muted,
        );
    };
    let Some(band) = editor.channel_bands().get(index) else {
        return note(
            "选择一个频段后调整类型、频率、增益和 Q。",
            app.px(typography::LABEL),
            muted,
        );
    };
    let rate = editor.rate;

    let style = SliderStyle {
        label: app.px(typography::LABEL),
        value: app.px(typography::BODY),
        muted,
        text: text_color,
    };

    let mut header = row![
        text(format!("#{:02}  {}", index + 1, kind_label(band.kind)))
            .font(typography::ui_font())
            .size(app.px(typography::TITLE))
            .color(text_color),
        button(
            text(if band.enabled { "旁路" } else { "启用" })
                .font(typography::ui_font())
                .size(style.label)
        )
        .on_press(Message::Spatial(SpatialMessage::ToggleBand(index)))
        .padding(5)
        .style(crate::glass::glass(accent, muted, 5.0)),
        text(if band.enabled {
            "启用中"
        } else {
            "已旁路"
        })
        .font(typography::ui_font())
        .size(app.px(typography::CAPTION))
        .color(muted),
        text(editor.channel.role_label())
            .font(typography::ui_font())
            .size(app.px(typography::CAPTION))
            .color(muted),
    ]
    .spacing(10)
    .align_y(Alignment::Center);

    if band.freq > rate * 0.49 {
        header = header.push(
            text("高于当前流率 Nyquist，会被 clamp")
                .font(typography::ui_font())
                .size(app.px(typography::CAPTION))
                .color(WARNING_COLOR),
        );
    }

    let mut rows = column![header, kind_row(app, band, accent, muted)].spacing(7);
    rows = rows.push(slider_row(
        "频率",
        MIN_FREQ.log10()..=MAX_FREQ.log10(),
        band.freq
            .max(MIN_FREQ)
            .log10()
            .clamp(MIN_FREQ.log10(), MAX_FREQ.log10()),
        |value| Message::Spatial(SpatialMessage::BandFreq(value)),
        0.002,
        format_freq(band.freq),
        &style,
    ));
    if band.kind.uses_gain() {
        rows = rows.push(slider_row(
            "增益",
            -24.0..=24.0,
            band.gain_db.clamp(-24.0, 24.0),
            |value| Message::Spatial(SpatialMessage::BandGain(value)),
            0.1,
            format_gain(band.gain_db),
            &style,
        ));
    }
    rows = rows.push(slider_row(
        "Q",
        -1.0..=1.0,
        band.q.max(0.1).log10().clamp(-1.0, 1.0),
        |value| Message::Spatial(SpatialMessage::BandQ(value)),
        0.005,
        format!("{:.2}", band.q),
        &style,
    ));
    rows = rows.push(note(
        "空间 EQ 首版只做静态段；拖动试听，松手保存，类型/开关/增删立即提交。",
        app.px(typography::CAPTION),
        muted,
    ));

    container(rows)
        .width(Length::Fill)
        .padding(10)
        .style(move |_| container::Style {
            background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.03))),
            border: Border {
                radius: 8.0.into(),
                width: 1.0,
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.06),
            },
            ..container::Style::default()
        })
        .into()
}

fn kind_row<'a>(
    app: &'a App,
    band: &SpatialEqBand,
    accent: Color,
    muted: Color,
) -> Element<'a, Message> {
    let size = app.px(typography::LABEL);
    let mut kinds = row![
        text("类型")
            .font(typography::ui_font())
            .size(app.px(typography::CAPTION))
            .width(Length::Fixed(42.0))
            .color(muted)
    ]
    .spacing(4)
    .align_y(Alignment::Center);

    for kind in [
        FilterKind::Peaking,
        FilterKind::LowShelf,
        FilterKind::HighShelf,
        FilterKind::LowPass,
        FilterKind::HighPass,
        FilterKind::BandPass,
        FilterKind::Notch,
        FilterKind::AllPass,
    ] {
        kinds = kinds.push(
            button(
                text(kind_label(kind))
                    .font(typography::ui_font())
                    .size(size),
            )
            .on_press(Message::Spatial(SpatialMessage::BandKind(kind)))
            .padding([3, 6])
            .style(crate::glass::glass_selected(
                accent,
                muted,
                5.0,
                band.kind == kind,
            )),
        );
    }
    kinds.into()
}

fn slider_row<'a>(
    label: &'a str,
    range: std::ops::RangeInclusive<f32>,
    value: f32,
    message: fn(f32) -> Message,
    step: f32,
    display: String,
    style: &SliderStyle,
) -> Element<'a, Message> {
    row![
        text(label)
            .font(typography::ui_font())
            .size(style.label)
            .width(Length::Fixed(42.0))
            .color(style.muted),
        slider(range, value, message)
            .on_release(Message::Spatial(SpatialMessage::Commit))
            .step(step)
            .width(Length::Fill),
        text(display)
            .font(typography::ui_font())
            .size(style.value)
            .width(Length::Fixed(82.0))
            .color(style.text),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

pub(super) struct BandRowStyle {
    pub(super) accent: Color,
    pub(super) muted: Color,
    pub(super) text: Color,
    pub(super) sample_rate: f32,
    pub(super) size: f32,
}

pub(super) fn band_row<'a>(
    index: usize,
    band: &SpatialEqBand,
    selected: bool,
    style: &BandRowStyle,
) -> Element<'a, Message> {
    let accent = style.accent;
    let muted = style.muted;
    let size = style.size;
    let color = if band.enabled { style.text } else { muted };
    let mut cells = row![
        text(format!("#{:02}", index + 1))
            .font(typography::ui_font())
            .size(size)
            .width(Length::Fixed(34.0))
            .color(color),
        text(kind_label(band.kind))
            .font(typography::ui_font())
            .size(size)
            .width(Length::Fixed(64.0))
            .color(color),
        text(format_freq(band.freq))
            .font(typography::ui_font())
            .size(size)
            .width(Length::Fixed(86.0))
            .color(color),
        text(format_gain(band.gain_db))
            .font(typography::ui_font())
            .size(size)
            .width(Length::Fixed(74.0))
            .color(color),
        text(format!("Q {:.2}", band.q))
            .font(typography::ui_font())
            .size(size)
            .width(Length::Fixed(74.0))
            .color(color),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    if !band.enabled {
        cells = cells.push(
            text("旁路")
                .font(typography::ui_font())
                .size(size)
                .color(muted),
        );
    }
    if band.freq > style.sample_rate * 0.49 {
        cells = cells.push(
            text("Nyquist")
                .font(typography::ui_font())
                .size(size)
                .color(WARNING_COLOR),
        );
    }
    let toggle = button(
        text(if band.enabled { "ON" } else { "OFF" })
            .font(typography::ui_font())
            .size(size)
            .color(if band.enabled { accent } else { muted }),
    )
    .on_press(Message::Spatial(SpatialMessage::ToggleBand(index)))
    .width(Length::Fixed(38.0))
    .padding([3, 4])
    .style(crate::glass::glass(accent, muted, 5.0));

    let select = button(cells)
        .on_press(Message::Spatial(SpatialMessage::SelectBand(index)))
        .width(Length::Fill)
        .padding([4, 6])
        .style(crate::glass::glass_selected(accent, muted, 5.0, selected));

    row![toggle, select]
        .spacing(4)
        .align_y(Alignment::Center)
        .into()
}

fn note<'a>(message: impl Into<String>, size: f32, color: Color) -> Element<'a, Message> {
    text(message.into())
        .font(typography::ui_font())
        .size(size)
        .color(color)
        .into()
}
