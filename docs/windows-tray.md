# Windows tray

Status: **T1 and T2 implemented, T3 cancelled, T4 narrowed, not
hardware-tested**. Linux keeps `ksni`; the Windows daemon owns a native
`Shell_NotifyIcon` tray in `crates/v1vid/src/tray/windows.rs`. T1 covers the
icon, the main-window toggle and quit; T2 adds play/pause, previous/next and
the now-playing tooltip.

## Why not `ksni`

`ksni` implements the D-Bus StatusNotifierItem protocol. Windows has neither
D-Bus nor that protocol; the native equivalent is `Shell_NotifyIconW` plus a
hidden top-level window that receives menu and broadcast messages. The tray
must also live in the daemon, not the UI child: the UI process can exit, be
restarted for a font change, or be closed from the tray while the daemon keeps
playing.

## Phases

| Phase | Work | Exit criterion |
|---|---|---|
| **T1** | icon, tooltip, "主界面" toggle, "退出" | **code done**: `tray/windows.rs` adds/removes the icon, re-adds on `TaskbarCreated`, toggles the UI through `DesiredState` and stops the daemon; manual Windows check pending |
| **T2** | play/pause, previous/next, now-playing tooltip | **code done**: menu clicks enqueue to a worker thread that owns the `Engine`, the tooltip follows `player.state` once a second, and the label/tooltip mapping is unit-tested in `tray/status.rs`; manual Windows check pending |
| ~~T3~~ | **cancelled**: EQ and audio quality (fixed48/follow/bit-perfect, DoP) stay in the settings page and player toolbar; the tray does not toggle DSP |
| **T4** | embedded icon and overflow behavior; autostart is not a tray menu item | no placeholder system icon; single-instance already done |

Desktop lyrics are Linux-only. Wallpaper mode is also available on Windows
through the `WorkerW` layer (`docs/windows-wallpaper.md`), so the main-window
toggle still has to respect the requested surface. The Windows menu must not
grow items that cannot work there.

### Audio quality is not a tray concern

`fixed48` / `follow` / `bit-perfect` are chosen on the settings page
(`View::Settings`), and DoP is the 音质 → DSD 输出 row there (the player
toolbar's DSD button cycles the same state). They
renegotiate the output stream and, for bit-perfect, bypass software volume, EQ,
crossfeed, ReplayGain and crossfade. Putting them behind a tray checkbox would
add a second control surface for a destructive audio change and duplicate the
settings page, so T3 was cancelled: the tray keeps transport, the main window
and quit. A future page shortcut would only open the settings page, not change
the mode itself.

## T1 shape

`crates/v1vid/src/tray/mod.rs` is the platform dispatcher, like `hotplug.rs`:

```text
tray/mod.rs        `#[cfg(target_os = "linux")] mod linux;`
                   `#[cfg(windows)] mod windows;`
tray/linux.rs      the existing ksni implementation
tray/windows.rs    Shell_NotifyIcon implementation
```

The daemon changes its `#[cfg(target_os = "linux")]` guard to
`#[cfg(any(target_os = "linux", windows))]` and keeps the same
`spawn(desired, shutdown)` / `drop(handle)` lifecycle.

### Thread and window

The tray owns a dedicated thread with a hidden top-level window. It must not
be `HWND_MESSAGE`: message-only windows do not receive the `TaskbarCreated`
broadcast.

1. `CreateWindowExW(0, class, ..., None /* parent */, ...)` with no
   `WS_VISIBLE`;
2. `RegisterWindowMessageW("TaskbarCreated")` so the icon is re-added after
   Explorer restarts;
3. `Shell_NotifyIconW(NIM_ADD, &NOTIFYICONDATAW { hWnd, uID: 1,
   uCallbackMessage: WM_APP + 1, hIcon, szTip: "v1vid", uFlags: NIF_MESSAGE |
   NIF_ICON | NIF_TIP })`;
4. `GetMessageW` / `TranslateMessage` / `DispatchMessageW` until `WM_CLOSE`.

The callback is `WM_APP + 1`; `lParam` carries `WM_RBUTTONUP` /
`WM_LBUTTONDBLCLK`. Right-click calls `SetForegroundWindow` before
`TrackPopupMenu(TPM_RETURNCMD | TPM_RIGHTBUTTON)`, otherwise the menu does not
dismiss when clicking elsewhere (a documented Win32 quirk). `WM_COMMAND`
dispatches the menu IDs.

The handle owns the window handle and thread id, so `drop` can
`PostMessageW(WM_CLOSE)`, `JoinHandle::join`, and remove the icon. The thread
also checks the shared `shutdown` flag on a low-frequency timer
(`SetTimer`/`WM_TIMER`, 500 ms) so a daemon shutdown initiated through IPC still
removes the icon.

### Menu and state

Menu state is read from `Arc<Mutex<DesiredState>>`, the same state the Linux
tray uses. T1 mirrors the Linux checkbox semantics rather than inventing a
focus protocol:

- **主界面** (checkmark): if `ui_surface == Some(UiSurface::Window)`, set
  `ui = false` and clear `ui_surface`/`ui_request`; otherwise set `ui = true`,
  `ui_request = Some(UiSurface::Window)` and bump `ui_generation`, then
  `save_state`. `UiSurface::Wallpaper` is never set on Windows. The supervisor
  sees `ui`/`ui_request` and starts `v1vid-ui.exe` (the console-less launcher
  documented in `docs/cross-platform.md`).
- **退出**: `shutdown.store(true)`, then `PostMessageW(WM_CLOSE)`.

The checkbox follows `ui_surface` (what the child reported), not the desired
latch, so a failed spawn does not leave a checked item with no window.

Bringing an already-open window to the foreground needs a focus IPC method or
a known window handle; that is a later improvement. T1 deliberately keeps the
Linux toggle behaviour so both trays behave the same.

### Icon asset

T1 uses `LoadIconW(None, IDI_APPLICATION)` so there is no asset pipeline yet.
T4 should embed a small `.ico` in the executable (a build-script resource for
MSVC, or `include_bytes!` + `CreateIconFromResourceEx`). An external `.ico` next
to the zip is fragile and does not survive a user moving only the exe.

## T2: playback controls

`spawn` now takes the daemon's `Arc<Engine>`. The window thread never calls
`dispatch`; it holds a `SyncSender<TrayAction>` and tries to enqueue the click.
A dedicated `v1vid-tray-engine` thread owns the engine handle:

- `播放` / `暂停` reads `player.state` and sends `player.pause` or
  `player.resume`, matching the UI's toggle. With no track it does nothing,
  because `resume` would otherwise mark the player playing with an empty queue;
- `上一首` / `下一首` send `player.previous` / `player.next`;
- the same thread polls `player.state` once a second, so a track change made
  from the UI or `ctl` updates the icon too. It only posts `WM_TRAY_TIP` when
  the tooltip or status changed.

The queue capacity is 8 and `try_send` is deliberate: a full queue drops a
click instead of stalling `TrackPopupMenu`'s owner. Dispatch errors are logged
from the worker thread, never from the message loop.

The tooltip is `v1vid · [已暂停/已停止 ·] title — artist`, truncated to the
128-UTF-16 `szTip` limit at a char boundary. The mapping lives in
`crates/v1vid/src/tray/status.rs` so its tests run on Linux too; only the
`Shell_NotifyIcon` calls are Windows-gated.

T2 is a Windows improvement: the Linux tray still only toggles UI/lyrics and
the main surface, and parity between the two is not promised.

## Autostart and single instance

- Autostart is per-user: `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
  with `v1vid.exe daemon`. No elevation, no service.
- The daemon should hold a named mutex (or use the IPC pipe's ownership) so a
  second `v1vid.exe daemon` exits immediately and focuses the existing UI. The
  Unix socket already gives single-instance semantics on Linux; Windows needs
  the equivalent before autostart ships.

## Testing

- The menu-state mapping (which item is checked, which surface is requested) is
  pure and can be unit-tested next to the existing supervisor tests.
- `tray/status.rs` covers the tooltip limit, truncation at a surrogate boundary,
  the state word and the play/pause label on every host.
- CI compiles `tray/windows.rs` on `windows-latest`; it cannot assert that the
  icon appears.
- Manual check on a Windows VM: add/remove the icon, Explorer restart
  (`TaskbarCreated`), open/close the UI, quit while playing, high-DPI scaling,
  and the notification-area overflow menu.
- `Shell_NotifyIcon` failures are logged and do not take the daemon down; the
  UI and `ctl` remain usable without a tray.
