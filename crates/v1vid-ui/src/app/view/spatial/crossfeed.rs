//! Crossfeed card.

use super::*;

impl App {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn crossfeed_card<'a>(
        &'a self,
        draft: &'a SpatialPreset,
        accent: Color,
        muted: Color,
        text_color: Color,
        caption: f32,
        label: f32,
    ) -> Element<'a, Message> {
        let mut rows: Vec<Element<'_, Message>> = vec![
            text("交叉馈送高级")
                .font(typography::ui_font())
                .size(self.px(typography::TITLE))
                .color(accent)
                .into(),
        ];
        let mut presets = row![
            text("预设")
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
            (CrossfeedPreset::Custom, "自定义"),
        ] {
            presets = presets.push(chip(
                name,
                draft.crossfeed.preset == preset,
                Some(Message::Spatial(SpatialMessage::CrossfeedPreset(preset))),
                accent,
                muted,
                label,
            ));
        }
        rows.push(presets.into());
        if draft.crossfeed.preset == CrossfeedPreset::Custom {
            rows.push(slider_row(
                self,
                "截止",
                100.0..=3_000.0,
                draft.crossfeed.cutoff_hz.clamp(100.0, 3_000.0),
                |value| Message::Spatial(SpatialMessage::CrossfeedCutoff(value)),
                1.0,
                format!("{:.0} Hz", draft.crossfeed.cutoff_hz),
                accent,
                muted,
                text_color,
            ));
            rows.push(slider_row(
                self,
                "延迟",
                0.05..=2.0,
                draft.crossfeed.delay_ms.clamp(0.05, 2.0),
                |value| Message::Spatial(SpatialMessage::CrossfeedDelay(value)),
                0.01,
                format!("{:.2} ms", draft.crossfeed.delay_ms),
                accent,
                muted,
                text_color,
            ));
            rows.push(slider_row(
                self,
                "串音",
                0.0..=0.8,
                draft.crossfeed.cross_gain.clamp(0.0, 0.8),
                |value| Message::Spatial(SpatialMessage::CrossfeedGain(value)),
                0.01,
                format!("{:.2}", draft.crossfeed.cross_gain),
                accent,
                muted,
                text_color,
            ));
            rows.push(slider_row(
                self,
                "直接增益",
                0.0..=1.5,
                draft.crossfeed.direct_gain_comp.clamp(0.0, 1.5),
                |value| Message::Spatial(SpatialMessage::CrossfeedDirectGain(value)),
                0.01,
                format!("{:.2}", draft.crossfeed.direct_gain_comp),
                accent,
                muted,
                text_color,
            ));
            rows.push(note(
                "自定义参数拖动预览，松手保存；切回弱/强会恢复对应内置参数。",
                caption,
                muted,
            ));
        } else {
            rows.push(note(
                "选择「自定义」后可调整截止频率、延迟、串音与直接增益补偿。",
                caption,
                muted,
            ));
        }
        card(rows)
    }
}
