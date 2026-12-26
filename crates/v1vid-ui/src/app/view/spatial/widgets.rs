//! Shared spatial card widgets and status line builders.

use super::*;

pub(super) fn hrtf_status(editor: &SpatialEditor, muted: Color) -> (String, Color) {
    if editor.hrtf_loading {
        return ("HRTF 加载中…".into(), muted);
    }
    if let Some(error) = &editor.hrtf_error {
        return (
            format!("HRTF 加载失败：{error}（保留当前 HRTF）"),
            WARNING_COLOR,
        );
    }
    if let Some(error) = &editor.status.hrtf_error {
        return (format!("HRTF 错误：{error}（HRTF 已旁路）"), WARNING_COLOR);
    }
    if editor.status.hrtf_loaded
        && let Some(info) = &editor.status.hrtf_info
    {
        return (
            format!(
                "已加载 {} · 文件 {:.1} kHz → 流 {:.1} kHz · {} taps · {} 个方向",
                info.source,
                info.source_rate as f32 / 1_000.0,
                info.stream_rate as f32 / 1_000.0,
                info.filter_len,
                info.measurements
            ),
            muted,
        );
    }
    (
        "未加载（启用内置配置时自动加载；自定义 SOFA 需点击导入）".into(),
        muted,
    )
}

pub(super) fn crossfeed_label(preset: CrossfeedPreset) -> &'static str {
    match preset {
        CrossfeedPreset::Off => "关",
        CrossfeedPreset::Weak => "弱",
        CrossfeedPreset::Strong => "强",
        CrossfeedPreset::Custom => "自定义",
    }
}

pub(super) fn ir_status(editor: &SpatialEditor, muted: Color) -> (String, Color) {
    if editor.ir_loading {
        return ("加载中…".into(), muted);
    }
    if let Some(error) = &editor.ir_error {
        return (format!("导入失败：{error}"), WARNING_COLOR);
    }
    if let Some(error) = &editor.status.ir_error {
        return (format!("IR 错误：{error}（房间校正已旁路）"), WARNING_COLOR);
    }
    if editor.status.ir_loaded
        && let Some(info) = &editor.status.ir_info
    {
        let mut line = format!(
            "已加载 {:.1} kHz · {} 声道 · {:.2} s",
            info.sample_rate as f32 / 1_000.0,
            info.channels,
            info.duration_ms / 1_000.0
        );
        if let Some(convolution) = editor.convolution()
            && convolution.normalize
        {
            line.push_str(&format!(
                " · 峰值归一化 {:+.1} dB",
                info.normalized_peak_gain_db
            ));
        }
        if !editor.ir_path_input.trim().is_empty() && editor.ir_path_input.trim() != info.path {
            line.push_str("（输入路径尚未导入）");
        }
        return (line, muted);
    }
    if let Some(path) = &editor.status.ir_path
        && !path.is_empty()
    {
        return ("路径已配置但未加载（房间校正已旁路）".into(), WARNING_COLOR);
    }
    ("未加载".into(), muted)
}

pub(super) fn card<'a>(rows: Vec<Element<'a, Message>>) -> Element<'a, Message> {
    container(column(rows).spacing(7))
        .width(Length::Fill)
        .padding(12)
        .style(move |_| container::Style {
            background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.03))),
            border: Border {
                radius: 10.0.into(),
                width: 1.0,
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.08),
            },
            ..container::Style::default()
        })
        .into()
}

pub(super) fn choice<'a>(
    label: &'a str,
    selected: bool,
    message: Message,
    accent: Color,
    muted: Color,
    size: f32,
) -> Element<'a, Message> {
    eq_choice(label, selected, message, accent, muted, size)
}

pub(super) fn chip<'a>(
    label: &'a str,
    selected: bool,
    message: Option<Message>,
    accent: Color,
    muted: Color,
    size: f32,
) -> Element<'a, Message> {
    button(text(label).font(typography::ui_font()).size(size))
        .on_press_maybe(message)
        .padding([5, 10])
        .style(crate::glass::glass_selected(accent, muted, 6.0, selected))
        .into()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn slider_row<'a>(
    app: &'a App,
    label: &'a str,
    range: std::ops::RangeInclusive<f32>,
    value: f32,
    on_input: impl Fn(f32) -> Message + 'a,
    step: f32,
    display: String,
    accent: Color,
    muted: Color,
    text_color: Color,
) -> Element<'a, Message> {
    let _ = accent;
    row![
        text(label)
            .font(typography::ui_font())
            .size(app.px(typography::LABEL))
            .width(Length::Fixed(86.0))
            .color(muted),
        slider(range, value, on_input)
            .on_release(Message::Spatial(SpatialMessage::Commit))
            .step(step)
            .width(Length::Fill),
        text(display)
            .font(typography::ui_font())
            .size(app.px(typography::BODY))
            .width(Length::Fixed(82.0))
            .color(text_color),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

pub(super) fn legend_line<'a>(
    color: Color,
    label: String,
    size: f32,
    text_color: Color,
) -> Element<'a, Message> {
    row![
        container("")
            .width(Length::Fixed(18.0))
            .height(Length::Fixed(3.0))
            .style(move |_| container::Style {
                background: Some(Background::Color(color)),
                border: Border {
                    radius: 1.5.into(),
                    ..Border::default()
                },
                ..container::Style::default()
            }),
        text(label)
            .font(typography::ui_font())
            .size(size)
            .color(text_color),
    ]
    .spacing(6)
    .align_y(Alignment::Center)
    .into()
}
