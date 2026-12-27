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
