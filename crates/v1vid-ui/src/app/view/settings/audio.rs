//! Audio quality, DSD and scroll settings.

use iced::widget::{button, row, slider, text};
use iced::{Alignment, Color, Element, Length};

use v1vid_core::model::{AudioMode, DsdForm, DsdMode};
use v1vid_core::variant::QualityPreference;

use crate::app::view::settings::form::{
    dsd_form_label, dsd_max_label, label_row, note, option, scope,
};
use crate::app::{App, EqSection, Message, SpatialMessage};
use crate::typography;

pub(super) fn push(
    state: &App,
    accent: Color,
    muted: Color,
    rows: &mut Vec<Element<'static, Message>>,
) {
    rows.push(scope("音质", accent, state.px(typography::TITLE)));
    rows.push(label_row(
        "默认音质",
        "同一首歌有多个音质文件时默认选哪一个",
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(
        row![
            option(
                "无损优先",
                state.quality_pref == QualityPreference::LosslessFirst,
                Message::SetQualityPreference(QualityPreference::LosslessFirst),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
            option(
                "高码率优先",
                state.quality_pref == QualityPreference::BitrateFirst,
                Message::SetQualityPreference(QualityPreference::BitrateFirst),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
        ]
        .spacing(6)
        .into(),
    );
    rows.push(note(
            "无损优先按 DSD、无损、有损分层，再比较码率/采样率；高码率优先先比较码率。只影响默认选择，专辑页点选的单个音质仍优先于此设置，不会删除任何文件。",
            state.px(typography::CAPTION),
            muted,
        ));
    rows.push(label_row(
        "输出质量",
        "固定 48 kHz、跟随曲目采样率，或跟随并旁路 DSP",
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(
        row![
            option(
                "固定 48 kHz",
                state.player.audio_mode == AudioMode::Fixed48,
                Message::SetAudioMode(AudioMode::Fixed48),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
            option(
                "跟随",
                state.player.audio_mode == AudioMode::Follow,
                Message::SetAudioMode(AudioMode::Follow),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
            option(
                "bit-perfect",
                state.player.audio_mode == AudioMode::Bitperfect,
                Message::SetAudioMode(AudioMode::Bitperfect),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
        ]
        .spacing(6)
        .into(),
    );
    rows.push(note(
            "跟随会把系统输出频率切到当前曲目的采样率（全局生效，切歌瞬间可能有一下中断；切不动时回落到设备支持的值）。bit-perfect 另外关闭软件音量、EQ、crossfeed、ReplayGain 和交叉淡化；有硬件音量控制的输出改用硬件音量，没有硬件音量的输出保持满幅并禁用音量滑条（使用设备音量键或切回其他模式）。",
            state.px(typography::CAPTION),
            muted,
        ));

    rows.push(label_row(
        "DSD 输出",
        "原生 DSD、DoP，或转成 PCM",
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    let mut dsd_options = vec![option(
        "自动",
        state.player.dsd_mode == DsdMode::Auto,
        Message::SetDsdMode(DsdMode::Auto),
        accent,
        muted,
        state.px(typography::LABEL),
    )];
    if cfg!(windows) {
        dsd_options.push(option(
            "DoP",
            state.player.dsd_mode == DsdMode::Dop,
            Message::SetDsdMode(DsdMode::Dop),
            accent,
            muted,
            state.px(typography::LABEL),
        ));
    } else {
        dsd_options.push(option(
            "原生",
            state.player.dsd_mode == DsdMode::Native,
            Message::SetDsdMode(DsdMode::Native),
            accent,
            muted,
            state.px(typography::LABEL),
        ));
    }
    dsd_options.push(option(
        "PCM",
        state.player.dsd_mode == DsdMode::Pcm,
        Message::SetDsdMode(DsdMode::Pcm),
        accent,
        muted,
        state.px(typography::LABEL),
    ));
    rows.push(row(dsd_options).spacing(6).into());
    rows.push(note(
            if cfg!(windows) {
                "DoP 把 DSD 打包进 24-bit PCM 送给 DAC，需要 DAC 支持 DoP；不支持时会回落到 PCM 并提示。自动与 PCM 都走软件 FIR。DoP 会关闭软件音量、EQ 和响度补偿。"
            } else {
                "原生 DSD 走独占 passthrough，需要输出端支持；自动在不可用时回落到 PCM，「原生」则直接报错。原生 DSD 会关闭软件音量、EQ 和响度补偿。"
            },
            state.px(typography::CAPTION),
            muted,
        ));

    // A DAC's advertised DSD range is not a capability: PipeWire repeats
    // what ALSA claims, which is often wider than the hardware plays. The
    // ceiling is what decides, and `auto` and `native` share it.
    rows.push(label_row(
        "native DSD 上限",
        "高于上限的文件不再进 passthrough，改为 PCM",
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    let ceilings = v1vid_core::model::DSD_MAX_CHOICES
        .iter()
        .map(|&max| {
            option(
                dsd_max_label(max),
                state.player.dsd_max == max,
                Message::SetDsdMax(max),
                accent,
                muted,
                state.px(typography::LABEL),
            )
        })
        .collect::<Vec<_>>();
    rows.push(row(ceilings).spacing(6).into());
    rows.push(note(
            format!(
                "当前：{}。设备广播的是范围而不是能力表，超过上限时直通往往只剩噪音，所以默认停在 DSD256。",
                dsd_form_label(state.player.dsd_form)
            ),
            state.px(typography::CAPTION),
            // The converted form is never plain native, so it is painted like a
            // selected option instead of the muted explanation text.
            if state.player.dsd_form == DsdForm::Converted {
                accent
            } else {
                muted
            },
        ));

    rows.push(label_row(
        "超上限时降率直通",
        "转换版：重调制到 DSD256，实测高频有噪",
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(
        row![
            option(
                "开",
                state.player.dsd_convert,
                Message::SetDsdConvert(true),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
            option(
                "关",
                !state.player.dsd_convert,
                Message::SetDsdConvert(false),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
        ]
        .spacing(6)
        .into(),
    );
    rows.push(note(
            "开：DSD512/1024 先抽到 176.4 kHz 再重调制回 DSD256，DAC 收到的是真实 1-bit 流，但不再是文件原始码流；全频段达不到 PCM 的静度（1 kHz ≈ −95 dBFS，19 kHz 满幅 ≈ −69 dBFS），所以默认关。关：直接转 PCM。",
            state.px(typography::CAPTION),
            muted,
        ));

    rows.push(label_row(
        "响度补偿",
        "音量降低时按 ISO 226 等响曲线补低频和高频",
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(
        row![
            option(
                "开",
                state.player.loudness_enabled,
                Message::SetLoudness(true),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
            option(
                "关",
                !state.player.loudness_enabled,
                Message::SetLoudness(false),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
        ]
        .spacing(6)
        .into(),
    );
    rows.push(note(
        "只提升低/高频，音量 1.0 时不动；bit-perfect 与 native DSD 自动旁路。",
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(label_row(
        "强度",
        format!(
            "{:.0}% · 松开滑条后应用",
            state.player.loudness_amount * 100.0
        ),
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(
        row![
            slider(
                0.0..=1.0,
                state.player.loudness_amount,
                Message::LoudnessAmount,
            )
            .on_release(Message::LoudnessAmountCommit)
            .step(0.01_f32)
            .width(Length::Fill),
            text(format!("{:.0}%", state.player.loudness_amount * 100.0))
                .font(typography::ui_font())
                .size(state.px(typography::LABEL))
                .color(muted),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .into(),
    );
    rows.push(note(
            "40% 音量时低频最多约 +4 dB，听感较弱；0.2 以下才接近完整的等响补偿。拖动时只更新界面，松手后才改 DSP，避免连续写 config.json。",
            state.px(typography::CAPTION),
            muted,
        ));
    rows.push(label_row(
        "均衡编辑",
        "响应曲线、ISO 226 参考与 16 段列表",
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(
        button(
            text("打开均衡编辑")
                .font(typography::ui_font())
                .size(state.px(typography::TITLE)),
        )
        .on_press(Message::OpenEqSection(EqSection::Equalizer))
        .padding([6, 12])
        .style(crate::glass::glass(accent, muted, 6.0))
        .into(),
    );
    rows.push(label_row(
        "空间处理",
        "通道/声场宽度、可配置交叉馈送与 FIR 房间校正；bit-perfect / native DSD 自动旁路",
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(
        row![
            option(
                "开",
                state.player.spatial_enabled,
                Message::Spatial(SpatialMessage::Enable(true)),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
            option(
                "关",
                !state.player.spatial_enabled,
                Message::Spatial(SpatialMessage::Enable(false)),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
        ]
        .spacing(6)
        .into(),
    );
    rows.push(note(
        "总开关关闭后所有空间模块旁路且输入直通；房间校正的 FIR 路径、延迟与参数会保留。",
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(
        button(
            text("打开空间编辑")
                .font(typography::ui_font())
                .size(state.px(typography::TITLE)),
        )
        .on_press(Message::OpenEqSection(EqSection::Spatial))
        .padding([6, 12])
        .style(crate::glass::glass(accent, muted, 6.0))
        .into(),
    );

    rows.push(scope("滚动", accent, state.px(typography::TITLE)));
    rows.push(label_row(
        "滚动手势",
        "触摸板两指滑动的方向",
        state.px(typography::BODY),
        state.px(typography::CAPTION),
        muted,
    ));
    rows.push(
        row![
            option(
                "传统",
                !state.natural_scroll,
                Message::SetNaturalScroll(false),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
            option(
                "自然（反向）",
                state.natural_scroll,
                Message::SetNaturalScroll(true),
                accent,
                muted,
                state.px(typography::LABEL),
            ),
        ]
        .spacing(6)
        .into(),
    );
    rows.push(note(
        "反向只作用于封面墙平移和歌词浏览；列表滚动跟随系统设置。",
        state.px(typography::CAPTION),
        muted,
    ));
}
