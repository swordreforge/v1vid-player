//! Playback transport actions: selection, transport, toggles and seeking.

use serde_json::json;

use v1vid_core::model::{CrossfeedMode, DsdMode, LoopMode, PlaybackStatus, ReplayGainMode};

use super::super::{App, crossfeed_mode_str, dsd_mode_str, loop_mode_str, replaygain_mode_str};
use crate::ipc;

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

        let paths: Vec<&str> = self
            .tracks
            .iter()
            .map(|track| track.path.as_str())
            .collect();

        match ipc::request(
            "player.play_queue",
            json!({ "paths": paths, "index": index }),
        ) {
            Ok(_) => {
                self.seeking = false;
                self.poll()
            }
            Err(error) => self.status = format!("play: {error}"),
        }
    }

    pub(crate) fn next(&mut self) {
        if let Err(error) = ipc::request("player.next", json!({})) {
            self.status = format!("next: {error}");
        }
        self.poll()
    }

    pub(crate) fn previous(&mut self) {
        if let Err(error) = ipc::request("player.previous", json!({})) {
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

        if let Err(error) = ipc::request("player.loop", json!({ "mode": loop_mode_str(mode) })) {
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

        if let Err(error) =
            ipc::request("player.crossfade", json!({ "crossfade_ms": crossfade_ms }))
        {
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

        if let Err(error) = ipc::request("player.dsd", json!({ "mode": dsd_mode_str(mode) })) {
            self.status = format!("dsd: {error}");
        }

        self.player.dsd_mode = mode;
    }

    pub(crate) fn cycle_eq(&mut self) {
        let enabled = !self.player.eq_enabled;

        if let Err(error) = ipc::request("player.eq", json!({ "enabled": enabled })) {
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

        if let Err(error) = ipc::request(
            "player.replaygain",
            json!({ "mode": replaygain_mode_str(mode) }),
        ) {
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

        if let Err(error) = ipc::request(
            "player.crossfeed",
            json!({ "mode": crossfeed_mode_str(mode) }),
        ) {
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

        if let Err(error) = ipc::request("player.seek", json!({ "position_ms": position_ms })) {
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
        let method = if self.player.status == PlaybackStatus::Playing {
            "player.pause"
        } else {
            "player.resume"
        };

        if let Err(error) = ipc::request(method, json!({})) {
            self.status = format!("pause: {error}");
        }
        self.poll()
    }
}
