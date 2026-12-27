# v1vid

A local, lyrics-first music player for Wayland (target compositor: niri), written
in Rust. It scans a local library, reads tags, sidecar lyrics and covers, plays
through PipeWire, and ships:

- **Full iced UI** — cover wall, now-playing/lyrics page, equalizer/spatial editor,
  LETECIEL device page, settings/about, queue/playlist drawer, frosted cover-tinted
  shell, and a transparent layer-shell lyrics overlay.
- **`v1vid-lite`** — a CPU-only, main-window-first companion binary built on `taut`
  1.0 for old/low-power machines (no stage renderer, wallpaper layer or overlay;
  library/queue/playlist/lyrics tabs in one window).

The daemon owns the engine and tray and supervises the `ui`/`lyrics` child
processes; both UIs talk to the daemon over local IPC.

## Highlights

- **Formats**: MP3/FLAC/Opus/AAC-LC/HE/xHE-AAC, DSF/DSDIFF (including DST),
  WavPack, Monkey's Audio (APE), WAV/AIFF, CUE virtual tracks.
- **Audio**: PipeWire f32 output; `fixed48` / `follow` / `bitperfect` modes;
  native DSD passthrough (with safe restore journal) and Windows DoP; 16-band
  dynamic-capable EQ; spatial stage (matrix, per-channel EQ, width/balance, bass
  mono, crossfeed, FIR room correction, static SOFA HRTF); loudness compensation;
  ReplayGain/EBU R128; gapless playback and crossfade; output routing/hotplug
  handling; LETECIEL USB DAC controls.
- **UI**: iced 0.14 cover wall with hover/tint/duotone effects, player page with
  synced lyrics, EQ/spatial/device/settings/about pages, queue/playlist drawer,
  UI themes, watermark, Windows `WorkerW` wallpaper mode, and Linux layer-shell
  wallpaper/lyrics surfaces.
- **Lite**: `v1vid-lite` builds selectable CPU rendering with the same daemon and
  IPC; it can start a missing daemon itself (`v1vid daemon`).
- **Data**: SQLite library/playlists and JSON config/state under the XDG data
  dir; caches under `~/.cache/v1vid`.

Detailed verified behavior and known limitations: `docs/feature-status.md`.
Detailed design choices: `docs/design-decisions.md`. Architecture references:
`docs/process-model.md`, `docs/ipc-architecture.md`,
`docs/engine-architecture.md`, `docs/ui-architecture.md`, `docs/lite-ui.md`.

## Build

```bash
cargo build --release
cargo build --release -p v1vid-lite   # optional CPU-only companion
```

Toolchain: the release profile uses `panic = "abort"`; stable accepts it. The
workspace declares `rust-version = "1.89"` (the `rusqlite`/SQLite floor), but
`oxideav-wavpack`/`oxideav-ape` require Rust 1.95+, so the effective build
toolchain must be at least 1.95.

System requirements: PipeWire (`libpipewire-0.3`), ALSA (`libasound2-dev`),
wayland-client and SQLite (bundled via `rusqlite`). Output selection and native
DSD also use `pactl`, `pw-dump`, `pw-cli` and `pw-link`; the font picker uses
`fc-list`. The LETECIEL device page needs the udev rule:
copy `docs/70-leteciel-dac.rules` to `/etc/udev/rules.d/` and reload udev;
without it the page still shows USB identity and reports `USB 权限受限`.

Prebuilt Linux artifacts cover x86_64/aarch64 glibc and Alpine musl; a riscv64
glibc build is a manual QEMU spike. Windows type-checks for
`x86_64-pc-windows-msvc` and `.github/workflows/windows.yml` builds a static-CRT
zip with `v1vid.exe`, console-less `v1vid-ui.exe`, `v1vid.ico`, and a native
`Shell_NotifyIcon` tray. Windows hardware isn't tested here; see
`docs/cross-platform.md` and `docs/windows-tray.md`.

## Run

```bash
v1vid open       # desktop-entry role: show the window, else start the daemon
v1vid daemon     # engine + tray + supervisor (default with no argument)
v1vid ui         # full iced main window (normally spawned by the daemon)
v1vid lyrics     # desktop lyrics overlay (normally spawned by the daemon)
v1vid ctl ...    # talk to the running daemon
v1vid-lite       # CPU-only companion window; starts the daemon if needed
```

`state.json` selects which daemon children run. Only one daemon may run per
session; a second one would replace the control socket and reopen the audio
device, so it refuses to start. The tray menu toggles the main window/lyrics.

### Headless capture

`v1vid capture` renders the real `App` view through iced_wgpu's offscreen renderer
without a compositor, window or audio device; it can snapshot a real library or
use `--synthetic`. Full options and limits are in `docs/headless-capture.md`.

```bash
cargo run --release -p v1vid --bin v1vid -- capture \
  --scene player --out frames/player --width 1100 --height 720 --frames 1
```

### Packaging

`packaging/v1vid.desktop` runs `v1vid open`. `scripts/package.sh` builds the
install tree (binary, desktop file, icon, AppStream metainfo, LETECIEL udev rule)
and the release tarball; `packaging/aur/` has source and binary AUR packages.
Icon source is `assets/icon/v1vid.svg` (`scripts/icons.sh` rasterises it).
See `docs/packaging.md` for install paths, the Noctalia launcher note and the
`v1vid-lite` packaging status.

### CLI

```bash
v1vid ctl status
v1vid ctl play /path/to/song.flac
v1vid ctl next
v1vid ctl seek 42000
v1vid ctl quality follow       # fixed48 / follow / bitperfect
v1vid ctl dsd auto             # auto / pcm / native / dop
v1vid ctl volume 0.6
v1vid ctl output set <sink>
v1vid ctl analyze              # background EBU R128 scan
v1vid ctl vocal analyze        # user-initiated vocal/instrumental classification
v1vid ctl vocal snapshot       # revision + per-track class/score/source
v1vid ctl organize plan        # album-directory dry-run move plan
v1vid ctl organize apply       # confirm token; move/split albums (stop playback first)
v1vid ctl organize rollback    # restore the latest applied move journal
v1vid ctl slim analyze         # read-only duplicate/slim report
v1vid ctl refs list            # album-reference projection (active/invalid)
v1vid ctl refs verify          # read-only manifest/disk/DB diagnostic
v1vid ctl refs remove <path|id> --confirm  # remove manifest entry/virtual row only
v1vid ctl lyrics on            # toggle lyric overlay
v1vid ctl quit
```

More examples (EQ/spatial, DAC, queue, roots, loudness, ReplayGain) are in
`docs/cli.md`.

## Layout

```text
crates/v1vid-core/   engine: DB (+ playlists), scanner, tags, LRC, player, PipeWire/output routing, IPC, supervisor
crates/v1vid-ui/     iced main window (wall, player/lyrics, EQ/spatial, device, settings/about) + lyrics overlay
crates/v1vid-lite/   CPU-only taut main window (library/queue/playlists/lyrics tabs)
crates/v1vid-tool/   pure-Rust leaf library: vocal/instrumental classifier (embedded MusicNN weight)
crates/v1vid/        one binary: daemon / ui / lyrics / ctl
```

Key data paths (Windows uses `%APPDATA%\v1vid\` and `%LOCALAPPDATA%\v1vid\`):

- `~/.local/share/v1vid/library.db` — SQLite library, playlists and playlist items
- `~/.local/share/v1vid/config.json` — music roots, volume, DSD/EQ/spatial/loudness/
  ReplayGain modes, preferred output sink
- Default library: system music directory (`~/音乐` or `~/Music` on Linux,
  `%USERPROFILE%\Music` on Windows) unless `config.json.music_roots` is set;
  edit via settings or `v1vid ctl roots add <path>` (saves config and scans)
- `~/.local/share/v1vid/state.json` — desired UI/lyrics state and pending UI surface
- `~/.local/share/v1vid/ui.json` — UI preferences (view, eq section, default view,
  wheel direction, font/text scale, themes, watermark, stage scene, scales)
- `~/.local/share/v1vid/themes/` `scenes/` `shaders/` — user themes, stage scenes, GLSL
- `$XDG_RUNTIME_DIR/v1vid/control.sock` — Unix IPC socket (Windows: per-user named pipe)
- `~/.cache/v1vid/` — lyrics, covers, wall thumbnails (`thumbs-v2/`), frosted backdrops (`frost/`)

## Documentation

- `docs/feature-status.md` — verified behavior and full known-limitations list
- `docs/design-decisions.md` — product/design decisions locked so far
- `docs/process-model.md`, `docs/ipc-architecture.md`,
  `docs/engine-architecture.md`, `docs/ui-architecture.md`, `docs/lite-ui.md` —
  architecture references
- `docs/ipc-slimming.md`, `docs/rkyv-ipc-plan.md`, `docs/library-sync-plan.md` —
  IPC/snapshot/rkyv design notes
- `docs/lyrics-stage.md`, `docs/scene-fields.md`, `docs/shader-support.md`,
  `docs/ui-theme.md`, `docs/wall-effects.md` — UI/stage/theme references
- `docs/wasapi.md`, `docs/cross-platform.md`, `docs/windows-wallpaper.md`,
  `docs/windows-tray.md` — platform references
- `docs/testing.md`, `docs/headless-capture.md`, `docs/refactor-plan.md`,
  `docs/packaging.md`, `docs/cli.md` — workflows and tooling
- `docs/code-quality-audit-2026-12-26.md` — overall code quality and large-file
  module split audit

## License

MIT; see [`LICENSE`](LICENSE). The AAC decoder is the exception: it is the
Fraunhofer FDK AAC library under its own license, which grants no patent rights
and needs its notice carried with binaries. The DST decoder is an MIT-licensed
port; MIT says nothing about patents and DST is part of MPEG-4 Audio, so no
patent licence is claimed. [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md)
has that text, the DST port attribution, and every other third-party notice.
