//! Spatial page actions: load, enable, preview/commit, undo/redo, per-channel
//! EQ edits, crossfeed/matrix controls and asynchronous FIR import.

use iced::Task;
use v1vid_core::api;
use v1vid_core::eq::{FilterKind, MAX_BANDS};
use v1vid_core::spatial::{
    ChannelMode, CrossfeedConfig, CrossfeedPreset, MatrixConfig, SpatialEqBand, SpatialPreset,
    SpatialState,
};

use crate::app::eq::{freq_from_log, q_from_log};
use crate::app::spatial::{MatrixPreset, SPATIAL_IR_PATH_INPUT, SpatialChannel, SpatialCurvePress};
use crate::app::{App, EqSection, Message, SpatialMessage, View};
use crate::background;

const GAIN_NOTCH: f32 = 0.5;
const Q_NOTCH: f32 = 1.1;
const KEY_OCTAVES: f32 = 1.0 / 12.0;
const Q_MIN: f32 = 0.1;
const Q_MAX: f32 = 10.0;

impl App {
    pub(crate) fn open_spatial(&mut self) -> Task<Message> {
        if self.spatial_editor.loading {
            return Task::none();
        }
        self.spatial_editor.loading = true;
        background::task(
            || api::player_spatial_get().map_err(|error| error.to_string()),
            |result| Message::Spatial(SpatialMessage::Loaded(result)),
        )
    }

    pub(crate) fn apply_spatial_loaded(&mut self, result: Result<SpatialState, String>) {
        match result {
            Ok(state) => {
                self.player.spatial_enabled = state.config.enabled;
                let preserve = self.spatial_editor.loaded;
                self.spatial_editor
                    .apply_config(state.config, state.status, preserve);
                self.player.spatial_latency_frames = self.spatial_editor.status.latency_frames;
                self.player.spatial_latency_ms = self.spatial_editor.status.latency_ms;
            }
            Err(error) => {
                self.spatial_editor.loading = false;
                // Do not make the 500 ms tick retry twice a second; the refresh
                // button explicitly starts a new request.
                self.spatial_editor.loaded = true;
                self.spatial_editor.ui_error = Some(format!("空间处理: {error}"));
            }
        }
    }

    pub(crate) fn spatial_ready(&self) -> bool {
        self.spatial_editor.loaded && !self.spatial_editor.loading
    }

    pub(crate) fn set_spatial_enabled(&mut self, enabled: bool) {
        match api::player_spatial(enabled) {
            Ok(()) => {
                self.player.spatial_enabled = enabled;
                self.spatial_editor.enabled = enabled;
                self.spatial_editor.ui_error = None;
            }
            Err(error) => {
                self.spatial_editor.ui_error = Some(format!("空间处理: {error}"));
            }
        }
    }

    pub(crate) fn send_spatial(&mut self, persist: bool) {
        if let Err(error) = self.spatial_editor.draft.validate() {
            self.spatial_editor.ui_error = Some(format!("空间处理: {error}"));
            return;
        }
        let enabled = self.spatial_editor.enabled;
        match api::player_spatial_set(&self.spatial_editor.draft, enabled, persist) {
            Ok(()) => {
                self.spatial_editor.ui_error = None;
                self.player.spatial_enabled = enabled;
                if persist && let Some(config) = self.spatial_editor.config.as_mut() {
                    config.enabled = enabled;
                    config.preset = self.spatial_editor.draft.clone();
                }
            }
            Err(error) => {
                self.spatial_editor.ui_error = Some(format!("空间处理: {error}"));
            }
        }
    }

    pub(crate) fn preview_spatial(&mut self) {
        if !self.spatial_editor.preview_pending {
            return;
        }
        self.spatial_editor.preview_pending = false;
        self.send_spatial(false);
    }

    pub(crate) fn commit_spatial(&mut self) {
        if self.spatial_editor.gesture.is_none() && !self.spatial_editor.dirty {
            return;
        }
        if let Some(snapshot) = self.spatial_editor.gesture.take()
            && snapshot != self.spatial_editor.draft
        {
            self.spatial_editor.push_undo(snapshot);
        }
        self.spatial_editor.dirty = false;
        self.spatial_editor.preview_pending = false;
        self.spatial_editor.curve_press = None;
        self.send_spatial(true);
    }

    pub(crate) fn commit_spatial_if_pending(&mut self) {
        if self.spatial_editor.gesture.is_some()
            || self.spatial_editor.dirty
            || self.spatial_editor.preview_pending
        {
            self.commit_spatial();
        }
    }

    /// A slider step: records the pre-gesture draft and schedules the 60 ms
    /// runtime preview. Values are clamped by the closures in the message
    /// handlers below.
    fn edit_spatial_slider(&mut self, edit: impl FnOnce(&mut SpatialPreset)) {
        if !self.spatial_ready() {
            return;
        }
        if self.spatial_editor.gesture.is_none() {
            self.spatial_editor.gesture = Some(self.spatial_editor.draft.clone());
        }
        edit(&mut self.spatial_editor.draft);
        self.spatial_editor.dirty = true;
        self.spatial_editor.preview_pending = true;
        self.spatial_editor.touch();
    }

    /// A discrete edit: records undo, settles the gesture and writes through
    /// immediately. No-ops when the edit does not change the draft.
    fn change_spatial(&mut self, edit: impl FnOnce(&mut SpatialPreset)) {
        if !self.spatial_ready() {
            return;
        }
        let snapshot = self.spatial_editor.draft.clone();
        edit(&mut self.spatial_editor.draft);
        if snapshot == self.spatial_editor.draft {
            return;
        }
        self.spatial_editor.push_undo(snapshot);
        self.spatial_editor.settle();
        self.send_spatial(true);
    }

    pub(crate) fn reset_spatial(&mut self) {
        if !self.spatial_ready() {
            return;
        }
        let snapshot = self.spatial_editor.draft.clone();
        self.spatial_editor.draft = SpatialPreset::default();
        self.spatial_editor.enabled = false;
        self.spatial_editor.ir_path_input.clear();
        self.spatial_editor.channel = SpatialChannel::Left;
        self.spatial_editor.selected_band = None;
        self.spatial_editor.status = Default::default();
        self.spatial_editor.ir_error = None;
        self.spatial_editor.ir_touch();
        self.spatial_editor.push_undo(snapshot);
        self.spatial_editor.settle();
        self.send_spatial(true);
    }

    pub(crate) fn spatial_undo(&mut self) {
        let Some(previous) = self.spatial_editor.undo.pop() else {
            return;
        };
        let current = std::mem::replace(&mut self.spatial_editor.draft, previous);
        self.spatial_editor.push_redo(current);
        self.spatial_editor.sync_channel_mode();
        self.spatial_editor.ir_path_input = self
            .spatial_editor
            .draft
            .convolution
            .as_ref()
            .map(|convolution| convolution.ir_path.clone())
            .unwrap_or_default();
        self.spatial_editor.settle();
        self.send_spatial(true);
    }

    pub(crate) fn spatial_redo(&mut self) {
        let Some(next) = self.spatial_editor.redo.pop() else {
            return;
        };
        let current = std::mem::replace(&mut self.spatial_editor.draft, next);
        self.spatial_editor.push_undo_history(current);
        self.spatial_editor.sync_channel_mode();
        self.spatial_editor.ir_path_input = self
            .spatial_editor
            .draft
            .convolution
            .as_ref()
            .map(|convolution| convolution.ir_path.clone())
            .unwrap_or_default();
        self.spatial_editor.settle();
        self.send_spatial(true);
    }

    pub(crate) fn spatial_import_ir(&mut self) -> Task<Message> {
        if !self.spatial_ready() || self.spatial_editor.ir_loading {
            return Task::none();
        }
        let path = self.spatial_editor.ir_path_input.trim().to_string();
        if path.is_empty() {
            self.spatial_editor.ir_error = Some("请输入 IR 文件路径".into());
            return Task::none();
        }
        self.commit_spatial_if_pending();
        self.spatial_editor.ir_loading = true;
        self.spatial_editor.ir_error = None;
        self.spatial_editor.notice = None;
        let request = path;
        background::task(
            move || api::player_spatial_ir_load(&request, true).map_err(|error| error.to_string()),
            |result| Message::Spatial(SpatialMessage::IrLoaded(result)),
        )
    }

    pub(crate) fn apply_spatial_ir_loaded(&mut self, result: Result<SpatialState, String>) {
        self.spatial_editor.ir_loading = false;
        match result {
            Ok(state) => {
                self.player.spatial_enabled = state.config.enabled;
                self.spatial_editor
                    .apply_config(state.config, state.status, false);
                self.player.spatial_latency_frames = self.spatial_editor.status.latency_frames;
                self.player.spatial_latency_ms = self.spatial_editor.status.latency_ms;
                self.spatial_editor.notice = Some("已加载 IR".into());
            }
            Err(error) => {
                // A failed import must not discard the last working IR: only
                // show the error until the next successful import.
                self.spatial_editor.ir_error = Some(error);
            }
        }
    }

    pub(crate) fn clear_spatial_ir(&mut self) -> Task<Message> {
        if !self.spatial_ready() {
            return Task::none();
        }
        let snapshot = self.spatial_editor.draft.clone();
        if let Some(convolution) = self.spatial_editor.draft.convolution.as_mut() {
            convolution.enabled = false;
            convolution.ir_path.clear();
        }
        if snapshot != self.spatial_editor.draft {
            self.spatial_editor.push_undo(snapshot);
            self.spatial_editor.settle();
            self.send_spatial(true);
        }
        self.spatial_editor.ir_path_input.clear();
        self.spatial_editor.ir_error = None;
        self.spatial_editor.ir_touch();
        self.open_spatial()
    }

    pub(crate) fn spatial_set_ir_path(&mut self, path: String) {
        self.spatial_editor.ir_path_input = path;
        self.spatial_editor.ir_error = None;
    }

    pub(crate) fn spatial_edit_band(&mut self, edit: impl FnOnce(&mut SpatialEqBand)) {
        if !self.spatial_ready() {
            return;
        }
        let Some(index) = self.spatial_editor.selected_band else {
            return;
        };
        if self.spatial_editor.channel_bands().get(index).is_none() {
            return;
        }
        if self.spatial_editor.gesture.is_none() {
            self.spatial_editor.gesture = Some(self.spatial_editor.draft.clone());
        }
        if let Some(bands) = self.spatial_editor.channel_bands_mut()
            && let Some(band) = bands.get_mut(index)
        {
            edit(band);
        }
        self.spatial_editor.dirty = true;
        self.spatial_editor.preview_pending = true;
        self.spatial_editor.touch();
    }

    pub(crate) fn spatial_curve_press(&mut self, hit: Option<usize>, freq: f32, gain: f32) {
        if !self.spatial_ready() || self.spatial_editor.draft.channel_mode == ChannelMode::Matrix {
            return;
        }
        self.spatial_editor.gesture = Some(self.spatial_editor.draft.clone());
        let channel = self.spatial_editor.channel;
        self.spatial_editor.curve_press = Some(SpatialCurvePress {
            selected: self.spatial_editor.selected_band,
            channel,
        });
        if let Some(index) = hit {
            self.select_spatial_band(index);
            self.spatial_move_selected_band(freq, gain);
            return;
        }
        let count = self.spatial_editor.channel_bands().len();
        if count >= MAX_BANDS {
            self.spatial_replace_nearest_band(freq, gain);
        } else {
            self.spatial_insert_band(freq, gain);
        }
        self.spatial_editor.preview_pending = true;
        self.spatial_editor.touch();
    }

    pub(crate) fn spatial_cancel_curve_press(&mut self) {
        let Some(press) = self.spatial_editor.curve_press.take() else {
            return;
        };
        let Some(origin) = self.spatial_editor.gesture.take() else {
            return;
        };
        self.spatial_editor.draft = origin;
        self.spatial_editor.channel = press.channel;
        self.spatial_editor.selected_band = press.selected;
        self.spatial_editor.clamp_selection();
        self.spatial_editor.dirty = false;
        self.spatial_editor.preview_pending = false;
        self.spatial_editor.touch();
        self.send_spatial(true);
    }

    pub(crate) fn spatial_move_selected_band(&mut self, freq: f32, gain: f32) {
        if !self.spatial_ready() {
            return;
        }
        let Some(press) = self.spatial_editor.curve_press else {
            return;
        };
        if press.channel != self.spatial_editor.channel {
            return;
        }
        let Some(previous) = self
            .spatial_editor
            .selected_band
            .and_then(|index| self.spatial_editor.channel_bands().get(index))
            .map(|band| band.freq)
        else {
            return;
        };
        self.spatial_edit_band(|band| {
            band.freq = freq.clamp(crate::app::eq::MIN_FREQ, crate::app::eq::MAX_FREQ);
            band.gain_db = gain.clamp(-24.0, 24.0);
        });
        self.spatial_editor.settle_selected(previous);
    }

    fn spatial_new_band(&self, freq: f32, gain: f32) -> SpatialEqBand {
        match self
            .spatial_editor
            .selected_band
            .and_then(|index| self.spatial_editor.channel_bands().get(index))
        {
            Some(template) => SpatialEqBand {
                kind: template.kind,
                freq,
                gain_db: gain,
                q: template.q,
                enabled: true,
            },
            None => SpatialEqBand::peaking(freq, gain, 1.4),
        }
    }

    pub(crate) fn spatial_insert_band(&mut self, freq: f32, gain: f32) {
        let band = self.spatial_new_band(freq, gain);
        let appended = self.spatial_editor.channel_bands().len();
        if self.spatial_editor.insert_band(appended, band).is_none() {
            return;
        }
        self.spatial_editor.settle_selected(f32::INFINITY);
    }

    fn spatial_replace_nearest_band(&mut self, freq: f32, gain: f32) {
        let Some(index) = self.spatial_editor.nearest_band_index(freq) else {
            return;
        };
        let Some(previous) = self
            .spatial_editor
            .channel_bands()
            .get(index)
            .map(|band| band.freq)
        else {
            return;
        };
        let band = SpatialEqBand {
            kind: self
                .spatial_editor
                .channel_bands()
                .get(index)
                .map(|template| template.kind)
                .unwrap_or(FilterKind::Peaking),
            freq,
            gain_db: gain,
            q: self
                .spatial_editor
                .channel_bands()
                .get(index)
                .map(|template| template.q)
                .unwrap_or(1.4),
            enabled: true,
        };
        if let Some(bands) = self.spatial_editor.channel_bands_mut()
            && let Some(slot) = bands.get_mut(index)
        {
            *slot = band;
        }
        self.spatial_editor.selected_band = Some(index);
        self.spatial_editor.settle_selected(previous);
        self.spatial_editor.notice = Some(format!("已替换第 {} 段", index + 1));
    }

    pub(crate) fn spatial_add_band(&mut self) {
        if !self.spatial_ready() || self.spatial_editor.channel_bands().len() >= MAX_BANDS {
            return;
        }
        let snapshot = self.spatial_editor.draft.clone();
        self.spatial_insert_band(1_000.0, 0.0);
        self.spatial_editor.push_undo(snapshot);
        self.spatial_editor.settle();
        self.send_spatial(true);
    }

    pub(crate) fn spatial_remove_band(&mut self) {
        if !self.spatial_ready() {
            return;
        }
        let count = self.spatial_editor.channel_bands().len();
        if count == 0 {
            return;
        }
        let Some(index) = self.spatial_editor.selected_band else {
            return;
        };
        let snapshot = self.spatial_editor.draft.clone();
        if !self.spatial_editor.remove_band(index) {
            return;
        }
        self.spatial_editor.push_undo(snapshot);
        self.spatial_editor.settle();
        self.send_spatial(true);
    }

    pub(crate) fn spatial_step_band(
        &mut self,
        index: usize,
        change: impl FnOnce(&mut SpatialEqBand),
    ) {
        if !self.spatial_ready() || index >= self.spatial_editor.channel_bands().len() {
            return;
        }
        self.spatial_editor.selected_band = Some(index);
        let snapshot = self.spatial_editor.draft.clone();
        let previous = self.spatial_editor.channel_bands()[index].freq;
        if let Some(bands) = self.spatial_editor.channel_bands_mut()
            && let Some(band) = bands.get_mut(index)
        {
            change(band);
        }
        if self.spatial_editor.draft == snapshot {
            return;
        }
        self.spatial_editor.push_undo(snapshot);
        self.spatial_editor.settle_selected(previous);
        self.spatial_editor.settle();
        self.send_spatial(true);
    }

    pub(crate) fn spatial_nudge_key(&mut self, key: iced::keyboard::key::Named) {
        if self.spatial_editor.text_focused || !self.spatial_ready() {
            return;
        }
        let Some(previous) = self
            .spatial_editor
            .selected_band
            .and_then(|index| self.spatial_editor.channel_bands().get(index))
            .map(|band| band.freq)
        else {
            return;
        };
        let (octaves, gain_steps) = match key {
            iced::keyboard::key::Named::ArrowLeft => (-KEY_OCTAVES, 0.0),
            iced::keyboard::key::Named::ArrowRight => (KEY_OCTAVES, 0.0),
            iced::keyboard::key::Named::ArrowUp => (0.0, 1.0),
            iced::keyboard::key::Named::ArrowDown => (0.0, -1.0),
            _ => return,
        };
        self.spatial_edit_band(|band| {
            band.freq = (band.freq * 2f32.powf(octaves))
                .clamp(crate::app::eq::MIN_FREQ, crate::app::eq::MAX_FREQ);
            band.gain_db = (band.gain_db + GAIN_NOTCH * gain_steps).clamp(-24.0, 24.0);
        });
        self.spatial_editor.settle_selected(previous);
    }

    pub(crate) fn spatial_end_nudge(&mut self) {
        if self.spatial_editor.curve_press.is_none() {
            self.commit_spatial_if_pending();
        }
    }

    pub(crate) fn select_spatial_band(&mut self, index: usize) {
        if index >= self.spatial_editor.channel_bands().len() {
            return;
        }
        self.spatial_editor.selected_band = Some(index);
        self.spatial_editor.touch();
    }

    pub(crate) fn update_spatial(&mut self, message: SpatialMessage) -> Task<Message> {
        match message {
            SpatialMessage::Loaded(result) => self.apply_spatial_loaded(result),
            SpatialMessage::Enable(enabled) => self.set_spatial_enabled(enabled),
            SpatialMessage::ToggleAdvanced => {
                self.spatial_editor.advanced = !self.spatial_editor.advanced;
                self.spatial_editor.touch();
            }
            SpatialMessage::Refresh => {
                self.commit_spatial_if_pending();
                return self.open_spatial();
            }
            SpatialMessage::Reset => self.reset_spatial(),
            SpatialMessage::Undo => self.spatial_undo(),
            SpatialMessage::Redo => self.spatial_redo(),
            SpatialMessage::Commit => self.commit_spatial(),
            SpatialMessage::PreviewTick => self.preview_spatial(),
            SpatialMessage::ToggleEnhance(enabled) => {
                self.change_spatial(|preset| preset.enhance_enabled = enabled);
            }
            SpatialMessage::Width(value) => {
                self.edit_spatial_slider(|preset| preset.width = value.clamp(0.0, 2.0));
            }
            SpatialMessage::Balance(value) => {
                self.edit_spatial_slider(|preset| preset.balance = value.clamp(-1.0, 1.0));
            }
            SpatialMessage::BassEnabled(enabled) => {
                self.change_spatial(|preset| preset.bass_mono.enabled = enabled);
            }
            SpatialMessage::BassFreq(value) => {
                self.edit_spatial_slider(|preset| {
                    preset.bass_mono.freq_hz = value.clamp(20.0, 500.0);
                });
            }
            SpatialMessage::CrossfeedPreset(preset) => {
                if self.spatial_editor.draft.crossfeed.preset != preset {
                    self.change_spatial(|spatial| {
                        spatial.crossfeed = CrossfeedConfig::with_preset(preset);
                    });
                }
            }
            SpatialMessage::CrossfeedCutoff(value) => {
                self.edit_spatial_slider(|spatial| {
                    spatial.crossfeed.preset = CrossfeedPreset::Custom;
                    spatial.crossfeed.cutoff_hz = value.clamp(100.0, 3_000.0);
                });
            }
            SpatialMessage::CrossfeedDelay(value) => {
                self.edit_spatial_slider(|spatial| {
                    spatial.crossfeed.preset = CrossfeedPreset::Custom;
                    spatial.crossfeed.delay_ms = value.clamp(0.05, 2.0);
                });
            }
            SpatialMessage::CrossfeedGain(value) => {
                self.edit_spatial_slider(|spatial| {
                    spatial.crossfeed.preset = CrossfeedPreset::Custom;
                    spatial.crossfeed.cross_gain = value.clamp(0.0, 0.8);
                });
            }
            SpatialMessage::CrossfeedDirectGain(value) => {
                self.edit_spatial_slider(|spatial| {
                    spatial.crossfeed.preset = CrossfeedPreset::Custom;
                    spatial.crossfeed.direct_gain_comp = value.clamp(0.0, 1.5);
                });
            }
            SpatialMessage::ConvolutionEnabled(enabled) => {
                let current = self
                    .spatial_editor
                    .convolution()
                    .is_some_and(|convolution| convolution.enabled);
                if current != enabled {
                    self.change_spatial(|preset| {
                        preset
                            .convolution
                            .get_or_insert_with(Default::default)
                            .enabled = enabled;
                    });
                }
            }
            SpatialMessage::ConvolutionMix(value) => {
                self.edit_spatial_slider(|preset| {
                    preset.convolution.get_or_insert_with(Default::default).mix =
                        value.clamp(0.0, 1.0);
                });
            }
            SpatialMessage::ConvolutionPreamp(value) => {
                self.edit_spatial_slider(|preset| {
                    preset
                        .convolution
                        .get_or_insert_with(Default::default)
                        .preamp_db = value.clamp(-60.0, 24.0);
                });
            }
            SpatialMessage::ConvolutionPreDelay(value) => {
                self.edit_spatial_slider(|preset| {
                    preset
                        .convolution
                        .get_or_insert_with(Default::default)
                        .pre_delay_ms = value.clamp(0.0, 100.0);
                });
            }
            SpatialMessage::ConvolutionNormalize(enabled) => {
                self.change_spatial(|preset| {
                    preset
                        .convolution
                        .get_or_insert_with(Default::default)
                        .normalize = enabled;
                });
            }
            SpatialMessage::ConvolutionChannelMode(mode) => {
                self.change_spatial(|preset| {
                    preset
                        .convolution
                        .get_or_insert_with(Default::default)
                        .channel_mode = mode;
                });
            }
            SpatialMessage::IrPathChanged(path) => self.spatial_set_ir_path(path),
            SpatialMessage::ImportIr => return self.spatial_import_ir(),
            SpatialMessage::IrLoaded(result) => self.apply_spatial_ir_loaded(result),
            SpatialMessage::ClearIr => return self.clear_spatial_ir(),
            SpatialMessage::ChannelMode(mode) => {
                self.change_spatial(|preset| preset.channel_mode = mode);
                self.spatial_editor.sync_channel_mode();
                self.spatial_editor.touch();
            }
            SpatialMessage::MatrixPreset(matrix) => {
                let values = match matrix {
                    MatrixPreset::Identity => MatrixConfig::default(),
                    MatrixPreset::Swap => MatrixConfig {
                        ll: 0.0,
                        lr: 1.0,
                        rl: 1.0,
                        rr: 0.0,
                    },
                    MatrixPreset::Mono => MatrixConfig {
                        ll: 0.5,
                        lr: 0.5,
                        rl: 0.5,
                        rr: 0.5,
                    },
                };
                self.change_spatial(|preset| {
                    preset.channel_mode = ChannelMode::Matrix;
                    preset.matrix = values;
                });
                self.spatial_editor.sync_channel_mode();
            }
            SpatialMessage::SelectChannel(channel) => {
                self.spatial_editor.select_channel(channel);
            }
            SpatialMessage::SelectBand(index) => self.select_spatial_band(index),
            SpatialMessage::ToggleBand(index) => {
                if !self.spatial_ready() {
                    return Task::none();
                }
                let Some(enabled) = self
                    .spatial_editor
                    .channel_bands()
                    .get(index)
                    .map(|band| band.enabled)
                else {
                    return Task::none();
                };
                let snapshot = self.spatial_editor.draft.clone();
                if let Some(bands) = self.spatial_editor.channel_bands_mut()
                    && let Some(band) = bands.get_mut(index)
                {
                    band.enabled = !enabled;
                }
                self.spatial_editor.selected_band = Some(index);
                self.spatial_editor.push_undo(snapshot);
                self.spatial_editor.settle();
                self.send_spatial(true);
            }
            SpatialMessage::AddBand => self.spatial_add_band(),
            SpatialMessage::RemoveBand => self.spatial_remove_band(),
            SpatialMessage::BandKind(kind) => {
                let Some(index) = self.spatial_editor.selected_band else {
                    return Task::none();
                };
                if self
                    .spatial_editor
                    .channel_bands()
                    .get(index)
                    .is_none_or(|band| band.kind == kind)
                {
                    return Task::none();
                }
                let snapshot = self.spatial_editor.draft.clone();
                if let Some(bands) = self.spatial_editor.channel_bands_mut()
                    && let Some(band) = bands.get_mut(index)
                {
                    band.kind = kind;
                }
                self.spatial_editor.push_undo(snapshot);
                self.spatial_editor.settle();
                self.send_spatial(true);
            }
            SpatialMessage::BandGain(value) => {
                self.spatial_edit_band(|band| band.gain_db = value.clamp(-24.0, 24.0));
            }
            SpatialMessage::BandFreq(log) => {
                let freq = freq_from_log(log);
                let previous = self
                    .spatial_editor
                    .selected_band
                    .and_then(|index| self.spatial_editor.channel_bands().get(index))
                    .map(|band| band.freq);
                self.spatial_edit_band(|band| band.freq = freq);
                if let Some(previous) = previous {
                    self.spatial_editor.settle_selected(previous);
                }
            }
            SpatialMessage::BandQ(log) => {
                let q = q_from_log(log);
                self.spatial_edit_band(|band| band.q = q);
            }
            SpatialMessage::CurvePress(hit, freq, gain) => {
                self.spatial_curve_press(hit, freq, gain);
            }
            SpatialMessage::CurveDrag(freq, gain) => {
                self.spatial_move_selected_band(freq, gain);
            }
            SpatialMessage::WheelQ(index, steps) => {
                if steps != 0.0 {
                    self.spatial_step_band(index, |band| {
                        band.q = (band.q * Q_NOTCH.powf(steps)).clamp(Q_MIN, Q_MAX);
                    });
                }
            }
            SpatialMessage::WheelGain(index, steps) => {
                if steps != 0.0 {
                    self.spatial_step_band(index, |band| {
                        band.gain_db = (band.gain_db + GAIN_NOTCH * steps).clamp(-24.0, 24.0);
                    });
                }
            }
            SpatialMessage::View(x, y) => self.spatial_editor.set_view((x, y)),
            SpatialMessage::ResetView => self.spatial_editor.reset_view(),
            SpatialMessage::NudgeKey(key) => {
                if self.view == View::Eq && self.eq_section == EqSection::Spatial {
                    self.spatial_nudge_key(key);
                }
            }
            SpatialMessage::NudgeRelease => self.spatial_end_nudge(),
            SpatialMessage::PointerPressed => {
                if self.view == View::Eq && self.eq_section == EqSection::Spatial {
                    return iced::widget::operation::is_focused(SPATIAL_IR_PATH_INPUT)
                        .map(|focused| Message::Spatial(SpatialMessage::FocusChecked(focused)));
                }
            }
            SpatialMessage::FocusChecked(focused) => {
                self.spatial_editor.text_focused = focused;
            }
            SpatialMessage::CancelPress => self.spatial_cancel_curve_press(),
        }
        Task::none()
    }
}
