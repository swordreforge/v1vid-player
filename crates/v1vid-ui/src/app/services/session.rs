//! Periodic session refresh: player state, lyrics and cover theme.

use v1vid_core::api;

use super::super::App;

impl App {
    pub(crate) fn poll(&mut self) {
        match api::player_state() {
            Ok(player) => {
                let previous_path = self.player.track.as_ref().map(|track| track.path.clone());
                self.player = player;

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
                }

                if path != self.lyrics_for {
                    self.lyrics = match path.as_deref() {
                        Some(path) => api::lyrics_get(path).ok().flatten(),
                        None => None,
                    };
                    self.lyrics_for = path;
                }

                self.ensure_palette();

                self.status = "connected".into();
            }
            Err(error) => {
                self.status = format!("daemon offline: {error}");
            }
        }
    }
}
