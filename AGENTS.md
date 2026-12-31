# Memory

## Project Overview

`v1vid` is a local, lyrics-first music player for Wayland (target compositor:
niri), written in Rust. See @README.md for the feature overview, @Cargo.toml
for the workspace and profiles, and @docs/PROGRESS.md for detailed design
history.

The workspace has five crates:

- `crates/v1vid-core` — engine: config, SQLite library/playlists, scanner/tags/covers,
  LRC, decoding, DSP, PipeWire output, IPC, supervisor.
- `crates/v1vid-ui` — iced 0.14 main window (cover wall, queue drawer, device page,
  palette/frost/glass widgets) and the `iced_exwlshell` lyrics overlay.
- `crates/v1vid-lite` — prototypical CPU-only, main-window-first companion binary
  (`v1vid-lite`) on `taut` 1.0 for old machines; no stage renderer, wallpaper layer or
  lyrics overlay. See @docs/lite-ui.md.
- `crates/v1vid-tool` — pure-Rust leaf library (no binary, no `v1vid-core` dependency)
  for user-initiated logic tools; currently the MusicNN vocal/instrumental classifier
  with an embedded 3.1 MB weight. See @docs/vocal-classification-plan.md.
- `crates/v1vid` — one binary with `daemon` / `ui` / `lyrics` / `ctl` roles.

### Where the details live

- Architecture references (keep these in step with the code):
  - @docs/process-model.md — daemon/supervisor/tray/state rules.
  - @docs/ipc-architecture.md — wire framing, rkyv formats, caching, deltas,
    transports and UI background queues.
  - @docs/engine-architecture.md — audio path, native DSD, spatial, EQ, loudness,
    decode/CUE, sample rate/output routing, covers, quality variants, data, playlists.
  - @docs/ui-architecture.md — iced UI, wallpaper, themes, watermark, stage editor,
    spatial page, about/licenses page.
  - @docs/lite-ui.md — taut lite binary details.
- Design/history and focused references:
  - @docs/ipc-slimming.md, @docs/rkyv-ipc-plan.md, @docs/library-sync-plan.md,
    @docs/rkyv-buffer-fuzz-ui-plan.md
  - @docs/lyrics-stage.md, @docs/scene-fields.md, @docs/shader-support.md
  - @docs/wasapi.md, @docs/cross-platform.md, @docs/windows-wallpaper.md,
    @docs/windows-tray.md, @docs/ui-theme.md
  - @docs/wall-effects.md, @docs/refactor-plan.md,
    @docs/testing.md, @docs/code-audit-2026-12.md,
    @docs/code-quality-audit-2026-12-26.md, @docs/headless-capture.md,
    @docs/vocal-classification-plan.md, @docs/metadata-completion-plan.md,
    @docs/local-lyrics-fixup-plan.md,
    @docs/metadata-completion-impl-plan.md, @docs/library-slimming-plan.md,
    @docs/library-slim-album-references-plan.md,
    @docs/library-slim-album-references-impl-plan.md, @docs/organize-path-audit-2026-12.md,
    @docs/audio-test-plan.md, @docs/audio-test-risks-and-tests.md,
    @docs/audio-test-prototype-plan.md, @docs/audio-test-prototype-results.md,
    @docs/lossless-format-plan.md,
    @docs/technical-debt.md
- Licensing: @THIRD_PARTY_NOTICES.md, @deny.toml.

## Architecture Notes

Read the linked reference before changing an area; the bullets below are the
must-follow rules and pointers.

- **Process model**: the daemon owns the engine, tray and supervisor (children
  from `state.json`); UI/lyrics are separate IPC clients. Only one daemon may run
  (Unix socket check; Windows named-pipe mutex) because `ipc::serve` unlinks the
  socket. `v1vid open` asks a running daemon for the window or starts one;
  `state.json` carries `ui`, `lyrics`, generations, `ui_request`, `ui_surface`
  and `ui_mode`; a request surface is passed as `V1VID_SURFACE`. On Windows the
  supervisor prefers `v1vid-ui.exe` (console-less). Tray main-window logic uses
  `ui_surface`/request rather than the desired `ui` latch. Details:
  @docs/process-model.md, @docs/windows-tray.md.
- **IPC**: newline-delimited JSON (plus optional length-prefixed rkyv frames with
  `V1RK` magic and schema ids 1–4) over the Unix socket or Windows named pipe.
  `MAX_MESSAGE` is 16 MiB; over-cap frames are `Error::MessageTooLarge`, not
  "daemon offline". Typed handlers return `Reply::typed(...)` and clients decode
  with borrowed `RawValue`; `library.snapshot`/`player.queue`/`playlist.get`
  support rkyv with legacy JSON fallback. Bump the rkyv schema version when a
  layout changes; use `Db::library_revision` caches and `LibrarySync` deltas via
  `since_revision`; UI/lite keep `Arc<LibrarySnapshot>`/`Arc<PlaylistSnapshot>`.
  Route methods through `Engine::dispatch` (`frontend.set` lives in `daemon.rs`);
  update `crates/v1vid/src/ctl/` when CLI-reachable. Off-thread periodic reads use
  `background::task`; interactive writes use the serialized `app/ipc_queue.rs`
  queues (control/EQ/Spatial), never `api::*` on the UI thread. Details:
  @docs/ipc-architecture.md.
- **Audio path**: decoder thread → `rtrb` f32 ring → PipeWire/WASAPI callback →
  `output/process.rs` (EQ → spatial → loudness → volume → soft_limit). Native
  DSD is a card-wide exclusive path with a restore journal
  (`native-dsd-restore.json`), gated by `Config.dsd_max`; it reads from a
  producer thread and uses a CIC + polyphase decimator (or opt-in
  `decode/dsd_convert.rs`, form `converted`). `PlayerState.native_dsd` means
  actually streaming; `native_active` is the handshake. Details:
  @docs/engine-architecture.md.
- **Windows audio**: pure WASAPI negotiation in `platform/format.rs`; shared,
  exclusive, bit-perfect and DoP backends; endpoint volume opened per call;
  hotplug/policy/output-epoch recovery. `test-windows` is a portability/link gate,
  not a hardware-runtime gate. See @docs/wasapi.md and @docs/cross-platform.md.
- **Spatial**: `core/src/spatial/` holds model/validation and the realtime chain;
  disabled spatial is bit-exact, bit-perfect/DoP/native DSD bypass it. Presets
  bind to EQ presets; FIR/HRTF loading runs on a worker and installs preallocated
  runtime state; HRTF takes precedence over crossfeed and adds 256 frames latency.
  Details: @docs/engine-architecture.md and @docs/ui-architecture.md.
- **EQ / loudness**: static RBJ biquads plus dynamic TPT-SVF bands in
  `core/src/eq.rs`; live edits glide/retune without resetting state; presets in
  `config.json`. Volume-dependent ISO 226 shelves live in
  `core/src/equal_loudness.rs`; both bypass under bit-perfect/native DSD. Details:
  @docs/engine-architecture.md.
- **Decode / CUE / formats**: `decode/` is a leaf below `player` and `analysis`
  (DSF/DFF, WavPack/APEv2 covers, APE, TTA, SHN, M4A/AAC, Symphonia); `.wv`/`.ape`/`.tta`/`.shn`
  use `MappedFile`, with size-check on `bytes()` and inode-keyed WavPack cache.
  Positioned multichannel FLAC/ALAC/WAV (Symphonia `Channels::Positioned`), WavPack
  member sets (first-member `0x0D` Microsoft speaker mask mapped through
  `downmix.rs::channels_from_wave_mask`), RF64/BW64/Wave64 PCM/float WAVE
  (`decode/wave.rs`), and multichannel DSF/DSDIFF (DSF `channel type` or DSDIFF
  `CHNL` identifiers mapped to ordered speaker positions) are downmixed to stereo by
  speaker position (FL/FR pass, centre/rear at `1/sqrt(2)`, LFE dropped);
  `Channels::Discrete` >2, multichannel APE, DSDIFF layouts without a usable
  front-left/right pair or with duplicate/context-specific channel IDs, and
  WavPack/WAVE multichannel layouts without a usable exact speaker mask are rejected
  explicitly instead of truncating. DSF channel types 1–7 (up to 5.1, 6 channels) and
  DSDIFF CHNL 1–8 channels are validated; raw/native/DoP DSD passthrough remains
  mono/stereo only, so multichannel DSF/DFF plays through the PCM stereo-downmix path.
  CAF playback uses Symphonia's CAF demuxer; `.rf64`/`.bw64`/`.w64` and
  RF64/BW64/W64 magic route to `decode/wave.rs`. WavPack hybrid streams (`.wvc`
  correction is not read) are rejected explicitly instead of playing the lossy base
  stream. DSD-in-WavPack (`oxideav-wavpack` 0.0.7, MIT) supports DSD64–1024
  mono/stereo: playback feeds MSB-first 1-bit bytes through the shared DSD filter at
  176.4 kHz, and the raw native/DoP path emits MSB-first `DSD_U32_BE` groups (byte
  count per channel must be a multiple of 4); multichannel DSD WavPack downmixes to
  stereo by the first member's `0x0D` speaker mask and rejects missing/partial masks,
  while raw/native/DoP passthrough remains mono/stereo. Scanning probes `.wv` DSD for
  `codec="DSD"`, native bit rate, channels and
  duration, and `scan.rs::is_dsd` treats `.wv` DSD as DSD for CUE protection.
  CUE spans use `path = "<media>#cueN"` plus `media_path`/`cue_start_ms`/`cue_end_ms`
  and `Track::media()`/`cue_span()`. Details: @docs/engine-architecture.md.
- **Sample rate / output**: `Config.audio_mode` = `fixed48`/`follow`/`bitperfect`;
  `Shared::sync_output_rate` forces and verifies PipeWire rates; sink selection
  stores `output_preferred` and follows the claim policy; losing the active sink
  pauses with `output_notice`. Gapless ring is not flushed between tracks.
  `PlayerState.volume_control` is `software` / `hardware` / `unavailable`:
  bit-perfect/DoP/native bypass software gain, and Linux PCM hardware volume
  requires the selected PipeWire sink's `HW_VOLUME_CTRL` (native DSD uses the
  ALSA card mixer); unsupported outputs stay at unity with a disabled slider
  and never show or apply another device's saved level. Hardware levels persist
  per device in `Config.hardware_volumes`. `Player::state()` uses cached hardware
  volume and must not spawn `pactl`; explicit transitions refresh the cache.
  Details: @docs/engine-architecture.md.
- **UI**: `App::update` and `Message`/`StageMessage` are public for
  `tests/stage_app_flow.rs`; message routing lives in `app/update/`, services in
  `app/services/{library,stage,spatial}/`, and headless capture in `app/capture/`;
  keep new periodic reads off the UI thread and writes on `ipc_queue`. Form pages
  (settings/device/about) use `iced::widget::lazy` with
  `form_revision` fingerprints. Cover-wall texture pins (`prewarm_wall_textures`)
  and player/album art allocations are bounded and released when leaving the warm
  window. Wallpaper mode uses `iced_exwlshell` `Layer::Bottom`, `exclusive_zone =
  -1`, and the patched `vendor/iced_wgpu`/`vendor/iced_exwlshell`; see their
  `PATCH.md` files before touching them. Lyrics stage/scene editor constraints and
  spatial page behavior are in @docs/engine-architecture.md and
  @docs/ui-architecture.md; scene schema/shader references are @docs/scene-fields.md,
  @docs/lyrics-stage.md, @docs/shader-support.md, @docs/ui-theme.md,
  @docs/windows-wallpaper.md.
- **Lyrics / translations**: `LyricDoc`/`LyricLine` in `core/src/lyrics/` carries a primary `text` plus `translations: Vec<LyricTranslation>` (language + source), with the legacy single `translation` field kept for old caches/clients; `translation_text` is the display helper. Same-timestamp LRC rows group into one line (word-timed row wins, otherwise first row), language-tagged sidecars (`song.zh.lrc`/`song.en.lrc`/`song.ja.lrc`/`song.trans.lrc`, `.ttml` equivalents) merge into the base sidecar, and online `trans`/sidecar/embedded tracks align by order with a 500 ms timestamp tolerance so offsets and repeated chorus lines pair correctly. TTML/AMLL sidecars and embedded TTML are parsed (`core/src/lyrics/ttml.rs`): timed word spans, `x-translation` + `xml:lang`, separate translation paragraphs, ignoring `x-bg`/`x-roman`; `.ttml` is preferred over `.lrc`. Embedded lyrics (`lyrics/embedded.rs`) read multiple ID3v2 `USLT` frames by language/description (plus `Lyrics`/`UnsyncLyrics` Vorbis/MP4 items) and merge non-primary tracks as translations. UI/overlay/lite use `system_translation_preference()` (system locale first, then zh→en→ja→ko, skipping the primary language); the stage accepts the `translation` text bind. Online lookup tries vkeys first, then AMLL (`core/src/amll.rs`: Hub `/v1/lyrics/search` for match/platform IDs → raw `amll-dev/amll-ttml-db` `ncm-lyrics`/`qq-lyrics`/`am-lyrics`/`spotify-lyrics/{id}.ttml` → Hub `/v1/lyrics/get` fallback, parsed as TTML), then optional Meting. Details: `docs/lyrics-stage.md`, `docs/scene-fields.md`.
- **Lite binary**: `v1vid-lite` uses taut's CPU renderer (state/view/tab panels in
  `crates/v1vid-lite/src/app/`), one serialized IPC worker plus one cover worker,
  `taut::channel` wakeups, and 曲库/队列/歌单/歌词 tabs. On cold start with no daemon it clears supervised full-UI state in
  `state.json` and spawns the sibling `v1vid daemon` detached (or `V1VID_DAEMON`);
  it retries the library once the daemon answers. Details: @docs/lite-ui.md.
- **Audio-test / safe downsampling (P3/A1 prototype)**: `crates/v1vid-core/src/audio_test/`
  is a read-only logic prototype: strict native-rate/bit-depth FLAC (`symphonia` with
  16/24/32-bit integer samples, MD5/timestamp/frame checks, including an optional leading
  ID3v2 tag whose bounded synchsafe size is validated and skipped via an offset media
  source for decode/seek),
  strict ALAC (`alac.rs`: MP4/M4A probed with Symphonia's ISO/MP4 demuxer and decoded
  directly with the low-level ALAC decoder, never playback `decode::Reader`; 16/24-bit
  1–8 channels in the lossless sample-rate whitelist, magic-cookie/channel/frame/declared
  frame checks, contiguous timestamps and exact packet duration, integer samples
  shifted from left-aligned 32-bit; ALAC has no stream checksum and `SeekSpan`/quick
  decode sequentially from the start before slicing the span), strict WAV PCM variants (RIFF and RF64/BW64 with `ds64`,
  Wave64 16-byte GUID/24-byte chunk headers, `WAVE_FORMAT_EXTENSIBLE`, integer
  16/24/32-bit and IEEE float32/64 with NaN/Inf rejection), strict AIFF/AIFF-C (`aiff.rs`: big-endian integer 16/24/32, `sowt`
  little-endian, `fl32`/`fl64` float, COMM/SSND bounds and exact frame count),
  FLAC/ALAC/WAV/AIFF/WavPack/CAF allow 1–8 channels and analyze every source channel
  per-channel (no downmix; `downmixed_from_channels` stays for lossy Opus), strict
  lossless 16/24/32-bit integer (including shifted/large-int32 profiles) and 32-bit float
  WavPack (`wavpack.rs`: bounded block-header scan without a full-file map, marker-grouped
  member sets, first-member `0x0D` channel-info count/mask validation, per-member
  CRC-gated decode including int32/float extension CRCs, NaN/Inf float rejection,
  trailing APEv2/ID3v1 validation; rejects hybrid, malformed/missing channel info and
  format/rate changes; DSD 1–8 channels DSD64–1024 decoded from `0x0E` blocks with
  per-block CRC, per-channel bitstream validation, exact 1-bit spans and no spectral
  inference, `CodecKind::WavPackDsd`, `DsdCompression::WavPack`), strict CAF (`caf.rs`: bounded CAF chunk walk
  requiring `desc` first, LPCM 16/24/32-bit int + float32/64 little/big endian, ALAC
  through the low-level decoder, or lossy AAC/MP3/Opus through the shared low-level
  decoders with bounded ESDS/AudioSpecificConfig parsing, OpusHead/mapping-family
  fallback, `pakt` packet-table priming/remainder/valid-frame checks and per-packet
  frame verification; `chan`/`kuki`/`info` validation and zero edit count; rejects
  trailing bytes, malformed packet tables and unsupported codecs), and strict
  lossless 16/24-bit mono/stereo Monkey's Audio (`ape.rs`: bounded
  16 MiB header prefix, new-era 3990 and supported old-era container headers, per-frame
  bounded windows with frame CRC verification, seek-table bounds; rejects <3930,
  8/32-bit, multichannel, malformed headers and trailing garbage; shared APEv2/ID3v1
  validation in `tags.rs`), strict Shorten (`shn.rs`: independent v2/v3 integer driver,
  see below), strict True Audio (`tta.rs`: TTA1 format 1 integer 16–24-bit
  1–6 channels per-channel, self-parsed bounded 22-byte header and seek table with IEEE
  CRC32s, low-level `oxideav-tta::decode_frame` frame decode with frame CRC/sample-count/
  bit-depth-range checks, optional leading ID3v2 prefix and trailing APEv2/ID3v1 validation,
  FullFile full-frame verification and frame-aligned `SeekSpan`/quick; format 2 password
  and format 3 float rejected), strict lossless sample-rate whitelist up to 768 kHz
  (`SUPPORTED_SAMPLE_RATES` adds 352.8/384/705.6/768 kHz; FLAC frame headers/Symphonia
  cap at 655350 Hz so FLAC supports 352.8/384 but rejects 705.6/768 as unsupported rate;
  WAV/RF64/Wave64/AIFF/WavPack/APE/TTA/SHN support all four; lossy stays <=192 kHz; high-rate evidence
  algorithm updates—80 kHz cliff cap, `STANDARD_RATES`, NFFT cap/calibration—remain
  pending), native DSD read-only bitstream support (`dsd.rs`: strict DSF
  and DSDIFF raw/DST parsing with bounded headers/chunks, exact 92-byte DSF header/fmt/data
  block accounting, DSF block-padded bit order and optional ID3v2 pointer validation,
  DSDIFF PROP/FS/CHNL/CMPR/FRTE validation with known/unique channel IDs, DST frames
  decoded through low-level `decode::dst::DstDecoder` directly with failures rejected
  (never silence-substituted); native 1-bit samples are packed MSB-first bit planes
  with exact valid-bit accounting; supports DSD64/128/256/512/1024 up to 6-channel DSF
  (channel types 1–7) and 1–8-channel raw DSDIFF / up to 6-channel DST, exact bit-level
  CUE spans, raw DSF/DSDIFF byte/block seeking and DST frame decode for `SeekSpan`;
  DSD-in-WavPack (`0x0E` stored/fast/high) reuses the same `AudioChunk`/bit slicing with per-block CRC and reports
  `ContainerKind::WavPack`/`CodecKind::WavPackDsd`/`DsdCompression::WavPack`; no DSD
  container checksum and **no spectral evidence is inferred** — reports carry
  `DsdObservation` with `channels` empty, `dsd.spectral_analysis=false`, and never emit
  cliffs/mirrors/tones for DSD), and
  read-only lossy comparison (`lossy.rs`: MP3 via
  Symphonia, AAC via fdk-aac directly, Opus via rusty-opus directly, plus CAF lossy
  packet sources built by `caf.rs` with strict pakt/trim validation; packet
  delay/padding trimming, declared frame-count checks, no NaN/Inf, sequential exact
  `SeekSpan`/quick spans; reports `lossy=true` and decoded float output without claiming
  original lossless bit depth/sample rate; lossy CAF keeps `ContainerKind::Caf` with
  `CodecKind::{Mp3Float,AacFloat,OpusFloat}`; Opus supports mapping family 0 mono/stereo
  and family 1 1–8-channel layouts, downmixing more than two channels to stereo with the
  shared playback Vorbis-surround coefficients and recording `downmixed_from_channels`
  on `AudioProbe`/`EvidenceReport`; rejects unsupported Vorbis and non-0/1 mapping
  families),
  CUE span resolution,
  cross-platform open-handle identity/snapshots, `Track`/reference source resolution and
  bounded cancel/limit helpers. CUE spans default to full-file verification
  (`FlacSpanMode::FullFile`: FLAC STREAMINFO MD5, WavPack all-block CRCs, APE all-frame
  CRCs, TTA all-frame CRCs, SHN full block/QUIT/host-frame-count checks; ALAC, WAV/RF64/Wave64/AIFF and lossy have no stream checksum; DSD has no container checksum and `FullFile` validates the whole DSF/DSDIFF
  structure/bitstream and all DST frames while `SeekSpan` stops at the span end); explicit
  `SeekSpan` seeks and stops at the span end with frame/block CRC
  and exact span-frame checks but no full-file MD5 or out-of-span corruption check
  (WavPack/APE/TTA `SeekSpan` checks only blocks/frames covering the span; TTA starts at the
  containing frame and cuts the output exactly; SHN/SHN-quick has no index and decodes
  linearly from the start to the span end; lossy and ALAC
  `SeekSpan` decode sequentially from the start to keep codec state exact and stop at
  span end;
  lossy quick decodes one first-to-last sampled-range envelope, collects only sampled ranges
  in memory, then runs the equivalent in-memory RMS/PSD passes without re-decoding).
  A1 core (`spectrum.rs`/`evidence.rs`) streams `StrictReader` in two bounded passes
  (max window RMS, then active-window Hann PSD via `realfft`), accepts untouched integer
  or float `AudioChunk` samples, checks cancellation and file snapshots/identity across
  passes, and returns split `EvidenceReport` fields (`container`, `sample_format`,
  `lossy`, `bits_per_sample`, `band_limit_cliffs`, `mirror_images`,
  `fixed_conversion_tones`, `ultrasonic_content`, `insufficient`, `downmixed_from_channels`,
  `dsd`) with no production classification or targets. DSD reports set `channels=[]`, `dsd: Some(DsdObservation
  { dsd_multiple, channels, compression, spectral_analysis: false })`, `sample_format=Dsd`,
  `bits_per_sample=1`, `sample_rate`=1-bit clock, and `source_frames`=1-bit samples/channel.
  `AudioTestJob` in `audio_test/task.rs` runs a bounded read-only worker pool sized from
  available parallelism (logical cores minus one, capped at 32, never more than entries;
  largest files first, single-flight media+span cache, report order preserved, cancellation
  wakes waiters and joins workers; `paths`/`high_rate`/`library` scopes, `full`/`quick`
  modes, per-entry error isolation), keeps one complete report with 50-entry pages, and
  rejects stale report/job ids; `library.audio_test.{analyze,status,result,detail,cancel}`
  (engine handlers + typed api DTO/client) and `ctl audio-test` are wired with two-way
  background-job mutual exclusion (read-only checks may coexist with playback). The UI
  fifth Tools sub-tab `ToolsTab::AudioTest` (`app/services/audio_test.rs`,
  `app/view/tools/audio_test.rs`) starts only on click, polls/cancels by job id, pages
  reports, rejects stale status/page replies, degrades on old daemons, and renders
  per-channel text evidence + 256-point `spectrum_curve_dbfs` canvas chart (left/right/overlay,
  cliff/tone markers) + searchable multi-path/album-range pickers (session-only, 50-row cap)
  + full/quick mode toggle (quick: at most 12 × 4 s merged ranges, span seeks, sampling coverage
  metadata, `complete=false`; quick FLAC/WavPack/APE/TTA use span seeks with only
  covered-frame/block verification (WAV/RF64/Wave64/AIFF seek directly; SHN, ALAC and lossy decode
  sequentially; DSD only validates covered bitstream ranges and reports no spectral
  evidence), unsupported formats are `skipped` with friendly reasons, not errors; tab
  entry/job completion refresh the library snapshot) with
  `calibrated=false`/stale-revision warnings. DSD entries show the native DSD64–DSD1024
  1-bit clock, raw/DST compression, source channel count (including multichannel) and a
  “只读位流 / 频谱证据未启用 / 无容器校验和” note with status “只读”, no chart and no
  spectral/source-rate inference;
  multichannel Opus entries show the stereo downmix source count
  (`2 声道（由 4 声道 downmix）`) and an explicit downmix note. The
  report panel filters/sorts the full daemon report before pagination: search title/path/entry
  ID/error code, category (all/cliff/mirror/fixed-tone/insufficient/DSD/skipped/error),
  declared quality (high-rate/standard/unknown/mismatch), and sort by max cliff drop or
  declared rate; `AudioTestReportPage` echoes `query` and reports `matched`; old daemons that
  omit the echo fall back to the full report with a notice. No DB/config/audio
  writes, trial/replacement path, production classification or targets. It does not change
  playback `decode::Reader`, `player.spectrum` or `slim`. The `audio_test` libFuzzer
  target/corpus and bad-fixture/long-file stress/alignment scripts under
  `scripts/audio_test_proto/` cover this layer. P1 is observation-only and did not pass calibration. `analyze_v2.py`
  (default for P1; `--analyzer v1` is the frozen P0 analyzer) is cliff-first: median-window
  cliffs, mirror images and fixed fs/4+3fs/8 conversion tones are separate evidence, not
  HF-presence rules. v2 bench 7/7; model direct 48k 3/3 negative vs v1 1/3 false positive;
  derived 48→96 kHz 2/2 suspected with expected source; local anonymous 40 groups 37
  wideband + 3 bandlimited, 0 suspected; the confirmed-upsampled real 192 kHz album was
  13/13 via fixed 48/72 kHz tones, but its mean spectrum had **no qualifying cliff**
  (cliff-only would still miss it), and one release cluster is not calibration. A1
  core/IPC + WavPack/APE/TTA/SHN/PCM-variant/lossy-comparison/DSD-bitstream/DSD-WavPack + bounded
  parallel job + lossy quick single-pass extension + ID3v2 FLAC/multichannel Opus downmix +
  high-resolution sample-rate coverage: 75 `audio_test` regular tests passed (6 ignored); `a1_align.py` 7/7 synthetic fixtures matched Python v2 plus 2 authorized
  real-file spot checks with 0 mismatches; 10-minute
  stereo FLAC 26,460,000 frames ~16.4 s, HWM +~3.2 MiB, cancel <1 ms. Next work is
  prototype plan §8 / results §6: A2 display-environment acceptance, expand labelled
  calibration/holdout sets, and Windows real-machine validation. Production suspected
  classification, targets and write paths stay disabled. Product design and results:
  @docs/audio-test-plan.md, @docs/audio-test-risks-and-tests.md,
  @docs/audio-test-prototype-plan.md, @docs/audio-test-prototype-results.md,
  @docs/lossless-format-plan.md. `flacenc`
  is only an A3 candidate pending license and determinism review; external
  flac/metaflac/ffmpeg are test oracles, never runtime dependencies.
- **Vocal classification**: pure Rust logic lives in the leaf crate `crates/v1vid-tool`
  (no binary, no core dependency, embedded 3.1 MB MusicNN MTT weight); core integration
  in `crates/v1vid-core/src/vocal.rs` runs user-initiated `VocalJob` over sampled 3 s
  windows and stores results in the independent `track_vocal` table (`vocal_state`
  revision; manual overrides win; CUE spans via `open_span`; windows run
  decode+score in parallel, one `Reader` per worker, results ordered by window).
  **Classification rule (implemented): validity is not tied to metadata; no `mtime/size` stale judgment, no audio
  fingerprint, no cleanup endpoint. Metadata completion/tag rewrites/rescans
  leave `track_vocal` untouched (class/source/score unchanged); only explicit
  `vocal analyze force` or `library.vocal.set` changes classifications.** IPC is
  `library.vocal.snapshot/analyze/status/cancel/set` (JSON), CLI is `ctl vocal ...`;
  UI (`View::Tools` card, session-only library vocal filter, album-row manual
  cycle) is wired via `app/services/vocal.rs`. Lyrics lookup skips online requests
  for `VocalClass::Instrumental` tracks (including active album-reference keeper
  verdicts) while still returning local/cached lyrics; the class is rechecked so
  manual correction or re-analysis resumes online fetching. UIs use state-aware
  `lyrics.lookup` (`found`/`pending`/`missing`/`instrumental`/`invalid_reference`;
  `lyrics.get` stays legacy) and stop IPC retries on terminal states; the main UI
  re-queries the current track when a classification change lifts the skip, while
  the overlay/lite pick it up on the next track. Verdicts are
  song-level only: `track_vocal` + `library.vocal.set`; there is **no album
  classification or album verdict** (`album_vocal` table consumed by old builds is
  dormant/ignored; no `library.album.vocal.*` / `ctl album-vocal`). `core/src/album.rs`
  only groups album directories (multi-disc `Disc N`/`CD N` collapse) and name hints
  (`(Instrumental)`/`伴奏`/`清唱` etc. adjust song score; category buckets ignored).
  UI tools `人工分类` sub-tab lists pending songs (unclassified / model unknown only;
  no stale bucket or cleanup button) with inline audition/next/pause and
  one-click 人声/纯音乐/未判定 verdicts; in this review list 人声/纯音乐 also immediately
  calls `library.organize.move {path}` to move that album/side into the category layout
  (merging into an existing target album dir, refusing existing files, stopped playback
  required; failure keeps the verdict and warns). The player page shows a restrained
  song-class line + `纠错` song-details overlay (song correction only, no file moves);
  album/wall pages have no manual badges. Separate classification-based file relocation
  lives in `core/src/organize/` + `db/organize.rs` (`library.organize.plan/apply/move/
  status/rollback`, `ctl organize`, tools page card, `data_dir/organize` journals,
  rollback; requires stopped playback and token/conflict/space checks). `organize.plan` defaults
  to `mode: "album"` in UI/CLI: vocal songs keep the original album name in `人声/`,
  instrumentals move to `纯音乐/` with album/dir renamed `原专辑名 (Instrumental)`
  and **writes the actual embedded Album tag `(Instrumental)`** via the metadata
  writer with organizer journal CAS/rollback (unsupported formats conflict at
  plan time when a move is required; already in the target `(Instrumental)`
  directory they skip the in-place tag repair instead of blocking apply); mixed
  albums split strictly into those two albums with
  shared cover art and remapped `tracks.cover_path`; unknown songs stay in place
  with a skip entry until manually classified/migrated; mixed/unknown CUE skips
  (one media file cannot split). Album display groups by song metadata, so
  written tags + DB album show two albums; scanner `(Instrumental)` directory
  convention is only a rescan fallback. Atomic path/album/cover/track_vocal/
  playlist/tombstone updates, journal file-move + cover-copy + tag-write ops for
  rollback; `mode: "file"` remains per-file fallback. Details:
  @docs/vocal-classification-plan.md (section 7 design revision).
- **Metadata completion**: optional user-initiated tool in `core/src/metadata/`
  (`library.metadata.inventory|plan|apply|status|rollback`, `ctl metadata`, Tools child tab
  `元数据补全`). Inventory is read-only; plan defaults to local facts and requires explicit
  provider sources for Deezer/iTunes/QQ (AcoustID optional via `fpcalc` + key). Apply fills
  empty fields/embedded covers only unless `overwrite` whitelist is set, requires stopped
  playback and the operation gate, writes via temp copy + atomic replace with checksummed
  `data_dir/metadata` journals, CAS rollback/startup recovery, then `scan::rescan_paths`.
  Supported writes: FLAC/Opus/MP3/MP4/WAV; APEv2/DSF/DFF and CUE spans skip explicitly;
  `(Instrumental)` audio tag write is part of organizer split apply (implemented,
  not separate); classification metadata side-effect-free rules are in
  `docs/vocal-classification-plan.md` section 7. Details:
  @docs/metadata-completion-plan.md, @docs/metadata-completion-impl-plan.md.
- **Library slimming (phases 1-5)**: `core/src/slim/` implements user-initiated
  duplicate analysis/plan/apply/rollback plus quarantine preview/permanent purge
  (`library.slim.analyze|status|result|cancel|plan|apply|rollback|quarantine.list|plan|purge`,
  `ctl slim ...`) and the UI `ToolsTab::Slim` (`曲库瘦身`) sub-tab. Analysis (read-only) groups strong SHA-256 duplicates, lossless
  native-rate PCM identity, and metadata/duration/version/vocal-conflict + local 8 kHz
  spectral fingerprint variants/cross-album reports. Fingerprint matches require 90%
  content-frame coverage and no >0.77 s localized mismatch run; partial/localized or
  harmonic/arrangement differences stay review-only with no keeper/reclaimable bytes.
  Advisory cache lives under `cache_dir/slim/fingerprints` (version/path/size/mtime,
  atomic, bounded 20k/256 MiB, corruption ignored); entries carry a 48 kHz spectral
  ceiling hint that never affects identity/keeper. Explicit `plan` returns a SHA-256
  token tied to revision/files/keepers and blocks paths referenced by non-rolled-back
  organize/metadata journals or quarantine/root overlap. `apply --confirm` requires
  stopped playback + operation gate, moves selected duplicates to
  `data_dir/quarantine/slimming/<id>/`, writes an independent `data_dir/slim/<id>.json`
  journal (tracks + track_vocal + playlists + queue snapshots), bumps
  library/vocal revisions + tombstones, remaps playlists/stopped queue to keepers and
  rolls back on error/cancel. `rollback`/startup recovery restores files, tracks,
  exact track_vocal rows, playlists and queue; startup recovery waits for
  organize/metadata recovery and only scans its own journal dir. Conflicting external
  edits are never overwritten. UI `曲库瘦身` (`app/services/slim.rs`,
  `app/view/tools/slim.rs`) loads status on entry, starts analysis only on click, shows
  grouped results with default-unchecked explicit selections (E4 manual keeper), previews
  plan token/conflicts, polls analysis/apply/rollback progress, supports cancel/stop-playback
  guarded apply and two-click rollback, and surfaces old-daemon/error/stale-revision states.
  Quarantine cleanup uses an independent read-only preview, dry-run
  `quarantine.plan` token bound to journal checksums plus quarantine paths/sizes/SHA-256
  (path must canonicalize inside `quarantine_root`), and a non-cancelable
  `quarantine.purge` with `confirm=true`, stopped playback, operation gate and background
  exclusion. Purge writes `purging`, verifies all files before any deletion, marks entries
  and journal `purged` (irreversible; rollback rejects), retains bounded `rolled_back`/
  `purged` history (50 each), and startup recovery finishes verified `purging` journals
  while preserving modified files with `purge_error`. UI requires preview + two-click
  armed confirmation and displays current quarantine occupancy/bytes. Album-completeness
  references (opt-in hidden per-album custom binary manifest, auto-repoint, invalid states,
  cascading path/metadata rewrites) are R0–R4 complete in
  @docs/library-slim-album-references-plan.md: isolated manifest/identity/resolve/cascade/journal
  module + DB `track_refs`/migration/keeper size+mtime cache; slim opt-in
  `preserve_album_entry` plan/apply/rollback/journal recovery; scan projection/invalid states/
  unique identity repoint; player/analysis/vocal/metadata/lyrics isolation; organizer manifest/ref
  cascade + journal v5 recovery; R4 `library.refs.list/verify/remove` (verify read-only),
  `ctl refs list|verify|remove <id|path> --confirm`, album/queue/playlist badges + disabled
  invalid playback + two-click explicit removal (only manifest entry/virtual rows, never keeper or
  physical files; corrupt/modified manifest never overwritten; last entry deletes manifest;
  `virtual_collision` keeps real file/track), shared identity cache + quick path + bounded
  candidate window/cap (256, ambiguity no guess), and ignored real Mili temp-copy acceptance test
  (`V1VID_REAL_MILI_SAMPLE=... cargo test -p v1vid-core real_mili_sample_acceptance -- --ignored`).
  Call-site audit/runbook/troubleshooting: @docs/library-slim-album-references-impl-plan.md §7-§12;
  real-library non-read-only actions still require explicit user confirmation. Real-library
  threshold calibration remains unimplemented; details/risk/test matrix:
  @docs/library-slimming-plan.md.
- **Covers / variants / playlists / data**: M4A/MP4 codec labels are read from
  `Mp4File::properties().codec()` so ALAC stays lossless and AAC stays lossy (no bitrate
  guess). `strict_covers` is read at index time;
  APEv2 embedded art needs `scan/cover.rs::ape_cover`; TTA (`.tta`, `decode/tta.rs`, `scan/track.rs`) uses
  `oxideav-tta` 0.0.6 (MIT, `default-features = false`) for TTA1 format 1 integer 16–24-bit mono/stereo
  playback (format 2 password/format 3 float and >2 channels rejected; header carries no channel
  layout; invalid seek-table CRC keeps linear playback but refuses seeks), reads optional leading
  ID3v2 and trailing APEv2/ID3v1 tags/text/cover on scan, and marks `.tta` lossless. Shorten
  (`.shn`, `decode/shn.rs`, `scan/track.rs`) is an in-tree independent v2/v3 integer driver with
  no `oxideav-shorten` dependency: filetypes 2=u8/3=s16hl/5=s16lh, mono/stereo, requires a leading
  WAV/AIFF `VERBATIM` header for sample rate/declared frame count, rejects version 0/1, other
  filetypes, >2 channels, nonzero `H_skipbytes` and nonzero lossy `BITSHIFT`; implements `ZERO` as
  silence, u8 mean start `0x80`, DIFF0..3, QLPC (5 fractional bits, v2 offset 32, reference
  order-0 `mean+1`), `VERBATIM`/`BLOCKSIZE`/`QUIT`; scan reads ID3v2/APEv2/ID3v1 tags and APEv2
  covers and marks `.shn` lossless; playback seek/spans are linear from the first block (no seek
  table). Fixtures are generated by `scripts/audio_test_proto/shn_fixtures.py` and verified with
  FFmpeg only as a test oracle. Strict Shorten lives in `audio_test/shn.rs` (`ContainerKind::Shn`/
  `CodecKind::ShnInteger`, sequential spans/quick, host-header frame validation); quality variants keep
  separate `tracks` rows but queues/playlists collapse by logical song (manual
  choice session-local, `ui.json.quality_preference` fallback). Playlists are
  SQLite tables, unique per song, missing paths preserved, `我的喜欢` seeded once.
  Data paths and `ui.json`/`config.json` fields: @docs/engine-architecture.md.

## Code Style Guidelines

- Cross-platform file I/O: never call `sync_all`/`sync_data` on a read-only
  handle; Windows `FlushFileBuffers` needs write access (`ERROR_ACCESS_DENIED`).
  Temp files rewritten for metadata must be opened read+write before syncing.
- Tests build filesystem paths with `PathBuf`/`Path::join`
  (`std::env::temp_dir()` for temp paths); do not hardcode `/music/...` or
  `/tmp/...` literals.
- Use descriptive variable names.
- Follow existing patterns in the codebase.
- Extract complex conditions into meaningful boolean variables.
- Keep comments about *why* a choice was made; UI modules document layout
  constraints (compositor behavior, iced widget quirks) inline.

## Common Workflows

Never run `cargo build --release`, release-target builds or release benchmarks unless the user
explicitly asks for a release build: leave release builds to the user and use debug/test commands
only.

```bash
cargo build                      # debug
cargo build --release            # Rust 1.95 is the project MSRV; stable uses panic=abort
cargo build -p v1vid-lite
cargo test -p v1vid-core
cargo test -p v1vid-ui
cargo test -p v1vid-lite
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
./target/debug/v1vid-lite        # CPU-only companion UI
```

State and cache paths are listed in README.md. When changing the DB schema, add
the migration to `Db::migrate` and a regression test in `db.rs`.

## Robustness testing

Every container/serializer parser has a libFuzzer target in `fuzz/` (see
`fuzz/README.md`), including `spatial_hrtf` (SOFA/HDF5), `rkyv_ipc` (archived
snapshot/sync/playlist payloads and `merge_delta`) and `scene` (parse, sanitize,
validate, write back, parse again; the only target using v1vid-ui's stage schema).
Run with `./scripts/fuzz.sh [seconds]`; needs nightly and `cargo install cargo-fuzz`.
A crash, hang or OOM fails the run and leaves the input in `fuzz/artifacts/<target>/`.
Seeds live in `fuzz/corpus/` and are tracked. When fuzzing finds a bug, fix it
*and* add a deterministic `#[test]` for that input.

Shader sources have `crates/v1vid-ui/tests/shaders/` compile corpus,
`tests/stage_headless.rs` wgpu pixel tests, and ignored
`tests/shadertoy_oracle.rs` / `examples/shadertoy_scan.rs` glslangValidator
comparisons. Coverage and mutation testing are todo generators, not gates
(`./scripts/coverage.sh`, `./scripts/crap.sh`, `cargo mutants -f <file>`);
baselines live in `docs/testing.md`.

Rules learned the hard way:

* Parsers must treat every length/count field as hostile: `checked_add`/
  `saturating_add` offsets (`decode/dsd.rs::checked_end`) and bound allocation
  sizes (`MAX_DSF_BLOCK_SIZE`) before `vec![0u8; n]`.
* `cargo metadata` reports optional dependencies the build never enables.
  `cargo tree` is authoritative for fuzz corpus, notices and package counts.

## Packaging

`scripts/package.sh <binary> [tarball]` builds the install tree (binary, desktop
file, hicolor icon, AppStream metainfo, LETECIEL udev rule) published by
`release.yml` and copied by `packaging/aur/v1vid-bin`; `packaging/aur/v1vid`
builds from source with stable Rust (project MSRV: 1.95). `release.yml` uses stable and lists the
payload after building so a missing icon fails the release.

`assets/icon/v1vid.svg` is the only icon source; `scripts/icons.sh` rasterises
16–512 px hicolor PNGs (used by Linux tray and `window_icon.rs`), and Windows
embeds `assets/icon/v1vid.ico` via `crates/v1vid/build.rs` (`winresource`, id 1;
tray falls back to `IDI_APPLICATION` on cross builds). Packages stay baseline
x86-64: hot kernels pick AVX2/FMA at runtime (`simd.rs`); never gate a package on
the build CPU (`-C target-cpu=native` is a local override only).

## Licensing

The project is MIT (`LICENSE`), but dependencies differ: `fdk-aac-rs` is
Fraunhofer FDK AAC (no patent grant; binary-distribution obligations);
`symphonia` is MPL-2.0 (do not patch into this tree unless publishing under
MPL-2.0); `decode/dst.rs` is a MIT port of `orpheic-decoders` with attribution
and no patent licence. All notices live in `THIRD_PARTY_NOTICES.md`; regenerate
via `cargo tree` (not `cargo metadata`) when dependencies change. `deny.toml`
encodes the policy and CI runs `cargo deny check` (nine `fdk-aac-rs` crates
pinned through `LicenseRef-FDK-AAC`). `biquad` supplies static EQ coefficients;
dynamic SVF/envelope code is original. `vendor/iced_wgpu` is an MIT iced_wgpu
0.14.0 DirectComposition patch and `vendor/iced_exwlshell` is an MIT
iced_exwlshell 0.21.4 redraw patch; remove each when upstream fixes the issue.

Any proposal to add format or codec support must audit the licence first: use
open formats with licence-compatible specifications/implementations (MIT,
Apache-2.0, BSD or similarly permissive, or clearly documented existing
exceptions), or write a clean-room implementation from public specifications
without copying GPL/LGPL or otherwise incompatible code. Record the licence,
patent and binary-distribution obligations and the fixture provenance in the
proposal before implementation; add new notices and `deny.toml` entries when
dependencies change.

HRTF assets: MIT KEMAR Normal/Large (Gardner & Martin 1995 citation; see
THIRD_PARTY_NOTICES) and unmodified CC-BY-4.0 Meta SS2 A/B (chosen as a
median-age male/female pair, not an ethnicity claim). SADIE II SOFA files are
not bundled (University of York non-commercial licence); only user-supplied paths
are read. `sofar` 0.4.1 (MIT OR Apache-2.0) is used without `dsp`/`resample`.
