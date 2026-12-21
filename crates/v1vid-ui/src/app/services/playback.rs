//! Playback transport actions: selection, transport, toggles and seeking.

use iced::Task;

use v1vid_core::api;
use v1vid_core::model::{DsdMode, LoopMode, NoticeLevel, PlaybackStatus, ReplayGainMode};
use v1vid_core::spatial::CrossfeedPreset;

use crate::app::{App, Message};

impl App {
    pub(crate) fn select(&mut self, index: usize) -> Task<Message> {
        self.selected = Some(index);
        self.play_selected()
    }

    pub(crate) fn play_selected(&mut self) -> Task<Message> {
        let Some(index) = self.selected else {
            self.set_status_level(NoticeLevel::Warn, "先选定一首歌再播放".into());
            return Task::none();
        };

        if self.tracks.get(index).is_none() {
            return Task::none();
        }

        let paths: Vec<String> = self.tracks.iter().map(|track| track.path.clone()).collect();

        match api::player_play_queue(&paths, index) {
            Ok(_) => {
                self.seeking = false;
                self.clear_status();
                self.request_poll()
            }
            Err(error) => {
                self.note_error("play", error);
                Task::none()
            }
        }
    }

    pub(crate) fn next(&mut self) -> Task<Message> {
        if let Err(error) = api::player_next() {
            self.note_error("next", error);
        }
        self.request_poll()
    }

    pub(crate) fn previous(&mut self) -> Task<Message> {
        if let Err(error) = api::player_previous() {
            self.note_error("previous", error);
        }
        self.request_poll()
    }

    pub(crate) fn cycle_loop(&mut self) {
        let mode = match self.player.loop_mode {
            LoopMode::Off => LoopMode::All,
            LoopMode::All => LoopMode::One,
            LoopMode::One => LoopMode::Off,
        };

        if let Err(error) = api::player_loop(mode) {
            self.note_error("loop", error);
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
            self.note_error("crossfade", error);
        }

        self.player.crossfade_ms = crossfade_ms;
    }

    pub(crate) fn cycle_dsd(&mut self) {
        let mode = match self.player.dsd_mode {
            DsdMode::Auto => {
                if cfg!(windows) {
                    DsdMode::Dop
                } else {
                    DsdMode::Native
                }
            }
            DsdMode::Native | DsdMode::Dop => DsdMode::Pcm,
            DsdMode::Pcm => DsdMode::Auto,
        };

        if let Err(error) = api::player_dsd(mode) {
            self.note_error("dsd", error);
        }

        self.player.dsd_mode = mode;
    }

    pub(crate) fn cycle_eq(&mut self) {
        let enabled = !self.player.eq_enabled;

        if let Err(error) = api::player_eq(enabled) {
            self.note_error("eq", error);
        }

        self.player.eq_enabled = enabled;
    }

    pub(crate) fn set_loudness(&mut self, enabled: bool) {
        if let Err(error) = api::player_loudness(enabled) {
            self.note_error("loudness", error);
            return;
        }

        self.player.loudness_enabled = enabled;
    }

    pub(crate) fn commit_loudness_amount(&mut self) {
        let Some(amount) = self.loudness_amount_pending.take() else {
            return;
        };

        if let Err(error) = api::player_loudness_amount(amount) {
            self.note_error("loudness amount", error);
            return;
        }

        self.player.loudness_amount = amount;
    }

    pub(crate) fn cycle_replaygain(&mut self) {
        let mode = match self.player.replaygain_mode {
            ReplayGainMode::Off => ReplayGainMode::Track,
            ReplayGainMode::Track => ReplayGainMode::Album,
            ReplayGainMode::Album => ReplayGainMode::Off,
        };

        if let Err(error) = api::player_replaygain(mode) {
            self.note_error("replaygain", error);
        }

        self.player.replaygain_mode = mode;
    }

    pub(crate) fn cycle_crossfeed(&mut self) {
        let mode = match self.player.crossfeed {
            CrossfeedPreset::Off => CrossfeedPreset::Weak,
            CrossfeedPreset::Weak => CrossfeedPreset::Strong,
            CrossfeedPreset::Strong | CrossfeedPreset::Custom => CrossfeedPreset::Off,
        };

        if let Err(error) = api::player_crossfeed(mode) {
            self.note_error("crossfeed", error);
        } else if self.spatial_editor.loaded
            && !self.spatial_editor.dirty
            && self.spatial_editor.gesture.is_none()
        {
            self.spatial_editor.draft.crossfeed =
                v1vid_core::spatial::CrossfeedConfig::with_preset(mode);
            if mode != CrossfeedPreset::Off {
                self.spatial_editor.enabled = true;
            }
            self.spatial_editor.touch();
        }
        if mode != CrossfeedPreset::Off {
            self.player.spatial_enabled = true;
        }

        self.player.crossfeed = mode;
    }

    pub(crate) fn commit_seek(&mut self) -> Task<Message> {
        if self.player.duration_ms == 0 {
            self.seeking = false;
            return Task::none();
        }

        let position_ms = self
            .seek_position
            .clamp(0.0, self.player.duration_ms as f32) as u64;

        if let Err(error) = api::player_seek(position_ms) {
            self.note_error("seek", error);
        }

        self.seeking = false;
        self.request_poll()
    }

    /// Jumps to the start of a lyric line.
    ///
    /// Clears the wheel-browse offset so the panel snaps back to following
    /// playback: without that the click would seek the audio and leave the view
    /// parked at the browsed position, which reads as the click having done
    /// nothing.
    pub(crate) fn seek_to_lyric(&mut self, index: usize) -> Task<Message> {
        let Some(line) = self.lyrics.as_ref().and_then(|doc| doc.lines.get(index)) else {
            return Task::none();
        };
        if self.player.duration_ms == 0 {
            return Task::none();
        }

        let Some(target) = lyric_seek_target(line.start_ms, self.player.duration_ms) else {
            return Task::none();
        };

        if let Err(error) = api::player_seek(target) {
            self.note_error("seek", error);
        }

        self.lyrics_browse = 0.0;
        self.lyrics_browse_at = None;
        self.request_poll()
    }

    pub(crate) fn display_position(&self) -> f32 {
        if self.seeking {
            self.seek_position
        } else {
            self.player.position_ms as f32
        }
    }

    pub(crate) fn toggle_pause(&mut self) -> Task<Message> {
        let result = if self.player.status == PlaybackStatus::Playing {
            api::player_pause()
        } else {
            api::player_resume()
        };

        if let Err(error) = result {
            self.note_error("pause", error);
        }
        self.request_poll()
    }
}

/// Seek position for clicking a lyric line, or `None` when it must not seek.
///
/// A negative stamp (which a malformed LRC can produce) clamps to the start
/// rather than wrapping, and a stamp past the track clamps to the end. The
/// unknown duration is rejected here instead of being passed on as 0, which
/// would silently rewind the track to the beginning.
fn lyric_seek_target(start_ms: i64, duration_ms: u64) -> Option<u64> {
    if duration_ms == 0 {
        return None;
    }

    let target = start_ms.max(0) as u64;

    Some(target.min(duration_ms))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lyric_seek_target_stays_inside_the_track() {
        assert_eq!(lyric_seek_target(12_000, 200_000), Some(12_000));
        assert_eq!(lyric_seek_target(-500, 200_000), Some(0));
        assert_eq!(lyric_seek_target(300_000, 200_000), Some(200_000));
    }

    #[test]
    fn the_unknown_duration_does_not_seek() {
        assert_eq!(lyric_seek_target(12_000, 0), None);
    }
}
