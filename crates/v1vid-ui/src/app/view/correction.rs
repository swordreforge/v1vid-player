//! Restrained in-player song detail / classification correction overlay.
//!
//! The player page only shows a quiet classification line with a small 纠错
//! action; details and corrections live in this modal. Verdicts are always
//! per song (`library.vocal.set`), never per album.

use iced::widget::{button, column, container, row, text};
use iced::{Alignment, Color, Element, Length};

use v1vid_core::api::VocalClass;
use v1vid_core::model::Track;

use crate::app::{App, Message, format_ms};
use crate::typography;

fn class_label(class: VocalClass) -> &'static str {
    match class {
        VocalClass::Vocal => "人声",
        VocalClass::Instrumental => "纯音乐",
        VocalClass::Unknown => "未判定",
    }
}

/// Quiet one-line per-song classification indicator for the now-playing header.
pub(crate) fn player_indicator(
    state: &App,
    accent: Color,
    muted: Color,
) -> Element<'static, Message> {
    let Some(current) = state.player.track.as_ref() else {
        return row![].into();
    };
    let label = match state.vocal_derived.entry(&current.path) {
        Some(entry) if entry.stale => format!("{} · 已过期", class_label(entry.class)),
        Some(entry) => class_label(entry.class).to_string(),
        None => "未分类".to_string(),
    };
    let correction = button(
        text("纠错")
            .font(typography::ui_font())
            .size(state.px(typography::CAPTION))
            .color(Color { a: 0.72, ..muted }),
    )
    .on_press(Message::OpenCorrection)
    .padding([2, 6])
    .style(crate::glass::glass_plain(accent, 4.0));

    row![
        text(label)
            .font(typography::ui_font())
            .size(state.px(typography::CAPTION))
            .color(Color { a: 0.55, ..muted }),
        correction,
    ]
    .spacing(4)
    .align_y(Alignment::Center)
    .into()
}

fn class_button<'a>(
    label: &'static str,
    selected: bool,
    message: Message,
    accent: Color,
    text_color: Color,
    px: impl Fn(f32) -> f32,
) -> Element<'a, Message> {
    button(
        text(label)
            .font(typography::ui_font())
            .size(px(typography::LABEL))
            .color(if selected { text_color } else { accent }),
    )
    .on_press(message)
    .padding([4, 10])
    .style(crate::glass::glass_selected(
        accent, text_color, 5.0, selected,
    ))
    .into()
}

fn track_meta(track: &Track) -> String {
    let mut parts = Vec::new();
    if let Some(codec) = track.codec.as_deref().filter(|value| !value.is_empty()) {
        parts.push(codec.to_string());
    }
    if let Some(rate) = track.sample_rate {
        parts.push(format!("{:.1} kHz", rate as f32 / 1000.0));
    }
    if let Some(bitrate) = track.bitrate {
        parts.push(format!("{bitrate} kbps"));
    }
    parts.push(format_ms(track.duration_ms));
    parts.join(" · ")
}

pub(crate) fn overlay(state: &App) -> Element<'static, Message> {
    let accent = state.accent();
    let muted = state.muted();
    let text_color = state.text_color();
    let panel_fill = state.panel_fill();
    let px = |value: f32| state.px(value);

    let Some(track) = state
        .player
        .track
        .as_ref()
        .map(|track| track.as_ref().clone())
    else {
        return container(
            column![
                text("当前没有播放曲目")
                    .font(typography::ui_font())
                    .size(px(typography::TITLE))
                    .color(accent),
                button(
                    text("关闭")
                        .font(typography::ui_font())
                        .size(px(typography::SUBTITLE)),
                )
                .on_press(Message::CloseCorrection)
                .padding([5, 12])
                .style(crate::glass::glass(accent, text_color, 6.0)),
            ]
            .spacing(14),
        )
        .padding(18)
        .style(crate::glass::glass_panel(
            panel_fill.0,
            accent,
            12.0,
            panel_fill.1,
        ))
        .into();
    };

    let track_entry = state.vocal_derived.entry(&track.path);
    let artist = if track.artist.trim().is_empty() {
        "未知艺术家".to_string()
    } else {
        track.artist.clone()
    };
    let album = if track.album.trim().is_empty() {
        "未知专辑".to_string()
    } else {
        track.album.clone()
    };

    let track_class = track_entry.map(|entry| entry.class);
    let track_detail = match track_entry {
        Some(entry) => match entry.score {
            Some(score) if !entry.stale => {
                format!(
                    "单曲分类：{}（分数 {:.2}）",
                    class_label(entry.class),
                    score
                )
            }
            Some(score) => format!(
                "单曲分类：{}（已过期，原分数 {:.2}）",
                class_label(entry.class),
                score
            ),
            None => format!("单曲分类：{}", class_label(entry.class)),
        },
        None => "单曲分类：未分类".into(),
    };

    let body: Vec<Element<'static, Message>> = vec![
        row![
            text("歌曲详情")
                .font(typography::ui_font())
                .size(px(typography::TITLE))
                .color(accent),
            iced::widget::space::horizontal(),
            button(
                text("关闭")
                    .font(typography::ui_font())
                    .size(px(typography::LABEL)),
            )
            .on_press(Message::CloseCorrection)
            .padding([4, 10])
            .style(crate::glass::glass(accent, muted, 5.0)),
        ]
        .align_y(Alignment::Center)
        .into(),
        text(track.title.clone())
            .font(typography::ui_font())
            .size(px(typography::SUBTITLE))
            .color(text_color)
            .into(),
        text(format!("{artist} · {album}"))
            .font(typography::ui_font())
            .size(px(typography::BODY))
            .color(muted)
            .into(),
        text(track_meta(&track))
            .font(typography::ui_font())
            .size(px(typography::CAPTION))
            .color(muted)
            .into(),
        text(format!("路径：{}", track.path))
            .font(typography::ui_font())
            .size(px(typography::CAPTION))
            .color(Color { a: 0.7, ..muted })
            .wrapping(iced::widget::text::Wrapping::Word)
            .into(),
        row![
            text(track_detail)
                .font(typography::ui_font())
                .size(px(typography::BODY))
                .color(text_color)
                .width(Length::Fill),
            class_button(
                "人声",
                track_class == Some(VocalClass::Vocal),
                Message::TrackVocalJudge {
                    path: track.path.clone(),
                    class: VocalClass::Vocal,
                },
                accent,
                text_color,
                px,
            ),
            class_button(
                "纯音乐",
                track_class == Some(VocalClass::Instrumental),
                Message::TrackVocalJudge {
                    path: track.path.clone(),
                    class: VocalClass::Instrumental,
                },
                accent,
                text_color,
                px,
            ),
            class_button(
                "未判定",
                track_class == Some(VocalClass::Unknown),
                Message::TrackVocalJudge {
                    path: track.path,
                    class: VocalClass::Unknown,
                },
                accent,
                text_color,
                px,
            ),
        ]
        .spacing(6)
        .align_y(Alignment::Center)
        .into(),
        text("修正只更新这首歌的分类，不移动文件；移动仍在工具页预览确认。")
            .font(typography::ui_font())
            .size(px(typography::CAPTION))
            .color(Color { a: 0.7, ..muted })
            .into(),
    ];

    container(column(body).spacing(10))
        .width(Length::Fill)
        .max_width(px(620.0))
        .padding(18)
        .style(crate::glass::glass_panel(
            panel_fill.0,
            accent,
            12.0,
            panel_fill.1,
        ))
        .into()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use v1vid_core::model::Track;

    #[test]
    fn quiet_player_indicator_and_correction_overlay_build() {
        let mut app = App::default();
        let accent = app.accent();
        let muted = app.muted();
        let _ = player_indicator(&app, accent, muted);
        let _ = overlay(&app);

        app.player.track = Some(Arc::new(Track {
            path: "/music/Album/01.flac".into(),
            title: "Song".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            duration_ms: 180_000,
            ..Track::default()
        }));
        let _ = player_indicator(&app, accent, muted);
        let _ = overlay(&app);
    }
}
