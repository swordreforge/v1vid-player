//! Queue and playlist actions.

use iced::Task;

use v1vid_core::api;
use v1vid_core::model::{NoticeLevel, Track};

use crate::app::{App, Message};
use crate::background;

impl App {
    /// Fetches the player queue on a worker; the drawer keeps its previous
    /// rows until `QueueLoaded` arrives.
    pub(crate) fn refresh_queue(&mut self) -> Task<Message> {
        self.queue_polled_at = Some(std::time::Instant::now());
        if self.queue_poll_in_flight {
            self.queue_poll_pending = true;
            return Task::none();
        }
        self.queue_poll_in_flight = true;
        background::task(
            || api::player_queue().map_err(|error| error.to_string()),
            Message::QueueLoaded,
        )
    }

    pub(crate) fn apply_queue_loaded(
        &mut self,
        result: Result<Vec<Track>, String>,
    ) -> Task<Message> {
        self.queue_poll_in_flight = false;
        let follow = if std::mem::take(&mut self.queue_poll_pending) {
            self.refresh_queue()
        } else {
            Task::none()
        };
        match result {
            Ok(queue) => self.queue = queue,
            Err(error) => self.note_error("queue", error),
        }
        follow
    }

    /// Fetches the playlist list on a worker. A follow-up requested by a
    /// mutation while one is already running runs as soon as it answers.
    pub(crate) fn refresh_playlists(&mut self) -> Task<Message> {
        if self.playlists_poll_in_flight {
            self.playlists_poll_pending = true;
            return Task::none();
        }
        self.playlists_poll_in_flight = true;
        background::task(
            || api::playlist_list().map_err(|error| error.to_string()),
            Message::PlaylistsLoaded,
        )
    }

    pub(crate) fn apply_playlists_loaded(
        &mut self,
        result: Result<Vec<v1vid_core::api::PlaylistSummary>, String>,
    ) -> Task<Message> {
        self.playlists_poll_in_flight = false;
        let follow = if std::mem::take(&mut self.playlists_poll_pending) {
            self.refresh_playlists()
        } else {
            Task::none()
        };
        match result {
            Ok(playlists) => self.playlists = playlists,
            Err(error) => self.note_error("playlists", error),
        }
        follow
    }

    pub(crate) fn jump_queue(&mut self, index: usize) -> Task<Message> {
        match api::player_jump(index) {
            Ok(_) => {
                self.seeking = false;
                Task::batch([self.request_poll(), self.refresh_queue()])
            }
            Err(error) => {
                self.note_error("jump", error);
                Task::none()
            }
        }
    }

    pub(crate) fn open_playlist_summary(&mut self, id: i64) -> Task<Message> {
        self.open_playlist = self.playlists.iter().find(|list| list.id == id).cloned();
        self.open_playlist_entries.clear();
        background::task(
            move || (id, api::playlist_get(id).map_err(|error| error.to_string())),
            |(id, result)| Message::PlaylistEntriesLoaded(id, result),
        )
    }

    pub(crate) fn apply_playlist_entries(
        &mut self,
        id: i64,
        result: Result<Vec<v1vid_core::api::PlaylistEntry>, String>,
    ) {
        if self.open_playlist.as_ref().is_none_or(|list| list.id != id) {
            return;
        }
        match result {
            Ok(entries) => self.open_playlist_entries = entries,
            Err(error) => {
                self.open_playlist_entries.clear();
                self.note_error("playlist", error);
            }
        }
    }

    pub(crate) fn add_current_to(&mut self, id: i64) -> Task<Message> {
        let Some(path) = self.player.track.as_ref().map(|track| track.path.clone()) else {
            self.set_status_level(NoticeLevel::Warn, "没有正在播放的歌曲".into());
            return Task::none();
        };

        match api::playlist_add_item(id, &path) {
            Ok(_) => {
                self.add_picker_open = false;
                self.clear_status();
                self.refresh_playlists()
            }
            Err(error) => {
                self.note_error("add to playlist", error);
                Task::none()
            }
        }
    }

    pub(crate) fn create_list_and_add_current(&mut self) -> Task<Message> {
        let name = self.new_list_name.trim().to_string();
        if name.is_empty() {
            self.set_status_level(NoticeLevel::Warn, "输入歌单名称".into());
            return Task::none();
        }

        match api::playlist_create(&name) {
            Ok(created) => {
                self.new_list_name.clear();
                self.add_current_to(created.id)
            }
            Err(error) => {
                self.note_error("create playlist", error);
                Task::none()
            }
        }
    }

    pub(crate) fn close_playlist(&mut self) {
        self.open_playlist = None;
        self.open_playlist_entries.clear();
    }

    pub(crate) fn play_playlist(&mut self, id: i64, index: usize) -> Task<Message> {
        match api::playlist_play(id, index) {
            Ok(_) => {
                self.seeking = false;
                Task::batch([self.request_poll(), self.refresh_queue()])
            }
            Err(error) => {
                self.note_error("playlist", error);
                Task::none()
            }
        }
    }

    pub(crate) fn save_queue_as_playlist(&mut self) -> Task<Message> {
        let name = self.playlist_name.trim().to_string();
        if name.is_empty() {
            self.set_status_level(NoticeLevel::Warn, "输入歌单名称".into());
            return Task::none();
        }

        match api::playlist_save_queue(&name) {
            Ok(_) => {
                self.playlist_name.clear();
                self.clear_status();
                self.refresh_playlists()
            }
            Err(error) => {
                self.note_error("save playlist", error);
                Task::none()
            }
        }
    }

    pub(crate) fn delete_playlist(&mut self, id: i64) -> Task<Message> {
        match api::playlist_delete(id) {
            Ok(_) => {
                if self
                    .open_playlist
                    .as_ref()
                    .is_some_and(|list| list.id == id)
                {
                    self.close_playlist();
                }
                self.refresh_playlists()
            }
            Err(error) => {
                self.note_error("delete playlist", error);
                Task::none()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_snapshot_is_applied_after_the_worker_answers() {
        let mut app = App {
            queue_poll_in_flight: true,
            ..App::default()
        };

        let _ = app.apply_queue_loaded(Ok(vec![Track::default()]));

        assert!(!app.queue_poll_in_flight);
        assert_eq!(app.queue.len(), 1);
    }

    #[test]
    fn playlist_entries_for_a_closed_playlist_are_ignored() {
        let mut app = App::default();

        app.apply_playlist_entries(7, Err("gone".into()));

        assert_eq!(app.status_level, NoticeLevel::Info);
        assert!(app.open_playlist_entries.is_empty());
    }
}
