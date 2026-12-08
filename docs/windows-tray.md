# Windows tray

Status: **T1 implemented, T2–T4 planned, not hardware-tested**. Linux keeps
`ksni`; the Windows daemon owns a native `Shell_NotifyIcon` tray in
`crates/v1vid/src/tray/windows.rs`. T1 covers the icon, the main-window toggle
and quit.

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
| **T2** | play/pause, previous/next, now-playing tooltip | menu actions reach the engine without blocking the message loop |
| **T3** | quick toggles (EQ, bit-perfect/DoP mode) and a settings entry | state stays in sync with the UI/`ctl` |
| **T4** | embedded icon, autostart opt-in, single-instance guard, overflow behavior | installer/shortcut quality; no duplicate daemons |

Wallpaper mode and desktop lyrics are Linux-only. The Windows menu must not
grow items that cannot work there.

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
a known window handle; that is a T2/T3 improvement. T1 deliberately keeps the
Linux toggle behaviour so both trays behave the same.

### Icon asset

T1 uses `LoadIconW(None, IDI_APPLICATION)` so there is no asset pipeline yet.
T4 should embed a small `.ico` in the executable (a build-script resource for
MSVC, or `include_bytes!` + `CreateIconFromResourceEx`). An external `.ico` next
to the zip is fragile and does not survive a user moving only the exe.

## T2: playback controls

The message loop must never block on the engine. The daemon already has an
`Engine` behind an `Arc`; pass a narrow control handle (a channel or a cloneable
`PlaybackControl` that sends the same `PlayerCommand`s as `ctl`) into
`tray::spawn`. The menu callback only enqueues; the engine thread does the work.
Tooltip updates can be pushed from the same control handle, but must not call
out from the audio thread.

Parity first: the Linux tray currently toggles UI/lyrics and the main surface,
not transport controls. T2 is a Windows improvement, not a requirement for T1.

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
- CI compiles `tray/windows.rs` on `windows-latest`; it cannot assert that the
  icon appears.
- Manual check on a Windows VM: add/remove the icon, Explorer restart
  (`TaskbarCreated`), open/close the UI, quit while playing, high-DPI scaling,
  and the notification-area overflow menu.
- `Shell_NotifyIcon` failures are logged and do not take the daemon down; the
  UI and `ctl` remain usable without a tray.
