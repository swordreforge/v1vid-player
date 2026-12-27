//! rkyv IPC payloads: hostile binary snapshots, sync deltas and playlists.
//!
//! The daemon and clients validate every received rkyv frame with `bytecheck`
//! before accessing it. Once decoded, rows and strings are indexed by attacker
//! controlled integers, and `LibrarySync` additionally feeds `merge_delta`.
//! None of those paths may panic or allocate unbounded state.

#![no_main]

use libfuzzer_sys::fuzz_target;
use v1vid_core::api::{LibrarySnapshot, LibrarySync, PlaylistSnapshot};

fn snapshot_eq(left: &LibrarySnapshot, right: &LibrarySnapshot) -> bool {
    left.strings == right.strings
        && left.tracks.len() == right.tracks.len()
        && left.tracks.iter().zip(&right.tracks).all(|(a, b)| {
            a.path == b.path
                && a.title == b.title
                && a.artist == b.artist
                && a.album == b.album
                && a.album_artist == b.album_artist
                && a.track_no == b.track_no
                && a.disc_no == b.disc_no
                && a.duration_ms == b.duration_ms
                && a.bitrate == b.bitrate
                && a.sample_rate == b.sample_rate
                && a.channels == b.channels
                && a.codec == b.codec
                && a.cover_path == b.cover_path
                && a.size == b.size
                && a.media_path == b.media_path
                && a.reference_state == b.reference_state
                && a.reference_keeper == b.reference_keeper
                && a.reference_invalid_code == b.reference_invalid_code
        })
}

fn playlist_eq(left: &PlaylistSnapshot, right: &PlaylistSnapshot) -> bool {
    snapshot_eq(&left.tracks, &right.tracks)
        && left.entries.len() == right.entries.len()
        && left
            .entries
            .iter()
            .zip(&right.entries)
            .all(|(a, b)| a.path == b.path && a.track == b.track)
}

fn sync_eq(left: &LibrarySync, right: &LibrarySync) -> bool {
    left.revision == right.revision
        && left.full == right.full
        && left.removed == right.removed
        && match (&left.snapshot, &right.snapshot) {
            (Some(a), Some(b)) => snapshot_eq(a, b),
            (None, None) => true,
            _ => false,
        }
}

fuzz_target!(|data: &[u8]| {
    if let Ok(snapshot) = LibrarySnapshot::from_rkyv(data) {
        let mut buffer = Vec::new();
        snapshot
            .to_rkyv_into(&mut buffer)
            .expect("a validated snapshot encodes");
        let again = LibrarySnapshot::from_rkyv(&buffer).expect("encoded snapshot validates");
        assert!(snapshot_eq(&snapshot, &again));

        for row in snapshot.rows() {
            let _ = (
                row.path(),
                row.title(),
                row.artist(),
                row.album(),
                row.album_artist(),
                row.codec(),
                row.cover_path(),
                row.media_path(),
                row.media(),
                row.reference_state(),
                row.reference_keeper(),
                row.reference_invalid_code(),
                row.is_reference(),
                row.is_reference_active(),
                row.track_no(),
                row.disc_no(),
                row.duration_ms(),
                row.bitrate(),
                row.sample_rate(),
                row.channels(),
                row.size(),
            );
        }

        let removed = snapshot
            .row(0)
            .map(|row| vec![row.path().to_owned(), "/fuzz/missing".to_string()])
            .unwrap_or_else(|| vec!["/fuzz/missing".to_string()]);
        let mut merged = snapshot.clone();
        merged.merge_delta(snapshot, &removed);
        let mut merged_bytes = Vec::new();
        merged
            .to_rkyv_into(&mut merged_bytes)
            .expect("a merged snapshot encodes");
        assert!(LibrarySnapshot::from_rkyv(&merged_bytes).is_ok());
    }

    if let Ok(sync) = LibrarySync::from_rkyv(data) {
        let mut buffer = Vec::new();
        sync.to_rkyv_into(&mut buffer)
            .expect("a validated sync encodes");
        let again = LibrarySync::from_rkyv(&buffer).expect("encoded sync validates");
        assert!(sync_eq(&sync, &again));

        if let Some(update) = sync.snapshot.clone() {
            let mut from_empty = LibrarySnapshot::default();
            from_empty.merge_delta(update.clone(), &sync.removed);
            let mut empty_bytes = Vec::new();
            from_empty
                .to_rkyv_into(&mut empty_bytes)
                .expect("delta into an empty snapshot encodes");
            assert!(LibrarySnapshot::from_rkyv(&empty_bytes).is_ok());

            let mut from_self = update.clone();
            from_self.merge_delta(update, &sync.removed);
            let mut self_bytes = Vec::new();
            from_self
                .to_rkyv_into(&mut self_bytes)
                .expect("delta into itself encodes");
            assert!(LibrarySnapshot::from_rkyv(&self_bytes).is_ok());
        }
    }

    if let Ok(playlist) = PlaylistSnapshot::from_rkyv(data) {
        let mut buffer = Vec::new();
        playlist
            .to_rkyv_into(&mut buffer)
            .expect("a validated playlist encodes");
        let again = PlaylistSnapshot::from_rkyv(&buffer).expect("encoded playlist validates");
        assert!(playlist_eq(&playlist, &again));
        for row in playlist.rows() {
            let _ = row.path();
            let _ = row.track().map(|track| track.path());
        }
    }
});
