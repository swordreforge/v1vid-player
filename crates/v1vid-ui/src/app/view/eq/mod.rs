//! Equalizer page: preset toolbar, response curve and band list.
//!
//! M3 renders the curve and band list read-only; band sliders and the local
//! preview draft arrive in M3-4. The toolbar actions (enable, preset load,
//! flat) go straight through the existing IPC so the page is useful on its
//! own.

use iced::widget::canvas;
use iced::widget::{button, column, container, pick_list, row, scrollable, text, text_input};
use iced::{Alignment, Background, Border, Color, Element, Length};

use v1vid_core::eq::{FilterKind, MAX_BANDS};
use v1vid_core::spectrum::SpectrumStatus;

use crate::app::eq::{IMPORT_PATH_INPUT, PRESET_NAME_INPUT};
use crate::app::{App, EqMessage, EqSection, Message};
use crate::typography;

pub(crate) const ISO_COLOR: Color = Color::from_rgb(0.95, 0.72, 0.30);
pub(crate) const LOUDNESS_COLOR: Color = Color::from_rgb(0.34, 0.78, 0.64);
pub(crate) const WARNING_COLOR: Color = Color::from_rgb(0.95, 0.55, 0.45);
pub(crate) const SPECTRUM_COLOR: Color = Color::from_rgb(0.72, 0.76, 0.82);
/// The grey area uses its own vertical scale (the left axis is EQ gain).
const SPECTRUM_FLOOR_DB: f32 = -60.0;
/// Fraction of the plot kept clear above the loudest band.
const SPECTRUM_TOP_INSET: f32 = 0.08;

pub(crate) const MIN_DB: f32 = -24.0;
pub(crate) const MAX_DB: f32 = 24.0;
pub(crate) const PLOT_LEFT: f32 = 42.0;
pub(crate) const PLOT_RIGHT: f32 = 10.0;
pub(crate) const PLOT_TOP: f32 = 8.0;
pub(crate) const PLOT_BOTTOM: f32 = 22.0;
pub(crate) const CURVE_HEIGHT: f32 = 240.0;
/// How close the pointer has to be to a band dot to grab it, in pixels.
pub(crate) const HANDLE_HIT_RADIUS: f32 = 12.0;

/// Options of the EQ page's spatial-binding picker. The enum keeps "no
/// binding" distinct from a saved spatial preset that happens to share the
/// display word.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SpatialBindingChoice {
    None,
    Named(String),
    Missing(String),
}

impl std::fmt::Display for SpatialBindingChoice {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::None => write!(formatter, "无绑定"),
            Self::Named(name) => write!(formatter, "{name}"),
            Self::Missing(name) => write!(formatter, "{name}（缺失）"),
        }
    }
}

mod curve;
mod editor;
pub(crate) mod format;

#[cfg(test)]
mod tests;

use curve::{CurveProgram, LoudnessCurve};
use editor::{BandRowStyle, band_row, selected_band_editor};
use format::format_range;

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
        let bypassed = self.player.dsp_bypassed();
        let loudness = LoudnessCurve {
            enabled: self.player.loudness_enabled && !bypassed,
            amount: self.player.loudness_amount,
            volume: self.player.volume,
        };

        let mut rows: Vec<Element<'_, Message>> = vec![
            row![
                text("均衡")
                    .font(typography::ui_font())
                    .size(self.px(typography::HEADING))
                    .color(accent),
                text(track_context(self))
                    .font(typography::ui_font())
                    .size(self.px(typography::LABEL))
                    .color(muted),
            ]
            .spacing(12)
            .align_y(Alignment::Center)
            .into(),
        ];

        rows.push(self.eq_section_nav(accent, muted));
        if self.eq_section == EqSection::Spatial {
            rows.push(self.spatial_body());
            return scrollable(column(rows).spacing(10)).into();
        }

        let mut toolbar = row![
            text("EQ")
                .font(typography::ui_font())
                .size(self.px(typography::BODY))
                .color(muted),
            choice(
                "开",
                editor.enabled,
                Message::Eq(EqMessage::Enable(true)),
                accent,
                muted,
                self.px(typography::LABEL),
            ),
            choice(
                "关",
                !editor.enabled,
                Message::Eq(EqMessage::Enable(false)),
                accent,
                muted,
                self.px(typography::LABEL),
            ),
            row![
                text("预设：")
                    .font(typography::ui_font())
                    .size(self.px(typography::LABEL))
                    .color(text_color),
                text(editor.draft.name.as_str())
                    .font(typography::ui_font())
                    .size(self.px(typography::LABEL))
                    .color(text_color),
            ]
            .spacing(0)
            .align_y(Alignment::Center),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        let saved = editor.saved_names();
        if !saved.is_empty() {
            let selected = saved.iter().find(|name| name.as_str() == editor.draft.name);
            toolbar = toolbar.push(
                pick_list(saved, selected, |name: String| {
                    Message::Eq(EqMessage::PresetLoad(name))
                })
                .placeholder("加载预设")
                .width(Length::Fixed(220.0)),
            );
        }

        toolbar = toolbar
            .push(
                button(
                    text("平坦")
                        .font(typography::ui_font())
                        .size(self.px(typography::LABEL)),
                )
                .on_press(Message::Eq(EqMessage::Flat))
                .padding(6)
                .style(crate::glass::glass(accent, muted, 6.0)),
            )
            .push(
                button(
                    text("刷新")
                        .font(typography::ui_font())
                        .size(self.px(typography::LABEL)),
                )
                .on_press(Message::Eq(EqMessage::Refresh))
                .padding(6)
                .style(crate::glass::glass(accent, muted, 6.0)),
            )
            .push(choice(
                "频谱",
                editor.show_spectrum,
                Message::Eq(EqMessage::ToggleSpectrum),
                accent,
                muted,
                self.px(typography::LABEL),
            ))
            .push(
                button(
                    text("撤销")
                        .font(typography::ui_font())
                        .size(self.px(typography::LABEL)),
                )
                .on_press_maybe((!editor.undo.is_empty()).then_some(Message::Eq(EqMessage::Undo)))
                .padding(6)
                .style(crate::glass::glass(accent, muted, 6.0)),
            )
            .push(
                button(
                    text("重做")
                        .font(typography::ui_font())
                        .size(self.px(typography::LABEL)),
                )
                .on_press_maybe((!editor.redo.is_empty()).then_some(Message::Eq(EqMessage::Redo)))
                .padding(6)
                .style(crate::glass::glass(accent, muted, 6.0)),
            );

        if editor.dirty {
            toolbar = toolbar.push(
                text("试听中…")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(ISO_COLOR),
            );
        }

        if editor.loading {
            toolbar = toolbar.push(
                text("读取中…")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted),
            );
        }

        rows.push(toolbar.into());

        let band_count = editor.draft.bands.len();
        rows.push(
            row![
                text("频段")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted),
                button(
                    text("增加段")
                        .font(typography::ui_font())
                        .size(self.px(typography::LABEL))
                )
                .on_press_maybe((band_count < MAX_BANDS).then_some(Message::Eq(EqMessage::AddBand)))
                .padding(5)
                .style(crate::glass::glass(accent, muted, 5.0)),
                button(
                    text("删除段")
                        .font(typography::ui_font())
                        .size(self.px(typography::LABEL))
                )
                .on_press_maybe((band_count > 1).then_some(Message::Eq(EqMessage::RemoveBand)))
                .padding(5)
                .style(crate::glass::glass(accent, muted, 5.0)),
                text(format!("{} 段 / 上限 {MAX_BANDS}", band_count))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted),
                iced::widget::space::horizontal(),
                text(format!("A/B 当前：{}", if editor.on_b { "B" } else { "A" }))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(text_color),
                button(
                    text("A/B")
                        .font(typography::ui_font())
                        .size(self.px(typography::LABEL))
                )
                .on_press_maybe(
                    (editor.on_b || editor.slot_b.is_some())
                        .then_some(Message::Eq(EqMessage::ToggleAB)),
                )
                .padding(5)
                .style(crate::glass::glass(accent, muted, 5.0)),
                button(
                    text("复制到 B")
                        .font(typography::ui_font())
                        .size(self.px(typography::LABEL))
                )
                .on_press(Message::Eq(EqMessage::CopyToB))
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
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted),
                text_input("预设名称", &editor.preset_name)
                    .font(typography::ui_font())
                    .id(iced::widget::Id::new(PRESET_NAME_INPUT))
                    .on_input(|name| Message::Eq(EqMessage::PresetNameChanged(name)))
                    .padding(6)
                    .width(Length::Fixed(220.0)),
                button(
                    text("保存")
                        .font(typography::ui_font())
                        .size(self.px(typography::LABEL))
                )
                .on_press(Message::Eq(EqMessage::SavePreset))
                .padding(5)
                .style(crate::glass::glass(accent, muted, 5.0)),
                button(
                    text("重命名")
                        .font(typography::ui_font())
                        .size(self.px(typography::LABEL))
                )
                .on_press(Message::Eq(EqMessage::RenamePreset))
                .padding(5)
                .style(crate::glass::glass(accent, muted, 5.0)),
                button(
                    text("删除预设")
                        .font(typography::ui_font())
                        .size(self.px(typography::LABEL))
                )
                .on_press(Message::Eq(EqMessage::DeletePreset))
                .padding(5)
                .style(crate::glass::glass(accent, muted, 5.0)),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into(),
        );

        rows.push(self.eq_spatial_binding_row(editor, muted));

        rows.push(
            row![
                text("导入")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted),
                text_input("AutoEQ / Equalizer APO 文本路径", &editor.import_path)
                    .font(typography::ui_font())
                    .id(iced::widget::Id::new(IMPORT_PATH_INPUT))
                    .on_input(|path| Message::Eq(EqMessage::ImportPathChanged(path)))
                    .on_submit(Message::Eq(EqMessage::Import))
                    .padding(6)
                    .width(Length::Fill),
                button(
                    text("导入")
                        .font(typography::ui_font())
                        .size(self.px(typography::LABEL))
                )
                .on_press(Message::Eq(EqMessage::Import))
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
                    .font(typography::ui_font())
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
            font: typography::ui_font(),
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
                text(format!("视图 {}", format_range(editor.freq_view))).font(typography::ui_font())
                    .size(self.px(typography::LABEL))
                    .color(text_color),
                text("左键点击/拖动曲线建段或移动 · 滚轮调 Q · Shift+滚轮调增益 · 中键拖动平移 · 滚轮缩放").font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted),
                button(text("重置视图").font(typography::ui_font()).size(self.px(typography::CAPTION)))
                    .on_press(Message::Eq(EqMessage::ResetView))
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
                text("频段")
                    .font(typography::ui_font())
                    .size(self.px(typography::TITLE))
                    .color(accent),
                text(format!(
                    "{} 段 · {} Hz 设计 · preamp {:+.1} dB",
                    editor.draft.bands.len(),
                    rate,
                    editor.draft.preamp_db
                ))
                .font(typography::ui_font())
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

    fn eq_spatial_binding_row(
        &self,
        editor: &crate::app::EqEditor,
        muted: Color,
    ) -> Element<'_, Message> {
        let caption = self.px(typography::CAPTION);
        let saved = self.spatial_editor.saved_names();
        let bound = editor.draft.spatial_preset.as_deref();
        let missing = bound.filter(|name| !saved.iter().any(|saved| saved == name));

        let mut options = Vec::with_capacity(saved.len() + 2);
        options.push(SpatialBindingChoice::None);
        options.extend(saved.iter().cloned().map(SpatialBindingChoice::Named));
        if let Some(name) = missing {
            options.push(SpatialBindingChoice::Missing(name.to_string()));
        }
        let selected = match bound {
            None => SpatialBindingChoice::None,
            Some(name) if missing == Some(name) => SpatialBindingChoice::Missing(name.to_string()),
            Some(name) => SpatialBindingChoice::Named(name.to_string()),
        };

        let picker = pick_list(options, Some(selected), |choice| {
            let binding = match choice {
                SpatialBindingChoice::None => None,
                SpatialBindingChoice::Named(name) | SpatialBindingChoice::Missing(name) => {
                    Some(name)
                }
            };
            Message::Eq(EqMessage::SpatialBindingChanged(binding))
        })
        .placeholder("无绑定")
        .width(Length::Fixed(220.0));

        let mut rows: Vec<Element<'_, Message>> = vec![
            row![
                text("空间绑定")
                    .font(typography::ui_font())
                    .size(caption)
                    .color(muted),
                picker,
                text("加载此 EQ 预设时同时应用；修改后点「保存」写入命名预设")
                    .font(typography::ui_font())
                    .size(caption)
                    .color(muted),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into(),
        ];
        if let Some(name) = missing {
            rows.push(note(
                format!("绑定的空间预设「{name}」不存在；加载此 EQ 预设时将保留当前空间配置。"),
                caption,
                WARNING_COLOR,
            ));
        } else if self.spatial_editor.loaded
            && saved.is_empty()
            && editor.draft.spatial_preset.is_none()
        {
            rows.push(note(
                "空间页尚无命名预设；可先到「空间」分区保存预设，再回来绑定。",
                caption,
                muted,
            ));
        }
        column(rows).spacing(4).into()
    }

    fn eq_section_nav(&self, accent: Color, muted: Color) -> Element<'_, Message> {
        let size = self.px(typography::LABEL);
        let button = |section: EqSection| {
            button(text(section.label()).font(typography::ui_font()).size(size))
                .on_press(Message::OpenEqSection(section))
                .padding([6, 14])
                .style(crate::glass::glass_selected(
                    accent,
                    muted,
                    6.0,
                    self.eq_section == section,
                ))
        };
        row![button(EqSection::Equalizer), button(EqSection::Spatial),]
            .spacing(6)
            .align_y(Alignment::Center)
            .into()
    }
}

fn track_context(app: &App) -> String {
    match &app.player.track {
        Some(track) if !track.album.is_empty() => format!("{} · {}", track.title, track.album),
        Some(track) => track.title.clone(),
        None => "未播放".into(),
    }
}

pub(crate) fn note<'a>(
    message: impl Into<String>,
    size: f32,
    color: Color,
) -> Element<'a, Message> {
    text(message.into())
        .font(typography::ui_font())
        .size(size)
        .color(color)
        .into()
}

pub(crate) fn choice<'a>(
    label: &'a str,
    selected: bool,
    message: Message,
    accent: Color,
    muted: Color,
    size: f32,
) -> Element<'a, Message> {
    button(text(label).font(typography::ui_font()).size(size))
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
        text(label.into())
            .font(typography::ui_font())
            .size(size)
            .color(text_color)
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

pub(crate) fn kind_label(kind: FilterKind) -> &'static str {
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
