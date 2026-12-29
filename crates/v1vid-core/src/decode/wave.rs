//! Parametric PCM/float readers for RIFF/RF64/BW64 WAVE and Sony Wave64.
//!
//! Symphonia's WAVE demuxer only accepts `RIFF`, so RF64, BW64 and Wave64
//! files use this small bounded reader instead. Only uncompressed integer
//! (16/24/32-bit) and IEEE float (32/64-bit) formats are accepted; random
//! access is frame-based and multichannel WAVE_FORMAT_EXTENSIBLE layouts are
//! downmixed through the shared speaker-position downmixer.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::downmix::downmix_wave_mask_to_stereo;
use crate::error::{Error, Result};

use super::ms_to_frames;

const PCM_TAG: u16 = 0x0001;
const FLOAT_TAG: u16 = 0x0003;
const EXTENSIBLE_TAG: u16 = 0xFFFE;
const MAX_CHUNKS: usize = 4096;
const MAX_FMT_BYTES: u64 = 4096;
const MAX_DS64_BYTES: u64 = 1024 * 1024;
const MAX_CHANNELS: usize = 32;
const READ_FRAMES: usize = 16_384;

const PCM_SUBFORMAT_GUID: [u8; 16] = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
];
const FLOAT_SUBFORMAT_GUID: [u8; 16] = [
    0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
];

const W64_RIFF_GUID: [u8; 16] = [
    0x72, 0x69, 0x66, 0x66, 0x2e, 0x91, 0xcf, 0x11, 0xa5, 0xd6, 0x28, 0xdb, 0x04, 0xc1, 0x00, 0x00,
];
const W64_WAVE_GUID: [u8; 16] = [
    0x77, 0x61, 0x76, 0x65, 0xf3, 0xac, 0xd3, 0x11, 0x8c, 0xd1, 0x00, 0xc0, 0x4f, 0x8e, 0xdb, 0x8a,
];
const W64_FMT_GUID: [u8; 16] = [
    0x66, 0x6d, 0x74, 0x20, 0xf3, 0xac, 0xd3, 0x11, 0x8c, 0xd1, 0x00, 0xc0, 0x4f, 0x8e, 0xdb, 0x8a,
];
const W64_DATA_GUID: [u8; 16] = [
    0x64, 0x61, 0x74, 0x61, 0xf3, 0xac, 0xd3, 0x11, 0x8c, 0xd1, 0x00, 0xc0, 0x4f, 0x8e, 0xdb, 0x8a,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SampleEncoding {
    Int16,
    Int24,
    Int32,
    Float32,
    Float64,
}

impl SampleEncoding {
    fn bytes(self) -> usize {
        match self {
            Self::Int16 => 2,
            Self::Int24 => 3,
            Self::Int32 | Self::Float32 => 4,
            Self::Float64 => 8,
        }
    }

    fn bit_depth(self) -> u32 {
        match self {
            Self::Int16 => 16,
            Self::Int24 => 24,
            Self::Int32 | Self::Float32 => 32,
            Self::Float64 => 64,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct WaveFormat {
    encoding: SampleEncoding,
    sample_rate: u32,
    channels: usize,
    channel_mask: Option<u32>,
    block_align: u64,
}

#[derive(Debug, Clone, Copy)]
struct WaveLayout {
    format: WaveFormat,
    data_offset: u64,
    data_size: u64,
    total_frames: u64,
}

pub struct WaveReader {
    file: File,
    format: WaveFormat,
    data_offset: u64,
    data_size: u64,
    total_frames: u64,
    next_frame: u64,
    output_channels: usize,
}

fn audio(message: impl Into<String>) -> Error {
    Error::Audio(format!("wave: {}", message.into()))
}

impl WaveReader {
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path)?;
        let file_len = file.metadata()?.len();
        let mut prefix = [0u8; 16];
        if file_len < 16 {
            return Err(audio("file is shorter than the container header"));
        }
        file.read_exact(&mut prefix)?;
        let layout = if prefix[..16] == W64_RIFF_GUID {
            parse_w64(&mut file, file_len)?
        } else if matches!(&prefix[..4], b"RIFF" | b"RF64" | b"BW64") {
            parse_riff(&mut file, file_len, &prefix)?
        } else {
            return Err(audio("unsupported container magic"));
        };
        validate_format(&layout.format)?;
        Ok(Self {
            file,
            format: layout.format,
            data_offset: layout.data_offset,
            data_size: layout.data_size,
            total_frames: layout.total_frames,
            next_frame: 0,
            output_channels: if layout.format.channels > 2 {
                2
            } else {
                layout.format.channels
            },
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.format.sample_rate
    }

    pub fn bit_depth(&self) -> u8 {
        self.format.encoding.bit_depth() as u8
    }

    pub fn source_channels(&self) -> usize {
        self.format.channels
    }

    /// Output channel count after any multichannel stereo downmix.
    pub fn channels(&self) -> usize {
        self.output_channels
    }

    pub fn total_frames(&self) -> u64 {
        self.total_frames
    }

    pub fn duration_ms(&self) -> u64 {
        self.total_frames
            .saturating_mul(1000)
            .checked_div(u64::from(self.sample_rate()))
            .unwrap_or(0)
    }

    pub fn seek(&mut self, position_ms: u64) -> Result<()> {
        let target = ms_to_frames(position_ms, self.sample_rate()).min(self.total_frames);
        self.next_frame = target;
        Ok(())
    }

    pub fn next_pcm(&mut self) -> Result<Option<Vec<f32>>> {
        if self.next_frame >= self.total_frames {
            return Ok(None);
        }
        let frames = usize::try_from((self.total_frames - self.next_frame).min(READ_FRAMES as u64))
            .map_err(|_| audio("frame count overflow"))?;
        let channels = self.format.channels;
        let block_align = self.format.block_align;
        let byte_len = u64::try_from(frames)
            .ok()
            .and_then(|frames| frames.checked_mul(block_align))
            .ok_or_else(|| audio("chunk byte length overflow"))?;
        if byte_len
            > self.data_size.saturating_sub(
                self.next_frame
                    .checked_mul(block_align)
                    .ok_or_else(|| audio("data offset overflow"))?,
            )
        {
            return Err(audio("data chunk is shorter than its declared frame count"));
        }
        let offset = self
            .data_offset
            .checked_add(
                self.next_frame
                    .checked_mul(block_align)
                    .ok_or_else(|| audio("data offset overflow"))?,
            )
            .ok_or_else(|| audio("data offset overflow"))?;
        self.file.seek(SeekFrom::Start(offset))?;
        let mut bytes = vec![0u8; byte_len as usize];
        self.file
            .read_exact(&mut bytes)
            .map_err(|error| audio(format!("truncated PCM data: {error}")))?;
        self.next_frame += frames as u64;

        let mut samples = decode_samples(&bytes, self.format.encoding, channels)?;
        if channels > 2 {
            let mask = self
                .format
                .channel_mask
                .ok_or_else(|| audio("multichannel WAVE has no speaker mask"))?;
            samples = downmix_wave_mask_to_stereo(&samples, channels, mask)
                .map_err(|message| audio(format!("multichannel downmix: {message}")))?;
        }
        Ok(Some(samples))
    }
}

/// Returns whether a WAVE path should use [`WaveReader`] instead of
/// Symphonia's RIFF-only WAVE reader.
pub(crate) fn is_special_wave(path: &Path, extension: Option<&str>) -> bool {
    if extension.is_some_and(|extension| {
        extension.eq_ignore_ascii_case("rf64")
            || extension.eq_ignore_ascii_case("bw64")
            || extension.eq_ignore_ascii_case("w64")
            || extension.eq_ignore_ascii_case("wave64")
    }) {
        return true;
    }
    if !extension.is_some_and(|extension| {
        extension.eq_ignore_ascii_case("wav") || extension.eq_ignore_ascii_case("wave")
    }) {
        return false;
    }
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(_) => return false,
    };
    let mut prefix = [0u8; 16];
    let read = file.read(&mut prefix).unwrap_or(0);
    (read >= 4 && matches!(&prefix[..4], b"RF64" | b"BW64"))
        || (read >= 16 && prefix[..16] == W64_RIFF_GUID)
}

fn read_at(file: &mut File, offset: u64, buffer: &mut [u8]) -> Result<()> {
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(buffer)
        .map_err(|error| audio(format!("truncated container: {error}")))
}

fn parse_riff(file: &mut File, file_len: u64, prefix: &[u8; 16]) -> Result<WaveLayout> {
    let is_rf64 = matches!(&prefix[..4], b"RF64" | b"BW64");
    if &prefix[8..12] != b"WAVE" {
        return Err(audio("RIFF/RF64 form is not WAVE"));
    }
    let header_size = u64::from(u32::from_le_bytes(prefix[4..8].try_into().unwrap()));
    let (riff_end, ds64, mut position) = if is_rf64 {
        if header_size != u64::from(u32::MAX) {
            return Err(audio(
                "RF64/BW64 header size must be 0xFFFFFFFF (ds64 carries the real size)",
            ));
        }
        if file_len < 12 + 8 + 28 {
            return Err(audio("truncated RF64 ds64 chunk"));
        }
        let mut ds_header = [0u8; 8];
        read_at(file, 12, &mut ds_header)?;
        if &ds_header[..4] != b"ds64" {
            return Err(audio("RF64/BW64 must start with a ds64 chunk"));
        }
        let ds_size = u64::from(u32::from_le_bytes(ds_header[4..8].try_into().unwrap()));
        if !(28..=MAX_DS64_BYTES).contains(&ds_size) {
            return Err(audio(format!("invalid RF64 ds64 size {ds_size}")));
        }
        let mut ds = [0u8; 28];
        read_at(file, 20, &mut ds)?;
        let riff_size = u64::from_le_bytes(ds[0..8].try_into().unwrap());
        let data_size = u64::from_le_bytes(ds[8..16].try_into().unwrap());
        let sample_count = u64::from_le_bytes(ds[16..24].try_into().unwrap());
        let table_length = u64::from(u32::from_le_bytes(ds[24..28].try_into().unwrap()));
        let table_bytes = table_length
            .checked_mul(12)
            .ok_or_else(|| audio("RF64 ds64 table size overflow"))?;
        if 28u64
            .checked_add(table_bytes)
            .is_none_or(|min| min > ds_size)
        {
            return Err(audio("RF64 ds64 table does not fit its chunk"));
        }
        let riff_end = 8u64
            .checked_add(riff_size)
            .ok_or_else(|| audio("RF64 RIFF size overflow"))?;
        if riff_end > file_len {
            return Err(audio("RF64 ds64 RIFF size exceeds file length"));
        }
        let data_end = 12u64 + 8 + ds_size;
        if riff_end < data_end {
            return Err(audio("RF64 ds64 chunk runs past the declared RIFF size"));
        }
        let padded = data_end + (ds_size & 1);
        let position = if padded <= riff_end { padded } else { data_end };
        (riff_end, Some((data_size, sample_count)), position)
    } else {
        let riff_end = 8u64
            .checked_add(header_size)
            .ok_or_else(|| audio("RIFF size overflow"))?;
        if riff_end < 12 || riff_end > file_len {
            return Err(audio("RIFF size exceeds file length"));
        }
        (riff_end, None, 12u64)
    };

    let mut format = None;
    let mut data = None;
    let mut chunks = 0usize;
    while position < riff_end {
        chunks += 1;
        if chunks > MAX_CHUNKS {
            return Err(audio("too many WAVE chunks"));
        }
        if position.checked_add(8).is_none_or(|end| end > riff_end) {
            return Err(audio("truncated WAVE chunk header"));
        }
        let mut chunk_header = [0u8; 8];
        read_at(file, position, &mut chunk_header)?;
        let id = [
            chunk_header[0],
            chunk_header[1],
            chunk_header[2],
            chunk_header[3],
        ];
        let size = u64::from(u32::from_le_bytes(chunk_header[4..8].try_into().unwrap()));
        let data_start = position + 8;
        let placeholder = is_rf64 && &id == b"data" && size == u64::from(u32::MAX);
        let chunk_size = if placeholder {
            ds64.map(|(data_size, _)| data_size)
                .ok_or_else(|| audio("data placeholder without ds64"))?
        } else {
            size
        };
        let data_end = data_start
            .checked_add(chunk_size)
            .ok_or_else(|| audio("WAVE chunk size overflow"))?;
        if data_end > riff_end {
            return Err(audio("WAVE chunk runs past RIFF end"));
        }
        match &id {
            b"fmt " => {
                if format.is_some() {
                    return Err(audio("duplicate WAVE fmt chunk"));
                }
                if !(16..=MAX_FMT_BYTES).contains(&chunk_size) {
                    return Err(audio(format!("invalid WAVE fmt chunk length {chunk_size}")));
                }
                let mut bytes = vec![0u8; chunk_size as usize];
                read_at(file, data_start, &mut bytes)?;
                format = Some(parse_fmt(&bytes)?);
            }
            b"data" => {
                if data.is_some() {
                    return Err(audio("multiple WAVE data chunks are not supported"));
                }
                if !placeholder
                    && let Some((ds64_data_size, _)) = ds64
                    && ds64_data_size != size
                {
                    return Err(audio("RF64 data chunk size disagrees with ds64 data size"));
                }
                data = Some((data_start, chunk_size));
            }
            b"ds64" if is_rf64 => {
                return Err(audio("duplicate or misplaced WAVE ds64 chunk"));
            }
            _ => {}
        }
        let padded = data_end + (chunk_size & 1);
        position = if padded <= riff_end { padded } else { data_end };
    }

    let format = format.ok_or_else(|| audio("WAVE has no fmt chunk"))?;
    let (data_offset, data_size) = data.ok_or_else(|| audio("WAVE has no data chunk"))?;
    if data_size == 0 || data_size % format.block_align != 0 {
        return Err(audio(format!(
            "WAVE data size {data_size} is empty or not aligned to block align {}",
            format.block_align
        )));
    }
    let total_frames = data_size / format.block_align;
    if let Some((_, sample_count)) = ds64
        && sample_count != 0
        && sample_count != total_frames
    {
        return Err(audio("RF64 ds64 sample count does not match data frames"));
    }
    Ok(WaveLayout {
        format,
        data_offset,
        data_size,
        total_frames,
    })
}

fn parse_w64(file: &mut File, file_len: u64) -> Result<WaveLayout> {
    let mut header = [0u8; 40];
    read_at(file, 0, &mut header)?;
    if header[..16] != W64_RIFF_GUID || header[24..40] != W64_WAVE_GUID {
        return Err(audio("invalid Wave64 RIFF/WAVE GUID header"));
    }
    let declared_size = u64::from_le_bytes(header[16..24].try_into().unwrap());
    let riff_end = if declared_size == 0 {
        file_len
    } else {
        declared_size
    };
    if riff_end < 40 || riff_end > file_len {
        return Err(audio("Wave64 file size is outside the file"));
    }
    let mut format = None;
    let mut data = None;
    let mut position = 40u64;
    let mut chunks = 0usize;
    while position + 24 <= riff_end {
        chunks += 1;
        if chunks > MAX_CHUNKS {
            return Err(audio("too many Wave64 chunks"));
        }
        let mut chunk_header = [0u8; 24];
        read_at(file, position, &mut chunk_header)?;
        let mut guid = [0u8; 16];
        guid.copy_from_slice(&chunk_header[..16]);
        let chunk_size = u64::from_le_bytes(chunk_header[16..24].try_into().unwrap());
        if chunk_size < 24 {
            return Err(audio(format!("invalid Wave64 chunk size {chunk_size}")));
        }
        let payload_len = chunk_size - 24;
        let data_start = position + 24;
        let data_end = data_start
            .checked_add(payload_len)
            .ok_or_else(|| audio("Wave64 chunk size overflow"))?;
        if data_end > riff_end {
            return Err(audio("Wave64 chunk runs past container end"));
        }
        if guid == W64_FMT_GUID {
            if format.is_some() {
                return Err(audio("duplicate Wave64 fmt chunk"));
            }
            if !(16..=MAX_FMT_BYTES).contains(&payload_len) {
                return Err(audio(format!(
                    "invalid Wave64 fmt chunk length {payload_len}"
                )));
            }
            let mut bytes = vec![0u8; payload_len as usize];
            read_at(file, data_start, &mut bytes)?;
            format = Some(parse_fmt(&bytes)?);
        } else if guid == W64_DATA_GUID {
            if data.is_some() {
                return Err(audio("multiple Wave64 data chunks are not supported"));
            }
            data = Some((data_start, payload_len));
        }
        let next = position
            .checked_add(chunk_size)
            .ok_or_else(|| audio("Wave64 chunk offset overflow"))?;
        let aligned = next
            .checked_add(7)
            .map(|value| value & !7)
            .ok_or_else(|| audio("Wave64 padding overflow"))?;
        position = if aligned <= riff_end { aligned } else { next };
    }
    let format = format.ok_or_else(|| audio("Wave64 has no fmt chunk"))?;
    let (data_offset, data_size) = data.ok_or_else(|| audio("Wave64 has no data chunk"))?;
    if data_size == 0 || data_size % format.block_align != 0 {
        return Err(audio(format!(
            "Wave64 data size {data_size} is empty or not aligned to block align {}",
            format.block_align
        )));
    }
    let total_frames = data_size / format.block_align;
    Ok(WaveLayout {
        format,
        data_offset,
        data_size,
        total_frames,
    })
}

fn parse_fmt(bytes: &[u8]) -> Result<WaveFormat> {
    if bytes.len() < 16 {
        return Err(audio("WAVE fmt chunk is shorter than 16 bytes"));
    }
    let tag = u16::from_le_bytes([bytes[0], bytes[1]]);
    let channels = usize::from(u16::from_le_bytes([bytes[2], bytes[3]]));
    let sample_rate = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    let byte_rate = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
    let block_align = u16::from_le_bytes([bytes[12], bytes[13]]);
    let bits = u16::from_le_bytes([bytes[14], bytes[15]]);
    let (encoding, channel_mask) = match tag {
        PCM_TAG => {
            let encoding = match bits {
                16 => SampleEncoding::Int16,
                24 => SampleEncoding::Int24,
                32 => SampleEncoding::Int32,
                _ => {
                    return Err(audio(format!(
                        "unsupported WAVE integer bits per sample {bits}"
                    )));
                }
            };
            (encoding, None)
        }
        FLOAT_TAG => {
            let encoding = match bits {
                32 => SampleEncoding::Float32,
                64 => SampleEncoding::Float64,
                _ => {
                    return Err(audio(format!(
                        "unsupported WAVE float bits per sample {bits}"
                    )));
                }
            };
            (encoding, None)
        }
        EXTENSIBLE_TAG => {
            if bytes.len() < 40 {
                return Err(audio("truncated WAVE_FORMAT_EXTENSIBLE fmt chunk"));
            }
            let cb_size = u16::from_le_bytes([bytes[16], bytes[17]]);
            if cb_size < 22 || 18 + usize::from(cb_size) > bytes.len() {
                return Err(audio("invalid WAVE_FORMAT_EXTENSIBLE cbSize"));
            }
            let valid_bits = u16::from_le_bytes([bytes[18], bytes[19]]);
            if valid_bits != bits {
                return Err(audio(format!(
                    "WAVE_FORMAT_EXTENSIBLE valid bits {valid_bits} disagree with container {bits}"
                )));
            }
            let channel_mask = u32::from_le_bytes(bytes[20..24].try_into().unwrap());
            let subformat = u16::from_le_bytes([bytes[24], bytes[25]]);
            let encoding = match subformat {
                1 if bytes[24..40] == PCM_SUBFORMAT_GUID => match bits {
                    16 => SampleEncoding::Int16,
                    24 => SampleEncoding::Int24,
                    32 => SampleEncoding::Int32,
                    _ => {
                        return Err(audio(format!(
                            "unsupported WAVE_FORMAT_EXTENSIBLE integer bits {bits}"
                        )));
                    }
                },
                3 if bytes[24..40] == FLOAT_SUBFORMAT_GUID => match bits {
                    32 => SampleEncoding::Float32,
                    64 => SampleEncoding::Float64,
                    _ => {
                        return Err(audio(format!(
                            "unsupported WAVE_FORMAT_EXTENSIBLE float bits {bits}"
                        )));
                    }
                },
                _ => {
                    return Err(audio(format!(
                        "unsupported WAVE_FORMAT_EXTENSIBLE subformat {subformat}"
                    )));
                }
            };
            (encoding, Some(channel_mask))
        }
        _ => return Err(audio(format!("unsupported WAVE format tag {tag}"))),
    };
    if channels == 0 || channels > MAX_CHANNELS {
        return Err(audio(format!("unsupported WAVE channel count {channels}")));
    }
    if sample_rate == 0 {
        return Err(audio("WAVE sample rate is zero"));
    }
    let expected_block_align = channels
        .checked_mul(encoding.bytes())
        .ok_or_else(|| audio("WAVE block align overflow"))?;
    if usize::from(block_align) != expected_block_align {
        return Err(audio(format!(
            "WAVE block align {block_align} disagrees with channel/bit depth layout"
        )));
    }
    let expected_byte_rate = u64::from(sample_rate)
        .checked_mul(u64::from(block_align))
        .ok_or_else(|| audio("WAVE byte rate overflow"))?;
    if u64::from(byte_rate) != expected_byte_rate {
        return Err(audio("WAVE byte rate disagrees with format"));
    }
    Ok(WaveFormat {
        encoding,
        sample_rate,
        channels,
        channel_mask,
        block_align: u64::from(block_align),
    })
}

fn validate_format(format: &WaveFormat) -> Result<()> {
    if format.channels > 2 {
        let mask = format.channel_mask.ok_or_else(|| {
            audio("multichannel WAVE requires WAVE_FORMAT_EXTENSIBLE channel mask")
        })?;
        crate::downmix::channels_from_wave_mask(format.channels, mask)
            .map_err(|message| audio(format!("multichannel layout: {message}")))?;
    }
    Ok(())
}

fn decode_samples(bytes: &[u8], encoding: SampleEncoding, channels: usize) -> Result<Vec<f32>> {
    let sample_bytes = encoding.bytes();
    let frame_bytes = sample_bytes * channels;
    if !bytes.len().is_multiple_of(frame_bytes) {
        return Err(audio("PCM data is not aligned to whole frames"));
    }
    let mut samples = Vec::with_capacity(bytes.len() / sample_bytes);
    match encoding {
        SampleEncoding::Int16 => {
            for chunk in bytes.as_chunks::<2>().0 {
                let value = i16::from_le_bytes([chunk[0], chunk[1]]);
                samples.push(f32::from(value) / 32_768.0);
            }
        }
        SampleEncoding::Int24 => {
            for chunk in bytes.as_chunks::<3>().0 {
                let raw =
                    u32::from(chunk[0]) | (u32::from(chunk[1]) << 8) | (u32::from(chunk[2]) << 16);
                let value = if raw & 0x80_0000 != 0 {
                    (raw | 0xff00_0000) as i32
                } else {
                    raw as i32
                };
                samples.push(value as f32 / 8_388_608.0);
            }
        }
        SampleEncoding::Int32 => {
            for chunk in bytes.as_chunks::<4>().0 {
                let value = i32::from_le_bytes(*chunk);
                samples.push(value as f32 / 2_147_483_648.0);
            }
        }
        SampleEncoding::Float32 => {
            for chunk in bytes.as_chunks::<4>().0 {
                samples.push(f32::from_le_bytes(*chunk));
            }
        }
        SampleEncoding::Float64 => {
            for chunk in bytes.as_chunks::<8>().0 {
                samples.push(f64::from_le_bytes(*chunk) as f32);
            }
        }
    }
    Ok(samples)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const WAV_51_SOURCE: &str = "tests/fixtures/audio_test/wav_51_48k_24b.wav";

    fn wav_source() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join(WAV_51_SOURCE)
    }

    #[test]
    fn w64_fixture_conversion_and_roundtrip() {
        // Build a synthetic Wave64 wrapping the tracked 5.1 PCM WAV data.
        let wav = std::fs::read(wav_source()).unwrap();
        let data_pos = wav.windows(4).position(|window| window == b"data").unwrap() + 8;
        let data = &wav[data_pos..];
        let fmt = wav[20..20 + 40].to_vec();
        // WAV fixture is WAVE_FORMAT_EXTENSIBLE; keep its 40-byte fmt payload.
        assert_eq!(fmt.len(), 40);
        let mut out = Vec::new();
        out.extend_from_slice(&W64_RIFF_GUID);
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(&W64_WAVE_GUID);
        let fmt_chunk_size = 24u64 + fmt.len() as u64;
        out.extend_from_slice(&W64_FMT_GUID);
        out.extend_from_slice(&fmt_chunk_size.to_le_bytes());
        out.extend_from_slice(&fmt);
        let data_chunk_size = 24u64 + data.len() as u64;
        out.extend_from_slice(&W64_DATA_GUID);
        out.extend_from_slice(&data_chunk_size.to_le_bytes());
        out.extend_from_slice(data);
        while out.len() % 8 != 0 {
            out.push(0);
        }
        let total = out.len() as u64;
        out[16..24].copy_from_slice(&total.to_le_bytes());
        let path = std::env::temp_dir().join(format!("v1vid-wave64-{}.w64", std::process::id()));
        std::fs::write(&path, out).unwrap();
        let mut reader = WaveReader::open(&path).unwrap();
        assert_eq!(reader.sample_rate(), 48_000);
        assert_eq!(reader.source_channels(), 6);
        assert_eq!(reader.channels(), 2);
        assert_eq!(reader.bit_depth(), 24);
        let block = reader.next_pcm().unwrap().unwrap();
        assert_eq!(block.len(), 2 * 4800);
        let _ = std::fs::remove_file(&path);
    }
}
