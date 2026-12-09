#!/usr/bin/env bash
#
# Complexity x coverage report for the ranking in docs/code-audit-2026-12.md.
#
#   ./scripts/crap.sh            # v1vid-core
#   ./scripts/crap.sh ui         # v1vid-ui
#   ./scripts/crap.sh all        # both
#
# CRAP(m) = comp(m)^2 * (1 - cov(m)/100)^3 + comp(m): a function scores high
# only when it is both hard to follow and untested. This is a todo generator,
# not a gate -- the threshold stays at cargo-crap's default 30 until the report
# has been read for a while. Coverage comes from the same llvm-cov run as
# scripts/coverage.sh, written to target/cargo-crap/ so an editor can open the
# annotated sources.
#
# It needs `cargo install cargo-llvm-cov cargo-crap` and the
# `llvm-tools-preview` rustup component.
set -euo pipefail

scope="${1:-core}"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

for tool in cargo-llvm-cov cargo-crap; do
    if ! command -v "$tool" >/dev/null; then
        echo "$tool is not installed: cargo install $tool" >&2
        exit 1
    fi
done

out="target/cargo-crap"
mkdir -p "$out"

run() {
    local package="$1" lcov="$out/lcov-$1.info"
    echo "=== $package ==="
    # `--tests` includes the integration tests; `--lib` alone would miss the
    # coverage they add, and CRAP punishes the difference.
    cargo llvm-cov -p "$package" --lib --tests --lcov --output-path "$lcov" >/dev/null

    python3 - "$lcov" <<'PY'
import sys

hit = total = 0
for line in open(sys.argv[1]):
    if line.startswith("LH:"):
        hit += int(line[3:])
    elif line.startswith("LF:"):
        total += int(line[3:])
print(f"lines {hit}/{total} = {100 * hit / total:.1f}%" if total else "no lines")
PY

    cargo crap -p "$package" --lcov "$lcov" --summary | tail -n 3
    cargo crap -p "$package" --lcov "$lcov" --top 12 | tail -n 16
    echo
}

case "$scope" in
    core) run v1vid-core ;;
    ui) run v1vid-ui ;;
    all) run v1vid-core; run v1vid-ui ;;
    *) echo "usage: $0 [core|ui|all]" >&2; exit 2 ;;
esac

echo "machine-readable: cargo crap -p v1vid-core --lcov $out/lcov-v1vid-core.info --all-rows --format json"
