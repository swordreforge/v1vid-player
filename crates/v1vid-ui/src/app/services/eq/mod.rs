//! EQ page actions: load, enable, preset load/flat, preview/commit, history
//! and the shared plumbing every other EQ action module uses.
//!
//! Slider drags update only the local draft and schedule a 60 ms preview via
//! `player.eq.set(persist = false)`. Releasing the slider or leaving the page
//! sends `persist = true`, so config.json is written once per gesture, not on
//! every step.

use iced::Task;
use v1vid_core::api;
use v1vid_core::eq::{EqConfig, EqPreset};

use crate::app::eq::{freq_from_log, q_from_log};
use crate::app::{App, EqMessage, EqSection, Message, SpatialMessage, View};
use crate::background;

mod band;
mod curve;
mod dynamic;
mod preset;
mod spectrum;

impl App {
    /// Loads the live preset and saved list on a worker. `loading` keeps the
    /// tick from starting a second request while one is in flight.
    pub(crate) fn open_eq(&mut self) -> Task<Message> {
        // The equalizer page's spatial binding picker needs the saved spatial
        // names even when the user has not visited the spatial section yet.
        let spatial = self.open_spatial_if_needed();
        if self.eq_editor.loading {
            return spatial;
        }
        self.eq_editor.loading = true;
        let eq = background::task(
            || api::player_eq_get().map_err(|error| error.to_string()),
            |result| Message::Eq(EqMessage::Loaded(result)),
        );
        Task::batch([eq, spatial])
    }

    pub(crate) fn apply_eq_loaded(&mut self, result: Result<EqConfig, String>) {
        match result {
            Ok(config) => {
                self.player.eq_enabled = config.enabled;
                self.player.eq_preset = config.preset.name.clone();
                self.eq_editor.apply_config(config);
            }
            Err(error) => {
                self.eq_editor.loading = false;
                // A failed load should not make the tick retry twice a second;
                // the page's refresh button starts a new request explicitly.
                self.eq_editor.loaded = true;
                self.note_eq_error("均衡", error);
            }
        }
    }

    pub(crate) fn set_eq_enabled(&mut self, enabled: bool) {
        match api::player_eq(enabled) {
            Ok(()) => {
                self.player.eq_enabled = enabled;
                self.eq_editor.enabled = enabled;
                self.eq_editor.status = None;
            }
            Err(error) => self.note_eq_error("均衡", error),
        }
    }

    /// Replaces the draft with a saved preset. The daemon is told on the same
    /// call, so this is also the point that persists the selection. A bound
    /// spatial preset is loaded on a worker so IR parsing cannot stall a frame.
    pub(crate) fn load_eq_preset(&mut self, name: String) -> Task<Message> {
        if !self.eq_ready() {
            return Task::none();
        }
        let preset = self
            .eq_editor
            .config
            .as_ref()
            .and_then(|config| config.saved.iter().find(|preset| preset.name == name))
            .cloned();

        let Some(preset) = preset else {
            self.eq_editor.status = Some(format!("均衡: 未找到预设 {name}"));
            return Task::none();
        };

        let snapshot = self.eq_editor.draft.clone();
        self.eq_editor.draft = preset;
        // The CLI's `preset load` and `eq flat` enable the stage; loading a
        // preset from the page should be audible without a second click.
        self.eq_editor.enabled = true;
        self.eq_editor.preset_name = self.eq_editor.draft.name.clone();
        self.eq_editor.solo = None;
        self.eq_editor.slot_a = None;
        self.eq_editor.slot_b = None;
        self.eq_editor.on_b = false;
        self.eq_editor.clamp_selection();
        self.eq_editor.push_undo(snapshot);
        self.eq_editor.settle();
        self.send_eq(true);
        if let Some(binding) = self.eq_editor.draft.spatial_preset.clone() {
            return self.load_eq_bound_spatial(binding);
        }
        Task::none()
    }

    pub(crate) fn eq_flat(&mut self) {
        if !self.eq_ready() {
            return;
        }
        let snapshot = self.eq_editor.draft.clone();
        self.eq_editor.draft = EqPreset::flat();
        self.eq_editor.enabled = true;
        self.eq_editor.selected = Some(0);
        self.eq_editor.preset_name = self.eq_editor.draft.name.clone();
        self.eq_editor.solo = None;
        self.eq_editor.slot_a = None;
        self.eq_editor.slot_b = None;
        self.eq_editor.on_b = false;
        self.eq_editor.push_undo(snapshot);
        self.eq_editor.settle();
        self.send_eq(true);
    }

    /// Sends the latest draft when the 60 ms subscription fires.
    pub(crate) fn preview_eq(&mut self) {
        if !self.eq_editor.preview_pending {
            return;
        }
        self.eq_editor.preview_pending = false;
        self.send_eq(false);
    }

    /// Ends a slider gesture: records undo and writes the draft through to
    /// config.json once.
    pub(crate) fn commit_eq(&mut self) {
        if self.eq_editor.gesture.is_none() && !self.eq_editor.dirty {
            return;
        }

        if let Some(snapshot) = self.eq_editor.gesture.take()
            && snapshot != self.eq_editor.draft
        {
            self.eq_editor.push_undo(snapshot);
        }
        self.eq_editor.dirty = false;
        self.eq_editor.preview_pending = false;
        self.eq_editor.curve_press = None;
        self.send_eq(true);
    }

    /// Commits only when a drag or preview is still in flight; used when the
    /// page is left before the next slider release.
    pub(crate) fn commit_eq_if_pending(&mut self) {
        if self.eq_editor.gesture.is_some()
            || self.eq_editor.dirty
            || self.eq_editor.preview_pending
        {
            self.commit_eq();
        }
    }

    pub(crate) fn eq_undo(&mut self) {
        let Some(previous) = self.eq_editor.undo.pop() else {
            return;
        };
        let current = std::mem::replace(&mut self.eq_editor.draft, previous);
        self.eq_editor.push_redo(current);
        self.eq_editor.preset_name = self.eq_editor.draft.name.clone();
        self.eq_editor.solo = None;
        self.eq_editor.clamp_selection();
        self.eq_editor.settle();
        self.send_eq(true);
    }

    pub(crate) fn eq_redo(&mut self) {
        let Some(next) = self.eq_editor.redo.pop() else {
            return;
        };
        let current = std::mem::replace(&mut self.eq_editor.draft, next);
        self.eq_editor.push_undo_history(current);
        self.eq_editor.preset_name = self.eq_editor.draft.name.clone();
        self.eq_editor.solo = None;
        self.eq_editor.clamp_selection();
        self.eq_editor.settle();
        self.send_eq(true);
    }

    /// Leaving the page must not leave the daemon playing a solo preview.
    pub(crate) fn leave_eq(&mut self) {
        if self.eq_editor.solo.take().is_some() {
            self.send_eq(false);
        }
    }

    fn merge_saved(&mut self, config: EqConfig) {
        let saved = config.saved;
        let version = config.version;
        match self.eq_editor.config.as_mut() {
            Some(current) => {
                current.saved = saved;
                current.version = version;
            }
            None => {
                self.eq_editor.config = Some(EqConfig {
                    saved,
                    version,
                    ..EqConfig::default()
                });
            }
        }
        self.eq_editor.refresh_saved_names();
    }

    /// Controls stay inert while the first `player.eq.get` is in flight, so an
    /// edit cannot be overwritten by the load response.
    pub(crate) fn eq_ready(&self) -> bool {
        self.eq_editor.loaded && !self.eq_editor.loading
    }

    pub(crate) fn send_eq(&mut self, persist: bool) {
        let enabled = self.eq_editor.enabled;

        if persist {
            if let Err(error) = api::player_eq_set(&self.eq_editor.draft, enabled, true) {
                self.note_eq_error("均衡", error);
                return;
            }
            self.record_eq_sent(true);
            self.eq_editor.status = None;
            if let Some(solo) = self.solo_preset() {
                // The full draft is what config.json stores; the runtime goes
                // back to the one-band preview so solo stays a UI-only state.
                if let Err(error) = api::player_eq_set(&solo, enabled, false) {
                    self.note_eq_error("均衡", error);
                }
            }
        } else {
            let result = {
                let solo = self.solo_preset();
                let preset = solo.as_ref().unwrap_or(&self.eq_editor.draft);
                api::player_eq_set(preset, enabled, false)
            };
            match result {
                Ok(()) => self.record_eq_sent(false),
                Err(error) => self.note_eq_error("均衡", error),
            }
        }
    }

    /// The runtime preset used for solo preview: only the soloed band while
    /// solo is active, otherwise `None` (callers borrow the full draft).
    fn solo_preset(&self) -> Option<EqPreset> {
        let full = &self.eq_editor.draft;
        let index = self
            .eq_editor
            .solo
            .filter(|index| *index < full.bands.len())?;
        Some(EqPreset {
            name: full.name.clone(),
            preamp_db: full.preamp_db,
            bands: vec![full.bands[index].clone()],
            spatial_preset: None,
        })
    }

    fn record_eq_sent(&mut self, persist: bool) {
        let enabled = self.eq_editor.enabled;
        self.player.eq_enabled = enabled;
        self.player.eq_preset = self.eq_editor.draft.name.clone();
        if let Some(config) = self.eq_editor.config.as_mut() {
            config.enabled = enabled;
            // A preview is runtime-only; replacing config.preset here cloned
            // the whole preset on every 60 ms drag tick for no reader.
            if persist {
                config.preset = self.eq_editor.draft.clone();
            }
        }
    }
    /// Routes one EQ message. `update.rs` keeps a single arm for the page.
    /// Keyboard/pointer/preview events come through the shared EQ listener;
    /// when the spatial section is active they belong to the spatial editor.
    pub(crate) fn update_eq(&mut self, message: EqMessage) -> Task<Message> {
        if self.view == View::Eq && self.eq_section == EqSection::Spatial {
            match message {
                EqMessage::CancelPress => {
                    return self.update_spatial(SpatialMessage::CancelPress);
                }
                EqMessage::NudgeKey(key) => {
                    return self.update_spatial(SpatialMessage::NudgeKey(key));
                }
                EqMessage::NudgeRelease => {
                    return self.update_spatial(SpatialMessage::NudgeRelease);
                }
                EqMessage::PointerPressed => {
                    return self.update_spatial(SpatialMessage::PointerPressed);
                }
                EqMessage::PreviewTick => {
                    return self.update_spatial(SpatialMessage::PreviewTick);
                }
                _ => {}
            }
        }
        match message {
            EqMessage::Loaded(result) => self.apply_eq_loaded(result),
            EqMessage::Enable(enabled) => self.set_eq_enabled(enabled),
            EqMessage::SelectBand(index) => self.select_eq_band(index),
            EqMessage::PresetLoad(name) => return self.load_eq_preset(name),
            EqMessage::Flat => self.eq_flat(),
            EqMessage::Refresh => {
                self.commit_eq_if_pending();
                self.eq_editor.loaded = false;
                self.spatial_editor.loaded = false;
                self.restart_spectrum();
                return self.open_eq();
            }
            EqMessage::View(x, y) => self.eq_set_view((x, y)),
            EqMessage::ResetView => self.eq_reset_view(),
            EqMessage::BandGain(value) => {
                self.edit_selected_band(|band| band.gain_db = value.clamp(-24.0, 24.0));
            }
            EqMessage::BandFreq(log) => {
                self.edit_selected_band(|band| band.freq = freq_from_log(log));
            }
            EqMessage::BandQ(log) => {
                self.edit_selected_band(|band| band.q = q_from_log(log));
            }
            EqMessage::CurvePress(hit, freq, gain) => self.curve_press(hit, freq, gain),
            EqMessage::CurveDrag(freq, gain) => self.move_selected_band(freq, gain),
            EqMessage::WheelQ(index, steps) => self.nudge_eq_q(index, steps),
            EqMessage::WheelGain(index, steps) => self.nudge_eq_gain(index, steps),
            EqMessage::NudgeKey(key) => {
                if self.view == View::Eq && !self.eq_editor.text_focused {
                    self.nudge_selected_eq(key);
                }
            }
            EqMessage::NudgeRelease => self.end_nudge(),
            EqMessage::PointerPressed => {
                if self.view == View::Eq {
                    use crate::app::eq::{IMPORT_PATH_INPUT, PRESET_NAME_INPUT};
                    return iced::widget::operation::is_focused(PRESET_NAME_INPUT).then(|name| {
                        iced::widget::operation::is_focused(IMPORT_PATH_INPUT)
                            .map(move |import| Message::Eq(EqMessage::FocusChecked(name, import)))
                    });
                }
            }
            EqMessage::FocusChecked(name, import) => self.eq_editor.text_focused = name || import,
            EqMessage::CancelPress => self.cancel_curve_press(),
            EqMessage::BandCommit => self.commit_eq(),
            EqMessage::ToggleBand(index) => self.toggle_eq_band(index),
            EqMessage::Kind(kind) => self.set_eq_kind(kind),
            EqMessage::ToggleDynamic => self.toggle_eq_dynamic(),
            EqMessage::DynamicMode(mode) => self.set_eq_dynamic_mode(mode),
            EqMessage::DynamicThreshold(value) => {
                self.edit_selected_dynamic(|dynamic| {
                    dynamic.threshold_db = value.clamp(-60.0, 0.0);
                });
            }
            EqMessage::DynamicRatio(value) => {
                self.edit_selected_dynamic(|dynamic| {
                    dynamic.ratio = value.clamp(1.0, 20.0);
                });
            }
            EqMessage::DynamicAttack(value) => {
                self.edit_selected_dynamic(|dynamic| {
                    dynamic.attack_ms = value.clamp(0.5, 200.0);
                });
            }
            EqMessage::DynamicRelease(value) => {
                self.edit_selected_dynamic(|dynamic| {
                    dynamic.release_ms = value.clamp(5.0, 2_000.0);
                });
            }
            EqMessage::DynamicRange(value) => {
                self.edit_selected_dynamic(|dynamic| {
                    dynamic.range_db = value.clamp(0.0, 24.0);
                });
            }
            EqMessage::DynamicDetectAuto(auto) => self.set_eq_dynamic_detect_auto(auto),
            EqMessage::DynamicDetectQ(value) => {
                self.edit_selected_dynamic(|dynamic| {
                    dynamic.detect_q = Some(value.clamp(0.5, 4.0));
                });
            }
            EqMessage::Solo(index) => self.toggle_eq_solo(index),
            EqMessage::AddBand => self.add_eq_band(),
            EqMessage::RemoveBand => self.remove_eq_band(),
            EqMessage::PresetNameChanged(name) => self.set_eq_preset_name(name),
            EqMessage::SavePreset => self.save_eq_preset(false),
            EqMessage::RenamePreset => self.save_eq_preset(true),
            EqMessage::DeletePreset => self.delete_eq_preset(),
            EqMessage::SpatialBindingChanged(binding) => {
                self.set_eq_spatial_binding(binding);
            }
            EqMessage::BoundSpatialLoaded(name, result) => {
                self.apply_eq_bound_spatial_loaded(name, *result);
            }
            EqMessage::ImportPathChanged(path) => self.set_eq_import_path(path),
            EqMessage::Import => self.import_eq(),
            EqMessage::CopyToB => self.copy_eq_to_b(),
            EqMessage::ToggleAB => self.toggle_eq_ab(),
            EqMessage::Undo => self.eq_undo(),
            EqMessage::Redo => self.eq_redo(),
            EqMessage::PreviewTick => self.preview_eq(),
            EqMessage::ToggleSpectrum => self.toggle_spectrum(),
            EqMessage::SpectrumLoaded(result) => self.apply_spectrum(result),
        }
        Task::none()
    }
}
