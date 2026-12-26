# v1vid-lite UI

`crates/v1vid-lite` is the prototype CPU-only, main-window-first companion
binary (`v1vid-lite`) built on `taut` 1.0 for old machines. It intentionally
leaves out the stage renderer, wallpaper layer and lyrics overlay.

- **Window**: `taut` CPU renderer (default features plus `shaping` and
  `fallback-fonts`), opaque flat panels, no backdrop blur or continuous
  animation. The 1040×700 window contains the now-playing card and 曲库 / 队列 /
  歌单 / 歌词 tabs.
- **Workers**: one persistent IPC worker serializes all player/list writes and
  polls `player.state` every 500 ms; one persistent cover worker decodes covers
  off the UI thread, reusing the full UI's `thumbs-v2` cache first and
  downscaling cold covers. Results travel through `taut::channel`; the UI
  thread never blocks on IPC or image decoding.
- **Tabs**:
  - 曲库: virtualized searchable library; clicking plays the whole library queue
    at that index.
  - 队列: on-demand `player.queue` list, click jumps via `player.jump`.
  - 歌单: list/load/play playlists, create new, save current queue, add/remove
    current track.
  - 歌词: lazy `lyrics.get` with 1-second retry while open, active-line
    highlight, auto-scroll and click-to-seek.
- **Cold start**: probes `app.version` using the normal IPC request timeout. If no daemon
  answers, it rewrites `state.json` with `ui = false` and clears
  `ui_surface`/`ui_request` (preserving `ui_mode`, lyrics preference and
  generations), then spawns the sibling `v1vid daemon` detached (Unix separate
  process group, Windows `CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW`). If the
  spawn fails the previous state is restored. `V1VID_DAEMON` overrides the
  daemon path; workers retry the library fetch once the daemon comes online.
- **Build/tests**: `cargo build -p v1vid-lite`, `cargo test -p v1vid-lite`;
  headless `taut::testing::Trial` tests drive the real view without a daemon or
  socket.
