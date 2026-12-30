# Fuzz targets

Coverage-guided robustness testing for every audio container the player opens,
the scene JSON the stage editor rewrites (`scene`), the rkyv IPC payloads
(`rkyv_ipc`), and metadata text normalization/matching (`metadata_text`). libFuzzer mutates the seed corpus in `corpus/` and reports any
panic, abort, out-of-bounds read, hang or OOM with the exact input that caused
it.

The `scene` target keeps to the schema: deserialize, sanitize, validate, write
back and deserialize again, with the round trip asserted. It does not compile
shaders (that needs files, and `tests/shadertoy_compat.rs` covers it). Because
the schema lives in `v1vid-ui`, that target is the only one that links iced.

The `rkyv_ipc` target treats arbitrary bytes as `LibrarySnapshot`,
`LibrarySync` or `PlaylistSnapshot` rkyv payloads, and for accepted archives
re-encodes through the buffer-reusing encoder and exercises `merge_delta` with
the decoded rows and tombstones.

## Running

```bash
cargo install cargo-fuzz          # once; needs a nightly toolchain
./scripts/fuzz.sh                 # 60 s per target
./scripts/fuzz.sh 600             # 10 min per target
```

Or one target directly:

```bash
cargo fuzz run dst_frame -- -max_total_time=120
```

A crash writes `artifacts/<target>/crash-…`; reproduce it with the built
binary:

```bash
./fuzz/target/x86_64-unknown-linux-gnu/release/dsf fuzz/artifacts/dsf/crash-…
```

## Targets

| target | surface | notes |
| --- | --- | --- |
| `dst_frame` | `dst::DstDecoder::decode_frame` | our hand-written DST port: header, arithmetic decoder, filters. Seeded with the ten frames of the FATE DSDIFF sample. |
| `dff` | `DffHeader::read`, `DffRawReader`, `DffReader` | DSDIFF chunk walk, `DST ` frame index, per-frame decode. |
| `dsf` | `DsfHeader::read`, `DsfRawReader`, `DsfReader` | DSF blocks; the header carries a `u32` block size that feeds an allocation. |
| `wavpack` | `WavpackReader` | 32-byte header scan driven by `ck_size`, index build, block decode. |
| `ape` | `ApeReader` | header/seek table, frame decode. |
| `tta` | `TtaReader`, `scan::read_track` | TTA1 header/seek table, ID3v2/APEv2 tag scan, frame decode. |
| `shn` | `ShnReader`, `scan::read_track` | Shorten v2/v3 header, WAV/AIFF verbatim header, commands and predictor state, tag scan. |
| `aac` | `aac::AacDecoder` | arbitrary AudioSpecificConfig and packet bytes through `fdk-aac-rs`, plus the trim arithmetic. |
| `cue` | `cue::parse` | encoding detection and the line grammar. |
| `lrc` | `lyrics::decode_text`, `parse_lrc` | encoding heuristics, timestamp parser, lookup. |
| `pipeline` | `player::analyze_loudness` | the real entry point: container probe → decoder → resampler → EBU R128. |
| `spatial_ir` | `spatial::inspect_ir` | WAV/AIFF FIR loader: hostile RIFF/FORM lengths, channels, sample widths, AIFF-C compression tags and packet data, bounded by the IR duration cap. |
| `spatial_hrtf` | `spatial::inspect_hrtf` | SOFA/HDF5 HRTF loader: hostile headers/datasets, source-rate/filter bounds, receiver count, directional interpolation and convolution preparation. |
| `rkyv_ipc` | `LibrarySnapshot` / `LibrarySync` / `PlaylistSnapshot` rkyv decoding, re-encoding and `merge_delta` | hostile archived bytes, string-table indices, duplicate paths and tombstones; seeded with valid payloads. |
| `album_refs` | `references::AlbumReferenceManifest::from_bytes` / `to_bytes` | custom v1 binary album-reference manifest: magic/header/flags/string-table/record/checksum/limits/path validation; accepted input must re-encode deterministically and round-trip. |
| `metadata_text` | `metadata::normalize` and `metadata::matching` | arbitrary UTF-8 text through normalization/bracket scanners/query building/album context, plus finite duration scoring/alignment; asserts score range and bounded pair indices. |
| `audio_test` | `audio_test::StrictReader` | strict FLAC/ALAC/WAV/RF64/AIFF/CAF (1–8 channels for positioned lossless) / WavPack PCM + DSD / APE / TTA / SHN, DSF/DSDIFF raw/DST and read-only lossy MP3/AAC/Opus input layer: bounded metadata/block/header scans, strict RIFF/WAVE, FORM and DSD container parsers, integer/float/DSD bitstream input and `SeekSpan` path; seeded with valid and malformed small files. |

`dff`, `dsf`, `wavpack`, `ape`, `tta`, `shn` and `pipeline` reach the decoders through a
`&Path`, so the targets write the input to a file first (`fuzz_targets/common.rs`).

## Corpus

`corpus/` holds a small hand-picked seed per target (about 500 KB total):

* the ten DST frames of the FATE DSDIFF sample, plus a truncated one that stops
  inside the arithmetic decoder;
* synthetic DSF files (stereo, mono, 4-byte blocks, 32 KiB blocks) and a
  synthetic uncompressed DSDIFF;
* a minimal but structurally valid Monkey's Audio header;
* an AAC-LC config plus four raw frames;
* ffmpeg-encoded clips for the Symphonia (mp3/flac/ogg/opus/m4a), WavPack and
  generic-pipeline paths;
* one cue sheet and one LRC file;
* small valid rkyv `LibrarySnapshot`, `LibrarySync` and `PlaylistSnapshot`
  payloads for `rkyv_ipc`;
* valid and malformed small FLAC/ALAC/WAV/RF64/AIFF/CAF/WavPack/APE/TTA/SHN, DSD (DSF/DSDIFF raw plus the
  FATE DST DSDIFF, DSD64/DSD512 WavPack, 4-channel DSD WavPack) and lossy MP3/AAC/Opus seeds for
  `audio_test`, reproducible with
  `scripts/audio_test_proto/p3_bad_fixtures.py --corpus-dir fuzz/corpus/audio_test`;
* valid and malformed TTA fixtures under `corpus/tta/` for the `tta` playback/scan target;
* valid and malformed SHN fixtures under `corpus/shn/` for the `shn` playback/scan target.

These are tracked so a fresh clone starts with structural coverage instead of
random noise. Everything libFuzzer discovers goes to `work/<target>/` instead,
which is ignored — otherwise a single campaign turns the repository into tens of
megabytes of generated inputs. If a crash is found, copy the input into
`corpus/<target>/` so the regression is reproducible from a clean clone.

## Found so far

The first campaign turned up three real bugs, each now fixed and pinned by a
`#[test]` in the crate:

| input | bug |
| --- | --- |
| DSF `block_size = 0xFFFF_FFFC` | `vec![0u8; …]` asked ASan for 8.6 GB → now bounded by `MAX_DSF_BLOCK_SIZE` |
| DSDIFF `DSD ` chunk with `size = u64::MAX` | `body + size` overflowed: panic with checks on, wrapped (looping) offset without |
| LRC `9223372036854775807:00.00` | `minutes * 60_000` overflowed in `parse_timestamp` |

The same overflow shape existed in `cue::parse_position_ms` and was fixed there
too, though the fuzzer had not reached it yet.

## Limits worth knowing

* `max_len` is 256 KiB in the script. Larger files mostly exercise allocation
  paths, not parsing, and slow the campaign down.
* The PCM readers run the DSD FIR stage, so `dff`/`dsf`/`pipeline` do far fewer
  executions per second than `ape` or `cue`. That is expected.
* ASan reports a forged allocation as `out-of-memory`; that still counts as a
  bug, because a downloaded file can trigger it.
* The release profile ships with `overflow-checks = false`, so an arithmetic
  bug is silent there rather than a panic. The regression tests pass under
  `cargo test --release` too, which is what keeps them honest about that.
