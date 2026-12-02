#!/usr/bin/env bash
# Full-window screenshots of the lyrics stage, without a real display.
#
# Usage:
#   scripts/stage-shot.sh [--out DIR] [--seconds 2,5,9] [--play FILE]
#                         [--attach] [--output NAME] [--keep]
#
# Default mode starts a private sway with the headless backend, launches the UI
# with V1VID_VIEW=stage, and captures with grim. --attach skips the compositor
# and captures the current WAYLAND_DISPLAY instead (for a niri session).
#
# Requirements: grim; sway and swaymsg for the headless mode; a running v1vid
# daemon; a GPU or software Vulkan that can back wgpu. The daemon is shared, so
# the track that is playing is what the stage will show.
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
out="$root/target/stage-shots"
seconds=(2 5 9)
play=""
attach=0
output=""
keep=0

usage() {
    sed -n '2,14p' "${BASH_SOURCE[0]}"
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --out) out=${2:?--out needs a directory}; shift 2 ;;
        --seconds) IFS=, read -r -a seconds <<< "${2:?--seconds needs a list}"; shift 2 ;;
        --play) play=${2:?--play needs a file}; shift 2 ;;
        --attach) attach=1; shift ;;
        --output) output=${2:?--output needs a name}; shift 2 ;;
        --keep) keep=1; shift ;;
        -h|--help) usage; exit 0 ;;
        *) echo "unknown option: $1" >&2; usage >&2; exit 2 ;;
    esac
done

need() {
    command -v "$1" >/dev/null 2>&1 || {
        echo "missing: $1" >&2
        exit 1
    }
}

need grim
if [[ $attach -eq 0 ]]; then
    need sway
    need swaymsg
fi

bin=${V1VID_BIN:-}
if [[ -z $bin ]]; then
    for candidate in "$root/target/release/v1vid" "$root/target/debug/v1vid"; do
        if [[ -x $candidate ]]; then
            bin=$candidate
            break
        fi
    done
fi
[[ -n $bin && -x $bin ]] || {
    echo "build the binary first: cargo build --release" >&2
    exit 1
}

if ! "$bin" ctl status >/dev/null 2>&1; then
    echo "warning: the v1vid daemon is not reachable; the stage will show no lyrics" >&2
elif [[ -n $play ]]; then
    "$bin" ctl play "$play" >/dev/null
    sleep 1
fi

mkdir -p "$out"
runtime=${XDG_RUNTIME_DIR:-}
if [[ -z $runtime || ! -d $runtime ]]; then
    echo "XDG_RUNTIME_DIR must point at an existing directory" >&2
    exit 1
fi

tmp=$(mktemp -d)
config="$tmp/sway.conf"
log="$tmp/session.log"
display="wayland-v1vid-stage-$$"
app_pid=""
sway_pid=""

cleanup() {
    if [[ -n $app_pid ]]; then
        kill "$app_pid" 2>/dev/null || true
    fi
    if [[ -n $sway_pid ]]; then
        kill "$sway_pid" 2>/dev/null || true
    fi
    if [[ $keep -eq 1 ]]; then
        echo "session log: $log" >&2
    else
        rm -rf "$tmp"
    fi
}
trap cleanup EXIT

if [[ $attach -eq 0 ]]; then
    cat > "$config" <<'EOF'
output HEADLESS-1 resolution 1280x800
EOF

    # A private socket name keeps the run from colliding with the real session.
    env WLR_BACKENDS=headless WLR_RENDERER=pixman WAYLAND_DISPLAY="$display" \
        sway -c "$config" >"$log" 2>&1 &
    sway_pid=$!

    for _ in $(seq 1 100); do
        [[ -S "$runtime/$display" ]] && break
        sleep 0.1
    done
    if [[ ! -S "$runtime/$display" ]]; then
        echo "sway did not start; log follows" >&2
        cat "$log" >&2
        exit 1
    fi

    export WAYLAND_DISPLAY="$display"
else
    if [[ -z ${WAYLAND_DISPLAY:-} ]]; then
        echo "--attach needs WAYLAND_DISPLAY" >&2
        exit 1
    fi
fi

export V1VID_VIEW=stage
"$bin" ui >>"$log" 2>&1 &
app_pid=$!

if [[ $attach -eq 0 ]]; then
    ready=0
    for _ in $(seq 1 100); do
        if swaymsg -t get_tree 2>/dev/null | grep -q '"app_id": "v1vid"'; then
            ready=1
            break
        fi
        sleep 0.1
    done
    if [[ $ready -eq 0 ]]; then
        echo "the v1vid window never appeared; log follows" >&2
        tail -n 40 "$log" >&2
        exit 1
    fi
else
    # No sway tree to poll; give the window time to map.
    sleep 2
fi

for index in "${!seconds[@]}"; do
    sleep "${seconds[$index]}"
    file="$out/stage-$index.png"
    if [[ -n $output ]]; then
        grim -o "$output" "$file"
    else
        grim "$file"
    fi
    echo "$file"
done
