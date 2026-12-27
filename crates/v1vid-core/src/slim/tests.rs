use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::api::dto::{
    SlimAnalyzeOptions, SlimKind, SlimPlanRequest, SlimPurgeRequest, SlimRemoval, SlimResult,
    VocalClass,
};
use crate::db::Db;
use crate::model::Track;

use super::analysis::analyze_with_progress;
use super::apply::{recover_interrupted, run_apply, run_rollback};
use super::fingerprint::{
    AudioFingerprint, FingerprintFrame, MAX_MISMATCH_RUN_FRAMES, RECORDING_COVERAGE_MIN,
    VARIANT_FINGERPRINT_MIN, compare_fingerprints, fingerprint_audio,
    fingerprint_audio_with_duration,
};
use super::hash::sha256_file;
use super::journal::{
    SlimJournal, SlimJournalEntry, load_journal, now_secs, prune_journals, scan_journals,
    write_journal,
};
use super::purge::run_purge;
use super::{SlimJob, SlimPaths};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let index = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("v1vid-slim-{name}-{}-{index}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_wav(path: &Path, rate: u32, samples: &[i16], with_junk: bool) {
    let data_len = samples.len() * 2;
    let junk_len = if with_junk { 16usize } else { 0 };
    let junk_chunk = if with_junk { 8 + junk_len } else { 0 };
    let riff_size = 4 + 24 + junk_chunk + 8 + data_len;
    let mut bytes = Vec::with_capacity(8 + riff_size);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(riff_size as u32).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&(rate * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    if with_junk {
        bytes.extend_from_slice(b"JUNK");
        bytes.extend_from_slice(&(junk_len as u32).to_le_bytes());
        bytes.extend_from_slice(&vec![0u8; junk_len]);
    }
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(data_len as u32).to_le_bytes());
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    fs::write(path, bytes).unwrap();
}

fn signal(rate: u32, seconds: f32, variant: u32) -> Vec<i16> {
    let frames = (rate as f32 * seconds).round() as usize;
    let mut samples = Vec::with_capacity(frames);
    let variant = variant as f32;
    let two_pi = 2.0 * std::f32::consts::PI;
    for index in 0..frames {
        let t = index as f32 / rate as f32;
        let env = 0.45 + 0.35 * (two_pi * 0.31 * t + variant).sin();
        let a = (two_pi * (220.0 + 37.0 * variant) * (1.0 + 0.12 * (0.6 * t).sin()) * t).sin();
        let b = (two_pi * (415.0 + 53.0 * variant) * t + 1.3 * (1.1 * t).sin()).sin();
        let c = (two_pi * (660.0 + 71.0 * variant) * t + 2.1 * (0.45 * t).sin()).sin();
        let d = (two_pi * (980.0 + 29.0 * variant) * t + 0.7 * (1.7 * t).sin()).sin();
        let sample = (0.32 * a + 0.26 * b + 0.2 * c + 0.14 * d) * env;
        samples.push((sample * 0.85 * 32767.0).clamp(-32768.0, 32767.0) as i16);
    }
    samples
}

fn wav_track(
    path: &Path,
    rate: u32,
    frames: usize,
    title: &str,
    artist: &str,
    album: &str,
) -> Track {
    let metadata = fs::metadata(path).unwrap();
    Track {
        path: path.to_string_lossy().to_string(),
        title: title.into(),
        artist: artist.into(),
        album: album.into(),
        duration_ms: (frames as u64 * 1000) / u64::from(rate),
        bitrate: Some(rate * 16 / 1000),
        sample_rate: Some(rate),
        channels: Some(1),
        codec: Some("Wav".into()),
        size: metadata.len(),
        ..Track::default()
    }
}

const FIXTURE_SONG_44K: &[u8] = include_bytes!("../../tests/fixtures/slim/song_44k.flac");
const FIXTURE_SONG_48K: &[u8] = include_bytes!("../../tests/fixtures/slim/song_48k.flac");
const FIXTURE_MP3_128: &[u8] = include_bytes!("../../tests/fixtures/slim/song_mp3_128.mp3");
const FIXTURE_MP3_320: &[u8] = include_bytes!("../../tests/fixtures/slim/song_mp3_320.mp3");
const FIXTURE_AAC_128: &[u8] = include_bytes!("../../tests/fixtures/slim/song_aac_128.m4a");
const FIXTURE_OPUS_128: &[u8] = include_bytes!("../../tests/fixtures/slim/song_opus_128.opus");
const FIXTURE_OTHER_44K: &[u8] = include_bytes!("../../tests/fixtures/slim/other_44k.flac");
const FIXTURE_PARTIAL_44K: &[u8] = include_bytes!("../../tests/fixtures/slim/partial_44k.flac");

fn fixture_track(
    directory: &Path,
    filename: &str,
    bytes: &[u8],
    codec: &str,
    bitrate: u32,
    sample_rate: u32,
) -> Track {
    let path = directory.join(filename);
    fs::write(&path, bytes).unwrap();
    let metadata = fs::metadata(&path).unwrap();
    Track {
        path: path.to_string_lossy().to_string(),
        title: "Fixture Song".into(),
        artist: "Fixture Artist".into(),
        album: "Fixture Album".into(),
        duration_ms: 8_500,
        bitrate: Some(bitrate),
        sample_rate: Some(sample_rate),
        channels: Some(1),
        codec: Some(codec.into()),
        size: metadata.len(),
        ..Track::default()
    }
}

fn complete_track(mut track: Track) -> Track {
    track.cover_path = Some("/covers/cover.jpg".into());
    track.track_no = Some(3);
    track.disc_no = Some(1);
    track.year = Some(2020);
    track.genre = Some("Pop".into());
    track.album_artist = Some(track.artist.clone());
    track
}

fn analyze(
    db: &Db,
    options: &SlimAnalyzeOptions,
) -> crate::error::Result<crate::api::dto::SlimResult> {
    analyze_with_cache(db, options, None)
}

fn analyze_with_cache(
    db: &Db,
    options: &SlimAnalyzeOptions,
    cache_dir: Option<&Path>,
) -> crate::error::Result<crate::api::dto::SlimResult> {
    let mut progress = |_update| {};
    let cancel = || false;
    analyze_with_progress(db, options, cache_dir, &mut progress, &cancel)
}

#[test]
fn exact_duplicates_prefer_complete_metadata_and_report_bytes() {
    let temp = TempDir::new("exact");
    let rate = 44_100;
    let samples = signal(rate, 10.0, 0);
    let a = temp.path().join("a.wav");
    let b = temp.path().join("b.wav");
    write_wav(&a, rate, &samples, false);
    fs::copy(&a, &b).unwrap();

    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    let track_a = wav_track(&a, rate, samples.len(), "Song", "Artist", "Album");
    let track_b = complete_track(wav_track(
        &b,
        rate,
        samples.len(),
        "Song",
        "Artist",
        "Album",
    ));
    db.upsert_track(&track_a).unwrap();
    db.upsert_track(&track_b).unwrap();

    let result = analyze(
        &db,
        &SlimAnalyzeOptions {
            fingerprint: false,
            ..SlimAnalyzeOptions::default()
        },
    )
    .unwrap();
    assert!(result.read_only);
    assert_eq!(result.summary.exact_files, 1);
    assert_eq!(result.summary.groups, 1);
    assert_eq!(result.groups.len(), 1);
    let group = &result.groups[0];
    assert_eq!(group.kind, SlimKind::ExactFile);
    assert_eq!(group.keeper.as_deref(), Some(track_b.path.as_str()));
    assert_eq!(group.bytes_reclaimable, track_a.size);
    assert_eq!(group.entries.len(), 2);
    assert_eq!(group.entries.iter().filter(|entry| entry.keeper).count(), 1);
    assert!(group.conflicts.is_empty());
    assert_eq!(result.summary.bytes_reclaimable, track_a.size);
}

#[test]
fn identical_pcm_in_different_containers_groups_as_audio_identical() {
    let temp = TempDir::new("pcm");
    let rate = 44_100;
    let samples = signal(rate, 10.0, 0);
    let a = temp.path().join("a.wav");
    let b = temp.path().join("b.wav");
    write_wav(&a, rate, &samples, true);
    write_wav(&b, rate, &samples, false);

    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    let track_a = wav_track(&a, rate, samples.len(), "Song", "Artist", "Album");
    let track_b = wav_track(&b, rate, samples.len(), "Song", "Artist", "Album");
    db.upsert_track(&track_a).unwrap();
    db.upsert_track(&track_b).unwrap();

    let result = analyze(
        &db,
        &SlimAnalyzeOptions {
            fingerprint: false,
            ..SlimAnalyzeOptions::default()
        },
    )
    .unwrap();
    assert_eq!(result.summary.audio_identical, 1);
    assert_eq!(result.summary.exact_files, 0);
    assert_eq!(result.groups.len(), 1);
    let group = &result.groups[0];
    assert_eq!(group.kind, SlimKind::AudioIdentical);
    assert_eq!(group.keeper.as_deref(), Some(track_b.path.as_str()));
    assert_eq!(group.entries.len(), 2);
    assert!(
        group
            .reasons
            .iter()
            .any(|note| note.code == "pcm_identical")
    );
    assert_eq!(result.summary.pcm_hashed, 2);
}

#[test]
fn same_recording_across_sample_rates_matches_by_fingerprint() {
    let temp = TempDir::new("rates");
    let seconds = 10.0;
    let samples_44 = signal(44_100, seconds, 0);
    let samples_48 = signal(48_000, seconds, 0);
    let a = temp.path().join("44.wav");
    let b = temp.path().join("48.wav");
    write_wav(&a, 44_100, &samples_44, false);
    write_wav(&b, 48_000, &samples_48, false);

    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    let track_a = wav_track(&a, 44_100, samples_44.len(), "Song", "Artist", "Album");
    let track_b = wav_track(&b, 48_000, samples_48.len(), "Song", "Artist", "Album");
    db.upsert_track(&track_a).unwrap();
    db.upsert_track(&track_b).unwrap();

    let result = analyze(&db, &SlimAnalyzeOptions::default()).unwrap();
    let group = result
        .groups
        .iter()
        .find(|group| group.kind == SlimKind::SameSongVariant)
        .expect("cross-rate same recording should match");
    assert_eq!(group.entries.len(), 2);
    assert!(group.keeper.is_some());
    assert!(
        group
            .reasons
            .iter()
            .any(|note| note.code == "fingerprint_match")
    );
    assert_eq!(result.summary.fingerprints_computed, 2);
    assert!(group.entries.iter().all(|entry| {
        entry.spectral_ceiling_khz.is_some()
            && entry
                .quality_hint
                .as_deref()
                .is_some_and(|hint| hint.contains("可能为有损转码或低通"))
    }));
}

#[test]
fn different_recordings_with_same_metadata_stay_review_only() {
    let temp = TempDir::new("different");
    let rate = 44_100;
    let first_samples = signal(rate, 10.0, 0);
    let second_samples = signal(rate, 10.0, 1);
    let a = temp.path().join("a.wav");
    let b = temp.path().join("b.wav");
    write_wav(&a, rate, &first_samples, false);
    write_wav(&b, rate, &second_samples, false);

    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    let track_a = wav_track(&a, rate, first_samples.len(), "Song", "Artist", "Album");
    let track_b = wav_track(&b, rate, second_samples.len(), "Song", "Artist", "Album");
    db.upsert_track(&track_a).unwrap();
    db.upsert_track(&track_b).unwrap();

    let result = analyze(&db, &SlimAnalyzeOptions::default()).unwrap();
    assert!(
        !result
            .groups
            .iter()
            .any(|group| group.kind == SlimKind::SameSongVariant)
    );
    let review = result
        .groups
        .iter()
        .find(|group| group.kind == SlimKind::Review)
        .expect("different recordings should go to review");
    assert!(review.keeper.is_none());
    assert!(review.entries.len() >= 2);
    assert!(
        review.reasons.iter().any(|note| {
            note.code == "fingerprint_mismatch" || note.code == "fingerprint_partial_match"
        }),
        "reasons: {:?}",
        review.reasons
    );
    assert_eq!(review.bytes_reclaimable, 0);
}

#[test]
fn partial_recording_overlap_stays_review_only() {
    let temp = TempDir::new("partial");
    let rate = 44_100;
    let base = signal(rate, 10.0, 0);
    let other = signal(rate, 10.0, 1);
    let mut hybrid = base.clone();
    let split = 7 * rate as usize;
    hybrid[split..].copy_from_slice(&other[split..]);
    let a = temp.path().join("a.wav");
    let b = temp.path().join("b.wav");
    write_wav(&a, rate, &base, false);
    write_wav(&b, rate, &hybrid, false);

    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    let track_a = wav_track(&a, rate, base.len(), "Song", "Artist", "Album");
    let track_b = wav_track(&b, rate, hybrid.len(), "Song", "Artist", "Album");
    db.upsert_track(&track_a).unwrap();
    db.upsert_track(&track_b).unwrap();

    let result = analyze(&db, &SlimAnalyzeOptions::default()).unwrap();
    assert!(
        !result
            .groups
            .iter()
            .any(|group| group.kind == SlimKind::SameSongVariant)
    );
    let review = result
        .groups
        .iter()
        .find(|group| group.kind == SlimKind::Review)
        .expect("changed section should stay review-only");
    assert!(review.keeper.is_none());
    assert_eq!(review.bytes_reclaimable, 0);
    assert!(
        review
            .reasons
            .iter()
            .any(|note| note.code == "fingerprint_partial_match"),
        "reasons: {:?}",
        review.reasons
    );
}

#[test]
fn disabled_fingerprint_degrades_variants_to_review() {
    let temp = TempDir::new("disabled");
    let seconds = 10.0;
    let samples_44 = signal(44_100, seconds, 0);
    let samples_48 = signal(48_000, seconds, 0);
    let a = temp.path().join("44.wav");
    let b = temp.path().join("48.wav");
    write_wav(&a, 44_100, &samples_44, false);
    write_wav(&b, 48_000, &samples_48, false);

    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    let track_a = wav_track(&a, 44_100, samples_44.len(), "Song", "Artist", "Album");
    let track_b = wav_track(&b, 48_000, samples_48.len(), "Song", "Artist", "Album");
    db.upsert_track(&track_a).unwrap();
    db.upsert_track(&track_b).unwrap();

    let result = analyze(
        &db,
        &SlimAnalyzeOptions {
            fingerprint: false,
            ..SlimAnalyzeOptions::default()
        },
    )
    .unwrap();
    assert!(
        !result
            .groups
            .iter()
            .any(|group| group.kind == SlimKind::SameSongVariant)
    );
    let review = result
        .groups
        .iter()
        .find(|group| group.kind == SlimKind::Review)
        .expect("disabled fingerprint should not recommend");
    assert!(
        review
            .reasons
            .iter()
            .any(|note| note.code == "fingerprint_disabled")
    );
    assert_eq!(result.summary.fingerprints_computed, 0);
}

#[test]
fn manual_vocal_conflict_blocks_exact_duplicate_recommendation() {
    let temp = TempDir::new("vocal-conflict");
    let rate = 44_100;
    let samples = signal(rate, 10.0, 0);
    let a = temp.path().join("a.wav");
    let b = temp.path().join("b.wav");
    write_wav(&a, rate, &samples, false);
    fs::copy(&a, &b).unwrap();

    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    let track_a = wav_track(&a, rate, samples.len(), "Song", "Artist", "Album");
    let track_b = wav_track(&b, rate, samples.len(), "Song", "Artist", "Album");
    db.upsert_track(&track_a).unwrap();
    db.upsert_track(&track_b).unwrap();
    db.set_vocal_manual(&track_a.path, VocalClass::Vocal)
        .unwrap();
    db.set_vocal_manual(&track_b.path, VocalClass::Instrumental)
        .unwrap();

    let result = analyze(
        &db,
        &SlimAnalyzeOptions {
            fingerprint: false,
            ..SlimAnalyzeOptions::default()
        },
    )
    .unwrap();
    let group = result
        .groups
        .iter()
        .find(|group| group.kind == SlimKind::ExactFile)
        .unwrap();
    assert!(group.keeper.is_none());
    assert_eq!(group.bytes_reclaimable, 0);
    assert!(
        group
            .conflicts
            .iter()
            .any(|note| note.code == "vocal_class_mismatch")
    );
}

#[test]
fn version_and_track_conflicts_block_recommendation() {
    let temp = TempDir::new("metadata-conflict");
    let rate = 44_100;
    let samples = signal(rate, 10.0, 0);
    let a = temp.path().join("a.wav");
    let b = temp.path().join("b.wav");
    write_wav(&a, rate, &samples, false);
    fs::copy(&a, &b).unwrap();

    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    let mut track_a = wav_track(&a, rate, samples.len(), "Song", "Artist", "Album");
    track_a.track_no = Some(1);
    let mut track_b = wav_track(&b, rate, samples.len(), "Song (Live)", "Artist", "Album");
    track_b.track_no = Some(2);
    db.upsert_track(&track_a).unwrap();
    db.upsert_track(&track_b).unwrap();

    let result = analyze(
        &db,
        &SlimAnalyzeOptions {
            fingerprint: false,
            ..SlimAnalyzeOptions::default()
        },
    )
    .unwrap();
    let group = result
        .groups
        .iter()
        .find(|group| group.kind == SlimKind::ExactFile)
        .unwrap();
    assert!(group.keeper.is_none());
    assert_eq!(group.bytes_reclaimable, 0);
    assert!(
        group
            .conflicts
            .iter()
            .any(|note| note.code == "version_mismatch")
    );
    assert!(
        group
            .conflicts
            .iter()
            .any(|note| note.code == "track_number_mismatch")
    );
}

#[cfg(unix)]
#[test]
fn hardlinks_are_reported_without_reclaimable_bytes() {
    let temp = TempDir::new("hardlink");
    let rate = 44_100;
    let samples = signal(rate, 10.0, 0);
    let a = temp.path().join("a.wav");
    let b = temp.path().join("b.wav");
    write_wav(&a, rate, &samples, false);
    fs::hard_link(&a, &b).unwrap();

    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    let track_a = wav_track(&a, rate, samples.len(), "Song", "Artist", "Album");
    let track_b = wav_track(&b, rate, samples.len(), "Song", "Artist", "Album");
    db.upsert_track(&track_a).unwrap();
    db.upsert_track(&track_b).unwrap();

    let result = analyze(
        &db,
        &SlimAnalyzeOptions {
            fingerprint: false,
            ..SlimAnalyzeOptions::default()
        },
    )
    .unwrap();
    assert_eq!(result.summary.hardlinks, 1);
    assert_eq!(result.summary.exact_files, 0);
    let group = result
        .groups
        .iter()
        .find(|group| group.kind == SlimKind::Hardlink)
        .unwrap();
    assert!(group.keeper.is_none());
    assert_eq!(group.bytes_reclaimable, 0);
}

#[test]
fn cue_virtual_tracks_are_skipped_conservatively() {
    let temp = TempDir::new("cue");
    let rate = 44_100;
    let samples = signal(rate, 1.0, 0);
    let media = temp.path().join("album.wav");
    write_wav(&media, rate, &samples, false);
    let media_text = media.to_string_lossy().to_string();

    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    let mut track = wav_track(&media, rate, samples.len(), "Track 1", "Artist", "Album");
    track.path = format!("{media_text}#cue1");
    track.media_path = Some(media_text);
    track.cue_start_ms = Some(0);
    track.cue_end_ms = Some(1000);
    db.upsert_track(&track).unwrap();

    let result = analyze(&db, &SlimAnalyzeOptions::default()).unwrap();
    assert_eq!(result.summary.tracks_scanned, 1);
    assert_eq!(result.summary.skipped_cue, 1);
    assert!(result.groups.is_empty());
}

#[test]
fn cancelled_analysis_returns_cancelled_error() {
    let temp = TempDir::new("cancel");
    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    let mut progress = |_update| {};
    let cancel = || true;
    let error = analyze_with_progress(
        &db,
        &SlimAnalyzeOptions::default(),
        None,
        &mut progress,
        &cancel,
    )
    .unwrap_err();
    assert!(error.to_string().contains("取消"));
}

#[test]
fn compare_fingerprints_tolerates_shift_and_rejects_unrelated_bits() {
    let frames: Vec<FingerprintFrame> = (0..200)
        .map(|index| FingerprintFrame {
            bits: (index as u32)
                .wrapping_mul(2_654_435_761)
                .rotate_left((index % 17) as u32),
            log_power: 1.0 + (index % 7) as f32 * 0.01,
        })
        .collect();
    let first = AudioFingerprint::new(frames, 8_000);
    let shifted = AudioFingerprint::new(
        (0..12)
            .map(|_| FingerprintFrame {
                bits: 0,
                log_power: -20.0,
            })
            .chain(first.frames.iter().copied())
            .collect(),
        8_000,
    );
    let matched = compare_fingerprints(&first, &shifted);
    assert!(matched.similarity > 0.99);
    assert_eq!(matched.shift_frames, 12);

    let unrelated = AudioFingerprint::new(
        (0..first.frames.len())
            .map(|index| FingerprintFrame {
                bits: (index as u32 + 1_000)
                    .wrapping_mul(2_246_822_519)
                    .rotate_left(((index * 3) % 29) as u32),
                log_power: first.frames[index].log_power,
            })
            .collect(),
        8_000,
    );
    let rejected = compare_fingerprints(&first, &unrelated);
    assert!(rejected.similarity < 0.7);
}

#[test]
fn localized_difference_fails_coverage_even_when_average_similarity_passes() {
    let frames: Vec<FingerprintFrame> = (0..200)
        .map(|index| FingerprintFrame {
            bits: (index as u32)
                .wrapping_mul(2_654_435_761)
                .rotate_left((index % 17) as u32),
            log_power: 1.0 + (index % 7) as f32 * 0.01,
        })
        .collect();
    let first = AudioFingerprint::new(frames.clone(), 8_000);
    let changed = AudioFingerprint::new(
        frames
            .into_iter()
            .enumerate()
            .map(|(index, mut frame)| {
                if (100..124).contains(&index) {
                    frame.bits = !frame.bits;
                }
                frame
            })
            .collect(),
        8_000,
    );
    let matched = compare_fingerprints(&first, &changed);
    assert!(
        matched.similarity > VARIANT_FINGERPRINT_MIN,
        "average similarity should still look high: {}",
        matched.similarity
    );
    assert!(matched.matched_fraction < RECORDING_COVERAGE_MIN);
    assert!(matched.longest_mismatch_run >= MAX_MISMATCH_RUN_FRAMES);
    assert!(!matched.matched(VARIANT_FINGERPRINT_MIN));
}

#[test]
fn same_recording_matches_across_many_sample_rates() {
    let temp = TempDir::new("many-rates");
    let seconds = 10.0;
    let rates = [44_100u32, 48_000, 96_000, 192_000];
    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    for rate in rates {
        let samples = signal(rate, seconds, 0);
        let path = temp.path().join(format!("{rate}.wav"));
        write_wav(&path, rate, &samples, false);
        let track = wav_track(&path, rate, samples.len(), "Song", "Artist", "Album");
        db.upsert_track(&track).unwrap();
    }
    let result = analyze(&db, &SlimAnalyzeOptions::default()).unwrap();
    let group = result
        .groups
        .iter()
        .find(|group| group.kind == SlimKind::SameSongVariant)
        .expect("same recording across 44.1/48/96/192 kHz should match");
    assert_eq!(group.entries.len(), rates.len());
    assert_eq!(result.summary.fingerprints_computed, rates.len());
}

#[test]
fn fingerprint_cache_skips_recomputation_and_ignores_corruption() {
    let temp = TempDir::new("cache");
    let seconds = 10.0;
    let samples_44 = signal(44_100, seconds, 0);
    let samples_48 = signal(48_000, seconds, 0);
    let a = temp.path().join("44.wav");
    let b = temp.path().join("48.wav");
    write_wav(&a, 44_100, &samples_44, false);
    write_wav(&b, 48_000, &samples_48, false);

    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    let track_a = wav_track(&a, 44_100, samples_44.len(), "Song", "Artist", "Album");
    let track_b = wav_track(&b, 48_000, samples_48.len(), "Song", "Artist", "Album");
    db.upsert_track(&track_a).unwrap();
    db.upsert_track(&track_b).unwrap();
    let cache_dir = temp.path().join("cache");
    let options = SlimAnalyzeOptions::default();

    let first = analyze_with_cache(&db, &options, Some(&cache_dir)).unwrap();
    assert_eq!(first.summary.fingerprints_computed, 2);
    assert_eq!(first.summary.fingerprints_cached, 0);
    let cache_files: Vec<PathBuf> = fs::read_dir(&cache_dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(cache_files.len(), 2);

    let second = analyze_with_cache(&db, &options, Some(&cache_dir)).unwrap();
    assert_eq!(second.summary.fingerprints_computed, 0);
    assert_eq!(second.summary.fingerprints_cached, 2);
    assert_eq!(
        second
            .groups
            .iter()
            .map(|group| (&group.kind, &group.keeper))
            .collect::<Vec<_>>(),
        first
            .groups
            .iter()
            .map(|group| (&group.kind, &group.keeper))
            .collect::<Vec<_>>()
    );

    fs::write(&cache_files[0], b"corrupt cache").unwrap();
    let third = analyze_with_cache(&db, &options, Some(&cache_dir)).unwrap();
    assert_eq!(third.summary.fingerprints_cached, 1);
    assert_eq!(third.summary.fingerprints_computed, 1);
    assert!(
        third
            .groups
            .iter()
            .any(|group| group.kind == SlimKind::SameSongVariant)
    );
}

#[test]
fn fingerprint_cache_invalidates_when_file_version_changes() {
    let temp = TempDir::new("cache-version");
    let seconds = 10.0;
    let samples_44 = signal(44_100, seconds, 0);
    let samples_48 = signal(48_000, seconds, 0);
    let a = temp.path().join("44.wav");
    let b = temp.path().join("48.wav");
    write_wav(&a, 44_100, &samples_44, false);
    write_wav(&b, 48_000, &samples_48, false);

    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    let track_a = wav_track(&a, 44_100, samples_44.len(), "Song", "Artist", "Album");
    let track_b = wav_track(&b, 48_000, samples_48.len(), "Song", "Artist", "Album");
    db.upsert_track(&track_a).unwrap();
    db.upsert_track(&track_b).unwrap();
    let cache_dir = temp.path().join("cache");
    let options = SlimAnalyzeOptions::default();
    analyze_with_cache(&db, &options, Some(&cache_dir)).unwrap();

    let modified = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
    let file = fs::File::options().write(true).open(&b).unwrap();
    file.set_modified(modified).unwrap();
    let after = analyze_with_cache(&db, &options, Some(&cache_dir)).unwrap();
    assert_eq!(after.summary.fingerprints_cached, 1);
    assert_eq!(after.summary.fingerprints_computed, 1);
}

#[test]
fn spectral_ceiling_reflects_high_frequency_content() {
    let temp = TempDir::new("spectral");
    let rate = 48_000;
    let seconds = 10.0;
    let base = signal(rate, seconds, 0);
    let mut with_high = base.clone();
    let two_pi = 2.0 * std::f32::consts::PI;
    for (index, sample) in with_high.iter_mut().enumerate() {
        let t = index as f32 / rate as f32;
        let mixed = f32::from(*sample) / 32767.0 * 0.7 + (two_pi * 12_000.0 * t).sin() * 0.3;
        *sample = (mixed * 32767.0).clamp(-32768.0, 32767.0) as i16;
    }
    let low_path = temp.path().join("low.wav");
    let high_path = temp.path().join("high.wav");
    write_wav(&low_path, rate, &base, false);
    write_wav(&high_path, rate, &with_high, false);
    let cancel = || false;
    let low = fingerprint_audio_with_duration(&low_path, 10_000, &cancel)
        .unwrap()
        .unwrap();
    let high = fingerprint_audio_with_duration(&high_path, 10_000, &cancel)
        .unwrap()
        .unwrap();
    let low_ceiling = low.spectral_ceiling_khz.expect("low ceiling");
    let high_ceiling = high.spectral_ceiling_khz.expect("high ceiling");
    assert!(low_ceiling < 5.0, "low ceiling {low_ceiling}");
    assert!(high_ceiling > 10.0, "high ceiling {high_ceiling}");
}

#[test]
fn lossy_codec_fixtures_match_lossless_reference() {
    let temp = TempDir::new("lossy-fixtures");
    let fixtures = [
        ("song_44k.flac", FIXTURE_SONG_44K, "Flac", 900, 44_100),
        ("song_48k.flac", FIXTURE_SONG_48K, "Flac", 900, 48_000),
        ("song_mp3_320.mp3", FIXTURE_MP3_320, "Mpeg", 320, 44_100),
        ("song_mp3_128.mp3", FIXTURE_MP3_128, "Mpeg", 128, 44_100),
        ("song_aac_128.m4a", FIXTURE_AAC_128, "Mp4", 128, 44_100),
        ("song_opus_128.opus", FIXTURE_OPUS_128, "Opus", 128, 48_000),
    ];
    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    for (filename, bytes, codec, bitrate, sample_rate) in fixtures {
        let track = fixture_track(temp.path(), filename, bytes, codec, bitrate, sample_rate);
        db.upsert_track(&track).unwrap();
    }
    let result = analyze(&db, &SlimAnalyzeOptions::default()).unwrap();
    let group = result
        .groups
        .iter()
        .find(|group| group.kind == SlimKind::SameSongVariant)
        .unwrap_or_else(|| panic!("lossy fixtures did not group: {:#?}", result.groups));
    assert_eq!(group.entries.len(), fixtures.len());
    assert!(group.keeper.is_some());
    for entry in &group.entries {
        assert!(
            entry.spectral_ceiling_khz.is_some(),
            "missing spectral hint for {}",
            entry.path
        );
        assert!(entry.quality_hint.is_some());
    }
    let ceiling = |suffix: &str| {
        group
            .entries
            .iter()
            .find(|entry| entry.path.ends_with(suffix))
            .and_then(|entry| entry.spectral_ceiling_khz)
            .unwrap_or_else(|| panic!("missing fixture entry {suffix}"))
    };
    let flac_ceiling = ceiling("song_44k.flac");
    let mp3_128_ceiling = ceiling("song_mp3_128.mp3");
    let mp3_320_ceiling = ceiling("song_mp3_320.mp3");
    assert!(flac_ceiling > 19.0, "flac ceiling {flac_ceiling}");
    assert!(mp3_128_ceiling < 19.0, "mp3 128 ceiling {mp3_128_ceiling}");
    assert!(mp3_320_ceiling < 19.0, "mp3 320 ceiling {mp3_320_ceiling}");
    assert!(flac_ceiling - mp3_128_ceiling > 1.0);
}

#[test]
fn fixture_other_recording_stays_review_only() {
    let temp = TempDir::new("other-fixture");
    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    for (filename, bytes) in [
        ("song_44k.flac", FIXTURE_SONG_44K),
        ("other_44k.flac", FIXTURE_OTHER_44K),
    ] {
        let track = fixture_track(temp.path(), filename, bytes, "Flac", 900, 44_100);
        db.upsert_track(&track).unwrap();
    }
    let result = analyze(&db, &SlimAnalyzeOptions::default()).unwrap();
    assert!(
        !result
            .groups
            .iter()
            .any(|group| group.kind == SlimKind::SameSongVariant)
    );
    let review = result
        .groups
        .iter()
        .find(|group| group.kind == SlimKind::Review)
        .expect("different fixture recording should go to review");
    assert!(review.keeper.is_none());
    assert!(review.reasons.iter().any(|note| {
        note.code == "fingerprint_mismatch" || note.code == "fingerprint_partial_match"
    }));
}

#[test]
fn fixture_partial_overlap_stays_review_only() {
    let temp = TempDir::new("partial-fixture");
    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    for (filename, bytes) in [
        ("song_44k.flac", FIXTURE_SONG_44K),
        ("partial_44k.flac", FIXTURE_PARTIAL_44K),
    ] {
        let track = fixture_track(temp.path(), filename, bytes, "Flac", 900, 44_100);
        db.upsert_track(&track).unwrap();
    }
    let result = analyze(&db, &SlimAnalyzeOptions::default()).unwrap();
    assert!(
        !result
            .groups
            .iter()
            .any(|group| group.kind == SlimKind::SameSongVariant)
    );
    let review = result
        .groups
        .iter()
        .find(|group| group.kind == SlimKind::Review)
        .expect("partial fixture recording should go to review");
    assert!(review.keeper.is_none());
    assert!(
        review
            .reasons
            .iter()
            .any(|note| note.code == "fingerprint_partial_match"),
        "reasons: {:?}",
        review.reasons
    );
}

#[test]
fn queue_remap_follows_keeper_and_dedupes_first_slot() {
    let keep = Path::new("/music/a.flac");
    let remove = Path::new("/music/b.flac");
    let other = Path::new("/music/c.flac");
    let keeper_track = Track {
        path: keep.to_string_lossy().into_owned(),
        title: "Song".into(),
        ..Track::default()
    };
    let removed_track = Track {
        path: remove.to_string_lossy().into_owned(),
        title: "Song".into(),
        ..Track::default()
    };
    let other_track = Track {
        path: other.to_string_lossy().into_owned(),
        title: "Other".into(),
        ..Track::default()
    };
    let snapshot = crate::player::PlayerQueueSnapshot {
        tracks: vec![
            removed_track.clone(),
            other_track.clone(),
            keeper_track.clone(),
        ],
        index: 0,
        current: Some(removed_track.clone()),
    };
    let mut replacements = HashMap::new();
    replacements.insert(removed_track.path.clone(), keeper_track.clone());
    let (remapped, changed) = crate::player::remap_queue_snapshot(&snapshot, &replacements);
    assert_eq!(changed, 2);
    let paths: Vec<&str> = remapped
        .tracks
        .iter()
        .map(|track| track.path.as_str())
        .collect();
    assert_eq!(
        paths,
        vec![keeper_track.path.as_str(), other_track.path.as_str()]
    );
    assert_eq!(remapped.index, 0);
    assert_eq!(
        remapped.current.as_ref().map(|track| track.path.as_str()),
        Some(keeper_track.path.as_str())
    );
}

#[test]
fn cancel_during_apply_rolls_back_moved_files() {
    let temp = TempDir::new("apply-cancel");
    let fixture = duplicate_fixture(&temp);
    let job = SlimJob::with_paths(fixture.paths.clone());
    run_job_analysis(&job, &fixture.db);
    let (built, token) = plan_for_remove(&job, &fixture);
    job.request_cancel();
    let error = run_apply(
        &fixture.paths,
        &fixture.db,
        None,
        &fixture.roots,
        built,
        &token,
        &job,
    )
    .unwrap_err();
    assert!(error.to_string().contains("取消"), "{error}");
    assert!(Path::new(&fixture.track_b.path).is_file());
    assert_eq!(
        path_items(&fixture.db, fixture.playlist_id)
            .first()
            .unwrap(),
        &fixture.track_b.path
    );
    assert!(scan_journals(&fixture.paths.journal_dir).is_empty());
    assert!(
        fixture
            .db
            .get_track_by_path(&fixture.track_b.path)
            .unwrap()
            .is_some()
    );
}

#[test]
fn fingerprint_audio_rejects_silence() {
    let temp = TempDir::new("silence");
    let rate = 44_100;
    let samples = vec![0i16; rate as usize * 2];
    let path = temp.path().join("silence.wav");
    write_wav(&path, rate, &samples, false);
    let cancel = || false;
    let fp = fingerprint_audio(&path, &cancel).unwrap().unwrap();
    let other = fingerprint_audio(&path, &cancel).unwrap().unwrap();
    assert_eq!(compare_fingerprints(&fp, &other).similarity, 0.0);
}

fn test_paths(temp: &TempDir) -> SlimPaths {
    SlimPaths {
        cache_dir: temp.path().join("cache"),
        journal_dir: temp.path().join("journal"),
        quarantine_root: temp.path().join("quarantine"),
        organize_journal_dir: temp.path().join("organize-journal"),
        metadata_journal_dir: temp.path().join("metadata-journal"),
    }
}

struct DuplicateFixture {
    db: Arc<Db>,
    paths: SlimPaths,
    roots: Vec<PathBuf>,
    track_a: Track,
    track_b: Track,
    track_c: Track,
    playlist_id: i64,
    missing_path: String,
}

fn duplicate_fixture(temp: &TempDir) -> DuplicateFixture {
    let music = temp.path().join("music");
    fs::create_dir_all(&music).unwrap();
    let rate = 44_100;
    let samples = signal(rate, 10.0, 0);
    let path_a = music.join("a.wav");
    let path_b = music.join("b.wav");
    let path_c = music.join("c.wav");
    write_wav(&path_a, rate, &samples, false);
    fs::copy(&path_a, &path_b).unwrap();
    let other_samples = signal(rate, 10.0, 1);
    write_wav(&path_c, rate, &other_samples, false);

    let db = Arc::new(Db::open(&temp.path().join("db.sqlite")).unwrap());
    let track_a = wav_track(&path_a, rate, samples.len(), "Song", "Artist", "Album");
    let track_b = wav_track(&path_b, rate, samples.len(), "Song", "Artist", "Album");
    let track_c = wav_track(
        &path_c,
        rate,
        other_samples.len(),
        "Other",
        "Artist",
        "Album",
    );
    db.upsert_track(&track_a).unwrap();
    db.upsert_track(&track_b).unwrap();
    db.upsert_track(&track_c).unwrap();
    db.set_vocal_manual(&track_a.path, VocalClass::Instrumental)
        .unwrap();
    db.set_vocal_manual(&track_b.path, VocalClass::Instrumental)
        .unwrap();
    let missing_path = temp
        .path()
        .join("missing.flac")
        .to_string_lossy()
        .into_owned();
    let playlist_id = db.create_playlist("List").unwrap();
    db.set_playlist_items(
        playlist_id,
        &[
            track_b.path.clone(),
            missing_path.clone(),
            track_c.path.clone(),
        ],
    )
    .unwrap();
    let paths = test_paths(temp);
    DuplicateFixture {
        db,
        paths,
        roots: vec![music],
        track_a,
        track_b,
        track_c,
        playlist_id,
        missing_path,
    }
}

fn run_job_analysis(job: &Arc<SlimJob>, db: &Arc<Db>) -> SlimResult {
    assert!(job.start(
        db.clone(),
        SlimAnalyzeOptions {
            fingerprint: false,
            ..SlimAnalyzeOptions::default()
        }
    ));
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let status = job.status();
        if !status.running {
            if let Some(error) = status.last_error {
                panic!("slim analysis failed: {error}");
            }
            assert!(!status.cancelled);
            break;
        }
        assert!(Instant::now() < deadline, "slim analysis timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
    job.result().expect("analysis result")
}

fn plan_for_remove(
    job: &Arc<SlimJob>,
    fixture: &DuplicateFixture,
) -> (super::plan::BuiltSlimPlan, String) {
    let request = SlimPlanRequest {
        removals: vec![SlimRemoval {
            remove: fixture.track_b.path.clone(),
            keeper: fixture.track_a.path.clone(),
            preserve_album_entry: false,
        }],
    };
    let plan = job.plan(&fixture.db, &fixture.roots, &request).unwrap();
    assert!(plan.conflicts.is_empty(), "conflicts: {:?}", plan.conflicts);
    assert!(!plan.token.is_empty());
    assert_eq!(plan.summary.files, 1);
    let token = plan.token.clone();
    let built = job.take_plan_for_token(&token).expect("stored plan");
    (built, token)
}

fn path_items(db: &Db, playlist_id: i64) -> Vec<String> {
    db.playlist_items(playlist_id)
        .unwrap()
        .into_iter()
        .map(|(path, _)| path)
        .collect()
}

fn apply_for_purge(fixture: &DuplicateFixture, job: &Arc<SlimJob>) -> String {
    run_job_analysis(job, &fixture.db);
    let (built, token) = plan_for_remove(job, fixture);
    let quarantine_path = built.public.entries[0].quarantine_path.clone();
    run_apply(
        &fixture.paths,
        &fixture.db,
        None,
        &fixture.roots,
        built,
        &token,
        job,
    )
    .unwrap();
    quarantine_path
}

fn assert_track_fields_equal(left: &Track, right: &Track) {
    assert_eq!(left.path, right.path);
    assert_eq!(left.title, right.title);
    assert_eq!(left.artist, right.artist);
    assert_eq!(left.album, right.album);
    assert_eq!(left.album_artist, right.album_artist);
    assert_eq!(left.track_no, right.track_no);
    assert_eq!(left.disc_no, right.disc_no);
    assert_eq!(left.duration_ms, right.duration_ms);
    assert_eq!(left.bitrate, right.bitrate);
    assert_eq!(left.sample_rate, right.sample_rate);
    assert_eq!(left.channels, right.channels);
    assert_eq!(left.codec, right.codec);
    assert_eq!(left.cover_path, right.cover_path);
    assert_eq!(left.size, right.size);
    assert_eq!(left.media_path, right.media_path);
    assert_eq!(left.cue_start_ms, right.cue_start_ms);
    assert_eq!(left.cue_end_ms, right.cue_end_ms);
}

#[test]
fn apply_and_rollback_restore_files_db_vocal_and_playlists() {
    let temp = TempDir::new("apply-rollback");
    let fixture = duplicate_fixture(&temp);
    let job = SlimJob::with_paths(fixture.paths.clone());
    run_job_analysis(&job, &fixture.db);

    let original_hash = sha256_file(Path::new(&fixture.track_b.path), &|| false)
        .unwrap()
        .unwrap();
    let vocal_b_before = fixture
        .db
        .slim_vocal_snapshot(&fixture.track_b.path)
        .unwrap();
    assert!(vocal_b_before.is_some());
    let vocal_a_before = fixture
        .db
        .slim_vocal_snapshot(&fixture.track_a.path)
        .unwrap();
    let playlist_before = path_items(&fixture.db, fixture.playlist_id);
    assert_eq!(
        playlist_before,
        vec![
            fixture.track_b.path.clone(),
            fixture.missing_path.clone(),
            fixture.track_c.path.clone()
        ]
    );
    let revision_before = fixture.db.library_revision();

    let (built, token) = plan_for_remove(&job, &fixture);
    let quarantine_path = built.public.entries[0].quarantine_path.clone();
    run_apply(
        &fixture.paths,
        &fixture.db,
        None,
        &fixture.roots,
        built,
        &token,
        &job,
    )
    .unwrap();
    let revision_after_apply = fixture.db.library_revision();
    assert!(revision_after_apply > revision_before);

    assert!(!Path::new(&fixture.track_b.path).exists());
    assert!(Path::new(&fixture.track_a.path).is_file());
    let quarantine_file = Path::new(&quarantine_path);
    assert!(quarantine_file.is_file());
    assert_eq!(
        sha256_file(quarantine_file, &|| false).unwrap().unwrap(),
        original_hash
    );
    assert!(
        fixture
            .db
            .get_track_by_path(&fixture.track_b.path)
            .unwrap()
            .is_none()
    );
    assert!(
        fixture
            .db
            .get_track_by_path(&fixture.track_a.path)
            .unwrap()
            .is_some()
    );
    assert!(
        fixture
            .db
            .slim_vocal_snapshot(&fixture.track_b.path)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        fixture
            .db
            .slim_vocal_snapshot(&fixture.track_a.path)
            .unwrap(),
        vocal_a_before
    );
    assert_eq!(
        path_items(&fixture.db, fixture.playlist_id),
        vec![
            fixture.track_a.path.clone(),
            fixture.missing_path.clone(),
            fixture.track_c.path.clone()
        ]
    );
    let journals = scan_journals(&fixture.paths.journal_dir);
    assert_eq!(journals.len(), 1);
    assert_eq!(journals[0].1.state, "applied");
    assert_eq!(journals[0].1.entries[0].state, "db_done");
    assert!(journals[0].1.error.is_none());
    let journal_id = journals[0].1.id.clone();

    run_rollback(&fixture.paths, &fixture.db, None, Some(journal_id), &job).unwrap();
    assert!(fixture.db.library_revision() > revision_after_apply);
    assert!(Path::new(&fixture.track_a.path).is_file());
    assert!(Path::new(&fixture.track_b.path).is_file());
    assert!(!quarantine_file.exists());
    assert_eq!(
        sha256_file(Path::new(&fixture.track_b.path), &|| false)
            .unwrap()
            .unwrap(),
        original_hash
    );
    let restored = fixture
        .db
        .get_track_by_path(&fixture.track_b.path)
        .unwrap()
        .expect("track restored");
    assert_track_fields_equal(&restored, &fixture.track_b);
    assert_eq!(
        fixture
            .db
            .slim_vocal_snapshot(&fixture.track_b.path)
            .unwrap(),
        vocal_b_before
    );
    assert_eq!(
        fixture
            .db
            .slim_vocal_snapshot(&fixture.track_a.path)
            .unwrap(),
        vocal_a_before
    );
    assert_eq!(
        path_items(&fixture.db, fixture.playlist_id),
        playlist_before
    );
    let journals = scan_journals(&fixture.paths.journal_dir);
    assert_eq!(journals[0].1.state, "rolled_back");
    let sync = fixture.db.library_sync(revision_after_apply).unwrap();
    assert!(sync.removed.is_empty());
    assert!(
        sync.snapshot
            .tracks
            .iter()
            .any(|track| track.path == fixture.track_b.path)
    );
}

#[test]
fn apply_rejects_changed_file_and_wrong_token() {
    let temp = TempDir::new("apply-revalidate");
    let fixture = duplicate_fixture(&temp);
    let job = SlimJob::with_paths(fixture.paths.clone());
    run_job_analysis(&job, &fixture.db);
    let (built, token) = plan_for_remove(&job, &fixture);

    // Wrong token is rejected before touching files.
    let wrong = run_apply(
        &fixture.paths,
        &fixture.db,
        None,
        &fixture.roots,
        built.clone(),
        "wrong-token",
        &job,
    );
    assert!(wrong.is_err());
    assert!(Path::new(&fixture.track_b.path).is_file());

    // Changing the file after plan invalidates apply and leaves everything.
    let mut bytes = fs::read(&fixture.track_b.path).unwrap();
    bytes.extend_from_slice(b"changed");
    fs::write(&fixture.track_b.path, bytes).unwrap();
    let error = run_apply(
        &fixture.paths,
        &fixture.db,
        None,
        &fixture.roots,
        built,
        &token,
        &job,
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("变化") || error.to_string().contains("不一致"),
        "unexpected error: {error}"
    );
    assert!(Path::new(&fixture.track_b.path).is_file());
    assert!(!Path::new(&fixture.paths.quarantine_root).exists());
    assert!(
        fixture
            .db
            .get_track_by_path(&fixture.track_b.path)
            .unwrap()
            .is_some()
    );
    assert!(scan_journals(&fixture.paths.journal_dir).is_empty());
}

#[test]
fn plan_blocks_root_overlap_invalid_selection_and_cross_module_journals() {
    let temp = TempDir::new("plan-guards");
    let map_results = |path: &Path, keep: &Path| SlimPlanRequest {
        removals: vec![SlimRemoval {
            remove: path.to_string_lossy().into_owned(),
            keeper: keep.to_string_lossy().into_owned(),
            preserve_album_entry: false,
        }],
    };

    // Quarantine overlapping a music root is rejected.
    let mut fixture = duplicate_fixture(&temp);
    fixture.paths.quarantine_root = fixture.roots[0].join("quarantine");
    let job = SlimJob::with_paths(fixture.paths.clone());
    run_job_analysis(&job, &fixture.db);
    let error = job
        .plan(
            &fixture.db,
            &fixture.roots,
            &map_results(
                Path::new(&fixture.track_b.path),
                Path::new(&fixture.track_a.path),
            ),
        )
        .unwrap_err();
    assert!(error.to_string().contains("隔离目录"), "{error}");

    // Cross-module unrolled journal blocks; rolled_back journal no longer does.
    let temp2 = TempDir::new("plan-guards-journal");
    let fixture = duplicate_fixture(&temp2);
    let job = SlimJob::with_paths(fixture.paths.clone());
    run_job_analysis(&job, &fixture.db);
    fs::create_dir_all(&fixture.paths.organize_journal_dir).unwrap();
    let fake_journal = fixture.paths.organize_journal_dir.join("old.json");
    let write_fake = |state: &str| {
        let value = serde_json::json!({
            "id": "old",
            "state": state,
            "files": [{ "source": fixture.track_b.path }],
        });
        fs::write(&fake_journal, serde_json::to_vec(&value).unwrap()).unwrap();
    };
    write_fake("applied");
    let request = map_results(
        Path::new(&fixture.track_b.path),
        Path::new(&fixture.track_a.path),
    );
    let blocked = job.plan(&fixture.db, &fixture.roots, &request).unwrap();
    assert!(blocked.token.is_empty());
    assert_eq!(blocked.summary.conflicts, 1);
    assert_eq!(blocked.conflicts[0].code, "organize_journal");
    write_fake("rolled_back");
    let allowed = job.plan(&fixture.db, &fixture.roots, &request).unwrap();
    assert!(allowed.conflicts.is_empty());
    assert!(!allowed.token.is_empty());

    // Metadata journal (and corrupt journal) blocks conservatively too.
    fs::create_dir_all(&fixture.paths.metadata_journal_dir).unwrap();
    let metadata_journal = fixture.paths.metadata_journal_dir.join("meta.json");
    let metadata_value = serde_json::json!({
        "id": "meta",
        "state": "applied",
        "files": [{ "path": fixture.track_b.path }],
    });
    fs::write(
        &metadata_journal,
        serde_json::to_vec(&metadata_value).unwrap(),
    )
    .unwrap();
    let blocked = job.plan(&fixture.db, &fixture.roots, &request).unwrap();
    assert_eq!(blocked.conflicts[0].code, "metadata_journal");
    fs::write(&metadata_journal, b"not json").unwrap();
    let blocked = job.plan(&fixture.db, &fixture.roots, &request).unwrap();
    assert_eq!(blocked.conflicts[0].code, "metadata_journal");
    assert!(blocked.conflicts[0].message.contains("不可读"));
    fs::remove_file(&metadata_journal).unwrap();

    // Invalid selections: remove == keeper, and keeper also selected for removal.
    let invalid = job
        .plan(
            &fixture.db,
            &fixture.roots,
            &SlimPlanRequest {
                removals: vec![
                    SlimRemoval {
                        remove: fixture.track_a.path.clone(),
                        keeper: fixture.track_a.path.clone(),
                        preserve_album_entry: false,
                    },
                    SlimRemoval {
                        remove: fixture.track_b.path.clone(),
                        keeper: fixture.track_c.path.clone(),
                        preserve_album_entry: false,
                    },
                ],
            },
        )
        .unwrap();
    assert!(invalid.token.is_empty());
    assert!(
        invalid
            .conflicts
            .iter()
            .any(|conflict| conflict.code == "keeper_is_removal")
    );
    assert!(
        invalid
            .conflicts
            .iter()
            .any(|conflict| conflict.code == "not_in_analysis_group")
    );

    // Stale analysis result is rejected after the library revision changes.
    fixture.db.upsert_track(&fixture.track_c).unwrap();
    let stale = job.plan(&fixture.db, &fixture.roots, &request);
    assert!(
        stale
            .err()
            .is_some_and(|error| error.to_string().contains("发生变化"))
    );
}

#[test]
fn rollback_conflict_preserves_external_file_and_quarantine() {
    let temp = TempDir::new("rollback-conflict");
    let fixture = duplicate_fixture(&temp);
    let job = SlimJob::with_paths(fixture.paths.clone());
    run_job_analysis(&job, &fixture.db);
    let (built, token) = plan_for_remove(&job, &fixture);
    let quarantine_path = built.public.entries[0].quarantine_path.clone();
    run_apply(
        &fixture.paths,
        &fixture.db,
        None,
        &fixture.roots,
        built,
        &token,
        &job,
    )
    .unwrap();

    fs::write(&fixture.track_b.path, b"external replacement").unwrap();
    let error = run_rollback(&fixture.paths, &fixture.db, None, None, &job).unwrap_err();
    assert!(error.to_string().contains("冲突"), "{error}");
    assert_eq!(
        fs::read(&fixture.track_b.path).unwrap(),
        b"external replacement"
    );
    assert!(Path::new(&quarantine_path).is_file());
    assert!(
        fixture
            .db
            .get_track_by_path(&fixture.track_b.path)
            .unwrap()
            .is_none()
    );
    let journals = scan_journals(&fixture.paths.journal_dir);
    assert_eq!(journals[0].1.state, "rolled_back");
    assert!(journals[0].1.error.is_some());
    assert!(
        journals[0]
            .1
            .warnings
            .iter()
            .any(|warning| warning.contains("冲突"))
    );
}

#[test]
fn recovery_restores_partial_move_interrupted_before_db_commit() {
    let temp = TempDir::new("recovery-partial-move");
    let fixture = duplicate_fixture(&temp);
    // Add a second exact duplicate pair so the journal has two entries.
    let samples = signal(44_100, 10.0, 1);
    let path_d = temp.path().join("music").join("d.wav");
    write_wav(&path_d, 44_100, &samples, false);
    let track_d = wav_track(&path_d, 44_100, samples.len(), "Other", "Artist", "Album");
    fixture.db.upsert_track(&track_d).unwrap();
    let job = SlimJob::with_paths(fixture.paths.clone());
    run_job_analysis(&job, &fixture.db);

    let request = SlimPlanRequest {
        removals: vec![
            SlimRemoval {
                remove: fixture.track_b.path.clone(),
                keeper: fixture.track_a.path.clone(),
                preserve_album_entry: false,
            },
            SlimRemoval {
                remove: track_d.path.clone(),
                keeper: fixture.track_c.path.clone(),
                preserve_album_entry: false,
            },
        ],
    };
    let plan = job.plan(&fixture.db, &fixture.roots, &request).unwrap();
    assert!(plan.conflicts.is_empty(), "{:?}", plan.conflicts);
    assert_eq!(plan.entries.len(), 2);
    let token = plan.token.clone();
    let built = job.take_plan_for_token(&token).unwrap();

    // Simulate a crash after moving the first file but before moving the second.
    let created_at = now_secs();
    let mut playlist_mapping = HashMap::new();
    playlist_mapping.insert(fixture.track_b.path.clone(), fixture.track_a.path.clone());
    playlist_mapping.insert(track_d.path.clone(), fixture.track_c.path.clone());
    let playlists = fixture.db.slim_playlist_changes(&playlist_mapping).unwrap();
    let mut entries = Vec::new();
    for entry in &built.public.entries {
        entries.push(SlimJournalEntry {
            remove_path: entry.remove.clone(),
            keeper_path: entry.keeper.clone(),
            quarantine_path: entry.quarantine_path.clone(),
            size: entry.size,
            remove_hash: entry.hash.clone(),
            keeper_hash: entry.keeper_hash.clone(),
            state: "planned".into(),
            track: fixture
                .db
                .get_track_by_path(&entry.remove)
                .unwrap()
                .unwrap(),
            vocal: fixture.db.slim_vocal_snapshot(&entry.remove).unwrap(),
            preserve: None,
        });
    }
    let bytes = entries.iter().map(|entry| entry.size).sum();
    let journal = SlimJournal {
        format: super::journal::SLIM_JOURNAL_FORMAT.into(),
        version: super::journal::SLIM_JOURNAL_VERSION,
        checksum: String::new(),
        id: built.operation_id.clone(),
        created_at,
        updated_at: created_at,
        state: "applying".into(),
        phase: Some("prepared".into()),
        error: None,
        warnings: Vec::new(),
        entries,
        playlists,
        player_queue: None,
        bytes,
        manifests: Vec::new(),
        repoints: Vec::new(),
    };
    write_journal(&fixture.paths.journal_dir, &journal).unwrap();
    let first_quarantine = PathBuf::from(&built.public.entries[0].quarantine_path);
    fs::create_dir_all(first_quarantine.parent().unwrap()).unwrap();
    fs::rename(&fixture.track_b.path, &first_quarantine).unwrap();

    let errors = recover_interrupted(&fixture.paths, &fixture.db, None, &job);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(Path::new(&fixture.track_b.path).is_file());
    assert!(path_d.is_file());
    assert!(!first_quarantine.exists());
    assert!(
        fixture
            .db
            .get_track_by_path(&fixture.track_b.path)
            .unwrap()
            .is_some()
    );
    assert!(
        fixture
            .db
            .get_track_by_path(&track_d.path)
            .unwrap()
            .is_some()
    );
    assert_eq!(
        path_items(&fixture.db, fixture.playlist_id)
            .first()
            .unwrap(),
        &fixture.track_b.path
    );
    let journals = scan_journals(&fixture.paths.journal_dir);
    assert_eq!(journals[0].1.state, "rolled_back");
    assert!(journals[0].1.error.is_none());
}

#[test]
fn recovery_waits_and_rolls_back_interrupted_journal() {
    let temp = TempDir::new("recovery");
    let fixture = duplicate_fixture(&temp);
    let job = SlimJob::with_paths(fixture.paths.clone());
    run_job_analysis(&job, &fixture.db);
    let (built, token) = plan_for_remove(&job, &fixture);
    let quarantine_path = built.public.entries[0].quarantine_path.clone();
    run_apply(
        &fixture.paths,
        &fixture.db,
        None,
        &fixture.roots,
        built,
        &token,
        &job,
    )
    .unwrap();

    // Simulate a crash after DB commit but before the journal became applied.
    let (journal_file, mut journal) = {
        let journals = scan_journals(&fixture.paths.journal_dir);
        journals.into_iter().next().unwrap()
    };
    journal.state = "applying".into();
    journal.phase = Some("db_applying".into());
    for entry in &mut journal.entries {
        entry.state = "moved".into();
    }
    write_journal(&fixture.paths.journal_dir, &journal).unwrap();
    // Tampering invalidates checksum and is rejected rather than trusted.
    let original_bytes = fs::read(&journal_file).unwrap();
    let mut tampered = original_bytes.clone();
    if let Some(position) = tampered.windows(8).position(|window| window == b"applying") {
        tampered[position] = b'X';
    }
    fs::write(&journal_file, &tampered).unwrap();
    assert!(load_journal(&journal_file).is_err());
    fs::write(&journal_file, &original_bytes).unwrap();

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_wait = calls.clone();
    assert!(job.start_recovery(fixture.db.clone(), None, move || {
        calls_for_wait.fetch_add(1, Ordering::SeqCst) < 2
    }));
    let deadline = Instant::now() + Duration::from_secs(10);
    while job.running() {
        assert!(Instant::now() < deadline, "recovery timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(calls.load(Ordering::SeqCst) >= 3);
    let status = job.status();
    assert!(status.last_error.is_none(), "{:?}", status.last_error);

    assert!(Path::new(&fixture.track_a.path).is_file());
    assert!(Path::new(&fixture.track_b.path).is_file());
    assert!(!Path::new(&quarantine_path).exists());
    assert!(
        fixture
            .db
            .get_track_by_path(&fixture.track_b.path)
            .unwrap()
            .is_some()
    );
    assert_eq!(
        path_items(&fixture.db, fixture.playlist_id),
        vec![
            fixture.track_b.path.clone(),
            fixture.missing_path.clone(),
            fixture.track_c.path.clone()
        ]
    );
    let journals = scan_journals(&fixture.paths.journal_dir);
    assert_eq!(journals[0].1.state, "rolled_back");
    assert!(journals[0].1.error.is_none());

    // Direct recovery is idempotent when no journal remains recoverable.
    assert!(recover_interrupted(&fixture.paths, &fixture.db, None, &job).is_empty());
}

#[test]
fn purge_preview_plan_and_irreversible_delete() {
    let temp = TempDir::new("purge");
    let fixture = duplicate_fixture(&temp);
    let job = SlimJob::with_paths(fixture.paths.clone());
    let quarantine_path = apply_for_purge(&fixture, &job);
    let journals = scan_journals(&fixture.paths.journal_dir);
    let journal_id = journals[0].1.id.clone();
    let size = fixture.track_b.size;

    let list = job.quarantine_list();
    assert_eq!(list.operations.len(), 1);
    assert_eq!(list.total_files, 1);
    assert_eq!(list.total_bytes, size);
    assert_eq!(list.purgeable_files, 1);
    assert_eq!(list.purgeable_bytes, size);
    let operation = &list.operations[0];
    assert_eq!(operation.id, journal_id);
    assert_eq!(operation.state, "applied");
    assert_eq!(operation.files, 1);
    assert_eq!(operation.quarantined_files, 1);
    assert_eq!(operation.quarantined_bytes, size);
    assert!(operation.purgeable);
    assert_eq!(operation.entries.len(), 1);
    assert_eq!(operation.entries[0].status, "present");
    assert_eq!(operation.entries[0].quarantine_path, quarantine_path);

    // Empty / ambiguous request forms are rejected without deleting.
    assert!(job.purge_plan(&SlimPurgeRequest::default()).is_err());
    assert!(
        job.purge_plan(&SlimPurgeRequest {
            ids: vec![journal_id.clone()],
            all: true,
        })
        .is_err()
    );

    let plan = job
        .purge_plan(&SlimPurgeRequest {
            all: true,
            ..Default::default()
        })
        .unwrap();
    assert!(plan.conflicts.is_empty(), "{:?}", plan.conflicts);
    assert_eq!(plan.ids, vec![journal_id.clone()]);
    assert_eq!(plan.summary.operations, 1);
    assert_eq!(plan.summary.files, 1);
    assert_eq!(plan.summary.bytes, size);
    assert_eq!(plan.entries[0].quarantine_path, quarantine_path);
    assert!(!plan.token.is_empty());
    assert!(Path::new(&quarantine_path).is_file());
    let built = job.take_purge_plan_for_token(&plan.token).unwrap();
    assert!(job.take_purge_plan_for_token(&plan.token).is_none());

    let wrong = run_purge(&fixture.paths, &built, "wrong-token", &job).unwrap_err();
    assert!(wrong.to_string().contains("token"), "{wrong}");
    assert!(Path::new(&quarantine_path).is_file());

    run_purge(&fixture.paths, &built, &plan.token, &job).unwrap();
    assert!(!Path::new(&quarantine_path).exists());
    let journals = scan_journals(&fixture.paths.journal_dir);
    assert_eq!(journals.len(), 1);
    assert_eq!(journals[0].1.id, journal_id);
    assert_eq!(journals[0].1.state, "purged");
    assert_eq!(journals[0].1.phase.as_deref(), Some("purged"));
    assert_eq!(journals[0].1.entries[0].state, "purged");
    assert!(journals[0].1.error.is_none());
    // The library remains cleaned up; permanent purge does not restore tracks.
    assert!(
        fixture
            .db
            .get_track_by_path(&fixture.track_b.path)
            .unwrap()
            .is_none()
    );
    let rollback = run_rollback(
        &fixture.paths,
        &fixture.db,
        None,
        Some(journal_id.clone()),
        &job,
    )
    .unwrap_err();
    assert!(rollback.to_string().contains("没有可回滚"), "{rollback}");
    // Reusing the consumed plan token cannot delete anything else.
    assert!(run_purge(&fixture.paths, &built, &plan.token, &job).is_err());

    let list = job.quarantine_list();
    assert_eq!(list.total_files, 0);
    assert_eq!(list.total_bytes, 0);
    assert_eq!(list.purgeable_files, 0);
    let operation = list
        .operations
        .iter()
        .find(|operation| operation.id == journal_id)
        .unwrap();
    assert_eq!(operation.state, "purged");
    assert_eq!(operation.quarantined_files, 0);
    assert_eq!(operation.quarantined_bytes, 0);
    assert!(!operation.purgeable);
    assert_eq!(operation.entries[0].status, "purged");
}

#[test]
fn purge_rejects_modified_missing_and_outside_files() {
    // Same-size content change is caught by the plan's SHA-256 check.
    let temp = TempDir::new("purge-modified-plan");
    let fixture = duplicate_fixture(&temp);
    let job = SlimJob::with_paths(fixture.paths.clone());
    let quarantine_path = apply_for_purge(&fixture, &job);
    let original = fs::read(&quarantine_path).unwrap();
    let mut changed = original.clone();
    changed[0] ^= 0xff;
    fs::write(&quarantine_path, &changed).unwrap();
    let plan = job
        .purge_plan(&SlimPurgeRequest {
            all: true,
            ..Default::default()
        })
        .unwrap();
    assert!(plan.token.is_empty());
    assert_eq!(plan.summary.conflicts, 1);
    assert_eq!(plan.conflicts[0].code, "quarantine_hash_changed");
    assert!(Path::new(&quarantine_path).is_file());

    // Restore, plan while valid, then modify before apply: no file deleted and
    // the journal remains applied for rollback.
    fs::write(&quarantine_path, &original).unwrap();
    let plan = job
        .purge_plan(&SlimPurgeRequest {
            all: true,
            ..Default::default()
        })
        .unwrap();
    assert!(plan.conflicts.is_empty());
    let built = job.take_purge_plan_for_token(&plan.token).unwrap();
    fs::write(&quarantine_path, &changed).unwrap();
    let error = run_purge(&fixture.paths, &built, &plan.token, &job).unwrap_err();
    assert!(error.to_string().contains("校验失败"), "{error}");
    assert!(Path::new(&quarantine_path).is_file());
    assert_eq!(
        scan_journals(&fixture.paths.journal_dir)[0].1.state,
        "applied"
    );
    // Put original bytes back; rollback still works after a rejected purge.
    fs::write(&quarantine_path, &original).unwrap();
    run_rollback(&fixture.paths, &fixture.db, None, None, &job).unwrap();
    assert!(Path::new(&fixture.track_b.path).is_file());
    assert!(!Path::new(&quarantine_path).exists());

    // Missing quarantine file blocks purge with a preview conflict.
    let temp = TempDir::new("purge-missing");
    let fixture = duplicate_fixture(&temp);
    let job = SlimJob::with_paths(fixture.paths.clone());
    let quarantine_path = apply_for_purge(&fixture, &job);
    fs::remove_file(&quarantine_path).unwrap();
    let list = job.quarantine_list();
    assert_eq!(list.total_files, 0);
    assert_eq!(list.purgeable_files, 0);
    assert_eq!(list.operations[0].entries[0].status, "missing");
    assert!(!list.operations[0].purgeable);
    let plan = job
        .purge_plan(&SlimPurgeRequest {
            all: true,
            ..Default::default()
        })
        .unwrap();
    assert!(plan.token.is_empty());
    assert_eq!(plan.conflicts[0].code, "quarantine_missing");

    // A journal path outside the quarantine root is never deleted even when
    // the journal checksum itself is valid.
    let temp = TempDir::new("purge-outside");
    let fixture = duplicate_fixture(&temp);
    let job = SlimJob::with_paths(fixture.paths.clone());
    let quarantine_path = apply_for_purge(&fixture, &job);
    let journal_id = scan_journals(&fixture.paths.journal_dir)[0].1.id.clone();
    let (_, mut journal) = scan_journals(&fixture.paths.journal_dir)
        .into_iter()
        .next()
        .unwrap();
    let keeper_path = fixture.track_a.path.clone();
    let keeper_hash = sha256_file(Path::new(&keeper_path), &|| false)
        .unwrap()
        .unwrap();
    journal.entries[0].quarantine_path = keeper_path.clone();
    journal.entries[0].size = fs::metadata(&keeper_path).unwrap().len();
    journal.entries[0].remove_hash = keeper_hash;
    write_journal(&fixture.paths.journal_dir, &journal).unwrap();
    let plan = job
        .purge_plan(&SlimPurgeRequest {
            ids: vec![journal_id.clone()],
            ..Default::default()
        })
        .unwrap();
    assert!(plan.token.is_empty());
    assert_eq!(plan.conflicts[0].code, "path_outside_quarantine");
    assert!(Path::new(&keeper_path).is_file());

    // Non-applied journals and missing journal ids are conflicts.
    journal.entries[0].quarantine_path = quarantine_path;
    journal.state = "rolled_back".into();
    write_journal(&fixture.paths.journal_dir, &journal).unwrap();
    let plan = job
        .purge_plan(&SlimPurgeRequest {
            ids: vec![journal_id, "missing-id".into()],
            ..Default::default()
        })
        .unwrap();
    assert!(plan.token.is_empty());
    let codes: Vec<&str> = plan.conflicts.iter().map(|c| c.code.as_str()).collect();
    assert!(codes.contains(&"journal_not_applied"), "{codes:?}");
    assert!(codes.contains(&"journal_missing"), "{codes:?}");
}

#[test]
fn purge_recovers_purging_journal_and_rejects_tampered_file() {
    let temp = TempDir::new("purge-recovery");
    let fixture = duplicate_fixture(&temp);
    let job = SlimJob::with_paths(fixture.paths.clone());
    let quarantine_path = apply_for_purge(&fixture, &job);
    let original = fs::read(&quarantine_path).unwrap();
    let (_, mut journal) = scan_journals(&fixture.paths.journal_dir)
        .into_iter()
        .next()
        .unwrap();
    journal.state = "purging".into();
    journal.phase = Some("purging".into());
    write_journal(&fixture.paths.journal_dir, &journal).unwrap();

    // Tampering with the remaining quarantine file stops recovery without
    // deleting it; the journal stays purging with an error.
    let mut changed = original.clone();
    changed[0] ^= 0xff;
    fs::write(&quarantine_path, &changed).unwrap();
    let errors = recover_interrupted(&fixture.paths, &fixture.db, None, &job);
    assert_eq!(errors.len(), 1);
    assert!(errors[0].1.contains("校验失败") || errors[0].1.contains("变化"));
    assert!(Path::new(&quarantine_path).is_file());
    let journal = &scan_journals(&fixture.paths.journal_dir)[0].1;
    assert_eq!(journal.state, "purging");
    assert!(journal.error.is_some());

    // Restore the original bytes and let startup recovery finish the purge.
    fs::write(&quarantine_path, &original).unwrap();
    assert!(job.start_recovery(fixture.db.clone(), None, || false));
    let deadline = Instant::now() + Duration::from_secs(10);
    while job.running() {
        assert!(Instant::now() < deadline, "purge recovery timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
    let status = job.status();
    assert!(status.last_error.is_none(), "{:?}", status.last_error);
    assert!(!Path::new(&quarantine_path).exists());
    let journals = scan_journals(&fixture.paths.journal_dir);
    assert_eq!(journals[0].1.state, "purged");
    assert_eq!(journals[0].1.entries[0].state, "purged");
    assert!(journals[0].1.error.is_none());
    assert!(
        fixture
            .db
            .get_track_by_path(&fixture.track_b.path)
            .unwrap()
            .is_none()
    );
}

#[test]
fn prune_journals_bounds_purged_history_and_keeps_applied() {
    let temp = TempDir::new("purge-prune");
    let fixture = duplicate_fixture(&temp);
    let job = SlimJob::with_paths(fixture.paths.clone());
    let _ = apply_for_purge(&fixture, &job);
    let (_, applied) = scan_journals(&fixture.paths.journal_dir)
        .into_iter()
        .next()
        .unwrap();
    for index in 0..55u64 {
        let mut purged = applied.clone();
        purged.id = format!("purged-{index:02}");
        purged.created_at = applied.created_at + index + 1;
        purged.updated_at = purged.created_at;
        purged.state = "purged".into();
        purged.phase = Some("purged".into());
        for entry in &mut purged.entries {
            entry.state = "purged".into();
        }
        write_journal(&fixture.paths.journal_dir, &purged).unwrap();
    }
    prune_journals(&fixture.paths.journal_dir);
    let journals = scan_journals(&fixture.paths.journal_dir);
    let applied_count = journals
        .iter()
        .filter(|(_, journal)| journal.state == "applied")
        .count();
    let purged_count = journals
        .iter()
        .filter(|(_, journal)| journal.state == "purged")
        .count();
    assert_eq!(applied_count, 1);
    assert_eq!(purged_count, 50);
}

#[test]
fn start_purge_runs_in_background_and_records_status() {
    let temp = TempDir::new("purge-background");
    let fixture = duplicate_fixture(&temp);
    let job = SlimJob::with_paths(fixture.paths.clone());
    let quarantine_path = apply_for_purge(&fixture, &job);
    let plan = job
        .purge_plan(&SlimPurgeRequest {
            all: true,
            ..Default::default()
        })
        .unwrap();
    assert!(plan.conflicts.is_empty());
    let token = plan.token.clone();
    let built = job.take_purge_plan_for_token(&token).unwrap();
    assert!(job.start_purge(built, token));
    let deadline = Instant::now() + Duration::from_secs(10);
    while job.running() {
        assert!(Instant::now() < deadline, "purge timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
    let status = job.status();
    assert!(status.last_error.is_none(), "{:?}", status.last_error);
    assert!(!status.running);
    assert!(status.operation.is_none());
    assert!(!job.files_busy());
    assert!(!Path::new(&quarantine_path).exists());
    assert_eq!(
        scan_journals(&fixture.paths.journal_dir)[0].1.state,
        "purged"
    );
    assert!(
        fixture
            .db
            .get_track_by_path(&fixture.track_b.path)
            .unwrap()
            .is_none()
    );
}

struct CrossAlbumFixture {
    db: Arc<Db>,
    paths: SlimPaths,
    roots: Vec<PathBuf>,
    album_a: PathBuf,
    album_b: PathBuf,
    remove_path: PathBuf,
    keeper_path: PathBuf,
    remove_track: Track,
    keeper_track: Track,
    playlist_id: i64,
}

fn cross_album_fixture(temp: &TempDir) -> CrossAlbumFixture {
    let music = temp.path().join("music");
    let album_a = music.join("Album A");
    let album_b = music.join("Album B");
    fs::create_dir_all(&album_a).unwrap();
    fs::create_dir_all(&album_b).unwrap();
    let rate = 44_100;
    let samples = signal(rate, 10.0, 0);
    let remove_path = album_a.join("02 - Song.wav");
    let keeper_path = album_b.join("01 - Song.wav");
    write_wav(&remove_path, rate, &samples, false);
    write_wav(&keeper_path, rate, &samples, true);
    let db = Arc::new(Db::open(&temp.path().join("db.sqlite")).unwrap());
    let mut remove_track = complete_track(wav_track(
        &remove_path,
        rate,
        samples.len(),
        "Song",
        "Artist",
        "Album A",
    ));
    remove_track.track_no = Some(2);
    let mut keeper_track = complete_track(wav_track(
        &keeper_path,
        rate,
        samples.len(),
        "Song",
        "Artist",
        "Album B",
    ));
    keeper_track.track_no = Some(1);
    db.upsert_track(&remove_track).unwrap();
    db.upsert_track(&keeper_track).unwrap();
    db.set_vocal_manual(&remove_track.path, VocalClass::Instrumental)
        .unwrap();
    let missing_path = temp
        .path()
        .join("missing.flac")
        .to_string_lossy()
        .into_owned();
    let playlist_id = db.create_playlist("List").unwrap();
    db.set_playlist_items(
        playlist_id,
        &[
            remove_track.path.clone(),
            missing_path.clone(),
            keeper_track.path.clone(),
        ],
    )
    .unwrap();
    let paths = test_paths(temp);
    CrossAlbumFixture {
        db,
        paths,
        roots: vec![music],
        album_a,
        album_b,
        remove_path,
        keeper_path,
        remove_track,
        keeper_track,
        playlist_id,
    }
}

fn preserve_request(fixture: &CrossAlbumFixture) -> SlimPlanRequest {
    SlimPlanRequest {
        removals: vec![SlimRemoval {
            remove: fixture.remove_track.path.clone(),
            keeper: fixture.keeper_track.path.clone(),
            preserve_album_entry: true,
        }],
    }
}

fn preserve_plan_and_apply(
    fixture: &CrossAlbumFixture,
    job: &Arc<SlimJob>,
) -> (SlimResult, super::plan::BuiltSlimPlan, String) {
    let result = run_job_analysis(job, &fixture.db);
    let plan = job
        .plan(&fixture.db, &fixture.roots, &preserve_request(fixture))
        .unwrap();
    assert!(plan.conflicts.is_empty(), "conflicts: {:?}", plan.conflicts);
    assert_eq!(plan.summary.preserve_entries, 1);
    assert_eq!(plan.summary.manifest_updates, 1);
    assert!(plan.entries[0].preserve_album_entry);
    assert_eq!(
        plan.entries[0].album_manifest.as_deref(),
        Some(
            fixture
                .album_a
                .join(".v1vid-album-refs.bin")
                .to_string_lossy()
                .as_ref()
        )
    );
    let reference_id = plan.entries[0].reference_id.clone().unwrap();
    assert_eq!(reference_id.len(), 32);
    let token = plan.token.clone();
    let built = job.take_plan_for_token(&token).expect("stored plan");
    run_apply(
        &fixture.paths,
        &fixture.db,
        None,
        &fixture.roots,
        built.clone(),
        &token,
        job,
    )
    .unwrap();
    (result, built, token)
}

#[test]
fn preserve_album_entry_apply_writes_manifest_and_rollback_restores_everything() {
    let temp = TempDir::new("preserve-apply");
    let fixture = cross_album_fixture(&temp);
    let job = SlimJob::with_paths(fixture.paths.clone());
    let remove_hash = sha256_file(&fixture.remove_path, &|| false)
        .unwrap()
        .unwrap();
    let playlist_before = path_items(&fixture.db, fixture.playlist_id);
    let vocal_before = fixture
        .db
        .slim_vocal_snapshot(&fixture.remove_track.path)
        .unwrap();
    let (_, built, _) = preserve_plan_and_apply(&fixture, &job);
    let quarantine_path = PathBuf::from(&built.public.entries[0].quarantine_path);
    let manifest_file = fixture
        .album_a
        .join(crate::references::ALBUM_REFS_FILE_NAME);

    assert!(!fixture.remove_path.exists());
    assert!(fixture.keeper_path.is_file());
    assert!(quarantine_path.is_file());
    assert_eq!(
        sha256_file(&quarantine_path, &|| false).unwrap().unwrap(),
        remove_hash
    );
    let manifest = crate::references::read_manifest(&manifest_file).unwrap();
    assert_eq!(manifest.entries.len(), 1);
    let entry = &manifest.entries[0];
    assert_eq!(entry.path, "02 - Song.wav");
    assert_eq!(entry.keeper, "../Album B/01 - Song.wav");
    assert_eq!(
        entry.identity.kind,
        crate::references::ReferenceIdentityKind::Fingerprint
    );
    assert_eq!(entry.metadata.title, "Song");
    assert_eq!(entry.metadata.artist, "Artist");
    assert_eq!(entry.metadata.album, "Album A");
    assert_eq!(entry.metadata.track_no, Some(2));
    assert_eq!(entry.metadata.year, Some(2020));
    assert_eq!(entry.metadata.genre.as_deref(), Some("Pop"));

    let virtual_track = fixture
        .db
        .get_track_by_path(&fixture.remove_track.path)
        .unwrap()
        .expect("virtual row");
    assert!(virtual_track.is_reference_active());
    assert_eq!(virtual_track.media(), fixture.keeper_track.path);
    assert_eq!(virtual_track.size, 0);
    assert_eq!(virtual_track.mtime, 0);
    assert_eq!(virtual_track.album, "Album A");
    assert_eq!(virtual_track.track_no, Some(2));
    assert_eq!(virtual_track.sample_rate, fixture.keeper_track.sample_rate);
    let reference = fixture
        .db
        .track_reference_by_virtual_path(&fixture.remove_track.path)
        .unwrap()
        .expect("track_refs row");
    assert_eq!(reference.keeper_path, fixture.keeper_track.path);
    assert_eq!(reference.album_manifest, manifest_file.to_string_lossy());
    assert_eq!(reference.identity, entry.identity);
    assert_eq!(reference.state, crate::references::ReferenceState::Active);
    assert!(
        fixture
            .db
            .slim_vocal_snapshot(&fixture.remove_track.path)
            .unwrap()
            .is_none()
    );
    // Preserved entries keep the virtual path stable in playlists instead of
    // remapping to the keeper like default (non-preserve) removals do.
    assert_eq!(
        path_items(&fixture.db, fixture.playlist_id),
        playlist_before
    );
    let journals = scan_journals(&fixture.paths.journal_dir);
    assert_eq!(journals.len(), 1);
    let journal = &journals[0].1;
    assert_eq!(journal.version, super::journal::SLIM_JOURNAL_VERSION);
    assert_eq!(journal.state, "applied");
    assert_eq!(
        journal.entries[0]
            .preserve
            .as_ref()
            .unwrap()
            .reference_id
            .len(),
        32
    );
    assert_eq!(journal.manifests.len(), 1);
    assert_eq!(journal.manifests[0].state, "written");
    assert!(journal.manifests[0].before.is_none());
    assert!(journal.manifests[0].after.is_some());

    let journal_id = journal.id.clone();
    run_rollback(&fixture.paths, &fixture.db, None, Some(journal_id), &job).unwrap();
    assert!(fixture.remove_path.is_file());
    assert!(!quarantine_path.exists());
    assert!(!manifest_file.exists());
    assert_eq!(
        sha256_file(&fixture.remove_path, &|| false)
            .unwrap()
            .unwrap(),
        remove_hash
    );
    assert!(
        fixture
            .db
            .track_reference_by_virtual_path(&fixture.remove_track.path)
            .unwrap()
            .is_none()
    );
    let restored = fixture
        .db
        .get_track_by_path(&fixture.remove_track.path)
        .unwrap()
        .unwrap();
    assert!(!restored.is_reference());
    assert_eq!(restored.size, fixture.remove_track.size);
    assert_eq!(
        fixture
            .db
            .slim_vocal_snapshot(&fixture.remove_track.path)
            .unwrap(),
        vocal_before
    );
    assert_eq!(
        path_items(&fixture.db, fixture.playlist_id),
        playlist_before
    );
    let journals = scan_journals(&fixture.paths.journal_dir);
    assert_eq!(journals[0].1.state, "rolled_back");
    assert!(journals[0].1.manifests[0].state == "restored");
}

#[test]
fn preserve_merges_into_existing_manifest_and_rollback_restores_original_bytes() {
    let temp = TempDir::new("preserve-merge");
    let fixture = cross_album_fixture(&temp);
    let manifest_file = fixture
        .album_a
        .join(crate::references::ALBUM_REFS_FILE_NAME);
    // Create an existing manifest with an unrelated valid entry first.
    let existing = crate::references::AlbumReferenceManifest {
        updated_at: 1,
        entries: vec![crate::references::AlbumReferenceEntry {
            id: [7u8; 16],
            path: "existing.flac".into(),
            keeper: "../Album B/01 - Song.wav".into(),
            identity: crate::references::ReferenceIdentity::fingerprint([9u8; 32], 120_000),
            metadata: crate::references::ReferenceMetadata {
                title: "Existing".into(),
                ..Default::default()
            },
            created_at: 1,
            source_journal: None,
        }],
    };
    crate::references::write_manifest(&manifest_file, &existing).unwrap();
    let original_bytes = fs::read(&manifest_file).unwrap();

    let job = SlimJob::with_paths(fixture.paths.clone());
    preserve_plan_and_apply(&fixture, &job);
    let merged = crate::references::read_manifest(&manifest_file).unwrap();
    assert_eq!(merged.entries.len(), 2);
    assert!(
        merged
            .entries
            .iter()
            .any(|entry| entry.path == "existing.flac")
    );
    assert!(
        merged
            .entries
            .iter()
            .any(|entry| entry.path == "02 - Song.wav")
    );

    run_rollback(&fixture.paths, &fixture.db, None, None, &job).unwrap();
    assert_eq!(fs::read(&manifest_file).unwrap(), original_bytes);
    assert!(fixture.remove_path.is_file());
    assert!(
        fixture
            .db
            .track_reference_by_virtual_path(&fixture.remove_track.path)
            .unwrap()
            .is_none()
    );
}

#[test]
fn preserve_manifest_external_change_conflicts_without_overwriting() {
    let temp = TempDir::new("preserve-manifest-conflict");
    let fixture = cross_album_fixture(&temp);
    let job = SlimJob::with_paths(fixture.paths.clone());
    let (_, built, _) = preserve_plan_and_apply(&fixture, &job);
    let manifest_file = fixture
        .album_a
        .join(crate::references::ALBUM_REFS_FILE_NAME);
    let quarantine_path = PathBuf::from(&built.public.entries[0].quarantine_path);
    fs::write(&manifest_file, b"external manifest bytes").unwrap();

    let error = run_rollback(&fixture.paths, &fixture.db, None, None, &job).unwrap_err();
    assert!(error.to_string().contains("清单"), "{error}");
    assert_eq!(
        fs::read(&manifest_file).unwrap(),
        b"external manifest bytes"
    );
    assert!(!fixture.remove_path.exists());
    assert!(quarantine_path.is_file());
    assert!(
        fixture
            .db
            .track_reference_by_virtual_path(&fixture.remove_track.path)
            .unwrap()
            .is_some()
    );
    let journals = scan_journals(&fixture.paths.journal_dir);
    assert_eq!(journals[0].1.state, "rolled_back");
    assert_eq!(journals[0].1.phase.as_deref(), Some("rollback_conflict"));
    assert_eq!(journals[0].1.manifests[0].state, "conflict");
}

#[test]
fn preserve_cancel_and_interrupted_apply_restore_cleanly() {
    let temp = TempDir::new("preserve-cancel");
    let fixture = cross_album_fixture(&temp);
    let job = SlimJob::with_paths(fixture.paths.clone());
    run_job_analysis(&job, &fixture.db);
    let plan = job
        .plan(&fixture.db, &fixture.roots, &preserve_request(&fixture))
        .unwrap();
    let token = plan.token.clone();
    let built = job.take_plan_for_token(&token).unwrap();
    job.request_cancel();
    let error = run_apply(
        &fixture.paths,
        &fixture.db,
        None,
        &fixture.roots,
        built,
        &token,
        &job,
    )
    .unwrap_err();
    assert!(error.to_string().contains("取消"), "{error}");
    let manifest_file = fixture
        .album_a
        .join(crate::references::ALBUM_REFS_FILE_NAME);
    assert!(!manifest_file.exists());
    assert!(fixture.remove_path.is_file());
    assert!(
        fixture
            .db
            .track_reference_by_virtual_path(&fixture.remove_track.path)
            .unwrap()
            .is_none()
    );

    // Full apply, then simulate a crash after DB conversion before the journal
    // became applied; startup recovery rolls the manifest/files/DB back.
    let temp = TempDir::new("preserve-recover");
    let fixture = cross_album_fixture(&temp);
    let job = SlimJob::with_paths(fixture.paths.clone());
    let (_, _, _) = preserve_plan_and_apply(&fixture, &job);
    let manifest_file = fixture
        .album_a
        .join(crate::references::ALBUM_REFS_FILE_NAME);
    let journal_file = scan_journals(&fixture.paths.journal_dir)[0].0.clone();
    let mut journal = load_journal(&journal_file).unwrap();
    journal.state = "applying".into();
    journal.phase = Some("db_applied".into());
    journal.error = None;
    write_journal(&fixture.paths.journal_dir, &journal).unwrap();
    let errors = recover_interrupted(&fixture.paths, &fixture.db, None, &job);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(!manifest_file.exists());
    assert!(fixture.remove_path.is_file());
    assert!(
        fixture
            .db
            .track_reference_by_virtual_path(&fixture.remove_track.path)
            .unwrap()
            .is_none()
    );
    let restored = fixture
        .db
        .get_track_by_path(&fixture.remove_track.path)
        .unwrap()
        .unwrap();
    assert!(!restored.is_reference());
    assert_eq!(
        scan_journals(&fixture.paths.journal_dir)[0].1.state,
        "rolled_back"
    );
    // Recovery is idempotent after no recoverable journal remains.
    assert!(recover_interrupted(&fixture.paths, &fixture.db, None, &job).is_empty());
}

#[test]
fn preserve_plan_rejects_same_album_corrupt_manifest_and_path_collision() {
    let temp = TempDir::new("preserve-plan-guards");
    let fixture = cross_album_fixture(&temp);
    let job = SlimJob::with_paths(fixture.paths.clone());
    run_job_analysis(&job, &fixture.db);

    // Same-album duplicate cannot become an album reference.
    let same_album = fixture.album_a.join("copy.wav");
    fs::copy(&fixture.remove_path, &same_album).unwrap();
    let same_track = wav_track(
        &same_album,
        44_100,
        fixture.remove_track.duration_ms as usize,
        "Song",
        "Artist",
        "Album A",
    );
    fixture.db.upsert_track(&same_track).unwrap();
    run_job_analysis(&job, &fixture.db);
    let request = SlimPlanRequest {
        removals: vec![SlimRemoval {
            remove: fixture.remove_track.path.clone(),
            keeper: same_track.path.clone(),
            preserve_album_entry: true,
        }],
    };
    let plan = job.plan(&fixture.db, &fixture.roots, &request).unwrap();
    assert!(
        plan.conflicts
            .iter()
            .any(|conflict| conflict.code == "preserve_same_album"),
        "{:?}",
        plan.conflicts
    );

    // Corrupt manifest blocks preserve without overwriting it.
    let manifest_file = fixture
        .album_a
        .join(crate::references::ALBUM_REFS_FILE_NAME);
    fs::write(&manifest_file, b"not a manifest").unwrap();
    run_job_analysis(&job, &fixture.db);
    let plan = job
        .plan(&fixture.db, &fixture.roots, &preserve_request(&fixture))
        .unwrap();
    assert!(
        plan.conflicts
            .iter()
            .any(|conflict| conflict.code == "preserve_manifest_invalid"),
        "{:?}",
        plan.conflicts
    );
    assert_eq!(fs::read(&manifest_file).unwrap(), b"not a manifest");
    fs::remove_file(&manifest_file).unwrap();

    // Existing virtual path collision blocks instead of replacing the entry.
    let existing = crate::references::AlbumReferenceManifest {
        updated_at: 1,
        entries: vec![crate::references::AlbumReferenceEntry {
            id: [5u8; 16],
            path: "02 - Song.wav".into(),
            keeper: "../Album B/01 - Song.wav".into(),
            identity: crate::references::ReferenceIdentity::fingerprint([3u8; 32], 10_000),
            metadata: crate::references::ReferenceMetadata {
                title: "Other".into(),
                ..Default::default()
            },
            created_at: 1,
            source_journal: None,
        }],
    };
    crate::references::write_manifest(&manifest_file, &existing).unwrap();
    let bytes = fs::read(&manifest_file).unwrap();
    run_job_analysis(&job, &fixture.db);
    let plan = job
        .plan(&fixture.db, &fixture.roots, &preserve_request(&fixture))
        .unwrap();
    assert!(
        plan.conflicts
            .iter()
            .any(|conflict| conflict.code == "preserve_virtual_collision"),
        "{:?}",
        plan.conflicts
    );
    assert_eq!(fs::read(&manifest_file).unwrap(), bytes);
}

#[test]
fn slim_analysis_skips_reference_virtual_rows() {
    let temp = TempDir::new("preserve-analysis-skip");
    let fixture = cross_album_fixture(&temp);
    let job = SlimJob::with_paths(fixture.paths.clone());
    preserve_plan_and_apply(&fixture, &job);

    // Add another distinct physical duplicate pair so grouping still runs.
    let rate = 44_100;
    let samples = signal(rate, 8.0, 3);
    let a = fixture.album_b.join("other-a.wav");
    let b = fixture.album_b.join("other-b.wav");
    write_wav(&a, rate, &samples, false);
    write_wav(&b, rate, &samples, false);
    let track_a = wav_track(&a, rate, samples.len(), "Other", "Artist", "Album B");
    let track_b = wav_track(&b, rate, samples.len(), "Other", "Artist", "Album B");
    fixture.db.upsert_track(&track_a).unwrap();
    fixture.db.upsert_track(&track_b).unwrap();
    let result = run_job_analysis(&job, &fixture.db);
    assert_eq!(result.summary.skipped_reference, 1);
    assert!(
        result
            .groups
            .iter()
            .flat_map(|group| group.entries.iter())
            .all(|entry| entry.path != fixture.remove_track.path)
    );
    assert!(
        result
            .groups
            .iter()
            .any(|group| group.entries.iter().any(|entry| entry.path == track_a.path))
    );
}

#[test]
fn referenced_keeper_is_protected_or_repointed_within_same_plan() {
    let temp = TempDir::new("preserve-keeper-repoint");
    let fixture = cross_album_fixture(&temp);
    // Third identical physical copy in another album can serve as alternative.
    let album_c = temp.path().join("music").join("Album C");
    fs::create_dir_all(&album_c).unwrap();
    let alt_path = album_c.join("alt.wav");
    fs::copy(&fixture.keeper_path, &alt_path).unwrap();
    let mut alt_track = fixture.keeper_track.clone();
    alt_track.id = 0;
    alt_track.path = alt_path.to_string_lossy().into_owned();
    alt_track.album = "Album C".into();
    alt_track.album_artist = Some("Artist".into());
    alt_track.size = fs::metadata(&alt_path).unwrap().len();
    fixture.db.upsert_track(&alt_track).unwrap();
    let job = SlimJob::with_paths(fixture.paths.clone());
    preserve_plan_and_apply(&fixture, &job);
    let manifest_file = fixture
        .album_a
        .join(crate::references::ALBUM_REFS_FILE_NAME);
    let original_manifest = fs::read(&manifest_file).unwrap();

    // Removing the referenced keeper is allowed only via the same-plan
    // alternative-keeper cascade (manifest + track_refs + files in one op).
    let result = run_job_analysis(&job, &fixture.db);
    let _ = result;
    let remove_keeper_request = SlimPlanRequest {
        removals: vec![SlimRemoval {
            remove: fixture.keeper_track.path.clone(),
            keeper: alt_track.path.clone(),
            preserve_album_entry: false,
        }],
    };
    let plan = job
        .plan(&fixture.db, &fixture.roots, &remove_keeper_request)
        .unwrap();
    assert!(plan.conflicts.is_empty(), "{:?}", plan.conflicts);
    let token = plan.token.clone();
    let built = job.take_plan_for_token(&token).unwrap();
    run_apply(
        &fixture.paths,
        &fixture.db,
        None,
        &fixture.roots,
        built,
        &token,
        &job,
    )
    .unwrap();
    assert!(!fixture.keeper_path.exists());
    let repointed_manifest = crate::references::read_manifest(&manifest_file).unwrap();
    assert_eq!(repointed_manifest.entries.len(), 1);
    assert_eq!(repointed_manifest.entries[0].path, "02 - Song.wav");
    assert_eq!(repointed_manifest.entries[0].keeper, "../Album C/alt.wav");
    let reference = fixture
        .db
        .track_reference_by_virtual_path(&fixture.remove_track.path)
        .unwrap()
        .unwrap();
    assert_eq!(reference.keeper_path, alt_track.path);
    assert_eq!(reference.state, crate::references::ReferenceState::Active);
    let virtual_track = fixture
        .db
        .get_track_by_path(&fixture.remove_track.path)
        .unwrap()
        .unwrap();
    assert!(virtual_track.is_reference_active());
    assert_eq!(virtual_track.media(), alt_track.path);
    // Rollback restores old keeper file, manifest bytes and track_refs keeper.
    run_rollback(&fixture.paths, &fixture.db, None, None, &job).unwrap();
    assert!(fixture.keeper_path.is_file());
    assert_eq!(fs::read(&manifest_file).unwrap(), original_manifest);
    let reference = fixture
        .db
        .track_reference_by_virtual_path(&fixture.remove_track.path)
        .unwrap()
        .unwrap();
    assert_eq!(reference.keeper_path, fixture.keeper_track.path);
    assert!(
        fixture
            .db
            .get_track_by_path(&fixture.keeper_track.path)
            .unwrap()
            .is_some()
    );

    // If the reference identity cannot match the only same-plan candidate,
    // the plan blocks with keeper_referenced instead of orphaning the ref.
    let mut mismatched = fixture
        .db
        .track_reference_by_virtual_path(&fixture.remove_track.path)
        .unwrap()
        .unwrap();
    mismatched.identity = crate::references::ReferenceIdentity::fingerprint([9u8; 32], 44_000);
    fixture.db.upsert_track_reference(&mismatched).unwrap();
    run_job_analysis(&job, &fixture.db);
    let blocked = job
        .plan(&fixture.db, &fixture.roots, &remove_keeper_request)
        .unwrap();
    assert!(blocked.token.is_empty());
    assert!(
        blocked
            .conflicts
            .iter()
            .any(|conflict| conflict.code == "keeper_referenced"),
        "{:?}",
        blocked.conflicts
    );
    assert!(fixture.keeper_path.is_file());
    assert_eq!(fs::read(&manifest_file).unwrap(), original_manifest);
}

#[test]
fn journal_v1_from_before_references_still_loads_and_rolls_back() {
    use super::journal::{SLIM_JOURNAL_FORMAT, SlimJournal, SlimJournalEntry};
    let temp = TempDir::new("journal-v1");
    let dir = temp.path();
    fs::create_dir_all(dir).unwrap();
    let track = Track {
        path: "/music/a.wav".into(),
        title: "Song".into(),
        artist: "Artist".into(),
        album: "Album".into(),
        duration_ms: 10_000,
        size: 1,
        ..Track::default()
    };
    let journal = SlimJournal {
        format: SLIM_JOURNAL_FORMAT.into(),
        version: 1,
        checksum: String::new(),
        id: "slim-v1".into(),
        created_at: 1,
        updated_at: 1,
        state: "applied".into(),
        phase: Some("applied".into()),
        error: None,
        warnings: Vec::new(),
        entries: vec![SlimJournalEntry {
            remove_path: track.path.clone(),
            keeper_path: "/music/b.wav".into(),
            quarantine_path: "/q/a.wav".into(),
            size: 1,
            remove_hash: "aa".into(),
            keeper_hash: "bb".into(),
            state: "db_done".into(),
            track,
            vocal: None,
            preserve: None,
        }],
        playlists: Vec::new(),
        player_queue: None,
        bytes: 1,
        manifests: Vec::new(),
        repoints: Vec::new(),
    };
    // Emulate the pre-reference v1 checksum (version=1, no new fields).
    let mut legacy = journal.clone();
    legacy.version = 1;
    let checksum = super::journal::legacy_v1_checksum_for_test(&legacy).unwrap();
    legacy.checksum = checksum;
    fs::write(
        super::journal::journal_path(dir, &legacy.id),
        serde_json::to_vec(&legacy).unwrap(),
    )
    .unwrap();
    let loaded = load_journal(&super::journal::journal_path(dir, &legacy.id)).unwrap();
    assert_eq!(loaded.version, super::journal::SLIM_JOURNAL_VERSION);
    assert_eq!(loaded.id, "slim-v1");
    assert!(loaded.manifests.is_empty());
    assert!(loaded.entries[0].preserve.is_none());
}

#[test]
fn journal_v1_legacy_partial_move_recovers_after_upgrade() {
    use super::journal::SlimJournal;
    let temp = TempDir::new("journal-v1-recover");
    let fixture = duplicate_fixture(&temp);
    let job = SlimJob::with_paths(fixture.paths.clone());
    run_job_analysis(&job, &fixture.db);
    let (built, _token) = plan_for_remove(&job, &fixture);
    let entry = &built.public.entries[0];
    let track = fixture
        .db
        .get_track_by_path(&entry.remove)
        .unwrap()
        .unwrap();
    let vocal = fixture.db.slim_vocal_snapshot(&entry.remove).unwrap();
    let mut mapping = HashMap::new();
    mapping.insert(entry.remove.clone(), entry.keeper.clone());
    let playlists = fixture.db.slim_playlist_changes(&mapping).unwrap();
    let journal_id = built.operation_id.clone();
    let legacy = SlimJournal {
        format: super::journal::SLIM_JOURNAL_FORMAT.into(),
        version: 1,
        checksum: String::new(),
        id: journal_id.clone(),
        created_at: 1,
        updated_at: 1,
        state: "applying".into(),
        phase: Some("files_moved".into()),
        error: None,
        warnings: Vec::new(),
        entries: vec![SlimJournalEntry {
            remove_path: entry.remove.clone(),
            keeper_path: entry.keeper.clone(),
            quarantine_path: entry.quarantine_path.clone(),
            size: entry.size,
            remove_hash: entry.hash.clone(),
            keeper_hash: entry.keeper_hash.clone(),
            state: "moved".into(),
            track,
            vocal,
            preserve: None,
        }],
        playlists,
        player_queue: None,
        bytes: entry.size,
        manifests: Vec::new(),
        repoints: Vec::new(),
    };
    let mut legacy = legacy;
    legacy.checksum = super::journal::legacy_v1_checksum_for_test(&legacy).unwrap();
    let journal_file = super::journal::journal_path(&fixture.paths.journal_dir, &journal_id);
    fs::create_dir_all(&fixture.paths.journal_dir).unwrap();
    fs::write(&journal_file, serde_json::to_vec(&legacy).unwrap()).unwrap();
    let quarantine = PathBuf::from(&entry.quarantine_path);
    fs::create_dir_all(quarantine.parent().unwrap()).unwrap();
    fs::rename(&entry.remove, &quarantine).unwrap();

    let errors = recover_interrupted(&fixture.paths, &fixture.db, None, &job);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(Path::new(&entry.remove).is_file());
    assert!(!quarantine.exists());
    assert!(
        fixture
            .db
            .get_track_by_path(&entry.remove)
            .unwrap()
            .is_some()
    );
    assert_eq!(
        path_items(&fixture.db, fixture.playlist_id),
        vec![
            fixture.track_b.path.clone(),
            fixture.missing_path.clone(),
            fixture.track_c.path.clone()
        ]
    );
    let journal = load_journal(&journal_file).unwrap();
    assert_eq!(journal.version, super::journal::SLIM_JOURNAL_VERSION);
    assert_eq!(journal.state, "rolled_back");
}

#[test]
fn purge_quarantine_does_not_touch_album_reference() {
    let temp = TempDir::new("preserve-purge-regression");
    let fixture = cross_album_fixture(&temp);
    let job = SlimJob::with_paths(fixture.paths.clone());
    let (_, built, _) = preserve_plan_and_apply(&fixture, &job);
    let manifest_file = fixture
        .album_a
        .join(crate::references::ALBUM_REFS_FILE_NAME);
    let manifest_bytes = fs::read(&manifest_file).unwrap();
    let quarantine_path = PathBuf::from(&built.public.entries[0].quarantine_path);
    let plan = job
        .purge_plan(&SlimPurgeRequest {
            all: true,
            ..Default::default()
        })
        .unwrap();
    assert!(plan.conflicts.is_empty(), "{:?}", plan.conflicts);
    let token = plan.token.clone();
    let built_purge = job.take_purge_plan_for_token(&token).unwrap();
    run_purge(&fixture.paths, &built_purge, &token, &job).unwrap();
    assert!(!quarantine_path.exists());
    assert_eq!(fs::read(&manifest_file).unwrap(), manifest_bytes);
    assert!(fixture.keeper_path.is_file());
    let reference = fixture
        .db
        .track_reference_by_virtual_path(&fixture.remove_track.path)
        .unwrap()
        .unwrap();
    assert_eq!(reference.state, crate::references::ReferenceState::Active);
    let virtual_track = fixture
        .db
        .get_track_by_path(&fixture.remove_track.path)
        .unwrap()
        .unwrap();
    assert!(virtual_track.is_reference_active());
}

#[test]
#[ignore = "requires V1VID_REAL_MILI_SAMPLE=/path/to/real.flac; copies only into a temp directory"]
fn real_mili_sample_acceptance_preserve_invalid_repoint_remove_and_purge() {
    let source = std::env::var_os("V1VID_REAL_MILI_SAMPLE")
        .map(PathBuf::from)
        .expect("set V1VID_REAL_MILI_SAMPLE to a real sample audio file");
    assert!(source.is_file(), "sample missing: {}", source.display());
    let source_hash_before = sha256_file(&source, &|| false).unwrap().unwrap();
    let sample_duration = crate::scan::read_track(&source, crate::scan::ScanOptions::default())
        .expect("real sample reads")
        .duration_ms;
    assert!(sample_duration > 0, "real sample has a duration");

    let temp = TempDir::new("real-mili");
    let music = temp.path().join("music");
    let album_a = music.join("Real Album A");
    let album_b = music.join("Real Album B");
    fs::create_dir_all(&album_a).unwrap();
    fs::create_dir_all(&album_b).unwrap();
    let remove_path = album_a.join("01 - Real Sample.flac");
    let keeper_path = album_b.join("01 - Real Sample.flac");
    fs::copy(&source, &remove_path).unwrap();
    fs::copy(&source, &keeper_path).unwrap();

    let db = Arc::new(Db::open(&temp.path().join("db.sqlite")).unwrap());
    let roots = vec![music.clone()];
    let mut progress = |_report: &crate::scan::ScanReport| {};
    crate::scan::scan_roots(
        &roots,
        &db,
        crate::scan::ScanOptions::default(),
        &mut progress,
    )
    .unwrap();
    let remove_track = db
        .get_track_by_path(&remove_path.to_string_lossy())
        .unwrap()
        .unwrap();
    let keeper_track = db
        .get_track_by_path(&keeper_path.to_string_lossy())
        .unwrap()
        .unwrap();
    assert!(!remove_track.is_reference());
    assert!(!keeper_track.is_reference());
    db.set_vocal_manual(&remove_track.path, VocalClass::Instrumental)
        .unwrap();
    let missing_path = temp
        .path()
        .join("missing.flac")
        .to_string_lossy()
        .into_owned();
    let playlist_id = db.create_playlist("List").unwrap();
    db.set_playlist_items(
        playlist_id,
        &[
            remove_track.path.clone(),
            missing_path.clone(),
            keeper_track.path.clone(),
        ],
    )
    .unwrap();
    let playlist_before = path_items(&db, playlist_id);
    let fixture = CrossAlbumFixture {
        db,
        paths: test_paths(&temp),
        roots,
        album_a,
        album_b,
        remove_path,
        keeper_path,
        remove_track,
        keeper_track,
        playlist_id,
    };
    let job = SlimJob::with_paths(fixture.paths.clone());
    let manifest_file = fixture
        .album_a
        .join(crate::references::ALBUM_REFS_FILE_NAME);
    let keeper_hash = sha256_file(&fixture.keeper_path, &|| false)
        .unwrap()
        .unwrap();
    let remove_hash = sha256_file(&fixture.remove_path, &|| false)
        .unwrap()
        .unwrap();

    // 1) Apply opt-in preserve, verify manifest/DB/file/playlist/vocal state,
    // then rollback to the exact original state.
    let (_, built_first, _) = preserve_plan_and_apply(&fixture, &job);
    let quarantine_first = PathBuf::from(&built_first.public.entries[0].quarantine_path);
    assert!(!fixture.remove_path.exists());
    assert!(quarantine_first.is_file());
    assert!(fixture.keeper_path.is_file());
    assert_eq!(
        sha256_file(&fixture.keeper_path, &|| false)
            .unwrap()
            .unwrap(),
        keeper_hash
    );
    assert_eq!(
        path_items(&fixture.db, fixture.playlist_id),
        playlist_before
    );
    let manifest = crate::references::read_manifest(&manifest_file).unwrap();
    assert_eq!(manifest.entries.len(), 1);
    assert_eq!(manifest.entries[0].path, "01 - Real Sample.flac");
    assert_eq!(
        manifest.entries[0].keeper,
        "../Real Album B/01 - Real Sample.flac"
    );
    assert_eq!(
        fixture
            .db
            .slim_vocal_snapshot(&fixture.remove_track.path)
            .unwrap(),
        None
    );
    let virtual_track = fixture
        .db
        .get_track_by_path(&fixture.remove_track.path)
        .unwrap()
        .unwrap();
    assert!(virtual_track.is_reference_active());
    let snapshot = fixture.db.library_snapshot().unwrap();
    assert!(
        snapshot
            .rows()
            .any(|row| row.path() == fixture.remove_track.path
                && row.reference_state() == Some("active")
                && Path::new(row.media()) == fixture.keeper_path.as_path())
    );

    run_rollback(&fixture.paths, &fixture.db, None, None, &job).unwrap();
    assert!(fixture.remove_path.is_file());
    assert!(!quarantine_first.exists());
    assert!(!manifest_file.exists());
    assert_eq!(
        sha256_file(&fixture.remove_path, &|| false)
            .unwrap()
            .unwrap(),
        remove_hash
    );
    assert!(
        fixture
            .db
            .track_reference_by_virtual_path(&fixture.remove_track.path)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        path_items(&fixture.db, fixture.playlist_id),
        playlist_before
    );

    // 2) Apply again; simulate keeper loss -> invalid, restore -> active,
    // external unique move -> repoint, purge quarantine -> reference intact,
    // then explicit removal -> manifest/virtual row gone, audio untouched.
    let (_, built_second, _) = preserve_plan_and_apply(&fixture, &job);
    let quarantine_second = PathBuf::from(&built_second.public.entries[0].quarantine_path);
    let manifest_bytes = fs::read(&manifest_file).unwrap();
    fs::remove_file(&fixture.keeper_path).unwrap();
    crate::scan::scan_roots(
        &fixture.roots,
        &fixture.db,
        crate::scan::ScanOptions::default(),
        &mut progress,
    )
    .unwrap();
    let invalid = fixture
        .db
        .track_reference_by_virtual_path(&fixture.remove_track.path)
        .unwrap()
        .unwrap();
    assert_eq!(
        invalid.invalid_code.as_deref(),
        Some(crate::references::INVALID_KEEPER_MISSING)
    );
    assert_eq!(fs::read(&manifest_file).unwrap(), manifest_bytes);
    assert!(
        fixture
            .db
            .get_track_by_path(&fixture.remove_track.path)
            .unwrap()
            .is_some()
    );
    let report = crate::scan::verify_references(&fixture.db, &fixture.roots).unwrap();
    assert_eq!(report.invalid, 1);
    assert_eq!(report.problems, 1);

    fs::copy(&source, &fixture.keeper_path).unwrap();
    crate::scan::scan_roots(
        &fixture.roots,
        &fixture.db,
        crate::scan::ScanOptions::default(),
        &mut progress,
    )
    .unwrap();
    let restored = fixture
        .db
        .track_reference_by_virtual_path(&fixture.remove_track.path)
        .unwrap()
        .unwrap();
    assert_eq!(restored.state, crate::references::ReferenceState::Active);
    assert_eq!(fs::read(&manifest_file).unwrap(), manifest_bytes);

    let moved = fixture.album_b.join("moved - Real Sample.flac");
    fs::rename(&fixture.keeper_path, &moved).unwrap();
    crate::scan::scan_roots(
        &fixture.roots,
        &fixture.db,
        crate::scan::ScanOptions::default(),
        &mut progress,
    )
    .unwrap();
    let moved_canonical = fs::canonicalize(&moved).unwrap();
    let repointed = fixture
        .db
        .track_reference_by_virtual_path(&fixture.remove_track.path)
        .unwrap()
        .unwrap();
    assert_eq!(repointed.state, crate::references::ReferenceState::Active);
    assert_eq!(Path::new(&repointed.keeper_path), moved_canonical.as_path());
    let manifest = crate::references::read_manifest(&manifest_file).unwrap();
    assert_eq!(manifest.entries.len(), 1);
    assert_eq!(
        manifest.entries[0].keeper,
        "../Real Album B/moved - Real Sample.flac"
    );
    let report = crate::scan::verify_references(&fixture.db, &fixture.roots).unwrap();
    assert_eq!(report.problems, 0, "{report:?}");

    let snapshot = fixture.db.library_snapshot().unwrap();
    let snapshot_row = snapshot
        .rows()
        .find(|row| row.path() == fixture.remove_track.path)
        .expect("virtual row remains in snapshot");
    assert_eq!(snapshot_row.reference_state(), Some("active"));

    let purge_plan = job
        .purge_plan(&SlimPurgeRequest {
            all: true,
            ..Default::default()
        })
        .unwrap();
    assert!(
        purge_plan.conflicts.is_empty(),
        "{:?}",
        purge_plan.conflicts
    );
    let purge_token = purge_plan.token.clone();
    let built_purge = job.take_purge_plan_for_token(&purge_token).unwrap();
    run_purge(&fixture.paths, &built_purge, &purge_token, &job).unwrap();
    assert!(!quarantine_second.exists());
    assert!(moved.is_file());
    assert_eq!(
        fs::read(&manifest_file).unwrap(),
        crate::references::read_manifest(&manifest_file)
            .unwrap()
            .to_bytes()
            .unwrap()
    );
    let active = fixture
        .db
        .track_reference_by_virtual_path(&fixture.remove_track.path)
        .unwrap()
        .unwrap();
    assert_eq!(active.state, crate::references::ReferenceState::Active);

    let removed = crate::references::manage::remove_reference(
        &fixture.db,
        &crate::references::manage::ReferenceSelector::Path(fixture.remove_track.path.clone()),
        100,
    )
    .unwrap();
    assert!(removed.manifest_deleted);
    assert!(!manifest_file.exists());
    assert!(moved.is_file());
    assert_eq!(
        sha256_file(&moved, &|| false).unwrap().unwrap(),
        keeper_hash
    );
    assert!(
        fixture
            .db
            .track_reference_by_virtual_path(&fixture.remove_track.path)
            .unwrap()
            .is_none()
    );
    assert!(
        fixture
            .db
            .get_track_by_path(&fixture.remove_track.path)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        path_items(&fixture.db, fixture.playlist_id),
        playlist_before
    );
    assert_eq!(
        sha256_file(&source, &|| false).unwrap().unwrap(),
        source_hash_before
    );
}
