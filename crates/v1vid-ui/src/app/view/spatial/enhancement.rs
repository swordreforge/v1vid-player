//! Stereo width/enhancement card.

use super::*;

impl App {
    pub(super) fn enhancement_card<'a>(
        &'a self,
        draft: &'a SpatialPreset,
        accent: Color,
        muted: Color,
        text_color: Color,
    ) -> Element<'a, Message> {
        let label = self.px(typography::LABEL);
        let caption = self.px(typography::CAPTION);
        let body = self.px(typography::BODY);
        let mut rows: Vec<Element<'_, Message>> = vec![
            row![
                text("空间增强")
                    .font(typography::ui_font())
                    .size(self.px(typography::TITLE))
                    .color(accent),
                text("矩阵 / M-S、通道 EQ、宽度 / 平衡、低频单声道、交叉馈送")
                    .font(typography::ui_font())
                    .size(caption)
                    .color(muted),
                iced::widget::space::horizontal(),
                choice(
                    "开",
                    draft.enhance_enabled,
                    Message::Spatial(SpatialMessage::ToggleEnhance(true)),
                    accent,
                    muted,
                    label,
                ),
                choice(
                    "关",
                    !draft.enhance_enabled,
                    Message::Spatial(SpatialMessage::ToggleEnhance(false)),
                    accent,
                    muted,
                    label,
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        ];
        if !draft.enhance_enabled {
            rows.push(note(
                "空间增强模块关闭：参数保留但不处理，房间校正模块仍可单独工作。",
                caption,
                muted,
            ));
        }

        rows.push(slider_row(
            self,
            "宽度",
            0.0..=2.0,
            draft.width.clamp(0.0, 2.0),
            |value| Message::Spatial(SpatialMessage::Width(value)),
            0.01,
            format_percent(draft.width),
            accent,
            muted,
            text_color,
        ));
        rows.push(slider_row(
            self,
            "平衡",
            -1.0..=1.0,
            draft.balance.clamp(-1.0, 1.0),
            |value| Message::Spatial(SpatialMessage::Balance(value)),
            0.01,
            format_balance(draft.balance),
            accent,
            muted,
            text_color,
        ));

        let bass = row![
            text("低频单声道")
                .font(typography::ui_font())
                .size(label)
                .width(Length::Fixed(86.0))
                .color(muted),
            choice(
                "开",
                draft.bass_mono.enabled,
                Message::Spatial(SpatialMessage::BassEnabled(true)),
                accent,
                muted,
                label,
            ),
            choice(
                "关",
                !draft.bass_mono.enabled,
                Message::Spatial(SpatialMessage::BassEnabled(false)),
                accent,
                muted,
                label,
            ),
            text("截止")
                .font(typography::ui_font())
                .size(caption)
                .color(muted),
            slider(
                20.0..=500.0,
                draft.bass_mono.freq_hz.clamp(20.0, 500.0),
                |value| Message::Spatial(SpatialMessage::BassFreq(value)),
            )
            .on_release(Message::Spatial(SpatialMessage::Commit))
            .step(1.0_f32)
            .width(Length::Fill),
            text(format!("{:.0} Hz", draft.bass_mono.freq_hz))
                .font(typography::ui_font())
                .size(body)
                .width(Length::Fixed(82.0))
                .color(text_color),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        rows.push(bass.into());

        let mut crossfeed = row![
            text("交叉馈送")
                .font(typography::ui_font())
                .size(label)
                .width(Length::Fixed(86.0))
                .color(muted),
        ]
        .spacing(4)
        .align_y(Alignment::Center);
        for (preset, name) in [
            (CrossfeedPreset::Off, "关"),
            (CrossfeedPreset::Weak, "弱"),
            (CrossfeedPreset::Strong, "强"),
        ] {
            crossfeed = crossfeed.push(choice(
                name,
                draft.crossfeed.preset == preset,
                Message::Spatial(SpatialMessage::CrossfeedPreset(preset)),
                accent,
                muted,
                label,
            ));
        }
        if draft.crossfeed.preset == CrossfeedPreset::Custom {
            crossfeed = crossfeed.push(
                text("自定义（高级中编辑）")
                    .font(typography::ui_font())
                    .size(caption)
                    .color(muted),
            );
        }
        rows.push(crossfeed.into());

        if !self.spatial_editor.advanced {
            let summary = match draft.channel_mode {
                ChannelMode::Stereo => (!draft.left_eq.is_empty() || !draft.right_eq.is_empty())
                    .then(|| {
                        format!(
                            "通道 EQ：L {} 段 · R {} 段",
                            draft.left_eq.len(),
                            draft.right_eq.len()
                        )
                    }),
                ChannelMode::MidSide => (!draft.mid_eq.is_empty() || !draft.side_eq.is_empty())
                    .then(|| {
                        format!(
                            "通道 EQ：M {} 段 · S {} 段",
                            draft.mid_eq.len(),
                            draft.side_eq.len()
                        )
                    }),
                ChannelMode::Matrix => None,
            };
            if let Some(summary) = summary {
                rows.push(
                    row![
                        note(summary, caption, muted),
                        button(text("编辑高级").font(typography::ui_font()).size(label))
                            .on_press(Message::Spatial(SpatialMessage::ToggleAdvanced))
                            .padding(5)
                            .style(crate::glass::glass(accent, muted, 5.0)),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center)
                    .into(),
                );
            }
        }

        card(rows)
    }
}
