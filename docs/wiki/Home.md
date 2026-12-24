# v1vid

[English](Home) | [中文](Home-zh)

**A local, lyrics-first music player for Wayland (target compositor: niri), written in Rust.**

v1vid scans your own music library, reads tags, covers and sidecar LRC lyrics, plays through PipeWire, and focuses on a rich desktop experience rather than a minimal list view.

![v1vid player page with synced lyrics](images/main-window.webp)

The main window on the 播放 page; see [Screenshots](Screenshots) for the rest of the UI.

## What is included

- **Full iced UI** — cover wall, now-playing page with synced lyrics, equalizer and spatial editor, device/settings/about pages, queue and playlist drawer, frosted cover-tinted shell, themes, watermark, lyrics stage, and a transparent layer-shell desktop lyrics overlay.
- **`v1vid-lite`** — a CPU-only, main-window-first companion binary on `taut` for older or low-power machines. It keeps 曲库 / 队列 / 歌单 / 歌词 tabs in one flat window and starts a missing daemon itself.
- **Local engine daemon** — owns the SQLite library, playback engine, tray and child processes; UIs talk to it over local IPC.
- **Audio-first features** — PipeWire output, native DSD passthrough with a restore journal, Windows DoP, 16-band dynamic EQ, spatial processing, FIR room correction, SOFA HRTF, loudness compensation and ReplayGain/EBU R128.

## Start here

- [Quick Start](Quick-Start) — install, run and add your music.
- [Features](Features) — what v1vid supports and what is experimental.
- [Usage](Usage) — UI pages, lyrics, EQ/spatial, themes, CLI and lite.
- [Screenshots](Screenshots) — visual tour of the main window, wallpaper mode, equalizer, stage and lite.
- [FAQ](FAQ) — common problems and data locations.
- [Platform Notes](Platform-Notes) — Linux and Windows status.

## Project links

- [Source repository](https://github.com/swordreforge/v1vid-player)
- [Verified behavior and known limitations](https://github.com/swordreforge/v1vid-player/blob/main/docs/feature-status.md)
- [CLI examples](https://github.com/swordreforge/v1vid-player/blob/main/docs/cli.md)
- [Packaging and desktop entry](https://github.com/swordreforge/v1vid-player/blob/main/docs/packaging.md)
- [Third-party notices](https://github.com/swordreforge/v1vid-player/blob/main/THIRD_PARTY_NOTICES.md)

## Status

v1vid is an actively developed personal project. Linux/Wayland is the primary platform; Windows builds are available but still experimental. See [Platform Notes](Platform-Notes) and `docs/feature-status.md` for the current limits.
