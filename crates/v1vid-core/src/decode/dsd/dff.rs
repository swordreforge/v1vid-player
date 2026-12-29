use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use symphonia::core::audio::Position;

use crate::decode::dsd::{DSD_RATES, MAX_DFF_CHANNELS, MAX_DFF_DST_CHANNELS, dff_channel_layout};
use crate::decode::dst::frame_bytes_per_channel;
use crate::error::{Error, Result};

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
    /// Ordered speaker layout for multichannel files that downmix to stereo.
    pub(super) channel_layout: Option<Vec<Position>>,
}

impl DffHeader {
    pub fn read(path: &Path) -> Result<Self> {
        let mut file = BufReader::new(File::open(path)?);
        let form_end = read_form(&mut file)?;
        let chunks = scan_chunks(&mut file, form_end)?;

        let (sample_rate, channels, compression, channel_ids) = chunks
            .props
            .ok_or_else(|| Error::Audio("DSDIFF: no PROP chunk".into()))?;
        check_dsd_rate(sample_rate)?;

        if compression == DffCompression::Dst {
            return Self::from_dst(
                sample_rate,
                channels,
                &channel_ids,
                chunks.dst_frames,
                chunks.id3_offset,
            );
        }

        Self::from_pcm(
            sample_rate,
            channels,
            compression,
            &channel_ids,
            chunks.data,
            chunks.id3_offset,
        )
    }

    /// The DST branch: the sound chunk is a sequence of compressed frames, so
    /// the byte count comes from the frame table rather than the `DSD ` size.
    fn from_dst(
        sample_rate: u32,
        channels: usize,
        channel_ids: &[[u8; 4]],
        dst_frames: Option<Vec<DstFrame>>,
        id3_offset: Option<u64>,
    ) -> Result<Self> {
        if !(1..=MAX_DFF_DST_CHANNELS).contains(&channels) {
            return Err(Error::Audio(format!(
                "DSDIFF: unsupported DST channel count {channels}"
            )));
        }
        let channel_layout = if channels > 2 {
            Some(
                dff_channel_layout(channel_ids)
                    .map_err(|message| Error::Audio(format!("DSDIFF: {message}")))?,
            )
        } else {
            None
        };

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
            channel_layout,
        })
    }

    /// The uncompressed branch: one `DSD ` chunk that every channel divides
    /// evenly, which is what makes `bytes_per_channel` a whole number.
    fn from_pcm(
        sample_rate: u32,
        channels: usize,
        compression: DffCompression,
        channel_ids: &[[u8; 4]],
        data: Option<(u64, u64)>,
        id3_offset: Option<u64>,
    ) -> Result<Self> {
        if !(1..=MAX_DFF_CHANNELS).contains(&channels) {
            return Err(Error::Audio(format!(
                "DSDIFF: unsupported channel count {channels}"
            )));
        }
        let channel_layout = if channels > 2 {
            Some(
                dff_channel_layout(channel_ids)
                    .map_err(|message| Error::Audio(format!("DSDIFF: {message}")))?,
            )
        } else {
            None
        };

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
            channel_layout,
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

/// Chunk fields collected while walking the DSDIFF container.
struct DffChunks {
    props: Option<(u32, usize, DffCompression, Vec<[u8; 4]>)>,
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

pub(super) fn check_dsd_rate(sample_rate: u32) -> Result<()> {
    if DSD_RATES.contains(&sample_rate) {
        return Ok(());
    }

    Err(Error::Audio(format!(
        "DSDIFF: unsupported DSD rate {sample_rate}"
    )))
}

/// Adds a file-supplied chunk length to an offset.
///
/// Both values come straight out of the container, so a forged `size` of
/// `u64::MAX` must be an error rather than an overflow (which wraps to a small
/// offset in release builds and can turn the chunk walk into a loop).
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
) -> Result<(u32, usize, DffCompression, Vec<[u8; 4]>)> {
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

    match (fields.sample_rate, fields.channels, fields.channel_ids) {
        (Some(rate), Some(count), Some(ids)) => Ok((rate, count, fields.compression, ids)),
        _ => Err(Error::Audio("DSDIFF: PROP lacks FS or CHNL".into())),
    }
}

/// The three sound property fields this decoder uses, in the order they are
/// filled while walking the sub-chunks.
#[derive(Default)]
struct PropFields {
    sample_rate: Option<u32>,
    channels: Option<usize>,
    channel_ids: Option<Vec<[u8; 4]>>,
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
                if self.channels.is_some() {
                    return Err(Error::Audio("DSDIFF: duplicate CHNL chunk".into()));
                }
                let count = u16::from_be_bytes(read_be(file, at)?) as usize;
                if count == 0 || count > MAX_DFF_CHANNELS {
                    return Err(Error::Audio(format!(
                        "DSDIFF: unsupported channel count {count}"
                    )));
                }
                let expected = 2 + 4 * count;
                if length != expected as u64 {
                    return Err(Error::Audio(format!(
                        "DSDIFF: CHNL length {length} does not match {count} channel IDs"
                    )));
                }
                let mut raw = vec![0u8; 4 * count];
                file.seek(SeekFrom::Start(at + 2))?;
                file.read_exact(&mut raw)?;
                let ids = raw.as_chunks::<4>().0.to_vec();
                self.channels = Some(count);
                self.channel_ids = Some(ids);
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
