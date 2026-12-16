use std::collections::HashSet;
use std::io::{Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use id3::TagLike;
use lofty::config::{ParseOptions, ParsingMode};
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::{Accessor, ItemKey};
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::db::Db;
use crate::decode::dsd;
use crate::error::Result;
use crate::model::Track;
use crate::replaygain::{parse_gain_db, parse_peak};

mod cover;

use cover::{
    ape_cover, cover_extension, embedded_cover, magic_extension, save_cover, sidecar_cover,
};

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

pub fn is_audio(path: &Path) -> bool {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase());
    matches!(
        extension.as_deref(),
        Some("mp3")
            | Some("flac")
            | Some("m4a")
            | Some("mp4")
            | Some("aac")
            | Some("ogg")
            | Some("oga")
            | Some("opus")
            | Some("dsf")
            | Some("dff")
            | Some("wv")
            | Some("ape")
            | Some("wav")
            | Some("aif")
            | Some("aiff")
    )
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
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("cue"))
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
            if is_cue(&path) {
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
    for (_, _, cues) in &trees {
        for cue in cues {
            report.scanned += 1;
            if let Some((media, tracks)) = cue_spans(cue, options)?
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
            if covered.contains(&identity(path)) {
                continue;
            }

            report.scanned += 1;

            match read_track(path, options) {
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

    for (root, _, _) in &trees {
        report.removed += remove_missing(root, db, &covered)?;
        progress(&report);
    }

    Ok(report)
}

/// Expand one `.cue` sheet into the virtual tracks it describes.
///
/// Returns the media path plus the span rows, or `None` when the sheet does
/// not describe spans of one file (multi-file "tracks+.cue" rips, single-track
/// sheets, unreadable media, offsets past the end). The media file itself is
/// then indexed normally by the caller.
fn cue_spans(path: &Path, options: ScanOptions) -> Result<Option<(PathBuf, Vec<Track>)>> {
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

    let Some(base) = read_track(&media, options) else {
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
            album: sheet.title.clone().unwrap_or_else(|| base.album.clone()),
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
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("dsf"))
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

fn remove_missing(root: &Path, db: &Db, covered: &HashSet<PathBuf>) -> Result<u64> {
    let mut removed = 0;

    for (path, media) in db.paths_under_root(root)? {
        // A span row is alive while its media exists and still belongs to a
        // sheet this scan accepted; deleting the sheet or repointing it must
        // retire the old spans.
        let alive = match media {
            Some(media) => {
                Path::new(&media).exists() && covered.contains(&identity(Path::new(&media)))
            }
            // A plain row whose file is now split by a CUE sheet gives way to
            // the spans; this is what retires it when a sheet appears later.
            None => Path::new(&path).exists() && !covered.contains(&identity(Path::new(&path))),
        };

        if alive {
            continue;
        }

        if db.remove_track_by_path(&path)? {
            removed += 1;
        }
    }

    Ok(removed)
}

pub fn read_track(path: &Path, options: ScanOptions) -> Option<Track> {
    if path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("dsf"))
    {
        return read_dsf_track(path, options);
    }

    if path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("dff"))
    {
        return read_dff_track(path, options);
    }

    let metadata = std::fs::metadata(path).ok()?;

    let tagged = read_tagged(path)?;
    let properties = tagged.properties();
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag());
    let id3_tag = tag.is_none().then(|| read_raw_id3(path)).flatten();

    let fallback_title = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("Unknown")
        .to_string();

    let title = tag
        .and_then(|tag| tag.title().map(|value| value.to_string()))
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            id3_tag
                .as_ref()
                .and_then(|tag| tag.title())
                .map(str::to_string)
        })
        .unwrap_or_else(|| fallback_title.clone());
    let artist = tag
        .and_then(|tag| tag.artist().map(|value| value.to_string()))
        .or_else(|| {
            id3_tag
                .as_ref()
                .and_then(|tag| tag.artist())
                .map(str::to_string)
        })
        .unwrap_or_default();
    let album = tag
        .and_then(|tag| tag.album().map(|value| value.to_string()))
        .or_else(|| {
            id3_tag
                .as_ref()
                .and_then(|tag| tag.album())
                .map(str::to_string)
        })
        .unwrap_or_default();
    let album_artist = tag
        .and_then(|tag| tag.get_string(ItemKey::AlbumArtist))
        .map(|value| value.to_string())
        .filter(|value| !value.trim().is_empty());
    let genre = tag
        .and_then(|tag| tag.genre().map(|value| value.to_string()))
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            id3_tag
                .as_ref()
                .and_then(|tag| tag.genre())
                .map(str::to_string)
        });
    let track_no = tag
        .and_then(|tag| tag.track())
        .or_else(|| id3_tag.as_ref().and_then(|tag| tag.track()));
    let disc_no = tag
        .and_then(|tag| tag.disk())
        .or_else(|| id3_tag.as_ref().and_then(|tag| tag.disc()));
    let year = tag
        .and_then(|tag| tag.date())
        .map(|date| date.year as i32)
        .or_else(|| id3_tag.as_ref().and_then(|tag| tag.year()));
    let cover_path = tag
        .and_then(|tag| embedded_cover(tag, path))
        // APEv2 pictures never reach `Tag::pictures()`; this covers WavPack,
        // Monkey's Audio and MP3 files that carry the art there.
        .or_else(|| ape_cover(path))
        .or_else(|| sidecar_cover_if(path, options));
    let replaygain_track_gain = tag
        .and_then(|tag| tag.get_string(ItemKey::ReplayGainTrackGain))
        .and_then(parse_gain_db);
    let replaygain_track_peak = tag
        .and_then(|tag| tag.get_string(ItemKey::ReplayGainTrackPeak))
        .and_then(parse_peak);
    let replaygain_album_gain = tag
        .and_then(|tag| tag.get_string(ItemKey::ReplayGainAlbumGain))
        .and_then(parse_gain_db);
    let replaygain_album_peak = tag
        .and_then(|tag| tag.get_string(ItemKey::ReplayGainAlbumPeak))
        .and_then(parse_peak);

    let mtime = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);

    Some(Track {
        id: 0,
        path: path.to_string_lossy().to_string(),
        title,
        artist,
        album,
        album_artist,
        track_no,
        disc_no,
        year,
        genre,
        duration_ms: properties.duration().as_millis() as u64,
        bitrate: properties.audio_bitrate(),
        sample_rate: properties.sample_rate(),
        channels: properties.channels().map(|value| value as u32),
        codec: Some(format!("{:?}", tagged.file_type())),
        cover_path,
        size: metadata.len(),
        mtime,
        replaygain_track_gain,
        replaygain_track_peak,
        replaygain_album_gain,
        replaygain_album_peak,
        lufs: None,
        lufs_peak: None,
        album_lufs: None,
        album_lufs_peak: None,
        media_path: None,
        cue_start_ms: None,
        cue_end_ms: None,
    })
}

/// Sidecar lookup, unless the strict cover policy forbids guessing.
fn sidecar_cover_if(path: &Path, options: ScanOptions) -> Option<String> {
    if options.strict_covers {
        None
    } else {
        sidecar_cover(path)
    }
}

fn read_tagged(path: &Path) -> Option<lofty::file::TaggedFile> {
    if let Ok(tagged) = lofty::read_from_path(path) {
        return Some(tagged);
    }

    // `Strict` skips lofty's second ID3v2 junk-window scan. That scan re-finds
    // a tag we already know sits at offset 0 and emits a bogus warning for
    // every MP3 in this library.
    let without_tags = ParseOptions::new()
        .read_tags(false)
        .parsing_mode(ParsingMode::Strict);

    Probe::open(path)
        .and_then(|probe| probe.options(without_tags).read())
        .ok()
}

fn read_raw_id3(path: &Path) -> Option<id3::Tag> {
    id3::Tag::read_from_path(path).ok()
}

fn read_dsf_track(path: &Path, options: ScanOptions) -> Option<Track> {
    let header = dsd::DsfHeader::read(path).ok()?;
    let tag = read_dsf_tag(path, header.metadata_offset);
    dsd_track(
        path,
        header.channels,
        header.sample_rate,
        header.duration_ms(),
        tag,
        options,
    )
}

fn read_dff_track(path: &Path, options: ScanOptions) -> Option<Track> {
    let header = dsd::DffHeader::read(path).ok()?;
    let tag = header
        .id3_offset
        .and_then(|offset| read_dsf_tag(path, offset));
    dsd_track(
        path,
        header.channels,
        header.sample_rate,
        header.duration_ms(),
        tag,
        options,
    )
}

/// Track row for a DSD file. DSF and DSDIFF differ only in how the header and
/// tag are found; everything the library shows is built here.
fn dsd_track(
    path: &Path,
    channels: usize,
    sample_rate: u32,
    duration_ms: u64,
    tag: Option<id3::Tag>,
    options: ScanOptions,
) -> Option<Track> {
    let metadata = std::fs::metadata(path).ok()?;

    let fallback_title = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("Unknown")
        .to_string();

    let title = tag
        .as_ref()
        .and_then(|tag| tag.title())
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string)
        .unwrap_or(fallback_title);
    let artist = tag
        .as_ref()
        .and_then(|tag| tag.artist())
        .unwrap_or_default()
        .to_string();
    let album = tag
        .as_ref()
        .and_then(|tag| tag.album())
        .unwrap_or_default()
        .to_string();
    let album_artist = tag
        .as_ref()
        .and_then(|tag| tag.album_artist())
        .map(str::to_string);
    let track_no = tag.as_ref().and_then(|tag| tag.track());
    let disc_no = tag.as_ref().and_then(|tag| tag.disc());
    let year = tag.as_ref().and_then(|tag| tag.year());
    let genre = tag.as_ref().and_then(|tag| tag.genre()).map(str::to_string);

    let cover_path = tag
        .as_ref()
        .and_then(|tag| dsf_cover(tag, path))
        .or_else(|| sidecar_cover_if(path, options));
    let replaygain_track_gain = tag
        .as_ref()
        .and_then(|tag| dsf_replaygain(tag, "REPLAYGAIN_TRACK_GAIN"));
    let replaygain_track_peak = tag
        .as_ref()
        .and_then(|tag| dsf_replaygain(tag, "REPLAYGAIN_TRACK_PEAK"));
    let replaygain_album_gain = tag
        .as_ref()
        .and_then(|tag| dsf_replaygain(tag, "REPLAYGAIN_ALBUM_GAIN"));
    let replaygain_album_peak = tag
        .as_ref()
        .and_then(|tag| dsf_replaygain(tag, "REPLAYGAIN_ALBUM_PEAK"));

    let mtime = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);

    Some(Track {
        id: 0,
        path: path.to_string_lossy().to_string(),
        title,
        artist,
        album,
        album_artist,
        track_no,
        disc_no,
        year,
        genre,
        duration_ms,
        bitrate: Some(sample_rate / 1000 * channels as u32),
        sample_rate: Some(sample_rate),
        channels: Some(channels as u32),
        codec: Some("DSD".to_string()),
        cover_path,
        size: metadata.len(),
        mtime,
        replaygain_track_gain,
        replaygain_track_peak,
        replaygain_album_gain,
        replaygain_album_peak,
        lufs: None,
        lufs_peak: None,
        album_lufs: None,
        album_lufs_peak: None,
        media_path: None,
        cue_start_ms: None,
        cue_end_ms: None,
    })
}

fn read_dsf_tag(path: &Path, offset: u64) -> Option<id3::Tag> {
    if offset == 0 {
        return None;
    }

    let mut file = std::fs::File::open(path).ok()?;
    file.seek(SeekFrom::Start(offset)).ok()?;
    id3::Tag::read_from2(&mut file).ok()
}

fn dsf_replaygain(tag: &id3::Tag, description: &str) -> Option<f32> {
    tag.frames().find_map(|frame| {
        let id3::frame::Content::ExtendedText(text) = frame.content() else {
            return None;
        };
        if !text.description.eq_ignore_ascii_case(description) {
            return None;
        }
        parse_gain_db(&text.value)
    })
}

fn dsf_cover(tag: &id3::Tag, audio_path: &Path) -> Option<String> {
    let mut pictures = tag.pictures();
    let picture = pictures
        .find(|picture| picture.picture_type == id3::frame::PictureType::CoverFront)
        .or_else(|| tag.pictures().next())?;

    let extension =
        cover_extension(&picture.mime_type).unwrap_or_else(|| magic_extension(&picture.data));

    save_cover(&picture.data, extension, audio_path)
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

        assert_eq!(remove_missing(&directory, &db, &HashSet::new()).unwrap(), 1);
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
        let outside = directory.join("other/elsewhere.mp3");

        db.upsert_track(&Track {
            path: outside.to_string_lossy().into_owned(),
            ..Track::default()
        })
        .unwrap();

        assert_eq!(
            remove_missing(&directory.join("root"), &db, &HashSet::new()).unwrap(),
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
