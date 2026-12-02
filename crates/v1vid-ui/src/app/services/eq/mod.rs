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

use super::super::{App, Message};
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
    }

    /// Controls stay inert while the first `player.eq.get` is in flight, so an
    /// edit cannot be overwritten by the load response.
    pub(crate) fn eq_ready(&self) -> bool {
        self.eq_editor.loaded && !self.eq_editor.loading
    }

    pub(crate) fn send_eq(&mut self, persist: bool) {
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
