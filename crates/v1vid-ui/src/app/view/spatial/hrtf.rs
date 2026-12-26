//! HRTF profile/status card.

use super::*;

impl App {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn hrtf_card<'a>(
        &'a self,
        editor: &'a SpatialEditor,
        draft: &'a SpatialPreset,
        accent: Color,
        muted: Color,
        text_color: Color,
        caption: f32,
        label: f32,
    ) -> Element<'a, Message> {
        let enabled = draft.hrtf.as_ref().is_some_and(|hrtf| hrtf.enabled);
        let mut rows: Vec<Element<'_, Message>> = vec![
            row![
                text("HRTF 双耳")
                    .font(typography::ui_font())
                    .size(self.px(typography::TITLE))
                    .color(accent),
                text("静态 SOFA · 虚拟扬声器")
                    .font(typography::ui_font())
                    .size(caption)
                    .color(muted),
                iced::widget::space::horizontal(),
                choice(
                    "开",
                    enabled,
                    Message::Spatial(SpatialMessage::HrtfEnabled(true)),
                    accent,
                    muted,
                    label,
                ),
                choice(
                    "关",
                    !enabled,
                    Message::Spatial(SpatialMessage::HrtfEnabled(false)),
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
                "HRTF 模块关闭：双耳处理旁路，已有参数保留。",
                caption,
                muted,
            ));
        }
        let Some(hrtf) = draft.hrtf.as_ref() else {
            rows.push(note(
                "尚未配置 HRTF；点击「开」会加载内置 MIT KEMAR Normal 静态双耳配置。",
                caption,
                muted,
            ));
            return card(rows);
        };

        let mut profiles = row![
            text("配置文件")
                .font(typography::ui_font())
                .size(label)
                .width(Length::Fixed(86.0))
                .color(muted),
        ]
        .spacing(4)
        .align_y(Alignment::Center);
        for (profile, name) in [
            (HrtfProfile::KemarNormal, "KEMAR 标准"),
            (HrtfProfile::KemarLarge, "KEMAR 大耳"),
            (HrtfProfile::MetaSs2A, "Meta SS2 A"),
            (HrtfProfile::MetaSs2B, "Meta SS2 B"),
            (HrtfProfile::Custom, "自定义 SOFA"),
        ] {
            profiles = profiles.push(chip(
                name,
                hrtf.profile == profile,
                Some(Message::Spatial(SpatialMessage::HrtfProfile(profile))),
                accent,
                muted,
                label,
            ));
        }
        rows.push(profiles.into());

        if hrtf.profile == HrtfProfile::Custom {
            rows.push(
                row![
                    text("SOFA 文件")
                        .font(typography::ui_font())
                        .size(caption)
                        .width(Length::Fixed(86.0))
                        .color(muted),
                    text_input("SOFA 文件路径（.sofa）", &editor.hrtf_path_input)
                        .font(typography::ui_font())
                        .id(iced::widget::Id::new(SPATIAL_HRTF_PATH_INPUT))
                        .on_input(|path| Message::Spatial(SpatialMessage::HrtfPathChanged(path)))
                        .on_submit(Message::Spatial(SpatialMessage::ImportHrtf))
                        .padding(6)
                        .width(Length::Fill),
                    button(text("导入").font(typography::ui_font()).size(label))
                        .on_press_maybe(
                            (!editor.hrtf_loading)
                                .then_some(Message::Spatial(SpatialMessage::ImportHrtf)),
                        )
                        .padding(5)
                        .style(crate::glass::glass(accent, muted, 5.0)),
                ]
                .spacing(6)
                .align_y(Alignment::Center)
                .into(),
            );
        }
        let (status_text, status_color) = hrtf_status(editor, muted);
        rows.push(note(status_text, caption, status_color));
        if let Some(info) = &editor.status.hrtf_info {
            if let Some(info_note) = &info.note {
                rows.push(note(info_note.as_str(), caption, muted));
            }
            rows.push(
                text(format!(
                    "HRTF 频响预览 · {}（四路平均 · 归一化 · 独立刻度）",
                    info.source
                ))
                .font(typography::ui_font())
                .size(caption)
                .color(muted)
                .into(),
            );
            let preview = canvas(IrPreviewProgram {
                cache: &editor.hrtf_cache,
                points: &info.response,
                muted,
                label_size: caption,
                font: typography::ui_font(),
                empty_text: "加载 HRTF 后显示频响",
            })
            .width(Length::Fill)
            .height(Length::Fixed(86.0));
            rows.push(
                container(preview)
                    .width(Length::Fill)
                    .padding(6)
                    .style(move |_| container::Style {
                        background: Some(Background::Color(Color::from_rgba(
                            0.02, 0.03, 0.05, 0.55,
                        ))),
                        border: Border {
                            radius: 10.0.into(),
                            width: 1.0,
                            color: Color::from_rgba(1.0, 1.0, 1.0, 0.08),
                        },
                        ..container::Style::default()
                    })
                    .into(),
            );
        }
        if draft.crossfeed.preset != CrossfeedPreset::Off && enabled && editor.status.hrtf_loaded {
            rows.push(note(
                format!(
                    "HRTF 启用时交叉馈送「{}」会旁路，交叉馈送参数保留。",
                    crossfeed_label(draft.crossfeed.preset)
                ),
                caption,
                muted,
            ));
        }
        rows.push(slider_row(
            self,
            "干湿比",
            0.0..=1.0,
            hrtf.mix.clamp(0.0, 1.0),
            |value| Message::Spatial(SpatialMessage::HrtfMix(value)),
            0.01,
            format_percent(hrtf.mix),
            accent,
            muted,
            text_color,
        ));
        rows.push(slider_row(
            self,
            "前级增益",
            -24.0..=24.0,
            hrtf.preamp_db.clamp(-24.0, 24.0),
            |value| Message::Spatial(SpatialMessage::HrtfPreamp(value)),
            0.1,
            format_gain(hrtf.preamp_db),
            accent,
            muted,
            text_color,
        ));

        if editor.advanced {
            rows.push(slider_row(
                self,
                "扬声器夹角",
                0.0..=90.0,
                hrtf.speaker_angle_deg.clamp(0.0, 90.0),
                |value| Message::Spatial(SpatialMessage::HrtfAngle(value)),
                1.0,
                format!("±{:.0}°", hrtf.speaker_angle_deg),
                accent,
                muted,
                text_color,
            ));
            rows.push(slider_row(
                self,
                "扬声器仰角",
                -40.0..=40.0,
                hrtf.elevation_deg.clamp(-40.0, 40.0),
                |value| Message::Spatial(SpatialMessage::HrtfElevation(value)),
                1.0,
                format!("{:+.0}°", hrtf.elevation_deg),
                accent,
                muted,
                text_color,
            ));
            rows.push(note(
                "左右声道分别驱动 ±夹角方向的两个虚拟扬声器，经左右耳 HRTF 卷积成立体双耳输出；修改夹角/仰角会重新加载 HRTF 并增加固定 256 帧处理延迟。",
                caption,
                muted,
            ));
        }
        card(rows)
    }
}
