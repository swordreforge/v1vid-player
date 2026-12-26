//! Wall and album cover thumbnail warming.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use iced::Task;

use crate::app::{App, Message, View, WallArt};
use crate::library::WallEffect;
use crate::wall;

/// Extra distance around the visible wall whose textures are kept warm.
pub(super) const WALL_PREWARM_MARGIN: f32 = 360.0;
/// Upper bound on warm albums (visible tiles are always included) so holding
/// GPU textures for a huge library cannot grow without limit.
pub(super) const WALL_WARM_LIMIT: usize = 32;

impl App {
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
    pub(super) fn wall_warm_keys(&self) -> HashSet<String> {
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
}
