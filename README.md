# v1vid

A local, lyrics-first music player for Wayland, written in Rust.

Current state: **Phase 0 vertical slice**. It can scan a local library, read tags and
sidecar LRC, play through PipeWire, show a main iced window, show a transparent
layer-shell lyrics overlay, and be supervised by a tray icon.

## Decisions locked so far

- **Pure Rust**: no C++/Qt, no Java/Python in the product.
- **UI**: iced 0.14 + `iced_exwlshell` 0.21.4 (the maintained successor of
  `iced_layershell`; 0.19.1 currently fails to compile against the newest
  `winit-core`).
- **Audio output**: `pipewire` 0.10 directly, f32 stereo at 48 kHz.
- **Decode**: Symphonia 0.6 for common containers; native Opus via `rusty-opus`
  (Ogg demux by Symphonia); native DSF/DSD64/128/256 via a multi-stage FIR PCM
  converter. APE/WMA/HE-AAC remain later work.
- **DSD output**: `dsd_mode = auto|pcm|native` (default `auto`). `auto` tries native
  PipeWire DSD passthrough and falls back to the FIR→PCM path. Native mode temporarily
  switches the DAC to Pro Audio, creates a DSD passthrough stream, and restores the
  previous profile/default sink afterwards.
- **Tags**: lofty 0.24; DSF uses its ID3v2 tag.
- **Lyrics**: local LRC sidecar first, then embedded tags, then an online lookup
  through `api.vkeys.cn` (search + lyric). Encoding detection covers
  UTF-8/UTF-16/GBK/GB18030; online results are cached under `~/.cache/v1vid/lyrics/`.
  Embedded USLT/SYLT is not implemented yet.
- **Compositor target**: niri (wlr-layer-shell). GNOME fallback is not implemented yet.
- **Process model**: one binary, multiple roles; the daemon owns the engine and tray,
  and supervises `ui` / `lyrics` child processes.

## Build

```bash
cargo build
```

System requirements: Rust 1.88+, PipeWire (`libpipewire-0.3`), ALSA (`libasound2-dev`),
wayland-client, SQLite (via the bundled `rusqlite`).

The optional `设备` tab reads LETECIEL vendor status over USB and allows stop-gated
writes for filter/output/DAC class/HVC/LED/balance. Install `docs/70-leteciel-dac.rules`
(copy it to `/etc/udev/rules.d/`, then reload udev) to allow the active session to
read firmware/filter/output/DAC-class state without root; without it the page still
shows USB identity and reports `USB 权限受限`.

## Run

```bash
v1vid daemon     # start engine + tray + supervisor (default)
v1vid ui         # main window (normally spawned by the daemon)
v1vid lyrics     # desktop lyrics overlay (normally spawned by the daemon)
v1vid ctl ...    # talk to the running daemon
```

`v1vid` with no argument is `daemon`. The daemon starts the UI and/or lyrics based on
`~/.local/share/v1vid/state.json`; the tray menu toggles them. `all` is currently an
alias for `daemon` (in-process UI is not wired yet).

### Desktop entry

`packaging/v1vid.desktop` starts `v1vid` and expects the binary to be on `PATH`; the
icon is generated from `cK.png` as `assets/v1vid-icon.png`.

**Noctalia's launcher in this setup only launches system-installed entries/binaries.**
User-level install (`~/.local/share/applications` + `~/.local/bin`) may appear but
clicking it does nothing because Noctalia does not inherit that PATH. Use the
system-wide install (the binary copy needs root):

```bash
sudo install -Dm755 target/release/v1vid /usr/local/bin/v1vid
sudo install -Dm644 assets/v1vid-icon.png /usr/local/share/icons/hicolor/512x512/apps/v1vid.png
sudo install -Dm644 packaging/v1vid.desktop /usr/local/share/applications/v1vid.desktop
sudo update-desktop-database /usr/local/share/applications 2>/dev/null || true
```

For launchers that do see user-level entries, install to `~/.local/bin` and
`~/.local/share` instead; ensure `~/.local/bin` is on `PATH`.

### CLI examples

```bash
v1vid ctl status
v1vid ctl dac            # read-only LETECIEL USB DAC status
v1vid ctl dac set filter 4   # stop playback first; filter 0..4
v1vid ctl dac balance 0 5    # left/right attenuation, 0..200
v1vid ctl list
v1vid ctl scan
v1vid ctl play /path/to/song.flac
v1vid ctl queue 0 /path/a.flac /path/b.flac
v1vid ctl pause
v1vid ctl resume
v1vid ctl stop
v1vid ctl next
v1vid ctl prev
v1vid ctl seek 42000
v1vid ctl loop all
v1vid ctl crossfade 3000
v1vid ctl dsd auto        # auto / pcm / native
v1vid ctl eq on           # on / off
v1vid ctl eq import /path/to/ParametricEQ.txt
v1vid ctl crossfeed off|weak|strong
v1vid ctl replaygain track # off / track / album
v1vid ctl replaygain target -18
v1vid ctl analyze          # background EBU R128 scan
v1vid ctl analyze status   # progress/status
v1vid ctl analyze force    # re-analyze everything
v1vid ctl volume 0.6
v1vid ctl hwvolume 0.6   # native DSD hardware volume (ALSA PCM/Master mixer)
v1vid ctl lyric
v1vid ctl ui on
v1vid ctl lyrics on
v1vid ctl lyrics background   # overlay (default) or background layer
v1vid ctl quit
```

## Layout

```
crates/v1vid-core/   engine: DB, scanner, tags, LRC, player, PipeWire, IPC, supervisor
crates/v1vid-ui/     iced main window + iced_exwlshell lyrics overlay
crates/v1vid/        one binary: daemon / ui / lyrics / ctl
```

State and config:

- `~/.local/share/v1vid/library.db` — SQLite library
- `~/.local/share/v1vid/config.json` — music roots, volume, DSD/EQ/ReplayGain modes
- 默认曲库：`~/音乐`（如果 `config.json` 已显式配置 `music_roots`，以配置为准）
- `~/.local/share/v1vid/state.json` — desired UI/lyrics state
- `$XDG_RUNTIME_DIR/v1vid/control.sock` — IPC socket
- `~/.cache/v1vid/` — cache（歌词缓存、内嵌封面提取）

## Verified in Phase 0

- MP3/FLAC tag reading via lofty: title, artist, album, album artist, track/disc number,
  year, genre, duration, bitrate, sample rate, channels; ID3v2/ID3v1 are handled by lofty.
- Cover art: embedded ID3/FLAC pictures are extracted to `~/.cache/v1vid/covers`; if absent,
  the scanner looks for `cover`/`folder`/`front`/`album`/`artwork` images in the same
  directory (or a single image file), and the UI shows it in the now-playing panel.
- Cover palette/theme: the UI decodes the current cover, extracts a dominant accent and
  derives a dark tinted background/panel, then applies them through a custom iced theme
  and accent-colored title/lyrics. No cover falls back to the built-in dark theme.
  Track/cover changes (including a same-path cover file with a new mtime) recolor
  automatically without restarting.
- Library scan and IPC (`status`, `list`, `scan`).
- Opus playback: Symphonia Ogg demux → `rusty-opus` decoder, with Ogg pre-skip/padding
  trimming.
- AAC/M4A playback: Symphonia MP4 demux → `fdk-aac-rs` (pure-Rust FDK-AAC port),
  covering AAC-LC, HE-AAC and xHE-AAC/USAC (`mp4a.40.42`). Clicking a list row now
  selects and starts that track; playback state also syncs the list selection.
- DSF/DSD64/128/256 playback: DSF container parser → multistage FIR low-pass/decimation
  to 176.4 kHz → 48 kHz; ID3v2 tags and cover are read from the DSF metadata pointer.
- Native DSD (optional): `dsd_mode=auto|native` detects a PipeWire sink with DSD format,
  switches the card to Pro Audio, sets both adapters to `PortConfig=passthrough`, links a
  `v1vid-dsd` stream, and sends raw DSD_U32_BE. Verified at DSD256 / 352.8 kHz; the card
  profile and default sink are restored when playback ends. Because software volume is
  bypassed in native mode, the UI shows a separate **DSD hardware volume** slider that
  controls the card's ALSA `PCM`/`Master` mixer (`ctl hwvolume` also works); position 0
  turns the mixer switch off, so it is a real mute rather than just −63.5 dB.
- Symphonia/Opus decode → stereo f32 → rubato resampler to 48 kHz → f32 ring →
  PipeWire F32LE stream (`node.name=v1vid`, `Stream/Output/Audio`).
- 10-band parametric EQ on the 48 kHz PCM path: RBJ peaking biquads, preamp, and a
  -1 dBFS soft limiter. AutoEQ `ParametricEQ.txt` files can be imported with
  `ctl eq import`; the built-in preset is `Leteciel MIRA (JM-1)`. Native DSD bypasses
  software EQ (the hardware filter still applies).
- ReplayGain from existing tags (`REPLAYGAIN_TRACK/ALBUM_GAIN` and peak), applied on
  the PCM path before the ring; peak-aware gain prevents positive-gain clipping.
  Modes: `off`, `track`, `album`; native DSD bypasses it.
- EBU R128 scanning (`ctl analyze`, `ctl analyze force`) runs in a background thread,
  computes BS.1770 integrated loudness/sample peak, and stores `lufs`/`lufs_peak`.
  Tracks are grouped by album tags for a merged `album_lufs`; ReplayGain track/album
  modes fall back to scanned loudness. Target is configurable (`-18` or `-23` LUFS)
  and defaults to `-18`.
- Headphone crossfeed (`off`/`weak`/`strong`): delayed, low-passed opposite-channel
  bleed with slight direct-gain compensation, applied after EQ and before volume.
  Native DSD bypasses it; the default is off.
- Steam-style `播放` / `设备` tabs. The `设备` tab shows USB identity, firmware,
  sample rate, filter, output, DAC class, HVC, LED, vendor volume and balance
  when a LETECIEL DAC is detected. Hardware writes for filter / output / DAC
  class / HVC / LED and left/right balance are allowed only while playback is
  stopped and are read back immediately; the vendor numeric volume remains
  read-only to avoid fighting the ALSA/DSD volume control.
- Play / pause / resume / stop, volume, seek, previous/next.
- Queue playback, loop off/all/one, draggable progress slider.
- Gapless playback: the next track is appended to the same ring without flushing.
- Linear crossfade (0 / 2s / 5s via UI and CLI, arbitrary ms via `ctl crossfade`),
  implemented by holding the outgoing tail and mixing it with the incoming head.
- LRC sidecar parsing, encoding detection, `ctl lyric`.
- Online lyric lookup via `api.vkeys.cn` with title/artist/album matching and a
  local cache; the desktop lyric overlay can sit on the `overlay` or
  `background` layer (`ctl lyrics overlay|background`).
- iced main window with Chinese text, search box, track list, now playing, lyrics.
- iced_exwlshell overlay: bottom-anchored, transparent, `events_transparent: true`.
- Tray `ksni` registration; supervisor spawns/kills UI and lyrics; clean `ctl quit`.

## Known limitations / next steps

- Crossfade start uses the track's duration metadata; unusual VBR duration metadata can
  shift or shorten the fade.
- Manual next/previous is an immediate flush, not a crossfade.
- Cover palette is computed in memory per cover; there is no disk cache or manual
  accent/contrast override yet.
- PCM resampling uses rubato; the DSD→PCM path still uses its final linear
  176.4→48 kHz stage.
- MPRIS, media keys, tray menu refresh polish.
- Crossfeed is a simplified delay/low-pass design, not a full bs2b implementation;
  it is bypassed in native DSD mode.
- ReplayGain tags take priority; `ctl analyze` fills missing loudness with EBU R128.
  Album LUFS merges per-track 400ms blocks, so windows crossing track boundaries are
  approximated. Native DSD bypasses ReplayGain. Analysis is CPU-heavy and currently
  scans one file at a time.
- EQ is PCM-only: native DSD bypasses it. The UI only toggles the preset; per-band
  editing and a preset picker are not implemented yet, so use `ctl eq import` for now.
- DSD is converted to PCM in `pcm` mode; native DSD is optional. Native mode is
  exclusive: no PCM mixing, no crossfade, and software volume is not applied. The UI
  exposes a separate DSD hardware-volume slider backed by the card's ALSA `PCM`/`Master`
  mixer; use the DAC knob if the card exposes no mixer. If the mixer has no playback
  switch, position 0 can only reach its minimum dB (often around −63 dB), not silence. It relies on PipeWire/WirePlumber
  accepting `PortConfig` passthrough and on `pactl`/`pw-cli`/`pw-link`; failure falls
  back to PCM in `auto`.
- DSD256 decoding is CPU-heavy; `v1vid-core` is built with `opt-level = 3` in the dev
  profile so debug playback keeps up.
- AAC decoding uses `fdk-aac-rs`, a pure-Rust port of Fraunhofer FDK-AAC; its upstream
  license/patent terms apply. MP4 AAC channel metadata from the container can be wrong
  (xHE-AAC often reports a placeholder count); the decoder's stream info is authoritative.
- APE/WMA and CUE virtual tracks.
- FTS5 + pinyin search; current search is `LIKE`.
- QRC/YRC/KRC/TTML lyric formats.
- GNOME/Mutter fallback for the lyrics overlay.
- `all` in-process mode.
- Multi-output/multi-monitor lyric surfaces.

## License

MIT.
