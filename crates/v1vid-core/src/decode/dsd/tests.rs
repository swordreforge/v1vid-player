use super::dff::check_dsd_rate;
use super::filter::design_lowpass;
use super::*;
use crate::decode::dst::{DstDecoder, frame_bytes_per_channel};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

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

    10.0 * (re * re + im * im).max(f32::MIN_POSITIVE).log10() - 20.0 * (0.5 * size as f32).log10()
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
    let directory = std::env::temp_dir().join(format!("v1vid-dsf-rates-{}", std::process::id()));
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
        header[48..52].copy_from_slice(&2u32.to_le_bytes());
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
    header[48..52].copy_from_slice(&2u32.to_le_bytes());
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

/// DSDIFF bytes with explicit CHNL channel identifiers in stream order.
fn dff_bytes_with_ids(bits: &[Vec<u8>], rate: u32, ids: &[[u8; 4]]) -> Vec<u8> {
    assert_eq!(bits.len(), ids.len());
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
    for id in ids {
        channel_ids.extend_from_slice(id);
    }
    let name = b"not compressed";
    let mut compression = b"DSD ".to_vec();
    compression.push(name.len() as u8);
    compression.extend_from_slice(name);
    let mut prop = b"SND ".to_vec();
    prop.extend(chunk(b"FS  ", &rate.to_be_bytes()));
    prop.extend(chunk(b"CHNL", &channel_ids));
    prop.extend(chunk(b"CMPR", &compression));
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
    let channel_type: u32 = match channels {
        1 => 1,
        2 => 2,
        3 => 3,
        4 => 4,
        5 => 6,
        6 => 7,
        _ => panic!("unsupported DSF test channel count {channels}"),
    };
    header[48..52].copy_from_slice(&channel_type.to_le_bytes());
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
    let directory = std::env::temp_dir().join(format!("v1vid-dsd-{}-{stem}", std::process::id()));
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
    header[48..52].copy_from_slice(&2u32.to_le_bytes());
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

#[test]
fn multichannel_dsf_and_dff_downmix_to_the_same_stereo() {
    let rate = 2_822_400;
    let bytes = 4096usize;
    let chunks = dsd_bits(6, bytes);
    // Streams are DFF wire bytes (MSB-first); both containers hold the same
    // per-speaker bits. DSF channel type 7 is FL, FR, FC, LFE, RL, RR.
    let dsf_bits = vec![
        chunks[0].clone(),
        chunks[1].clone(),
        chunks[2].clone(),
        chunks[3].clone(),
        chunks[4].clone(),
        chunks[5].clone(),
    ];
    // DSDIFF CHNL order is deliberately not the DSF order: LS, MRGT, LFE,
    // MLFT, RS, C.
    let dff_ids: [[u8; 4]; 6] = [*b"LS  ", *b"MRGT", *b"LFE ", *b"MLFT", *b"RS  ", *b"C   "];
    let dff_bits = vec![
        chunks[4].clone(),
        chunks[1].clone(),
        chunks[3].clone(),
        chunks[0].clone(),
        chunks[5].clone(),
        chunks[2].clone(),
    ];
    let dsf_path = write_temp("multichannel.dsf", &dsf_bytes(&dsf_bits, rate));
    let dff_path = write_temp(
        "multichannel.dff",
        &dff_bytes_with_ids(&dff_bits, rate, &dff_ids),
    );

    let surround = std::f32::consts::FRAC_1_SQRT_2;
    let pcm = |channel: usize| -> Vec<f32> {
        let reversed: Vec<u8> = chunks[channel]
            .iter()
            .map(|byte| byte.reverse_bits())
            .collect();
        ChannelFilter::new(rate).process(&reversed, bytes * 8)
    };
    let (fl, fr, fc, lfe, rl, rr) = (pcm(0), pcm(1), pcm(2), pcm(3), pcm(4), pcm(5));
    assert!(lfe.iter().any(|sample| *sample != 0.0));
    assert_eq!(fl.len(), fr.len());
    let mut expected = Vec::with_capacity(fl.len() * 2);
    for frame in 0..fl.len() {
        expected.push(fl[frame] + (fc[frame] + rl[frame]) * surround);
        expected.push(fr[frame] + (fc[frame] + rr[frame]) * surround);
    }

    let mut dsf = DsfReader::open(&dsf_path).unwrap();
    assert_eq!(dsf.source_channels(), 6);
    assert_eq!(dsf.channels(), 2);
    let mut dsf_pcm = Vec::new();
    while let Some(block) = dsf.next_pcm().unwrap() {
        dsf_pcm.extend(block);
    }
    let mut dff = DffReader::open(&dff_path).unwrap();
    assert_eq!(dff.source_channels(), 6);
    assert_eq!(dff.channels(), 2);
    let mut dff_pcm = Vec::new();
    while let Some(block) = dff.next_pcm().unwrap() {
        dff_pcm.extend(block);
    }
    assert_eq!(dsf_pcm.len(), expected.len());
    let close = |actual: &[f32]| {
        actual.len() == expected.len()
            && actual
                .iter()
                .zip(&expected)
                .all(|(left, right)| (left - right).abs() < 1e-5)
    };
    assert!(
        close(&dff_pcm),
        "DSDIFF downmix differs from the filtered reference"
    );
    assert!(
        close(&dsf_pcm),
        "DSF downmix differs from the filtered reference"
    );

    // Multichannel files must not use the raw passthrough path.
    assert!(open_raw_with_layout(&dsf_path).is_err());
    assert!(open_raw_with_layout(&dff_path).is_err());

    let _ = std::fs::remove_dir_all(dsf_path.parent().unwrap());
}

#[test]
fn multichannel_dsd_rejects_bad_layouts() {
    let rate = 2_822_400;
    let bits = dsd_bits(6, 4096);
    let bad_ids: Vec<Vec<[u8; 4]>> = vec![
        // Duplicate front left.
        vec![*b"MLFT", *b"SRGT", *b"MLFT", *b"LFE ", *b"LS  ", *b"RS  "],
        // No front right.
        vec![*b"MLFT", *b"C   ", *b"LFE ", *b"LS  ", *b"RS  ", *b"C001"],
        // Context-specific ID cannot be downmixed.
        vec![*b"MLFT", *b"MRGT", *b"C   ", *b"LFE ", *b"C000", *b"RS  "],
        // Unknown ID.
        vec![*b"MLFT", *b"MRGT", *b"C   ", *b"LFE ", *b"XXXX", *b"RS  "],
        // Duplicate position via a different alias.
        vec![*b"MLFT", *b"MRGT", *b"SLFT", *b"LFE ", *b"LS  ", *b"RS  "],
    ];
    for (index, ids) in bad_ids.iter().enumerate() {
        let path = write_temp(
            &format!("bad-{index}.dff"),
            &dff_bytes_with_ids(&bits, rate, ids),
        );
        let error = DffHeader::read(&path).unwrap_err().to_string();
        assert!(
            error.contains("DSDIFF:"),
            "case {index}: unexpected error {error}"
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    // DSF channel type must match its channel count; type 8 is not defined.
    let mut wrong_count = dsf_bytes(&bits, rate);
    wrong_count[48..52].copy_from_slice(&2u32.to_le_bytes());
    let path = write_temp("bad-count.dsf", &wrong_count);
    assert!(
        DsfHeader::read(&path)
            .unwrap_err()
            .to_string()
            .contains("expects")
    );
    let _ = std::fs::remove_dir_all(path.parent().unwrap());

    let mut bad_type = dsf_bytes(&bits, rate);
    bad_type[48..52].copy_from_slice(&8u32.to_le_bytes());
    let path = write_temp("bad-type.dsf", &bad_type);
    assert!(
        DsfHeader::read(&path)
            .unwrap_err()
            .to_string()
            .contains("channel type")
    );
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn tracked_multichannel_dsd_fixtures_decode_identically() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audio_test");
    let mut dsf = DsfReader::open(&directory.join("dsd64_51.dsf")).unwrap();
    assert_eq!(dsf.source_channels(), 6);
    assert_eq!(dsf.channels(), 2);
    let mut dsf_pcm = Vec::new();
    while let Some(block) = dsf.next_pcm().unwrap() {
        dsf_pcm.extend(block);
    }
    let mut dff = DffReader::open(&directory.join("dsd64_51.dff")).unwrap();
    assert_eq!(dff.source_channels(), 6);
    assert_eq!(dff.channels(), 2);
    let mut dff_pcm = Vec::new();
    while let Some(block) = dff.next_pcm().unwrap() {
        dff_pcm.extend(block);
    }
    assert!(!dsf_pcm.is_empty());
    assert_eq!(dsf_pcm, dff_pcm);
}
