//! Lyrics fallback, installed-font picker and text-size settings.

use iced::widget::{button, column, row, text, text_input};
use iced::{Alignment, Color, Element, Length};

use crate::app::view::settings::form::{font_choice, label_row, note, option, scope};
use crate::app::{App, Message, TextScale};
use crate::typography;

/// The font list is filtered by name; showing every match would make the page
/// thousands of pixels tall, so a narrower query is the way to reach the rest.
const FONT_RESULTS: usize = 24;

pub(super) fn push(
    state: &App,
    accent: Color,
    muted: Color,
    rows: &mut Vec<Element<'static, Message>>,
) {
    rows.push(scope("歌词", accent, state.px(typography::TITLE)));
    rows.push(label_row(
        "兜底服务",
        "内置歌词源找不到时，再问一个 Meting 兼容地址",
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(
        row![
            text_input("https://example.com/meting/", &state.meting_url)
                .font(typography::ui_font())
                .on_input(Message::MetingUrlChanged)
                .on_submit(Message::MetingUrlCommit)
                .padding(8)
                .width(Length::Fill),
            button(
                text("保存")
                    .font(typography::ui_font())
                    .size(state.px(typography::TITLE))
            )
            .on_press(Message::MetingUrlCommit)
            .padding(8)
            .style(crate::glass::glass(accent, muted, 6.0)),
        ]
        .spacing(6)
        .align_y(Alignment::Center)
        .into(),
    );
    rows.push(note(
            "留空即关闭。留空后本地与内置源仍然照常使用，只是不再多问一层；             自部署时填自己的地址，公共实例可能随时失效。",
            state.px(typography::CAPTION),
            muted,
        ));

    rows.push(
        text_input("搜索已安装字体", &state.font_query)
            .font(typography::ui_font())
            .on_input(Message::FontQueryChanged)
            .padding(8)
            .into(),
    );

    if !state.fonts_loaded {
        rows.push(note(
            "正在读取已安装字体…",
            state.px(typography::CAPTION),
            muted,
        ));
    } else if state.font_families.is_empty() {
        rows.push(note(
            "没有读取到已安装字体（需要 fontconfig 的 fc-list）",
            state.px(typography::CAPTION),
            muted,
        ));
    } else if state.font_query.trim().is_empty() {
        rows.push(note(
            format!(
                "输入名称筛选，共 {} 个已安装字体；选择后立即应用到主窗口与歌词层",
                state.font_families.len()
            ),
            state.px(typography::CAPTION),
            muted,
        ));
    } else {
        let matches = typography::matches(&state.font_families, &state.font_query, FONT_RESULTS);

        if matches.is_empty() {
            rows.push(note("没有匹配的字体", state.px(typography::CAPTION), muted));
        } else {
            let choices: Vec<Element<'static, Message>> = matches
                .iter()
                .map(|entry| {
                    font_choice(
                        entry,
                        state.font_family.as_deref() == Some(entry.name.as_str()),
                        Message::SelectFont(Some(entry.name.clone())),
                        accent,
                        muted,
                        state.px(typography::SUBTITLE),
                    )
                })
                .collect();

            rows.push(column(choices).spacing(2).into());
            rows.push(note(
                format!(
                    "显示前 {FONT_RESULTS} 个匹配，字体名按该字体渲染；没有拉丁字形的族会显示方块"
                ),
                state.px(typography::CAPTION),
                muted,
            ));
        }
    }

    rows.push(label_row(
        "字号",
        "主窗口与歌词层的基础字号",
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(
        row![
            option(
                TextScale::Small.label(),
                state.text_scale == TextScale::Small,
                Message::SelectTextScale(TextScale::Small),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
            option(
                TextScale::Standard.label(),
                state.text_scale == TextScale::Standard,
                Message::SelectTextScale(TextScale::Standard),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
            option(
                TextScale::Large.label(),
                state.text_scale == TextScale::Large,
                Message::SelectTextScale(TextScale::Large),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
        ]
        .spacing(6)
        .into(),
    );
    rows.push(note(
        "字号立即生效；「小 / 标准 / 大」分别为 90% / 100% / 115%。",
        state.px(typography::CAPTION),
        muted,
    ));
}
