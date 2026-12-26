//! Room correction card and advanced convolution controls.

use super::*;

impl App {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn room_card<'a>(
        &'a self,
        editor: &'a SpatialEditor,
        draft: &'a SpatialPreset,
        convolution: &v1vid_core::spatial::ConvolutionConfig,
        accent: Color,
        muted: Color,
        text_color: Color,
        caption: f32,
        body: f32,
    ) -> Element<'a, Message> {
        let label = self.px(typography::LABEL);
        let enabled = draft.convolution.as_ref().is_some_and(|conv| conv.enabled);
        let mut rows: Vec<Element<'_, Message>> = vec![
            row![
                text("房间校正")
                    .font(typography::ui_font())
                    .size(self.px(typography::TITLE))
                    .color(accent),
                text("FIR 卷积 · WAV / AIFF 脉冲响应")
                    .font(typography::ui_font())
                    .size(caption)
                    .color(muted),
                iced::widget::space::horizontal(),
                choice(
                    "开",
                    enabled,
                    Message::Spatial(SpatialMessage::ConvolutionEnabled(true)),
                    accent,
                    muted,
                    label,
                ),
                choice(
                    "关",
                    !enabled,
                    Message::Spatial(SpatialMessage::ConvolutionEnabled(false)),
                    accent,
                    muted,
                    label,
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        ];
        if !enabled {
            rows.push(note(
                "房间校正模块关闭：路径与参数保留，卷积与延迟旁路。",
                caption,
                muted,
            ));
        }

        rows.push(
            row![
                text("脉冲响应")
                    .font(typography::ui_font())
                    .size(caption)
                    .color(muted),
                text_input("IR 文件路径（.wav / .aiff）", &editor.ir_path_input)
                    .font(typography::ui_font())
                    .id(iced::widget::Id::new(SPATIAL_IR_PATH_INPUT))
                    .on_input(|path| Message::Spatial(SpatialMessage::IrPathChanged(path)))
                    .on_submit(Message::Spatial(SpatialMessage::ImportIr))
                    .padding(6)
                    .width(Length::Fill),
                button(text("导入").font(typography::ui_font()).size(label))
                    .on_press_maybe(
                        (!editor.ir_loading).then_some(Message::Spatial(SpatialMessage::ImportIr)),
                    )
                    .padding(5)
                    .style(crate::glass::glass(accent, muted, 5.0)),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into(),
        );

        let (status_text, status_color) = ir_status(editor, muted);
        rows.push(note(status_text, caption, status_color));
        if let Some(info) = &editor.status.ir_info
            && let Some(note_text) = &info.note
        {
            rows.push(note(note_text.as_str(), caption, muted));
        }

        rows.push(slider_row(
            self,
            "干湿比",
            0.0..=1.0,
            convolution.mix.clamp(0.0, 1.0),
            |value| Message::Spatial(SpatialMessage::ConvolutionMix(value)),
            0.01,
            format_percent(convolution.mix),
            accent,
            muted,
            text_color,
        ));
        rows.push(slider_row(
            self,
            "前级增益",
            -60.0..=24.0,
            convolution.preamp_db.clamp(-60.0, 24.0),
            |value| Message::Spatial(SpatialMessage::ConvolutionPreamp(value)),
            0.1,
            format_gain(convolution.preamp_db),
            accent,
            muted,
            text_color,
        ));

        let points: &[v1vid_core::spatial::IrResponsePoint] = editor
            .status
            .ir_info
            .as_ref()
            .map(|info| info.response.as_slice())
            .unwrap_or(&[]);
        rows.push(
            text("频响预览（归一化 · 独立刻度）")
                .font(typography::ui_font())
                .size(caption)
                .color(muted)
                .into(),
        );
        let preview = canvas(IrPreviewProgram {
            cache: &editor.ir_cache,
            points,
            muted,
            label_size: caption,
            font: typography::ui_font(),
            empty_text: "导入 IR 后显示频响",
        })
        .width(Length::Fill)
        .height(Length::Fixed(96.0));
        rows.push(
            container(preview)
                .width(Length::Fill)
                .padding(6)
                .style(move |_| container::Style {
                    background: Some(Background::Color(Color::from_rgba(0.02, 0.03, 0.05, 0.55))),
                    border: Border {
                        radius: 10.0.into(),
                        width: 1.0,
                        color: Color::from_rgba(1.0, 1.0, 1.0, 0.08),
                    },
                    ..container::Style::default()
                })
                .into(),
        );
        rows.push(note(
            "支持 WAV / AIFF（AIFF-C）PCM 16/24/32-bit 与 float 32/64-bit；4 声道按 LL/LR/RL/RR 映射为真立体声四路，其他多声道取前两路，单声道复制到 L/R。",
            caption,
            muted,
        ));
        let _ = body;
        card(rows)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn room_advanced_card<'a>(
        &'a self,
        editor: &'a SpatialEditor,
        draft: &'a SpatialPreset,
        convolution: &v1vid_core::spatial::ConvolutionConfig,
        accent: Color,
        muted: Color,
        text_color: Color,
        caption: f32,
        label: f32,
    ) -> Element<'a, Message> {
        let _ = draft;
        let mut rows: Vec<Element<'_, Message>> = vec![
            text("房间校正高级")
                .font(typography::ui_font())
                .size(self.px(typography::TITLE))
                .color(accent)
                .into(),
        ];
        let mut modes = row![
            text("声道模式")
                .font(typography::ui_font())
                .size(label)
                .width(Length::Fixed(86.0))
                .color(muted),
        ]
        .spacing(4)
        .align_y(Alignment::Center);
        for mode in [
            ConvolutionChannelMode::Stereo,
            ConvolutionChannelMode::TrueStereo,
        ] {
            modes = modes.push(chip(
                convolution_mode_label(mode),
                convolution.channel_mode == mode,
                Some(Message::Spatial(SpatialMessage::ConvolutionChannelMode(
                    mode,
                ))),
                accent,
                muted,
                label,
            ));
        }
        rows.push(modes.into());
        rows.push(slider_row(
            self,
            "预延迟",
            0.0..=100.0,
            convolution.pre_delay_ms.clamp(0.0, 100.0),
            |value| Message::Spatial(SpatialMessage::ConvolutionPreDelay(value)),
            0.1,
            format_delay(convolution.pre_delay_ms),
            accent,
            muted,
            text_color,
        ));
        rows.push(
            row![
                text("归一化")
                    .font(typography::ui_font())
                    .size(label)
                    .width(Length::Fixed(86.0))
                    .color(muted),
                choice(
                    "开",
                    convolution.normalize,
                    Message::Spatial(SpatialMessage::ConvolutionNormalize(true)),
                    accent,
                    muted,
                    label,
                ),
                choice(
                    "关",
                    !convolution.normalize,
                    Message::Spatial(SpatialMessage::ConvolutionNormalize(false)),
                    accent,
                    muted,
                    label,
                ),
                text("阈值策略：峰值归一化到 1.0")
                    .font(typography::ui_font())
                    .size(caption)
                    .color(muted),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into(),
        );
        rows.push(
            row![
                button(text("重新加载").font(typography::ui_font()).size(label))
                    .on_press_maybe(
                        (!editor.ir_loading).then_some(Message::Spatial(SpatialMessage::ImportIr)),
                    )
                    .padding(5)
                    .style(crate::glass::glass(accent, muted, 5.0)),
                button(text("清除 IR").font(typography::ui_font()).size(label))
                    .on_press(Message::Spatial(SpatialMessage::ClearIr))
                    .padding(5)
                    .style(crate::glass::glass(accent, muted, 5.0)),
            ]
            .spacing(6)
            .into(),
        );
        if let Some(info) = &editor.status.ir_info {
            rows.push(note(
                format!(
                    "IR：{} · {} 声道 · {} 样本（{:.2} s）· 流 {} Hz · 文件 {} Hz",
                    info.path,
                    info.channels,
                    info.frames,
                    info.duration_ms / 1_000.0,
                    info.stream_rate,
                    info.sample_rate
                ),
                caption,
                muted,
            ));
            if info.sample_rate != info.stream_rate {
                rows.push(note(
                    format!("加载时将重采样到 {} Hz 流率。", info.stream_rate),
                    caption,
                    muted,
                ));
            }
            if let Some(info_note) = &info.note {
                rows.push(note(info_note.as_str(), caption, muted));
            }
        }
        rows.push(note(
            format!(
                "延迟 {} 帧 / {:.2} ms{}",
                editor
                    .status
                    .latency_frames
                    .max(self.player.spatial_latency_frames),
                if editor.status.latency_ms > 0.0 {
                    editor.status.latency_ms
                } else {
                    self.player.spatial_latency_ms
                },
                if editor.status.latency_frames > 0 || self.player.spatial_latency_frames > 0 {
                    " · 进度已按空间处理延迟补偿"
                } else {
                    ""
                }
            ),
            caption,
            muted,
        ));
        rows.push(note(
            "支持 WAV / AIFF（AIFF-C）PCM 16/24/32-bit 与 float 32/64-bit；2 声道填充 LL/RR 直通，4 声道按文件顺序映射 LL/LR/RL/RR 真立体声四路，其余多声道仅取前两路并提示。",
            caption,
            muted,
        ));
        card(rows)
    }
}
