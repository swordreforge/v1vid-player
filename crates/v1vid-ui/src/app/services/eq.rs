//! EQ page actions: load, enable, preset load/flat, band edits and history.
//!
//! Slider drags update only the local draft and schedule a 60 ms preview via
//! `player.eq.set(persist = false)`. Releasing the slider or leaving the page
//! sends `persist = true`, so config.json is written once per gesture, not on
//! every step.

use iced::Task;
use v1vid_core::api;
use v1vid_core::eq::{
    DynamicMode, DynamicParams, EqBand, EqConfig, EqPreset, FilterKind, MAX_BANDS,
};
use v1vid_core::spectrum::{self, Spectrum, SpectrumResponse, SpectrumStatus};

use super::super::eq::{CurvePress, MAX_FREQ, MIN_FREQ};
use super::super::{App, Message};
use crate::background;
use iced::keyboard::key::Named;

/// Each wheel notch scales Q by this factor.
const Q_NOTCH: f32 = 1.1;
/// Each Shift+wheel notch moves gain by this many dB.
const GAIN_NOTCH: f32 = 0.5;
/// One arrow-key press moves frequency by this many octaves (a twelfth).
const EQ_KEY_OCTAVES: f32 = 1.0 / 12.0;
const Q_MIN: f32 = 0.1;
const Q_MAX: f32 = 10.0;

impl App {
    /// Loads the live preset and saved list on a worker. `loading` keeps the
    /// tick from starting a second request while one is in flight.
    pub(crate) fn open_eq(&mut self) -> Task<Message> {
        if self.eq_editor.loading {
            return Task::none();
        }
        self.eq_editor.loading = true;
        background::task(
            || api::player_eq_get().map_err(|error| error.to_string()),
            Message::EqLoaded,
        )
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
                self.eq_editor.status = Some(format!("均衡: {error}"));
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
            Err(error) => self.eq_editor.status = Some(format!("均衡: {error}")),
        }
    }

    /// Replaces the draft with a saved preset. The daemon is told on the same
    /// call, so this is also the point that persists the selection.
    pub(crate) fn load_eq_preset(&mut self, name: String) {
        if !self.eq_ready() {
            return;
        }
        let preset = self
            .eq_editor
            .config
            .as_ref()
            .and_then(|config| config.saved.iter().find(|preset| preset.name == name))
            .cloned();

        let Some(preset) = preset else {
            self.eq_editor.status = Some(format!("均衡: 未找到预设 {name}"));
            return;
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

    /// Applies one slider step. The first change of a gesture records the
    /// pre-drag draft for undo; the audio preview is debounced separately.
    pub(crate) fn edit_selected_band(&mut self, edit: impl FnOnce(&mut EqBand)) {
        if !self.eq_ready() {
            return;
        }
        let Some(index) = self.eq_editor.selected else {
            return;
        };
        if self.eq_editor.draft.bands.get(index).is_none() {
            return;
        }
        if self.eq_editor.gesture.is_none() {
            self.eq_editor.gesture = Some(self.eq_editor.draft.clone());
        }
        if let Some(band) = self.eq_editor.draft.bands.get_mut(index) {
            edit(band);
        }
        self.eq_editor.dirty = true;
        self.eq_editor.preview_pending = true;
        self.eq_editor.touch();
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

    /// Bypass/enable is a structural edit, so it commits immediately instead of
    /// waiting for a slider release.
    pub(crate) fn toggle_eq_band(&mut self, index: usize) {
        if !self.eq_ready() {
            return;
        }
        let Some(enabled) = self
            .eq_editor
            .draft
            .bands
            .get(index)
            .map(|band| band.enabled)
        else {
            return;
        };
        let snapshot = self.eq_editor.draft.clone();
        if let Some(band) = self.eq_editor.draft.bands.get_mut(index) {
            band.enabled = !enabled;
        }
        self.eq_editor.selected = Some(index);
        if self.eq_editor.solo.is_some() {
            self.eq_editor.solo = Some(index);
        }
        self.eq_editor.push_undo(snapshot);
        self.eq_editor.settle();
        self.send_eq(true);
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

    pub(crate) fn eq_set_view(&mut self, view: (f32, f32)) {
        self.eq_editor.set_view(view);
    }

    pub(crate) fn eq_reset_view(&mut self) {
        self.eq_editor.reset_view();
    }

    /// Asks the daemon for the current track's average spectrum.
    ///
    /// Only the EQ page and a visible grey area trigger analysis. A ready,
    /// unavailable or failed answer for the same track stops the polling; the
    /// daemon owns the expensive work and its in-memory cache.
    pub(crate) fn request_spectrum(&mut self) -> Task<Message> {
        if self.view != super::super::View::Eq || !self.eq_editor.show_spectrum {
            return Task::none();
        }

        let Some(track) = self.player.track.as_ref() else {
            self.discard_spectrum();
            return Task::none();
        };
        let key = spectrum::track_key(track);

        if self.eq_editor.spectrum_key.as_deref() != Some(key.as_str()) {
            self.discard_spectrum();
        }

        if self.eq_editor.spectrum_key.as_deref() == Some(key.as_str())
            && matches!(
                self.eq_editor.spectrum_status,
                SpectrumStatus::Ready | SpectrumStatus::Unavailable | SpectrumStatus::Error
            )
        {
            return Task::none();
        }
        if self.eq_editor.spectrum_requested_for.as_deref() == Some(key.as_str()) {
            return Task::none();
        }

        self.eq_editor.spectrum_requested_for = Some(key);
        background::task(
            || api::player_spectrum().map_err(|error| error.to_string()),
            Message::EqSpectrumLoaded,
        )
    }

    /// Applies a `player.spectrum` answer, ignoring one that was overtaken by a
    /// track change.
    pub(crate) fn apply_spectrum(&mut self, result: Result<SpectrumResponse, String>) {
        self.eq_editor.spectrum_requested_for = None;
        let current = self.player.track.as_ref().map(spectrum::track_key);

        match result {
            Ok(response) => {
                if response.key != current {
                    return;
                }
                let bands = (response.status == SpectrumStatus::Ready)
                    .then_some(response.bands)
                    .filter(|bands| !bands.is_empty());
                self.eq_editor.spectrum = bands.map(|bands| Spectrum {
                    bands,
                    coverage_ms: response.coverage_ms,
                });
                self.eq_editor.spectrum_status = response.status;
                self.eq_editor.spectrum_key = response.key;
                self.eq_editor.spectrum_message = response.message;
                self.eq_editor.touch();
            }
            Err(error) => {
                // Keep the current key so a dead daemon is not retried twice a
                // second; the refresh button and the toggle call restart.
                self.eq_editor.spectrum_key = current;
                self.eq_editor.spectrum_status = SpectrumStatus::Error;
                self.eq_editor.spectrum = None;
                self.eq_editor.spectrum_message = Some(error);
                self.eq_editor.touch();
            }
        }
    }

    pub(crate) fn toggle_spectrum(&mut self) {
        self.eq_editor.show_spectrum = !self.eq_editor.show_spectrum;
        if self.eq_editor.show_spectrum {
            self.restart_spectrum();
        } else {
            self.eq_editor.touch();
        }
    }

    /// Drops the local answer so the next tick requests it again.
    pub(crate) fn restart_spectrum(&mut self) {
        let editor = &mut self.eq_editor;
        editor.spectrum = None;
        editor.spectrum_key = None;
        editor.spectrum_status = SpectrumStatus::Unavailable;
        editor.spectrum_message = None;
        editor.spectrum_requested_for = None;
        editor.touch();
    }

    fn discard_spectrum(&mut self) {
        let editor = &mut self.eq_editor;
        let had_data = editor.spectrum.is_some()
            || editor.spectrum_key.is_some()
            || editor.spectrum_status != SpectrumStatus::Unavailable
            || editor.spectrum_message.is_some()
            || editor.spectrum_requested_for.is_some();

        editor.spectrum = None;
        editor.spectrum_key = None;
        editor.spectrum_status = SpectrumStatus::Unavailable;
        editor.spectrum_message = None;
        editor.spectrum_requested_for = None;

        if had_data {
            editor.touch();
        }
    }

    /// Selecting another band while solo is active auditions that band too,
    /// so the sliders and what the user hears stay aligned.
    pub(crate) fn select_eq_band(&mut self, index: usize) {
        if index >= self.eq_editor.draft.bands.len() {
            return;
        }
        self.eq_editor.selected = Some(index);
        if self.eq_editor.solo.is_some() && self.eq_editor.solo != Some(index) {
            self.eq_editor.solo = Some(index);
            self.send_eq(false);
        }
        self.eq_editor.touch();
    }

    /// Switches one band's type. Types that ignore gain keep the stored value,
    /// so switching back restores the previous curve.
    pub(crate) fn set_eq_kind(&mut self, kind: FilterKind) {
        if !self.eq_ready() {
            return;
        }
        let Some(index) = self.eq_editor.selected else {
            return;
        };
        let Some(band) = self.eq_editor.draft.bands.get(index) else {
            return;
        };
        if band.kind == kind {
            return;
        }
        let snapshot = self.eq_editor.draft.clone();
        if let Some(band) = self.eq_editor.draft.bands.get_mut(index) {
            band.kind = kind;
        }
        self.eq_editor.push_undo(snapshot);
        self.eq_editor.settle();
        self.send_eq(true);
    }

    /// Adds or removes the selected band's dynamic stage. This is structural
    /// (two extra filters per channel), so it commits immediately.
    pub(crate) fn toggle_eq_dynamic(&mut self) {
        if !self.eq_ready() {
            return;
        }
        let Some(index) = self.eq_editor.selected else {
            return;
        };
        let Some(band) = self.eq_editor.draft.bands.get(index) else {
            return;
        };
        let snapshot = self.eq_editor.draft.clone();
        let removing = band.dynamic.is_some();
        if let Some(band) = self.eq_editor.draft.bands.get_mut(index) {
            band.dynamic = if removing {
                None
            } else {
                Some(DynamicParams::default())
            };
        }
        self.eq_editor.push_undo(snapshot);
        self.eq_editor.settle();
        self.send_eq(true);
    }

    pub(crate) fn set_eq_dynamic_mode(&mut self, mode: DynamicMode) {
        if !self.eq_ready() {
            return;
        }
        let Some(index) = self.eq_editor.selected else {
            return;
        };
        let Some(band) = self.eq_editor.draft.bands.get(index) else {
            return;
        };
        if band
            .dynamic
            .as_ref()
            .is_none_or(|dynamic| dynamic.mode == mode)
        {
            return;
        }
        let snapshot = self.eq_editor.draft.clone();
        if let Some(dynamic) = self.eq_editor.draft.bands[index].dynamic.as_mut() {
            dynamic.mode = mode;
        }
        self.eq_editor.push_undo(snapshot);
        self.eq_editor.settle();
        self.send_eq(true);
    }

    /// Applies a dynamic parameter step. Uses the same 60 ms preview and
    /// save-on-release path as the static sliders.
    pub(crate) fn edit_selected_dynamic(&mut self, edit: impl FnOnce(&mut DynamicParams)) {
        if !self.eq_ready() {
            return;
        }
        let Some(index) = self.eq_editor.selected else {
            return;
        };
        if self
            .eq_editor
            .draft
            .bands
            .get(index)
            .is_none_or(|band| band.dynamic.is_none())
        {
            return;
        }
        if self.eq_editor.gesture.is_none() {
            self.eq_editor.gesture = Some(self.eq_editor.draft.clone());
        }
        let Some(dynamic) = self.eq_editor.draft.bands[index].dynamic.as_mut() else {
            return;
        };
        edit(dynamic);
        self.eq_editor.dirty = true;
        self.eq_editor.preview_pending = true;
        self.eq_editor.touch();
    }

    /// Auto detect Q means "follow the band's Q (capped at 1)"; manual stores
    /// an explicit value. The daemon validates 0.5–4.
    pub(crate) fn set_eq_dynamic_detect_auto(&mut self, auto: bool) {
        if !self.eq_ready() {
            return;
        }
        let Some(index) = self.eq_editor.selected else {
            return;
        };
        let Some(band) = self.eq_editor.draft.bands.get(index) else {
            return;
        };
        let Some(dynamic) = band.dynamic.as_ref() else {
            return;
        };
        if auto == dynamic.detect_q.is_none() {
            return;
        }
        let fallback = band.q.clamp(0.5, 4.0);
        let snapshot = self.eq_editor.draft.clone();
        if let Some(dynamic) = self.eq_editor.draft.bands[index].dynamic.as_mut() {
            dynamic.detect_q = if auto { None } else { Some(fallback) };
        }
        self.eq_editor.push_undo(snapshot);
        self.eq_editor.settle();
        self.send_eq(true);
    }

    /// Soloing sends a one-band preset as a runtime preview only. The full
    /// draft stays the source of truth for config.json and undo.
    pub(crate) fn toggle_eq_solo(&mut self, index: usize) {
        if !self.eq_ready() || index >= self.eq_editor.draft.bands.len() {
            return;
        }
        self.eq_editor.selected = Some(index);
        self.eq_editor.solo = if self.eq_editor.solo == Some(index) {
            None
        } else {
            Some(index)
        };
        self.send_eq(false);
    }

    pub(crate) fn add_eq_band(&mut self) {
        if !self.eq_ready() || self.eq_editor.draft.bands.len() >= MAX_BANDS {
            return;
        }
        let snapshot = self.eq_editor.draft.clone();
        let index = self.insert_new_band(1_000.0, 0.0);
        self.eq_editor.push_undo(snapshot);
        self.eq_editor.settle();
        self.send_eq(true);
        self.eq_editor.notice = Some(format!("已增加第 {} 段", index + 1));
    }

    /// Left press on the curve. A press on a band dot selects that band; a
    /// press on empty plot creates one at the pointer, or replaces the nearest
    /// band when the preset is full. The drag that follows moves the band.
    pub(crate) fn curve_press(&mut self, hit: Option<usize>, freq: f32, gain: f32) {
        if !self.eq_ready() {
            return;
        }
        // The whole press is one gesture: undo records the draft from before
        // it, and Esc restores that draft and the selection.
        self.eq_editor.gesture = Some(self.eq_editor.draft.clone());
        self.eq_editor.curve_press = Some(CurvePress {
            selected: self.eq_editor.selected,
            solo: self.eq_editor.solo,
        });
        if let Some(index) = hit {
            self.select_eq_band(index);
            self.move_selected_band(freq, gain);
            return;
        }
        if self.eq_editor.draft.bands.len() >= MAX_BANDS {
            self.replace_nearest_band(freq, gain);
        } else {
            self.insert_new_band(freq, gain);
        }
        self.eq_editor.preview_pending = true;
        self.eq_editor.touch();
    }

    /// Esc during a curve press: restores the draft and selection from before
    /// the press. The drag stops moving bands until the next press, and nothing
    /// reaches undo.
    pub(crate) fn cancel_curve_press(&mut self) {
        let Some(press) = self.eq_editor.curve_press.take() else {
            return;
        };
        let Some(origin) = self.eq_editor.gesture.take() else {
            return;
        };
        self.eq_editor.draft = origin;
        self.eq_editor.selected = press.selected;
        self.eq_editor.solo = press.solo;
        self.eq_editor.clamp_selection();
        self.eq_editor.dirty = false;
        self.eq_editor.preview_pending = false;
        self.eq_editor.touch();
        self.send_eq(true);
    }

    /// Drag step for the selected band: the band goes exactly where the
    /// pointer is, then moves within the list if its frequency crossed a
    /// neighbour.
    pub(crate) fn move_selected_band(&mut self, freq: f32, gain: f32) {
        // Only a live press moves bands; after Esc the pointer must not resume the cancelled drag.
        if !self.eq_ready() || self.eq_editor.curve_press.is_none() {
            return;
        }
        let Some(previous) = self
            .eq_editor
            .selected
            .and_then(|index| self.eq_editor.draft.bands.get(index))
            .map(|band| band.freq)
        else {
            return;
        };
        self.edit_selected_band(|band| {
            band.freq = freq.clamp(MIN_FREQ, MAX_FREQ);
            band.gain_db = gain.clamp(-24.0, 24.0);
        });
        self.eq_editor.settle_selected(previous);
    }

    /// Wheel over a band dot adjusts Q.
    pub(crate) fn nudge_eq_q(&mut self, index: usize, steps: f32) {
        if steps == 0.0 {
            return;
        }
        self.step_eq_band(index, |band| {
            band.q = (band.q * Q_NOTCH.powf(steps)).clamp(Q_MIN, Q_MAX);
        });
    }

    /// Shift+wheel over a band dot adjusts gain.
    pub(crate) fn nudge_eq_gain(&mut self, index: usize, steps: f32) {
        if steps == 0.0 {
            return;
        }
        self.step_eq_band(index, |band| {
            band.gain_db = (band.gain_db + GAIN_NOTCH * steps).clamp(-24.0, 24.0);
        });
    }

    /// Arrow keys move the selected band: left/right by a twelfth of an octave,
    /// up/down by one gain notch. The key stays one gesture until release, so a
    /// held key is one undo step and one config write, like a slider drag.
    pub(crate) fn nudge_selected_eq(&mut self, key: Named) {
        let Some(previous) = self
            .eq_editor
            .selected
            .and_then(|index| self.eq_editor.draft.bands.get(index))
            .map(|band| band.freq)
        else {
            return;
        };
        let (octaves, gain_steps) = match key {
            Named::ArrowLeft => (-EQ_KEY_OCTAVES, 0.0),
            Named::ArrowRight => (EQ_KEY_OCTAVES, 0.0),
            Named::ArrowUp => (0.0, 1.0),
            Named::ArrowDown => (0.0, -1.0),
            _ => return,
        };
        self.edit_selected_band(|band| {
            band.freq = (band.freq * 2f32.powf(octaves)).clamp(MIN_FREQ, MAX_FREQ);
            band.gain_db = (band.gain_db + GAIN_NOTCH * gain_steps).clamp(-24.0, 24.0);
        });
        self.eq_editor.settle_selected(previous);
    }

    /// Arrow key released. A curve press that is still held owns its own release.
    pub(crate) fn end_nudge(&mut self) {
        if self.eq_editor.curve_press.is_none() {
            self.commit_eq();
        }
    }

    /// One discrete band edit from the wheel or the keys. Each call is one undo
    /// step and writes through, since these inputs have no release to commit on.
    fn step_eq_band(&mut self, index: usize, change: impl FnOnce(&mut EqBand)) {
        if !self.eq_ready() || index >= self.eq_editor.draft.bands.len() {
            return;
        }
        self.select_eq_band(index);
        let snapshot = self.eq_editor.draft.clone();
        let previous = self.eq_editor.draft.bands[index].freq;
        change(&mut self.eq_editor.draft.bands[index]);
        if self.eq_editor.draft == snapshot {
            return;
        }
        self.eq_editor.push_undo(snapshot);
        self.eq_editor.settle_selected(previous);
        self.eq_editor.settle();
        self.send_eq(true);
    }

    /// Replaces the band nearest in frequency with a fresh band at the pointer.
    /// Undo is recorded when the press ends, like any curve gesture.
    fn replace_nearest_band(&mut self, freq: f32, gain: f32) {
        let distance = |band: &EqBand| (band.freq.log2() - freq.log2()).abs();
        let Some(nearest) = self
            .eq_editor
            .draft
            .bands
            .iter()
            .enumerate()
            .min_by(|(_, left), (_, right)| distance(left).total_cmp(&distance(right)))
            .map(|(index, _)| index)
        else {
            return;
        };
        let previous = self.eq_editor.draft.bands[nearest].freq;
        let band = self.new_band_at(freq, gain);
        self.eq_editor.draft.bands[nearest] = band;
        self.eq_editor.selected = Some(nearest);
        self.eq_editor.settle_selected(previous);
        let shown = self.eq_editor.selected.unwrap_or(nearest) + 1;
        self.eq_editor.notice = Some(format!("已替换第 {shown} 段"));
    }

    /// A new band takes type and Q from the selected band, so it matches the
    /// filter the user was working on; with no selection it is a 1.4 peaking.
    fn new_band_at(&self, freq: f32, gain: f32) -> EqBand {
        match self
            .eq_editor
            .selected
            .and_then(|index| self.eq_editor.draft.bands.get(index))
        {
            Some(template) => EqBand {
                kind: template.kind,
                freq,
                gain_db: gain,
                q: template.q,
                enabled: true,
                dynamic: None,
            },
            None => EqBand::peaking(freq, gain, 1.4),
        }
    }

    /// Appends and then settles the band into its frequency position. Returns
    /// the final index.
    fn insert_new_band(&mut self, freq: f32, gain: f32) -> usize {
        let band = self.new_band_at(freq, gain);
        let appended = self.eq_editor.draft.bands.len();
        self.eq_editor.insert_band(appended, band);
        if self.eq_editor.solo.is_some() {
            self.eq_editor.solo = Some(appended);
        }
        self.eq_editor.settle_selected(f32::INFINITY);
        self.eq_editor.selected.unwrap_or(appended)
    }

    pub(crate) fn remove_eq_band(&mut self) {
        if !self.eq_ready() || self.eq_editor.draft.bands.len() <= 1 {
            return;
        }
        let snapshot = self.eq_editor.draft.clone();
        let len = self.eq_editor.draft.bands.len();
        let index = self.eq_editor.selected.unwrap_or(len - 1).min(len - 1);
        if !self.eq_editor.remove_band(index) {
            return;
        }
        self.eq_editor.push_undo(snapshot);
        self.eq_editor.settle();
        self.send_eq(true);
        self.eq_editor.notice = Some(format!("已删除第 {} 段", index + 1));
    }

    pub(crate) fn set_eq_preset_name(&mut self, name: String) {
        self.eq_editor.preset_name = name;
    }

    pub(crate) fn set_eq_import_path(&mut self, path: String) {
        self.eq_editor.import_path = path;
    }

    /// Upsert the draft under the name field. `rename` also removes the old
    /// name after the new one is stored, which is what a rename means for the
    /// saved list.
    pub(crate) fn save_eq_preset(&mut self, rename: bool) {
        if !self.eq_ready() {
            return;
        }
        let new_name = self.eq_editor.preset_name.trim().to_string();
        if new_name.is_empty() {
            self.eq_editor.status = Some("均衡: 预设名称不能为空".into());
            return;
        }
        let old_name = self.eq_editor.draft.name.trim().to_string();
        let old_was_saved = self
            .eq_editor
            .config
            .as_ref()
            .is_some_and(|config| config.saved.iter().any(|preset| preset.name == old_name));

        let mut preset = self.eq_editor.draft.clone();
        preset.name = new_name.clone();
        let config = match api::player_eq_preset_save(&preset) {
            Ok(config) => config,
            Err(error) => {
                self.eq_editor.status = Some(format!("均衡: {error}"));
                return;
            }
        };
        self.merge_saved(config);

        if rename && old_name != new_name && old_was_saved {
            match api::player_eq_preset_delete(&old_name) {
                Ok(config) => self.merge_saved(config),
                Err(error) => {
                    self.eq_editor.status = Some(format!("均衡: 旧名称删除失败: {error}"));
                }
            }
        }

        self.eq_editor.draft.name = new_name.clone();
        self.eq_editor.preset_name = new_name;
        self.eq_editor.settle();
        self.send_eq(true);
        self.eq_editor.notice = Some(if rename {
            "已重命名".into()
        } else {
            "已保存预设".into()
        });
    }

    pub(crate) fn delete_eq_preset(&mut self) {
        if !self.eq_ready() {
            return;
        }
        let name = self.eq_editor.draft.name.trim().to_string();
        let saved = self
            .eq_editor
            .config
            .as_ref()
            .is_some_and(|config| config.saved.iter().any(|preset| preset.name == name));
        if name.is_empty() || !saved {
            self.eq_editor.status = Some("均衡: 当前预设不是已保存的命名预设".into());
            return;
        }

        match api::player_eq_preset_delete(&name) {
            Ok(config) => {
                self.merge_saved(config);
                self.eq_editor.notice = Some(format!("已删除预设「{name}」"));
            }
            Err(error) => self.eq_editor.status = Some(format!("均衡: {error}")),
        }
    }

    /// Imports an AutoEQ/APO file. The daemon stores it as the active preset,
    /// so reload the config instead of guessing the result here.
    pub(crate) fn import_eq(&mut self) {
        if !self.eq_ready() {
            return;
        }
        let path = self.eq_editor.import_path.trim().to_string();
        if path.is_empty() {
            self.eq_editor.status = Some("均衡: 请填写导入文件路径".into());
            return;
        }

        match api::player_eq_import(&path) {
            Ok(()) => match api::player_eq_get() {
                Ok(config) => {
                    self.apply_eq_loaded(Ok(config));
                    self.eq_editor.notice = Some("已导入预设".into());
                }
                Err(error) => self.eq_editor.status = Some(format!("均衡: {error}")),
            },
            Err(error) => self.eq_editor.status = Some(format!("均衡: {error}")),
        }
    }

    pub(crate) fn copy_eq_to_b(&mut self) {
        self.eq_editor.slot_b = Some(self.eq_editor.draft.clone());
        self.eq_editor.notice = Some("已复制到 B".into());
    }

    /// A/B switches drafts in memory and previews the target without writing
    /// config.json. Edits after switching still use the normal commit path.
    pub(crate) fn toggle_eq_ab(&mut self) {
        self.commit_eq_if_pending();
        if self.eq_editor.swap_ab() {
            self.send_eq(false);
        }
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
    }

    /// Controls stay inert while the first `player.eq.get` is in flight, so an
    /// edit cannot be overwritten by the load response.
    fn eq_ready(&self) -> bool {
        self.eq_editor.loaded && !self.eq_editor.loading
    }

    fn send_eq(&mut self, persist: bool) {
        let full = self.eq_editor.draft.clone();
        let enabled = self.eq_editor.enabled;

        if persist {
            match api::player_eq_set(&full, enabled, true) {
                Ok(()) => self.record_eq_sent(&full),
                Err(error) => {
                    self.eq_editor.status = Some(format!("均衡: {error}"));
                    return;
                }
            }
            self.eq_editor.status = None;
            if self.eq_editor.solo.is_some() {
                // The full draft is what config.json stores; the runtime goes
                // back to the one-band preview so solo stays a UI-only state.
                let solo = self.solo_preset(&full);
                if let Err(error) = api::player_eq_set(&solo, enabled, false) {
                    self.eq_editor.status = Some(format!("均衡: {error}"));
                }
            }
        } else {
            let preset = self.solo_preset(&full);
            match api::player_eq_set(&preset, enabled, false) {
                Ok(()) => self.record_eq_sent(&full),
                Err(error) => self.eq_editor.status = Some(format!("均衡: {error}")),
            }
        }
    }

    /// The runtime preset used for preview: the full draft, or only the soloed
    /// band while solo is active. Preamp is kept so solo does not jump level.
    fn solo_preset(&self, full: &EqPreset) -> EqPreset {
        let Some(index) = self
            .eq_editor
            .solo
            .filter(|index| *index < full.bands.len())
        else {
            return full.clone();
        };
        let mut preset = full.clone();
        preset.bands = vec![full.bands[index].clone()];
        preset
    }

    fn record_eq_sent(&mut self, full: &EqPreset) {
        self.player.eq_enabled = self.eq_editor.enabled;
        self.player.eq_preset = full.name.clone();
        if let Some(config) = self.eq_editor.config.as_mut() {
            config.enabled = self.eq_editor.enabled;
            config.preset = full.clone();
        }
    }
}
