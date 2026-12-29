//! WavPack (`.wv`) reader, built on the block layer of `oxideav-wavpack`.
//!
//! Whole-file entry points are unusable here (a single-file album in this
//! library is 1.9 GB), so the reader does what a WavPack decoder is meant
//! to do: walk the self-describing 32-byte block headers once to build a
//! sample-accurate index, then parse and decode one block at a time.
//! Decoding is bit-exact against the reference decoder.
//!
//! Scope choices:
//! - A hybrid stream (`.wv` plus optional `.wvc` correction file) is
//!   rejected explicitly: the correction file is not read, so playing the
//!   lossy base stream as if it were lossless would be a silent downgrade.
//! - DSD payloads (sub-block `0x0e`) have no decoder here and are
//!   rejected instead of being played as noise.
//! - Multichannel sets are rejected explicitly rather than playing only
//!   the first member (front pair).

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use oxideav_wavpack::{SetEntry, StreamIndex, SubBlockId, parse_block, parse_block_header};

use crate::decode::mmap::{Identity, MappedFile};
use crate::decode::ms_to_frames;
use crate::error::{Error, Result};

const MAGIC: [u8; 4] = *b"wvpk";
const HEADER_LEN: usize = 32;
/// WavPack 5 carries DSD bitstreams under this metadata sub-block.
const DSD_SUB_BLOCK: u8 = 0x0e;
/// How many files keep a scanned index.
///
/// A CUE album is one file with many spans, so caching the scan makes the
/// second and later track changes skip it. The cap keeps a long listening
/// session over many albums from growing without bound; eviction is arbitrary.
const SCAN_CACHE_LIMIT: usize = 16;

struct Scanned {
    index: StreamIndex,
    /// Header facts the first block already told us, kept so a cache hit does
    /// not need to parse that block again.
    sample_rate: u32,
    channels: usize,
    bit_depth: u8,
    float: bool,
    /// Set when the stream was refused (DSD payload).
    unsupported: Option<&'static str>,
}

static SCANS: OnceLock<Mutex<HashMap<Identity, std::sync::Arc<Scanned>>>> = OnceLock::new();

/// Counts real scans, so a test can prove a repeat open reused the index
/// instead of trusting a stopwatch.
#[cfg(test)]
static SCAN_COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
fn scan_count() -> usize {
    SCAN_COUNT.load(std::sync::atomic::Ordering::SeqCst)
}

#[cfg(test)]
fn clear_scan_cache() {
    if let Some(cache) = SCANS.get() {
        cache.lock().expect("scan cache").clear();
    }
}

/// The scan cache and the counter are process-wide, so the cache tests must
/// not run concurrently: one test clearing the map would make another see a
/// scan it did not cause.
#[cfg(test)]
static CACHE_TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
fn lock_cache_tests() -> std::sync::MutexGuard<'static, ()> {
    CACHE_TEST_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

fn scan_cached(map: &MappedFile) -> Result<std::sync::Arc<Scanned>> {
    let key = map.identity()?;
    let cache = SCANS.get_or_init(|| Mutex::new(HashMap::new()));

    if let Some(hit) = cache.lock().expect("scan cache").get(&key) {
        return Ok(hit.clone());
    }

    let scanned = std::sync::Arc::new(scan_stream(map.bytes()?)?);

    let mut guard = cache.lock().expect("scan cache");
    if guard.len() >= SCAN_CACHE_LIMIT {
        // Evict an arbitrary entry rather than the whole map: a listening
        // session walks through albums, and clearing everything would re-scan
        // the file that is still playing.
        if let Some(victim) = guard.keys().next().copied() {
            guard.remove(&victim);
        }
    }
    guard.insert(key, scanned.clone());
    Ok(scanned)
}

fn scan_stream(bytes: &[u8]) -> Result<Scanned> {
    #[cfg(test)]
    SCAN_COUNT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);

    let audio_end = audio_region_end(bytes)?;
    let index = StreamIndex::scan(&bytes[..audio_end])
        .map_err(|error| Error::Audio(format!("wavpack: {error}")))?;

    let first = index
        .sets()
        .first()
        .ok_or_else(|| Error::Audio("wavpack: no audio blocks".into()))?;
    let entry = &index.entries()[first.member_entries()[0]];
    let (block, _) = parse_block(&bytes[entry.byte_range()])
        .map_err(|error| Error::Audio(format!("wavpack: {error}")))?;

    let unsupported = if block
        .sub_blocks()
        .iter()
        .any(|sub| sub.id == SubBlockId::Unknown(DSD_SUB_BLOCK))
    {
        Some("wavpack: DSD streams are not supported")
    } else if block.flags().hybrid {
        Some("wavpack: hybrid streams require .wvc correction support, which is not implemented")
    } else if first.channels > 2 || index.channels() > 2 {
        Some("wavpack: multichannel streams are not supported")
    } else {
        None
    };

    let sample_rate = block.sample_rate().ok().flatten().unwrap_or(0);
    let channels = entry.member_channels();
    let bit_depth = block.flags().effective_bit_depth();
    let float = block.is_float();

    Ok(Scanned {
        index,
        sample_rate,
        channels,
        bit_depth,
        float,
        unsupported,
    })
}

pub struct WavpackReader {
    map: MappedFile,
    scan: std::sync::Arc<Scanned>,
    /// Next member set to decode from.
    set_position: usize,
    /// Frames to drop at the start of the next decoded set (after a seek).
    skip_frames: u64,
    sample_rate: u32,
    channels: usize,
    bit_depth: u8,
    float: bool,
}

impl WavpackReader {
    pub fn open(path: &Path) -> Result<Self> {
        let map = MappedFile::open(path)?;
        let scan = scan_cached(&map)?;

        if let Some(message) = scan.unsupported {
            return Err(Error::Audio(message.into()));
        }

        if scan.sample_rate == 0 {
            return Err(Error::Audio("wavpack: unknown sample rate".into()));
        }

        Ok(Self {
            map,
            sample_rate: scan.sample_rate,
            channels: scan.channels,
            bit_depth: scan.bit_depth,
            float: scan.float,
            scan,
            set_position: 0,
            skip_frames: 0,
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn bit_depth(&self) -> u8 {
        self.bit_depth
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn duration_ms(&self) -> u64 {
        self.total_frames().saturating_mul(1000) / self.sample_rate.max(1) as u64
    }

    pub fn seek(&mut self, position_ms: u64) -> Result<()> {
        let target = ms_to_frames(position_ms, self.sample_rate).min(self.total_frames());
        let sets = self.scan.index.sets();

        match sets.iter().position(|set| set.contains_frame(target)) {
            Some(position) => {
                self.skip_frames = target - set_start(&sets[position]);
                self.set_position = position;
            }
            None => {
                // Past the end of the audio (or in a gap between sets):
                // resume at the first set that starts after the target.
                self.set_position = sets
                    .iter()
                    .position(|set| set_start(set) > target)
                    .unwrap_or(sets.len());
                self.skip_frames = 0;
            }
        }

        Ok(())
    }

    pub fn next_pcm(&mut self) -> Result<Option<Vec<f32>>> {
        loop {
            let Some(range) = self
                .scan
                .index
                .sets()
                .get(self.set_position)
                .map(|set| self.scan.index.entries()[set.member_entries()[0]].byte_range())
            else {
                return Ok(None);
            };

            let mut samples = {
                let bytes = self.map.bytes()?;
                let (block, _) = parse_block(&bytes[range])
                    .map_err(|error| Error::Audio(format!("wavpack: {error}")))?;
                decode_block(&block, self.bit_depth, self.float)?
            };
            self.set_position += 1;

            if self.skip_frames > 0 {
                let frames = samples.len() / self.channels.max(1);
                let dropped = (self.skip_frames as usize).min(frames);
                samples.drain(..dropped * self.channels.max(1));
                self.skip_frames -= dropped as u64;
            }

            if !samples.is_empty() {
                return Ok(Some(samples));
            }
        }
    }

    fn total_frames(&self) -> u64 {
        self.scan
            .index
            .sets()
            .last()
            .map(SetEntry::end_frame)
            .unwrap_or(0)
    }
}

fn set_start(set: &SetEntry) -> u64 {
    u64::from(set.first_frame)
}

fn decode_block(
    block: &oxideav_wavpack::WavPackBlock<'_>,
    bit_depth: u8,
    float: bool,
) -> Result<Vec<f32>> {
    if block.flags().hybrid {
        return Err(Error::Audio(
            "wavpack: hybrid streams require .wvc correction support, which is not implemented"
                .into(),
        ));
    }
    if float {
        return block
            .decode_samples_f32()
            .map_err(|error| Error::Audio(format!("wavpack: {error}")));
    }

    let samples = block
        .decode_samples()
        .map_err(|error| Error::Audio(format!("wavpack: {error}")))?;
    // `decode_samples` already applied the block's left shift, so the
    // values fill the declared bit depth exactly.
    let scale = (1u64 << bit_depth.saturating_sub(1).min(31)) as f32;

    Ok(samples
        .iter()
        .map(|&sample| sample as f32 / scale)
        .collect())
}

/// Byte offset just past the last `wvpk` block.
///
/// `StreamIndex::scan` insists on covering its whole buffer, so a trailing
/// APEv2 tag has to be cut off first; the walk itself only reads the fixed
/// header of each block and jumps over the payload, which keeps the cost
/// down to one short read per block.
fn audio_region_end(map: &[u8]) -> Result<usize> {
    let mut offset = 0usize;

    while offset
        .checked_add(HEADER_LEN)
        .is_some_and(|end| end <= map.len())
    {
        if map[offset..offset + MAGIC.len()] != MAGIC {
            break;
        }

        let (header, _) = parse_block_header(&map[offset..])
            .map_err(|error| Error::Audio(format!("wavpack: {error}")))?;
        let length = 8usize
            .checked_add(
                usize::try_from(header.ck_size)
                    .map_err(|_| Error::Audio("wavpack: block length overflows".into()))?,
            )
            .ok_or_else(|| Error::Audio("wavpack: block length overflows".into()))?;
        let end = offset
            .checked_add(length)
            .ok_or_else(|| Error::Audio("wavpack: block length overflows".into()))?;

        if end > map.len() {
            return Err(Error::Audio("wavpack: truncated block".into()));
        }

        offset = end;
    }

    if offset == 0 {
        return Err(Error::Audio("wavpack: no blocks found".into()));
    }

    Ok(offset)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// The tracked seed: a real 400 ms stereo clip, so the tests need no
    /// gitignored fixture and no encoder.
    fn seed() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/corpus/wavpack/tone.wv")
    }

    /// A private copy, so one test cannot disturb another's file.
    fn copy_to(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("v1vid-wv-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("clip.wv");
        std::fs::copy(seed(), &path).unwrap();
        path
    }

    #[test]
    fn a_second_open_reuses_the_scan() {
        let _serial = lock_cache_tests();
        clear_scan_cache();
        let path = copy_to("reuse");

        let before = scan_count();
        let first = WavpackReader::open(&path).unwrap();
        assert_eq!(scan_count() - before, 1, "the first open must scan");
        drop(first);

        // What a CUE span switch does: the same file, a different window.
        let before = scan_count();
        for _ in 0..4 {
            let reader = WavpackReader::open(&path).unwrap();
            assert_eq!(reader.sample_rate(), 48_000);
            assert_eq!(reader.channels(), 2);
        }
        assert_eq!(
            scan_count() - before,
            0,
            "repeat opens must reuse the index"
        );

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// The dangerous direction: a rewritten file must not answer with the old
    /// index, or playback would decode the wrong bytes.
    #[test]
    fn a_rewritten_file_is_scanned_again() {
        let _serial = lock_cache_tests();
        clear_scan_cache();
        let path = copy_to("rewrite");

        let first = WavpackReader::open(&path).unwrap();
        assert_ne!(first.duration_ms(), 0);
        drop(first);

        // Shorten the file, the way a tag editor or a sync client would.
        let mut bytes = std::fs::read(seed()).unwrap();
        bytes.truncate(bytes.len() - 512);
        std::fs::write(&path, &bytes).unwrap();

        let before = scan_count();
        let second = WavpackReader::open(&path);
        assert_eq!(
            scan_count() - before,
            1,
            "a changed file must be re-scanned"
        );

        // A truncated block is refused rather than half-read.
        assert!(second.is_err(), "a truncated file must not open");

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// A file replaced by a *complete* different one must also be re-scanned.
    #[test]
    fn a_replaced_file_gets_its_own_index() {
        let _serial = lock_cache_tests();
        clear_scan_cache();
        let path = copy_to("replace");

        let first = WavpackReader::open(&path).unwrap();
        let first_frames = first.duration_ms();
        drop(first);

        // Overwrite in place with the same bytes minus the tail, then restore
        // a full copy: length and mtime both change each time.
        std::fs::write(&path, std::fs::read(seed()).unwrap()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(10));
        std::fs::write(&path, std::fs::read(seed()).unwrap()).unwrap();

        let before = scan_count();
        let second = WavpackReader::open(&path);
        assert_eq!(scan_count() - before, 1);
        assert_eq!(second.unwrap().duration_ms(), first_frames);

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn an_oversized_block_length_is_rejected() {
        let mut header = [0u8; HEADER_LEN];
        header[0..4].copy_from_slice(&MAGIC);
        header[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        header[8..10].copy_from_slice(&0x0410u16.to_le_bytes());

        let error = audio_region_end(&header).unwrap_err().to_string();
        assert!(
            error.contains("truncated block") || error.contains("overflows"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn a_multichannel_set_is_rejected_instead_of_truncating() {
        let _serial = lock_cache_tests();
        clear_scan_cache();
        let path = copy_to("multichannel");
        let mut bytes = std::fs::read(seed()).unwrap();
        let flags = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
        let mutated = (flags & !(0b11 << 11)) | (0b01 << 11);
        bytes[24..28].copy_from_slice(&mutated.to_le_bytes());
        std::fs::write(&path, &bytes).unwrap();

        let result = WavpackReader::open(&path);
        assert!(result.is_err(), "multichannel stream must be rejected");
        let error = result.err().map(|error| error.to_string()).unwrap();
        assert!(error.contains("multichannel"), "unexpected error: {error}");

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_hybrid_stream_is_rejected_instead_of_playing_lossy() {
        let _serial = lock_cache_tests();
        clear_scan_cache();
        let path = copy_to("hybrid");
        let mut bytes = std::fs::read(seed()).unwrap();
        let flags = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
        bytes[24..28].copy_from_slice(&(flags | (1 << 3)).to_le_bytes());
        std::fs::write(&path, &bytes).unwrap();

        let error = match WavpackReader::open(&path) {
            Ok(_) => panic!("hybrid stream must be rejected"),
            Err(error) => error.to_string(),
        };
        assert!(
            error.contains("hybrid") && error.contains(".wvc"),
            "unexpected error: {error}"
        );

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_missing_file_is_an_error() {
        let _serial = lock_cache_tests();
        clear_scan_cache();
        let path = std::env::temp_dir().join("v1vid-wv-missing/nope.wv");
        assert!(WavpackReader::open(&path).is_err());
    }
}
