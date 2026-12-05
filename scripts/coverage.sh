#!/usr/bin/env bash
#
# Line coverage of the UI crate, as a todo generator rather than a gate.
#
#   ./scripts/coverage.sh            # v1vid-ui
#   ./scripts/coverage.sh core       # v1vid-core
#   ./scripts/coverage.sh all        # both
#
# It needs `cargo install cargo-llvm-cov` and the `llvm-tools-preview` rustup
# component. The report is written to target/llvm-cov/ so an editor can open
# the annotated sources; the summary below sorts by *uncovered lines*, because
# a small file at 40% matters less than the page nobody ever opened.
set -euo pipefail

scope="${1:-ui}"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

if ! command -v cargo-llvm-cov >/dev/null; then
    echo "cargo-llvm-cov is not installed: cargo install cargo-llvm-cov" >&2
    exit 1
fi

summary="target/llvm-cov/summary.txt"
mkdir -p target/llvm-cov

run() {
    local package="$1"
    echo "=== $package ==="
    # `--tests` includes the integration tests; `--lib` alone would miss the
    # coverage they add.
    cargo llvm-cov -p "$package" --lib --tests --summary-only >"$summary" 2>&1 || {
        cat "$summary" >&2
        return 1
    }
    python3 - "$summary" <<'PY'
import re
import sys

rows = []
for line in open(sys.argv[1]):
    match = re.match(r"^(\S+)\s+(\d+)\s+(\d+)\s+([\d.]+)%", line)
    if not match:
        continue
    name, total, missed, percent = match.group(1), int(match.group(2)), int(match.group(3)), float(match.group(4))
    if name == "TOTAL":
        print(f"{'TOTAL':>6} {percent:5.1f}% lines, {missed} uncovered")
        continue
    rows.append((missed, total, percent, name))

rows.sort(reverse=True)
print(f"{'uncovered':>9} {'lines':>6} {'line%':>6}  file")
for missed, total, percent, name in rows[:20]:
    print(f"{missed:9d} {total:6d} {percent:6.1f}  {name}")
PY
    echo
}

case "$scope" in
    core) run v1vid-core ;;
    all) run v1vid-ui; run v1vid-core ;;
    *) run v1vid-ui ;;
esac

echo "annotated sources: target/llvm-cov/html/index.html (cargo llvm-cov --html)"
