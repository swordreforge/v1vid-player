use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::db::Db;
use crate::error::Result;
use crate::model::Track;
use crate::references::ALBUM_REFS_FILE_NAME;

pub(crate) mod cover;
mod references;
pub(crate) use references::verify_references;
mod track;

use cover::SidecarCache;
pub use track::read_track;

/// Tracks per write transaction. Large enough to amortize the commit, small
/// enough that the database lock is not held long while the daemon serves IPC.
const SCAN_BATCH: usize = 256;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScanReport {
    pub scanned: u64,
    pub indexed: u64,
    pub errors: u64,
    pub removed: u64,
}

impl std::fmt::Display for ScanReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "scanned {} / indexed {} / errors {} / removed {}",
            self.scanned, self.indexed, self.errors, self.removed
        )
    }
}

/// Options that change what a scan writes, without changing how it walks.
///
/// `strict_covers` is on by default: a file with no embedded picture keeps
/// `cover_path = None` instead of borrowing a neighbouring `cover.jpg` /
/// `folder.jpg`. The sidecar fallback is convenient but guesses, and a wrong
/// cover shown confidently is worse than no cover at all.
#[derive(Debug, Clone, Copy)]
pub struct ScanOptions {
    pub strict_covers: bool,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            strict_covers: true,
        }
    }
}

const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "flac", "m4a", "mp4", "aac", "ogg", "oga", "opus", "dsf", "dff", "wv", "ape", "tta",
    "shn", "wav", "aif", "aiff", "caf", "w64", "rf64", "bw64",
];

/// Case-insensitive extension check without allocating a lowercase copy for
/// every file the directory walk visits.
pub(super) fn extension_is(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|extension| {
            extensions
                .iter()
                .any(|candidate| extension.eq_ignore_ascii_case(candidate))
        })
}

pub fn is_audio(path: &Path) -> bool {
    extension_is(path, AUDIO_EXTENSIONS)
}

/// Progress and outcome of the library scan, as clients see it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScanStatus {
    pub running: bool,
    /// Counts of the scan in progress; once it has finished, its final counts.
    pub current: ScanReport,
    /// Report of the last scan that finished.
    pub last: Option<ScanReport>,
    /// Incremented each time a scan finishes, so a client can tell the library
    /// changed without comparing track lists.
    pub generation: u64,
    pub last_error: Option<String>,
}

/// Runs the library scan on its own thread. Only one scan runs at a time;
/// starting another while one runs reports the running one.
pub struct ScanJob {
    running: AtomicBool,
    status: Mutex<ScanStatus>,
}

impl ScanJob {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            running: AtomicBool::new(false),
            status: Mutex::new(ScanStatus::default()),
        })
    }

    pub fn status(&self) -> ScanStatus {
        self.status
            .lock()
            .map(|status| status.clone())
            .unwrap_or_default()
    }

    /// Starts a scan of `roots` and returns straight away with the status; the
    /// scan itself runs on a worker thread.
    pub fn start(
        self: &Arc<Self>,
        db: Arc<Db>,
        roots: Vec<PathBuf>,
        options: ScanOptions,
    ) -> ScanStatus {
        if self
            .running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return self.status();
        }

        if let Ok(mut status) = self.status.lock() {
            status.running = true;
            status.current = ScanReport::default();
            status.last_error = None;
        }

        let job = self.clone();
        let spawned = std::thread::Builder::new()
            .name("v1vid-scan".into())
            .spawn(move || {
                let result = scan_roots(&roots, &db, options, &mut |report| {
                    job.record_progress(report)
                });
                job.finish(result);
                job.running.store(false, Ordering::Release);
            });

        if let Err(error) = spawned {
            self.running.store(false, Ordering::Release);
            if let Ok(mut status) = self.status.lock() {
                status.running = false;
                status.last_error = Some(error.to_string());
            }
        }

        self.status()
    }

    fn record_progress(&self, report: &ScanReport) {
        if let Ok(mut status) = self.status.lock() {
            status.current = report.clone();
        }
    }

    fn finish(&self, result: Result<ScanReport>) {
        let Ok(mut status) = self.status.lock() else {
            return;
        };

        status.running = false;
        status.generation += 1;
        match result {
            Ok(report) => {
                tracing::info!("library scan finished: {report}");
                status.current = report.clone();
                status.last = Some(report);
            }
            Err(error) => {
                tracing::warn!("library scan failed: {error}");
                status.last_error = Some(error.to_string());
            }
        }
    }
}

fn is_cue(path: &Path) -> bool {
    extension_is(path, &["cue"])
}

/// Scans every root. `progress` receives the running counts after each file.
///
/// CUE sheets need the whole directory tree classified before anything is
/// indexed: a sheet that describes spans of a single file replaces that file's
/// row entirely, so the scanner has to know the coverage in advance. That is
/// why the walk is split into collect → parse cues → index audio → index spans
/// → prune.
pub fn scan_roots(
    roots: &[PathBuf],
    db: &Db,
    options: ScanOptions,
    progress: &mut dyn FnMut(&ScanReport),
) -> Result<ScanReport> {
    let mut report = ScanReport::default();
    let mut trees: Vec<(PathBuf, Vec<PathBuf>, Vec<PathBuf>)> = Vec::new();
    let mut manifest_files: Vec<PathBuf> = Vec::new();

    for root in roots {
        if !root.exists() {
            continue;
        }

        let mut audio = Vec::new();
        let mut cues = Vec::new();
        for entry in WalkDir::new(root)
            .follow_links(false)
            .into_iter()
            .filter_map(|entry| entry.ok())
        {
            if !entry.file_type().is_file() {
                continue;
            }

            let path = entry.path().to_path_buf();
            if entry.file_name().to_str() == Some(ALBUM_REFS_FILE_NAME) {
                manifest_files.push(path);
            } else if is_cue(&path) {
                cues.push(path);
            } else if is_audio(&path) {
                audio.push(path);
            }
        }

        trees.push((root.clone(), audio, cues));
    }

    // CUE sheets first: their spans claim the media files they describe.
    let mut covered: HashSet<PathBuf> = HashSet::new();
    let mut spans: Vec<Track> = Vec::new();
    let mut sidecars = SidecarCache::default();
    for (_, _, cues) in &trees {
        for cue in cues {
            report.scanned += 1;
            if let Some((media, tracks)) = cue_spans(cue, options, &mut sidecars)?
                && covered.insert(identity(&media))
            {
                spans.extend(tracks);
            }
            progress(&report);
        }
    }

    // Audio files that no sheet claims.
    let mut batch: Vec<Track> = Vec::with_capacity(SCAN_BATCH);
    for (_, audio, _) in &trees {
        for path in audio {
            // With no accepted CUE sheet there is nothing to match, so avoid a
            // canonicalize syscall for every audio file in the library.
            if !covered.is_empty() && covered.contains(&identity(path)) {
                continue;
            }

            report.scanned += 1;

            match track::read_track_cached(path, options, &mut sidecars) {
                Some(track) => batch.push(track),
                None => report.errors += 1,
            }

            if batch.len() >= SCAN_BATCH {
                flush_batch(db, &mut batch, &mut report);
            }
            progress(&report);
        }
    }
    flush_batch(db, &mut batch, &mut report);

    for track in &spans {
        batch.push(track.clone());
        if batch.len() >= SCAN_BATCH {
            flush_batch(db, &mut batch, &mut report);
        }
        progress(&report);
    }
    flush_batch(db, &mut batch, &mut report);

    // Manifest declarations are projected after physical files are indexed,
    // so keeper tracks/candidates exist and collisions have physical rows.
    let declared_references = references::project(db, roots, &manifest_files)?;

    for (root, _, _) in &trees {
        report.removed += remove_missing(root, db, &covered, &declared_references)?;
        progress(&report);
    }

    Ok(report)
}

/// Re-reads only the affected media paths after an external metadata write.
/// Unlike `scan_roots` this never prunes or walks unrelated directories.
pub fn rescan_paths(db: &Db, paths: &[PathBuf], options: ScanOptions) -> Result<ScanReport> {
    let mut report = ScanReport::default();
    let mut sidecars = SidecarCache::default();
    let mut batch: Vec<Track> = Vec::new();
    for path in paths {
        if !is_audio(path) || !path.is_file() {
            continue;
        }
        report.scanned += 1;
        match track::read_track_cached(path, options, &mut sidecars) {
            Some(track) => batch.push(track),
            None => report.errors += 1,
        }
        if batch.len() >= SCAN_BATCH {
            flush_batch(db, &mut batch, &mut report);
        }
    }
    flush_batch(db, &mut batch, &mut report);
    Ok(report)
}

/// Expand one `.cue` sheet into the virtual tracks it describes.
///
/// Returns the media path plus the span rows, or `None` when the sheet does
/// not describe spans of one file (multi-file "tracks+.cue" rips, single-track
/// sheets, unreadable media, offsets past the end). The media file itself is
/// then indexed normally by the caller.
fn cue_spans(
    path: &Path,
    options: ScanOptions,
    sidecars: &mut SidecarCache,
) -> Result<Option<(PathBuf, Vec<Track>)>> {
    let Some(sheet) = crate::cue::load(path)? else {
        return Ok(None);
    };
    let Some(file) = sheet.spans() else {
        return Ok(None);
    };
    let Some(media) = crate::cue::resolve_media(path, &file.name) else {
        tracing::debug!("cue {}: media {:?} not found", path.display(), file.name);
        return Ok(None);
    };

    // Native DSD has its own reader and seek path; a DSD sheet would need the
    // span logic there too, so it keeps playing as one file for now.
    if is_dsd(&media) {
        return Ok(None);
    }

    let Some(base) = track::read_track_cached(&media, options, sidecars) else {
        return Ok(None);
    };
    if base.duration_ms == 0 {
        return Ok(None);
    }

    let Some(spans) = crate::cue::spans(file, base.duration_ms) else {
        tracing::debug!(
            "cue {}: offsets do not fit {} ms of media",
            path.display(),
            base.duration_ms
        );
        return Ok(None);
    };

    let media_path = media.to_string_lossy().to_string();
    let tracks = file
        .tracks
        .iter()
        .zip(&spans)
        .enumerate()
        .map(|(index, (track, &(start_ms, end_ms)))| Track {
            id: 0,
            path: format!("{media_path}#cue{}", index + 1),
            media_path: Some(media_path.clone()),
            cue_start_ms: Some(start_ms),
            cue_end_ms: Some(end_ms),
            title: track
                .title
                .clone()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| base.title.clone()),
            artist: track
                .performer
                .clone()
                .or_else(|| sheet.performer.clone())
                .unwrap_or_else(|| base.artist.clone()),
            album: track::album_with_directory_convention(
                sheet.title.clone().unwrap_or_else(|| base.album.clone()),
                &media,
            ),
            album_artist: sheet
                .performer
                .clone()
                .or_else(|| base.album_artist.clone()),
            track_no: Some(track.number),
            year: sheet.year.or(base.year),
            genre: sheet.genre.clone().or_else(|| base.genre.clone()),
            duration_ms: end_ms - start_ms,
            replaygain_track_gain: track.replaygain_gain.or(sheet.album_gain),
            replaygain_track_peak: track.replaygain_peak.or(sheet.album_peak),
            replaygain_album_gain: sheet.album_gain.or(base.replaygain_album_gain),
            replaygain_album_peak: sheet.album_peak.or(base.replaygain_album_peak),
            ..base.clone()
        })
        .collect();

    Ok(Some((media, tracks)))
}

fn is_dsd(path: &Path) -> bool {
    extension_is(path, &["dsf", "dff"])
        || (extension_is(path, &["wv"]) && crate::decode::wavpack::probe_dsd(path).is_some())
}

/// Comparison key for a media file: symlinked roots and CUE `FILE` names can
/// spell the same file differently, so coverage is matched on the resolved
/// path. Database rows still keep the path the walk produced.
fn identity(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Writes one batch and folds the outcome into the report. Failures stay
/// per-track so a single bad row does not hide the rest.
fn flush_batch(db: &Db, batch: &mut Vec<Track>, report: &mut ScanReport) {
    if batch.is_empty() {
        return;
    }
    match db.upsert_tracks(batch) {
        Ok(failures) => {
            report.indexed += (batch.len() - failures.len()) as u64;
            for (index, error) in failures {
                report.errors += 1;
                tracing::warn!("index {}: {error}", batch[index].path);
            }
        }
        Err(error) => {
            report.errors += batch.len() as u64;
            tracing::warn!("index batch: {error}");
        }
    }
    batch.clear();
}

fn remove_missing(
    root: &Path,
    db: &Db,
    covered: &HashSet<PathBuf>,
    declared_references: &HashSet<String>,
) -> Result<u64> {
    let mut stale = Vec::new();

    for (path, media) in db.paths_under_root(root)? {
        // A span row is alive while its media exists and still belongs to a
        // sheet this scan accepted; deleting the sheet or repointing it must
        // retire the old spans.
        let alive = match media {
            Some(media) => {
                !covered.is_empty()
                    && Path::new(&media).exists()
                    && covered.contains(&identity(Path::new(&media)))
            }
            // A plain row whose file is now split by a CUE sheet gives way to
            // the spans; this is what retires it when a sheet appears later.
            // Virtual album-reference rows have no file of their own and stay
            // alive while a valid manifest still declares that virtual path.
            None => {
                declared_references.contains(&path)
                    || (Path::new(&path).exists()
                        && (covered.is_empty() || !covered.contains(&identity(Path::new(&path)))))
            }
        };

        if !alive {
            stale.push(path);
        }
    }

    // One transaction for the whole prune instead of one autocommit DELETE per
    // missing file.
    if stale.is_empty() {
        Ok(0)
    } else {
        db.remove_tracks_by_paths(&stale)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_runs_once_and_reports_when_it_finishes() {
        let directory = std::env::temp_dir().join(format!("v1vid-scanjob-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let db = Arc::new(Db::open(&directory.join("library.db")).unwrap());

        let job = ScanJob::new();
        job.start(db.clone(), Vec::new(), ScanOptions::default());

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while job.status().running && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        let status = job.status();
        assert!(!status.running);
        assert_eq!(status.generation, 1);
        assert!(status.last.is_some());
        assert!(status.last_error.is_none());

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn dsd_extensions_and_dsd_wavpack_count_as_dsd() {
        assert!(is_dsd(Path::new("album.dsf")));
        assert!(is_dsd(Path::new("album.dff")));
        assert!(!is_dsd(Path::new("album.flac")));
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audio_test");
        assert!(is_dsd(&fixtures.join("dsd64_tone.wv")));
        assert!(!is_dsd(&fixtures.join("stereo_48k_16b.wv")));
        assert!(!is_dsd(&fixtures.join("stereo_96k_24b.wv")));
    }

    #[test]
    fn removes_missing_tracks_but_keeps_present_ones() {
        let directory = std::env::temp_dir().join(format!("v1vid-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();

        let db = Db::open(&directory.join("library.db")).unwrap();
        let present = directory.join("present.mp3");
        let gone = directory.join("gone.mp3");
        std::fs::write(&present, b"audio").unwrap();

        db.upsert_track(&Track {
            path: present.to_string_lossy().into_owned(),
            ..Track::default()
        })
        .unwrap();
        db.upsert_track(&Track {
            path: gone.to_string_lossy().into_owned(),
            ..Track::default()
        })
        .unwrap();

        assert_eq!(
            remove_missing(&directory, &db, &HashSet::new(), &HashSet::new()).unwrap(),
            1
        );
        assert!(
            db.get_track_by_path(&present.to_string_lossy())
                .unwrap()
                .is_some()
        );
        assert!(
            db.get_track_by_path(&gone.to_string_lossy())
                .unwrap()
                .is_none()
        );

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn ignores_tracks_outside_the_root() {
        let directory =
            std::env::temp_dir().join(format!("v1vid-prune-scope-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(directory.join("root")).unwrap();
        std::fs::create_dir_all(directory.join("other")).unwrap();

        let db = Db::open(&directory.join("library.db")).unwrap();
        let outside = directory.join("other").join("elsewhere.mp3");

        db.upsert_track(&Track {
            path: outside.to_string_lossy().into_owned(),
            ..Track::default()
        })
        .unwrap();

        assert_eq!(
            remove_missing(
                &directory.join("root"),
                &db,
                &HashSet::new(),
                &HashSet::new()
            )
            .unwrap(),
            0
        );
        assert!(
            db.get_track_by_path(&outside.to_string_lossy())
                .unwrap()
                .is_some()
        );

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn multichannel_dsd_files_keep_their_channel_count() {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audio_test");
        for (name, duration_ms) in [("dsd64_51.dsf", 11), ("dsd64_51.dff", 11)] {
            let path = directory.join(name);
            let track = read_track(&path, ScanOptions::default())
                .unwrap_or_else(|| panic!("{name} should be indexed"));
            assert_eq!(track.channels, Some(6), "{name}");
            assert_eq!(track.sample_rate, Some(2_822_400), "{name}");
            assert_eq!(track.codec.as_deref(), Some("DSD"), "{name}");
            assert_eq!(track.duration_ms, duration_ms, "{name}");
        }
    }

    #[test]
    fn dsd512_and_dsd1024_files_are_indexed() {
        let directory =
            std::env::temp_dir().join(format!("v1vid-scan-dsd-high-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();

        for rate in [22_579_200u32, 45_158_400] {
            let path = directory.join(format!("album-{rate}.dsf"));
            let mut header = vec![0u8; 92];
            header[0..4].copy_from_slice(b"DSD ");
            header[4..12].copy_from_slice(&28u64.to_le_bytes());
            header[12..20].copy_from_slice(&112u64.to_le_bytes());
            header[28..32].copy_from_slice(b"fmt ");
            header[32..40].copy_from_slice(&52u64.to_le_bytes());
            header[40..44].copy_from_slice(&1u32.to_le_bytes());
            header[48..52].copy_from_slice(&2u32.to_le_bytes());
            header[52..56].copy_from_slice(&2u32.to_le_bytes());
            header[56..60].copy_from_slice(&rate.to_le_bytes());
            header[60..64].copy_from_slice(&1u32.to_le_bytes());
            // One second of DSD bits per channel.
            header[64..72].copy_from_slice(&u64::from(rate).to_le_bytes());
            header[72..76].copy_from_slice(&4u32.to_le_bytes());
            header[80..84].copy_from_slice(b"data");
            header[84..92].copy_from_slice(&20u64.to_le_bytes());
            std::fs::write(&path, [header, vec![0u8; 8]].concat()).unwrap();

            let track =
                read_track(&path, ScanOptions::default()).expect("DSD rate should be indexed");
            assert_eq!(track.sample_rate, Some(rate));
            assert_eq!(track.duration_ms, 1000);
            assert_eq!(track.codec.as_deref(), Some("DSD"));
        }

        let _ = std::fs::remove_dir_all(&directory);
    }

    /// A directory cover is a guess: the strict default must leave the track
    /// without one, and only the opt-out may borrow it.
    #[test]
    fn strict_covers_ignore_a_sidecar_image() {
        let directory =
            std::env::temp_dir().join(format!("v1vid-scan-covers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();

        let path = directory.join("track.dsf");
        let mut header = vec![0u8; 92];
        header[0..4].copy_from_slice(b"DSD ");
        header[4..12].copy_from_slice(&28u64.to_le_bytes());
        header[12..20].copy_from_slice(&112u64.to_le_bytes());
        header[28..32].copy_from_slice(b"fmt ");
        header[32..40].copy_from_slice(&52u64.to_le_bytes());
        header[40..44].copy_from_slice(&1u32.to_le_bytes());
        header[48..52].copy_from_slice(&2u32.to_le_bytes());
        header[52..56].copy_from_slice(&2u32.to_le_bytes());
        header[56..60].copy_from_slice(&2_822_400u32.to_le_bytes());
        header[60..64].copy_from_slice(&1u32.to_le_bytes());
        header[64..72].copy_from_slice(&2_822_400u64.to_le_bytes());
        header[72..76].copy_from_slice(&4u32.to_le_bytes());
        header[80..84].copy_from_slice(b"data");
        header[84..92].copy_from_slice(&20u64.to_le_bytes());
        std::fs::write(&path, [header, vec![0u8; 8]].concat()).unwrap();
        std::fs::write(directory.join("cover.jpg"), b"image").unwrap();

        let strict = read_track(
            &path,
            ScanOptions {
                strict_covers: true,
            },
        )
        .unwrap();
        assert!(strict.cover_path.is_none());

        let relaxed = read_track(
            &path,
            ScanOptions {
                strict_covers: false,
            },
        )
        .unwrap();
        assert!(
            relaxed
                .cover_path
                .as_deref()
                .is_some_and(|cover| cover.ends_with("cover.jpg"))
        );

        let _ = std::fs::remove_dir_all(&directory);
    }

    /// WavPack keeps pictures in APEv2 binary items, which `lofty` leaves out
    /// of `Tag::pictures()`; the scan reads that tag itself. This is the same
    /// corpus file the decoder tests use, with its encoder tag replaced by a
    /// front cover.
    #[test]
    fn wavpack_apev2_cover_is_indexed_under_the_strict_policy() {
        let corpus =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/corpus/wavpack/tone.wv");
        let directory = std::env::temp_dir().join(format!("v1vid-wv-cover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();

        let mut bytes = std::fs::read(&corpus).expect("corpus WavPack");
        strip_apev2(&mut bytes);

        let png = include_bytes!("../../../assets/icon/v1vid-16.png");
        let mut value = b"cover.png\0".to_vec();
        value.extend_from_slice(png);
        bytes.extend_from_slice(&crate::scan::cover::ape_tag(&[(
            "Cover Art (Front)",
            value.as_slice(),
        )]));

        let path = directory.join("track.wv");
        std::fs::write(&path, bytes).unwrap();

        let track = read_track(&path, ScanOptions::default()).expect("WavPack track");
        let cover = track.cover_path.expect("embedded APEv2 cover");
        assert_eq!(std::fs::read(&cover).unwrap(), png);

        let _ = std::fs::remove_file(&cover);
        let _ = std::fs::remove_dir_all(&directory);
    }

    /// Removes the APEv2 tag the corpus file carries, header included.
    fn strip_apev2(bytes: &mut Vec<u8>) {
        let Some(footer_pos) = bytes.len().checked_sub(32) else {
            return;
        };
        if &bytes[footer_pos..footer_pos + 8] != b"APETAGEX" {
            return;
        }

        let size = u32::from_le_bytes(bytes[footer_pos + 12..footer_pos + 16].try_into().unwrap())
            as usize;
        if size < 32 {
            return;
        }
        let flags = u32::from_le_bytes(bytes[footer_pos + 20..footer_pos + 24].try_into().unwrap());
        let header = if flags & 0x8000_0000 != 0 { 32 } else { 0 };

        let Some(start) = bytes.len().checked_sub(32 + (size - 32) + header) else {
            return;
        };
        bytes.truncate(start);
    }
}
