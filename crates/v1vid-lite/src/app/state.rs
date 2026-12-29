//! State updates and IPC commands for `v1vid-lite`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use v1vid_core::api::LibrarySync;

use crate::worker::IpcCommand;

use super::view::{build_row_meta, contains_ci};
use super::*;

impl LiteApp {
    pub(super) fn apply_library(&mut self, sync: LibrarySync) {
        let LibrarySync {
            full,
            snapshot,
            removed,
            ..
        } = sync;
        let changed = full || snapshot.is_some() || !removed.is_empty();
        if full {
            self.tracks = Arc::new(snapshot.unwrap_or_default());
        } else if changed {
            let update = snapshot.unwrap_or_default();
            Arc::make_mut(&mut self.tracks).merge_delta(update, &removed);
        }
        if changed {
            self.row_meta = build_row_meta(&self.tracks);
            self.rebuild_visible();
        }
    }

    pub(super) fn apply_player(&mut self, player: PlayerState) {
        let track_changed = self.player.track.as_ref().map(|track| track.path.as_str())
            != player.track.as_ref().map(|track| track.path.as_str());
        let queue_changed = self.player.queue_len != player.queue_len
            || self.player.queue_index != player.queue_index
            || track_changed;
        if !self.seek_dragging {
            self.seek_value = player.position_ms as f32;
        }
        if !self.volume_dragging {
            self.volume = player.volume;
        }
        self.player = player;
        if track_changed {
            self.lyrics = None;
            self.lyrics_for = None;
            self.lyrics_pending = None;
            self.lyrics_retry_at = None;
            self.lyrics_settled = false;
            self.lyrics_scrolled = None;
        }
        if queue_changed && self.tab == TAB_QUEUE {
            self.send_ipc(IpcCommand::LoadQueue);
        }
        if self.tab == TAB_LYRICS {
            self.ensure_lyrics();
        }
    }

    pub(super) fn ensure_lyrics(&mut self) {
        let Some(path) = self.player.track.as_ref().map(|track| track.path.clone()) else {
            return;
        };
        if self.lyrics_pending.as_deref() == Some(path.as_str()) {
            return;
        }
        if self.lyrics_for.as_deref() == Some(path.as_str()) {
            if self.lyrics.is_some() || self.lyrics_settled {
                return;
            }
            if self
                .lyrics_retry_at
                .is_some_and(|at| at.elapsed() < Duration::from_secs(1))
            {
                return;
            }
        }
        self.lyrics_pending = Some(path.clone());
        self.lyrics_retry_at = Some(Instant::now());
        self.send_ipc(IpcCommand::LoadLyrics(path));
    }

    pub(super) fn select_playlist(&mut self, id: i64) {
        if self.selected_playlist == Some(id) {
            return;
        }
        self.selected_playlist = Some(id);
        self.playlist_entries = Arc::new(PlaylistSnapshot::default());
        self.playlist_meta.clear();
        self.playlist_loading = true;
        self.send_ipc(IpcCommand::LoadPlaylist(id));
    }

    pub(super) fn on_tab_changed(&mut self) {
        match self.tab {
            TAB_QUEUE => self.send_ipc(IpcCommand::LoadQueue),
            TAB_PLAYLISTS => {
                self.send_ipc(IpcCommand::LoadPlaylists);
                if let Some(id) = self.selected_playlist {
                    self.playlist_loading = true;
                    self.send_ipc(IpcCommand::LoadPlaylist(id));
                }
            }
            TAB_LYRICS => self.ensure_lyrics(),
            _ => {}
        }
    }

    pub(super) fn rebuild_visible(&mut self) {
        self.visible.clear();
        let query = self.query.trim().to_lowercase();
        if query.is_empty() {
            self.visible.extend(0..self.tracks.len());
            return;
        }
        for (index, track) in self.tracks.rows().enumerate() {
            let matches = contains_ci(track.title(), &query)
                || contains_ci(track.artist(), &query)
                || contains_ci(track.album(), &query)
                || contains_ci(track.path(), &query);
            if matches {
                self.visible.push(index);
            }
        }
    }

    pub(super) fn send_ipc(&self, command: IpcCommand) {
        if let Some(commands) = &self.ipc_commands {
            let _ = commands.send(command);
        }
    }

    pub(super) fn play_index(&mut self, index: usize) {
        if self.tracks.row(index).is_none() {
            return;
        }
        let paths: Vec<String> = self
            .tracks
            .rows()
            .map(|track| track.path().to_owned())
            .collect();
        self.send_ipc(IpcCommand::PlayQueue { paths, index });
    }
}
