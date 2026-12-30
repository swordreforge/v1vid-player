//! Read-only audio-test tool panel.

use super::*;
use iced::widget::{canvas, checkbox, text_input};
use v1vid_core::api::{
    AudioTestCategory, AudioTestDeclaredQuality, AudioTestEntry, AudioTestEntryStatus,
    AudioTestMode, AudioTestReportPage, AudioTestScope, AudioTestSort,
};

use super::audio_test_chart::{self, ChartStyle};
use crate::app::AudioTestPickerMode;

pub(super) fn audio_test_stage_label(stage: Option<&str>) -> &'static str {
    match stage {
        Some("select") => "选择曲目",
        Some("analyze") => "分析",
        Some("done") => "完成",
        _ => "准备",
    }
}

pub(super) fn audio_test_mode_label(mode: AudioTestMode) -> &'static str {
    match mode {
        AudioTestMode::Full => "全曲复核",
        AudioTestMode::Quick => "快速抽检",
    }
}

pub(super) fn audio_test_scope_label(scope: AudioTestScope) -> &'static str {
    match scope {
        AudioTestScope::Paths => "当前曲目",
        AudioTestScope::HighRate => "高采样率 (>48 kHz)",
        AudioTestScope::Library => "全部曲库",
    }
}

pub(super) fn audio_test_category_label(category: AudioTestCategory) -> &'static str {
    match category {
        AudioTestCategory::All => "全部",
        AudioTestCategory::Cliff => "有断崖",
        AudioTestCategory::Mirror => "有镜像",
        AudioTestCategory::Tone => "有固定尖峰",
        AudioTestCategory::Insufficient => "证据不足",
        AudioTestCategory::Dsd => "DSD 只读",
        AudioTestCategory::Skipped => "跳过",
        AudioTestCategory::Error => "错误",
    }
}

pub(super) fn audio_test_declared_quality_label(quality: AudioTestDeclaredQuality) -> &'static str {
    match quality {
        AudioTestDeclaredQuality::All => "全部",
        AudioTestDeclaredQuality::HighRate => "高采样率 >48k",
        AudioTestDeclaredQuality::Standard => "≤48k",
        AudioTestDeclaredQuality::Unknown => "未知",
        AudioTestDeclaredQuality::Mismatch => "不一致",
    }
}

pub(super) fn audio_test_sort_label(sort: AudioTestSort) -> &'static str {
    match sort {
        AudioTestSort::ReportOrder => "默认顺序",
        AudioTestSort::MaxCliff => "最大断崖",
        AudioTestSort::DeclaredRate => "标称采样率",
    }
}

pub(super) fn audio_test_rate_label(rate: u32) -> String {
    let khz = f64::from(rate) / 1000.0;
    if (khz.fract()).abs() < 0.005 {
        format!("{khz:.0} kHz")
    } else {
        format!("{khz:.1} kHz")
    }
}

pub(super) fn audio_test_dsd_rate_label(multiple: u32) -> String {
    format!("DSD{multiple}")
}

fn audio_test_dsd_compression_label(
    compression: v1vid_core::audio_test::DsdCompression,
) -> &'static str {
    match compression {
        v1vid_core::audio_test::DsdCompression::Raw => "原始 1-bit",
        v1vid_core::audio_test::DsdCompression::Dst => "DST 无损压缩",
        v1vid_core::audio_test::DsdCompression::WavPack => "WavPack 无损压缩",
    }
}

fn audio_test_dsd_clock_label(rate: u32) -> String {
    format!("{} MHz", f64::from(rate) / 1_000_000.0)
}

fn audio_test_channel_name(index: usize, count: usize) -> String {
    if count == 2 {
        match index {
            0 => "左声道".into(),
            1 => "右声道".into(),
            _ => format!("声道 {}", index + 1),
        }
    } else {
        format!("声道 {}", index + 1)
    }
}

fn audio_test_rate_list(rates: &[u32]) -> String {
    if rates.is_empty() {
        "非标准源率".into()
    } else {
        rates
            .iter()
            .map(|&rate| audio_test_rate_label(rate))
            .collect::<Vec<_>>()
            .join(" / ")
    }
}

fn audio_test_entry_name(entry: &AudioTestEntry) -> &str {
    entry
        .title
        .as_deref()
        .filter(|title| !title.trim().is_empty())
        .unwrap_or(&entry.path)
}

fn audio_test_has_chart(entry: &AudioTestEntry) -> bool {
    entry.evidence.as_ref().is_some_and(|evidence| {
        evidence
            .channels
            .iter()
            .any(|channel| channel.spectrum_curve_dbfs.len() >= 2)
    })
}

fn audio_test_checkbox_style(
    accent: Color,
    text_color: Color,
    muted: Color,
) -> impl Fn(&iced::Theme, checkbox::Status) -> checkbox::Style {
    move |_theme, status| {
        let (checked, disabled, hovered) = match status {
            checkbox::Status::Active { is_checked } => (is_checked, false, false),
            checkbox::Status::Hovered { is_checked } => (is_checked, false, true),
            checkbox::Status::Disabled { is_checked } => (is_checked, true, false),
        };
        let background = if checked {
            iced::Background::Color(Color { a: 0.32, ..accent })
        } else if hovered {
            iced::Background::Color(Color { a: 0.14, ..accent })
        } else {
            iced::Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.06))
        };
        let border_color = if disabled {
            Color { a: 0.16, ..accent }
        } else if checked || hovered {
            accent
        } else {
            Color { a: 0.50, ..accent }
        };
        checkbox::Style {
            background,
            icon_color: Color::WHITE,
            border: iced::Border {
                radius: 3.0.into(),
                width: 1.5,
                color: border_color,
            },
            text_color: Some(if disabled {
                muted
            } else if checked {
                text_color
            } else {
                muted
            }),
        }
    }
}

fn audio_test_track_label(row: v1vid_core::api::LibraryRow<'_>) -> String {
    let title = if row.title().trim().is_empty() {
        row.path()
    } else {
        row.title()
    };
    let artist = row.artist_or_album_artist();
    let album = row.album();
    match (artist.trim().is_empty(), album.trim().is_empty()) {
        (true, true) => title.to_string(),
        (false, true) => format!("{title} · {artist}"),
        (true, false) => format!("{title} · {album}"),
        (false, false) => format!("{title} · {artist} · {album}"),
    }
}

fn audio_test_row_spec(row: v1vid_core::api::LibraryRow<'_>) -> String {
    let mut parts = Vec::new();
    if let Some(rate) = row.sample_rate() {
        parts.push(audio_test_rate_label(rate));
    }
    if let Some(channels) = row.channels() {
        parts.push(format!("{channels} 声道"));
    }
    if let Some(codec) = row.codec() {
        parts.push(codec.to_ascii_uppercase());
    }
    if parts.is_empty() {
        "规格未知".into()
    } else {
        parts.join(" / ")
    }
}

fn audio_test_query_matches(text: &str, query: &str) -> bool {
    query.is_empty() || text.to_lowercase().contains(query)
}

pub(super) fn audio_test_entry_spec_line(entry: &AudioTestEntry) -> String {
    let mut parts = Vec::new();
    if let Some(rate) = entry.declared_sample_rate {
        parts.push(format!("标称 {} Hz", rate));
    }
    if let Some(channels) = entry.declared_channels {
        parts.push(format!("标称 {channels} 声道"));
    }
    if let Some(evidence) = &entry.evidence {
        let mut actual = if let Some(dsd) = &evidence.dsd {
            vec![
                format!(
                    "观测 {} {}",
                    audio_test_dsd_rate_label(dsd.dsd_multiple),
                    audio_test_dsd_compression_label(dsd.compression)
                ),
                format!("{} 声道", dsd.channels),
                format!("{} 1-bit", audio_test_dsd_clock_label(evidence.sample_rate)),
                format!("{:?}", evidence.container).to_lowercase(),
                format!("{} 位/声道", evidence.source_frames),
            ]
        } else {
            let sample_label = if evidence.lossy {
                "有损解码浮点（非原始规格）".to_string()
            } else {
                match evidence.sample_format {
                    v1vid_core::audio_test::SampleFormat::Integer => {
                        format!("{} bit 整数", evidence.bits_per_sample)
                    }
                    v1vid_core::audio_test::SampleFormat::Float => {
                        format!("{}-bit 浮点", evidence.bits_per_sample)
                    }
                    v1vid_core::audio_test::SampleFormat::Dsd => "DSD 原生 1-bit".to_string(),
                }
            };
            let channel_label = match evidence.downmixed_from_channels {
                Some(source) => format!(
                    "{} 声道（由 {} 声道 downmix）",
                    evidence.channels.len(),
                    source
                ),
                None => format!("{} 声道", evidence.channels.len()),
            };
            vec![
                format!("观测 {}", audio_test_rate_label(evidence.sample_rate)),
                sample_label,
                channel_label,
                format!("{:?}", evidence.container).to_lowercase(),
                format!("{} 帧", evidence.source_frames),
            ]
        };
        if let Some(declared) = entry.declared_sample_rate
            && declared != evidence.sample_rate
        {
            actual.push(format!("与标称不一致（标称 {} Hz）", declared));
        }
        parts.push(actual.join(" / "));
    }
    if let Some(reference) = &entry.reference_id {
        parts.push(format!("专辑引用 {reference}"));
    }
    if let Some(span) = entry.span_ms {
        parts.push(format!("CUE {}–{} ms", span.start_ms, span.end_ms));
    }
    if parts.is_empty() {
        "规格未记录".into()
    } else {
        parts.join(" · ")
    }
}

pub(super) fn audio_test_entry_evidence_lines(entry: &AudioTestEntry) -> Vec<String> {
    let Some(evidence) = &entry.evidence else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    if evidence.lossy {
        lines.push(
            "有损格式只读对照：仅分析解码输出；采样率/位深不代表原始无损规格，不进入目标或替换链路。"
                .into(),
        );
    }
    if let Some(source) = evidence.downmixed_from_channels {
        lines.push(format!(
            "多声道 downmix：{} 声道 → {} 声道（与播放器相同的标准环绕下混系数）；仅分析下混后的立体声输出。",
            source,
            evidence.channels.len()
        ));
    }
    if evidence.channels.len() > 2 && !evidence.lossy && evidence.downmixed_from_channels.is_none()
    {
        let playback_note = if evidence.container == v1vid_core::audio_test::ContainerKind::Tta {
            "TTA 头部不含声道布局，播放端仅支持单/双声道。"
        } else {
            "播放端按声道布局下混为立体声。"
        };
        lines.push(format!(
            "多声道逐声道分析：保留 {} 个源声道，不做下混；{playback_note}",
            evidence.channels.len()
        ));
    }
    if let Some(coverage) = &evidence.coverage {
        let ranges = coverage
            .ranges
            .iter()
            .map(|range| {
                format!(
                    "{:.1}–{:.1}s",
                    range.start_ms as f64 / 1000.0,
                    range.end_ms as f64 / 1000.0
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let range_suffix = if ranges.is_empty() {
            String::new()
        } else {
            format!(" · 区间 [{ranges}]")
        };
        if evidence.dsd.is_some() {
            lines.push(format!(
                "DSD 快速抽检覆盖：{} 段 · {:.1} s / {:.1} s（{:.1}% 位，{} 位/声道）{}",
                coverage.sampled_segments,
                coverage.sampled_ms as f64 / 1000.0,
                coverage.source_ms as f64 / 1000.0,
                coverage.coverage_fraction * 100.0,
                coverage.analyzed_frames,
                range_suffix,
            ));
        } else {
            lines.push(format!(
                "快速抽检覆盖：{} 段 · {:.1} s / {:.1} s（{:.1}% 帧，{} 帧）· 有效 {:.1} s · 静音 {:.0}%{}",
                coverage.sampled_segments,
                coverage.sampled_ms as f64 / 1000.0,
                coverage.source_ms as f64 / 1000.0,
                coverage.coverage_fraction * 100.0,
                coverage.analyzed_frames,
                coverage.effective_seconds,
                coverage.silence_fraction * 100.0,
                range_suffix,
            ));
        }
    }
    if let Some(dsd) = &evidence.dsd {
        lines.push(format!(
            "DSD 只读位流：{} · {} 声道 · {} 1-bit · {}",
            audio_test_dsd_rate_label(dsd.dsd_multiple),
            dsd.channels,
            audio_test_dsd_clock_label(evidence.sample_rate),
            audio_test_dsd_compression_label(dsd.compression),
        ));
        lines.push(
            "DSD 频谱证据未启用：仅逐声道校验容器与 1-bit 位流，不输出断崖、镜像、固定尖峰或源率推断。"
                .into(),
        );
        lines.push(match dsd.compression {
            v1vid_core::audio_test::DsdCompression::WavPack => {
                "WavPack DSD 无全文件容器校验和，逐块 CRC 校验通过后输出只读位流；不进入目标或替换链路。"
            }
            _ => "DSF/DSDIFF/DST 无容器校验和，仅做结构、帧数与 DST 解压校验；不进入目标或替换链路。",
        }
        .into());
        return lines;
    }
    if evidence.channels.is_empty() {
        lines.push("没有声道证据。".into());
    }
    for (index, channel) in evidence.channels.iter().enumerate() {
        let name = audio_test_channel_name(index, evidence.channels.len());
        let flatness = channel
            .ultrasonic_content
            .above_24khz_flatness
            .map_or_else(|| "—".to_string(), |value| format!("{value:.2}"));
        lines.push(format!(
            "{name}：活跃 {:.1} s · 激励 {:.3} · >24 kHz 相对 {:+.1} dB / 绝对 {:.1} dBFS · 平坦度 {}",
            channel.active_seconds,
            channel.excitation_fraction,
            channel.ultrasonic_content.above_24khz_relative_db,
            channel.ultrasonic_content.above_24khz_rms_dbfs,
            flatness,
        ));
        if !channel.insufficient_reasons.is_empty() {
            let reasons = channel
                .insufficient_reasons
                .iter()
                .map(|reason| match reason {
                    v1vid_core::audio_test::InsufficientReason::ActiveDuration => "活跃时长不足",
                    v1vid_core::audio_test::InsufficientReason::LowExcitation => "宽带激励不足",
                })
                .collect::<Vec<_>>()
                .join(" / ");
            lines.push(format!("{name} 证据不足：{reasons}（不得据此推断）"));
        }
        for cliff in &channel.band_limit_cliffs {
            lines.push(format!(
                "{name} 断崖 {:.1} kHz：跌落 {:.1} dB / 斜率 {:.0} dB/oct / 过渡窗 {:.0} Hz / 源率候选 {}",
                cliff.frequency_hz / 1000.0,
                cliff.drop_db,
                cliff.slope_db_per_octave,
                cliff.transition_window_hz,
                audio_test_rate_list(&cliff.source_rate_candidates),
            ));
        }
        for mirror in &channel.mirror_images {
            lines.push(format!(
                "{name} 镜像 {} 源：相关 {:.2} / 衰减 {:.1} dB",
                audio_test_rate_label(mirror.source_rate_hz),
                mirror.correlation,
                mirror.attenuation_db,
            ));
        }
        if channel.fixed_conversion_tones.present {
            let tones = channel
                .fixed_conversion_tones
                .tones
                .iter()
                .filter(|tone| tone.present)
                .map(|tone| {
                    format!(
                        "{} (+{:.1} dB)",
                        audio_test_rate_label(tone.frequency_hz as u32),
                        tone.prominence_db
                    )
                })
                .collect::<Vec<_>>()
                .join("、");
            lines.push(format!(
                "{name} 固定转换尖峰：{tones}（加工链痕迹，不单独证明升频）"
            ));
        }
    }
    lines
}

pub(super) fn audio_test_evidence_counts(page: &AudioTestReportPage) -> String {
    let cliff_entries = page
        .entries
        .iter()
        .filter(|entry| {
            entry.evidence.as_ref().is_some_and(|evidence| {
                evidence
                    .channels
                    .iter()
                    .any(|channel| !channel.band_limit_cliffs.is_empty())
            })
        })
        .count();
    let mirror_entries = page
        .entries
        .iter()
        .filter(|entry| {
            entry.evidence.as_ref().is_some_and(|evidence| {
                evidence
                    .channels
                    .iter()
                    .any(|channel| !channel.mirror_images.is_empty())
            })
        })
        .count();
    let tone_entries = page
        .entries
        .iter()
        .filter(|entry| {
            entry.evidence.as_ref().is_some_and(|evidence| {
                evidence
                    .channels
                    .iter()
                    .any(|channel| channel.fixed_conversion_tones.present)
            })
        })
        .count();
    let dsd_entries = page
        .entries
        .iter()
        .filter(|entry| {
            entry
                .evidence
                .as_ref()
                .is_some_and(|evidence| evidence.dsd.is_some())
        })
        .count();
    let insufficient_entries = page
        .entries
        .iter()
        .filter(|entry| {
            entry
                .evidence
                .as_ref()
                .is_some_and(|evidence| evidence.insufficient && evidence.dsd.is_none())
        })
        .count();
    let error_entries = page
        .entries
        .iter()
        .filter(|entry| entry.status == AudioTestEntryStatus::Error)
        .count();
    let skipped_entries = page
        .entries
        .iter()
        .filter(|entry| entry.status == AudioTestEntryStatus::Skipped)
        .count();
    format!(
        "本页：断崖 {cliff_entries} 项 · 镜像 {mirror_entries} 项 · 固定尖峰 {tone_entries} 项 · 证据不足 {insufficient_entries} 项 · DSD 只读 {dsd_entries} 项 · 跳过 {skipped_entries} 项 · 错误 {error_entries} 项"
    )
}

impl App {
    pub(super) fn audio_test_tool_panel(
        &self,
        accent: Color,
        muted: Color,
    ) -> Element<'static, Message> {
        let text_color = self.text_color();
        let status = &self.audio_test_status;
        let busy = self.audio_test_busy();
        let available = self.audio_test_supported == Some(true);
        let can_start = available && !busy;
        let can_cancel = self.audio_test_running
            && !self.audio_test_cancelling
            && !status.cancelled
            && status.job_id.is_some();

        let mut card: Vec<Element<'static, Message>> = vec![
            row![
                text("音频测试")
                    .font(typography::ui_font())
                    .size(self.px(typography::TITLE))
                    .color(accent),
                text("只读观测 · 阈值未校准 · 不提供降采样/写入")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted),
            ]
            .spacing(10)
            .align_y(Alignment::Center)
            .into(),
            text("只读流式观察原采样率频谱，按断崖、镜像、固定转换尖峰、超声描述量和证据不足分列；DSD（DSF/DSDIFF，含 DST）仅做 1-bit 位流与容器只读校验，暂不输出频域证据；不判定真伪，不推断唯一原始采样率。")
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted)
                .into(),
        ];

        if self.audio_test_supported == Some(false) {
            card.push(
                text("当前 daemon 不支持音频测试（请更新或重启 daemon）")
                    .font(typography::ui_font())
                    .size(self.px(typography::SUBTITLE))
                    .color(ERROR_TEXT)
                    .into(),
            );
            return self.audio_test_panel_container(card, accent);
        }
        if let Some(error) = &self.audio_test_error {
            card.push(
                text(format!("音频测试错误：{error}"))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(ERROR_TEXT)
                    .into(),
            );
        }
        if let Some(error) = &self.audio_test_status_error {
            card.push(
                text(format!("状态读取失败（将重试）：{error}"))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(WARNING)
                    .into(),
            );
        }
        if self.audio_test_supported.is_none()
            && self.audio_test_error.is_none()
            && self.audio_test_status_error.is_none()
        {
            card.push(
                text("正在读取音频测试状态…")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .into(),
            );
        }

        let current_label = if self.player.track.is_some() {
            "检查当前曲目"
        } else {
            "检查当前曲目（无播放曲目）"
        };
        let current_message = (can_start && self.player.track.is_some())
            .then_some(Message::AudioTestStart(AudioTestScope::Paths));
        let high_rate_message =
            can_start.then_some(Message::AudioTestStart(AudioTestScope::HighRate));
        let library_message = can_start.then_some(Message::AudioTestStart(AudioTestScope::Library));
        let refresh_message = (self.audio_test_supported != Some(false)
            && !busy
            && !self.audio_test_status_in_flight)
            .then_some(Message::AudioTestRefresh);
        let cancel_message = can_cancel.then_some(Message::AudioTestCancel);

        let mut actions = vec![
            self.audio_test_action_button(
                current_label.into(),
                current_message,
                accent,
                text_color,
                muted,
            ),
            self.audio_test_action_button(
                format!("检查{}", audio_test_scope_label(AudioTestScope::HighRate)),
                high_rate_message,
                accent,
                text_color,
                muted,
            ),
            self.audio_test_action_button(
                format!("检查{}", audio_test_scope_label(AudioTestScope::Library)),
                library_message,
                accent,
                text_color,
                muted,
            ),
        ];
        let picker_available = available && !busy;
        let files_label = if self.audio_test_selected_paths.is_empty() {
            "选择文件…".to_string()
        } else {
            format!("选择文件… ({})", self.audio_test_selected_paths.len())
        };
        let albums_label = if self.audio_test_selected_albums.is_empty() {
            "专辑范围…".to_string()
        } else {
            format!("专辑范围… ({})", self.audio_test_selected_albums.len())
        };
        actions.push(self.audio_test_toggle_button(
            files_label,
            picker_available.then_some(Message::AudioTestPickerOpen(Some(
                AudioTestPickerMode::Files,
            ))),
            accent,
            text_color,
            muted,
            self.audio_test_picker == Some(AudioTestPickerMode::Files),
        ));
        actions.push(self.audio_test_toggle_button(
            albums_label,
            picker_available.then_some(Message::AudioTestPickerOpen(Some(
                AudioTestPickerMode::Albums,
            ))),
            accent,
            text_color,
            muted,
            self.audio_test_picker == Some(AudioTestPickerMode::Albums),
        ));
        actions.push(self.audio_test_toggle_button(
            format!("模式：{}", audio_test_mode_label(self.audio_test_mode)),
            picker_available.then_some(Message::AudioTestToggleMode),
            accent,
            text_color,
            muted,
            self.audio_test_mode == AudioTestMode::Quick,
        ));
        if self.audio_test_running {
            let cancel_label = if self.audio_test_cancelling || status.cancelled {
                "取消中…"
            } else {
                "取消"
            };
            actions.push(self.audio_test_action_button(
                cancel_label.into(),
                cancel_message,
                accent,
                text_color,
                muted,
            ));
        }
        actions.push(self.audio_test_action_button(
            "刷新状态".into(),
            refresh_message,
            accent,
            text_color,
            muted,
        ));
        card.push(row(actions).spacing(8).align_y(Alignment::Center).into());
        if let Some(mode) = self.audio_test_picker {
            card.push(self.audio_test_picker_panel(mode, can_start, accent, muted, text_color));
        }

        let show_progress = self.audio_test_running
            || self.audio_test_starting
            || self.audio_test_cancelling
            || status.total > 0
            || status.cancelled
            || status.last_error.is_some();
        if show_progress {
            let ratio = if status.total > 0 {
                (status.done as f32 / status.total as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            card.push(
                progress_bar(0.0..=1.0, ratio)
                    .girth(Length::Fixed(8.0))
                    .length(Length::Fill)
                    .into(),
            );
            let state_label = if self.audio_test_starting {
                "启动中…"
            } else if self.audio_test_running {
                if status.cancelled || self.audio_test_cancelling {
                    "正在取消…"
                } else {
                    audio_test_stage_label(status.stage.as_deref())
                }
            } else if status.cancelled {
                "上次已取消"
            } else {
                "上次运行"
            };
            let current = status
                .current
                .as_deref()
                .map_or_else(|| "—".to_string(), str::to_string);
            card.push(
                text(format!(
                    "{state_label} · 完成 {}/{} · 成功 {} · 跳过 {} · 错误 {} · 当前：{current}",
                    status.done, status.total, status.analyzed, status.skipped, status.errors,
                ))
                .font(typography::ui_font())
                .size(self.px(typography::BODY))
                .color(text_color)
                .into(),
            );
        }
        if let Some(error) = &status.last_error
            && self.audio_test_error.as_deref() != Some(error.as_str())
        {
            card.push(
                text(format!("最近错误：{error}"))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(WARNING)
                    .into(),
            );
        }

        if let Some(page) = &self.audio_test_page {
            card.push(self.audio_test_report_panel(page, accent, muted, text_color));
        } else if status.report_ready && self.audio_test_page_in_flight {
            card.push(
                text("正在读取音频测试结果…")
                    .font(typography::ui_font())
                    .size(self.px(typography::BODY))
                    .color(muted)
                    .into(),
            );
        } else if status.report_ready {
            card.push(
                text("报告已就绪；点击「刷新状态」读取结果。")
                    .font(typography::ui_font())
                    .size(self.px(typography::BODY))
                    .color(muted)
                    .into(),
            );
        } else if available
            && !self.audio_test_running
            && !self.audio_test_starting
            && self.audio_test_error.is_none()
        {
            card.push(
                text("尚未运行检查：选择范围后点击按钮。只读检查可与播放共存；不会修改文件、标签或曲库。")
                    .font(typography::ui_font())
                    .size(self.px(typography::BODY))
                    .color(muted)
                    .into(),
            );
        }

        self.audio_test_panel_container(card, accent)
    }

    fn audio_test_picker_panel(
        &self,
        mode: AudioTestPickerMode,
        can_start: bool,
        accent: Color,
        muted: Color,
        text_color: Color,
    ) -> Element<'static, Message> {
        let query = self.audio_test_picker_query.trim().to_lowercase();
        let mut rows: Vec<Element<'static, Message>> = vec![
            row![
                text(mode.label())
                    .font(typography::ui_font())
                    .size(self.px(typography::SUBTITLE))
                    .color(accent),
                self.audio_test_toggle_button(
                    "文件".into(),
                    Some(Message::AudioTestPickerOpen(Some(
                        AudioTestPickerMode::Files
                    ))),
                    accent,
                    text_color,
                    muted,
                    mode == AudioTestPickerMode::Files,
                ),
                self.audio_test_toggle_button(
                    "专辑".into(),
                    Some(Message::AudioTestPickerOpen(Some(
                        AudioTestPickerMode::Albums
                    ))),
                    accent,
                    text_color,
                    muted,
                    mode == AudioTestPickerMode::Albums,
                ),
                self.audio_test_action_button(
                    "关闭".into(),
                    Some(Message::AudioTestPickerOpen(None)),
                    accent,
                    text_color,
                    muted,
                ),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into(),
            text_input(
                "搜索标题 / 艺术家 / 专辑 / 路径",
                &self.audio_test_picker_query,
            )
            .font(typography::ui_font())
            .size(self.px(typography::BODY))
            .padding([5, 8])
            .on_input(Message::AudioTestPickerQuery)
            .width(Length::Fill)
            .into(),
        ];

        match mode {
            AudioTestPickerMode::Files => {
                rows.push(
                    row![
                        self.audio_test_toggle_button(
                            "仅高采样率 (>48 kHz)".into(),
                            Some(Message::AudioTestPickerToggleHighRateOnly),
                            accent,
                            text_color,
                            muted,
                            self.audio_test_picker_high_rate_only,
                        ),
                        text(format!("已选 {} 首", self.audio_test_selected_paths.len()))
                            .font(typography::ui_font())
                            .size(self.px(typography::CAPTION))
                            .color(muted),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center)
                    .into(),
                );
                let mut matched = Vec::new();
                for row in self.tracks.rows() {
                    if self.audio_test_picker_high_rate_only
                        && !row.sample_rate().is_some_and(|rate| rate > 48_000)
                    {
                        continue;
                    }
                    let label = audio_test_track_label(row);
                    if !audio_test_query_matches(&label, &query)
                        && !audio_test_query_matches(row.path(), &query)
                    {
                        continue;
                    }
                    matched.push((row.path().to_string(), label, audio_test_row_spec(row)));
                }
                let total = matched.len();
                rows.push(
                    text(format!(
                        "匹配 {total} 首，显示前 {} 首（列表上限 50；可用搜索缩小范围）",
                        total.min(50)
                    ))
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .into(),
                );
                if total == 0 {
                    rows.push(
                        text("没有匹配的曲库文件。")
                            .font(typography::ui_font())
                            .size(self.px(typography::CAPTION))
                            .color(muted)
                            .into(),
                    );
                }
                for (path, label, spec) in matched.into_iter().take(50) {
                    let selected = self.audio_test_selected_paths.contains(&path);
                    let checkbox: Element<'static, Message> = self.audio_test_checkbox(
                        selected,
                        label,
                        Some(Message::AudioTestSelectPath {
                            path: path.clone(),
                            selected: !selected,
                        }),
                        accent,
                        text_color,
                        muted,
                    );
                    let details: Element<'static, Message> = text(format!("{path} · {spec}"))
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(muted)
                        .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
                        .into();
                    rows.push(column(vec![checkbox, details]).spacing(2).into());
                }
                let start_message =
                    (can_start && !self.audio_test_selected_paths.is_empty()).then(|| {
                        Message::AudioTestStartPaths(
                            self.audio_test_selected_paths.iter().cloned().collect(),
                        )
                    });
                let clear_message = (!self.audio_test_selected_paths.is_empty())
                    .then_some(Message::AudioTestPickerClear);
                rows.push(
                    row![
                        self.audio_test_action_button(
                            format!("检查所选文件 ({})", self.audio_test_selected_paths.len()),
                            start_message,
                            accent,
                            text_color,
                            muted,
                        ),
                        self.audio_test_action_button(
                            "清空已选".into(),
                            clear_message,
                            accent,
                            text_color,
                            muted,
                        ),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center)
                    .into(),
                );
            }
            AudioTestPickerMode::Albums => {
                let mut albums: Vec<&crate::library::AlbumGroup> = self
                    .wall_groups
                    .iter()
                    .filter(|group| {
                        audio_test_query_matches(&group.album, &query)
                            || audio_test_query_matches(&group.artist, &query)
                    })
                    .collect();
                albums.sort_by(|left, right| {
                    left.album_lower
                        .cmp(&right.album_lower)
                        .then_with(|| left.artist_lower.cmp(&right.artist_lower))
                });
                let total = albums.len();
                rows.push(
                    row![
                        text(format!(
                            "已选 {} 张专辑",
                            self.audio_test_selected_albums.len()
                        ))
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(muted),
                        text(format!(
                            "匹配 {total} 张，显示前 {} 张（列表上限 50）",
                            total.min(50)
                        ))
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(muted),
                    ]
                    .spacing(10)
                    .align_y(Alignment::Center)
                    .into(),
                );
                if total == 0 {
                    rows.push(
                        text("没有匹配的专辑（曲库尚未加载或搜索无结果）。")
                            .font(typography::ui_font())
                            .size(self.px(typography::CAPTION))
                            .color(muted)
                            .into(),
                    );
                }
                for group in albums.into_iter().take(50) {
                    let selected = self.audio_test_selected_albums.contains(&group.key);
                    let artist = if group.artist.trim().is_empty() {
                        "未知艺术家"
                    } else {
                        group.artist.as_str()
                    };
                    let label =
                        format!("{} · {} · {} 首", group.album, artist, group.indices.len());
                    rows.push(self.audio_test_checkbox(
                        selected,
                        label,
                        Some(Message::AudioTestSelectAlbum {
                            album_key: group.key.clone(),
                            selected: !selected,
                        }),
                        accent,
                        text_color,
                        muted,
                    ));
                }
                let album_paths = self.audio_test_selected_album_paths();
                let start_message = (can_start && !album_paths.is_empty())
                    .then_some(Message::AudioTestStartPaths(album_paths.clone()));
                let clear_message = (!self.audio_test_selected_albums.is_empty())
                    .then_some(Message::AudioTestPickerClear);
                rows.push(
                    row![
                        self.audio_test_action_button(
                            format!("检查所选专辑（{} 首）", album_paths.len()),
                            start_message,
                            accent,
                            text_color,
                            muted,
                        ),
                        self.audio_test_action_button(
                            "清空已选".into(),
                            clear_message,
                            accent,
                            text_color,
                            muted,
                        ),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center)
                    .into(),
                );
            }
        }

        let (base, alpha) = self.panel_fill();
        container(column(rows).spacing(6))
            .width(Length::Fill)
            .padding(10)
            .style(crate::glass::glass_panel(base, accent, 10.0, alpha * 0.6))
            .into()
    }

    fn audio_test_report_panel(
        &self,
        page: &AudioTestReportPage,
        accent: Color,
        muted: Color,
        text_color: Color,
    ) -> Element<'static, Message> {
        let report = &page.report;
        let mut rows: Vec<Element<'static, Message>> = vec![
            text(format!(
                "只读报告 · {} 项（成功 {} · 跳过 {} · 错误 {}） · 算法 {} · {} · 曲库版本 {}",
                report.total,
                report.analyzed,
                report.skipped,
                report.errors,
                report.algorithm_version,
                audio_test_mode_label(report.mode),
                report.library_revision,
            ))
            .font(typography::ui_font())
            .size(self.px(typography::SUBTITLE))
            .color(text_color)
            .into(),
            text("观测结果未校准：只展示证据与局限，不提供目标、试算、替换或删除；固定转换尖峰不单独证明升频，超声能量不代表高解析。")
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted)
                .into(),
        ];
        if report.library_revision != 0
            && self.library_revision != 0
            && report.library_revision != self.library_revision
        {
            rows.push(
                text(format!(
                    "曲库在检查后已变化（{} → {}），报告可能已过期，请重新检查。",
                    report.library_revision, self.library_revision
                ))
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(WARNING)
                .into(),
            );
        }
        if !report.calibrated {
            rows.push(
                text("状态：未校准（P1 校准门槛未通过；无生产「疑似升频」分类）。")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .into(),
            );
        }
        if report.mode == AudioTestMode::Quick {
            rows.push(
                text("快速抽检：最多 12 段 × 4 s（含首尾；短曲合并重叠），仅覆盖抽样区间；FLAC 不校验全文件 MD5，TTA/WavPack/APE 仅校验覆盖帧或块 CRC，ALAC/SHN/有损 CAF 从头顺序解码到区间末（无全流校验和），WAV/RF64/Wave64/AIFF 直接 seek，DSD 只读覆盖位流且不做频域推断。仅供查看，完整复核请切换全曲模式。")
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(WARNING)
                    .into(),
            );
        }
        let query_active =
            !self.audio_test_query.is_default() || !self.audio_test_search_draft.trim().is_empty();
        rows.push(
            row![
                text_input("筛选标题 / 路径 / 条目 ID", &self.audio_test_search_draft)
                    .font(typography::ui_font())
                    .size(self.px(typography::BODY))
                    .padding([5, 8])
                    .on_input(Message::AudioTestSearchDraft)
                    .on_submit(Message::AudioTestSearchApply)
                    .width(Length::Fill),
                self.audio_test_action_button(
                    "应用筛选".into(),
                    Some(Message::AudioTestSearchApply),
                    accent,
                    text_color,
                    muted,
                ),
                self.audio_test_action_button(
                    "重置".into(),
                    query_active.then_some(Message::AudioTestClearFilter),
                    accent,
                    text_color,
                    muted,
                ),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into(),
        );
        let categories = [
            AudioTestCategory::All,
            AudioTestCategory::Cliff,
            AudioTestCategory::Mirror,
            AudioTestCategory::Tone,
            AudioTestCategory::Insufficient,
            AudioTestCategory::Dsd,
            AudioTestCategory::Skipped,
            AudioTestCategory::Error,
        ];
        for (line, chunk) in categories.chunks(4).enumerate() {
            let mut buttons: Vec<Element<'static, Message>> = vec![
                text(if line == 0 { "类别" } else { " " })
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .width(Length::Fixed(52.0))
                    .into(),
            ];
            for &category in chunk {
                buttons.push(self.audio_test_toggle_button(
                    audio_test_category_label(category).into(),
                    Some(Message::AudioTestSetCategory(category)),
                    accent,
                    text_color,
                    muted,
                    self.audio_test_query.category == category,
                ));
            }
            rows.push(row(buttons).spacing(6).align_y(Alignment::Center).into());
        }
        let mut declared_buttons: Vec<Element<'static, Message>> = vec![
            text("标称规格")
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted)
                .width(Length::Fixed(52.0))
                .into(),
        ];
        for quality in [
            AudioTestDeclaredQuality::All,
            AudioTestDeclaredQuality::HighRate,
            AudioTestDeclaredQuality::Standard,
            AudioTestDeclaredQuality::Unknown,
            AudioTestDeclaredQuality::Mismatch,
        ] {
            declared_buttons.push(self.audio_test_toggle_button(
                audio_test_declared_quality_label(quality).into(),
                Some(Message::AudioTestSetDeclaredQuality(quality)),
                accent,
                text_color,
                muted,
                self.audio_test_query.declared_quality == quality,
            ));
        }
        rows.push(
            row(declared_buttons)
                .spacing(6)
                .align_y(Alignment::Center)
                .into(),
        );
        let mut sort_buttons: Vec<Element<'static, Message>> = vec![
            text("排序")
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted)
                .width(Length::Fixed(52.0))
                .into(),
        ];
        for sort in [
            AudioTestSort::ReportOrder,
            AudioTestSort::MaxCliff,
            AudioTestSort::DeclaredRate,
        ] {
            sort_buttons.push(self.audio_test_toggle_button(
                audio_test_sort_label(sort).into(),
                Some(Message::AudioTestSetSort(sort)),
                accent,
                text_color,
                muted,
                self.audio_test_query.sort == sort,
            ));
        }
        let matched_display = if page.query.is_default() {
            report.total
        } else {
            page.matched
        };
        rows.push(
            row![
                row(sort_buttons).spacing(6).align_y(Alignment::Center),
                text(format!(
                    "匹配 {} / 全部 {} 项（只读筛选，不改变证据、不启用目标）",
                    matched_display, report.total
                ))
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted),
            ]
            .spacing(10)
            .align_y(Alignment::Center)
            .into(),
        );
        rows.push(
            text(audio_test_evidence_counts(page))
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted)
                .into(),
        );

        let page_start = if page.entries.is_empty() {
            page.cursor
        } else {
            page.cursor + 1
        };
        let page_end = page.cursor + page.entries.len();
        let prev_cursor = page
            .cursor
            .checked_sub(v1vid_core::audio_test::AUDIO_TEST_DEFAULT_PAGE_LIMIT);
        let prev_message = (prev_cursor.is_some() && !self.audio_test_page_in_flight)
            .then(|| Message::AudioTestPage(prev_cursor.unwrap_or(0)));
        let next_message = (page.next_cursor.is_some() && !self.audio_test_page_in_flight)
            .then(|| Message::AudioTestPage(page.next_cursor.unwrap_or(0)));
        let mut pager: Vec<Element<'static, Message>> = Vec::new();
        if report.total > 0 || page.cursor > 0 {
            pager.push(self.audio_test_action_button(
                "上一页".into(),
                prev_message,
                accent,
                text_color,
                muted,
            ));
        }
        let total_label = if page.query.is_default() {
            format!("共 {} 项", report.total)
        } else {
            format!("筛选匹配 {} / 全部 {} 项", page.matched, report.total)
        };
        pager.push(
            text(format!("第 {page_start}–{page_end} 项 / {total_label}"))
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted)
                .into(),
        );
        if page.next_cursor.is_some() {
            pager.push(self.audio_test_action_button(
                "下一页".into(),
                next_message,
                accent,
                text_color,
                muted,
            ));
        }
        rows.push(row(pager).spacing(8).align_y(Alignment::Center).into());

        if let Some(chart) = self.audio_test_chart_panel(page, accent, muted, text_color) {
            rows.push(chart);
        }

        if page.entries.is_empty() {
            let empty_message = if report.total == 0 {
                "报告没有条目。"
            } else {
                "当前筛选没有匹配条目。"
            };
            rows.push(
                text(empty_message)
                    .font(typography::ui_font())
                    .size(self.px(typography::BODY))
                    .color(muted)
                    .into(),
            );
        } else {
            for entry in &page.entries {
                rows.push(self.audio_test_entry_card(entry, accent, muted, text_color));
            }
        }

        let (base, alpha) = self.panel_fill();
        container(column(rows).spacing(8))
            .width(Length::Fill)
            .padding(12)
            .style(crate::glass::glass_panel(base, accent, 10.0, alpha * 0.65))
            .into()
    }

    fn audio_test_chart_panel(
        &self,
        page: &AudioTestReportPage,
        accent: Color,
        muted: Color,
        text_color: Color,
    ) -> Option<Element<'static, Message>> {
        let selected_entry = page.entries.iter().find(|entry| {
            self.audio_test_chart_entry.as_deref() == Some(entry.entry_id.as_str())
                && audio_test_has_chart(entry)
        });
        let entry = selected_entry.or_else(|| {
            page.entries
                .iter()
                .find(|entry| audio_test_has_chart(entry))
        })?;
        let evidence = entry.evidence.as_ref()?;
        let channels = &evidence.channels;
        let selected_channel = if channels.len() > 2 {
            self.audio_test_chart_channel
                .filter(|&index| index < channels.len())
                .or(Some(0))
        } else if channels.len() > 1 {
            self.audio_test_chart_channel
                .filter(|&index| index < channels.len())
        } else {
            Some(0)
        };
        let style = ChartStyle {
            accent,
            muted,
            text_color,
            label_size: self.px(typography::LABEL),
            font: typography::ui_font(),
        };
        let program = audio_test_chart::chart_program(
            channels,
            evidence.sample_rate,
            selected_channel,
            style,
        )?;

        let mut rows: Vec<Element<'static, Message>> = vec![
            row![
                text("频谱曲线")
                    .font(typography::ui_font())
                    .size(self.px(typography::SUBTITLE))
                    .color(accent),
                text(format!(
                    "{} · {}",
                    audio_test_entry_name(entry),
                    entry.entry_id
                ))
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(muted),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        ];
        if channels.len() > 1 {
            let mut buttons: Vec<Element<'static, Message>> = (0..channels.len())
                .map(|index| {
                    let label = audio_test_channel_name(index, channels.len());
                    self.audio_test_toggle_button(
                        label,
                        Some(Message::AudioTestChartChannel(Some(index))),
                        accent,
                        text_color,
                        muted,
                        selected_channel == Some(index),
                    )
                })
                .collect();
            if channels.len() == 2 {
                buttons.push(self.audio_test_toggle_button(
                    "叠加".into(),
                    Some(Message::AudioTestChartChannel(None)),
                    accent,
                    text_color,
                    muted,
                    selected_channel.is_none(),
                ));
            }
            rows.push(
                iced::widget::Row::with_children(buttons)
                    .spacing(6)
                    .align_y(Alignment::Center)
                    .wrap()
                    .into(),
            );
        }
        rows.push(
            text(format!(
                "横轴 0–{}（线性） · 纵轴 -140–0 dBFS（峰值保持） · 竖线：断崖（暖色）/固定尖峰",
                audio_test_rate_label(evidence.sample_rate / 2)
            ))
            .font(typography::ui_font())
            .size(self.px(typography::CAPTION))
            .color(muted)
            .into(),
        );
        let chart = canvas(program)
            .width(Length::Fill)
            .height(Length::Fixed(190.0));
        let (base, alpha) = self.panel_fill();
        rows.push(
            container(chart)
                .width(Length::Fill)
                .padding(6)
                .style(crate::glass::glass_panel(base, accent, 8.0, alpha * 0.45))
                .into(),
        );
        Some(
            container(column(rows).spacing(6))
                .width(Length::Fill)
                .into(),
        )
    }

    fn audio_test_entry_card(
        &self,
        entry: &AudioTestEntry,
        accent: Color,
        muted: Color,
        text_color: Color,
    ) -> Element<'static, Message> {
        let mut rows: Vec<Element<'static, Message>> = Vec::new();
        let dsd_only = entry
            .evidence
            .as_ref()
            .is_some_and(|evidence| evidence.dsd.is_some());
        let status_label = match entry.status {
            AudioTestEntryStatus::Ok if dsd_only => "只读",
            AudioTestEntryStatus::Ok => "证据",
            AudioTestEntryStatus::Skipped => "跳过",
            AudioTestEntryStatus::Error => "错误",
        };
        let status_color = match entry.status {
            AudioTestEntryStatus::Ok => accent,
            AudioTestEntryStatus::Skipped => WARNING,
            AudioTestEntryStatus::Error => ERROR_TEXT,
        };
        let display_title = audio_test_entry_name(entry);
        let mut heading: Vec<Element<'static, Message>> = vec![
            text(format!("{status_label} · {}", entry.entry_id))
                .font(typography::ui_font())
                .size(self.px(typography::LABEL))
                .color(status_color)
                .into(),
            text(display_title.to_string())
                .font(typography::ui_font())
                .size(self.px(typography::SUBTITLE))
                .color(text_color)
                .width(Length::Fill)
                .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
                .into(),
        ];
        if audio_test_has_chart(entry) {
            let selected = self.audio_test_chart_entry.as_deref() == Some(entry.entry_id.as_str());
            heading.push(self.audio_test_toggle_button(
                if selected {
                    "频谱已显示".into()
                } else {
                    "查看频谱".into()
                },
                Some(Message::AudioTestChartEntry(entry.entry_id.clone())),
                accent,
                text_color,
                muted,
                selected,
            ));
        }
        rows.push(row(heading).spacing(8).align_y(Alignment::Center).into());
        rows.push(
            row![
                text(entry.path.clone())
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted)
                    .width(Length::Fill)
                    .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
                self.audio_test_copy_path_button(entry.path.clone(), accent, text_color, muted,),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into(),
        );
        rows.push(
            text(audio_test_entry_spec_line(entry))
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(text_color)
                .into(),
        );
        if entry.status != AudioTestEntryStatus::Ok {
            let code = entry.error_code.as_deref().unwrap_or("error");
            let message = entry.error.as_deref().unwrap_or(match entry.status {
                AudioTestEntryStatus::Skipped => "不支持的格式，已跳过",
                AudioTestEntryStatus::Error => "未知错误",
                AudioTestEntryStatus::Ok => "",
            });
            if entry.status == AudioTestEntryStatus::Skipped {
                let friendly = match code {
                    "unsupported_container" => {
                        "当前支持原生 FLAC / ALAC / WAV·RF64·Wave64·AIFF PCM 或浮点 / 无损 WavPack（含 DSD）·APE·TTA·SHN / DSF·DSDIFF（含 DST）只读位流 / 有损 MP3·AAC·Opus（含 CAF）对照，已跳过"
                    }
                    "unsupported_codec" => "不支持的音频编码或 DSD 压缩方式，已跳过",
                    "unsupported_sample_format" => "不支持的声道/位深格式，已跳过",
                    "unsupported_sample_rate" => "不支持的采样率，已跳过",
                    _ => message,
                };
                rows.push(
                    text(format!("跳过原因：{friendly}（{code}）"))
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(WARNING)
                        .into(),
                );
            } else {
                rows.push(
                    text(format!("错误：{code} · {message}"))
                        .font(typography::ui_font())
                        .size(self.px(typography::CAPTION))
                        .color(ERROR_TEXT)
                        .into(),
                );
            }
        }
        for line in audio_test_entry_evidence_lines(entry) {
            let color = if line.contains("证据不足") {
                WARNING
            } else {
                text_color
            };
            rows.push(
                text(line)
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(color)
                    .into(),
            );
        }
        let (base, alpha) = self.panel_fill();
        container(column(rows).spacing(4))
            .width(Length::Fill)
            .padding(10)
            .style(crate::glass::glass_panel(base, accent, 8.0, alpha * 0.55))
            .into()
    }

    fn audio_test_panel_container(
        &self,
        card: Vec<Element<'static, Message>>,
        accent: Color,
    ) -> Element<'static, Message> {
        let (base, alpha) = self.panel_fill();
        container(column(card).spacing(10))
            .width(Length::Fill)
            .padding(16)
            .style(crate::glass::glass_panel(base, accent, 12.0, alpha))
            .into()
    }

    fn audio_test_checkbox(
        &self,
        checked: bool,
        label: String,
        message: Option<Message>,
        accent: Color,
        text_color: Color,
        muted: Color,
    ) -> Element<'static, Message> {
        checkbox(checked)
            .label(label)
            .on_toggle_maybe(message.map(|message| move |_checked: bool| message.clone()))
            .size(15.0)
            .spacing(6.0)
            .text_size(self.px(typography::LABEL))
            .font(typography::ui_font())
            .style(audio_test_checkbox_style(accent, text_color, muted))
            .into()
    }

    fn audio_test_toggle_button(
        &self,
        label: String,
        message: Option<Message>,
        accent: Color,
        text_color: Color,
        muted: Color,
        selected: bool,
    ) -> Element<'static, Message> {
        let button = button(
            text(label)
                .font(typography::ui_font())
                .size(self.px(typography::LABEL))
                .color(if selected { text_color } else { muted }),
        )
        .padding([5, 10])
        .style(crate::glass::glass_selected(
            accent, text_color, 6.0, selected,
        ));
        match message {
            Some(message) => button.on_press(message).into(),
            None => button.into(),
        }
    }

    fn audio_test_action_button(
        &self,
        label: String,
        message: Option<Message>,
        accent: Color,
        text_color: Color,
        muted: Color,
    ) -> Element<'static, Message> {
        let enabled = message.is_some();
        let button = button(
            text(label)
                .font(typography::ui_font())
                .size(self.px(typography::SUBTITLE)),
        )
        .padding([6, 14])
        .style(if enabled {
            crate::glass::glass(accent, text_color, 6.0)
        } else {
            crate::glass::glass(accent, muted, 6.0)
        });
        match message {
            Some(message) => button.on_press(message).into(),
            None => button.into(),
        }
    }

    fn audio_test_copy_path_button(
        &self,
        path: String,
        accent: Color,
        text_color: Color,
        muted: Color,
    ) -> Element<'static, Message> {
        button(
            text("复制路径")
                .font(typography::ui_font())
                .size(self.px(typography::LABEL))
                .color(muted),
        )
        .on_press(Message::CopyPath(path))
        .padding([3, 8])
        .style(crate::glass::glass(accent, text_color, 5.0))
        .into()
    }
}
