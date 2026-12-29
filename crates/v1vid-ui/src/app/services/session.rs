//! Periodic session refresh: player state, lyrics and cover theme.

use std::time::{Duration, Instant};

use iced::Task;

use v1vid_core::api::{self, LyricsReply};
use v1vid_core::model::{NoticeLevel, PlaybackStatus, PlayerState};

use crate::app::{App, EqSection, Message, View};
use crate::background;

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

    /// Fetches the player snapshot on a worker thread. Only one request is in
    /// flight; a command that wants a fresh read while the previous one is
    /// still running queues a single follow-up instead of piling sockets up.
    pub(crate) fn request_poll(&mut self) -> Task<Message> {
        if self.player_poll_in_flight {
            self.player_poll_pending = true;
            return Task::none();
        }
        self.player_poll_in_flight = true;
        background::task(
            || api::player_state().map_err(|error| error.to_string()),
            Message::PlayerPolled,
        )
    }

    /// Applies a background `player.state` snapshot and starts the lyrics
    /// lookup off the UI thread when the track changed or a miss is due.
    pub(crate) fn apply_player_poll(
        &mut self,
        result: Result<PlayerState, String>,
    ) -> Task<Message> {
        self.player_poll_in_flight = false;
        let mut tasks = Vec::new();
        if std::mem::take(&mut self.player_poll_pending) {
            tasks.push(self.request_poll());
        }

        match result {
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

                // The level subscription stops with playback; do not leave
                // the orb frozen at the last peak.
                if self.player.status != PlaybackStatus::Playing {
                    self.loudness = 0.0;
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
                        .and_then(|index| self.tracks.row(index))
                        .is_some_and(|selected| selected.path() == track.path.as_str());
                    if !selected_matches
                        && let Some(index) = self
                            .tracks
                            .rows()
                            .position(|candidate| candidate.path() == track.path.as_str())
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

                if track_changed {
                    // Clear the old track immediately; the worker result fills
                    // in the new lyrics without keeping the previous song's
                    // lines on screen in the meantime.
                    self.lyrics = None;
                    self.lyrics_retry_at = None;
                    self.lyrics_settled = false;
                    self.stage.sync(None);
                    match path {
                        Some(path) => {
                            let request_path = path.to_string();
                            self.lyrics_for = Some(request_path.clone());
                            self.lyrics_pending_for = Some(request_path.clone());
                            tasks.push(self.request_lyrics(request_path));
                        }
                        None => {
                            self.lyrics_for = None;
                            self.lyrics_pending_for = None;
                        }
                    }
                } else if let Some(path) = path {
                    // While a pending lookup may still finish, poll again
                    // (throttled); terminal answers set `lyrics_settled` and
                    // stop the IPC retry loop until the track changes.
                    let lyrics_missing = self.lyrics.is_none() && !self.lyrics_settled;
                    let retry_due = self
                        .lyrics_retry_at
                        .is_none_or(|at| at.elapsed() >= LYRICS_MISSING_RETRY);
                    if lyrics_missing
                        && retry_due
                        && self.lyrics_pending_for.as_deref() != Some(path)
                    {
                        let request_path = path.to_string();
                        self.lyrics_pending_for = Some(request_path.clone());
                        tasks.push(self.request_lyrics(request_path));
                    }
                }
            }
            Err(error) => {
                self.daemon_online = false;
                self.note_error("daemon 通信失败", error);
            }
        }

        Task::batch(tasks)
    }

    fn request_lyrics(&mut self, path: String) -> Task<Message> {
        background::task(
            move || {
                let reply = api::lyrics_lookup(&path).unwrap_or_else(|_| LyricsReply::pending());
                (path, reply)
            },
            |(path, reply)| Message::LyricsLoaded(path, reply),
        )
    }

    /// Applies a background lyrics lookup, ignoring one that belongs to a
    /// track the player has already left.
    pub(crate) fn apply_lyrics_loaded(&mut self, path: String, reply: LyricsReply) {
        if self.lyrics_for.as_deref() != Some(path.as_str()) {
            return;
        }
        if self.lyrics_pending_for.as_deref() == Some(path.as_str()) {
            self.lyrics_pending_for = None;
        }

        let retry = reply.is_retryable();
        let doc = reply.doc;
        let lyrics_changed = doc.is_some() != self.lyrics.is_some();
        self.lyrics = doc;
        self.lyrics_settled = !retry;
        self.lyrics_retry_at = retry.then(Instant::now);
        // A failed lookup while the same track stays loaded must not rebuild
        // an empty timeline and reset the stage every poll.
        if lyrics_changed {
            self.stage.sync(self.lyrics.as_ref());
        }
    }

    /// Re-runs the lyrics lookup for the current track after a classification
    /// change lifted an instrumental skip. Only the main UI can observe that
    /// change directly; the overlay and lite window pick it up on track change.
    pub(crate) fn relookup_current_lyrics(&mut self, path: &str) -> Task<Message> {
        let is_current = self
            .player
            .track
            .as_ref()
            .is_some_and(|track| track.path == path);
        if !is_current || self.lyrics.is_some() || self.lyrics_pending_for.as_deref() == Some(path)
        {
            return Task::none();
        }

        let path = path.to_owned();
        self.lyrics_for = Some(path.clone());
        self.lyrics_pending_for = Some(path.clone());
        self.lyrics_settled = false;
        self.lyrics_retry_at = None;
        self.request_lyrics(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use v1vid_core::api::LyricsState;
    use v1vid_core::lyrics::LyricDoc;
    use v1vid_core::model::Track;

    #[test]
    fn a_queued_poll_waits_for_the_in_flight_one() {
        let mut app = App {
            player_poll_in_flight: true,
            ..App::default()
        };

        let _ = app.request_poll();

        assert!(app.player_poll_in_flight);
        assert!(app.player_poll_pending);
    }

    #[test]
    fn a_player_snapshot_updates_without_ipc() {
        let mut app = App {
            daemon_online: false,
            player_poll_in_flight: true,
            ..App::default()
        };

        let _ = app.apply_player_poll(Ok(PlayerState::default()));

        assert!(!app.player_poll_in_flight);
        assert!(app.daemon_online);
        assert_eq!(app.status, "connected");
    }

    #[test]
    fn stale_lyrics_are_ignored() {
        let mut app = App {
            lyrics_for: Some("/music/new.flac".into()),
            lyrics: Some(LyricDoc::default()),
            ..App::default()
        };

        app.apply_lyrics_loaded(
            "/music/old.flac".into(),
            LyricsReply::state(LyricsState::Missing),
        );

        assert!(app.lyrics.is_some());
        assert_eq!(app.lyrics_for.as_deref(), Some("/music/new.flac"));
    }

    #[test]
    fn terminal_lyrics_states_stop_retries_and_pending_keeps_them() {
        let mut app = App {
            lyrics_for: Some("/music/one.flac".into()),
            lyrics_pending_for: Some("/music/one.flac".into()),
            ..App::default()
        };

        app.apply_lyrics_loaded(
            "/music/one.flac".into(),
            LyricsReply::state(LyricsState::Pending),
        );
        assert!(app.lyrics.is_none());
        assert!(!app.lyrics_settled);
        assert!(app.lyrics_retry_at.is_some());

        app.apply_lyrics_loaded(
            "/music/one.flac".into(),
            LyricsReply::state(LyricsState::Instrumental),
        );
        assert!(app.lyrics.is_none());
        assert!(app.lyrics_settled);
        assert!(app.lyrics_retry_at.is_none());

        app.apply_lyrics_loaded(
            "/music/one.flac".into(),
            LyricsReply::found(LyricDoc::default()),
        );
        assert!(app.lyrics.is_some());
        assert!(app.lyrics_settled);
        assert!(app.lyrics_retry_at.is_none());
    }

    #[test]
    fn reclassification_requeries_only_the_current_track() {
        let mut app = App {
            player: PlayerState {
                track: Some(std::sync::Arc::new(Track {
                    path: "/music/one.flac".into(),
                    ..Track::default()
                })),
                ..PlayerState::default()
            },
            lyrics_for: Some("/music/one.flac".into()),
            lyrics_settled: true,
            ..App::default()
        };

        let _ = app.relookup_current_lyrics("/music/other.flac");
        assert!(app.lyrics_pending_for.is_none());
        assert!(app.lyrics_settled);

        let _ = app.relookup_current_lyrics("/music/one.flac");
        assert_eq!(app.lyrics_pending_for.as_deref(), Some("/music/one.flac"));
        assert!(!app.lyrics_settled);
        assert!(app.lyrics_retry_at.is_none());
    }
}
