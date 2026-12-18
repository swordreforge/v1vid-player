# v1vid

A local, lyrics-first music player for Wayland, written in Rust.

Current state: **Phase 0 vertical slice, with a UI pass on top**. It scans a local
library, reads tags and sidecar LRC, plays through PipeWire, and shows a frosted,
cover-tinted iced window: a cover wall (`曲库`), a now-playing/lyrics page (`播放`), an
equalizer/spatial editor (`均衡`), a LETECIEL device page (`设备`), a settings page (`设置`), a
queue/playlist drawer,
output-sink selection with hotplug pause/notice, and a transparent layer-shell lyrics
overlay. The daemon owns the engine and tray and supervises the `ui`/`lyrics` children.

## Decisions locked so far

- **Pure Rust**: no C++/Qt, no Java/Python in the product.
- **UI**: iced 0.14 + `iced_exwlshell` 0.21.4 (the maintained successor of
  `iced_layershell`; 0.19.1 currently fails to compile against the newest
  `winit-core`). The main shell is transparent and tinted from the current cover
  (or the selected `ui_theme`);
  the cover wall, the frosted backdrop, the per-cover accent and the floating bars
  are drawn in-app (see `crates/v1vid-ui/src/{wall,frost,palette,glass,canvas,ui_theme,watermark}.rs`).
- **Audio output**: `pipewire` 0.10 directly, f32 stereo. Three quality modes:
  `fixed48` (everything resampled to 48 kHz), `follow` (the stream and the PipeWire
  graph follow the track's own rate so nothing is resampled) and `bitperfect`
  (`follow` plus bypassing software volume, EQ, spatial processing, loudness
  compensation, crossfeed, ReplayGain and crossfade; volume moves to the DAC's
  hardware mixer).
- **EQ**: 16 bands of RBJ biquads from the `biquad` crate, designed at the connected
  stream rate, plus an optional level-dependent stage per band. Dynamic cut/boost
  uses an original TPT SVF detector/apply pair, so a band ducks above its threshold
  or lifts below it without redesigning coefficients. No look-ahead, no EasyEffects
  import yet, and PCM only: native DSD bypasses it. Parameter-EQ bands are
  stereo-linked; per-channel L/R and Mid/Side static equalisation lives in the
  spatial stage below.
- **Spatial processing**: an optional stage after EQ and before loudness
  compensation (`EQ -> spatial -> loudness -> volume -> limiter`): 2x2 matrix
  presets, mutually exclusive L/R or Mid/Side static channel EQ, width/balance,
  IIR bass mono, configurable crossfeed, optional static SOFA HRTF binaural
  (bundled MIT KEMAR Normal/Large, CC BY 4.0 Meta SS2 A/B, or a custom
  `.sofa` path; virtual stereo
  speakers at ±30°, mix/preamp, crossfeed bypassed while active) and FIR
  room-correction convolution with dry/wet, preamp, pre-delay, peak normalization
  and latency-compensated position.
  Named spatial presets and optional EQ-preset binding live in `config.json.spatial`;
  bit-perfect, DoP and native DSD bypass the stage. Details are in the feature
  section and `docs/eq-spatial-plan.md`.
- **Loudness compensation**: an optional volume-dependent bass/treble lift derived
  from the ISO 226:2003 equal-loudness contours. It only boosts as the software
  volume goes down (1.0 is neutral), uses a 130 Hz low shelf and a 10 kHz high
  shelf, and bypasses itself in `bitperfect` and native DSD. It is relative, not
  an SPL-calibrated loudness control: `ctl loudness amount` scales the whole curve.
- **Decode**: Symphonia 0.6 for common containers; native Opus via `rusty-opus`
  (Ogg demux by Symphonia); AAC-LC/HE-AAC/xHE-AAC via `fdk-aac-rs` (MP4 demux by
  Symphonia); WavPack via `oxideav-wavpack` (header-scanned block index, per-block
  decode, `.wvc` correction files ignored, DSD payloads rejected); Monkey's Audio
  via `oxideav-ape` (whole-file mmap + frame decode, bit-exact against the reference);
  native DSF/DSD64/128/256/512/1024 and DSDIFF (`.dff`, uncompressed) via a multi-stage FIR PCM
  converter. WMA remains later work.
- **CUE sheets**: a single-`FILE` sheet with two or more `INDEX 01` offsets turns the
  whole-file album into virtual tracks (one row per span, tags from the sheet). The
  underlying file stops being listed on its own; multi-`FILE` "tracks+.cue" rips are
  left as individual files.
- **DSD output**: `dsd_mode = auto|pcm|native|dop` (default `auto`). `auto` tries
  native PipeWire DSD passthrough and falls back to the FIR→PCM path. Native mode
  temporarily switches the DAC to Pro Audio, creates a DSD passthrough stream, and
  restores the previous profile/default sink afterwards. `dop` is the explicit
  Windows opt-in: DSD64/128 are packed into 176.4/352.8 kHz 24-bit PCM for DACs that
  understand DoP markers; unsupported rates fall back to PCM.
- **Tags**: lofty 0.24; DSF and DSDIFF read their ID3v2 tag (DSDIFF from the `ID3 ` chunk).
- **Lyrics**: local LRC sidecar first, then embedded tags, then an online lookup
  through `api.vkeys.cn` (search + lyric). Encoding detection covers
  UTF-8/UTF-16/GBK/GB18030; online results are cached under `~/.cache/v1vid/lyrics/`.
  The online lookup runs in the background, so a track without local lyrics shows
  none for a moment and fills in when the lookup finishes. A track with no result
  anywhere is asked about again after 10 minutes.
  Embedded USLT/SYLT is not implemented yet.
- **Compositor target**: niri (wlr-layer-shell). GNOME fallback is not implemented yet.
- **Process model**: one binary, multiple roles; the daemon owns the engine and tray,
  and supervises `ui` / `lyrics` child processes.

## Build

```bash
cargo build            # debug
cargo build --release  # release binary
```

Toolchain: the release profile uses `panic = "abort"`, which stable accepts. The
workspace manifest declares `rust-version = "1.89"` (the `rusqlite`/SQLite floor),
but `oxideav-wavpack`/`oxideav-ape` declare Rust 1.95+, so the effective build
toolchain must be at least 1.95.

System requirements: PipeWire (`libpipewire-0.3`), ALSA (`libasound2-dev`),
wayland-client, SQLite (via the bundled `rusqlite`). Output selection and native DSD
also use the PipeWire CLI tools (`pactl`, `pw-dump`, `pw-cli`, `pw-link`); the font
picker lists installed families through fontconfig (`fc-list`).

Prebuilt Linux artifacts cover x86_64/aarch64 on glibc and Alpine musl; a
riscv64 glibc artifact is a manual QEMU spike. Windows builds type-check for
`x86_64-pc-windows-msvc`, and `player/output/windows.rs` implements shared
fixed48 plus exclusive follow and bitperfect (endpoint volume, source-width
integer containers, shared fallback when the endpoint rejects the track rate),
opt-in DSD-over-DoP, and a notification-driven output monitor with an optional
`IPolicyConfig` claim. `.github/workflows/windows.yml` builds a static-CRT
`v1vid-x86_64-pc-windows-msvc.zip` with `v1vid.exe`, the console-less
`v1vid-ui.exe` and `v1vid.ico` (also embedded in both executables), plus a
native `Shell_NotifyIcon` tray (T1: main-window toggle
and quit; T2: play/pause, previous/next and a now-playing tooltip); it has not
been tested on Windows hardware here. See
`docs/cross-platform.md` for the build matrix, runtime dependencies and the
local musl commands, and `docs/windows-tray.md` for the tray phases.

The optional `设备` tab reads LETECIEL vendor status over USB and allows stop-gated
writes for filter/output/DAC class/HVC/LED/balance. Install `docs/70-leteciel-dac.rules`
(copy it to `/etc/udev/rules.d/`, then reload udev) to allow the active session to
read firmware/filter/output/DAC-class state without root; without it the page still
shows USB identity and reports `USB 权限受限`.

## Run

```bash
v1vid open       # what the desktop entry runs: show the window, else start the daemon
v1vid daemon     # start engine + tray + supervisor (default)
v1vid ui         # main window (normally spawned by the daemon)
v1vid lyrics     # desktop lyrics overlay (normally spawned by the daemon)
v1vid ctl ...    # talk to the running daemon
v1vid capture --scene wall --out frames/wall  # headless iced_wgpu frames
```

`v1vid` with no argument is `daemon`. The daemon starts the UI and/or lyrics based on
`~/.local/share/v1vid/state.json`; the tray menu toggles them. `all` is currently an
alias for `daemon` (in-process UI is not wired yet). Only one daemon may run per
session: a second one would replace the control socket and open the same audio
device again (which is how native DSD ended up with an ALSA `EIO`), so it now
refuses to start.

### Headless capture

`v1vid capture` renders the real `App` view through the iced `UserInterface`
loop and `iced_wgpu`'s offscreen headless renderer, without a Wayland
compositor, window or audio device. By default it copies the local v1vid data
directory (library database + WAL, config, stage scene and shaders) read-only
into a temporary tree and renders that real library: real covers, real lyric
files, the configured EQ preset, real decoded spectrum and EBU R128 loudness
blocks, plus the app's own hover/drag/lyric message handling. `--synthetic`
forces a deterministic generated fixture (18 albums/72 tracks) and
`--data-dir <DIR>` picks another snapshot directory. Source media is only read,
never modified.

```bash
# one still
cargo run --release -p v1vid --bin v1vid -- capture \
  --scene player --out frames/player --width 1100 --height 720 --frames 1

# a 6 s / 24 fps clip
cargo run --release -p v1vid --bin v1vid -- capture \
  --scene stage --out frames/stage --width 1100 --height 720 \
  --fps 24 --frames 144

ffmpeg -framerate 24 -i frames/stage/frame-%04d.png \
  -an -c:v libvpx-vp9 -b:v 0 -crf 35 -row-mt 1 -pix_fmt yuv420p stage.webm
```

Scenes: `wall` (cover wall), `player` (now playing + lyrics), `stage`
(lyrics performance scene) and `eq` (equalizer page). Frames are written as
`frame-0000.png`, `frame-0001.png`, … The capture is an in-process iced_wgpu
render of the real view tree, not a hardware desktop recording: compositor
blur, real wallpaper transparency and LETECIEL hardware state are outside the
image. See `docs/headless-capture.md`.

### Desktop entry

`packaging/v1vid.desktop` runs `v1vid open`: with a daemon already running it
asks it for the main window, otherwise it starts the daemon with the UI shown.

`scripts/package.sh` builds the install tree — binary, desktop file, icon,
AppStream metadata and the LETECIEL udev rule — and optionally the tarball the
release workflow publishes:

```bash
./scripts/package.sh target/release/v1vid /tmp/v1vid-x86_64.tar.gz
sudo cp -a dist/v1vid-*/usr/ /
```

`packaging/aur/` holds the two AUR packages: `v1vid` builds from source with
the distribution's stable rust, `v1vid-bin` installs the release tarball.
`assets/icon/v1vid.svg` is the icon source (original geometry, accent taken
from `palette.rs`); `./scripts/icons.sh` rasterises the committed hicolor sizes
after editing it.

**Noctalia's launcher in this setup only launches system-installed entries/binaries.**
User-level install (`~/.local/share/applications` + `~/.local/bin`) may appear but
clicking it does nothing because Noctalia does not inherit that PATH. Use the
system-wide install (the binary copy needs root):

```bash
./scripts/package.sh target/release/v1vid
sudo cp -a dist/v1vid-*/usr/ /
sudo update-desktop-database /usr/share/applications 2>/dev/null || true
```

The third file that matters is `LICENSE`/`THIRD_PARTY_NOTICES.md`: the AAC
decoder's license requires its text to accompany binary distributions, which
`package.sh` installs under `/usr/share/licenses/v1vid/`. See
[`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).

For launchers that do see user-level entries, install to `~/.local/bin` and
`~/.local/share` instead; ensure `~/.local/bin` is on `PATH`.


### CLI examples

```bash
v1vid ctl status
v1vid ctl dac            # read-only LETECIEL USB DAC status
v1vid ctl dac set filter 4   # stop playback first; filter 0..4
v1vid ctl dac balance 0 5    # left/right attenuation, 0..200
v1vid ctl output              # list output sinks (★ = preferred)
v1vid ctl output set <sink>   # switch system default and remember as preferred
v1vid ctl output preferred    # show the preferred sink and whether it is plugged in
v1vid ctl output preferred off
v1vid ctl list
v1vid ctl scan
v1vid ctl roots                  # list scan roots
v1vid ctl roots add /music/extra # save and scan immediately
v1vid ctl roots remove /music/extra
v1vid ctl play /path/to/song.flac
v1vid ctl queue 0 /path/a.flac /path/b.flac
v1vid ctl pause
v1vid ctl resume
v1vid ctl stop
v1vid ctl next
v1vid ctl prev
v1vid ctl seek 42000
v1vid ctl loop all       # off = stop after current; all = loop queue; one = repeat current
v1vid ctl crossfade 3000
v1vid ctl dsd auto        # auto / pcm / native / dop (dop: Windows)
v1vid ctl quality follow  # fixed48 / follow / bitperfect (no arg: show)
v1vid ctl eq on           # on / off
v1vid ctl eq get          # current preset + saved presets
v1vid ctl eq import /path/to/ParametricEQ.txt
v1vid ctl eq band 1 low_shelf 120 3.5 0.7
v1vid ctl eq dyn 1 -30 3 5 120 8 cut   # band, threshold, ratio, attack, release, range, cut/boost
v1vid ctl eq preset save my-room
v1vid ctl eq preset list   # load <name> / delete <name>
v1vid ctl eq preset bind my-eq my-room  # bind an EQ preset to a spatial preset
v1vid ctl spatial on      # on / off / get / set <file>
v1vid ctl spatial ir /path/to/room.wav  # load/apply an FIR room-correction IR
v1vid ctl spatial preset save my-room   # list / load <name> / delete <name>
v1vid ctl loudness on      # on / off / amount <0..1>
v1vid ctl crossfeed off|weak|strong
v1vid ctl replaygain track # off / track / album
v1vid ctl replaygain target -18
v1vid ctl analyze          # background EBU R128 scan
v1vid ctl analyze status   # progress/status
v1vid ctl analyze force    # re-analyze everything
v1vid ctl volume 0.6
v1vid ctl hwvolume 0.6   # native DSD hardware volume (persisted in config.json)
v1vid ctl lyric
v1vid ctl ui on
v1vid ctl lyrics on
v1vid ctl lyrics background   # overlay (default) or background layer
v1vid ctl quit
```

## Layout

```
crates/v1vid-core/   engine: DB (+ playlists), scanner, tags, LRC, player, PipeWire/output routing,
                     IPC, supervisor
crates/v1vid-ui/     iced main window (wall, drawer, EQ/spatial pages, device page, cover palette,
                     themes, watermark, frost, glass) + iced_exwlshell lyrics overlay
crates/v1vid/        one binary: daemon / ui / lyrics / ctl
```

State and config:

- `~/.local/share/v1vid/library.db` — SQLite library, playlists and playlist items
- `~/.local/share/v1vid/config.json` — music roots, volume, hardware volume, DSD/EQ/loudness/spatial
  (including FIR IR path)/ReplayGain modes, preferred output sink (node name, ALSA
  card name, description)
- 默认曲库：系统音乐目录（Linux 的 XDG 音乐目录，通常是 `~/音乐` 或 `~/Music`；Windows 的
  `%USERPROFILE%\Music`）。`config.json` 显式写了 `music_roots` 后以配置为准；用设置页或
  `v1vid ctl roots add <path>` 修改，daemon 会写回配置并立即扫描
- `~/.local/share/v1vid/state.json` — desired UI/lyrics state
- `~/.local/share/v1vid/ui.json` — UI preference (last active view, EQ page section
  `eq_section`, cold-start page, wheel direction, UI font family, text scale, stage
  scene `stage_scene`, shader buffer scale `shader_scale`, last artwork `last_cover`,
  UI theme `ui_theme`, `watermark`)
- `~/.local/share/v1vid/themes/` — user UI themes (`<name>.json`, see `docs/ui-theme.md`)
- `~/.local/share/v1vid/scenes/` — lyrics stage scene JSON
- `~/.local/share/v1vid/shaders/` — Shadertoy-style GLSL used by a scene background
- `$XDG_RUNTIME_DIR/v1vid/control.sock` — IPC socket
- `~/.cache/v1vid/` — cache（歌词、内嵌封面、墙缩略图 `thumbs-v2/`、毛玻璃底图 `frost/`）
- Windows：同样的数据和配置在 `%APPDATA%\v1vid\`，缓存在 `%LOCALAPPDATA%\v1vid\`；
  IPC 是每用户命名管道，不是 `control.sock`

## Verified so far

- MP3/FLAC tag reading via lofty: title, artist, album, album artist, track/disc number,
  year, genre, duration, bitrate, sample rate, channels; ID3v2/ID3v1 are handled by lofty.
- Cover art: embedded ID3/FLAC/MP4/Ogg pictures are extracted to
  `~/.cache/v1vid/covers`, and so are APEv2 `Cover Art (Front)` items in WavPack,
  Monkey's Audio and MP3 files (lofty keeps those out of its unified picture list, so
  the scan reads the tag itself). The sidecar fallback (`cover`/`folder`/`front`/
  `album`/`artwork` images in the same directory, or a single image file) is a guess,
  so it is off by default through `config.json.strict_covers = true`: a track without
  an embedded picture shows no cover. The settings page's 「封面严格模式」 row toggles
  it and rescans.
- Cover palette/theme: a worker thread prepares the current cover from its 480px
  thumbnail (the full image is never decoded on the UI thread). The thumbnail is
  reduced to a 32×32 sample, which buckets pixels by hue (weighted by saturation and mid lightness) and derives an accent, a
  translucent window tint, panel/text/muted colors. No cover or no usable color falls
  back to the app's own deep tint rather than iced's neutral grey. When no theme owns
  the palette, track/cover changes (including a same-path cover file with a new mtime)
  recolor automatically without restarting.
- UI themes and watermark: `<data>/themes/<name>.json` can fix the palette
  (`source: theme`), keep following the cover (`cover`), or read the compositor
  palette (`desktop`), and tune panel/frost/wall alphas. The watermark is a
  cached canvas layer (text or image, single or tiled), with an opt-in `;` group
  separator for rotating alternatives; it is drawn on the player, album detail
  and form pages, but not on the wall, the stage or the `壁纸` tab. See
  `docs/ui-theme.md`.
- Frosted shell: the cover is downscaled to 96px, gaussian-blurred and cached under
  `~/.cache/v1vid/frost/`; it is stretched behind semi-transparent panels. The window
  also asks winit for compositor blur, but niri exposes
  `ext_background_effect_manager_v1` rather than the KDE blur protocol, so the visible
  frost comes from the in-app backdrop. Buttons are translucent glass with an
  accent-tinted edge and deeper accent on hover/press (`glass.rs`).
- Library scan and IPC (`status`, `list`, `scan`).
- Opus playback: Symphonia Ogg demux → `rusty-opus` decoder, with Ogg pre-skip/padding
  trimming.
- AAC/M4A playback: Symphonia MP4 demux → `fdk-aac-rs` (pure-Rust FDK-AAC port),
  covering AAC-LC, HE-AAC and xHE-AAC/USAC (`mp4a.40.42`). Clicking a track starts it;
  playback state also syncs the wall/queue selection.
- DSF/DSD64/128/256/512/1024 playback: DSF container parser → multistage FIR low-pass/decimation
  to 176.4 kHz → 48 kHz; ID3v2 tags and cover are read from the DSF metadata pointer.
- DSDIFF (`.dff`) playback: FRM8 chunk walk for `PROP` (`FS`, `CHNL`, `CMPR`) and the
  `DSD ` sound data, MSB-first and byte-interleaved, through the same FIR path. The
  decoded PCM is sample-identical to the DSF of the same bits. DST-compressed DSDIFF
  (`CMPR` = `DST `) is decoded by `decode/dst.rs`, a Rust port of the DST decoder from
  [orpheic-decoders](https://github.com/orpheic/orpheic-decoders): each 1/75 s `DSTF`
  frame is decompressed to DSD and then follows the same path. Checked against
  FATE's `dst-64fs44-2ch.dff` with the reference decoder's hash; that fixture is
  not tracked, so the test skips unless it is placed at `testdata/v1vid-dst.dff`.
  Native passthrough (`dsd_mode=auto|native`) covers DSDIFF too:
  the MSB-first, byte-interleaved data is regrouped into four-byte runs per channel
  and sent as `DSD_U32_BE`, with no bit reversal. Passthrough only applies to whole
  files; a `.cue` span of a DSDIFF file plays through the PCM path so its start and
  end are honoured.
- WavPack playback: the 32-byte block headers are scanned once at open (a 1.9 GB
  24-bit/192 kHz album indexes in about 20 ms — the cost tracks the block count,
  not the byte size, so it stays flat as files grow), then each audio block is
  decoded on demand, so memory stays flat and seek is sample-accurate. Output is
  bit-exact against `ffmpeg` on the album in this library, including mid-block
  seeks. Hybrid `.wvc` correction files are not read; DSD-in-WavPack is refused
  with an error.
- Monkey's Audio (`.ape`) playback: the file is memory-mapped and decoded frame by
  frame (an APE frame is up to 294,912 samples, so a seek decodes to the frame
  boundary and drops the remainder). Bit-exact against `ffmpeg` on all four APE files
  here, including the v3.99 file whose seek table needs clamping to the real frame
  count. Tags and covers come from lofty like every other container.
- CUE virtual tracks: `The Beatles - Abbey Road.cue` (single `FILE`, 17 `INDEX 01`)
  becomes 17 rows whose `path` is `…/The Beatles - Abbey Road.wv#cueN` and whose
  `media_path` is the album; the whole-file row is not listed. Playback seeks to the
  span start and ends at the span end, so track 1 → 2 hands over at 260.533 s exactly
  (measured 4.83 s after a seek to 256 s, i.e. at the cue boundary). Deleting the sheet
  restores the single 47-minute row on the next scan, and a bare `ctl play album.wv`
  queues all 17 spans. The two multi-`FILE` sheets in this library are left alone.
- Native DSD (optional): `dsd_mode=auto|native` detects a PipeWire sink with DSD format,
  switches the card to Pro Audio, sets both adapters to `PortConfig=passthrough`, links a
  `v1vid-dsd` stream, and sends raw DSD_U32_BE. Native is gated by `dsd_max`
  (64/128/256/512/1024, default DSD256): `auto` and `native` share the ceiling, and a
  higher file is played as PCM with a notice instead of trusting a DAC's advertised range —
  this LECITEL advertises DSD512 and only produces noise there. `ctl dsd max <value>` and
  the settings page change it. `ctl dsd convert on` (default off) re-modulates an
  over-limit file down to DSD256 instead of sending it to PCM: the DAC gets a real 1-bit
  stream, labelled 原生 DSD（转换版）and never as native, but the modulator's noise floor is
  measurably worse than PCM at the top octave and the conversion roughly one core on this
  machine. The card
  profile, the sink's `PortConfig` and the default sink are restored when playback ends,
  and the change is journalled in `native-dsd-restore.json` before it is made, so a daemon
  killed mid-switch repairs the card on its next start instead of leaving every
  application on that card silent. A failed attempt falls back to the FIR→PCM reader in
  `auto`. Because software volume is bypassed in native mode, the toolbar slider is
  labelled 硬件音量 and drives the card's ALSA `PCM`/`Master` mixer (`ctl hwvolume` also
  works) and is restored from `config.json` when the mixer is opened again; position 0
  turns the mixer switch off, so it is a real mute rather than just −63.5 dB. That mixer
  belongs to the sink the PCM stream is actually on, not to an arbitrary default: picking
  another output, a default change or the end of a native DSD switch re-resolves the card,
  so the slider cannot keep writing the previous device. In a wide enough window the label
  names the sink (`硬件音量 · LETECIEL …`). The analog sink disappearing during the native
  profile switch is the same card changing profile, not an unplug, so it no longer pauses
  playback with “输出设备已断开”.
- Symphonia/Opus decode → stereo f32 → polyphase resampler (only when the output rate
  differs) → f32 ring →
  PipeWire F32LE stream (`node.name=v1vid`, `Stream/Output/Audio`).
- 16-band parametric EQ on the PCM path: RBJ biquads (peaking, low/high shelf,
  LP/HP/BP/notch/all-pass) designed at the connected stream rate (so `follow` keeps
  the curve at 44.1/96/192 kHz), preamp, and a -1 dBFS soft limiter. AutoEQ
  `ParametricEQ.txt` files can be imported with `ctl eq import`, including PK/LSC/HSC/
  LPQ/HPQ lines; the built-in preset is `Leteciel MIRA (JM-1)`. Named presets and
  per-band edits are stored in `config.json` and can be driven from `ctl eq`. Each
  band has an `enabled` flag (old presets load as enabled), so a band can be bypassed
  without being removed. Parameter edits glide over 30 ms and structural changes
  (add/remove, type, enable) fade 5 ms out and in, so an edit does not reset the
  filters or click. Any band
  can also be level-dependent: `cut` attenuates the band above its threshold, `boost`
  lifts it below, with ratio, 6 dB soft knee, attack/release, a `range` ceiling and
  stereo linking. Native DSD bypasses software EQ (the hardware filter still applies).
- Volume-dependent loudness compensation: below volume 1.0 the low shelf (130 Hz,
  Q 0.4) and high shelf (10 kHz, Q 0.7) follow the ISO 226:2003 contour difference,
  up to +12 dB bass and +4 dB treble at very low volume. It is a relative curve, not
  an absolute SPL calibration; the settings page has a 0-100% strength slider (or
  `ctl loudness amount 0.5`), which applies on release rather than on every drag
  step. The 40 ms gain
  smoothing keeps volume drags free of zipper noise, and turning it off fades the
  shelves out before bypassing them. `bitperfect` and native DSD bypass it.
- ReplayGain from existing tags (`REPLAYGAIN_TRACK/ALBUM_GAIN` and peak), applied on
  the PCM path before the ring; peak-aware gain prevents positive-gain clipping.
  Modes: `off`, `track`, `album`; native DSD bypasses it.
- EBU R128 scanning (`ctl analyze`, `ctl analyze force`) runs in a background thread,
  computes BS.1770 integrated loudness/sample peak, and stores `lufs`/`lufs_peak`.
  Tracks are grouped by album tags for a merged `album_lufs`; ReplayGain track/album
  modes fall back to scanned loudness. Target is configurable (`-18` or `-23` LUFS)
  and defaults to `-18`.
- Advanced spatial stage (default off): L/R or M/S static channel EQ (up to 16
  bands per side), 2x2 matrix presets, width/balance, IIR bass-mono crossover,
  configurable crossfeed (`off`/`weak`/`strong`/`custom`; the legacy top-level
  `crossfeed` config is migrated once into `spatial` and removed from disk), and
  FIR room correction. `ctl spatial on|off|get|set <file>|ir <file>` and
  `ctl spatial preset list|save|load|delete` manage it; `ctl eq preset bind
  <eq> <spatial|none>` binds an EQ preset to a spatial preset. Signals run
  `EQ -> spatial -> loudness -> volume -> limiter`; bit-perfect, DoP and native
  DSD bypass the whole stage. Named spatial presets are saved in
  `config.json.spatial`.
- FIR room correction loads WAV and AIFF/AIFF-C impulse responses (PCM
  16/24/32-bit or 32/64-bit float; 10 s and 64 MB limits; channel counts above
  16 are rejected). Mono IRs are duplicated to L/R, 2-channel IRs fill the
  direct LL/RR paths, 4-channel IRs map in file order to true-stereo LL/LR/RL/RR
  paths, and other multichannel IRs use only the first two channels with a note
  in `player.spatial.get` (shown by the UI). Convolution is true-stereo
  four-path, two-stage partitioned FFT (`fft-convolver`, head 256 frames, tail
  computed), with dry/wet mix, preamp, pre-delay 0-100 ms and peak
  normalization; the IR is resampled offline to the connected stream rate and
  rebuilt with a crossfade on rate changes. The fixed FIR latency (256 frames
  plus pre-delay) is reported in `PlayerState` and compensated in the displayed
  position; seek/flush clears the convolution history. A missing or malformed
  IR bypasses only the room-correction module, keeps the path/parameters and
  surfaces the error in `player.spatial.get` status.
- Headphone crossfeed (`off`/`weak`/`strong`) now lives in the spatial preset;
  the default is off and native DSD/bit-perfect bypass it.
- Static HRTF binaural (`SpatialPreset.hrtf`) is a SOFA-based headphone stage:
  bundled MIT KEMAR Normal/Large profiles (Gardner & Martin 1995 citation in
  `THIRD_PARTY_NOTICES.md`), two unmodified CC BY 4.0 Meta Sound Sphere 2
  individual listeners (`Meta SS2 A` = MQJ641, `Meta SS2 B` = SSQ718; the SS2
  metadata has no per-subject ethnicity label, so these are not claimed as
  Asian profiles) or a custom `.sofa` path loaded with pure-Rust `sofar`;
  left/right channels drive virtual speakers at ±30° (adjustable 0–90°,
  elevation −40–+40°) with mix/preamp. It sits before FIR room correction,
  bypasses crossfeed while active, and adds 256 frames latency (total latency is
  FIR + HRTF and is reported/compensated like FIR). SADIE II is not bundled because
  its embedded SOFA license says non-commercial; custom SOFA files remain the
  user's responsibility. `ctl spatial hrtf [kemar_normal|kemar_large|meta_ss2_a|meta_ss2_b|custom <file.sofa>]`
  loads one; a malformed/missing file reports `hrtf_error` and bypasses HRTF.
- The `空间` section of `均衡` is the layered spatial editor: a simple view with the
  Spatial Enhancement, HRTF 双耳 and Room Correction cards (module switches,
  width/balance, bass mono, crossfeed presets, KEMAR/Meta SS2/custom SOFA profile,
  SOFA path
  field with explicit Import, mix/preamp, metadata/citation, source label and a
  small normalized four-path HRTF frequency-response preview, errors and a small
  normalized IR frequency-response preview) and an advanced view adding channel
  mode, matrix presets (直通/交换/单声道/自定义) with a 2×2 numeric coefficient
  panel, dual L/R or M/S curves with static per-channel band editing, custom
  crossfeed parameters, HRTF virtual-speaker angle/elevation, and IR channel
  mode/pre-delay/normalize/reload/clear. A preset card loads saved spatial presets
  and saves/renames/deletes them asynchronously (the IR path and HRTF config
  travel with the preset; a save-as/rename does not rewrite existing EQ bindings)
  and keeps session-only A/B snapshots (copy current draft to B, preview-only
  switch). Sliders preview for 60 ms and commit on release/leave; undo/redo keep
  32 drafts per session; IR/HRTF import is asynchronous and a failure keeps the
  previous working configuration. The settings page also has a 空间处理 switch and
  an 打开空间编辑 button. On the 参数均衡 section, the preset area has a 空间绑定
  picker (无绑定 / saved spatial presets / missing marker); the binding is stored
  when the EQ preset is saved, and loading that EQ preset applies its bound spatial
  preset asynchronously (a stale binding keeps the current spatial config and
  shows a warning).
- Tabs are `播放` / `曲库` / `均衡` / `设备`, plus `设置`; `均衡` hides below 980 px and
  the settings page keeps an entry to it. The `播放` page shows a 150px cover,
  title/artist/album, an **add to playlist** button and a scrolling lyric panel; the
  active line is pinned to the middle without measuring row heights, and the wheel
  browses ahead for 3s before the panel follows playback again.
- `曲库` is a cover wall: albums are grouped by album tag, ordered largest first, and
  packed by weighted recursive bisection (weight = √track count, capped). The top bar's
  `分组` switch (wall only) flips the emphasis between album and artist; tiles stay one
  per album, so only the two labels (album/artist swapped) and the order change, and
  artist mode keeps one artist's albums adjacent instead of merging them. Hovering a
  tile keeps it lit and dims the rest with a flat 0.36 scrim (no blur); with no tile
  under the pointer (a floating bar, the search panel, outside the wall) the whole wall
  stays dimmed instead of flashing back to full brightness. The settings page's
  「封面墙效果」 can also tint the dimmed tiles with each cover's own accent (着色) or
  swap them for a duotone accent→white/black ramp (双色); both are off by default. Tiles are
  edge-to-edge, keep a fixed average size as the window grows, and the wall wraps
  horizontally always and vertically when it is taller than the pane. Drag or wheel pans
  it; a click (movement under 6px) opens the album page, which lists tracks with a play
  button per row. Thumbnails keep the cover's aspect ratio, fit in 480px and are
  stored as JPEGs under `~/.cache/v1vid/thumbs-v2/`; the playing album gets an accent
  border. The player and album pages show these thumbnails instead of the full cover.
- `均衡` has two in-page sections (`参数均衡` / `空间`, remembered as
  `ui.json.eq_section`). The equalizer section is a form page for the current preset:
  enable/disable, preset picker, flat and
  refresh, a response curve with a 1-2-5 frequency grid, the ISO 226 60-vs-80 phon
  reference and the compensation the loudness stage is applying at the current volume,
  then a 16-band list with per-band ON/OFF. The selected band has buttons for the eight
  RBJ types (gain hides for LP/HP/BP/notch/all-pass), frequency/gain/Q sliders and an
  optional dynamic stage (Cut/Boost, threshold, ratio, range, attack, release and
  auto/manual detect Q). SOLO auditions one band without saving it, bands can be added
  (in frequency order, taking the selected band's type and Q) or removed (one must
  remain), and the toolbar saves/renames/deletes named
  presets and imports AutoEQ text. A/B keeps two drafts in memory; switching only
  previews the target. Every band has a dot on the curve. A left press on empty plot
  adds a band at the pointer and drags it; a press on a dot selects it and drags it, so
  the band follows the pointer exactly. The wheel over a dot adjusts Q, Shift+wheel
  adjusts gain, and the arrow keys nudge the selected band (left/right by a twelfth of an
  octave, up/down by 0.5 dB; a held key is one undo step). Esc cancels a press that is
  still held. The wheel zooms around the cursor, middle-button drag pans, and the toolbar
  reset button returns to 20 Hz–20 kHz. The range above the plot shows the visible span,
  and the readout in the plot corner shows the frequency and gain under the pointer. A
  grey area behind the curves is the track's static average spectrum
  (sampled 8–24 four-second windows, at most 96 s decoded, reduced to 1/24-octave bands
  and normalized to its loudest band); it uses its own vertical scale, is cached in
  daemon memory, and has a `频谱` toggle by the refresh button. While it analyses, the
  page says so; a silent or very short track shows no grey area. The curve is drawn at
  the live output rate; slider moves preview the draft every 60 ms, releasing writes
  `config.json`, and undo/redo keep 32 steps in memory for the UI session. Loading a
  preset or Flat turns EQ on, matching `ctl eq`; the page says when the stage is off.
- Top and bottom chrome float over the wall and only appear while the pointer rests on
  the matching edge. The top bar is a wordmark, text tabs (the current page carries a
  2px accent underline; the wordmark and the `曲库` tab both return to the wall) and a
  right-aligned action cluster with the track/album counts. The tail shows a warning or
  error — a lost sink, a rejected write, a failed scan — in place of the counts, and
  routine confirmations stay out of the bar. A mini-search overlay filters
  album/artist/title live and opens matches with “在曲库中查看”; opening an album with a
  query still active highlights the tracks that match on their own and scrolls to the
  first one. The bottom bar hosts
  progress, transport, loop/crossfade/DSD/EQ/ReplayGain/crossfeed toggles and
  PCM volume.
- Queue drawer (fixed 340px, animated slide) with two tabs: the live queue (click to
  jump) and playlists. It can save the current queue as a playlist, create/delete
  playlists, open one, play from a row and remove items.
- Playlists are stored in SQLite (`playlists` / `playlist_items`). A song appears at most
  once per playlist; entries keep their stored position, and missing files are skipped
  when playing. `我的喜欢` is seeded once and stays deleted if removed. The playing
  track can be added to any playlist from the `播放` page.
- The last active tab and the EQ page section are persisted in
  `~/.local/share/v1vid/ui.json` (`view`, `eq_section`). The `设置` page holds the
  general options:
  - cold-start page (`default_view`: follow the last tab, or a fixed `播放` / `曲库` /
    `均衡` / `设备` / `设置` / `关于`);
  - wheel direction (`natural_scroll`: traditional or natural/reversed for the cover
    wall and lyric browsing; list scrolling keeps following the system setting);
  - UI font family (`font_family`): the system default or any family reported by
    `fc-list`, narrowed with a search box. The first 24 matches are listed with each
    family name rendered in that family, so the result list doubles as a preview; a
    family without Latin glyphs shows tofu for its own name, which is the honest
    coverage signal (the missing glyphs are a font/system limitation, not the app's);
  - text scale (`text_scale`: `小` 90% / `标准` 100% / `大` 115%): every text size in
    the main window comes from `crates/v1vid-ui/src/typography.rs` and scales
    immediately; the lyric overlay uses the same base sizes;
  - UI theme (`ui_theme`): a file under `<data>/themes/<name>.json` can own the
    palette (`source`: `theme` / `cover` / `desktop`) and the surface alphas
    (panel, frost, wall scrim). The default has no file and keeps following the
    cover. `assets/themes/midnight.json` is a complete example that the unit
    tests parse; copy it into `themes/` and pick it under 设置 → 主题. Every
    field is listed in `docs/ui-theme.md`. Selecting a theme does not change
    scene shaders, the `壁纸` tab's clear surface, or the wallpaper input
    region; its bars and panels are themed like other pages;
  - watermark (`watermark`): a text or image mark on the window background,
    with opacity, size, angle, spacing, single/repeat, grouping, anchor and an
    optional colour; image width is a fraction of the window. Grouping is
    opt-in: with it on, `;` separates text or image alternatives (quote an item
    to keep a semicolon, full-width `；` and Windows backslashes stay literal);
    with it off the value is used exactly as typed. It is drawn on `播放`, the
    album detail page and the form pages (also in wallpaper mode), but not on
    the wall, the stage or the `壁纸` tab; the wallpaper input region is
    untouched;
  - display mode (`window_mode`): `窗口` is a normal toplevel (default); on
    Linux `壁纸层` renders the same main window into a layer-shell **bottom** surface
    (namespace `v1vid`, `exclusive_zone = -1`, on-demand keyboard focus) that
    fills the whole output behind normal windows and behind the bar/dock.
    Switching restarts the UI only; the lyric overlay keeps its own setting.
    In niri the surface is covered by tiled windows and is interactive only
    where it is visible. Lyrics on the `background` layer sit below it; use the
    overlay layer when both should be visible.
    On Windows the same mode parents an iced window behind the desktop icons
    through Explorer's undocumented `WorkerW` layer; it is experimental, covers
    the primary monitor, and forwards mouse input only over the toolbar strip.
    A vendored `iced_wgpu` patch enables DirectComposition, so the window has
    per-pixel alpha and the theme's translucent background shows the live
    desktop wallpaper when frost is off. See `docs/windows-wallpaper.md` for the
    24H2 differences, the fallback environment variables and the limits.
    In wallpaper mode the toolbar has a `壁纸` tab between `设备` and `设置`.
    Selecting it hides everything except the toolbar and makes the surface
    transparent, so another program's wallpaper shows through; selecting any
    other tab restores the UI. Only the toolbar strip takes input while
    disguised, so the desktop stays clickable. It is an ordinary page, so the
    cold-start page setting can choose it (the UI then starts disguised).
    Because the surface fills the output, a top inset (`ui.json.safe_inset`,
    default 48px) keeps the top bar,
    settings/device forms, album detail, search panel and queue drawer clear of
    the compositor bar; normal window mode uses no inset.
  Changing the font family applies at once to the main window and the lyric
  overlay: every text widget reads the chosen family when it is built, and the
  overlay picks the change up on its next poll.
- The `设备` tab shows USB identity, firmware,
  sample rate, filter, output, DAC class, HVC, LED, vendor volume and balance
  when a LETECIEL DAC is detected. Hardware writes for filter / output / DAC
  class / HVC / LED and left/right balance are allowed only while playback is
  stopped and are read back immediately; the vendor numeric volume remains
  read-only to avoid fighting the ALSA/DSD volume control.
- Output selection: `设备` lists PipeWire sinks with description, default marker,
  virtual/real state and DSD capability; ★ marks the preferred sink. Selecting one
  sets the **system default sink**, remembers it as the preferred sink and asks the
  player to reconnect its PCM stream; virtual sinks are rejected. `ctl output`,
  `ctl output set <sink>`, `ctl output preferred` and `ctl output preferred off`
  expose the same actions.
  A PipeWire registry monitor watches `Audio/Sink` globals and the system default:
  the preferred sink is claimed at daemon start, when it appears, and when the
  current default disappears or becomes virtual; a working default chosen by
  another application is respected. A claim is confirmed on the next tick: if
  something else immediately kept the default (Sunshine's virtual sink rewrites
  it after every `pactl set-default-sink`), v1vid stops claiming until that
  default changes instead of re-claiming once per second. If the sink carrying audio disappears,
  playback pauses and the window shows a notice; once the preferred sink is back
  the notice becomes `首选输出已恢复…（按播放继续）` but playback stays paused.
  Verified live: startup claimed the DAC from the built-in Speaker; an external
  default change was not fought; plugging the DAC back while playing on the
  Speaker moved the sink-input back (62 → 2242); a card removal paused with
  `输出设备已断开`, then the recovery hint appeared without auto-resume.
- Play / pause / resume / stop, volume, seek, previous/next.
- Queue playback, loop off/all/one (off stops after the current track), draggable
  progress slider.
- Gapless playback: the next track is appended to the same ring without flushing.
  The ring is filled to 3 s at the actual stream rate, so a decoder that reaches
  end-of-file early cannot strand tens of seconds of unplayed audio.
- FLAC files whose STREAMINFO declares a few frames more than the file contains
  (`symphonia` logs "expected N frames but only read M") now end cleanly instead of
  skipping to the next track. Verified with `告白气球` (3:35): before the fix it cut
  at about 3:08, now it plays to 215.0 s; loop `all` advances and loop `off` stops.
- Linear crossfade (0 / 2s / 5s via UI and CLI, arbitrary ms via `ctl crossfade`),
  implemented by holding the outgoing tail and mixing it with the incoming head.
- LRC sidecar parsing, encoding detection, `ctl lyric`.
- Online lyric lookup via `api.vkeys.cn` with title/artist/album matching and a
  local cache; the desktop lyric overlay can sit on the `overlay` or
  `background` layer (`ctl lyrics overlay|background`).
- The PipeWire process callback pins itself to the kernel's isolated CPUs
  (`/sys/devices/system/cpu/isolated`) on its first run, when any are configured.
- iced_exwlshell overlay: bottom-anchored, transparent, `events_transparent: true`.
- Tray `ksni` registration; supervisor spawns/kills UI and lyrics; clean `ctl quit`.

## Known limitations / next steps

- UI themes cover the palette and the panel/frost/wall alphas; glass button
  state alphas, per-widget style matrices and per-role typography sizes are not
  in the file yet. The lyric overlay keeps its fixed white palette and follows
  only the font family and text scale. `重新扫描` reloads a theme file; there is
  no filesystem watcher, and no export/import command — a theme is a file and
  the watermark is one object in `ui.json` (see `docs/ui-theme.md`).
- Output routing is global: selecting a sink calls `pactl set-default-sink`, so it
  affects every application, not just v1vid. There is no per-app pinned target yet.
- Recovery never auto-resumes: the preferred sink is made the default again and
  the notice becomes a "press play" hint, but the transport stays paused.
- Preferred claiming is event-based (startup, appearance, broken default), not
  continuously enforced: if another application changes the system default while
  the preferred sink stays plugged in, v1vid follows that choice. A claim that
  another policy undoes is not repeated until that default changes, so two
  applications cannot end up switching the default every second.
- If no real sink remains, a virtual/null sink can still become the system default;
  manual selection refuses virtual sinks, but automatic fallback to one is not
  intercepted (playback is already paused by the loss notice).
- Native DSD ignores an output change until the DSD stream ends; switching sinks while
  native DSD is active changes the system default but not the live DSD link, and the
  monitor neither claims the preferred sink nor rewrites the DSD link while DSD runs.
- Crossfade start uses the track's duration metadata; unusual VBR duration metadata can
  shift or shorten the fade.
- Manual next/previous is an immediate flush, not a crossfade.
- Cover palette is computed in memory per cover; the accent/contrast cannot be
  overridden manually. The frosted backdrop and wall thumbnails are cached on disk but
  never pruned, so they grow with the library.
- The wall groups by album name only (album artist is not part of the key), so two
  different albums with the same name merge; a single artist name is shown per tile,
  otherwise `群星`. Layout is recomputed from the full track list per frame and there is
  no virtualisation for very large libraries.
- Playlists: the UI can create, delete, open, play and remove items, but it does not
  expose playlist rename (`playlist.rename` exists over IPC) or item reordering, and a
  delete happens immediately with no confirmation.
- Search in the UI is a case-insensitive local filter over the loaded track list; the
  DB also exposes a `LIKE` search (`library.search`) that matches title, artist, album,
  file path and CUE media path; the UI filters its loaded tracks locally with the same
  fields. No
  FTS5 or pinyin matching yet.
- The wall's order is fixed (largest first; artist mode orders artists by total track
  count with their albums adjacent), with no date/genre sort and no list view; the album
  page is the only per-album view.
- PCM resampling uses an own rational polyphase FIR (one SIMD dot product per output
  frame, exact phase table); it replaced rubato, which cost 27% of a core on every track
  at every rate and now measures 0.2%. The DSD→PCM path still uses its final linear
  176.4→48 kHz stage.
- MPRIS, media keys, tray menu refresh polish.
- Crossfeed is a simplified delay/low-pass design, not a full bs2b implementation;
  it is bypassed in native DSD mode.
- ReplayGain tags take priority; `ctl analyze` fills missing loudness with EBU R128.
  Album LUFS merges per-track 400ms blocks, so windows crossing track boundaries are
  approximated. Native DSD bypasses ReplayGain. Analysis is CPU-heavy and currently
  scans one file at a time.
- EQ is PCM-only: native DSD bypasses it. Dynamic thresholds are absolute band-RMS
  dBFS (they do not follow program loudness yet), detect Q defaults to
  `min(band.q, 1.0)`, and the dynamic stage always uses a bell shape regardless of the
  band's static type. Dynamic boost needs preamp headroom: `auto_preamp` accounts for
  it on import, but hand-written presets must set `preamp_db` themselves. Static edits
  glide for 30 ms and structural changes fade 5 ms out/in, so the editor no longer
  clicks. The UI edits types, gain/frequency/Q, per-band enable, dynamic parameters,
  presets (save-as/rename/delete), solo and A/B; parameter values are still set with
  sliders (the exact value is shown next to each one), and the CLI remains available
  (`ctl eq band/dyn/preset`, `ctl eq import`). Solo is a runtime preview only and is
  released when the page is left; A/B switches are also not written to `config.json`
  until an edit is committed. The grey spectrum is a sampled static
  average, not a real-time analyser: it takes 8–24 four-second windows (at most 96 s of
  audio), is cached in daemon memory only, and is recomputed after a restart. Silent
  windows are skipped, so a quiet track may have a shorter coverage than its duration.
- Loudness compensation is relative to the software volume, not calibrated to an
  absolute SPL, and the ISO 226 pure-tone contours only approximate music. It boosts
  below 1.0, so the default volume already gets a small lift; `ctl loudness amount`
  scales it. It is bypassed in `bitperfect` and native DSD.
- DSD is converted to PCM in `pcm` mode; native DSD is optional. Native mode is
  exclusive: no PCM mixing, no crossfade, and software volume is not applied. The
  toolbar's 硬件音量 slider is backed by the card's ALSA `PCM`/`Master` mixer; use the DAC
  knob if the card exposes no mixer. If the mixer has no playback switch, position 0 can
  only reach its minimum dB (often around −63 dB), not silence. It relies on PipeWire/WirePlumber
  accepting `PortConfig` passthrough and on `pactl`/`pw-cli`/`pw-link`; failure falls
  back to PCM in `auto` (a file above `dsd_max` never enters the passthrough path at
  all). Three forms are reported: native passthrough, native with a down-converted rate
  (`converted`, opt-in, see above), and PCM. The Pro
  Audio profile and the `passthrough` node are card-wide:
  if a build is killed while they are active the whole card plays nothing for every
  application (the toolbar still shows levels). The next v1vid start repairs it from the
  journal; otherwise `pactl set-card-profile <card> output:analog-stereo` or a re-plug
  restores the normal profile.
- DSD decoding is cheap now: the wide decimation stage is a 4th-order integer CIC and the
  remaining FIRs run at 352.8 kHz through an AVX2+FMA/NEON dot product (scalar on other
  targets). Measured 6% of a core per channel for DSD512 (it was 47%), and the 44.1 kHz
  resampler is 0.2% (it was rubato at 27%). End to end a DSD512 PCM track costs ~27% of a
  core where it used to saturate one, and a 44.1 kHz FLAC 4% where it was 24%.
  `v1vid-core` is still built with `opt-level = 3` in the dev profile so debug playback
  keeps up.
- Bit-perfect uses the DAC mixer for volume: sinks without an ALSA mixer (virtual
  outputs, HDMI with software volume only) cannot change volume in that mode, and
  crossfade is skipped because mixing would alter the samples. A rate change flushes
  the ring, so consecutive tracks at different rates are not gapless.
- DST decoding is an MIT-licensed port, but MIT grants copyright permissions only.
  DST is part of MPEG-4 Audio; no patent licence is claimed, and whether one is
  needed has not been assessed.
- AAC decoding uses `fdk-aac-rs`, a pure-Rust port of Fraunhofer FDK-AAC; its upstream
  license/patent terms apply. MP4 AAC channel metadata from the container can be wrong
  (xHE-AAC often reports a placeholder count); the decoder's stream info is authoritative.
- WMA decoding, and an *exclusive* bit-perfect path: PipeWire stays in the chain, so
  `bitperfect` means "no resampling and no DSP inside v1vid", not a DMA link around
  the sound server. `follow`/`bitperfect` force the PipeWire graph to the track rate;
  the switch is system-wide (other apps are resampled to it), costs one short gap per
  rate change, and falls back to the sink's own rate when it cannot follow.
- CUE limits: only single-`FILE` sheets are expanded; a span boundary costs one decoder
  seek (free for WavPack, ~0.5 s for APE because a frame is 6.7 s long); a `.dsf` sheet
  keeps playing as one file; loudness is measured per media file, not per span.
  Each span re-opens the media, but the WavPack block index is cached by file identity,
  so only the first span of an album pays the scan (measured 43 ms → 12 ms per track
  change over 17 spans of the 1.9 GB Abbey Road file).
- Mapped files (`.wv`, `.ape`) are guarded against a file that shrinks under playback:
  reads re-check the length and return `file shrank while playing` instead of faulting.
  An in-place truncation in the microseconds between that check and the read can still
  raise `SIGBUS`, which a `panic = "abort"` binary cannot catch. A rename over the path
  is safe and keeps playing, because the mapping holds the old inode.
- QRC/YRC/KRC/TTML lyric formats.
- GNOME/Mutter fallback for the lyrics overlay.
- `all` in-process mode.
- Multi-output/multi-monitor lyric surfaces.

## License

MIT; see [`LICENSE`](LICENSE). The AAC decoder is the exception: it is the
Fraunhofer FDK AAC library under its own license, which grants no patent rights
and needs its notice carried with binaries. The DST decoder is an MIT-licensed
port, so its copyright terms travel with this project, but MIT says nothing
about patents and DST is part of MPEG-4 Audio; no patent licence is claimed.
[`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md) has that text, the DST port's
attribution, and every other third-party notice.
