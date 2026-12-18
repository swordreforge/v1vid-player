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

    fn preset_card<'a>(
        &'a self,
        editor: &'a SpatialEditor,
        accent: Color,
        muted: Color,
        label: f32,
        caption: f32,
    ) -> Element<'a, Message> {
        let saved = editor.saved_names();
        let state_label = if editor.preset_is_saved() {
            if editor.saved_modified() {
                " · 有未保存修改"
            } else {
                " · 已保存"
            }
        } else {
            " · 未保存"
        };
        let mut rows: Vec<Element<'_, Message>> = vec![
            row![
                text("空间预设")
                    .font(typography::ui_font())
                    .size(self.px(typography::TITLE))
                    .color(accent),
                text(format!("当前：{}{}", editor.draft.name.trim(), state_label))
                    .font(typography::ui_font())
                    .size(caption)
                    .color(muted),
                iced::widget::space::horizontal(),
                text(format!("已保存 {} 个", saved.len()))
                    .font(typography::ui_font())
                    .size(caption)
                    .color(muted),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        ];

        let mut load_row = row![
            text("加载预设")
                .font(typography::ui_font())
                .size(label)
                .width(Length::Fixed(86.0))
                .color(muted),
        ]
        .spacing(4)
        .align_y(Alignment::Center);
        if saved.is_empty() {
            load_row = load_row.push(
                text("尚无命名预设；在下方填写名称并点击「保存」")
                    .font(typography::ui_font())
                    .size(caption)
                    .color(muted),
            );
        } else {
            let selected = saved
                .iter()
                .find(|name| name.as_str() == editor.draft.name.trim());
            load_row = load_row.push(
                pick_list(saved, selected, |name: String| {
                    Message::Spatial(SpatialMessage::LoadPreset(name))
                })
                .placeholder("选择已保存的空间预设")
                .width(Length::Fixed(240.0)),
            );
        }
        rows.push(load_row.into());

        let can_ab = editor.loaded && (editor.on_b || editor.slot_b.is_some());
        rows.push(
            row![
                text("A/B 快照")
                    .font(typography::ui_font())
                    .size(label)
                    .width(Length::Fixed(86.0))
                    .color(muted),
                text(format!("当前：{}", if editor.on_b { "B" } else { "A" }))
                    .font(typography::ui_font())
                    .size(caption)
                    .color(accent),
                button(text("A/B 切换").font(typography::ui_font()).size(label))
                    .on_press_maybe(can_ab.then_some(Message::Spatial(SpatialMessage::ToggleAB)))
                    .padding(5)
                    .style(crate::glass::glass(accent, muted, 5.0)),
                button(text("复制到 B").font(typography::ui_font()).size(label))
                    .on_press_maybe(
                        editor
                            .loaded
                            .then_some(Message::Spatial(SpatialMessage::CopyToB)),
                    )
                    .padding(5)
                    .style(crate::glass::glass(accent, muted, 5.0)),
                text(if editor.slot_b.is_some() {
                    "B 槽已保存快照"
                } else {
                    "B 槽为空"
                })
                .font(typography::ui_font())
                .size(caption)
                .color(muted),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into(),
        );
        rows.push(note(
            "A/B 快照只保存在本次 UI 会话，切换只试听、不写入 config.json；编辑槽位后的滑条并松手/保存预设才会落盘。",
            caption,
            muted,
        ));

        let can_operate = editor.loaded && !editor.preset_busy;
        rows.push(
            row![
                text("预设名")
                    .font(typography::ui_font())
                    .size(label)
                    .width(Length::Fixed(86.0))
                    .color(muted),
                text_input("空间预设名称", &editor.preset_name)
                    .font(typography::ui_font())
                    .id(iced::widget::Id::new(SPATIAL_PRESET_NAME_INPUT))
                    .on_input(|name| Message::Spatial(SpatialMessage::PresetNameChanged(name)))
                    .on_submit(Message::Spatial(SpatialMessage::SavePreset))
                    .padding(6)
                    .width(Length::Fixed(240.0)),
                button(text("保存").font(typography::ui_font()).size(label))
                    .on_press_maybe(
                        can_operate.then_some(Message::Spatial(SpatialMessage::SavePreset)),
                    )
                    .padding(5)
                    .style(crate::glass::glass(accent, muted, 5.0)),
                button(text("重命名").font(typography::ui_font()).size(label))
                    .on_press_maybe(
                        can_operate.then_some(Message::Spatial(SpatialMessage::RenamePreset)),
                    )
                    .padding(5)
                    .style(crate::glass::glass(accent, muted, 5.0)),
                button(text("删除预设").font(typography::ui_font()).size(label))
                    .on_press_maybe(
                        can_operate.then_some(Message::Spatial(SpatialMessage::DeletePreset)),
                    )
                    .padding(5)
                    .style(crate::glass::glass(accent, muted, 5.0)),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into(),
        );
        if editor.preset_busy {
            rows.push(note("预设处理中…", caption, muted));
        }
        rows.push(note(
            "保存/重命名/删除写入 config.json.spatial.saved，IR 路径随预设保存；EQ 绑定在「参数均衡」页的预设区设置，加载绑定的 EQ 预设时会自动应用对应空间预设。重命名或删除空间预设不会反向改写已有 EQ 绑定，缺失的绑定会在参数均衡页提示。",
            caption,
            muted,
        ));
        card(rows)
    }

    fn enhancement_card<'a>(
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

    #[allow(clippy::too_many_arguments)]
    fn hrtf_card<'a>(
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

    #[allow(clippy::too_many_arguments)]
    fn room_card<'a>(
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

    fn channel_matrix_card<'a>(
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

    #[allow(clippy::too_many_arguments)]
    fn channel_eq_card<'a>(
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

    #[allow(clippy::too_many_arguments)]
    fn crossfeed_card<'a>(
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

    #[allow(clippy::too_many_arguments)]
    fn room_advanced_card<'a>(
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

fn hrtf_status(editor: &SpatialEditor, muted: Color) -> (String, Color) {
    if editor.hrtf_loading {
        return ("HRTF 加载中…".into(), muted);
    }
    if let Some(error) = &editor.hrtf_error {
        return (
            format!("HRTF 加载失败：{error}（保留当前 HRTF）"),
            WARNING_COLOR,
        );
    }
    if let Some(error) = &editor.status.hrtf_error {
        return (format!("HRTF 错误：{error}（HRTF 已旁路）"), WARNING_COLOR);
    }
    if editor.status.hrtf_loaded
        && let Some(info) = &editor.status.hrtf_info
    {
        return (
            format!(
                "已加载 {} · 文件 {:.1} kHz → 流 {:.1} kHz · {} taps · {} 个方向",
                info.source,
                info.source_rate as f32 / 1_000.0,
                info.stream_rate as f32 / 1_000.0,
                info.filter_len,
                info.measurements
            ),
            muted,
        );
    }
    (
        "未加载（启用内置配置时自动加载；自定义 SOFA 需点击导入）".into(),
        muted,
    )
}

fn crossfeed_label(preset: CrossfeedPreset) -> &'static str {
    match preset {
        CrossfeedPreset::Off => "关",
        CrossfeedPreset::Weak => "弱",
        CrossfeedPreset::Strong => "强",
        CrossfeedPreset::Custom => "自定义",
    }
}

fn ir_status(editor: &SpatialEditor, muted: Color) -> (String, Color) {
    if editor.ir_loading {
        return ("加载中…".into(), muted);
    }
    if let Some(error) = &editor.ir_error {
        return (format!("导入失败：{error}"), WARNING_COLOR);
    }
    if let Some(error) = &editor.status.ir_error {
        return (format!("IR 错误：{error}（房间校正已旁路）"), WARNING_COLOR);
    }
    if editor.status.ir_loaded
        && let Some(info) = &editor.status.ir_info
    {
        let mut line = format!(
            "已加载 {:.1} kHz · {} 声道 · {:.2} s",
            info.sample_rate as f32 / 1_000.0,
            info.channels,
            info.duration_ms / 1_000.0
        );
        if let Some(convolution) = editor.convolution()
            && convolution.normalize
        {
            line.push_str(&format!(
                " · 峰值归一化 {:+.1} dB",
                info.normalized_peak_gain_db
            ));
        }
        if !editor.ir_path_input.trim().is_empty() && editor.ir_path_input.trim() != info.path {
            line.push_str("（输入路径尚未导入）");
        }
        return (line, muted);
    }
    if let Some(path) = &editor.status.ir_path
        && !path.is_empty()
    {
        return ("路径已配置但未加载（房间校正已旁路）".into(), WARNING_COLOR);
    }
    ("未加载".into(), muted)
}

fn card<'a>(rows: Vec<Element<'a, Message>>) -> Element<'a, Message> {
    container(column(rows).spacing(7))
        .width(Length::Fill)
        .padding(12)
        .style(move |_| container::Style {
            background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.03))),
            border: Border {
                radius: 10.0.into(),
                width: 1.0,
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.08),
            },
            ..container::Style::default()
        })
        .into()
}

fn choice<'a>(
    label: &'a str,
    selected: bool,
    message: Message,
    accent: Color,
    muted: Color,
    size: f32,
) -> Element<'a, Message> {
    eq_choice(label, selected, message, accent, muted, size)
}

fn chip<'a>(
    label: &'a str,
    selected: bool,
    message: Option<Message>,
    accent: Color,
    muted: Color,
    size: f32,
) -> Element<'a, Message> {
    button(text(label).font(typography::ui_font()).size(size))
        .on_press_maybe(message)
        .padding([5, 10])
        .style(crate::glass::glass_selected(accent, muted, 6.0, selected))
        .into()
}

#[allow(clippy::too_many_arguments)]
fn slider_row<'a>(
    app: &'a App,
    label: &'a str,
    range: std::ops::RangeInclusive<f32>,
    value: f32,
    on_input: impl Fn(f32) -> Message + 'a,
    step: f32,
    display: String,
    accent: Color,
    muted: Color,
    text_color: Color,
) -> Element<'a, Message> {
    let _ = accent;
    row![
        text(label)
            .font(typography::ui_font())
            .size(app.px(typography::LABEL))
            .width(Length::Fixed(86.0))
            .color(muted),
        slider(range, value, on_input)
            .on_release(Message::Spatial(SpatialMessage::Commit))
            .step(step)
            .width(Length::Fill),
        text(display)
            .font(typography::ui_font())
            .size(app.px(typography::BODY))
            .width(Length::Fixed(82.0))
            .color(text_color),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

fn legend_line<'a>(
    color: Color,
    label: String,
    size: f32,
    text_color: Color,
) -> Element<'a, Message> {
    row![
        container("")
            .width(Length::Fixed(18.0))
            .height(Length::Fixed(3.0))
            .style(move |_| container::Style {
                background: Some(Background::Color(color)),
                border: Border {
                    radius: 1.5.into(),
                    ..Border::default()
                },
                ..container::Style::default()
            }),
        text(label)
            .font(typography::ui_font())
            .size(size)
            .color(text_color),
    ]
    .spacing(6)
    .align_y(Alignment::Center)
    .into()
}

#[cfg(test)]
mod tests;
