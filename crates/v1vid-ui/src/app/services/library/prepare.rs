//! Library snapshot preparation on a background worker.

use std::collections::HashMap;
use std::sync::Arc;

use v1vid_core::api::{LibrarySnapshot, LibrarySync};
use v1vid_core::variant::quality_label;

use crate::app::format_ms;
use crate::library::{AlbumGroup, WallFacet, wall_groups};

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
