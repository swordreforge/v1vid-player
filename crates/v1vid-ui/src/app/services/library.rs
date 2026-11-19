//! Library refresh, filtering and album playback actions.

use std::time::{Duration, Instant};

use iced::Task;

use v1vid_core::api;
use v1vid_core::model::Track;
use v1vid_core::scan::ScanStatus;

use super::super::{App, Message};
use crate::background;
use crate::library::{AlbumGroup, album_groups};
use crate::wall;

/// How often the UI asks the daemon about a running scan.
const SCAN_POLL: Duration = Duration::from_secs(2);

/// A scan has finished since the last look: the generation moved on and nothing
/// is running any more.
fn scan_finished(seen: Option<u64>, status: &ScanStatus) -> bool {
    !status.running && seen.is_some_and(|seen| status.generation > seen)
}

impl App {
    /// Reloads the track list on a worker; the result arrives as
    /// `Message::LibraryLoaded`.
    pub(crate) fn refresh_library(&mut self) -> Task<Message> {
        background::task(
            || api::library_list().map_err(|error| error.to_string()),
            Message::LibraryLoaded,
        )
    }

    pub(crate) fn apply_library(&mut self, result: Result<Vec<Track>, String>) {
        match result {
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

    /// Starts a scan on the daemon, or reports the one already running. The
    /// progress and the reload are followed by `poll_scan`.
    pub(crate) fn scan(&mut self) {
        match api::library_scan() {
            Ok(status) => {
                if let Some(error) = &status.last_error {
                    self.status = format!("scan failed: {error}");
                } else {
                    self.status = "扫描中…".into();
                }
                // A scan already running comes back as `running = true`, so the
                // button reflects the daemon's answer rather than the click.
                self.scan_running = status.running;
                self.scan_polled_at = None;
            }
            Err(error) => self.status = format!("scan failed: {error}"),
        }
    }

    /// Follows the library scan: shows its progress and reloads the tracks once
    /// it has finished. Asked every few seconds, not on every tick.
    pub(crate) fn poll_scan(&mut self) -> Task<Message> {
        let due = self
            .scan_polled_at
            .is_none_or(|at| at.elapsed() >= SCAN_POLL);
        if !due {
            return Task::none();
        }
        self.scan_polled_at = Some(Instant::now());

        let Ok(status) = api::library_scan_status() else {
            // The daemon stopped answering; leaving the flag set would strand
            // the button on "扫描中" until the next successful start.
            self.scan_running = false;
            return Task::none();
        };
        let finished = scan_finished(self.scan_generation, &status);
        self.scan_generation = Some(status.generation);
        self.scan_running = status.running;

        if finished {
            self.status = match (&status.last_error, &status.last) {
                (Some(error), _) => format!("扫描失败：{error}"),
                (None, Some(report)) => format!("扫描完成：{report}"),
                (None, None) => "扫描完成".into(),
            };
            return self.refresh_library();
        }

        if status.running {
            self.status = format!(
                "扫描中：已读取 {} 个文件，入库 {} 首",
                status.current.scanned, status.current.indexed
            );
        }
        Task::none()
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

        match api::player_play_queue(&paths, start.min(paths.len() - 1)) {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn status(running: bool, generation: u64) -> ScanStatus {
        ScanStatus {
            running,
            generation,
            ..ScanStatus::default()
        }
    }

    #[test]
    fn a_finished_scan_is_seen_once_its_generation_moves() {
        assert!(scan_finished(Some(1), &status(false, 2)));
        assert!(!scan_finished(Some(2), &status(false, 2)));
        assert!(!scan_finished(Some(1), &status(true, 2)));
    }

    #[test]
    fn the_first_look_does_not_count_as_a_finished_scan() {
        assert!(!scan_finished(None, &status(false, 5)));
    }
}
