//! Library refresh, filtering and album playback actions.

use iced::Task;
use serde_json::json;

use v1vid_core::model::Track;

use super::super::{App, Message};
use crate::ipc;
use crate::library::{AlbumGroup, album_groups};
use crate::wall;

impl App {
    pub(crate) fn refresh(&mut self) {
        match ipc::get::<Vec<Track>>("library.list", json!({})) {
            Ok(tracks) => {
                self.tracks = tracks;
                self.status = format!("{} tracks", self.tracks.len());
                if self.selected.is_none() && !self.tracks.is_empty() {
                    self.selected = Some(0);
                }
            }
            Err(error) => self.status = format!("daemon offline: {error}"),
        }
    }

    pub(crate) fn scan(&mut self) {
        match ipc::request("library.scan", json!({})) {
            Ok(report) => {
                self.status = format!("scan: {report}");
                self.refresh();
            }
            Err(error) => self.status = format!("scan failed: {error}"),
        }
    }

    pub(crate) fn request_thumbs(&mut self) -> Task<Message> {
        if self.wall_tracks_seen == self.tracks.len() {
            return Task::none();
        }
        self.wall_tracks_seen = self.tracks.len();

        let mut pending: Vec<(String, Vec<String>)> = Vec::new();

        for group in album_groups(&self.tracks) {
            if self.wall_requested.contains(&group.key) {
                continue;
            }
            self.wall_requested.insert(group.key.clone());

            let mut covers: Vec<String> = Vec::new();
            for index in &group.indices {
                if let Some(cover) = self.tracks.get(*index).and_then(|t| t.cover_path.clone())
                    && !covers.contains(&cover)
                {
                    covers.push(cover);
                }
            }

            if covers.is_empty() {
                self.wall_thumbs.insert(group.key, None);
            } else {
                pending.push((group.key, covers));
            }
        }

        if pending.is_empty() {
            return Task::none();
        }

        Task::run(wall::spawn(pending), |(key, thumb)| {
            Message::ThumbReady(key, thumb)
        })
    }

    /// Keeps only the albums matching the current query.
    ///
    /// Filtering happens here, at the view layer, so the library itself is
    /// never replaced by search results.
    pub(crate) fn filtered_groups(&self, groups: Vec<AlbumGroup>) -> Vec<AlbumGroup> {
        let query = self.query.trim().to_lowercase();
        if query.is_empty() {
            return groups;
        }

        groups
            .into_iter()
            .filter(|group| {
                group.album.to_lowercase().contains(&query)
                    || group.artist.to_lowercase().contains(&query)
                    || group.indices.iter().any(|index| {
                        self.tracks.get(*index).is_some_and(|track| {
                            track.title.to_lowercase().contains(&query)
                                || track.artist.to_lowercase().contains(&query)
                        })
                    })
            })
            .collect()
    }

    pub(crate) fn album_tracks(&self, key: &str) -> Vec<&Track> {
        let mut tracks: Vec<&Track> = album_groups(&self.tracks)
            .into_iter()
            .find(|group| group.key == key)
            .map(|group| {
                group
                    .indices
                    .iter()
                    .filter_map(|index| self.tracks.get(*index))
                    .collect()
            })
            .unwrap_or_default();

        tracks.sort_by_key(|track| (track.disc_no.unwrap_or(0), track.track_no.unwrap_or(0)));
        tracks
    }

    pub(crate) fn play_album(&mut self, key: &str, start: usize) {
        let paths: Vec<String> = self
            .album_tracks(key)
            .iter()
            .map(|track| track.path.clone())
            .collect();

        if paths.is_empty() {
            return;
        }

        match ipc::request(
            "player.play_queue",
            json!({ "paths": paths, "index": start.min(paths.len() - 1) }),
        ) {
            Ok(_) => {
                self.seeking = false;
                self.poll();
            }
            Err(error) => self.status = format!("play: {error}"),
        }
    }

    pub(crate) fn playing_album(&self) -> Option<String> {
        let track = self.player.track.as_ref()?;

        Some(if track.album.trim().is_empty() {
            "未知专辑".to_string()
        } else {
            track.album.clone()
        })
    }
}
