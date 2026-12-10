use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use super::dst::{DSD_SILENCE, DstDecoder, frame_bytes_per_channel};
use crate::error::{Error, Result};

const DATA_OFFSET: u64 = 92;
const OUTPUT_RATE: u32 = 176_400;
/// DSD rates the readers accept: 64, 128, 256, 512 and 1024 x 44.1 kHz.
///
/// The FIR path decimates all of them to 176.4 kHz PCM; native/DoP support is
/// decided later by the backend and the DAC.
const DSD_RATES: [u32; 5] = [2_822_400, 5_644_800, 11_289_600, 22_579_200, 45_158_400];
/// Largest per-channel block a DSF header may declare.
///
/// Real files use 4096 bytes (some 8192). The field is a `u32` straight from
/// the file, and the readers allocate one block per channel up front, so a
/// forged 0xFFFF_FFFC would ask for gigabytes per block.
const MAX_DSF_BLOCK_SIZE: usize = 1 << 20;

#[derive(Debug, Clone)]
pub struct DsfHeader {
    pub channels: usize,
    pub sample_rate: u32,
    pub sample_bits: u64,
    pub block_size: usize,
    pub metadata_offset: u64,
}

impl DsfHeader {
    pub fn read(path: &Path) -> Result<Self> {
        let mut file = File::open(path)?;
        let mut header = [0u8; 92];
        file.read_exact(&mut header)
            .map_err(|_| Error::Audio("DSF: short header".into()))?;

        if &header[0..4] != b"DSD " || &header[28..32] != b"fmt " || &header[80..84] != b"data" {
            return Err(Error::Audio("DSF: unsupported container".into()));
        }

        let metadata_offset = u64::from_le_bytes(header[20..28].try_into().unwrap());
        let channels = u32::from_le_bytes(header[52..56].try_into().unwrap()) as usize;
        let sample_rate = u32::from_le_bytes(header[56..60].try_into().unwrap());
        let bits_per_sample = u32::from_le_bytes(header[60..64].try_into().unwrap());
        let sample_bits = u64::from_le_bytes(header[64..72].try_into().unwrap());
        let block_size = u32::from_le_bytes(header[72..76].try_into().unwrap()) as usize;

        if !(1..=2).contains(&channels) {
            return Err(Error::Audio(format!(
                "DSF: unsupported channel count {channels}"
            )));
        }

        if bits_per_sample != 1 {
            return Err(Error::Audio(format!(
                "DSF: unsupported bits per sample {bits_per_sample}"
            )));
        }

        if block_size == 0 || sample_bits == 0 {
            return Err(Error::Audio("DSF: empty stream".into()));
        }

        if !block_size.is_multiple_of(4) {
            return Err(Error::Audio(
                "DSF: block size is not a multiple of 4".into(),
            ));
        }

        if block_size > MAX_DSF_BLOCK_SIZE {
            return Err(Error::Audio(format!(
                "DSF: block size {block_size} exceeds the supported maximum"
            )));
        }

        if !DSD_RATES.contains(&sample_rate) {
            return Err(Error::Audio(format!(
                "DSF: unsupported DSD rate {sample_rate}"
            )));
        }

        Ok(Self {
            channels,
            sample_rate,
            sample_bits,
            block_size,
            metadata_offset,
        })
    }

    pub fn duration_ms(&self) -> u64 {
        self.sample_bits.saturating_mul(1000) / self.sample_rate as u64
    }
}

pub struct DsfReader {
    file: BufReader<File>,
    channels: usize,
    sample_rate: u32,
    sample_bits: u64,
    block_size: usize,
    bits_read: u64,
    filters: Vec<ChannelFilter>,
}

pub struct DsfRawReader {
    file: BufReader<File>,
    channels: usize,
    sample_rate: u32,
    sample_bits: u64,
    block_size: usize,
    bits_read: u64,
}

impl DsfRawReader {
    pub fn open(path: &Path) -> Result<Self> {
        let header = DsfHeader::read(path)?;

        let mut file = BufReader::new(File::open(path)?);
        file.seek(SeekFrom::Start(DATA_OFFSET))?;

        Ok(Self {
            file,
            channels: header.channels,
            sample_rate: header.sample_rate,
            sample_bits: header.sample_bits,
            block_size: header.block_size,
            bits_read: 0,
        })
    }

    pub fn duration_ms(&self) -> u64 {
        self.sample_bits.saturating_mul(1000) / self.sample_rate as u64
    }

    pub fn dsd_bytes_per_second(&self) -> u32 {
        self.sample_rate / 8
    }

    pub fn frame_rate(&self) -> u32 {
        self.sample_rate / 32
    }

    pub fn seek(&mut self, position_ms: u64) -> Result<()> {
        let bits = (position_ms as u128 * self.sample_rate as u128 / 1000) as u64;
        let bits = bits.min(self.sample_bits);
        let block_bits = (self.block_size * 8) as u64;
        let block_index = bits / block_bits;
        let offset = DATA_OFFSET + block_index * (self.channels * self.block_size) as u64;

        self.file.seek(SeekFrom::Start(offset))?;
        self.bits_read = block_index * block_bits;
        Ok(())
    }

    pub fn next_block(&mut self) -> Result<Option<Vec<u8>>> {
        if self.bits_read >= self.sample_bits {
            return Ok(None);
        }

        let block_bytes = self.channels * self.block_size;
        let mut block = vec![0u8; block_bytes];

        match self.file.read_exact(&mut block) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        }

        let mut output = Vec::with_capacity(block_bytes);
        for group in (0..self.block_size).step_by(4) {
            for channel in 0..self.channels {
                let start = channel * self.block_size + group;
                for index in 0..4 {
                    output.push(block[start + index].reverse_bits());
                }
            }
        }

        self.bits_read += (self.block_size * 8) as u64;
        Ok(Some(output))
    }
}

impl DsfReader {
    pub fn open(path: &Path) -> Result<Self> {
        let header = DsfHeader::read(path)?;
        let mut file = BufReader::new(File::open(path)?);
        file.seek(SeekFrom::Start(DATA_OFFSET))?;

        let filters = (0..header.channels)
            .map(|_| ChannelFilter::new(header.sample_rate))
            .collect();

        Ok(Self {
            file,
            channels: header.channels,
            sample_rate: header.sample_rate,
            sample_bits: header.sample_bits,
            block_size: header.block_size,
            bits_read: 0,
            filters,
        })
    }

    pub fn output_rate(&self) -> u32 {
        OUTPUT_RATE
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn duration_ms(&self) -> u64 {
        self.sample_bits.saturating_mul(1000) / self.sample_rate as u64
    }

    pub fn seek(&mut self, position_ms: u64) -> Result<()> {
        let bits = (position_ms as u128 * self.sample_rate as u128 / 1000) as u64;
        let bits = bits.min(self.sample_bits);
        let block_bits = (self.block_size * 8) as u64;
        let block_index = bits / block_bits;
        let offset = DATA_OFFSET + block_index * (self.channels * self.block_size) as u64;

        self.file.seek(SeekFrom::Start(offset))?;
        self.bits_read = block_index * block_bits;

        for filter in &mut self.filters {
            filter.reset();
        }

        Ok(())
    }

    pub fn next_pcm(&mut self) -> Result<Option<Vec<f32>>> {
        if self.bits_read >= self.sample_bits {
            return Ok(None);
        }

        let block_bytes = self.channels * self.block_size;
        let mut block = vec![0u8; block_bytes];

        match self.file.read_exact(&mut block) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        }

        let block_bits = (self.block_size * 8) as u64;
        let valid_bits = (self.sample_bits - self.bits_read).min(block_bits) as usize;

        let mut channels: Vec<Vec<f32>> = Vec::with_capacity(self.channels);
        for (channel, filter) in self.filters.iter_mut().enumerate() {
            let start = channel * self.block_size;
            let bytes = &block[start..start + self.block_size];
            channels.push(filter.process(bytes, valid_bits));
        }

        self.bits_read += valid_bits as u64;

        let frames = channels.iter().map(Vec::len).min().unwrap_or(0);
        let mut samples = Vec::with_capacity(frames * self.channels);

        for frame in 0..frames {
            for channel in &channels {
                samples.push(channel[frame]);
            }
        }

        Ok(Some(samples))
    }
}

/// How the DSD payload of a DSDIFF file is stored.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DffCompression {
    /// A raw `DSD ` sound chunk. The default because `CMPR` is optional in a
    /// `PROP` set, and a missing one means the payload is not compressed.
    #[default]
    Dsd,
    /// A `DST ` chunk: one compressed frame per 1/75 s of DSD.
    Dst,
}

/// One compressed frame inside a DSDIFF `DST ` chunk.
#[derive(Debug, Clone, Copy)]
pub struct DstFrame {
    /// Absolute offset of the frame payload.
    pub offset: u64,
    /// Compressed frame length in bytes.
    pub length: u32,
}

/// DSDIFF (`.dff`) container, either uncompressed DSD or DST-compressed.
///
/// Unlike DSF, the sound data is MSB-first and byte-interleaved (one byte per
/// channel in turn), and every chunk size is a 64-bit big-endian field.
#[derive(Debug, Clone)]
pub struct DffHeader {
    pub channels: usize,
    pub sample_rate: u32,
    /// Absolute offset of the first raw sound-data byte (0 for DST).
    pub data_offset: u64,
    /// Decoded sound-data bytes per channel.
    pub bytes_per_channel: u64,
    pub compression: DffCompression,
    /// Compressed frames, in stream order (empty for uncompressed files).
    pub dst_frames: Vec<DstFrame>,
    /// Absolute offset of an embedded ID3v2 tag (`ID3 ` chunk), if present.
    pub id3_offset: Option<u64>,
}

impl DffHeader {
    pub fn read(path: &Path) -> Result<Self> {
        let mut file = BufReader::new(File::open(path)?);
        let form_end = read_form(&mut file)?;
        let chunks = scan_chunks(&mut file, form_end)?;

        let (sample_rate, channels, compression) = chunks
            .props
            .ok_or_else(|| Error::Audio("DSDIFF: no PROP chunk".into()))?;
        check_dsd_rate(sample_rate)?;

        if compression == DffCompression::Dst {
            return Self::from_dst(sample_rate, channels, chunks.dst_frames, chunks.id3_offset);
        }

        Self::from_pcm(
            sample_rate,
            channels,
            compression,
            chunks.data,
            chunks.id3_offset,
        )
    }

    /// The DST branch: the sound chunk is a sequence of compressed frames, so
    /// the byte count comes from the frame table rather than the `DSD ` size.
    fn from_dst(
        sample_rate: u32,
        channels: usize,
        dst_frames: Option<Vec<DstFrame>>,
        id3_offset: Option<u64>,
    ) -> Result<Self> {
        if !(1..=6).contains(&channels) {
            return Err(Error::Audio(format!(
                "DSDIFF: unsupported DST channel count {channels}"
            )));
        }

        let per_channel = frame_bytes_per_channel(sample_rate)
            .ok_or_else(|| Error::Audio("DSDIFF: unsupported DST frame size".into()))?
            as u64;
        let dst_frames =
            dst_frames.ok_or_else(|| Error::Audio("DSDIFF: no DST sound data".into()))?;
        if dst_frames.is_empty() {
            return Err(Error::Audio("DSDIFF: empty DST stream".into()));
        }

        Ok(Self {
            channels,
            sample_rate,
            data_offset: 0,
            bytes_per_channel: per_channel * dst_frames.len() as u64,
            compression: DffCompression::Dst,
            dst_frames,
            id3_offset,
        })
    }

    /// The uncompressed branch: one `DSD ` chunk that every channel divides
    /// evenly, which is what makes `bytes_per_channel` a whole number.
    fn from_pcm(
        sample_rate: u32,
        channels: usize,
        compression: DffCompression,
        data: Option<(u64, u64)>,
        id3_offset: Option<u64>,
    ) -> Result<Self> {
        if !(1..=2).contains(&channels) {
            return Err(Error::Audio(format!(
                "DSDIFF: unsupported channel count {channels}"
            )));
        }

        let (data_offset, data_len) =
            data.ok_or_else(|| Error::Audio("DSDIFF: no sound data".into()))?;
        if data_len == 0 || data_len % channels as u64 != 0 {
            return Err(Error::Audio(
                "DSDIFF: empty or misaligned sound data".into(),
            ));
        }

        Ok(Self {
            channels,
            sample_rate,
            data_offset,
            bytes_per_channel: data_len / channels as u64,
            compression,
            dst_frames: Vec::new(),
            id3_offset,
        })
    }

    pub fn duration_ms(&self) -> u64 {
        (self.bytes_per_channel * 8).saturating_mul(1000) / self.sample_rate as u64
    }
}

/// Reads the sub-chunks of a `DST ` chunk and keeps the `DSTF` payloads.
///
/// `FRTE` carries the frame count and the frames-per-second (75); the frames
/// themselves are what playback needs, in order.
fn read_dst_frames(file: &mut BufReader<File>, body: u64, size: u64) -> Result<Vec<DstFrame>> {
    let end = checked_end(body, size)?;
    let mut frames = Vec::new();
    let mut position = body;

    while position + 12 <= end {
        let (id, length) = read_chunk_header(file, position)?;
        let payload = position + 12;
        if checked_end(payload, length)? > end {
            return Err(Error::Audio("DSDIFF: DST sub-chunk runs past DST".into()));
        }

        if &id == b"DSTF" {
            let length = u32::try_from(length)
                .map_err(|_| Error::Audio("DSDIFF: DST frame is too large".into()))?;
            if length == 0 {
                return Err(Error::Audio("DSDIFF: empty DST frame".into()));
            }
            frames.push(DstFrame {
                offset: payload,
                length,
            });
        }

        position = checked_end(payload, length)?.saturating_add(length & 1);
    }

    Ok(frames)
}

/// Adds a file-supplied chunk length to an offset.
///
/// Both values come straight out of the container, so a forged `size` of
/// `u64::MAX` must be an error rather than an overflow (which wraps to a small
/// offset in release builds and can turn the chunk walk into a loop).
/// Chunk fields collected while walking the DSDIFF container.
struct DffChunks {
    props: Option<(u32, usize, DffCompression)>,
    data: Option<(u64, u64)>,
    dst_frames: Option<Vec<DstFrame>>,
    id3_offset: Option<u64>,
}

/// Reads the `FRM8` header, checks it is a DSDIFF/DSD container and returns
/// the absolute end of the form, clamped to the file length so a lying size
/// cannot make the chunk walk read past EOF.
fn read_form(file: &mut BufReader<File>) -> Result<u64> {
    let file_len = file.get_ref().metadata()?.len();

    let mut form = [0u8; 16];
    file.read_exact(&mut form)
        .map_err(|_| Error::Audio("DSDIFF: short header".into()))?;
    if &form[0..4] != b"FRM8" || &form[12..16] != b"DSD " {
        return Err(Error::Audio("DSDIFF: unsupported container".into()));
    }

    Ok((12u64.saturating_add(u64::from_be_bytes(form[4..12].try_into().unwrap()))).min(file_len))
}

/// Walks the chunk directory once, remembering the fields the header needs.
fn scan_chunks(file: &mut BufReader<File>, form_end: u64) -> Result<DffChunks> {
    let mut chunks = DffChunks {
        props: None,
        data: None,
        dst_frames: None,
        id3_offset: None,
    };

    let mut position = 16u64;
    while position + 12 <= form_end {
        let (id, size) = read_chunk_header(file, position)?;
        let body = position + 12;
        if checked_end(body, size)? > form_end {
            return Err(Error::Audio("DSDIFF: chunk runs past the file".into()));
        }

        match &id {
            b"PROP" => chunks.props = Some(read_props(file, body, size)?),
            b"DSD " => chunks.data = Some((body, size)),
            b"DST " => chunks.dst_frames = Some(read_dst_frames(file, body, size)?),
            b"ID3 " => chunks.id3_offset = Some(body),
            _ => {}
        }

        position = checked_end(body, size)?.saturating_add(size & 1);
    }

    Ok(chunks)
}

fn check_dsd_rate(sample_rate: u32) -> Result<()> {
    if DSD_RATES.contains(&sample_rate) {
        return Ok(());
    }

    Err(Error::Audio(format!(
        "DSDIFF: unsupported DSD rate {sample_rate}"
    )))
}

fn checked_end(start: u64, length: u64) -> Result<u64> {
    start
        .checked_add(length)
        .ok_or_else(|| Error::Audio("DSDIFF: chunk length overflows the file".into()))
}

fn read_chunk_header(file: &mut BufReader<File>, position: u64) -> Result<([u8; 4], u64)> {
    file.seek(SeekFrom::Start(position))?;
    let mut chunk = [0u8; 12];
    file.read_exact(&mut chunk)
        .map_err(|_| Error::Audio("DSDIFF: truncated chunk header".into()))?;
    let id = [chunk[0], chunk[1], chunk[2], chunk[3]];
    let size = u64::from_be_bytes(chunk[4..12].try_into().unwrap());
    Ok((id, size))
}

/// Reads the `PROP` chunk and returns `(sample_rate, channels, compression)`.
///
/// Only the `SND ` property set is accepted. `CMPR` names the compression:
/// `DSD ` for raw sound data, `DST ` for compressed SACD frames.
fn read_props(
    file: &mut BufReader<File>,
    body: u64,
    size: u64,
) -> Result<(u32, usize, DffCompression)> {
    if size < 4 {
        return Err(Error::Audio("DSDIFF: short PROP chunk".into()));
    }

    file.seek(SeekFrom::Start(body))?;
    let mut kind = [0u8; 4];
    file.read_exact(&mut kind)?;
    if &kind != b"SND " {
        return Err(Error::Audio(
            "DSDIFF: PROP is not a sound property set".into(),
        ));
    }

    let end = checked_end(body, size)?;
    let mut position = body + 4;
    let mut fields = PropFields::default();

    while position + 12 <= end {
        let (id, length) = read_chunk_header(file, position)?;
        let inner = position + 12;
        if checked_end(inner, length)? > end {
            return Err(Error::Audio("DSDIFF: PROP sub-chunk runs past PROP".into()));
        }

        fields.read_field(file, id, length, inner)?;
        position = checked_end(inner, length)?.saturating_add(length & 1);
    }

    match (fields.sample_rate, fields.channels) {
        (Some(rate), Some(count)) => Ok((rate, count, fields.compression)),
        _ => Err(Error::Audio("DSDIFF: PROP lacks FS or CHNL".into())),
    }
}

/// The three sound property fields this decoder uses, in the order they are
/// filled while walking the sub-chunks.
#[derive(Default)]
struct PropFields {
    sample_rate: Option<u32>,
    channels: Option<usize>,
    compression: DffCompression,
}

impl PropFields {
    /// A sub-chunk shorter than its field is skipped rather than rejected, so
    /// the size guard belongs to the field, not to the walk.
    fn read_field(
        &mut self,
        file: &mut BufReader<File>,
        id: [u8; 4],
        length: u64,
        at: u64,
    ) -> Result<()> {
        match &id {
            b"FS  " if length >= 4 => {
                self.sample_rate = Some(u32::from_be_bytes(read_be(file, at)?));
            }
            b"CHNL" if length >= 2 => {
                self.channels = Some(u16::from_be_bytes(read_be(file, at)?) as usize);
            }
            b"CMPR" if length >= 4 => {
                self.compression = parse_compression(read_be(file, at)?)?;
            }
            _ => {}
        }

        Ok(())
    }
}

/// Reads a fixed-width big-endian field that sits inside a chunk body.
fn read_be<const N: usize>(file: &mut BufReader<File>, at: u64) -> Result<[u8; N]> {
    let mut value = [0u8; N];
    file.seek(SeekFrom::Start(at))?;
    file.read_exact(&mut value)?;
    Ok(value)
}

/// The `CMPR` tag of a DSDIFF sound property set. Anything but raw DSD or DST
/// is unsupported, and the tag is what the rest of the header keys off.
fn parse_compression(tag: [u8; 4]) -> Result<DffCompression> {
    match &tag {
        b"DSD " => Ok(DffCompression::Dsd),
        b"DST " => Ok(DffCompression::Dst),
        _ => Err(Error::Audio("DSDIFF: unsupported sound compression".into())),
    }
}

/// Streams a DSDIFF file to 176.4 kHz PCM, the same path as [`DsfReader`].
pub struct DffReader {
    file: BufReader<File>,
    channels: usize,
    sample_rate: u32,
    data_offset: u64,
    bytes_per_channel: u64,
    bytes_read: u64,
    filters: Vec<ChannelFilter>,
    dst: Option<DstPcmState>,
}

/// DST playback state for the PCM path.
struct DstPcmState {
    decoder: DstDecoder,
    frames: Vec<DstFrame>,
    per_channel: usize,
    next_frame: usize,
    /// Decoded bytes to drop at the start of the next frame (seek offset).
    skip: usize,
}

/// Bytes per channel handed to the filters at a time.
const DFF_CHUNK_BYTES: u64 = 4096;

impl DffReader {
    pub fn open(path: &Path) -> Result<Self> {
        let header = DffHeader::read(path)?;
        let mut file = BufReader::new(File::open(path)?);
        let filters: Vec<ChannelFilter> = (0..header.channels)
            .map(|_| ChannelFilter::new(header.sample_rate))
            .collect();

        let dst = if header.compression == DffCompression::Dst {
            let per_channel = frame_bytes_per_channel(header.sample_rate)
                .ok_or_else(|| Error::Audio("DSDIFF: unsupported DST frame size".into()))?;
            Some(DstPcmState {
                decoder: DstDecoder::new(header.channels)
                    .ok_or_else(|| Error::Audio("DSDIFF: unsupported DST channel count".into()))?,
                frames: header.dst_frames,
                per_channel,
                next_frame: 0,
                skip: 0,
            })
        } else {
            file.seek(SeekFrom::Start(header.data_offset))?;
            None
        };

        Ok(Self {
            file,
            channels: header.channels,
            sample_rate: header.sample_rate,
            data_offset: header.data_offset,
            bytes_per_channel: header.bytes_per_channel,
            bytes_read: 0,
            filters,
            dst,
        })
    }

    pub fn output_rate(&self) -> u32 {
        OUTPUT_RATE
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn duration_ms(&self) -> u64 {
        (self.bytes_per_channel * 8).saturating_mul(1000) / self.sample_rate as u64
    }

    pub fn seek(&mut self, position_ms: u64) -> Result<()> {
        let bits = (position_ms as u128 * self.sample_rate as u128 / 1000) as u64;
        let bytes = (bits / 8).min(self.bytes_per_channel);

        if let Some(dst) = &mut self.dst {
            let per_channel = dst.per_channel as u64;
            dst.next_frame = (bytes / per_channel) as usize;
            dst.skip = (bytes % per_channel) as usize;
            dst.next_frame = dst.next_frame.min(dst.frames.len());
        } else {
            self.file.seek(SeekFrom::Start(
                self.data_offset + bytes * self.channels as u64,
            ))?;
        }
        self.bytes_read = bytes;

        for filter in &mut self.filters {
            filter.reset();
        }

        Ok(())
    }

    pub fn next_pcm(&mut self) -> Result<Option<Vec<f32>>> {
        if self.bytes_read >= self.bytes_per_channel {
            return Ok(None);
        }

        if self.dst.is_some() {
            return self.next_dst_pcm();
        }

        let take = (self.bytes_per_channel - self.bytes_read).min(DFF_CHUNK_BYTES) as usize;
        let mut raw = vec![0u8; take * self.channels];
        self.file.read_exact(&mut raw)?;

        let mut channels: Vec<Vec<f32>> = Vec::with_capacity(self.channels);
        for (channel, filter) in self.filters.iter_mut().enumerate() {
            // The filter reads each byte LSB-first, DSDIFF stores MSB-first.
            let bytes: Vec<u8> = raw
                .iter()
                .skip(channel)
                .step_by(self.channels)
                .map(|byte| byte.reverse_bits())
                .collect();
            channels.push(filter.process(&bytes, take * 8));
        }

        self.bytes_read += take as u64;

        Ok(Some(interleave(&channels, self.channels)))
    }

    fn next_dst_pcm(&mut self) -> Result<Option<Vec<f32>>> {
        let channels = self.channels;
        let Some(dst) = self.dst.as_mut() else {
            return Ok(None);
        };
        let Some(frame) = dst.frames.get(dst.next_frame).copied() else {
            return Ok(None);
        };

        let mut input = vec![0u8; frame.length as usize];
        self.file.seek(SeekFrom::Start(frame.offset))?;
        self.file.read_exact(&mut input)?;

        let per_channel = dst.per_channel;
        let mut decoded = vec![0u8; channels * per_channel];
        if !dst.decoder.decode_frame(&input, &mut decoded, per_channel) {
            decoded.fill(DSD_SILENCE);
        }
        let skip = dst.skip.min(per_channel);
        dst.skip = 0;
        dst.next_frame += 1;

        let valid = per_channel - skip;
        let mut channel_data: Vec<Vec<f32>> = Vec::with_capacity(channels);
        for (channel, filter) in self.filters.iter_mut().enumerate() {
            // Decoded DST frames are byte-interleaved, MSB first; the filter
            // wants LSB first.
            let bytes: Vec<u8> = (skip..per_channel)
                .map(|index| decoded[index * channels + channel].reverse_bits())
                .collect();
            channel_data.push(filter.process(&bytes, valid * 8));
        }

        self.bytes_read += valid as u64;

        Ok(Some(interleave(&channel_data, channels)))
    }
}

/// Interleaves per-channel sample vectors into one buffer.
fn interleave(channels: &[Vec<f32>], count: usize) -> Vec<f32> {
    let frames = channels.iter().map(Vec::len).min().unwrap_or(0);
    let mut samples = Vec::with_capacity(frames * count);
    for frame in 0..frames {
        for channel in channels {
            samples.push(channel[frame]);
        }
    }
    samples
}

/// What the native passthrough path needs from a DSD file, whatever container
/// it came from.
#[derive(Debug, Clone, Copy)]
pub struct DsdLayout {
    pub channels: usize,
    pub sample_rate: u32,
}

/// A stream of `DSD_U32_BE` blocks: MSB-first, four bytes per channel in turn,
/// ready for a passthrough stream.
pub trait DsdRawSource: Send {
    fn next_block(&mut self) -> Result<Option<Vec<u8>>>;
    fn seek(&mut self, position_ms: u64) -> Result<()>;
}

impl DsdRawSource for DsfRawReader {
    fn next_block(&mut self) -> Result<Option<Vec<u8>>> {
        DsfRawReader::next_block(self)
    }

    fn seek(&mut self, position_ms: u64) -> Result<()> {
        DsfRawReader::seek(self, position_ms)
    }
}

impl DsdRawSource for DffRawReader {
    fn next_block(&mut self) -> Result<Option<Vec<u8>>> {
        DffRawReader::next_block(self)
    }

    fn seek(&mut self, position_ms: u64) -> Result<()> {
        DffRawReader::seek(self, position_ms)
    }
}

fn is_dff(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("dff"))
}

pub fn read_layout(path: &Path) -> Result<DsdLayout> {
    if is_dff(path) {
        let header = DffHeader::read(path)?;
        return Ok(DsdLayout {
            channels: header.channels,
            sample_rate: header.sample_rate,
        });
    }

    let header = DsfHeader::read(path)?;
    Ok(DsdLayout {
        channels: header.channels,
        sample_rate: header.sample_rate,
    })
}

pub fn open_raw(path: &Path) -> Result<Box<dyn DsdRawSource>> {
    if is_dff(path) {
        Ok(Box::new(DffRawReader::open(path)?))
    } else {
        Ok(Box::new(DsfRawReader::open(path)?))
    }
}

/// Raw DSDIFF reader for passthrough. The file is already MSB-first, so the
/// only work is regrouping the byte-interleaved stream into four-byte runs per
/// channel, which is what `DSD_U32_BE` expects.
pub struct DffRawReader {
    file: BufReader<File>,
    channels: usize,
    sample_rate: u32,
    data_offset: u64,
    bytes_per_channel: u64,
    bytes_read: u64,
    dst: Option<DstRawState>,
}

/// DST state for native passthrough.
struct DstRawState {
    decoder: DstDecoder,
    frames: Vec<DstFrame>,
    per_channel: usize,
    next_frame: usize,
    /// Decoded bytes to drop at the start of the next frame (seek offset,
    /// always a multiple of four).
    skip: usize,
}

impl DffRawReader {
    pub fn open(path: &Path) -> Result<Self> {
        let header = DffHeader::read(path)?;
        if !header.bytes_per_channel.is_multiple_of(4) {
            return Err(Error::Audio(
                "DSDIFF: sound data is not a multiple of 4 bytes".into(),
            ));
        }

        let mut file = BufReader::new(File::open(path)?);
        let dst = if header.compression == DffCompression::Dst {
            let per_channel = frame_bytes_per_channel(header.sample_rate)
                .ok_or_else(|| Error::Audio("DSDIFF: unsupported DST frame size".into()))?;
            if !per_channel.is_multiple_of(4) {
                return Err(Error::Audio(
                    "DSDIFF: DST frame is not a multiple of 4 bytes".into(),
                ));
            }
            Some(DstRawState {
                decoder: DstDecoder::new(header.channels)
                    .ok_or_else(|| Error::Audio("DSDIFF: unsupported DST channel count".into()))?,
                frames: header.dst_frames,
                per_channel,
                next_frame: 0,
                skip: 0,
            })
        } else {
            file.seek(SeekFrom::Start(header.data_offset))?;
            None
        };

        Ok(Self {
            file,
            channels: header.channels,
            sample_rate: header.sample_rate,
            data_offset: header.data_offset,
            bytes_per_channel: header.bytes_per_channel,
            bytes_read: 0,
            dst,
        })
    }

    pub fn seek(&mut self, position_ms: u64) -> Result<()> {
        let bits = (position_ms as u128 * self.sample_rate as u128 / 1000) as u64;
        // Land on a four-byte group so no channel's run is split.
        let bytes = ((bits / 8) / 4 * 4).min(self.bytes_per_channel);

        if let Some(dst) = &mut self.dst {
            let per_channel = dst.per_channel as u64;
            dst.next_frame = ((bytes / per_channel) as usize).min(dst.frames.len());
            dst.skip = (bytes % per_channel) as usize;
        } else {
            self.file.seek(SeekFrom::Start(
                self.data_offset + bytes * self.channels as u64,
            ))?;
        }
        self.bytes_read = bytes;
        Ok(())
    }

    pub fn next_block(&mut self) -> Result<Option<Vec<u8>>> {
        if self.bytes_read >= self.bytes_per_channel {
            return Ok(None);
        }

        if self.dst.is_some() {
            return self.next_dst_block();
        }

        let take = (self.bytes_per_channel - self.bytes_read).min(DFF_CHUNK_BYTES) as usize;
        let mut raw = vec![0u8; take * self.channels];
        self.file.read_exact(&mut raw)?;

        let output = regroup(&raw, take, self.channels);
        self.bytes_read += take as u64;
        Ok(Some(output))
    }

    fn next_dst_block(&mut self) -> Result<Option<Vec<u8>>> {
        let channels = self.channels;
        let Some(dst) = self.dst.as_mut() else {
            return Ok(None);
        };
        let Some(frame) = dst.frames.get(dst.next_frame).copied() else {
            return Ok(None);
        };

        let mut input = vec![0u8; frame.length as usize];
        self.file.seek(SeekFrom::Start(frame.offset))?;
        self.file.read_exact(&mut input)?;

        let per_channel = dst.per_channel;
        let mut decoded = vec![0u8; channels * per_channel];
        if !dst.decoder.decode_frame(&input, &mut decoded, per_channel) {
            decoded.fill(DSD_SILENCE);
        }
        let skip = dst.skip.min(per_channel);
        dst.skip = 0;
        dst.next_frame += 1;

        let take = per_channel - skip;
        let data = &decoded[skip * channels..];
        self.bytes_read += take as u64;
        Ok(Some(regroup(data, take, channels)))
    }
}

/// Regroups byte-interleaved DSD into four-byte runs per channel.
fn regroup(raw: &[u8], take: usize, channels: usize) -> Vec<u8> {
    let mut output = Vec::with_capacity(take * channels);
    for group in (0..take).step_by(4) {
        for channel in 0..channels {
            for index in 0..4 {
                output.push(raw[(group + index) * channels + channel]);
            }
        }
    }
    output
}

/// DSD → PCM decimation.
///
/// The wide stage is integer arithmetic: it sums `factor` bits instead of
/// running a 191-tap FIR at the multi-megahertz rate, which was ~97% of the
/// whole DSD path. What is left runs at 705.6/352.8 kHz, where a 24 kHz
/// lowpass can be both flat to 20 kHz and steep; the old single 127-tap stage
/// at 2.8 MHz could not be both, which is why the top octave lost several dB.
struct ChannelFilter {
    cic: CicStage,
    stages: Vec<Stage>,
}

/// Integer decimation: a moving sum of `factor` ±1 bits.
struct CicStage {
    factor: usize,
    sum: i32,
    phase: usize,
}

impl CicStage {
    fn new(factor: usize) -> Self {
        Self {
            factor,
            sum: 0,
            phase: 0,
        }
    }

    fn reset(&mut self) {
        self.sum = 0;
        self.phase = 0;
    }

    /// One DSD bit; returns the mean on every `factor`-th bit.
    fn push(&mut self, bit: bool) -> Option<f32> {
        self.sum += if bit { 1 } else { -1 };
        self.phase += 1;

        if self.phase == self.factor {
            Some(self.take())
        } else {
            None
        }
    }

    /// Eight bits at once: `count_ones` is the same sum for a whole byte, and
    /// the factor is a multiple of eight so the phase stays aligned.
    fn push_byte(&mut self, byte: u8) -> Option<f32> {
        self.sum += 2 * byte.count_ones() as i32 - 8;
        self.phase += 8;

        if self.phase == self.factor {
            Some(self.take())
        } else {
            None
        }
    }

    fn take(&mut self) -> f32 {
        let mean = self.sum as f32 / self.factor as f32;
        self.sum = 0;
        self.phase = 0;
        mean
    }
}

impl ChannelFilter {
    fn new(sample_rate: u32) -> Self {
        // One step leaves the multi-megahertz region, but never below 352.8 kHz:
        // that is where the steep final stage still has room to work.
        let mut factor = 8usize;
        while factor < 32 && (sample_rate as usize) / (factor * 2) >= 352_800 {
            factor *= 2;
        }

        let mut rate = sample_rate as usize / factor;
        let mut stages = Vec::new();

        while rate > OUTPUT_RATE as usize {
            let next = rate / 2;
            let last = next == OUTPUT_RATE as usize;
            let cutoff = if last {
                // Flat to 20 kHz, and out of the audio band before the first
                // fold-back at 156 kHz.
                24_000.0
            } else {
                0.45 * next as f32 / 2.0
            };
            let taps = if last { 255 } else { 63 };

            stages.push(Stage::new(design_lowpass(cutoff, rate as f32, taps), 2));
            rate = next;
        }

        Self {
            cic: CicStage::new(factor),
            stages,
        }
    }

    fn reset(&mut self) {
        self.cic.reset();
        for stage in &mut self.stages {
            stage.reset();
        }
    }

    fn process(&mut self, bytes: &[u8], valid_bits: usize) -> Vec<f32> {
        let valid = valid_bits.min(bytes.len() * 8);
        let whole = valid / 8;
        let tail = valid % 8;
        let mut output = Vec::with_capacity(valid / self.decimation());

        for &byte in &bytes[..whole] {
            if let Some(sample) = self.cic.push_byte(byte) {
                self.decimate(sample, &mut output);
            }
        }

        if tail > 0 {
            let byte = bytes[whole];
            for bit in 0..tail {
                if let Some(sample) = self.cic.push((byte >> bit) & 1 == 1) {
                    self.decimate(sample, &mut output);
                }
            }
        }

        output
    }

    fn decimation(&self) -> usize {
        let stages: usize = self.stages.iter().map(|stage| stage.factor).product();
        (self.cic.factor * stages).max(1)
    }

    fn decimate(&mut self, sample: f32, output: &mut Vec<f32>) {
        let mut pending = Some(sample);

        for stage in &mut self.stages {
            let Some(input) = pending else {
                break;
            };
            pending = stage.push(input);
        }

        if let Some(value) = pending {
            output.push(value);
        }
    }
}

pub(super) struct Stage {
    /// Highest-first taps, reversed at construction so the dot product can run
    /// over a contiguous window of the doubled history buffer.
    taps: Vec<f32>,
    /// The last `taps.len()` samples written twice: `[p..p+n]` is always the
    /// window in chronological order, which avoids a modulo per tap.
    history: Vec<f32>,
    position: usize,
    factor: usize,
    phase: usize,
}

impl Stage {
    pub(super) fn new(taps: Vec<f32>, factor: usize) -> Self {
        let mut taps = taps;
        taps.reverse();
        Self {
            history: vec![0.0; taps.len() * 2],
            taps,
            position: 0,
            factor,
            phase: 0,
        }
    }

    pub(super) fn reset(&mut self) {
        self.history.fill(0.0);
        self.position = 0;
        self.phase = 0;
    }

    pub(super) fn push(&mut self, value: f32) -> Option<f32> {
        let length = self.taps.len();
        self.history[self.position] = value;
        self.history[self.position + length] = value;

        self.position += 1;
        if self.position == length {
            self.position = 0;
        }

        if self.phase == 0 {
            let window = &self.history[self.position..self.position + length];
            let output = dot(&self.taps, window);
            self.phase = 1;
            Some(output)
        } else {
            self.phase += 1;
            if self.phase >= self.factor {
                self.phase = 0;
            }
            None
        }
    }
}

/// Dot product of two equal-length slices.
///
/// The obvious iterator version cannot be vectorised: Rust does not reorder
/// floating-point additions, so LLVM keeps the reduction scalar and the whole
/// filter becomes load-bound. This is the hot loop of every decimation stage.
/// The accumulation order is fixed per instruction set, so a run is repeatable
/// on one machine (the scalar fallback is what the old code did).
#[inline]
fn dot(taps: &[f32], samples: &[f32]) -> f32 {
    debug_assert_eq!(taps.len(), samples.len());

    #[cfg(target_arch = "x86_64")]
    if taps.len() >= 32
        && std::arch::is_x86_feature_detected!("avx2")
        && std::arch::is_x86_feature_detected!("fma")
    {
        // SAFETY: the feature check above guarantees the kernel may run.
        return unsafe { dot_avx2(taps, samples) };
    }

    #[cfg(target_arch = "aarch64")]
    if taps.len() >= 16 {
        // NEON is part of the aarch64 baseline.
        return unsafe { dot_neon(taps, samples) };
    }

    taps.iter()
        .zip(samples)
        .map(|(tap, sample)| tap * sample)
        .sum()
}

/// Four independent accumulators, so the reduction is not a dependency chain.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn dot_avx2(taps: &[f32], samples: &[f32]) -> f32 {
    // SAFETY: the caller checks `avx2` + `fma`, and both slices have the same
    // length so every load stays inside them.
    unsafe {
        use std::arch::x86_64::{
            _mm256_add_ps, _mm256_fmadd_ps, _mm256_loadu_ps, _mm256_setzero_ps, _mm256_storeu_ps,
        };

        let length = taps.len();
        let mut sum0 = _mm256_setzero_ps();
        let mut sum1 = _mm256_setzero_ps();
        let mut sum2 = _mm256_setzero_ps();
        let mut sum3 = _mm256_setzero_ps();
        let mut index = 0;

        while index + 32 <= length {
            sum0 = _mm256_fmadd_ps(
                _mm256_loadu_ps(taps.as_ptr().add(index)),
                _mm256_loadu_ps(samples.as_ptr().add(index)),
                sum0,
            );
            sum1 = _mm256_fmadd_ps(
                _mm256_loadu_ps(taps.as_ptr().add(index + 8)),
                _mm256_loadu_ps(samples.as_ptr().add(index + 8)),
                sum1,
            );
            sum2 = _mm256_fmadd_ps(
                _mm256_loadu_ps(taps.as_ptr().add(index + 16)),
                _mm256_loadu_ps(samples.as_ptr().add(index + 16)),
                sum2,
            );
            sum3 = _mm256_fmadd_ps(
                _mm256_loadu_ps(taps.as_ptr().add(index + 24)),
                _mm256_loadu_ps(samples.as_ptr().add(index + 24)),
                sum3,
            );
            index += 32;
        }

        while index + 8 <= length {
            sum0 = _mm256_fmadd_ps(
                _mm256_loadu_ps(taps.as_ptr().add(index)),
                _mm256_loadu_ps(samples.as_ptr().add(index)),
                sum0,
            );
            index += 8;
        }

        let total = _mm256_add_ps(_mm256_add_ps(sum0, sum1), _mm256_add_ps(sum2, sum3));
        let mut lanes = [0.0f32; 8];
        _mm256_storeu_ps(lanes.as_mut_ptr(), total);
        let mut sum = lanes.iter().sum::<f32>();

        while index < length {
            sum += taps[index] * samples[index];
            index += 1;
        }

        sum
    }
}

#[cfg(target_arch = "aarch64")]
unsafe fn dot_neon(taps: &[f32], samples: &[f32]) -> f32 {
    // SAFETY: NEON is part of the aarch64 baseline, and both slices have the
    // same length so every load stays inside them.
    unsafe {
        use std::arch::aarch64::{vaddq_f32, vaddvq_f32, vdupq_n_f32, vfmaq_f32, vld1q_f32};

        let length = taps.len();
        let mut sum0 = vdupq_n_f32(0.0);
        let mut sum1 = vdupq_n_f32(0.0);
        let mut sum2 = vdupq_n_f32(0.0);
        let mut sum3 = vdupq_n_f32(0.0);
        let mut index = 0;

        while index + 16 <= length {
            sum0 = vfmaq_f32(
                sum0,
                vld1q_f32(taps.as_ptr().add(index)),
                vld1q_f32(samples.as_ptr().add(index)),
            );
            sum1 = vfmaq_f32(
                sum1,
                vld1q_f32(taps.as_ptr().add(index + 4)),
                vld1q_f32(samples.as_ptr().add(index + 4)),
            );
            sum2 = vfmaq_f32(
                sum2,
                vld1q_f32(taps.as_ptr().add(index + 8)),
                vld1q_f32(samples.as_ptr().add(index + 8)),
            );
            sum3 = vfmaq_f32(
                sum3,
                vld1q_f32(taps.as_ptr().add(index + 12)),
                vld1q_f32(samples.as_ptr().add(index + 12)),
            );
            index += 16;
        }

        while index + 4 <= length {
            sum0 = vfmaq_f32(
                sum0,
                vld1q_f32(taps.as_ptr().add(index)),
                vld1q_f32(samples.as_ptr().add(index)),
            );
            index += 4;
        }

        let mut sum = vaddvq_f32(vaddq_f32(vaddq_f32(sum0, sum1), vaddq_f32(sum2, sum3)));

        while index < length {
            sum += taps[index] * samples[index];
            index += 1;
        }

        sum
    }
}

pub(super) fn design_lowpass(cutoff: f32, sample_rate: f32, taps: usize) -> Vec<f32> {
    let middle = (taps - 1) as f32 / 2.0;
    let fc = (cutoff / sample_rate).clamp(0.0, 0.5);
    let beta = 8.6;
    let denominator = bessel_i0(beta);
    let mut coefficients = Vec::with_capacity(taps);
    let mut sum = 0.0;

    for index in 0..taps {
        let x = index as f32 - middle;
        let argument = 2.0 * std::f32::consts::PI * fc * x;
        let sinc = if x.abs() < 1e-6 {
            1.0
        } else {
            argument.sin() / argument
        };

        let ratio = 2.0 * index as f32 / (taps - 1) as f32 - 1.0;
        let window = bessel_i0(beta * (1.0 - ratio * ratio).max(0.0).sqrt()) / denominator;
        let value = 2.0 * fc * sinc * window;

        coefficients.push(value);
        sum += value;
    }

    if sum.abs() > f32::EPSILON {
        for value in &mut coefficients {
            *value /= sum;
        }
    }

    coefficients
}

fn bessel_i0(value: f32) -> f32 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let squared = value * value / 4.0;

    for order in 1..24 {
        term *= squared / (order * order) as f32;
        sum += term;
        if term.abs() < 1e-9 {
            break;
        }
    }

    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Serial decoding cost. Run with `cargo test -p v1vid-core -- --ignored
    /// dsd_realtime` to see where the DSD path stands; kept ignored because a
    /// timing test in CI is noise.
    #[test]
    #[ignore = "timing, run manually"]
    fn dsd_realtime_factor() {
        use std::time::Instant;

        for (label, rate) in [("DSD64", 2_822_400u32), ("DSD512", 22_579_200)] {
            let seconds = 1.0f32;
            let bits = (rate as f32 * seconds) as usize;
            let bytes = bits.div_ceil(8);
            // A 1 kHz square-ish pattern: the filters do the same work whatever
            // the bits are, this only has to be cheap to generate.
            let block: Vec<u8> = (0..bytes)
                .map(|index| if index % 2 == 0 { 0x69 } else { 0x96 })
                .collect();

            let mut filter = ChannelFilter::new(rate);
            let start = Instant::now();
            let frames = filter.process(&block, bits).len();
            let elapsed = start.elapsed().as_secs_f32();

            println!(
                "{label}: {frames} frames from {bytes} bytes in {elapsed:.3} s -> {:.1} x realtime ({:.0}% of one core)",
                seconds / elapsed,
                elapsed / seconds * 100.0
            );
        }
    }

    /// Level of the coherent `hz` bin, in dB relative to a full-scale sine.
    fn tone_db(samples: &[f32], rate: f32, hz: f32) -> f32 {
        let size = samples.len();
        let bin: f32 = (hz / rate * size as f32).round();
        let mut re = 0.0f32;
        let mut im = 0.0f32;

        for (index, &sample) in samples.iter().enumerate() {
            let angle = -2.0 * std::f32::consts::PI * bin * index as f32 / size as f32;
            re += sample * angle.cos();
            im += sample * angle.sin();
        }

        10.0 * (re * re + im * im).max(f32::MIN_POSITIVE).log10()
            - 20.0 * (0.5 * size as f32).log10()
    }

    /// Encodes `hz` as ±1 bits, the way a DSD stream carries it.
    fn encode_dsd(rate: u32, hz: f32, frames: usize) -> Vec<u8> {
        let bits = frames;
        let mut bytes = vec![0u8; bits.div_ceil(8)];

        for bit in 0..bits {
            let phase = 2.0 * std::f32::consts::PI * hz * bit as f32 / rate as f32;
            if phase.sin() > 0.0 {
                bytes[bit / 8] |= 1 << (bit % 8);
            }
        }

        bytes
    }

    #[test]
    fn the_top_octave_is_flat() {
        // The old single-stage filter put its -6 dB point at 20 kHz, i.e. the
        // top octave was several dB down before this cascade existed.
        for rate in [2_822_400u32, 11_289_600, 22_579_200] {
            // One second of DSD.
            let bits = rate as usize;
            let decode = |hz: f32| {
                let bytes = encode_dsd(rate, hz, bits);
                let mut filter = ChannelFilter::new(rate);
                filter.process(&bytes, bits)
            };

            // Coherent bins of the 65536-point window the levels are read from.
            let bin: f32 = 176_400.0 / 65_536.0;
            let low = (1_000.0 / bin).round() * bin;
            let high = (19_000.0 / bin).round() * bin;
            let window = |decoded: Vec<f32>| decoded[decoded.len() - 65_536..].to_vec();

            let low_level = tone_db(&window(decode(low)), 176_400.0, low);
            let high_level = tone_db(&window(decode(high)), 176_400.0, high);
            let delta = high_level - low_level;

            assert!(
                delta.abs() < 0.5,
                "{rate} Hz: 19 kHz is {delta:.1} dB off from 1 kHz"
            );
        }
    }

    #[test]
    fn lowpass_has_unit_dc_gain() {
        for taps in [127, 191] {
            let coefficients = design_lowpass(20_000.0, 1_411_200.0, taps);
            let sum: f32 = coefficients.iter().sum();
            assert!((sum - 1.0).abs() < 1e-3);
        }
    }

    #[test]
    fn decimates_dsd_to_176400() {
        for (rate, ratio) in [
            (2_822_400u32, 16usize),
            (5_644_800, 32),
            (11_289_600, 64),
            (22_579_200, 128),
            (45_158_400, 256),
        ] {
            let mut filter = ChannelFilter::new(rate);
            let output = filter.process(&[0xAA; 4096], 4096 * 8);
            let expected = 4096 * 8 / ratio;
            assert!(
                output.len().abs_diff(expected) <= 2,
                "rate {rate}: got {}, expected {expected}",
                output.len()
            );
        }
    }

    #[test]
    fn dsd512_and_dsd1024_rates_are_accepted() {
        for rate in [22_579_200, 45_158_400] {
            assert!(check_dsd_rate(rate).is_ok(), "DSDIFF {rate}");
        }
        // 48 kHz-family DSD is not part of the supported set.
        assert!(check_dsd_rate(3_072_000).is_err());
    }

    #[test]
    fn dsf_header_accepts_dsd512_and_dsd1024() {
        let directory =
            std::env::temp_dir().join(format!("v1vid-dsf-rates-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();

        for rate in [22_579_200u32, 45_158_400] {
            let path = directory.join(format!("test-{rate}.dsf"));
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
            header[64..72].copy_from_slice(&32u64.to_le_bytes());
            header[72..76].copy_from_slice(&4u32.to_le_bytes());
            header[80..84].copy_from_slice(b"data");
            header[84..92].copy_from_slice(&20u64.to_le_bytes());
            std::fs::write(&path, [header, vec![0u8; 8]].concat()).unwrap();

            let header = DsfHeader::read(&path).unwrap();
            assert_eq!(header.sample_rate, rate);
        }

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn raw_reader_bit_reverses_and_interleaves() {
        let directory = std::env::temp_dir().join(format!("v1vid-dsf-raw-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("test.dsf");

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
        header[64..72].copy_from_slice(&32u64.to_le_bytes());
        header[72..76].copy_from_slice(&4u32.to_le_bytes());
        header[80..84].copy_from_slice(b"data");
        header[84..92].copy_from_slice(&20u64.to_le_bytes());

        let data = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08];
        std::fs::write(&path, [header, data.to_vec()].concat()).unwrap();

        let mut reader = DsfRawReader::open(&path).unwrap();
        let block = reader.next_block().unwrap().unwrap();
        assert_eq!(block, vec![0x80, 0x40, 0xC0, 0x20, 0xA0, 0x60, 0xE0, 0x10]);
        assert!(reader.next_block().unwrap().is_none());

        let _ = std::fs::remove_dir_all(&directory);
    }

    /// Deterministic MSB-first DSD bits for `channels` channels.
    fn dsd_bits(channels: usize, bytes: usize) -> Vec<Vec<u8>> {
        let mut state = 0x1234_5678u32;
        (0..channels)
            .map(|_| {
                (0..bytes)
                    .map(|_| {
                        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        (state >> 24) as u8
                    })
                    .collect()
            })
            .collect()
    }

    /// DSDIFF bytes: MSB-first, byte-interleaved sound data, with the mandatory
    /// `FVER` and a spec-shaped `CMPR` (id, count byte, name).
    fn dff_bytes(bits: &[Vec<u8>], rate: u32, compression: &[u8; 4]) -> Vec<u8> {
        let channels = bits.len();
        let bytes = bits[0].len();

        let mut sound = Vec::with_capacity(bytes * channels);
        for index in 0..bytes {
            for channel in bits {
                sound.push(channel[index]);
            }
        }

        fn chunk(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
            let mut out = id.to_vec();
            out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
            out.extend_from_slice(payload);
            if payload.len() % 2 == 1 {
                out.push(0);
            }
            out
        }

        let mut channel_ids = (channels as u16).to_be_bytes().to_vec();
        for _ in 0..channels {
            channel_ids.extend_from_slice(b"SLFT");
        }

        let name = b"not compressed";
        let mut compression_payload = compression.to_vec();
        compression_payload.push(name.len() as u8);
        compression_payload.extend_from_slice(name);

        let mut prop = b"SND ".to_vec();
        prop.extend(chunk(b"FS  ", &rate.to_be_bytes()));
        prop.extend(chunk(b"CHNL", &channel_ids));
        prop.extend(chunk(b"CMPR", &compression_payload));

        let mut body = chunk(b"FVER", &0x0105_0000u32.to_be_bytes());
        body.extend(chunk(b"PROP", &prop));
        body.extend(chunk(b"DSD ", &sound));

        let mut file = b"FRM8".to_vec();
        file.extend_from_slice(&(body.len() as u64 + 4).to_be_bytes());
        file.extend_from_slice(b"DSD ");
        file.extend_from_slice(&body);
        file
    }

    /// The same bits as a DSF file: LSB-first, 4096-byte blocks per channel.
    fn dsf_bytes(bits: &[Vec<u8>], rate: u32) -> Vec<u8> {
        let channels = bits.len();
        let block = 4096usize;
        let bytes = bits[0].len();
        let sample_bits = (bytes * 8) as u64;

        let mut header = vec![0u8; 92];
        header[0..4].copy_from_slice(b"DSD ");
        header[4..12].copy_from_slice(&28u64.to_le_bytes());
        header[12..20].copy_from_slice(&92u64.to_le_bytes());
        header[28..32].copy_from_slice(b"fmt ");
        header[32..40].copy_from_slice(&52u64.to_le_bytes());
        header[40..44].copy_from_slice(&1u32.to_le_bytes());
        header[52..56].copy_from_slice(&(channels as u32).to_le_bytes());
        header[56..60].copy_from_slice(&rate.to_le_bytes());
        header[60..64].copy_from_slice(&1u32.to_le_bytes());
        header[64..72].copy_from_slice(&sample_bits.to_le_bytes());
        header[72..76].copy_from_slice(&(block as u32).to_le_bytes());
        header[80..84].copy_from_slice(b"data");
        header[84..92].copy_from_slice(&(12 + (bytes * channels) as u64).to_le_bytes());

        let mut file = header;
        for start in (0..bytes).step_by(block) {
            for channel in bits {
                file.extend(
                    channel[start..start + block]
                        .iter()
                        .map(|b| b.reverse_bits()),
                );
            }
        }
        file
    }

    /// One directory per test so cleanup in one test cannot remove another's files.
    fn write_temp(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let stem = name.trim_end_matches(".dff").trim_end_matches(".dsf");
        let directory =
            std::env::temp_dir().join(format!("v1vid-dsd-{}-{stem}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn dsdiff_raw_stream_matches_dsf_raw_stream() {
        let rate = 11_289_600;
        let bits = dsd_bits(2, 8192);

        let dff = write_temp("raw.dff", &dff_bytes(&bits, rate, b"DSD "));
        let dsf = write_temp("raw.dsf", &dsf_bytes(&bits, rate));

        let mut from_dff = DffRawReader::open(&dff).unwrap();
        let mut from_dsf = DsfRawReader::open(&dsf).unwrap();

        let mut dff_stream = Vec::new();
        while let Some(block) = from_dff.next_block().unwrap() {
            dff_stream.extend(block);
        }
        let mut dsf_stream = Vec::new();
        while let Some(block) = from_dsf.next_block().unwrap() {
            dsf_stream.extend(block);
        }

        assert_eq!(dff_stream.len(), 8192 * 2);
        assert_eq!(dff_stream, dsf_stream);

        let _ = std::fs::remove_dir_all(dff.parent().unwrap());
    }

    #[test]
    fn dsdiff_decodes_to_the_same_pcm_as_dsf() {
        let rate = 2_822_400;
        let bits = dsd_bits(2, 8192);

        let dff = write_temp("same.dff", &dff_bytes(&bits, rate, b"DSD "));
        let dsf = write_temp("same.dsf", &dsf_bytes(&bits, rate));

        let mut from_dff = DffReader::open(&dff).unwrap();
        let mut from_dsf = DsfReader::open(&dsf).unwrap();
        assert_eq!(from_dff.duration_ms(), from_dsf.duration_ms());

        let mut dff_pcm = Vec::new();
        while let Some(samples) = from_dff.next_pcm().unwrap() {
            dff_pcm.extend(samples);
        }
        let mut dsf_pcm = Vec::new();
        while let Some(samples) = from_dsf.next_pcm().unwrap() {
            dsf_pcm.extend(samples);
        }

        assert!(!dff_pcm.is_empty());
        assert_eq!(dff_pcm, dsf_pcm);

        let _ = std::fs::remove_dir_all(dff.parent().unwrap());
    }

    #[test]
    fn dsdiff_reads_the_header_and_refuses_dst_without_frames() {
        let rate = 2_822_400;
        let bits = dsd_bits(2, 4096);

        let plain = write_temp("plain.dff", &dff_bytes(&bits, rate, b"DSD "));
        let header = DffHeader::read(&plain).unwrap();
        assert_eq!(header.channels, 2);
        assert_eq!(header.sample_rate, rate);
        assert_eq!(header.compression, DffCompression::Dsd);
        assert_eq!(header.bytes_per_channel, 4096);
        assert_eq!(header.duration_ms(), 4096 * 8 * 1000 / rate as u64);

        let compressed = write_temp("dst.dff", &dff_bytes(&bits, rate, b"DST "));
        let error = DffHeader::read(&compressed).unwrap_err();
        assert!(error.to_string().contains("DST"), "{error}");

        let _ = std::fs::remove_dir_all(plain.parent().unwrap());
    }

    /// DST-compressed DSDIFF whose frames are *plain* (processing mode 0), so
    /// the container can be exercised without a real DST encoder.
    fn dst_plain_bytes(frames: &[Vec<Vec<u8>>], rate: u32) -> Vec<u8> {
        fn chunk(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
            let mut out = id.to_vec();
            out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
            out.extend_from_slice(payload);
            if payload.len() % 2 == 1 {
                out.push(0);
            }
            out
        }

        let channels = frames[0].len();
        let mut dst = Vec::new();
        let mut frte = (frames.len() as u32).to_be_bytes().to_vec();
        frte.extend_from_slice(&75u16.to_be_bytes());
        dst.extend(chunk(b"FRTE", &frte));
        for frame in frames {
            let mut payload = vec![0u8];
            for index in 0..frame[0].len() {
                for channel in frame {
                    payload.push(channel[index]);
                }
            }
            dst.extend(chunk(b"DSTF", &payload));
        }

        let mut channel_ids = (channels as u16).to_be_bytes().to_vec();
        for _ in 0..channels {
            channel_ids.extend_from_slice(b"SLFT");
        }
        let name = b"DST encoded";
        let mut compression = b"DST ".to_vec();
        compression.push(name.len() as u8);
        compression.extend_from_slice(name);

        let mut prop = b"SND ".to_vec();
        prop.extend(chunk(b"FS  ", &rate.to_be_bytes()));
        prop.extend(chunk(b"CHNL", &channel_ids));
        prop.extend(chunk(b"CMPR", &compression));

        let mut body = chunk(b"FVER", &0x0105_0000u32.to_be_bytes());
        body.extend(chunk(b"PROP", &prop));
        body.extend(chunk(b"DST ", &dst));

        let mut file = b"FRM8".to_vec();
        file.extend_from_slice(&(body.len() as u64 + 4).to_be_bytes());
        file.extend_from_slice(b"DSD ");
        file.extend_from_slice(&body);
        file
    }

    #[test]
    fn dst_plain_frames_keep_their_bytes_through_both_readers() {
        let rate = 2_822_400;
        let per_channel = frame_bytes_per_channel(rate).unwrap();
        let frames: Vec<Vec<Vec<u8>>> = (0..2)
            .map(|frame| {
                (0..2)
                    .map(|channel| {
                        (0..per_channel)
                            .map(|index| (index * 37 + channel * 11 + frame * 53) as u8)
                            .collect()
                    })
                    .collect()
            })
            .collect();

        let path = write_temp("plain-dst.dff", &dst_plain_bytes(&frames, rate));
        let header = DffHeader::read(&path).unwrap();
        assert_eq!(header.compression, DffCompression::Dst);
        assert_eq!(header.channels, 2);
        assert_eq!(
            header.bytes_per_channel,
            per_channel as u64 * frames.len() as u64
        );

        let mut raw = DffRawReader::open(&path).unwrap();
        let mut stream = Vec::new();
        while let Some(block) = raw.next_block().unwrap() {
            stream.extend(block);
        }

        let mut expected = Vec::new();
        for frame in &frames {
            for group in (0..per_channel).step_by(4) {
                for channel in frame {
                    expected.extend_from_slice(&channel[group..group + 4]);
                }
            }
        }
        assert_eq!(stream, expected);

        let mut pcm = DffReader::open(&path).unwrap();
        let mut samples = 0usize;
        while let Some(block) = pcm.next_pcm().unwrap() {
            samples += block.len() / 2;
        }
        assert_eq!(samples, frames.len() * per_channel * 8 / 16);

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// `testdata/` is gitignored, so the fixture is optional: keep the FATE
    /// sample there to run these tests, and they skip otherwise.
    fn dst_sample() -> Option<std::path::PathBuf> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/v1vid-dst.dff");
        path.exists().then_some(path)
    }

    /// FATE's `dst-64fs44-2ch.dff`. The expected hash is the decoded DSD bytes
    /// as produced by the reference decoder (`dsthash`), so this pins the whole
    /// decoder bit for bit.
    #[test]
    fn dst_sample_decodes_to_the_reference_bits() {
        let Some(path) = dst_sample() else {
            eprintln!("skipping: put dst-64fs44-2ch.dff at testdata/v1vid-dst.dff");
            return;
        };
        let header = DffHeader::read(&path).unwrap();
        assert_eq!(header.compression, DffCompression::Dst);
        assert_eq!(header.channels, 2);
        assert_eq!(header.sample_rate, 2_822_400);
        assert_eq!(header.dst_frames.len(), 10);
        assert_eq!(header.duration_ms(), 133);

        let per_channel = frame_bytes_per_channel(header.sample_rate).unwrap();
        assert_eq!(per_channel, 4704);

        let mut file = File::open(&path).unwrap();
        let mut decoder = DstDecoder::new(header.channels).unwrap();
        let mut decoded = vec![0u8; per_channel * header.channels];
        let mut fnv = 0xcbf2_9ce4_8422_2325u64;

        for frame in &header.dst_frames {
            let mut input = vec![0u8; frame.length as usize];
            file.seek(SeekFrom::Start(frame.offset)).unwrap();
            file.read_exact(&mut input).unwrap();
            assert!(decoder.decode_frame(&input, &mut decoded, per_channel));
            for &byte in &decoded {
                fnv ^= byte as u64;
                fnv = fnv.wrapping_mul(1_099_511_628_211);
            }
        }

        assert_eq!(fnv, 0x2131_2de5_94ef_8567);
    }

    #[test]
    fn dst_sample_plays_through_both_readers() {
        let Some(path) = dst_sample() else {
            eprintln!("skipping: put dst-64fs44-2ch.dff at testdata/v1vid-dst.dff");
            return;
        };
        let header = DffHeader::read(&path).unwrap();
        let per_channel = frame_bytes_per_channel(header.sample_rate).unwrap() as u64;
        let expected_frames = header.dst_frames.len() as u64 * per_channel * 8 / 16;

        let mut pcm = DffReader::open(&path).unwrap();
        let mut frames = 0u64;
        while let Some(samples) = pcm.next_pcm().unwrap() {
            assert_eq!(samples.len() % 2, 0);
            frames += (samples.len() / 2) as u64;
        }
        assert_eq!(frames, expected_frames);

        let mut raw = DffRawReader::open(&path).unwrap();
        let mut bytes = 0usize;
        while let Some(block) = raw.next_block().unwrap() {
            bytes += block.len();
        }
        assert_eq!(
            bytes as u64,
            header.dst_frames.len() as u64 * per_channel * header.channels as u64
        );

        // A seek lands on a frame boundary plus a byte offset and keeps going.
        pcm.seek(66).unwrap();
        let samples = pcm.next_pcm().unwrap().unwrap();
        assert!(!samples.is_empty());
    }

    /// Regression: the header used to carry `block_size` into `vec![0u8; …]`
    /// unchecked, so 0xFFFF_FFFC asked for gigabytes per channel.
    #[test]
    fn dsf_rejects_an_oversized_block() {
        let directory = std::env::temp_dir().join(format!("v1vid-dsf-bomb-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("bomb.dsf");

        let mut header = vec![0u8; 92];
        header[0..4].copy_from_slice(b"DSD ");
        header[4..12].copy_from_slice(&28u64.to_le_bytes());
        header[12..20].copy_from_slice(&92u64.to_le_bytes());
        header[28..32].copy_from_slice(b"fmt ");
        header[32..40].copy_from_slice(&52u64.to_le_bytes());
        header[40..44].copy_from_slice(&1u32.to_le_bytes());
        header[52..56].copy_from_slice(&2u32.to_le_bytes());
        header[56..60].copy_from_slice(&2_822_400u32.to_le_bytes());
        header[60..64].copy_from_slice(&1u32.to_le_bytes());
        header[64..72].copy_from_slice(&32u64.to_le_bytes());
        header[72..76].copy_from_slice(&0xFFFF_FFFCu32.to_le_bytes());
        header[80..84].copy_from_slice(b"data");
        header[84..92].copy_from_slice(&0u64.to_le_bytes());
        std::fs::write(&path, header).unwrap();

        assert!(DsfHeader::read(&path).is_err());
        assert!(DsfRawReader::open(&path).is_err());
        assert!(DsfReader::open(&path).is_err());

        let _ = std::fs::remove_dir_all(&directory);
    }

    /// Regression: a `DSD ` chunk claiming `u64::MAX` bytes used to overflow
    /// `body + size`, which is a panic with overflow checks on and a wrapped
    /// (looping) offset without them.
    #[test]
    fn dsdiff_rejects_a_chunk_length_that_overflows() {
        fn chunk(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
            let mut out = id.to_vec();
            out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
            out.extend_from_slice(payload);
            if payload.len() % 2 == 1 {
                out.push(0);
            }
            out
        }

        let name = b"not compressed";
        let mut cmpr = b"DSD ".to_vec();
        cmpr.push(name.len() as u8);
        cmpr.extend_from_slice(name);

        let mut prop = b"SND ".to_vec();
        prop.extend(chunk(b"FS  ", &2_822_400u32.to_be_bytes()));
        prop.extend(chunk(
            b"CHNL",
            &[0, 2, b'S', b'L', b'F', b'T', b'S', b'R', b'G', b'T'],
        ));
        prop.extend(chunk(b"CMPR", &cmpr));

        let mut body = chunk(b"FVER", &0x0105_0000u32.to_be_bytes());
        body.extend(chunk(b"PROP", &prop));
        body.extend_from_slice(b"DSD ");
        body.extend_from_slice(&u64::MAX.to_be_bytes());

        let mut file = b"FRM8".to_vec();
        file.extend_from_slice(&(body.len() as u64 + 4).to_be_bytes());
        file.extend_from_slice(b"DSD ");
        file.extend_from_slice(&body);

        let path = write_temp("overflow.dff", &file);
        assert!(DffHeader::read(&path).is_err());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
