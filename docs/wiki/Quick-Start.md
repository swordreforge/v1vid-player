# Quick Start

[English](Quick-Start) | [中文](Quick-Start-zh)

## Requirements

v1vid targets **Linux + Wayland** first; the target compositor is **niri** (wlr-layer-shell).

Runtime requirements:

- PipeWire (`libpipewire-0.3`) and ALSA (`libasound2-dev` when building)
- `wayland-client`
- SQLite (bundled through `rusqlite` when building)
- `pactl`, `pw-dump`, `pw-cli`, `pw-link` for output selection / native DSD
- `fc-list` for the UI font picker

Optional:

- A LETECIEL USB DAC and the udev rule from `docs/70-leteciel-dac.rules` to enable the 设备 page controls.

## Install

### Prebuilt Linux artifacts

GitHub Releases provides Linux artifacts for:

- `x86_64` and `aarch64`
- glibc and Alpine musl

A `riscv64` glibc build is currently a manual QEMU spike rather than a regular release artifact.

Extract the archive and install the files from its `usr/` tree, or run the packaging script from a checkout:

```bash
./scripts/package.sh target/release/v1vid /tmp/v1vid-x86_64.tar.gz
sudo cp -a dist/v1vid-*/usr/ /
```

The package installs the binary, desktop entry, hicolor icons, AppStream metadata, the LETECIEL udev rule and license files. See [Packaging](https://github.com/swordreforge/v1vid-player/blob/main/docs/packaging.md) for details.

### Arch Linux / AUR

The repository contains two AUR packages:

- `v1vid-bin` — installs the release tarball.
- `v1vid` — builds from source using the distribution's stable Rust.

### Build from source

The effective minimum Rust toolchain is **1.95+** (required by the current WavPack/APE crates).

```bash
cargo build --release
cargo build --release -p v1vid-lite   # optional CPU-only companion
```

## Run

```bash
v1vid open       # show the window; starts a daemon if none is running
v1vid daemon     # engine + tray + supervisor
v1vid ui         # full iced main window (normally spawned by the daemon)
v1vid lyrics     # desktop lyrics overlay
v1vid ctl ...    # talk to the running daemon
v1vid-lite       # CPU-only companion window; starts the daemon if needed
```

The desktop entry runs `v1vid open`. Only one daemon may run per session; a second one refuses to start because it would take over the control socket and reopen the audio device.

## First steps

1. Start v1vid with `v1vid open` or launch it from your application menu.
2. Add a music folder:
   - In the UI: 设置 → 曲库 / scan roots.
   - Or from a terminal: `v1vid ctl roots add /path/to/music` (saves config and starts a scan immediately).
   - With no configured roots, v1vid defaults to the system music directory (`~/音乐` or `~/Music` on Linux, `%USERPROFILE%\Music` on Windows).
3. Wait for the scan to finish. Tags and embedded covers are read during indexing; sidecar covers are off by default (`strict_covers`).
4. Open 曲库 for the cover wall, or 播放 for the now-playing and lyrics page.

See [Screenshots](Screenshots) for a visual tour of the UI.

## Optional: LETECIEL DAC

Copy the bundled udev rule and reload udev:

```bash
sudo cp docs/70-leteciel-dac.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules
sudo udevadm trigger
```

Without it the 设备 page still shows USB identity but reports limited USB permissions.

## Windows (experimental)

Windows artifacts are built by a separate workflow and contain `v1vid.exe`, console-less `v1vid-ui.exe`, `v1vid.ico`, and license files. Start the daemon with `v1vid.exe daemon`; the supervisor prefers `v1vid-ui.exe` for the UI child. See [Platform Notes](Platform-Notes) before relying on Windows audio features — real-hardware testing is still pending and the build is not code-signed.
