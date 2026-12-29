//! Playback transport actions: selection, transport, toggles and seeking.

use iced::Task;

use v1vid_core::model::{
    DsdMode, LoopMode, NoticeLevel, PlaybackStatus, ReplayGainMode, VolumeControl,
};
use v1vid_core::spatial::CrossfeedPreset;

use crate::app::ipc_queue::ControlCommand;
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

        if self.tracks.row(index).is_none() {
            return Task::none();
        }

        let paths: Vec<String> = self
            .tracks
            .rows()
            .map(|track| track.path().to_owned())
            .collect();
        self.enqueue_control(ControlCommand::PlayQueue {
            paths,
            index,
            clear_status: true,
        });
        Task::none()
    }

    pub(crate) fn next(&mut self) -> Task<Message> {
        self.enqueue_control(ControlCommand::Next);
        Task::none()
    }

    pub(crate) fn previous(&mut self) -> Task<Message> {
        self.enqueue_control(ControlCommand::Previous);
        Task::none()
    }

    pub(crate) fn cycle_loop(&mut self) {
        let mode = match self.player.loop_mode {
            LoopMode::Off => LoopMode::All,
            LoopMode::All => LoopMode::One,
            LoopMode::One => LoopMode::Off,
        };

        self.player.loop_mode = mode;
        self.enqueue_control(ControlCommand::Loop(mode));
    }

    pub(crate) fn cycle_crossfade(&mut self) {
        let crossfade_ms = match self.player.crossfade_ms {
            0 => 2000,
            2000 => 5000,
            _ => 0,
        };

        self.player.crossfade_ms = crossfade_ms;
        self.enqueue_control(ControlCommand::Crossfade(crossfade_ms));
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

        self.player.dsd_mode = mode;
        self.enqueue_control(ControlCommand::Dsd(mode));
    }

    pub(crate) fn cycle_eq(&mut self) {
        let enabled = !self.player.eq_enabled;

        self.player.eq_enabled = enabled;
        self.enqueue_control(ControlCommand::EqToggle(enabled));
    }

    pub(crate) fn set_loudness(&mut self, enabled: bool) {
        self.enqueue_control(ControlCommand::Loudness(enabled));
    }

    pub(crate) fn commit_loudness_amount(&mut self) {
        let Some(amount) = self.loudness_amount_pending.take() else {
            return;
        };

        self.enqueue_control(ControlCommand::LoudnessAmount(amount));
    }

    pub(crate) fn cycle_replaygain(&mut self) {
        let mode = match self.player.replaygain_mode {
            ReplayGainMode::Off => ReplayGainMode::Track,
            ReplayGainMode::Track => ReplayGainMode::Album,
            ReplayGainMode::Album => ReplayGainMode::Off,
        };

        self.player.replaygain_mode = mode;
        self.enqueue_control(ControlCommand::ReplayGain(mode));
    }

    pub(crate) fn cycle_crossfeed(&mut self) {
        let mode = match self.player.crossfeed {
            CrossfeedPreset::Off => CrossfeedPreset::Weak,
            CrossfeedPreset::Weak => CrossfeedPreset::Strong,
            CrossfeedPreset::Strong | CrossfeedPreset::Custom => CrossfeedPreset::Off,
        };

        if mode != CrossfeedPreset::Off {
            self.player.spatial_enabled = true;
        }
        self.player.crossfeed = mode;
        self.enqueue_control(ControlCommand::Crossfeed(mode));
    }

    pub(crate) fn commit_seek(&mut self) -> Task<Message> {
        if self.player.duration_ms == 0 {
            self.seeking = false;
            return Task::none();
        }

        let position_ms = self
            .seek_position
            .clamp(0.0, self.player.duration_ms as f32) as u64;

        self.seeking = false;
        self.player.position_ms = position_ms;
        self.enqueue_control(ControlCommand::Seek(position_ms));
        Task::none()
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

        self.lyrics_browse = 0.0;
        self.lyrics_browse_at = None;
        self.enqueue_control(ControlCommand::Seek(target));
        Task::none()
    }

    pub(crate) fn display_position(&self) -> f32 {
        if self.seeking {
            self.seek_position
        } else {
            self.player.position_ms as f32
        }
    }

    pub(crate) fn toggle_pause(&mut self) -> Task<Message> {
        let pause = self.player.status == PlaybackStatus::Playing;
        self.player.status = if pause {
            PlaybackStatus::Paused
        } else {
            PlaybackStatus::Playing
        };
        self.enqueue_control(ControlCommand::PauseResume(pause));
        Task::none()
    }

    pub(crate) fn stop_playback(&mut self) {
        self.seeking = false;
        self.player.status = PlaybackStatus::Stopped;
        self.enqueue_control(ControlCommand::Stop);
    }

    pub(crate) fn preview_volume(&mut self, volume: f32) {
        if self.player.effective_volume_control() == VolumeControl::Unavailable {
            return;
        }
        self.player.volume = volume;
        self.enqueue_control(ControlCommand::VolumePreview(volume));
    }

    pub(crate) fn commit_volume(&mut self) {
        if self.player.effective_volume_control() == VolumeControl::Unavailable {
            return;
        }
        let volume = self.player.volume;
        self.enqueue_control(ControlCommand::VolumeCommit(volume));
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
    fn unavailable_volume_ignores_drag_and_commit() {
        let mut app = App::default();
        app.player.audio_mode = v1vid_core::model::AudioMode::Bitperfect;
        app.player.bitperfect = true;
        app.player.volume_control = Some(VolumeControl::Unavailable);
        app.player.volume = 0.3;

        app.preview_volume(0.9);
        app.commit_volume();

        assert_eq!(app.player.volume, 0.3);
    }

    #[test]
    fn the_unknown_duration_does_not_seek() {
        assert_eq!(lyric_seek_target(12_000, 0), None);
    }
}
