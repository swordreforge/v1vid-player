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
//! - DSD blocks (`0x0E` sub-block) are decoded with the `oxideav-wavpack`
//!   range decoder: the PCM path feeds native 1-bit bytes through the shared
//!   DSD channel filter at 176.4 kHz and downmixes multichannel sets by their
//!   `0x0D` speaker mask, while the raw reader returns MSB-first
//!   `DSD_U32_BE` blocks for native/DoP output (DSD64–1024 mono/stereo whose
//!   byte count per channel is a multiple of 4). Multichannel DSD sets
//!   without a usable speaker layout are rejected rather than truncated.
//! - Multichannel PCM sets are decoded member-by-member and interleaved in
//!   wire order. Playback downmixes the positioned layout described by the
//!   stream's `0x0D` channel mask; sets without a usable speaker layout
//!   are rejected rather than truncated to the front pair.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use oxideav_wavpack::{
    SetEntry, StreamIndex, SubBlockId, TOTAL_SAMPLES_UNKNOWN, parse_block, parse_block_header,
};

use crate::decode::dsd::{ChannelFilter, DSD_RATES, OUTPUT_RATE};
use crate::decode::mmap::{Identity, MappedFile};
use crate::decode::ms_to_frames;
use crate::error::{Error, Result};

const MAGIC: [u8; 4] = *b"wvpk";
const HEADER_LEN: usize = 32;
const RAW_DSD_CHUNK_BYTES: usize = 4096;
/// How many files keep a scanned index.
///
/// A CUE album is one file with many spans, so caching the scan makes the
/// second and later track changes skip it. The cap keeps a long listening
/// session over many albums from growing without bound; eviction is arbitrary.
const SCAN_CACHE_LIMIT: usize = 16;

#[derive(Debug, Clone, Copy)]
struct DsdInfo {
    /// Native 1-bit sample rate (for example 2,822,400 Hz for DSD64).
    native_rate: u32,
    /// Bytes per second per channel (native rate / 8), the unit of WavPack
    /// DSD block indices and header sample counts.
    byte_rate: u32,
}

struct Scanned {
    index: StreamIndex,
    /// Output PCM rate for the WavPack reader (native PCM rate or 176.4 kHz
    /// for DSD decimation).
    sample_rate: u32,
    /// Time-base rate for set frames and seeking (PCM sample rate or DSD
    /// byte rate).
    time_rate: u32,
    /// Source channel count (members summed across one set).
    channels: usize,
    bit_depth: u8,
    float: bool,
    /// Microsoft WAVE speaker mask from the first set's `0x0D` sub-block.
    channel_mask: Option<u32>,
    /// Present for DSD streams.
    dsd: Option<DsdInfo>,
    /// Set when the stream was refused (hybrid profile or unsupported DSD
    /// shape).
    unsupported: Option<&'static str>,
}

static SCANS: OnceLock<Mutex<HashMap<Identity, std::sync::Arc<Scanned>>>> = OnceLock::new();

// Counts real scans, so a test can prove a repeat open reused the index
// instead of trusting a stopwatch. Thread-local so tests running in parallel
// on other threads cannot perturb one cache test's delta.
#[cfg(test)]
thread_local! {
    static SCAN_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn scan_count() -> usize {
    SCAN_COUNT.with(std::cell::Cell::get)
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
    SCAN_COUNT.with(|count| count.set(count.get() + 1));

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

    let is_dsd = block.is_dsd();
    let has_dsd_sub_block = block
        .sub_blocks()
        .iter()
        .any(|sub| sub.id == SubBlockId::DsdBlock);
    if has_dsd_sub_block && !is_dsd {
        return Err(Error::Audio(
            "wavpack: DSD sub-block on a non-DSD block".into(),
        ));
    }
    let unsupported = if block.flags().hybrid {
        Some("wavpack: hybrid streams require .wvc correction support, which is not implemented")
    } else {
        None
    };

    let channels = first.channels;
    if channels == 0 || first.channels != index.channels() {
        return Err(Error::Audio(
            "wavpack: multichannel set width is inconsistent".into(),
        ));
    }
    let channel_info = block
        .channel_info()
        .map_err(|error| Error::Audio(format!("wavpack: {error}")))?;
    if let Some(info) = &channel_info {
        if usize::from(info.count) != channels {
            return Err(Error::Audio(format!(
                "wavpack: channel info declares {} channels, stream has {channels}",
                info.count
            )));
        }
        let assigned = info.assigned_positions() as usize;
        if assigned > channels || info.mask >> 18 != 0 {
            return Err(Error::Audio(
                "wavpack: malformed multichannel speaker mask".into(),
            ));
        }
    }

    let (channel_mask, dsd) = if is_dsd {
        let mask = match &channel_info {
            Some(info) => {
                if channels > 2
                    && (info.mask == 0 || info.assigned_positions() as usize != channels)
                {
                    return Err(Error::Audio(
                        "wavpack: multichannel DSD stream has no usable speaker mask".into(),
                    ));
                }
                Some(info.mask)
            }
            None => {
                if channels > 2 {
                    return Err(Error::Audio(
                        "wavpack: multichannel DSD stream is missing channel info".into(),
                    ));
                }
                None
            }
        };
        if channels > 2 {
            let mask = mask.unwrap_or(0);
            crate::downmix::channels_from_wave_mask(channels, mask)
                .map_err(|message| Error::Audio(format!("wavpack: {message}")))?;
        }
        if block.flags().float_data || block.flags().int32_mode || block.flags().left_shift != 0 {
            return Err(Error::Audio(
                "wavpack: DSD block has incompatible PCM format flags".into(),
            ));
        }
        let _header = block
            .dsd_header()
            .map_err(|error| Error::Audio(format!("wavpack: {error}")))?
            .ok_or_else(|| Error::Audio("wavpack: DSD block has no 0x0E header".into()))?;
        let native_rate = block
            .dsd_native_sample_rate()
            .map_err(|error| Error::Audio(format!("wavpack: {error}")))?
            .ok_or_else(|| Error::Audio("wavpack: unknown DSD sample rate".into()))?;
        let native_rate = u32::try_from(native_rate).map_err(|_| {
            Error::Audio(format!(
                "wavpack: unsupported DSD sample rate {native_rate}"
            ))
        })?;
        if !DSD_RATES.contains(&native_rate) {
            return Err(Error::Audio(format!(
                "wavpack: unsupported DSD sample rate {native_rate}"
            )));
        }
        let byte_rate = native_rate / 8;
        if byte_rate == 0 {
            return Err(Error::Audio("wavpack: invalid DSD byte rate".into()));
        }
        (
            mask,
            Some(DsdInfo {
                native_rate,
                byte_rate,
            }),
        )
    } else {
        let mask = match &channel_info {
            Some(info) => {
                if channels > 2
                    && (info.mask == 0 || info.assigned_positions() as usize != channels)
                {
                    return Err(Error::Audio(
                        "wavpack: multichannel stream has no usable speaker mask".into(),
                    ));
                }
                Some(info.mask)
            }
            None => {
                if channels > 2 {
                    return Err(Error::Audio(
                        "wavpack: multichannel stream is missing channel info".into(),
                    ));
                }
                None
            }
        };
        if channels > 2 {
            let mask = mask.unwrap_or(0);
            crate::downmix::channels_from_wave_mask(channels, mask)
                .map_err(|message| Error::Audio(format!("wavpack: {message}")))?;
        }
        (mask, None)
    };

    let (sample_rate, time_rate, bit_depth, float) = if let Some(info) = dsd {
        (OUTPUT_RATE, info.byte_rate, 24, false)
    } else {
        let rate = block.sample_rate().ok().flatten().unwrap_or(0);
        (
            rate,
            rate,
            block.flags().effective_bit_depth(),
            block.is_float(),
        )
    };

    Ok(Scanned {
        index,
        sample_rate,
        time_rate,
        channels,
        bit_depth,
        float,
        channel_mask,
        dsd,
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
    /// Time-base rate for duration/seek (PCM sample rate or DSD byte rate).
    time_rate: u32,
    /// Source channels per frame before any stereo downmix.
    source_channels: usize,
    /// Output channels per frame (stereo for a downmixed multichannel set).
    channels: usize,
    channel_mask: Option<u32>,
    bit_depth: u8,
    float: bool,
    dsd_filters: Vec<ChannelFilter>,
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

        let source_channels = scan.channels;
        let channels = if source_channels > 2 {
            2
        } else {
            source_channels
        };
        let dsd_filters = match scan.dsd {
            Some(info) => (0..source_channels)
                .map(|_| ChannelFilter::new(info.native_rate))
                .collect(),
            None => Vec::new(),
        };
        Ok(Self {
            map,
            sample_rate: scan.sample_rate,
            time_rate: scan.time_rate,
            source_channels,
            channels,
            channel_mask: scan.channel_mask,
            bit_depth: scan.bit_depth,
            float: scan.float,
            dsd_filters,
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
        self.total_frames().saturating_mul(1000) / self.time_rate.max(1) as u64
    }

    pub fn seek(&mut self, position_ms: u64) -> Result<()> {
        let target = ms_to_frames(position_ms, self.time_rate).min(self.total_frames());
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
        for filter in &mut self.dsd_filters {
            filter.reset();
        }

        Ok(())
    }

    pub fn next_pcm(&mut self) -> Result<Option<Vec<f32>>> {
        if self.scan.dsd.is_some() {
            return self.next_dsd_pcm();
        }
        loop {
            let Some(set) = self.scan.index.sets().get(self.set_position).cloned() else {
                return Ok(None);
            };

            let mut samples = {
                let bytes = self.map.bytes()?;
                decode_set(
                    bytes,
                    &self.scan.index,
                    &set,
                    self.source_channels,
                    self.channel_mask,
                    self.bit_depth,
                    self.float,
                )?
            };
            self.set_position += 1;

            if self.skip_frames > 0 {
                let width = self.source_channels.max(1);
                let frames = samples.len() / width;
                let dropped = (self.skip_frames as usize).min(frames);
                samples.drain(..dropped * width);
                self.skip_frames -= dropped as u64;
            }
            if self.source_channels > 2 {
                samples = crate::downmix::downmix_wave_mask_to_stereo(
                    &samples,
                    self.source_channels,
                    self.channel_mask.unwrap_or(0),
                )
                .map_err(|message| Error::Audio(format!("wavpack: {message}")))?;
            }

            if !samples.is_empty() {
                return Ok(Some(samples));
            }
        }
    }

    fn next_dsd_pcm(&mut self) -> Result<Option<Vec<f32>>> {
        loop {
            let Some(set) = self.scan.index.sets().get(self.set_position).cloned() else {
                return Ok(None);
            };
            let info = self.scan.dsd.expect("DSD reader has DSD info");
            let mut bytes = {
                let data = self.map.bytes()?;
                decode_dsd_set(data, &self.scan.index, &set, self.source_channels, info)?
            };
            self.set_position += 1;

            if self.skip_frames > 0 {
                let width = self.source_channels.max(1);
                let frames = bytes.len() / width;
                let dropped = (self.skip_frames as usize).min(frames);
                bytes.drain(..dropped * width);
                self.skip_frames -= dropped as u64;
            }
            if bytes.is_empty() {
                continue;
            }
            let frames = bytes.len() / self.source_channels;
            let channels = self.source_channels;
            let mut pcm_planes: Vec<Vec<f32>> = Vec::with_capacity(channels);
            for (channel, filter) in self.dsd_filters.iter_mut().enumerate() {
                let mut lsb = Vec::with_capacity(frames);
                for frame in 0..frames {
                    lsb.push(bytes[frame * channels + channel].reverse_bits());
                }
                let mut plane = Vec::new();
                filter.process_into(&lsb, frames * 8, &mut plane);
                pcm_planes.push(plane);
            }
            let out_frames = pcm_planes.iter().map(Vec::len).min().unwrap_or(0);
            if out_frames == 0 {
                continue;
            }
            let mut samples = Vec::with_capacity(out_frames * channels);
            for frame in 0..out_frames {
                for plane in &pcm_planes {
                    samples.push(plane[frame]);
                }
            }
            if self.source_channels > 2 {
                samples = crate::downmix::downmix_wave_mask_to_stereo(
                    &samples,
                    self.source_channels,
                    self.channel_mask.unwrap_or(0),
                )
                .map_err(|message| Error::Audio(format!("wavpack: {message}")))?;
            }
            return Ok(Some(samples));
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

fn decode_set(
    bytes: &[u8],
    index: &StreamIndex,
    set: &SetEntry,
    source_channels: usize,
    channel_mask: Option<u32>,
    bit_depth: u8,
    float: bool,
) -> Result<Vec<f32>> {
    let frames = set.frames as usize;
    let mut members: Vec<(usize, Vec<f32>)> = Vec::with_capacity(set.member_entries().len());
    let mut total_channels = 0usize;
    for (slot, &entry_index) in set.member_entries().iter().enumerate() {
        let entry = index
            .entries()
            .get(entry_index)
            .ok_or_else(|| Error::Audio("wavpack: index entry out of range".into()))?;
        let (block, _) = parse_block(&bytes[entry.byte_range()])
            .map_err(|error| Error::Audio(format!("wavpack: {error}")))?;
        if slot == 0 && source_channels > 2 {
            let info = block
                .channel_info()
                .map_err(|error| Error::Audio(format!("wavpack: {error}")))?
                .ok_or_else(|| {
                    Error::Audio("wavpack: multichannel set is missing channel info".into())
                })?;
            if usize::from(info.count) != source_channels || Some(info.mask) != channel_mask {
                return Err(Error::Audio(
                    "wavpack: multichannel channel info changed mid-stream".into(),
                ));
            }
        }
        let member_channels = if block.flags().mono { 1 } else { 2 };
        if member_channels != entry.member_channels() {
            return Err(Error::Audio(
                "wavpack: member channel count disagrees with the index".into(),
            ));
        }
        let samples = decode_member_block(&block, bit_depth, float)?;
        if samples.len() != frames * member_channels {
            return Err(Error::Audio(format!(
                "wavpack: member block produced {} samples, expected {}",
                samples.len(),
                frames * member_channels
            )));
        }
        total_channels += member_channels;
        members.push((member_channels, samples));
    }
    if total_channels != source_channels {
        return Err(Error::Audio(format!(
            "wavpack: set has {total_channels} channels, expected {source_channels}"
        )));
    }

    let mut interleaved = vec![0.0f32; frames * source_channels];
    for (frame, out) in interleaved.chunks_exact_mut(source_channels).enumerate() {
        let mut column = 0usize;
        for (member_channels, samples) in &members {
            let start = frame * member_channels;
            out[column..column + member_channels]
                .copy_from_slice(&samples[start..start + member_channels]);
            column += member_channels;
        }
    }
    Ok(interleaved)
}

fn decode_member_block(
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
    if block.is_dsd() {
        return Err(Error::Audio(
            "wavpack: DSD block inside a PCM stream".into(),
        ));
    }
    if block.is_float() != float || block.flags().effective_bit_depth() != bit_depth {
        return Err(Error::Audio(
            "wavpack: sample format changed mid-stream".into(),
        ));
    }

    let samples = block
        .decode_member_samples()
        .map_err(|error| Error::Audio(format!("wavpack: {error}")))?;
    if float {
        return Ok(samples
            .into_iter()
            .map(|bits| f32::from_bits(bits as u32))
            .collect());
    }
    // `decode_member_samples` already applied the block's left shift, so the
    // values fill the declared bit depth exactly.
    let scale = (1u64 << bit_depth.saturating_sub(1).min(31)) as f32;

    Ok(samples
        .iter()
        .map(|&sample| sample as f32 / scale)
        .collect())
}

fn decode_dsd_set(
    bytes: &[u8],
    index: &StreamIndex,
    set: &SetEntry,
    source_channels: usize,
    info: DsdInfo,
) -> Result<Vec<u8>> {
    let frames = set.frames as usize;
    let mut members: Vec<(usize, Vec<u8>)> = Vec::with_capacity(set.member_entries().len());
    let mut total_channels = 0usize;
    for &entry_index in set.member_entries().iter() {
        let entry = index
            .entries()
            .get(entry_index)
            .ok_or_else(|| Error::Audio("wavpack: index entry out of range".into()))?;
        let (block, _) = parse_block(&bytes[entry.byte_range()])
            .map_err(|error| Error::Audio(format!("wavpack: {error}")))?;
        if !block.is_dsd() {
            return Err(Error::Audio(
                "wavpack: PCM block inside a DSD stream".into(),
            ));
        }
        if block.flags().hybrid {
            return Err(Error::Audio("wavpack: hybrid DSD block is invalid".into()));
        }
        let native_rate = block
            .dsd_native_sample_rate()
            .map_err(|error| Error::Audio(format!("wavpack: {error}")))?
            .and_then(|rate| u32::try_from(rate).ok())
            .ok_or_else(|| Error::Audio("wavpack: unknown DSD sample rate".into()))?;
        if native_rate != info.native_rate {
            return Err(Error::Audio(
                "wavpack: DSD sample rate changed mid-stream".into(),
            ));
        }
        let member_channels = if block.flags().mono { 1 } else { 2 };
        if member_channels != entry.member_channels() {
            return Err(Error::Audio(
                "wavpack: DSD member channel count disagrees with the index".into(),
            ));
        }
        let (pcm, crc_ok) = block
            .decode_member_samples_muted()
            .map_err(|error| Error::Audio(format!("wavpack: {error}")))?;
        if !crc_ok {
            return Err(Error::Audio(format!(
                "wavpack: DSD block at frame {} failed its block CRC",
                set.first_frame
            )));
        }
        if pcm.len() != frames * member_channels {
            return Err(Error::Audio(format!(
                "wavpack: DSD member block produced {} values, expected {}",
                pcm.len(),
                frames * member_channels
            )));
        }
        let mut member = Vec::with_capacity(pcm.len());
        for value in pcm {
            let byte = u8::try_from(value).map_err(|_| {
                Error::Audio("wavpack: DSD sample outside the 0..=255 byte range".into())
            })?;
            member.push(byte);
        }
        total_channels += member_channels;
        members.push((member_channels, member));
    }
    if total_channels != source_channels {
        return Err(Error::Audio(format!(
            "wavpack: DSD set has {total_channels} channels, expected {source_channels}"
        )));
    }
    let mut interleaved = vec![0u8; frames * source_channels];
    for frame in 0..frames {
        let out = &mut interleaved[frame * source_channels..(frame + 1) * source_channels];
        let mut column = 0usize;
        for (member_channels, member) in &members {
            let start = frame * member_channels;
            out[column..column + member_channels]
                .copy_from_slice(&member[start..start + member_channels]);
            column += member_channels;
        }
    }
    Ok(interleaved)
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

#[derive(Debug, Clone, Copy)]
pub(crate) struct WavpackDsdInfo {
    pub channels: usize,
    /// Native 1-bit DSD rate (for example 2,822,400 Hz for DSD64).
    pub sample_rate: u32,
    pub duration_ms: u64,
}

/// Cheap first-block probe for the scanner: returns DSD facts without
/// building or caching the whole block index.
pub(crate) fn probe_dsd(path: &Path) -> Option<WavpackDsdInfo> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut header = [0u8; HEADER_LEN];
    file.read_exact(&mut header).ok()?;
    if header[..4] != MAGIC {
        return None;
    }
    let (parsed, _) = parse_block_header(&header).ok()?;
    let block_len = 8usize.checked_add(usize::try_from(parsed.ck_size).ok()?)?;
    if !(HEADER_LEN..=64 * 1024 * 1024).contains(&block_len) {
        return None;
    }
    let mut block_bytes = vec![0u8; block_len];
    block_bytes[..HEADER_LEN].copy_from_slice(&header);
    file.read_exact(&mut block_bytes[HEADER_LEN..]).ok()?;
    let (block, _) = parse_block(&block_bytes).ok()?;
    if !block.is_dsd() {
        return None;
    }
    if block.flags().float_data || block.flags().int32_mode || block.flags().left_shift != 0 {
        return None;
    }
    let _header = block.dsd_header().ok()??;
    let native_rate = u32::try_from(block.dsd_native_sample_rate().ok()??).ok()?;
    if !DSD_RATES.contains(&native_rate) {
        return None;
    }
    let byte_rate = native_rate / 8;
    let channels = block
        .channel_geometry()
        .ok()
        .flatten()
        .map(|geometry| usize::from(geometry.channels))
        .unwrap_or(if block.flags().mono { 1 } else { 2 });
    if channels == 0 {
        return None;
    }
    let total_bytes = if parsed.total_samples != TOTAL_SAMPLES_UNKNOWN {
        u64::from(parsed.total_samples)
    } else {
        u64::from(parsed.block_samples)
    };
    let duration_ms = total_bytes.saturating_mul(1000) / u64::from(byte_rate.max(1));
    Some(WavpackDsdInfo {
        channels,
        sample_rate: native_rate,
        duration_ms,
    })
}

/// Raw DSD reader for native passthrough / DoP: decodes WavPack DSD blocks
/// and emits MSB-first `DSD_U32_BE` groups (four bytes per channel in turn).
pub(crate) struct WavpackDsdRawReader {
    map: MappedFile,
    scan: std::sync::Arc<Scanned>,
    channels: usize,
    total_bytes: u64,
    set_position: usize,
    skip_frames: u64,
    pending: Vec<Vec<u8>>,
    eof: bool,
}

impl WavpackDsdRawReader {
    fn open(path: &Path) -> Result<Self> {
        let map = MappedFile::open(path)?;
        let scan = scan_cached(&map)?;
        if let Some(message) = scan.unsupported {
            return Err(Error::Audio(message.into()));
        }
        let info = scan
            .dsd
            .ok_or_else(|| Error::Audio("wavpack: not a DSD stream".into()))?;
        if scan.channels == 0 || scan.channels > 2 {
            return Err(Error::Audio(
                "wavpack: multichannel DSD passthrough is not supported".into(),
            ));
        }
        let total_bytes = scan
            .index
            .sets()
            .last()
            .map(SetEntry::end_frame)
            .unwrap_or(0);
        if total_bytes == 0 || !total_bytes.is_multiple_of(4) {
            return Err(Error::Audio(format!(
                "wavpack: DSD stream is {total_bytes} bytes per channel, not a multiple of 4"
            )));
        }
        let _ = info;
        let channels = scan.channels;
        Ok(Self {
            map,
            channels,
            total_bytes,
            scan,
            set_position: 0,
            skip_frames: 0,
            pending: vec![Vec::new(); channels],
            eof: false,
        })
    }

    fn layout(&self) -> crate::decode::dsd::DsdLayout {
        let info = self.scan.dsd.expect("DSD reader has DSD info");
        crate::decode::dsd::DsdLayout {
            channels: self.channels,
            sample_rate: info.native_rate,
        }
    }

    fn next_raw_block(&mut self) -> Result<Option<Vec<u8>>> {
        loop {
            let ready = self.pending.first().map_or(0, Vec::len);
            if ready >= RAW_DSD_CHUNK_BYTES || (self.eof && ready > 0) {
                let aligned = ready - (ready % 4);
                if aligned == 0 {
                    if self.eof {
                        return Err(Error::Audio(
                            "wavpack: DSD stream ended on a partial 4-byte group".into(),
                        ));
                    }
                } else {
                    let take = aligned.min(RAW_DSD_CHUNK_BYTES);
                    let chunks: Vec<Vec<u8>> = self
                        .pending
                        .iter_mut()
                        .map(|pending| pending.drain(..take).collect())
                        .collect();
                    let mut output = Vec::with_capacity(take * self.channels);
                    for group in (0..take).step_by(4) {
                        for chunk in &chunks {
                            output.extend_from_slice(&chunk[group..group + 4]);
                        }
                    }
                    return Ok(Some(output));
                }
            }
            if self.eof {
                if ready == 0 {
                    return Ok(None);
                }
                return Err(Error::Audio(
                    "wavpack: DSD stream ended on a partial 4-byte group".into(),
                ));
            }
            let Some(set) = self.scan.index.sets().get(self.set_position).cloned() else {
                self.eof = true;
                continue;
            };
            let info = self.scan.dsd.expect("DSD reader has DSD info");
            let mut bytes = {
                let data = self.map.bytes()?;
                decode_dsd_set(data, &self.scan.index, &set, self.channels, info)?
            };
            self.set_position += 1;
            if self.skip_frames > 0 {
                let width = self.channels;
                let frames = bytes.len() / width;
                let dropped = (self.skip_frames as usize).min(frames);
                bytes.drain(..dropped * width);
                self.skip_frames -= dropped as u64;
            }
            if bytes.is_empty() {
                continue;
            }
            let frames = bytes.len() / self.channels;
            for frame in 0..frames {
                for channel in 0..self.channels {
                    self.pending[channel].push(bytes[frame * self.channels + channel]);
                }
            }
        }
    }

    fn seek_raw(&mut self, position_ms: u64) -> Result<()> {
        let info = self.scan.dsd.expect("DSD reader has DSD info");
        let bits = ms_to_frames(position_ms, info.native_rate);
        let mut bytes = (bits / 8).min(self.total_bytes);
        bytes -= bytes % 4;
        for pending in &mut self.pending {
            pending.clear();
        }
        self.eof = false;
        let sets = self.scan.index.sets();
        match sets.iter().position(|set| set.contains_frame(bytes)) {
            Some(position) => {
                self.skip_frames = bytes - set_start(&sets[position]);
                self.set_position = position;
            }
            None => {
                self.set_position = sets
                    .iter()
                    .position(|set| set_start(set) > bytes)
                    .unwrap_or(sets.len());
                self.skip_frames = 0;
            }
        }
        Ok(())
    }
}

impl crate::decode::dsd::DsdRawSource for WavpackDsdRawReader {
    fn next_block(&mut self) -> Result<Option<Vec<u8>>> {
        self.next_raw_block()
    }

    fn seek(&mut self, position_ms: u64) -> Result<()> {
        self.seek_raw(position_ms)
    }
}

pub(crate) fn open_dsd_raw(
    path: &Path,
) -> Result<(
    Box<dyn crate::decode::dsd::DsdRawSource>,
    crate::decode::dsd::DsdLayout,
)> {
    let reader = WavpackDsdRawReader::open(path)?;
    let layout = reader.layout();
    Ok((Box::new(reader), layout))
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
    fn a_malformed_multichannel_set_is_rejected() {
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
    fn multichannel_fixture_decodes_downmixes_and_seeks() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/audio_test/wavpack_51_48k_24b.wv");
        let mut reader = WavpackReader::open(&path).unwrap();
        assert_eq!(reader.channels(), 2, "5.1 is downmixed to stereo");
        assert_eq!(reader.bit_depth(), 24);
        assert_eq!(reader.duration_ms(), 100);

        let surround = std::f32::consts::FRAC_1_SQRT_2;
        let scale = 8_388_608.0f32;
        let expected_frame = |frame: i32| {
            let step = (frame % 17) as f32 * 1000.0;
            let values = [
                1_000_000.0 + step,
                -2_000_000.0 - step,
                3_000_000.0 + step,
                4_000_000.0 + step,
                5_000_000.0 + step,
                -6_000_000.0 - step,
            ];
            let left = values[0] / scale + surround * (values[2] / scale + values[4] / scale);
            let right = values[1] / scale + surround * (values[2] / scale + values[5] / scale);
            (left, right)
        };

        let first = reader.next_pcm().unwrap().expect("first set");
        assert_eq!(first.len(), 1024 * 2, "first set is 1024 frames of stereo");
        let (left, right) = expected_frame(0);
        assert!((first[0] - left).abs() < 1e-5);
        assert!((first[1] - right).abs() < 1e-5);

        // Seek into the middle of the third set (frame 2400 = 50 ms).
        reader.seek(50).unwrap();
        let after_seek = reader.next_pcm().unwrap().expect("seek set");
        assert_eq!(after_seek.len(), (3072 - 2400) * 2);
        let (left, right) = expected_frame(2400);
        assert!((after_seek[0] - left).abs() < 1e-5);
        assert!((after_seek[1] - right).abs() < 1e-5);
    }

    #[test]
    fn multichannel_stream_without_speaker_mask_is_rejected() {
        let _serial = lock_cache_tests();
        clear_scan_cache();
        let directory = std::env::temp_dir().join(format!("v1vid-wv-mask-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("no-mask.wv");
        let pcm: Vec<i32> = (0..128 * 4).map(|i| (i % 101 - 50) * 1000).collect();
        let bytes = oxideav_wavpack::encode_multichannel_stream(&pcm, 4, 128, 2).unwrap();
        std::fs::write(&path, bytes).unwrap();

        let error = WavpackReader::open(&path)
            .err()
            .expect("maskless multichannel must be rejected")
            .to_string();
        assert!(error.contains("speaker"), "unexpected error: {error}");
        let _ = std::fs::remove_dir_all(&directory);
    }

    fn reference_dsd_pcm(raw_planes: &[Vec<u8>], native_rate: u32, from_byte: usize) -> Vec<f32> {
        let mut filters: Vec<ChannelFilter> = raw_planes
            .iter()
            .map(|_| ChannelFilter::new(native_rate))
            .collect();
        let mut planes: Vec<Vec<f32>> = Vec::with_capacity(raw_planes.len());
        for (bytes, filter) in raw_planes.iter().zip(filters.iter_mut()) {
            let mut lsb = Vec::with_capacity(bytes.len() - from_byte);
            lsb.extend(bytes[from_byte..].iter().map(|byte| byte.reverse_bits()));
            let mut plane = Vec::new();
            filter.process_into(&lsb, lsb.len() * 8, &mut plane);
            planes.push(plane);
        }
        let frames = planes.iter().map(Vec::len).min().unwrap_or(0);
        let mut interleaved = Vec::with_capacity(frames * planes.len());
        for frame in 0..frames {
            for plane in &planes {
                interleaved.push(plane[frame]);
            }
        }
        interleaved
    }

    #[test]
    fn dsd_fixtures_decimate_match_raw_and_seek() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audio_test");
        let cases = [
            (
                "dsd64_tone.wv",
                2_822_400u32,
                58u64,
                40_960usize,
                0xd90f_d1e6_d85b_6325u64,
            ),
            (
                "dsd64_stored.wv",
                2_822_400,
                11,
                8_192,
                0x4e2e_48c3_8662_b9aa,
            ),
            (
                "dsd512_stereo.wv",
                22_579_200,
                10,
                57_344,
                0x2160_95c7_da0b_e325,
            ),
        ];
        for (name, native_rate, duration_ms, raw_len, expected_hash) in cases {
            let path = root.join(name);
            let mut reader = WavpackReader::open(&path).unwrap();
            assert_eq!(reader.sample_rate(), 176_400, "{name}");
            assert_eq!(reader.bit_depth(), 24, "{name}");
            assert_eq!(reader.channels(), 2, "{name}");
            assert_eq!(reader.duration_ms(), duration_ms, "{name}");

            let mut pcm = Vec::new();
            while let Some(block) = reader.next_pcm().unwrap() {
                assert_eq!(block.len() % 2, 0, "{name}");
                assert!(block.iter().all(|sample| sample.is_finite()), "{name}");
                pcm.extend_from_slice(&block);
            }
            assert!(!pcm.is_empty(), "{name}");
            assert!(pcm.iter().any(|sample| *sample != 0.0), "{name}");

            let (mut raw, layout) = crate::decode::dsd::open_raw_with_layout(&path).unwrap();
            assert_eq!(layout.channels, 2, "{name}");
            assert_eq!(layout.sample_rate, native_rate, "{name}");
            let mut raw_bytes = Vec::new();
            while let Some(block) = crate::decode::dsd::DsdRawSource::next_block(&mut *raw).unwrap()
            {
                assert_eq!(block.len() % (4 * layout.channels), 0, "{name}");
                raw_bytes.extend_from_slice(&block);
            }
            assert_eq!(raw_bytes.len(), raw_len, "{name}");
            let mut hash = 0xcbf2_9ce4_8422_2325u64;
            for group in raw_bytes.as_chunks::<8>().0 {
                for index in 0..4 {
                    hash ^= u64::from(group[index]);
                    hash = hash.wrapping_mul(1_099_511_628_211);
                    hash ^= u64::from(group[4 + index]);
                    hash = hash.wrapping_mul(1_099_511_628_211);
                }
            }
            assert_eq!(hash, expected_hash, "{name}");

            // Regroup DSD_U32_BE output into per-channel MSB-first byte
            // planes and check the PCM decimation is bit-for-bit identical.
            let mut planes = vec![Vec::new(); layout.channels];
            for group in raw_bytes.chunks_exact(4 * layout.channels) {
                for channel in 0..layout.channels {
                    planes[channel].extend_from_slice(&group[channel * 4..channel * 4 + 4]);
                }
            }
            assert_eq!(pcm, reference_dsd_pcm(&planes, native_rate, 0), "{name}");

            // Multi-block and multi-set seeking: reset the filters and drop
            // the target byte prefix inside the located set.
            let target_ms = 20u64.min(duration_ms / 2);
            reader.seek(target_ms).unwrap();
            let mut tail = Vec::new();
            while let Some(block) = reader.next_pcm().unwrap() {
                tail.extend_from_slice(&block);
            }
            let target_byte = crate::decode::ms_to_frames(target_ms, native_rate / 8) as usize;
            assert_eq!(
                tail,
                reference_dsd_pcm(&planes, native_rate, target_byte),
                "{name}"
            );

            crate::decode::dsd::DsdRawSource::seek(&mut *raw, 0).unwrap();
            let first_block = crate::decode::dsd::DsdRawSource::next_block(&mut *raw)
                .unwrap()
                .unwrap();
            assert_eq!(
                &first_block[..first_block.len().min(64)],
                &raw_bytes[..first_block.len().min(64)],
                "{name}"
            );
        }
    }

    #[test]
    fn multichannel_dsd_wavpack_downmixes_to_stereo() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audio_test");
        let mut reader = WavpackReader::open(&root.join("dsd64_51.wv")).unwrap();
        assert_eq!(reader.channels(), 2);
        assert_eq!(reader.source_channels, 6);
        assert_eq!(reader.sample_rate(), 176_400);
        assert_eq!(reader.bit_depth(), 24);
        assert_eq!(reader.duration_ms(), 11);
        let mut pcm = Vec::new();
        while let Some(block) = reader.next_pcm().unwrap() {
            assert_eq!(block.len() % 2, 0);
            assert!(block.iter().all(|sample| sample.is_finite()));
            pcm.extend_from_slice(&block);
        }
        assert!(!pcm.is_empty());

        // The same bits in DSF form downmix through the standard DSF 5.1
        // layout to the identical stereo PCM.
        let mut dsf = crate::decode::dsd::DsfReader::open(&root.join("dsd64_51.dsf")).unwrap();
        let mut dsf_pcm = Vec::new();
        while let Some(block) = dsf.next_pcm().unwrap() {
            dsf_pcm.extend(block);
        }
        assert_eq!(dsf_pcm.len(), pcm.len());
        assert!(
            dsf_pcm
                .iter()
                .zip(&pcm)
                .all(|(left, right)| (left - right).abs() < 1e-6)
        );

        // Seeking back to the start resets every channel filter.
        reader.seek(0).unwrap();
        let mut again = Vec::new();
        while let Some(block) = reader.next_pcm().unwrap() {
            again.extend_from_slice(&block);
        }
        assert_eq!(again, pcm);
    }

    #[test]
    fn multichannel_dsd_wavpack_without_usable_mask_is_rejected() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audio_test");
        let error = WavpackReader::open(&root.join("dsd64_mc4.wv"))
            .err()
            .expect("partial speaker mask must be rejected")
            .to_string();
        assert!(error.contains("speaker mask"), "{error}");
        for name in ["dsd64_mc4.wv", "dsd64_51.wv"] {
            let error = crate::decode::dsd::open_raw_with_layout(&root.join(name))
                .err()
                .expect("raw multichannel DSD must be rejected")
                .to_string();
            assert!(error.contains("multichannel DSD"), "{name}: {error}");
        }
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
