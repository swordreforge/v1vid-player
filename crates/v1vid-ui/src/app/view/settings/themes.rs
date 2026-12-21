//! Font display, UI theme and watermark settings.

use iced::widget::{button, column, row, text, text_input};
use iced::{Alignment, Color, Element, Length};

use crate::app::view::settings::form::{choice, label_row, note, option, scope, slide_row};
use crate::app::{App, Message, WatermarkMessage};
use crate::typography;
use crate::watermark::WatermarkKind;

pub(super) fn push(
    state: &App,
    accent: Color,
    muted: Color,
    warning: Color,
    rows: &mut Vec<Element<'static, Message>>,
) {
    rows.push(scope("字体", accent, state.px(typography::TITLE)));
    rows.push(
        row![
            text("界面字体")
                .font(typography::ui_font())
                .size(state.px(typography::BODY)),
            text(
                state
                    .font_family
                    .as_deref()
                    .unwrap_or("跟随系统默认")
                    .to_string(),
            )
            .size(state.px(typography::SUBTITLE))
            .font(
                state
                    .font_family
                    .as_deref()
                    .map(|name| state.font_for(name))
                    .unwrap_or(iced::Font::DEFAULT)
            )
            .color(muted),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .into(),
    );
    rows.push(
        row![option(
            "跟随系统",
            state.font_family.is_none(),
            Message::SelectFont(None),
            accent,
            muted,
            state.px(typography::LABEL),
        ),]
        .spacing(6)
        .align_y(Alignment::Center)
        .into(),
    );

    rows.push(scope("主题", accent, state.px(typography::TITLE)));
    rows.push(label_row(
        "界面主题",
        "只改 UI 的颜色与表面材质，不碰场景 shader 与壁纸层",
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));

    let current = match (state.ui_theme_name(), state.ui_theme_source()) {
        (Some(name), Some(source)) => format!("{name} · {source}"),
        _ => "默认（封面取色）".to_string(),
    };
    rows.push(
        row![
            text(current)
                .font(typography::ui_font())
                .size(state.px(typography::LABEL))
                .color(muted)
                .width(Length::Fill),
            button(
                text("重新扫描")
                    .font(typography::ui_font())
                    .size(state.px(typography::LABEL))
            )
            .on_press(Message::ReloadUiThemes)
            .padding(6)
            .style(crate::glass::glass(accent, muted, 6.0)),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .into(),
    );

    let mut themes: Vec<Element<'static, Message>> = vec![choice(
        "默认（封面取色）",
        state.ui_theme_file().is_none(),
        Message::SelectUiTheme(None),
        accent,
        muted,
        state.px(typography::LABEL),
        Length::Fill,
    )];
    for name in state.ui_theme_files() {
        themes.push(choice(
            name.as_str(),
            state.ui_theme_file() == Some(name.as_str()),
            Message::SelectUiTheme(Some(name.clone())),
            accent,
            muted,
            state.px(typography::LABEL),
            Length::Fill,
        ));
    }
    rows.push(column(themes).spacing(2).into());
    rows.push(note(
        format!(
            "主题文件放在 {}；未知字段和更高版本会被拒绝，当前主题保持生效。",
            v1vid_core::paths::data_dir().join("themes").display()
        ),
        state.px(typography::CAPTION),
        muted,
    ));
    if let Some(error) = state.ui_theme_error() {
        rows.push(note(
            format!("主题未加载：{error}"),
            state.px(typography::CAPTION),
            warning,
        ));
    }

    rows.push(scope("水印", accent, state.px(typography::TITLE)));
    rows.push(label_row(
        "显示",
        "文字或图像；封面墙、舞台和「壁纸」页不绘制",
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(
        row![
            option(
                "关",
                !state.watermark_draft.enabled,
                Message::Watermark(WatermarkMessage::Enabled(false)),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
            option(
                "开",
                state.watermark_draft.enabled,
                Message::Watermark(WatermarkMessage::Enabled(true)),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
        ]
        .spacing(6)
        .into(),
    );
    rows.push(label_row(
        "类型",
        "文字按字体绘制；图像按窗口宽的百分比缩放",
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(
        row![
            option(
                WatermarkKind::Text.label(),
                state.watermark_draft.kind == WatermarkKind::Text,
                Message::Watermark(WatermarkMessage::Kind(WatermarkKind::Text)),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
            option(
                WatermarkKind::Image.label(),
                state.watermark_draft.kind == WatermarkKind::Image,
                Message::Watermark(WatermarkMessage::Kind(WatermarkKind::Image)),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
        ]
        .spacing(6)
        .into(),
    );

    rows.push(label_row(
        "内容",
        "单值按原样；分组用 ; 分隔，引号包住整项可保留分号",
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(
        row![
            option(
                "单值",
                !state.watermark_draft.group,
                Message::Watermark(WatermarkMessage::Group(false)),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
            option(
                "分组",
                state.watermark_draft.group,
                Message::Watermark(WatermarkMessage::Group(true)),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
        ]
        .spacing(6)
        .into(),
    );
    rows.push(note(
            "分组只在重复模式生效，单个模式取第一项。只有 ASCII ; 会分割；全角 ；、Windows 路径的反斜杠都按原样保留。最多 64 条文字或 16 张图像。",
            state.px(typography::CAPTION),
            muted,
        ));

    if state.watermark_draft.kind == WatermarkKind::Text {
        rows.push(
            text_input("水印文字（分组时用 ; 分隔）", &state.watermark_draft.text)
                .font(typography::ui_font())
                .on_input(|text| Message::Watermark(WatermarkMessage::Text(text)))
                .on_submit(Message::Watermark(WatermarkMessage::Commit))
                .padding(8)
                .into(),
        );
        rows.push(
            text_input(
                "字体族（留空跟随界面）",
                state.watermark_draft.font.as_deref().unwrap_or(""),
            )
            .font(typography::ui_font())
            .on_input(|font| Message::Watermark(WatermarkMessage::Font(font)))
            .on_submit(Message::Watermark(WatermarkMessage::Commit))
            .padding(8)
            .into(),
        );
        rows.push(
            text_input(
                "颜色（#rrggbb，留空跟随主题文字色）",
                state.watermark_draft.color.as_deref().unwrap_or(""),
            )
            .font(typography::ui_font())
            .on_input(|color| Message::Watermark(WatermarkMessage::Color(color)))
            .on_submit(Message::Watermark(WatermarkMessage::Commit))
            .padding(8)
            .into(),
        );
        rows.push(slide_row(
            "字号",
            format!("{:.0}px", state.watermark_draft.size),
            8.0..=240.0,
            state.watermark_draft.size,
            1.0,
            |size| Message::Watermark(WatermarkMessage::Size(size)),
            Message::Watermark(WatermarkMessage::Commit),
            state.px(typography::BODY),
            state.px(typography::CAPTION),
            muted,
        ));
    } else {
        rows.push(
            text_input(
                "图像路径（分组时用 ; 分隔）",
                state.watermark_draft.image.as_deref().unwrap_or(""),
            )
            .font(typography::ui_font())
            .on_input(|path| Message::Watermark(WatermarkMessage::Image(path)))
            .on_submit(Message::Watermark(WatermarkMessage::Commit))
            .padding(8)
            .into(),
        );
        rows.push(slide_row(
            "图像宽度",
            format!("{:.0}% 窗口宽", state.watermark_draft.image_scale * 100.0),
            0.05..=1.0,
            state.watermark_draft.image_scale,
            0.01,
            |scale| Message::Watermark(WatermarkMessage::Scale(scale)),
            Message::Watermark(WatermarkMessage::Commit),
            state.px(typography::BODY),
            state.px(typography::CAPTION),
            muted,
        ));
    }
    if let Some(notice) = state.watermark_notice() {
        rows.push(note(
            notice.to_string(),
            state.px(typography::CAPTION),
            warning,
        ));
    }

    rows.push(slide_row(
        "不透明度",
        format!("{:.0}%", state.watermark_draft.opacity * 100.0),
        0.0..=0.6,
        state.watermark_draft.opacity,
        0.01,
        |opacity| Message::Watermark(WatermarkMessage::Opacity(opacity)),
        Message::Watermark(WatermarkMessage::Commit),
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(slide_row(
        "倾斜角度",
        format!("{:.0}°", state.watermark_draft.angle),
        -90.0..=90.0,
        state.watermark_draft.angle,
        1.0,
        |angle| Message::Watermark(WatermarkMessage::Angle(angle)),
        Message::Watermark(WatermarkMessage::Commit),
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(slide_row(
        "水平间距",
        format!("{:.0}px", state.watermark_draft.spacing[0]),
        40.0..=800.0,
        state.watermark_draft.spacing[0],
        1.0,
        |spacing| Message::Watermark(WatermarkMessage::SpacingX(spacing)),
        Message::Watermark(WatermarkMessage::Commit),
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(slide_row(
        "垂直间距",
        format!("{:.0}px", state.watermark_draft.spacing[1]),
        40.0..=800.0,
        state.watermark_draft.spacing[1],
        1.0,
        |spacing| Message::Watermark(WatermarkMessage::SpacingY(spacing)),
        Message::Watermark(WatermarkMessage::Commit),
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(label_row(
        "排布",
        "单个按位置放置；重复按间距铺满窗口",
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(
        row![
            option(
                "单个",
                !state.watermark_draft.repeat,
                Message::Watermark(WatermarkMessage::Repeat(false)),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
            option(
                "重复",
                state.watermark_draft.repeat,
                Message::Watermark(WatermarkMessage::Repeat(true)),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
        ]
        .spacing(6)
        .into(),
    );
    rows.push(slide_row(
        "水平位置",
        format!("{:.0}%", state.watermark_draft.position[0] * 100.0),
        0.0..=1.0,
        state.watermark_draft.position[0],
        0.01,
        |position| Message::Watermark(WatermarkMessage::PositionX(position)),
        Message::Watermark(WatermarkMessage::Commit),
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(slide_row(
        "垂直位置",
        format!("{:.0}%", state.watermark_draft.position[1] * 100.0),
        0.0..=1.0,
        state.watermark_draft.position[1],
        0.01,
        |position| Message::Watermark(WatermarkMessage::PositionY(position)),
        Message::Watermark(WatermarkMessage::Commit),
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(note(
            "滑条松开后应用；重复模式下位置是网格相位。绘制在播放、专辑详情和表单页；封面墙、舞台与「壁纸」页不绘制。",
            state.px(typography::CAPTION),
            muted,
        ));
}
