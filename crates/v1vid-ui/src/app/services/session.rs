//! Periodic session refresh: player state, lyrics and cover theme.

use v1vid_core::api;

use super::super::{App, View};

impl App {
    pub(crate) fn poll(&mut self) {
        match api::player_state() {
            Ok(player) => {
                if !self.daemon_online {
                    self.status = "connected".into();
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
                }
            }
            Err(error) => {
                self.daemon_online = false;
                self.status = format!("daemon offline: {error}");
            }
        }
    }
}
