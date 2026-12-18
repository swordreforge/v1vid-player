//! Spatial page state: draft, preview/undo history, IR status and the pure
//! viewport/channel helpers. The page lives in `view/spatial/`.

use iced::widget::canvas;
use v1vid_core::spatial::{
    ChannelMode, ConvolutionConfig, SpatialConfig, SpatialEqBand, SpatialPreset, SpatialStatus,
};

use crate::app::eq::{MAX_FREQ, MIN_FREQ, normalize_view};

/// In-memory undo/redo depth; enough for a few minutes of tuning.
pub(crate) const MAX_HISTORY: usize = 32;
/// Id of the IR path text field, used for the focus check before arrow keys
/// are allowed to nudge a curve band.
pub(crate) const SPATIAL_IR_PATH_INPUT: &str = "spatial-ir-path";
/// Id of the named spatial preset text field; like the IR path it keeps arrow
/// keys from nudging the curve while typing.
pub(crate) const SPATIAL_PRESET_NAME_INPUT: &str = "spatial-preset-name";
/// Id of the custom SOFA HRTF path field.
pub(crate) const SPATIAL_HRTF_PATH_INPUT: &str = "spatial-hrtf-path";

/// Channel currently selected for viewing/editing the per-channel EQ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpatialChannel {
    Left,
    Right,
    Mid,
    Side,
}

impl SpatialChannel {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Left => "L",
            Self::Right => "R",
            Self::Mid => "M",
            Self::Side => "S",
        }
    }

    pub(crate) fn role_label(self) -> &'static str {
        match self {
            Self::Left => "左声道",
            Self::Right => "右声道",
            Self::Mid => "Mid",
            Self::Side => "Side",
        }
    }

    pub(crate) fn for_mode(mode: ChannelMode, current: Self) -> Option<Self> {
        match mode {
            ChannelMode::Stereo => Some(match current {
                Self::Left | Self::Right => current,
                Self::Mid | Self::Side => Self::Left,
            }),
            ChannelMode::MidSide => Some(match current {
                Self::Mid | Self::Side => current,
                Self::Left | Self::Right => Self::Mid,
            }),
            ChannelMode::Matrix => None,
        }
    }
}

/// Built-in matrix choices; the UI exposes these three, while a custom 2x2
/// matrix stays reachable through `config.json` / `ctl spatial set`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatrixPreset {
    Identity,
    Swap,
    Mono,
}

impl MatrixPreset {
    pub(crate) fn from_current(preset: &SpatialPreset) -> Option<Self> {
        let m = preset.matrix;
        let close = |a: f32, b: f32| (a - b).abs() < 1e-4;
        if close(m.ll, 1.0) && close(m.lr, 0.0) && close(m.rl, 0.0) && close(m.rr, 1.0) {
            Some(Self::Identity)
        } else if close(m.ll, 0.0) && close(m.lr, 1.0) && close(m.rl, 1.0) && close(m.rr, 0.0) {
            Some(Self::Swap)
        } else if close(m.ll, 0.5) && close(m.lr, 0.5) && close(m.rl, 0.5) && close(m.rr, 0.5) {
            Some(Self::Mono)
        } else {
            None
        }
    }
}

/// Selection at the moment a spatial curve press started.
#[derive(Clone, Copy)]
pub(crate) struct SpatialCurvePress {
    pub(crate) selected: Option<usize>,
    pub(crate) channel: SpatialChannel,
}

pub(crate) struct SpatialEditor {
    /// Latest `player.spatial.get` config (saved list/version live here).
    pub(crate) config: Option<SpatialConfig>,
    /// Names of `config.saved`, cached for the preset picker.
    saved_names: Vec<String>,
    pub(crate) draft: SpatialPreset,
    /// Text in the save-as/rename field; distinct from `draft.name` until the
    /// user saves or renames.
    pub(crate) preset_name: String,
    /// A preset save/load/delete request is running on a worker.
    pub(crate) preset_busy: bool,
    pub(crate) enabled: bool,
    pub(crate) loaded: bool,
    pub(crate) loading: bool,
    pub(crate) status: SpatialStatus,
    /// Raw text in the IR path field; applying is explicit (button/Enter).
    pub(crate) ir_path_input: String,
    pub(crate) ir_loading: bool,
    /// UI-local error (a failed import keeps the old loaded IR intact).
    pub(crate) ir_error: Option<String>,
    pub(crate) hrtf_path_input: String,
    pub(crate) hrtf_loading: bool,
    /// UI-local error (a failed HRTF load keeps the old profile intact).
    pub(crate) hrtf_error: Option<String>,
    pub(crate) notice: Option<String>,
    pub(crate) ui_error: Option<String>,
    pub(crate) dirty: bool,
    pub(crate) preview_pending: bool,
    pub(crate) gesture: Option<SpatialPreset>,
    pub(crate) curve_press: Option<SpatialCurvePress>,
    pub(crate) undo: Vec<SpatialPreset>,
    pub(crate) redo: Vec<SpatialPreset>,
    /// A/B memory snapshots: `slot_a` is filled when switching away from A,
    /// `slot_b` by "copy to B" or when switching away from B. Session-only.
    pub(crate) slot_a: Option<SpatialPreset>,
    pub(crate) slot_b: Option<SpatialPreset>,
    pub(crate) on_b: bool,
    /// Session-only simple/advanced view flag; never persisted.
    pub(crate) advanced: bool,
    pub(crate) channel: SpatialChannel,
    pub(crate) selected_band: Option<usize>,
    pub(crate) freq_view: (f32, f32),
    pub(crate) rate: f32,
    pub(crate) revision: u64,
    pub(crate) cache: canvas::Cache,
    pub(crate) ir_cache: canvas::Cache,
    pub(crate) ir_revision: u64,
    pub(crate) hrtf_cache: canvas::Cache,
    pub(crate) hrtf_revision: u64,
    pub(crate) text_focused: bool,
}

impl Default for SpatialEditor {
    fn default() -> Self {
        Self {
            config: None,
            saved_names: Vec::new(),
            draft: SpatialPreset::default(),
            preset_name: "Default".into(),
            preset_busy: false,
            enabled: false,
            loaded: false,
            loading: false,
            status: SpatialStatus::default(),
            ir_path_input: String::new(),
            ir_loading: false,
            ir_error: None,
            hrtf_path_input: String::new(),
            hrtf_loading: false,
            hrtf_error: None,
            notice: None,
            ui_error: None,
            dirty: false,
            preview_pending: false,
            gesture: None,
            curve_press: None,
            undo: Vec::new(),
            redo: Vec::new(),
            slot_a: None,
            slot_b: None,
            on_b: false,
            advanced: false,
            channel: SpatialChannel::Left,
            selected_band: None,
            freq_view: (MIN_FREQ, MAX_FREQ),
            rate: 48_000.0,
            revision: 0,
            cache: canvas::Cache::new(),
            ir_cache: canvas::Cache::new(),
            ir_revision: 0,
            hrtf_cache: canvas::Cache::new(),
            hrtf_revision: 0,
            text_focused: false,
        }
    }
}

impl SpatialEditor {
    pub(crate) fn touch(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.cache.clear();
    }

    pub(crate) fn ir_touch(&mut self) {
        self.ir_revision = self.ir_revision.wrapping_add(1);
        self.ir_cache.clear();
    }

    pub(crate) fn hrtf_touch(&mut self) {
        self.hrtf_revision = self.hrtf_revision.wrapping_add(1);
        self.hrtf_cache.clear();
    }

    pub(crate) fn sync_rate(&mut self, rate: u32) {
        let rate = if rate == 0 { 48_000.0 } else { rate as f32 };
        if (rate - self.rate).abs() > 0.5 {
            self.rate = rate;
            self.touch();
        }
    }

    /// Replaces the editable draft from a daemon answer. `preserve_draft`
    /// keeps unsaved slider edits on refresh while still updating saved
    /// list/status; the first load always replaces the draft.
    pub(crate) fn apply_config(
        &mut self,
        config: SpatialConfig,
        status: SpatialStatus,
        preserve_draft: bool,
    ) {
        let keep_draft = preserve_draft && (self.dirty || self.gesture.is_some());
        let had_ir = self.status.ir_info.clone();
        let had_hrtf = self.status.hrtf_info.clone();
        if !keep_draft {
            self.enabled = config.enabled;
            self.draft = config.preset.clone();
            self.preset_name = self.draft.name.clone();
            self.ir_path_input = config
                .preset
                .convolution
                .as_ref()
                .map(|convolution| convolution.ir_path.clone())
                .unwrap_or_default();
            self.hrtf_path_input = config
                .preset
                .hrtf
                .as_ref()
                .map(|hrtf| hrtf.sofa_path.clone())
                .unwrap_or_default();
            self.channel = SpatialChannel::for_mode(self.draft.channel_mode, self.channel)
                .unwrap_or(SpatialChannel::Left);
            self.clamp_selection();
            self.dirty = false;
            self.preview_pending = false;
            self.gesture = None;
            self.curve_press = None;
            self.undo.clear();
            self.redo.clear();
            self.slot_a = None;
            self.slot_b = None;
            self.on_b = false;
            self.ui_error = None;
            self.notice = None;
        }
        self.status = status;
        self.ir_loading = false;
        self.ir_error = None;
        self.hrtf_loading = false;
        self.hrtf_error = None;
        self.preset_busy = false;
        self.config = Some(config);
        self.refresh_saved_names();
        self.loaded = true;
        self.loading = false;
        if had_ir != self.status.ir_info {
            self.ir_touch();
        }
        if had_hrtf != self.status.hrtf_info {
            self.hrtf_touch();
        }
        self.touch();
    }

    /// Rebuilds the cached picker names after the saved list changes.
    pub(crate) fn refresh_saved_names(&mut self) {
        self.saved_names.clear();
        if let Some(config) = &self.config {
            self.saved_names
                .extend(config.saved.iter().map(|preset| preset.name.clone()));
        }
    }

    pub(crate) fn saved_names(&self) -> &[String] {
        &self.saved_names
    }

    /// Replaces only the saved list/version after a preset save or delete.
    /// The active draft, status and undo history stay untouched.
    pub(crate) fn merge_saved(&mut self, saved: Vec<SpatialPreset>, version: u32) {
        match self.config.as_mut() {
            Some(config) => {
                config.saved = saved;
                config.version = version;
            }
            None => {
                self.config = Some(SpatialConfig {
                    saved,
                    version,
                    ..SpatialConfig::default()
                });
            }
        }
        self.refresh_saved_names();
        self.touch();
    }

    pub(crate) fn preset_is_saved(&self) -> bool {
        let name = self.draft.name.trim();
        !name.is_empty()
            && self
                .config
                .as_ref()
                .is_some_and(|config| config.saved.iter().any(|preset| preset.name == name))
    }

    /// True when the active draft differs from the saved preset of the same
    /// name, so the page can point at the Save button instead of implying the
    /// edits already survived a restart.
    pub(crate) fn saved_modified(&self) -> bool {
        let name = self.draft.name.trim();
        self.config.as_ref().is_some_and(|config| {
            config
                .saved
                .iter()
                .any(|preset| preset.name == name && *preset != self.draft)
        })
    }

    pub(crate) fn convolution(&self) -> Option<&ConvolutionConfig> {
        self.draft.convolution.as_ref()
    }

    pub(crate) fn channel_bands(&self) -> &[SpatialEqBand] {
        match (self.draft.channel_mode, self.channel) {
            (ChannelMode::Stereo, SpatialChannel::Left) => &self.draft.left_eq,
            (ChannelMode::Stereo, SpatialChannel::Right) => &self.draft.right_eq,
            (ChannelMode::MidSide, SpatialChannel::Mid) => &self.draft.mid_eq,
            (ChannelMode::MidSide, SpatialChannel::Side) => &self.draft.side_eq,
            _ => &[],
        }
    }

    pub(crate) fn channel_bands_mut(&mut self) -> Option<&mut Vec<SpatialEqBand>> {
        match (self.draft.channel_mode, self.channel) {
            (ChannelMode::Stereo, SpatialChannel::Left) => Some(&mut self.draft.left_eq),
            (ChannelMode::Stereo, SpatialChannel::Right) => Some(&mut self.draft.right_eq),
            (ChannelMode::MidSide, SpatialChannel::Mid) => Some(&mut self.draft.mid_eq),
            (ChannelMode::MidSide, SpatialChannel::Side) => Some(&mut self.draft.side_eq),
            _ => None,
        }
    }

    pub(crate) fn clamp_selection(&mut self) {
        let count = self.channel_bands().len();
        self.selected_band = match self.selected_band {
            Some(index) if index < count => Some(index),
            _ if count > 0 => Some(0),
            _ => None,
        };
    }

    pub(crate) fn select_channel(&mut self, channel: SpatialChannel) {
        let Some(channel) = SpatialChannel::for_mode(self.draft.channel_mode, channel) else {
            return;
        };
        if self.channel != channel {
            self.channel = channel;
            self.selected_band = None;
            self.curve_press = None;
            self.clamp_selection();
            self.touch();
        }
    }

    /// Keeps the selected channel valid after the channel mode changed.
    pub(crate) fn sync_channel_mode(&mut self) {
        self.channel = SpatialChannel::for_mode(self.draft.channel_mode, self.channel)
            .unwrap_or(SpatialChannel::Left);
        self.selected_band = None;
        self.clamp_selection();
    }

    pub(crate) fn push_undo(&mut self, snapshot: SpatialPreset) {
        self.push_undo_history(snapshot);
        self.redo.clear();
    }

    pub(crate) fn push_undo_history(&mut self, snapshot: SpatialPreset) {
        if self.undo.len() >= MAX_HISTORY {
            self.undo.remove(0);
        }
        self.undo.push(snapshot);
    }

    pub(crate) fn push_redo(&mut self, snapshot: SpatialPreset) {
        if self.redo.len() >= MAX_HISTORY {
            self.redo.remove(0);
        }
        self.redo.push(snapshot);
    }

    /// Keeps text inputs and the selected channel in step after the draft was
    /// replaced wholesale (A/B swap, preset/state load or reset).
    pub(crate) fn sync_replaced_draft(&mut self) {
        self.preset_name = self.draft.name.clone();
        self.ir_path_input = self
            .draft
            .convolution
            .as_ref()
            .map(|convolution| convolution.ir_path.clone())
            .unwrap_or_default();
        self.hrtf_path_input = self
            .draft
            .hrtf
            .as_ref()
            .map(|hrtf| hrtf.sofa_path.clone())
            .unwrap_or_default();
        self.sync_channel_mode();
    }

    /// Swaps the draft with the other A/B slot. Returns false when the target
    /// slot has not been filled (switching to A also requires slot A to exist,
    /// which is guaranteed after switching away from A).
    pub(crate) fn swap_ab(&mut self) -> bool {
        if !self.on_b {
            let Some(target) = self.slot_b.clone() else {
                return false;
            };
            let snapshot = self.draft.clone();
            self.slot_a = Some(snapshot.clone());
            self.draft = target;
            self.on_b = true;
            self.push_undo(snapshot);
        } else {
            let Some(target) = self.slot_a.clone() else {
                return false;
            };
            self.slot_b = Some(self.draft.clone());
            let snapshot = self.draft.clone();
            self.draft = target;
            self.on_b = false;
            self.push_undo(snapshot);
        }
        self.sync_replaced_draft();
        self.settle();
        true
    }

    pub(crate) fn settle(&mut self) {
        self.dirty = false;
        self.preview_pending = false;
        self.gesture = None;
        self.curve_press = None;
        self.touch();
    }

    pub(crate) fn set_view(&mut self, view: (f32, f32)) {
        let view = normalize_view(view);
        if (view.0 - self.freq_view.0).abs() > 0.01 || (view.1 - self.freq_view.1).abs() > 0.01 {
            self.freq_view = view;
            self.touch();
        }
    }

    pub(crate) fn reset_view(&mut self) {
        self.set_view((MIN_FREQ, MAX_FREQ));
    }

    pub(crate) fn insert_band(&mut self, index: usize, band: SpatialEqBand) -> Option<usize> {
        let bands = self.channel_bands_mut()?;
        let index = index.min(bands.len());
        bands.insert(index, band);
        self.selected_band = Some(index);
        Some(index)
    }

    pub(crate) fn remove_band(&mut self, index: usize) -> bool {
        let Some(bands) = self.channel_bands_mut() else {
            return false;
        };
        if index >= bands.len() {
            return false;
        }
        bands.remove(index);
        let count = bands.len();
        self.selected_band = if count == 0 {
            None
        } else {
            Some(index.min(count - 1))
        };
        true
    }

    /// Moves the selected band across neighbours whose frequency it crossed.
    pub(crate) fn settle_selected(&mut self, previous: f32) {
        let Some(from) = self.selected_band else {
            return;
        };
        let Some(bands) = self.channel_bands_mut() else {
            return;
        };
        if from >= bands.len() {
            return;
        }
        let freq = bands[from].freq;
        let mut to = from;
        while to > 0 && bands[to - 1].freq > freq && bands[to - 1].freq <= previous {
            bands.swap(to - 1, to);
            to -= 1;
        }
        while to + 1 < bands.len() && bands[to + 1].freq < freq && bands[to + 1].freq >= previous {
            bands.swap(to, to + 1);
            to += 1;
        }
        self.selected_band = Some(to);
        if to != from {
            self.touch();
        }
    }

    /// Replaces the nearest band in the active channel; used when the channel
    /// already has `MAX_SPATIAL_BANDS` bands and the curve is pressed.
    pub(crate) fn nearest_band_index(&self, freq: f32) -> Option<usize> {
        self.channel_bands()
            .iter()
            .enumerate()
            .min_by(|(_, left), (_, right)| {
                (left.freq.log2() - freq.log2())
                    .abs()
                    .total_cmp(&(right.freq.log2() - freq.log2()).abs())
            })
            .map(|(index, _)| index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use v1vid_core::spatial::{
        ChannelMode, ConvolutionConfig, IrInfo, IrResponsePoint, SpatialConfig, SpatialEqBand,
        SpatialEqBand as Band, SpatialPreset, SpatialState, SpatialStatus,
    };

    fn state(ir_response: Vec<IrResponsePoint>) -> SpatialState {
        let config = SpatialConfig {
            enabled: true,
            preset: SpatialPreset {
                name: "live".into(),
                width: 1.25,
                channel_mode: ChannelMode::Stereo,
                convolution: Some(ConvolutionConfig {
                    enabled: true,
                    ir_path: "/tmp/room.wav".into(),
                    ..ConvolutionConfig::default()
                }),
                ..SpatialPreset::default()
            },
            saved: Vec::new(),
            version: 1,
        };
        SpatialState {
            config,
            status: SpatialStatus {
                ir_loaded: true,
                ir_path: Some("/tmp/room.wav".into()),
                ir_error: None,
                ir_info: Some(IrInfo {
                    path: "/tmp/room.wav".into(),
                    sample_rate: 48_000,
                    stream_rate: 48_000,
                    channels: 2,
                    frames: 4_800,
                    duration_ms: 100.0,
                    normalized_peak_gain_db: 0.0,
                    response: ir_response,
                    note: None,
                }),
                hrtf_loaded: false,
                hrtf_error: None,
                hrtf_info: None,
                latency_frames: 256,
                latency_ms: 5.33,
                sample_rate: 48_000,
            },
        }
    }

    #[test]
    fn applying_state_populates_draft_path_status_and_revisions() {
        let mut editor = SpatialEditor::default();
        let first_revision = editor.ir_revision;
        editor.apply_config(
            state(vec![IrResponsePoint {
                freq_hz: 1_000.0,
                gain_db: 0.0,
            }])
            .config,
            state(vec![IrResponsePoint {
                freq_hz: 1_000.0,
                gain_db: 0.0,
            }])
            .status,
            false,
        );
        assert!(editor.loaded);
        assert!(editor.enabled);
        assert_eq!(editor.draft.width, 1.25);
        assert_eq!(editor.ir_path_input, "/tmp/room.wav");
        assert!(editor.status.ir_loaded);
        assert_ne!(editor.ir_revision, first_revision);
        assert_eq!(editor.channel, SpatialChannel::Left);

        let changed = editor.status.ir_info.clone();
        editor.apply_config(
            state(vec![IrResponsePoint {
                freq_hz: 1_000.0,
                gain_db: -6.0,
            }])
            .config,
            SpatialStatus {
                ir_info: Some(IrInfo {
                    response: vec![IrResponsePoint {
                        freq_hz: 1_000.0,
                        gain_db: -6.0,
                    }],
                    ..changed.unwrap()
                }),
                ..editor.status.clone()
            },
            false,
        );
        assert_ne!(
            editor
                .status
                .ir_info
                .as_ref()
                .unwrap()
                .response
                .first()
                .unwrap()
                .gain_db,
            0.0
        );
    }

    #[test]
    fn browsing_simple_and_advanced_keeps_parameters_and_unsaved_draft() {
        let mut editor = SpatialEditor::default();
        let loaded = state(Vec::new());
        editor.apply_config(loaded.config.clone(), loaded.status.clone(), false);
        editor.advanced = true;
        editor
            .draft
            .left_eq
            .push(SpatialEqBand::peaking(1_000.0, 3.0, 1.4));
        editor.draft.balance = -0.4;
        editor.dirty = true;
        editor.gesture = Some(editor.draft.clone());
        editor.draft.width = 0.5;

        // A daemon refresh during a drag must not overwrite the draft, but the
        // status and saved snapshot are updated.
        editor.apply_config(
            loaded.config.clone(),
            SpatialStatus {
                latency_frames: 512,
                latency_ms: 10.6,
                ..loaded.status.clone()
            },
            true,
        );
        assert!(editor.advanced);
        assert_eq!(editor.draft.width, 0.5);
        assert_eq!(editor.draft.balance, -0.4);
        assert_eq!(editor.draft.left_eq.len(), 1);
        assert_eq!(editor.status.latency_frames, 512);
    }

    #[test]
    fn channel_selection_bands_and_undo_history_work_without_a_window() {
        let mut editor = SpatialEditor::default();
        editor.draft.channel_mode = ChannelMode::Stereo;
        editor.channel = SpatialChannel::Right;
        editor
            .draft
            .right_eq
            .push(Band::peaking(2_000.0, -2.0, 1.2));
        editor.draft.right_eq.push(Band::peaking(500.0, 1.0, 1.0));
        editor.clamp_selection();
        assert_eq!(editor.selected_band, Some(0));
        let before = editor.revision;
        editor.select_channel(SpatialChannel::Mid);
        assert_eq!(editor.channel, SpatialChannel::Left);
        assert!(editor.revision > before);

        editor.draft.channel_mode = ChannelMode::MidSide;
        editor.sync_channel_mode();
        assert_eq!(editor.channel, SpatialChannel::Mid);
        assert!(
            editor
                .insert_band(0, Band::peaking(1_000.0, 0.0, 1.0))
                .is_some()
        );
        assert_eq!(editor.draft.mid_eq.len(), 1);
        assert_eq!(editor.channel_bands().len(), 1);

        let mut editor = SpatialEditor {
            draft: SpatialPreset {
                channel_mode: ChannelMode::Stereo,
                left_eq: vec![
                    Band::peaking(100.0, 0.0, 1.0),
                    Band::peaking(400.0, 0.0, 1.0),
                ],
                ..SpatialPreset::default()
            },
            selected_band: Some(0),
            ..SpatialEditor::default()
        };
        editor.draft.left_eq[0].freq = 1_000.0;
        editor.settle_selected(100.0);
        assert_eq!(editor.selected_band, Some(1));
        assert!((editor.draft.left_eq[1].freq - 1_000.0).abs() < 0.01);

        for index in 0..(MAX_HISTORY + 5) {
            let preset = SpatialPreset {
                name: format!("p{index}"),
                ..SpatialPreset::default()
            };
            editor.push_undo(preset);
        }
        assert_eq!(editor.undo.len(), MAX_HISTORY);
        editor.redo.push(SpatialPreset::default());
        editor.push_undo(SpatialPreset::default());
        assert!(editor.redo.is_empty());
    }

    #[test]
    fn saved_names_merge_and_modified_state_track_the_catalog() {
        let room = SpatialPreset {
            name: "Room".into(),
            width: 1.25,
            ..SpatialPreset::default()
        };
        let wide = SpatialPreset {
            name: "Wide".into(),
            width: 1.5,
            ..SpatialPreset::default()
        };
        let config = SpatialConfig {
            enabled: true,
            preset: room.clone(),
            saved: vec![room.clone(), wide.clone()],
            version: 1,
        };
        let mut editor = SpatialEditor::default();
        editor.apply_config(config, SpatialStatus::default(), false);
        assert_eq!(editor.saved_names(), ["Room", "Wide"]);
        assert_eq!(editor.preset_name, "Room");
        assert!(editor.preset_is_saved());
        assert!(!editor.saved_modified());

        editor.draft.width = 0.5;
        assert!(editor.saved_modified());
        editor.merge_saved(vec![wide.clone()], 1);
        assert_eq!(editor.saved_names(), ["Wide"]);
        assert_eq!(editor.draft.width, 0.5);
        assert!(!editor.preset_is_saved());
        assert_eq!(editor.config.as_ref().unwrap().saved, vec![wide]);
    }

    #[test]
    fn applying_state_populates_and_clears_hrtf_input_state() {
        let mut editor = SpatialEditor::default();
        let mut loaded = state(Vec::new());
        loaded.config.preset.hrtf = Some(v1vid_core::spatial::HrtfConfig {
            profile: v1vid_core::spatial::HrtfProfile::Custom,
            sofa_path: "/tmp/head.sofa".into(),
            ..Default::default()
        });
        editor.hrtf_loading = true;
        editor.hrtf_error = Some("old error".into());
        editor.apply_config(loaded.config, loaded.status, false);
        assert_eq!(editor.hrtf_path_input, "/tmp/head.sofa");
        assert!(!editor.hrtf_loading);
        assert!(editor.hrtf_error.is_none());
    }

    #[test]
    fn ab_swaps_keep_both_spatial_drafts_and_sync_replaced_fields() {
        let mut a = SpatialPreset {
            name: "A".into(),
            width: 1.25,
            convolution: Some(ConvolutionConfig {
                enabled: true,
                ir_path: "/tmp/a.wav".into(),
                ..ConvolutionConfig::default()
            }),
            ..SpatialPreset::default()
        };
        a.hrtf = Some(v1vid_core::spatial::HrtfConfig {
            profile: v1vid_core::spatial::HrtfProfile::Custom,
            sofa_path: "/tmp/a.sofa".into(),
            ..Default::default()
        });
        let mut b = SpatialPreset {
            name: "B".into(),
            width: 0.75,
            channel_mode: ChannelMode::Matrix,
            convolution: Some(ConvolutionConfig {
                enabled: true,
                ir_path: "/tmp/b.wav".into(),
                ..ConvolutionConfig::default()
            }),
            ..SpatialPreset::default()
        };
        b.hrtf = Some(v1vid_core::spatial::HrtfConfig {
            profile: v1vid_core::spatial::HrtfProfile::Custom,
            sofa_path: "/tmp/b.sofa".into(),
            ..Default::default()
        });

        let mut editor = SpatialEditor {
            draft: a.clone(),
            slot_b: Some(b.clone()),
            ..SpatialEditor::default()
        };
        assert!(editor.swap_ab());
        assert!(editor.on_b);
        assert_eq!(editor.draft, b);
        assert_eq!(editor.slot_a, Some(a.clone()));
        assert_eq!(editor.preset_name, "B");
        assert_eq!(editor.ir_path_input, "/tmp/b.wav");
        assert_eq!(editor.hrtf_path_input, "/tmp/b.sofa");
        assert_eq!(editor.channel, SpatialChannel::Left);
        assert!(!editor.undo.is_empty());

        assert!(editor.swap_ab());
        assert!(!editor.on_b);
        assert_eq!(editor.draft, a);
        assert_eq!(editor.slot_b, Some(b));
        assert_eq!(editor.preset_name, "A");
        assert_eq!(editor.ir_path_input, "/tmp/a.wav");
        assert_eq!(editor.hrtf_path_input, "/tmp/a.sofa");

        // A fresh daemon state clears the session-only A/B snapshots.
        editor.on_b = true;
        editor.slot_a = Some(SpatialPreset::default());
        editor.apply_config(state(Vec::new()).config, SpatialStatus::default(), false);
        assert!(!editor.on_b);
        assert!(editor.slot_a.is_none());
        assert!(editor.slot_b.is_none());
    }

    #[test]
    fn matrix_preset_recognition_is_exact() {
        let mut preset = SpatialPreset::default();
        assert_eq!(
            MatrixPreset::from_current(&preset),
            Some(MatrixPreset::Identity)
        );
        preset.matrix = v1vid_core::spatial::MatrixConfig {
            ll: 0.0,
            lr: 1.0,
            rl: 1.0,
            rr: 0.0,
        };
        assert_eq!(
            MatrixPreset::from_current(&preset),
            Some(MatrixPreset::Swap)
        );
        preset.matrix = v1vid_core::spatial::MatrixConfig {
            ll: 0.5,
            lr: 0.5,
            rl: 0.5,
            rr: 0.5,
        };
        assert_eq!(
            MatrixPreset::from_current(&preset),
            Some(MatrixPreset::Mono)
        );
        preset.matrix.ll = 0.2;
        assert_eq!(MatrixPreset::from_current(&preset), None);
    }
}
