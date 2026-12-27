//! Album rows, quality variants, lyrics/vocal filters and album playback.

use std::borrow::Cow;
use std::collections::HashMap;

use iced::Task;

use v1vid_core::api::{LibraryRow, VocalClass};
use v1vid_core::variant::{SongKey, TrackInfo, compare_quality, is_lossless, quality_label};

use crate::app::ipc_queue::ControlCommand;
use crate::app::{ALBUM_ROW_GAP, ALBUM_ROW_HEIGHT, ALBUM_SCROLL_ID, App, Message, format_ms};
use crate::library::{AlbumGroup, AlbumSongGroup, VocalFilter};
use crate::wall;

use super::sync::track_matches;

/// Song-level classification counts for one album. Quality variants are
/// counted once through the selected logical song row.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct AlbumVocalCounts {
    pub(crate) vocal: usize,
    pub(crate) instrumental: usize,
    pub(crate) unknown: usize,
    pub(crate) unclassified: usize,
}

impl App {
    /// Selected rows for the album page under the active vocal filter, in
    /// disc/track order. Used by "play all" and row playback so hidden rows
    /// are not queued.
    pub(crate) fn album_tracks(&self, key: &str) -> Vec<LibraryRow<'_>> {
        let Some(group) = self.album_group(key) else {
            return Vec::new();
        };
        self.album_visible_song_positions(group)
            .into_iter()
            .filter_map(|position| self.selected_song_row(&group.songs[position]))
            .collect()
    }

    pub(crate) fn album_group(&self, key: &str) -> Option<&AlbumGroup> {
        self.wall_groups.iter().find(|group| group.key == key)
    }

    /// Resolves the manually chosen variant or ranks the logical song's
    /// variants using the current quality preference.
    fn selected_variant_index(&self, song: &AlbumSongGroup) -> Option<usize> {
        if let Some(path) = self.variant_choices.get(&song.key)
            && let Some(index) = song.indices.iter().copied().find(|&index| {
                self.tracks
                    .row(index)
                    .is_some_and(|track| track.path() == path)
            })
        {
            return Some(index);
        }

        let mut best: Option<(usize, LibraryRow<'_>)> = None;
        for &index in &song.indices {
            let Some(track) = self.tracks.row(index) else {
                continue;
            };
            if best.is_none_or(|(_, current)| {
                compare_quality(&track, &current, self.quality_pref) == std::cmp::Ordering::Greater
            }) {
                best = Some((index, track));
            }
        }
        best.map(|(index, _)| index)
    }

    pub(crate) fn selected_song_row(&self, song: &AlbumSongGroup) -> Option<LibraryRow<'_>> {
        self.selected_variant_index(song)
            .and_then(|index| self.tracks.row(index))
    }

    /// Classification entry for a track path, if classification has a row.
    pub(crate) fn vocal_entry(&self, path: &str) -> Option<&v1vid_core::api::VocalEntry> {
        self.vocal_derived.entry(path)
    }

    /// Vocal class counts for one album's logical songs, using the same
    /// selected variant as the album page's filter. Verdicts are song-level,
    /// so a quality variant does not add a second song.
    pub(crate) fn album_vocal_counts(&self, group: &AlbumGroup) -> AlbumVocalCounts {
        let mut counts = AlbumVocalCounts::default();
        for song in &group.songs {
            let Some(row) = self.selected_song_row(song) else {
                continue;
            };
            match self.vocal_derived.entry(row.path()) {
                None => counts.unclassified += 1,
                Some(entry) => match entry.class {
                    VocalClass::Vocal => counts.vocal += 1,
                    VocalClass::Instrumental => counts.instrumental += 1,
                    VocalClass::Unknown => counts.unknown += 1,
                },
            }
        }
        counts
    }

    /// Total duration of the logical songs in an album, using the same
    /// selected quality variant as album playback.
    pub(crate) fn album_duration_ms(&self, group: &AlbumGroup) -> u64 {
        group
            .songs
            .iter()
            .filter_map(|song| self.selected_song_row(song))
            .map(|track| track.duration_ms())
            .sum()
    }

    /// Counts active and invalid album-reference rows among the selected
    /// logical songs. CUE rows and ordinary files are excluded.
    pub(crate) fn album_reference_counts(&self, group: &AlbumGroup) -> [usize; 2] {
        let mut counts = [0usize; 2];
        for song in &group.songs {
            let Some(row) = self.selected_song_row(song) else {
                continue;
            };
            if !row.is_reference() {
                continue;
            }
            if row.is_reference_active() {
                counts[0] += 1;
            } else {
                counts[1] += 1;
            }
        }
        counts
    }

    /// Audio-quality histogram across every file in the album. Lossless
    /// labels omit bitrate because FLAC/APE/WavPack bitrates vary per track
    /// even when codec and sample rate match; lossy labels keep it.
    pub(crate) fn album_quality_counts(&self, group: &AlbumGroup) -> Vec<(String, usize)> {
        let mut counts: HashMap<String, usize> = HashMap::new();
        for &index in &group.indices {
            let Some(row) = self.tracks.row(index) else {
                continue;
            };
            let mut label = self.quality_label(&row).into_owned();
            if is_lossless(&row)
                && let Some(bitrate) = row.bitrate().filter(|rate| *rate > 0)
            {
                let suffix = format!(" {bitrate}k");
                if let Some(length) = label.strip_suffix(&suffix).map(str::len) {
                    label.truncate(length);
                }
            }
            *counts.entry(label).or_default() += 1;
        }

        let mut quality: Vec<(String, usize)> = counts.into_iter().collect();
        quality.sort_by(|(left_label, left_count), (right_label, right_count)| {
            right_count
                .cmp(left_count)
                .then_with(|| left_label.cmp(right_label))
        });
        quality
    }

    /// Whether a single album song (its selected quality variant) passes the
    /// session-only vocal filter.
    pub(crate) fn song_matches_vocal_filter(&self, song: &AlbumSongGroup) -> bool {
        if self.vocal_filter == VocalFilter::All {
            return true;
        }
        self.selected_song_row(song).is_some_and(|track| {
            self.vocal_filter
                .matches(self.vocal_derived.class_of(track.path()))
        })
    }

    /// Positions into `album.songs` that pass the active vocal filter, in
    /// display order. `All` is the identity and does not allocate per-song
    /// filter checks.
    pub(crate) fn album_visible_song_positions(&self, album: &AlbumGroup) -> Vec<usize> {
        if self.vocal_filter == VocalFilter::All {
            return (0..album.songs.len()).collect();
        }
        album
            .songs
            .iter()
            .enumerate()
            .filter_map(|(position, song)| self.song_matches_vocal_filter(song).then_some(position))
            .collect()
    }

    /// Cached logical-song groups paired with their normalized keys. Used by
    /// the grouping tests; the album view iterates the cached groups directly
    /// without building a per-frame `Vec<LibraryRow>` for every song.
    #[cfg(test)]
    pub(crate) fn album_song_views(&self, key: &str) -> Vec<(&SongKey, Vec<LibraryRow<'_>>)> {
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
                    .filter_map(|&index| self.tracks.row(index))
                    .collect();
                (&song.key, variants)
            })
            .collect()
    }

    /// Cached quality badge for a track or snapshot row; a path from outside
    /// the loaded library falls back to formatting on demand.
    pub(crate) fn quality_label<'a, T: TrackInfo + ?Sized>(&'a self, track: &T) -> Cow<'a, str> {
        match self.quality_labels.get(track.path()) {
            Some(label) => Cow::Borrowed(label),
            None => Cow::Owned(quality_label(track)),
        }
    }

    /// Cached formatted duration for a track or snapshot row, mirroring
    /// `quality_label`.
    pub(crate) fn duration_label<'a, T: TrackInfo + ?Sized>(&'a self, track: &T) -> Cow<'a, str> {
        match self.duration_labels.get(track.path()) {
            Some(label) => Cow::Borrowed(label),
            None => Cow::Owned(format_ms(track.duration_ms())),
        }
    }

    /// Remembers the user's quality choice for the song that owns `path`.
    #[cfg(test)]
    pub(crate) fn select_variant(&mut self, path: &str) {
        let Some((key, selected_path)) =
            self.tracks
                .rows()
                .find(|track| track.path() == path)
                .map(|track| {
                    (
                        SongKey::from_fields(track.title(), track.artist(), track.album()),
                        track.path().to_owned(),
                    )
                })
        else {
            return;
        };
        self.variant_choices.insert(key, selected_path);
    }

    /// Chooses a variant by its index in the loaded library; the album page
    /// uses this so its chips do not clone a path on every frame.
    pub(crate) fn select_variant_index(&mut self, index: usize) {
        let Some((key, path)) = self.tracks.row(index).map(|track| {
            (
                SongKey::from_fields(track.title(), track.artist(), track.album()),
                track.path().to_owned(),
            )
        }) else {
            return;
        };
        self.variant_choices.insert(key, path);
    }

    /// Plays the album detail page currently open at the given row.
    pub(crate) fn play_open_album(&mut self, start: usize) -> Task<Message> {
        let Some(key) = self.wall_album.clone() else {
            return Task::none();
        };
        self.play_album(&key, start)
    }

    /// Whether the current query matches any quality variant of this song.
    pub(crate) fn song_matches_query(&self, song: &AlbumSongGroup) -> bool {
        if self.query_lower.is_empty() {
            return false;
        }
        song.indices.iter().any(|&index| {
            self.tracks
                .row(index)
                .is_some_and(|track| track_matches(track, &self.query_lower))
        })
    }

    /// Display index (after the vocal filter) of the first track-level match
    /// in the album, if any.
    pub(crate) fn album_match_index(&self, key: &str) -> Option<usize> {
        if self.query.trim().is_empty() {
            return None;
        }

        let group = self.album_group(key)?;
        let positions = self.album_visible_song_positions(group);
        positions
            .into_iter()
            .enumerate()
            .find_map(|(display, position)| {
                self.song_matches_query(&group.songs[position])
                    .then_some(display)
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

    pub(crate) fn play_album(&mut self, key: &str, start: usize) -> Task<Message> {
        let paths: Vec<String> = self
            .album_tracks(key)
            .into_iter()
            .map(|track| track.path().to_owned())
            .collect();

        if paths.is_empty() {
            return Task::none();
        }

        let index = start.min(paths.len() - 1);
        self.enqueue_control(ControlCommand::PlayQueue {
            paths,
            index,
            clear_status: false,
        });
        Task::none()
    }

    pub(crate) fn playing_album(&self) -> Option<String> {
        let track = self.player.track.as_ref()?;

        Some(if track.album.trim().is_empty() {
            "未知专辑".to_string()
        } else {
            track.album.clone()
        })
    }

    /// Centers the album tile of the current playing track on the wall.
    ///
    /// The wall is an infinite wrapped canvas rather than a scrollable, so
    /// locating a tile means choosing the pan offset whose wrapped origin puts
    /// the placement at the middle of the current viewport. The active search
    /// and vocal filter are left alone: a hidden album produces a warning
    /// instead of silently changing what the user is browsing.
    pub(crate) fn locate_playing_album(&mut self) -> Task<Message> {
        let Some(album) = self.playing_album() else {
            self.set_status_level(
                v1vid_core::model::NoticeLevel::Warn,
                "当前没有正在播放的歌曲".into(),
            );
            return Task::none();
        };

        let Some(group_index) = self.wall_groups.iter().position(|group| group.key == album) else {
            self.set_status_level(
                v1vid_core::model::NoticeLevel::Warn,
                format!("曲库中找不到正在播放的专辑：{album}"),
            );
            return Task::none();
        };

        let Some(position) = self
            .visible_indices
            .iter()
            .position(|&index| index == group_index)
        else {
            self.set_status_level(
                v1vid_core::model::NoticeLevel::Warn,
                format!("当前搜索或筛选下看不到正在播放的专辑：{album}"),
            );
            return Task::none();
        };

        let Some(placement) = self.wall_placements.get(position).copied() else {
            return Task::none();
        };

        let [width, height] = self.wall_size;
        let total = self.wall_total_height;
        if !(width.is_finite() && height.is_finite() && total.is_finite())
            || width < 1.0
            || height < 1.0
            || total <= 0.0
        {
            return Task::none();
        }

        let period_x = width.max(1.0);
        let period_y = total + wall::WALL_GAP;
        let wraps_y = period_y > height;
        let target_x = (width - placement.width) * 0.5;
        let target_y = (height - placement.height) * 0.5;

        self.wall_offset = [
            crate::library::wrap(target_x - placement.x, period_x),
            if wraps_y {
                crate::library::wrap(target_y - placement.y, period_y)
            } else {
                0.0
            },
        ];
        self.wall_warm_dirty = true;
        self.wall_hover = None;
        self.wall_info = None;
        self.wall_dragging = false;
        self.wall_moved = 0.0;
        self.clear_status();
        Task::none()
    }
}
