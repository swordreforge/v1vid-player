//! Dual-channel EQ card.

use super::*;

impl App {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn channel_eq_card<'a>(
        &'a self,
        editor: &'a SpatialEditor,
        draft: &'a SpatialPreset,
        accent: Color,
        muted: Color,
        text_color: Color,
        caption: f32,
        _body: f32,
    ) -> Element<'a, Message> {
        let label = self.px(typography::LABEL);
        let (primary_label, secondary_label, primary_bands, secondary_bands) =
            match draft.channel_mode {
                ChannelMode::Stereo => ("L", "R", &draft.left_eq, &draft.right_eq),
                ChannelMode::MidSide => ("M", "S", &draft.mid_eq, &draft.side_eq),
                ChannelMode::Matrix => return card(Vec::new()),
            };
        let active_primary = matches!(editor.channel, SpatialChannel::Left | SpatialChannel::Mid);
        let selected_bands = editor.channel_bands();
        let mut rows: Vec<Element<'_, Message>> = vec![
            row![
                text("每声道 EQ")
                    .font(typography::ui_font())
                    .size(self.px(typography::TITLE))
                    .color(accent),
                text(format!("编辑 {}", editor.channel.label()))
                    .font(typography::ui_font())
                    .size(caption)
                    .color(muted),
                text(format!("{} 段 / 上限 {}", selected_bands.len(), MAX_BANDS))
                    .font(typography::ui_font())
                    .size(caption)
                    .color(muted),
            ]
            .spacing(10)
            .align_y(Alignment::Center)
            .into(),
            row![
                legend_line(
                    accent,
                    format!("{primary_label}（实线）"),
                    caption,
                    text_color
                ),
                legend_line(
                    SECONDARY_COLOR,
                    format!("{secondary_label}（虚线）"),
                    caption,
                    text_color
                ),
                iced::widget::space::horizontal(),
                chip(
                    primary_label,
                    active_primary,
                    Some(Message::Spatial(SpatialMessage::SelectChannel(
                        if draft.channel_mode == ChannelMode::Stereo {
                            SpatialChannel::Left
                        } else {
                            SpatialChannel::Mid
                        },
                    ))),
                    accent,
                    muted,
                    label,
                ),
                chip(
                    secondary_label,
                    !active_primary,
                    Some(Message::Spatial(SpatialMessage::SelectChannel(
                        if draft.channel_mode == ChannelMode::Stereo {
                            SpatialChannel::Right
                        } else {
                            SpatialChannel::Side
                        },
                    ))),
                    accent,
                    muted,
                    label,
                ),
            ]
            .spacing(10)
            .align_y(Alignment::Center)
            .into(),
        ];

        let curve = canvas(SpatialCurveProgram {
            cache: &editor.cache,
            mode: draft.channel_mode,
            primary: primary_bands,
            secondary_bands,
            active_primary,
            sample_rate: editor.rate,
            view: editor.freq_view,
            selected: editor.selected_band,
            shift: self.shift_held,
            style: SpatialCurveStyle {
                accent,
                secondary: SECONDARY_COLOR,
                muted,
                text_color,
                label_size: caption,
                font: typography::ui_font(),
            },
        })
        .width(Length::Fill)
        .height(Length::Fixed(CURVE_HEIGHT));
        rows.push(
            container(curve)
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
        rows.push(
            row![
                text(format!("视图 {}", format_range(editor.freq_view)))
                    .font(typography::ui_font())
                    .size(label)
                    .color(text_color),
                text("左键建段/拖动 · 滚轮调 Q · Shift+滚轮调增益 · 中键平移 · 滚轮缩放")
                    .font(typography::ui_font())
                    .size(caption)
                    .color(muted),
                button(text("重置视图").font(typography::ui_font()).size(caption))
                    .on_press(Message::Spatial(SpatialMessage::ResetView))
                    .padding(4)
                    .style(crate::glass::glass(accent, muted, 5.0)),
            ]
            .spacing(10)
            .align_y(Alignment::Center)
            .into(),
        );

        let count = selected_bands.len();
        rows.push(
            row![
                text("频段")
                    .font(typography::ui_font())
                    .size(caption)
                    .color(muted),
                button(text("增加段").font(typography::ui_font()).size(label))
                    .on_press_maybe(
                        (count < MAX_BANDS).then_some(Message::Spatial(SpatialMessage::AddBand)),
                    )
                    .padding(5)
                    .style(crate::glass::glass(accent, muted, 5.0)),
                button(text("删除段").font(typography::ui_font()).size(label))
                    .on_press_maybe(
                        (count > 0 && editor.selected_band.is_some())
                            .then_some(Message::Spatial(SpatialMessage::RemoveBand)),
                    )
                    .padding(5)
                    .style(crate::glass::glass(accent, muted, 5.0)),
                text(format!("{count} 段 / 上限 {MAX_BANDS}"))
                    .font(typography::ui_font())
                    .size(caption)
                    .color(muted),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into(),
        );
        rows.push(selected_spatial_band_editor(
            self, accent, muted, text_color,
        ));
        if selected_bands.is_empty() {
            rows.push(note(
                "这个声道没有频段；点击曲线空白或「增加段」创建。",
                caption,
                muted,
            ));
        } else {
            let style = BandRowStyle {
                accent,
                muted,
                text: text_color,
                sample_rate: editor.rate,
                size: self.px(typography::BODY),
            };
            for (index, band) in selected_bands.iter().enumerate() {
                rows.push(band_row(
                    index,
                    band,
                    editor.selected_band == Some(index),
                    &style,
                ));
            }
        }
        card(rows)
    }
}
