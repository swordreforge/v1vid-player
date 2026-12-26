//! Library refresh, filtering and album playback actions.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use iced::Task;

use v1vid_core::api::{self, LibraryRow, LibrarySnapshot, LibrarySync};
use v1vid_core::scan::ScanStatus;
use v1vid_core::variant::{SongKey, TrackInfo, compare_quality, quality_label};

use crate::app::ipc_queue::ControlCommand;
use crate::app::{
    ALBUM_ROW_GAP, ALBUM_ROW_HEIGHT, ALBUM_SCROLL_ID, App, Message, View, WallArt, format_ms,
};
use crate::background;
use crate::library::{
    AlbumGroup, AlbumSongGroup, VocalFilter, WallEffect, WallFacet, sort_wall_groups, wall_groups,
};
use crate::wall;

/// How often the UI asks the daemon about a running scan.
const SCAN_POLL: Duration = Duration::from_secs(2);
/// How often to look for a scan started elsewhere while none is known to run.
/// A scan triggered from this window is reported by its command immediately;
/// this slower poll only catches `ctl scan` or another client.
const SCAN_IDLE_POLL: Duration = Duration::from_secs(30);

/// Extra distance around the visible wall whose textures are kept warm.
const WALL_PREWARM_MARGIN: f32 = 360.0;
/// Upper bound on warm albums (visible tiles are always included) so holding
/// GPU textures for a huge library cannot grow without limit.
const WALL_WARM_LIMIT: usize = 32;

/// A scan has finished since the last look: the generation moved on and nothing
/// is running any more.
fn scan_finished(seen: Option<u64>, status: &ScanStatus) -> bool {
    !status.running && seen.is_some_and(|seen| status.generation > seen)
}

/// Per-row label caches and grouped album data derived off the UI thread.
#[derive(Debug, Clone)]
pub(crate) struct LibraryDerived {
    pub(crate) quality_labels: HashMap<String, String>,
    pub(crate) duration_labels: HashMap<String, String>,
    pub(crate) wall_groups: Vec<AlbumGroup>,
    pub(crate) facet: WallFacet,
    pub(crate) summary: String,
}

/// Result prepared on a background worker: either an empty delta carrying only
/// the new revision, or a replaced/merged snapshot plus its derived caches.
#[derive(Debug, Clone)]
pub struct LibraryPrepared {
    pub(crate) revision: u64,
    pub(crate) tracks: Option<Arc<LibrarySnapshot>>,
    pub(crate) derived: Option<LibraryDerived>,
}

fn derive_library(tracks: &LibrarySnapshot, facet: WallFacet) -> LibraryDerived {
    let mut quality_labels = HashMap::with_capacity(tracks.len());
    let mut duration_labels = HashMap::with_capacity(tracks.len());
    for track in tracks.rows() {
        quality_labels.insert(track.path().to_owned(), quality_label(&track));
        duration_labels.insert(track.path().to_owned(), format_ms(track.duration_ms()));
    }
    let wall_groups = wall_groups(tracks, facet);
    let summary = format!("{} 首 · {} 专辑", tracks.len(), wall_groups.len());
    LibraryDerived {
        quality_labels,
        duration_labels,
        wall_groups,
        facet,
        summary,
    }
}

/// Applies a sync answer to the previous snapshot and derives UI caches. Runs
/// on the background worker so the UI thread only swaps the finished values.
pub(crate) fn prepare_library(
    sync: LibrarySync,
    current: &LibrarySnapshot,
    facet: WallFacet,
) -> LibraryPrepared {
    let LibrarySync {
        revision,
        full,
        snapshot,
        removed,
    } = sync;
    let changed = full || snapshot.is_some() || !removed.is_empty();
    if !changed {
        return LibraryPrepared {
            revision,
            tracks: None,
            derived: None,
        };
    }

    let tracks = if full {
        Arc::new(snapshot.unwrap_or_default())
    } else {
        let mut merged = current.clone();
        merged.merge_delta(snapshot.unwrap_or_default(), &removed);
        Arc::new(merged)
    };
    let derived = derive_library(&tracks, facet);
    LibraryPrepared {
        revision,
        tracks: Some(tracks),
        derived: Some(derived),
    }
}

impl App {
    /// Reloads the track list on a worker; the result arrives as
    /// `Message::LibraryLoaded`. Overlapping requests are coalesced into one
    /// follow-up so an older delta cannot overwrite a newer revision.
    pub(crate) fn refresh_library(&mut self) -> Task<Message> {
        if self.library_refresh_in_flight {
            self.library_refresh_pending = true;
            return Task::none();
        }
        self.library_refresh_in_flight = true;
        let since_revision = self.library_revision;
        let facet = self.wall_facet;
        let current = Arc::clone(&self.tracks);
        background::task(
            move || {
                api::library_sync(since_revision)
                    .map(|sync| prepare_library(sync, &current, facet))
                    .map_err(|error| error.to_string())
            },
            Message::LibraryLoaded,
        )
    }

    pub(crate) fn apply_library(
        &mut self,
        result: Result<LibraryPrepared, String>,
    ) -> Task<Message> {
        self.library_refresh_in_flight = false;

        match result {
            Ok(prepared) => {
                let selected_path = self
                    .selected
                    .and_then(|index| self.tracks.row(index).map(|row| row.path().to_owned()));
                self.library_revision = prepared.revision;
                if let Some(tracks) = prepared.tracks {
                    self.tracks = tracks;
                }
                if let Some(derived) = prepared.derived {
                    let LibraryDerived {
                        quality_labels,
                        duration_labels,
                        wall_groups: groups,
                        facet,
                        summary,
                    } = derived;
                    self.quality_labels = quality_labels;
                    self.duration_labels = duration_labels;
                    self.wall_groups = if facet == self.wall_facet {
                        groups
                    } else {
                        // The user changed the grouping while the refresh ran;
                        // re-sort the already-grouped albums for the new facet.
                        sort_wall_groups(groups, self.wall_facet)
                    };
                    self.library_summary = summary;
                    if !self.variant_choices.is_empty() {
                        let existing: HashSet<&str> =
                            self.tracks.rows().map(|track| track.path()).collect();
                        self.variant_choices
                            .retain(|_, path| existing.contains(path.as_str()));
                    }
                    self.selected = selected_path
                        .and_then(|path| self.tracks.rows().position(|row| row.path() == path))
                        .or_else(|| (!self.tracks.is_empty()).then_some(0));
                    if self
                        .wall_album
                        .as_deref()
                        .is_some_and(|key| !self.wall_groups.iter().any(|group| group.key == key))
                    {
                        self.wall_album = None;
                        self.album_scroll_to = None;
                    }
                    self.refresh_wall_view();
                    self.set_status(format!("{} tracks", self.tracks.len()));
                }
            }
            Err(error) => self.note_error("曲库加载失败", error),
        }

        if std::mem::take(&mut self.library_refresh_pending) {
            self.refresh_library()
        } else {
            Task::none()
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
        self.wall_groups = sort_wall_groups(std::mem::take(&mut self.wall_groups), facet);
        self.refresh_wall_view();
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
            self.wall_warm.clear();
            self.wall_tracks_seen = usize::MAX;
            return self.request_thumbs();
        }

        Task::none()
    }

    /// Starts a scan on a worker, then reports the result as `ScanStarted`.
    /// The progress and reload are followed by `poll_scan`.
    pub(crate) fn scan(&mut self) -> Task<Message> {
        background::task(
            || api::library_scan().map_err(|error| error.to_string()),
            Message::ScanStarted,
        )
    }

    pub(crate) fn apply_scan_started(&mut self, result: Result<ScanStatus, String>) {
        match result {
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

    /// Follows the library scan on a worker: shows progress and reloads the
    /// tracks once it has finished. Asked every few seconds, not on every tick.
    pub(crate) fn poll_scan(&mut self) -> Task<Message> {
        if self.scan_poll_in_flight {
            return Task::none();
        }
        let interval = if self.scan_running {
            SCAN_POLL
        } else {
            SCAN_IDLE_POLL
        };
        let due = self
            .scan_polled_at
            .is_none_or(|at| at.elapsed() >= interval);
        if !due {
            return Task::none();
        }
        self.scan_polled_at = Some(Instant::now());
        self.scan_poll_in_flight = true;

        background::task(
            || api::library_scan_status().map_err(|error| error.to_string()),
            Message::ScanPolled,
        )
    }

    /// Applies one background scan-status answer.
    pub(crate) fn apply_scan_polled(
        &mut self,
        result: Result<ScanStatus, String>,
    ) -> Task<Message> {
        self.scan_poll_in_flight = false;
        let Ok(status) = result else {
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
        self.wall_warm_dirty = true;

        let mut pending: Vec<(Arc<str>, Arc<[String]>)> = Vec::new();
        let with_tone = self.wall_effect == WallEffect::Duotone;

        for group in &self.wall_groups {
            if self.wall_requested.contains(group.key.as_str()) {
                continue;
            }
            // One shared key allocation serves the requested set, the wall
            // map and the worker message instead of cloning three strings.
            let key: Arc<str> = Arc::from(group.key.as_str());
            self.wall_requested.insert(key.clone());

            let mut covers: Vec<String> = Vec::new();
            for index in &group.indices {
                if let Some(cover) = self
                    .tracks
                    .row(*index)
                    .and_then(|track| track.cover_path().map(str::to_owned))
                    && !covers.contains(&cover)
                {
                    covers.push(cover);
                }
            }

            if covers.is_empty() {
                self.wall_thumbs.insert(key, None);
            } else if let Some(cached) = wall::cached_thumb_for(&covers, with_tone) {
                // Cached thumbnails are available immediately: put them in the
                // wall before the first paint instead of making a cold start
                // wait for a worker round trip.
                self.wall_thumbs.insert(
                    key,
                    Some(WallArt::new(
                        iced::widget::image::Handle::from_path(cached.thumb),
                        cached.tone.map(iced::widget::image::Handle::from_path),
                        cached.accent,
                    )),
                );
            } else {
                pending.push((key, covers.into()));
            }
        }

        if pending.is_empty() {
            return Task::none();
        }

        Task::run(wall::spawn(pending, with_tone), |(key, art)| {
            Message::ThumbReady(key, art.map(|art| (art.thumb, art.tone, art.accent)))
        })
    }

    /// Reconciles the prewarmed wall texture set with the visible region.
    ///
    /// Holding an iced image `Allocation` keeps its GPU texture in the image
    /// cache through trim, so a tile sliding into view or switching from the
    /// duotone ramp to the real cover draws on the first frame instead of
    /// flashing transparent while the worker uploads it. Tiles outside the
    /// warm window drop their allocations so memory stays bounded.
    pub(crate) fn prewarm_wall_textures(&mut self) -> Task<Message> {
        self.wall_warm_dirty = false;
        if self.view != View::Library || self.wall_album.is_some() {
            return Task::none();
        }

        let warm = self.wall_warm_keys();
        let previous = std::mem::replace(&mut self.wall_warm, warm);
        let want_tone = self.wall_effect == WallEffect::Duotone;
        for key in previous {
            if !self.wall_warm.contains(&key)
                && let Some(Some(art)) = self.wall_thumbs.get_mut(key.as_str())
            {
                art.release_allocations();
            }
        }

        let mut tasks = Vec::new();
        for key in &self.wall_warm {
            let Some(Some(art)) = self.wall_thumbs.get_mut(key.as_str()) else {
                continue;
            };
            if !want_tone {
                art.tone_allocation = None;
            }
            if art.thumb_allocation.is_none() && !art.thumb_loading {
                art.thumb_loading = true;
                let handle = art.thumb.clone();
                let msg_key: Arc<str> = Arc::from(key.as_str());
                tasks.push(iced_runtime::image::allocate(handle).map(move |result| {
                    Message::WallArtAllocated {
                        key: msg_key.clone(),
                        tone: false,
                        result,
                    }
                }));
            }
            if want_tone
                && art.tone_allocation.is_none()
                && !art.tone_loading
                && let Some(tone) = &art.tone
            {
                let handle = tone.clone();
                art.tone_loading = true;
                let msg_key: Arc<str> = Arc::from(key.as_str());
                tasks.push(iced_runtime::image::allocate(handle).map(move |result| {
                    Message::WallArtAllocated {
                        key: msg_key.clone(),
                        tone: true,
                        result,
                    }
                }));
            }
        }

        Task::batch(tasks)
    }

    pub(crate) fn apply_wall_allocation(
        &mut self,
        key: Arc<str>,
        tone: bool,
        result: Result<iced_runtime::image::Allocation, iced_runtime::image::Error>,
    ) {
        let warm = self.wall_warm.contains(key.as_ref());
        let want_tone = self.wall_effect == WallEffect::Duotone;
        let Some(Some(art)) = self.wall_thumbs.get_mut(key.as_ref()) else {
            return;
        };

        if tone {
            art.tone_loading = false;
            if let Ok(allocation) = result
                && warm
                && want_tone
                && art.tone.as_ref() == Some(allocation.handle())
            {
                art.tone_allocation = Some(allocation);
            }
        } else {
            art.thumb_loading = false;
            if let Ok(allocation) = result
                && warm
                && &art.thumb == allocation.handle()
            {
                art.thumb_allocation = Some(allocation);
            }
        }
    }

    /// Keeps the open album detail page's cover texture pinned while it is on
    /// screen, and releases it when the album page closes or changes album.
    ///
    /// One allocation covers the single 260 px cover; the wall's warm set is
    /// left untouched so returning to the wall does not have to upload its
    /// tiles again.
    pub(crate) fn prewarm_album_cover(&mut self) -> Task<Message> {
        let current = if self.view == View::Library {
            self.wall_album.as_ref().and_then(|key| {
                self.wall_thumbs
                    .get(key.as_str())
                    .and_then(|art| art.as_ref())
                    .map(|art| (key.clone(), art.thumb.clone()))
            })
        } else {
            None
        };

        let Some((key, handle)) = current else {
            self.album_art_allocation = None;
            self.album_art_requested = None;
            return Task::none();
        };

        if self
            .album_art_allocation
            .as_ref()
            .is_some_and(|allocation| allocation.handle().id() == handle.id())
        {
            return Task::none();
        }
        if self
            .album_art_requested
            .as_ref()
            .is_some_and(|(requested_key, requested_handle)| {
                requested_key == &key && requested_handle.id() == handle.id()
            })
        {
            return Task::none();
        }

        self.album_art_allocation = None;
        self.album_art_requested = Some((key.clone(), handle.clone()));
        iced_runtime::image::allocate(handle.clone()).map(move |result| {
            Message::AlbumArtAllocated {
                key: key.clone(),
                handle: handle.clone(),
                result,
            }
        })
    }

    /// Stores the album cover allocation if the same album is still open; a
    /// result for an album the user already left is dropped.
    pub(crate) fn apply_album_art_allocation(
        &mut self,
        key: String,
        handle: iced::widget::image::Handle,
        result: Result<iced_runtime::image::Allocation, iced_runtime::image::Error>,
    ) {
        if self.view != View::Library || self.wall_album.as_deref() != Some(key.as_str()) {
            return;
        }
        let requested =
            self.album_art_requested
                .as_ref()
                .is_some_and(|(requested_key, requested_handle)| {
                    requested_key == &key && requested_handle.id() == handle.id()
                });
        if !requested {
            return;
        }

        if let Ok(allocation) = result
            && allocation.handle().id() == handle.id()
        {
            self.album_art_allocation = Some(allocation);
            self.album_art_requested = None;
        }
    }

    /// Album keys intersecting the viewport plus a margin, nearest first and
    /// capped to keep the pinned GPU texture set modest.
    fn wall_warm_keys(&self) -> HashSet<String> {
        let mut candidates: HashMap<String, f32> = HashMap::new();
        if self.visible_indices.is_empty() || self.wall_placements.is_empty() {
            return HashSet::new();
        }

        let (width, height) = (self.wall_size[0], self.wall_size[1]);
        if !(width.is_finite() && height.is_finite()) || width < 1.0 || height < 1.0 {
            return HashSet::new();
        }
        let total = self.wall_total_height;
        let period_x = width.max(1.0);
        let period_y = total + wall::WALL_GAP;
        let wraps_y = period_y > height;
        let origin_x = crate::library::wrap(self.wall_offset[0], period_x);
        let origin_y = if wraps_y {
            crate::library::wrap(self.wall_offset[1], period_y)
        } else {
            0.0
        };
        let copies_y: &[i32] = if wraps_y { &[-1, 0, 1] } else { &[0] };

        for &copy_y in copies_y {
            for copy_x in -1_i32..=1 {
                for (&group_index, placement) in
                    self.visible_indices.iter().zip(&self.wall_placements)
                {
                    let Some(group) = self.wall_groups.get(group_index) else {
                        continue;
                    };
                    let x = placement.x + origin_x + copy_x as f32 * period_x;
                    let y = placement.y + origin_y + copy_y as f32 * period_y;

                    let dx = if x + placement.width < 0.0 {
                        -(x + placement.width)
                    } else if x > width {
                        x - width
                    } else {
                        0.0
                    };
                    let dy = if y + placement.height < 0.0 {
                        -(y + placement.height)
                    } else if y > height {
                        y - height
                    } else {
                        0.0
                    };
                    if dx > WALL_PREWARM_MARGIN || dy > WALL_PREWARM_MARGIN {
                        continue;
                    }

                    let distance = dx + dy;
                    let slot = candidates.entry(group.key.clone()).or_insert(distance);
                    if distance < *slot {
                        *slot = distance;
                    }
                }
            }
        }

        let mut sorted: Vec<(f32, String)> = candidates
            .into_iter()
            .map(|(key, distance)| (distance, key))
            .collect();
        sorted.sort_by(|left, right| left.0.total_cmp(&right.0));
        let mut warm = HashSet::new();
        for (index, (distance, key)) in sorted.into_iter().enumerate() {
            if index < WALL_WARM_LIMIT || distance == 0.0 {
                warm.insert(key);
            } else {
                break;
            }
        }
        warm
    }

    /// Recomputes the filtered wall groups and their packed layout. Called
    /// only when the library, query, facet or window width changes; redraws
    /// and pointer moves reuse the result.
    pub(crate) fn refresh_wall_view(&mut self) {
        self.query_lower = self.query.trim().to_lowercase();
        let mut visible = Vec::with_capacity(self.wall_groups.len());
        for (index, group) in self.wall_groups.iter().enumerate() {
            if self.vocal_filter != VocalFilter::All
                && !group.indices.iter().any(|&track_index| {
                    self.tracks.row(track_index).is_some_and(|track| {
                        self.vocal_filter
                            .matches(self.vocal_derived.class_of(track.path()))
                    })
                })
            {
                continue;
            }
            if self.query_lower.is_empty() {
                visible.push(index);
                continue;
            }
            let matches = group.album_lower.contains(&self.query_lower)
                || group.artist_lower.contains(&self.query_lower)
                || group.indices.iter().any(|&track_index| {
                    self.tracks
                        .row(track_index)
                        .is_some_and(|track| track_matches(track, &self.query_lower))
                });
            if matches {
                visible.push(index);
            }
        }
        self.visible_indices = visible;
        self.search_summary = if self.query_lower.is_empty() {
            format!("{} 个专辑", self.visible_indices.len())
        } else {
            format!("{} 个匹配专辑", self.visible_indices.len())
        };
        self.repack_wall(self.window_width);
    }

    pub(crate) fn update_wall_width(&mut self, width: f32) {
        if width.is_finite() && (width - self.wall_layout_width).abs() > 0.5 {
            self.repack_wall(width);
        }
    }

    fn repack_wall(&mut self, width: f32) {
        let counts: Vec<(&str, usize)> = self
            .visible_indices
            .iter()
            .filter_map(|&index| self.wall_groups.get(index))
            .map(|group| (group.key.as_str(), group.indices.len()))
            .collect();
        let (placements, total) = crate::wall::pack(&counts, width.max(1.0));
        self.wall_placements = placements;
        self.wall_total_height = total;
        self.wall_layout_width = width.max(1.0);
        self.wall_warm_dirty = true;
    }

    #[cfg(test)]
    pub(crate) fn visible_group_count(&self) -> usize {
        self.visible_indices.len()
    }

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
        self.wall_dragging = false;
        self.wall_moved = 0.0;
        self.clear_status();
        Task::none()
    }
}

/// Case-insensitive `contains` against an already-lowercased query, without
/// allocating a lowercase copy for every field of every track.
fn contains_lower(haystack: &str, query_lower: &str) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    if haystack.is_ascii() {
        return query_lower.is_ascii()
            && haystack
                .as_bytes()
                .windows(query_lower.len())
                .any(|window| window.eq_ignore_ascii_case(query_lower.as_bytes()));
    }
    if !haystack.chars().any(char::is_uppercase) {
        return haystack.contains(query_lower);
    }
    haystack.to_lowercase().contains(query_lower)
}

/// Whether one track matches an already-lowercased search query. The file
/// name is part of the identity, so a track tagged in a different language
/// than its file name is still findable.
fn track_matches(track: LibraryRow<'_>, query_lower: &str) -> bool {
    contains_lower(track.title(), query_lower)
        || contains_lower(track.artist(), query_lower)
        || contains_lower(track.path(), query_lower)
        || track
            .media_path()
            .is_some_and(|path| contains_lower(path, query_lower))
}

#[cfg(test)]
mod tests {
    use super::*;
    use v1vid_core::model::Track;

    fn status(running: bool, generation: u64) -> ScanStatus {
        ScanStatus {
            running,
            generation,
            ..ScanStatus::default()
        }
    }

    #[test]
    fn warm_keys_cover_the_viewport_and_skip_distant_tiles() {
        let tracks = LibrarySnapshot::from_tracks(
            (0..60)
                .map(|index| Track {
                    path: format!("/music/{index}.flac"),
                    album: format!("Album {index}"),
                    artist: "Artist".into(),
                    ..Track::default()
                })
                .collect(),
        );
        let mut app = App {
            view: View::Library,
            window_width: 1100.0,
            window_height: 720.0,
            wall_size: [1100.0, 720.0],
            ..App::default()
        };
        let _ = app.apply_library(Ok(prepare_library(
            LibrarySync::full(1, tracks),
            &app.tracks,
            app.wall_facet,
        )));

        let warm = app.wall_warm_keys();
        assert!(!warm.is_empty());
        let visible = app
            .visible_indices
            .iter()
            .zip(&app.wall_placements)
            .find(|(_, placement)| placement.y + placement.height > 0.0 && placement.y < 720.0)
            .and_then(|(&index, _)| app.wall_groups.get(index))
            .expect("a visible album");
        assert!(warm.contains(&visible.key));

        let distant = app
            .visible_indices
            .iter()
            .zip(&app.wall_placements)
            .find(|(_, placement)| placement.y > 720.0 + WALL_PREWARM_MARGIN)
            .and_then(|(&index, _)| app.wall_groups.get(index))
            .expect("a tile beyond the warm margin");
        assert!(!warm.contains(&distant.key));
        assert!(warm.len() <= WALL_WARM_LIMIT + 1);
    }

    #[test]
    fn a_failed_scan_poll_clears_the_running_state() {
        let mut app = App {
            scan_running: true,
            scan_poll_in_flight: true,
            ..App::default()
        };

        let _ = app.apply_scan_polled(Err("offline".into()));

        assert!(!app.scan_poll_in_flight);
        assert!(!app.scan_running);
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
        let snapshot = LibrarySnapshot::from_tracks(vec![Track {
            path: "/music/老鹰乐队 - Hotel California.flac".into(),
            title: "Hotel California".into(),
            artist: "Eagles".into(),
            ..Track::default()
        }]);
        let track = snapshot.row(0).unwrap();
        assert!(track_matches(track, "老鹰"));
        assert!(track_matches(track, "eagles"));
        assert!(!track_matches(track, "加州"));
    }

    #[test]
    fn a_cue_span_is_found_by_its_media_file_name() {
        let snapshot = LibrarySnapshot::from_tracks(vec![Track {
            path: "/music/album.wv#cue2".into(),
            media_path: Some("/music/老鹰 - 专辑.wv".into()),
            title: "Track 2".into(),
            ..Track::default()
        }]);
        assert!(track_matches(snapshot.row(0).unwrap(), "老鹰"));
    }

    #[test]
    fn case_insensitive_matching_handles_ascii_and_cjk() {
        assert!(contains_lower("Hotel California", "california"));
        assert!(contains_lower("老鹰乐队 - Hotel California", "hotel"));
        assert!(contains_lower("雨の音", "雨"));
        assert!(contains_lower("Straße", "straße"));
        assert!(!contains_lower("Hotel", "jazz"));
        assert!(!contains_lower("雨の音", "hotel"));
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
        let prepared = prepare_library(
            LibrarySync::full(1, LibrarySnapshot::from_tracks(tracks)),
            &app.tracks,
            app.wall_facet,
        );
        let _ = app.apply_library(Ok(prepared));
        app
    }

    fn apply_sync(app: &mut App, sync: LibrarySync) {
        let prepared = prepare_library(sync, &app.tracks, app.wall_facet);
        let _ = app.apply_library(Ok(prepared));
    }

    fn album_tracks(count: usize) -> Vec<Track> {
        (0..count)
            .map(|index| Track {
                path: format!("/music/{index}.flac"),
                title: format!("Song {index}"),
                artist: "Artist".into(),
                album: format!("Album {index:02}"),
                ..Track::default()
            })
            .collect()
    }

    fn playing_album_track(album: &str) -> Arc<Track> {
        Arc::new(Track {
            path: format!("/music/{album}.flac"),
            title: "Playing".into(),
            artist: "Artist".into(),
            album: album.into(),
            ..Track::default()
        })
    }

    fn tile_screen_center(app: &App, key: &str) -> Option<(f32, f32)> {
        let position = app.visible_indices.iter().position(|&index| {
            app.wall_groups
                .get(index)
                .is_some_and(|group| group.key == key)
        })?;
        let placement = *app.wall_placements.get(position)?;
        let [width, height] = app.wall_size;
        let period_x = width.max(1.0);
        let period_y = app.wall_total_height + wall::WALL_GAP;
        let wraps_y = period_y > height;
        let origin_x = crate::library::wrap(app.wall_offset[0], period_x);
        let origin_y = if wraps_y {
            crate::library::wrap(app.wall_offset[1], period_y)
        } else {
            0.0
        };
        let copies_y: &[i32] = if wraps_y { &[-1, 0, 1] } else { &[0] };
        for &copy_y in copies_y {
            for copy_x in -1_i32..=1 {
                let x = placement.x + origin_x + copy_x as f32 * period_x;
                let y = placement.y + origin_y + copy_y as f32 * period_y;
                if x + placement.width > 0.0
                    && x < width
                    && y + placement.height > 0.0
                    && y < height
                {
                    return Some((x + placement.width * 0.5, y + placement.height * 0.5));
                }
            }
        }
        None
    }

    #[test]
    fn locate_playing_album_centers_the_wrapped_tile() {
        let mut app = app_with_library(album_tracks(12));
        app.window_width = 900.0;
        app.window_height = 500.0;
        app.wall_size = [900.0, 500.0];
        app.refresh_wall_view();
        assert!(app.wall_total_height + wall::WALL_GAP > 500.0);
        app.player.track = Some(playing_album_track("Album 11"));
        app.wall_warm_dirty = false;

        let _ = app.locate_playing_album();

        let (center_x, center_y) =
            tile_screen_center(&app, "Album 11").expect("located tile is visible");
        assert!((center_x - 450.0).abs() < 0.01, "center_x = {center_x}");
        assert!((center_y - 250.0).abs() < 0.01, "center_y = {center_y}");
        assert!(app.wall_warm_dirty);
        assert!(app.status.is_empty());
    }

    #[test]
    fn locate_playing_album_keeps_vertical_origin_when_the_wall_fits() {
        let mut app = app_with_library(album_tracks(3));
        app.window_width = 900.0;
        app.window_height = 900.0;
        app.wall_size = [900.0, 900.0];
        app.refresh_wall_view();
        assert!(app.wall_total_height + wall::WALL_GAP <= 900.0);
        app.player.track = Some(playing_album_track("Album 01"));
        app.wall_offset = [0.0, 321.0];

        let _ = app.locate_playing_album();

        assert_eq!(app.wall_offset[1], 0.0);
        let (center_x, _) = tile_screen_center(&app, "Album 01").expect("located tile is visible");
        assert!((center_x - 450.0).abs() < 0.01, "center_x = {center_x}");
    }

    #[test]
    fn locate_playing_album_reports_hidden_albums_without_changing_filters() {
        let mut app = app_with_library(vec![
            Track {
                path: "/music/a.flac".into(),
                title: "A".into(),
                artist: "Alice".into(),
                album: "Album A".into(),
                ..Track::default()
            },
            Track {
                path: "/music/b.flac".into(),
                title: "B".into(),
                artist: "Bob".into(),
                album: "Album B".into(),
                ..Track::default()
            },
        ]);
        app.window_width = 900.0;
        app.window_height = 600.0;
        app.wall_size = [900.0, 600.0];
        app.query = "alice".into();
        app.refresh_wall_view();
        assert_eq!(app.visible_group_count(), 1);
        app.player.track = Some(playing_album_track("Album B"));
        app.wall_offset = [12.0, 34.0];

        let _ = app.locate_playing_album();

        assert_eq!(app.query, "alice");
        assert_eq!(app.wall_offset, [12.0, 34.0]);
        assert_eq!(app.status_level, v1vid_core::model::NoticeLevel::Warn);
        assert!(app.status.contains("看不到"), "{}", app.status);

        app.query.clear();
        app.vocal_filter = VocalFilter::Instrumental;
        app.refresh_wall_view();
        assert_eq!(app.visible_group_count(), 0);

        let _ = app.locate_playing_album();

        assert_eq!(app.vocal_filter, VocalFilter::Instrumental);
        assert_eq!(app.wall_offset, [12.0, 34.0]);
        assert_eq!(app.status_level, v1vid_core::model::NoticeLevel::Warn);
        assert!(app.status.contains("看不到"), "{}", app.status);
    }

    #[test]
    fn locate_playing_album_reports_an_album_outside_the_library() {
        let mut app = app_with_library(album_tracks(2));
        app.window_width = 900.0;
        app.window_height = 600.0;
        app.wall_size = [900.0, 600.0];
        app.refresh_wall_view();
        app.player.track = Some(playing_album_track("Missing Album"));
        app.wall_offset = [12.0, 34.0];

        let _ = app.locate_playing_album();

        assert_eq!(app.wall_offset, [12.0, 34.0]);
        assert_eq!(app.status_level, v1vid_core::model::NoticeLevel::Warn);
        assert!(app.status.contains("曲库中找不到"), "{}", app.status);
    }

    #[test]
    fn incremental_sync_preserves_selection_and_variant_and_clears_deleted_album() {
        let mut app = app_with_library(vec![
            Track {
                path: "/music/a.flac".into(),
                title: "A".into(),
                artist: "Artist".into(),
                album: "Album A".into(),
                duration_ms: 61_000,
                codec: Some("Flac".into()),
                ..Track::default()
            },
            Track {
                path: "/music/b.flac".into(),
                title: "B Song".into(),
                artist: "Artist".into(),
                album: "Album B".into(),
                duration_ms: 125_000,
                codec: Some("Flac".into()),
                ..Track::default()
            },
            Track {
                path: "/music/b.mp3".into(),
                title: "B Song".into(),
                artist: "Artist".into(),
                album: "Album B".into(),
                duration_ms: 125_000,
                codec: Some("Mpeg".into()),
                ..Track::default()
            },
        ]);
        app.selected = Some(2);
        app.select_variant("/music/b.mp3");
        app.wall_album = Some("Album A".into());

        let updated_b = Track {
            path: "/music/b.flac".into(),
            title: "B Song".into(),
            artist: "Artist".into(),
            album: "Album B".into(),
            duration_ms: 130_000,
            codec: Some("Flac".into()),
            ..Track::default()
        };
        let c = Track {
            path: "/music/c.flac".into(),
            title: "C".into(),
            artist: "Artist".into(),
            album: "Album C".into(),
            duration_ms: 10_000,
            ..Track::default()
        };
        apply_sync(
            &mut app,
            LibrarySync {
                revision: 2,
                full: false,
                snapshot: Some(LibrarySnapshot::from_tracks(vec![updated_b, c])),
                removed: vec!["/music/a.flac".into()],
            },
        );

        assert_eq!(app.library_revision, 2);
        let paths: Vec<&str> = app.tracks.rows().map(|row| row.path()).collect();
        assert_eq!(paths, ["/music/b.flac", "/music/b.mp3", "/music/c.flac"]);
        assert_eq!(app.selected, Some(1));
        assert_eq!(app.album_tracks("Album B")[0].path(), "/music/b.mp3");
        assert_eq!(
            app.duration_labels.get("/music/b.flac").map(String::as_str),
            Some("02:10")
        );
        assert!(app.wall_groups.iter().all(|group| group.key != "Album A"));
        assert!(app.wall_album.is_none());
    }

    #[test]
    fn prepare_library_derives_caches_and_keeps_the_snapshot_unchanged() {
        let track = |path: &str, album: &str, duration_ms| Track {
            path: path.into(),
            title: path.into(),
            artist: "Artist".into(),
            album: album.into(),
            duration_ms,
            codec: Some("Flac".into()),
            ..Track::default()
        };
        let current = LibrarySnapshot::from_tracks(vec![track("/music/old.flac", "Old", 1)]);
        let prepared = prepare_library(
            LibrarySync::full(
                4,
                LibrarySnapshot::from_tracks(vec![
                    track("/music/a.flac", "Album A", 61_000),
                    track("/music/b.flac", "Album B", 125_000),
                ]),
            ),
            &current,
            WallFacet::Artist,
        );

        assert_eq!(prepared.revision, 4);
        assert_eq!(prepared.tracks.as_ref().unwrap().len(), 2);
        let derived = prepared.derived.unwrap();
        assert_eq!(derived.facet, WallFacet::Artist);
        assert_eq!(derived.summary, "2 首 · 2 专辑");
        assert_eq!(derived.quality_labels.len(), 2);
        assert_eq!(
            derived
                .duration_labels
                .get("/music/a.flac")
                .map(String::as_str),
            Some("01:01")
        );
        assert_eq!(derived.wall_groups.len(), 2);
        // The worker cloned/merged for the result; the UI's old snapshot (and
        // the input snapshot) stays untouched until apply_library swaps it.
        assert_eq!(current.len(), 1);
        assert_eq!(current.row(0).unwrap().path(), "/music/old.flac");
    }

    #[test]
    fn preparing_a_delta_merges_a_clone_and_empty_delta_skips_derivation() {
        let app = app_with_library(vec![
            variant("/music/a.flac", "Flac", 950),
            variant("/music/b.flac", "Flac", 950),
        ]);
        let old = Arc::clone(&app.tracks);

        let update = Track {
            path: "/music/c.flac".into(),
            title: "C".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            codec: Some("Flac".into()),
            ..Track::default()
        };
        let prepared = prepare_library(
            LibrarySync {
                revision: 2,
                full: false,
                snapshot: Some(LibrarySnapshot::from_tracks(vec![update])),
                removed: vec!["/music/a.flac".into()],
            },
            &app.tracks,
            app.wall_facet,
        );
        let paths: Vec<&str> = prepared
            .tracks
            .as_ref()
            .unwrap()
            .rows()
            .map(|row| row.path())
            .collect();
        assert_eq!(paths, ["/music/b.flac", "/music/c.flac"]);
        assert!(Arc::ptr_eq(&old, &app.tracks));
        assert_eq!(app.tracks.len(), 2);

        let empty = prepare_library(
            LibrarySync {
                revision: 3,
                full: false,
                snapshot: None,
                removed: Vec::new(),
            },
            &app.tracks,
            app.wall_facet,
        );
        assert_eq!(empty.revision, 3);
        assert!(empty.tracks.is_none());
        assert!(empty.derived.is_none());
    }

    #[test]
    fn applying_a_result_after_a_facet_change_sorts_the_groups_for_the_new_facet() {
        let track = |path: &str, album: &str, artist: &str| Track {
            path: path.into(),
            title: path.into(),
            artist: artist.into(),
            album: album.into(),
            ..Track::default()
        };
        let prepared = prepare_library(
            LibrarySync::full(
                2,
                LibrarySnapshot::from_tracks(vec![
                    track("/music/a1.flac", "A1", "Alice"),
                    track("/music/a2.flac", "A1", "Alice"),
                    track("/music/a3.flac", "A2", "Alice"),
                    track("/music/a4.flac", "A2", "Alice"),
                    track("/music/b1.flac", "B1", "Bob"),
                    track("/music/b2.flac", "B1", "Bob"),
                    track("/music/b3.flac", "B1", "Bob"),
                ]),
            ),
            &LibrarySnapshot::default(),
            WallFacet::Album,
        );
        assert_eq!(
            prepared
                .derived
                .as_ref()
                .unwrap()
                .wall_groups
                .iter()
                .map(|group| group.key.as_str())
                .collect::<Vec<_>>(),
            ["B1", "A1", "A2"]
        );

        let mut app = App {
            wall_facet: WallFacet::Artist,
            ..App::default()
        };
        let _ = app.apply_library(Ok(prepared));
        assert_eq!(
            app.wall_groups
                .iter()
                .map(|group| group.key.as_str())
                .collect::<Vec<_>>(),
            ["A1", "A2", "B1"]
        );
    }

    #[test]
    fn switching_facet_reorders_existing_groups_without_regrouping() {
        let mut app = app_with_library(vec![
            Track {
                path: "/music/a1.flac".into(),
                title: "a1".into(),
                artist: "Alice".into(),
                album: "A1".into(),
                ..Track::default()
            },
            Track {
                path: "/music/a2.flac".into(),
                title: "a2".into(),
                artist: "Alice".into(),
                album: "A1".into(),
                ..Track::default()
            },
            Track {
                path: "/music/b1.flac".into(),
                title: "b1".into(),
                artist: "Bob".into(),
                album: "B1".into(),
                ..Track::default()
            },
        ]);
        let _ = app.set_wall_facet(WallFacet::Artist);
        assert_eq!(app.wall_facet, WallFacet::Artist);
        assert_eq!(
            app.wall_groups
                .iter()
                .map(|group| group.key.as_str())
                .collect::<Vec<_>>(),
            ["A1", "B1"]
        );
    }

    #[test]
    fn empty_delta_keeps_the_snapshot_and_updates_revision() {
        let mut app = app_with_library(vec![variant("/music/song.flac", "Flac", 950)]);
        let before = Arc::clone(&app.tracks);
        apply_sync(
            &mut app,
            LibrarySync {
                revision: 5,
                full: false,
                snapshot: None,
                removed: Vec::new(),
            },
        );

        assert_eq!(app.library_revision, 5);
        assert!(Arc::ptr_eq(&before, &app.tracks));

        apply_sync(&mut app, LibrarySync::full(0, LibrarySnapshot::default()));
        assert_eq!(app.library_revision, 0);
        assert!(app.tracks.is_empty());
    }

    #[test]
    fn deleting_the_selected_track_or_the_last_track_updates_selection() {
        let mut app = app_with_library(vec![
            variant("/music/a.flac", "Flac", 950),
            variant("/music/b.flac", "Flac", 950),
        ]);
        app.selected = Some(1);
        apply_sync(
            &mut app,
            LibrarySync {
                revision: 2,
                full: false,
                snapshot: None,
                removed: vec!["/music/b.flac".into()],
            },
        );
        assert_eq!(app.tracks.len(), 1);
        assert_eq!(app.selected, Some(0));

        apply_sync(
            &mut app,
            LibrarySync {
                revision: 3,
                full: false,
                snapshot: None,
                removed: vec!["/music/a.flac".into()],
            },
        );
        assert!(app.tracks.is_empty());
        assert_eq!(app.selected, None);
        assert_eq!(app.library_summary, "0 首 · 0 专辑");
    }

    #[test]
    fn overlapping_library_refreshes_are_coalesced() {
        let mut app = App {
            library_refresh_in_flight: true,
            ..App::default()
        };
        let _ = app.refresh_library();
        assert!(app.library_refresh_in_flight);
        assert!(app.library_refresh_pending);

        app.library_refresh_pending = false;
        let _ = app.apply_library(Ok(prepare_library(
            LibrarySync::default(),
            &app.tracks,
            app.wall_facet,
        )));
        assert!(!app.library_refresh_in_flight);
    }

    #[test]
    fn album_groups_variants_and_defaults_to_lossless() {
        let app = app_with_library(vec![
            variant("/music/song.mp3", "Mpeg", 320),
            variant("/music/song.flac", "Flac", 950),
        ]);

        let groups = app.album_song_views("Album");
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].1.len(), 2);

        let tracks = app.album_tracks("Album");
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].path(), "/music/song.flac");
    }

    #[test]
    fn manual_variant_choice_overrides_the_default() {
        let mut app = app_with_library(vec![
            variant("/music/song.mp3", "Mpeg", 320),
            variant("/music/song.flac", "Flac", 950),
        ]);

        app.select_variant("/music/song.mp3");
        let tracks = app.album_tracks("Album");
        assert_eq!(tracks[0].path(), "/music/song.mp3");
    }

    #[test]
    fn quality_preference_changes_the_default_selection() {
        crate::app::prefs::test_prefs::with_temp("quality-pref-album", || {
            let mut app = app_with_library(vec![
                variant("/music/song.mp3", "Mpeg", 320),
                variant("/music/song.flac", "Flac", 200),
            ]);

            assert_eq!(app.album_tracks("Album")[0].path(), "/music/song.flac");

            app.set_quality_preference(v1vid_core::variant::QualityPreference::BitrateFirst);
            assert_eq!(app.album_tracks("Album")[0].path(), "/music/song.mp3");

            app.cycle_quality_preference();
            assert_eq!(app.album_tracks("Album")[0].path(), "/music/song.flac");
        });
    }

    #[test]
    fn vocal_filter_hides_empty_albums_and_limits_album_tracks() {
        use v1vid_core::api::{VocalClass, VocalEntry, VocalSnapshot, VocalSource};

        let mut app = app_with_library(vec![
            Track {
                path: "/music/a1.flac".into(),
                title: "A1".into(),
                artist: "Artist".into(),
                album: "Album A".into(),
                ..Track::default()
            },
            Track {
                path: "/music/a2.flac".into(),
                title: "A2".into(),
                artist: "Artist".into(),
                album: "Album A".into(),
                ..Track::default()
            },
            Track {
                path: "/music/b1.flac".into(),
                title: "B1".into(),
                artist: "Artist".into(),
                album: "Album B".into(),
                ..Track::default()
            },
            Track {
                path: "/music/c1.flac".into(),
                title: "C1".into(),
                artist: "Artist".into(),
                album: "Album C".into(),
                ..Track::default()
            },
        ]);
        let entry = |path: &str, class: VocalClass, source: VocalSource| VocalEntry {
            path: path.into(),
            class,
            score: None,
            source,
            model_id: None,
        };
        let snapshot = VocalSnapshot {
            revision: 2,
            entries: vec![
                entry("/music/a1.flac", VocalClass::Vocal, VocalSource::Model),
                entry(
                    "/music/a2.flac",
                    VocalClass::Instrumental,
                    VocalSource::Manual,
                ),
                entry("/music/b1.flac", VocalClass::Unknown, VocalSource::Model),
            ],
        };
        app.vocal_derived = crate::app::services::derive_vocal(&snapshot, &app.tracks);
        app.vocal_snapshot = Arc::new(snapshot);

        app.vocal_filter = VocalFilter::Vocal;
        app.refresh_wall_view();
        assert_eq!(app.visible_group_count(), 1);
        assert_eq!(app.wall_groups[app.visible_indices[0]].key, "Album A");
        let paths: Vec<&str> = app
            .album_tracks("Album A")
            .into_iter()
            .map(|track| track.path())
            .collect();
        assert_eq!(paths, ["/music/a1.flac"]);

        app.vocal_filter = VocalFilter::Instrumental;
        app.refresh_wall_view();
        assert_eq!(app.visible_group_count(), 1);
        let paths: Vec<&str> = app
            .album_tracks("Album A")
            .into_iter()
            .map(|track| track.path())
            .collect();
        assert_eq!(paths, ["/music/a2.flac"]);

        app.vocal_filter = VocalFilter::Unclassified;
        app.refresh_wall_view();
        let keys: Vec<&str> = app
            .visible_indices
            .iter()
            .map(|&index| app.wall_groups[index].key.as_str())
            .collect();
        assert_eq!(keys, ["Album B", "Album C"]);

        app.vocal_filter = VocalFilter::All;
        app.refresh_wall_view();
        assert_eq!(app.visible_group_count(), 3);
        assert_eq!(app.album_tracks("Album A").len(), 2);
    }

    #[test]
    fn the_visible_wall_index_is_rebuilt_on_query_and_width_changes() {
        let mut app = app_with_library(vec![
            Track {
                path: "/music/a/one.flac".into(),
                title: "One".into(),
                artist: "Alice".into(),
                album: "First".into(),
                ..Track::default()
            },
            Track {
                path: "/music/b/two.flac".into(),
                title: "Two".into(),
                artist: "Bob".into(),
                album: "Second".into(),
                ..Track::default()
            },
        ]);

        assert_eq!(app.visible_group_count(), 2);
        assert_eq!(app.wall_placements.len(), 2);

        let old_width = app.wall_layout_width;
        app.update_wall_width(old_width + 120.0);
        assert_eq!(app.wall_layout_width, old_width + 120.0);
        assert_eq!(app.wall_placements.len(), 2);

        app.query = "  ALICE  ".into();
        app.refresh_wall_view();
        assert_eq!(app.visible_group_count(), 1);
        assert_eq!(app.wall_placements.len(), 1);
        assert_eq!(app.wall_groups[app.visible_indices[0]].key, "First");

        app.query = "没有这个".into();
        app.refresh_wall_view();
        assert_eq!(app.visible_group_count(), 0);
        assert!(app.wall_placements.is_empty());

        app.query.clear();
        app.refresh_wall_view();
        assert_eq!(app.visible_group_count(), 2);
    }

    #[test]
    fn duration_labels_are_cached_with_the_library() {
        let app = app_with_library(vec![Track {
            path: "/music/song.flac".into(),
            title: "Song".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            duration_ms: 61_000,
            ..Track::default()
        }]);

        let track = app.tracks.row(0).unwrap();
        let label = app.duration_label(&track);
        assert_eq!(label.as_ref(), "01:01");
        assert!(matches!(label, Cow::Borrowed(_)));
    }

    #[test]
    fn album_song_rows_have_preformatted_numbers() {
        let app = app_with_library(vec![
            Track {
                path: "/music/a.flac".into(),
                title: "One".into(),
                album: "Album".into(),
                ..Track::default()
            },
            Track {
                path: "/music/b.flac".into(),
                title: "Two".into(),
                album: "Album".into(),
                ..Track::default()
            },
        ]);
        let groups = app.album_song_views("Album");
        let group = app.album_group("Album").unwrap();
        assert_eq!(group.songs[0].number_label, " 1");
        assert_eq!(group.songs[1].number_label, " 2");
        assert_eq!(groups.len(), 2);
    }

    /// A fake allocation used only to verify ownership guards; it is never
    /// rendered or passed to a renderer.
    fn fake_allocation(handle: &iced::widget::image::Handle) -> iced_runtime::image::Allocation {
        // SAFETY: tests only inspect the handle id and drop the value.
        unsafe { iced::advanced::image::allocate(handle, iced::Size::new(1, 1)) }
    }

    #[test]
    fn album_detail_cover_allocation_is_held_only_while_the_album_is_open() {
        let mut app = App {
            view: View::Library,
            ..App::default()
        };
        let key = "Album".to_string();
        let handle = iced::widget::image::Handle::from_path("/nonexistent/album-cover.jpg");
        app.wall_album = Some(key.clone());
        app.wall_thumbs.insert(
            Arc::from(key.as_str()),
            Some(WallArt::new(handle.clone(), None, iced::Color::TRANSPARENT)),
        );

        let _ = app.prewarm_album_cover();
        assert!(app.album_art_requested.as_ref().is_some_and(
            |(requested_key, requested_handle)| {
                requested_key == &key && requested_handle.id() == handle.id()
            }
        ));

        app.apply_album_art_allocation(key.clone(), handle.clone(), Ok(fake_allocation(&handle)));
        assert!(app.album_art_allocation.is_some());
        assert!(app.album_art_requested.is_none());

        // An answer for another album cannot displace the open one.
        app.apply_album_art_allocation(
            "Other".into(),
            handle.clone(),
            Ok(fake_allocation(&handle)),
        );
        assert!(app.album_art_allocation.is_some());

        // Leaving the library page releases the pin.
        app.view = View::Player;
        let _ = app.prewarm_album_cover();
        assert!(app.album_art_allocation.is_none());
        assert!(app.album_art_requested.is_none());
    }

    #[test]
    fn quality_labels_are_cached_with_the_library() {
        let app = app_with_library(vec![
            variant("/music/song.mp3", "Mpeg", 320),
            variant("/music/song.flac", "Flac", 950),
        ]);

        let track = app.tracks.row(0).unwrap();
        let label = app.quality_label(&track);
        assert_eq!(label.as_ref(), "MP3 44.1k 320k");
        assert!(matches!(label, Cow::Borrowed(_)));

        let outside = variant("/outside/song.flac", "Flac", 950);
        assert!(matches!(app.quality_label(&outside), Cow::Owned(_)));
    }
}
