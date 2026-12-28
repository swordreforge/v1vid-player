use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::model::Track;
use crate::references::ReferenceState;
use crate::references::TrackReference;

use super::error::ErrorCode;
use super::identity::OpenFile;
use super::job::{CancelFlag, StreamLimits, stream_chunks, verify_file_unchanged};
use super::source::{SourceProvenance, resolve_track};
use super::strict::{AudioChunk, CodecKind, ContainerKind, FrameSpan, StrictReader};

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

fn write_wav(path: &Path, channels: u16, rate: u32, bits: u16, planes: &[Vec<i32>]) -> Vec<u8> {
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
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&(rate * u32::from(block_align)).to_le_bytes());
    bytes.extend_from_slice(&block_align.to_le_bytes());
    bytes.extend_from_slice(&bits.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&data);
    fs::write(path, &bytes).unwrap();
    bytes
}

fn read_all(mut reader: StrictReader) -> super::Result<(Vec<Vec<i32>>, usize)> {
    let channels = usize::from(reader.probe().channels);
    let mut output = vec![Vec::new(); channels];
    let mut chunks = 0usize;
    while let Some(chunk) = reader.next_chunk()? {
        assert_eq!(chunk.channels().len(), channels);
        for (index, channel) in chunk.channels().iter().enumerate() {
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
    assert_eq!(normalized.to_normalized_f64(16)[0][0], -1.0);
    assert_eq!(normalized.to_normalized_f64(16)[0][1], 32767.0 / 32768.0);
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
    multichannel[22..24].copy_from_slice(&6u16.to_le_bytes());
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
    let mut guid = [0u8; 16];
    guid[..2].copy_from_slice(&1u16.to_le_bytes());
    fmt.extend_from_slice(&guid);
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
    huge.extend_from_slice(&[0x00, 0x00, 0x00, 0x22]);
    huge.extend_from_slice(&[0u8; 34]);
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
    write_wav(&audio, 1, 48_000, 16, &[vec![0i32; 1000]]);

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
            assert!(!chunk.channels().is_empty());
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
