//! Progress row, transport toolbar and their labels.

use std::borrow::Cow;

use iced::widget::{button, row, slider, text};
use iced::{Alignment, Color, Element, Length};

use v1vid_core::model::{DsdMode, LoopMode, PlaybackStatus, ReplayGainMode, VolumeControl};
use v1vid_core::spatial::CrossfeedPreset;
use v1vid_core::variant::QualityPreference;

use crate::app::view::shell::header::shorten;
use crate::app::{App, Message};
use crate::typography;

pub(super) fn progress_bar<'a>(state: &'a App) -> Element<'a, Message> {
    let duration = state.player.duration_ms.max(1) as f32;
    let position = state.display_position();
    let progress = row![
        text(state.transport.position())
            .font(typography::ui_font())
            .size(state.px(typography::LABEL)),
        slider(0.0..=duration, position, Message::SeekChanged)
            .on_release(Message::SeekCommit)
            .step(0.1_f32)
            .width(Length::Fill),
        text(state.transport.duration())
            .font(typography::ui_font())
            .size(state.px(typography::LABEL)),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    progress.into()
}

pub(super) fn transport_controls<'a>(state: &'a App, accent: Color) -> Element<'a, Message> {
    let controls = row![
        button(
            text("上一首")
                .font(typography::ui_font())
                .size(state.px(typography::TITLE))
        )
        .on_press(Message::Previous)
        .style(crate::glass::glass(accent, state.text_color(), 6.0)),
        button(
            text(if state.player.status == PlaybackStatus::Playing {
                "暂停"
            } else {
                "播放"
            })
            .font(typography::ui_font())
            .size(state.px(typography::TITLE)),
        )
        .on_press(Message::TogglePause)
        .style(crate::glass::glass(accent, state.text_color(), 6.0)),
        button(
            text("停止")
                .font(typography::ui_font())
                .size(state.px(typography::TITLE))
        )
        .on_press(Message::Stop)
        .style(crate::glass::glass(accent, state.text_color(), 6.0)),
        button(
            text("下一首")
                .font(typography::ui_font())
                .size(state.px(typography::TITLE))
        )
        .on_press(Message::Next)
        .style(crate::glass::glass(accent, state.text_color(), 6.0)),
        button(
            text(loop_label(state.player.loop_mode))
                .font(typography::ui_font())
                .size(state.px(typography::TITLE))
        )
        .on_press(Message::CycleLoop)
        .style(crate::glass::glass(accent, state.text_color(), 6.0)),
        button(
            text(crossfade_label(state.player.crossfade_ms))
                .font(typography::ui_font())
                .size(state.px(typography::TITLE))
        )
        .on_press(Message::CycleCrossfade)
        .style(crate::glass::glass(accent, state.text_color(), 6.0)),
        button(
            text(dsd_label(state.player.dsd_mode))
                .font(typography::ui_font())
                .size(state.px(typography::TITLE))
        )
        .on_press(Message::CycleDsd)
        .style(crate::glass::glass(accent, state.text_color(), 6.0)),
        button(
            text(quality_preference_label(state.quality_pref))
                .font(typography::ui_font())
                .size(state.px(typography::TITLE))
        )
        .on_press(Message::CycleQualityPreference)
        .style(crate::glass::glass(accent, state.text_color(), 6.0)),
        button(
            text(eq_label(state.player.eq_enabled))
                .font(typography::ui_font())
                .size(state.px(typography::TITLE))
        )
        .on_press(Message::CycleEq)
        .style(crate::glass::glass(accent, state.text_color(), 6.0)),
        button(
            text(replaygain_label(state.player.replaygain_mode))
                .font(typography::ui_font())
                .size(state.px(typography::TITLE))
        )
        .on_press(Message::CycleReplayGain)
        .style(crate::glass::glass(accent, state.text_color(), 6.0)),
        button(
            text(crossfeed_label(state.player.crossfeed))
                .font(typography::ui_font())
                .size(state.px(typography::TITLE))
        )
        .on_press(Message::CycleCrossfeed)
        .style(crate::glass::glass(accent, state.text_color(), 6.0)),
        button(
            text(state.transport.queue())
                .font(typography::ui_font())
                .size(state.px(typography::BODY))
        )
        .on_press(Message::ToggleDrawer)
        .style(crate::glass::glass(accent, state.text_color(), 6.0)),
        volume_label(state),
        volume_control_widget(state),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    controls.into()
}

fn volume_label<'a>(state: &'a App) -> Element<'a, Message> {
    let font = typography::ui_font();
    let size = state.px(typography::BODY);
    match state.player.effective_volume_control() {
        VolumeControl::Software => text("PCM 音量").font(font).size(size).into(),
        VolumeControl::Unavailable => text("无硬件音量").font(font).size(size).into(),
        VolumeControl::Hardware => {
            // The controls row has no spare width at the 1100 default: adding
            // the device there pushes the slider itself off-screen. Name it
            // only when the window is wide enough to hold both.
            if state.window_width < 1200.0 {
                return text("硬件音量").font(font).size(size).into();
            }

            match state.player.output_device.as_deref() {
                Some(device) if !device.is_empty() => row![
                    text("硬件音量 · ").font(font).size(size),
                    text(shorten(device, 120.0, state.px(typography::LABEL)))
                        .font(font)
                        .size(size),
                ]
                .spacing(0)
                .align_y(Alignment::Center)
                .into(),
                _ => text("硬件音量").font(font).size(size).into(),
            }
        }
    }
}

fn volume_control_widget<'a>(state: &'a App) -> Element<'a, Message> {
    match state.player.effective_volume_control() {
        VolumeControl::Unavailable => text("使用设备音量")
            .font(typography::ui_font())
            .size(state.px(typography::LABEL))
            .color(state.muted())
            .into(),
        VolumeControl::Software | VolumeControl::Hardware => {
            slider(0.0..=1.0, state.player.volume, Message::Volume)
                .on_release(Message::VolumeCommit)
                .step(0.01_f32)
                .width(160)
                .into()
        }
    }
}

fn loop_label(mode: LoopMode) -> &'static str {
    match mode {
        LoopMode::Off => "循环: 关",
        LoopMode::All => "循环: 列表",
        LoopMode::One => "循环: 单曲",
    }
}

fn crossfade_label(crossfade_ms: u64) -> Cow<'static, str> {
    match crossfade_ms {
        0 => Cow::Borrowed("淡化: 关"),
        2000 => Cow::Borrowed("淡化: 2s"),
        5000 => Cow::Borrowed("淡化: 5s"),
        value => Cow::Owned(format!("淡化: {:.1}s", value as f32 / 1000.0)),
    }
}

fn dsd_label(mode: DsdMode) -> &'static str {
    match mode {
        DsdMode::Auto => "DSD: 自动",
        DsdMode::Pcm => "DSD: PCM",
        DsdMode::Native => "DSD: 原生",
        DsdMode::Dop => "DSD: DoP",
    }
}

fn quality_preference_label(preference: QualityPreference) -> &'static str {
    match preference {
        QualityPreference::LosslessFirst => "音质: 无损",
        QualityPreference::BitrateFirst => "音质: 码率",
    }
}

fn eq_label(enabled: bool) -> &'static str {
    if enabled { "EQ: 开" } else { "EQ: 关" }
}

fn replaygain_label(mode: ReplayGainMode) -> &'static str {
    match mode {
        ReplayGainMode::Off => "RG: 关",
        ReplayGainMode::Track => "RG: 曲目",
        ReplayGainMode::Album => "RG: 专辑",
    }
}

fn crossfeed_label(mode: CrossfeedPreset) -> &'static str {
    match mode {
        CrossfeedPreset::Off => "CF: 关",
        CrossfeedPreset::Weak => "CF: 弱",
        CrossfeedPreset::Strong => "CF: 强",
        CrossfeedPreset::Custom => "CF: 自定",
    }
}
