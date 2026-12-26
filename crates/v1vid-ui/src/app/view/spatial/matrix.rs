//! Channel matrix card.

use super::*;

impl App {
    pub(super) fn channel_matrix_card<'a>(
        &'a self,
        draft: &'a SpatialPreset,
        accent: Color,
        muted: Color,
        text_color: Color,
        label: f32,
    ) -> Element<'a, Message> {
        let caption = self.px(typography::CAPTION);
        let mut rows: Vec<Element<'_, Message>> = vec![
            text("通道 / 矩阵")
                .font(typography::ui_font())
                .size(self.px(typography::TITLE))
                .color(accent)
                .into(),
        ];
        let mut modes = row![
            text("通道模式")
                .font(typography::ui_font())
                .size(label)
                .width(Length::Fixed(86.0))
                .color(muted),
            chip(
                "立体声",
                draft.channel_mode == ChannelMode::Stereo,
                Some(Message::Spatial(SpatialMessage::ChannelMode(
                    ChannelMode::Stereo
                ))),
                accent,
                muted,
                label,
            ),
            chip(
                "Mid-Side",
                draft.channel_mode == ChannelMode::MidSide,
                Some(Message::Spatial(SpatialMessage::ChannelMode(
                    ChannelMode::MidSide
                ))),
                accent,
                muted,
                label,
            ),
            chip(
                "矩阵",
                draft.channel_mode == ChannelMode::Matrix,
                Some(Message::Spatial(SpatialMessage::ChannelMode(
                    ChannelMode::Matrix
                ))),
                accent,
                muted,
                label,
            ),
        ]
        .spacing(4)
        .align_y(Alignment::Center);
        modes = modes.spacing(4);
        rows.push(modes.into());

        let current = MatrixPreset::from_current(draft);
        let mut matrix = row![
            text("矩阵预设")
                .font(typography::ui_font())
                .size(label)
                .width(Length::Fixed(86.0))
                .color(muted),
            chip(
                "直通",
                current == Some(MatrixPreset::Identity),
                Some(Message::Spatial(SpatialMessage::MatrixPreset(
                    MatrixPreset::Identity
                ))),
                accent,
                muted,
                label,
            ),
            chip(
                "左右交换",
                current == Some(MatrixPreset::Swap),
                Some(Message::Spatial(SpatialMessage::MatrixPreset(
                    MatrixPreset::Swap
                ))),
                accent,
                muted,
                label,
            ),
            chip(
                "单声道",
                current == Some(MatrixPreset::Mono),
                Some(Message::Spatial(SpatialMessage::MatrixPreset(
                    MatrixPreset::Mono
                ))),
                accent,
                muted,
                label,
            ),
        ]
        .spacing(4)
        .align_y(Alignment::Center);
        matrix = matrix.push(chip(
            "自定义",
            current.is_none(),
            None,
            accent,
            muted,
            label,
        ));
        rows.push(matrix.into());
        if draft.channel_mode == ChannelMode::Matrix {
            let matrix = draft.matrix;
            rows.push(note(
                "自定义 2×2 矩阵（范围 ±2.00）：L' = LL·L + LR·R，R' = RL·L + RR·R。拖动数值试听，松手写入配置。",
                caption,
                muted,
            ));
            rows.push(slider_row(
                self,
                "LL（L→L）",
                -2.0..=2.0,
                matrix.ll.clamp(-2.0, 2.0),
                |value| Message::Spatial(SpatialMessage::MatrixLl(value)),
                0.01,
                format!("{:+.2}", matrix.ll),
                accent,
                muted,
                text_color,
            ));
            rows.push(slider_row(
                self,
                "LR（R→L）",
                -2.0..=2.0,
                matrix.lr.clamp(-2.0, 2.0),
                |value| Message::Spatial(SpatialMessage::MatrixLr(value)),
                0.01,
                format!("{:+.2}", matrix.lr),
                accent,
                muted,
                text_color,
            ));
            rows.push(slider_row(
                self,
                "RL（L→R）",
                -2.0..=2.0,
                matrix.rl.clamp(-2.0, 2.0),
                |value| Message::Spatial(SpatialMessage::MatrixRl(value)),
                0.01,
                format!("{:+.2}", matrix.rl),
                accent,
                muted,
                text_color,
            ));
            rows.push(slider_row(
                self,
                "RR（R→R）",
                -2.0..=2.0,
                matrix.rr.clamp(-2.0, 2.0),
                |value| Message::Spatial(SpatialMessage::MatrixRr(value)),
                0.01,
                format!("{:+.2}", matrix.rr),
                accent,
                muted,
                text_color,
            ));
        } else {
            rows.push(note(
                "矩阵预设会自动切到矩阵模式；切到矩阵模式后可拖动自定义 2×2 数值面板。",
                caption,
                muted,
            ));
        }
        card(rows)
    }
}
