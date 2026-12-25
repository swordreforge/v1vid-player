#![no_main]

use std::path::Path;

use libfuzzer_sys::fuzz_target;

use v1vid_core::metadata::matching::{LocalAlignFile, align, dur_score, score_candidate};
use v1vid_core::metadata::normalize::{
    ContextFile, album_context, album_variants, base_title, build_queries, clean_album,
    clean_title, is_technical, norm, parse_and_clean, parse_track_name, sim,
};
use v1vid_core::metadata::providers::{AlbumCandidate, CandidateTrack};
use v1vid_core::api::dto::MetadataSource;

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let _ = norm(&text);
    let _ = base_title(&text);
    let _ = clean_album(&text);
    let _ = clean_title(&text);
    let _ = is_technical(&text);
    let _ = album_variants(&text);
    let _ = parse_track_name(&text);
    let _ = parse_and_clean(&text);
    let _ = sim(&text, &text);
    let queries = build_queries(&text, &text, &[text.to_string(), text.to_string()]);
    assert!(queries.len() <= 6);
    assert!(queries.iter().all(|query| !query.trim().is_empty()));

    let files = [ContextFile {
        path: Path::new("/music/Artist/Album/01 - Track.flac"),
        title: Some(&text),
        artist: Some(&text),
        album: Some(&text),
        album_artist: Some(&text),
    }];
    let _ = album_context(&files, Some(Path::new("/music")));

    let d1 = f64::from(data.first().copied().unwrap_or(0)) / 25.0;
    let d2 = f64::from(data.get(1).copied().unwrap_or(0)) / 25.0;
    let ds = dur_score(&[d1, d2], &[d1]);
    assert!((0.0..=1.0).contains(&ds), "{ds}");

    let candidate = AlbumCandidate {
        source: MetadataSource::Deezer,
        id: "1".into(),
        album: text.to_string(),
        artist: text.to_string(),
        track_count: data.get(2).copied().unwrap_or(0) as usize,
        cover: None,
        date: String::new(),
    };
    let tracks = vec![
        CandidateTrack {
            title: text.to_string(),
            artist: text.to_string(),
            duration_s: d1,
            track: 1,
            disc: 1,
        },
        CandidateTrack {
            title: text.to_string(),
            artist: text.to_string(),
            duration_s: d2,
            track: 2,
            disc: 1,
        },
    ];
    let score = score_candidate(&candidate, &text, &text, &[d1, d2], Some(&tracks));
    assert!(score.is_finite() && (0.0..=1.0).contains(&score), "{score}");

    let local_files = [
        LocalAlignFile {
            index: 0,
            duration_s: d1,
            disc: 1,
            track: 1,
        },
        LocalAlignFile {
            index: 1,
            duration_s: d2,
            disc: 1,
            track: 2,
        },
    ];
    let pairs = align(&local_files, &tracks);
    assert!(pairs.len() <= 2);
    assert!(pairs.iter().all(|(file, track)| *file < 2 && *track < 2));
});
