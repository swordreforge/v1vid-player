//! Band list rows and the selected band's editor (frequency, gain, Q, type,
//! dynamic stage).

use iced::widget::{button, column, container, row, slider, text};
use iced::{Alignment, Background, Border, Color, Element, Length};

use v1vid_core::eq::{DynamicMode, EqBand, FilterKind};

use crate::app::eq::{MAX_FREQ, MIN_FREQ};
use crate::app::view::eq::format::format_freq;
use crate::app::view::eq::{ISO_COLOR, WARNING_COLOR, choice, kind_label, note};
use crate::app::{App, EqMessage, Message};
use crate::typography;

struct SliderStyle {
    label: f32,
    value: f32,
    muted: Color,
    text: Color,
}

pub(super) fn selected_band_editor<'a>(
    app: &'a App,
    accent: Color,
    muted: Color,
    text_color: Color,
) -> Element<'a, Message> {
    let editor = &app.eq_editor;
    let Some(index) = editor.selected else {
        return note(
            "选择一个频段后调整类型、频率、增益和 Q。",
            app.px(typography::LABEL),
            muted,
        );
    };
    let Some(band) = editor.draft.bands.get(index) else {
        return note(
            "选择一个频段后调整类型、频率、增益和 Q。",
            app.px(typography::LABEL),
            muted,
        );
    };
    let rate = if app.player.output_rate == 0 {
        48_000
    } else {
        app.player.output_rate
    };

    let style = SliderStyle {
        label: app.px(typography::LABEL),
        value: app.px(typography::BODY),
        muted,
        text: text_color,
    };

    let solo = editor.solo == Some(index);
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
        .on_press(Message::Eq(EqMessage::ToggleBand(index)))
        .padding(5)
        .style(crate::glass::glass(accent, muted, 5.0)),
        button(
            text(if solo { "取消 SOLO" } else { "SOLO" })
                .font(typography::ui_font())
                .size(style.label)
        )
        .on_press(Message::Eq(EqMessage::Solo(index)))
        .padding(5)
        .style(crate::glass::glass_selected(accent, muted, 5.0, solo)),
        text(if band.enabled {
            "启用中"
        } else {
            "已旁路"
        })
        .font(typography::ui_font())
        .size(app.px(typography::CAPTION))
        .color(muted),
    ]
    .spacing(10)
    .align_y(Alignment::Center);
    if band.dynamic.is_some() {
        header = header.push(
            text("动态")
                .font(typography::ui_font())
                .size(app.px(typography::CAPTION))
                .color(ISO_COLOR),
        );
    }
    if solo {
        header = header.push(
            text("SOLO 只影响试听，不写入 config.json")
                .font(typography::ui_font())
                .size(app.px(typography::CAPTION))
                .color(ISO_COLOR),
        );
    }

    let mut rows = column![header, kind_row(app, index, band, accent, muted)].spacing(7);
    rows = rows.push(slider_row(
        "频率",
        MIN_FREQ.log10()..=MAX_FREQ.log10(),
        band.freq
            .max(MIN_FREQ)
            .log10()
            .clamp(MIN_FREQ.log10(), MAX_FREQ.log10()),
        |value| Message::Eq(EqMessage::BandFreq(value)),
        0.002,
        format_freq(band.freq),
        &style,
    ));
    if band.kind.uses_gain() {
        rows = rows.push(slider_row(
            "增益",
            -24.0..=24.0,
            band.gain_db.clamp(-24.0, 24.0),
            |value| Message::Eq(EqMessage::BandGain(value)),
            0.1,
            format!("{:+.1} dB", band.gain_db),
            &style,
        ));
    }
    rows = rows.push(slider_row(
        "Q",
        -1.0..=1.0,
        band.q.max(0.1).log10().clamp(-1.0, 1.0),
        |value| Message::Eq(EqMessage::BandQ(value)),
        0.005,
        format!("{:.2}", band.q),
        &style,
    ));

    if band.freq > rate as f32 * 0.49 {
        rows = rows.push(note(
            format!(
                "该段 {:+.0} Hz 超过当前输出采样率 {} Hz 的 Nyquist，会被 clamp。",
                band.freq, rate
            ),
            app.px(typography::CAPTION),
            WARNING_COLOR,
        ));
    }

    rows = rows.push(dynamic_editor(app, index, band, accent, muted, text_color));
    rows = rows.push(note(
        "拖动滑条试听，松手保存；类型和动态开关是结构性修改，立即提交。",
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
    _index: usize,
    band: &'a EqBand,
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
            .on_press(Message::Eq(EqMessage::Kind(kind)))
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

fn dynamic_editor<'a>(
    app: &'a App,
    _index: usize,
    band: &'a EqBand,
    accent: Color,
    muted: Color,
    text_color: Color,
) -> Element<'a, Message> {
    let size = app.px(typography::LABEL);
    let Some(dynamic) = band.dynamic.as_ref() else {
        return row![
            text("动态")
                .font(typography::ui_font())
                .size(app.px(typography::CAPTION))
                .width(Length::Fixed(42.0))
                .color(muted),
            button(text("添加动态").font(typography::ui_font()).size(size))
                .on_press(Message::Eq(EqMessage::ToggleDynamic))
                .padding(5)
                .style(crate::glass::glass(accent, muted, 5.0)),
            text("cut/boost，阈值按频段 RMS dBFS")
                .font(typography::ui_font())
                .size(app.px(typography::CAPTION))
                .color(muted),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .into();
    };

    let style = SliderStyle {
        label: app.px(typography::LABEL),
        value: app.px(typography::BODY),
        muted,
        text: text_color,
    };

    let mut header = row![
        text("动态")
            .font(typography::ui_font())
            .size(app.px(typography::CAPTION))
            .width(Length::Fixed(42.0))
            .color(muted),
        choice(
            "Cut",
            dynamic.mode == DynamicMode::Cut,
            Message::Eq(EqMessage::DynamicMode(DynamicMode::Cut)),
            accent,
            muted,
            size,
        ),
        choice(
            "Boost",
            dynamic.mode == DynamicMode::Boost,
            Message::Eq(EqMessage::DynamicMode(DynamicMode::Boost)),
            accent,
            muted,
            size,
        ),
    ]
    .spacing(4)
    .align_y(Alignment::Center);
    header = header.push(
        button(text("关闭动态").font(typography::ui_font()).size(size))
            .on_press(Message::Eq(EqMessage::ToggleDynamic))
            .padding(5)
            .style(crate::glass::glass(accent, muted, 5.0)),
    );

    let mut rows = column![header].spacing(7);
    rows = rows.push(slider_row(
        "阈值",
        -60.0..=0.0,
        dynamic.threshold_db.clamp(-60.0, 0.0),
        |value| Message::Eq(EqMessage::DynamicThreshold(value)),
        0.5,
        format!("{:.1} dB", dynamic.threshold_db),
        &style,
    ));
    rows = rows.push(slider_row(
        "比率",
        1.0..=20.0,
        dynamic.ratio.clamp(1.0, 20.0),
        |value| Message::Eq(EqMessage::DynamicRatio(value)),
        0.1,
        format!("{:.1}:1", dynamic.ratio),
        &style,
    ));
    rows = rows.push(slider_row(
        "范围",
        0.0..=24.0,
        dynamic.range_db.clamp(0.0, 24.0),
        |value| Message::Eq(EqMessage::DynamicRange(value)),
        0.5,
        format!("{:.1} dB", dynamic.range_db),
        &style,
    ));
    rows = rows.push(slider_row(
        "攻击",
        0.5..=200.0,
        dynamic.attack_ms.clamp(0.5, 200.0),
        |value| Message::Eq(EqMessage::DynamicAttack(value)),
        0.5,
        format!("{:.1} ms", dynamic.attack_ms),
        &style,
    ));
    rows = rows.push(slider_row(
        "释放",
        5.0..=2_000.0,
        dynamic.release_ms.clamp(5.0, 2_000.0),
        |value| Message::Eq(EqMessage::DynamicRelease(value)),
        5.0,
        format!("{:.0} ms", dynamic.release_ms),
        &style,
    ));

    let detect = row![
        text("检测 Q")
            .font(typography::ui_font())
            .size(app.px(typography::CAPTION))
            .width(Length::Fixed(42.0))
            .color(muted),
        choice(
            "自动",
            dynamic.detect_q.is_none(),
            Message::Eq(EqMessage::DynamicDetectAuto(true)),
            accent,
            muted,
            size,
        ),
        choice(
            "手动",
            dynamic.detect_q.is_some(),
            Message::Eq(EqMessage::DynamicDetectAuto(false)),
            accent,
            muted,
            size,
        ),
    ]
    .spacing(4)
    .align_y(Alignment::Center);
    rows = rows.push(detect);

    if let Some(q) = dynamic.detect_q {
        rows = rows.push(slider_row(
            "Q",
            0.5..=4.0,
            q.clamp(0.5, 4.0),
            |value| Message::Eq(EqMessage::DynamicDetectQ(value)),
            0.01,
            format!("{q:.2}"),
            &style,
        ));
    } else {
        rows = rows.push(note(
            "自动：检测 Q 跟随频段 Q，最高 1.0。",
            app.px(typography::CAPTION),
            muted,
        ));
    }

    rows.into()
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
            .on_release(Message::Eq(EqMessage::BandCommit))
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
    band: &EqBand,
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
        text(format!("{:+.1} dB", band.gain_db))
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

    if band.dynamic.is_some() {
        cells = cells.push(
            text("DYN")
                .font(typography::ui_font())
                .size(size)
                .color(accent),
        );
    }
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
    .on_press(Message::Eq(EqMessage::ToggleBand(index)))
    .width(Length::Fixed(38.0))
    .padding([3, 4])
    .style(crate::glass::glass(accent, muted, 5.0));

    let select = button(cells)
        .on_press(Message::Eq(EqMessage::SelectBand(index)))
        .width(Length::Fill)
        .padding([4, 6])
        .style(crate::glass::glass_selected(accent, muted, 5.0, selected));

    row![toggle, select]
        .spacing(4)
        .align_y(Alignment::Center)
        .into()
}
