# Process model and supervisor

Detailed daemon/supervisor/tray/state rules moved out of `AGENTS.md`. Related:
`@docs/windows-tray.md`, `@docs/windows-wallpaper.md`, `@docs/ipc-architecture.md`.

## Process model

The daemon owns the engine and tray and supervises `ui`/`lyrics`
children from `state.json`. UI/lyrics are separate processes that talk to the daemon
over IPC; only the daemon registers the tray icon. `v1vid open` is the desktop-entry
role: it asks a running daemon for the main window and starts one only when nothing
answers. `daemon` refuses to start when the Unix control socket already answers,
because `ipc::serve` unlinks the path before binding: a second daemon used to take
over the channel while the first kept the audio device open, which is what produced
the ALSA `EIO` on native DSD.
`state.json` also carries
`ui_request` (one-shot `window`/`wallpaper` for the next UI start, consumed by the
supervisor and passed as `V1VID_SURFACE`), `ui_surface` (what the running UI
reported) and `ui_mode` (the last chosen surface, so the tray's choice survives a
stop). On Windows the supervisor prefers `v1vid-ui.exe` next to the daemon for
the UI child; that binary has `windows_subsystem = "windows"` and is the
console-less launcher. `v1vid.exe ui` remains the fallback. The Windows tray
T1 (`tray/windows.rs`: `Shell_NotifyIcon`, hidden top-level window, main-window
toggle and quit) and T2 (play/pause, previous/next, now-playing tooltip) are
implemented; T3 is cancelled (audio quality stays in the settings page) and
T4 is limited to the embedded icon, see @docs/windows-tray.md. T2 keeps the engine
off the message loop: menu clicks go through a `SyncSender` to a
`v1vid-tray-engine` thread that owns `Arc<Engine>`, and the tooltip polls
`player.state` once a second. The pure text mapping is `tray/status.rs`.
The tray's "main window" uses the request so wallpaper mode cannot swallow it,
its checkbox follows `ui_surface` rather than the `ui` flag, and a 主界面层级 radio
chooses window or wallpaper. A tray-requested surface is saved as the UI preference
when the child starts, so a later manual launch matches it.
