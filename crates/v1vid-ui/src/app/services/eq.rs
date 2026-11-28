//! EQ page actions: load, enable, preset load/flat, band edits and history.
//!
//! Slider drags update only the local draft and schedule a 60 ms preview via
//! `player.eq.set(persist = false)`. Releasing the slider or leaving the page
//! sends `persist = true`, so config.json is written once per gesture, not on
//! every step.

use iced::Task;
use v1vid_core::api;
use v1vid_core::eq::{EqBand, EqConfig, EqPreset};
use v1vid_core::spectrum::{self, Spectrum, SpectrumResponse, SpectrumStatus};

use super::super::{App, Message};
use crate::background;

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

    /// Controls stay inert while the first `player.eq.get` is in flight, so an
    /// edit cannot be overwritten by the load response.
    fn eq_ready(&self) -> bool {
        self.eq_editor.loaded && !self.eq_editor.loading
    }

    fn send_eq(&mut self, persist: bool) {
        match api::player_eq_set(&self.eq_editor.draft, self.eq_editor.enabled, persist) {
            Ok(()) => {
                self.player.eq_enabled = self.eq_editor.enabled;
                self.player.eq_preset = self.eq_editor.draft.name.clone();
                if let Some(config) = self.eq_editor.config.as_mut() {
                    config.enabled = self.eq_editor.enabled;
                    config.preset = self.eq_editor.draft.clone();
                }
                if persist {
                    self.eq_editor.status = None;
                }
            }
            Err(error) => self.eq_editor.status = Some(format!("均衡: {error}")),
        }
    }
}
