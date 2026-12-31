//! Lyrics lookup that never makes the caller wait on the network.
//!
//! Local sources (memory, the online disk cache, `.lrc` sidecar, embedded tags)
//! are answered on the calling thread. A miss is handed to one background worker
//! that asks the online source. While that is pending the track reports no
//! lyrics straight away; callers ask again and pick up the result from memory.
//! A track classified as instrumental still uses local and cached lyrics, but
//! never sends an online request.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::api::VocalClass;
use crate::api::dto::{LyricsReply, LyricsState};
use crate::config::Config;
use crate::db::Db;
use crate::lyrics::{self, LyricDoc};
use crate::meting;
use crate::online_lyrics;
use crate::paths;

/// How long a track without lyrics waits before the online source is asked
/// again, so a song that has no lyrics anywhere is not re-queried on each play.
const MISSING_RETRY: Duration = Duration::from_secs(10 * 60);

/// Number of parsed documents kept in memory. Older ones fall back to the
/// on-disk cache, so this bounds memory without re-querying the network.
const MAX_CACHED_DOCS: usize = 32;

#[derive(Clone)]
enum Slot {
    /// Shared so cache hits and lookups only bump a reference count instead
    /// of cloning every line, word and translation string in the document.
    Found(Arc<LyricDoc>),
    Pending,
    Missing(Instant),
    /// Local and cache misses for an instrumental-classified track. Re-checked
    /// on every lookup so a manual correction or re-analysis can resume online
    /// fetching.
    Instrumental,
}

enum Resolution {
    Found(Arc<LyricDoc>),
    State(LyricsState),
}

#[derive(Default)]
struct SlotCache {
    /// Keys are shared with the queue message and FIFO order so one path
    /// string allocation serves the entry, its lookup and the worker request.
    entries: HashMap<Arc<str>, Slot>,
    /// FIFO order of the `Found` entries above, used to evict old documents.
    found_order: VecDeque<Arc<str>>,
}

type Slots = Mutex<SlotCache>;
type Fetcher = Arc<dyn Fn(&str) -> Option<LyricDoc> + Send + Sync>;

pub struct LyricsLookup {
    slots: Arc<Slots>,
    queue: mpsc::Sender<Arc<str>>,
    missing_retry: Duration,
    db: Option<Arc<Db>>,
}

impl LyricsLookup {
    /// `config` is read per fetch rather than captured, so changing the Meting
    /// endpoint in the settings takes effect without restarting the daemon.
    pub fn new(db: Arc<Db>, config: Arc<Mutex<Config>>) -> Self {
        let fetch_db = db.clone();
        Self::with_fetcher_and_db(
            Arc::new(move |path: &str| fetch_online(&fetch_db, &config, path)),
            MISSING_RETRY,
            Some(db),
        )
    }

    #[cfg(test)]
    fn with_fetcher(fetcher: Fetcher, missing_retry: Duration) -> Self {
        Self::with_fetcher_and_db(fetcher, missing_retry, None)
    }

    fn with_fetcher_and_db(fetcher: Fetcher, missing_retry: Duration, db: Option<Arc<Db>>) -> Self {
        let slots: Arc<Slots> = Arc::new(Mutex::new(SlotCache::default()));
        let (queue, receiver) = mpsc::channel::<Arc<str>>();

        let worker_slots = slots.clone();
        let worker_db = db.clone();
        // If the thread cannot start, the receiver is dropped with the closure,
        // so `enqueue` sees the failed send and marks the track as missing.
        let _ = std::thread::Builder::new()
            .name("v1vid-lyrics".into())
            .spawn(move || {
                for path in receiver {
                    let slot = match fetcher(&path) {
                        Some(doc) => Slot::Found(Arc::new(doc)),
                        None => {
                            let instrumental = worker_db
                                .as_deref()
                                .and_then(|db| db.vocal_class(&path).ok().flatten())
                                == Some(VocalClass::Instrumental);
                            if instrumental {
                                Slot::Instrumental
                            } else {
                                Slot::Missing(Instant::now())
                            }
                        }
                    };
                    // The key and the queue message share the same allocation.
                    put(&worker_slots, path, slot);
                }
            });

        Self {
            slots,
            queue,
            missing_retry,
            db,
        }
    }

    /// Lyrics for `path`, or `None` while they are unknown or being fetched.
    /// Never waits on the network.
    pub fn get(&self, path: &str) -> Option<Arc<LyricDoc>> {
        match self.resolve(path) {
            Resolution::Found(doc) => Some(doc),
            Resolution::State(_) => None,
        }
    }

    /// State-aware lookup for UIs: distinguishes a pending background fetch
    /// from terminal misses so callers stop IPC polling once nothing more can
    /// arrive for this track path.
    pub fn lookup(&self, path: &str) -> LyricsReply {
        match self.resolve(path) {
            Resolution::Found(doc) => LyricsReply::found((*doc).clone()),
            Resolution::State(state) => LyricsReply::state(state),
        }
    }

    fn resolve(&self, path: &str) -> Resolution {
        let cached = slot(&self.slots, path);
        match &cached {
            Some(Slot::Found(doc)) => return Resolution::Found(doc.clone()),
            Some(Slot::Pending) => return Resolution::State(LyricsState::Pending),
            Some(Slot::Missing(at)) if at.elapsed() < self.missing_retry => {
                return Resolution::State(LyricsState::Missing);
            }
            _ => {}
        }

        let instrumental = self.db.as_deref().is_some_and(|db| {
            db.vocal_class(path).ok().flatten() == Some(VocalClass::Instrumental)
        });
        if matches!(cached, Some(Slot::Instrumental)) && instrumental {
            return Resolution::State(LyricsState::Instrumental);
        }

        let tracked = self
            .db
            .as_deref()
            .and_then(|db| db.get_track_by_path(path).ok().flatten());
        if tracked
            .as_ref()
            .is_some_and(|track| track.invalid_reference_error().is_some())
        {
            return Resolution::State(LyricsState::InvalidReference);
        }

        if let Some(doc) =
            load_local_lyrics(path, tracked.as_ref()).or_else(|| read_online_cache(path))
        {
            let doc = Arc::new(doc);
            put(&self.slots, Arc::from(path), Slot::Found(doc.clone()));
            return Resolution::Found(doc);
        }

        if instrumental {
            put(&self.slots, Arc::from(path), Slot::Instrumental);
            return Resolution::State(LyricsState::Instrumental);
        }

        if self.enqueue(path) {
            Resolution::State(LyricsState::Pending)
        } else {
            Resolution::State(LyricsState::Missing)
        }
    }

    fn enqueue(&self, path: &str) -> bool {
        let key = {
            let mut cache = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
            if matches!(cache.entries.get(path), Some(Slot::Pending)) {
                return true;
            }
            let key: Arc<str> = Arc::from(path);
            cache.entries.insert(key.clone(), Slot::Pending);
            key
        };

        if self.queue.send(key.clone()).is_err() {
            put(&self.slots, key, Slot::Missing(Instant::now()));
            return false;
        }
        true
    }
}

/// A CUE virtual track carries a `#cueN` fragment in its identity path; the
/// LRC sidecar and embedded lyrics belong to the media file.
fn media_of(path: &str) -> &str {
    path.split("#cue").next().unwrap_or(path)
}

/// Local lyrics priority for album references: the virtual path's own album
/// `.lrc` sidecar first, then the keeper's embedded lyrics (never another
/// album's sidecar). Normal/CUE tracks keep the existing media lookup.
fn load_local_lyrics(path: &str, track: Option<&crate::model::Track>) -> Option<LyricDoc> {
    let virtual_media = media_of(path);
    if let Some(doc) = lyrics::load_for_track(Path::new(virtual_media)) {
        return Some(doc);
    }
    let track = track?;
    if track.is_reference_active() {
        return lyrics::load_embedded_for_track(Path::new(track.media()));
    }
    None
}

fn slot(slots: &Slots, path: &str) -> Option<Slot> {
    slots
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entries
        .get(path)
        .cloned()
}

fn put(slots: &Slots, path: Arc<str>, slot: Slot) {
    let mut cache = slots.lock().unwrap_or_else(PoisonError::into_inner);
    if !matches!(slot, Slot::Found(_)) {
        cache.entries.insert(path, slot);
        return;
    }

    let already_found = matches!(cache.entries.get(path.as_ref()), Some(Slot::Found(_)));
    cache.entries.insert(path.clone(), slot);
    if !already_found {
        cache.found_order.push_back(path.clone());
    }

    while cache.found_order.len() > MAX_CACHED_DOCS {
        let Some(oldest) = cache.found_order.pop_front() else {
            break;
        };
        if oldest.as_ref() != path.as_ref()
            && matches!(cache.entries.get(oldest.as_ref()), Some(Slot::Found(_)))
        {
            cache.entries.remove(oldest.as_ref());
        }
    }
}

/// Online source for one track. Only ever runs on the worker thread.
///
/// The built-in sources (vkeys, then AMLL Hub TTML) are asked first and the
/// Meting fallback only after both come back empty, so the better-indexed
/// source keeps priority and the extra request is spent only on tracks it
/// cannot serve.
fn fetch_online(db: &Db, config: &Mutex<Config>, path: &str) -> Option<LyricDoc> {
    let mut track = db.get_track_by_path(path).ok().flatten()?;
    if track.invalid_reference_error().is_some() {
        return None;
    }
    if db.vocal_class(path).ok().flatten() == Some(VocalClass::Instrumental) {
        tracing::debug!("online lyrics skipped for instrumental track");
        return None;
    }
    if track.is_reference_active() {
        track.path = track.media().to_string();
    }

    match online_lyrics::fetch_for_track(&track) {
        Ok(Some(online)) => {
            tracing::info!(
                "online lyrics: {} - {} ({:?})",
                online.artist,
                online.title,
                online.quality
            );
            return cache_lyrics(path, online.doc);
        }
        Ok(None) => {}
        Err(error) => {
            tracing::warn!("online lyrics for {}: {error}", track.path);
        }
    }

    match crate::amll::fetch_for_track(&track) {
        Ok(Some(online)) => {
            tracing::info!(
                "amll hub lyrics: {} - {} ({:?})",
                online.artist,
                online.title,
                online.quality
            );
            return cache_lyrics(path, online.doc);
        }
        Ok(None) => {}
        Err(error) => {
            tracing::warn!("amll hub lyrics for {}: {error}", track.path);
        }
    }

    let meting_url = config
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .meting_url
        .clone();

    if meting_url.trim().is_empty() {
        return None;
    }

    match meting::fetch(&meting_url, &track) {
        Ok(Some(doc)) => {
            tracing::info!("meting lyrics: {} - {}", track.artist, track.title);
            cache_lyrics(path, doc)
        }
        Ok(None) => None,
        Err(error) => {
            tracing::warn!("meting lyrics for {}: {error}", track.path);
            None
        }
    }
}

fn cache_lyrics(path: &str, doc: LyricDoc) -> Option<LyricDoc> {
    if let Ok(text) = serde_json::to_string(&doc) {
        let file = cache_file(path);
        if let Some(directory) = file.parent() {
            let _ = std::fs::create_dir_all(directory);
        }
        let tmp = file.with_extension("json.tmp");
        // Rename after the full write so a daemon killed mid-write cannot
        // leave a truncated cache entry at the final path.
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &file);
        }
    }

    Some(doc)
}

fn read_online_cache(path: &str) -> Option<LyricDoc> {
    let text = std::fs::read_to_string(cache_file(path)).ok()?;
    let mut doc: LyricDoc = serde_json::from_str(&text).ok()?;
    // Entries written before the offset was folded into the timestamps still
    // carry it in the document; normalising on read keeps them correct without
    // a cache format change.
    doc.apply_offset();
    Some(doc)
}

fn cache_file(path: &str) -> PathBuf {
    paths::lyrics_cache_dir().join(format!("{:016x}.json", cache_key(path)))
}

fn cache_key(path: &str) -> u64 {
    use std::hash::{Hash, Hasher};

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    const WAIT: Duration = Duration::from_secs(5);

    fn doc() -> LyricDoc {
        LyricDoc {
            source: "test".into(),
            format: "lrc".into(),
            offset_ms: 0,
            lines: Vec::new(),
        }
    }

    fn wait_until(mut done: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + WAIT;
        while Instant::now() < deadline {
            if done() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    /// A fetcher that counts its calls and blocks until the test releases it.
    fn gated(calls: Arc<AtomicUsize>, found: bool) -> (Fetcher, mpsc::Sender<()>) {
        let (release, gate) = mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let fetcher: Fetcher = Arc::new(move |_: &str| {
            calls.fetch_add(1, Ordering::SeqCst);
            let _ = gate.lock().unwrap().recv();
            found.then(doc)
        });
        (fetcher, release)
    }

    #[test]
    fn answers_without_waiting_for_the_network() {
        let calls = Arc::new(AtomicUsize::new(0));
        let (fetcher, release) = gated(calls.clone(), true);
        let lookup = LyricsLookup::with_fetcher(fetcher, MISSING_RETRY);
        let path = "/nonexistent/v1vid-test/blocked.flac";

        let started = Instant::now();
        assert!(lookup.get(path).is_none());
        let reply = lookup.lookup(path);
        assert_eq!(reply.state, LyricsState::Pending);
        assert!(reply.is_retryable());
        assert!(started.elapsed() < Duration::from_millis(500));

        release.send(()).unwrap();
        assert!(wait_until(|| lookup.get(path).is_some()));
        let reply = lookup.lookup(path);
        assert_eq!(reply.state, LyricsState::Found);
        assert!(reply.doc.is_some());
        assert!(!reply.is_retryable());
    }

    #[test]
    fn concurrent_requests_queue_one_fetch() {
        let calls = Arc::new(AtomicUsize::new(0));
        let (fetcher, release) = gated(calls.clone(), true);
        let lookup = LyricsLookup::with_fetcher(fetcher, MISSING_RETRY);
        let path = "/nonexistent/v1vid-test/once.flac";

        for _ in 0..5 {
            assert!(lookup.get(path).is_none());
        }

        release.send(()).unwrap();
        assert!(wait_until(|| lookup.get(path).is_some()));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn missing_lyrics_are_remembered() {
        let calls = Arc::new(AtomicUsize::new(0));
        let (fetcher, release) = gated(calls.clone(), false);
        let lookup = LyricsLookup::with_fetcher(fetcher, MISSING_RETRY);
        let path = "/nonexistent/v1vid-test/none.flac";

        assert!(lookup.get(path).is_none());
        release.send(()).unwrap();
        assert!(wait_until(|| calls.load(Ordering::SeqCst) == 1));
        assert!(wait_until(
            || lookup.lookup(path).state == LyricsState::Missing
        ));
        let reply = lookup.lookup(path);
        assert_eq!(reply.state, LyricsState::Missing);
        assert!(!reply.is_retryable());

        assert!(lookup.get(path).is_none());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn missing_lyrics_are_asked_again_after_the_window() {
        let calls = Arc::new(AtomicUsize::new(0));
        let (fetcher, release) = gated(calls.clone(), false);
        let lookup = LyricsLookup::with_fetcher(fetcher, Duration::ZERO);
        let path = "/nonexistent/v1vid-test/retry.flac";

        assert!(lookup.get(path).is_none());
        release.send(()).unwrap();
        assert!(wait_until(|| {
            release.send(()).ok();
            lookup.get(path);
            calls.load(Ordering::SeqCst) >= 2
        }));
    }

    #[test]
    fn local_lyrics_skip_the_online_source() {
        let directory = std::env::temp_dir().join(format!("v1vid-lyrics-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let audio = directory.join("local.flac");
        std::fs::write(audio.with_extension("lrc"), "[00:01.00]hello\n").unwrap();

        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let fetcher: Fetcher = Arc::new(move |_: &str| {
            counter.fetch_add(1, Ordering::SeqCst);
            None
        });
        let lookup = LyricsLookup::with_fetcher(fetcher, MISSING_RETRY);

        let first = lookup.get(audio.to_str().unwrap()).expect("local lyrics");
        assert!(!first.lines.is_empty());
        let found = lookup.get(audio.to_str().unwrap()).expect("cached lyrics");
        assert!(Arc::ptr_eq(&first, &found));
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn instrumental_tracks_keep_local_lyrics_and_skip_online_fetch() {
        let directory = std::env::temp_dir().join(format!(
            "v1vid-instrumental-lyrics-{}-{}",
            std::process::id(),
            crate::metadata::util::now_secs()
        ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let db = Arc::new(Db::open(&directory.join("db.sqlite")).unwrap());

        let local = directory.join("local.flac");
        let local_path = local.to_string_lossy().into_owned();
        db.upsert_track(&crate::model::Track {
            path: local_path.clone(),
            ..Default::default()
        })
        .unwrap();
        db.set_vocal_manual(&local_path, VocalClass::Instrumental)
            .unwrap();
        std::fs::write(local.with_extension("lrc"), "[00:01.00]local\n").unwrap();

        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let fetcher: Fetcher = Arc::new(move |_: &str| {
            counter.fetch_add(1, Ordering::SeqCst);
            None
        });
        let mut lookup = LyricsLookup::with_fetcher(fetcher, MISSING_RETRY);
        lookup.db = Some(db.clone());

        let doc = lookup.get(&local_path).expect("local lyrics");
        assert!(!doc.lines.is_empty());
        assert_eq!(lookup.lookup(&local_path).state, LyricsState::Found);
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        let remote = directory.join("remote.flac");
        let remote_path = remote.to_string_lossy().into_owned();
        db.upsert_track(&crate::model::Track {
            path: remote_path.clone(),
            ..Default::default()
        })
        .unwrap();
        db.set_vocal_manual(&remote_path, VocalClass::Instrumental)
            .unwrap();
        assert!(lookup.get(&remote_path).is_none());
        let reply = lookup.lookup(&remote_path);
        assert_eq!(reply.state, LyricsState::Instrumental);
        assert!(!reply.is_retryable());
        assert!(reply.doc.is_none());
        assert!(lookup.get(&remote_path).is_none());
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn reclassifying_instrumental_track_resumes_online_fetch() {
        let directory = std::env::temp_dir().join(format!(
            "v1vid-reclassified-lyrics-{}-{}",
            std::process::id(),
            crate::metadata::util::now_secs()
        ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let db = Arc::new(Db::open(&directory.join("db.sqlite")).unwrap());
        let audio = directory.join("track.flac");
        let path = audio.to_string_lossy().into_owned();
        db.upsert_track(&crate::model::Track {
            path: path.clone(),
            ..Default::default()
        })
        .unwrap();
        db.set_vocal_manual(&path, VocalClass::Instrumental)
            .unwrap();

        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let fetcher: Fetcher = Arc::new(move |_: &str| {
            counter.fetch_add(1, Ordering::SeqCst);
            Some(doc())
        });
        let mut lookup = LyricsLookup::with_fetcher(fetcher, MISSING_RETRY);
        lookup.db = Some(db.clone());

        for _ in 0..3 {
            assert!(lookup.get(&path).is_none());
        }
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        db.set_vocal_manual(&path, VocalClass::Vocal).unwrap();
        assert!(wait_until(|| lookup.get(&path).is_some()));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn cached_documents_are_bounded_fifo() {
        let fetcher: Fetcher = Arc::new(|_: &str| Some(doc()));
        let lookup = LyricsLookup::with_fetcher(fetcher, MISSING_RETRY);
        let paths: Vec<String> = (0..=MAX_CACHED_DOCS)
            .map(|index| format!("/nonexistent/v1vid-test/cache-{index}.flac"))
            .collect();

        for path in &paths {
            assert!(
                wait_until(|| lookup.get(path).is_some()),
                "fetch for {path}"
            );
        }

        let cache = lookup.slots.lock().unwrap();
        let found = cache
            .entries
            .values()
            .filter(|slot| matches!(slot, Slot::Found(_)))
            .count();
        assert_eq!(found, MAX_CACHED_DOCS);
        assert_eq!(cache.found_order.len(), MAX_CACHED_DOCS);
        assert!(!cache.entries.contains_key(paths[0].as_str()));
        assert!(cache.entries.contains_key(paths[1].as_str()));
    }
    #[test]
    fn reference_lyrics_prefer_virtual_sidecar_and_never_use_keeper_sidecar() {
        let directory = std::env::temp_dir().join(format!(
            "v1vid-reference-lyrics-{}-{}",
            std::process::id(),
            crate::metadata::util::now_secs()
        ));
        let _ = std::fs::remove_dir_all(&directory);
        let album_a = directory.join("Album A");
        let album_b = directory.join("Album B");
        std::fs::create_dir_all(&album_a).unwrap();
        std::fs::create_dir_all(&album_b).unwrap();
        let virtual_path = album_a.join("02.flac");
        let keeper_path = album_b.join("01.flac");
        std::fs::write(&keeper_path, b"not audio").unwrap();
        std::fs::write(
            keeper_path.with_extension("lrc"),
            "[00:01.00]keeper-sidecar\n",
        )
        .unwrap();
        std::fs::write(
            virtual_path.with_extension("lrc"),
            "[00:01.00]virtual-sidecar\n",
        )
        .unwrap();
        let db = Arc::new(Db::open(&directory.join("db.sqlite")).unwrap());
        db.upsert_track(&crate::model::Track {
            path: virtual_path.to_string_lossy().into_owned(),
            ..Default::default()
        })
        .unwrap();
        db.upsert_track(&crate::model::Track {
            path: keeper_path.to_string_lossy().into_owned(),
            ..Default::default()
        })
        .unwrap();
        db.upsert_track_reference(&crate::db::TrackReferenceRow {
            id: "aa".repeat(16),
            virtual_path: virtual_path.to_string_lossy().into_owned(),
            album_manifest: crate::references::manifest_path(&album_a)
                .to_string_lossy()
                .into_owned(),
            album_dir: album_a.to_string_lossy().into_owned(),
            keeper_path: keeper_path.to_string_lossy().into_owned(),
            keeper_size: 0,
            keeper_mtime: 0,
            identity: crate::references::ReferenceIdentity::fingerprint([3u8; 32], 10_000),
            state: crate::references::ReferenceState::Active,
            invalid_code: None,
            invalid_detail: None,
            checked_at: 1,
            created_at: 1,
            updated_at: 1,
        })
        .unwrap();

        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let fetcher: Fetcher = Arc::new(move |_: &str| {
            counter.fetch_add(1, Ordering::SeqCst);
            None
        });
        let mut lookup = LyricsLookup::with_fetcher(fetcher.clone(), MISSING_RETRY);
        lookup.db = Some(db.clone());
        let doc = lookup
            .get(&virtual_path.to_string_lossy())
            .expect("virtual sidecar lyrics");
        assert!(doc.source.contains("02.lrc"), "{}", doc.source);
        assert!(!doc.source.contains("01.lrc"), "{}", doc.source);

        // Without the virtual sidecar, the keeper's sidecar must not be used
        // (album context is preserved); embedded lookup fails on non-audio.
        std::fs::remove_file(virtual_path.with_extension("lrc")).unwrap();
        let mut miss = LyricsLookup::with_fetcher(Arc::new(|_: &str| None), MISSING_RETRY);
        miss.db = Some(db.clone());
        assert!(miss.get(&virtual_path.to_string_lossy()).is_none());

        // An active reference inherits an instrumental keeper verdict and
        // therefore must not trigger an online lookup either.
        db.set_vocal_manual(&keeper_path.to_string_lossy(), VocalClass::Instrumental)
            .unwrap();
        let inherited_calls = Arc::new(AtomicUsize::new(0));
        let inherited_counter = inherited_calls.clone();
        let mut inherited = LyricsLookup::with_fetcher(
            Arc::new(move |_: &str| {
                inherited_counter.fetch_add(1, Ordering::SeqCst);
                None
            }),
            MISSING_RETRY,
        );
        inherited.db = Some(db.clone());
        let inherited_reply = inherited.lookup(&virtual_path.to_string_lossy());
        assert_eq!(inherited_reply.state, LyricsState::Instrumental);
        assert!(!inherited_reply.is_retryable());
        assert!(inherited.get(&virtual_path.to_string_lossy()).is_none());
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(inherited_calls.load(Ordering::SeqCst), 0);

        // Invalid references return no lyrics and never trigger online fetch.
        db.set_track_reference_state(
            &"aa".repeat(16),
            crate::references::ReferenceState::Invalid,
            Some("keeper_missing"),
            Some("missing"),
            2,
            2,
        )
        .unwrap();
        let before = calls.load(Ordering::SeqCst);
        let mut invalid = LyricsLookup::with_fetcher(
            Arc::new(|_: &str| -> Option<LyricDoc> {
                panic!("invalid reference must not fetch online lyrics")
            }),
            MISSING_RETRY,
        );
        invalid.db = Some(db);
        let invalid_reply = invalid.lookup(&virtual_path.to_string_lossy());
        assert_eq!(invalid_reply.state, LyricsState::InvalidReference);
        assert!(!invalid_reply.is_retryable());
        assert!(invalid.get(&virtual_path.to_string_lossy()).is_none());
        assert_eq!(calls.load(Ordering::SeqCst), before);
        let _ = std::fs::remove_dir_all(&directory);
    }
}
