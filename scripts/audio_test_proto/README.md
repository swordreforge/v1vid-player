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
