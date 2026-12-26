//! Spatial section of the equalizer page: layered simple/advanced controls,
//! IR import + preview, dual-channel EQ curve and static band editor.

use iced::widget::canvas;
use iced::widget::{button, column, container, pick_list, row, slider, text, text_input};
use iced::{Alignment, Background, Border, Color, Element, Length};

use v1vid_core::eq::MAX_BANDS;
use v1vid_core::spatial::{
    ChannelMode, ConvolutionChannelMode, CrossfeedPreset, HrtfProfile, SpatialPreset,
};

use crate::app::spatial::{
    MatrixPreset, SPATIAL_HRTF_PATH_INPUT, SPATIAL_IR_PATH_INPUT, SPATIAL_PRESET_NAME_INPUT,
    SpatialChannel, SpatialEditor,
};
use crate::app::view::eq::format::format_range;
use crate::app::view::eq::{CURVE_HEIGHT, WARNING_COLOR, choice as eq_choice, note};
use crate::app::view::spatial::curve::{
    IrPreviewProgram, SECONDARY_COLOR, SpatialCurveProgram, SpatialCurveStyle,
};
use crate::app::view::spatial::editor::{BandRowStyle, band_row, selected_spatial_band_editor};
use crate::app::view::spatial::format::{
    convolution_mode_label, format_balance, format_delay, format_gain, format_percent,
};
use crate::app::{App, Message, SpatialMessage};
use crate::typography;

mod curve;
mod editor;
mod format;

mod channel_eq;
mod crossfeed;
mod enhancement;
mod hrtf;
mod matrix;
mod preset;
mod room;
mod widgets;

use widgets::*;

impl App {
    pub(crate) fn spatial_body(&self) -> Element<'_, Message> {
        let accent = self.accent();
        let muted = self.muted();
        let text_color = self.text_color();
        let editor = &self.spatial_editor;
        let draft = &editor.draft;
        let bypassed = self.player.dsp_bypassed();
        let label_size = self.px(typography::LABEL);
        let caption = self.px(typography::CAPTION);
        let body = self.px(typography::BODY);

        let mut rows: Vec<Element<'_, Message>> = Vec::new();

        let mut toolbar = row![
            text("空间处理")
                .font(typography::ui_font())
                .size(self.px(typography::TITLE))
                .color(accent),
            choice(
                "开",
                editor.enabled,
                Message::Spatial(SpatialMessage::Enable(true)),
                accent,
                muted,
                label_size,
            ),
            choice(
                "关",
                !editor.enabled,
                Message::Spatial(SpatialMessage::Enable(false)),
                accent,
                muted,
                label_size,
            ),
            chip(
                "简洁",
                !editor.advanced,
                (!editor.advanced).then_some(Message::Spatial(SpatialMessage::ToggleAdvanced)),
                accent,
                muted,
                label_size,
            ),
            chip(
                "高级",
                editor.advanced,
                (!editor.advanced).then_some(Message::Spatial(SpatialMessage::ToggleAdvanced)),
                accent,
                muted,
                label_size,
            ),
            button(text("刷新").font(typography::ui_font()).size(label_size))
                .on_press(Message::Spatial(SpatialMessage::Refresh))
                .padding(6)
                .style(crate::glass::glass(accent, muted, 6.0)),
            button(text("重置").font(typography::ui_font()).size(label_size))
                .on_press_maybe(
                    editor
                        .loaded
                        .then_some(Message::Spatial(SpatialMessage::Reset))
                )
                .padding(6)
                .style(crate::glass::glass(accent, muted, 6.0)),
            button(text("撤销").font(typography::ui_font()).size(label_size))
                .on_press_maybe(
                    (!editor.undo.is_empty()).then_some(Message::Spatial(SpatialMessage::Undo)),
                )
                .padding(6)
                .style(crate::glass::glass(accent, muted, 6.0)),
            button(text("重做").font(typography::ui_font()).size(label_size))
                .on_press_maybe(
                    (!editor.redo.is_empty()).then_some(Message::Spatial(SpatialMessage::Redo)),
                )
                .padding(6)
                .style(crate::glass::glass(accent, muted, 6.0)),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        if editor.dirty {
            toolbar = toolbar.push(
                text("试听中…")
                    .font(typography::ui_font())
                    .size(caption)
                    .color(crate::app::view::eq::ISO_COLOR),
            );
        }
        if editor.loading || editor.ir_loading {
            toolbar = toolbar.push(
                text(if editor.ir_loading {
                    "加载 IR…"
                } else {
                    "读取中…"
                })
                .font(typography::ui_font())
                .size(caption)
                .color(muted),
            );
        }
        rows.push(toolbar.into());

        if bypassed {
            rows.push(note(
                "bit-perfect / native DSD 旁路软件 EQ、空间处理与响度补偿，曲线和参数只作参考。",
                caption,
                muted,
            ));
        } else if !editor.enabled {
            rows.push(note(
                "空间处理当前关闭；打开「开」后滑条预览才有声音。",
                caption,
                muted,
            ));
        }

        if let Some(error) = &editor.ui_error {
            rows.push(note(error.as_str(), caption, WARNING_COLOR));
        }
        if let Some(error) = &editor.ir_error {
            let suffix = if editor.status.ir_loaded {
                "（保留当前已加载的 IR）"
            } else {
                "（房间校正已旁路）"
            };
            rows.push(note(
                format!("IR 导入失败：{error}{suffix}"),
                caption,
                WARNING_COLOR,
            ));
        }
        if let Some(notice) = &editor.notice {
            rows.push(note(notice.as_str(), caption, muted));
        }

        rows.push(self.preset_card(editor, accent, muted, label_size, caption));

        let stream_rate = if editor.status.sample_rate != 0 {
            editor.status.sample_rate
        } else if self.player.output_rate != 0 {
            self.player.output_rate
        } else {
            48_000
        };
        let latency_frames = if editor.status.latency_frames > 0 {
            editor.status.latency_frames
        } else {
            self.player.spatial_latency_frames
        };
        let latency_ms = if editor.status.latency_ms > 0.0 {
            editor.status.latency_ms
        } else {
            self.player.spatial_latency_ms
        };
        let latency_text = if latency_frames > 0 {
            format!(
                "处理延迟 {} 帧 / {:.2} ms（进度已按空间处理延迟补偿）",
                latency_frames, latency_ms
            )
        } else {
            "空间处理延迟 0 ms".into()
        };
        rows.push(
            row![
                text(format!(
                    "输出流率 {:.1} kHz · 设计采样率 {:.1} kHz · {}",
                    self.player.output_rate.max(1) as f32 / 1_000.0,
                    stream_rate as f32 / 1_000.0,
                    latency_text
                ))
                .font(typography::ui_font())
                .size(caption)
                .color(muted),
            ]
            .spacing(8)
            .into(),
        );
        if let Some(info) = &editor.status.ir_info
            && info.sample_rate != info.stream_rate
        {
            rows.push(note(
                format!(
                    "房间校正按 {} Hz 流处理，IR 将从 {} Hz 重采样。",
                    info.stream_rate, info.sample_rate
                ),
                caption,
                muted,
            ));
        }

        rows.push(self.enhancement_card(draft, accent, muted, text_color));
        rows.push(self.hrtf_card(
            editor, draft, accent, muted, text_color, caption, label_size,
        ));

        let default_convolution = Default::default();
        let convolution = draft.convolution.as_ref().unwrap_or(&default_convolution);
        rows.push(self.room_card(
            editor,
            draft,
            convolution,
            accent,
            muted,
            text_color,
            caption,
            body,
        ));

        if editor.advanced {
            rows.push(note("高级", self.px(typography::TITLE), accent));
            rows.push(self.channel_matrix_card(draft, accent, muted, text_color, label_size));
            if draft.channel_mode != ChannelMode::Matrix {
                rows.push(
                    self.channel_eq_card(editor, draft, accent, muted, text_color, caption, body),
                );
            }
            rows.push(self.crossfeed_card(draft, accent, muted, text_color, caption, label_size));
            rows.push(self.room_advanced_card(
                editor,
                draft,
                convolution,
                accent,
                muted,
                text_color,
                caption,
                label_size,
            ));
        }

        rows.push(note(
            "拖动滑条实时试听，松手写入 config.json；快速拖动时预览每 60 ms 合并一次。IR 只在点击导入/回车时加载。命名预设保存活动配置、IR 路径与 HRTF 配置，撤销/重做只在本次 UI 会话内保留。",
            caption,
            muted,
        ));

        column(rows).spacing(10).into()
    }
}

#[cfg(test)]
mod tests;
