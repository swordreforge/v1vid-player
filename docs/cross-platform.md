# Cross-platform builds and ports

This page records the build matrix that exists today and the contracts a port
has to keep. It is deliberately narrower than "runs everywhere": the player is
built around PipeWire and a Wayland layer-shell surface, and the expensive
parts are the audio backend and the device policy, not the UI toolkit.

## Decisions (2026-12-07)

1. **Linux first.** Ship `x86_64`, `aarch64` and `riscv64` for Linux before
   starting a Windows or macOS backend. gnu and musl are in the main matrix;
   riscv64 has a manual compile spike until a runner exists. The build matrix
   below is the current work.
2. **`bitperfect` and DSD are required on every platform we ship.** They are
   part of the product, not Linux extras, so the audio backend must expose them
   as capabilities instead of hiding them behind `cfg(target_os = "linux")`.
   Off Linux, DSD is delivered with DoP (see below). DoP 1.0 tops out at
   DSD128, so DSD256/512/1024 use the FIR-to-PCM path on Windows unless the
   backend later gains a native DSD endpoint.
3. **Desktop lyrics are Linux/Wayland-only; wallpaper mode is not.** The
   lyrics overlay needs `wlr-layer-shell`. Wallpaper mode uses layer-shell on
   Linux and Explorer's `WorkerW` layer on Windows (see
   `docs/windows-wallpaper.md`), so both platforms can show it; the Windows
   path is an unsupported API and stays experimental. Other platforms hide
   `WindowMode::Wallpaper`, and the `lyrics` role reports that the surface is
   unavailable.

## Linux build matrix

`.github/workflows/release.yml` produces four artifacts on a `v*` tag or a
manual run:

| Target | Runner | libc | Output |
|---|---|---|---|
| `x86_64-unknown-linux-gnu` | `ubuntu-24.04` | glibc | dynamic, distro packages |
| `aarch64-unknown-linux-gnu` | `ubuntu-24.04-arm` | glibc | dynamic, distro packages |
| `x86_64-unknown-linux-musl` | `ubuntu-24.04` + Alpine container | musl | Alpine 3.24 package set |
| `aarch64-unknown-linux-musl` | `ubuntu-24.04-arm` + Alpine container | musl | Alpine 3.24 package set |

The gnu jobs build on the host. The musl jobs build inside `alpine:3.24`
(`.github/alpine-musl.Dockerfile`) and produce a dynamically linked musl
binary, not a fully static one.

### Windows artifact

`.github/workflows/windows.yml` is a separate manual/tag workflow so trying
Windows packaging does not rebuild the Linux matrix. It produces
`v1vid-x86_64-pc-windows-msvc.zip` on `windows-latest` with:

- `v1vid.exe` built by `cargo build --release --target
  x86_64-pc-windows-msvc`;
- `v1vid-ui.exe`, the console-less UI launcher;
- `v1vid.ico`, the same artwork the Linux hicolor set installs;
- `README.md`, `LICENSE`, `THIRD_PARTY_NOTICES.md`.

`crates/v1vid/build.rs` compiles that `.ico` into an `ICON` resource (id 1) in
both executables, which is where Explorer, shortcuts and the taskbar take the
file icon from; the tray loads the same id and falls back to `IDI_APPLICATION`
when a Linux-hosted cross build had no resource compiler. The workflow asserts
the resource with `Icon::ExtractAssociatedIcon`, so a missing `rc.exe` fails the
job instead of shipping the stock Windows icon. `scripts/ico.py` builds the
`.ico` from the committed PNGs: DIB frames for 16–128 px, a PNG frame for 256.

The release build sets `-C target-feature=+crt-static` so the zip does not
require the Visual C++ redistributable. The workflow prints `dumpbin
/dependents` and runs `v1vid.exe nope` (expected exit 2) before packaging, so a
missing DLL or a broken release link fails the job instead of shipping a zip.
The first artifact is about 11 MB zipped (23 MB exe) and, per `dumpbin`, imports
only Windows system DLLs (`kernel32`, `combase`, `ole32`, `user32`, `opengl32`,
`bcrypt`, ...), no `vcruntime*`.

`v1vid.exe` stays a console executable on purpose: the same binary implements
`daemon`, `ui`, `lyrics` and `ctl`, and `ctl` needs stdout. Start the daemon
with `v1vid.exe daemon`; the supervisor prefers `v1vid-ui.exe` next to it for
the UI child, so double-clicking or a shortcut does not flash a console.
`v1vid.exe ui` remains the development fallback. The Windows tray T1
(`Shell_NotifyIcon` on a hidden top-level window: main-window toggle and quit)
and T2 (play/pause, previous/next, now-playing tooltip) are implemented.
Tray-side EQ/audio-quality toggles are cancelled; T4 is limited to the embedded
icon, see `docs/windows-tray.md`. `ctl` and the UI
reach the daemon over the per-user named pipe described above. Wallpaper mode
also runs on Windows through Explorer's `WorkerW` layer (experimental, see
`docs/windows-wallpaper.md`); desktop lyrics remain Linux-only. Output
selection, bit-perfect, DoP, volume and the control channel are implemented on
Windows but have not been
tested on real hardware in this repository; the named pipe has only been
exercised under Wine. The zip is not code-signed.

`ci.yml` is the fast loop: on a push to `main` or a pull request that touches
code, it runs format, clippy, tests, the supply-chain and rustdoc gates, the
Windows link-and-test pass and the riscv64 check, and uploads nothing.
`release.yml` is the slow loop: tags and manual runs only, artifacts kept for
7 days. A docs-only pull request runs neither; do not make these jobs required
checks for docs-only changes unless a no-op workflow is added.

### Why native runners instead of `cross`

`pipewire-sys` and `libspa-sys` run `bindgen` against the target headers and
link the target libraries. A `cross` image would still need a maintained
aarch64 sysroot with PipeWire, ALSA and Clang. `ubuntu-24.04-arm` is the
supported arm64 runner and removes that sysroot from the equation. Use `cross`
only for a local one-off; the CI path is native.

### Why the musl artifact is dynamic

Rust's default `*-unknown-linux-musl` target links statically. A static binary
cannot `dlopen`, and `bindgen` loads `libclang` that way, so `pipewire-sys`'
build script panics with `Dynamic loading not supported`. Alpine's `apk`
`rust`/`cargo` are dynamically linked musl, `libclang.so` is available, and the
result is the normal Alpine linkage. A genuinely static binary would require
static PipeWire/ALSA archives; that is a separate project and buys little for
an application that talks to a running sound server.

Artifacts therefore declare `libpipewire-0.3` and `libasound` as runtime
dependencies (`libgcc` and `libintl` come with the Alpine base). Output
selection also shells out to `pactl` and the `pw-*` tools, so an Alpine install
needs a running PipeWire plus its PulseAudio compatibility layer; `readelf -d`
lists the exact shared libraries of an artifact.

The `ubuntu-24.04-arm` label is GitHub's public arm64 runner. A private
repository without arm runner access should drop that matrix entry rather than
fall back to an unpinned cross sysroot.

### Reproduce locally

glibc, the normal path:

```bash
sudo apt install pkg-config clang libclang-dev \
  libpipewire-0.3-dev libasound2-dev libwayland-dev libxkbcommon-dev
cargo build --release
```

musl on an x86_64 host:

```bash
podman build -f .github/alpine-musl.Dockerfile -t v1vid-musl-ci .github
podman run --rm -v "$PWD:/src" -w /src \
  -e CARGO_TARGET_DIR=/src/target/musl-ci \
  v1vid-musl-ci \
  sh -c 'cargo build --release --locked && ./target/musl-ci/release/v1vid nope; test $? -eq 2'
```

The cross-architecture variants need an arm64 host or qemu `binfmt_misc`; CI
runs them on `ubuntu-24.04-arm`.

### Toolchain floor

`oxideav-wavpack` and `oxideav-ape` require Rust 1.95, which is the project's
explicit MSRV in the workspace manifest. The release artifacts build with stable
(1.100 at the time of writing), and Alpine 3.24 ships 1.96. The release profile
uses `panic = "abort"`, which stable accepts.

## Packaging

`scripts/package.sh <binary> [tarball]` writes the install tree that the
release artifacts and the AUR packages share:

| Path | Source |
|---|---|
| `usr/bin/v1vid` | the release binary |
| `usr/share/applications/v1vid.desktop` | `packaging/v1vid.desktop` (`Exec=v1vid open`) |
| `usr/share/icons/hicolor/scalable/apps/v1vid.svg` | `assets/icon/v1vid.svg` |
| `usr/share/icons/hicolor/<size>/apps/v1vid.png` | `assets/icon/v1vid-<size>.png` (`scripts/icons.sh`) |
| `usr/share/metainfo/io.github.swordreforge.v1vid.metainfo.xml` | `packaging/` |
| `usr/lib/udev/rules.d/70-leteciel-dac.rules` | `docs/` |

The tarball wraps the tree in `v1vid-<version>/`, the directory
`packaging/aur/v1vid-bin` copies from. `release.yml` lists the payload after
building, so a missing icon fails the job instead of shipping a broken entry.

`packaging/aur/` has two packages, both `x86_64` and `aarch64`:

- `v1vid` — source, `makedepends=('clang' 'pkg-config' 'rust')`, builds with
  `--locked`; `check()` runs the core library tests in release mode so it
  reuses the artifacts `build()` just produced (the UI snapshots open a wgpu
  adapter and a build chroot has none).
- `v1vid-bin` — the release tarball, `options=('!strip' '!debug')` because the
  profile already stripped the binary.

`depends` comes from the artifact, not from the crate list: `readelf -d` lists
`libpipewire-0.3` and `libasound`, winit and wgpu `dlopen` libwayland-client,
libxkbcommon, libEGL and libX11, and routing/fonts spawn `pactl`, `pw-dump`,
`pw-metadata`, `pw-link`, `pw-cli` and `fc-list`. namcap reads only NEEDED
entries, so it reports the dlopen'd and subprocess ones as unnecessary; they
are not.

Three decisions worth keeping:

1. **No `target-cpu`.** The build is baseline x86-64 and the hot kernels choose
   AVX2/FMA at runtime (`crates/v1vid-core/src/simd.rs`), which
   `#[target_feature]` compiles into a baseline binary. `-C target-cpu=native`
   would buy a few percent in the code that is *not* dispatched, and would
   `SIGILL` on older CPUs and on any machine but the build host. A package is
   never gated on the build CPU; a local tuning build is an explicit
   `RUSTFLAGS` override, not a post-install recompile.
2. **Stable release builds.** `release.yml` builds with stable so the source
   package's premise is tested by the artifact itself. Rust 1.95 is the
   project's MSRV because `oxideav-wavpack` and `oxideav-ape` require it. A
   `makepkg.conf` that appends
   `-C target-cpu=native` (CachyOS ships one) is the builder's local policy: the
   package it produces is tuned for that CPU and should not be shared. Neither
   PKGBUILD sets flags of its own.
3. **All the files ship.** A desktop file without its icon is a blank entry in
   every launcher, and without AppStream metadata the player is absent from
   the software centres that read metainfo.
4. **`options=('!lto')` in the source package.** rustc 1.90 and later link with
   lld, while makepkg's `lto` option hands gcc `-flto`; GCC bitcode is not
   something lld can read, so every C object behind `ring` and the bundled
   sqlite becomes an undefined symbol. Adding `-ffat-lto-objects` links too
   (verified on the two crates), but lld ignores the bitcode in those objects,
   so it only pays for the C compilation twice. The Rust LTO comes from the
   profile (`lto = "fat"`), not from CFLAGS.

## RISC-V

RISC-V needs no API port. It runs the same Linux + Wayland + PipeWire + ALSA
stack as aarch64, so the source tree is the easy part. The constraints are
build capacity, glibc compatibility and the GPU.

Targets:

| Triple | libc | Boards / distros |
|---|---|---|
| `riscv64gc-unknown-linux-gnu` | glibc 2.29 floor (artifact built on 22.04 uses 2.35) | Debian/Ubuntu ports, openEuler, Fedora, Deepin |
| `riscv64gc-unknown-linux-musl` | musl 1.2.5 | Alpine riscv64 |
| `riscv64a23-unknown-linux-gnu` | glibc 2.39 | RVA23 boards only; not a default |

Both `gc` triples are Tier 2 with host tools, so rustup can install a native
riscv64 compiler and cargo. Build `gc` (RV64IMAFDC): JH7110 and TH1520 have no
V extension, and the K1/P550 vector support is not uniform. A `+v` build or
runtime dispatch is a separate performance decision.

### Build capacity

GitHub has no hosted riscv64 runner. Four paths:

| Path | Wall clock | Runs the app | Cost |
|---|---|---|---|
| cross `cargo check` (per push) | ~1 min | no (host bindings, no link) | host headers; cfg/pointer-width only |
| cross/zig + riscv64 sysroot | 10–20 min | only a qemu smoke test | sysroot upkeep |
| QEMU user mode in CI | 1.5–5 h cold | no (no GPU, no sound server) | free, slow |
| self-hosted board | native | yes, including audio and GPU | hardware |

`ci.yml`'s `check-riscv64` job is the per-push gate. It is a `cargo check`:
the C dependencies compile for riscv64 with the cross gcc, but bindgen is
pointed at the host target so it can read the host headers. LP64 layouts match,
and the check catches cfg and pointer-width mistakes in the Rust code. It does
not link and cannot run.

`.github/workflows/riscv64.yml` is the manual QEMU spike: Ubuntu 22.04 riscv64
with a native rustup toolchain, produce one glibc artifact, `continue-on-error`
and `workflow_dispatch` only. Do not move it onto `push`; a cold run is hours.

For release artifacts, use a board or a maintained cross sysroot. Emulated
builds validate that the dependency graph compiles; they say nothing about
runtime.

### Runtime gates

1. **Vulkan.** wgpu needs an adapter. Mesa lavapipe (software) works and is
   slow; Imagination BXE has no usable Vulkan; AMD cards over PCIe work.
   Validate the adapter before claiming support, and consider lowering
   `shader_scale` or disabling shader scenes when the adapter is lavapipe.
2. **PipeWire/ALSA.** Packages exist for Debian/Ubuntu ports and Alpine;
   `pactl` and the `pw-*` tools are the same scripts Linux x86_64 uses.
3. **DSD and bitperfect.** These depend on the DAC and PipeWire endpoint, not
   the ISA. Native DSD works if PipeWire exposes a DSD sink; otherwise DoP
   works exactly as it will on Windows/macOS.
4. **No FTZ/DAZ.** The x86 helper is a no-op on RISC-V. Cheap cores can show
   slow subnormal filter tails; profile the audio callback before adding a
   denormal guard to the DSP.
5. **CPU affinity.** `/sys/devices/system/cpu/isolated` and
   `sched_setaffinity` exist on Linux riscv64, so `player/cpu.rs` needs no
   change (unlike Windows).
6. **TLS.** `ring` has no riscv64 perlasm and builds from its generic C; online
   lyrics work, just slower.

### Acceptance for claiming support

A compile artifact is not support. The gate is a real board:

- UI opens with a Vulkan adapter (hardware or lavapipe) and the cover wall is
  usable;
- `fixed48`, `follow` and `bitperfect` play;
- DSD via native PipeWire or DoP;
- USB DAC hotplug and the claim policy work;
- one hour of playback without xruns.

LoongArch64 (`loongarch64-unknown-linux-gnu`, also Tier 2 with host tools) is
the fourth domestic option. It follows the same plan and has the same runner
problem, so it is not tracked separately yet.

## Port phases

P0 and the Windows compile gate are implemented. The rest is the order to do
it in, not a promise.

| Phase | Work | Exit criterion |
|---|---|---|
| **P0** | Linux gnu/musl matrix (this page) | four artifacts on every push |
| **P1** | Platform seams: paths, IPC transport, tray, process supervision | Linux tests unchanged; Windows `cargo check --all-targets` green; `ctl` transport swapped behind a trait |
| **P2** | `AudioBackend` trait + capability model + DoP encoder | `NullBackend` renders deterministic blocks; DoP marker test |
| **P3** | Windows: WASAPI shared + exclusive, endpoint volume, device notifications; design in `docs/wasapi.md` | `fixed48`, `follow`, `bitperfect`, DSD-over-DoP |
| **P4** | macOS: CoreAudio, hog mode, device volume | same four modes |
| **P5** | Packaging, signing, per-platform notices | installable artifacts |

### Windows compile gate

`ci.yml`'s `check-windows` runs `cargo check --workspace --all-targets` for
`x86_64-pc-windows-msvc` on `windows-latest`. Making that meaningful needed
the first round of gating:

- `pipewire`, `alsa` and `libc` (core), `ksni` (bin) and `iced_exwlshell` (ui)
  are `cfg(target_os = "linux")` dependencies;
- `player/output`, `player/hotplug`, `hardware_volume` and `ipc` select a
  platform implementation with `#[path]`; only the neither-Unix-nor-Windows
  case still falls back to the "not implemented" stub;
- `dac` keeps USB enumeration on Windows but reports control transfers as not
  implemented; `mmap` keys on creation/write time instead of dev/inode;
- wallpaper input regions and the lyrics overlay are `cfg`-gated.

WASAPI's shared `fixed48`, exclusive `follow` and `bitperfect` with endpoint
volume, opt-in DoP, and the notification-driven output monitor with the optional
`IPolicyConfig` claim are implemented. The control channel is implemented too:
both transports speak the same newline-delimited JSON from `ipc/protocol.rs`,
Windows uses a named pipe scoped to the user's SID, and the daemon holds a
per-user mutex so two copies cannot both answer `ctl`. The remaining stubs are
USB DAC control transfers (reported as unsupported on Windows) and the
unported platforms.

### Windows link and test gate

`check-windows` never links and `release.yml` has no Windows job, so until
`test-windows` was added the two binaries were not linked anywhere. It runs on
`windows-latest`:

- `cargo test -p v1vid-core -p v1vid`. The core suite is host-independent by
  design (`platform/format.rs` keeps the WASAPI format decisions free of COM),
  the unix-only supervisor tests skip themselves, and the tray text mapping runs
  where it is used. Making it pass took four fixes: a Windows root keeps its
  backslashes, so `Db::paths_under_root` matched nothing and `remove_missing`
  never pruned (`Path::starts_with` replaced the `{root}/` string prefix);
  Windows refuses to truncate a file with a live mapping, so the `SIGBUS` test
  is unix-only; and two spectrum tests used the harness thread name, which
  contains `::`, as a file name.
- `cargo build --bins` — the MSVC link, which `cargo check` cannot reach;
  debug keeps this gate fast.

This is a portability gate, not a runtime one. A VM (WinBoat-style or a plain
QEMU install) can confirm the app starts, the tray appears, the named pipe
answers and shared-mode playback works; it cannot exercise exclusive WASAPI,
DoP, endpoint volume or DirectComposition transparency, because the guest sees
an RDP (or virtio) audio endpoint and a software adapter. Those, and the
`WorkerW` wallpaper host (which needs the console session's Explorer desktop),
still need a real machine. The cheapest way to keep this list short is to keep
moving decisions into host-independent modules, as `platform/format.rs` and
`tray/status.rs` already do.

### Windows control channel

There is no filesystem socket to bind exclusively on Windows: a second daemon
would simply create another pipe instance and answer the same requests. So
`platform/windows/identity.rs` owns two per-user names, both derived from the
token SID with the account name as a fallback:

- `\\.\pipe\v1vid-<SID>` for IPC. The creating token's default DACL grants
  the user and SYSTEM, so the pipe rejects other accounts without a custom
  `SECURITY_DESCRIPTOR`;
- `Local\v1vid-daemon-<SID>` for a mutex claimed before the engine starts.
  `v1vid.exe daemon` exits with "another v1vid daemon is already running" when
  the mutex already exists, so restarting means `v1vid.exe ctl quit` first. A
  crashed daemon releases the mutex with its process.

`ipc/windows.rs` is byte-mode with one thread per connection and polls
`PeekNamedPipe` against a deadline instead of using overlapped I/O, which keeps
the transport synchronous while preserving the Unix client's timeout. The
client reports "the v1vid daemon is not running" when the pipe does not exist
rather than hanging until the timeout.

### Windows manual test checklist

Wine covers the transport and the fallback paths: with the packaged zip,
`v1vid.exe daemon` logs no IPC error, `ctl status` returns the live player
state over the pipe, `ctl ui off` round-trips the supervisor state, `ctl quit`
stops the daemon, and a second `v1vid.exe daemon` exits with "another v1vid
daemon is already running". Wine cannot exercise WASAPI, endpoint volume or
device notifications, so a real Windows machine still has to confirm:

1. `v1vid.exe daemon` in one terminal, `v1vid.exe ctl status` in another;
   `ctl ui off` / `ctl ui on` restarts only the UI child.
2. `ctl quality fixed48` and `ctl quality follow` on the same track; `status`
   shows the matching `output_rate`. `ctl quality bitperfect` must report
   `bitperfect: true`, `volume_control: "hardware"` and `hardware_volume` non-null,
   and the main volume slider must show "硬件音量". If the endpoint rejects every
   exclusive format, the
   same status must show `bitperfect: false` plus the fallback notice, while
   the slider still drives the endpoint (the DSP stays bypassed).
3. With a DoP-capable DAC, `ctl dsd dop` then play a DSF/DFF file. The DAC
   should show 176.4 or 352.8 kHz and the status should keep `native_dsd:
   false`; `ctl dsd pcm` must fall back to FIR PCM with the notice. A DAC
   without DoP support must produce the same PCM fallback instead of noise.
4. Unplug and re-plug the DAC while playing. Playback pauses with an
   `output_notice`, the monitor re-acquires the default endpoint after the
   re-plug, and a default chosen in Windows' own sound settings is respected
   instead of being switched back.
5. Wallpaper mode: settings → 显示模式 → 壁纸层; icons stay on top, the
   toolbar appears over the wall, clicking an icon still opens it and clicking
   the toolbar reaches the app. Check `docs/windows-wallpaper.md` for the
   24H2-specific expectations and the Explorer-restart limit.
6. Tray: the icon appears and the tooltip shows the current title/artist,
   following play, pause and track changes made from the UI. Right-click
   "播放/暂停"、`上一首`、`下一首` work with the main window closed; the
   play/pause label follows the state. "主界面" toggles the window and "退出"
   stops the daemon. Restart Explorer and confirm the icon returns
   (`TaskbarCreated`).
7. The zip is unsigned, so SmartScreen warns on first launch. Signing needs a
   certificate outside this repository; self-signing only removes the warning
   on machines that installed the certificate.

### Seams

New code goes under `crates/v1vid-core/src/platform/`. The Linux implementation
moves the existing code without changing behaviour, so the current tests remain
the regression net.

- `AudioBackend`: enumerate devices, open a stream for a `StreamSpec`, report
  the negotiated rate and disconnects. The realtime callback stays a plain
  `FnMut(&mut [f32])` chain; no trait object and no allocation per block.
- `DeviceControl`: default device, change it, watch for appearance/removal.
  The existing `claim_step` policy is reused; only the mechanism is replaced.
- `HardwareVolume`: platform mixer.
- `Transport`: Unix socket vs named pipe. Both are implemented and share
  `ipc/protocol.rs`; only the platform modules differ.
- `Tray`: `ksni` on Linux, `tray-icon` (or native) elsewhere.

`player/native_dsd/` keeps the raw PipeWire passthrough. The DoP packer is pure and
lives in `platform/format.rs` (`DopPacker`), so its marker and byte-layout
tests run on Linux; the Windows-only `decode/dop.rs` reader wraps
`DsdRawSource` and feeds the normal f32 ring.

## The audio contract

`bitperfect` keeps its current meaning on every backend:

- the stream runs at the track rate;
- software volume, EQ, spatial processing (including crossfeed, static HRTF and
  FIR room correction), loudness compensation, ReplayGain and crossfade are bypassed;
- volume goes to the device mixer (`HardwareVolume`);
- `PlayerState.volume_control` is `hardware` when a device mixer exists, or
  `unavailable` when it does not (the slider is disabled and samples stay at
  unity rather than falling back to software gain).

Capabilities live in the backend, for example:

```rust
pub struct AudioCaps {
    pub exclusive_rate: bool,
    pub native_dsd: bool,
    pub dop_rates: &'static [u32],
}
```

Call sites ask the backend, not `cfg`.

**DSD off Linux is DoP.** Standard Windows/macOS audio APIs do not expose a raw
DSD endpoint. DoP packs DSD bits into 24-bit PCM frames at 176.4 or 352.8 kHz,
with alternating `0x05`/`0xFA` markers in the top byte, and the DAC unwraps
them. The packer is pure Rust in `platform/format.rs` and the Windows reader is
`decode/dop.rs`; the backend opens the right integer format and bypasses the
DSP. DoP is an explicit `DsdMode::Dop` opt-in because Windows cannot detect
whether the DAC understands the markers. If the endpoint does not advertise the
rate, fall back to the existing FIR-to-PCM path, exactly as the PipeWire DSD
path does today.

Windows maps `bitperfect` to WASAPI exclusive mode; macOS maps it to hog mode
plus an integer stream format. Shared mode is `fixed48`. A format change needs
a new exclusive client, so gapless across rates is not guaranteed there; the
existing gapless promise only covers same-rate transitions.

## Non-core surfaces

- `app.rs::run_wallpaper` and `lyrics.rs` become `cfg(target_os = "linux")`.
- `iced_exwlshell` becomes a Linux-only dependency, so a Windows/macOS build
  does not need Wayland headers.
- `WindowMode::Wallpaper` is rejected when loading `ui.json` off Linux, and the
  settings page hides it.
- The desktop lyrics overlay remains experimental on Linux too; it is not part
  of the parity table.

`transparent: true` and the cover-derived tint work on all three platforms.
`blur: true` and the niri/nyxuri palette readers are Linux-only; the built-in
cover palette is the fallback.

## Risks

- **Rate forcing is not portable.** PipeWire's `clock.force-rate` + reconnect
  has no direct equivalent; exclusive-mode initialisation is per format.
- **DoP depends on the DAC.** Not every DSD-capable DAC accepts DoP; the
  fallback must be visible in the UI rather than a silent PCM stream.
- **Windows process model.** `child.kill()` is `TerminateProcess`, and a single
  binary with a `ctl` console role needs `FreeConsole`/`AttachConsole` plus a
  Job Object so children die with the daemon.
- **File identity.** The WavPack cache keys on inode; Windows needs volume
  serial + file index, and case-insensitive path comparison.
- **Alpine artifacts are not portable to glibc.** Ship them as separate
  artifacts; do not call them "static".
