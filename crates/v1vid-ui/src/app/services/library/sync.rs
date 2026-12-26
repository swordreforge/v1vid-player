//! Snapshot application, wall grouping, filtering and layout.

use std::collections::HashSet;
use std::sync::Arc;

use iced::Task;

use v1vid_core::api::{self, LibraryRow};

use super::prepare::{LibraryDerived, LibraryPrepared, prepare_library};
use crate::app::{App, Message};
use crate::background;
use crate::library::{VocalFilter, WallEffect, WallFacet, sort_wall_groups};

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
}

impl App {
    /// Recomputes the filtered wall groups and their packed layout. Called
    /// only when the library, query, facet or window width changes; redraws
    /// and pointer moves reuse the result.
    pub(crate) fn refresh_wall_view(&mut self) {
        // Any layout/filter change invalidates the tile and anchor the info
        // card was opened against.
        self.wall_info = None;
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
}

impl App {
    #[cfg(test)]
    pub(crate) fn visible_group_count(&self) -> usize {
        self.visible_indices.len()
    }
}

/// Case-insensitive `contains` against an already-lowercased query, without
/// allocating a lowercase copy for every field of every track.
pub(super) fn contains_lower(haystack: &str, query_lower: &str) -> bool {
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
pub(super) fn track_matches(track: LibraryRow<'_>, query_lower: &str) -> bool {
    contains_lower(track.title(), query_lower)
        || contains_lower(track.artist(), query_lower)
        || contains_lower(track.path(), query_lower)
        || track
            .media_path()
            .is_some_and(|path| contains_lower(path, query_lower))
}
