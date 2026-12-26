//! Worker startup and incoming event handling for `v1vid-lite`.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use taut::Ui;
use v1vid_core::api::PlaylistSnapshot;

use crate::cover::CoverCommand;
use crate::worker::{self, Event, IpcCommand};

use super::view::row_meta_for;
use super::*;

impl LiteApp {
    /// Real-window entry point: starts the workers and drains their messages
    /// before describing the interface.
    pub fn describe(&mut self, ui: &mut Ui) {
        if self.events.is_none() {
            self.start_workers(ui);
        }

        let pending = self
            .events
            .as_ref()
            .map(taut::Channel::drain)
            .unwrap_or_default();
        for event in pending {
            self.handle_event(event, ui);
        }

        self.sync_cover(ui);
        self.view(ui);
    }

    fn start_workers(&mut self, ui: &mut Ui) {
        let (events_tx, events_rx) = ui.channel();
        let (ipc_tx, ipc_rx) = std::sync::mpsc::channel();
        let (cover_tx, cover_rx) = std::sync::mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));

        worker::spawn(events_tx, ipc_rx, cover_rx, Arc::clone(&stop));

        self.events = Some(events_rx);
        self.ipc_commands = Some(ipc_tx);
        self.cover_commands = Some(cover_tx);
        self.stop_workers = Some(stop);
    }

    pub(super) fn handle_event(&mut self, event: Event, ui: &mut Ui) {
        match event {
            Event::Player(result) => {
                self.polled = true;
                match result {
                    Ok(player) => {
                        self.daemon_online = true;
                        self.status.clear();
                        self.apply_player(player);
                    }
                    Err(error) => {
                        self.daemon_online = false;
                        self.status = format!("daemon 离线：{error}");
                    }
                }
            }
            Event::Library(result) => match result {
                Ok(sync) => self.apply_library(sync),
                Err(error) => {
                    self.status = format!("曲库读取失败：{error}");
                }
            },
            Event::Queue(result) => match result {
                Ok(tracks) => {
                    self.queue_meta = tracks.rows().map(|track| row_meta_for(&track)).collect();
                    self.queue = tracks;
                }
                Err(error) => {
                    self.status = format!("队列读取失败：{error}");
                }
            },
            Event::Playlists(result) => match result {
                Ok(playlists) => {
                    self.playlists = playlists;
                    self.playlists_loaded = true;
                    let selected_exists = self
                        .selected_playlist
                        .is_some_and(|id| self.playlists.iter().any(|playlist| playlist.id == id));
                    if !selected_exists {
                        if let Some(first) = self.playlists.first().map(|playlist| playlist.id) {
                            self.selected_playlist = Some(first);
                            self.playlist_entries = Arc::new(PlaylistSnapshot::default());
                            self.playlist_meta.clear();
                            self.playlist_loading = true;
                            self.send_ipc(IpcCommand::LoadPlaylist(first));
                        } else {
                            self.selected_playlist = None;
                            self.playlist_entries = Arc::new(PlaylistSnapshot::default());
                            self.playlist_meta.clear();
                            self.playlist_loading = false;
                        }
                    }
                }
                Err(error) => {
                    self.playlists_loaded = false;
                    self.status = format!("歌单读取失败：{error}");
                }
            },
            Event::PlaylistLoaded { id, entries } => {
                if self.selected_playlist != Some(id) {
                    return;
                }
                self.playlist_loading = false;
                match entries {
                    Ok(entries) => {
                        self.playlist_meta = entries
                            .rows()
                            .map(|entry| entry.track().map(|track| row_meta_for(&track)))
                            .collect();
                        self.playlist_entries = entries;
                    }
                    Err(error) => {
                        self.playlist_entries = Arc::new(PlaylistSnapshot::default());
                        self.playlist_meta.clear();
                        self.status = format!("歌单读取失败：{error}");
                    }
                }
            }
            Event::PlaylistCreated(id) => {
                self.selected_playlist = Some(id);
                self.playlist_entries = Arc::new(PlaylistSnapshot::default());
                self.playlist_meta.clear();
                self.playlist_loading = true;
            }
            Event::Lyrics { path, doc } => {
                if self.lyrics_pending.as_deref() == Some(path.as_str()) {
                    self.lyrics_pending = None;
                }
                let current = self.player.track.as_ref().map(|track| track.path.as_str());
                if current != Some(path.as_str()) {
                    return;
                }
                if let Some(doc) = doc {
                    self.lyrics_for = Some(path);
                    self.lyrics = Some(doc);
                    self.lyrics_retry_at = None;
                    self.lyrics_scrolled = None;
                } else {
                    self.lyrics_for = Some(path);
                    self.lyrics = None;
                    self.lyrics_retry_at = Some(Instant::now());
                    self.lyrics_scrolled = None;
                }
            }
            Event::Cover { key, picture } => {
                if self.cover_key.as_deref() != Some(key.as_str()) {
                    return;
                }
                self.cover_loading = false;
                if let Some((width, pixels)) = picture {
                    if let Some(old) = self.cover_picture.take() {
                        ui.drop_picture(old);
                    }
                    self.cover_picture = Some(ui.add_picture(width, pixels));
                    self.cover_failed = false;
                } else {
                    self.cover_failed = true;
                }
            }
            Event::CommandFailed(error) => {
                self.status = error;
            }
        }
    }

    /// Ensures the cover worker is asked once per distinct cover path, not on
    /// every player poll, and releases the old picture when the track changes.
    pub(super) fn sync_cover(&mut self, ui: &mut Ui) {
        let desired = self
            .player
            .track
            .as_ref()
            .and_then(|track| track.cover_path.as_deref())
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(str::to_owned);

        if desired == self.cover_key {
            return;
        }

        if let Some(old) = self.cover_picture.take() {
            ui.drop_picture(old);
        }
        self.cover_key = desired.clone();
        self.cover_failed = false;

        if let Some(path) = desired {
            if let Some(commands) = &self.cover_commands {
                self.cover_loading = true;
                let _ = commands.send(CoverCommand {
                    key: path.clone(),
                    path,
                });
            } else {
                self.cover_loading = false;
            }
        } else {
            self.cover_loading = false;
        }
    }
}
