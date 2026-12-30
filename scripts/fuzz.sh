#!/usr/bin/env bash
#
# Robustness run: every decoder gets a bounded libFuzzer campaign, and the
# script fails if any target produces a crash, hang or OOM artifact.
#
#   ./scripts/fuzz.sh          # 60 s per target
#   ./scripts/fuzz.sh 600      # 10 min per target (nightly job)
#
# It needs a nightly toolchain (libFuzzer + ASan) and `cargo install cargo-fuzz`.
#
# `fuzz/corpus/` holds the curated seeds that are tracked in git. libFuzzer
# writes everything it discovers to a second, ignored directory, so a campaign
# never turns the repository into megabytes of generated inputs; the next run
# still starts from that accumulated corpus.
set -euo pipefail

seconds="${1:-60}"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

targets=(dst_frame dff dsf wavpack ape tta shn aac cue lrc ttml pipeline spatial_ir spatial_hrtf scene rkyv_ipc metadata_text album_refs audio_test)
bin_dir="fuzz/target/x86_64-unknown-linux-gnu/release"
work_dir="fuzz/work"

cargo fuzz build >/dev/null

status=0
for target in "${targets[@]}"; do
    mkdir -p "fuzz/corpus/$target" "fuzz/artifacts/$target" "$work_dir/$target"
    echo "=== $target (${seconds}s) ==="
    if ! "./$bin_dir/$target" \
        -max_total_time="$seconds" \
        -rss_limit_mb=2048 \
        -max_len=262144 \
        -artifact_prefix="fuzz/artifacts/$target/" \
        "$work_dir/$target" "fuzz/corpus/$target"; then
        echo "!!! $target failed; see fuzz/artifacts/$target" >&2
        status=1
    fi
done

if [ "$status" -ne 0 ]; then
    echo
    echo "A decoder crashed. Reproduce with:" >&2
    echo "  ./$bin_dir/<target> <artifact>" >&2
    exit 1
fi

echo "all targets clean"
