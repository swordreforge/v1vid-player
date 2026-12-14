//! Periodic session refresh: player state, lyrics and cover theme.

use v1vid_core::api;
use v1vid_core::model::{NoticeLevel, PlaybackStatus};

use super::super::{App, View};

impl App {
    /// Records routine feedback (a mode change, a scan that started).
    ///
    /// The top bar only shows `Warn`/`Error`, so a confirmation here is a
    /// record for the rest of the UI, not something the bar repeats.
    pub(crate) fn set_status(&mut self, status: String) {
        self.status = status;
        self.status_level = NoticeLevel::Info;
    }

    /// Records feedback the user has to see: a rejected action or a lost
    /// device, not a confirmation.
    pub(crate) fn set_status_level(&mut self, level: NoticeLevel, status: String) {
        self.status = status;
        self.status_level = level;
    }

    /// Drops the line and returns the bar to the counts.
    ///
    /// Used by a success that can follow a warning, so "先选定一首歌再播放"
    /// does not stay on screen after a track starts.
    pub(crate) fn clear_status(&mut self) {
        self.status.clear();
        self.status_level = NoticeLevel::Info;
    }

    /// Shows a failed action on the status line as `<label>: <error>`. The
    /// success path stays with the caller, which usually has more to do.
    pub(crate) fn note_error(&mut self, label: &str, error: impl std::fmt::Display) {
        self.set_status_level(NoticeLevel::Error, format!("{label}: {error}"));
    }

    /// The EQ page keeps its own status line, separate from the main one.
    pub(crate) fn note_eq_error(&mut self, label: &str, error: impl std::fmt::Display) {
        self.eq_editor.status = Some(format!("{label}: {error}"));
    }

    pub(crate) fn poll(&mut self) {
        // The level subscription stops with playback; do not leave the orb
        // frozen at the last peak.
        if self.player.status != PlaybackStatus::Playing {
            self.loudness = 0.0;
        }

        match api::player_state() {
            Ok(player) => {
                if !self.daemon_online {
                    self.set_status("connected".into());
                }
                self.daemon_online = true;

                let previous_path = self.player.track.as_ref().map(|track| track.path.clone());
                let pending_amount = self.loudness_amount_pending;
                self.player = player;
                if let Some(amount) = pending_amount {
                    // Keep the slider under the pointer while the daemon still
                    // reports the committed value.
                    self.player.loudness_amount = amount;
                }

                if self.view == View::Eq {
                    self.eq_editor.sync_rate(self.player.output_rate);
                    self.eq_editor.enabled = self.player.eq_enabled;
                }

                if let Some(track) = self.player.track.as_ref()
                    && let Some(index) = self
                        .tracks
                        .iter()
                        .position(|candidate| candidate.path == track.path)
                {
                    self.selected = Some(index);
                }

                let path = self.player.track.as_ref().map(|track| track.path.clone());

                if path != previous_path {
                    self.seeking = false;
                    self.seek_position = 0.0;
                    self.lyrics_browse = 0.0;
                    self.lyrics_browse_at = None;
                    self.lyric_hover = None;
                    if self.view == View::Eq {
                        // The accent comes from the cover, and the cached
                        // curve geometry bakes that colour in.
                        self.eq_editor.touch();
                        // Drop the previous track's grey area immediately
                        // instead of waiting for the next spectrum poll.
                        self.restart_spectrum();
                    }
                }

                let track_changed = path != self.lyrics_for;
                // While a track has no lyrics it is asked again on every poll: the
                // daemon answers from memory, so an online result appears as soon
                // as the background lookup finishes.
                let lyrics_missing = self.lyrics.is_none();

                if track_changed || lyrics_missing {
                    self.lyrics = match path.as_deref() {
                        Some(path) => api::lyrics_get(path).ok().flatten(),
                        None => None,
                    };
                    self.lyrics_for = path;
                    self.stage.sync(self.lyrics.as_ref());
                }
            }
            Err(error) => {
                self.daemon_online = false;
                self.note_error("daemon offline", error);
            }
        }
    }
}
