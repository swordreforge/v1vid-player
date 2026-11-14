//! Playback transport actions: selection, transport, toggles and seeking.

use v1vid_core::api;
use v1vid_core::model::{CrossfeedMode, DsdMode, LoopMode, PlaybackStatus, ReplayGainMode};

use super::super::App;

impl App {
    pub(crate) fn select(&mut self, index: usize) {
        self.selected = Some(index);
        self.play_selected();
    }

    pub(crate) fn play_selected(&mut self) {
        let Some(index) = self.selected else {
            self.status = "select a track first".into();
            return;
        };

        if self.tracks.get(index).is_none() {
            return;
        }

        let paths: Vec<String> = self.tracks.iter().map(|track| track.path.clone()).collect();

        match api::player_play_queue(&paths, index) {
            Ok(_) => {
                self.seeking = false;
                self.poll()
            }
            Err(error) => self.status = format!("play: {error}"),
        }
    }

    pub(crate) fn next(&mut self) {
        if let Err(error) = api::player_next() {
            self.status = format!("next: {error}");
        }
        self.poll()
    }

    pub(crate) fn previous(&mut self) {
        if let Err(error) = api::player_previous() {
            self.status = format!("previous: {error}");
        }
        self.poll()
    }

    pub(crate) fn cycle_loop(&mut self) {
        let mode = match self.player.loop_mode {
            LoopMode::Off => LoopMode::All,
            LoopMode::All => LoopMode::One,
            LoopMode::One => LoopMode::Off,
        };

        if let Err(error) = api::player_loop(mode) {
            self.status = format!("loop: {error}");
        }

        self.player.loop_mode = mode;
    }

    pub(crate) fn cycle_crossfade(&mut self) {
        let crossfade_ms = match self.player.crossfade_ms {
            0 => 2000,
            2000 => 5000,
            _ => 0,
        };

        if let Err(error) = api::player_crossfade(crossfade_ms) {
            self.status = format!("crossfade: {error}");
        }

        self.player.crossfade_ms = crossfade_ms;
    }

    pub(crate) fn cycle_dsd(&mut self) {
        let mode = match self.player.dsd_mode {
            DsdMode::Auto => DsdMode::Native,
            DsdMode::Native => DsdMode::Pcm,
            DsdMode::Pcm => DsdMode::Auto,
        };

        if let Err(error) = api::player_dsd(mode) {
            self.status = format!("dsd: {error}");
        }

        self.player.dsd_mode = mode;
    }

    pub(crate) fn cycle_eq(&mut self) {
        let enabled = !self.player.eq_enabled;

        if let Err(error) = api::player_eq(enabled) {
            self.status = format!("eq: {error}");
        }

        self.player.eq_enabled = enabled;
    }

    pub(crate) fn cycle_replaygain(&mut self) {
        let mode = match self.player.replaygain_mode {
            ReplayGainMode::Off => ReplayGainMode::Track,
            ReplayGainMode::Track => ReplayGainMode::Album,
            ReplayGainMode::Album => ReplayGainMode::Off,
        };

        if let Err(error) = api::player_replaygain(mode) {
            self.status = format!("replaygain: {error}");
        }

        self.player.replaygain_mode = mode;
    }

    pub(crate) fn cycle_crossfeed(&mut self) {
        let mode = match self.player.crossfeed {
            CrossfeedMode::Off => CrossfeedMode::Weak,
            CrossfeedMode::Weak => CrossfeedMode::Strong,
            CrossfeedMode::Strong => CrossfeedMode::Off,
        };

        if let Err(error) = api::player_crossfeed(mode) {
            self.status = format!("crossfeed: {error}");
        }

        self.player.crossfeed = mode;
    }

    pub(crate) fn commit_seek(&mut self) {
        if self.player.duration_ms == 0 {
            self.seeking = false;
            return;
        }

        let position_ms = self
            .seek_position
            .clamp(0.0, self.player.duration_ms as f32) as u64;

        if let Err(error) = api::player_seek(position_ms) {
            self.status = format!("seek: {error}");
        }

        self.seeking = false;
        self.poll()
    }

    pub(crate) fn display_position(&self) -> f32 {
        if self.seeking {
            self.seek_position
        } else {
            self.player.position_ms as f32
        }
    }

    pub(crate) fn toggle_pause(&mut self) {
        let result = if self.player.status == PlaybackStatus::Playing {
            api::player_pause()
        } else {
            api::player_resume()
        };

        if let Err(error) = result {
            self.status = format!("pause: {error}");
        }
        self.poll()
    }
}
