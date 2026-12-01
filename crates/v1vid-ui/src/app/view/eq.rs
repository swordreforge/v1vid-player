//! Equalizer page: preset toolbar, response curve and band list.
//!
//! M3 renders the curve and band list read-only; band sliders and the local
//! preview draft arrive in M3-4. The toolbar actions (enable, preset load,
//! flat) go straight through the existing IPC so the page is useful on its
//! own.

use iced::widget::canvas;
use iced::widget::canvas::{Frame, Path, Stroke};
use iced::widget::{
    button, column, container, pick_list, row, scrollable, slider, text, text_input,
};
use iced::{Alignment, Background, Border, Color, Element, Event, Length, Point, Rectangle, Size};

use v1vid_core::eq::{DynamicMode, EqBand, EqPreset, EqResponse, FilterKind, MAX_BANDS};
use v1vid_core::equal_loudness::{EqualLoudness, EqualLoudnessConfig, iso_contour_difference_db};
use v1vid_core::spectrum::{BANDS_PER_OCTAVE, SpectrumStatus};

use super::super::eq::{
    IMPORT_PATH_INPUT, MAX_FREQ, MIN_FREQ, PRESET_NAME_INPUT, ZOOM_STEP, frequency_at, pan_view,
    zoom_view,
};
use super::super::{App, Message};
use crate::typography;

const ISO_COLOR: Color = Color::from_rgb(0.95, 0.72, 0.30);
const LOUDNESS_COLOR: Color = Color::from_rgb(0.34, 0.78, 0.64);
const WARNING_COLOR: Color = Color::from_rgb(0.95, 0.55, 0.45);
const SPECTRUM_COLOR: Color = Color::from_rgb(0.72, 0.76, 0.82);
/// The grey area uses its own vertical scale (the left axis is EQ gain).
const SPECTRUM_FLOOR_DB: f32 = -60.0;
/// Fraction of the plot kept clear above the loudest band.
const SPECTRUM_TOP_INSET: f32 = 0.08;

const MIN_DB: f32 = -24.0;
const MAX_DB: f32 = 24.0;
const PLOT_LEFT: f32 = 42.0;
const PLOT_RIGHT: f32 = 10.0;
const PLOT_TOP: f32 = 8.0;
const PLOT_BOTTOM: f32 = 22.0;
const CURVE_HEIGHT: f32 = 240.0;
/// How close the pointer has to be to a band dot to grab it, in pixels.
const HANDLE_HIT_RADIUS: f32 = 12.0;

impl App {
    pub(crate) fn eq_page(&self) -> Element<'_, Message> {
        let accent = self.accent();
        let muted = self.muted();
        let text_color = self.text_color();
        let editor = &self.eq_editor;
        let rate = if self.player.output_rate == 0 {
            48_000
        } else {
            self.player.output_rate
        };
        let bypassed = self.player.bitperfect || self.player.native_dsd;
        let loudness = LoudnessCurve {
            enabled: self.player.loudness_enabled && !bypassed,
            amount: self.player.loudness_amount,
            volume: self.player.volume,
        };

        let mut rows: Vec<Element<'_, Message>> = vec![
            row![
                text("均衡")
                    .size(self.px(typography::HEADING))
                    .color(accent),
                text(track_context(self))
                    .size(self.px(typography::LABEL))
                    .color(muted),
            ]
            .spacing(12)
            .align_y(Alignment::Center)
            .into(),
        ];

        let mut toolbar = row![
            text("EQ").size(self.px(typography::BODY)).color(muted),
            choice(
                "开",
                editor.enabled,
                Message::EqEnable(true),
                accent,
                muted,
                self.px(typography::LABEL),
            ),
            choice(
                "关",
                !editor.enabled,
                Message::EqEnable(false),
                accent,
                muted,
                self.px(typography::LABEL),
            ),
            text(format!("预设：{}", editor.draft.name))
                .size(self.px(typography::LABEL))
                .color(text_color),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        let saved: Vec<String> = editor
            .config
            .as_ref()
            .map(|config| {
                config
                    .saved
                    .iter()
                    .map(|preset| preset.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        if !saved.is_empty() {
            let selected = saved
                .iter()
                .find(|name| name.as_str() == editor.draft.name)
                .cloned();
            toolbar = toolbar.push(
                pick_list(saved, selected, Message::EqPresetLoad)
                    .placeholder("加载预设")
                    .width(Length::Fixed(220.0)),
            );
        }

        toolbar = toolbar
            .push(
                button(text("平坦").size(self.px(typography::LABEL)))
                    .on_press(Message::EqFlat)
                    .padding(6)
                    .style(crate::glass::glass(accent, muted, 6.0)),
            )
            .push(
                button(text("刷新").size(self.px(typography::LABEL)))
                    .on_press(Message::EqRefresh)
                    .padding(6)
                    .style(crate::glass::glass(accent, muted, 6.0)),
            )
            .push(choice(
                "频谱",
                editor.show_spectrum,
                Message::EqToggleSpectrum,
                accent,
                muted,
                self.px(typography::LABEL),
            ))
            .push(
                button(text("撤销").size(self.px(typography::LABEL)))
                    .on_press_maybe((!editor.undo.is_empty()).then_some(Message::EqUndo))
                    .padding(6)
                    .style(crate::glass::glass(accent, muted, 6.0)),
            )
            .push(
                button(text("重做").size(self.px(typography::LABEL)))
                    .on_press_maybe((!editor.redo.is_empty()).then_some(Message::EqRedo))
                    .padding(6)
                    .style(crate::glass::glass(accent, muted, 6.0)),
            );

        if editor.dirty {
            toolbar = toolbar.push(
                text("试听中…")
                    .size(self.px(typography::CAPTION))
                    .color(ISO_COLOR),
            );
        }

        if editor.loading {
            toolbar = toolbar.push(
                text("读取中…")
                    .size(self.px(typography::CAPTION))
                    .color(muted),
            );
        }

        rows.push(toolbar.into());

        let band_count = editor.draft.bands.len();
        rows.push(
            row![
                text("频段").size(self.px(typography::CAPTION)).color(muted),
                button(text("增加段").size(self.px(typography::LABEL)))
                    .on_press_maybe((band_count < MAX_BANDS).then_some(Message::EqAddBand))
                    .padding(5)
                    .style(crate::glass::glass(accent, muted, 5.0)),
                button(text("删除段").size(self.px(typography::LABEL)))
                    .on_press_maybe((band_count > 1).then_some(Message::EqRemoveBand))
                    .padding(5)
                    .style(crate::glass::glass(accent, muted, 5.0)),
                text(format!("{} 段 / 上限 {MAX_BANDS}", band_count))
                    .size(self.px(typography::CAPTION))
                    .color(muted),
                iced::widget::space::horizontal(),
                text(format!("A/B 当前：{}", if editor.on_b { "B" } else { "A" }))
                    .size(self.px(typography::CAPTION))
                    .color(text_color),
                button(text("A/B").size(self.px(typography::LABEL)))
                    .on_press_maybe(
                        (editor.on_b || editor.slot_b.is_some()).then_some(Message::EqToggleAB),
                    )
                    .padding(5)
                    .style(crate::glass::glass(accent, muted, 5.0)),
                button(text("复制到 B").size(self.px(typography::LABEL)))
                    .on_press(Message::EqCopyToB)
                    .padding(5)
                    .style(crate::glass::glass(accent, muted, 5.0)),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into(),
        );

        rows.push(
            row![
                text("预设名")
                    .size(self.px(typography::CAPTION))
                    .color(muted),
                text_input("预设名称", &editor.preset_name)
                    .id(iced::widget::Id::new(PRESET_NAME_INPUT))
                    .on_input(Message::EqPresetNameChanged)
                    .padding(6)
                    .width(Length::Fixed(220.0)),
                button(text("保存").size(self.px(typography::LABEL)))
                    .on_press(Message::EqSavePreset)
                    .padding(5)
                    .style(crate::glass::glass(accent, muted, 5.0)),
                button(text("重命名").size(self.px(typography::LABEL)))
                    .on_press(Message::EqRenamePreset)
                    .padding(5)
                    .style(crate::glass::glass(accent, muted, 5.0)),
                button(text("删除预设").size(self.px(typography::LABEL)))
                    .on_press(Message::EqDeletePreset)
                    .padding(5)
                    .style(crate::glass::glass(accent, muted, 5.0)),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into(),
        );

        rows.push(
            row![
                text("导入").size(self.px(typography::CAPTION)).color(muted),
                text_input("AutoEQ / Equalizer APO 文本路径", &editor.import_path)
                    .id(iced::widget::Id::new(IMPORT_PATH_INPUT))
                    .on_input(Message::EqImportPathChanged)
                    .on_submit(Message::EqImport)
                    .padding(6)
                    .width(Length::Fill),
                button(text("导入").size(self.px(typography::LABEL)))
                    .on_press(Message::EqImport)
                    .padding(5)
                    .style(crate::glass::glass(accent, muted, 5.0)),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into(),
        );

        if let Some(notice) = &editor.notice {
            rows.push(note(notice.as_str(), self.px(typography::CAPTION), muted));
        }

        if let Some(status) = &editor.status {
            rows.push(
                text(status.as_str())
                    .size(self.px(typography::CAPTION))
                    .color(WARNING_COLOR)
                    .into(),
            );
        }
        if bypassed {
            rows.push(note(
                "bit-perfect / native DSD 旁路软件 EQ 与响度补偿，曲线只作参考。",
                self.px(typography::CAPTION),
                muted,
            ));
        } else if !editor.enabled {
            rows.push(note(
                "EQ 当前关闭；打开「开」后滑条预览才有声音。",
                self.px(typography::CAPTION),
                muted,
            ));
        }

        let loudness_label = if loudness.enabled {
            format!("响度补偿 @{:.0}%", self.player.volume * 100.0)
        } else {
            "响度补偿（关）".to_string()
        };
        let spectrum_label = match (&editor.spectrum, editor.spectrum_status) {
            (Some(spectrum), SpectrumStatus::Ready) => format!(
                "平均频谱（抽样 {:.0} s · 独立刻度）",
                spectrum.coverage_ms as f32 / 1_000.0
            ),
            (_, SpectrumStatus::Running) => "平均频谱（分析中…）".to_string(),
            (_, SpectrumStatus::Error) => "平均频谱（不可用）".to_string(),
            (_, SpectrumStatus::Unavailable) => {
                if self.player.track.is_some() {
                    "平均频谱（不可用）".to_string()
                } else {
                    "平均频谱（待播放）".to_string()
                }
            }
            _ => "平均频谱（独立刻度）".to_string(),
        };
        let mut legends = row![
            legend(accent, "EQ 响应", self.px(typography::CAPTION), text_color),
            legend(
                ISO_COLOR,
                "ISO 226 60↔80 phon 参考",
                self.px(typography::CAPTION),
                muted
            ),
            legend(
                LOUDNESS_COLOR,
                loudness_label,
                self.px(typography::CAPTION),
                muted
            ),
        ]
        .spacing(18)
        .align_y(Alignment::Center);
        if editor.show_spectrum {
            legends = legends.push(legend(
                SPECTRUM_COLOR,
                spectrum_label,
                self.px(typography::CAPTION),
                muted,
            ));
        }
        rows.push(legends.into());

        let curve = canvas(CurveProgram {
            cache: &editor.cache,
            preset: &editor.draft,
            sample_rate: rate as f32,
            view: editor.freq_view,
            selected: editor.selected,
            shift: self.shift_held,
            loudness,
            spectrum: if editor.show_spectrum {
                editor
                    .spectrum
                    .as_ref()
                    .map(|spectrum| spectrum.bands.as_slice())
            } else {
                None
            },
            accent,
            muted,
            text_color,
            label_size: self.px(typography::CAPTION),
            font: self.default_font,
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
                    .size(self.px(typography::LABEL))
                    .color(text_color),
                text("左键点击/拖动曲线建段或移动 · 滚轮调 Q · Shift+滚轮调增益 · 中键拖动平移 · 滚轮缩放")
                    .size(self.px(typography::CAPTION))
                    .color(muted),
                button(text("重置视图").size(self.px(typography::CAPTION)))
                    .on_press(Message::EqResetView)
                    .padding(4)
                    .style(crate::glass::glass(accent, muted, 5.0)),
            ]
            .spacing(10)
            .align_y(Alignment::Center)
            .into(),
        );

        if editor.show_spectrum {
            let spectrum_note = match editor.spectrum_status {
                SpectrumStatus::Running => Some("频谱分析中…（后台抽样，不影响播放）".to_string()),
                SpectrumStatus::Error => Some(format!(
                    "频谱分析失败：{}",
                    editor.spectrum_message.as_deref().unwrap_or("未知错误")
                )),
                SpectrumStatus::Unavailable if self.player.track.is_some() => {
                    Some("该曲目没有可用的平均频谱（静音或过短）。".to_string())
                }
                _ => None,
            };
            if let Some(message) = spectrum_note {
                rows.push(note(message, self.px(typography::CAPTION), muted));
            }
        }

        rows.push(selected_band_editor(self, accent, muted, text_color));

        rows.push(
            row![
                text("频段").size(self.px(typography::TITLE)).color(accent),
                text(format!(
                    "{} 段 · {} Hz 设计 · preamp {:+.1} dB",
                    editor.draft.bands.len(),
                    rate,
                    editor.draft.preamp_db
                ))
                .size(self.px(typography::CAPTION))
                .color(muted),
            ]
            .spacing(10)
            .align_y(Alignment::Center)
            .into(),
        );

        if editor.draft.bands.is_empty() {
            rows.push(note(
                "这个预设没有频段。",
                self.px(typography::LABEL),
                muted,
            ));
        } else {
            let band_style = BandRowStyle {
                accent,
                muted,
                text: text_color,
                sample_rate: rate as f32,
                size: self.px(typography::BODY),
            };
            for (index, band) in editor.draft.bands.iter().enumerate() {
                rows.push(band_row(
                    index,
                    band,
                    editor.selected == Some(index),
                    &band_style,
                ));
            }
        }

        rows.push(note(
            "拖动滑条实时试听，松手写入 config.json；快速拖动时预览每 60 ms 合并一次。撤销/重做只在本次 UI 会话内保留。",
            self.px(typography::CAPTION),
            muted,
        ));

        scrollable(column(rows).spacing(10)).into()
    }
}

fn track_context(app: &App) -> String {
    match &app.player.track {
        Some(track) if !track.album.is_empty() => format!("{} · {}", track.title, track.album),
        Some(track) => track.title.clone(),
        None => "未播放".into(),
    }
}

fn note<'a>(message: impl Into<String>, size: f32, color: Color) -> Element<'a, Message> {
    text(message.into()).size(size).color(color).into()
}

fn choice<'a>(
    label: &'a str,
    selected: bool,
    message: Message,
    accent: Color,
    muted: Color,
    size: f32,
) -> Element<'a, Message> {
    button(text(label).size(size))
        .on_press(message)
        .width(Length::Fixed(52.0))
        .padding(6)
        .style(crate::glass::glass_selected(accent, muted, 6.0, selected))
        .into()
}

fn legend<'a>(
    color: Color,
    label: impl Into<String>,
    size: f32,
    text_color: Color,
) -> Element<'a, Message> {
    row![
        swatch(color),
        text(label.into()).size(size).color(text_color)
    ]
    .spacing(6)
    .align_y(Alignment::Center)
    .into()
}

fn swatch<'a>(color: Color) -> Element<'a, Message> {
    container("")
        .width(Length::Fixed(16.0))
        .height(Length::Fixed(3.0))
        .style(move |_| container::Style {
            background: Some(Background::Color(color)),
            border: Border {
                radius: 1.5.into(),
                ..Border::default()
            },
            ..container::Style::default()
        })
        .into()
}

struct SliderStyle {
    label: f32,
    value: f32,
    muted: Color,
    text: Color,
}

fn selected_band_editor<'a>(
    app: &'a App,
    accent: Color,
    muted: Color,
    text_color: Color,
) -> Element<'a, Message> {
    let editor = &app.eq_editor;
    let Some(index) = editor.selected else {
        return note(
            "选择一个频段后调整类型、频率、增益和 Q。",
            app.px(typography::LABEL),
            muted,
        );
    };
    let Some(band) = editor.draft.bands.get(index) else {
        return note(
            "选择一个频段后调整类型、频率、增益和 Q。",
            app.px(typography::LABEL),
            muted,
        );
    };
    let rate = if app.player.output_rate == 0 {
        48_000
    } else {
        app.player.output_rate
    };

    let style = SliderStyle {
        label: app.px(typography::LABEL),
        value: app.px(typography::BODY),
        muted,
        text: text_color,
    };

    let solo = editor.solo == Some(index);
    let mut header = row![
        text(format!("#{:02}  {}", index + 1, kind_label(band.kind)))
            .size(app.px(typography::TITLE))
            .color(text_color),
        button(text(if band.enabled { "旁路" } else { "启用" }).size(style.label))
            .on_press(Message::EqToggleBand(index))
            .padding(5)
            .style(crate::glass::glass(accent, muted, 5.0)),
        button(text(if solo { "取消 SOLO" } else { "SOLO" }).size(style.label))
            .on_press(Message::EqSolo(index))
            .padding(5)
            .style(crate::glass::glass_selected(accent, muted, 5.0, solo)),
        text(if band.enabled {
            "启用中"
        } else {
            "已旁路"
        })
        .size(app.px(typography::CAPTION))
        .color(muted),
    ]
    .spacing(10)
    .align_y(Alignment::Center);
    if band.dynamic.is_some() {
        header = header.push(
            text("动态")
                .size(app.px(typography::CAPTION))
                .color(ISO_COLOR),
        );
    }
    if solo {
        header = header.push(
            text("SOLO 只影响试听，不写入 config.json")
                .size(app.px(typography::CAPTION))
                .color(ISO_COLOR),
        );
    }

    let mut rows = column![header, kind_row(app, index, band, accent, muted)].spacing(7);
    rows = rows.push(slider_row(
        "频率",
        MIN_FREQ.log10()..=MAX_FREQ.log10(),
        band.freq
            .max(MIN_FREQ)
            .log10()
            .clamp(MIN_FREQ.log10(), MAX_FREQ.log10()),
        Message::EqBandFreq,
        0.002,
        format_freq(band.freq),
        &style,
    ));
    if band.kind.uses_gain() {
        rows = rows.push(slider_row(
            "增益",
            -24.0..=24.0,
            band.gain_db.clamp(-24.0, 24.0),
            Message::EqBandGain,
            0.1,
            format!("{:+.1} dB", band.gain_db),
            &style,
        ));
    }
    rows = rows.push(slider_row(
        "Q",
        -1.0..=1.0,
        band.q.max(0.1).log10().clamp(-1.0, 1.0),
        Message::EqBandQ,
        0.005,
        format!("{:.2}", band.q),
        &style,
    ));

    if band.freq > rate as f32 * 0.49 {
        rows = rows.push(note(
            format!(
                "该段 {:+.0} Hz 超过当前输出采样率 {} Hz 的 Nyquist，会被 clamp。",
                band.freq, rate
            ),
            app.px(typography::CAPTION),
            WARNING_COLOR,
        ));
    }

    rows = rows.push(dynamic_editor(app, index, band, accent, muted, text_color));
    rows = rows.push(note(
        "拖动滑条试听，松手保存；类型和动态开关是结构性修改，立即提交。",
        app.px(typography::CAPTION),
        muted,
    ));

    container(rows)
        .width(Length::Fill)
        .padding(10)
        .style(move |_| container::Style {
            background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.03))),
            border: Border {
                radius: 8.0.into(),
                width: 1.0,
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.06),
            },
            ..container::Style::default()
        })
        .into()
}

fn kind_row<'a>(
    app: &'a App,
    _index: usize,
    band: &'a EqBand,
    accent: Color,
    muted: Color,
) -> Element<'a, Message> {
    let size = app.px(typography::LABEL);
    let mut kinds = row![
        text("类型")
            .size(app.px(typography::CAPTION))
            .width(Length::Fixed(42.0))
            .color(muted)
    ]
    .spacing(4)
    .align_y(Alignment::Center);

    for kind in [
        FilterKind::Peaking,
        FilterKind::LowShelf,
        FilterKind::HighShelf,
        FilterKind::LowPass,
        FilterKind::HighPass,
        FilterKind::BandPass,
        FilterKind::Notch,
        FilterKind::AllPass,
    ] {
        kinds = kinds.push(
            button(text(kind_label(kind)).size(size))
                .on_press(Message::EqKind(kind))
                .padding([3, 6])
                .style(crate::glass::glass_selected(
                    accent,
                    muted,
                    5.0,
                    band.kind == kind,
                )),
        );
    }

    kinds.into()
}

fn dynamic_editor<'a>(
    app: &'a App,
    _index: usize,
    band: &'a EqBand,
    accent: Color,
    muted: Color,
    text_color: Color,
) -> Element<'a, Message> {
    let size = app.px(typography::LABEL);
    let Some(dynamic) = band.dynamic.as_ref() else {
        return row![
            text("动态")
                .size(app.px(typography::CAPTION))
                .width(Length::Fixed(42.0))
                .color(muted),
            button(text("添加动态").size(size))
                .on_press(Message::EqToggleDynamic)
                .padding(5)
                .style(crate::glass::glass(accent, muted, 5.0)),
            text("cut/boost，阈值按频段 RMS dBFS")
                .size(app.px(typography::CAPTION))
                .color(muted),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .into();
    };

    let style = SliderStyle {
        label: app.px(typography::LABEL),
        value: app.px(typography::BODY),
        muted,
        text: text_color,
    };

    let mut header = row![
        text("动态")
            .size(app.px(typography::CAPTION))
            .width(Length::Fixed(42.0))
            .color(muted),
        choice(
            "Cut",
            dynamic.mode == DynamicMode::Cut,
            Message::EqDynamicMode(DynamicMode::Cut),
            accent,
            muted,
            size,
        ),
        choice(
            "Boost",
            dynamic.mode == DynamicMode::Boost,
            Message::EqDynamicMode(DynamicMode::Boost),
            accent,
            muted,
            size,
        ),
    ]
    .spacing(4)
    .align_y(Alignment::Center);
    header = header.push(
        button(text("关闭动态").size(size))
            .on_press(Message::EqToggleDynamic)
            .padding(5)
            .style(crate::glass::glass(accent, muted, 5.0)),
    );

    let mut rows = column![header].spacing(7);
    rows = rows.push(slider_row(
        "阈值",
        -60.0..=0.0,
        dynamic.threshold_db.clamp(-60.0, 0.0),
        Message::EqDynamicThreshold,
        0.5,
        format!("{:.1} dB", dynamic.threshold_db),
        &style,
    ));
    rows = rows.push(slider_row(
        "比率",
        1.0..=20.0,
        dynamic.ratio.clamp(1.0, 20.0),
        Message::EqDynamicRatio,
        0.1,
        format!("{:.1}:1", dynamic.ratio),
        &style,
    ));
    rows = rows.push(slider_row(
        "范围",
        0.0..=24.0,
        dynamic.range_db.clamp(0.0, 24.0),
        Message::EqDynamicRange,
        0.5,
        format!("{:.1} dB", dynamic.range_db),
        &style,
    ));
    rows = rows.push(slider_row(
        "攻击",
        0.5..=200.0,
        dynamic.attack_ms.clamp(0.5, 200.0),
        Message::EqDynamicAttack,
        0.5,
        format!("{:.1} ms", dynamic.attack_ms),
        &style,
    ));
    rows = rows.push(slider_row(
        "释放",
        5.0..=2_000.0,
        dynamic.release_ms.clamp(5.0, 2_000.0),
        Message::EqDynamicRelease,
        5.0,
        format!("{:.0} ms", dynamic.release_ms),
        &style,
    ));

    let detect = row![
        text("检测 Q")
            .size(app.px(typography::CAPTION))
            .width(Length::Fixed(42.0))
            .color(muted),
        choice(
            "自动",
            dynamic.detect_q.is_none(),
            Message::EqDynamicDetectAuto(true),
            accent,
            muted,
            size,
        ),
        choice(
            "手动",
            dynamic.detect_q.is_some(),
            Message::EqDynamicDetectAuto(false),
            accent,
            muted,
            size,
        ),
    ]
    .spacing(4)
    .align_y(Alignment::Center);
    rows = rows.push(detect);

    if let Some(q) = dynamic.detect_q {
        rows = rows.push(slider_row(
            "Q",
            0.5..=4.0,
            q.clamp(0.5, 4.0),
            Message::EqDynamicDetectQ,
            0.01,
            format!("{q:.2}"),
            &style,
        ));
    } else {
        rows = rows.push(note(
            "自动：检测 Q 跟随频段 Q，最高 1.0。",
            app.px(typography::CAPTION),
            muted,
        ));
    }

    rows.into()
}

fn slider_row<'a>(
    label: &'a str,
    range: std::ops::RangeInclusive<f32>,
    value: f32,
    message: fn(f32) -> Message,
    step: f32,
    display: String,
    style: &SliderStyle,
) -> Element<'a, Message> {
    row![
        text(label)
            .size(style.label)
            .width(Length::Fixed(42.0))
            .color(style.muted),
        slider(range, value, message)
            .on_release(Message::EqBandCommit)
            .step(step)
            .width(Length::Fill),
        text(display)
            .size(style.value)
            .width(Length::Fixed(82.0))
            .color(style.text),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

struct BandRowStyle {
    accent: Color,
    muted: Color,
    text: Color,
    sample_rate: f32,
    size: f32,
}

fn band_row<'a>(
    index: usize,
    band: &EqBand,
    selected: bool,
    style: &BandRowStyle,
) -> Element<'a, Message> {
    let accent = style.accent;
    let muted = style.muted;
    let size = style.size;
    let color = if band.enabled { style.text } else { muted };
    let mut cells = row![
        text(format!("#{:02}", index + 1))
            .size(size)
            .width(Length::Fixed(34.0))
            .color(color),
        text(kind_label(band.kind))
            .size(size)
            .width(Length::Fixed(64.0))
            .color(color),
        text(format_freq(band.freq))
            .size(size)
            .width(Length::Fixed(86.0))
            .color(color),
        text(format!("{:+.1} dB", band.gain_db))
            .size(size)
            .width(Length::Fixed(74.0))
            .color(color),
        text(format!("Q {:.2}", band.q))
            .size(size)
            .width(Length::Fixed(74.0))
            .color(color),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    if band.dynamic.is_some() {
        cells = cells.push(text("DYN").size(size).color(accent));
    }
    if !band.enabled {
        cells = cells.push(text("旁路").size(size).color(muted));
    }
    if band.freq > style.sample_rate * 0.49 {
        cells = cells.push(text("Nyquist").size(size).color(WARNING_COLOR));
    }

    let toggle = button(
        text(if band.enabled { "ON" } else { "OFF" })
            .size(size)
            .color(if band.enabled { accent } else { muted }),
    )
    .on_press(Message::EqToggleBand(index))
    .width(Length::Fixed(38.0))
    .padding([3, 4])
    .style(crate::glass::glass(accent, muted, 5.0));

    let select = button(cells)
        .on_press(Message::EqSelectBand(index))
        .width(Length::Fill)
        .padding([4, 6])
        .style(crate::glass::glass_selected(accent, muted, 5.0, selected));

    row![toggle, select]
        .spacing(4)
        .align_y(Alignment::Center)
        .into()
}

fn kind_label(kind: FilterKind) -> &'static str {
    match kind {
        FilterKind::Peaking => "Peak",
        FilterKind::LowShelf => "L.Shelf",
        FilterKind::HighShelf => "H.Shelf",
        FilterKind::LowPass => "LP",
        FilterKind::HighPass => "HP",
        FilterKind::BandPass => "BP",
        FilterKind::Notch => "Notch",
        FilterKind::AllPass => "AllPass",
    }
}

fn format_freq(freq: f32) -> String {
    if freq >= 1_000.0 {
        format!("{:.1} kHz", freq / 1_000.0)
    } else {
        format!("{freq:.0} Hz")
    }
}

fn format_axis_freq(freq: f32) -> String {
    if freq >= 1_000.0 {
        let value = freq / 1_000.0;
        if value.fract().abs() < 0.01 {
            format!("{value:.0}k")
        } else {
            format!("{value:.1}k")
        }
    } else if (freq - freq.round()).abs() < 0.05 {
        format!("{freq:.0}")
    } else {
        format!("{freq:.1}")
    }
}

fn format_range(view: (f32, f32)) -> String {
    let octaves = (view.1 / view.0).log2();
    format!(
        "{} – {} · {octaves:.1} oct",
        format_freq(view.0),
        format_freq(view.1)
    )
}

/// Linear interpolation of a 1/24-octave band array at `freq`, in log
/// frequency. The plot samples a few hundred pixels, while there are only 240
/// bands, so a narrow zoom needs this to stay smooth.
fn spectrum_db_at(bands: &[f32], freq: f32) -> f32 {
    if bands.is_empty() {
        return SPECTRUM_FLOOR_DB;
    }
    let last = (bands.len() - 1) as f32;
    let position = ((freq / MIN_FREQ).log2() * BANDS_PER_OCTAVE).clamp(0.0, last);
    let lower = position.floor() as usize;
    let upper = (lower + 1).min(bands.len() - 1);
    let fraction = position - lower as f32;
    bands[lower] * (1.0 - fraction) + bands[upper] * fraction
}

/// 1-2-5 grid inside the visible range.
fn grid_frequencies(view: (f32, f32)) -> Vec<f32> {
    let mut frequencies = Vec::new();
    let mut decade = 1.0f32;
    while decade <= 100_000.0 {
        for multiple in [1.0f32, 2.0, 5.0] {
            let frequency = decade * multiple;
            if frequency >= view.0 && frequency <= view.1 {
                frequencies.push(frequency);
            }
        }
        decade *= 10.0;
    }
    frequencies
}

#[derive(Debug, Clone, Copy)]
struct LoudnessCurve {
    enabled: bool,
    amount: f32,
    volume: f32,
}

struct CurveProgram<'a> {
    cache: &'a canvas::Cache,
    preset: &'a EqPreset,
    sample_rate: f32,
    view: (f32, f32),
    selected: Option<usize>,
    shift: bool,
    loudness: LoudnessCurve,
    /// Normalized 1/24-octave bands, when the grey area is visible and ready.
    spectrum: Option<&'a [f32]>,
    accent: Color,
    muted: Color,
    text_color: Color,
    label_size: f32,
    font: iced::Font,
}

#[derive(Default)]
struct CurveState {
    drag: Option<Drag>,
}

enum Drag {
    /// Middle-button pan; the left button is reserved for editing the curve.
    Pan { start_x: f32, view: (f32, f32) },
    /// Left button held after a press on the curve: the selected band follows
    /// the pointer.
    Point,
}

impl canvas::Program<Message> for CurveProgram<'_> {
    type State = CurveState;

    fn update(
        &self,
        state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: iced::mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        match event {
            Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Left)) => {
                let position = cursor.position_in(bounds)?;
                let plot = plot_rect(bounds);
                if !plot_contains(plot, position) {
                    return None;
                }
                let (freq, gain) = value_at(self.view, plot, position);
                state.drag = Some(Drag::Point);
                Some(
                    canvas::Action::publish(Message::EqCurvePress(
                        self.handle_at(bounds, position),
                        freq,
                        gain,
                    ))
                    .and_capture(),
                )
            }
            Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Middle)) => {
                let position = cursor.position_in(bounds)?;
                state.drag = Some(Drag::Pan {
                    start_x: position.x,
                    view: self.view,
                });
                Some(canvas::Action::capture())
            }
            Event::Mouse(iced::mouse::Event::CursorMoved { position }) => {
                // Not a drag: only the hover readout needs to follow the pointer.
                // Requested on every move, including the one that leaves the
                // plot, so the readout clears.
                let Some(drag) = state.drag.as_ref() else {
                    return Some(canvas::Action::request_redraw());
                };
                // `position` is window-relative while the drag origin came from
                // `position_in`, so convert to canvas-local coordinates.
                let local = Point::new(position.x - bounds.x, position.y - bounds.y);

                match drag {
                    Drag::Pan { start_x, view } => {
                        let view = pan_view(*view, local.x - start_x, bounds.width);
                        Some(canvas::Action::publish(Message::EqView(view.0, view.1)).and_capture())
                    }
                    Drag::Point => {
                        let plot = plot_rect(bounds);
                        if plot.width <= 1.0 || plot.height <= 1.0 {
                            return Some(canvas::Action::capture());
                        }
                        let (freq, gain) = value_at(self.view, plot, local);
                        Some(
                            canvas::Action::publish(Message::EqCurveDrag(freq, gain)).and_capture(),
                        )
                    }
                }
            }
            Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)) => {
                if !matches!(state.drag, Some(Drag::Point)) {
                    return None;
                }
                state.drag = None;
                Some(canvas::Action::publish(Message::EqBandCommit).and_capture())
            }
            Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Middle)) => {
                if !matches!(state.drag, Some(Drag::Pan { .. })) {
                    return None;
                }
                state.drag = None;
                Some(canvas::Action::capture())
            }
            Event::Mouse(iced::mouse::Event::WheelScrolled { delta }) => {
                let position = cursor.position_in(bounds)?;
                let (scroll_x, scroll_y) = match delta {
                    iced::mouse::ScrollDelta::Lines { x, y } => (*x, *y),
                    iced::mouse::ScrollDelta::Pixels { x, y } => (*x, *y),
                };
                if let Some(index) = self.handle_at(bounds, position) {
                    // Some setups send Shift+wheel as a horizontal scroll, so the
                    // dominant axis decides when Shift is held.
                    let amount = if self.shift && scroll_x.abs() > scroll_y.abs() {
                        scroll_x
                    } else {
                        scroll_y
                    };
                    if amount == 0.0 {
                        return None;
                    }
                    let steps = amount.signum();
                    let message = if self.shift {
                        Message::EqWheelGain(index, steps)
                    } else {
                        Message::EqWheelQ(index, steps)
                    };
                    return Some(canvas::Action::publish(message).and_capture());
                }
                let factor = if scroll_y > 0.0 {
                    1.0 / ZOOM_STEP
                } else if scroll_y < 0.0 {
                    ZOOM_STEP
                } else {
                    return None;
                };
                let plot = plot_rect(bounds);
                let fraction = ((position.x - plot.x) / plot.width.max(1.0)).clamp(0.0, 1.0);
                let at = frequency_at(self.view, fraction);
                let view = zoom_view(self.view, at, factor);
                Some(canvas::Action::publish(Message::EqView(view.0, view.1)).and_capture())
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        cursor: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let cached = self.cache.draw(renderer, bounds.size(), |frame| {
            self.draw_static(frame, bounds);
        });

        let mut live = Frame::new(renderer, bounds.size());
        self.draw_loudness(&mut live, bounds);
        self.draw_readout(&mut live, bounds, cursor);

        vec![cached, live.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        state: &Self::State,
        bounds: Rectangle,
        cursor: iced::mouse::Cursor,
    ) -> iced::mouse::Interaction {
        match state.drag {
            Some(Drag::Point) => return iced::mouse::Interaction::Crosshair,
            Some(Drag::Pan { .. }) => return iced::mouse::Interaction::Grabbing,
            None => {}
        }
        let Some(position) = cursor.position_in(bounds) else {
            return iced::mouse::Interaction::default();
        };
        if self.handle_at(bounds, position).is_some() {
            iced::mouse::Interaction::Pointer
        } else if plot_contains(plot_rect(bounds), position) {
            iced::mouse::Interaction::Crosshair
        } else {
            iced::mouse::Interaction::default()
        }
    }
}

impl CurveProgram<'_> {
    /// Nearest band dot within the grab radius, in canvas-local coordinates.
    fn handle_at(&self, bounds: Rectangle, position: Point) -> Option<usize> {
        let plot = plot_rect(bounds);
        let mut best: Option<(usize, f32)> = None;

        for (index, band) in self.preset.bands.iter().enumerate() {
            if !band.freq.is_finite() || band.freq < self.view.0 || band.freq > self.view.1 {
                continue;
            }
            let point = Point::new(self.x_of(plot, band.freq), self.y_of(plot, band.gain_db));
            let dx = point.x - position.x;
            let dy = point.y - position.y;
            let distance = (dx * dx + dy * dy).sqrt();
            if distance <= HANDLE_HIT_RADIUS
                && best.is_none_or(|(_, best_distance)| distance < best_distance)
            {
                best = Some((index, distance));
            }
        }

        best.map(|(index, _)| index)
    }

    fn x_of(&self, plot: Rectangle, freq: f32) -> f32 {
        let log_min = self.view.0.log2();
        let log_max = self.view.1.log2();
        let span = (log_max - log_min).max(1e-6);
        let fraction = ((freq.log2() - log_min) / span).clamp(0.0, 1.0);
        plot.x + fraction * plot.width
    }

    fn y_of(&self, plot: Rectangle, db: f32) -> f32 {
        let db = db.clamp(MIN_DB, MAX_DB);
        let fraction = (MAX_DB - db) / (MAX_DB - MIN_DB);
        plot.y + fraction * plot.height
    }

    /// Vertical position of a spectrum level. Independent of the EQ gain axis:
    /// 0 dB sits just under the top edge and [`SPECTRUM_FLOOR_DB`] at the
    /// bottom.
    fn spectrum_y(&self, plot: Rectangle, db: f32) -> f32 {
        let fraction = ((db - SPECTRUM_FLOOR_DB) / -SPECTRUM_FLOOR_DB).clamp(0.0, 1.0);
        let top = plot.y + plot.height * SPECTRUM_TOP_INSET;
        let bottom = plot.y + plot.height;
        bottom - fraction * (bottom - top)
    }

    fn spectrum_points(&self, plot: Rectangle, bands: &[f32]) -> Vec<Point> {
        let count = (plot.width / 2.0).clamp(120.0, 600.0) as usize;
        let log_min = self.view.0.log2();
        let log_max = self.view.1.log2();
        (0..=count)
            .map(|index| {
                let fraction = index as f32 / count as f32;
                let freq = 2f32.powf(log_min + (log_max - log_min) * fraction);
                Point::new(
                    plot.x + fraction * plot.width,
                    self.spectrum_y(plot, spectrum_db_at(bands, freq)),
                )
            })
            .collect()
    }

    fn draw_spectrum(&self, frame: &mut Frame, plot: Rectangle, bands: &[f32]) {
        if bands.len() < 2 {
            return;
        }
        let points = self.spectrum_points(plot, bands);
        let bottom = plot.y + plot.height;
        let Some(first) = points.first().copied() else {
            return;
        };
        let Some(last) = points.last().copied() else {
            return;
        };

        let fill = Path::new(|builder| {
            builder.move_to(Point::new(first.x, bottom));
            for point in &points {
                builder.line_to(*point);
            }
            builder.line_to(Point::new(last.x, bottom));
            builder.close();
        });
        frame.fill(
            &fill,
            Color {
                a: 0.20,
                ..SPECTRUM_COLOR
            },
        );
        frame.stroke(
            &polyline(&points),
            Stroke::default()
                .with_color(Color {
                    a: 0.45,
                    ..SPECTRUM_COLOR
                })
                .with_width(1.0),
        );
    }

    fn sample(&self, plot: Rectangle, response: impl Fn(f32) -> f32) -> Vec<Point> {
        let count = (plot.width / 2.0).clamp(120.0, 600.0) as usize;
        self.sample_n(plot, count, response)
    }

    fn sample_n(&self, plot: Rectangle, count: usize, response: impl Fn(f32) -> f32) -> Vec<Point> {
        let log_min = self.view.0.log2();
        let log_max = self.view.1.log2();
        (0..=count)
            .map(|index| {
                let fraction = index as f32 / count as f32;
                let freq = 2f32.powf(log_min + (log_max - log_min) * fraction);
                Point::new(
                    plot.x + fraction * plot.width,
                    self.y_of(plot, response(freq)),
                )
            })
            .collect()
    }

    fn draw_static(&self, frame: &mut Frame, bounds: Rectangle) {
        let plot = plot_rect(bounds);
        if plot.width <= 1.0 || plot.height <= 1.0 {
            return;
        }

        for db in [-24.0, -18.0, -12.0, -6.0, 0.0, 6.0, 12.0, 18.0, 24.0] {
            let y = self.y_of(plot, db);
            frame.stroke(
                &Path::line(Point::new(plot.x, y), Point::new(plot.x + plot.width, y)),
                Stroke::default()
                    .with_color(if db == 0.0 {
                        Color::from_rgba(1.0, 1.0, 1.0, 0.28)
                    } else {
                        Color::from_rgba(1.0, 1.0, 1.0, 0.09)
                    })
                    .with_width(if db == 0.0 { 1.1 } else { 0.6 }),
            );
        }

        for db in [-24.0, -12.0, 0.0, 12.0, 24.0] {
            frame.fill_text(canvas::Text {
                content: format!("{db:+.0}"),
                position: Point::new(plot.x - 6.0, self.y_of(plot, db)),
                max_width: f32::INFINITY,
                color: self.muted,
                size: self.label_size.into(),
                line_height: text::LineHeight::default(),
                font: self.font,
                align_x: text::Alignment::Right,
                align_y: iced::alignment::Vertical::Center,
                shaping: text::Shaping::Basic,
            });
        }

        let mut labels = grid_frequencies(self.view);
        if labels.len() < 2 {
            // A very narrow zoom can miss every 1-2-5 value; put three
            // reference labels inside the visible span instead of leaving the
            // axis blank. The range readout above the plot has the exact ends.
            labels = vec![
                frequency_at(self.view, 0.02),
                frequency_at(self.view, 0.5),
                frequency_at(self.view, 0.98),
            ];
        }

        for freq in labels {
            let x = self.x_of(plot, freq);
            frame.stroke(
                &Path::line(Point::new(x, plot.y), Point::new(x, plot.y + plot.height)),
                Stroke::default()
                    .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.09))
                    .with_width(0.6),
            );
            frame.fill_text(canvas::Text {
                content: format_axis_freq(freq),
                position: Point::new(x, plot.y + plot.height + 4.0),
                max_width: f32::INFINITY,
                color: self.muted,
                size: self.label_size.into(),
                line_height: text::LineHeight::default(),
                font: self.font,
                align_x: text::Alignment::Center,
                align_y: iced::alignment::Vertical::Top,
                shaping: text::Shaping::Basic,
            });
        }

        // The grey area sits above the grid and below every response line. It
        // uses its own vertical scale, so its height is a relative level, not
        // an EQ gain.
        if let Some(spectrum) = self.spectrum {
            self.draw_spectrum(frame, plot, spectrum);
        }

        // ISO reference: the shape the loudness stage targets, not an EQ
        // target. Dashed so it never reads as the active response.
        let iso_points = self.sample(plot, iso_contour_difference_db);
        let dash = [7.0, 5.0];
        let mut iso_stroke = Stroke::default().with_color(ISO_COLOR).with_width(1.5);
        iso_stroke.line_dash = canvas::LineDash {
            segments: &dash,
            offset: 0,
        };
        frame.stroke(&polyline(&iso_points), iso_stroke);

        if let Some(index) = self.selected
            && let Some(band) = self.preset.bands.get(index)
        {
            // Show the selected band even when it is bypassed, in a muted
            // style: this is the curve the user is editing, while the total
            // response correctly leaves it out.
            let mut shown = band.clone();
            shown.enabled = true;
            let single = EqResponse::band(&shown, self.sample_rate);
            let points = self.sample(plot, |freq| single.response_db(freq));
            let color = if band.enabled {
                Color::from_rgba(
                    self.text_color.r,
                    self.text_color.g,
                    self.text_color.b,
                    0.45,
                )
            } else {
                Color::from_rgba(self.muted.r, self.muted.g, self.muted.b, 0.35)
            };
            frame.stroke(
                &polyline(&points),
                Stroke::default().with_color(color).with_width(1.2),
            );
        }

        let total_response = EqResponse::new(self.preset, self.sample_rate);
        let total = self.sample(plot, |freq| total_response.response_db(freq));
        frame.stroke(
            &polyline(&total),
            Stroke::default().with_color(self.accent).with_width(2.2),
        );

        // All band dots stay visible; the selected one gets a ring. Disabled
        // bands are hollow, so a bypassed band can still be dragged.
        for (index, band) in self.preset.bands.iter().enumerate() {
            if !band.freq.is_finite() || band.freq < self.view.0 || band.freq > self.view.1 {
                continue;
            }
            let point = Point::new(self.x_of(plot, band.freq), self.y_of(plot, band.gain_db));
            let selected = self.selected == Some(index);
            let radius = if selected { 4.5 } else { 3.0 };
            let color = if !band.enabled {
                self.muted
            } else if band.freq > self.sample_rate * 0.49 {
                WARNING_COLOR
            } else if selected {
                self.accent
            } else {
                Color {
                    a: 0.65,
                    ..self.accent
                }
            };

            if band.enabled {
                frame.fill(&Path::circle(point, radius), color);
            } else {
                frame.stroke(
                    &Path::circle(point, radius),
                    Stroke::default().with_color(color).with_width(1.2),
                );
            }
            if selected {
                frame.stroke(
                    &Path::circle(point, radius + 2.5),
                    Stroke::default().with_color(color).with_width(1.0),
                );
            }
        }

        frame.stroke(
            &Path::rectangle(
                Point::new(plot.x, plot.y),
                Size::new(plot.width, plot.height),
            ),
            Stroke::default()
                .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.14))
                .with_width(0.8),
        );
    }

    /// Frequency and gain under the pointer, in the plot's top-left corner.
    /// Drawn every frame instead of cached, since it follows the pointer.
    fn draw_readout(&self, frame: &mut Frame, bounds: Rectangle, cursor: iced::mouse::Cursor) {
        let plot = plot_rect(bounds);
        let Some(position) = cursor.position_in(bounds) else {
            return;
        };
        if plot.width <= 1.0 || plot.height <= 1.0 || !plot_contains(plot, position) {
            return;
        }
        let (freq, gain) = value_at(self.view, plot, position);
        frame.fill_text(canvas::Text {
            content: format!("{}  {gain:+.1} dB", format_freq(freq)),
            position: Point::new(plot.x + 6.0, plot.y + 4.0),
            max_width: f32::INFINITY,
            color: self.text_color,
            size: self.label_size.into(),
            line_height: text::LineHeight::default(),
            font: self.font,
            align_x: text::Alignment::Left,
            align_y: iced::alignment::Vertical::Top,
            shaping: text::Shaping::Basic,
        });
    }

    fn draw_loudness(&self, frame: &mut Frame, bounds: Rectangle) {
        if !self.loudness.enabled {
            return;
        }

        let plot = plot_rect(bounds);
        if plot.width <= 1.0 || plot.height <= 1.0 {
            return;
        }

        let config = EqualLoudnessConfig {
            enabled: true,
            amount: self.loudness.amount,
        };
        let points = self.sample_n(plot, 160, |freq| {
            EqualLoudness::response_db(config, self.loudness.volume, freq, self.sample_rate)
        });
        if points
            .iter()
            .all(|point| (point.y - self.y_of(plot, 0.0)).abs() < 0.5)
        {
            return;
        }

        frame.stroke(
            &polyline(&points),
            Stroke::default().with_color(LOUDNESS_COLOR).with_width(1.8),
        );
    }
}

fn plot_contains(plot: Rectangle, position: Point) -> bool {
    position.x >= plot.x
        && position.x <= plot.x + plot.width
        && position.y >= plot.y
        && position.y <= plot.y + plot.height
}

/// Frequency and gain under a canvas-local point. Points outside the plot are
/// clamped to its edge, so a drag that leaves the plot pins the band there.
fn value_at(view: (f32, f32), plot: Rectangle, position: Point) -> (f32, f32) {
    let fraction_x = ((position.x - plot.x) / plot.width.max(1.0)).clamp(0.0, 1.0);
    let fraction_y = ((position.y - plot.y) / plot.height.max(1.0)).clamp(0.0, 1.0);
    let freq = frequency_at(view, fraction_x).clamp(MIN_FREQ, MAX_FREQ);
    let gain = (MAX_DB - fraction_y * (MAX_DB - MIN_DB)).clamp(MIN_DB, MAX_DB);
    (freq, gain)
}

fn plot_rect(bounds: Rectangle) -> Rectangle {
    // Canvas geometry uses local coordinates (`Frame::new` starts at 0,0);
    // only the size comes from the layout bounds.
    Rectangle {
        x: PLOT_LEFT,
        y: PLOT_TOP,
        width: (bounds.width - PLOT_LEFT - PLOT_RIGHT).max(1.0),
        height: (bounds.height - PLOT_TOP - PLOT_BOTTOM).max(1.0),
    }
}

fn polyline(points: &[Point]) -> Path {
    Path::new(|builder| {
        if let Some((first, rest)) = points.split_first() {
            builder.move_to(*first);
            for point in rest {
                builder.line_to(*point);
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::eq::{EqEditor, MAX_FREQ, MIN_FREQ};
    use v1vid_core::spectrum::BAND_COUNT;

    #[test]
    fn grid_covers_one_two_five_per_decade() {
        let frequencies = grid_frequencies((20.0, 20_000.0));
        for expected in [
            20.0, 50.0, 100.0, 200.0, 500.0, 1_000.0, 2_000.0, 5_000.0, 10_000.0, 20_000.0,
        ] {
            assert!(
                frequencies
                    .iter()
                    .any(|freq| (freq - expected).abs() < 0.01),
                "missing {expected}"
            );
        }
        assert!(
            grid_frequencies((20.0, 100.0))
                .iter()
                .all(|freq| *freq <= 100.0)
        );
    }

    #[test]
    fn axis_labels_stay_compact() {
        assert_eq!(format_axis_freq(20.0), "20");
        assert_eq!(format_axis_freq(1_000.0), "1k");
        assert_eq!(format_axis_freq(2_500.0), "2.5k");
        assert_eq!(format_freq(440.0), "440 Hz");
        assert_eq!(format_freq(1_000.0), "1.0 kHz");
        assert!(!format_axis_freq(30.25).ends_with(".0"));
    }

    #[test]
    fn range_readout_mentions_both_ends_and_octaves() {
        let range = format_range((20.0, 200.0));
        assert!(range.contains("20 Hz"));
        assert!(range.contains("200 Hz"));
        assert!(range.contains("3.3 oct"));
    }

    #[test]
    fn spectrum_interpolates_in_log_frequency() {
        let mut bands = vec![SPECTRUM_FLOOR_DB; BAND_COUNT];
        bands[0] = 0.0;
        bands[1] = -12.0;

        assert!((spectrum_db_at(&bands, 20.0) - 0.0).abs() < 0.01);
        let midpoint = 20.0 * 2f32.powf(0.5 / BANDS_PER_OCTAVE);
        assert!((spectrum_db_at(&bands, midpoint) + 6.0).abs() < 0.5);
        assert_eq!(spectrum_db_at(&[], 1_000.0), SPECTRUM_FLOOR_DB);
    }

    #[test]
    fn band_dots_are_hit_tested_near_their_centre() {
        let cache = canvas::Cache::new();
        let preset = EqPreset::leteciel_mira();
        let program = CurveProgram {
            cache: &cache,
            preset: &preset,
            sample_rate: 48_000.0,
            view: (MIN_FREQ, MAX_FREQ),
            selected: Some(0),
            shift: false,
            loudness: LoudnessCurve {
                enabled: false,
                amount: 1.0,
                volume: 0.4,
            },
            spectrum: None,
            accent: Color::WHITE,
            muted: Color::from_rgb(0.5, 0.5, 0.5),
            text_color: Color::WHITE,
            label_size: 12.0,
            font: iced::Font::DEFAULT,
        };
        let bounds = Rectangle::new(Point::ORIGIN, Size::new(900.0, CURVE_HEIGHT));
        let plot = plot_rect(bounds);
        let band = &preset.bands[0];
        let point = Point::new(
            program.x_of(plot, band.freq),
            program.y_of(plot, band.gain_db),
        );

        assert_eq!(program.handle_at(bounds, point), Some(0));
        assert_eq!(
            program.handle_at(bounds, Point::new(plot.x + 1.0, plot.y + 1.0)),
            None
        );
    }

    #[test]
    fn pointer_maps_to_frequency_and_gain_exactly() {
        let bounds = Rectangle::new(Point::ORIGIN, Size::new(900.0, CURVE_HEIGHT));
        let plot = plot_rect(bounds);
        let view = (MIN_FREQ, MAX_FREQ);

        let (freq, gain) = value_at(view, plot, Point::new(plot.x, plot.y));
        assert!((freq - MIN_FREQ).abs() < 1e-3);
        assert!((gain - MAX_DB).abs() < 1e-4);

        let (freq, gain) = value_at(
            view,
            plot,
            Point::new(plot.x + plot.width, plot.y + plot.height),
        );
        assert!((freq - MAX_FREQ).abs() < 1.0);
        assert!((gain - MIN_DB).abs() < 1e-4);

        let centre = Point::new(plot.x + plot.width * 0.5, plot.y + plot.height * 0.5);
        let (freq, gain) = value_at(view, plot, centre);
        assert!((freq - 632.5).abs() < 1.0, "{freq}");
        assert!(gain.abs() < 1e-3, "{gain}");

        let (freq, _) = value_at(view, plot, Point::new(plot.x - 50.0, plot.y));
        assert_eq!(freq, MIN_FREQ);
    }

    #[test]
    fn plot_contains_excludes_the_axis_margins() {
        let bounds = Rectangle::new(Point::ORIGIN, Size::new(900.0, CURVE_HEIGHT));
        let plot = plot_rect(bounds);
        assert!(plot_contains(plot, Point::new(plot.x + 1.0, plot.y + 1.0)));
        assert!(!plot_contains(plot, Point::new(plot.x - 1.0, plot.y + 1.0)));
        assert!(!plot_contains(
            plot,
            Point::new(plot.x + 1.0, bounds.height - 1.0)
        ));
    }

    #[test]
    fn band_rows_label_every_kind() {
        for kind in [
            FilterKind::Peaking,
            FilterKind::LowShelf,
            FilterKind::HighShelf,
            FilterKind::LowPass,
            FilterKind::HighPass,
            FilterKind::BandPass,
            FilterKind::Notch,
            FilterKind::AllPass,
        ] {
            assert!(!kind_label(kind).is_empty());
        }
    }

    // Keep the viewport constants linked to the helpers in `app::eq`.
    #[test]
    fn viewport_constants_match_the_helper_range() {
        assert_eq!(MIN_FREQ, 20.0);
        assert_eq!(MAX_FREQ, 20_000.0);
        assert!(EqEditor::default().freq_view.0 >= 20.0);
    }

    #[test]
    fn empty_and_flat_editors_build_a_page() {
        let mut app = App::default();

        // No bands, no selection: the empty branch must not panic.
        app.eq_editor.draft.bands.clear();
        app.eq_editor.selected = None;
        let _ = app.eq_page();

        app.eq_editor.draft = EqPreset::leteciel_mira();
        app.eq_editor.draft.bands[0].dynamic = Some(v1vid_core::eq::DynamicParams::default());
        app.eq_editor.selected = Some(0);
        app.eq_editor.slot_b = Some(EqPreset::flat());
        app.eq_editor.dirty = true;
        app.eq_editor.undo.push(EqPreset::flat());
        app.eq_editor.redo.push(EqPreset::flat());
        let _ = app.eq_page();
    }
}
