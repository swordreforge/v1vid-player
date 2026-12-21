//! Periodic session refresh: player state, lyrics and cover theme.

use std::time::{Duration, Instant};

use v1vid_core::api;
use v1vid_core::model::{NoticeLevel, PlaybackStatus};

use crate::app::{App, EqSection, View};

/// A track without lyrics is asked again while its background online lookup is
/// pending, but once a second is enough: the daemon answers from memory and a
/// 500 ms poll would otherwise keep hitting the socket after every miss.
const LYRICS_MISSING_RETRY: Duration = Duration::from_secs(1);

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

    /// Refreshes the toolbar's cached time/queue labels after a state change.
    /// Formatting only happens when one of the underlying values changed.
    pub(crate) fn sync_transport_labels(&mut self) {
        let position_ms = if self.seeking {
            self.seek_position.max(0.0) as u64
        } else {
            self.player.position_ms
        };
        self.transport.update(
            position_ms,
            self.player.duration_ms,
            self.player.queue_index,
            self.player.queue_len,
        );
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

                // Move the old state out instead of cloning its track path:
                // polling runs every 500 ms, and the borrowed paths are enough
                // to detect a track change.
                let old = std::mem::replace(&mut self.player, player);
                let previous_path = old.track.as_ref().map(|track| track.path.as_str());
                let path_changed =
                    self.player.track.as_ref().map(|track| track.path.as_str()) != previous_path;
                if old
                    .track
                    .as_ref()
                    .and_then(|track| track.cover_path.as_deref())
                    != self
                        .player
                        .track
                        .as_ref()
                        .and_then(|track| track.cover_path.as_deref())
                {
                    self.cover_dirty = true;
                }

                if let Some(amount) = self.loudness_amount_pending {
                    // Keep the slider under the pointer while the daemon still
                    // reports the committed value.
                    self.player.loudness_amount = amount;
                }

                if self.view == View::Eq {
                    self.eq_editor.sync_rate(self.player.output_rate);
                    self.eq_editor.enabled = self.player.eq_enabled;
                    self.spatial_editor.sync_rate(self.player.output_rate);
                    if !self.spatial_editor.dirty && self.spatial_editor.gesture.is_none() {
                        self.spatial_editor.enabled = self.player.spatial_enabled;
                    }
                }

                // The selected row only needs a full path scan when it is not
                // already pointing at the playing track.
                if let Some(track) = self.player.track.as_ref() {
                    let selected_matches = self
                        .selected
                        .and_then(|index| self.tracks.get(index))
                        .is_some_and(|selected| selected.path == track.path);
                    if !selected_matches
                        && let Some(index) = self
                            .tracks
                            .iter()
                            .position(|candidate| candidate.path == track.path)
                    {
                        self.selected = Some(index);
                    }
                }

                if path_changed {
                    self.seeking = false;
                    self.seek_position = 0.0;
                    self.lyrics_browse = 0.0;
                    self.lyrics_browse_at = None;
                    self.lyric_hover = None;
                    if self.view == View::Eq {
                        // The accent comes from the cover, and the cached
                        // curve geometry bakes that colour in.
                        self.eq_editor.touch();
                        self.spatial_editor.touch();
                        self.spatial_editor.ir_touch();
                        // Drop the previous track's grey area immediately
                        // instead of waiting for the next spectrum poll.
                        if self.eq_section == EqSection::Equalizer {
                            self.restart_spectrum();
                        }
                    }
                }

                let path = self.player.track.as_ref().map(|track| track.path.as_str());
                let track_changed = self.lyrics_for.as_deref() != path;
                // While a track has no lyrics it is asked again so an online
                // result appears once the background lookup finishes, but not
                // on every half-second poll when nothing changed.
                let lyrics_missing = self.lyrics.is_none() && path.is_some();
                let retry_due = self
                    .lyrics_retry_at
                    .is_none_or(|at| at.elapsed() >= LYRICS_MISSING_RETRY);

                if track_changed || (lyrics_missing && retry_due) {
                    let fetched = match path {
                        Some(path) => api::lyrics_get(path).ok().flatten(),
                        None => None,
                    };
                    let lyrics_changed = fetched.is_some() != self.lyrics.is_some();
                    self.lyrics = fetched;
                    self.lyrics_retry_at = if self.lyrics.is_none() {
                        Some(Instant::now())
                    } else {
                        None
                    };
                    if track_changed {
                        self.lyrics_for = path.map(str::to_string);
                    }
                    // A failed lookup while the same track stays loaded must
                    // not rebuild an empty timeline and reset the stage every
                    // poll.
                    if track_changed || lyrics_changed {
                        self.stage.sync(self.lyrics.as_ref());
                    }
                }
            }
            Err(error) => {
                self.daemon_online = false;
                self.note_error("daemon offline", error);
            }
        }
    }
}
