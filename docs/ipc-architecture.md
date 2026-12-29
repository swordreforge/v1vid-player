# IPC architecture

Detailed wire, transport, snapshot, delta-sync and background-queue rules moved
out of `AGENTS.md`. Related designs: `@docs/ipc-slimming.md`,
`@docs/rkyv-ipc-plan.md`, `@docs/library-sync-plan.md`, and
`@docs/rkyv-buffer-fuzz-ui-plan.md`.

## IPC

Newline-delimited JSON, one request per connection; `ipc/protocol.rs`
holds the wire types (`MAX_MESSAGE` is 16 MiB so a few-thousand-track
`library.list` response still fits; `Track` omits `None`, empty text and
other unset optional fields from its JSON, so the same library stays well
under that cap, and an over-cap frame becomes `Error::MessageTooLarge`
instead of being reported as the daemon going offline). Typed handlers
return `Reply::typed(...)` (`Box<RawValue>`) so the response embeds raw JSON
without an intermediate `Value`; the client decodes the envelope with a
borrowed `RawValue` straight into the target type. `library.snapshot` returns
a compact `LibrarySnapshot` (interned strings, display/quality fields only)
for UI/lite, while `library.list` keeps the full `Vec<Track>` shape for
`ctl` and older clients; design in `docs/ipc-slimming.md`. With
`format = "rkyv"`, `library.snapshot` returns a length-prefixed binary frame
(`V1RK` magic + format + u16 schema + u32 length + rkyv payload); `rkyv` 0.8
format features are pinned in `crates/v1vid-core/Cargo.toml` and the schema
version lives in `ipc/protocol.rs`, so layout changes must bump it. An older
daemon ignores `format` and returns JSON, which the client still accepts;
plan in `docs/rkyv-ipc-plan.md`. `Db::library_snapshot` reads only the
snapshot columns and interns strings directly (no `Vec<Track>` temporary);
`Engine` caches the encoded JSON and rkyv payloads keyed by
`Db::library_revision`, which upsert/remove bump (loudness-only updates do
not invalidate it). `to_rkyv_into` encodes into a caller-supplied `Vec`
(reusing capacity without `AlignedVec`'s temporary copy), cached/server
binary replies hold `Arc<Vec<u8>>`, and Unix/Windows transports write the
11-byte binary frame header directly followed by the payload instead of
building a second full frame buffer. The same revision is persisted in
`library_state`, each changed row records `tracks.library_rev` and deletes
write `library_deletions` tombstones, so `library.snapshot` with
`since_revision` returns `LibrarySync` (rkyv format id 4: full/empty/delta
rows plus removed paths) while calls without the parameter keep the old
snapshot shape. The cache also keeps the encoded full `LibrarySync` for
`since_revision = 0`; an old daemon answers with format id 1 or JSON, which
clients treat as a full revision-0 fallback. UI and lite merge deltas
through `LibrarySnapshot::merge_delta`; the main UI prepares the merged
snapshot, interned labels and wall groups on a background worker
(`LibraryPrepared`) and only swaps the results on apply, re-sorting groups
if the facet changed in flight. Selected paths/manual variant choices are
retained and overlapping UI refreshes are coalesced into one pending
follow-up. UI and lite keep `Arc<LibrarySnapshot>` and read
borrowed `LibraryRow` views resolving the string table; they no longer
reconstruct `Vec<Track>` from the snapshot. `player.queue` and
`playlist.get` also accept `format = "rkyv"` (format ids 2/3): the queue
uses the `LibrarySnapshot` shape and the playlist uses `PlaylistSnapshot`
(a `LibrarySnapshot` plus entry links, with `PlaylistRow` views and missing
paths preserved); their default JSON stays the legacy `Vec<Track>` /
`Vec<PlaylistEntry>` shape for old clients and `ctl`, while new clients
request rkyv and accept legacy JSON as a fallback. UI/lite queue and open
playlist state are `Arc<LibrarySnapshot>` / `Arc<PlaylistSnapshot>`.
`ipc/unix.rs` serves `$XDG_RUNTIME_DIR/v1vid/control.sock`
and `ipc/windows.rs` serves the named pipe `\\.\pipe\v1vid-<SID>` (the name
comes from `platform/windows/identity.rs`; the pipe inherits the token's default
DACL, so other accounts cannot connect). The Windows daemon also takes the
`Local\v1vid-daemon-<SID>` mutex because a second daemon would otherwise serve
another pipe instance. All
methods are routed through `Engine::dispatch` in `crates/v1vid-core/src/engine.rs`,
which dispatches by prefix to `engine/handlers/*`; `frontend.set` is handled in
`crates/v1vid/src/daemon.rs` because it mutates supervisor state. When adding a
method, update the `ctl` mapping in `crates/v1vid/src/ctl.rs` if it should be
reachable from the CLI. The UI polls `player.state`, `library.scan_status`,
`player.queue`, `playlist.list`, `lyrics.get` and the settings reads through
`background::task` (with in-flight/pending guards and a small persistent
worker pool, so periodic polls do not create a thread per tick) and applies
the result messages in `update`. New UIs use state-aware `lyrics.lookup`
(`found`/`pending`/`missing`/`instrumental`/`invalid_reference`; `lyrics.get`
remains the legacy document/null method) and stop IPC retries on terminal
states, so a classified instrumental track or final missing cache is polled
once instead of every second; the main UI re-queries after a classification
change, while the overlay/lite retry on the next track. Old daemons without
`lyrics.lookup` fall back to `lyrics.get`. The `lyrics.rs` overlay does the
same for its 5 Hz `player.state`/lookup poll. Keep new periodic reads off the
UI thread the same way.
Interactive writes go through the serialized queues in `app/ipc_queue.rs`
(`pending_tasks` drains their worker tasks at the end of `update`): playback,
volume, playlist and settings writes share the control queue, EQ has its own
queue and Spatial its own, so a slow IR/HRTF load cannot block volume. Slider
previews coalesce by replacing the last queued preview. Keep new writes on
these queues rather than calling `api::*` on the UI thread.
