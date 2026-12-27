use super::*;
use std::borrow::Cow;
use std::sync::Arc;

use v1vid_core::api::{LibrarySnapshot, LibrarySync};
use v1vid_core::model::Track;
use v1vid_core::scan::ScanStatus;

use crate::app::services::library::albums::AlbumVocalCounts;
use crate::app::{App, View, WallArt};
use crate::library::{VocalFilter, WallFacet};
use crate::wall;

fn status(running: bool, generation: u64) -> ScanStatus {
    ScanStatus {
        running,
        generation,
        ..ScanStatus::default()
    }
}

#[test]
fn album_info_counts_vocal_classes_and_quality_groups() {
    let tracks = vec![
        Track {
            path: "/music/a.flac".into(),
            title: "A".into(),
            artist: "Artist".into(),
            album: "Info".into(),
            codec: Some("Flac".into()),
            sample_rate: Some(44_100),
            bitrate: Some(900),
            ..Track::default()
        },
        Track {
            path: "/music/b.flac".into(),
            title: "B".into(),
            artist: "Artist".into(),
            album: "Info".into(),
            codec: Some("Flac".into()),
            sample_rate: Some(44_100),
            bitrate: Some(1014),
            ..Track::default()
        },
        Track {
            path: "/music/c.mp3".into(),
            title: "C".into(),
            artist: "Artist".into(),
            album: "Info".into(),
            codec: Some("Mpeg".into()),
            sample_rate: Some(44_100),
            bitrate: Some(320),
            ..Track::default()
        },
        Track {
            path: "/music/d.flac".into(),
            title: "D".into(),
            artist: "Artist".into(),
            album: "Info".into(),
            codec: Some("Flac".into()),
            sample_rate: Some(96_000),
            bitrate: Some(2_000),
            ..Track::default()
        },
    ];
    let mut app = app_with_library(tracks);
    let snapshot = v1vid_core::api::VocalSnapshot {
        revision: 1,
        entries: vec![
            v1vid_core::api::VocalEntry {
                path: "/music/a.flac".into(),
                class: v1vid_core::api::VocalClass::Vocal,
                score: None,
                source: v1vid_core::api::VocalSource::Model,
                model_id: None,
            },
            v1vid_core::api::VocalEntry {
                path: "/music/b.flac".into(),
                class: v1vid_core::api::VocalClass::Instrumental,
                score: None,
                source: v1vid_core::api::VocalSource::Manual,
                model_id: None,
            },
            v1vid_core::api::VocalEntry {
                path: "/music/d.flac".into(),
                class: v1vid_core::api::VocalClass::Unknown,
                score: None,
                source: v1vid_core::api::VocalSource::Model,
                model_id: None,
            },
        ],
    };
    app.vocal_derived = crate::app::services::derive_vocal(&snapshot, &app.tracks);
    let group = app.album_group("Info").expect("album group");

    assert_eq!(
        app.album_vocal_counts(group),
        AlbumVocalCounts {
            vocal: 1,
            instrumental: 1,
            unknown: 1,
            unclassified: 1,
        }
    );
    assert_eq!(
        app.album_quality_counts(group),
        vec![
            ("FLAC 44.1k".to_string(), 2),
            ("FLAC 96k".to_string(), 1),
            ("MP3 44.1k 320k".to_string(), 1),
        ]
    );
}

#[test]
fn right_click_opens_album_info_for_the_tile_under_the_pointer() {
    let mut app = App {
        view: View::Library,
        window_width: 800.0,
        window_height: 600.0,
        wall_size: [800.0, 600.0],
        ..App::default()
    };
    let tracks = vec![Track {
        path: "/music/info.flac".into(),
        title: "Song".into(),
        artist: "Artist".into(),
        album: "Info Album".into(),
        ..Track::default()
    }];
    let prepared = prepare_library(
        LibrarySync::full(1, LibrarySnapshot::from_tracks(tracks)),
        &app.tracks,
        app.wall_facet,
    );
    let _ = app.apply_library(Ok(prepared));
    let (x, y) = tile_screen_center(&app, "Info Album").expect("visible tile");

    app.wall_hover = Some([x, y]);
    app.wall_info_pressed();
    let info = app.wall_info.as_ref().expect("info card");
    assert_eq!(info.key, "Info Album");
    assert_eq!(info.anchor, [x, y]);

    // A right-click without a tile under the pointer closes the card.
    app.wall_hover = None;
    app.wall_info_pressed();
    assert!(app.wall_info.is_none());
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
            if x + placement.width > 0.0 && x < width && y + placement.height > 0.0 && y < height {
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
    assert!(
        app.album_art_requested
            .as_ref()
            .is_some_and(|(requested_key, requested_handle)| {
                requested_key == &key && requested_handle.id() == handle.id()
            })
    );

    app.apply_album_art_allocation(key.clone(), handle.clone(), Ok(fake_allocation(&handle)));
    assert!(app.album_art_allocation.is_some());
    assert!(app.album_art_requested.is_none());

    // An answer for another album cannot displace the open one.
    app.apply_album_art_allocation("Other".into(), handle.clone(), Ok(fake_allocation(&handle)));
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
