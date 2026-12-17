//! Library refresh, filtering and album playback actions.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use iced::Task;

use v1vid_core::api;
use v1vid_core::model::Track;
use v1vid_core::scan::ScanStatus;
use v1vid_core::variant::{SongKey, best_variant_with, quality_label};

use crate::app::{ALBUM_ROW_GAP, ALBUM_ROW_HEIGHT, ALBUM_SCROLL_ID, App, Message};
use crate::background;
use crate::library::{AlbumGroup, AlbumSongGroup, WallEffect, WallFacet, wall_groups};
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
                let mut labels = HashMap::with_capacity(tracks.len());
                for track in &tracks {
                    labels.insert(track.path.clone(), quality_label(track));
                }
                self.tracks = tracks;
                self.quality_labels = labels;
                let existing: HashSet<String> =
                    self.tracks.iter().map(|track| track.path.clone()).collect();
                self.variant_choices
                    .retain(|_, path| existing.contains(path));
                self.wall_groups = wall_groups(&self.tracks, self.wall_facet);
                self.set_status(format!("{} tracks", self.tracks.len()));
                if self.selected.is_none() && !self.tracks.is_empty() {
                    self.selected = Some(0);
                }
            }
            Err(error) => self.note_error("daemon offline", error),
        }
    }

    /// Switches the wall between album and artist emphasis.
    ///
    /// Tiles stay one-per-album in both modes, so only the order and the tile
    /// labels change; thumbnails and the album drill-down keep their keys.
    pub(crate) fn set_wall_facet(&mut self, facet: WallFacet) -> Task<Message> {
        if self.wall_facet == facet {
            return Task::none();
        }

        self.wall_facet = facet;
        crate::app::prefs::save_wall_facet(facet);
        self.wall_groups = wall_groups(&self.tracks, facet);
        self.wall_album = None;
        self.album_scroll_to = None;
        self.wall_offset = [0.0, 0.0];
        Task::none()
    }

    pub(crate) fn cycle_wall_facet(&mut self) -> Task<Message> {
        self.set_wall_facet(self.wall_facet.next())
    }

    /// Switches the optional treatment for the non-focused tiles.
    ///
    /// Duotone needs a second thumbnail, so entering that mode drops the
    /// cached artwork and rebuilds it with tones; the other modes reuse the
    /// handles that are already there.
    pub(crate) fn set_wall_effect(&mut self, effect: WallEffect) -> Task<Message> {
        if self.wall_effect == effect {
            return Task::none();
        }

        self.wall_effect = effect;
        crate::app::prefs::save_wall_effect(effect);

        if effect == WallEffect::Duotone {
            self.wall_thumbs.clear();
            self.wall_requested.clear();
            self.wall_tracks_seen = usize::MAX;
            return self.request_thumbs();
        }

        Task::none()
    }

    /// Starts a scan on the daemon, or reports the one already running. The
    /// progress and the reload are followed by `poll_scan`.
    pub(crate) fn scan(&mut self) {
        match api::library_scan() {
            Ok(status) => {
                if let Some(error) = &status.last_error {
                    self.note_error("scan failed", error);
                } else {
                    self.set_status("扫描中…".into());
                }
                // A scan already running comes back as `running = true`, so the
                // button reflects the daemon's answer rather than the click.
                self.scan_running = status.running;
                self.scan_polled_at = None;
            }
            Err(error) => self.note_error("scan failed", error),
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
            match (&status.last_error, &status.last) {
                (Some(error), _) => self.set_status_level(
                    v1vid_core::model::NoticeLevel::Error,
                    format!("扫描失败：{error}"),
                ),
                (None, Some(report)) => self.set_status(format!("扫描完成：{report}")),
                (None, None) => self.set_status("扫描完成".into()),
            }
            return self.refresh_library();
        }

        if status.running {
            self.set_status(format!(
                "扫描中：已读取 {} 个文件，入库 {} 首",
                status.current.scanned, status.current.indexed
            ));
        }
        Task::none()
    }

    pub(crate) fn request_thumbs(&mut self) -> Task<Message> {
        if self.wall_tracks_seen == self.tracks.len() {
            return Task::none();
        }
        self.wall_tracks_seen = self.tracks.len();

        let mut pending: Vec<(String, Vec<String>)> = Vec::new();

        for group in &self.wall_groups {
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
                self.wall_thumbs.insert(group.key.clone(), None);
            } else {
                pending.push((group.key.clone(), covers));
            }
        }

        if pending.is_empty() {
            return Task::none();
        }

        let with_tone = self.wall_effect == WallEffect::Duotone;
        Task::run(wall::spawn(pending, with_tone), |(key, art)| {
            Message::ThumbReady(key, art.map(|art| (art.thumb, art.tone, art.accent)))
        })
    }

    /// Albums matching the current query, borrowed from the cache.
    ///
    /// Filtering happens here, at the view layer, so the library itself is
    /// never replaced by search results. The album/artist checks use the
    /// lowercase fields cached in `AlbumGroup`; the per-track fallback
    /// lowercases the title, artist and file name only for groups that missed
    /// at the group level, so a file named differently from its tags is still
    /// findable.
    pub(crate) fn visible_groups(&self) -> Vec<&AlbumGroup> {
        let query = self.query.trim().to_lowercase();
        if query.is_empty() {
            return self.wall_groups.iter().collect();
        }

        self.wall_groups
            .iter()
            .filter(|group| {
                group.album_lower.contains(&query)
                    || group.artist_lower.contains(&query)
                    || group.indices.iter().any(|index| {
                        self.tracks
                            .get(*index)
                            .is_some_and(|track| track_matches(track, &query))
                    })
            })
            .collect()
    }

    pub(crate) fn album_tracks(&self, key: &str) -> Vec<&Track> {
        let Some(group) = self.album_group(key) else {
            return Vec::new();
        };
        group
            .songs
            .iter()
            .filter_map(|song| self.selected_song_track(song))
            .collect()
    }

    fn album_group(&self, key: &str) -> Option<&AlbumGroup> {
        self.wall_groups.iter().find(|group| group.key == key)
    }

    fn selected_song_track<'a>(&'a self, song: &AlbumSongGroup) -> Option<&'a Track> {
        if let Some(path) = self.variant_choices.get(&song.key)
            && let Some(track) = song
                .indices
                .iter()
                .filter_map(|&index| self.tracks.get(index))
                .find(|track| &track.path == path)
        {
            return Some(track);
        }
        best_variant_with(
            song.indices
                .iter()
                .filter_map(|&index| self.tracks.get(index)),
            self.quality_pref,
        )
    }

    /// Cached logical-song groups paired with their normalized keys, so the
    /// album view does not rebuild `SongKey`s on every frame.
    pub(crate) fn album_song_views<'a>(&'a self, key: &str) -> Vec<(&'a SongKey, Vec<&'a Track>)> {
        let Some(group) = self.album_group(key) else {
            return Vec::new();
        };
        group
            .songs
            .iter()
            .map(|song| {
                let variants = song
                    .indices
                    .iter()
                    .filter_map(|&index| self.tracks.get(index))
                    .collect();
                (&song.key, variants)
            })
            .collect()
    }

    /// The variant played for one logical song: a manual pick when it still
    /// exists in the group, otherwise the lossless/high-bitrate default.
    pub(crate) fn selected_variant<'a>(&self, song: &SongKey, variants: &[&'a Track]) -> &'a Track {
        if let Some(path) = self.variant_choices.get(song)
            && let Some(track) = variants.iter().copied().find(|track| &track.path == path)
        {
            return track;
        }
        best_variant_with(variants.iter().copied(), self.quality_pref)
            .expect("an album song group is never empty")
    }

    /// Cached quality badge for a track; a path from outside the loaded
    /// library falls back to formatting on demand.
    pub(crate) fn quality_label<'a>(&'a self, track: &'a Track) -> Cow<'a, str> {
        match self.quality_labels.get(&track.path) {
            Some(label) => Cow::Borrowed(label),
            None => Cow::Owned(quality_label(track)),
        }
    }

    /// Remembers the user's quality choice for the song that owns `path`.
    pub(crate) fn select_variant(&mut self, path: &str) {
        let Some(track) = self.tracks.iter().find(|track| track.path == path) else {
            return;
        };
        self.variant_choices
            .insert(SongKey::from_track(track), track.path.clone());
    }

    /// Whether the current query matches any quality variant of this song.
    pub(crate) fn variants_match_query(&self, variants: &[&Track]) -> bool {
        variants.iter().any(|track| self.track_matches_query(track))
    }

    /// Whether the current query matches this track on its own (title, artist
    /// or file name) rather than through its album or artist group. The album
    /// page uses this to highlight rows; the album/artist match alone is why
    /// the album is in the wall results, not a reason to mark every row.
    pub(crate) fn track_matches_query(&self, track: &Track) -> bool {
        let query = self.query.trim().to_lowercase();
        !query.is_empty() && track_matches(track, &query)
    }

    /// Display index of the first track-level match in the album, if any.
    pub(crate) fn album_match_index(&self, key: &str) -> Option<usize> {
        if self.query.trim().is_empty() {
            return None;
        }

        let group = self.album_group(key)?;
        group.songs.iter().position(|song| {
            song.indices
                .iter()
                .filter_map(|&index| self.tracks.get(index))
                .any(|track| self.track_matches_query(track))
        })
    }

    /// Scrolls the album track list to the row remembered when it was opened.
    ///
    /// A widget operation is applied to the tree the *previous* `view` built,
    /// so this cannot run in `OpenAlbum` itself (the wall is still on screen
    /// and there is no album scrollable yet). `OpenAlbum` schedules
    /// `Message::AlbumScroll` one short delay later, after the album page has
    /// been laid out once.
    pub(crate) fn album_scroll_task(&mut self) -> Task<Message> {
        let Some(index) = self.album_scroll_to.take() else {
            return Task::none();
        };
        if self.wall_album.is_none() {
            return Task::none();
        }

        let offset = index as f32 * (self.px(ALBUM_ROW_HEIGHT) + ALBUM_ROW_GAP);
        iced::widget::operation::scroll_to(
            iced::widget::Id::new(ALBUM_SCROLL_ID),
            iced::widget::scrollable::AbsoluteOffset {
                x: None,
                y: Some(offset),
            },
        )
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
            Err(error) => self.note_error("play", error),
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

/// Whether one track matches a lowercased search query. The file name is part
/// of the identity, so a track tagged in a different language than its file
/// name is still findable.
fn track_matches(track: &Track, query: &str) -> bool {
    track.title.to_lowercase().contains(query)
        || track.artist.to_lowercase().contains(query)
        || track.path.to_lowercase().contains(query)
        || track
            .media_path
            .as_deref()
            .is_some_and(|path| path.to_lowercase().contains(query))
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

    #[test]
    fn a_track_is_found_by_its_file_name_when_the_tags_differ() {
        let track = Track {
            path: "/music/老鹰乐队 - Hotel California.flac".into(),
            title: "Hotel California".into(),
            artist: "Eagles".into(),
            ..Track::default()
        };
        assert!(track_matches(&track, "老鹰"));
        assert!(track_matches(&track, "eagles"));
        assert!(!track_matches(&track, "加州"));
    }

    #[test]
    fn a_cue_span_is_found_by_its_media_file_name() {
        let track = Track {
            path: "/music/album.wv#cue2".into(),
            media_path: Some("/music/老鹰 - 专辑.wv".into()),
            title: "Track 2".into(),
            ..Track::default()
        };
        assert!(track_matches(&track, "老鹰"));
    }

    fn variant(path: &str, codec: &str, bitrate: u32) -> Track {
        Track {
            path: path.into(),
            title: "Song".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            codec: Some(codec.into()),
            bitrate: Some(bitrate),
            sample_rate: Some(44_100),
            ..Track::default()
        }
    }

    fn app_with_library(tracks: Vec<Track>) -> App {
        let mut app = App::default();
        app.apply_library(Ok(tracks));
        app
    }

    #[test]
    fn album_groups_variants_and_defaults_to_lossless() {
        let app = app_with_library(vec![
            variant("/music/song.mp3", "Mpeg", 320_000),
            variant("/music/song.flac", "Flac", 950_000),
        ]);

        let groups = app.album_song_views("Album");
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].1.len(), 2);

        let tracks = app.album_tracks("Album");
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].path, "/music/song.flac");
    }

    #[test]
    fn manual_variant_choice_overrides_the_default() {
        let mut app = app_with_library(vec![
            variant("/music/song.mp3", "Mpeg", 320_000),
            variant("/music/song.flac", "Flac", 950_000),
        ]);

        app.select_variant("/music/song.mp3");
        let tracks = app.album_tracks("Album");
        assert_eq!(tracks[0].path, "/music/song.mp3");
    }

    #[test]
    fn quality_preference_changes_the_default_selection() {
        crate::app::prefs::test_prefs::with_temp("quality-pref-album", || {
            let mut app = app_with_library(vec![
                variant("/music/song.mp3", "Mpeg", 320_000),
                variant("/music/song.flac", "Flac", 200_000),
            ]);

            assert_eq!(app.album_tracks("Album")[0].path, "/music/song.flac");

            app.set_quality_preference(v1vid_core::variant::QualityPreference::BitrateFirst);
            assert_eq!(app.album_tracks("Album")[0].path, "/music/song.mp3");

            app.cycle_quality_preference();
            assert_eq!(app.album_tracks("Album")[0].path, "/music/song.flac");
        });
    }

    #[test]
    fn quality_labels_are_cached_with_the_library() {
        let app = app_with_library(vec![
            variant("/music/song.mp3", "Mpeg", 320_000),
            variant("/music/song.flac", "Flac", 950_000),
        ]);

        let label = app.quality_label(&app.tracks[0]);
        assert_eq!(label.as_ref(), "MP3 44.1k 320k");
        assert!(matches!(label, Cow::Borrowed(_)));

        let outside = variant("/outside/song.flac", "Flac", 950_000);
        assert!(matches!(app.quality_label(&outside), Cow::Owned(_)));
    }
}
