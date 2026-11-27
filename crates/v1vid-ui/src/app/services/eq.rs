//! EQ page actions: load the live preset, enable/disable, load a preset, flat.

use iced::Task;
use v1vid_core::api;
use v1vid_core::eq::{EqConfig, EqPreset};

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

    pub(crate) fn load_eq_preset(&mut self, name: String) -> Task<Message> {
        if self.eq_editor.loading {
            return Task::none();
        }
        self.eq_editor.loading = true;
        background::task(
            move || api::player_eq_preset_load(&name).map_err(|error| error.to_string()),
            Message::EqLoaded,
        )
    }

    pub(crate) fn eq_flat(&mut self) -> Task<Message> {
        if self.eq_editor.loading {
            return Task::none();
        }
        self.eq_editor.loading = true;
        background::task(
            || {
                let preset = EqPreset::flat();
                api::player_eq_set(&preset, true, true)
                    .and_then(|()| api::player_eq_get())
                    .map_err(|error| error.to_string())
            },
            Message::EqLoaded,
        )
    }

    pub(crate) fn eq_set_view(&mut self, view: (f32, f32)) {
        self.eq_editor.set_view(view);
    }

    pub(crate) fn eq_reset_view(&mut self) {
        self.eq_editor.reset_view();
    }
}
