//! Queue and playlist actions.

use serde_json::json;

use v1vid_core::model::Track;

use super::super::{App, CreatedPlaylist, PlaylistEntry, PlaylistSummary};
use crate::ipc;

impl App {
    pub(crate) fn refresh_queue(&mut self) {
        match ipc::get::<Vec<Track>>("player.queue", json!({})) {
            Ok(queue) => self.queue = queue,
            Err(error) => self.status = format!("queue: {error}"),
        }
    }

    pub(crate) fn refresh_playlists(&mut self) {
        match ipc::get::<Vec<PlaylistSummary>>("playlist.list", json!({})) {
            Ok(playlists) => self.playlists = playlists,
            Err(error) => self.status = format!("playlists: {error}"),
        }
    }

    pub(crate) fn jump_queue(&mut self, index: usize) {
        match ipc::request("player.jump", json!({ "index": index })) {
            Ok(_) => {
                self.seeking = false;
                self.poll();
                self.refresh_queue();
            }
            Err(error) => self.status = format!("jump: {error}"),
        }
    }

    pub(crate) fn open_playlist_summary(&mut self, id: i64) {
        self.open_playlist = self.playlists.iter().find(|list| list.id == id).cloned();
        match ipc::get::<Vec<PlaylistEntry>>("playlist.get", json!({ "id": id })) {
            Ok(entries) => self.open_playlist_entries = entries,
            Err(error) => {
                self.open_playlist_entries.clear();
                self.status = format!("playlist: {error}");
            }
        }
    }

    pub(crate) fn add_current_to(&mut self, id: i64) {
        let Some(path) = self.player.track.as_ref().map(|track| track.path.clone()) else {
            self.status = "没有正在播放的歌曲".into();
            return;
        };

        match ipc::request("playlist.add_item", json!({ "id": id, "path": path })) {
            Ok(_) => {
                self.add_picker_open = false;
                self.refresh_playlists();
            }
            Err(error) => self.status = format!("add to playlist: {error}"),
        }
    }

    pub(crate) fn create_list_and_add_current(&mut self) {
        let name = self.new_list_name.trim().to_string();
        if name.is_empty() {
            self.status = "输入歌单名称".into();
            return;
        }

        match ipc::get::<CreatedPlaylist>("playlist.create", json!({ "name": name })) {
            Ok(CreatedPlaylist { id }) => {
                self.new_list_name.clear();
                self.add_current_to(id);
            }
            Err(error) => self.status = format!("create playlist: {error}"),
        }
    }

    pub(crate) fn close_playlist(&mut self) {
        self.open_playlist = None;
        self.open_playlist_entries.clear();
    }

    pub(crate) fn play_playlist(&mut self, id: i64, index: usize) {
        match ipc::request("playlist.play", json!({ "id": id, "index": index })) {
            Ok(_) => {
                self.seeking = false;
                self.poll();
                self.refresh_queue();
            }
            Err(error) => self.status = format!("playlist: {error}"),
        }
    }

    pub(crate) fn save_queue_as_playlist(&mut self) {
        let name = self.playlist_name.trim().to_string();
        if name.is_empty() {
            self.status = "输入歌单名称".into();
            return;
        }

        match ipc::request("playlist.save_queue", json!({ "name": name })) {
            Ok(_) => {
                self.playlist_name.clear();
                self.refresh_playlists();
            }
            Err(error) => self.status = format!("save playlist: {error}"),
        }
    }

    pub(crate) fn delete_playlist(&mut self, id: i64) {
        match ipc::request("playlist.delete", json!({ "id": id })) {
            Ok(_) => {
                if self
                    .open_playlist
                    .as_ref()
                    .is_some_and(|list| list.id == id)
                {
                    self.close_playlist();
                }
                self.refresh_playlists();
            }
            Err(error) => self.status = format!("delete playlist: {error}"),
        }
    }
}
