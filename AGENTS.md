# Memory

## Project Overview
`v1vid` is a local, lyrics-first music player for Wayland (target compositor: niri),
written in Rust. See @README.md for the feature overview and @Cargo.toml for the
workspace and profiles. Detailed design notes and history live in @docs/PROGRESS.md; the stage
schema reference is in @docs/scene-fields.md and its design in @docs/lyrics-stage.md;
the module-splitting proposal is in @docs/refactor-plan.md; the Linux build matrix
(gnu/musl, x86_64/aarch64/riscv64) and the cross-platform port phases are in
@docs/cross-platform.md, the Windows audio design is in @docs/wasapi.md, the
Windows wallpaper host in @docs/windows-wallpaper.md, and the cover-wall hover
effects (spotlight dim, duotone/mesh treatment) in @docs/wall-effects.md — a
proposal, not implemented.
What a background shader may
contain is in @docs/shader-support.md: entry and stages, globals, language constructs,
the builtin inventory, channel types, and the declarations rejected at compile time.

The workspace has three crates:

- `crates/v1vid-core` — engine: config, SQLite library/playlists, scanner/tags/covers,
  LRC, decoding, DSP, PipeWire output, IPC, supervisor.
- `crates/v1vid-ui` — iced 0.14 main window (cover wall, queue drawer, device page,
  palette/frost/glass widgets) and the `iced_exwlshell` lyrics overlay.
- `crates/v1vid-lite` — prototype CPU-only, main-window-first companion binary
  (`v1vid-lite`) built on `taut` 1.0 for old machines. It intentionally leaves out
  the stage renderer, wallpaper layer and lyrics overlay; blocking IPC and cover
  decoding run on persistent worker threads and reach the UI through a
  `taut::channel`, with the library list virtualized and all player writes routed
  through one serialized IPC worker. Its main window has 曲库 / 队列 / 歌单 / 歌词
  tabs (virtualized searchable library, queue refresh/jump, playlist create/save
  queue/add/remove current/play, and synced click-to-seek lyrics fetched lazily
  with a one-second retry while the tab is open). On a cold start with no daemon answering it
  spawns the sibling `v1vid daemon` detached (after clearing `state.ui`/surface
  request in `state.json` so the supervisor does not also open the full iced UI)
  and retries the library fetch once the daemon comes online; `V1VID_DAEMON`
  overrides the daemon path for tests.
- `crates/v1vid` — one binary with `daemon` / `ui` / `lyrics` / `ctl` roles.

## Architecture Notes

- **Process model**: the daemon owns the engine and tray and supervises `ui`/`lyrics`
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
- **IPC**: newline-delimited JSON, one request per connection; `ipc/protocol.rs`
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
  not invalidate it). The same revision is persisted in `library_state`, each
  changed row records `tracks.library_rev` and deletes write
  `library_deletions` tombstones, so `library.snapshot` with `since_revision`
  returns `LibrarySync` (rkyv format id 4: full/empty/delta rows plus removed
  paths) while calls without the parameter keep the old snapshot shape. The
  cache also keeps the encoded full `LibrarySync` for `since_revision = 0`; an
  old daemon answers with format id 1 or JSON, which clients treat as a full
  revision-0 fallback. UI and lite merge deltas through
  `LibrarySnapshot::merge_delta`, retain selected paths/manual variant choices
  and rebuild derived groups; overlapping UI refreshes are coalesced into one
  pending follow-up. UI and lite keep `Arc<LibrarySnapshot>` and read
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
  the result messages in `update`; the `lyrics.rs` overlay does the same for
  its 5 Hz `player.state`/`lyrics.get` poll. Keep new periodic reads off the UI
  thread the same way.
  Interactive writes go through the serialized queues in `app/ipc_queue.rs`
  (`pending_tasks` drains their worker tasks at the end of `update`): playback,
  volume, playlist and settings writes share the control queue, EQ has its own
  queue and Spatial its own, so a slow IR/HRTF load cannot block volume. Slider
  previews coalesce by replacing the last queued preview. Keep new writes on
  these queues rather than calling `api::*` on the UI thread.
- **Audio path**: decoder thread → `rtrb` f32 ring → backend callback (PipeWire today).
  EQ (static and dynamic bands), spatial processing (matrix/M-S/width/balance,
  per-channel static EQ, IIR bass mono, crossfeed, optional static HRTF binaural
  and FIR room-correction convolution), and volume-dependent loudness
  compensation run in the
  backend-neutral `output/process.rs` processor before volume; the callback
  pins itself to isolated CPUs and enables x86
  FTZ/DAZ on first run. EQ coefficients are designed at the connected stream rate, so
  `follow` mode rebuilds them when the rate changes. Native DSD is a separate exclusive
  path that bypasses software DSP. The ring is filled to three seconds at the connected
  rate (`mix::ring_limit`), not three seconds at `MAX_RATE`.
  Native DSD is card-wide, not stream-wide: it switches the ALSA card to `pro-audio` and
  the sink node to `PortConfig=passthrough`, and a leftover pair silences every
  application on that card while the UI still shows a moving level. So the switch is
  journalled in `native-dsd-restore.json` (card, previous profile, default sink, node id)
  before it happens, undone before the PipeWire objects are dropped, and replayed by
  `Player::new` when the journal is still there (a daemon killed mid-switch). A link that
  does not come up within 6 s counts as a failure, and `auto` then plays the FIR→PCM
  reader instead of leaving a silent "playing" track. Native/bit-perfect have no software
  gain, so `Player::set_volume` routes to the card mixer and the toolbar slider is the
  only volume control (`ctl hwvolume`); the release handshake between the PCM and DSD
  streams is `Shared::native_active`, and the PCM node is matched by
  `application.process.id`, not by node name, because the node outlives the disconnect.
  `PlayerState.output_device` names the sink behind the hardware-volume label, and
  `Player::hardware_for_output` only reuses a cached mixer while its ALSA card matches
  `output_card`; `reconnect_output` clears and re-resolves it, and the hotplug monitor
  refreshes it on a default change. A watched analog sink disappearing while
  `native_active` is set (or while another sink on the same ALSA card exists) is the
  native DSD profile switch, not a loss (`is_card_profile_switch`). The native path is
  gated by `Config.dsd_max` (64/128/256/512/1024, default 256): `auto`
  and `native` share the ceiling and an over-limit file never touches the card, because a
  device's advertised DSD range is a claim, not a capability (the LECITEL here advertises
  DSD512 and plays noise). `PlayerState.native_dsd` means "actually streaming"
  (`Shared::native_playing`), while the handshake flag `native_active` still drops the PCM
  links, so a failed attempt never claims to be native; `DsdForm` is the three-form label
  (`native`, `converted`, `pcm`). Both native forms read the file on a producer
  thread that feeds a bounded channel of blocks (`spawn_source`), so the passthrough
  callback only copies bytes: the converted path costs 31% of a core and doing that in
  the audio callback made it stutter (one 16 KB block is several ms of audio, and a cache
  miss is an xrun). A seek goes back over a channel, the queued blocks are dropped, and
  the producer stays alive after end-of-stream so seeking back works. The DSD→PCM decimation is a 4th-order CIC (four
  wrapping integer integrator/comb pairs, ÷8) followed by 63/255-tap stages at
  352.8 kHz, which is also what makes the top octave flat (`ChannelFilter` used to put
  -6 dB at 20 kHz); its dot products go through `dot`, an AVX2+FMA (8-wide, four
  accumulators) or NEON kernel with a scalar fallback, because Rust cannot vectorise an FP
  reduction on its own. A plain boxcar is *not* enough: a ÷8 moving sum is only ~-21 dB
  down at its fold, which lands at 22 kHz, i.e. inside the audio band where no later stage
  can remove it (measured -47 dBFS of signal-dependent noise before the order was fixed).
  Measured: DSD512 47% → 6% of a core per channel. `converted` is `decode/dsd_convert.rs`, opt-in via
  `config.dsd_convert` (default off): an over-limit file is decoded to 176.4 kHz with a
  flat-to-20 kHz cascade (a single wide stage at the source rate cannot be both flat and
  steep, so the last stages run at 705.6/352.8 kHz), then a second-order delta-sigma
  re-modulates it to 1 bit at DSD256. It is a real DSD stream but not the file's own, so
  the form is reported as `converted` and the notice says 转换版; tests measure -95 dBFS
  in band at 1 kHz and -69 dBFS for a full-scale 19 kHz tone, which is why it stays off.
  `player/` is split into `decode`, `playback`, `output`, `process`, `native_dsd`,
  `state`, `queue`, `mix` and `cpu`; `output/process.rs` is the block processor both
  PipeWire and the future WASAPI backend call.
- **Windows audio**: `platform/format.rs` is the pure WASAPI format
  negotiation (shared/exclusive/DoP candidates and the integer frame writer);
  `platform/windows/audio.rs` enumerates endpoints, maps the PKEYs and builds
  `WAVEFORMATEXTENSIBLE`; `player/output/windows.rs` runs shared fixed48,
  exclusive follow, exclusive bitperfect and opt-in DoP, rebuilding the client
  on a rate, source-width or DoP change. `bitperfect` picks the container from
  `decode::Reader::output_bits()`; `platform/windows/volume.rs` is
  `HardwareVolume` over `IAudioEndpointVolume`, opened per call because
  `IMMDevice` is apartment-bound. `PlayerState.bitperfect` is true only while
  an exclusive stream is actually open (the backend sets
  `AudioControl::exclusive_active`); a shared fallback reports false and keeps
  the DSP bypass, so `dsp_bypassed()` still routes volume to the endpoint. DoP
  (`DsdMode::Dop`) is pure-packed by
  `platform/format.rs::DopPacker` and read by Windows-only `decode/dop.rs`;
  `dop_active` makes the processor bypass all DSP and sends volume to the
  endpoint. `player/hotplug/windows.rs` registers an `IMMNotificationClient`
  and drives the shared `hotplug/watch.rs` claim policy; `platform/windows/policy.rs`
  is the optional `IPolicyConfig` claim with a follow-the-default fallback.
  `output_epoch` makes the render thread re-acquire the default endpoint, and
  errors enter a reopen loop instead of killing the audio thread. Rejections
  fall back to shared/PCM and report through `AudioControl::backend_note` and
  `output_notice`; see @docs/wasapi.md. `ci.yml`'s `test-windows` runs the core
  suite on `windows-latest` and links both binaries for MSVC — the only job that
  links them at all. That is a portability gate, not a runtime one: exclusive
  WASAPI, DoP, endpoint volume, DirectComposition transparency and the `WorkerW`
  host still need real hardware, because a VM only offers an RDP or virtio audio
  endpoint and a software adapter; see @docs/cross-platform.md.
- **Spatial**: `core/src/spatial/` is a crate-ready module below `player`
  (`mod.rs` model/validation/`SpatialControl`, `dsp.rs` fixed-size realtime stage
  with 30 ms numeric glide and 5 ms structural fades, `crossfeed.rs` configurable
  crossfeed, `convolution.rs` FIR, `hrtf.rs` static SOFA HRTF). The chain is
  `EQ -> spatial (matrix/M-S/channel EQ/width/balance/bass mono/(crossfeed or
  HRTF)/FIR) -> loudness -> volume -> soft_limit`; disabled spatial is bit-exact,
  bit-perfect / DoP / native DSD bypass it. `Config.spatial` stores `enabled`,
  active `preset`, named `saved` presets and `version`; legacy `Config.crossfeed`
  migrates once into `spatial.preset.crossfeed` and is removed from disk.
  `EqPreset.spatial_preset` binds an EQ preset to a spatial preset name (loaded
  on `player.eq.preset.load`, missing target leaves spatial unchanged). Legacy
  `player.crossfeed`/`ctl crossfeed` and the toolbar CF button update
  `spatial.preset.crossfeed` and enable the stage for non-off presets.
  `SpatialPreset.enhance_enabled` is the 空间增强 module switch (default true):
  false bypasses matrix/M-S/channel EQ/width/balance/bass-mono/crossfeed while
  keeping their parameters, leaving FIR convolution and HRTF independent. FIR
  room correction accepts WAV and AIFF/AIFF-C PCM 16/24/32-bit and float
  32/64-bit IRs (10 s/64 MB cap, at most 16 source channels), resamples offline
  to the stream rate, uses peak normalization and `fft-convolver` 0.4 two-stage
  partitioned convolution (head 256 frames, tail via
  `compute_tail_block_size`) for the four true-stereo paths: mono duplicates to
  L/R, 2-channel fills LL/RR direct paths, 4-channel maps in file order to
  LL/LR/RL/RR cross paths, and other multichannel counts use the first two
  channels with a preview note. Mix/preamp glide,
  pre-delay/IR/mode changes fade; IR loading/preparation runs on the
  `v1vid-spatial-ir` worker and installs a preallocated runtime through
  `SpatialControl`, so the callback allocates nothing. Static HRTF
  (`SpatialPreset.hrtf: Option<HrtfConfig>`) uses the pure-Rust `sofar` 0.4.1
  crate with default features off: bundled MIT KEMAR Normal/Large and CC BY 4.0
  Meta SS2 A/B SOFA assets (`assets/hrtf/*.sofa`, attributions in
  `THIRD_PARTY_NOTICES.md`) or a user-supplied `.sofa` path (64 MB cap, 2
  receivers, taps/rate/delay bounds). Two virtual
  speakers at ±`speaker_angle_deg` (default 30°) and `elevation_deg` feed four
  HRIR paths resampled by the existing windowed-sinc resampler into the same
  partitioned convolver; HRTF takes precedence over crossfeed (crossfeed bypassed
  while a matching HRTF template is active, parameters kept), sits before FIR,
  and adds 256 frames latency. The worker/source cache in `SpatialControl` avoids
  reparsing the SOFA on angle/rate edits; `player.spatial.hrtf.load` /
  `ctl spatial hrtf [kemar_normal|kemar_large|meta_ss2_a|meta_ss2_b|custom <file.sofa>]`
  validates,
  installs and persists (`hrtf.load` failure leaves old config intact). A
  missing/bad SOFA reports `SpatialStatus.hrtf_error` and bypasses HRTF without
  blocking playback. `HrtfInfo` also carries a normalized four-path frequency
  response for the read-only HRTF preview. Total spatial latency (`latency_frames/ms`) is FIR
  (256 + pre-delay) plus HRTF (256 when active), reported as
  `PlayerState.spatial_latency_frames/ms`, compensated in `position_ms`, cleared
  by seek/flush and rebuilt on rate change. A missing/bad IR only bypasses
  convolution and reports `status` in `spatial.get`. `player.spatial.ir.load` /
  `ctl spatial ir <file>` loads and applies an IR (failure leaves the current
  config untouched). `player.spatial.get` returns a flattened `SpatialState`
  (config + status, including `hrtf_loaded`/`hrtf_error`/`hrtf_info`).
- **EQ**: `core/src/eq.rs` holds the data model and both DSP stages. Static bands use
  `biquad`'s RBJ coefficients + TDF2. `EqBand.enabled` (serde default true) makes a
  disabled band identity in the static chain and turns its dynamic detector off, so
  the editor can bypass a band without deleting it. `EqPreset::response_db` sums the
  enabled static bands for the editor curve (no preamp, no dynamic gain), and
  `auto_preamp` reuses it before adding the dynamic boost ceiling. A band with
  `dynamic` gets two extra TPT SVFs per
  channel: a band-pass detector on the pre-EQ sample (per channel, then linked by the
  larger magnitude) and a fixed-coefficient bell `y = x + (A−1)·k·bp` on that band's
  static output. Level/gain maths runs at a ~48 kHz control rate with a linear gain
  ramp between ticks. Live edits keep filter state: numeric changes glide for 30 ms
  and retune every 32 samples, while band count/type/enable/dynamic toggles fade
  5 ms out and in; `EqControl::apply` takes the hard rebuild only when the stream
  rate changes. `player.eq.get/set` and `player.eq.preset.*` drive
  `EqControl`; `player.eq.get` reports the live preset, so a `persist = false`
  preview reads back before it is saved. The editor keeps a local draft: slider moves
  preview through a 60 ms subscription, release/page-leave commits with
  `persist = true`, and preset load/flat replace the draft so undo/redo covers them.
  The advanced form edits all eight filter types and per-band dynamic parameters;
  type/dynamic toggles take the structural fade path. Solo sends a one-band preset with
  `persist = false` (full-draft edits still commit, and leaving the page restores the
  full chain). A/B and undo are UI-only snapshots, save-as/rename/delete call
  `player.eq.preset.*`, and import calls `player.eq.import` then reloads `player.eq.get`.
  `ctl eq get/set/band/dyn/preset/flat` is the CLI, and presets live in `config.json`.
  The grey backdrop is `spectrum.rs`: a daemon-side sampled 1/24-octave average (8–24
  four-second windows, at most 96 s decoded, in-memory cache keyed by media path +
  mtime + size + CUE span) served by `player.spectrum`. It is not a real-time analyser
  and does not touch the audio callback. `bitperfect` and native DSD bypass the EQ
  module, but the spectrum still describes the source file.
- **Loudness compensation**: `core/src/equal_loudness.rs` is volume-dependent, not
  track-dependent. It derives two shelf gains from the ISO 226:2003 contour difference
  (1 kHz normalized): a 130 Hz low shelf at 0.526 dB per dB of attenuation and a
  10 kHz high shelf at 0.161 dB/dB, with 12/4 dB caps and a 30 dB attenuation cap. The
  gain follows `-20·log10(volume)` with 40 ms smoothing, coefficients are retuned every
  32 frames without resetting state, and the module fades out before bypassing.
  `player.loudness[.get]` and `ctl loudness on|off|amount` drive
  `EqualLoudnessControl`; the settings page exposes the switch and a 0–100%
  strength slider, which commits on release instead of writing `config.json` on
  every drag step. `config.json` stores `equal_loudness`. The filters sit after
  crossfeed and before the volume multiply, so a low-volume bass lift is scaled down
  by the volume and cannot clip at the limiter on its own. `bitperfect` and native DSD
  bypass it.
- **Whole-file mapping**: only `.wv` and `.ape` map the file, because
  `oxideav-wavpack` and `oxideav-ape` take a whole-file `&[u8]`; `.dsf`/`.dff` walk
  chunks with `BufReader`+`SeekFrom` and Symphonia pulls packets, so neither needs it.
  Random access alone does not require a mapping — `mmap::MappedFile` exists because
  the codec *API* forces a contiguous slice, not because the format is indexed.
  `MappedFile::bytes()` re-stats the file and returns an error if it shrank, since a
  truncation under a live mapping is a `SIGBUS` the `panic = "abort"` binary cannot
  catch; a rename over the path stays valid because the mapping holds the old inode.
  `MappedFile::identity()` is the inode the mapping actually holds, and the WavPack
  scan cache in `decode/wavpack.rs` keys on it (not on a fresh `stat(path)`), so a CUE
  album's later spans reuse the first span's index. The cache holds at most 16
  entries and stores only the index, never the mapping.
- **Decode layer**: `src/decode/` is the lowest layer, below both `player` and
  `analysis`. `decode/mod.rs` holds `Reader`/`Decoder`/`Pipeline` and dispatches by
  extension before Symphonia; the format readers sit beside it:
  `.dsf` / `.dff` → `decode/dsd.rs` (DSF and DSDIFF parsers, DST `DSTF` frames through
  `decode/dst.rs`, + FIR → 176.4 kHz; both also provide raw `DSD_U32_BE` streams through
  `DsdRawSource` for native passthrough, which is skipped for CUE spans), `.wv` →
  `decode/wavpack.rs` (`oxideav-wavpack` block layer: block headers scanned once at
  open into a sample-accurate index, then per-block decode), `.ape` →
  `decode/ape.rs` (`oxideav-ape` whole-file decode over a `mmap`, frame-at-a-time,
  seek via frame boundary + skip), `.m4a` → `decode/aac.rs`.
  `decode/mmap.rs` is the `MappedFile` guard used by the two whole-file readers.
  Both new readers return interleaved f32 at the file's native rate and are converted
  by the shared `resample_decoded` / `to_stereo` path, so >2 channels keep only FL/FR
  as before. `.wvc` correction files are ignored and DSD-in-WavPack is rejected.
  The layer is a leaf: it imports only the format readers, `resample` and `error`,
  never `player`. Loudness measurement lives in `analysis.rs`, so `analysis` and
  `player` are siblings that both depend downward on `decode` instead of `analysis`
  reaching through the `player` facade. A packet-level `UnexpectedEof` counts as
  end-of-stream: some FLAC STREAMINFO lengths overstate the frame count, and the
  audio that is present is complete.
- **CUE virtual tracks**: `cue.rs` parses a sheet; the scanner only expands a single
  `FILE` sheet with ≥2 tracks (multi-`FILE` "tracks+.cue" rips stay individual files).
  Each span is a `tracks` row with `path = "<media>#cueN"` (the unique identity used by
  playlists and the UI), plus `media_path` (the real file), `cue_start_ms`/`cue_end_ms`.
  Use `Track::media()` whenever you need the filesystem path and `Track::cue_span()`
  for the window; the covered whole-file row is not indexed, and `remove_missing`
  retires spans when the sheet goes away. Playback wraps the reader in `Reader::Span`,
  which seeks to the start, truncates the block that crosses the end and reports
  positions relative to the span. Loudness is measured once per media, and LRC/embedded
  lyrics are looked up on the media path.
- **Sample rate / bit-perfect**: `Config.audio_mode` is `fixed48` (default, 48 kHz
  pipeline), `follow` (decode and stream at the track rate) or `bitperfect` (`follow`
  with software volume, EQ, loudness compensation, crossfeed, ReplayGain and crossfade
  bypassed; volume goes to the DAC mixer). `Reader::rate()`/`set_target_rate()` make
  the pipeline resample
  only when source and target differ. `Shared::sync_output_rate` forces
  `clock.force-rate` through `pw-metadata`, reconnects the stream at the new rate, then
  verifies against the sink with `pactl` (`wait_for_sink_rate`) because this PipeWire
  version does not refresh `clock.rate`; on mismatch the stream falls back to the
  sink's rate. A rate change flushes the ring, so it is not gapless. Stop/finish clears
  the forced rate. `ctl quality [fixed48|follow|bitperfect]` and the settings page's
  「输出质量」row drive it.
- **Output routing**: `core/src/sink.rs` enumerates PipeWire sinks via `pw-dump` and
  switches the system default via `pactl set-default-sink`. Selecting a sink also
  stores `Config.output_preferred` (`node_name`, `card_name`, `description`); matching
  falls back from node name to ALSA card name to description so a re-plugged USB DAC
  is recognised. `player/hotplug.rs` owns the claim policy (`claim_step`): claim on
  startup, on appearance, and when the default is missing/virtual; a working default
  chosen elsewhere is respected. A claim is confirmed on the next tick — if something
  else kept the default (Sunshine's virtual sink does this after every
  `set-default-sink`), the monitor records what holds it and stops claiming until that
  default changes, so two policies cannot switch it once per second. The metadata
  listener only accepts `subject == 0` events; client-scoped metadata clears
  (`key = None`) are not the default. Loss of the sink carrying audio pauses with
  `PlayerState.output_notice`, and recovery rewrites it to a "press play" hint without
  auto-resuming. This is system-wide routing, not per-app pinning yet.
- **Gapless/crossfade**: the ring is not flushed between tracks; crossfade holds the
  outgoing tail and mixes it with the incoming head.
- **Lyrics stage**: `View::Stage` draws the scene named by `ui.json.stage_scene`
  (relative to the data dir). The schema is `stage/scene.rs`; field defaults, ranges and UI
  coverage live in `docs/scene-fields.md`, and design/history in `docs/lyrics-stage.md`.
  Key constraints: layers are bottom-to-top and the backdrop is separate
  (`background_parallax`; an old file without it falls back to `layers[0].parallax`);
  `text`/`tokens` use `TextBind`/`TokensBind`, so an illegal binding fails at load; `exit`
  is accepted but not drawn and the scene check warns; `version` rejects newer schemas.
  `stage/shader.rs` converts Shadertoy GLSL to WGSL with the `glsl_fix` AST pass and a naga
  compat prelude, supports iChannel0–3 (a channel with `depth` is a volume: the header declares
  `texture3D` and the bind group layout is built per pass from the channel dimensions; a buffer
  with `depth` is a 3D target rendered once per slice with `iSlice`, and the uniform buffer is
  indexed by dynamic offset) and four feedback-capable buffers, and renders
  offscreen passes at `shader_scale` / `image_scale` with optional auto DRS. The scene panel
  opens as a centred modal (scene list in a left column, the open scene's settings in one
  scrolling column on the right, dimmed stage behind) and edits through typed `scene_edit`
  (load, change, sanitize, validate, rewrite), keeps a
  32-step undo/redo (panel and workbench file edits), refuses edits/undo/redo when a file
  changed underneath, and checks missing images, `exit` and shaders. The workbench
  (`app/shader_edit.rs`, `app/view/shader_edit.rs`) opens the same kind of centred modal,
  lists the passes in a left column and edits one GLSL file per pass, compiles before
  writing and reloads the scene; the editor is colourised by a local GLSL lexer
  (`app/glsl_highlight.rs`, `text_editor`'s `highlight_with`) so no syntax-highlighting
  dependency was added. `stage` is a leaf below `App`, shared with the
  `lyrics` process; `ui.json.last_cover` backs a `cover` channel with no track.
- **UI — spatial page**: `View::Eq` has an in-page secondary nav
  (`EqSection { Equalizer, Spatial }`, `Message::OpenEqSection`, persisted as
  `ui.json.eq_section`, default `eq`). `app/spatial.rs::SpatialEditor` mirrors
  `EqEditor`: draft/config/status, 60 ms preview (`persist=false`), release/leave
  commit, 32-step undo/redo, session-only simple/advanced flag and A/B snapshots
  (`slot_a`/`slot_b`/`on_b`, copy-to-B and preview-only swap), cached
  `saved_names`, `preset_name`/`preset_busy`, IR path input and async
  `player.spatial.ir.load` with `ir_loading`/error state, plus `hrtf_path_input`/
  `hrtf_loading`/`hrtf_error` and async `player.spatial.hrtf.load`. The simple view
  shows a spatial preset card (saved picker, name field, async save/rename/delete,
  A/B snapshot controls; IR path and HRTF config travel with the preset;
  `saved_modified` points at Save), then the 空间增强, HRTF 双耳 and 房间校正 cards
  (module switches; HRTF profile chips KEMAR Normal/Large/Meta SS2 A/B/custom SOFA,
  path import,
  metadata/citation, source label and a small cached normalized four-path HRTF
  frequency-response preview, mix/preamp; width/balance, bass mono, crossfeed
  presets, IR path + import, status metadata, mix/preamp and a small cached
  normalized IR frequency-response preview); advanced adds channel mode and
  matrix presets (直通/交换/单声道/自定义, plus a four-slider 2x2 numeric panel
  when matrix mode is selected), dual L/R or M/S curve
  (`view/spatial/curve.rs`, primary accent solid / secondary blue dashed, static
  band editing up to 16 per channel), custom crossfeed sliders, and IR channel
  mode/pre-delay/normalize/reload/clear, and HRTF virtual-speaker angle/elevation
  sliders with a crossfeed-bypass note. Keyboard/pointer events and the preview
  tick arrive through the existing EQ listener and are forwarded to the spatial
  editor while its section is active; `SPATIAL_PRESET_NAME_INPUT`,
  `SPATIAL_IR_PATH_INPUT` and `SPATIAL_HRTF_PATH_INPUT` gate arrow nudges. The equalizer section's preset area
  has a spatial-binding picker (无绑定 / saved names / missing marker); choosing a
  binding edits the EQ draft and active config, while writing it into a named EQ
  preset still takes the explicit Save/Rename button. Loading an EQ preset with a
  binding loads the spatial preset asynchronously via `player.spatial.preset.load`
  and applies the returned `SpatialState`; a missing target keeps the current
  spatial config and shows a warning. Renaming/deleting a spatial preset never
  rewrites EQ bindings; missing bindings are flagged in the equalizer page.
  Opening the equalizer section fetches `player.spatial.get` once for the binding
  candidates, and EQ Refresh reloads both lists. Settings → 音质 has 空间处理 on/off
  and 打开空间编辑. The bottom toolbar CF button remains mapped to
  `spatial.crossfeed`.
- **UI**: `App::update(Message)` and the `Message`/`StageMessage` enums are public so
  `tests/stage_app_flow.rs` can drive the real panel actions in an isolated data directory;
  everything else in the window stays crate-private. The main window is transparent and
  tinted from the current cover, or from the selected `ui_theme` when it owns the
  palette. The cover
  wall uses weighted recursive bisection (`wall.rs`); frosted backdrop, palette, glass
  button styles and the absolute-position canvas are separate modules. Its 分组 button
  (wall only) cycles `ui.json.wall_facet` between album and artist. Tiles stay one per
  album in both modes, so `wall_album`, thumbnails and the drill-down keep their keys;
  the facet only swaps `AlbumGroup::title`/`subtitle` (album vs artist) and the order —
  artist mode keeps one artist's albums adjacent, ordered by that artist's total track
  count (`library::wall_groups`). Both phases of @docs/wall-effects.md are live: the tile
  under the pointer stays lit and the rest get a flat 0.36 black scrim (no blur), found
  through `wall_hover`/`wall_tile_at`; the wall is dimmed by default, and the tile under
  the pointer is the only one exempt. With no focus (a floating bar, the search panel,
  dragging, outside the wall) `focus` is `None` and every tile dims, so leaving the wall
  does not flash back to full brightness. `WallLeave` clears the stale hover.
  `ui.json.wall_effect`
  (`off`/`tint`/`duotone`, settings page) adds a 0.18 accent wash or swaps the tile for a
  `<stem>-tone.jpg` duotone ramp. `WallArt` (thumb, optional tone, accent) is built by the
  thumbnail worker, which also runs `palette::from_image`; entering duotone drops the
  wall-art cache and rebuilds it with tones, the other modes reuse the handles.
  `library::prewarm_wall_textures` keeps `iced_runtime::image::Allocation` pins for
  the visible wall plus a 360 px margin (capped at 32 albums, both thumb and tone in
  duotone mode) so sliding into view or switching from tone to thumb draws immediately
  and iced's image cache cannot trim those textures; leaving the warm window releases
  the pins. The player page similarly pins the current track's `now_art`, `frost` and
  `bar_frost` after `ArtReady` (three fixed allocations), and
  `prewarm_album_cover` pins the open album detail cover; changing the track/album or
  closing the page releases the old pins. The header's
  搜索 button toggles a mini-search overlay that `app/view/shell.rs` stacks on *every*
  page, including the album detail page (otherwise a plain column): it is a layer, not
  part of the page, and leaving it out flips `search_open` while nothing is drawn.
  `Message::Search` closes the album and returns to the filtered wall. Opening an album
  keeps the query: `view::album` highlights rows whose title/artist/file name matches
  (`track_matches_query`), and `OpenAlbum` remembers the first one so the page scrolls to
  it. That scroll waits one 30 ms one-shot subscription (`Message::AlbumScroll`), because
  an iced widget operation runs against the tree the *previous* view built. The floating
  top bar is a wordmark plus text tabs; the current page is marked by accent text and a
  2px underline inside the tab, not a glass chip, and the wordmark and the `曲库` tab both
  clear an open album. `分组`/`刷新曲库`/`搜索` sit in a right-aligned action cluster, and the
  tail holds the track/album counts unless `App::status_level` is `Warn`/`Error` or
  `PlayerState.output_notice` exists; `App::set_status` records routine confirmations,
  which the bar deliberately does not repeat. Every floating page builds the bar through
  `top_bar`, so the wordmark and the counts keep the same inset when the page changes;
  the album detail page is the exception, because it keeps the header in flow as ordinary
  content. Pages live in
  `app/view/*` with actions in `app/services/*`; `View` covers player/library/stage/eq/device/
  settings/about and the settings page (cold-start page `ui.json.default_view`, wheel gesture
  `ui.json.natural_scroll`, font `ui.json.font_family`, text scale
  `ui.json.text_scale`, main-window mode `ui.json.window_mode`, top-bar blur
  `ui.json.bar_blur`) is a form page like the
  device page. The settings, device and about pages are wrapped in
  `iced::widget::lazy` (the `lazy` feature) and cache their owned widget tree
  behind `App::form_revision`; `view/form_cache.rs` fingerprints each page's
  rendered fields after every update and bumps the revision only when one
  changed. Their 音质 section owns 输出质量 (`AudioMode`) and DSD 输出 (`DsdMode`):
  Windows shows 自动/DoP/PCM, Linux shows 自动/原生/PCM, and the player toolbar's
  DSD button cycles the same `player.dsd` state.
  `View::About` is its own tab and page rather than a settings section, because it is
  where a user goes to answer "what am I running": `view/about.rs` prints the embedded
  128 px icon, the workspace version, the commit, the build moment, the MIT text in
  full, and the third-party crate table. `crates/v1vid-ui/build.rs` stamps
  `V1VID_BUILD_EPOCH`/`V1VID_GIT_COMMIT` and reruns on every build (it watches a path
  that never exists), so the value is when *this* binary was made; that costs a ~3 s
  `v1vid-ui` recompile per `cargo build`, which is why the stamp sits in the UI crate
  instead of `v1vid-core`, where a rerun would rebuild everything. The moment is
  formatted in UTC by a table-less `civil_from_days` (no date dependency), honours
  `SOURCE_DATE_EPOCH` for reproducible package builds, and the commit reads `unknown`
  when there is no `.git`, as in a release tarball.
  The table is `src/dependencies.rs`, generated by `scripts/third-party.py` from
  `cargo tree --edges normal,build` joined with `cargo metadata`'s license fields; the
  `lint` job runs it with `--check` so a dependency change cannot leave the page
  describing the old graph. It is grouped by SPDX declaration and filtered by
  name/version/license (the same shape as the font list). Each group heading carries a
  「原文」 toggle that expands that declaration's verbatim text: the same script lifts
  the fenced blocks out of `THIRD_PARTY_NOTICES.md` into `src/license_texts.rs`, so the
  legal artifact stays the only copy that is edited and the page holds its bytes. A
  section of the notices with text but no entry in the script's `SECTION_IDS` /
  `ATTRIBUTIONS` tables fails generation instead of quietly missing from the page, and
  a notice the table never declares fails the unit tests. Everything starts collapsed
  (MPL-2.0 alone is 373 lines), and the notices file itself is the last collapsible,
  which is where the attributions that are not a license grant stay reachable (the DST
  port, Opus, the CA data agreement). The nine `fdk-aac-rs` crates declare no SPDX
  license, so the script pins them to `LicenseRef-FDK-AAC`, the string `deny.toml`
  already uses.
  The 「均衡」 tab (`View::Eq`, hidden below 980 px; the settings page keeps
  entries for both sections) hosts the parameter-EQ and spatial sections; the
  equalizer section is a form page with a cached canvas response curve: total static response, a
  dashed ISO 226 60-vs-80 phon reference and the live loudness-compensation line. The
  wheel zooms the frequency axis around the cursor. A left press on empty plot creates a
  band at the pointer and drags it; a press on a dot selects and drags it (strict pointer
  mapping). `curve_press` and `gesture` let Esc restore the pre-press draft. Wheel over a
  dot scales Q, Shift+wheel gain, and arrow keys nudge the selected band; a held key is one
  `gesture` committed on release. `text_focused` (from `is_focused` on the name/import
  inputs) keeps arrows out of text fields. Middle-button drag pans. The pointer readout is
  drawn in the uncached live frame. Bands settle by neighbour crossing (`settle_selected`),
  so unsorted presets keep their order. `EqResponse` designs each band once per redraw
  instead of once per sample.
  `window_mode = wallpaper` runs the same `App`/`update`/`view` through
  `iced_exwlshell::layershell::application` on `Layer::Bottom` with
  `exclusive_zone = -1` (full-bleed under panels, like bevy_live_wallpaper) and a
  top inset via `App::safe_top_inset()` (`ui.json.safe_inset`, default 48px) on
  every top-touching surface. On Windows the same mode creates a hidden
  borderless window and `ui/src/wallpaper.rs` re-parents it behind the desktop
  icons: `0x052C` to Progman, then the classic `WorkerW` host or the 24H2 child
  `WorkerW` (Progman + `WS_EX_LAYERED` only as a fallback, because layered
  windows cannot use a flip-model DXGI swapchain). A `WH_MOUSE_LL` thread
  forwards hover and top-strip clicks; see @docs/windows-wallpaper.md. Windows
  transparency uses `vendor/iced_wgpu`, an MIT iced_wgpu 0.14.0 copy patched to
  read `wgpu::BackendOptions::from_env_or_default()`; `run_ui` enumerates the
  DX12 adapters and sets `WGPU_DX12_PRESENTATION_SYSTEM=Visual` on a hardware
  adapter (DirectComposition instead of the opaque HWND swapchain). A
  software-only adapter (Basic Render Driver under VirtIO/RDP) cannot create a
  composition swap chain, so it uses `Hwnd` and `App::wallpaper_layer` paints
  the shell's `wallpaper.bmp` (or `TranscodedWallpaper` / `SPI_GETDESKWALLPAPER`)
  behind the UI instead.
  `Message::ShellAction` is the only variant that converts to `ExWlShellCustomActionWithId`
  (the wallpaper input region). `View::Wallpaper` (tab 「壁纸」, wallpaper mode only) hides
  everything but the toolbar and makes the window transparent (`App::wallpaper_disguised()`).
  All text sizes live in
  `crates/v1vid-ui/src/typography.rs` and scale through `App::px()`; the font family is
  applied with iced's `default_font` when the window is created, so the settings page
  restarts the UI through `ui_generation` (mirrors `lyrics_generation`). The last active
  view is stored in `ui.json` as `view`; custom wheel handlers read `App::scroll_sign()`.
  `ui_theme.rs` reads `<data>/themes/<name>.json` selected by `ui.json.ui_theme`: a
  `palette.source` of `theme`/`cover`/`desktop` decides who owns the colours, and
  `material` tunes panel/frost/wall alphas. Unknown keys and a newer `version` are
  refused, leaving the previous theme active; `apply_art` still updates the cover cache
  but `App::palette()` prefers the theme, which is what keeps a new track from
  re-tinting a themed window. `assets/themes/midnight.json` is the complete
  example (every field) and a unit test parses it, so it cannot drift from the
  schema. `watermark.rs` is a cached `canvas` layer (text or image,
  tiled and rotated around the window centre) inserted after the frost on `播放` and the
  form pages and as the bottom layer of the album detail page, in window and wallpaper
  mode alike; the wall and the stage keep their own backgrounds, the `壁纸` tab keeps its
  clear desktop surface, and the wallpaper input region is never involved. Frames are
  painted with `canvas::Image`/`fill_text`, so the watermark text is vectorised (no new
  dependency);
  sliders edit a draft and commit on release, and `watermark_cache.clear()` rebuilds the
  geometry. `group` is opt-in: off keeps the value literal, on splits text or image
  alternatives on ASCII `;` (quotes keep a semicolon, full-width `；` and Windows
  backslashes stay literal), and tiles pick `(row*7+col*11)%n` so the same grid always
  shows the same alternation. See @docs/ui-theme.md.
- **Covers**: `config.json.strict_covers` (default true) keeps a track with no
  embedded picture at `cover_path = None` instead of borrowing
  `cover`/`folder`/`front`/`album`/`artwork` from its directory. The policy is read
  when a row is indexed, not when it is drawn, so the settings-page toggle
  (`library.covers`) rescans; the ad-hoc `player.play` path also reads it.
  `scan::ScanOptions` carries the flag through `scan_roots`/`read_track`.
  Embedded art is not only lofty's `Tag::pictures()`: WavPack, Monkey's Audio and
  some MP3s store it as an APEv2 binary item, which lofty deliberately leaves in the
  source tag, so `scan/cover.rs::ape_cover` walks the APEv2 footer/items itself and
  converts the best `Cover Art (...)` value with `Picture::from_ape_bytes`. Without
  that, a `.wv`/`.ape` album has a real embedded cover that never reaches
  `cover_path`, and the relaxed policy would replace it with a directory guess.
- **Quality variants**: `core/src/variant.rs` defines the logical song key
  (normalized title/artist/album) and quality ranking (DSD > lossless > lossy,
  then bitrate/sample rate/channels/size). Different files of the same song stay
  separate `tracks` rows; `player.play_queue` collapses variants (keeping first
  position, best rank) and `playlist_items` reading/appending/saving collapses
  them too: adding another variant replaces the stored path in place, and a
  reopen cleans legacy duplicates while keeping the best file. The album page
  shows one row per logical song with quality chips for every variant; the UI
  keeps a session-local manual choice per song (`App::variant_choices`), while
  `ui.json.quality_preference` (`lossless`/`bitrate`, default `lossless`) picks
  the fallback default from both the settings page and the bottom toolbar's
  `音质: 无损/码率` cycle button. Queue/playlist rows show the quality label.
- **Data**: `~/.local/share/v1vid/{library.db,config.json,state.json,ui.json}`, plus
  `themes/` (UI theme JSON), `scenes/` (stage scene JSON) and `shaders/` (GLSL
  backgrounds); on Windows the same files live under `%APPDATA%\v1vid` and caches
  under `%LOCALAPPDATA%\v1vid`.
  `config.json.music_roots` defaults to `dirs::audio_dir()` (XDG music dir on Linux,
  `%USERPROFILE%\Music` on Windows) and is edited through `library.roots.add/remove`
  (settings page or `ctl roots add|remove`), which saves config and starts a scan;
  removing a root stops future scans but keeps indexed rows. `ui.json` holds
  `view`, `eq_section` (`eq`/`spatial`, default `eq`), `ui_theme`, `watermark`,
  `stage_scene`, `shader_scale` (offscreen pass
  scale, default 0.5), `image_scale`
  (image pass ratio, default 1.0; below it the pass renders offscreen and a linear
  premultiplied blit upscales it), `auto_scale` (auto DRS, default off; lowers
  `shader_scale` on long frames, never above it), `bar_blur` (the top bar's own
  frost radius, 0 = off; the window keeps `frost::WINDOW_BLUR`) and `last_cover`
  (artwork fallback).
  Caches under `~/.cache/v1vid/{covers,lyrics,thumbs,frost}`.
- **Playlists** are SQLite tables (`playlists`, `playlist_items`); a song appears at most
  once per playlist, missing files keep their stored path, and `我的喜欢` is seeded once.

## Code Style Guidelines
- Use descriptive variable names.
- Follow existing patterns in the codebase.
- Extract complex conditions into meaningful boolean variables.
- Keep comments about *why* a choice was made; the UI modules document layout
  constraints (compositor behavior, iced widget quirks) inline.

## Common Workflows

```bash
cargo build                      # debug
cargo build --release            # nightly: profile.release uses panic-immediate-abort
                                 # stable: CARGO_PROFILE_RELEASE_PANIC=abort (or edit the manifest)
cargo test -p v1vid-core
cargo test -p v1vid-ui
cargo fmt --all --check
cargo clippy --workspace --all-targets
cargo deny check                 # advisories, licences, yanked/duplicate bans (deny.toml)
cargo machete --skip vendor      # unused dependencies
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p v1vid-core -p v1vid-ui

./target/debug/v1vid daemon      # engine + tray + supervisor
./target/debug/v1vid ctl status
./target/debug/v1vid ctl version   # the running daemon's build
./target/debug/v1vid ctl output
./target/debug/v1vid ctl output set <sink>
./target/debug/v1vid ctl output preferred [off]
./target/debug/v1vid ctl play /path/to/song.flac
./target/debug/v1vid ctl quit
```

State and cache paths are listed in README.md. When changing the DB schema, add the
migration to `Db::migrate` and a regression test in `db.rs`.

## Robustness testing

Every container/serializer parser has a libFuzzer target in `fuzz/` (see
`fuzz/README.md`), including `spatial_hrtf` for SOFA/HDF5, and so
does the scene JSON (`scene`: parse, sanitize, validate, write back, parse again). That
target is the only one linking `v1vid-ui`.
Run them with `./scripts/fuzz.sh [seconds]`; it needs nightly and
`cargo install cargo-fuzz`. A crash, hang or OOM fails the run and leaves the
input in `fuzz/artifacts/<target>/`.

Coverage and mutation testing are todo generators, not gates: `./scripts/coverage.sh`
prints the files with the most uncovered lines, `./scripts/crap.sh` turns the same
llvm-cov run into a complexity × coverage ranking (CRAP), which is the number the
file-size table in `docs/code-audit-2026-12.md` was standing in for, and
`cargo mutants -f <file>`
finds assertions that do not bite. `docs/testing.md` records the current
baselines and what each test layer can catch.

Seeds live in `fuzz/corpus/` and are tracked. When fuzzing turns up a bug, fix
it *and* add a deterministic `#[test]` for that input, so plain `cargo test`
keeps covering it without a nightly toolchain. The existing regression tests in
`decode/dsd.rs`, `lyrics.rs` and `cue.rs` came from this loop.

The shader sources have their own layer: `crates/v1vid-ui/tests/shaders/` is
a compile corpus (each result is also re-validated as WGSL),
`tests/stage_headless.rs` renders a few of them on wgpu and asserts pixels,
and `tests/shadertoy_oracle.rs` (ignored by default) compares the corpus
with `glslangValidator` to separate naga gaps from shaders that are wrong.
`examples/shadertoy_scan.rs` runs the same comparison over any directory of real
Shadertoy exports (`--summary`, `--oracle`); the files are discovery input and
stay out of the tree, each distinct failure becomes a minimal corpus case.

Two rules learned the hard way:

* Parsers must treat every length/count field in the file as hostile. Use
  `checked_add`/`saturating_add` on offsets (`decode/dsd.rs::checked_end`) and bound
  allocation sizes (`MAX_DSF_BLOCK_SIZE`) before `vec![0u8; n]`.
* `cargo metadata` reports optional dependencies that the build never enables.
  `cargo tree` is the authoritative list — for the fuzz corpus, the notices and
  anything else that counts packages.

## Packaging

`scripts/package.sh <binary> [tarball]` builds the install tree (binary, desktop
file, hicolor icon, AppStream metainfo, LETECIEL udev rule) that `release.yml`
publishes as `v1vid-<target>.tar.gz` and that `packaging/aur/v1vid-bin` copies
from; `packaging/aur/v1vid` builds the same tree from source with the
distribution's stable rust. `release.yml` now uses stable and lists the payload
after building, so a missing icon fails the release instead of the user's
launcher.

`assets/icon/v1vid.svg` is the only icon source — original geometry (accent
taken from `palette.rs`), no third-party artwork — and `scripts/icons.sh`
rasterises the committed 16–512 px hicolor set, so packagers need no
`rsvg-convert`. The Linux tray reuses the 16/24/32/48 px versions as ARGB32
pixmaps (`tray/icons.rs`), so it shows the same artwork even when the icon
theme has no `v1vid` entry, which is the normal state under `cargo run`. The
toplevel window gets it too (`ui/src/window_icon.rs` → `window::Settings.icon`):
winit only writes X11 `_NET_WM_ICON` and the Win32 icon class from that field,
while Wayland ignores it and uses the app id. On Windows the executables also
carry `assets/icon/v1vid.ico` as an `ICON` resource (`crates/v1vid/build.rs`,
`winresource`, id 1) for Explorer and shortcuts; the tray loads that id and
falls back to `IDI_APPLICATION` for a Linux-hosted cross build.

Packages stay baseline x86-64: the hot kernels pick AVX2/FMA at runtime
(`simd.rs`), so `-C target-cpu=native` buys almost nothing and would make a
published binary `SIGILL` elsewhere. Never gate a package on the build CPU; a
tuned local build is an explicit `RUSTFLAGS` override.

## Licensing

The project is MIT (`LICENSE`), but not every dependency is. `fdk-aac-rs` (AAC
decoding) is the Fraunhofer FDK AAC license: it grants no patent rights and puts
extra obligations on binary distribution. `symphonia` is MPL-2.0 (file-level
copyleft: do not patch its files into this tree unless you are ready to publish
them under MPL-2.0). `decode/dst.rs` is a MIT port of `orpheic-decoders` and keeps that
attribution in its module docs; MIT covers copyright only, so the code carries no DST
patent licence either way. Every third-party notice lives in
`THIRD_PARTY_NOTICES.md`; regenerate it from `cargo tree` (not `cargo metadata`,
which lists unenabled optional dependencies) when the dependency set changes.
`deny.toml` is the executable form of those rules and the CI `audit` job runs
`cargo deny check`: the allow list covers the permissive set plus MPL-2.0 for
symphonia, and the nine `fdk-aac-rs` crates are pinned to their `LICENSE.txt`
through a `LicenseRef-FDK-AAC` clarification, so a version bump that changes
that file fails the check instead of silently widening the policy.
`biquad` (MIT OR Apache-2.0) supplies the static EQ coefficients; the dynamic
SVF, soft-knee and envelope code in `eq.rs` is original and adds no dependency.
`vendor/iced_wgpu` is an MIT copy of `iced_wgpu` 0.14.0 with the documented
DirectComposition patch (`vendor/iced_wgpu/PATCH.md`); remove it when upstream
exposes the wgpu backend options. `vendor/iced_exwlshell` is an MIT copy of
`iced_exwlshell` 0.21.4 patched to handle `RedrawAll`/`RelayoutAll`
(`vendor/iced_exwlshell/PATCH.md`), so asynchronous image uploads request a
refresh in layer-shell/wallpaper mode; remove it when upstream handles those
window actions.

`assets/hrtf/mit_kemar_normal_pinna.sofa` and `mit_kemar_large_pinna.sofa` are
MIT KEMAR HRTF measurements bundled under their no-restrictions license with the
requested citation of Gardner & Martin (1995), JASA 97, 3907-3908, DOI
10.1121/1.412407. `assets/hrtf/meta_ss2_a_mqj641.sofa` and
`meta_ss2_b_ssq718.sofa` are unmodified Meta Sound Sphere 2 individual HRTFs
(Warnecke et al. 2024, AES AVAR) whose embedded SOFA License is `CC-BY-4.0`;
the two subjects have no public ethnicity label and were chosen as a
median-age male/female pair, not as an ethnicity claim. Quotes, citations and
the CC BY 4.0 link are in `THIRD_PARTY_NOTICES.md` (the About page's full
notices view shows them). SADIE II SOFA files are not bundled: their embedded
License attribute is a University of York non-commercial licence that differs
from the SONICOM metadata summary, so only user-supplied custom SOFA paths are
read at runtime.
`sofar` 0.4.1 (MIT OR Apache-2.0) supplies SOFA/HDF5 parsing without its default
`dsp`/`resample` features.
