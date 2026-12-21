//! Queue and playlist actions.

use v1vid_core::api;
use v1vid_core::model::NoticeLevel;

use crate::app::App;

impl App {
    pub(crate) fn refresh_queue(&mut self) {
        self.queue_polled_at = Some(std::time::Instant::now());
        match api::player_queue() {
            Ok(queue) => self.queue = queue,
            Err(error) => self.note_error("queue", error),
        }
    }

    pub(crate) fn refresh_playlists(&mut self) {
        match api::playlist_list() {
            Ok(playlists) => self.playlists = playlists,
            Err(error) => self.note_error("playlists", error),
        }
    }

    pub(crate) fn jump_queue(&mut self, index: usize) {
        match api::player_jump(index) {
            Ok(_) => {
                self.seeking = false;
                self.poll();
                self.refresh_queue();
            }
            Err(error) => self.note_error("jump", error),
        }
    }

    pub(crate) fn open_playlist_summary(&mut self, id: i64) {
        self.open_playlist = self.playlists.iter().find(|list| list.id == id).cloned();
        match api::playlist_get(id) {
            Ok(entries) => self.open_playlist_entries = entries,
            Err(error) => {
                self.open_playlist_entries.clear();
                self.note_error("playlist", error);
            }
        }
    }

    pub(crate) fn add_current_to(&mut self, id: i64) {
        let Some(path) = self.player.track.as_ref().map(|track| track.path.clone()) else {
            self.set_status_level(NoticeLevel::Warn, "没有正在播放的歌曲".into());
            return;
        };

        match api::playlist_add_item(id, &path) {
            Ok(_) => {
                self.add_picker_open = false;
                self.clear_status();
                self.refresh_playlists();
            }
            Err(error) => self.note_error("add to playlist", error),
        }
    }

    pub(crate) fn create_list_and_add_current(&mut self) {
        let name = self.new_list_name.trim().to_string();
        if name.is_empty() {
            self.set_status_level(NoticeLevel::Warn, "输入歌单名称".into());
            return;
        }

        match api::playlist_create(&name) {
            Ok(created) => {
                self.new_list_name.clear();
                self.add_current_to(created.id);
            }
            Err(error) => self.note_error("create playlist", error),
        }
    }

    pub(crate) fn close_playlist(&mut self) {
        self.open_playlist = None;
        self.open_playlist_entries.clear();
    }

    pub(crate) fn play_playlist(&mut self, id: i64, index: usize) {
        match api::playlist_play(id, index) {
            Ok(_) => {
                self.seeking = false;
                self.poll();
                self.refresh_queue();
            }
            Err(error) => self.note_error("playlist", error),
        }
    }

    pub(crate) fn save_queue_as_playlist(&mut self) {
        let name = self.playlist_name.trim().to_string();
        if name.is_empty() {
            self.set_status_level(NoticeLevel::Warn, "输入歌单名称".into());
            return;
        }

        match api::playlist_save_queue(&name) {
            Ok(_) => {
                self.playlist_name.clear();
                self.clear_status();
                self.refresh_playlists();
            }
            Err(error) => self.note_error("save playlist", error),
        }
    }

    pub(crate) fn delete_playlist(&mut self, id: i64) {
        match api::playlist_delete(id) {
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
            Err(error) => self.note_error("delete playlist", error),
        }
    }
}
