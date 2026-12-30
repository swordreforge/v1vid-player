# Audio-test prototype scripts

Standalone synthetic experiments for [docs/audio-test-prototype-plan.md](../../docs/audio-test-prototype-plan.md).
These scripts do **not** import `v1vid`, read a real library, or write the
database. They require Python 3 and NumPy only.

```sh
python3 scripts/audio_test_proto/generate_fixtures.py \
  --output /tmp/opencode/audio-test-proto
python3 scripts/audio_test_proto/analyze_proto.py \
  --fixtures /tmp/opencode/audio-test-proto \
  --report /tmp/opencode/audio-test-proto/report.json
```

- `generate_fixtures.py`: deterministic synthetic 24-bit PCM arrays + manifest
  (fixed seed `20261227`).
- `cliff_v2_bench.py`: deterministic synthetic checks for the cliff-first v2
  detector (cliffs, mirror images, fixed conversion tones, insufficient clips).
- `analyze_v2.py`: cliff-first detector used by the P1 pilots by default
  (`--analyzer v1` selects the frozen P0 prototype).
- `a1_align.py`: generates deterministic 24-bit WAV fixtures, runs the ignored
  Rust A1 evidence test and compares all split evidence fields with
  `analyze_v2.py` (7/7 fixtures match; temporary audio stays under
  `/tmp/opencode`).
- `analyze_proto.py`: native-rate per-channel STFT summary, coarse cutoff
  candidate scan, and 10 ms short-window peak-hold high-frequency veto.

Thresholds in `analyze_proto.py` are prototype-only. See
[`docs/audio-test-prototype-results.md`](../../docs/audio-test-prototype-results.md)
for the first run and known limitations.

P2 filter and encoder benches:

```sh
python3 scripts/audio_test_proto/filter_bench.py \
  --report /tmp/opencode/audio-test-proto-p2/filter-report.json
python3 scripts/audio_test_proto/encoder_bench.py \
  --work-dir /tmp/opencode/audio-test-proto-p2/work \
  --report /tmp/opencode/audio-test-proto-p2/encoder-report.json
```

`encoder_bench.py` also requires the local `flac` and `metaflac` binaries.

Long-file streaming memory bench (read-only WavPack input, external `wvunpack`):

```sh
python3 scripts/audio_test_proto/stream_bench.py \
  --wavpack /path/to/album.wv \
  --cue /path/to/album.cue \
  --report /tmp/opencode/audio-test-proto-p2/stream-report.json
```

`stream_bench.py` streams raw PCM from `wvunpack` stdout through a chunked
equivalent of the filter bench (2 s chunks by default), never writes decoded
audio to disk, and records parent/child peak RSS, output frame count, clipping
and output SHA-256 for every allowed target rate. `--limit-seconds` is only for
a quick smoke test.

P3 malformed fixtures and fuzz seeds:

```sh
python3 scripts/audio_test_proto/p3_bad_fixtures.py \
  --output /tmp/opencode/audio-test-proto-p3-bad \
  --corpus-dir fuzz/corpus/audio_test
```

The script reads only the checked-in FLAC/WavPack/APE/TTA/SHN, the FATE DST DSDIFF reference
seed and small lossy comparison fixtures plus synthesized PCM/RF64/AIFF/DSF/DSDIFF; it writes
deterministic valid/bad containers and a SHA-256 manifest (including DSD validation cases).
`tta_fixtures.py` generates the three deterministic TTA fixtures from fixed-seed synthetic
PCM through external `ffmpeg -c:a tta` (fixture generator only, never a runtime dependency).
`shn_fixtures.py` writes deterministic WAV/AIFF-wrapped Shorten v2 fixtures (DIFF0..3, QLPC,
ZERO, BLOCKSIZE, u8/s16hl/s16lh) from a fixed-seed synthetic PCM source; FFmpeg is only an
optional decode oracle during development.

```sh
python3 scripts/audio_test_proto/shn_fixtures.py --output-dir /tmp/opencode/shn-fixtures
```

P3 long-file strict decode + cancellation stress (slow debug test):

```sh
python3 scripts/audio_test_proto/p3_long_stress.py \
  --work-dir /tmp/opencode/audio-test-proto-p3 \
  --minutes 10

python3 scripts/audio_test_proto/p3_long_stress.py \
  --format wavpack \
  --work-dir /tmp/opencode/audio-test-proto-p3-wv \
  --minutes 10
```

The script generates a deterministic long FLAC (`flac` CLI) or WavPack
(`wavpack` CLI, raw PCM over stdin) in the temporary work directory, runs the
matching ignored Rust stress test with `V1VID_AUDIO_TEST_LONG_FLAC` /
`V1VID_AUDIO_TEST_LONG_WAVPACK`, prints the test metrics and writes a JSON
report. It never writes decoded PCM to disk. External encoders are only test
fixture generators.

P1 authorized model-artifact pilot (read-only; external `flac`/`metaflac` are
only decode/inspection oracles):

```sh
python3 scripts/audio_test_proto/p1_pilot.py \
  --samples-dir /path/to/ACE-Music-V1-Flash/outputs/artifacts \
  --manifest scripts/audio_test_proto/p1_artifacts_manifest.json \
  --report /tmp/opencode/audio-test-proto-p1/report.json
```

The manifest groups decoder variants and slices of the same model run so they
count as one observation. The pilot records why this small artifact set cannot
release production thresholds. Both pilots default to the cliff-first v2
detector (`analyze_v2.py`: steep band-limit cliffs, mirror images, fixed
conversion tones; no "HF presence" decision); pass `--analyzer v1` to reproduce
the frozen P0 analyzer results in the historical report. Derived ideal 48→96
kHz copies are analyzed in memory only and reported separately from direct
files.

P1 local library observation pilot (read-only, anonymized report):

```sh
python3 scripts/audio_test_proto/p1_library_pilot.py \
  --library-root "$HOME/音乐" \
  --report /tmp/opencode/audio-test-proto-p1-library/report.json \
  --selection-paths /tmp/opencode/audio-test-proto-p1-library/selected-paths.txt
```

The scan probes FLAC/WAV headers only, deterministically selects one file per
parent directory across supported sample-rate/bit-depth strata (60–360 s,
≤18M frames), decodes with external `flac`/WAV oracles, and runs the selected
analyzer (v2 cliff-first by default, `--analyzer v1` for the frozen P0 one).
The report records anonymized IDs, hashes and aggregates, never file names or
full paths. Library provenance is unknown, so this is observation-only and
cannot release production thresholds. The optional path list is local-only for
the ignored strict-reader test:

```sh
V1VID_AUDIO_TEST_REAL_LIST=/tmp/opencode/audio-test-proto-p1-library/selected-paths.txt \
  cargo test -p v1vid-core --lib audio_test::tests::p1_real_samples_strict_read -- --ignored --nocapture

# WavPack header scan + 1 s SeekSpan smoke on authorized local .wv files
V1VID_AUDIO_TEST_REAL_LIST=/tmp/opencode/wavpack-paths.txt \
  cargo test -p v1vid-core --lib audio_test::tests::p1_real_wavpack_span_smoke -- --ignored --nocapture
```

Known-positive real album check (user-provided archive, extract FLACs to a temp
directory only; never commit the audio):

```sh
python3 scripts/audio_test_proto/p1_pilot.py \
  --samples-dir /tmp/opencode/audio-test-proto-p1-known/extracted \
  --manifest scripts/audio_test_proto/p1_known_upsample_manifest.json \
  --report /tmp/opencode/audio-test-proto-p1-known/report-album.json
```

The manifest groups all 13 tracks of the user-confirmed upsampled 192 kHz/24-bit
album as one release cluster while still carrying per-track rows. The v2
detector identifies the album via fixed 48/72 kHz converter tones; its average
spectrum has no qualifying steep cliff (reported as `cliffs=[]`).

Rust A1 core alignment:

```sh
python3 scripts/audio_test_proto/a1_align.py \
  --work-dir /tmp/opencode/audio-test-a1-align
```

The Rust core lives in `crates/v1vid-core/src/audio_test/{spectrum,evidence}.rs`.
It streams the strict reader twice (max window RMS, then active-window PSD) with
bounded memory, checks cancellation between chunks and returns split evidence
(`band_limit_cliffs`, `mirror_images`, `fixed_conversion_tones`,
`ultrasonic_content`, `insufficient`) without any production classification or
target list. Authorized local samples can be compared with the ignored test
using `V1VID_AUDIO_TEST_EVIDENCE_LIST` (one path per line) or
`V1VID_AUDIO_TEST_EVIDENCE_DIR`; paths are printed only to the local terminal.
Long-file stress uses `V1VID_AUDIO_TEST_LONG_FLAC` or `V1VID_AUDIO_TEST_LONG_WAVPACK` and prints peaks/cancel
latency without writing decoded PCM. The same read-only core is wired to the
daemon as `library.audio_test.{analyze,status,result,detail,cancel}` and
`v1vid ctl audio-test {analyze,status,result,detail,cancel}` (`--full`/`--quick`
modes, `paths`/`high_rate`/`library` scopes, 50-entry pages; quick samples at most
12 × 4 s ranges with coverage metadata and uses span seeks; no targets or writes).
