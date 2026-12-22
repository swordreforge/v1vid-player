//! Queue and playlist actions.

use iced::Task;

use std::sync::Arc;

use v1vid_core::api::{self, LibrarySnapshot, PlaylistSnapshot};
use v1vid_core::model::NoticeLevel;

use crate::app::ipc_queue::ControlCommand;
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
            || {
                api::player_queue()
                    .map(Arc::new)
                    .map_err(|error| error.to_string())
            },
            Message::QueueLoaded,
        )
    }

    pub(crate) fn apply_queue_loaded(
        &mut self,
        result: Result<Arc<LibrarySnapshot>, String>,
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
        self.enqueue_control(ControlCommand::JumpQueue(index));
        Task::none()
    }

    pub(crate) fn open_playlist_summary(&mut self, id: i64) -> Task<Message> {
        self.open_playlist = self.playlists.iter().find(|list| list.id == id).cloned();
        self.open_playlist_entries = Arc::new(PlaylistSnapshot::default());
        background::task(
            move || {
                (
                    id,
                    api::playlist_get(id)
                        .map(Arc::new)
                        .map_err(|error| error.to_string()),
                )
            },
            |(id, result)| Message::PlaylistEntriesLoaded(id, result),
        )
    }

    pub(crate) fn apply_playlist_entries(
        &mut self,
        id: i64,
        result: Result<Arc<PlaylistSnapshot>, String>,
    ) {
        if self.open_playlist.as_ref().is_none_or(|list| list.id != id) {
            return;
        }
        match result {
            Ok(entries) => self.open_playlist_entries = entries,
            Err(error) => {
                self.open_playlist_entries = Arc::new(PlaylistSnapshot::default());
                self.note_error("playlist", error);
            }
        }
    }

    pub(crate) fn add_current_to(&mut self, id: i64) -> Task<Message> {
        let Some(path) = self.player.track.as_ref().map(|track| track.path.clone()) else {
            self.set_status_level(NoticeLevel::Warn, "没有正在播放的歌曲".into());
            return Task::none();
        };

        self.enqueue_control(ControlCommand::PlaylistAddCurrent { id, path });
        Task::none()
    }

    pub(crate) fn create_list_and_add_current(&mut self) -> Task<Message> {
        let name = self.new_list_name.trim().to_string();
        if name.is_empty() {
            self.set_status_level(NoticeLevel::Warn, "输入歌单名称".into());
            return Task::none();
        }

        let track_path = self.player.track.as_ref().map(|track| track.path.clone());
        self.enqueue_control(ControlCommand::PlaylistCreateAndAdd { name, track_path });
        Task::none()
    }

    pub(crate) fn close_playlist(&mut self) {
        self.open_playlist = None;
        self.open_playlist_entries = Arc::new(PlaylistSnapshot::default());
    }

    pub(crate) fn play_playlist(&mut self, id: i64, index: usize) -> Task<Message> {
        self.enqueue_control(ControlCommand::PlayPlaylist { id, index });
        Task::none()
    }

    pub(crate) fn save_queue_as_playlist(&mut self) -> Task<Message> {
        let name = self.playlist_name.trim().to_string();
        if name.is_empty() {
            self.set_status_level(NoticeLevel::Warn, "输入歌单名称".into());
            return Task::none();
        }

        self.enqueue_control(ControlCommand::PlaylistSaveQueue(name));
        Task::none()
    }

    pub(crate) fn delete_playlist(&mut self, id: i64) -> Task<Message> {
        self.enqueue_control(ControlCommand::PlaylistDelete(id));
        Task::none()
    }

    pub(crate) fn remove_playlist_item(&mut self, id: i64, path: String) {
        self.enqueue_control(ControlCommand::PlaylistRemoveItem { id, path });
    }

    pub(crate) fn confirm_drawer_new_list(&mut self) {
        let name = self.drawer_new_name.trim().to_string();
        if name.is_empty() {
            self.status = "输入歌单名称".into();
        } else {
            self.enqueue_control(ControlCommand::DrawerPlaylistCreate(name));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use v1vid_core::model::Track;

    #[test]
    fn queue_snapshot_is_applied_after_the_worker_answers() {
        let mut app = App {
            queue_poll_in_flight: true,
            ..App::default()
        };

        let _ = app.apply_queue_loaded(Ok(Arc::new(LibrarySnapshot::from_tracks(vec![
            Track::default(),
        ]))));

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
