# Features

[English](Features) | [中文](Features-zh)

v1vid is built around a local music library and audio quality. This page is a user-facing overview; exact verified behavior and current limits live in [docs/feature-status.md](https://github.com/swordreforge/v1vid-player/blob/main/docs/feature-status.md). See [Screenshots](Screenshots) for captures of the main window, wallpaper mode, equalizer, stage and lite.

## Library and formats

- Local SQLite library with scan roots, search and playlists.
- **Formats**: MP3, FLAC, Opus, AAC-LC / HE-AAC / xHE-AAC (M4A), WavPack (including DSD), Monkey's Audio (APE), WAV/AIFF, DSF/DSDIFF (including DST-compressed DSDIFF) and CUE virtual tracks.
- **CUE sheets**: a single-`FILE` sheet with two or more tracks becomes virtual tracks (`path#cueN`) with tags from the sheet. Multi-`FILE` "tracks+.cue" rips stay individual files.
- **Covers**: embedded pictures are extracted, including APEv2 `Cover Art (Front)` in WavPack / APE / MP3. Sidecar cover fallback is opt-in through `strict_covers`.
- **Quality variants**: different files of the same logical song (for example FLAC + MP3) stay separate rows but collapse to one entry in queues and playlists, preferring the higher-quality file. Manual per-song choices are session-local.
- **Playlists**: stored in SQLite; a song appears at most once per playlist, missing paths are preserved, and `我的喜欢` is seeded once.

## Audio

- **PipeWire output** with f32 stereo stream (`node.name=v1vid`).
- **Three quality modes**:
  - `fixed48` — everything resampled to 48 kHz.
  - `follow` — stream and PipeWire graph follow the track's own rate.
  - `bitperfect` — `follow` with software volume, EQ, spatial, loudness, ReplayGain and crossfade bypassed; volume goes to the DAC mixer.
- **Native DSD** — optional PipeWire passthrough for DSD-capable sinks, with a safe restore journal (`native-dsd-restore.json`). `dsd_max` caps the accepted rate (default DSD256); over-limit files play as PCM unless the opt-in converted path is enabled. Native DSD bypasses software DSP.
- **DSD on Windows** — DoP for DSD64/DSD128; higher rates fall back to PCM.
- **Gapless playback and linear crossfade** (0 / 2 s / 5 s presets, or arbitrary ms via `ctl crossfade`).
- **ReplayGain and EBU R128** — tag-based ReplayGain plus background loudness analysis (`ctl analyze`), with track/album modes and configurable target.
- **Volume-dependent loudness compensation** — ISO 226:2003-inspired bass/treble lift at low volume, with a strength slider.
- **Output routing and hotplug** — pick a PipeWire sink, remember it as preferred, claim it when appropriate, and pause with a notice when the active sink disappears. Routing changes the system default sink.

## Equalizer and spatial processing

- **16-band parametric EQ** — peaking, low/high shelf, low/high pass, band pass, notch and all-pass bands; preamp, soft limiter, AutoEQ text import, named presets, 32-step undo/redo, A/B comparison and a response curve.
- **Dynamic bands** — optional per-band level-dependent cut/boost with threshold, ratio, attack, release, range and detector Q.
- **Spatial stage** (default off, PCM only):
  - L/R or M/S static channel EQ (up to 16 bands per side)
  - 2×2 matrix presets
  - width / balance, IIR bass mono
  - crossfeed presets and custom crossfeed
  - **FIR room correction** with WAV/AIFF/AIFF-C impulse responses (true-stereo 4-channel supported, mix/preamp/pre-delay/normalize)
  - **static SOFA HRTF** binaural with bundled MIT KEMAR Normal/Large and Meta SS2 A/B profiles, or a custom `.sofa` file
  - named spatial presets and optional binding from EQ presets

## Lyrics

- Synced sidecar LRC files, with encoding detection (UTF-8, UTF-16, GBK/GB18030 and related encodings).
- Online lyric lookup through `api.vkeys.cn` with a local cache when no local lyric is found.
- Synced lyric panel on the player page and a transparent desktop lyric overlay on Linux/Wayland.
- The overlay can sit on the `overlay` layer or the `background` layer (`ctl lyrics overlay|background`).
- Current limitation: embedded USLT/SYLT tags and QRC/YRC/KRC/TTML formats are not implemented yet.

## Interface

- **Cover wall** — album wall with weighted packing, album/artist grouping switch, hover focus/dim, optional tint or duotone treatment, search and album detail pages.
- **Player page** — cover, track info, add-to-playlist button, scrolling synced lyrics and a cover-derived palette.
- **Queue and playlist drawer** — live queue, jump, playlists, save queue, create/delete playlists, add/remove current track.
- **Themes and watermark** — JSON UI themes under `<data>/themes/`, cover/theme/desktop palette sources, configurable watermark text/image with grouping and tiling.
- **Fonts and text scale** — choose from system fonts (`fc-list`), set text scale (90 / 100 / 115%).
- **Lyrics stage** — scene-driven visual background with editable layers, text/token bindings and Shadertoy-compatible GLSL backgrounds (see `docs/lyrics-stage.md` and `docs/scene-fields.md`).
- **Wallpaper mode** — Linux layer-shell bottom surface (works on niri), experimental Windows `WorkerW` host.
- **LETECIEL DAC page** — USB identity, firmware, sample rate, filter, output, DAC class, HVC, LED, vendor volume and balance when a supported DAC is detected.

## `v1vid-lite`

A CPU-only companion binary built on `taut` 1.0 for old/low-power machines:

- One flat window with 曲库 / 队列 / 歌单 / 歌词 tabs.
- Searchable virtualized library, queue jump, playlist management and click-to-seek lyrics.
- No stage renderer, wallpaper layer or desktop lyrics overlay.
- Starts a missing daemon itself when launched cold.

