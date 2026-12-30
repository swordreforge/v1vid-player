use std::fs;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::model::Track;
use crate::references::ReferenceState;
use crate::references::TrackReference;

use super::error::ErrorCode;
use super::identity::OpenFile;
use super::job::{CancelFlag, StreamLimits, stream_chunks, verify_file_unchanged};
use super::source::{SourceProvenance, resolve_track};
use super::strict::{AudioChunk, CodecKind, ContainerKind, FlacSpanMode, FrameSpan, StrictReader};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let index = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "v1vid-audio-test-{name}-{}-{index}",
            std::process::id()
        ));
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

fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn build_wav(channels: u16, rate: u32, bits: u16, planes: &[Vec<i32>]) -> Vec<u8> {
    assert_eq!(usize::from(channels), planes.len());
    let frames = planes[0].len();
    let block_align = (bits / 8) * channels;
    let mut data = Vec::with_capacity(frames * usize::from(block_align));
    for frame in 0..frames {
        for plane in planes {
            let value = plane[frame];
            match bits {
                16 => data.extend_from_slice(&(value as i16).to_le_bytes()),
                24 => {
                    let raw = value.to_le_bytes();
                    data.extend_from_slice(&raw[..3]);
                }
                _ => unreachable!(),
            }
        }
    }
    let mut fmt = Vec::new();
    fmt.extend_from_slice(&1u16.to_le_bytes());
    fmt.extend_from_slice(&channels.to_le_bytes());
    fmt.extend_from_slice(&rate.to_le_bytes());
    fmt.extend_from_slice(&(rate * u32::from(block_align)).to_le_bytes());
    fmt.extend_from_slice(&block_align.to_le_bytes());
    fmt.extend_from_slice(&bits.to_le_bytes());
    riff_wave(&[(b"fmt ", fmt.as_slice()), (b"data", data.as_slice())])
}

fn write_wav(path: &Path, channels: u16, rate: u32, bits: u16, planes: &[Vec<i32>]) -> Vec<u8> {
    let bytes = build_wav(channels, rate, bits, planes);
    fs::write(path, &bytes).unwrap();
    bytes
}

fn riff_wave(chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
    let mut body = Vec::new();
    for (id, payload) in chunks {
        body.extend_from_slice(*id);
        body.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        body.extend_from_slice(payload);
        if payload.len() & 1 != 0 {
            body.push(0);
        }
    }
    let mut bytes = Vec::with_capacity(12 + body.len());
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(4 + body.len() as u32).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(&body);
    bytes
}

fn fmt_chunk(channels: u16, rate: u32, bits: u16) -> Vec<u8> {
    let block_align = (bits / 8) * channels;
    let mut fmt = Vec::new();
    fmt.extend_from_slice(&1u16.to_le_bytes());
    fmt.extend_from_slice(&channels.to_le_bytes());
    fmt.extend_from_slice(&rate.to_le_bytes());
    fmt.extend_from_slice(&(rate * u32::from(block_align)).to_le_bytes());
    fmt.extend_from_slice(&block_align.to_le_bytes());
    fmt.extend_from_slice(&bits.to_le_bytes());
    fmt
}

fn fmt_chunk_with_tag(channels: u16, rate: u32, bits: u16, tag: u16) -> Vec<u8> {
    let block_align = (bits / 8) * channels;
    let mut fmt = Vec::new();
    fmt.extend_from_slice(&tag.to_le_bytes());
    fmt.extend_from_slice(&channels.to_le_bytes());
    fmt.extend_from_slice(&rate.to_le_bytes());
    fmt.extend_from_slice(&(rate * u32::from(block_align)).to_le_bytes());
    fmt.extend_from_slice(&block_align.to_le_bytes());
    fmt.extend_from_slice(&bits.to_le_bytes());
    fmt
}

fn integer_bytes(planes: &[Vec<i32>], bits: u16, big_endian: bool) -> Vec<u8> {
    let frames = planes[0].len();
    let bytes_per = usize::from(bits / 8);
    let mut out = Vec::with_capacity(frames * planes.len() * bytes_per);
    for frame in 0..frames {
        for plane in planes {
            let value = plane[frame];
            match (bits, big_endian) {
                (16, true) => out.extend_from_slice(&(value as i16).to_be_bytes()),
                (16, false) => out.extend_from_slice(&(value as i16).to_le_bytes()),
                (24, true) => {
                    let raw = (value as u32).to_be_bytes();
                    out.extend_from_slice(&raw[1..4]);
                }
                (24, false) => {
                    let raw = (value as u32).to_le_bytes();
                    out.extend_from_slice(&raw[0..3]);
                }
                (32, true) => out.extend_from_slice(&value.to_be_bytes()),
                (32, false) => out.extend_from_slice(&value.to_le_bytes()),
                _ => unreachable!(),
            }
        }
    }
    out
}

fn build_rf64_wav(channels: u16, rate: u32, bits: u16, data: &[u8]) -> Vec<u8> {
    let fmt = fmt_chunk_with_tag(channels, rate, bits, 1);
    let block_align = usize::from((bits / 8) * channels);
    let frames = (data.len() / block_align) as u64;
    let mut chunks = Vec::new();
    chunks.extend_from_slice(b"ds64");
    chunks.extend_from_slice(&28u32.to_le_bytes());
    let ds64_offset = chunks.len();
    chunks.extend_from_slice(&[0u8; 28]);
    chunks.extend_from_slice(b"fmt ");
    chunks.extend_from_slice(&(fmt.len() as u32).to_le_bytes());
    chunks.extend_from_slice(&fmt);
    chunks.extend_from_slice(b"data");
    chunks.extend_from_slice(&u32::MAX.to_le_bytes());
    chunks.extend_from_slice(data);
    if data.len() & 1 != 0 {
        chunks.push(0);
    }
    let riff_size = 4u64 + chunks.len() as u64;
    chunks[ds64_offset..ds64_offset + 8].copy_from_slice(&riff_size.to_le_bytes());
    chunks[ds64_offset + 8..ds64_offset + 16].copy_from_slice(&(data.len() as u64).to_le_bytes());
    chunks[ds64_offset + 16..ds64_offset + 24].copy_from_slice(&frames.to_le_bytes());
    chunks[ds64_offset + 24..ds64_offset + 28].copy_from_slice(&0u32.to_le_bytes());
    let mut out = Vec::new();
    out.extend_from_slice(b"RF64");
    out.extend_from_slice(&u32::MAX.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(&chunks);
    out
}

const W64_RIFF_GUID_TEST: [u8; 16] = [
    0x72, 0x69, 0x66, 0x66, 0x2e, 0x91, 0xcf, 0x11, 0xa5, 0xd6, 0x28, 0xdb, 0x04, 0xc1, 0x00, 0x00,
];
const W64_WAVE_GUID_TEST: [u8; 16] = [
    0x77, 0x61, 0x76, 0x65, 0xf3, 0xac, 0xd3, 0x11, 0x8c, 0xd1, 0x00, 0xc0, 0x4f, 0x8e, 0xdb, 0x8a,
];
const W64_FMT_GUID_TEST: [u8; 16] = [
    0x66, 0x6d, 0x74, 0x20, 0xf3, 0xac, 0xd3, 0x11, 0x8c, 0xd1, 0x00, 0xc0, 0x4f, 0x8e, 0xdb, 0x8a,
];
const W64_DATA_GUID_TEST: [u8; 16] = [
    0x64, 0x61, 0x74, 0x61, 0xf3, 0xac, 0xd3, 0x11, 0x8c, 0xd1, 0x00, 0xc0, 0x4f, 0x8e, 0xdb, 0x8a,
];

fn build_w64(chunks: &[([u8; 16], &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&W64_RIFF_GUID_TEST);
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&W64_WAVE_GUID_TEST);
    for (guid, payload) in chunks {
        let chunk_size = 24u64 + payload.len() as u64;
        out.extend_from_slice(guid);
        out.extend_from_slice(&chunk_size.to_le_bytes());
        out.extend_from_slice(payload);
        while out.len() % 8 != 0 {
            out.push(0);
        }
    }
    let total = out.len() as u64;
    out[16..24].copy_from_slice(&total.to_le_bytes());
    out
}

fn extended80(rate: u32) -> [u8; 10] {
    let leading = 31 - rate.leading_zeros();
    let exponent = 16_383 + leading;
    let mantissa = u64::from(rate) << (63 - leading);
    let mut out = [0u8; 10];
    out[0..2].copy_from_slice(&(exponent as u16).to_be_bytes());
    out[2..10].copy_from_slice(&mantissa.to_be_bytes());
    out
}

fn push_aiff_chunk(out: &mut Vec<u8>, id: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(id);
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    if payload.len() & 1 != 0 {
        out.push(0);
    }
}

fn build_aiff(
    aifc_compression: Option<[u8; 4]>,
    channels: u16,
    rate: u32,
    bits: u16,
    frames: u32,
    sound: &[u8],
) -> Vec<u8> {
    let is_aifc = aifc_compression.is_some();
    let mut chunks = Vec::new();
    if is_aifc {
        push_aiff_chunk(&mut chunks, b"FVER", &0xA280_5140u32.to_be_bytes());
    }
    let mut comm = Vec::new();
    comm.extend_from_slice(&channels.to_be_bytes());
    comm.extend_from_slice(&frames.to_be_bytes());
    comm.extend_from_slice(&bits.to_be_bytes());
    comm.extend_from_slice(&extended80(rate));
    if let Some(compression) = aifc_compression {
        comm.extend_from_slice(&compression);
        comm.extend_from_slice(&[0, 0]); // empty compressionName pstring + pad
    }
    push_aiff_chunk(&mut chunks, b"COMM", &comm);
    let mut ssnd = Vec::new();
    ssnd.extend_from_slice(&0u32.to_be_bytes());
    ssnd.extend_from_slice(&0u32.to_be_bytes());
    ssnd.extend_from_slice(sound);
    push_aiff_chunk(&mut chunks, b"SSND", &ssnd);
    let mut body = Vec::new();
    body.extend_from_slice(if is_aifc { b"AIFC" } else { b"AIFF" });
    body.extend_from_slice(&chunks);
    let mut out = Vec::new();
    out.extend_from_slice(b"FORM");
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(&body);
    out
}

fn build_dsf(channels: u16, rate: u32, block_size: u32, planes: &[Vec<bool>]) -> Vec<u8> {
    assert_eq!(usize::from(channels), planes.len());
    let sample_bits = planes[0].len();

    let block_bits = usize::try_from(block_size).unwrap() * 8;
    let blocks = sample_bits.div_ceil(block_bits).max(1);
    let mut data = Vec::with_capacity(blocks * usize::from(channels) * block_size as usize);
    for block in 0..blocks {
        for plane in planes {
            let start = block * block_bits;
            let mut raw = vec![0u8; block_size as usize];
            for (byte_index, byte) in raw.iter_mut().enumerate() {
                for bit in 0..8 {
                    let index = start + byte_index * 8 + bit;
                    if index < plane.len() && plane[index] {
                        *byte |= 1 << bit;
                    }
                }
            }
            data.extend_from_slice(&raw);
        }
    }
    let data_size = data.len() as u64;
    let file_size = 92 + data_size;
    let mut out = Vec::with_capacity(file_size as usize);
    out.extend_from_slice(b"DSD ");
    out.extend_from_slice(&28u64.to_le_bytes());
    out.extend_from_slice(&file_size.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&52u64.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    let channel_type: u32 = match channels {
        1 => 1,
        2 => 2,
        3 => 3,
        4 => 4,
        5 => 6,
        6 => 7,
        _ => panic!("unsupported DSF test channel count {channels}"),
    };
    out.extend_from_slice(&channel_type.to_le_bytes());
    out.extend_from_slice(&u32::from(channels).to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&(sample_bits as u64).to_le_bytes());
    out.extend_from_slice(&block_size.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_size.to_le_bytes());
    out.extend_from_slice(&data);
    out
}

fn dff_chunk_bytes(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + payload.len() + (payload.len() & 1));
    out.extend_from_slice(id);
    out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    out.extend_from_slice(payload);
    if payload.len() & 1 != 0 {
        out.push(0);
    }
    out
}

fn dff_channel_ids(channels: u16) -> Vec<[u8; 4]> {
    match channels {
        1 => vec![*b"SLFT"],
        2 => vec![*b"SLFT", *b"SRGT"],
        3 => vec![*b"MLFT", *b"MRGT", *b"C   "],
        4 => vec![*b"MLFT", *b"MRGT", *b"LS  ", *b"RS  "],
        5 => vec![*b"MLFT", *b"MRGT", *b"C   ", *b"LS  ", *b"RS  "],
        6 => vec![*b"MLFT", *b"MRGT", *b"C   ", *b"LFE ", *b"LS  ", *b"RS  "],
        _ => panic!("unsupported DSDIFF test channel count {channels}"),
    }
}

fn dff_prop_payload(rate: u32, channels: u16, compression: Option<&[u8; 4]>) -> Vec<u8> {
    let mut payload = b"SND ".to_vec();
    payload.extend(dff_chunk_bytes(b"FS  ", &rate.to_be_bytes()));
    let mut channel_info = Vec::new();
    channel_info.extend_from_slice(&channels.to_be_bytes());
    for id in dff_channel_ids(channels) {
        channel_info.extend_from_slice(&id);
    }
    payload.extend(dff_chunk_bytes(b"CHNL", &channel_info));
    if let Some(tag) = compression {
        payload.extend(dff_chunk_bytes(b"CMPR", tag));
    }
    payload
}

fn build_dff_chunks(chunks: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut body = b"DSD ".to_vec();
    for (id, payload) in chunks {
        body.extend(dff_chunk_bytes(id, payload));
    }
    let mut out = Vec::with_capacity(12 + body.len());
    out.extend_from_slice(b"FRM8");
    out.extend_from_slice(&(body.len() as u64).to_be_bytes());
    out.extend_from_slice(&body);
    out
}

fn build_dff_raw(channels: u16, rate: u32, planes: &[Vec<bool>]) -> Vec<u8> {
    assert_eq!(usize::from(channels), planes.len());
    let bits = planes[0].len();
    assert!(bits % 8 == 0);
    let bytes = bits / 8;
    let mut data = vec![0u8; bytes * usize::from(channels)];
    for byte_index in 0..bytes {
        for (channel, plane) in planes.iter().enumerate() {
            let mut byte = 0u8;
            for bit in 0..8 {
                if plane[byte_index * 8 + bit] {
                    byte |= 0x80 >> bit;
                }
            }
            data[byte_index * usize::from(channels) + channel] = byte;
        }
    }
    build_dff_chunks(&[
        (b"FVER", 0x0105_0000u32.to_be_bytes().to_vec()),
        (b"PROP", dff_prop_payload(rate, channels, Some(b"DSD "))),
        (b"DSD ", data),
    ])
}

fn dsd_bits(channels: usize, bits: usize, seed: u64) -> Vec<Vec<bool>> {
    (0..channels)
        .map(|channel| {
            let mut state = seed ^ (channel as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            (0..bits)
                .map(|_| {
                    state = state
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    (state >> 63) != 0
                })
                .collect()
        })
        .collect()
}

fn read_all_dsd(mut reader: StrictReader) -> super::Result<(Vec<Vec<bool>>, usize)> {
    let channels = usize::from(reader.probe().channels);
    let mut output = vec![Vec::new(); channels];
    let mut chunks = 0usize;
    while let Some(chunk) = reader.next_chunk()? {
        assert_eq!(chunk.channel_count(), channels);
        assert_eq!(chunk.sample_format(), super::SampleFormat::Dsd);
        let bits = chunk.frames();
        let planes = chunk.dsd_channels().expect("DSD chunk planes");
        for (channel, plane) in planes.iter().enumerate() {
            output[channel].reserve(bits);
            for index in 0..bits {
                output[channel].push(plane[index / 8] & (0x80 >> (index % 8)) != 0);
            }
        }
        chunks += 1;
    }
    Ok((output, chunks))
}

fn bits_to_byte(bits: &[bool]) -> u8 {
    let mut byte = 0u8;
    for (index, &bit) in bits.iter().enumerate() {
        if bit {
            byte |= 0x80 >> index;
        }
    }
    byte
}

fn dsd_interleaved_fnv(planes: &[Vec<bool>]) -> u64 {
    assert!(!planes.is_empty());
    let bytes_per_channel = planes[0].len() / 8;
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte_index in 0..bytes_per_channel {
        for plane in planes {
            let byte = bits_to_byte(&plane[byte_index * 8..byte_index * 8 + 8]);
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(1_099_511_628_211);
        }
    }
    hash
}

fn find_bytes(haystack: &[u8], needle: &[u8], from: usize) -> usize {
    haystack[from..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|position| position + from)
        .expect("needle present")
}

fn ogg_page_crc(page: &mut [u8]) {
    page[22..26].fill(0);
    let mut crc = 0u32;
    for &byte in page.iter() {
        crc ^= u32::from(byte) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ 0x04C1_1DB7
            } else {
                crc << 1
            };
        }
    }
    page[22..26].copy_from_slice(&crc.to_le_bytes());
}

/// Builds a longer Ogg Opus stream by repeating the full-second audio pages
/// of the checked-in fixture and keeping the original EOS tail page. This is
/// only used to exercise multi-range (>48 s) quick collection in tests.
fn build_long_opus(bytes: &[u8], copies: usize) -> Vec<u8> {
    let mut pages = Vec::new();
    let mut position = 0usize;
    while position < bytes.len() {
        assert_eq!(&bytes[position..position + 4], b"OggS");
        let segments = usize::from(bytes[position + 26]);
        let table = &bytes[position + 27..position + 27 + segments];
        let length = 27 + segments + table.iter().map(|&value| usize::from(value)).sum::<usize>();
        pages.push(&bytes[position..position + length]);
        position += length;
    }
    assert!(pages.len() >= 4);
    let header = &pages[..2];
    let block = &pages[2..pages.len() - 1];
    let tail = pages[pages.len() - 1];
    let block_duration = u64::from_le_bytes(block.last().unwrap()[6..14].try_into().unwrap());
    let tail_granule = u64::from_le_bytes(tail[6..14].try_into().unwrap());
    let tail_relative = tail_granule - block_duration;

    let mut output = Vec::with_capacity(bytes.len() * copies);
    for page in header {
        output.extend_from_slice(page);
    }
    let mut sequence = 2u32;
    for copy in 0..copies {
        let offset = copy as u64 * block_duration;
        for page in block {
            let mut page = page.to_vec();
            let granule = u64::from_le_bytes(page[6..14].try_into().unwrap());
            page[6..14].copy_from_slice(&(granule + offset).to_le_bytes());
            page[18..22].copy_from_slice(&sequence.to_le_bytes());
            sequence += 1;
            ogg_page_crc(&mut page);
            output.extend_from_slice(&page);
        }
    }
    let mut page = tail.to_vec();
    page[6..14].copy_from_slice(&(tail_relative + copies as u64 * block_duration).to_le_bytes());
    page[18..22].copy_from_slice(&sequence.to_le_bytes());
    ogg_page_crc(&mut page);
    output.extend_from_slice(&page);
    output
}

fn id3v2_prefix(version: u8, footer: bool, payload_len: usize) -> Vec<u8> {
    assert!(matches!(version, 2..=4));
    assert!(!footer || version == 4);
    let size = payload_len as u32;
    let mut prefix = Vec::with_capacity(10 + payload_len + if footer { 10 } else { 0 });
    prefix.extend_from_slice(b"ID3");
    prefix.push(version);
    prefix.push(0);
    prefix.push(if footer { 0x10 } else { 0 });
    prefix.extend_from_slice(&[
        ((size >> 21) & 0x7f) as u8,
        ((size >> 14) & 0x7f) as u8,
        ((size >> 7) & 0x7f) as u8,
        (size & 0x7f) as u8,
    ]);
    prefix.resize(10 + payload_len, 0x5a);
    if footer {
        prefix.extend_from_slice(b"3DI");
        prefix.push(version);
        prefix.push(0);
        prefix.push(0x10);
        prefix.extend_from_slice(&[
            ((size >> 21) & 0x7f) as u8,
            ((size >> 14) & 0x7f) as u8,
            ((size >> 7) & 0x7f) as u8,
            (size & 0x7f) as u8,
        ]);
    }
    prefix
}

fn flac_streaminfo_word(bytes: &[u8]) -> u32 {
    u32::from_be_bytes(bytes[18..22].try_into().unwrap())
}

fn set_flac_streaminfo_word(bytes: &mut [u8], word: u32) {
    bytes[18..22].copy_from_slice(&word.to_be_bytes());
}

fn read_all(mut reader: StrictReader) -> super::Result<(Vec<Vec<i32>>, usize)> {
    let channels = usize::from(reader.probe().channels);
    let mut output = vec![Vec::new(); channels];
    let mut chunks = 0usize;
    while let Some(chunk) = reader.next_chunk()? {
        assert_eq!(chunk.channel_count(), channels);
        let integer_channels = chunk
            .integer_channels()
            .expect("read_all expects integer sample chunks");
        for (index, channel) in integer_channels.iter().enumerate() {
            output[index].extend_from_slice(channel);
        }
        chunks += 1;
    }
    Ok((output, chunks))
}

fn read_all_float(mut reader: StrictReader) -> super::Result<(Vec<Vec<f64>>, usize)> {
    let channels = usize::from(reader.probe().channels);
    let mut output = vec![Vec::new(); channels];
    let mut chunks = 0usize;
    while let Some(chunk) = reader.next_chunk()? {
        assert_eq!(chunk.channel_count(), channels);
        let float_channels = chunk
            .float_channels()
            .expect("read_all_float expects float sample chunks");
        for (index, channel) in float_channels.iter().enumerate() {
            output[index].extend_from_slice(channel);
        }
        chunks += 1;
    }
    Ok((output, chunks))
}

fn flac_audio_offset(bytes: &[u8]) -> usize {
    assert_eq!(&bytes[..4], b"fLaC");
    let mut position = 4usize;
    loop {
        let header = &bytes[position..position + 4];
        let last = header[0] & 0x80 != 0;
        let length =
            usize::from(header[1]) << 16 | usize::from(header[2]) << 8 | usize::from(header[3]);
        position += 4 + length;
        if last {
            return position;
        }
    }
}

fn flac_streaminfo_payload_range(bytes: &[u8]) -> std::ops::Range<usize> {
    let audio_offset = flac_audio_offset(bytes);
    assert!(audio_offset >= 4 + 4 + 34);
    assert_eq!(bytes[4] & 0x7f, 0);
    assert_eq!(&bytes[5..8], &[0, 0, 34]);
    8..42
}

fn flac_crc8(bytes: &[u8]) -> u8 {
    let mut crc = 0u8;
    for &byte in bytes {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 {
                (crc << 1) ^ 0x07
            } else {
                crc << 1
            };
        }
    }
    crc
}

fn second_flac_frame_offset(bytes: &[u8]) -> usize {
    let audio_offset = flac_audio_offset(bytes);
    let first = (audio_offset..bytes.len() - 1)
        .find(|&index| bytes[index] == 0xff && bytes[index + 1] & 0xfc == 0xf8)
        .unwrap();
    assert_eq!(first, audio_offset);
    (first + 2..bytes.len() - 1)
        .find(|&index| bytes[index] == 0xff && bytes[index + 1] & 0xfc == 0xf8)
        .unwrap()
}

#[test]
fn wav_16bit_probe_stream_and_span() {
    let temp = TempDir::new("wav16");
    let path = temp.path().join("stereo.wav");
    let frames = 1000usize;
    let left: Vec<i32> = (0..frames).map(|index| (index as i32 - 500) * 20).collect();
    let right: Vec<i32> = (0..frames)
        .map(|index| 30_000 - index as i32 * 10)
        .collect();
    write_wav(&path, 2, 48_000, 16, &[left.clone(), right.clone()]);

    let reader =
        StrictReader::open_file(OpenFile::open_read_only(&path).unwrap(), None, 128).unwrap();
    let probe = reader.probe().clone();
    assert_eq!(probe.container, ContainerKind::Wav);
    assert_eq!(probe.codec, CodecKind::PcmInteger);
    assert_eq!(probe.sample_rate, 48_000);
    assert_eq!(probe.channels, 2);
    assert_eq!(probe.bits_per_sample, 16);
    assert_eq!(probe.total_frames, frames as u64);
    assert_eq!(probe.span, None);
    assert_eq!(probe.source_frames, frames as u64);
    let (decoded, chunks) = read_all(reader).unwrap();
    assert_eq!(chunks, 8);
    assert_eq!(decoded[0], left);
    assert_eq!(decoded[1], right);

    let span_reader = StrictReader::open_file(
        OpenFile::open_read_only(&path).unwrap(),
        Some((10, 20)),
        128,
    )
    .unwrap();
    assert_eq!(
        span_reader.probe().span,
        Some(FrameSpan {
            start_frame: 480,
            end_frame: 960
        })
    );
    assert_eq!(span_reader.probe().source_frames, 480);
    let (span_decoded, _) = read_all(span_reader).unwrap();
    assert_eq!(span_decoded[0], left[480..960]);
    assert_eq!(span_decoded[1], right[480..960]);

    let normalized = AudioChunk::new(vec![vec![-32768, 32767]]).unwrap();
    assert_eq!(normalized.to_normalized_f64(16).unwrap()[0][0], -1.0);
    assert_eq!(
        normalized.to_normalized_f64(16).unwrap()[0][1],
        32767.0 / 32768.0
    );
}

#[test]
fn wav_24bit_sign_extension_and_rejections() {
    let temp = TempDir::new("wav24");
    let path = temp.path().join("mono24.wav");
    let values = vec![-8_388_608, -1, 0, 1, 8_388_607];
    let bytes = write_wav(&path, 1, 96_000, 24, std::slice::from_ref(&values));
    let reader =
        StrictReader::open_file(OpenFile::open_read_only(&path).unwrap(), None, 128).unwrap();
    assert_eq!(reader.probe().bits_per_sample, 24);
    let (decoded, _) = read_all(reader).unwrap();
    assert_eq!(decoded[0], values);

    let float_path = temp.path().join("float.wav");
    let mut float_bytes = bytes.clone();
    float_bytes[20..22].copy_from_slice(&3u16.to_le_bytes());
    fs::write(&float_path, &float_bytes).unwrap();
    assert_eq!(
        StrictReader::open(&float_path).unwrap_err().code(),
        ErrorCode::UnsupportedSampleFormat
    );

    let multichannel_path = temp.path().join("multichannel.wav");
    let mut multichannel = bytes.clone();
    multichannel[22..24].copy_from_slice(&9u16.to_le_bytes());
    fs::write(&multichannel_path, &multichannel).unwrap();
    assert_eq!(
        StrictReader::open(&multichannel_path).unwrap_err().code(),
        ErrorCode::UnsupportedSampleFormat
    );

    let bad_align_path = temp.path().join("bad-align.wav");
    let mut bad_align = bytes.clone();
    bad_align[32..34].copy_from_slice(&1u16.to_le_bytes());
    fs::write(&bad_align_path, &bad_align).unwrap();
    assert_eq!(
        StrictReader::open(&bad_align_path).unwrap_err().code(),
        ErrorCode::SpecMismatch
    );

    let bad_rate_path = temp.path().join("bad-rate.wav");
    let mut bad_rate = bytes.clone();
    bad_rate[24..28].copy_from_slice(&12_345u32.to_le_bytes());
    bad_rate[28..32].copy_from_slice(&(12_345u32 * 3).to_le_bytes());
    fs::write(&bad_rate_path, &bad_rate).unwrap();
    assert_eq!(
        StrictReader::open(&bad_rate_path).unwrap_err().code(),
        ErrorCode::UnsupportedSampleRate
    );

    let truncated_path = temp.path().join("truncated.wav");
    fs::write(&truncated_path, &bytes[..bytes.len() - 1]).unwrap();
    assert_eq!(
        StrictReader::open(&truncated_path).unwrap_err().code(),
        ErrorCode::Truncated
    );

    let unaligned_path = temp.path().join("unaligned.wav");
    let mut unaligned = bytes.clone();
    unaligned[4..8].copy_from_slice(&(36u32 + 5).to_le_bytes());
    unaligned[40..44].copy_from_slice(&5u32.to_le_bytes());
    fs::write(&unaligned_path, &unaligned).unwrap();
    assert_eq!(
        StrictReader::open(&unaligned_path).unwrap_err().code(),
        ErrorCode::InvalidMetadata
    );

    assert_eq!(
        StrictReader::open_file(
            OpenFile::open_read_only(&path).unwrap(),
            Some((0, 1000)),
            128
        )
        .unwrap_err()
        .code(),
        ErrorCode::CueSpanInvalid
    );
    assert_eq!(
        StrictReader::open_file(
            OpenFile::open_read_only(&path).unwrap(),
            Some((10, 10)),
            128
        )
        .unwrap_err()
        .code(),
        ErrorCode::CueSpanInvalid
    );
}

#[test]
fn wav_rejects_malformed_headers_metadata_and_limits() {
    let temp = TempDir::new("wav-malformed");
    let fmt = fmt_chunk(1, 48_000, 16);
    let data = [0u8; 8];

    let no_fmt = riff_wave(&[(b"data", &data)]);
    fs::write(temp.path().join("no-fmt.wav"), no_fmt).unwrap();
    assert_eq!(
        StrictReader::open(&temp.path().join("no-fmt.wav"))
            .unwrap_err()
            .code(),
        ErrorCode::InvalidMetadata
    );

    let no_data = riff_wave(&[(b"fmt ", &fmt)]);
    fs::write(temp.path().join("no-data.wav"), no_data).unwrap();
    assert_eq!(
        StrictReader::open(&temp.path().join("no-data.wav"))
            .unwrap_err()
            .code(),
        ErrorCode::InvalidMetadata
    );

    let zero_data = riff_wave(&[(b"fmt ", &fmt), (b"data", &[])]);
    fs::write(temp.path().join("zero-data.wav"), zero_data).unwrap();
    assert_eq!(
        StrictReader::open(&temp.path().join("zero-data.wav"))
            .unwrap_err()
            .code(),
        ErrorCode::InvalidMetadata
    );

    let duplicate_fmt = riff_wave(&[(b"fmt ", &fmt), (b"fmt ", &fmt), (b"data", &data)]);
    fs::write(temp.path().join("duplicate-fmt.wav"), duplicate_fmt).unwrap();
    assert_eq!(
        StrictReader::open(&temp.path().join("duplicate-fmt.wav"))
            .unwrap_err()
            .code(),
        ErrorCode::InvalidMetadata
    );

    let mut bad_rate_fmt = fmt.clone();
    bad_rate_fmt[8..12].copy_from_slice(&(48_000u32 * 2 + 1).to_le_bytes());
    let bad_byte_rate = riff_wave(&[(b"fmt ", &bad_rate_fmt), (b"data", &data)]);
    fs::write(temp.path().join("bad-byte-rate.wav"), bad_byte_rate).unwrap();
    assert_eq!(
        StrictReader::open(&temp.path().join("bad-byte-rate.wav"))
            .unwrap_err()
            .code(),
        ErrorCode::SpecMismatch
    );

    let mut short_fmt = vec![0u8; 15];
    short_fmt.copy_from_slice(&fmt[..15]);
    let short_fmt_wav = riff_wave(&[(b"fmt ", &short_fmt), (b"data", &data)]);
    fs::write(temp.path().join("short-fmt.wav"), short_fmt_wav).unwrap();
    assert_eq!(
        StrictReader::open(&temp.path().join("short-fmt.wav"))
            .unwrap_err()
            .code(),
        ErrorCode::InvalidMetadata
    );

    let mut huge_fmt = vec![0u8; 4097];
    huge_fmt[..16].copy_from_slice(&fmt);
    let huge_fmt_wav = riff_wave(&[(b"fmt ", &huge_fmt), (b"data", &data)]);
    fs::write(temp.path().join("huge-fmt.wav"), huge_fmt_wav).unwrap();
    assert_eq!(
        StrictReader::open(&temp.path().join("huge-fmt.wav"))
            .unwrap_err()
            .code(),
        ErrorCode::InvalidMetadata
    );

    let mut truncated_chunk_header = build_wav(1, 48_000, 16, &[vec![0, 1, 2, 3]]);
    truncated_chunk_header.extend_from_slice(b"LIST");
    let riff_size = u32::from_le_bytes(truncated_chunk_header[4..8].try_into().unwrap()) + 4;
    truncated_chunk_header[4..8].copy_from_slice(&riff_size.to_le_bytes());
    fs::write(
        temp.path().join("truncated-chunk.wav"),
        truncated_chunk_header,
    )
    .unwrap();
    assert_eq!(
        StrictReader::open(&temp.path().join("truncated-chunk.wav"))
            .unwrap_err()
            .code(),
        ErrorCode::Truncated
    );

    let mut chunk_past_riff = build_wav(1, 48_000, 16, &[vec![0, 1, 2, 3]]);
    chunk_past_riff[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
    fs::write(temp.path().join("chunk-past-riff.wav"), chunk_past_riff).unwrap();
    assert_eq!(
        StrictReader::open(&temp.path().join("chunk-past-riff.wav"))
            .unwrap_err()
            .code(),
        ErrorCode::Truncated
    );

    let tiny_riff = b"RIFF\0\0\0\0WAVE".to_vec();
    fs::write(temp.path().join("tiny-riff.wav"), tiny_riff).unwrap();
    assert_eq!(
        StrictReader::open(&temp.path().join("tiny-riff.wav"))
            .unwrap_err()
            .code(),
        ErrorCode::InvalidMetadata
    );

    let unsupported_bits = fmt_chunk(1, 48_000, 8);
    let unsupported_bits_wav = riff_wave(&[(b"fmt ", &unsupported_bits), (b"data", &data)]);
    fs::write(temp.path().join("8bit.wav"), unsupported_bits_wav).unwrap();
    assert_eq!(
        StrictReader::open(&temp.path().join("8bit.wav"))
            .unwrap_err()
            .code(),
        ErrorCode::UnsupportedSampleFormat
    );

    let odd_junk = riff_wave(&[
        (b"JUNK", &[1, 2, 3]),
        (b"fmt ", &fmt),
        (b"data", &[0, 0, 1, 0, 2, 0, 3, 0]),
    ]);
    let odd_junk_path = temp.path().join("odd-junk.wav");
    fs::write(&odd_junk_path, odd_junk).unwrap();
    let reader = StrictReader::open(&odd_junk_path).unwrap();
    let (decoded, _) = read_all(reader).unwrap();
    assert_eq!(decoded[0], vec![0, 1, 2, 3]);

    let empty: &[u8] = &[];
    let many_chunks = vec![(b"JUNK", empty); 4097];
    let many_chunks_wav = riff_wave(&many_chunks);
    fs::write(temp.path().join("many-chunks.wav"), many_chunks_wav).unwrap();
    assert_eq!(
        StrictReader::open(&temp.path().join("many-chunks.wav"))
            .unwrap_err()
            .code(),
        ErrorCode::LimitExceeded
    );
}

#[test]
fn wav_extensible_pcm_and_duplicate_data_rejected() {
    let temp = TempDir::new("wav-extensible");
    let path = temp.path().join("extensible24.wav");
    let values = vec![-100i32, 0, 100];
    let data: Vec<u8> = values
        .iter()
        .flat_map(|value| {
            let raw = value.to_le_bytes();
            [raw[0], raw[1], raw[2]]
        })
        .collect();
    let mut fmt = Vec::new();
    fmt.extend_from_slice(&0xFFFEu16.to_le_bytes());
    fmt.extend_from_slice(&1u16.to_le_bytes());
    fmt.extend_from_slice(&48_000u32.to_le_bytes());
    fmt.extend_from_slice(&(48_000u32 * 3).to_le_bytes());
    fmt.extend_from_slice(&3u16.to_le_bytes());
    fmt.extend_from_slice(&24u16.to_le_bytes());
    fmt.extend_from_slice(&22u16.to_le_bytes());
    fmt.extend_from_slice(&24u16.to_le_bytes());
    fmt.extend_from_slice(&4u32.to_le_bytes());
    fmt.extend_from_slice(&[
        0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b,
        0x71,
    ]);
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    let riff_size = 4 + 8 + fmt.len() as u32 + 8 + data.len() as u32;
    wav.extend_from_slice(&riff_size.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&(fmt.len() as u32).to_le_bytes());
    wav.extend_from_slice(&fmt);
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
    wav.extend_from_slice(&data);
    fs::write(&path, &wav).unwrap();
    let reader = StrictReader::open(&path).unwrap();
    assert_eq!(reader.probe().bits_per_sample, 24);
    let (decoded, _) = read_all(reader).unwrap();
    assert_eq!(decoded[0], values);

    let mut bad_cb = fmt.clone();
    bad_cb[16..18].copy_from_slice(&12u16.to_le_bytes());
    let bad_cb_wav = riff_wave(&[(b"fmt ", &bad_cb), (b"data", &data)]);
    fs::write(temp.path().join("bad-cb.wav"), bad_cb_wav).unwrap();
    assert_eq!(
        StrictReader::open(&temp.path().join("bad-cb.wav"))
            .unwrap_err()
            .code(),
        ErrorCode::InvalidMetadata
    );

    let mut oversized_cb = fmt.clone();
    oversized_cb[16..18].copy_from_slice(&24u16.to_le_bytes());
    let oversized_cb_wav = riff_wave(&[(b"fmt ", &oversized_cb), (b"data", &data)]);
    fs::write(temp.path().join("oversized-cb.wav"), oversized_cb_wav).unwrap();
    assert_eq!(
        StrictReader::open(&temp.path().join("oversized-cb.wav"))
            .unwrap_err()
            .code(),
        ErrorCode::InvalidMetadata
    );

    let mut bad_valid_bits = fmt.clone();
    bad_valid_bits[18..20].copy_from_slice(&16u16.to_le_bytes());
    let bad_valid_bits_wav = riff_wave(&[(b"fmt ", &bad_valid_bits), (b"data", &data)]);
    fs::write(temp.path().join("bad-valid-bits.wav"), bad_valid_bits_wav).unwrap();
    assert_eq!(
        StrictReader::open(&temp.path().join("bad-valid-bits.wav"))
            .unwrap_err()
            .code(),
        ErrorCode::UnsupportedSampleFormat
    );

    let mut float_subformat = fmt.clone();
    float_subformat[24..26].copy_from_slice(&3u16.to_le_bytes());
    let float_subformat_wav = riff_wave(&[(b"fmt ", &float_subformat), (b"data", &data)]);
    fs::write(temp.path().join("float-subformat.wav"), float_subformat_wav).unwrap();
    assert_eq!(
        StrictReader::open(&temp.path().join("float-subformat.wav"))
            .unwrap_err()
            .code(),
        ErrorCode::UnsupportedSampleFormat
    );

    let mut bad_guid = fmt.clone();
    bad_guid[26] ^= 1;
    let bad_guid_wav = riff_wave(&[(b"fmt ", &bad_guid), (b"data", &data)]);
    fs::write(temp.path().join("bad-guid.wav"), bad_guid_wav).unwrap();
    assert_eq!(
        StrictReader::open(&temp.path().join("bad-guid.wav"))
            .unwrap_err()
            .code(),
        ErrorCode::InvalidMetadata
    );

    let simple_path = temp.path().join("simple.wav");
    let base = write_wav(&simple_path, 1, 48_000, 16, &[vec![0, 1, 2, 3]]);
    let mut duplicate = base.clone();
    duplicate.extend_from_slice(b"data");
    duplicate.extend_from_slice(&4u32.to_le_bytes());
    duplicate.extend_from_slice(&[0u8; 8]);
    let new_riff = duplicate.len() as u32 - 8;
    duplicate[4..8].copy_from_slice(&new_riff.to_le_bytes());
    let duplicate_path = temp.path().join("duplicate.wav");
    fs::write(&duplicate_path, &duplicate).unwrap();
    assert_eq!(
        StrictReader::open(&duplicate_path).unwrap_err().code(),
        ErrorCode::InvalidMetadata
    );
}

#[test]
fn flac_16_and_24_bit_probe_stream_and_span() {
    let fixture_16 = fixture_path("tag_test.flac");
    let probe_reader =
        StrictReader::open_file(OpenFile::open_read_only(&fixture_16).unwrap(), None, 512).unwrap();
    let probe = probe_reader.probe().clone();
    assert_eq!(probe.container, ContainerKind::Flac);
    assert_eq!(probe.codec, CodecKind::FlacInteger);
    assert_eq!(probe.sample_rate, 44_100);
    assert_eq!(probe.channels, 1);
    assert_eq!(probe.bits_per_sample, 16);
    assert_eq!(probe.total_frames, 11_025);
    assert!(
        probe
            .metadata_blocks
            .iter()
            .any(|block| block == "streaminfo")
    );
    let (decoded_16, chunks_16) = read_all(probe_reader).unwrap();
    assert_eq!(decoded_16[0].len(), 11_025);
    assert!(chunks_16 > 1);
    assert!(
        decoded_16[0]
            .iter()
            .all(|sample| (-32_768..32_768).contains(sample))
    );

    let fixture_24 = fixture_path("audio_test/stereo_96k_24b.flac");
    let probe_reader =
        StrictReader::open_file(OpenFile::open_read_only(&fixture_24).unwrap(), None, 1024)
            .unwrap();
    let probe = probe_reader.probe().clone();
    assert_eq!(probe.sample_rate, 96_000);
    assert_eq!(probe.channels, 2);
    assert_eq!(probe.bits_per_sample, 24);
    assert_eq!(probe.total_frames, 9_600);
    let (decoded_24, chunks_24) = read_all(probe_reader).unwrap();
    assert_eq!(chunks_24, 10);
    assert_eq!(decoded_24[0].len(), 9_600);
    assert_eq!(decoded_24[1].len(), 9_600);
    assert_ne!(decoded_24[0], decoded_24[1]);
    assert!(
        decoded_24
            .iter()
            .flatten()
            .all(|sample| (-8_388_608..8_388_608).contains(sample))
    );

    let whole_reader =
        StrictReader::open_file(OpenFile::open_read_only(&fixture_16).unwrap(), None, 512).unwrap();
    let (whole, _) = read_all(whole_reader).unwrap();
    let span_reader = StrictReader::open_file(
        OpenFile::open_read_only(&fixture_16).unwrap(),
        Some((50, 100)),
        512,
    )
    .unwrap();
    assert_eq!(span_reader.probe().source_frames, 2_205);
    let (span, _) = read_all(span_reader).unwrap();
    assert_eq!(span[0], whole[0][2_205..4_410]);
}

#[test]
fn flac_with_id3v2_prefix_matches_plain_stream() {
    let temp = TempDir::new("flac-id3v2");
    let plain_path = fixture_path("audio_test/stereo_96k_24b.flac");
    let plain_bytes = fs::read(&plain_path).unwrap();
    let (plain_whole, _) = read_all(StrictReader::open(&plain_path).unwrap()).unwrap();

    for (label, version, footer, payload_len) in [
        ("v23", 3u8, false, 4096usize),
        ("v24-footer", 4u8, true, 128usize),
    ] {
        let mut tagged = id3v2_prefix(version, footer, payload_len);
        tagged.extend_from_slice(&plain_bytes);
        let path = temp.path().join(format!("{label}.flac"));
        fs::write(&path, &tagged).unwrap();

        let reader = StrictReader::open(&path).unwrap();
        let probe = reader.probe().clone();
        assert_eq!(probe.container, ContainerKind::Flac, "{label}");
        assert_eq!(probe.sample_rate, 96_000, "{label}");
        assert_eq!(probe.channels, 2, "{label}");
        assert_eq!(probe.bits_per_sample, 24, "{label}");
        assert_eq!(probe.total_frames, 9_600, "{label}");
        assert_eq!(probe.downmixed_from_channels, None, "{label}");
        assert!(
            probe.metadata_blocks.iter().any(|block| block == "id3v2"),
            "{label}"
        );
        assert!(
            probe
                .metadata_blocks
                .iter()
                .any(|block| block == "streaminfo"),
            "{label}"
        );
        let (whole, _) = read_all(reader).unwrap();
        assert_eq!(whole, plain_whole, "{label}");

        let (start_ms, end_ms) = (20u64, 40u64);
        let expected_start = crate::decode::ms_to_frames(start_ms, 96_000) as usize;
        let expected_end = crate::decode::ms_to_frames(end_ms, 96_000) as usize;
        for mode in [FlacSpanMode::FullFile, FlacSpanMode::SeekSpan] {
            let span_reader = StrictReader::open_file_with_flac_span_mode(
                OpenFile::open_read_only(&path).unwrap(),
                Some((start_ms, end_ms)),
                512,
                mode,
            )
            .unwrap();
            assert!(span_reader.probe().span.is_some(), "{label} {mode:?}");
            let (span, _) = read_all(span_reader).unwrap();
            assert_eq!(span.len(), plain_whole.len(), "{label} {mode:?}");
            assert_eq!(
                span[0],
                plain_whole[0][expected_start..expected_end],
                "{label} {mode:?}"
            );
            assert_eq!(
                span[1],
                plain_whole[1][expected_start..expected_end],
                "{label} {mode:?}"
            );
        }
    }

    let mut truncated = id3v2_prefix(3, false, 16);
    truncated.truncate(5);
    let broken_path = temp.path().join("truncated-id3.flac");
    fs::write(&broken_path, &truncated).unwrap();
    assert!(StrictReader::open(&broken_path).is_err());
}

#[test]
fn high_resolution_lossless_formats_probe_stream_and_span() {
    const RATES: [(u32, usize); 4] = [
        (352_800, 705),
        (384_000, 768),
        (705_600, 1_411),
        (768_000, 1_536),
    ];
    let temp = TempDir::new("highrate-pcm");

    // WAV and AIFF parsers accept every high-rate whitelist entry.
    for (rate, frames) in RATES {
        let left: Vec<i32> = (0..frames).map(|i| (i as i32 % 97 - 48) * 1024).collect();
        let right: Vec<i32> = (0..frames).map(|i| (i as i32 % 83 - 41) * 1024).collect();
        let expected = vec![left.clone(), right.clone()];

        let wav_path = temp.path().join(format!("highrate-{rate}.wav"));
        write_wav(&wav_path, 2, rate, 24, &expected);
        let reader = StrictReader::open(&wav_path).unwrap();
        assert_eq!(reader.probe().container, ContainerKind::Wav, "{rate}");
        assert_eq!(reader.probe().sample_rate, rate, "{rate}");
        assert_eq!(reader.probe().total_frames, frames as u64, "{rate}");
        let (decoded, _) = read_all(reader).unwrap();
        assert_eq!(decoded, expected, "{rate} WAV");

        let sound = integer_bytes(&expected, 24, true);
        let aiff = build_aiff(None, 2, rate, 24, frames as u32, &sound);
        let aiff_path = temp.path().join(format!("highrate-{rate}.aiff"));
        fs::write(&aiff_path, aiff).unwrap();
        let reader = StrictReader::open(&aiff_path).unwrap();
        assert_eq!(reader.probe().container, ContainerKind::Aiff, "{rate}");
        assert_eq!(reader.probe().sample_rate, rate, "{rate}");
        assert_eq!(reader.probe().total_frames, frames as u64, "{rate}");
        let (decoded, _) = read_all(reader).unwrap();
        assert_eq!(decoded, expected, "{rate} AIFF");
    }

    // APE stores the input rate in its new-era header; patching the rate
    // keeps the frame CRCs/PCM valid while exercising the whitelist and seek
    // accounting for each high-rate entry.
    let base_ape = fs::read(ape_fixture_path("stereo_96k_24b.ape")).unwrap();
    let base_samples = read_all(
        StrictReader::open_file(
            OpenFile::open_read_only(&ape_fixture_path("stereo_96k_24b.ape")).unwrap(),
            None,
            1_024,
        )
        .unwrap(),
    )
    .unwrap()
    .0;
    for (rate, _) in RATES {
        let mut bytes = base_ape.clone();
        bytes[72..76].copy_from_slice(&rate.to_le_bytes());
        let path = temp.path().join(format!("highrate-{rate}.ape"));
        fs::write(&path, &bytes).unwrap();
        let reader =
            StrictReader::open_file(OpenFile::open_read_only(&path).unwrap(), None, 512).unwrap();
        assert_eq!(reader.probe().container, ContainerKind::Ape, "{rate}");
        assert_eq!(reader.probe().sample_rate, rate, "{rate}");
        assert_eq!(reader.probe().total_frames, 9_600, "{rate}");
        let (decoded, _) = read_all(reader).unwrap();
        assert_eq!(decoded, base_samples, "{rate} APE");

        let (start_ms, end_ms) = (1u64, 2u64);
        let expected_start = crate::decode::ms_to_frames(start_ms, rate) as usize;
        let expected_end = crate::decode::ms_to_frames(end_ms, rate) as usize;
        for mode in [FlacSpanMode::FullFile, FlacSpanMode::SeekSpan] {
            let span_reader = StrictReader::open_file_with_flac_span_mode(
                OpenFile::open_read_only(&path).unwrap(),
                Some((start_ms, end_ms)),
                256,
                mode,
            )
            .unwrap();
            assert_eq!(
                span_reader.probe().source_frames,
                (expected_end - expected_start) as u64
            );
            let (span, _) = read_all(span_reader).unwrap();
            for channel in 0..2 {
                assert_eq!(
                    span[channel],
                    base_samples[channel][expected_start..expected_end],
                    "{rate} APE span {mode:?} channel {channel}"
                );
            }
        }
    }

    // WavPack uses checked-in tiny deterministic 24-bit stereo fixtures
    // generated by wavpack from the same 2 ms synthetic signal at all four
    // rates (custom-rate sub-blocks above 192 kHz).
    for (rate, frames) in RATES {
        let name = format!("highrate_{rate}_24b.wv");
        let path = fixture_path("audio_test").join(&name);
        let reader =
            StrictReader::open_file(OpenFile::open_read_only(&path).unwrap(), None, 128).unwrap();
        let probe = reader.probe().clone();
        assert_eq!(probe.container, ContainerKind::WavPack, "{name}");
        assert_eq!(probe.codec, CodecKind::WavPackInteger, "{name}");
        assert_eq!(probe.sample_rate, rate, "{name}");
        assert_eq!(probe.channels, 2, "{name}");
        assert_eq!(probe.bits_per_sample, 24, "{name}");
        assert_eq!(probe.total_frames, frames as u64, "{name}");
        assert_eq!(probe.downmixed_from_channels, None, "{name}");
        let (whole, _) = read_all(reader).unwrap();
        assert_eq!(whole.len(), 2, "{name}");
        assert_eq!(whole[0].len(), frames, "{name}");
        assert_eq!(whole[1].len(), frames, "{name}");
        assert!(
            whole.iter().flatten().any(|sample| *sample != 0),
            "{name}: decoded silence"
        );

        let (start_ms, end_ms) = (0u64, 1u64);
        let expected_start = crate::decode::ms_to_frames(start_ms, rate) as usize;
        let expected_end = crate::decode::ms_to_frames(end_ms, rate) as usize;
        for mode in [FlacSpanMode::FullFile, FlacSpanMode::SeekSpan] {
            let span_reader = StrictReader::open_file_with_flac_span_mode(
                OpenFile::open_read_only(&path).unwrap(),
                Some((start_ms, end_ms)),
                64,
                mode,
            )
            .unwrap();
            let (span, _) = read_all(span_reader).unwrap();
            assert_eq!(
                span[0],
                whole[0][expected_start..expected_end],
                "{name} span {mode:?}"
            );
            assert_eq!(
                span[1],
                whole[1][expected_start..expected_end],
                "{name} span {mode:?}"
            );
        }
    }

    // FLAC frame headers cap the sample rate at 655350 Hz, so 352.8/384 kHz
    // are covered while 705.6/768 kHz remain an explicit unsupported rate.
    for (rate, frames) in [(352_800u32, 705usize), (384_000u32, 768usize)] {
        let name = format!("highrate_{rate}_24b.flac");
        let path = fixture_path("audio_test").join(&name);
        let reader =
            StrictReader::open_file(OpenFile::open_read_only(&path).unwrap(), None, 128).unwrap();
        let probe = reader.probe().clone();
        assert_eq!(probe.container, ContainerKind::Flac, "{name}");
        assert_eq!(probe.codec, CodecKind::FlacInteger, "{name}");
        assert_eq!(probe.sample_rate, rate, "{name}");
        assert_eq!(probe.channels, 2, "{name}");
        assert_eq!(probe.bits_per_sample, 24, "{name}");
        assert_eq!(probe.total_frames, frames as u64, "{name}");
        assert_eq!(probe.downmixed_from_channels, None, "{name}");
        let (whole, _) = read_all(reader).unwrap();
        assert_eq!(whole.len(), 2, "{name}");
        assert_eq!(whole[0].len(), frames, "{name}");
        assert_eq!(whole[1].len(), frames, "{name}");
        assert!(
            whole.iter().flatten().any(|sample| *sample != 0),
            "{name}: decoded silence"
        );

        let (start_ms, end_ms) = (0u64, 1u64);
        let expected_start = crate::decode::ms_to_frames(start_ms, rate) as usize;
        let expected_end = crate::decode::ms_to_frames(end_ms, rate) as usize;
        for mode in [FlacSpanMode::FullFile, FlacSpanMode::SeekSpan] {
            let span_reader = StrictReader::open_file_with_flac_span_mode(
                OpenFile::open_read_only(&path).unwrap(),
                Some((start_ms, end_ms)),
                64,
                mode,
            )
            .unwrap();
            let (span, _) = read_all(span_reader).unwrap();
            assert_eq!(
                span[0],
                whole[0][expected_start..expected_end],
                "{name} span {mode:?}"
            );
            assert_eq!(
                span[1],
                whole[1][expected_start..expected_end],
                "{name} span {mode:?}"
            );
        }
    }

    let flac_fixture = fs::read(fixture_path("audio_test/stereo_96k_24b.flac")).unwrap();
    let mut too_high_flac = flac_fixture;
    let word = flac_streaminfo_word(&too_high_flac);
    set_flac_streaminfo_word(&mut too_high_flac, (768_000u32 << 12) | (word & 0x0fff));
    let too_high_path = temp.path().join("flac-too-high.flac");
    fs::write(&too_high_path, &too_high_flac).unwrap();
    assert_eq!(
        StrictReader::open(&too_high_path).unwrap_err().code(),
        ErrorCode::UnsupportedSampleRate
    );
}

#[test]
fn high_resolution_analysis_path_accepts_384k_and_rejects_other_rates() {
    let temp = TempDir::new("highrate-analysis");
    let path = temp.path().join("analysis-384k.wav");
    let frames = 96_000;
    write_wav(&path, 1, 384_000, 24, &[a1_white_noise(frames, 0.05, 73)]);
    let full =
        super::analyze_file(&path, None, &CancelFlag::new(), StreamLimits::default()).unwrap();
    assert_eq!(full.sample_rate, 384_000);
    assert_eq!(full.source_frames, frames as u64);
    assert_eq!(full.channels.len(), 1);
    assert_eq!(full.downmixed_from_channels, None);
    let quick = super::analyze_file_quick(&path, None, &CancelFlag::new(), StreamLimits::default())
        .unwrap();
    assert_eq!(quick.sample_rate, 384_000);
    assert_eq!(quick.channels.len(), 1);
    assert!(quick.coverage.is_some());

    let unsupported_path = temp.path().join("analysis-1411200.wav");
    write_wav(
        &unsupported_path,
        1,
        1_411_200,
        24,
        &[a1_white_noise(256, 0.05, 74)],
    );
    assert_eq!(
        StrictReader::open(&unsupported_path).unwrap_err().code(),
        ErrorCode::UnsupportedSampleRate
    );
}

#[test]
fn flac_rejects_corruption_truncation_and_bad_metadata() {
    let temp = TempDir::new("flac-corrupt");
    let fixture = fixture_path("audio_test/stereo_96k_24b.flac");
    let bytes = fs::read(&fixture).unwrap();
    let audio_offset = flac_audio_offset(&bytes);

    let corrupt_path = temp.path().join("corrupt.flac");
    let mut corrupt = bytes.clone();
    let corrupt_index = audio_offset + (corrupt.len() - audio_offset) / 2;
    corrupt[corrupt_index] ^= 0xff;
    fs::write(&corrupt_path, &corrupt).unwrap();
    let error = StrictReader::open(&corrupt_path)
        .and_then(read_all)
        .unwrap_err();
    assert!(
        matches!(
            error.code(),
            ErrorCode::FrameGap
                | ErrorCode::BadChecksum
                | ErrorCode::DecodeFailed
                | ErrorCode::Truncated
        ),
        "{error:?}"
    );

    let truncated_path = temp.path().join("truncated.flac");
    fs::write(&truncated_path, &bytes[..bytes.len() - 100]).unwrap();
    let error = StrictReader::open(&truncated_path)
        .and_then(read_all)
        .unwrap_err();
    assert!(
        matches!(
            error.code(),
            ErrorCode::Truncated
                | ErrorCode::FrameGap
                | ErrorCode::BadChecksum
                | ErrorCode::DecodeFailed
        ),
        "{error:?}"
    );

    let zero_md5_path = temp.path().join("zero-md5.flac");
    let mut zero_md5 = bytes.clone();
    // STREAMINFO: 4-byte block header, payload offset 18 is the 16-byte MD5.
    zero_md5[4 + 4 + 18..4 + 4 + 34].fill(0);
    fs::write(&zero_md5_path, &zero_md5).unwrap();
    assert_eq!(
        StrictReader::open(&zero_md5_path).unwrap_err().code(),
        ErrorCode::InvalidMetadata
    );

    let huge_padding_path = temp.path().join("huge-padding.flac");
    let mut huge = Vec::new();
    huge.extend_from_slice(b"fLaC");
    huge.extend_from_slice(&bytes[4..42]);
    huge.extend_from_slice(&[0x81, 0xFF, 0xFF, 0xFF]);
    fs::write(&huge_padding_path, &huge).unwrap();
    assert_eq!(
        StrictReader::open(&huge_padding_path).unwrap_err().code(),
        ErrorCode::Truncated
    );

    let garbage_path = temp.path().join("garbage.bin");
    fs::write(&garbage_path, b"not an audio file").unwrap();
    assert_eq!(
        StrictReader::open(&garbage_path).unwrap_err().code(),
        ErrorCode::UnsupportedContainer
    );
}

#[test]
fn flac_rejects_malformed_metadata_and_bad_streaminfo_specs() {
    let temp = TempDir::new("flac-meta");
    let fixture = fixture_path("audio_test/stereo_96k_24b.flac");
    let bytes = fs::read(&fixture).unwrap();
    let payload = flac_streaminfo_payload_range(&bytes);
    assert_eq!(payload.end - payload.start, 34);

    let write_case = |name: &str, data: &[u8]| {
        let path = temp.path().join(name);
        fs::write(&path, data).unwrap();
        path
    };

    let mut bad_rate = bytes.clone();
    let word = flac_streaminfo_word(&bad_rate);
    set_flac_streaminfo_word(&mut bad_rate, (12_345u32 << 12) | (word & 0x0fff));
    let bad_rate_error = StrictReader::open(&write_case("bad-rate.flac", &bad_rate)).unwrap_err();
    assert_eq!(
        bad_rate_error.code(),
        ErrorCode::UnsupportedSampleRate,
        "{bad_rate_error:?}"
    );

    let mut bad_bps = bytes.clone();
    let word = flac_streaminfo_word(&bad_bps);
    set_flac_streaminfo_word(&mut bad_bps, (word & !(0x1f << 4)) | ((20 - 1) << 4));
    assert_eq!(
        StrictReader::open(&write_case("bad-bps.flac", &bad_bps))
            .unwrap_err()
            .code(),
        ErrorCode::UnsupportedSampleFormat
    );

    let mut bad_channels = bytes.clone();
    let word = flac_streaminfo_word(&bad_channels);
    set_flac_streaminfo_word(&mut bad_channels, (word & !(0b111 << 9)) | ((6 - 1) << 9));
    let bad_channels_path = write_case("bad-channels.flac", &bad_channels);
    let result = StrictReader::open(&bad_channels_path).and_then(read_all);
    let error = result.unwrap_err();
    assert!(
        matches!(
            error.code(),
            ErrorCode::SpecMismatch | ErrorCode::DecodeFailed | ErrorCode::Truncated
        ),
        "six-channel STREAMINFO with stereo frames must fail: {error:?}"
    );

    let mut not_first = bytes.clone();
    not_first[4] = (not_first[4] & 0x80) | 1;
    assert_eq!(
        StrictReader::open(&write_case("not-first.flac", &not_first))
            .unwrap_err()
            .code(),
        ErrorCode::InvalidMetadata
    );

    let mut wrong_streaminfo_len = bytes.clone();
    wrong_streaminfo_len[7] = 33;
    assert_eq!(
        StrictReader::open(&write_case(
            "wrong-streaminfo-len.flac",
            &wrong_streaminfo_len
        ))
        .unwrap_err()
        .code(),
        ErrorCode::InvalidMetadata
    );

    let mut invalid_block_type = bytes.clone();
    invalid_block_type[4] = (invalid_block_type[4] & 0x80) | 127;
    assert_eq!(
        StrictReader::open(&write_case("invalid-block-type.flac", &invalid_block_type))
            .unwrap_err()
            .code(),
        ErrorCode::InvalidMetadata
    );

    let mut many_blocks = Vec::new();
    many_blocks.extend_from_slice(b"fLaC");
    let mut first_block = bytes[4..42].to_vec();
    first_block[0] &= 0x7f;
    many_blocks.extend_from_slice(&first_block);
    for _ in 0..4096 {
        many_blocks.extend_from_slice(&[0x01, 0x00, 0x00, 0x00]);
    }
    assert_eq!(
        StrictReader::open(&write_case("many-blocks.flac", &many_blocks))
            .unwrap_err()
            .code(),
        ErrorCode::LimitExceeded
    );

    let huge_path = temp.path().join("oversized-metadata.flac");
    let mut huge_file = fs::File::create(&huge_path).unwrap();
    let mut prefix = Vec::new();
    prefix.extend_from_slice(b"fLaC");
    prefix.extend_from_slice(&bytes[4..42]);
    prefix[4] &= 0x7f;
    prefix.extend_from_slice(&[0x01, 0xff, 0xff, 0xff]);
    huge_file.write_all(&prefix).unwrap();
    let second_header_offset = 42u64 + 4 + 0x00ff_ffff;
    huge_file
        .seek(SeekFrom::Start(second_header_offset))
        .unwrap();
    huge_file.write_all(&[0x81, 0xff, 0xff, 0xff]).unwrap();
    huge_file
        .set_len(second_header_offset + 4 + 0x00ff_ffff)
        .unwrap();
    drop(huge_file);
    assert_eq!(
        StrictReader::open(&huge_path).unwrap_err().code(),
        ErrorCode::LimitExceeded
    );
}

#[test]
fn flac_rejects_mid_stream_spec_changes_even_with_valid_header_crc() {
    let temp = TempDir::new("flac-midstream");
    let fixture = fixture_path("audio_test/stereo_96k_24b.flac");
    let bytes = fs::read(&fixture).unwrap();
    let frame = second_flac_frame_offset(&bytes);

    let write_mutated = |name: &str, mutate: fn(&mut [u8], usize)| {
        let mut mutated = bytes.clone();
        mutate(&mut mutated, frame);
        let crc_offset = frame + 5;
        let crc = flac_crc8(&mutated[frame..crc_offset]);
        mutated[crc_offset] = crc;
        let path = temp.path().join(name);
        fs::write(&path, &mutated).unwrap();
        path
    };

    let rate_change = bytes.clone();
    let original_rate_code = rate_change[frame + 2] & 0x0f;
    assert_eq!(original_rate_code, 0x0b);
    let rate_path = write_mutated("midstream-rate.flac", |data, frame| {
        data[frame + 2] = (data[frame + 2] & 0xf0) | 0x0a; // 96 kHz -> 48 kHz
    });
    let error = StrictReader::open(&rate_path)
        .and_then(read_all)
        .unwrap_err();
    assert!(
        matches!(
            error.code(),
            ErrorCode::FrameGap | ErrorCode::DecodeFailed | ErrorCode::Truncated
        ),
        "{error:?}"
    );

    let channels_path = write_mutated("midstream-channels.flac", |data, frame| {
        data[frame + 3] &= 0x0f; // stereo side coding -> independent mono
    });
    let error = StrictReader::open(&channels_path)
        .and_then(read_all)
        .unwrap_err();
    assert!(
        matches!(
            error.code(),
            ErrorCode::FrameGap | ErrorCode::DecodeFailed | ErrorCode::Truncated
        ),
        "{error:?}"
    );
}

#[test]
fn flac_span_seek_mode_matches_full_decode_and_stops_at_span_end() {
    let temp = TempDir::new("flac-seek");
    let fixture = fixture_path("audio_test/stereo_96k_24b.flac");
    let bytes = fs::read(&fixture).unwrap();
    let (whole, _) = read_all(StrictReader::open(&fixture).unwrap()).unwrap();

    for (start_ms, end_ms) in [(0u64, 10u64), (44, 50), (50, 100)] {
        let full = StrictReader::open_file(
            OpenFile::open_read_only(&fixture).unwrap(),
            Some((start_ms, end_ms)),
            128,
        )
        .unwrap();
        let (full_decoded, _) = read_all(full).unwrap();
        let seek = StrictReader::open_file_with_flac_span_mode(
            OpenFile::open_read_only(&fixture).unwrap(),
            Some((start_ms, end_ms)),
            128,
            FlacSpanMode::SeekSpan,
        )
        .unwrap();
        assert_eq!(seek.probe().source_frames, full_decoded[0].len() as u64);
        let (seek_decoded, _) = read_all(seek).unwrap();
        assert_eq!(seek_decoded, full_decoded, "span {start_ms}..{end_ms}ms");
    }

    let tail_corrupt = temp.path().join("tail-corrupt.flac");
    let mut corrupt = bytes.clone();
    let last = corrupt.len() - 1;
    corrupt[last] ^= 0xff;
    fs::write(&tail_corrupt, &corrupt).unwrap();

    let full_error = StrictReader::open_file(
        OpenFile::open_read_only(&tail_corrupt).unwrap(),
        Some((44, 50)),
        128,
    )
    .and_then(read_all)
    .unwrap_err();
    assert!(
        matches!(
            full_error.code(),
            ErrorCode::FrameGap
                | ErrorCode::BadChecksum
                | ErrorCode::DecodeFailed
                | ErrorCode::Truncated
        ),
        "{full_error:?}"
    );

    let seek_reader = StrictReader::open_file_with_flac_span_mode(
        OpenFile::open_read_only(&tail_corrupt).unwrap(),
        Some((44, 50)),
        128,
        FlacSpanMode::SeekSpan,
    )
    .unwrap();
    let (seek_decoded, _) = read_all(seek_reader).unwrap();
    assert_eq!(seek_decoded[0], whole[0][4_224..4_800]);
    assert_eq!(seek_decoded[1], whole[1][4_224..4_800]);

    assert_eq!(
        StrictReader::open_file_with_flac_span_mode(
            OpenFile::open_read_only(&tail_corrupt).unwrap(),
            None,
            128,
            FlacSpanMode::SeekSpan,
        )
        .unwrap_err()
        .code(),
        ErrorCode::SpecMismatch
    );
}

fn track_for(path: &Path) -> Track {
    Track {
        path: path.to_string_lossy().into_owned(),
        ..Track::default()
    }
}

#[test]
fn source_resolves_physical_cue_and_active_reference() {
    let temp = TempDir::new("source");
    let root = temp.path().join("music");
    fs::create_dir_all(&root).unwrap();
    let audio = root.join("song.wav");
    let values: Vec<i32> = (0..1000).collect();
    write_wav(&audio, 1, 48_000, 16, std::slice::from_ref(&values));

    let physical = resolve_track(&track_for(&audio), std::slice::from_ref(&root)).unwrap();
    assert_eq!(physical.provenance, SourceProvenance::Physical);
    assert_eq!(physical.span_ms, None);
    let reader = physical.open_strict_with_chunk_frames(128).unwrap();
    assert_eq!(reader.probe().total_frames, 1000);

    let cue_track = Track {
        path: format!("{}#cue1", audio.to_string_lossy()),
        media_path: Some(audio.to_string_lossy().into_owned()),
        cue_start_ms: Some(10),
        cue_end_ms: Some(20),
        ..Track::default()
    };
    let cue = resolve_track(&cue_track, std::slice::from_ref(&root)).unwrap();
    assert_eq!(cue.span_ms, Some((10, 20)));
    let cue_reader = cue.open_strict_with_chunk_frames(128).unwrap();
    assert_eq!(
        cue_reader.probe().span,
        Some(FrameSpan {
            start_frame: 480,
            end_frame: 960
        })
    );
    let (cue_decoded, _) = read_all(cue_reader).unwrap();
    assert_eq!(cue_decoded[0].len(), 480);

    let first_cue_track = Track {
        path: format!("{}#cue0", audio.to_string_lossy()),
        media_path: Some(audio.to_string_lossy().into_owned()),
        cue_start_ms: Some(0),
        cue_end_ms: Some(10),
        ..Track::default()
    };
    let first_cue = resolve_track(&first_cue_track, std::slice::from_ref(&root)).unwrap();
    let first_reader = first_cue.open_strict_with_chunk_frames(128).unwrap();
    let (first_decoded, _) = read_all(first_reader).unwrap();
    assert_eq!(first_decoded[0], values[0..480]);
    assert_eq!(cue_decoded[0], values[480..960]);

    for (cue_start_ms, cue_end_ms) in [
        (Some(10), Some(10)),
        (Some(20), Some(10)),
        (Some(10), None),
        (None, Some(10)),
    ] {
        let bad_cue = Track {
            path: format!("{}#cue-bad", audio.to_string_lossy()),
            media_path: Some(audio.to_string_lossy().into_owned()),
            cue_start_ms,
            cue_end_ms,
            ..Track::default()
        };
        assert_eq!(
            resolve_track(&bad_cue, std::slice::from_ref(&root))
                .unwrap_err()
                .code(),
            ErrorCode::CueSpanInvalid
        );
    }

    let virtual_path = root.join("album").join("virtual.wav");
    let reference_track = Track {
        path: virtual_path.to_string_lossy().into_owned(),
        reference: Some(TrackReference {
            id: "01".repeat(16),
            state: ReferenceState::Active,
            keeper_path: Some(audio.to_string_lossy().into_owned()),
            invalid_code: None,
            invalid_detail: None,
        }),
        ..Track::default()
    };
    let referenced = resolve_track(&reference_track, std::slice::from_ref(&root)).unwrap();
    assert_eq!(referenced.media_path, audio);
    assert!(matches!(
        referenced.provenance,
        SourceProvenance::AlbumReference { ref id, .. } if id == &"01".repeat(16)
    ));

    let invalid_track = Track {
        path: root.join("missing.wav").to_string_lossy().into_owned(),
        reference: Some(TrackReference {
            id: "02".repeat(16),
            state: ReferenceState::Invalid,
            keeper_path: None,
            invalid_code: Some("keeper_missing".into()),
            invalid_detail: Some("missing".into()),
        }),
        ..Track::default()
    };
    assert_eq!(
        resolve_track(&invalid_track, std::slice::from_ref(&root))
            .unwrap_err()
            .code(),
        ErrorCode::ReferenceInvalid
    );
}

#[test]
fn source_rejects_outside_missing_link_and_bad_paths() {
    let temp = TempDir::new("source-reject");
    let root = temp.path().join("music");
    fs::create_dir_all(&root).unwrap();
    let inside = root.join("song.wav");
    write_wav(&inside, 1, 48_000, 16, &[vec![0i32; 100]]);
    let outside = temp.path().join("outside.wav");
    write_wav(&outside, 1, 48_000, 16, &[vec![0i32; 100]]);
    let roots = vec![root.clone()];

    assert_eq!(
        resolve_track(&track_for(&outside), &roots)
            .unwrap_err()
            .code(),
        ErrorCode::OutsideRoot
    );
    assert_eq!(
        resolve_track(&track_for(&root.join("missing.wav")), &roots)
            .unwrap_err()
            .code(),
        ErrorCode::NotFound
    );
    assert_eq!(
        resolve_track(&track_for(&root), &roots).unwrap_err().code(),
        ErrorCode::NotRegularFile
    );
    assert_eq!(
        resolve_track(&track_for(Path::new("relative.wav")), &roots)
            .unwrap_err()
            .code(),
        ErrorCode::InvalidPath
    );

    #[cfg(unix)]
    {
        let symlink = root.join("link.wav");
        std::os::unix::fs::symlink(&inside, &symlink).unwrap();
        assert_eq!(
            resolve_track(&track_for(&symlink), &roots)
                .unwrap_err()
                .code(),
            ErrorCode::SymlinkOrReparse
        );
        let hardlink = root.join("hard.wav");
        fs::hard_link(&inside, &hardlink).unwrap();
        let resolved = resolve_track(&track_for(&hardlink), &roots).unwrap();
        assert_eq!(resolved.file.snapshot().link_count, 2);
    }
}

#[test]
fn job_streams_with_limits_cancel_and_change_detection() {
    let temp = TempDir::new("job");
    let path = temp.path().join("stream.wav");
    write_wav(&path, 2, 48_000, 16, &[vec![1i32; 1000], vec![2i32; 1000]]);

    let make_reader =
        || StrictReader::open_file(OpenFile::open_read_only(&path).unwrap(), None, 128).unwrap();
    let mut reader = make_reader();
    let before = reader.file().sha256().unwrap();
    let mut callback_chunks = 0usize;
    let stats = stream_chunks(
        &mut reader,
        &CancelFlag::new(),
        StreamLimits::default(),
        |chunk| {
            callback_chunks += 1;
            assert!(chunk.channel_count() > 0);
            assert!(chunk.frames() > 0 && chunk.frames() <= 128);
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(stats.source_frames, 1000);
    assert_eq!(stats.frames_read, 1000);
    assert_eq!(stats.chunks, 8);
    assert_eq!(callback_chunks, 8);
    verify_file_unchanged(&reader, &before).unwrap();

    let cancel = CancelFlag::new();
    let mut reader = make_reader();
    let cancelled = stream_chunks(&mut reader, &cancel, StreamLimits::default(), |_| {
        cancel.cancel();
        Ok(())
    });
    assert_eq!(cancelled.unwrap_err().code(), ErrorCode::Cancelled);

    let mut reader = make_reader();
    let limited = stream_chunks(
        &mut reader,
        &CancelFlag::new(),
        StreamLimits {
            max_chunks: 2,
            ..StreamLimits::default()
        },
        |_| Ok(()),
    );
    assert_eq!(limited.unwrap_err().code(), ErrorCode::LimitExceeded);

    let mut reader = make_reader();
    let limited = stream_chunks(
        &mut reader,
        &CancelFlag::new(),
        StreamLimits {
            max_frames: 500,
            ..StreamLimits::default()
        },
        |_| Ok(()),
    );
    assert_eq!(limited.unwrap_err().code(), ErrorCode::LimitExceeded);

    let reader = make_reader();
    let before = reader.file().sha256().unwrap();
    fs::write(&path, b"changed content").unwrap();
    let changed = verify_file_unchanged(&reader, &before).unwrap_err();
    assert_eq!(changed.code(), ErrorCode::FileChanged);
}

fn wavpack_fixture_path(name: &str) -> PathBuf {
    match name {
        "tone" => Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/corpus/wavpack/tone.wv"),
        other => fixture_path(other),
    }
}

fn pcm_sha256(channels: &[Vec<i32>], bits_per_sample: u16) -> String {
    let frames = channels.first().map_or(0, Vec::len);
    let bytes_per_sample = usize::from(bits_per_sample / 8);
    let mut bytes = Vec::with_capacity(frames * channels.len() * bytes_per_sample);
    for frame in 0..frames {
        for channel in channels {
            let raw = channel[frame].to_le_bytes();
            bytes.extend_from_slice(&raw[..bytes_per_sample]);
        }
    }
    let digest = ring::digest::digest(&ring::digest::SHA256, &bytes);
    digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn ape_fixture_path(name: &str) -> PathBuf {
    fixture_path("audio_test").join(name)
}

fn ape_header_mut(bytes: &mut [u8], offset: usize, value: &[u8]) {
    bytes[offset..offset + value.len()].copy_from_slice(value);
}

fn build_old_silent_ape(version: u16) -> Vec<u8> {
    let blocks = 4u32;
    let pcm = vec![0u8; blocks as usize * 2 * 2];
    let crc31 = oxideav_ape::crc32(&pcm) >> 1;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"MAC ");
    bytes.extend_from_slice(&version.to_le_bytes());
    bytes.extend_from_slice(&1000u16.to_le_bytes());
    bytes.extend_from_slice(&0x20u16.to_le_bytes()); // CREATE_WAV_HEADER
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&44_100u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes()); // wav header bytes
    bytes.extend_from_slice(&0u32.to_le_bytes()); // terminating bytes
    bytes.extend_from_slice(&1u32.to_le_bytes()); // total frames
    bytes.extend_from_slice(&blocks.to_le_bytes());
    bytes.extend_from_slice(&36u32.to_le_bytes()); // first frame offset
    bytes.extend_from_slice(&(0x8000_0000u32 | crc31).to_le_bytes());
    bytes.extend_from_slice(&3u32.to_le_bytes()); // both channels silent
    bytes
}

#[test]
fn ape_16_and_24_bit_probe_stream_and_span() {
    let fixture_16 = ape_fixture_path("stereo_48k_16b.ape");
    let reader =
        StrictReader::open_file(OpenFile::open_read_only(&fixture_16).unwrap(), None, 777).unwrap();
    let probe = reader.probe().clone();
    assert_eq!(probe.container, ContainerKind::Ape);
    assert_eq!(probe.codec, CodecKind::ApeInteger);
    assert_eq!(probe.sample_rate, 48_000);
    assert_eq!(probe.channels, 2);
    assert_eq!(probe.bits_per_sample, 16);
    assert_eq!(probe.total_frames, 19_200);
    assert_eq!(probe.span, None);
    assert_eq!(probe.source_frames, 19_200);
    assert!(
        probe
            .metadata_blocks
            .iter()
            .any(|block| block == "seek_table")
    );
    let (whole, _) = read_all(reader).unwrap();
    assert_eq!(whole[0].len(), 19_200);
    assert_eq!(
        pcm_sha256(&whole, 16),
        "9e1e0dcc1e61dfacaa1b070b388a950767603d8335f9a83c4f52fde5dbc451f7"
    );

    for (start_ms, end_ms) in [(0u64, 10u64), (20, 150), (80, 170), (300, 399)] {
        let expected_start = ((start_ms * 48_000) / 1_000) as usize;
        let expected_end = ((end_ms * 48_000) / 1_000) as usize;
        for mode in [FlacSpanMode::FullFile, FlacSpanMode::SeekSpan] {
            let span_reader = StrictReader::open_file_with_flac_span_mode(
                OpenFile::open_read_only(&fixture_16).unwrap(),
                Some((start_ms, end_ms)),
                555,
                mode,
            )
            .unwrap();
            assert_eq!(
                span_reader.probe().source_frames,
                (expected_end - expected_start) as u64
            );
            let (span, _) = read_all(span_reader).unwrap();
            for channel in 0..2 {
                assert_eq!(
                    span[channel],
                    whole[channel][expected_start..expected_end],
                    "span {start_ms}..{end_ms} ms channel {channel} mode {mode:?}"
                );
            }
        }
    }
    assert_eq!(
        StrictReader::open_file_with_flac_span_mode(
            OpenFile::open_read_only(&fixture_16).unwrap(),
            None,
            555,
            FlacSpanMode::SeekSpan,
        )
        .unwrap_err()
        .code(),
        ErrorCode::SpecMismatch
    );

    let fixture_24 = ape_fixture_path("stereo_96k_24b.ape");
    let reader =
        StrictReader::open_file(OpenFile::open_read_only(&fixture_24).unwrap(), None, 1_024)
            .unwrap();
    let probe = reader.probe().clone();
    assert_eq!(probe.container, ContainerKind::Ape);
    assert_eq!(probe.codec, CodecKind::ApeInteger);
    assert_eq!(probe.sample_rate, 96_000);
    assert_eq!(probe.channels, 2);
    assert_eq!(probe.bits_per_sample, 24);
    assert_eq!(probe.total_frames, 9_600);
    let (whole_24, _) = read_all(reader).unwrap();
    assert_eq!(
        pcm_sha256(&whole_24, 24),
        "9e337db8f4f72351296f33dc72d0d2d45e9a832cf783af0a0bd99661824f8fbe"
    );
    assert!(
        whole_24
            .iter()
            .flatten()
            .all(|sample| (-8_388_608..8_388_608).contains(sample))
    );

    let span_reader = StrictReader::open_file_with_flac_span_mode(
        OpenFile::open_read_only(&fixture_24).unwrap(),
        Some((20, 70)),
        512,
        FlacSpanMode::SeekSpan,
    )
    .unwrap();
    assert_eq!(span_reader.probe().source_frames, 4_800);
    let (span_24, _) = read_all(span_reader).unwrap();
    assert_eq!(span_24[0], whole_24[0][1_920..6_720]);
    assert_eq!(span_24[1], whole_24[1][1_920..6_720]);
}

#[test]
fn ape_cue_spans_are_isolated_and_exact() {
    let temp = TempDir::new("ape-cue");
    let root = temp.path().join("music");
    fs::create_dir_all(&root).unwrap();
    let media = root.join("album.ape");
    fs::copy(ape_fixture_path("stereo_48k_16b.ape"), &media).unwrap();
    let (whole, _) = read_all(StrictReader::open(&media).unwrap()).unwrap();

    let spans = [(0u64, 100u64), (100, 230), (230, 400)];
    let mut rebuilt = [Vec::new(), Vec::new()];
    for (index, (start_ms, end_ms)) in spans.into_iter().enumerate() {
        let track = Track {
            path: format!("{}#cue{}", media.to_string_lossy(), index + 1),
            media_path: Some(media.to_string_lossy().into_owned()),
            cue_start_ms: Some(start_ms),
            cue_end_ms: Some(end_ms),
            ..Track::default()
        };
        let source = resolve_track(&track, std::slice::from_ref(&root)).unwrap();
        let reader = source.open_strict_with_chunk_frames(333).unwrap();
        let start_frame = (start_ms * 48) as usize;
        let end_frame = (end_ms * 48) as usize;
        let (decoded, _) = read_all(reader).unwrap();
        for channel in 0..2 {
            assert_eq!(
                decoded[channel],
                whole[channel][start_frame..end_frame],
                "cue track {} channel {}",
                index + 1,
                channel
            );
            assert_eq!(decoded[channel].len(), end_frame - start_frame);
            rebuilt[channel].extend_from_slice(&decoded[channel]);
        }
    }
    assert_eq!(rebuilt[0], whole[0]);
    assert_eq!(rebuilt[1], whole[1]);
}

#[test]
fn ape_old_era_and_mono_round_trip() {
    let temp = TempDir::new("ape-old");
    let old_path = temp.path().join("old-silent.ape");
    fs::write(&old_path, build_old_silent_ape(3930)).unwrap();
    let reader = StrictReader::open(&old_path).unwrap();
    assert_eq!(reader.probe().container, ContainerKind::Ape);
    assert_eq!(reader.probe().codec, CodecKind::ApeInteger);
    assert_eq!(reader.probe().sample_rate, 44_100);
    assert_eq!(reader.probe().channels, 2);
    assert_eq!(reader.probe().bits_per_sample, 16);
    assert_eq!(reader.probe().total_frames, 4);
    let (decoded, _) = read_all(reader).unwrap();
    assert_eq!(decoded, vec![vec![0; 4], vec![0; 4]]);

    let too_old_path = temp.path().join("too-old.ape");
    fs::write(&too_old_path, build_old_silent_ape(3929)).unwrap();
    assert_eq!(
        StrictReader::open(&too_old_path).unwrap_err().code(),
        ErrorCode::UnsupportedCodec
    );

    let mono_frames = 1_000usize;
    let mono: Vec<i32> = (0..mono_frames)
        .map(|index| ((index * 37) % 20_000) as i32 - 10_000)
        .collect();
    let mut config =
        oxideav_ape::EncoderConfig::new(oxideav_ape::CompressionLevel::Fast, 1, 48_000, 16);
    config.blocks_per_frame = 256;
    let bytes = oxideav_ape::encode_pcm(config, std::slice::from_ref(&mono)).unwrap();
    let mono_path = temp.path().join("mono.ape");
    fs::write(&mono_path, bytes).unwrap();
    let reader =
        StrictReader::open_file(OpenFile::open_read_only(&mono_path).unwrap(), None, 128).unwrap();
    assert_eq!(reader.probe().channels, 1);
    assert_eq!(reader.probe().bits_per_sample, 16);
    assert_eq!(reader.probe().total_frames, mono_frames as u64);
    let (decoded, _) = read_all(reader).unwrap();
    assert_eq!(decoded, vec![mono]);
}

#[test]
fn ape_rejects_corruption_truncation_and_unsupported_shapes() {
    let temp = TempDir::new("ape-corrupt");
    let fixture = ape_fixture_path("stereo_48k_16b.ape");
    let bytes = fs::read(&fixture).unwrap();
    let (whole, _) = read_all(StrictReader::open(&fixture).unwrap()).unwrap();

    let corrupt_path = temp.path().join("corrupt.ape");
    let mut corrupt = bytes.clone();
    let mid = corrupt.len() / 2;
    corrupt[mid] ^= 0xff;
    fs::write(&corrupt_path, &corrupt).unwrap();
    let error = StrictReader::open(&corrupt_path)
        .and_then(read_all)
        .unwrap_err();
    assert!(
        matches!(
            error.code(),
            ErrorCode::BadChecksum
                | ErrorCode::DecodeFailed
                | ErrorCode::InvalidMetadata
                | ErrorCode::Truncated
        ),
        "{error:?}"
    );

    let truncated_path = temp.path().join("truncated.ape");
    fs::write(&truncated_path, &bytes[..bytes.len() - 100]).unwrap();
    assert_eq!(
        StrictReader::open(&truncated_path).unwrap_err().code(),
        ErrorCode::Truncated
    );

    let tail_corrupt_path = temp.path().join("tail-corrupt.ape");
    let mut tail_corrupt = bytes.clone();
    let last = tail_corrupt.len() - 100;
    tail_corrupt[last] ^= 0xff;
    fs::write(&tail_corrupt_path, &tail_corrupt).unwrap();
    let full_error = StrictReader::open(&tail_corrupt_path)
        .and_then(read_all)
        .unwrap_err();
    assert!(
        matches!(
            full_error.code(),
            ErrorCode::BadChecksum
                | ErrorCode::DecodeFailed
                | ErrorCode::InvalidMetadata
                | ErrorCode::Truncated
        ),
        "{full_error:?}"
    );
    let seek_reader = StrictReader::open_file_with_flac_span_mode(
        OpenFile::open_read_only(&tail_corrupt_path).unwrap(),
        Some((0, 40)),
        256,
        FlacSpanMode::SeekSpan,
    )
    .unwrap();
    let (seek_decoded, _) = read_all(seek_reader).unwrap();
    assert_eq!(seek_decoded[0], whole[0][..1_920]);
    assert_eq!(seek_decoded[1], whole[1][..1_920]);

    let garbage_path = temp.path().join("garbage.ape");
    let mut garbage = bytes.clone();
    garbage.extend_from_slice(b"unexpected trailing bytes");
    fs::write(&garbage_path, &garbage).unwrap();
    assert_eq!(
        StrictReader::open(&garbage_path).unwrap_err().code(),
        ErrorCode::InvalidMetadata
    );

    // Valid APEv2 tags are accepted after the declared payload.
    let tone = fs::read(wavpack_fixture_path("tone")).unwrap();
    let tag = &tone[tone.len() - 93..];
    let tagged_path = temp.path().join("tagged.ape");
    let mut tagged = bytes.clone();
    tagged.extend_from_slice(tag);
    fs::write(&tagged_path, &tagged).unwrap();
    let (tagged_pcm, _) = read_all(StrictReader::open(&tagged_path).unwrap()).unwrap();
    assert_eq!(tagged_pcm, whole);

    let mut huge_descriptor = bytes.clone();
    ape_header_mut(&mut huge_descriptor, 8, &u32::MAX.to_le_bytes());
    let huge_path = temp.path().join("huge-descriptor.ape");
    fs::write(&huge_path, &huge_descriptor).unwrap();
    assert_eq!(
        StrictReader::open(&huge_path).unwrap_err().code(),
        ErrorCode::LimitExceeded
    );

    let mut huge_audio = bytes.clone();
    let audio_len = u64::from(u32::from_le_bytes(bytes[24..28].try_into().unwrap()))
        | (u64::from(u32::from_le_bytes(bytes[28..32].try_into().unwrap())) << 32);
    ape_header_mut(&mut huge_audio, 24, &((audio_len + 1) as u32).to_le_bytes());
    let huge_audio_path = temp.path().join("huge-audio.ape");
    fs::write(&huge_audio_path, &huge_audio).unwrap();
    assert_eq!(
        StrictReader::open(&huge_audio_path).unwrap_err().code(),
        ErrorCode::Truncated
    );

    let write_case = |name: &str, offset: usize, value: &[u8]| {
        let mut mutated = bytes.clone();
        ape_header_mut(&mut mutated, offset, value);
        let path = temp.path().join(name);
        fs::write(&path, &mutated).unwrap();
        path
    };
    let header = 52usize;
    assert_eq!(
        StrictReader::open(&write_case("bad-level.ape", header, &999u16.to_le_bytes()))
            .unwrap_err()
            .code(),
        ErrorCode::InvalidMetadata
    );
    assert_eq!(
        StrictReader::open(&write_case(
            "bad-blocks.ape",
            header + 4,
            &0u32.to_le_bytes()
        ))
        .unwrap_err()
        .code(),
        ErrorCode::LimitExceeded
    );
    assert_eq!(
        StrictReader::open(&write_case(
            "bad-final.ape",
            header + 8,
            &0u32.to_le_bytes()
        ))
        .unwrap_err()
        .code(),
        ErrorCode::InvalidMetadata
    );
    assert_eq!(
        StrictReader::open(&write_case(
            "zero-frames.ape",
            header + 12,
            &0u32.to_le_bytes()
        ))
        .unwrap_err()
        .code(),
        ErrorCode::InvalidMetadata
    );
    assert_eq!(
        StrictReader::open(&write_case("bits-8.ape", header + 16, &8u16.to_le_bytes()))
            .unwrap_err()
            .code(),
        ErrorCode::UnsupportedSampleFormat
    );
    assert_eq!(
        StrictReader::open(&write_case(
            "channels-6.ape",
            header + 18,
            &6u16.to_le_bytes()
        ))
        .unwrap_err()
        .code(),
        ErrorCode::UnsupportedSampleFormat
    );
    assert_eq!(
        StrictReader::open(&write_case(
            "bad-rate.ape",
            header + 20,
            &12_345u32.to_le_bytes()
        ))
        .unwrap_err()
        .code(),
        ErrorCode::UnsupportedSampleRate
    );

    // Seek table entry outside the declared audio payload is rejected.
    let seek_offset = header + 24; // immediately after descriptor + header block
    assert!(bytes.len() > seek_offset + 4);
    let mut bad_seek = bytes.clone();
    ape_header_mut(
        &mut bad_seek,
        seek_offset + 4,
        &(bytes.len() as u32 + 10).to_le_bytes(),
    );
    let bad_seek_path = temp.path().join("bad-seek.ape");
    fs::write(&bad_seek_path, &bad_seek).unwrap();
    assert_eq!(
        StrictReader::open(&bad_seek_path).unwrap_err().code(),
        ErrorCode::InvalidMetadata
    );
}

#[test]
fn ape_quick_uses_span_seek_and_reports_coverage() {
    let temp = TempDir::new("ape-quick");
    let bytes = fs::read(ape_fixture_path("stereo_48k_16b.ape")).unwrap();
    let tail_corrupt_path = temp.path().join("tail-corrupt.ape");
    let mut tail_corrupt = bytes.clone();
    let last = tail_corrupt.len() - 100;
    tail_corrupt[last] ^= 0xff;
    fs::write(&tail_corrupt_path, &tail_corrupt).unwrap();

    let report = super::analyze_file_quick(
        &tail_corrupt_path,
        Some((100, 300)),
        &CancelFlag::new(),
        StreamLimits::default(),
    )
    .unwrap();
    assert_eq!(report.container, ContainerKind::Ape);
    assert_eq!(report.sample_rate, 48_000);
    assert_eq!(report.bits_per_sample, 16);
    assert_eq!(report.source_frames, 9_600);
    let coverage = report.coverage.as_ref().expect("quick coverage");
    assert_eq!(coverage.source_ms, 200);
    assert_eq!(coverage.sampled_ms, 200);
    assert_eq!(coverage.analyzed_frames, 9_600);
    assert_eq!(coverage.sampled_segments, 1);

    assert!(
        super::analyze_file(
            &tail_corrupt_path,
            Some((100, 300)),
            &CancelFlag::new(),
            StreamLimits::default(),
        )
        .is_err()
    );
}

fn tta_expected_planes(frames: usize, channels: usize, bits: u16) -> Vec<Vec<i32>> {
    let mut state = 0x1234_5678u32;
    let mut planes = vec![Vec::with_capacity(frames); channels];
    for _ in 0..frames {
        for plane in &mut planes {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let value = match bits {
                16 => (state >> 16) as i32 - 0x8000,
                24 => (state >> 8) as i32 - 0x80_0000,
                _ => unreachable!(),
            };
            plane.push(value);
        }
    }
    planes
}

fn tta_header_crc(bytes: &mut [u8], header_at: usize) {
    let crc = crate::decode::tta::crc32_ieee(&bytes[header_at..header_at + 18]);
    bytes[header_at + 18..header_at + 22].copy_from_slice(&crc.to_le_bytes());
}

fn tta_seek_entries(bytes: &[u8], header_at: usize) -> Vec<u32> {
    let total = u32::from_le_bytes(bytes[header_at + 14..header_at + 18].try_into().unwrap());
    let rate = u32::from_le_bytes(bytes[header_at + 10..header_at + 14].try_into().unwrap());
    let regular = (u64::from(rate) * 256 / 245) as u32;
    let frames = total / regular + u32::from(total % regular != 0);
    let seek = header_at + 22;
    (0..frames as usize)
        .map(|index| {
            let offset = seek + index * 4;
            u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
        })
        .collect()
}

fn tta_fix_seek_crc(bytes: &mut [u8], header_at: usize) {
    let entries = tta_seek_entries(bytes, header_at).len();
    let start = header_at + 22;
    let entries_len = entries * 4;
    let crc = crate::decode::tta::crc32_ieee(&bytes[start..start + entries_len]);
    bytes[start + entries_len..start + entries_len + 4].copy_from_slice(&crc.to_le_bytes());
}

fn tta_payload_start(bytes: &[u8], header_at: usize) -> usize {
    header_at + 22 + tta_seek_entries(bytes, header_at).len() * 4 + 4
}

#[test]
fn tta_probe_stream_span_and_quick() {
    struct Case {
        name: &'static str,
        rate: u32,
        channels: usize,
        bits: u16,
        frames: usize,
    }
    let cases = [
        Case {
            name: "audio_test/tta_22k_16b_stereo.tta",
            rate: 22_050,
            channels: 2,
            bits: 16,
            frames: 26_460,
        },
        Case {
            name: "audio_test/tta_48k_24b_mono.tta",
            rate: 48_000,
            channels: 1,
            bits: 24,
            frames: 24_000,
        },
        Case {
            name: "audio_test/tta_51_48k_16b.tta",
            rate: 48_000,
            channels: 6,
            bits: 16,
            frames: 4_800,
        },
    ];
    for case in cases {
        let path = fixture_path(case.name);
        let reader =
            StrictReader::open_file(OpenFile::open_read_only(&path).unwrap(), None, 512).unwrap();
        let probe = reader.probe().clone();
        assert_eq!(probe.container, ContainerKind::Tta, "{}", case.name);
        assert_eq!(probe.codec, CodecKind::TtaInteger, "{}", case.name);
        assert_eq!(
            probe.sample_format,
            super::SampleFormat::Integer,
            "{}",
            case.name
        );
        assert!(!probe.lossy, "{}", case.name);
        assert_eq!(probe.sample_rate, case.rate, "{}", case.name);
        assert_eq!(probe.channels as usize, case.channels, "{}", case.name);
        assert_eq!(probe.bits_per_sample, case.bits, "{}", case.name);
        assert_eq!(probe.total_frames, case.frames as u64, "{}", case.name);
        assert_eq!(probe.source_frames, case.frames as u64, "{}", case.name);
        assert_eq!(probe.downmixed_from_channels, None, "{}", case.name);
        for block in ["stream_header", "seek_table"] {
            assert!(
                probe.metadata_blocks.iter().any(|name| name == block),
                "{} missing {block}",
                case.name
            );
        }
        let expected = tta_expected_planes(case.frames, case.channels, case.bits);
        let (whole, _) = read_all(reader).unwrap();
        assert_eq!(whole, expected, "{}", case.name);

        let total_ms = case.frames as u64 * 1000 / u64::from(case.rate);
        let spans: Vec<(u64, u64)> = if case.name.contains("stereo") {
            vec![(0, 300), (900, 1_150)]
        } else {
            vec![(0, total_ms / 4), (total_ms / 3, total_ms * 2 / 3)]
        };
        for (start_ms, end_ms) in spans {
            let expected_start = crate::decode::ms_to_frames(start_ms, case.rate) as usize;
            let expected_end = crate::decode::ms_to_frames(end_ms, case.rate) as usize;
            for mode in [FlacSpanMode::FullFile, FlacSpanMode::SeekSpan] {
                let span_reader = StrictReader::open_file_with_flac_span_mode(
                    OpenFile::open_read_only(&path).unwrap(),
                    Some((start_ms, end_ms)),
                    256,
                    mode,
                )
                .unwrap();
                assert_eq!(
                    span_reader.probe().source_frames,
                    (expected_end - expected_start) as u64,
                    "{} span {start_ms}..{end_ms} {mode:?}",
                    case.name
                );
                let (span, _) = read_all(span_reader).unwrap();
                for channel in 0..case.channels {
                    assert_eq!(
                        span[channel],
                        expected[channel][expected_start..expected_end],
                        "{} span {start_ms}..{end_ms} {mode:?} ch {channel}",
                        case.name
                    );
                }
            }
        }

        let quick =
            super::analyze_file_quick(&path, None, &CancelFlag::new(), StreamLimits::default())
                .unwrap();
        assert_eq!(quick.container, ContainerKind::Tta, "{}", case.name);
        assert_eq!(quick.sample_rate, case.rate, "{}", case.name);
        assert_eq!(quick.source_frames, case.frames as u64, "{}", case.name);
        assert_eq!(quick.channels.len(), case.channels, "{}", case.name);
        assert!(quick.coverage.is_some(), "{}", case.name);
        let reference = super::evidence::analyze_file_quick_streaming_reference(
            &path,
            None,
            &CancelFlag::new(),
            StreamLimits::default(),
        )
        .unwrap();
        assert_eq!(quick, reference, "{} quick reference", case.name);
        let full =
            super::analyze_file(&path, None, &CancelFlag::new(), StreamLimits::default()).unwrap();
        assert_eq!(full.container, ContainerKind::Tta, "{}", case.name);
        assert_eq!(full.channels.len(), case.channels, "{}", case.name);
    }
}

#[test]
fn tta_id3v2_prefix_and_trailing_tags_are_accepted() {
    let temp = TempDir::new("tta-tags");
    let base = fs::read(fixture_path("audio_test/tta_48k_24b_mono.tta")).unwrap();
    let expected = tta_expected_planes(24_000, 1, 24);

    let mut prefixed = b"ID3\x04\x00\x00\x00\x00\x00\x00".to_vec();
    prefixed.extend_from_slice(&base);
    let prefixed_path = temp.path().join("prefixed.tta");
    fs::write(&prefixed_path, &prefixed).unwrap();
    let reader = StrictReader::open(&prefixed_path).unwrap();
    assert_eq!(reader.probe().container, ContainerKind::Tta);
    assert!(
        reader
            .probe()
            .metadata_blocks
            .iter()
            .any(|block| block == "id3v2")
    );
    let (decoded, _) = read_all(reader).unwrap();
    assert_eq!(decoded, expected);

    let tone =
        fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/corpus/wavpack/tone.wv"))
            .unwrap();
    let tag = &tone[tone.len() - 93..];
    let mut tagged = base.clone();
    tagged.extend_from_slice(tag);
    let tagged_path = temp.path().join("tagged.tta");
    fs::write(&tagged_path, &tagged).unwrap();
    let (decoded, _) = read_all(StrictReader::open(&tagged_path).unwrap()).unwrap();
    assert_eq!(decoded, expected);
}

#[test]
fn tta_quick_uses_frame_seek_and_spans() {
    let temp = TempDir::new("tta-quick");
    let bytes = fs::read(fixture_path("audio_test/tta_22k_16b_stereo.tta")).unwrap();
    let entries = tta_seek_entries(&bytes, 0);
    assert_eq!(entries.len(), 2);
    let payload = tta_payload_start(&bytes, 0);
    let first_frame_end = payload + entries[0] as usize;
    assert!(first_frame_end < bytes.len());

    let mut corrupt = bytes.clone();
    corrupt[payload + 16] ^= 0xff;
    let corrupt_path = temp.path().join("first-frame-corrupt.tta");
    fs::write(&corrupt_path, &corrupt).unwrap();
    assert!(
        super::analyze_file(
            &corrupt_path,
            Some((1_050, 1_150)),
            &CancelFlag::new(),
            StreamLimits::default(),
        )
        .is_err()
    );

    let expected = tta_expected_planes(26_460, 2, 16);
    let start = crate::decode::ms_to_frames(1_050, 22_050) as usize;
    let end = crate::decode::ms_to_frames(1_150, 22_050) as usize;
    let report = super::analyze_file_quick(
        &corrupt_path,
        Some((1_050, 1_150)),
        &CancelFlag::new(),
        StreamLimits::default(),
    )
    .unwrap();
    assert_eq!(report.container, ContainerKind::Tta);
    assert_eq!(report.source_frames, (end - start) as u64);
    assert_eq!(report.sample_rate, 22_050);
    let coverage = report.coverage.as_ref().expect("quick coverage");
    assert_eq!(coverage.source_ms, 100);
    assert_eq!(coverage.sampled_ms, 100);
    assert_eq!(coverage.analyzed_frames, (end - start) as u64);
    assert_eq!(report.channels.len(), 2);
    let _ = expected;
}

#[test]
fn tta_rejects_malformed_headers_seek_tables_and_frames() {
    let temp = TempDir::new("tta-bad");
    let write = |name: &str, bytes: &[u8]| -> PathBuf {
        let path = temp.path().join(name);
        fs::write(&path, bytes).unwrap();
        path
    };
    let open_error = |path: &Path| StrictReader::open(path).unwrap_err().code();
    let base = fs::read(fixture_path("audio_test/tta_22k_16b_stereo.tta")).unwrap();
    let entries = tta_seek_entries(&base, 0);
    let payload = tta_payload_start(&base, 0);
    assert_eq!(entries.len(), 2);

    let mut bad_header_crc = base.clone();
    bad_header_crc[18] ^= 0xff;
    assert_eq!(
        open_error(&write("bad-header-crc.tta", &bad_header_crc)),
        ErrorCode::BadChecksum
    );

    let mut format2 = base.clone();
    format2[4..6].copy_from_slice(&2u16.to_le_bytes());
    tta_header_crc(&mut format2, 0);
    assert_eq!(
        open_error(&write("format2.tta", &format2)),
        ErrorCode::UnsupportedCodec
    );

    let mut format3 = base.clone();
    format3[4..6].copy_from_slice(&3u16.to_le_bytes());
    tta_header_crc(&mut format3, 0);
    assert_eq!(
        open_error(&write("format3.tta", &format3)),
        ErrorCode::UnsupportedCodec
    );

    for (name, offset, value) in [
        ("zero-channels.tta", 6usize, 0u16),
        ("seven-channels.tta", 6, 7),
        ("eight-bits.tta", 8, 8),
        ("thirty-two-bits.tta", 8, 32),
    ] {
        let mut mutated = base.clone();
        mutated[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
        tta_header_crc(&mut mutated, 0);
        assert_eq!(
            open_error(&write(name, &mutated)),
            ErrorCode::UnsupportedSampleFormat,
            "{name}"
        );
    }

    let mut rate = base.clone();
    rate[10..14].copy_from_slice(&12_345u32.to_le_bytes());
    tta_header_crc(&mut rate, 0);
    assert_eq!(
        open_error(&write("bad-rate.tta", &rate)),
        ErrorCode::UnsupportedSampleRate
    );

    let mut empty = base.clone();
    empty[14..18].copy_from_slice(&0u32.to_le_bytes());
    tta_header_crc(&mut empty, 0);
    assert_eq!(
        open_error(&write("empty.tta", &empty)),
        ErrorCode::InvalidMetadata
    );

    let mut bad_seek_crc = base.clone();
    let seek_crc_offset = 22 + entries.len() * 4;
    bad_seek_crc[seek_crc_offset] ^= 0xff;
    assert_eq!(
        open_error(&write("bad-seek-crc.tta", &bad_seek_crc)),
        ErrorCode::BadChecksum
    );

    let mut short_frame = base.clone();
    short_frame[22..26].copy_from_slice(&3u32.to_le_bytes());
    tta_fix_seek_crc(&mut short_frame, 0);
    assert_eq!(
        open_error(&write("short-frame.tta", &short_frame)),
        ErrorCode::InvalidMetadata
    );

    let mut huge_frame = base.clone();
    huge_frame[22..26].copy_from_slice(&(base.len() as u32).to_le_bytes());
    tta_fix_seek_crc(&mut huge_frame, 0);
    assert_eq!(
        open_error(&write("huge-frame.tta", &huge_frame)),
        ErrorCode::Truncated
    );

    assert_eq!(
        open_error(&write("truncated.tta", &base[..base.len() - 1])),
        ErrorCode::Truncated
    );

    let mut trailing = base.clone();
    trailing.extend_from_slice(b"junk");
    assert_eq!(
        open_error(&write("trailing.tta", &trailing)),
        ErrorCode::InvalidMetadata
    );

    let mut corrupt_frame = base.clone();
    corrupt_frame[payload + 16] ^= 0xff;
    let corrupt_path = write("corrupt-frame.tta", &corrupt_frame);
    let error = StrictReader::open(&corrupt_path)
        .and_then(read_all)
        .unwrap_err();
    assert_eq!(error.code(), ErrorCode::BadChecksum);

    let mut bad_seek_end = base.clone();
    bad_seek_end[22..26].copy_from_slice(&((base.len() - payload) as u32).to_le_bytes());
    tta_fix_seek_crc(&mut bad_seek_end, 0);
    let error = StrictReader::open(&write("bad-seek-end.tta", &bad_seek_end));
    assert!(error.is_err());
}

fn shn_lcg(frames: usize, channels: usize, bits: u16, seed: u32) -> Vec<Vec<i32>> {
    let mut state = seed;
    let mut planes = vec![Vec::with_capacity(frames); channels];
    for _ in 0..frames {
        for plane in &mut planes {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let value = match bits {
                16 => (state >> 16) as i32 - 0x8000,
                8 => ((state >> 24) & 0xFF) as i32,
                _ => unreachable!(),
            };
            plane.push(value);
        }
    }
    planes
}

fn shn_expected(name: &str) -> (u32, u16, u16, u64, Vec<Vec<i32>>) {
    match name {
        "shn_44k_16b_stereo.shn" => {
            let mut planes = shn_lcg(12_345, 2, 16, 0x1234_5678);
            for plane in &mut planes {
                for sample in &mut plane[5 * 256..6 * 256] {
                    *sample = 0;
                }
            }
            (44_100, 2, 16, 12_345, planes)
        }
        "shn_48k_16b_mono_qlpc.shn" => {
            let mut planes = shn_lcg(1_280, 1, 16, 0x2468_ACE0);
            for sample in &mut planes[0][3 * 256..4 * 256] {
                *sample = 0;
            }
            (48_000, 1, 16, 1_280, planes)
        }
        "shn_22k_8b_mono.shn" => {
            let mut planes = shn_lcg(600, 1, 8, 0x0BAD_F00D);
            for sample in &mut planes[0][256..512] {
                *sample = 0;
            }
            for sample in &mut planes[0] {
                *sample -= 128;
            }
            (22_050, 1, 8, 600, planes)
        }
        "shn_44k_16b_aiff_mono.shn" => {
            let planes = shn_lcg(500, 1, 16, 0x1357_9BDF);
            (44_100, 1, 16, 500, planes)
        }
        _ => panic!("unknown fixture {name}"),
    }
}

#[test]
fn shn_probe_stream_span_and_quick() {
    for name in [
        "shn_44k_16b_stereo.shn",
        "shn_48k_16b_mono_qlpc.shn",
        "shn_22k_8b_mono.shn",
        "shn_44k_16b_aiff_mono.shn",
    ] {
        let path = fixture_path("audio_test").join(name);
        let (rate, channels, bits, frames, expected) = shn_expected(name);
        let reader =
            StrictReader::open_file(OpenFile::open_read_only(&path).unwrap(), None, 128).unwrap();
        let probe = reader.probe().clone();
        assert_eq!(probe.container, ContainerKind::Shn, "{name}");
        assert_eq!(probe.codec, CodecKind::ShnInteger, "{name}");
        assert_eq!(probe.sample_format, super::SampleFormat::Integer, "{name}");
        assert!(!probe.lossy, "{name}");
        assert_eq!(probe.sample_rate, rate, "{name}");
        assert_eq!(probe.channels, channels, "{name}");
        assert_eq!(probe.bits_per_sample, bits, "{name}");
        assert_eq!(probe.total_frames, frames, "{name}");
        assert_eq!(probe.source_frames, frames, "{name}");
        assert!(
            probe
                .metadata_blocks
                .iter()
                .any(|block| block == "stream_header"),
            "{name}"
        );
        let verbatim = if name.contains("aiff") {
            "verbatim_aiff"
        } else {
            "verbatim_wave"
        };
        assert!(
            probe.metadata_blocks.iter().any(|block| block == verbatim),
            "{name}"
        );
        let (decoded, _) = read_all(reader).unwrap();
        assert_eq!(decoded, expected, "{name}");

        let duration_ms = frames * 1000 / u64::from(rate);
        let spans: Vec<(u64, u64)> = if duration_ms >= 20 {
            vec![(0, duration_ms / 4), (duration_ms / 3, duration_ms * 2 / 3)]
        } else {
            vec![(0, duration_ms / 2), (1, duration_ms)]
        };
        for (start_ms, end_ms) in spans {
            let start = crate::decode::ms_to_frames(start_ms, rate) as usize;
            let end = crate::decode::ms_to_frames(end_ms, rate) as usize;
            if start >= end || end > frames as usize {
                continue;
            }
            for mode in [FlacSpanMode::FullFile, FlacSpanMode::SeekSpan] {
                let span_reader = StrictReader::open_file_with_flac_span_mode(
                    OpenFile::open_read_only(&path).unwrap(),
                    Some((start_ms, end_ms)),
                    64,
                    mode,
                )
                .unwrap();
                assert_eq!(
                    span_reader.probe().source_frames,
                    (end - start) as u64,
                    "{name} span {start_ms}..{end_ms} {mode:?}"
                );
                let (span, _) = read_all(span_reader).unwrap();
                for channel in 0..channels as usize {
                    assert_eq!(
                        span[channel],
                        expected[channel][start..end],
                        "{name} span {start_ms}..{end_ms} {mode:?} ch {channel}"
                    );
                }
            }
        }

        let quick =
            super::analyze_file_quick(&path, None, &CancelFlag::new(), StreamLimits::default())
                .unwrap();
        assert_eq!(quick.container, ContainerKind::Shn, "{name}");
        assert_eq!(quick.sample_rate, rate, "{name}");
        assert_eq!(quick.source_frames, frames, "{name}");
        assert_eq!(quick.channels.len(), channels as usize, "{name}");
        assert!(quick.coverage.is_some(), "{name}");
        let reference = super::evidence::analyze_file_quick_streaming_reference(
            &path,
            None,
            &CancelFlag::new(),
            StreamLimits::default(),
        )
        .unwrap();
        assert_eq!(quick, reference, "{name} quick reference");
        let full =
            super::analyze_file(&path, None, &CancelFlag::new(), StreamLimits::default()).unwrap();
        assert_eq!(full.container, ContainerKind::Shn, "{name}");
        assert_eq!(full.channels.len(), channels as usize, "{name}");
    }
}

#[test]
fn shn_rejects_malformed_versions_spans_and_truncation() {
    let temp = TempDir::new("shn-bad");
    let base = fs::read(fixture_path("audio_test/shn_22k_8b_mono.shn")).unwrap();
    assert_eq!(&base[..4], b"ajkg");
    let write = |name: &str, bytes: &[u8]| -> PathBuf {
        let path = temp.path().join(name);
        fs::write(&path, bytes).unwrap();
        path
    };

    let mut version_one = base.clone();
    version_one[4] = 1;
    assert_eq!(
        StrictReader::open(&write("version1.shn", &version_one))
            .unwrap_err()
            .code(),
        ErrorCode::UnsupportedCodec
    );

    let mut version_three = base.clone();
    version_three[4] = 3;
    let path = write("version3.shn", &version_three);
    let reader = StrictReader::open(&path).unwrap();
    let (decoded, _) = read_all(reader).unwrap();
    let expected = shn_expected("shn_22k_8b_mono.shn").4;
    assert_eq!(decoded, expected);

    let path = write("truncated.shn", &base[..base.len() - 40]);
    let result = StrictReader::open(&path).and_then(read_all);
    assert!(result.is_err());

    let path = fixture_path("audio_test/shn_44k_16b_stereo.shn");
    assert_eq!(
        StrictReader::open_file_with_flac_span_mode(
            OpenFile::open_read_only(&path).unwrap(),
            None,
            256,
            FlacSpanMode::SeekSpan,
        )
        .unwrap_err()
        .code(),
        ErrorCode::SpecMismatch
    );
    assert_eq!(
        StrictReader::open_file_with_flac_span_mode(
            OpenFile::open_read_only(&path).unwrap(),
            Some((0, 10_000_000)),
            256,
            FlacSpanMode::SeekSpan,
        )
        .unwrap_err()
        .code(),
        ErrorCode::CueSpanInvalid
    );
}

#[test]
fn wavpack_16_and_24_bit_probe_stream_and_span() {
    let tone = wavpack_fixture_path("tone");
    let reader =
        StrictReader::open_file(OpenFile::open_read_only(&tone).unwrap(), None, 1_000).unwrap();
    let probe = reader.probe().clone();
    assert_eq!(probe.container, ContainerKind::WavPack);
    assert_eq!(probe.codec, CodecKind::WavPackInteger);
    assert_eq!(probe.sample_rate, 48_000);
    assert_eq!(probe.channels, 2);
    assert_eq!(probe.bits_per_sample, 16);
    assert_eq!(probe.total_frames, 19_200);
    assert_eq!(probe.span, None);
    assert_eq!(probe.source_frames, 19_200);
    assert!(
        probe
            .metadata_blocks
            .iter()
            .any(|block| block == "packed_samples")
    );
    let (whole, chunks) = read_all(reader).unwrap();
    assert_eq!(chunks, 23);
    assert_eq!(whole[0].len(), 19_200);
    assert_eq!(whole[1].len(), 19_200);
    assert_eq!(
        pcm_sha256(&whole, 16),
        "78f1f3cfb72357cae51c047cd823b27aefe47d784e5b306a9ae70eda1c36ef90"
    );

    for (start_ms, end_ms) in [(0u64, 10u64), (20, 150), (80, 170), (300, 399)] {
        let expected_start = ((start_ms * 48_000) / 1_000) as usize;
        let expected_end = ((end_ms * 48_000) / 1_000) as usize;
        for mode in [FlacSpanMode::FullFile, FlacSpanMode::SeekSpan] {
            let span_reader = StrictReader::open_file_with_flac_span_mode(
                OpenFile::open_read_only(&tone).unwrap(),
                Some((start_ms, end_ms)),
                777,
                mode,
            )
            .unwrap();
            assert_eq!(
                span_reader.probe().source_frames,
                (expected_end - expected_start) as u64
            );
            let (span, _) = read_all(span_reader).unwrap();
            for channel in 0..2 {
                assert_eq!(
                    span[channel],
                    whole[channel][expected_start..expected_end],
                    "span {start_ms}..{end_ms} ms channel {channel} mode {mode:?}"
                );
            }
        }
    }
    assert_eq!(
        StrictReader::open_file_with_flac_span_mode(
            OpenFile::open_read_only(&tone).unwrap(),
            None,
            777,
            FlacSpanMode::SeekSpan,
        )
        .unwrap_err()
        .code(),
        ErrorCode::SpecMismatch
    );

    let fixture_24 = wavpack_fixture_path("audio_test/stereo_96k_24b.wv");
    let reader =
        StrictReader::open_file(OpenFile::open_read_only(&fixture_24).unwrap(), None, 1_024)
            .unwrap();
    let probe = reader.probe().clone();
    assert_eq!(probe.container, ContainerKind::WavPack);
    assert_eq!(probe.codec, CodecKind::WavPackInteger);
    assert_eq!(probe.sample_rate, 96_000);
    assert_eq!(probe.channels, 2);
    assert_eq!(probe.bits_per_sample, 24);
    assert_eq!(probe.total_frames, 9_600);
    let (whole_24, _) = read_all(reader).unwrap();
    assert_eq!(
        pcm_sha256(&whole_24, 24),
        "342e76aa98005ab70d5eadd5237b9b03551ae2d43cee47b57c5376979398f5a5"
    );
    assert!(
        whole_24
            .iter()
            .flatten()
            .all(|sample| (-8_388_608..8_388_608).contains(sample))
    );

    let span_reader = StrictReader::open_file_with_flac_span_mode(
        OpenFile::open_read_only(&fixture_24).unwrap(),
        Some((20, 70)),
        512,
        FlacSpanMode::SeekSpan,
    )
    .unwrap();
    assert_eq!(span_reader.probe().source_frames, 4_800);
    let (span_24, _) = read_all(span_reader).unwrap();
    assert_eq!(span_24[0], whole_24[0][1_920..6_720]);
    assert_eq!(span_24[1], whole_24[1][1_920..6_720]);
}

#[test]
fn multichannel_lossless_probe_streams_and_analyzes_each_channel() {
    let frames = 4_800usize;
    let base = [
        1_000_000i32,
        -2_000_000,
        3_000_000,
        4_000_000,
        5_000_000,
        -6_000_000,
    ];
    let expected: Vec<Vec<i32>> = (0..6)
        .map(|channel| {
            (0..frames)
                .map(|frame| {
                    let step = (frame % 17) as i32 * if channel % 2 == 0 { 1_000 } else { -1_000 };
                    base[channel] + step
                })
                .collect()
        })
        .collect();
    let fixtures = [
        ("audio_test/flac_51_48k_24b.flac", ContainerKind::Flac),
        ("audio_test/wav_51_48k_24b.wav", ContainerKind::Wav),
        ("audio_test/alac_51_48k_24b.m4a", ContainerKind::Alac),
        ("audio_test/aiff_51_48k_24b.aiff", ContainerKind::Aiff),
        ("audio_test/wavpack_51_48k_24b.wv", ContainerKind::WavPack),
        ("audio_test/caf_lpcm_51_48k_24b.caf", ContainerKind::Caf),
    ];
    for (name, container) in fixtures {
        let path = fixture_path(name);
        let reader = StrictReader::open(&path).unwrap();
        let probe = reader.probe().clone();
        assert_eq!(probe.container, container, "{name}");
        assert_eq!(probe.sample_format, super::SampleFormat::Integer, "{name}");
        assert_eq!(probe.sample_rate, 48_000, "{name}");
        assert_eq!(probe.channels, 6, "{name}");
        assert_eq!(probe.bits_per_sample, 24, "{name}");
        assert_eq!(probe.total_frames, frames as u64, "{name}");
        assert_eq!(probe.downmixed_from_channels, None, "{name}");
        let (whole, _) = read_all(reader).unwrap();
        assert_eq!(whole, expected, "{name}");

        for mode in [FlacSpanMode::FullFile, FlacSpanMode::SeekSpan] {
            let span_reader = StrictReader::open_file_with_flac_span_mode(
                OpenFile::open_read_only(&path).unwrap(),
                Some((10, 30)),
                256,
                mode,
            )
            .unwrap();
            assert_eq!(span_reader.probe().channels, 6, "{name} {mode:?}");
            assert_eq!(span_reader.probe().source_frames, 960, "{name} {mode:?}");
            let (span, _) = read_all(span_reader).unwrap();
            for channel in 0..6 {
                assert_eq!(
                    span[channel],
                    expected[channel][480..1_440],
                    "{name} {mode:?} channel {channel}"
                );
            }
        }

        let report =
            super::analyze_file(&path, None, &CancelFlag::new(), StreamLimits::default()).unwrap();
        assert_eq!(report.container, container, "{name}");
        assert_eq!(report.channels.len(), 6, "{name}");
        assert_eq!(report.downmixed_from_channels, None, "{name}");
        let quick =
            super::analyze_file_quick(&path, None, &CancelFlag::new(), StreamLimits::default())
                .unwrap();
        assert_eq!(quick.channels.len(), 6, "{name}");
        assert_eq!(quick.source_frames, frames as u64, "{name}");
        assert!(quick.coverage.is_some(), "{name}");
    }
}

#[test]
fn wavpack_multichannel_sets_spans_and_malformed_shapes() {
    let fixture = fixture_path("audio_test/wavpack_51_48k_24b.wv");
    let reader =
        StrictReader::open_file(OpenFile::open_read_only(&fixture).unwrap(), None, 333).unwrap();
    let probe = reader.probe().clone();
    assert_eq!(probe.container, ContainerKind::WavPack);
    assert_eq!(probe.codec, CodecKind::WavPackInteger);
    assert_eq!(probe.sample_rate, 48_000);
    assert_eq!(probe.bits_per_sample, 24);
    assert_eq!(probe.channels, 6);
    assert_eq!(probe.total_frames, 4_800);
    assert!(
        probe
            .metadata_blocks
            .iter()
            .any(|block| block == "multichannel_info")
    );
    assert!(
        probe
            .metadata_blocks
            .iter()
            .any(|block| block == "int32_info")
    );

    let frames = 4_800usize;
    let base = [
        1_000_000i32,
        -2_000_000,
        3_000_000,
        4_000_000,
        5_000_000,
        -6_000_000,
    ];
    let expected: Vec<Vec<i32>> = (0..6)
        .map(|channel| {
            (0..frames)
                .map(|frame| {
                    let step = (frame % 17) as i32 * if channel % 2 == 0 { 1_000 } else { -1_000 };
                    base[channel] + step
                })
                .collect()
        })
        .collect();
    let (whole, _) = read_all(reader).unwrap();
    assert_eq!(whole, expected);

    // A span starting in the third set must seek over earlier sets and
    // return exact per-channel samples across the following set boundaries.
    for mode in [FlacSpanMode::FullFile, FlacSpanMode::SeekSpan] {
        let span_reader = StrictReader::open_file_with_flac_span_mode(
            OpenFile::open_read_only(&fixture).unwrap(),
            Some((50, 90)),
            333,
            mode,
        )
        .unwrap();
        assert_eq!(span_reader.probe().source_frames, 1_920);
        let (span, _) = read_all(span_reader).unwrap();
        for channel in 0..6 {
            assert_eq!(
                span[channel],
                expected[channel][2_400..4_320],
                "wavpack span {mode:?} channel {channel}"
            );
        }
    }

    let bytes = fs::read(&fixture).unwrap();
    let temp = TempDir::new("wavpack-multichannel-bad");

    // Missing channel info on a >2-channel stream must fail at open.
    let mut missing_info = bytes.clone();
    let info_offset = wavpack_subblock_offset(&missing_info, 0x0d).expect("0x0D sub-block");
    missing_info[info_offset] = 0x2d;
    let missing_path = temp.path().join("missing-info.wv");
    fs::write(&missing_path, &missing_info).unwrap();
    assert_eq!(
        StrictReader::open(&missing_path).unwrap_err().code(),
        ErrorCode::SpecMismatch
    );

    // The channel-info count must match the decoded member width.
    let mut bad_count = bytes.clone();
    bad_count[info_offset + 2] = 5;
    let count_path = temp.path().join("bad-count.wv");
    fs::write(&count_path, &bad_count).unwrap();
    let count_error = StrictReader::open(&count_path).unwrap_err();
    assert_eq!(
        count_error.code(),
        ErrorCode::SpecMismatch,
        "{count_error:?}"
    );

    // Corrupting a later set's member block fails FullFile mode but does
    // not prevent a SeekSpan that stops before that set.
    let offsets = wavpack_block_offsets(&bytes);
    assert!(offsets.len() >= 12, "fixture should contain multiple sets");
    let mut corrupt = bytes.clone();
    let last_block = *offsets.last().unwrap();
    let corrupt_index = last_block + 60;
    corrupt[corrupt_index] ^= 0xff;
    let corrupt_path = temp.path().join("corrupt-later-set.wv");
    fs::write(&corrupt_path, &corrupt).unwrap();
    let full_error =
        StrictReader::open_file(OpenFile::open_read_only(&corrupt_path).unwrap(), None, 333)
            .and_then(read_all)
            .unwrap_err();
    assert!(
        matches!(
            full_error.code(),
            ErrorCode::BadChecksum | ErrorCode::DecodeFailed | ErrorCode::InvalidMetadata
        ),
        "{full_error:?}"
    );
    let early_reader = StrictReader::open_file_with_flac_span_mode(
        OpenFile::open_read_only(&corrupt_path).unwrap(),
        Some((0, 10)),
        333,
        FlacSpanMode::SeekSpan,
    )
    .unwrap();
    let (early, _) = read_all(early_reader).unwrap();
    assert_eq!(early[0], expected[0][..480]);

    // Nine channels exceed the strict per-channel analysis bound.
    let nine_channel: Vec<i32> = (0..64 * 9).map(|index| (index % 101 - 50) * 1000).collect();
    let encoded = oxideav_wavpack::encode_multichannel_stream(&nine_channel, 9, 64, 2).unwrap();
    let nine_path = temp.path().join("nine-channels.wv");
    fs::write(&nine_path, encoded).unwrap();
    assert_eq!(
        StrictReader::open(&nine_path).unwrap_err().code(),
        ErrorCode::UnsupportedSampleFormat
    );
}

#[test]
fn wavpack_dsd_rejects_corruption_and_bad_rates() {
    let temp = TempDir::new("wavpack-dsd-bad");
    let valid = fs::read(fixture_path("audio_test/dsd64_tone.wv")).unwrap();
    let write = |name: &str, bytes: &[u8]| -> PathBuf {
        let path = temp.path().join(name);
        fs::write(&path, bytes).unwrap();
        path
    };
    // Find the 0x0E payload and corrupt a coded byte inside it to trip the
    // DSD block CRC.
    let sub_offset = wavpack_subblock_offset(&valid, 0x0e).expect("DSD sub-block");
    let header_len = if valid[sub_offset] & 0x80 != 0 { 4 } else { 2 };
    let payload = sub_offset + header_len;
    let mut corrupt = valid.clone();
    corrupt[payload + 64] ^= 0x01;
    let error = StrictReader::open(&write("corrupt-dsd.wv", &corrupt))
        .and_then(read_all_dsd)
        .unwrap_err();
    assert!(
        matches!(
            error.code(),
            ErrorCode::BadChecksum | ErrorCode::DecodeFailed | ErrorCode::InvalidMetadata
        ),
        "{error:?}"
    );

    let mut bad_rate = valid.clone();
    bad_rate[payload] = 7; // rate shift 7 -> unsupported native DSD rate
    assert_eq!(
        StrictReader::open(&write("bad-dsd-rate.wv", &bad_rate))
            .unwrap_err()
            .code(),
        ErrorCode::UnsupportedSampleRate
    );

    let mut bad_mode = valid.clone();
    bad_mode[payload + 1] = 2;
    assert_eq!(
        StrictReader::open(&write("bad-dsd-mode.wv", &bad_mode))
            .unwrap_err()
            .code(),
        ErrorCode::InvalidMetadata
    );

    let mut pcm_flag = valid.clone();
    mutate_wavpack_header_flags(&mut pcm_flag, |flags| flags | (1 << 7));
    assert_eq!(
        StrictReader::open(&write("dsd-float-flag.wv", &pcm_flag))
            .unwrap_err()
            .code(),
        ErrorCode::UnsupportedSampleFormat
    );

    // Multichannel DSD without the first member's 0x0D channel info fails.
    let multichannel = fs::read(fixture_path("audio_test/dsd64_51.wv")).unwrap();
    let info_offset = wavpack_subblock_offset(&multichannel, 0x0d).expect("0x0D sub-block");
    let mut missing_info = multichannel;
    missing_info[info_offset] = 0x2d;
    let path = write("dsd-missing-channel-info.wv", &missing_info);
    assert_eq!(
        StrictReader::open(&path).unwrap_err().code(),
        ErrorCode::SpecMismatch
    );
}

#[test]
fn wavpack_multichannel_float_analyzes_each_channel() {
    let temp = TempDir::new("wavpack-multichannel-float");
    let frames = 256usize;
    let channels = 4usize;
    let pcm: Vec<f32> = (0..frames * channels)
        .map(|index| {
            let frame = index / channels;
            let channel = index % channels;
            ((frame % 37) as f32 - 18.0) / 32.0 + channel as f32 * 0.0625
        })
        .collect();
    let encoded = oxideav_wavpack::set_stream_sample_rate(
        &oxideav_wavpack::encode_multichannel_stream_float(
            &pcm,
            channels,
            64,
            oxideav_wavpack::DecorrProfile::Fast,
        )
        .unwrap(),
        48_000,
    )
    .unwrap();
    let path = temp.path().join("float4.wv");
    fs::write(&path, encoded).unwrap();

    let reader = StrictReader::open(&path).unwrap();
    let probe = reader.probe().clone();
    assert_eq!(probe.container, ContainerKind::WavPack);
    assert_eq!(probe.codec, CodecKind::WavPackFloat);
    assert_eq!(probe.sample_format, super::SampleFormat::Float);
    assert_eq!(probe.channels, 4);
    assert_eq!(probe.bits_per_sample, 32);
    assert_eq!(probe.total_frames, frames as u64);
    let (decoded, _) = read_all_float(reader).unwrap();
    let expected: Vec<Vec<f64>> = (0..channels)
        .map(|channel| {
            (0..frames)
                .map(|frame| {
                    f64::from(((frame % 37) as f32 - 18.0) / 32.0 + channel as f32 * 0.0625)
                })
                .collect()
        })
        .collect();
    assert_eq!(decoded, expected);

    let report =
        super::analyze_file(&path, None, &CancelFlag::new(), StreamLimits::default()).unwrap();
    assert_eq!(report.channels.len(), 4);
    assert_eq!(report.sample_format, super::SampleFormat::Float);
}

fn caf_chunk(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + payload.len());
    out.extend_from_slice(id);
    out.extend_from_slice(&(payload.len() as i64).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

fn caf_desc(
    rate: u32,
    format: &[u8; 4],
    flags: u32,
    bpp: u32,
    fpp: u32,
    channels: u32,
    bits: u32,
) -> Vec<u8> {
    let mut desc = Vec::with_capacity(32);
    desc.extend_from_slice(&f64::from(rate).to_be_bytes());
    desc.extend_from_slice(format);
    desc.extend_from_slice(&flags.to_be_bytes());
    desc.extend_from_slice(&bpp.to_be_bytes());
    desc.extend_from_slice(&fpp.to_be_bytes());
    desc.extend_from_slice(&channels.to_be_bytes());
    desc.extend_from_slice(&bits.to_be_bytes());
    desc
}

fn caf_lpcm_file(rate: u32, channels: u32, bits: u32, flags: u32, data: &[u8]) -> Vec<u8> {
    let bpp = channels * (bits / 8);
    let mut out = b"caff\0\x01\0\0".to_vec();
    out.extend(caf_chunk(
        b"desc",
        &caf_desc(rate, b"lpcm", flags, bpp, 1, channels, bits),
    ));
    let mut data_payload = vec![0u8; 4];
    data_payload.extend_from_slice(data);
    out.extend(caf_chunk(b"data", &data_payload));
    out
}

fn caf_chunk_location(bytes: &[u8], target: &[u8; 4]) -> (usize, usize, i64) {
    let mut position = 8usize;
    while position + 12 <= bytes.len() {
        let id: [u8; 4] = bytes[position..position + 4].try_into().unwrap();
        let size = i64::from_be_bytes(bytes[position + 4..position + 12].try_into().unwrap());
        if &id == target {
            return (position, position + 12, size);
        }
        if size < 0 {
            break;
        }
        position += 12 + size as usize;
    }
    panic!("CAF chunk {:?} not found", String::from_utf8_lossy(target));
}

#[test]
fn caf_lpcm_variants_and_rejections() {
    let temp = TempDir::new("caf-lpcm");
    let write = |name: &str, bytes: &[u8]| -> PathBuf {
        let path = temp.path().join(name);
        fs::write(&path, bytes).unwrap();
        path
    };

    // 16-bit little-endian stereo.
    let mut data16 = Vec::new();
    for value in [-32768i16, 32767, -1, 0, 1234, -1234] {
        data16.extend_from_slice(&value.to_le_bytes());
    }
    let bytes = caf_lpcm_file(48_000, 2, 16, 0b10, &data16);
    let reader = StrictReader::open(&write("s16le.caf", &bytes)).unwrap();
    assert_eq!(reader.probe().container, ContainerKind::Caf);
    assert_eq!(reader.probe().codec, CodecKind::PcmInteger);
    assert_eq!(reader.probe().bits_per_sample, 16);
    let (pcm, _) = read_all(reader).unwrap();
    assert_eq!(pcm, vec![vec![-32768, -1, 1234], vec![32767, 0, -1234]]);

    // 24-bit big-endian mono.
    let mut data24 = Vec::new();
    for value in [0x7f_ffffi32, -1, -0x80_0000, 0x12_3456] {
        data24.extend_from_slice(&value.to_be_bytes()[1..4]);
    }
    let bytes = caf_lpcm_file(96_000, 1, 24, 0, &data24);
    let reader = StrictReader::open(&write("s24be.caf", &bytes)).unwrap();
    assert_eq!(reader.probe().sample_rate, 96_000);
    let (pcm, _) = read_all(reader).unwrap();
    assert_eq!(pcm, vec![vec![0x7f_ffff, -1, -0x80_0000, 0x12_3456]]);

    // 32-bit integer little-endian stereo.
    let mut data32 = Vec::new();
    for value in [i32::MIN, i32::MAX, -123456, 654321] {
        data32.extend_from_slice(&value.to_le_bytes());
    }
    let bytes = caf_lpcm_file(48_000, 2, 32, 0b10, &data32);
    let reader = StrictReader::open(&write("s32le.caf", &bytes)).unwrap();
    assert_eq!(reader.probe().bits_per_sample, 32);
    let (pcm, _) = read_all(reader).unwrap();
    assert_eq!(pcm, vec![vec![i32::MIN, -123456], vec![i32::MAX, 654321]]);

    // IEEE float32 little-endian and float64 big-endian.
    let mut dataf32 = Vec::new();
    for value in [-1.25f32, 0.0, 0.75] {
        dataf32.extend_from_slice(&value.to_le_bytes());
    }
    let bytes = caf_lpcm_file(48_000, 1, 32, 0b11, &dataf32);
    let reader = StrictReader::open(&write("f32le.caf", &bytes)).unwrap();
    assert_eq!(reader.probe().sample_format, super::SampleFormat::Float);
    assert_eq!(reader.probe().codec, CodecKind::PcmFloat);
    let (pcm, _) = read_all_float(reader).unwrap();
    assert_eq!(pcm, vec![vec![-1.25, 0.0, 0.75]]);

    let mut dataf64 = Vec::new();
    for value in [-1.5f64, 2.25] {
        dataf64.extend_from_slice(&value.to_be_bytes());
    }
    let bytes = caf_lpcm_file(48_000, 1, 64, 1, &dataf64);
    let reader = StrictReader::open(&write("f64be.caf", &bytes)).unwrap();
    assert_eq!(reader.probe().bits_per_sample, 64);
    let (pcm, _) = read_all_float(reader).unwrap();
    assert_eq!(pcm, vec![vec![-1.5, 2.25]]);

    let mut nan_data = Vec::new();
    nan_data.extend_from_slice(&f32::NAN.to_le_bytes());
    let bytes = caf_lpcm_file(48_000, 1, 32, 0b11, &nan_data);
    assert_eq!(
        StrictReader::open(&write("f32nan.caf", &bytes))
            .and_then(read_all_float)
            .unwrap_err()
            .code(),
        ErrorCode::DecodeFailed
    );

    // Header/description/chunk validation failures.
    let good = caf_lpcm_file(48_000, 2, 16, 0b10, &data16);
    let mut short = good.clone();
    short.truncate(4);
    assert_eq!(
        StrictReader::open(&write("short.caf", &short))
            .unwrap_err()
            .code(),
        ErrorCode::Truncated
    );
    let mut version = good.clone();
    version[5] = 2;
    assert_eq!(
        StrictReader::open(&write("version.caf", &version))
            .unwrap_err()
            .code(),
        ErrorCode::UnsupportedContainer
    );
    let mut header_flags = good.clone();
    header_flags[7] = 1;
    assert_eq!(
        StrictReader::open(&write("flags.caf", &header_flags))
            .unwrap_err()
            .code(),
        ErrorCode::InvalidMetadata
    );
    let mut no_desc = caf_chunk(b"data", &[0u8; 4]);
    no_desc.splice(0..0, b"caff\0\x01\0\0".iter().copied());
    assert_eq!(
        StrictReader::open(&write("no-desc.caf", &no_desc))
            .unwrap_err()
            .code(),
        ErrorCode::InvalidMetadata
    );
    let mut rate = good.clone();
    let (_, desc_payload, _) = caf_chunk_location(&rate, b"desc");
    rate[desc_payload..desc_payload + 8].copy_from_slice(&12_345.0f64.to_be_bytes());
    assert_eq!(
        StrictReader::open(&write("rate.caf", &rate))
            .unwrap_err()
            .code(),
        ErrorCode::UnsupportedSampleRate
    );
    let mut frac = good.clone();
    frac[desc_payload..desc_payload + 8].copy_from_slice(&48_000.5f64.to_be_bytes());
    assert_eq!(
        StrictReader::open(&write("frac.caf", &frac))
            .unwrap_err()
            .code(),
        ErrorCode::InvalidMetadata
    );
    let mut channels = good.clone();
    channels[desc_payload + 24..desc_payload + 28].copy_from_slice(&9u32.to_be_bytes());
    assert_eq!(
        StrictReader::open(&write("channels.caf", &channels))
            .unwrap_err()
            .code(),
        ErrorCode::UnsupportedSampleFormat
    );
    let mut codec = good.clone();
    codec[desc_payload + 8..desc_payload + 12].copy_from_slice(b"aac ");
    assert_eq!(
        StrictReader::open(&write("codec.caf", &codec))
            .unwrap_err()
            .code(),
        ErrorCode::UnsupportedSampleFormat
    );
    let mut unsupported_codec = good.clone();
    unsupported_codec[desc_payload + 8..desc_payload + 12].copy_from_slice(b"ima4");
    assert_eq!(
        StrictReader::open(&write("unsupported-codec.caf", &unsupported_codec))
            .unwrap_err()
            .code(),
        ErrorCode::UnsupportedCodec
    );
    let mut lpcm_flags = good.clone();
    lpcm_flags[desc_payload + 12..desc_payload + 16].copy_from_slice(&4u32.to_be_bytes());
    assert_eq!(
        StrictReader::open(&write("lpcm-flags.caf", &lpcm_flags))
            .unwrap_err()
            .code(),
        ErrorCode::UnsupportedSampleFormat
    );
    let mut bits = good.clone();
    bits[desc_payload + 28..desc_payload + 32].copy_from_slice(&20u32.to_be_bytes());
    assert_eq!(
        StrictReader::open(&write("bits.caf", &bits))
            .unwrap_err()
            .code(),
        ErrorCode::UnsupportedSampleFormat
    );
    let mut frames_per_packet = good.clone();
    frames_per_packet[desc_payload + 20..desc_payload + 24].copy_from_slice(&2u32.to_be_bytes());
    assert_eq!(
        StrictReader::open(&write("fpp.caf", &frames_per_packet))
            .unwrap_err()
            .code(),
        ErrorCode::UnsupportedSampleFormat
    );
    let mut bpp = good.clone();
    bpp[desc_payload + 16..desc_payload + 20].copy_from_slice(&10u32.to_be_bytes());
    assert_eq!(
        StrictReader::open(&write("bpp.caf", &bpp))
            .unwrap_err()
            .code(),
        ErrorCode::SpecMismatch
    );
    let mut edit = good.clone();
    let (_, data_payload, _) = caf_chunk_location(&edit, b"data");
    edit[data_payload..data_payload + 4].copy_from_slice(&1u32.to_be_bytes());
    assert_eq!(
        StrictReader::open(&write("edit.caf", &edit))
            .unwrap_err()
            .code(),
        ErrorCode::UnsupportedSampleFormat
    );
    let mut trailing = good.clone();
    trailing.extend_from_slice(b"\0");
    assert_eq!(
        StrictReader::open(&write("trailing.caf", &trailing))
            .unwrap_err()
            .code(),
        ErrorCode::InvalidMetadata
    );
    let mut truncated_chunk = good.clone();
    truncated_chunk.pop();
    assert_eq!(
        StrictReader::open(&write("truncated-chunk.caf", &truncated_chunk))
            .unwrap_err()
            .code(),
        ErrorCode::Truncated
    );
    let mut bad_chan = b"caff\0\x01\0\0".to_vec();
    bad_chan.extend(caf_chunk(
        b"desc",
        &caf_desc(48_000, b"lpcm", 0b10, 4, 1, 2, 16),
    ));
    bad_chan.extend(caf_chunk(b"chan", &[0u8; 8]));
    bad_chan.extend(caf_chunk(b"data", &[0u8; 8]));
    assert_eq!(
        StrictReader::open(&write("bad-chan.caf", &bad_chan))
            .unwrap_err()
            .code(),
        ErrorCode::InvalidMetadata
    );
    let mut bad_info = b"caff\0\x01\0\0".to_vec();
    bad_info.extend(caf_chunk(
        b"desc",
        &caf_desc(48_000, b"lpcm", 0b10, 4, 1, 2, 16),
    ));
    bad_info.extend(caf_chunk(b"data", &[0u8; 8]));
    bad_info.extend(caf_chunk(b"info", &[0, 0, 0, 1, b'a']));
    assert_eq!(
        StrictReader::open(&write("bad-info.caf", &bad_info))
            .unwrap_err()
            .code(),
        ErrorCode::InvalidMetadata
    );
}

#[test]
fn caf_alac_rejects_malformed_streams() {
    let temp = TempDir::new("caf-alac-bad");
    let valid = fs::read(fixture_path("audio_test/caf_alac_96k_24b_stereo.caf")).unwrap();
    let write = |name: &str, bytes: &[u8]| -> PathBuf {
        let path = temp.path().join(name);
        fs::write(&path, bytes).unwrap();
        path
    };
    let (_, desc_payload, _) = caf_chunk_location(&valid, b"desc");
    let (_, pakt_payload, _) = caf_chunk_location(&valid, b"pakt");
    let (_, kuki_payload, _) = caf_chunk_location(&valid, b"kuki");
    let (_, data_payload, _) = caf_chunk_location(&valid, b"data");

    let mut valid_frames = valid.clone();
    valid_frames[pakt_payload + 8..pakt_payload + 16].copy_from_slice(&9601i64.to_be_bytes());
    assert_eq!(
        StrictReader::open(&write("valid-frames.caf", &valid_frames))
            .unwrap_err()
            .code(),
        ErrorCode::SpecMismatch
    );
    let mut remainder = valid.clone();
    remainder[pakt_payload + 20..pakt_payload + 24].copy_from_slice(&2687i32.to_be_bytes());
    assert_eq!(
        StrictReader::open(&write("remainder.caf", &remainder))
            .unwrap_err()
            .code(),
        ErrorCode::SpecMismatch
    );
    let mut priming = valid.clone();
    priming[pakt_payload + 16..pakt_payload + 20].copy_from_slice(&1i32.to_be_bytes());
    assert_eq!(
        StrictReader::open(&write("priming.caf", &priming))
            .unwrap_err()
            .code(),
        ErrorCode::UnsupportedSampleFormat
    );
    let mut zero_frames = valid.clone();
    zero_frames[pakt_payload + 8..pakt_payload + 16].copy_from_slice(&0i64.to_be_bytes());
    assert_eq!(
        StrictReader::open(&write("zero-frames.caf", &zero_frames))
            .unwrap_err()
            .code(),
        ErrorCode::InvalidMetadata
    );
    let mut missing_pakt = valid.clone();
    let pakt_chunk = caf_chunk_location(&missing_pakt, b"pakt").0;
    missing_pakt[pakt_chunk..pakt_chunk + 4].copy_from_slice(b"junk");
    assert_eq!(
        StrictReader::open(&write("missing-pakt.caf", &missing_pakt))
            .unwrap_err()
            .code(),
        ErrorCode::InvalidMetadata
    );
    let mut missing_kuki = valid.clone();
    let kuki_chunk = caf_chunk_location(&missing_kuki, b"kuki").0;
    missing_kuki[kuki_chunk..kuki_chunk + 4].copy_from_slice(b"junk");
    assert_eq!(
        StrictReader::open(&write("missing-kuki.caf", &missing_kuki))
            .unwrap_err()
            .code(),
        ErrorCode::InvalidMetadata
    );
    let mut bad_cookie = valid.clone();
    bad_cookie[kuki_payload + 16] ^= 0xff;
    assert!(StrictReader::open(&write("bad-cookie.caf", &bad_cookie)).is_err());
    let mut alac_flags = valid.clone();
    alac_flags[desc_payload + 12..desc_payload + 16].copy_from_slice(&1u32.to_be_bytes());
    assert_eq!(
        StrictReader::open(&write("alac-flags.caf", &alac_flags))
            .unwrap_err()
            .code(),
        ErrorCode::UnsupportedSampleFormat
    );
    let mut alac_bpp = valid.clone();
    alac_bpp[desc_payload + 16..desc_payload + 20].copy_from_slice(&4u32.to_be_bytes());
    assert_eq!(
        StrictReader::open(&write("alac-bpp.caf", &alac_bpp))
            .unwrap_err()
            .code(),
        ErrorCode::UnsupportedSampleFormat
    );
    let mut edit = valid.clone();
    edit[data_payload..data_payload + 4].copy_from_slice(&1u32.to_be_bytes());
    assert_eq!(
        StrictReader::open(&write("edit.caf", &edit))
            .unwrap_err()
            .code(),
        ErrorCode::UnsupportedSampleFormat
    );
    let mut trailing = valid.clone();
    trailing.extend_from_slice(b"junk");
    assert_eq!(
        StrictReader::open(&write("trailing.caf", &trailing))
            .unwrap_err()
            .code(),
        ErrorCode::InvalidMetadata
    );
    let mut truncated = valid.clone();
    truncated.pop();
    assert_eq!(
        StrictReader::open(&write("truncated.caf", &truncated))
            .unwrap_err()
            .code(),
        ErrorCode::Truncated
    );
}

#[test]
fn flac32_wavpack32_and_wavpack_float_match_expected_samples() {
    let frames = 4_800usize;
    let expected_integer: Vec<Vec<i32>> = (0..2)
        .map(|channel| {
            (0..frames)
                .map(|frame| {
                    let value = ((frame * 37 + channel * 101) % 2_000 - 1_000) * 1_000_000;
                    value as i32
                })
                .collect()
        })
        .collect();
    for (name, container) in [
        ("audio_test/pcm32_48k_2ch.flac", ContainerKind::Flac),
        ("audio_test/pcm32_48k_2ch.wv", ContainerKind::WavPack),
    ] {
        let path = fixture_path(name);
        let reader = StrictReader::open(&path).unwrap();
        let probe = reader.probe().clone();
        assert_eq!(probe.container, container, "{name}");
        assert_eq!(probe.sample_format, super::SampleFormat::Integer, "{name}");
        assert_eq!(probe.bits_per_sample, 32, "{name}");
        assert_eq!(probe.total_frames, frames as u64, "{name}");
        let (whole, _) = read_all(reader).unwrap();
        assert_eq!(whole, expected_integer, "{name}");

        for mode in [FlacSpanMode::FullFile, FlacSpanMode::SeekSpan] {
            let span_reader = StrictReader::open_file_with_flac_span_mode(
                OpenFile::open_read_only(&path).unwrap(),
                Some((20, 60)),
                333,
                mode,
            )
            .unwrap();
            assert_eq!(span_reader.probe().source_frames, 1_920, "{name} {mode:?}");
            let (span, _) = read_all(span_reader).unwrap();
            assert_eq!(span[0], expected_integer[0][960..2_880], "{name} {mode:?}");
            assert_eq!(span[1], expected_integer[1][960..2_880], "{name} {mode:?}");
        }
        let report =
            super::analyze_file(&path, None, &CancelFlag::new(), StreamLimits::default()).unwrap();
        assert_eq!(report.container, container, "{name}");
        assert_eq!(report.bits_per_sample, 32, "{name}");
        assert_eq!(report.channels.len(), 2, "{name}");
        let quick =
            super::analyze_file_quick(&path, None, &CancelFlag::new(), StreamLimits::default())
                .unwrap();
        assert_eq!(quick.container, container, "{name}");
        assert!(quick.coverage.is_some(), "{name}");
    }

    let float_path = fixture_path("audio_test/float32_48k_2ch.wv");
    let reader = StrictReader::open(&float_path).unwrap();
    let probe = reader.probe().clone();
    assert_eq!(probe.container, ContainerKind::WavPack);
    assert_eq!(probe.codec, CodecKind::WavPackFloat);
    assert_eq!(probe.sample_format, super::SampleFormat::Float);
    assert_eq!(probe.bits_per_sample, 32);
    assert_eq!(probe.total_frames, frames as u64);
    let (float_pcm, _) = read_all_float(reader).unwrap();
    let expected_float: Vec<Vec<f64>> = (0..2)
        .map(|channel| {
            (0..frames)
                .map(|frame| {
                    let value =
                        (((frame % 101) as f64 - 50.0) / 64.0 + channel as f64 * 0.03125) as f32;
                    f64::from(value)
                })
                .collect()
        })
        .collect();
    assert_eq!(float_pcm, expected_float);

    let span_reader = StrictReader::open_file_with_flac_span_mode(
        OpenFile::open_read_only(&float_path).unwrap(),
        Some((20, 60)),
        333,
        FlacSpanMode::SeekSpan,
    )
    .unwrap();
    let (span, _) = read_all_float(span_reader).unwrap();
    assert_eq!(span[0], expected_float[0][960..2_880]);
    assert_eq!(span[1], expected_float[1][960..2_880]);
    let report = super::analyze_file(
        &float_path,
        None,
        &CancelFlag::new(),
        StreamLimits::default(),
    )
    .unwrap();
    assert_eq!(report.container, ContainerKind::WavPack);
    assert_eq!(report.sample_format, super::SampleFormat::Float);
    assert_eq!(report.bits_per_sample, 32);
    assert_eq!(report.channels.len(), 2);
    let quick = super::analyze_file_quick(
        &float_path,
        None,
        &CancelFlag::new(),
        StreamLimits::default(),
    )
    .unwrap();
    assert_eq!(quick.container, ContainerKind::WavPack);
    assert_eq!(quick.sample_format, super::SampleFormat::Float);
    assert_eq!(quick.bits_per_sample, 32);
    assert!(quick.coverage.is_some());

    let nan_path = fixture_path("audio_test/float32_nan_48k_2ch.wv");
    let nan_reader = StrictReader::open(&nan_path).unwrap();
    assert_eq!(
        read_all_float(nan_reader).unwrap_err().code(),
        ErrorCode::DecodeFailed
    );
    assert!(
        super::analyze_file(&nan_path, None, &CancelFlag::new(), StreamLimits::default()).is_err()
    );
}

#[test]
fn wavpack_cue_spans_are_isolated_and_exact() {
    let temp = TempDir::new("wavpack-cue");
    let root = temp.path().join("music");
    fs::create_dir_all(&root).unwrap();
    let media = root.join("album.wv");
    fs::copy(wavpack_fixture_path("tone"), &media).unwrap();
    let (whole, _) = read_all(StrictReader::open(&media).unwrap()).unwrap();

    let spans = [(0u64, 100u64), (100, 230), (230, 400)];
    let mut rebuilt = [Vec::new(), Vec::new()];
    for (index, (start_ms, end_ms)) in spans.into_iter().enumerate() {
        let track = Track {
            path: format!("{}#cue{}", media.to_string_lossy(), index + 1),
            media_path: Some(media.to_string_lossy().into_owned()),
            cue_start_ms: Some(start_ms),
            cue_end_ms: Some(end_ms),
            ..Track::default()
        };
        let source = resolve_track(&track, std::slice::from_ref(&root)).unwrap();
        assert_eq!(source.span_ms, Some((start_ms, end_ms)));
        let reader = source.open_strict_with_chunk_frames(333).unwrap();
        let start_frame = (start_ms * 48) as usize;
        let end_frame = (end_ms * 48) as usize;
        assert_eq!(
            reader.probe().source_frames,
            (end_frame - start_frame) as u64
        );
        let (decoded, _) = read_all(reader).unwrap();
        for channel in 0..2 {
            assert_eq!(
                decoded[channel],
                whole[channel][start_frame..end_frame],
                "cue track {} channel {}",
                index + 1,
                channel
            );
            assert_eq!(
                decoded[channel].len(),
                end_frame - start_frame,
                "adjacent cue tracks must not bleed"
            );
            rebuilt[channel].extend_from_slice(&decoded[channel]);
        }
    }
    assert_eq!(rebuilt[0], whole[0]);
    assert_eq!(rebuilt[1], whole[1]);
}

fn mutate_wavpack_header_flags(bytes: &mut [u8], mutate: impl FnOnce(u32) -> u32) {
    let flags = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
    bytes[24..28].copy_from_slice(&mutate(flags).to_le_bytes());
}

fn wavpack_block_offsets(bytes: &[u8]) -> Vec<usize> {
    let mut offsets = Vec::new();
    let mut offset = 0usize;
    while offset + 32 <= bytes.len() && &bytes[offset..offset + 4] == b"wvpk" {
        offsets.push(offset);
        let ck_size =
            u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap()) as usize;
        offset += 8 + ck_size;
    }
    offsets
}

fn wavpack_subblock_offset(bytes: &[u8], target: u8) -> Option<usize> {
    let block_end = {
        let ck_size = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
        8 + ck_size
    };
    let mut offset = 32usize;
    while offset + 2 <= block_end {
        let id_start = offset;
        let id = bytes[offset];
        offset += 1;
        let words = if id & 0x80 != 0 {
            if offset + 3 > block_end {
                return None;
            }
            let words = usize::from(bytes[offset])
                | (usize::from(bytes[offset + 1]) << 8)
                | (usize::from(bytes[offset + 2]) << 16);
            offset += 3;
            words
        } else {
            let words = usize::from(bytes[offset]);
            offset += 1;
            words
        };
        let len = words * 2;
        if offset + len > block_end {
            return None;
        }
        if id & 0x1f == target && id & 0x20 == 0 {
            return Some(id_start);
        }
        offset += len;
    }
    None
}

#[test]
fn wavpack_rejects_corruption_truncation_and_unsupported_shapes() {
    let temp = TempDir::new("wavpack-corrupt");
    let bytes = fs::read(wavpack_fixture_path("tone")).unwrap();
    let (whole, _) = read_all(StrictReader::open(&wavpack_fixture_path("tone")).unwrap()).unwrap();

    let corrupt_path = temp.path().join("corrupt.wv");
    let mut corrupt = bytes.clone();
    let corrupt_index = corrupt.len() / 2;
    corrupt[corrupt_index] ^= 0xff;
    fs::write(&corrupt_path, &corrupt).unwrap();
    let error = StrictReader::open(&corrupt_path)
        .and_then(read_all)
        .unwrap_err();
    assert!(
        matches!(
            error.code(),
            ErrorCode::BadChecksum
                | ErrorCode::DecodeFailed
                | ErrorCode::InvalidMetadata
                | ErrorCode::Truncated
        ),
        "{error:?}"
    );

    let truncated_path = temp.path().join("truncated.wv");
    fs::write(&truncated_path, &bytes[..bytes.len() - 200]).unwrap();
    let error = StrictReader::open(&truncated_path)
        .and_then(read_all)
        .unwrap_err();
    assert_eq!(error.code(), ErrorCode::Truncated, "{error:?}");

    let tail_corrupt_path = temp.path().join("tail-corrupt.wv");
    let mut tail_corrupt = bytes.clone();
    let last_block_index = tail_corrupt.len() - 1000;
    tail_corrupt[last_block_index] ^= 0xff;
    fs::write(&tail_corrupt_path, &tail_corrupt).unwrap();
    let full_error = StrictReader::open(&tail_corrupt_path)
        .and_then(read_all)
        .unwrap_err();
    assert!(
        matches!(
            full_error.code(),
            ErrorCode::BadChecksum
                | ErrorCode::DecodeFailed
                | ErrorCode::InvalidMetadata
                | ErrorCode::Truncated
        ),
        "{full_error:?}"
    );
    let seek_reader = StrictReader::open_file_with_flac_span_mode(
        OpenFile::open_read_only(&tail_corrupt_path).unwrap(),
        Some((0, 50)),
        512,
        FlacSpanMode::SeekSpan,
    )
    .unwrap();
    let (seek_decoded, _) = read_all(seek_reader).unwrap();
    assert_eq!(seek_decoded[0], whole[0][..2_400]);
    assert_eq!(seek_decoded[1], whole[1][..2_400]);

    let garbage_path = temp.path().join("garbage-tail.wv");
    let mut garbage = bytes.clone();
    garbage.extend_from_slice(b"unexpected trailing bytes");
    fs::write(&garbage_path, &garbage).unwrap();
    assert_eq!(
        StrictReader::open(&garbage_path).unwrap_err().code(),
        ErrorCode::InvalidMetadata
    );

    // APEv2 headers are optional: the footer-declared tag size must start at
    // the end of the block chain.
    let tag_start = bytes.len() - 93;
    let mut headerless = bytes[..tag_start].to_vec();
    headerless.extend_from_slice(&bytes[tag_start + 32..]);
    let headerless_path = temp.path().join("headerless-apev2.wv");
    fs::write(&headerless_path, &headerless).unwrap();
    let (headerless_pcm, _) = read_all(StrictReader::open(&headerless_path).unwrap()).unwrap();
    assert_eq!(headerless_pcm, whole);

    let oversized_path = temp.path().join("oversized-block.wv");
    let mut oversized = bytes.clone();
    oversized[4..8].copy_from_slice(&0x3fff_ffffu32.to_le_bytes());
    fs::write(&oversized_path, &oversized).unwrap();
    assert_eq!(
        StrictReader::open(&oversized_path).unwrap_err().code(),
        ErrorCode::LimitExceeded
    );

    let total_mismatch_path = temp.path().join("total-mismatch.wv");
    let mut mismatch = bytes.clone();
    mismatch[12..16].copy_from_slice(&1234u32.to_le_bytes());
    fs::write(&total_mismatch_path, &mismatch).unwrap();
    assert_eq!(
        StrictReader::open(&total_mismatch_path).unwrap_err().code(),
        ErrorCode::SpecMismatch
    );

    let write_case = |name: &str, mutate: &dyn Fn(u32) -> u32| {
        let path = temp.path().join(name);
        let mut mutated = bytes.clone();
        mutate_wavpack_header_flags(&mut mutated, mutate);
        fs::write(&path, &mutated).unwrap();
        path
    };
    assert_eq!(
        StrictReader::open(&write_case("hybrid.wv", &|flags| flags | (1 << 3)))
            .unwrap_err()
            .code(),
        ErrorCode::UnsupportedCodec
    );
    assert_eq!(
        StrictReader::open(&write_case("float.wv", &|flags| flags | (1 << 7)))
            .unwrap_err()
            .code(),
        ErrorCode::UnsupportedSampleFormat
    );
    assert_eq!(
        StrictReader::open(&write_case("int32.wv", &|flags| flags | (1 << 8)))
            .unwrap_err()
            .code(),
        ErrorCode::SpecMismatch
    );
    assert_eq!(
        StrictReader::open(&write_case("multichannel.wv", &|flags| {
            (flags & !(0b11 << 11)) | (0b01 << 11)
        }))
        .unwrap_err()
        .code(),
        ErrorCode::SpecMismatch
    );
    assert_eq!(
        StrictReader::open(&write_case("left-shift.wv", &|flags| {
            (flags & !(0x1f << 13)) | (4 << 13)
        }))
        .unwrap_err()
        .code(),
        ErrorCode::UnsupportedSampleFormat
    );
    let rate_path = temp.path().join("unsupported-rate.wv");
    let mut rate_bytes = bytes.clone();
    let mut offset = 0usize;
    while offset + 32 <= rate_bytes.len() && &rate_bytes[offset..offset + 4] == b"wvpk" {
        let flags = u32::from_le_bytes(rate_bytes[offset + 24..offset + 28].try_into().unwrap());
        let mutated = flags & !(0xf << 23);
        rate_bytes[offset + 24..offset + 28].copy_from_slice(&mutated.to_le_bytes());
        let ck_size =
            u32::from_le_bytes(rate_bytes[offset + 4..offset + 8].try_into().unwrap()) as usize;
        offset += 8 + ck_size;
    }
    fs::write(&rate_path, &rate_bytes).unwrap();
    assert_eq!(
        StrictReader::open(&rate_path).unwrap_err().code(),
        ErrorCode::UnsupportedSampleRate
    );
}

#[test]
fn wavpack_quick_uses_span_seek_and_reports_coverage() {
    let temp = TempDir::new("wavpack-quick");
    let bytes = fs::read(wavpack_fixture_path("tone")).unwrap();
    let tail_corrupt_path = temp.path().join("tail-corrupt.wv");
    let mut tail_corrupt = bytes.clone();
    let last_block_index = tail_corrupt.len() - 1000;
    tail_corrupt[last_block_index] ^= 0xff;
    fs::write(&tail_corrupt_path, &tail_corrupt).unwrap();

    let report = super::analyze_file_quick(
        &tail_corrupt_path,
        Some((100, 300)),
        &CancelFlag::new(),
        StreamLimits::default(),
    )
    .unwrap();
    assert_eq!(report.container, ContainerKind::WavPack);
    assert_eq!(report.sample_rate, 48_000);
    assert_eq!(report.bits_per_sample, 16);
    assert_eq!(report.source_frames, 9_600);
    let coverage = report.coverage.as_ref().expect("quick coverage");
    assert_eq!(coverage.source_ms, 200);
    assert_eq!(coverage.sampled_ms, 200);
    assert_eq!(coverage.analyzed_frames, 9_600);
    assert_eq!(coverage.sampled_segments, 1);
    assert!((coverage.coverage_fraction - 1.0).abs() < 1e-9);

    assert!(
        super::analyze_file(
            &tail_corrupt_path,
            Some((100, 300)),
            &CancelFlag::new(),
            StreamLimits::default(),
        )
        .is_err()
    );
}

#[test]
fn wav_pcm32_float_and_rf64_variants() {
    let temp = TempDir::new("wav-variants");
    let int32_values = vec![i32::MIN, -1_000_001, -1, 0, 1, 1_000_001, i32::MAX];
    let int32_data = integer_bytes(std::slice::from_ref(&int32_values), 32, false);
    let int32_wav = riff_wave(&[
        (b"fmt ", fmt_chunk_with_tag(1, 96_000, 32, 1).as_slice()),
        (b"data", int32_data.as_slice()),
    ]);
    let int32_path = temp.path().join("pcm32.wav");
    fs::write(&int32_path, int32_wav).unwrap();
    let reader = StrictReader::open(&int32_path).unwrap();
    assert_eq!(reader.probe().container, ContainerKind::Wav);
    assert_eq!(reader.probe().codec, CodecKind::PcmInteger);
    assert_eq!(reader.probe().sample_format, super::SampleFormat::Integer);
    assert_eq!(reader.probe().bits_per_sample, 32);
    assert_eq!(reader.probe().total_frames, int32_values.len() as u64);
    let (decoded, _) = read_all(reader).unwrap();
    assert_eq!(decoded[0], int32_values);

    let f32_values = vec![-1.0f32, -0.5, 0.0, 0.25, 0.75, 1.0, 1.5];
    let mut f32_data = Vec::new();
    for value in &f32_values {
        f32_data.extend_from_slice(&value.to_le_bytes());
    }
    let f32_wav = riff_wave(&[
        (b"fmt ", fmt_chunk_with_tag(1, 48_000, 32, 3).as_slice()),
        (b"data", f32_data.as_slice()),
    ]);
    let f32_path = temp.path().join("float32.wav");
    fs::write(&f32_path, f32_wav).unwrap();
    let reader = StrictReader::open(&f32_path).unwrap();
    assert_eq!(reader.probe().codec, CodecKind::PcmFloat);
    assert_eq!(reader.probe().sample_format, super::SampleFormat::Float);
    assert_eq!(reader.probe().bits_per_sample, 32);
    let (decoded, _) = read_all_float(reader).unwrap();
    let expected: Vec<f64> = f32_values.iter().map(|&value| f64::from(value)).collect();
    assert_eq!(decoded[0], expected);

    let f64_values = vec![-1.25f64, -0.1, 0.0, 0.1, 0.5, 1.25];
    let mut f64_data = Vec::new();
    for value in &f64_values {
        f64_data.extend_from_slice(&value.to_le_bytes());
    }
    let f64_wav = riff_wave(&[
        (b"fmt ", fmt_chunk_with_tag(1, 192_000, 64, 3).as_slice()),
        (b"data", f64_data.as_slice()),
    ]);
    let f64_path = temp.path().join("float64.wav");
    fs::write(&f64_path, f64_wav).unwrap();
    let reader = StrictReader::open(&f64_path).unwrap();
    assert_eq!(reader.probe().sample_format, super::SampleFormat::Float);
    assert_eq!(reader.probe().bits_per_sample, 64);
    let (decoded, _) = read_all_float(reader).unwrap();
    assert_eq!(decoded[0], f64_values);

    let nan_path = temp.path().join("float-nan.wav");
    let mut nan_data = f32_data.clone();
    nan_data[..4].copy_from_slice(&f32::NAN.to_le_bytes());
    let nan_wav = riff_wave(&[
        (b"fmt ", fmt_chunk_with_tag(1, 48_000, 32, 3).as_slice()),
        (b"data", nan_data.as_slice()),
    ]);
    fs::write(&nan_path, nan_wav).unwrap();
    assert_eq!(
        StrictReader::open(&nan_path)
            .and_then(read_all_float)
            .unwrap_err()
            .code(),
        ErrorCode::DecodeFailed
    );
    let inf_path = temp.path().join("float-inf.wav");
    let mut inf_data = f64_data.clone();
    inf_data[..8].copy_from_slice(&f64::INFINITY.to_le_bytes());
    let inf_wav = riff_wave(&[
        (b"fmt ", fmt_chunk_with_tag(1, 192_000, 64, 3).as_slice()),
        (b"data", inf_data.as_slice()),
    ]);
    fs::write(&inf_path, inf_wav).unwrap();
    assert_eq!(
        StrictReader::open(&inf_path)
            .and_then(read_all_float)
            .unwrap_err()
            .code(),
        ErrorCode::DecodeFailed
    );

    // WAVE_FORMAT_EXTENSIBLE float32.
    let mut ext_fmt = Vec::new();
    ext_fmt.extend_from_slice(&0xFFFEu16.to_le_bytes());
    ext_fmt.extend_from_slice(&1u16.to_le_bytes());
    ext_fmt.extend_from_slice(&48_000u32.to_le_bytes());
    ext_fmt.extend_from_slice(&(48_000u32 * 4).to_le_bytes());
    ext_fmt.extend_from_slice(&4u16.to_le_bytes());
    ext_fmt.extend_from_slice(&32u16.to_le_bytes());
    ext_fmt.extend_from_slice(&22u16.to_le_bytes());
    ext_fmt.extend_from_slice(&32u16.to_le_bytes());
    ext_fmt.extend_from_slice(&4u32.to_le_bytes());
    ext_fmt.extend_from_slice(&[
        0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b,
        0x71,
    ]);
    let ext_path = temp.path().join("extensible-f32.wav");
    let ext_wav = riff_wave(&[
        (b"fmt ", ext_fmt.as_slice()),
        (b"data", f32_data.as_slice()),
    ]);
    fs::write(&ext_path, ext_wav).unwrap();
    let reader = StrictReader::open(&ext_path).unwrap();
    assert_eq!(reader.probe().sample_format, super::SampleFormat::Float);
    let (decoded, _) = read_all_float(reader).unwrap();
    assert_eq!(decoded[0], expected);

    // RF64 with ds64 carrying 64-bit sizes and a 0xFFFFFFFF data placeholder.
    let left: Vec<i32> = (0..1000i32).map(|index| index * 17 - 8000).collect();
    let right: Vec<i32> = (0..1000i32).map(|index| 12_000 - index * 9).collect();
    let rf_data = integer_bytes(&[left.clone(), right.clone()], 16, false);
    let rf64 = build_rf64_wav(2, 48_000, 16, &rf_data);
    let rf64_path = temp.path().join("audio.rf64");
    fs::write(&rf64_path, &rf64).unwrap();
    let reader = StrictReader::open(&rf64_path).unwrap();
    assert_eq!(reader.probe().container, ContainerKind::Rf64);
    assert_eq!(reader.probe().codec, CodecKind::PcmInteger);
    assert_eq!(reader.probe().bits_per_sample, 16);
    assert_eq!(reader.probe().total_frames, 1000);
    assert!(
        reader
            .probe()
            .metadata_blocks
            .iter()
            .any(|name| name == "ds64")
    );
    let (decoded, _) = read_all(reader).unwrap();
    assert_eq!(decoded[0], left);
    assert_eq!(decoded[1], right);
    let span_reader = StrictReader::open_file(
        OpenFile::open_read_only(&rf64_path).unwrap(),
        Some((5, 15)),
        128,
    )
    .unwrap();
    let (span, _) = read_all(span_reader).unwrap();
    assert_eq!(span[0], left[240..720]);
    assert_eq!(span[1], right[240..720]);

    let bad_count = temp.path().join("bad-count.rf64");
    let mut bad_count_bytes = rf64.clone();
    bad_count_bytes[12 + 8 + 16..12 + 8 + 24].copy_from_slice(&999u64.to_le_bytes());
    fs::write(&bad_count, bad_count_bytes).unwrap();
    assert_eq!(
        StrictReader::open(&bad_count).unwrap_err().code(),
        ErrorCode::SpecMismatch
    );
    let bad_data_size = temp.path().join("bad-data-size.rf64");
    let mut bad_data_size_bytes = rf64.clone();
    bad_data_size_bytes[12 + 8 + 8..12 + 8 + 16]
        .copy_from_slice(&(rf_data.len() as u64 - 2).to_le_bytes());
    // Use a concrete data chunk size that disagrees with ds64's data size.
    let data_chunk_header = 12 + 8 + 28 + 8 + 16;
    bad_data_size_bytes[data_chunk_header + 4..data_chunk_header + 8]
        .copy_from_slice(&(rf_data.len() as u32).to_le_bytes());
    fs::write(&bad_data_size, bad_data_size_bytes).unwrap();
    assert_eq!(
        StrictReader::open(&bad_data_size).unwrap_err().code(),
        ErrorCode::SpecMismatch
    );
    let no_ds64 = temp.path().join("no-ds64.rf64");
    let mut no_ds64_bytes = rf64.clone();
    no_ds64_bytes[12..16].copy_from_slice(b"JUNK");
    fs::write(&no_ds64, no_ds64_bytes).unwrap();
    assert_eq!(
        StrictReader::open(&no_ds64).unwrap_err().code(),
        ErrorCode::InvalidMetadata
    );
}

#[test]
fn wave64_pcm_and_multichannel_probe_stream_and_span() {
    let temp = TempDir::new("wave64");
    let frames = 1000usize;
    let left: Vec<i32> = (0..frames).map(|index| index as i32 * 19 - 9000).collect();
    let right: Vec<i32> = (0..frames)
        .map(|index| 11_000 - index as i32 * 13)
        .collect();
    let data = integer_bytes(&[left.clone(), right.clone()], 16, false);
    let fmt = fmt_chunk(2, 48_000, 16);
    let junk_guid = [b'J', b'U', b'N', b'K', 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
    let bytes = build_w64(&[
        (junk_guid, b"ignored metadata"),
        (W64_FMT_GUID_TEST, &fmt),
        (W64_DATA_GUID_TEST, &data),
    ]);
    let path = temp.path().join("pcm16.w64");
    fs::write(&path, &bytes).unwrap();
    let reader = StrictReader::open(&path).unwrap();
    let probe = reader.probe().clone();
    assert_eq!(probe.container, ContainerKind::Wave64);
    assert_eq!(probe.codec, CodecKind::PcmInteger);
    assert_eq!(probe.sample_format, super::SampleFormat::Integer);
    assert_eq!(probe.sample_rate, 48_000);
    assert_eq!(probe.channels, 2);
    assert_eq!(probe.bits_per_sample, 16);
    assert_eq!(probe.total_frames, frames as u64);
    assert!(probe.metadata_blocks.iter().any(|name| name == "fmt"));
    assert!(probe.metadata_blocks.iter().any(|name| name == "data"));
    assert!(probe.metadata_blocks.iter().any(|name| name == "JUNK"));
    let (decoded, chunks) = read_all(reader).unwrap();
    assert_eq!(decoded, vec![left.clone(), right.clone()]);
    assert_eq!(
        chunks,
        frames.div_ceil(crate::audio_test::strict::DEFAULT_CHUNK_FRAMES)
    );

    let span_reader =
        StrictReader::open_file(OpenFile::open_read_only(&path).unwrap(), Some((5, 15)), 128)
            .unwrap();
    let (span, _) = read_all(span_reader).unwrap();
    assert_eq!(span[0], left[240..720]);
    assert_eq!(span[1], right[240..720]);
    let report =
        super::analyze_file(&path, None, &CancelFlag::new(), StreamLimits::default()).unwrap();
    assert_eq!(report.container, ContainerKind::Wave64);
    let quick = super::analyze_file_quick(&path, None, &CancelFlag::new(), StreamLimits::default())
        .unwrap();
    assert_eq!(quick.container, ContainerKind::Wave64);

    // Wrap the tracked 5.1 WAVE_FORMAT_EXTENSIBLE fixture's fmt/data chunks.
    let wav = fs::read(fixture_path("audio_test/wav_51_48k_24b.wav")).unwrap();
    let data_pos = find_bytes(&wav, b"data", 0) + 8;
    let data_len = u32::from_le_bytes(wav[data_pos - 4..data_pos].try_into().unwrap()) as usize;
    let multi = build_w64(&[
        (W64_FMT_GUID_TEST, &wav[20..60]),
        (W64_DATA_GUID_TEST, &wav[data_pos..data_pos + data_len]),
    ]);
    let multi_path = temp.path().join("multi.w64");
    fs::write(&multi_path, multi).unwrap();
    let w64_reader = StrictReader::open(&multi_path).unwrap();
    assert_eq!(w64_reader.probe().container, ContainerKind::Wave64);
    assert_eq!(w64_reader.probe().channels, 6);
    assert_eq!(w64_reader.probe().bits_per_sample, 24);
    let (w64_decoded, _) = read_all(w64_reader).unwrap();
    let (wav_decoded, _) =
        read_all(StrictReader::open(&fixture_path("audio_test/wav_51_48k_24b.wav")).unwrap())
            .unwrap();
    assert_eq!(w64_decoded, wav_decoded);
}

#[test]
fn wave64_rejects_malformed_containers() {
    let temp = TempDir::new("wave64-bad");
    let write = |name: &str, bytes: &[u8]| -> PathBuf {
        let path = temp.path().join(name);
        fs::write(&path, bytes).unwrap();
        path
    };
    let open_error = |path: &Path| StrictReader::open(path).unwrap_err().code();
    let data = integer_bytes(&[vec![1, 2, 3, 4], vec![5, 6, 7, 8]], 16, false);
    let fmt = fmt_chunk(2, 48_000, 16);
    let valid = build_w64(&[(W64_FMT_GUID_TEST, &fmt), (W64_DATA_GUID_TEST, &data)]);

    assert_eq!(
        open_error(&write("short.w64", &valid[..30])),
        ErrorCode::Truncated
    );
    let mut bad_wave = valid.clone();
    bad_wave[24..40].fill(0);
    assert_eq!(
        open_error(&write("bad-wave-guid.w64", &bad_wave)),
        ErrorCode::UnsupportedContainer
    );
    let mut past = valid.clone();
    past[16..24].copy_from_slice(&(valid.len() as u64 + 1).to_le_bytes());
    assert_eq!(
        open_error(&write("past-end.w64", &past)),
        ErrorCode::Truncated
    );
    let mut trailing = valid.clone();
    trailing[16..24].copy_from_slice(&(valid.len() as u64 - 1).to_le_bytes());
    assert_eq!(
        open_error(&write("trailing.w64", &trailing)),
        ErrorCode::InvalidMetadata
    );
    let mut small_chunk = valid.clone();
    small_chunk[40 + 16..40 + 24].copy_from_slice(&23u64.to_le_bytes());
    assert_eq!(
        open_error(&write("small-chunk.w64", &small_chunk)),
        ErrorCode::InvalidMetadata
    );
    let mut chunk_past = valid.clone();
    chunk_past[40 + 16..40 + 24].copy_from_slice(&(valid.len() as u64).to_le_bytes());
    assert_eq!(
        open_error(&write("chunk-past.w64", &chunk_past)),
        ErrorCode::Truncated
    );
    let duplicate = build_w64(&[
        (W64_FMT_GUID_TEST, &fmt),
        (W64_FMT_GUID_TEST, &fmt),
        (W64_DATA_GUID_TEST, &data),
    ]);
    assert_eq!(
        open_error(&write("duplicate-fmt.w64", &duplicate)),
        ErrorCode::InvalidMetadata
    );
    let missing_data = build_w64(&[(W64_FMT_GUID_TEST, &fmt)]);
    assert_eq!(
        open_error(&write("missing-data.w64", &missing_data)),
        ErrorCode::InvalidMetadata
    );
    let misaligned = build_w64(&[(W64_FMT_GUID_TEST, &fmt), (W64_DATA_GUID_TEST, &data[..3])]);
    assert_eq!(
        open_error(&write("misaligned.w64", &misaligned)),
        ErrorCode::InvalidMetadata
    );
}

#[test]
fn aiff_aifc_integer_and_float_probe_stream_and_span() {
    let temp = TempDir::new("aiff-variants");
    let frames = 1000usize;
    let left: Vec<i32> = (0..frames)
        .map(|index| index as i32 * 23 - 10_000)
        .collect();
    let right: Vec<i32> = (0..frames)
        .map(|index| 15_000 - index as i32 * 11)
        .collect();

    let classic = build_aiff(
        None,
        2,
        48_000,
        16,
        frames as u32,
        &integer_bytes(&[left.clone(), right.clone()], 16, true),
    );
    let classic_path = temp.path().join("classic.aiff");
    fs::write(&classic_path, classic).unwrap();
    let reader = StrictReader::open(&classic_path).unwrap();
    assert_eq!(reader.probe().container, ContainerKind::Aiff);
    assert_eq!(reader.probe().codec, CodecKind::PcmInteger);
    assert_eq!(reader.probe().sample_format, super::SampleFormat::Integer);
    assert_eq!(reader.probe().sample_rate, 48_000);
    assert_eq!(reader.probe().channels, 2);
    assert_eq!(reader.probe().bits_per_sample, 16);
    assert_eq!(reader.probe().total_frames, frames as u64);
    assert!(
        reader
            .probe()
            .metadata_blocks
            .iter()
            .any(|name| name == "comm")
    );
    let (decoded, _) = read_all(reader).unwrap();
    assert_eq!(decoded[0], left);
    assert_eq!(decoded[1], right);
    let span_reader = StrictReader::open_file(
        OpenFile::open_read_only(&classic_path).unwrap(),
        Some((10, 20)),
        128,
    )
    .unwrap();
    let (span, _) = read_all(span_reader).unwrap();
    assert_eq!(span[0], left[480..960]);
    assert_eq!(span[1], right[480..960]);

    let values24 = vec![-8_388_608, -1, 0, 1, 8_388_607, 123_456];
    let sowt = build_aiff(
        Some(*b"sowt"),
        1,
        96_000,
        24,
        values24.len() as u32,
        &integer_bytes(std::slice::from_ref(&values24), 24, false),
    );
    let sowt_path = temp.path().join("sowt.aifc");
    fs::write(&sowt_path, sowt).unwrap();
    let reader = StrictReader::open(&sowt_path).unwrap();
    assert_eq!(reader.probe().container, ContainerKind::Aiff);
    assert_eq!(reader.probe().codec, CodecKind::PcmInteger);
    assert_eq!(reader.probe().bits_per_sample, 24);
    let (decoded, _) = read_all(reader).unwrap();
    assert_eq!(decoded[0], values24);

    let values32 = vec![i32::MIN, -1, 0, 1, 42, i32::MAX];
    let aiff32 = build_aiff(
        None,
        1,
        192_000,
        32,
        values32.len() as u32,
        &integer_bytes(std::slice::from_ref(&values32), 32, true),
    );
    let aiff32_path = temp.path().join("pcm32.aiff");
    fs::write(&aiff32_path, aiff32).unwrap();
    let reader = StrictReader::open(&aiff32_path).unwrap();
    assert_eq!(reader.probe().bits_per_sample, 32);
    let (decoded, _) = read_all(reader).unwrap();
    assert_eq!(decoded[0], values32);

    let f32_values = vec![-1.0f32, -0.25, 0.0, 0.5, 1.25];
    let mut f32_sound = Vec::new();
    for value in &f32_values {
        f32_sound.extend_from_slice(&value.to_be_bytes());
    }
    let fl32 = build_aiff(
        Some(*b"fl32"),
        1,
        48_000,
        32,
        f32_values.len() as u32,
        &f32_sound,
    );
    let fl32_path = temp.path().join("fl32.aifc");
    fs::write(&fl32_path, fl32).unwrap();
    let reader = StrictReader::open(&fl32_path).unwrap();
    assert_eq!(reader.probe().codec, CodecKind::PcmFloat);
    assert_eq!(reader.probe().sample_format, super::SampleFormat::Float);
    assert_eq!(reader.probe().bits_per_sample, 32);
    let (decoded, _) = read_all_float(reader).unwrap();
    assert_eq!(
        decoded[0],
        f32_values.iter().map(|&v| f64::from(v)).collect::<Vec<_>>()
    );

    let f64_values = vec![-1.5f64, 0.0, 0.375, 1.0];
    let mut f64_sound = Vec::new();
    for value in &f64_values {
        f64_sound.extend_from_slice(&value.to_be_bytes());
    }
    let fl64 = build_aiff(
        Some(*b"fl64"),
        1,
        96_000,
        64,
        f64_values.len() as u32,
        &f64_sound,
    );
    let fl64_path = temp.path().join("fl64.aifc");
    fs::write(&fl64_path, fl64).unwrap();
    let reader = StrictReader::open(&fl64_path).unwrap();
    assert_eq!(reader.probe().sample_format, super::SampleFormat::Float);
    assert_eq!(reader.probe().bits_per_sample, 64);
    let (decoded, _) = read_all_float(reader).unwrap();
    assert_eq!(decoded[0], f64_values);

    let nan_path = temp.path().join("fl32-nan.aifc");
    let mut nan_sound = f32_sound.clone();
    nan_sound[..4].copy_from_slice(&f32::NAN.to_be_bytes());
    let nan_aiff = build_aiff(Some(*b"fl32"), 1, 48_000, 32, 5, &nan_sound);
    fs::write(&nan_path, nan_aiff).unwrap();
    assert_eq!(
        StrictReader::open(&nan_path)
            .and_then(read_all_float)
            .unwrap_err()
            .code(),
        ErrorCode::DecodeFailed
    );

    // Invalid AIFF headers and payloads.
    let write_case = |name: &str, bytes: Vec<u8>| {
        let path = temp.path().join(name);
        fs::write(&path, bytes).unwrap();
        path
    };
    let bad_compression = build_aiff(
        Some(*b"alaw"),
        1,
        48_000,
        16,
        6,
        &integer_bytes(&[vec![0; 6]], 16, true),
    );
    assert_eq!(
        StrictReader::open(&write_case("alaw.aifc", bad_compression))
            .unwrap_err()
            .code(),
        ErrorCode::UnsupportedCodec
    );
    let bits8 = build_aiff(None, 1, 48_000, 8, 6, &[0u8; 6]);
    assert_eq!(
        StrictReader::open(&write_case("bits8.aiff", bits8))
            .unwrap_err()
            .code(),
        ErrorCode::UnsupportedSampleFormat
    );
    let bad_count = build_aiff(
        None,
        1,
        48_000,
        16,
        7,
        &integer_bytes(&[vec![0; 6]], 16, true),
    );
    assert_eq!(
        StrictReader::open(&write_case("count-mismatch.aiff", bad_count))
            .unwrap_err()
            .code(),
        ErrorCode::SpecMismatch
    );
    let mut bad_rate = build_aiff(
        None,
        1,
        48_000,
        16,
        6,
        &integer_bytes(&[vec![0; 6]], 16, true),
    );
    // COMM payload starts at byte 20; sample rate extended value at +8.
    bad_rate[20 + 8..20 + 18].copy_from_slice(&[0x40, 0x0e, 0xbb, 0x80, 0, 0, 0, 0, 0, 0]);
    // 48000 is valid; corrupt to 44100-like invalid? Use zero exponent.
    bad_rate[20 + 8..20 + 18].fill(0);
    assert_eq!(
        StrictReader::open(&write_case("bad-rate.aiff", bad_rate))
            .unwrap_err()
            .code(),
        ErrorCode::InvalidMetadata
    );
    let bad_block = {
        let mut bytes = build_aiff(
            None,
            1,
            48_000,
            16,
            6,
            &integer_bytes(&[vec![0; 6]], 16, true),
        );
        // Locate SSND data start: FORM 12 + COMM(8+18) + SSND header 8 + offset/block.
        let ssnd = 12 + 8 + 18 + 8;
        bytes[ssnd + 4..ssnd + 8].copy_from_slice(&1u32.to_be_bytes());
        bytes
    };
    assert_eq!(
        StrictReader::open(&write_case("bad-block.aiff", bad_block))
            .unwrap_err()
            .code(),
        ErrorCode::UnsupportedSampleFormat
    );
    let truncated = {
        let mut bytes = build_aiff(
            None,
            1,
            48_000,
            16,
            6,
            &integer_bytes(&[vec![0; 6]], 16, true),
        );
        bytes.truncate(bytes.len() - 5);
        bytes
    };
    assert_eq!(
        StrictReader::open(&write_case("truncated.aiff", truncated))
            .unwrap_err()
            .code(),
        ErrorCode::Truncated
    );
}

#[test]
fn pcm_float_evidence_and_quick_report_sample_format() {
    let temp = TempDir::new("pcm-float-evidence");
    let path = temp.path().join("fullband-f32.wav");
    let frames = 262_144usize;
    let samples = a1_white_noise(frames, 0.1, 77);
    let mut data = Vec::with_capacity(frames * 4);
    for sample in &samples {
        let value = *sample as f32 / 8_388_608.0f32;
        data.extend_from_slice(&value.to_le_bytes());
    }
    let wav = riff_wave(&[
        (b"fmt ", fmt_chunk_with_tag(1, 96_000, 32, 3).as_slice()),
        (b"data", data.as_slice()),
    ]);
    fs::write(&path, wav).unwrap();
    let report =
        super::analyze_file(&path, None, &CancelFlag::new(), StreamLimits::default()).unwrap();
    assert_eq!(report.container, ContainerKind::Wav);
    assert_eq!(report.sample_format, super::SampleFormat::Float);
    assert_eq!(report.bits_per_sample, 32);
    assert_eq!(report.source_frames, frames as u64);
    assert_eq!(report.channels.len(), 1);
    assert!(!report.channels[0].insufficient);
    assert!(report.channels[0].band_limit_cliffs.is_empty());
    assert!(
        report.channels[0]
            .spectrum_curve_dbfs
            .iter()
            .all(|level| level.is_finite())
    );

    let quick = super::analyze_file_quick(
        &path,
        Some((100, 300)),
        &CancelFlag::new(),
        StreamLimits::default(),
    )
    .unwrap();
    assert_eq!(quick.sample_format, super::SampleFormat::Float);
    assert_eq!(quick.bits_per_sample, 32);
    assert_eq!(quick.source_frames, 19_200);
    assert!(quick.coverage.is_some());
}

fn lossy_fixture_path(name: &str) -> PathBuf {
    fixture_path("slim").join(name)
}

fn pipeline_fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fuzz/corpus/pipeline")
        .join(name)
}

#[test]
fn alac_probe_stream_span_and_quick_match_source_flac() {
    let cases = [
        (
            "audio_test/alac_44k_16b_mono.m4a",
            "tag_test.flac",
            ContainerKind::Alac,
            44_100u32,
            1u16,
            16u16,
            11_025u64,
            (50u64, 150u64),
        ),
        (
            "audio_test/alac_96k_24b_stereo.m4a",
            "audio_test/stereo_96k_24b.flac",
            ContainerKind::Alac,
            96_000,
            2,
            24,
            9_600,
            (20, 60),
        ),
        (
            "audio_test/caf_alac_96k_24b_stereo.caf",
            "audio_test/stereo_96k_24b.flac",
            ContainerKind::Caf,
            96_000,
            2,
            24,
            9_600,
            (20, 60),
        ),
    ];
    for (alac_name, flac_name, container, rate, channels, bits, total_frames, (start_ms, end_ms)) in
        cases
    {
        let alac_path = fixture_path(alac_name);
        let reader =
            StrictReader::open_file(OpenFile::open_read_only(&alac_path).unwrap(), None, 512)
                .unwrap();
        let probe = reader.probe().clone();
        assert_eq!(probe.container, container, "{alac_name}");
        assert_eq!(probe.codec, CodecKind::AlacInteger, "{alac_name}");
        assert_eq!(
            probe.sample_format,
            super::SampleFormat::Integer,
            "{alac_name}"
        );
        assert!(!probe.lossy, "{alac_name}");
        assert_eq!(probe.sample_rate, rate, "{alac_name}");
        assert_eq!(probe.channels, channels, "{alac_name}");
        assert_eq!(probe.bits_per_sample, bits, "{alac_name}");
        assert_eq!(probe.total_frames, total_frames, "{alac_name}");
        assert_eq!(probe.source_frames, total_frames, "{alac_name}");
        assert_eq!(probe.downmixed_from_channels, None, "{alac_name}");
        let (whole, _) = read_all(reader).unwrap();
        assert_eq!(whole.len(), usize::from(channels), "{alac_name}");
        assert_eq!(whole[0].len(), total_frames as usize, "{alac_name}");

        let source = StrictReader::open(&fixture_path(flac_name)).unwrap();
        let (source_pcm, _) = read_all(source).unwrap();
        assert_eq!(
            whole, source_pcm,
            "{alac_name} PCM mismatch against FLAC source"
        );

        let expected_start = crate::decode::ms_to_frames(start_ms, rate) as usize;
        let expected_end = crate::decode::ms_to_frames(end_ms, rate) as usize;
        for mode in [FlacSpanMode::FullFile, FlacSpanMode::SeekSpan] {
            let span_reader = StrictReader::open_file_with_flac_span_mode(
                OpenFile::open_read_only(&alac_path).unwrap(),
                Some((start_ms, end_ms)),
                256,
                mode,
            )
            .unwrap();
            assert_eq!(
                span_reader.probe().source_frames,
                (expected_end - expected_start) as u64,
                "{alac_name} {mode:?}"
            );
            let (span, _) = read_all(span_reader).unwrap();
            for channel in 0..usize::from(channels) {
                assert_eq!(
                    span[channel],
                    whole[channel][expected_start..expected_end],
                    "{alac_name} {mode:?} channel {channel}"
                );
            }
        }

        let full = super::analyze_file(
            &alac_path,
            None,
            &CancelFlag::new(),
            StreamLimits::default(),
        )
        .unwrap();
        assert_eq!(full.container, container, "{alac_name}");
        assert_eq!(
            full.sample_format,
            super::SampleFormat::Integer,
            "{alac_name}"
        );
        assert!(!full.lossy, "{alac_name}");
        assert_eq!(full.sample_rate, rate, "{alac_name}");
        assert_eq!(full.bits_per_sample, bits, "{alac_name}");
        assert_eq!(full.source_frames, total_frames, "{alac_name}");
        assert_eq!(full.channels.len(), usize::from(channels), "{alac_name}");
        assert!(full.coverage.is_none(), "{alac_name}");

        let quick = super::analyze_file_quick(
            &alac_path,
            None,
            &CancelFlag::new(),
            StreamLimits::default(),
        )
        .unwrap();
        assert_eq!(quick.container, container, "{alac_name}");
        assert!(!quick.lossy, "{alac_name}");
        assert_eq!(quick.source_frames, total_frames, "{alac_name}");
        assert!(quick.coverage.is_some(), "{alac_name}");
    }
}

fn alac_cookie_offset(bytes: &[u8]) -> usize {
    let mut from = 0;
    while let Some(relative) = bytes[from..].windows(8).position(|w| w == b"alac\0\0\0\0") {
        let candidate = from + relative + 8;
        if bytes.get(candidate..candidate + 4) == Some(&[0, 0, 0x10, 0]) {
            return candidate;
        }
        from = candidate;
    }
    panic!("ALAC magic cookie not found");
}

#[test]
fn alac_rejects_malformed_and_unsupported_streams() {
    let temp = TempDir::new("alac-bad");
    let valid = fs::read(fixture_path("audio_test/alac_96k_24b_stereo.m4a")).unwrap();
    let cookie = alac_cookie_offset(&valid);
    assert_eq!(&valid[cookie..cookie + 4], &[0, 0, 0x10, 0]);

    let cases: [(usize, u8, ErrorCode, &str); 3] = [
        (
            cookie + 5,
            20,
            ErrorCode::UnsupportedSampleFormat,
            "bit-depth-20",
        ),
        (
            cookie + 9,
            9,
            ErrorCode::UnsupportedSampleFormat,
            "channels-9",
        ),
        (
            cookie + 23,
            0x39,
            ErrorCode::UnsupportedSampleRate,
            "rate-low-byte",
        ),
    ];
    for (offset, value, expected, label) in cases {
        let mut bad = valid.clone();
        if label == "rate-low-byte" {
            bad[cookie + 20..cookie + 24].copy_from_slice(&12_345u32.to_be_bytes());
        } else {
            bad[offset] = value;
        }
        let path = temp.path().join(format!("{label}.m4a"));
        fs::write(&path, &bad).unwrap();
        let error = match StrictReader::open(&path) {
            Ok(reader) => read_all(reader).unwrap_err(),
            Err(error) => error,
        };
        assert_eq!(error.code(), expected, "{label}: {error}");
    }

    let mut mismatched = valid.clone();
    let stts = find_bytes(&mismatched, b"stts", 0);
    let count = u32::from_be_bytes(mismatched[stts + 8..stts + 12].try_into().unwrap());
    assert_eq!(count, 2);
    let last_delta = stts + 12 + (count as usize - 1) * 8 + 4;
    let delta = u32::from_be_bytes(mismatched[last_delta..last_delta + 4].try_into().unwrap());
    mismatched[last_delta..last_delta + 4].copy_from_slice(&(delta + 1).to_be_bytes());
    let mismatched_path = temp.path().join("stts-mismatch.m4a");
    fs::write(&mismatched_path, &mismatched).unwrap();
    let result = StrictReader::open(&mismatched_path).and_then(read_all);
    assert!(result.is_err(), "declared/decoded frame mismatch must fail");

    let truncated_path = temp.path().join("truncated.m4a");
    fs::write(&truncated_path, &valid[..valid.len() / 2]).unwrap();
    assert!(StrictReader::open(&truncated_path).is_err());
}

#[test]
fn lossy_mp3_aac_opus_probe_stream_and_span() {
    let cases = [
        (
            "song_mp3_128.mp3",
            ContainerKind::Mp3,
            CodecKind::Mp3Float,
            44_100u32,
            374_850u64,
        ),
        (
            "song_aac_128.m4a",
            ContainerKind::Aac,
            CodecKind::AacFloat,
            44_100,
            376_832,
        ),
        (
            "song_opus_128.opus",
            ContainerKind::Opus,
            CodecKind::OpusFloat,
            48_000,
            408_312,
        ),
    ];
    for (name, container, codec, rate, total_frames) in cases {
        let path = lossy_fixture_path(name);
        let reader =
            StrictReader::open_file(OpenFile::open_read_only(&path).unwrap(), None, 4_096).unwrap();
        let probe = reader.probe().clone();
        assert_eq!(probe.container, container, "{name}");
        assert_eq!(probe.codec, codec, "{name}");
        assert_eq!(probe.sample_format, super::SampleFormat::Float, "{name}");
        assert!(probe.lossy, "{name}");
        assert_eq!(probe.sample_rate, rate, "{name}");
        assert_eq!(probe.channels, 1, "{name}");
        assert_eq!(probe.bits_per_sample, 32, "{name}");
        assert_eq!(probe.total_frames, total_frames, "{name}");
        assert_eq!(probe.source_frames, total_frames, "{name}");
        let (whole, _) = read_all_float(reader).unwrap();
        assert_eq!(whole.len(), 1, "{name}");
        assert_eq!(whole[0].len(), total_frames as usize, "{name}");
        assert!(whole[0].iter().all(|sample| sample.is_finite()), "{name}");
        let energy: f64 = whole[0].iter().map(|sample| sample * sample).sum();
        assert!(energy > 1.0, "{name}: decoded audio is silent ({energy})");

        for (start_ms, end_ms) in [(0u64, 100u64), (1_000, 2_000), (5_000, 6_000)] {
            let expected_start = crate::decode::ms_to_frames(start_ms, rate) as usize;
            let expected_end = crate::decode::ms_to_frames(end_ms, rate) as usize;
            for mode in [FlacSpanMode::FullFile, FlacSpanMode::SeekSpan] {
                let span_reader = StrictReader::open_file_with_flac_span_mode(
                    OpenFile::open_read_only(&path).unwrap(),
                    Some((start_ms, end_ms)),
                    4_096,
                    mode,
                )
                .unwrap();
                assert_eq!(
                    span_reader.probe().source_frames,
                    (expected_end - expected_start) as u64,
                    "{name} span {start_ms}..{end_ms} {mode:?}"
                );
                let (span, _) = read_all_float(span_reader).unwrap();
                assert_eq!(
                    span[0],
                    whole[0][expected_start..expected_end],
                    "{name} span {start_ms}..{end_ms} {mode:?}"
                );
            }
        }
    }
}

#[test]
fn caf_lossy_probe_stream_span_and_quick() {
    struct Case {
        fixture: &'static str,
        source: PathBuf,
        codec: CodecKind,
        rate: u32,
        channels: u16,
        total_frames: u64,
        source_skip: usize,
        source_tail: usize,
    }
    let cases = [
        Case {
            fixture: "audio_test/caf_aac_48k_stereo.caf",
            source: pipeline_fixture_path("tone.m4a"),
            codec: CodecKind::AacFloat,
            rate: 48_000,
            channels: 2,
            total_frames: 19_200,
            source_skip: 1_024,
            source_tail: 256,
        },
        Case {
            fixture: "audio_test/caf_mp3_48k_stereo.caf",
            source: pipeline_fixture_path("tone.mp3"),
            codec: CodecKind::Mp3Float,
            rate: 48_000,
            channels: 2,
            total_frames: 19_200,
            source_skip: 0,
            source_tail: 0,
        },
        Case {
            fixture: "audio_test/caf_opus_48k_stereo.caf",
            source: pipeline_fixture_path("tone.opus"),
            codec: CodecKind::OpusFloat,
            rate: 48_000,
            channels: 2,
            total_frames: 19_200,
            source_skip: 312,
            source_tail: 0,
        },
    ];
    for case in cases {
        let path = fixture_path(case.fixture);
        let reader =
            StrictReader::open_file(OpenFile::open_read_only(&path).unwrap(), None, 512).unwrap();
        let probe = reader.probe().clone();
        assert_eq!(probe.container, ContainerKind::Caf, "{}", case.fixture);
        assert_eq!(probe.codec, case.codec, "{}", case.fixture);
        assert_eq!(
            probe.sample_format,
            super::SampleFormat::Float,
            "{}",
            case.fixture
        );
        assert!(probe.lossy, "{}", case.fixture);
        assert_eq!(probe.sample_rate, case.rate, "{}", case.fixture);
        assert_eq!(probe.channels, case.channels, "{}", case.fixture);
        assert_eq!(probe.bits_per_sample, 32, "{}", case.fixture);
        assert_eq!(probe.total_frames, case.total_frames, "{}", case.fixture);
        assert_eq!(probe.source_frames, case.total_frames, "{}", case.fixture);
        assert_eq!(probe.downmixed_from_channels, None, "{}", case.fixture);
        for block in ["desc", "data", "pakt"] {
            assert!(
                probe.metadata_blocks.iter().any(|name| name == block),
                "{} missing block {block}",
                case.fixture
            );
        }
        let (whole, _) = read_all_float(reader).unwrap();
        assert_eq!(whole.len(), usize::from(case.channels), "{}", case.fixture);
        assert_eq!(
            whole[0].len(),
            case.total_frames as usize,
            "{}",
            case.fixture
        );
        assert!(
            whole.iter().flatten().all(|sample| sample.is_finite()),
            "{}",
            case.fixture
        );
        let energy: f64 = whole.iter().flatten().map(|sample| sample * sample).sum();
        assert!(energy > 0.0, "{}: decoded audio is silent", case.fixture);

        let source_reader =
            StrictReader::open_file(OpenFile::open_read_only(&case.source).unwrap(), None, 512)
                .unwrap();
        let source_frames = source_reader.probe().total_frames;
        let (source_whole, _) = read_all_float(source_reader).unwrap();
        assert_eq!(
            source_frames as usize,
            case.source_skip + case.total_frames as usize + case.source_tail,
            "{}",
            case.fixture
        );
        for channel in 0..usize::from(case.channels) {
            assert_eq!(
                whole[channel],
                source_whole[channel]
                    [case.source_skip..case.source_skip + case.total_frames as usize],
                "{} channel {channel}",
                case.fixture
            );
        }

        for (start_ms, end_ms) in [(0u64, 100u64), (50, 150), (250, 350)] {
            let expected_start = crate::decode::ms_to_frames(start_ms, case.rate) as usize;
            let expected_end = crate::decode::ms_to_frames(end_ms, case.rate) as usize;
            for mode in [FlacSpanMode::FullFile, FlacSpanMode::SeekSpan] {
                let span_reader = StrictReader::open_file_with_flac_span_mode(
                    OpenFile::open_read_only(&path).unwrap(),
                    Some((start_ms, end_ms)),
                    256,
                    mode,
                )
                .unwrap();
                assert_eq!(
                    span_reader.probe().source_frames,
                    (expected_end - expected_start) as u64,
                    "{} span {start_ms}..{end_ms} {mode:?}",
                    case.fixture
                );
                let (span, _) = read_all_float(span_reader).unwrap();
                for channel in 0..usize::from(case.channels) {
                    assert_eq!(
                        span[channel],
                        whole[channel][expected_start..expected_end],
                        "{} span {start_ms}..{end_ms} {mode:?} channel {channel}",
                        case.fixture
                    );
                }
            }
        }

        let quick =
            super::analyze_file_quick(&path, None, &CancelFlag::new(), StreamLimits::default())
                .unwrap();
        assert_eq!(quick.container, ContainerKind::Caf, "{}", case.fixture);
        assert!(quick.lossy, "{}", case.fixture);
        assert_eq!(quick.sample_rate, case.rate, "{}", case.fixture);
        assert_eq!(quick.source_frames, case.total_frames, "{}", case.fixture);
        assert!(quick.coverage.is_some(), "{}", case.fixture);
        let reference = super::evidence::analyze_file_quick_streaming_reference(
            &path,
            None,
            &CancelFlag::new(),
            StreamLimits::default(),
        )
        .unwrap();
        assert_eq!(quick, reference, "{} quick reference", case.fixture);
        let full =
            super::analyze_file(&path, None, &CancelFlag::new(), StreamLimits::default()).unwrap();
        assert_eq!(full.container, ContainerKind::Caf, "{}", case.fixture);
        assert!(full.lossy, "{}", case.fixture);
        assert_eq!(full.channels.len(), usize::from(case.channels));
    }
}

#[test]
fn caf_multichannel_opus_downmixes_to_stereo() {
    let path = fixture_path("audio_test/caf_opus_51_48k.caf");
    let reader =
        StrictReader::open_file(OpenFile::open_read_only(&path).unwrap(), None, 512).unwrap();
    let probe = reader.probe().clone();
    assert_eq!(probe.container, ContainerKind::Caf);
    assert_eq!(probe.codec, CodecKind::OpusFloat);
    assert!(probe.lossy);
    assert_eq!(probe.sample_rate, 48_000);
    assert_eq!(probe.channels, 2);
    assert_eq!(probe.downmixed_from_channels, Some(6));
    assert_eq!(probe.total_frames, 12_000);
    let (whole, _) = read_all_float(reader).unwrap();
    assert_eq!(whole.len(), 2);
    assert_eq!(whole[0].len(), 12_000);

    let source = StrictReader::open(&fixture_path("opus_5_1.opus")).unwrap();
    let (source_whole, _) = read_all_float(source).unwrap();
    for channel in 0..2 {
        assert_eq!(whole[channel], source_whole[channel][312..12_312]);
    }

    let span_reader = StrictReader::open_file_with_flac_span_mode(
        OpenFile::open_read_only(&path).unwrap(),
        Some((50, 150)),
        256,
        FlacSpanMode::SeekSpan,
    )
    .unwrap();
    assert_eq!(span_reader.probe().downmixed_from_channels, Some(6));
    let (span, _) = read_all_float(span_reader).unwrap();
    for channel in 0..2 {
        assert_eq!(span[channel], whole[channel][2_400..7_200]);
    }
    let quick = super::analyze_file_quick(&path, None, &CancelFlag::new(), StreamLimits::default())
        .unwrap();
    assert_eq!(quick.container, ContainerKind::Caf);
    assert_eq!(quick.downmixed_from_channels, Some(6));
    assert_eq!(quick.channels.len(), 2);
    assert!(quick.lossy);
}

#[test]
fn caf_lossy_rejects_malformed_containers() {
    let temp = TempDir::new("caf-lossy-bad");
    let write = |name: &str, bytes: &[u8]| -> PathBuf {
        let path = temp.path().join(name);
        fs::write(&path, bytes).unwrap();
        path
    };
    let open_error = |path: &Path| StrictReader::open(path).unwrap_err().code();
    let aac = fs::read(fixture_path("audio_test/caf_aac_48k_stereo.caf")).unwrap();
    let mp3 = fs::read(fixture_path("audio_test/caf_mp3_48k_stereo.caf")).unwrap();
    let opus = fs::read(fixture_path("audio_test/caf_opus_48k_stereo.caf")).unwrap();

    let (_, aac_desc, _) = caf_chunk_location(&aac, b"desc");
    let (aac_kuki_chunk, aac_kuki, _) = caf_chunk_location(&aac, b"kuki");
    let (aac_pakt_chunk, _, _) = caf_chunk_location(&aac, b"pakt");
    let (_, aac_pakt, _) = caf_chunk_location(&aac, b"pakt");

    let mut missing_kuki = aac.clone();
    missing_kuki[aac_kuki_chunk..aac_kuki_chunk + 4].copy_from_slice(b"junk");
    assert_eq!(
        open_error(&write("aac-missing-kuki.caf", &missing_kuki)),
        ErrorCode::InvalidMetadata
    );
    let mut bad_kuki = aac.clone();
    bad_kuki[aac_kuki] = 0x04;
    assert_eq!(
        open_error(&write("aac-bad-esds.caf", &bad_kuki)),
        ErrorCode::InvalidMetadata
    );
    let mut bad_flags = aac.clone();
    bad_flags[aac_desc + 12..aac_desc + 16].copy_from_slice(&9u32.to_be_bytes());
    assert_eq!(
        open_error(&write("aac-flags.caf", &bad_flags)),
        ErrorCode::UnsupportedSampleFormat
    );
    let mut bad_bits = aac.clone();
    bad_bits[aac_desc + 28..aac_desc + 32].copy_from_slice(&16u32.to_be_bytes());
    assert_eq!(
        open_error(&write("aac-bits.caf", &bad_bits)),
        ErrorCode::UnsupportedSampleFormat
    );
    let mut missing_pakt = aac.clone();
    missing_pakt[aac_pakt_chunk..aac_pakt_chunk + 4].copy_from_slice(b"junk");
    assert_eq!(
        open_error(&write("aac-missing-pakt.caf", &missing_pakt)),
        ErrorCode::InvalidMetadata
    );
    let mut pakt_mismatch = aac.clone();
    pakt_mismatch[aac_pakt + 8..aac_pakt + 16].copy_from_slice(&19_201i64.to_be_bytes());
    assert_eq!(
        open_error(&write("aac-pakt-mismatch.caf", &pakt_mismatch)),
        ErrorCode::SpecMismatch
    );
    let mut packet_frames = aac.clone();
    packet_frames[aac_desc + 20..aac_desc + 24].copy_from_slice(&1000u32.to_be_bytes());
    packet_frames[aac_pakt + 8..aac_pakt + 16].copy_from_slice(&18_720i64.to_be_bytes());
    let packet_frames_path = write("aac-packet-frames.caf", &packet_frames);
    let error = StrictReader::open(&packet_frames_path)
        .and_then(read_all_float)
        .unwrap_err();
    assert_eq!(error.code(), ErrorCode::SpecMismatch);

    let (_, mp3_desc, _) = caf_chunk_location(&mp3, b"desc");
    let (mp3_pakt_chunk, _, _) = caf_chunk_location(&mp3, b"pakt");
    let mut mp3_flags = mp3.clone();
    mp3_flags[mp3_desc + 12..mp3_desc + 16].copy_from_slice(&1u32.to_be_bytes());
    assert_eq!(
        open_error(&write("mp3-flags.caf", &mp3_flags)),
        ErrorCode::UnsupportedSampleFormat
    );
    let mut mp3_missing_pakt = mp3.clone();
    mp3_missing_pakt[mp3_pakt_chunk..mp3_pakt_chunk + 4].copy_from_slice(b"junk");
    assert_eq!(
        open_error(&write("mp3-missing-pakt.caf", &mp3_missing_pakt)),
        ErrorCode::InvalidMetadata
    );

    let (_, opus_desc, _) = caf_chunk_location(&opus, b"desc");
    let (opus_kuki_chunk, _, _) = caf_chunk_location(&opus, b"kuki");
    let mut opus_rate = opus.clone();
    opus_rate[opus_desc..opus_desc + 8].copy_from_slice(&44_100.0f64.to_be_bytes());
    assert_eq!(
        open_error(&write("opus-rate.caf", &opus_rate)),
        ErrorCode::UnsupportedSampleRate
    );
    let mut opus_channels = opus.clone();
    opus_channels[opus_desc + 24..opus_desc + 28].copy_from_slice(&1u32.to_be_bytes());
    assert_eq!(
        open_error(&write("opus-channels.caf", &opus_channels)),
        ErrorCode::SpecMismatch
    );
    let mut opus_no_kuki = opus.clone();
    opus_no_kuki[opus_kuki_chunk..opus_kuki_chunk + 4].copy_from_slice(b"junk");
    let no_kuki_path = write("opus-no-kuki.caf", &opus_no_kuki);
    let reader = StrictReader::open(&no_kuki_path).unwrap();
    assert_eq!(reader.probe().total_frames, 19_200);
    let (decoded, _) = read_all_float(reader).unwrap();
    assert_eq!(decoded[0].len(), 19_200);

    for (name, bytes) in [("aac", &aac), ("mp3", &mp3), ("opus", &opus)] {
        assert_eq!(
            open_error(&write(
                &format!("{name}-truncated.caf"),
                &bytes[..bytes.len() - 5]
            )),
            ErrorCode::Truncated
        );
    }
}

#[test]
fn multichannel_opus_downmixes_to_stereo() {
    let temp = TempDir::new("opus-multichannel");
    for (name, source_channels) in [("opus_quad.opus", 4u16), ("opus_5_1.opus", 6u16)] {
        let path = fixture_path(name);
        let reader =
            StrictReader::open_file(OpenFile::open_read_only(&path).unwrap(), None, 4_096).unwrap();
        let probe = reader.probe().clone();
        assert_eq!(probe.container, ContainerKind::Opus, "{name}");
        assert_eq!(probe.codec, CodecKind::OpusFloat, "{name}");
        assert!(probe.lossy, "{name}");
        assert_eq!(probe.sample_rate, 48_000, "{name}");
        assert_eq!(probe.channels, 2, "{name}");
        assert_eq!(
            probe.downmixed_from_channels,
            Some(source_channels),
            "{name}"
        );
        assert!(probe.total_frames > 0, "{name}");
        let (whole, _) = read_all_float(reader).unwrap();
        assert_eq!(whole.len(), 2, "{name}");
        assert_eq!(whole[0].len(), probe.total_frames as usize, "{name}");
        assert_eq!(whole[1].len(), probe.total_frames as usize, "{name}");
        assert!(
            whole.iter().flatten().all(|sample| sample.is_finite()),
            "{name}"
        );
        let energy: f64 = whole.iter().flatten().map(|sample| sample * sample).sum();
        assert!(energy > 0.0, "{name}: downmixed output is silent");

        let (start_ms, end_ms) = (50u64, 100u64);
        let expected_start = crate::decode::ms_to_frames(start_ms, 48_000) as usize;
        let expected_end = crate::decode::ms_to_frames(end_ms, 48_000) as usize;
        assert!(expected_end <= probe.total_frames as usize, "{name}");
        for mode in [FlacSpanMode::FullFile, FlacSpanMode::SeekSpan] {
            let span_reader = StrictReader::open_file_with_flac_span_mode(
                OpenFile::open_read_only(&path).unwrap(),
                Some((start_ms, end_ms)),
                4_096,
                mode,
            )
            .unwrap();
            assert_eq!(
                span_reader.probe().downmixed_from_channels,
                Some(source_channels),
                "{name} {mode:?}"
            );
            let (span, _) = read_all_float(span_reader).unwrap();
            assert_eq!(span.len(), 2, "{name} {mode:?}");
            assert_eq!(
                span[0],
                whole[0][expected_start..expected_end],
                "{name} {mode:?}"
            );
            assert_eq!(
                span[1],
                whole[1][expected_start..expected_end],
                "{name} {mode:?}"
            );
        }

        let quick =
            super::analyze_file_quick(&path, None, &CancelFlag::new(), StreamLimits::default())
                .unwrap();
        assert_eq!(
            quick.downmixed_from_channels,
            Some(source_channels),
            "{name}"
        );
        assert_eq!(quick.channels.len(), 2, "{name}");
        assert!(quick.lossy, "{name}");
        let reference = super::evidence::analyze_file_quick_streaming_reference(
            &path,
            None,
            &CancelFlag::new(),
            StreamLimits::default(),
        )
        .unwrap();
        assert_eq!(quick, reference, "{name} quick reference");

        let full =
            super::analyze_file(&path, None, &CancelFlag::new(), StreamLimits::default()).unwrap();
        assert_eq!(
            full.downmixed_from_channels,
            Some(source_channels),
            "{name}"
        );
        assert_eq!(full.channels.len(), 2, "{name}");
        assert!(full.lossy, "{name}");
    }

    let mut unsupported = fs::read(fixture_path("opus_quad.opus")).unwrap();
    let head = find_bytes(&unsupported, b"OpusHead", 0);
    unsupported[head + 18] = 2;
    let segments = usize::from(unsupported[26]);
    let page_len = 27
        + segments
        + unsupported[27..27 + segments]
            .iter()
            .map(|&value| usize::from(value))
            .sum::<usize>();
    ogg_page_crc(&mut unsupported[..page_len]);
    let unsupported_path = temp.path().join("opus-family-2.opus");
    fs::write(&unsupported_path, &unsupported).unwrap();
    let unsupported_error = StrictReader::open(&unsupported_path).unwrap_err();
    assert!(
        matches!(
            unsupported_error.code(),
            ErrorCode::UnsupportedContainer | ErrorCode::UnsupportedSampleFormat
        ),
        "unexpected error: {unsupported_error}"
    );
}

#[test]
fn lossy_cue_quick_and_unsupported_cases() {
    let temp = TempDir::new("lossy-cue");
    let root = temp.path().join("music");
    fs::create_dir_all(&root).unwrap();
    let media = root.join("song.mp3");
    fs::copy(lossy_fixture_path("song_mp3_128.mp3"), &media).unwrap();
    let (whole, _) = read_all_float(StrictReader::open(&media).unwrap()).unwrap();
    for (index, (start_ms, end_ms)) in [(0u64, 1_000u64), (1_000, 2_000), (7_500, 8_500)]
        .into_iter()
        .enumerate()
    {
        let track = Track {
            path: format!("{}#cue{}", media.to_string_lossy(), index + 1),
            media_path: Some(media.to_string_lossy().into_owned()),
            cue_start_ms: Some(start_ms),
            cue_end_ms: Some(end_ms),
            ..Track::default()
        };
        let source = resolve_track(&track, std::slice::from_ref(&root)).unwrap();
        let reader = source.open_strict_with_chunk_frames(2_000).unwrap();
        let (decoded, _) = read_all_float(reader).unwrap();
        let start = crate::decode::ms_to_frames(start_ms, 44_100) as usize;
        let end = crate::decode::ms_to_frames(end_ms, 44_100) as usize;
        assert_eq!(
            decoded[0],
            whole[0][start..end],
            "cue {index} {start_ms}..{end_ms}"
        );
    }

    let quick =
        super::analyze_file_quick(&media, None, &CancelFlag::new(), StreamLimits::default())
            .unwrap();
    assert_eq!(quick.container, ContainerKind::Mp3);
    assert_eq!(quick.sample_format, super::SampleFormat::Float);
    assert!(quick.lossy);
    assert_eq!(quick.sample_rate, 44_100);
    assert_eq!(quick.source_frames, 374_850);
    assert!(quick.coverage.is_some());

    let full = super::analyze_file(
        &pipeline_fixture_path("tone.m4a"),
        None,
        &CancelFlag::new(),
        StreamLimits::default(),
    )
    .unwrap();
    assert_eq!(full.container, ContainerKind::Aac);
    assert!(full.lossy);
    assert_eq!(full.sample_format, super::SampleFormat::Float);

    assert_eq!(
        StrictReader::open(&pipeline_fixture_path("tone.ogg"))
            .unwrap_err()
            .code(),
        ErrorCode::UnsupportedCodec
    );

    let garbage = temp.path().join("garbage.bin");
    fs::write(&garbage, b"not an audio stream").unwrap();
    assert_eq!(
        StrictReader::open(&garbage).unwrap_err().code(),
        ErrorCode::UnsupportedContainer
    );

    for (name, expected) in [
        ("song_mp3_128.mp3", ContainerKind::Mp3),
        ("song_aac_128.m4a", ContainerKind::Aac),
        ("song_opus_128.opus", ContainerKind::Opus),
    ] {
        let bytes = fs::read(lossy_fixture_path(name)).unwrap();
        let truncated = temp.path().join(format!("truncated-{name}"));
        fs::write(&truncated, &bytes[..bytes.len() * 2 / 3]).unwrap();
        let result = StrictReader::open(&truncated).and_then(read_all_float);
        assert!(result.is_err(), "{name} truncated must fail");
        let _ = expected;
    }
}

#[test]
fn dsd_dsf_and_dff_raw_probe_stream_and_span() {
    let temp = TempDir::new("dsd-raw");
    let bits = 6_000usize;
    let planes = dsd_bits(2, bits, 42);
    let rate = 2_822_400u32;
    let dsf_path = temp.path().join("stereo.dsf");
    let dsf = build_dsf(2, rate, 64, &planes);
    fs::write(&dsf_path, &dsf).unwrap();
    let dff_path = temp.path().join("stereo.dff");
    let dff = build_dff_raw(2, rate, &planes);
    fs::write(&dff_path, &dff).unwrap();

    for (path, container) in [
        (&dsf_path, ContainerKind::Dsf),
        (&dff_path, ContainerKind::Dff),
    ] {
        let reader =
            StrictReader::open_file(OpenFile::open_read_only(path).unwrap(), None, 333).unwrap();
        let probe = reader.probe().clone();
        assert_eq!(probe.container, container);
        assert_eq!(probe.codec, CodecKind::DsdRaw);
        assert_eq!(probe.sample_format, super::SampleFormat::Dsd);
        assert!(!probe.lossy);
        assert_eq!(probe.sample_rate, rate);
        assert_eq!(probe.channels, 2);
        assert_eq!(probe.bits_per_sample, 1);
        assert_eq!(probe.total_frames, bits as u64);
        assert_eq!(probe.source_frames, bits as u64);
        assert_eq!(probe.span, None);
        assert_eq!(
            probe.dsd_observation(),
            Some(super::DsdObservation {
                dsd_multiple: 64,
                channels: 2,
                compression: super::DsdCompression::Raw,
                spectral_analysis: false,
            })
        );
        let (decoded, chunks) = read_all_dsd(reader).unwrap();
        assert_eq!(decoded, planes);
        assert_eq!(chunks, bits.div_ceil(333));

        let start_ms = 1u64;
        let end_ms = 2u64;
        let start = crate::decode::ms_to_frames(start_ms, rate) as usize;
        let end = crate::decode::ms_to_frames(end_ms, rate) as usize;
        for mode in [FlacSpanMode::FullFile, FlacSpanMode::SeekSpan] {
            let reader = StrictReader::open_file_with_flac_span_mode(
                OpenFile::open_read_only(path).unwrap(),
                Some((start_ms, end_ms)),
                333,
                mode,
            )
            .unwrap();
            assert_eq!(reader.probe().source_frames, (end - start) as u64);
            assert_eq!(
                reader.probe().total_frames,
                bits as u64,
                "span mode must not change total frame count"
            );
            let (decoded, _) = read_all_dsd(reader).unwrap();
            assert_eq!(decoded[0], planes[0][start..end]);
            assert_eq!(decoded[1], planes[1][start..end]);
        }
    }

    // Valid DSF with a trailing ID3v2 tag accepted via metadata_offset.
    let mut tagged = dsf.clone();
    let metadata_offset = tagged.len() as u64;
    let tag = b"ID3\x04\x00\x00\x00\x00\x00\x00";
    tagged.extend_from_slice(tag);
    let new_len = tagged.len() as u64;
    tagged[12..20].copy_from_slice(&new_len.to_le_bytes());
    tagged[20..28].copy_from_slice(&metadata_offset.to_le_bytes());
    let tagged_path = temp.path().join("tagged.dsf");
    fs::write(&tagged_path, &tagged).unwrap();
    let reader = StrictReader::open(&tagged_path).unwrap();
    assert!(
        reader
            .probe()
            .metadata_blocks
            .iter()
            .any(|block| block == "ID3")
    );
    let (decoded, _) = read_all_dsd(reader).unwrap();
    assert_eq!(decoded, planes);
}

#[test]
fn dsd_multichannel_dsf_and_dff_validate_every_channel() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audio_test");
    let mut whole = None;
    for (name, container) in [
        ("dsd64_51.dsf", ContainerKind::Dsf),
        ("dsd64_51.dff", ContainerKind::Dff),
    ] {
        let path = directory.join(name);
        let reader =
            StrictReader::open_file(OpenFile::open_read_only(&path).unwrap(), None, 333).unwrap();
        let probe = reader.probe().clone();
        assert_eq!(probe.container, container);
        assert_eq!(probe.codec, CodecKind::DsdRaw);
        assert_eq!(probe.sample_format, super::SampleFormat::Dsd);
        assert_eq!(probe.sample_rate, 2_822_400);
        assert_eq!(probe.channels, 6);
        assert_eq!(probe.total_frames, 32_768);
        assert_eq!(
            probe.dsd_observation(),
            Some(super::DsdObservation {
                dsd_multiple: 64,
                channels: 6,
                compression: super::DsdCompression::Raw,
                spectral_analysis: false,
            })
        );
        let (decoded, chunks) = read_all_dsd(reader).unwrap();
        assert_eq!(decoded.len(), 6);
        assert!(decoded.iter().all(|plane| plane.len() == 32_768));
        assert_eq!(chunks, (32_768usize).div_ceil(333));
        match &whole {
            Some(reference) => assert_eq!(&decoded, reference, "{name}"),
            None => whole = Some(decoded.clone()),
        }
        let report =
            super::analyze_file(&path, None, &CancelFlag::new(), StreamLimits::default()).unwrap();
        assert_eq!(report.dsd.as_ref().map(|dsd| dsd.channels), Some(6));
        assert!(report.channels.is_empty());

        let rate = probe.sample_rate;
        let (start_ms, end_ms) = (4u64, 7u64);
        let start = crate::decode::ms_to_frames(start_ms, rate) as usize;
        let end = crate::decode::ms_to_frames(end_ms, rate) as usize;
        for mode in [FlacSpanMode::FullFile, FlacSpanMode::SeekSpan] {
            let reader = StrictReader::open_file_with_flac_span_mode(
                OpenFile::open_read_only(&path).unwrap(),
                Some((start_ms, end_ms)),
                257,
                mode,
            )
            .unwrap();
            assert_eq!(reader.probe().source_frames, (end - start) as u64);
            let (span, _) = read_all_dsd(reader).unwrap();
            assert_eq!(span.len(), 6);
            for (channel, plane) in span.iter().enumerate() {
                assert_eq!(
                    plane,
                    &whole.as_ref().unwrap()[channel][start..end],
                    "{name} channel {channel} {mode:?}"
                );
            }
        }
    }
}

#[test]
fn dsd_multichannel_raw_rejects_bad_channel_layouts() {
    let temp = TempDir::new("dsd-mc-bad");
    let rate = 2_822_400u32;
    let planes = dsd_bits(6, 6_000, 31);
    let valid = build_dff_raw(6, rate, &planes);
    let write = |name: &str, bytes: &[u8]| {
        let path = temp.path().join(name);
        fs::write(&path, bytes).unwrap();
        path
    };
    let open_error = |path: &Path| StrictReader::open(path).unwrap_err().code();

    // Valid 6-channel raw DSDIFF streams all six channel planes.
    let path = write("valid-mc.dff", &valid);
    let reader =
        StrictReader::open_file(OpenFile::open_read_only(&path).unwrap(), None, 200).unwrap();
    assert_eq!(reader.probe().channels, 6);
    let (decoded, _) = read_all_dsd(reader).unwrap();
    assert_eq!(decoded, planes);

    let bad_id = {
        let mut bytes = valid.clone();
        let position = find_bytes(&bytes, b"MLFT", 16);
        bytes[position..position + 4].copy_from_slice(b"XXXX");
        bytes
    };
    assert_eq!(
        open_error(&write("bad-id.dff", &bad_id)),
        ErrorCode::InvalidMetadata
    );

    let duplicate = {
        let mut bytes = valid.clone();
        let position = find_bytes(&bytes, b"MRGT", 16);
        bytes[position..position + 4].copy_from_slice(b"MLFT");
        bytes
    };
    assert_eq!(
        open_error(&write("duplicate-position.dff", &duplicate)),
        ErrorCode::InvalidMetadata
    );

    let context_id = {
        let mut bytes = valid.clone();
        let position = find_bytes(&bytes, b"LFE ", 16);
        bytes[position..position + 4].copy_from_slice(b"C000");
        bytes
    };
    let path = write("context-id.dff", &context_id);
    let reader =
        StrictReader::open_file(OpenFile::open_read_only(&path).unwrap(), None, 200).unwrap();
    assert_eq!(reader.probe().channels, 6);
    assert_eq!(read_all_dsd(reader).unwrap().0.len(), 6);

    let bad_type = {
        let mut bytes = build_dsf(6, rate, 64, &planes);
        bytes[48..52].copy_from_slice(&6u32.to_le_bytes());
        bytes
    };
    assert_eq!(
        open_error(&write("bad-channel-type.dsf", &bad_type)),
        ErrorCode::InvalidMetadata
    );
}

#[test]
fn dsd_wavpack_probe_streams_spans_and_evidence() {
    let expected = [
        (
            "audio_test/dsd64_tone.wv",
            64u32,
            2_822_400u32,
            163_840u64,
            40_960usize,
            0xd90f_d1e6_d85b_6325u64,
            495usize,
        ),
        (
            "audio_test/dsd64_stored.wv",
            64,
            2_822_400,
            32_768,
            8_192,
            0x4e2e_48c3_8662_b9aa,
            99,
        ),
        (
            "audio_test/dsd512_stereo.wv",
            512,
            22_579_200,
            229_376,
            57_344,
            0x2160_95c7_da0b_e325,
            689,
        ),
    ];
    for (name, multiple, rate, total_bits, raw_bytes, fnv, expected_chunks) in expected {
        let path = fixture_path(name);
        let reader =
            StrictReader::open_file(OpenFile::open_read_only(&path).unwrap(), None, 333).unwrap();
        let probe = reader.probe().clone();
        assert_eq!(probe.container, ContainerKind::WavPack, "{name}");
        assert_eq!(probe.codec, CodecKind::WavPackDsd, "{name}");
        assert_eq!(probe.sample_format, super::SampleFormat::Dsd, "{name}");
        assert!(!probe.lossy, "{name}");
        assert_eq!(probe.sample_rate, rate, "{name}");
        assert_eq!(probe.channels, 2, "{name}");
        assert_eq!(probe.bits_per_sample, 1, "{name}");
        assert_eq!(probe.total_frames, total_bits, "{name}");
        assert_eq!(probe.source_frames, total_bits, "{name}");
        assert_eq!(
            probe.dsd_observation(),
            Some(super::DsdObservation {
                dsd_multiple: multiple,
                channels: 2,
                compression: super::DsdCompression::WavPack,
                spectral_analysis: false,
            }),
            "{name}"
        );
        assert!(
            probe
                .metadata_blocks
                .iter()
                .any(|block| block == "dsd_block"),
            "{name}"
        );
        assert!(
            probe
                .metadata_blocks
                .iter()
                .any(|block| block == "block_checksum"),
            "{name}"
        );
        let (decoded, chunks) = read_all_dsd(reader).unwrap();
        assert_eq!(decoded[0].len(), total_bits as usize, "{name}");
        assert_eq!(decoded[1].len(), total_bits as usize, "{name}");
        assert_eq!(decoded[0].len() / 8 * 2, raw_bytes, "{name}");
        assert_eq!(chunks, expected_chunks, "{name}");
        assert_eq!(dsd_interleaved_fnv(&decoded), fnv, "{name}");

        let report =
            super::analyze_file(&path, None, &CancelFlag::new(), StreamLimits::default()).unwrap();
        assert_eq!(report.container, ContainerKind::WavPack, "{name}");
        assert_eq!(report.sample_format, super::SampleFormat::Dsd, "{name}");
        assert_eq!(report.source_frames, total_bits, "{name}");
        assert!(report.channels.is_empty(), "{name}");
        assert_eq!(
            report.dsd,
            Some(super::DsdObservation {
                dsd_multiple: multiple,
                channels: 2,
                compression: super::DsdCompression::WavPack,
                spectral_analysis: false,
            }),
            "{name}"
        );
        let quick =
            super::analyze_file_quick(&path, None, &CancelFlag::new(), StreamLimits::default())
                .unwrap();
        assert_eq!(quick.dsd, report.dsd, "{name}");
    }

    // Bit-domain spans (not byte aligned) must slice exactly and stop early
    // for SeekSpan.
    let path = fixture_path("audio_test/dsd64_tone.wv");
    let reader =
        StrictReader::open_file(OpenFile::open_read_only(&path).unwrap(), None, 256).unwrap();
    let (whole, _) = read_all_dsd(reader).unwrap();
    // Crosses a WavPack set boundary (20 ms starts in the second set, 24 ms
    // ends in the third), so SeekSpan skips the first set and both modes slice
    // non-byte-aligned tails at the set edges.
    let (start_ms, end_ms) = (20u64, 24u64);
    let start = crate::decode::ms_to_frames(start_ms, 2_822_400) as usize;
    let end = crate::decode::ms_to_frames(end_ms, 2_822_400) as usize;
    for mode in [FlacSpanMode::FullFile, FlacSpanMode::SeekSpan] {
        let reader = StrictReader::open_file_with_flac_span_mode(
            OpenFile::open_read_only(&path).unwrap(),
            Some((start_ms, end_ms)),
            256,
            mode,
        )
        .unwrap();
        assert_eq!(reader.probe().source_frames, (end - start) as u64);
        let (span, _) = read_all_dsd(reader).unwrap();
        assert_eq!(span[0], whole[0][start..end], "{mode:?}");
        assert_eq!(span[1], whole[1][start..end], "{mode:?}");
    }
}

#[test]
fn dsd_wavpack_multichannel_probe_streams_spans_and_evidence() {
    let dsf = fixture_path("audio_test/dsd64_51.dsf");
    let dsf_reader =
        StrictReader::open_file(OpenFile::open_read_only(&dsf).unwrap(), None, 4096).unwrap();
    let (dsf_planes, _) = read_all_dsd(dsf_reader).unwrap();
    assert_eq!(dsf_planes.len(), 6);

    for (name, channels) in [
        ("audio_test/dsd64_51.wv", 6usize),
        ("audio_test/dsd64_mc4.wv", 4usize),
    ] {
        let path = fixture_path(name);
        let reader =
            StrictReader::open_file(OpenFile::open_read_only(&path).unwrap(), None, 333).unwrap();
        let probe = reader.probe().clone();
        assert_eq!(probe.container, ContainerKind::WavPack, "{name}");
        assert_eq!(probe.codec, CodecKind::WavPackDsd, "{name}");
        assert_eq!(probe.sample_format, super::SampleFormat::Dsd, "{name}");
        assert_eq!(probe.sample_rate, 2_822_400, "{name}");
        assert_eq!(probe.channels, channels as u16, "{name}");
        assert_eq!(probe.bits_per_sample, 1, "{name}");
        assert_eq!(probe.total_frames, 32_768, "{name}");
        assert_eq!(
            probe.dsd_observation(),
            Some(super::DsdObservation {
                dsd_multiple: 64,
                channels: channels as u16,
                compression: super::DsdCompression::WavPack,
                spectral_analysis: false,
            }),
            "{name}"
        );
        assert!(
            probe
                .metadata_blocks
                .iter()
                .any(|block| block == "multichannel_info"),
            "{name}"
        );
        let (whole, chunks) = read_all_dsd(reader).unwrap();
        assert_eq!(whole.len(), channels, "{name}");
        assert!(whole.iter().all(|plane| plane.len() == 32_768), "{name}");
        assert_eq!(chunks, (32_768usize).div_ceil(333), "{name}");
        if name.ends_with("dsd64_51.wv") {
            assert_eq!(whole, dsf_planes, "WavPack and DSF 5.1 bits must match");
        }

        let report =
            super::analyze_file(&path, None, &CancelFlag::new(), StreamLimits::default()).unwrap();
        assert_eq!(report.container, ContainerKind::WavPack, "{name}");
        assert_eq!(report.source_frames, 32_768, "{name}");
        assert!(report.channels.is_empty(), "{name}");
        assert_eq!(
            report.dsd,
            Some(super::DsdObservation {
                dsd_multiple: 64,
                channels: channels as u16,
                compression: super::DsdCompression::WavPack,
                spectral_analysis: false,
            }),
            "{name}"
        );
        let quick =
            super::analyze_file_quick(&path, None, &CancelFlag::new(), StreamLimits::default())
                .unwrap();
        assert_eq!(quick.dsd, report.dsd, "{name}");

        let (start_ms, end_ms) = (1u64, 3u64);
        let start = crate::decode::ms_to_frames(start_ms, 2_822_400) as usize;
        let end = crate::decode::ms_to_frames(end_ms, 2_822_400) as usize;
        for mode in [FlacSpanMode::FullFile, FlacSpanMode::SeekSpan] {
            let reader = StrictReader::open_file_with_flac_span_mode(
                OpenFile::open_read_only(&path).unwrap(),
                Some((start_ms, end_ms)),
                257,
                mode,
            )
            .unwrap();
            assert_eq!(reader.probe().source_frames, (end - start) as u64);
            let (span, _) = read_all_dsd(reader).unwrap();
            assert_eq!(span.len(), channels, "{name}");
            for (channel, plane) in span.iter().enumerate() {
                assert_eq!(
                    plane,
                    &whole[channel][start..end],
                    "{name} channel {channel} {mode:?}"
                );
            }
        }
    }
}

#[test]
fn dsd_dst_matches_reference_bits_and_supports_spans() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/corpus/dff/fate-dst");
    let reader =
        StrictReader::open_file(OpenFile::open_read_only(&path).unwrap(), None, 4_096).unwrap();
    let probe = reader.probe().clone();
    assert_eq!(probe.container, ContainerKind::Dff);
    assert_eq!(probe.codec, CodecKind::DsdDst);
    assert_eq!(probe.sample_format, super::SampleFormat::Dsd);
    assert_eq!(probe.sample_rate, 2_822_400);
    assert_eq!(probe.channels, 2);
    assert_eq!(probe.bits_per_sample, 1);
    assert_eq!(probe.total_frames, 10 * 37_632);
    assert_eq!(probe.source_frames, probe.total_frames);
    assert_eq!(
        probe.dsd_observation(),
        Some(super::DsdObservation {
            dsd_multiple: 64,
            channels: 2,
            compression: super::DsdCompression::Dst,
            spectral_analysis: false,
        })
    );
    assert!(probe.metadata_blocks.iter().any(|block| block == "FRTE"));
    assert!(
        probe
            .metadata_blocks
            .iter()
            .any(|block| block == "DSTF x10")
    );

    let rate = probe.sample_rate;
    let total_bits = probe.total_frames as usize;
    let (whole, _) = read_all_dsd(reader).unwrap();
    assert_eq!(whole.len(), 2);
    assert_eq!(whole[0].len(), total_bits);
    assert_eq!(whole[1].len(), total_bits);
    assert_eq!(dsd_interleaved_fnv(&whole), 0x2131_2de5_94ef_8567);

    for (start_ms, end_ms) in [(1u64, 29u64), (20, 40)] {
        let start = crate::decode::ms_to_frames(start_ms, rate) as usize;
        let end = crate::decode::ms_to_frames(end_ms, rate) as usize;
        for mode in [FlacSpanMode::FullFile, FlacSpanMode::SeekSpan] {
            let reader = StrictReader::open_file_with_flac_span_mode(
                OpenFile::open_read_only(&path).unwrap(),
                Some((start_ms, end_ms)),
                1_000,
                mode,
            )
            .unwrap();
            assert_eq!(reader.probe().source_frames, (end - start) as u64);
            let (decoded, _) = read_all_dsd(reader).unwrap();
            assert_eq!(
                decoded[0],
                whole[0][start..end],
                "{mode:?} span {start_ms}..{end_ms}"
            );
            assert_eq!(
                decoded[1],
                whole[1][start..end],
                "{mode:?} span {start_ms}..{end_ms}"
            );
        }
    }
}

#[test]
fn dsd_dst_fullfile_validates_tail_while_seekspan_stops_at_span_end() {
    let temp = TempDir::new("dst-tail");
    let rate = 2_822_400u32;
    let frame_bits = (rate / 75) as usize;
    let planes = dsd_bits(2, frame_bits, 17);
    let bytes_per_channel = frame_bits / 8;
    let mut raw_frame = vec![0u8; 1 + bytes_per_channel * 2];
    for byte_index in 0..bytes_per_channel {
        for (channel, plane) in planes.iter().enumerate() {
            raw_frame[1 + byte_index * 2 + channel] =
                bits_to_byte(&plane[byte_index * 8..byte_index * 8 + 8]);
        }
    }
    let mut dst_payload = dff_chunk_bytes(b"FRTE", &[0, 0, 0, 2, 0, 75]);
    dst_payload.extend(dff_chunk_bytes(b"DSTF", &raw_frame));
    dst_payload.extend(dff_chunk_bytes(b"DSTF", &[0]));
    let bytes = build_dff_chunks(&[
        (b"FVER", 0x0105_0000u32.to_be_bytes().to_vec()),
        (b"PROP", dff_prop_payload(rate, 2, Some(b"DST "))),
        (b"DST ", dst_payload),
    ]);
    let path = temp.path().join("tail-corrupt.dff");
    fs::write(&path, &bytes).unwrap();

    let full_reader = StrictReader::open_file_with_flac_span_mode(
        OpenFile::open_read_only(&path).unwrap(),
        Some((0, 5)),
        1_000,
        FlacSpanMode::FullFile,
    )
    .unwrap();
    assert_eq!(
        read_all_dsd(full_reader).unwrap_err().code(),
        ErrorCode::DecodeFailed
    );

    let seek_reader = StrictReader::open_file_with_flac_span_mode(
        OpenFile::open_read_only(&path).unwrap(),
        Some((0, 5)),
        1_000,
        FlacSpanMode::SeekSpan,
    )
    .unwrap();
    let end = crate::decode::ms_to_frames(5, rate) as usize;
    assert_eq!(seek_reader.probe().source_frames, end as u64);
    let (decoded, _) = read_all_dsd(seek_reader).unwrap();
    assert_eq!(decoded[0], planes[0][..end]);
    assert_eq!(decoded[1], planes[1][..end]);
}

#[test]
fn dsd_evidence_is_bitstream_only_quick_cue_and_job() {
    use crate::api::dto::{
        AudioTestAnalyzeRequest, AudioTestEntryStatus, AudioTestMode, AudioTestScope,
    };
    use crate::db::Db;
    use crate::model::Track;

    let temp = TempDir::new("dsd-evidence");
    let plans = dsd_bits(2, 56_448, 7);
    let media = temp.path().join("tone.dsf");
    fs::write(&media, build_dsf(2, 2_822_400, 4_096, &plans)).unwrap();

    let full =
        super::evidence::analyze_file(&media, None, &CancelFlag::new(), StreamLimits::default())
            .unwrap();
    assert_eq!(full.container, ContainerKind::Dsf);
    assert_eq!(full.sample_format, super::SampleFormat::Dsd);
    assert!(!full.lossy);
    assert_eq!(full.sample_rate, 2_822_400);
    assert_eq!(full.bits_per_sample, 1);
    assert_eq!(full.source_frames, 56_448);
    assert!(full.channels.is_empty());
    assert!(!full.insufficient);
    assert_eq!(full.coverage, None);
    assert_eq!(
        full.dsd,
        Some(super::DsdObservation {
            dsd_multiple: 64,
            channels: 2,
            compression: super::DsdCompression::Raw,
            spectral_analysis: false,
        })
    );

    let quick = super::evidence::analyze_file_quick(
        &media,
        None,
        &CancelFlag::new(),
        StreamLimits::default(),
    )
    .unwrap();
    assert_eq!(quick.dsd, full.dsd);
    assert!(quick.channels.is_empty());
    let coverage = quick.coverage.as_ref().expect("quick coverage");
    assert_eq!(coverage.source_ms, 20);
    assert_eq!(coverage.sampled_ms, 20);
    assert_eq!(coverage.sampled_segments, 1);
    assert_eq!(coverage.analyzed_frames, 56_448);
    assert_eq!(coverage.coverage_fraction, 1.0);
    assert_eq!(coverage.effective_seconds, 0.0);
    assert_eq!(coverage.silence_fraction, 0.0);
    assert_eq!(
        coverage.ranges,
        vec![super::SampledRange {
            start_ms: 0,
            end_ms: 20
        }]
    );

    let quick_span = super::evidence::analyze_file_quick(
        &media,
        Some((5, 15)),
        &CancelFlag::new(),
        StreamLimits::default(),
    )
    .unwrap();
    let span_coverage = quick_span.coverage.as_ref().expect("quick span coverage");
    assert_eq!(span_coverage.source_ms, 10);
    assert_eq!(span_coverage.sampled_ms, 10);
    assert_eq!(
        span_coverage.analyzed_frames,
        crate::decode::ms_to_frames(15, 2_822_400) - crate::decode::ms_to_frames(5, 2_822_400)
    );
    assert_eq!(span_coverage.ranges[0].start_ms, 0);
    assert_eq!(span_coverage.ranges[0].end_ms, 10);
    assert_eq!(quick_span.dsd, full.dsd);

    // CUE span uses exact 1-bit frame mapping for DSF and isolates adjacent spans.
    let (whole, _) = read_all_dsd(StrictReader::open(&media).unwrap()).unwrap();
    let root = temp.path().to_path_buf();
    for (index, (start_ms, end_ms)) in [(0u64, 5u64), (5, 10), (10, 20)].into_iter().enumerate() {
        let track = Track {
            path: format!("{}#cue{}", media.to_string_lossy(), index + 1),
            media_path: Some(media.to_string_lossy().into_owned()),
            cue_start_ms: Some(start_ms),
            cue_end_ms: Some(end_ms),
            ..Track::default()
        };
        let source = resolve_track(&track, std::slice::from_ref(&root)).unwrap();
        let reader = source.open_strict_with_chunk_frames(512).unwrap();
        let start = crate::decode::ms_to_frames(start_ms, 2_822_400) as usize;
        let end = crate::decode::ms_to_frames(end_ms, 2_822_400) as usize;
        assert_eq!(reader.probe().source_frames, (end - start) as u64);
        let (decoded, _) = read_all_dsd(reader).unwrap();
        assert_eq!(decoded[0], whole[0][start..end]);
        assert_eq!(decoded[1], whole[1][start..end]);
    }

    // Job integration reports DSD as Ok with bitstream-only evidence.
    let db = std::sync::Arc::new(Db::open(&temp.path().join("library.db")).unwrap());
    let media_string = media.to_string_lossy().into_owned();
    db.upsert_track(&Track {
        path: media_string.clone(),
        title: "DSD".into(),
        sample_rate: Some(2_822_400),
        channels: Some(2),
        size: fs::metadata(&media).unwrap().len(),
        ..Track::default()
    })
    .unwrap();
    let job = super::AudioTestJob::new();
    let request = AudioTestAnalyzeRequest {
        scope: AudioTestScope::Paths,
        mode: AudioTestMode::Full,
        paths: vec![media_string.clone()],
    };
    assert!(job.start(db, vec![temp.path().to_path_buf()], request));
    let status = wait_for_audio_test_job(&job);
    assert_eq!(status.last_error, None, "{status:?}");
    assert_eq!(status.analyzed, 1);
    assert_eq!(status.skipped, 0);
    assert_eq!(status.errors, 0);
    let page = job
        .result(status.report_id.as_deref().unwrap(), 0, 50)
        .unwrap();
    let entry = &page.entries[0];
    assert_eq!(entry.status, AudioTestEntryStatus::Ok);
    let evidence = entry.evidence.as_ref().unwrap();
    assert_eq!(evidence.container, ContainerKind::Dsf);
    assert_eq!(evidence.dsd, full.dsd);
    assert!(evidence.channels.is_empty());
}

#[test]
fn dsd_rejects_malformed_and_unsupported_cases() {
    let temp = TempDir::new("dsd-bad");
    let rate = 2_822_400u32;
    let planes = dsd_bits(2, 6_000, 99);
    let write = |name: &str, bytes: &[u8]| {
        let path = temp.path().join(name);
        fs::write(&path, bytes).unwrap();
        path
    };
    let open_error = |path: &Path| StrictReader::open(path).unwrap_err();
    let dsf = build_dsf(2, rate, 64, &planes);
    let dsf_mut = |name: &str, offset: usize, value: &[u8]| {
        let mut bytes = dsf.clone();
        bytes[offset..offset + value.len()].copy_from_slice(value);
        let path = write(name, &bytes);
        open_error(&path).code()
    };
    assert_eq!(
        dsf_mut("bad-bits.dsf", 60, &8u32.to_le_bytes()),
        ErrorCode::UnsupportedSampleFormat
    );
    assert_eq!(
        dsf_mut("bad-channels.dsf", 52, &6u32.to_le_bytes()),
        ErrorCode::InvalidMetadata
    );
    assert_eq!(
        dsf_mut("bad-channel-type.dsf", 48, &0u32.to_le_bytes()),
        ErrorCode::InvalidMetadata
    );
    assert_eq!(
        dsf_mut("bad-rate.dsf", 56, &12_345u32.to_le_bytes()),
        ErrorCode::UnsupportedSampleRate
    );
    assert_eq!(
        dsf_mut("zero-samples.dsf", 64, &0u64.to_le_bytes()),
        ErrorCode::InvalidMetadata
    );
    assert_eq!(
        dsf_mut("bad-block-align.dsf", 72, &4_095u32.to_le_bytes()),
        ErrorCode::InvalidMetadata
    );
    assert_eq!(
        dsf_mut("huge-block.dsf", 72, &(2u32 << 20).to_le_bytes()),
        ErrorCode::LimitExceeded
    );
    assert_eq!(
        dsf_mut("bad-reserved.dsf", 76, &1u32.to_le_bytes()),
        ErrorCode::InvalidMetadata
    );
    assert_eq!(
        dsf_mut("bad-fmt-size.dsf", 32, &51u64.to_le_bytes()),
        ErrorCode::InvalidMetadata
    );
    assert_eq!(
        dsf_mut("bad-data-size.dsf", 84, &(dsf.len() as u64).to_le_bytes()),
        ErrorCode::InvalidMetadata
    );
    assert_eq!(
        dsf_mut("bad-format-version.dsf", 40, &2u32.to_le_bytes()),
        ErrorCode::InvalidMetadata
    );
    {
        let mut truncated = dsf.clone();
        truncated[12..20].copy_from_slice(&((dsf.len() + 10) as u64).to_le_bytes());
        assert_eq!(
            open_error(&write("declared-too-long.dsf", &truncated)).code(),
            ErrorCode::Truncated
        );
    }
    assert_eq!(
        open_error(&write("truncated.dsf", &dsf[..dsf.len() - 5])).code(),
        ErrorCode::Truncated
    );
    {
        let mut trailing = dsf.clone();
        trailing.extend_from_slice(b"garbage");
        let len = trailing.len() as u64;
        trailing[12..20].copy_from_slice(&len.to_le_bytes());
        assert_eq!(
            open_error(&write("trailing.dsf", &trailing)).code(),
            ErrorCode::InvalidMetadata
        );
    }
    {
        let mut bad_meta = dsf.clone();
        let offset = bad_meta.len() as u64;
        bad_meta.extend_from_slice(b"NOTID3....");
        let len = bad_meta.len() as u64;
        bad_meta[12..20].copy_from_slice(&len.to_le_bytes());
        bad_meta[20..28].copy_from_slice(&offset.to_le_bytes());
        assert_eq!(
            open_error(&write("bad-metadata.dsf", &bad_meta)).code(),
            ErrorCode::InvalidMetadata
        );
    }
    {
        let mut bad_meta = dsf.clone();
        let offset = bad_meta.len() as u64 + 1;
        bad_meta.extend_from_slice(b"xID3\x04\x00\x00\x00\x00\x00\x00");
        let len = bad_meta.len() as u64;
        bad_meta[12..20].copy_from_slice(&len.to_le_bytes());
        bad_meta[20..28].copy_from_slice(&offset.to_le_bytes());
        assert_eq!(
            open_error(&write("gap-metadata.dsf", &bad_meta)).code(),
            ErrorCode::InvalidMetadata
        );
    }

    let dff = build_dff_raw(2, rate, &planes);
    let dff_mut = |name: &str, mutate: &dyn Fn(&mut Vec<u8>)| {
        let mut bytes = dff.clone();
        mutate(&mut bytes);
        let path = write(name, &bytes);
        open_error(&path).code()
    };
    assert_eq!(
        dff_mut("missing-prop.dff", &|bytes| {
            let position = find_bytes(bytes, b"PROP", 16);
            bytes[position..position + 4].copy_from_slice(b"XXXX");
        }),
        ErrorCode::InvalidMetadata
    );
    assert_eq!(
        dff_mut("bad-compression.dff", &|bytes| {
            let position = find_bytes(bytes, b"CMPR", 16);
            bytes[position + 12..position + 16].copy_from_slice(b"ABC ");
        }),
        ErrorCode::UnsupportedCodec
    );
    assert_eq!(
        dff_mut("bad-rate.dff", &|bytes| {
            let position = find_bytes(bytes, b"FS  ", 16);
            bytes[position + 12..position + 16].copy_from_slice(&12_345u32.to_be_bytes());
        }),
        ErrorCode::UnsupportedSampleRate
    );
    assert_eq!(
        dff_mut("bad-channels.dff", &|bytes| {
            let position = find_bytes(bytes, b"CHNL", 16);
            bytes[position + 12..position + 14].copy_from_slice(&9u16.to_be_bytes());
        }),
        ErrorCode::UnsupportedSampleFormat
    );
    assert_eq!(
        dff_mut("bad-channel-id.dff", &|bytes| {
            let position = find_bytes(bytes, b"CHNL", 16);
            bytes[position + 14..position + 18].copy_from_slice(b"XXXX");
        }),
        ErrorCode::InvalidMetadata
    );
    assert_eq!(
        dff_mut("duplicate-channel-id.dff", &|bytes| {
            let position = find_bytes(bytes, b"CHNL", 16);
            bytes[position + 18..position + 22].copy_from_slice(b"SLFT");
        }),
        ErrorCode::InvalidMetadata
    );
    assert_eq!(
        dff_mut("overflow-chunk.dff", &|bytes| {
            let position = bytes
                .windows(4)
                .rposition(|window| window == b"DSD ")
                .expect("DSD chunk");
            bytes[position + 4..position + 12].copy_from_slice(&u64::MAX.to_be_bytes());
        }),
        ErrorCode::LimitExceeded
    );
    assert_eq!(
        open_error(&write("truncated.dff", &dff[..dff.len() - 1])).code(),
        ErrorCode::Truncated
    );
    let mut trailing = dff.clone();
    trailing.push(0);
    assert_eq!(
        open_error(&write("trailing.dff", &trailing)).code(),
        ErrorCode::InvalidMetadata
    );

    let prop_raw = dff_prop_payload(rate, 2, Some(b"DSD "));
    let prop_dst = dff_prop_payload(rate, 2, Some(b"DST "));
    let fver = 0x0105_0000u32.to_be_bytes().to_vec();
    assert_eq!(
        open_error(&write(
            "dst-without-chunk.dff",
            &build_dff_chunks(&[(b"FVER", fver.clone()), (b"PROP", prop_dst.clone()),])
        ))
        .code(),
        ErrorCode::InvalidMetadata
    );
    assert_eq!(
        open_error(&write(
            "raw-misaligned.dff",
            &build_dff_chunks(&[
                (b"FVER", fver.clone()),
                (b"PROP", prop_raw.clone()),
                (b"DSD ", vec![0, 1, 2]),
            ])
        ))
        .code(),
        ErrorCode::InvalidMetadata
    );
    assert_eq!(
        open_error(&write(
            "duplicate-dsd.dff",
            &build_dff_chunks(&[
                (b"FVER", fver.clone()),
                (b"PROP", prop_raw.clone()),
                (b"DSD ", vec![0, 1, 2, 3]),
                (b"DSD ", vec![0, 1, 2, 3]),
            ])
        ))
        .code(),
        ErrorCode::InvalidMetadata
    );
    assert_eq!(
        open_error(&write(
            "duplicate-prop.dff",
            &build_dff_chunks(&[
                (b"FVER", fver.clone()),
                (b"PROP", prop_raw.clone()),
                (b"PROP", prop_raw),
                (b"DSD ", vec![0, 1, 2, 3]),
            ])
        ))
        .code(),
        ErrorCode::InvalidMetadata
    );

    let fate =
        fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/corpus/dff/fate-dst"))
            .unwrap();
    let mut bad_count = fate.clone();
    let frte = find_bytes(&bad_count, b"FRTE", 16);
    bad_count[frte + 12..frte + 16].copy_from_slice(&99u32.to_be_bytes());
    assert_eq!(
        open_error(&write("dst-count-mismatch.dff", &bad_count)).code(),
        ErrorCode::InvalidMetadata
    );

    let bad_dst_payload = {
        let mut payload = dff_chunk_bytes(b"FRTE", &[0, 0, 0, 1, 0, 75]);
        payload.extend(dff_chunk_bytes(b"DSTF", &[0]));
        payload
    };
    let bad_dst = build_dff_chunks(&[
        (b"FVER", fver),
        (b"PROP", prop_dst),
        (b"DST ", bad_dst_payload),
    ]);
    let bad_dst_path = write("dst-corrupt-frame.dff", &bad_dst);
    let reader = StrictReader::open(&bad_dst_path).unwrap();
    assert_eq!(
        read_all_dsd(reader).unwrap_err().code(),
        ErrorCode::DecodeFailed
    );
}

#[test]
fn lossy_quick_single_pass_matches_streaming_reference() {
    let temp = TempDir::new("lossy-quick-single-pass");
    for name in ["song_mp3_128.mp3", "song_aac_128.m4a", "song_opus_128.opus"] {
        let path = lossy_fixture_path(name);
        let single = super::evidence::analyze_file_quick(
            &path,
            None,
            &CancelFlag::new(),
            StreamLimits::default(),
        )
        .unwrap();
        let reference = super::evidence::analyze_file_quick_streaming_reference(
            &path,
            None,
            &CancelFlag::new(),
            StreamLimits::default(),
        )
        .unwrap();
        assert_eq!(single, reference, "{name} single-range quick");
        assert!(single.lossy);
        assert!(single.coverage.is_some());
    }
    let mp3 = lossy_fixture_path("song_mp3_128.mp3");
    let single = super::evidence::analyze_file_quick(
        &mp3,
        Some((1_000, 7_000)),
        &CancelFlag::new(),
        StreamLimits::default(),
    )
    .unwrap();
    let reference = super::evidence::analyze_file_quick_streaming_reference(
        &mp3,
        Some((1_000, 7_000)),
        &CancelFlag::new(),
        StreamLimits::default(),
    )
    .unwrap();
    assert_eq!(single, reference, "CUE-span lossy quick");
    assert_eq!(single.source_frames, 44_100 * 6);

    let base = fs::read(lossy_fixture_path("song_opus_128.opus")).unwrap();
    let long_path = temp.path().join("long.opus");
    fs::write(&long_path, build_long_opus(&base, 6)).unwrap();
    let single = super::evidence::analyze_file_quick(
        &long_path,
        None,
        &CancelFlag::new(),
        StreamLimits::default(),
    )
    .unwrap();
    let reference = super::evidence::analyze_file_quick_streaming_reference(
        &long_path,
        None,
        &CancelFlag::new(),
        StreamLimits::default(),
    )
    .unwrap();
    let coverage = single.coverage.as_ref().expect("long quick coverage");
    assert_eq!(coverage.sampled_segments, 12);
    assert_eq!(coverage.sampled_ms, 12 * 4_000);
    assert_eq!(coverage.ranges.len(), 12);
    assert!(coverage.ranges[0].start_ms == 0);
    assert!(coverage.ranges[11].end_ms > 48_000);
    assert_eq!(
        single, reference,
        "multi-range lossy quick must match streaming"
    );
}

#[test]
fn fuzz_corpus_audio_test_is_handled_without_panics() {
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/corpus/audio_test");
    let entries = fs::read_dir(&corpus).expect("audio_test fuzz corpus exists");
    let mut count = 0usize;
    for entry in entries {
        let entry = entry.unwrap();
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        count += 1;
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let result = (|| -> super::Result<()> {
            let mut reader = StrictReader::open_file(OpenFile::open_read_only(&path)?, None, 4096)?;
            for _ in 0..64 {
                if reader.next_chunk()?.is_none() {
                    break;
                }
            }
            Ok(())
        })();
        if name.contains("valid") {
            assert!(result.is_ok(), "{name}: {result:?}");
        }
        let _ = StrictReader::open_file_with_flac_span_mode(
            OpenFile::open_read_only(&path).unwrap(),
            Some((0, 1)),
            4096,
            FlacSpanMode::SeekSpan,
        )
        .and_then(|mut reader| {
            for _ in 0..8 {
                if reader.next_chunk()?.is_none() {
                    break;
                }
            }
            Ok(())
        });
    }
    assert!(count >= 5, "expected tracked corpus seeds, got {count}");
}

fn linux_status_kib(key: &str) -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let status = fs::read_to_string("/proc/self/status").ok()?;
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix(key) {
                return rest
                    .split_whitespace()
                    .next()
                    .and_then(|value| value.parse().ok());
            }
        }
        None
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = key;
        None
    }
}

#[test]
#[ignore = "requires V1VID_AUDIO_TEST_LONG_FLAC generated by scripts/audio_test_proto/p3_long_stress.py"]
fn long_file_flac_stream_cancel_stress() {
    let path = std::env::var_os("V1VID_AUDIO_TEST_LONG_FLAC")
        .map(PathBuf::from)
        .expect("set V1VID_AUDIO_TEST_LONG_FLAC to a long strict FLAC sample");
    let hwm_before = linux_status_kib("VmHWM:").unwrap_or(0);

    let mut reader =
        StrictReader::open_file(OpenFile::open_read_only(&path).unwrap(), None, 16_384).unwrap();
    let source_frames = reader.probe().source_frames;
    let sample_rate = reader.probe().sample_rate;
    let before_hash = reader.file().sha256().unwrap();
    let started = Instant::now();
    let stats = stream_chunks(
        &mut reader,
        &CancelFlag::new(),
        StreamLimits::default(),
        |_| Ok(()),
    )
    .unwrap();
    let full_elapsed = started.elapsed();
    assert_eq!(stats.source_frames, source_frames);
    assert_eq!(stats.frames_read, source_frames);
    verify_file_unchanged(&reader, &before_hash).unwrap();
    let hwm_after = linux_status_kib("VmHWM:").unwrap_or(0);
    if hwm_before > 0 && hwm_after > 0 {
        assert!(
            hwm_after.saturating_sub(hwm_before) <= 128 * 1024,
            "RSS grew by {} KiB",
            hwm_after.saturating_sub(hwm_before)
        );
    }

    let span_start_ms = (source_frames * 900) / u64::from(sample_rate);
    let span_end_ms = span_start_ms + 500;
    let mut span_reader = StrictReader::open_file_with_flac_span_mode(
        OpenFile::open_read_only(&path).unwrap(),
        Some((span_start_ms, span_end_ms)),
        16_384,
        FlacSpanMode::SeekSpan,
    )
    .unwrap();
    let span_frames = span_reader.probe().source_frames;
    let span_started = Instant::now();
    let span_stats = stream_chunks(
        &mut span_reader,
        &CancelFlag::new(),
        StreamLimits::default(),
        |_| Ok(()),
    )
    .unwrap();
    let span_elapsed = span_started.elapsed();
    assert_eq!(span_stats.frames_read, span_frames);
    assert!(
        span_elapsed < full_elapsed,
        "seek span {span_elapsed:?} was not faster than full {full_elapsed:?}"
    );

    let cancel_flag = CancelFlag::new();
    let cancel_flag_for_thread = cancel_flag.clone();
    let cancelled_at = std::sync::Arc::new(std::sync::Mutex::new(None));
    let cancelled_at_for_thread = cancelled_at.clone();
    let thread = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(25));
        let now = Instant::now();
        cancel_flag_for_thread.cancel();
        *cancelled_at_for_thread.lock().unwrap() = Some(now);
    });
    let mut cancel_reader =
        StrictReader::open_file(OpenFile::open_read_only(&path).unwrap(), None, 16_384).unwrap();
    let cancelled = stream_chunks(
        &mut cancel_reader,
        &cancel_flag,
        StreamLimits::default(),
        |_| Ok(()),
    );
    thread.join().unwrap();
    let error = cancelled.unwrap_err();
    assert_eq!(error.code(), ErrorCode::Cancelled);
    let cancel_latency = cancelled_at
        .lock()
        .unwrap()
        .map(|when| when.elapsed())
        .unwrap_or_default();
    assert!(
        cancel_latency < Duration::from_secs(2),
        "cancel latency {cancel_latency:?}"
    );
    verify_file_unchanged(&cancel_reader, &before_hash).unwrap();

    println!(
        "P3_LONG_STRESS frames={source_frames} rate={sample_rate} chunks={} full_ms={} hwm_delta_kib={} span_frames={span_frames} span_ms={} cancel_latency_ms={}",
        stats.chunks,
        full_elapsed.as_millis(),
        hwm_after.saturating_sub(hwm_before),
        span_elapsed.as_millis(),
        cancel_latency.as_millis()
    );
}

#[test]
#[ignore = "requires V1VID_AUDIO_TEST_LONG_WAVPACK generated by scripts/audio_test_proto/p3_long_stress.py --format wavpack"]
fn long_file_wavpack_stream_cancel_stress() {
    let path = std::env::var_os("V1VID_AUDIO_TEST_LONG_WAVPACK")
        .map(PathBuf::from)
        .expect("set V1VID_AUDIO_TEST_LONG_WAVPACK to a long strict WavPack sample");
    let hwm_before = linux_status_kib("VmHWM:").unwrap_or(0);

    let mut reader =
        StrictReader::open_file(OpenFile::open_read_only(&path).unwrap(), None, 16_384).unwrap();
    assert_eq!(reader.probe().container, ContainerKind::WavPack);
    let source_frames = reader.probe().source_frames;
    let sample_rate = reader.probe().sample_rate;
    let before_hash = reader.file().sha256().unwrap();
    let started = Instant::now();
    let stats = stream_chunks(
        &mut reader,
        &CancelFlag::new(),
        StreamLimits::default(),
        |_| Ok(()),
    )
    .unwrap();
    let full_elapsed = started.elapsed();
    assert_eq!(stats.source_frames, source_frames);
    assert_eq!(stats.frames_read, source_frames);
    verify_file_unchanged(&reader, &before_hash).unwrap();
    let hwm_after = linux_status_kib("VmHWM:").unwrap_or(0);
    if hwm_before > 0 && hwm_after > 0 {
        assert!(
            hwm_after.saturating_sub(hwm_before) <= 128 * 1024,
            "RSS grew by {} KiB",
            hwm_after.saturating_sub(hwm_before)
        );
    }

    let span_start_ms = (source_frames * 900) / u64::from(sample_rate);
    let span_end_ms = span_start_ms + 500;
    let mut span_reader = StrictReader::open_file_with_flac_span_mode(
        OpenFile::open_read_only(&path).unwrap(),
        Some((span_start_ms, span_end_ms)),
        16_384,
        FlacSpanMode::SeekSpan,
    )
    .unwrap();
    let span_frames = span_reader.probe().source_frames;
    let span_started = Instant::now();
    let span_stats = stream_chunks(
        &mut span_reader,
        &CancelFlag::new(),
        StreamLimits::default(),
        |_| Ok(()),
    )
    .unwrap();
    let span_elapsed = span_started.elapsed();
    assert_eq!(span_stats.frames_read, span_frames);
    assert!(
        span_elapsed < full_elapsed,
        "seek span {span_elapsed:?} was not faster than full {full_elapsed:?}"
    );

    let cancel_flag = CancelFlag::new();
    let cancel_flag_for_thread = cancel_flag.clone();
    let cancelled_at = std::sync::Arc::new(std::sync::Mutex::new(None));
    let cancelled_at_for_thread = cancelled_at.clone();
    let thread = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(25));
        let now = Instant::now();
        cancel_flag_for_thread.cancel();
        *cancelled_at_for_thread.lock().unwrap() = Some(now);
    });
    let mut cancel_reader =
        StrictReader::open_file(OpenFile::open_read_only(&path).unwrap(), None, 16_384).unwrap();
    let cancelled = stream_chunks(
        &mut cancel_reader,
        &cancel_flag,
        StreamLimits::default(),
        |_| Ok(()),
    );
    thread.join().unwrap();
    let error = cancelled.unwrap_err();
    assert_eq!(error.code(), ErrorCode::Cancelled);
    let cancel_latency = cancelled_at
        .lock()
        .unwrap()
        .map(|when| when.elapsed())
        .unwrap_or_default();
    assert!(
        cancel_latency < Duration::from_secs(2),
        "cancel latency {cancel_latency:?}"
    );
    verify_file_unchanged(&cancel_reader, &before_hash).unwrap();

    println!(
        "P3_LONG_STRESS frames={source_frames} rate={sample_rate} chunks={} full_ms={} hwm_delta_kib={} span_frames={span_frames} span_ms={} cancel_latency_ms={}",
        stats.chunks,
        full_elapsed.as_millis(),
        hwm_after.saturating_sub(hwm_before),
        span_elapsed.as_millis(),
        cancel_latency.as_millis()
    );
}

#[test]
#[ignore = "requires V1VID_AUDIO_TEST_REAL_DIR or V1VID_AUDIO_TEST_REAL_LIST with authorized local FLAC/WAV samples"]
fn p1_real_samples_strict_read() {
    let mut files: Vec<PathBuf> = if let Some(list_path) =
        std::env::var_os("V1VID_AUDIO_TEST_REAL_LIST").map(PathBuf::from)
    {
        fs::read_to_string(&list_path)
            .unwrap()
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(PathBuf::from)
            .collect()
    } else {
        let dir = std::env::var_os("V1VID_AUDIO_TEST_REAL_DIR")
            .map(PathBuf::from)
            .expect("set V1VID_AUDIO_TEST_REAL_DIR or V1VID_AUDIO_TEST_REAL_LIST");
        fs::read_dir(&dir)
            .unwrap()
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                path.is_file()
                    && path
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| {
                            ext.eq_ignore_ascii_case("flac")
                                || ext.eq_ignore_ascii_case("wav")
                                || ext.eq_ignore_ascii_case("wv")
                                || ext.eq_ignore_ascii_case("ape")
                        })
            })
            .collect()
    };
    files.sort();
    assert!(!files.is_empty(), "no real samples configured");
    let mut total_frames = 0u64;
    for path in &files {
        let mut reader =
            StrictReader::open_file(OpenFile::open_read_only(path).unwrap(), None, 16_384).unwrap();
        let container = reader.probe().container;
        assert!(matches!(
            container,
            ContainerKind::Flac | ContainerKind::Wav | ContainerKind::WavPack | ContainerKind::Ape
        ));
        let before_hash = reader.file().sha256().unwrap();
        let spec = (
            reader.probe().sample_rate,
            reader.probe().channels,
            reader.probe().bits_per_sample,
        );
        let stats = stream_chunks(
            &mut reader,
            &CancelFlag::new(),
            StreamLimits::default(),
            |_| Ok(()),
        )
        .unwrap();
        verify_file_unchanged(&reader, &before_hash).unwrap();
        total_frames += stats.frames_read;
        println!(
            "P1_STRICT file={} container={container:?} rate={} channels={} bits={} frames={}",
            path.file_name().unwrap().to_string_lossy(),
            spec.0,
            spec.1,
            spec.2,
            stats.frames_read
        );
    }
    println!(
        "P1_STRICT_TOTAL files={} frames={total_frames}",
        files.len()
    );
}

#[test]
#[ignore = "requires V1VID_AUDIO_TEST_REAL_LIST with authorized local WavPack samples"]
fn p1_real_wavpack_span_smoke() {
    let list_path = std::env::var_os("V1VID_AUDIO_TEST_REAL_LIST")
        .map(PathBuf::from)
        .expect("set V1VID_AUDIO_TEST_REAL_LIST to a list of .wv files");
    let files: Vec<PathBuf> = fs::read_to_string(&list_path)
        .unwrap()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(PathBuf::from)
        .filter(|path| {
            path.extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("wv"))
        })
        .collect();
    assert!(!files.is_empty(), "no WavPack samples configured");
    for path in &files {
        let probe_reader =
            StrictReader::open_file(OpenFile::open_read_only(path).unwrap(), None, 16_384).unwrap();
        let probe = probe_reader.probe().clone();
        assert_eq!(probe.container, ContainerKind::WavPack);
        assert_eq!(probe.channels, 2);
        assert_eq!(probe.bits_per_sample, 24);
        assert!(probe.total_frames > 100_000_000);
        let before_hash = probe_reader.file().sha256().unwrap();
        drop(probe_reader);

        let start_ms = 60_000u64;
        let end_ms = start_ms + 1_000;
        let mut reader = StrictReader::open_file_with_flac_span_mode(
            OpenFile::open_read_only(path).unwrap(),
            Some((start_ms, end_ms)),
            16_384,
            FlacSpanMode::SeekSpan,
        )
        .unwrap();
        assert_eq!(reader.probe().source_frames, u64::from(probe.sample_rate));
        let stats = stream_chunks(
            &mut reader,
            &CancelFlag::new(),
            StreamLimits::default(),
            |_| Ok(()),
        )
        .unwrap();
        assert_eq!(stats.frames_read, u64::from(probe.sample_rate));
        verify_file_unchanged(&reader, &before_hash).unwrap();
    }
}

fn a1_seed(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut value = *state;
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

fn a1_signed(state: &mut u64) -> f64 {
    let value = a1_seed(state) >> 11;
    (value as f64 / (1u64 << 52) as f64) * 2.0 - 1.0
}

fn a1_quantize(samples: &[f64]) -> Vec<i32> {
    let scale = 8_388_608.0_f64;
    samples
        .iter()
        .map(|&sample| (sample * scale).round().clamp(-scale, scale - 1.0) as i32)
        .collect()
}

fn a1_band_limited_noise(
    frames: usize,
    rate: u32,
    low_hz: f64,
    high_hz: f64,
    seed: u64,
) -> Vec<i32> {
    use realfft::RealFftPlanner;
    use realfft::num_complex::Complex64;

    assert!(frames.is_power_of_two());
    let mut planner = RealFftPlanner::<f64>::new();
    let c2r = planner.plan_fft_inverse(frames);
    let mut spectrum = c2r.make_input_vec();
    let df = f64::from(rate) / frames as f64;
    let mut state = seed;
    for (bin, value) in spectrum.iter_mut().enumerate() {
        let frequency = bin as f64 * df;
        if frequency >= low_hz && frequency < high_hz {
            *value = Complex64::new(a1_signed(&mut state), a1_signed(&mut state));
        }
    }
    let mut scratch = c2r.make_scratch_vec();
    let mut output = c2r.make_output_vec();
    c2r.process_with_scratch(&mut spectrum, &mut output, &mut scratch)
        .unwrap();
    let peak = output.iter().map(|value| value.abs()).fold(0.0, f64::max);
    if peak > 0.0 {
        for sample in &mut output {
            *sample = *sample / peak * 0.5;
        }
    }
    a1_quantize(&output)
}

fn a1_white_noise(frames: usize, amplitude: f64, seed: u64) -> Vec<i32> {
    let mut state = seed;
    let samples: Vec<f64> = (0..frames)
        .map(|_| a1_signed(&mut state) * amplitude)
        .collect();
    a1_quantize(&samples)
}

#[test]
fn a1_fullband_noise_has_no_cliff_or_false_evidence() {
    let temp = TempDir::new("a1-fullband");
    let path = temp.path().join("fullband.wav");
    write_wav(&path, 1, 96_000, 24, &[a1_white_noise(262_144, 0.1, 7)]);
    let report =
        super::analyze_file(&path, None, &CancelFlag::new(), StreamLimits::default()).unwrap();
    assert_eq!(report.analyzer, super::ANALYZER_NAME);
    assert_eq!(report.sample_rate, 96_000);
    assert_eq!(report.source_frames, 262_144);
    assert_eq!(report.channels.len(), 1);
    assert!(!report.insufficient);
    let channel = &report.channels[0];
    assert!(!channel.insufficient);
    assert!(channel.active_seconds > 2.0);
    assert!(channel.excitation_fraction > 0.03);
    assert!(channel.band_limit_cliffs.is_empty());
    assert!(channel.mirror_images.is_empty());
    assert!(!channel.fixed_conversion_tones.present);
    assert!(channel.ultrasonic_content.above_24khz_flatness.is_some());
    assert!(channel.ultrasonic_content.above_24khz_rms_dbfs > -100.0);
    assert_eq!(
        channel.spectrum_curve_dbfs.len(),
        super::SPECTRUM_CURVE_POINTS
    );
    assert!(
        channel
            .spectrum_curve_dbfs
            .iter()
            .all(|level| level.is_finite())
    );
    assert!(
        channel
            .spectrum_curve_dbfs
            .iter()
            .any(|&level| level > -120.0)
    );
}

#[test]
fn a1_band_limit_cliff_is_separate_evidence() {
    let temp = TempDir::new("a1-cliff");
    let path = temp.path().join("cliff.wav");
    write_wav(
        &path,
        1,
        96_000,
        24,
        &[a1_band_limited_noise(262_144, 96_000, 100.0, 22_000.0, 11)],
    );
    let report =
        super::analyze_file(&path, None, &CancelFlag::new(), StreamLimits::default()).unwrap();
    assert!(!report.insufficient);
    let channel = &report.channels[0];
    assert!(!channel.insufficient);
    assert!(!channel.band_limit_cliffs.is_empty());
    let cliff = &channel.band_limit_cliffs[0];
    assert!(cliff.frequency_hz > 18_000.0 && cliff.frequency_hz < 30_000.0);
    assert!(cliff.drop_db >= super::evidence::CLIFF_MIN_DROP_DB);
    assert!(cliff.slope_db_per_octave >= super::evidence::CLIFF_MIN_SLOPE_DB_PER_OCTAVE);
    assert!(cliff.source_rate_candidates.contains(&48_000));
    assert!(!cliff.non_standard);
    assert!(channel.mirror_images.is_empty());
    assert!(!channel.fixed_conversion_tones.present);
}

#[test]
fn a1_linear_interpolation_mirror_is_reported() {
    let temp = TempDir::new("a1-mirror");
    let path = temp.path().join("mirror.wav");
    let source_frames = 131_072usize;
    let source = a1_band_limited_noise(source_frames, 48_000, 100.0, 20_000.0, 13);
    let scale = 8_388_608.0_f64;
    let normalized: Vec<f64> = source
        .iter()
        .map(|&value| f64::from(value) / scale)
        .collect();
    let output_frames = source_frames * 2;
    let mut output = Vec::with_capacity(output_frames);
    for index in 0..output_frames {
        let value = if index % 2 == 0 {
            normalized[index / 2]
        } else {
            let left = normalized[index / 2];
            let right = normalized.get(index / 2 + 1).copied().unwrap_or(left);
            (left + right) / 2.0
        };
        output.push(value);
    }
    write_wav(&path, 1, 96_000, 24, &[a1_quantize(&output)]);
    let report =
        super::analyze_file(&path, None, &CancelFlag::new(), StreamLimits::default()).unwrap();
    assert!(!report.insufficient);
    let channel = &report.channels[0];
    assert!(!channel.insufficient);
    assert!(
        channel
            .mirror_images
            .iter()
            .any(|mirror| mirror.source_rate_hz == 48_000
                && mirror.correlation >= super::evidence::MIRROR_MIN_CORRELATION)
    );
}

#[test]
fn a1_fixed_conversion_tones_are_reported_without_cliffs() {
    let temp = TempDir::new("a1-tones");
    let path = temp.path().join("tones.wav");
    let rate = 192_000u32;
    let frames = 422_400usize;
    let mut state = 17u64;
    let mut samples = Vec::with_capacity(frames);
    for index in 0..frames {
        let time = index as f64 / f64::from(rate);
        let noise = a1_signed(&mut state) * 0.01;
        let tone_48k = 0.02 * (2.0 * std::f64::consts::PI * 48_000.0 * time).sin();
        let tone_72k = 0.02 * (2.0 * std::f64::consts::PI * 72_000.0 * time).sin();
        samples.push(noise + tone_48k + tone_72k);
    }
    write_wav(&path, 1, rate, 24, &[a1_quantize(&samples)]);
    let report =
        super::analyze_file(&path, None, &CancelFlag::new(), StreamLimits::default()).unwrap();
    assert!(!report.insufficient);
    let channel = &report.channels[0];
    assert!(!channel.insufficient);
    assert!(channel.fixed_conversion_tones.present);
    assert_eq!(channel.fixed_conversion_tones.tones.len(), 2);
    assert!(
        channel
            .fixed_conversion_tones
            .tones
            .iter()
            .all(|tone| tone.present
                && tone.prominence_db >= super::evidence::TONE_MIN_PROMINENCE_DB)
    );
    assert!(channel.band_limit_cliffs.is_empty());
}

#[test]
fn a1_silence_and_short_clips_are_insufficient() {
    let temp = TempDir::new("a1-insufficient");
    let silence_path = temp.path().join("silence.wav");
    write_wav(&silence_path, 1, 96_000, 24, &[vec![0i32; 262_144]]);
    let silence = super::analyze_file(
        &silence_path,
        None,
        &CancelFlag::new(),
        StreamLimits::default(),
    )
    .unwrap();
    assert!(silence.insufficient);
    assert!(
        silence.channels[0]
            .insufficient_reasons
            .contains(&super::InsufficientReason::ActiveDuration)
    );
    assert!(silence.channels[0].band_limit_cliffs.is_empty());

    let short_path = temp.path().join("short.wav");
    let mut short = a1_band_limited_noise(65_536, 96_000, 100.0, 40_000.0, 19);
    short.truncate(48_000);
    write_wav(&short_path, 1, 96_000, 24, &[short]);
    let report = super::analyze_file(
        &short_path,
        None,
        &CancelFlag::new(),
        StreamLimits::default(),
    )
    .unwrap();
    assert!(report.insufficient);
    assert!(
        report.channels[0]
            .insufficient_reasons
            .contains(&super::InsufficientReason::ActiveDuration)
    );

    // A stream shorter than one FFT window is zero-padded once, matching the
    // Python prototype's active_spectrum padding branch.
    let tiny_path = temp.path().join("tiny.wav");
    let mut tiny = a1_band_limited_noise(8_192, 96_000, 100.0, 40_000.0, 29);
    tiny.truncate(1_000);
    write_wav(&tiny_path, 1, 96_000, 24, &[tiny]);
    let report = super::analyze_file(
        &tiny_path,
        None,
        &CancelFlag::new(),
        StreamLimits::default(),
    )
    .unwrap();
    assert!(report.insufficient);
    let channel = &report.channels[0];
    assert!(channel.active_windows <= 1);
    assert!(channel.active_seconds < 0.2);
}

#[test]
fn a1_analysis_cancel_limits_and_file_unchanged() {
    let temp = TempDir::new("a1-guards");
    let root = temp.path().join("music");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("tone.wav");
    write_wav(&path, 1, 96_000, 24, &[a1_white_noise(262_144, 0.05, 23)]);
    let before_reader = StrictReader::open(&path).unwrap();
    let before_hash = before_reader.file().sha256().unwrap();
    let before_size = before_reader.file().snapshot().size;
    drop(before_reader);

    let report =
        super::analyze_file(&path, None, &CancelFlag::new(), StreamLimits::default()).unwrap();
    assert_eq!(report.source_frames, 262_144);
    let after_reader = StrictReader::open(&path).unwrap();
    let after_hash = after_reader.file().sha256().unwrap();
    assert_eq!(before_hash, after_hash);
    assert_eq!(before_size, after_reader.file().snapshot().size);

    let cancelled = CancelFlag::new();
    cancelled.cancel();
    assert_eq!(
        super::analyze_file(&path, None, &cancelled, StreamLimits::default())
            .unwrap_err()
            .code(),
        ErrorCode::Cancelled
    );
    let limited = super::analyze_file(
        &path,
        None,
        &CancelFlag::new(),
        StreamLimits {
            max_chunks: 1,
            ..StreamLimits::default()
        },
    );
    assert_eq!(limited.unwrap_err().code(), ErrorCode::LimitExceeded);

    let spanned = super::analyze_file(
        &path,
        Some((0, 500)),
        &CancelFlag::new(),
        StreamLimits::default(),
    )
    .unwrap();
    assert_eq!(spanned.source_frames, 48_000);
    assert_eq!(spanned.channels.len(), 1);

    let source = resolve_track(&track_for(&path), &[root]).unwrap();
    let report =
        super::analyze_source(&source, &CancelFlag::new(), StreamLimits::default()).unwrap();
    assert_eq!(report.channels.len(), 1);
    assert_eq!(
        source.file.sha256().unwrap(),
        before_hash,
        "resolved source must stay unchanged"
    );
}

#[test]
#[ignore = "requires V1VID_AUDIO_TEST_LONG_FLAC generated by scripts/audio_test_proto/p3_long_stress.py"]
fn a1_long_file_evidence_stress() {
    let path = std::env::var_os("V1VID_AUDIO_TEST_LONG_FLAC")
        .map(PathBuf::from)
        .expect("set V1VID_AUDIO_TEST_LONG_FLAC to a long strict FLAC sample");
    let before_reader = StrictReader::open(&path).unwrap();
    let before_hash = before_reader.file().sha256().unwrap();
    let source_frames = before_reader.probe().source_frames;
    drop(before_reader);
    let hwm_before = linux_status_kib("VmHWM:").unwrap_or(0);
    let started = Instant::now();
    let report =
        super::analyze_file(&path, None, &CancelFlag::new(), StreamLimits::default()).unwrap();
    let elapsed = started.elapsed();
    let hwm_after = linux_status_kib("VmHWM:").unwrap_or(0);
    let after_reader = StrictReader::open(&path).unwrap();
    assert_eq!(after_reader.file().sha256().unwrap(), before_hash);
    assert_eq!(report.source_frames, source_frames);
    assert_eq!(report.channels.len(), 2);

    let cancel = CancelFlag::new();
    let cancel_handle = cancel.clone();
    let (cancel_time_tx, cancel_time_rx) = std::sync::mpsc::channel();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        cancel_handle.cancel();
        let _ = cancel_time_tx.send(Instant::now());
    });
    let cancelled = super::analyze_file(&path, None, &cancel, StreamLimits::default());
    let cancel_at = cancel_time_rx.recv().unwrap();
    let cancel_latency = cancel_at.elapsed();
    canceller.join().unwrap();
    assert_eq!(cancelled.unwrap_err().code(), ErrorCode::Cancelled);
    assert!(
        cancel_latency < Duration::from_secs(5),
        "cancel latency {cancel_latency:?}"
    );
    let after_cancel = StrictReader::open(&path).unwrap();
    assert_eq!(after_cancel.file().sha256().unwrap(), before_hash);
    println!(
        "A1_LONG_STRESS frames={} elapsed_ms={} hwm_delta_kib={} insufficient={} cliffs={} mirrors={} fixed_tones={} cancel_latency_ms={}",
        source_frames,
        elapsed.as_millis(),
        hwm_after.saturating_sub(hwm_before),
        report.insufficient,
        report.channels[0].band_limit_cliffs.len(),
        report.channels[0].mirror_images.len(),
        report.channels[0].fixed_conversion_tones.present,
        cancel_latency.as_millis()
    );
}

#[test]
#[ignore = "set V1VID_AUDIO_TEST_EVIDENCE_DIR or V1VID_AUDIO_TEST_EVIDENCE_LIST for Python v2 alignment"]
fn a1_evidence_alignment_samples() {
    let mut files: Vec<PathBuf> = if let Some(list_path) =
        std::env::var_os("V1VID_AUDIO_TEST_EVIDENCE_LIST").map(PathBuf::from)
    {
        fs::read_to_string(&list_path)
            .unwrap()
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(PathBuf::from)
            .collect()
    } else {
        let dir = std::env::var_os("V1VID_AUDIO_TEST_EVIDENCE_DIR")
            .map(PathBuf::from)
            .expect("set V1VID_AUDIO_TEST_EVIDENCE_DIR or V1VID_AUDIO_TEST_EVIDENCE_LIST");
        fs::read_dir(&dir)
            .unwrap()
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                path.is_file()
                    && path
                        .extension()
                        .and_then(|extension| extension.to_str())
                        .is_some_and(|extension| {
                            extension.eq_ignore_ascii_case("wav")
                                || extension.eq_ignore_ascii_case("flac")
                        })
            })
            .collect()
    };
    files.sort();
    assert!(!files.is_empty(), "no alignment samples configured");
    for path in files {
        let report =
            super::analyze_file(&path, None, &CancelFlag::new(), StreamLimits::default()).unwrap();
        println!(
            "A1_EVIDENCE\t{}\t{}",
            path.file_name().unwrap().to_string_lossy(),
            serde_json::to_string(&report).unwrap()
        );
    }
}

fn wait_for_audio_test_job(
    job: &std::sync::Arc<super::AudioTestJob>,
) -> crate::api::dto::AudioTestStatus {
    let started = Instant::now();
    loop {
        let status = job.status();
        if !status.running {
            return status;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "audio-test job did not finish: {status:?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn job_analyzes_ape_cue_span() {
    use crate::api::dto::{
        AudioTestAnalyzeRequest, AudioTestEntryStatus, AudioTestMode, AudioTestScope,
    };
    use crate::db::Db;
    use crate::model::Track;

    let temp = TempDir::new("ape-job");
    let root = temp.path().join("music");
    fs::create_dir_all(&root).unwrap();
    let media = root.join("album.ape");
    fs::copy(ape_fixture_path("stereo_48k_16b.ape"), &media).unwrap();
    let virtual_path = format!("{}#cue1", media.to_string_lossy());
    let db = std::sync::Arc::new(Db::open(&temp.path().join("library.db")).unwrap());
    db.upsert_track(&Track {
        path: virtual_path.clone(),
        title: "Cue".into(),
        media_path: Some(media.to_string_lossy().into_owned()),
        cue_start_ms: Some(10),
        cue_end_ms: Some(100),
        sample_rate: Some(48_000),
        channels: Some(2),
        size: fs::metadata(&media).unwrap().len(),
        ..Track::default()
    })
    .unwrap();

    let job = super::AudioTestJob::new();
    let request = AudioTestAnalyzeRequest {
        scope: AudioTestScope::Paths,
        mode: AudioTestMode::Full,
        paths: vec![virtual_path],
    };
    assert!(job.start(db, vec![root], request));
    let status = wait_for_audio_test_job(&job);
    assert_eq!(status.last_error, None, "{status:?}");
    assert_eq!(status.analyzed, 1);
    assert_eq!(status.skipped, 0);
    assert_eq!(status.errors, 0);
    let page = job
        .result(status.report_id.as_deref().unwrap(), 0, 50)
        .unwrap();
    let entry = &page.entries[0];
    assert_eq!(entry.status, AudioTestEntryStatus::Ok);
    let evidence = entry.evidence.as_ref().unwrap();
    assert_eq!(evidence.container, super::ContainerKind::Ape);
    assert_eq!(evidence.source_frames, 4_320);
    assert_eq!(evidence.sample_rate, 48_000);
}

#[test]
fn job_analyzes_wavpack_cue_span() {
    use crate::api::dto::{
        AudioTestAnalyzeRequest, AudioTestEntryStatus, AudioTestMode, AudioTestScope,
    };
    use crate::db::Db;
    use crate::model::Track;

    let temp = TempDir::new("wavpack-job");
    let root = temp.path().join("music");
    fs::create_dir_all(&root).unwrap();
    let media = root.join("album.wv");
    fs::copy(wavpack_fixture_path("tone"), &media).unwrap();
    let virtual_path = format!("{}#cue1", media.to_string_lossy());
    let db = std::sync::Arc::new(Db::open(&temp.path().join("library.db")).unwrap());
    db.upsert_track(&Track {
        path: virtual_path.clone(),
        title: "Cue".into(),
        media_path: Some(media.to_string_lossy().into_owned()),
        cue_start_ms: Some(10),
        cue_end_ms: Some(100),
        sample_rate: Some(48_000),
        channels: Some(2),
        size: fs::metadata(&media).unwrap().len(),
        ..Track::default()
    })
    .unwrap();

    let job = super::AudioTestJob::new();
    let request = AudioTestAnalyzeRequest {
        scope: AudioTestScope::Paths,
        mode: AudioTestMode::Full,
        paths: vec![virtual_path.clone()],
    };
    assert!(job.start(db, vec![root], request));
    let status = wait_for_audio_test_job(&job);
    assert_eq!(status.last_error, None, "{status:?}");
    assert_eq!(status.total, 1);
    assert_eq!(status.analyzed, 1);
    assert_eq!(status.skipped, 0);
    assert_eq!(status.errors, 0);
    let page = job
        .result(status.report_id.as_deref().unwrap(), 0, 50)
        .unwrap();
    let entry = &page.entries[0];
    assert_eq!(entry.status, AudioTestEntryStatus::Ok);
    assert_eq!(
        entry.span_ms,
        Some(crate::api::dto::AudioTestSpan {
            start_ms: 10,
            end_ms: 100
        })
    );
    let evidence = entry.evidence.as_ref().unwrap();
    assert_eq!(evidence.container, super::ContainerKind::WavPack);
    assert_eq!(evidence.source_frames, 4_320);
    assert_eq!(evidence.sample_rate, 48_000);
}

#[test]
fn a1_job_analyzes_paths_paginates_and_rejects_stale_reports() {
    use crate::api::dto::{
        AudioTestAnalyzeRequest, AudioTestEntryStatus, AudioTestMode, AudioTestScope,
    };
    use crate::db::Db;
    use crate::model::Track;

    let temp = TempDir::new("a1-job");
    let root = temp.path().join("music");
    fs::create_dir_all(&root).unwrap();
    let high_path = root.join("high.wav");
    write_wav(
        &high_path,
        1,
        96_000,
        24,
        &[a1_white_noise(262_144, 0.05, 31)],
    );
    let low_path = root.join("low.wav");
    write_wav(
        &low_path,
        1,
        48_000,
        24,
        &[a1_white_noise(262_144, 0.05, 37)],
    );
    let bad_path = root.join("bad.wav");
    fs::write(&bad_path, b"not a real audio stream").unwrap();

    let db = std::sync::Arc::new(Db::open(&temp.path().join("library.db")).unwrap());
    for (path, title, rate) in [
        (&high_path, "High", Some(96_000)),
        (&low_path, "Low", Some(48_000)),
        (&bad_path, "Bad", Some(96_000)),
    ] {
        db.upsert_track(&Track {
            path: path.to_string_lossy().into_owned(),
            title: title.into(),
            sample_rate: rate,
            channels: Some(1),
            size: fs::metadata(path).unwrap().len(),
            ..Track::default()
        })
        .unwrap();
    }

    let job = super::AudioTestJob::new();
    let missing = root.join("missing.wav").to_string_lossy().into_owned();
    let high = high_path.to_string_lossy().into_owned();
    let bad = bad_path.to_string_lossy().into_owned();
    let request = AudioTestAnalyzeRequest {
        scope: AudioTestScope::Paths,
        mode: AudioTestMode::Full,
        paths: vec![high.clone(), missing.clone(), high.clone(), bad.clone()],
    };
    assert!(job.start(db.clone(), vec![root.clone()], request));
    let status = wait_for_audio_test_job(&job);
    assert!(!status.cancelled, "{status:?}");
    assert_eq!(status.last_error, None, "{status:?}");
    assert!(status.report_ready);
    assert_eq!(status.total, 3);
    assert_eq!(status.done, 3);
    assert_eq!(status.analyzed, 1);
    assert_eq!(status.skipped, 1);
    assert_eq!(status.errors, 1);
    let report_id = status.report_id.clone().unwrap();
    let job_id = status.job_id.clone().unwrap();
    assert!(job.status_for(Some(&job_id)).is_ok());
    assert!(job.status_for(Some("stale-job")).is_err());

    assert!(job.result("stale-report", 0, 1).is_err());
    assert!(job.result(&report_id, 0, 0).is_err());
    assert!(job.result(&report_id, 0, 51).is_err());
    assert!(job.result(&report_id, 4, 1).is_err());
    let first_page = job.result(&report_id, 0, 1).unwrap();
    assert_eq!(first_page.cursor, 0);
    assert_eq!(first_page.report.mode, AudioTestMode::Full);
    assert_eq!(first_page.report.algorithm_version, super::ANALYZER_NAME);
    assert!(first_page.report.read_only);
    assert!(!first_page.report.calibrated);
    assert!(first_page.report.complete);
    assert_eq!(first_page.report.total, 3);
    assert_eq!(first_page.report.analyzed, 1);
    assert_eq!(first_page.report.skipped, 1);
    assert_eq!(first_page.report.errors, 1);
    assert_eq!(first_page.entries.len(), 1);
    assert_eq!(first_page.next_cursor, Some(1));
    let first = &first_page.entries[0];
    assert_eq!(first.entry_id, "000001");
    assert_eq!(first.path, high);
    assert_eq!(first.status, AudioTestEntryStatus::Ok);
    assert_eq!(first.declared_sample_rate, Some(96_000));
    assert_eq!(first.title.as_deref(), Some("High"));
    let evidence = first.evidence.as_ref().unwrap();
    assert_eq!(evidence.sample_rate, 96_000);
    assert_eq!(evidence.bits_per_sample, 24);
    assert_eq!(evidence.container, super::ContainerKind::Wav);
    assert_eq!(job.detail(&report_id, "000001").unwrap().path, high);

    let second_page = job.result(&report_id, 1, 2).unwrap();
    assert_eq!(second_page.cursor, 1);
    assert_eq!(second_page.entries.len(), 2);
    assert_eq!(second_page.next_cursor, None);
    assert_eq!(second_page.entries[0].path, missing);
    assert_eq!(second_page.entries[0].status, AudioTestEntryStatus::Error);
    assert_eq!(
        second_page.entries[0].error_code.as_deref(),
        Some("not_found")
    );
    assert_eq!(second_page.entries[1].path, bad);
    assert_eq!(second_page.entries[1].status, AudioTestEntryStatus::Skipped);
    assert_eq!(
        second_page.entries[1].error_code.as_deref(),
        Some("unsupported_container")
    );

    assert!(job.cancel("stale-job").is_err());
    assert!(job.cancel(&job_id).is_ok());

    // Starting a new job invalidates the previous report and job id at once.
    let high_rate_request = AudioTestAnalyzeRequest {
        scope: AudioTestScope::HighRate,
        ..AudioTestAnalyzeRequest::default()
    };
    assert!(job.start(db.clone(), vec![root.clone()], high_rate_request));
    assert!(job.result(&report_id, 0, 1).is_err());
    assert!(job.status_for(Some(&job_id)).is_err());
    let status = wait_for_audio_test_job(&job);
    assert_eq!(status.last_error, None, "{status:?}");
    assert_eq!(status.total, 2);
    assert_eq!(
        status.analyzed, 1,
        "high-rate selects both 96 kHz rows including bad.wav"
    );
    assert_eq!(status.skipped, 1);
    assert_eq!(status.errors, 0);
    let report_id = status.report_id.unwrap();

    let library_request = AudioTestAnalyzeRequest {
        scope: AudioTestScope::Library,
        ..AudioTestAnalyzeRequest::default()
    };
    assert!(job.start(db.clone(), vec![root.clone()], library_request));
    let status = wait_for_audio_test_job(&job);
    assert_eq!(status.last_error, None, "{status:?}");
    assert_eq!(status.total, 3);
    assert_eq!(status.analyzed, 2);
    assert_eq!(status.skipped, 1);
    assert_eq!(status.errors, 0);
    assert_ne!(status.report_id.as_deref(), Some(report_id.as_str()));
    let page = job
        .result(status.report_id.as_deref().unwrap(), 0, 50)
        .unwrap();
    let paths: Vec<&str> = page
        .entries
        .iter()
        .map(|entry| entry.path.as_str())
        .collect();
    let mut sorted = paths.clone();
    sorted.sort_unstable();
    assert_eq!(paths, sorted, "library scope is sorted by path");

    // Quick mode is marked incomplete and carries sampled coverage metadata.
    let quick_request = AudioTestAnalyzeRequest {
        scope: AudioTestScope::Paths,
        mode: AudioTestMode::Quick,
        paths: vec![high],
    };
    assert!(job.start(db, vec![root], quick_request));
    let status = wait_for_audio_test_job(&job);
    assert_eq!(status.last_error, None, "{status:?}");
    assert_eq!(status.analyzed, 1);
    let quick_report_id = status.report_id.unwrap();
    let quick_page = job.result(&quick_report_id, 0, 50).unwrap();
    assert_eq!(quick_page.report.mode, AudioTestMode::Quick);
    assert!(!quick_page.report.complete);
    let quick_evidence = quick_page.entries[0].evidence.as_ref().unwrap();
    let coverage = quick_evidence.coverage.as_ref().expect("quick coverage");
    assert_eq!(coverage.sampled_segments, 1);
    assert!(coverage.coverage_fraction > 0.9);
}

#[test]
fn a1_job_parallel_workers_preserve_order_cache_and_match_single_worker() {
    use crate::api::dto::{
        AudioTestAnalyzeRequest, AudioTestEntryStatus, AudioTestMode, AudioTestScope,
    };
    use crate::db::Db;
    use crate::model::Track;

    assert_eq!(super::task::audio_test_worker_count(0), 0);
    assert_eq!(super::task::audio_test_worker_count(1), 1);
    let workers_for_four = super::task::audio_test_worker_count(4);
    assert!((1..=4).contains(&workers_for_four));

    let temp = TempDir::new("job-parallel");
    let root = temp.path().join("music");
    fs::create_dir_all(&root).unwrap();
    let db = std::sync::Arc::new(Db::open(&temp.path().join("library.db")).unwrap());
    let specs = [
        ("a.wav", 48_000usize, 11u64),
        ("b.wav", 72_000, 23),
        ("c.wav", 96_000, 37),
        ("d.wav", 60_000, 41),
        ("e.wav", 84_000, 53),
    ];
    let mut music_paths = Vec::new();
    for (name, frames, seed) in specs {
        let path = root.join(name);
        write_wav(&path, 1, 48_000, 24, &[a1_white_noise(frames, 0.05, seed)]);
        let path_string = path.to_string_lossy().into_owned();
        db.upsert_track(&Track {
            path: path_string.clone(),
            title: name.into(),
            sample_rate: Some(48_000),
            channels: Some(1),
            size: fs::metadata(&path).unwrap().len(),
            ..Track::default()
        })
        .unwrap();
        music_paths.push(path_string);
    }
    let a_media = root.join("a.wav");
    let mut cue_paths = Vec::new();
    for suffix in 1..=2 {
        let virtual_path = format!("{}#cue{suffix}", a_media.to_string_lossy());
        db.upsert_track(&Track {
            path: virtual_path.clone(),
            title: format!("Cue {suffix}"),
            media_path: Some(a_media.to_string_lossy().into_owned()),
            cue_start_ms: Some(0),
            cue_end_ms: Some(500),
            sample_rate: Some(48_000),
            channels: Some(1),
            size: fs::metadata(&a_media).unwrap().len(),
            ..Track::default()
        })
        .unwrap();
        cue_paths.push(virtual_path);
    }
    let bad_path = root.join("bad.wav");
    fs::write(&bad_path, b"not an audio stream").unwrap();
    let bad_string = bad_path.to_string_lossy().into_owned();
    db.upsert_track(&Track {
        path: bad_string.clone(),
        title: "Bad".into(),
        sample_rate: Some(48_000),
        channels: Some(1),
        size: fs::metadata(&bad_path).unwrap().len(),
        ..Track::default()
    })
    .unwrap();
    let missing = root.join("missing.wav").to_string_lossy().into_owned();
    let request_paths = vec![
        music_paths[0].clone(),
        cue_paths[0].clone(),
        music_paths[1].clone(),
        missing.clone(),
        cue_paths[1].clone(),
        bad_string.clone(),
        music_paths[2].clone(),
        music_paths[3].clone(),
        music_paths[4].clone(),
    ];

    let single_request = AudioTestAnalyzeRequest {
        scope: AudioTestScope::Paths,
        mode: AudioTestMode::Full,
        paths: request_paths.clone(),
    };
    let single_job = super::AudioTestJob::new();
    assert!(single_job.start_with_workers(db.clone(), vec![root.clone()], single_request, 1));
    let single_status = wait_for_audio_test_job(&single_job);
    assert_eq!(single_status.last_error, None, "{single_status:?}");
    let single_page = single_job
        .result(single_status.report_id.as_deref().unwrap(), 0, 50)
        .unwrap();

    let parallel_request = AudioTestAnalyzeRequest {
        scope: AudioTestScope::Paths,
        mode: AudioTestMode::Full,
        paths: request_paths.clone(),
    };
    let parallel_job = super::AudioTestJob::new();
    assert!(parallel_job.start_with_workers(db.clone(), vec![root.clone()], parallel_request, 4));
    let parallel_status = wait_for_audio_test_job(&parallel_job);
    assert_eq!(parallel_status.last_error, None, "{parallel_status:?}");
    assert_eq!(parallel_status.current, None);
    assert_eq!(parallel_status.total, 9);
    assert_eq!(parallel_status.done, 9);
    assert_eq!(parallel_status.analyzed, 7);
    assert_eq!(parallel_status.skipped, 1);
    assert_eq!(parallel_status.errors, 1);
    let parallel_page = parallel_job
        .result(parallel_status.report_id.as_deref().unwrap(), 0, 50)
        .unwrap();
    let paths: Vec<&str> = parallel_page
        .entries
        .iter()
        .map(|entry| entry.path.as_str())
        .collect();
    assert_eq!(paths, request_paths);
    assert_eq!(
        parallel_page.entries[1].evidence, parallel_page.entries[4].evidence,
        "duplicate CUE media/span shares one analysis outcome"
    );
    assert_eq!(parallel_page.entries[3].status, AudioTestEntryStatus::Error);
    assert_eq!(
        parallel_page.entries[3].error_code.as_deref(),
        Some("not_found")
    );
    assert_eq!(
        parallel_page.entries[5].status,
        AudioTestEntryStatus::Skipped
    );
    assert_eq!(
        serde_json::to_value(&parallel_page.entries).unwrap(),
        serde_json::to_value(&single_page.entries).unwrap(),
        "parallel report entries must match the sequential report exactly"
    );

    // Read-only report filters/sort operate over the complete report before pagination.
    use crate::api::dto::{
        AudioTestCategory, AudioTestDeclaredQuality, AudioTestQuery, AudioTestSort,
    };
    let report_id = parallel_status.report_id.as_deref().unwrap();
    let cue_query = AudioTestQuery {
        search: "cue".into(),
        ..AudioTestQuery::default()
    };
    let cue_page = parallel_job
        .result_with_query(report_id, 0, 1, &cue_query)
        .unwrap();
    assert_eq!(cue_page.matched, 2);
    assert_eq!(cue_page.entries.len(), 1);
    assert_eq!(cue_page.entries[0].path, request_paths[1]);
    assert_eq!(cue_page.query, cue_query);
    assert_eq!(cue_page.next_cursor, Some(1));
    let cue_second = parallel_job
        .result_with_query(report_id, 1, 1, &cue_query)
        .unwrap();
    assert_eq!(cue_second.entries[0].path, request_paths[4]);
    assert_eq!(cue_second.next_cursor, None);
    assert!(
        parallel_job
            .result_with_query(report_id, 3, 1, &cue_query)
            .is_err()
    );

    let skipped_query = AudioTestQuery {
        category: AudioTestCategory::Skipped,
        ..AudioTestQuery::default()
    };
    let skipped_page = parallel_job
        .result_with_query(report_id, 0, 50, &skipped_query)
        .unwrap();
    assert_eq!(skipped_page.matched, 1);
    assert_eq!(skipped_page.entries[0].path, bad_string);
    let standard_query = AudioTestQuery {
        declared_quality: AudioTestDeclaredQuality::Standard,
        ..AudioTestQuery::default()
    };
    assert_eq!(
        parallel_job
            .result_with_query(report_id, 0, 50, &standard_query)
            .unwrap()
            .matched,
        8
    );
    let unknown_query = AudioTestQuery {
        declared_quality: AudioTestDeclaredQuality::Unknown,
        ..AudioTestQuery::default()
    };
    assert_eq!(
        parallel_job
            .result_with_query(report_id, 0, 50, &unknown_query)
            .unwrap()
            .matched,
        1
    );
    let rate_sort = AudioTestQuery {
        sort: AudioTestSort::DeclaredRate,
        ..AudioTestQuery::default()
    };
    let sorted = parallel_job
        .result_with_query(report_id, 0, 50, &rate_sort)
        .unwrap();
    assert_eq!(sorted.entries.len(), 9);
    assert_eq!(sorted.entries[0].path, request_paths[0]);
    assert_eq!(sorted.entries[8].path, missing);
}

#[test]
fn audio_test_query_filter_sort_categories_and_quality() {
    use super::{
        BandLimitCliff, ChannelEvidence, ContainerKind, DsdObservation, EvidenceReport,
        FixedConversionTone, FixedConversionTones, InsufficientReason, MirrorImage, SampleFormat,
        UltrasonicContent,
    };
    use crate::api::dto::{
        AudioTestCategory, AudioTestDeclaredQuality, AudioTestEntry, AudioTestEntryStatus,
        AudioTestQuery, AudioTestSort,
    };
    use crate::audio_test::strict::DsdCompression;

    fn evidence(
        container: ContainerKind,
        sample_rate: u32,
        cliff_drop: Option<f64>,
        mirror: bool,
        tone: bool,
        insufficient: bool,
        dsd: bool,
    ) -> EvidenceReport {
        let cliffs = cliff_drop
            .map(|drop_db| {
                vec![BandLimitCliff {
                    frequency_hz: 22_050.0,
                    drop_db,
                    slope_db_per_octave: 200.0,
                    transition_window_hz: 1_500.0,
                    source_rate_candidates: vec![44_100],
                    non_standard: false,
                }]
            })
            .unwrap_or_default();
        let mirrors = if mirror {
            vec![MirrorImage {
                source_rate_hz: 44_100,
                correlation: 0.95,
                attenuation_db: 12.0,
            }]
        } else {
            Vec::new()
        };
        let tones = FixedConversionTones {
            present: tone,
            tones: if tone {
                vec![
                    FixedConversionTone {
                        frequency_hz: 48_000.0,
                        prominence_db: 12.0,
                        present: true,
                    },
                    FixedConversionTone {
                        frequency_hz: 72_000.0,
                        prominence_db: 11.0,
                        present: true,
                    },
                ]
            } else {
                Vec::new()
            },
        };
        let channels = if dsd {
            Vec::new()
        } else {
            vec![ChannelEvidence {
                channel: 0,
                max_rms_db: -10.0,
                active_seconds: 2.0,
                active_windows: 10,
                excitation_fraction: 0.5,
                insufficient,
                insufficient_reasons: if insufficient {
                    vec![InsufficientReason::LowExcitation]
                } else {
                    Vec::new()
                },
                band_limit_cliffs: cliffs,
                mirror_images: mirrors,
                fixed_conversion_tones: tones,
                ultrasonic_content: UltrasonicContent {
                    above_24khz_rms_dbfs: -80.0,
                    above_24khz_relative_db: -60.0,
                    above_24khz_flatness: Some(0.5),
                },
                spectrum_curve_dbfs: Vec::new(),
            }]
        };
        EvidenceReport {
            analyzer: "cliff-v2-a1".into(),
            container,
            sample_format: if dsd {
                SampleFormat::Dsd
            } else {
                SampleFormat::Integer
            },
            lossy: false,
            sample_rate,
            bits_per_sample: if dsd { 1 } else { 24 },
            source_frames: 100,
            downmixed_from_channels: None,
            channels,
            insufficient,
            coverage: None,
            dsd: dsd.then_some(DsdObservation {
                dsd_multiple: 64,
                channels: 2,
                compression: DsdCompression::Raw,
                spectral_analysis: false,
            }),
        }
    }

    let mk = |id: &str,
              path: &str,
              declared: Option<u32>,
              status: AudioTestEntryStatus,
              evidence: Option<EvidenceReport>| AudioTestEntry {
        entry_id: id.into(),
        path: path.into(),
        title: None,
        media_path: None,
        reference_id: None,
        span_ms: None,
        declared_sample_rate: declared,
        declared_channels: None,
        status,
        error_code: (status == AudioTestEntryStatus::Skipped).then(|| "unsupported".into()),
        error: None,
        evidence,
    };
    let entries = vec![
        mk(
            "000001",
            "/music/A.flac",
            Some(96_000),
            AudioTestEntryStatus::Ok,
            Some(evidence(
                ContainerKind::Flac,
                96_000,
                Some(20.0),
                false,
                false,
                false,
                false,
            )),
        ),
        mk(
            "000002",
            "/music/B.flac",
            Some(48_000),
            AudioTestEntryStatus::Ok,
            Some(evidence(
                ContainerKind::Flac,
                48_000,
                Some(60.0),
                true,
                true,
                false,
                false,
            )),
        ),
        mk(
            "000003",
            "/music/C.dsf",
            Some(2_822_400),
            AudioTestEntryStatus::Ok,
            Some(evidence(
                ContainerKind::Dsf,
                2_822_400,
                None,
                false,
                false,
                false,
                true,
            )),
        ),
        mk(
            "000004",
            "/music/D.ogg",
            Some(44_100),
            AudioTestEntryStatus::Skipped,
            None,
        ),
        mk(
            "000005",
            "/music/E.wav",
            None,
            AudioTestEntryStatus::Error,
            None,
        ),
        mk(
            "000006",
            "/music/F.wav",
            Some(44_100),
            AudioTestEntryStatus::Ok,
            Some(evidence(
                ContainerKind::Wav,
                48_000,
                None,
                false,
                false,
                true,
                false,
            )),
        ),
    ];
    let ids = |query: AudioTestQuery| -> Vec<String> {
        super::task::audio_test_query_indices(&entries, &query)
            .into_iter()
            .map(|index| entries[index].entry_id.clone())
            .collect()
    };
    let query = |category, declared_quality, sort, search: &str| AudioTestQuery {
        category,
        declared_quality,
        sort,
        search: search.into(),
    };
    assert_eq!(
        ids(query(
            AudioTestCategory::Cliff,
            AudioTestDeclaredQuality::All,
            AudioTestSort::ReportOrder,
            ""
        )),
        vec!["000001", "000002"]
    );
    assert_eq!(
        ids(query(
            AudioTestCategory::All,
            AudioTestDeclaredQuality::All,
            AudioTestSort::MaxCliff,
            ""
        )),
        vec!["000002", "000001", "000003", "000004", "000005", "000006"]
    );
    assert_eq!(
        ids(query(
            AudioTestCategory::Mirror,
            AudioTestDeclaredQuality::All,
            AudioTestSort::ReportOrder,
            ""
        )),
        vec!["000002"]
    );
    assert_eq!(
        ids(query(
            AudioTestCategory::Tone,
            AudioTestDeclaredQuality::All,
            AudioTestSort::ReportOrder,
            ""
        )),
        vec!["000002"]
    );
    assert_eq!(
        ids(query(
            AudioTestCategory::Insufficient,
            AudioTestDeclaredQuality::All,
            AudioTestSort::ReportOrder,
            ""
        )),
        vec!["000006"]
    );
    assert_eq!(
        ids(query(
            AudioTestCategory::Dsd,
            AudioTestDeclaredQuality::All,
            AudioTestSort::ReportOrder,
            ""
        )),
        vec!["000003"]
    );
    assert_eq!(
        ids(query(
            AudioTestCategory::Skipped,
            AudioTestDeclaredQuality::All,
            AudioTestSort::ReportOrder,
            ""
        )),
        vec!["000004"]
    );
    assert_eq!(
        ids(query(
            AudioTestCategory::Error,
            AudioTestDeclaredQuality::All,
            AudioTestSort::ReportOrder,
            ""
        )),
        vec!["000005"]
    );
    assert_eq!(
        ids(query(
            AudioTestCategory::All,
            AudioTestDeclaredQuality::HighRate,
            AudioTestSort::ReportOrder,
            ""
        )),
        vec!["000001", "000003"]
    );
    assert_eq!(
        ids(query(
            AudioTestCategory::All,
            AudioTestDeclaredQuality::Standard,
            AudioTestSort::ReportOrder,
            ""
        )),
        vec!["000002", "000004", "000006"]
    );
    assert_eq!(
        ids(query(
            AudioTestCategory::All,
            AudioTestDeclaredQuality::Unknown,
            AudioTestSort::ReportOrder,
            ""
        )),
        vec!["000005"]
    );
    assert_eq!(
        ids(query(
            AudioTestCategory::All,
            AudioTestDeclaredQuality::Mismatch,
            AudioTestSort::ReportOrder,
            ""
        )),
        vec!["000006"]
    );
    assert_eq!(
        ids(query(
            AudioTestCategory::All,
            AudioTestDeclaredQuality::All,
            AudioTestSort::DeclaredRate,
            ""
        )),
        vec!["000003", "000001", "000002", "000004", "000006", "000005"]
    );
    assert_eq!(
        ids(query(
            AudioTestCategory::All,
            AudioTestDeclaredQuality::All,
            AudioTestSort::ReportOrder,
            "  /MUSIC/f.WAV "
        )),
        vec!["000006"]
    );
    assert_eq!(
        ids(query(
            AudioTestCategory::Cliff,
            AudioTestDeclaredQuality::Standard,
            AudioTestSort::MaxCliff,
            ""
        )),
        vec!["000002", "000001"]
            .into_iter()
            .filter(|id| *id == "000002")
            .collect::<Vec<_>>()
    );
    assert!(AudioTestQuery::default().is_default());
    assert!(
        !query(
            AudioTestCategory::Cliff,
            AudioTestDeclaredQuality::All,
            AudioTestSort::ReportOrder,
            ""
        )
        .is_default()
    );
}

#[test]
fn a1_job_parallel_cancel_aborts_workers_and_discards_report() {
    use crate::api::dto::{AudioTestAnalyzeRequest, AudioTestMode, AudioTestScope};
    use crate::db::Db;
    use crate::model::Track;

    let temp = TempDir::new("job-parallel-cancel");
    let root = temp.path().join("music");
    fs::create_dir_all(&root).unwrap();
    let source = fixture_path("slim/song_48k.flac");
    let db = std::sync::Arc::new(Db::open(&temp.path().join("library.db")).unwrap());
    let mut paths = Vec::new();
    for index in 0..4 {
        let path = root.join(format!("track-{index}.flac"));
        fs::copy(&source, &path).unwrap();
        let path_string = path.to_string_lossy().into_owned();
        db.upsert_track(&Track {
            path: path_string.clone(),
            title: format!("Track {index}"),
            sample_rate: Some(48_000),
            channels: Some(2),
            size: fs::metadata(&path).unwrap().len(),
            ..Track::default()
        })
        .unwrap();
        paths.push(path_string);
    }
    let request = AudioTestAnalyzeRequest {
        scope: AudioTestScope::Paths,
        mode: AudioTestMode::Full,
        paths,
    };
    let job = super::AudioTestJob::new();
    assert!(job.start_with_workers(db, vec![root], request, 4));
    let job_id = job.status().job_id.expect("running job id");
    std::thread::sleep(Duration::from_millis(20));
    assert!(job.cancel(&job_id).is_ok());
    let status = wait_for_audio_test_job(&job);
    assert!(status.cancelled, "{status:?}");
    assert!(!status.report_ready, "{status:?}");
    assert_eq!(status.report_id, None);
    assert_eq!(status.current, None);
}

#[test]
fn a1_quick_sampled_ranges_are_bounded_and_include_ends() {
    use super::evidence::quick_sampled_ranges;

    let short = quick_sampled_ranges(96_000 * 2 + 96_000 / 3, 96_000);
    assert_eq!(short.len(), 1);
    assert_eq!(short[0].start_ms, 0);
    assert!((2300..=2400).contains(&short[0].end_ms));

    let ten_seconds = quick_sampled_ranges(48_000 * 10, 48_000);
    assert_eq!(ten_seconds.len(), 1);
    assert_eq!(ten_seconds[0].start_ms, 0);
    assert_eq!(ten_seconds[0].end_ms, 10_000);

    let exact_48s = quick_sampled_ranges(48_000 * 48, 48_000);
    assert_eq!(exact_48s.len(), 1);
    assert_eq!(exact_48s[0].start_ms, 0);
    assert_eq!(exact_48s[0].end_ms, 48_000);

    let minute = quick_sampled_ranges(48_000 * 60, 48_000);
    assert_eq!(minute.len(), 12);
    assert_eq!(minute[0].start_ms, 0);
    assert_eq!(minute[0].end_ms, 4_000);
    assert_eq!(minute[11].start_ms, 56_000);
    assert_eq!(minute[11].end_ms, 60_000);
    for pair in minute.windows(2) {
        assert!(pair[0].end_ms <= pair[1].start_ms);
    }
}

#[test]
fn a1_quick_analysis_reports_sampled_coverage_and_respects_span() {
    let temp = TempDir::new("a1-quick");
    let path = temp.path().join("minutes.wav");
    let frames = 22_050 * 50;
    write_wav(&path, 1, 22_050, 24, &[a1_white_noise(frames, 0.05, 41)]);
    let before_reader = StrictReader::open(&path).unwrap();
    let before_hash = before_reader.file().sha256().unwrap();
    drop(before_reader);

    let report =
        super::analyze_file_quick(&path, None, &CancelFlag::new(), StreamLimits::default())
            .unwrap();
    assert_eq!(report.source_frames, frames as u64);
    assert_eq!(report.channels.len(), 1);
    assert!(!report.insufficient);
    let coverage = report.coverage.as_ref().expect("quick coverage");
    assert_eq!(coverage.sampled_segments, 12);
    assert_eq!(coverage.ranges.len(), 12);
    assert_eq!(coverage.source_ms, 50_000);
    assert_eq!(coverage.sampled_ms, 48_000);
    assert!(coverage.analyzed_frames > 0 && coverage.analyzed_frames < frames as u64);
    assert!((coverage.coverage_fraction - 0.96).abs() < 0.02);
    assert_eq!(coverage.ranges[0].start_ms, 0);
    assert_eq!(coverage.ranges[0].end_ms, 4_000);
    assert_eq!(coverage.ranges[11].start_ms, 46_000);
    assert_eq!(coverage.ranges[11].end_ms, 50_000);
    assert!(coverage.effective_seconds > 1.0);
    assert!(coverage.silence_fraction < 0.2);

    let spanned = super::analyze_file_quick(
        &path,
        Some((5_000, 15_000)),
        &CancelFlag::new(),
        StreamLimits::default(),
    )
    .unwrap();
    let span_frames = spanned.source_frames;
    assert!((219_000..=221_000).contains(&span_frames));
    let coverage = spanned.coverage.as_ref().expect("quick span coverage");
    assert_eq!(coverage.source_ms, 10_000);
    assert_eq!(coverage.sampled_segments, 1);
    assert_eq!(coverage.ranges[0].start_ms, 0);
    assert_eq!(coverage.ranges[0].end_ms, 10_000);
    let after_reader = StrictReader::open(&path).unwrap();
    assert_eq!(after_reader.file().sha256().unwrap(), before_hash);
}
