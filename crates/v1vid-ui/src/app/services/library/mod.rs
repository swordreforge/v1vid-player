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
mod tests;
