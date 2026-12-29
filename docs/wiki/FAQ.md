# FAQ

[English](FAQ) | [中文](FAQ-zh)

## Where are my data, config and cache?

Linux:

- `~/.local/share/v1vid/library.db` — SQLite library, playlists and playlist items
- `~/.local/share/v1vid/config.json` — music roots, volume, output quality, DSD, EQ, spatial, loudness, ReplayGain, preferred sink
- `~/.local/share/v1vid/state.json` — desired UI/lyrics state and pending surface
- `~/.local/share/v1vid/ui.json` — UI preferences (view, font, text scale, theme, watermark, stage scene, scales, window mode)
- `~/.local/share/v1vid/themes/`, `scenes/`, `shaders/` — user themes, stage scenes, GLSL backgrounds
- `$XDG_RUNTIME_DIR/v1vid/control.sock` — IPC socket
- `~/.cache/v1vid/` — covers, lyrics, thumbnails, frosted backdrops

Windows uses `%APPDATA%\v1vid\` for data/config and `%LOCALAPPDATA%\v1vid\` for caches.

## Why do some tracks show no cover?

`strict_covers` is on by default: only embedded pictures are used. If a file has no embedded art, v1vid deliberately does not borrow `cover.jpg` / `folder.jpg` / similar files from its directory.

To allow sidecar covers, turn off 设置 → 封面严格模式. That triggers a rescan because the cover path is decided at index time.

If an embedded cover still does not appear, check whether the picture is stored as an APEv2 `Cover Art (Front)` item — v1vid reads those explicitly for WavPack, APE and MP3.

## v1vid says another daemon is running

Only one daemon may run per session. A second daemon would unlink/replace the control socket and reopen the audio device, so `v1vid daemon` refuses to start when the socket already answers.

Use the running daemon:

```bash
v1vid open      # ask the existing daemon for the main window
v1vid ctl quit  # stop the running daemon
```

On Windows the same rule is enforced with a per-user named-pipe mutex.

## Native DSD is silent, noisy, or switches my card profile

Native DSD switches the ALSA card to `pro-audio` and the sink node to passthrough while playing. The previous profile, default sink and node id are journalled in `native-dsd-restore.json` before the switch and restored afterwards; if the daemon is killed mid-switch, it repairs the card on next start.

Notes:

- `dsd_max` (default 256) caps the accepted rate. A DAC's advertised maximum is not a guarantee: some devices claim DSD512 but produce noise there.
- Over-limit files play through the FIR→PCM path unless `config.dsd_convert` is enabled. The converted path is a real 1-bit DSD stream but has a higher noise floor than PCM and is off by default.
- In native/bit-perfect mode there is no software volume. The toolbar slider becomes 硬件音量 only when the selected output exposes hardware volume (ALSA/PipeWire `HW_VOLUME_CTRL`, Bluetooth AVRCP, or a Windows endpoint); otherwise it shows 无硬件音量, stays at unity, and you should use the device volume keys or switch to fixed/follow mode.
- If a native attempt fails, `auto` falls back to PCM rather than staying silently "playing".

To force PCM:

```bash
v1vid ctl dsd pcm
v1vid ctl dsd max 256
```

## Why does bit-perfect disable EQ, spatial and loudness?

That is intentional. `bitperfect` means "no resampling and no DSP inside v1vid", not a direct DMA path around PipeWire. Software volume, EQ, spatial processing, loudness compensation, ReplayGain and crossfade are bypassed; volume is sent to the DAC hardware mixer. Use `follow` if you want the native rate with software DSP.

## The 设备 page shows the DAC but controls are limited

The LETECIEL page needs the bundled udev rule:

```bash
sudo cp docs/70-leteciel-dac.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules
sudo udevadm trigger
```

Without it the page still shows USB identity but reports `USB 权限受限`. Hardware writes are also only allowed while playback is stopped.

## Why did output change for other applications?

Output selection sets the PipeWire/PulseAudio **system default sink** via `pactl set-default-sink`; it is global, not per-application. v1vid remembers the chosen sink as preferred and only claims it at startup, when it appears, or when the current default is missing/virtual. A working default chosen in another application is respected.

If the active sink disappears, playback pauses with a notice. When the preferred sink returns, the notice changes to a "press play" hint; v1vid does not auto-resume.

## Lyrics do not show up

- v1vid reads sidecar `.lrc` files, not embedded USLT/SYLT tags yet.
- Put the `.lrc` next to the audio file (or next to the CUE media file) with the same base name.
- Without a local file it tries `api.vkeys.cn` in the background; check network access and title/artist/album tags.
- Results are cached under `~/.cache/v1vid/lyrics/`.
- QRC/YRC/KRC/TTML are not supported yet.

## Why are there multiple rows for the same song?

Those are quality variants (for example FLAC and MP3). They stay separate in the library, but queues and playlists collapse them to one logical song and prefer the higher-quality file. The default preference is set by `ui.json.quality_preference` (`lossless` or `bitrate`); a manual chip choice lasts for the current UI session.

## Why did my CUE album not split into tracks?

v1vid expands a CUE sheet only when it has a single `FILE` and at least two tracks with `INDEX 01`. Multi-`FILE` "tracks+.cue" rips stay as individual files. CUE spans of DSDIFF files play through the PCM path so the span start/end are honoured.

## Other format limitations

- WavPack `.wvc` correction files are ignored.
- DSD inside WavPack is supported for DSD64–1024 mono/stereo and multichannel (stereo downmix by the WavPack speaker mask; raw/native/DoP passthrough is mono/stereo only).
- AAC uses `fdk-aac-rs` (Fraunhofer FDK AAC license; see `THIRD_PARTY_NOTICES.md`).
- WMA is not supported.
- CUE spans of DSDIFF cannot use native DSD passthrough.

## Why can't I see the UI / lyrics overlay on GNOME?

The desktop lyric overlay and layer-shell wallpaper mode require `wlr-layer-shell`; the target compositor is niri. GNOME/Mutter fallback is not implemented yet. If the full iced UI is too heavy for the machine, try `v1vid-lite` (CPU-only, no stage/wallpaper/overlay), which still uses the same daemon.

## Is Windows supported?

Windows builds exist and are useful for testing, but they are experimental:

- WASAPI shared/exclusive, bit-perfect, DoP, endpoint volume, named-pipe IPC, tray and WorkerW wallpaper are implemented in code.
- Real Windows hardware testing is still pending in this repository.
- Desktop lyrics are Linux-only.
- The Windows zip is not code-signed.

See [Platform Notes](Platform-Notes) for details.

## Build fails or the binary is too new for my system

- Source builds need Rust **1.95+** (effective requirement from current WavPack/APE crates).
- Linux builds need PipeWire and ALSA development headers (`libpipewire-0.3`, `libasound2-dev`), plus `wayland-client`.
- The musl artifacts are dynamically linked against musl/PipeWire, not fully static.
- Published binaries stay baseline x86-64; do not gate packages on `-C target-cpu=native`.

More verified details and the full limitation list: [docs/feature-status.md](https://github.com/swordreforge/v1vid-player/blob/main/docs/feature-status.md).
