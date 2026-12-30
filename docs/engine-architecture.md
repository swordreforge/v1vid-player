# Engine and data architecture

Detailed engine, audio and data rules moved out of `AGENTS.md`. Keep this
reference in step with the code; `AGENTS.md` holds the short index and the
must-follow invariants.

## Audio path

Decoder thread → `rtrb` f32 ring → backend callback (PipeWire today).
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
gain, so `Player::set_volume` routes to the active hardware control. The release
handshake between the PCM and DSD streams is `Shared::native_active`, and the PCM
node is matched by `application.process.id`, not by node name, because the node
outlives the disconnect. `PlayerState.volume_control` reports one of three states:
`software` (normal DSP gain), `hardware` (DSP bypassed and a hardware control is
active) and `unavailable` (DSP bypassed but the output has no hardware volume:
output stays at unity, the UI disables the slider and `player.volume` rejects
writes). On Linux PCM bit-perfect/DoP hardware volume uses the selected PipeWire
sink only when its flags advertise `HW_VOLUME_CTRL` (ALSA sinks and Bluetooth
AVRCP both qualify; HDMI software-volume sinks do not), while native DSD uses
the card's ALSA mixer; Windows uses the default endpoint's `IAudioEndpointVolume`.
`OutputState` caches the resolved output, description and PCM hardware control
(including a negative probe), and `Player::hardware_for_output` only reuses it
for that output; `reconnect_output` resolves the new output and restores only
that device's saved level, and the hotplug monitor refreshes it on a default
change. `Player::state()` never calls `HardwareVolume::read()`: it mirrors the
cached `PlayerState.hardware_volume`/`volume_control` so the 500ms UI poll does
not spawn `pactl list sinks`. The cache is refreshed once on explicit
transitions (`set_audio_mode(bitperfect)`, `reconnect_output`,
`Shared::refresh_output` on default change/native DSD end, mixer adoption, and
hardware-volume writes); external mixer changes are picked up on those
transitions, not by polling a subprocess. Hardware levels persist per stable
device key in
`Config.hardware_volumes`; the legacy `Config.hardware_volume` scalar is not
applied across devices. `PlayerState.output_device` names the sink behind the
hardware-volume label. A watched analog sink disappearing while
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
wrapping integer integrator/comb pairs, ÷8–32 so the intermediate is 352.8/705.6 kHz)
followed by 63/255-tap stages at 352.8 kHz, which is also what makes the top octave flat
(`ChannelFilter` used to put -6 dB at 20 kHz); its dot products go through `dot`, an
AVX2+FMA (8-wide, four accumulators) or NEON kernel with a scalar fallback, because
Rust cannot vectorise an FP reduction on its own. The CIC consumes complete factor-bit
groups through precomputed per-byte `B0..B3` tables (one lookup per byte for the
common factor 8) and falls back to the bit-wise `push` only for a phase-misaligned or
partial tail; the grouped update is tested bit-identical to the bit-wise recurrence. A plain boxcar is *not* enough: a ÷8 moving sum is only ~-21 dB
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

## Windows audio

`platform/format.rs` is the pure WASAPI format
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

## Spatial

`core/src/spatial/` is a crate-ready module below `player`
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

## EQ

`core/src/eq.rs` holds the data model and both DSP stages. Static bands use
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

## Vocal / instrumental classification

`v1vid-core/src/vocal.rs` owns the user-initiated `VocalJob`; the pure logic
lives in the leaf crate `v1vid-tool` (`crates/v1vid-tool/src/vocal/`, no
`v1vid-core` dependency, no binary). The tool crate samples 3-second windows,
computes 96-bin Slaney log-mel (sparse mel projection), runs the embedded
MusicNN MTT weights in pure Rust through runtime-dispatched AVX2+FMA kernels
(`vocal/simd.rs`, direct fused timbral convolution, scalar fallback for baseline
packages), maps tags with `0.5 + max(positive) - max(negative)`, aggregates with
`top25`, and classifies `low=0.52` / `high=0.60` as
`instrumental / unknown / vocal`. The job combines the model score with explicit naming conventions from title/album/
file/album-directory (`(Instrumental)`, `off vocal`, `伴奏`, `(Vocal)`, `清唱`, ...)
as a modest score adjustment (`-0.20` / `+0.06`); category bucket names
`人声`/`纯音乐`/`未判定` are ignored so moves never feed back. The job decodes only sampled windows
(`Reader::open_span` + `seek`, target rate 16 kHz, stereo folded to mono,
`-50 dBFS` silence skip), runs on its own `v1vid-vocal` thread, and is never
started by scan/startup/playback. Sampled windows are evaluated by a worker
pool that steals window indices; each worker keeps its own `Reader`, so decode
and model inference overlap across windows while results are written back by
original window index.

Storage is the independent `track_vocal` table (FK to `tracks(path)` cascade)
plus `vocal_state.revision`; `LibrarySnapshot`/V1RK layouts stay unchanged.
Rows store class (`0 unknown / 1 vocal / 2 instrumental`), score, source
(`model/manual`), model id, legacy analyzed stamps, revision and updated time.
Classification validity is **not** tied to file metadata: there is no
`mtime/size` stale judgment, no cleanup endpoint and no audio fingerprint.
Metadata completion/tag rewrites/rescans leave `track_vocal` untouched;
manual and model verdicts stay valid until the user explicitly runs
`library.vocal.analyze` with `force` or writes a new `library.vocal.set`.
`library.vocal.analyze` skips existing model rows unless forced and always
skips manual rows; `library.vocal.snapshot/status/cancel` return JSON.
Removing tracks deletes their vocal rows and bumps the vocal revision; organizer
moves update `track_vocal.path`. `ctl vocal ...` is the CLI; the UI tools cards,
library filter and album-row per-track manual marking are wired.
The separate classification-based file-moving layer lives in `organize/` +
`db/organize.rs` (`library.organize.plan/apply/status/rollback`, `ctl organize`,
tools-page card): dry-run token plans, stopped-playback requirement, conflict and
space checks, `人声/纯音乐/未判定` destination buckets, `.lrc`/CUE companion moves,
transactional `tracks.path`/`media_path`/`track_vocal`/playlist/tombstone updates,
idle-queue path rewrite and `data_dir/organize/*.json` journals with rollback.
Details: @docs/vocal-classification-plan.md section 5.

Classification is song-level: `track_vocal` + `library.vocal.set` are the only
verdicts. `core/src/album.rs` still identifies album directories (multi-disc
`Disc N` subdirs collapse into the parent) and computes name hints, but there is
no album classification/verdict surface: the legacy `album_vocal` table/schema is
dormant and ignored by the planner and UI. `organize.plan`/`apply` with
`mode: "album"` splits/moves album directories from live song verdicts. Vocal
songs keep the original album name under `人声/`; instrumentals go to a separate
`<album> (Instrumental)` album under `纯音乐/`, with both `tracks.album` and
the actual embedded Album tag written as `<album> (Instrumental)` (implemented:
metadata writer + organizer journal v3 tag CAS/rollback; unsupported formats
conflict at plan time when a move is required, while already in the target
`(Instrumental)` directory they skip the in-place tag repair). Mixed albums are
split strictly into those two albums (audio +
`.lrc` moved, cover images shared and `cover_path` remapped). Unknown songs stay
in place with the cover and an `unknown` skip plan entry unless the user manually
classifies/migrates them; classification never becomes stale from metadata
changes. Mixed/unknown CUE media still skips because one media file cannot be
split. Album display groups by song metadata, so written tags + DB album split
the wall into two albums; the scanner `(Instrumental)` directory convention is
only a rescan fallback. Journals record file moves, shared cover copies
(`copy=true`), path/album/cover changes, tag writes and rollback cleanup dirs.
`mode: "file"` remains the legacy per-file plan.

## Metadata completion

`core/src/metadata/` implements user-initiated, optional tag/cover completion
(`probe` raw-tag read, `normalize` local inference, `providers/` Deezer/iTunes/QQ
search with disk cache and optional AcoustID `fpcalc`, `matching` scoring and
duration DP, `plan` local/online dry-run token + cover plan, `write` temp-copy
rewrite for FLAC/Opus/MP3/MP4/WAV, `journal` checksummed persistent state,
`job` background async plan/apply/rollback/recovery). `library.metadata.inventory`
is read-only local; `library.metadata.plan` starts an async plan and
`library.metadata.plan_result` returns the result while status polls expose
overall and per-stage progress. Planning defaults to local facts, only queries
providers when explicitly requested, skips online lookup for directories whose
fields/covers need no changes or have a local cover, and reports a clear error
instead of timing out. Default apply fills empty fields/embedded covers only,
requires stopped playback and the operation gate, writes through a sibling temp
file + atomic replace, journals old values/hashes for CAS rollback, then
rescans only affected files (`scan::rescan_paths`) keeping loudness columns and
leaving `track_vocal` rows untouched (no stale/cleanup side effects). Unsupported
containers (APEv2/DSF/DFF) and CUE virtual tracks are explicitly skipped for
writing (read-only previews remain available). `data_dir/metadata/*.json` journals and
`cache_dir/metadata/` provider cache; details: @docs/metadata-completion-plan.md
and @docs/metadata-completion-impl-plan.md.

## Loudness compensation

`core/src/equal_loudness.rs` is volume-dependent, not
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

## Whole-file mapping

only `.wv` and `.ape` map the file, because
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

## Decode layer

`src/decode/` is the lowest layer, below both `player` and
`analysis`. `decode/mod.rs` holds `Reader`/`Decoder`/`Pipeline` and dispatches by
extension before Symphonia; the format readers sit beside it:
`.dsf` / `.dff` → `decode/dsd/` (DSF and DSDIFF parsers, DST `DSTF` frames through
`decode/dst.rs`, + FIR → 176.4 kHz; multichannel layouts downmix to stereo, and both
also provide raw `DSD_U32_BE` streams through `DsdRawSource` for mono/stereo native
passthrough, which is skipped for CUE spans and multichannel files), `.wv` →
`decode/wavpack.rs` (`oxideav-wavpack` block layer: block headers scanned once at
open into a sample-accurate index, then per-block decode; PCM or DSD blocks, DSD
PCM decimated through the shared DSD filter and raw DSD exposed for native/DoP), `.ape` →
`decode/ape.rs` (`oxideav-ape` whole-file decode over a `mmap`, frame-at-a-time,
seek via frame boundary + skip), `.rf64`/`.bw64`/`.w64` (and RIFF magic variants) →
`decode/wave.rs` (bounded RF64/BW64/Wave64 RIFF/PCM/float reader with channel-mask
downmix and frame-accurate seek), `.caf` → Symphonia CAF demuxer, `.m4a` → `decode/aac.rs`.
`decode/mmap.rs` is the `MappedFile` guard used by the two whole-file readers.
Both new readers return interleaved f32 at the file's native rate and are converted
Symphonia positioned multichannel FLAC/ALAC/WAV (for example 5.1) and WavPack member
sets are downmixed to stereo by speaker position in `downmix.rs` (FL/FR pass, centre and
rear/side at `1/sqrt(2)`, LFE dropped), matching the Opus coefficients without assuming
the Vorbis channel order. WavPack sets are decoded member-by-member from the `StreamIndex`
set grouping and interleaved in wire order; their first-member `0x0D` Microsoft channel
mask maps directly onto Symphonia's positioned layout, and a multichannel set without an
exact usable mask is rejected. Multichannel DSF (channel types 1–7, up to 5.1) and
DSDIFF (ordered `CHNL` identifiers; raw 1–8 channels, DST 1–6 channels) map each
source channel to a speaker position and downmix with the same coefficients; duplicate
or unknown/context-specific IDs and layouts without front left/right are rejected
explicitly instead of keeping only FL/FR. Raw/native/DoP DSD passthrough stays
mono/stereo, so multichannel DSF/DFF automatically uses the PCM downmix path.
`Channels::Discrete` >2 (AIFF >3) and multichannel APE are rejected explicitly.
WavPack hybrid streams (`.wvc` correction files are not read) are rejected explicitly.
DSD-in-WavPack (DSD64–1024) decodes `0x0E` blocks through the same
`oxideav-wavpack` CRC-gated path: PCM output goes through the shared `ChannelFilter`
to 176.4 kHz (24-bit) and multichannel sets downmix by the first member's `0x0D`
speaker mask (missing/partial masks are rejected); raw native/DoP output regroups
MSB-first bytes into `DSD_U32_BE` runs (requiring a multiple of 4 bytes per channel)
and stays mono/stereo only. `.wv` DSD files are probed at scan time for the
`DSD` codec label and native bit clock.
The layer is a leaf: it imports only the format readers, `resample` and `error`,
never `player`. Loudness measurement lives in `analysis.rs`, so `analysis` and
`player` are siblings that both depend downward on `decode` instead of `analysis`
reaching through the `player` facade. A packet-level `UnexpectedEof` counts as
end-of-stream: some FLAC STREAMINFO lengths overstate the frame count, and the
audio that is present is complete.

## CUE virtual tracks

`cue.rs` parses a sheet; the scanner only expands a single
`FILE` sheet with ≥2 tracks (multi-`FILE` "tracks+.cue" rips stay individual files).
Each span is a `tracks` row with `path = "<media>#cueN"` (the unique identity used by
playlists and the UI), plus `media_path` (the real file), `cue_start_ms`/`cue_end_ms`.
Use `Track::media()` whenever you need the filesystem path and `Track::cue_span()`
for the window; the covered whole-file row is not indexed, and `remove_missing`
retires spans when the sheet goes away. Playback wraps the reader in `Reader::Span`,
which seeks to the start, truncates the block that crosses the end and reports
positions relative to the span. Loudness is measured once per media, and LRC/embedded
lyrics are looked up on the media path.

## Sample rate / bit-perfect

`Config.audio_mode` is `fixed48` (default, 48 kHz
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

## Output routing

`core/src/sink.rs` enumerates PipeWire sinks via `pw-dump` and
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

## Gapless/crossfade

the ring is not flushed between tracks; crossfade holds the
outgoing tail and mixes it with the incoming head.

## Covers

`config.json.strict_covers` (default true) keeps a track with no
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

## Quality variants

`core/src/variant.rs` defines the logical song key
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

## Data

`~/.local/share/v1vid/{library.db,config.json,state.json,ui.json}`, plus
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

## Playlists

are SQLite tables (`playlists`, `playlist_items`); a song appears at most
once per playlist, missing files keep their stored path, and `我的喜欢` is seeded once.
