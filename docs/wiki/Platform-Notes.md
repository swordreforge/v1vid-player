# Platform Notes

[English](Platform-Notes) | [中文](Platform-Notes-zh)

## Linux (primary)

- **Target**: Wayland with `wlr-layer-shell`, developed against **niri**. GNOME/Mutter fallback is not implemented.
- **Audio**: PipeWire directly (`libpipewire-0.3`), plus ALSA for device control/mixer access. Output selection and native DSD use `pactl`, `pw-dump`, `pw-cli` and `pw-link`.
- **Release artifacts**:
  - `x86_64-unknown-linux-gnu`
  - `aarch64-unknown-linux-gnu`
  - `x86_64-unknown-linux-musl`
  - `aarch64-unknown-linux-musl`
  - `riscv64` glibc is a manual QEMU spike, not a regular artifact.
- **AUR**: `v1vid-bin` (release tarball) and `v1vid` (source build).
- **Desktop lyrics**: transparent layer-shell overlay on `overlay` or `background` layer; requires `wlr-layer-shell`.
- **Wallpaper mode**: layer-shell bottom surface with namespace `v1vid` and `exclusive_zone = -1`; covered by tiled windows on niri and interactive where visible.
- **Native DSD**: PipeWire passthrough with card profile switch and restore journal. `dsd_max` defaults to 256; DSD512/1024 may be rejected on hardware that advertises more than it handles.
- **LETECIEL DAC**: 设备 page needs `docs/70-leteciel-dac.rules`; hardware writes only while stopped.

## Windows (experimental)

Windows builds are provided as a separate workflow artifact (`v1vid-x86_64-pc-windows-msvc.zip`) containing:

- `v1vid.exe` — console binary with `daemon` / `ui` / `lyrics` / `ctl` roles
- `v1vid-ui.exe` — console-less UI launcher preferred by the supervisor
- `v1vid.ico` — embedded icon
- `README.md`, `LICENSE`, `THIRD_PARTY_NOTICES.md`

Implemented in code:

- WASAPI shared fixed48, exclusive `follow`, exclusive `bitperfect`, and opt-in DoP (DSD64/DSD128; higher rates fall back to PCM).
- Endpoint hardware volume and hotplug/device notifications.
- Per-user named-pipe IPC with a named mutex enforcing one daemon.
- Native tray (`Shell_NotifyIcon`): main-window toggle, quit, play/pause, previous/next, now-playing tooltip.
- Experimental `WorkerW` wallpaper mode with DirectComposition transparency on hardware adapters.

Important limitations:

- Real Windows hardware testing is still pending in this repository; the VM/CI path is a portability/link gate, not a hardware-runtime gate.
- Desktop lyrics overlay is **Linux-only**.
- DoP 1.0 tops out at DSD128; DSD256/512/1024 use the PCM path.
- Output selection / hotplug / tray behavior still need manual checks on real hardware.
- The zip is **not code-signed**.

See [docs/cross-platform.md](https://github.com/swordreforge/v1vid-player/blob/main/docs/cross-platform.md), [docs/wasapi.md](https://github.com/swordreforge/v1vid-player/blob/main/docs/wasapi.md), [docs/windows-tray.md](https://github.com/swordreforge/v1vid-player/blob/main/docs/windows-tray.md) and [docs/windows-wallpaper.md](https://github.com/swordreforge/v1vid-player/blob/main/docs/windows-wallpaper.md).

## macOS / other platforms

There is no shipped macOS backend yet. The project currently builds around PipeWire and Wayland layer-shell; a macOS port would need its own audio backend, tray/process model and wallpaper/lyrics surface strategy.

## Known limitations at a glance

- Output routing is global (system default sink), not per-application; recovery never auto-resumes playback.
- Native DSD ignores output changes until the DSD stream ends.
- EQ and spatial processing are PCM-only; bit-perfect/DoP/native DSD bypass software DSP.
- Lyrics: sidecar LRC + online lookup; no embedded USLT/SYLT, QRC/YRC/KRC/TTML, GNOME overlay fallback or multi-monitor lyric surfaces yet.
- Themes cover palette and panel/frost/wall alphas, not every widget state; the lyric overlay keeps its fixed white palette and follows only font family/text scale.
- WavPack `.wvc` correction files are unsupported; DSD-in-WavPack supports DSD64–1024 mono/stereo and multichannel (stereo downmix by speaker mask; raw/native/DoP passthrough is mono/stereo only); WMA is not supported.
- Multi-`FILE` CUE sheets are not expanded into virtual tracks.
- Windows is experimental and untested on real hardware in this repository.

Full verified behavior and limitations: [docs/feature-status.md](https://github.com/swordreforge/v1vid-player/blob/main/docs/feature-status.md).
