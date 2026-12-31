# Verified behavior and known limitations

## Verified so far

- MP3/FLAC tag reading via lofty: title, artist, album, album artist, track/disc number,
  year, genre, duration, bitrate, sample rate, channels; ID3v2/ID3v1 are handled by lofty.
  CAF `info` chunks and CAF/Wave64/RF64/BW64 headers are read by the dedicated scanner
  parsers (`scan/track.rs`), including `caf`/`w64`/`rf64`/`bw64` extensions; `.wv` DSD
  files are probed from the first block and labeled `DSD` with native bit rate/channels.
- Cover art: embedded ID3/FLAC/MP4/Ogg pictures are extracted to
  `~/.cache/v1vid/covers`, and so are APEv2 `Cover Art (Front)` items in WavPack,
  Monkey's Audio, TTA, SHN and MP3 files (lofty keeps those out of its unified picture list, so
  the scan reads the tag itself). The sidecar fallback (`cover`/`folder`/`front`/
  `album`/`artwork` images in the same directory, or a single image file) is a guess,
  so it is off by default through `config.json.strict_covers = true`: a track without
  an embedded picture shows no cover. The settings page's 「封面严格模式」 row toggles
  it and rescans.
- Cover palette/theme: a worker thread prepares the current cover from its 480px
  thumbnail (the full image is never decoded on the UI thread). The thumbnail is
  reduced to a 32×32 sample, which buckets pixels by hue (weighted by saturation and mid lightness) and derives an accent, a
  translucent window tint, panel/text/muted colors. No cover or no usable color falls
  back to the app's own deep tint rather than iced's neutral grey. When no theme owns
  the palette, track/cover changes (including a same-path cover file with a new mtime)
  recolor automatically without restarting.
- UI themes and watermark: `<data>/themes/<name>.json` can fix the palette
  (`source: theme`), keep following the cover (`cover`), or read the compositor
  palette (`desktop`), and tune panel/frost/wall alphas. The watermark is a
  cached canvas layer (text or image, single or tiled), with an opt-in `;` group
  separator for rotating alternatives; it is drawn on the player, album detail
  and form pages, but not on the wall, the stage or the `壁纸` tab. See
  `docs/ui-theme.md`.
- Frosted shell: the cover is downscaled to 96px, gaussian-blurred and cached under
  `~/.cache/v1vid/frost/`; it is stretched behind semi-transparent panels. The window
  also asks winit for compositor blur, but niri exposes
  `ext_background_effect_manager_v1` rather than the KDE blur protocol, so the visible
  frost comes from the in-app backdrop. Buttons are translucent glass with an
  accent-tinted edge and deeper accent on hover/press (`glass.rs`).
- Library scan and IPC (`status`, `list`, `scan`).
- Vocal / instrumental classification: user-initiated `library.vocal.analyze`
  (`ctl vocal analyze [force]`) runs `VocalJob` over sampled 3-second windows
  using the pure-Rust `v1vid-tool` crate (embedded 3.1 MB MusicNN MTT weight,
  no Python at runtime), with modest explicit filename/album convention hints
  (`(Instrumental)`, `伴奏`, `(Vocal)`, `清唱`; category bucket names ignored). Results live in the separate `track_vocal` table with
  an independent revision; `library.vocal.snapshot/status/cancel/set` and
  `ctl vocal ...` expose it. Manual overrides win over model runs and are
  skipped by re-analysis; stale rows are detected by `mtime` + `size`; CUE spans
  are classified individually via `Reader::open_span`. The `工具` page has the
  user-initiated classification card with progress/cancel and old-daemon
  fallback; the library header has a session-only vocal filter and album rows
  have a three-state manual badge. Verdicts are song-level only; there is no
  album classification/verdict surface. The tools page `人工分类` sub-tab lists
  pending songs (unclassified/unknown/stale) with inline audition/next/pause and
  one-click 人声/纯音乐/未判定 verdicts per song via `library.vocal.set`; the
  now-playing header carries only a quiet song-class line + `纠错` action opening
  a song-details/correction overlay. The tools page also has an independent
  按分类整理文件 card: album mode (`mode: album`) splits/moves albums from live
  song classifications (vocal → original album name under 人声/; instrumental →
  renamed `原专辑名 (Instrumental)` under 纯音乐/; mixed albums split into both
  with shared covers; unknown stays in place unless manually migrated; stale and
  mixed CUE skip) with token/conflict/space checks, confirmed background moves of
  directories/files/cover copies, atomic path/album/cover DB updates plus tombstones,
  persistent JSON journal and rollback; scanner keeps the `(Instrumental)` directory
  convention across rescans. `mode: file` keeps the per-file fallback. See
  `docs/vocal-classification-plan.md`.
- Library slimming phases 1-5: `library.slim.analyze/status/result/cancel/plan/apply/rollback`
  and `library.slim.quarantine.list/plan/purge`, `ctl slim analyze|status|result|cancel|plan|apply|rollback|quarantine ...`,
  and the tools page `曲库瘦身` sub-tab (`ToolsTab::Slim`) report exact SHA-256 duplicates,
  lossless decoded-PCM identity, same-song metadata+duration+local 8 kHz fingerprint
  variants, cross-album reports and review-only conflicts; partial overlaps or
  localized/harmony differences stay review-only (coverage/longest mismatch gates). A
  bounded advisory fingerprint cache and 48 kHz spectral-ceiling hint accompany results
  without affecting identity/keeper. Explicit token+confirm apply (stopped playback,
  operation gate, cross-journal/root-overlap prechecks) quarantines selected duplicates
  under `data_dir/quarantine/slimming`, journals to `data_dir/slim`, updates
  tracks/tombstones/library+vocal revisions/playlists/stopped queue, and rolls back on
  error/cancel; rollback and startup recovery restore files, tracks, exact track_vocal
  rows, playlists and queue without overwriting external conflicts, and startup recovery
  waits for organize/metadata recovery. The slim tab starts analysis only on click, shows
  grouped results with unchecked-by-default selections (cross-album groups require a
  manual keeper), previews plan conflicts/token, supports cancel and two-click rollback,
  and handles old-daemon/stale-revision errors. Quarantine cleanup previews actual
  occupancy, generates a token bound to journal checksums and file paths/sizes/SHA-256
  (canonical path must stay inside the quarantine root), and permanently deletes only
  after `confirm=true`, stopped playback and two-click armed confirmation; purge is
  non-cancelable, marks `purging`/`purged`, rejects later rollback, recovers verified
  `purging` journals at startup, and retains bounded rolled-back/purged journals. Real-library
  threshold calibration and manual acceptance remain future work; see
  `docs/library-slimming-plan.md`. Album-completeness reference manifests are implemented
  through R4 in `docs/library-slim-album-references-plan.md` (staged tasks/runbook in
  `docs/library-slim-album-references-impl-plan.md`): opt-in hidden
  `.v1vid-album-refs.bin` (v1 bounded custom binary, not JSON/rkyv) sidecars only for v1vid
  album entries; slim preserve plan/apply/rollback/journal recovery; scan projection, invalid
  states (`keeper_missing`/`changed`/`ambiguous`/`outside_root`/`virtual_collision`/`chain`/
  `manifest_unwritable` etc.), unique audio-identity auto-repoint; player/analysis/vocal/
  metadata/lyrics isolation and organizer manifest/ref cascade; R4 read-only
  `library.refs.list/verify` + `ctl refs list|verify`, explicit two-click UI removal and
  `ctl refs remove <id|path> --confirm` (manifest entry + virtual rows only, never audio files;
  corrupt/externally modified manifests refuse overwrite; last declaration deletes manifest;
  collision keeps the real file/track); album/queue/playlist reference badges, disabled invalid
  playback, shared identity cache + quick path + 256-candidate bound; ignored temp-copy real
  Mili sample acceptance test passes without touching the real library (real-library non-read-only
  operations still require explicit user confirmation).
- Opus playback: Symphonia Ogg demux → `rusty-opus` decoder (multistream mapping
  family 1 downmixed to stereo), with Ogg pre-skip/padding trimming.
- AAC/M4A playback: Symphonia MP4 demux → `fdk-aac-rs` (pure-Rust FDK-AAC port),
  covering AAC-LC, HE-AAC and xHE-AAC/USAC (`mp4a.40.42`). Clicking a track starts it;
  playback state also syncs the wall/queue selection.
- DSF/DSD64/128/256/512/1024 playback: DSF container parser → 4th-order CIC + multistage
  FIR low-pass/decimation to 176.4 kHz → 48 kHz; ID3v2 tags and cover are read from the DSF
  metadata pointer.
  DSF channel types 1–7 (mono/stereo/3ch/quad/3.1/5.0/5.1) are validated against the
  channel count; multichannel files downmix to stereo by speaker position.
- DSDIFF (`.dff`) playback: FRM8 chunk walk for `PROP` (`FS`, `CHNL`, `CMPR`) and the
  `DSD ` sound data, MSB-first and byte-interleaved, through the same FIR path. `CHNL`
  identifiers map channels to speaker positions; raw DSDIFF supports 1–8 channels and
  DST 1–6 channels with multichannel stereo downmix (layouts without front left/right
  or with duplicate/context-specific IDs are refused). Raw/native/DoP passthrough is
  mono/stereo only, so multichannel DSD plays through the PCM path. The
  decoded PCM is sample-identical to the DSF of the same bits. DST-compressed DSDIFF
  (`CMPR` = `DST `) is decoded by `decode/dst.rs`, a Rust port of the DST decoder from
  [orpheic-decoders](https://github.com/orpheic/orpheic-decoders): each 1/75 s `DSTF`
  frame is decompressed to DSD and then follows the same path. Checked against
  FATE's `dst-64fs44-2ch.dff` with the reference decoder's hash; that fixture is
  not tracked, so the test skips unless it is placed at `testdata/v1vid-dst.dff`.
  Native passthrough (`dsd_mode=auto|native`) covers DSDIFF too:
  the MSB-first, byte-interleaved data is regrouped into four-byte runs per channel
  and sent as `DSD_U32_BE`, with no bit reversal. Passthrough only applies to whole
  files; a `.cue` span of a DSDIFF file plays through the PCM path so its start and
  end are honoured. DSD-in-WavPack (DSD64–1024 mono/stereo, `0x0E` stored/fast/high)
  uses `oxideav-wavpack`'s block decoder: PCM playback feeds MSB-first bytes through
  the same shared filter at 176.4 kHz, native/DoP uses the raw `DSD_U32_BE` reader
  (per-channel byte count must be a multiple of 4). Multichannel DSD WavPack sets
  are decoded member-by-member and downmixed to stereo through the first member's
  exact `0x0D` speaker mask (missing/partial masks are refused); raw/native/DoP
  passthrough remains mono/stereo.
- ALAC (`.m4a`/`.mp4`) playback uses Symphonia's ALAC decoder, and the scanner labels
  MP4 audio codec from container properties (`ALAC` vs `AAC`) instead of guessing lossless
  from bitrate; the audio-test layer measures ALAC strictly with native integer samples.
- CAF (`.caf`) playback uses Symphonia's Core Audio Format demuxer (LPCM/ALAC and the
  other supported codecs), and scanning recognises LPCM/ALAC/FLAC/lossy CAF labels with
  duration from LPCM data size or the packet table. RF64/BW64/Wave64 (`.rf64`/`.bw64`/`.w64`,
  including RF64/BW64/W64 magic in `.wav`) playback uses the bounded `decode/wave.rs` reader:
  PCM 16/24/32-bit and IEEE float 32/64, WAVE_FORMAT_EXTENSIBLE channel-mask downmix, and
  frame-accurate seeking.
- Multichannel lossless playback: FLAC/ALAC/WAV positioned layouts (including 5.1),
  WavPack PCM/DSD member sets (first-member `0x0D` WAVE channel mask) and DSF/DSDIFF
  channel layouts are downmixed to stereo by speaker position (`downmix.rs`; LFE
  dropped, centre/rear at `1/√2`); AIFF >3 channels (`Discrete`), multichannel APE,
  DSDIFF layouts without front left/right or with duplicate/context-specific IDs, and
  WavPack sets without an exact usable speaker mask are rejected explicitly instead of
  silently keeping only FL/FR.
- WavPack playback: the 32-byte block headers are scanned once at open (a 1.9 GB
  24-bit/192 kHz album indexes in about 20 ms — the cost tracks the block count,
  not the byte size, so it stays flat as files grow), then each audio block is
  decoded on demand, so memory stays flat and seek is sample-accurate. Output is
  bit-exact against `ffmpeg` on the album in this library, including mid-block
  seeks. 32-bit integer, shifted-int32 and 32-bit float samples are supported. Multichannel
  member sets are decoded in wire order and downmixed through the `0x0D` speaker mask;
  a set without a usable mask is refused rather than truncated. Hybrid `.wvc` correction
  files are not read, so hybrid streams are refused explicitly instead of playing the
  lossy base stream. DSD-in-WavPack is decoded per block (DSD64–1024, block CRC
  gated) and follows the DSD PCM/native/DoP paths above; multichannel DSD sets
  downmix by their exact `0x0D` speaker mask, while raw/native/DoP stays mono/stereo.
- Monkey's Audio (`.ape`) playback: the file is memory-mapped and decoded frame by
  frame (an APE frame is up to 294,912 samples, so a seek decodes to the frame
  boundary and drops the remainder). Bit-exact against `ffmpeg` on all four APE files
  here, including the v3.99 file whose seek table needs clamping to the real frame
  count. Tags and covers come from lofty like every other container.
- True Audio (`.tta`) playback via `oxideav-tta` 0.0.6 (MIT): TTA1 format 1 integer
  16–24-bit mono/stereo, memory-mapped with per-frame decode and frame-aligned seek
  dropping the remainder. Format 2 (password), format 3 (float) and >2 channels are
  rejected explicitly (TTA1 has no channel-layout field). A corrupt seek-table CRC
  still allows linear playback but refuses seeking. The scanner parses the bounded
  TTA1 header/seek geometry, optional ID3v2 prefix and trailing APEv2/ID3v1 tags and
  marks `.tta` lossless; APEv2 covers work like WavPack/APE. Fixtures are deterministic
  synthetic PCM encoded by `ffmpeg` only as a test-fixture oracle (`scripts/audio_test_proto/tta_fixtures.py`).
- Shorten (`.shn`) playback is an in-tree independent v2/v3 integer driver (`decode/shn.rs`, no
  `oxideav-shorten` dependency): filetypes 2=`u8`, 3=`s16hl`, 5=`s16lh`, mono/stereo, memory-mapped
  sequential decode with reference-correct `ZERO` (silence), u8 starting mean 128, DIFF0..3 and
  QLPC (5 fractional bits, v2 offset 32; reference order-0 `mean+1`). Version 0/1, other filetypes,
  >2 channels, nonzero `H_skipbytes`, lossy nonzero `BITSHIFT`, or a missing/malformed leading
  WAV/AIFF `VERBATIM` header are rejected explicitly. Seek is linear from the start (no parsed
  seek table). Scanning validates the header/WAV-AIFF verbatim rate/frame count, reads
  ID3v2/APEv2/ID3v1 tags and APEv2 covers, and marks `.shn` lossless; fixtures are deterministic
  synthetic PCM written by `scripts/audio_test_proto/shn_fixtures.py` and independently checked
  against FFmpeg's decoder during development. See `docs/lossless-format-plan.md` for the Shorten
  API/interop audit and why the external crate is not used.
- CUE virtual tracks: `The Beatles - Abbey Road.cue` (single `FILE`, 17 `INDEX 01`)
  becomes 17 rows whose `path` is `…/The Beatles - Abbey Road.wv#cueN` and whose
  `media_path` is the album; the whole-file row is not listed. Playback seeks to the
  span start and ends at the span end, so track 1 → 2 hands over at 260.533 s exactly
  (measured 4.83 s after a seek to 256 s, i.e. at the cue boundary). Deleting the sheet
  restores the single 47-minute row on the next scan, and a bare `ctl play album.wv`
  queues all 17 spans. The two multi-`FILE` sheets in this library are left alone.
- Native DSD (optional): `dsd_mode=auto|native` detects a PipeWire sink with DSD format,
  switches the card to Pro Audio, sets both adapters to `PortConfig=passthrough`, links a
  `v1vid-dsd` stream, and sends raw DSD_U32_BE. Native is gated by `dsd_max`
  (64/128/256/512/1024, default DSD256): `auto` and `native` share the ceiling, and a
  higher file is played as PCM with a notice instead of trusting a DAC's advertised range —
  this LECITEL advertises DSD512 and only produces noise there. `ctl dsd max <value>` and
  the settings page change it. `ctl dsd convert on` (default off) re-modulates an
  over-limit file down to DSD256 instead of sending it to PCM: the DAC gets a real 1-bit
  stream, labelled 原生 DSD（转换版）and never as native, but the modulator's noise floor is
  measurably worse than PCM at the top octave and the conversion roughly one core on this
  machine. The card
  profile, the sink's `PortConfig` and the default sink are restored when playback ends,
  and the change is journalled in `native-dsd-restore.json` before it is made, so a daemon
  killed mid-switch repairs the card on its next start instead of leaving every
  application on that card silent. A failed attempt falls back to the FIR→PCM reader in
  `auto`. Because software volume is bypassed in native mode, the toolbar slider is
  labelled 硬件音量 and drives the card's ALSA `PCM`/`Master` mixer (`ctl hwvolume` also
  works) and is restored per device when the mixer is opened again; position 0 turns the
  mixer switch off, so it is a real mute rather than just −63.5 dB. For PCM
  bit-perfect/DoP on Linux the hardware control is the selected PipeWire sink itself,
  used only when its flags advertise `HW_VOLUME_CTRL` (ALSA hardware controls and
  Bluetooth AVRCP qualify; HDMI/software-volume sinks do not); the old card-level ALSA
  guess is gone. `PlayerState.volume_control` reports `software`, `hardware` or
  `unavailable`; unavailable outputs stay at unity, disable the volume slider and reject
  `player.volume` instead of silently applying software gain or showing a stale level
  from another device. Hardware levels persist per stable device key in
  `Config.hardware_volumes` and are only restored when that device returns. Output
  changes, default changes and the end of native DSD re-resolve the output and never
  write the previous device; in a wide enough window the label names the sink
  (`硬件音量 · LETECIEL …`). The hardware volume is cached in `PlayerState` and
  `player.state` polls never spawn `pactl`; the cache refreshes on mode/output/native
  transitions and explicit hardware-volume writes (external mixer changes are picked
  up on those transitions). The analog sink disappearing during the native profile
  switch is the same card changing profile, not an unplug, so it no longer pauses
  playback with “输出设备已断开”.
- Symphonia/Opus decode → stereo f32 → polyphase resampler (only when the output rate
  differs) → f32 ring →
  PipeWire F32LE stream (`node.name=v1vid`, `Stream/Output/Audio`).
- 16-band parametric EQ on the PCM path: RBJ biquads (peaking, low/high shelf,
  LP/HP/BP/notch/all-pass) designed at the connected stream rate (so `follow` keeps
  the curve at 44.1/96/192 kHz), preamp, and a -1 dBFS soft limiter. AutoEQ
  `ParametricEQ.txt` files can be imported with `ctl eq import`, including PK/LSC/HSC/
  LPQ/HPQ lines; the built-in preset is `Leteciel MIRA (JM-1)`. Named presets and
  per-band edits are stored in `config.json` and can be driven from `ctl eq`. Each
  band has an `enabled` flag (old presets load as enabled), so a band can be bypassed
  without being removed. Parameter edits glide over 30 ms and structural changes
  (add/remove, type, enable) fade 5 ms out and in, so an edit does not reset the
  filters or click. Any band
  can also be level-dependent: `cut` attenuates the band above its threshold, `boost`
  lifts it below, with ratio, 6 dB soft knee, attack/release, a `range` ceiling and
  stereo linking. Native DSD bypasses software EQ (the hardware filter still applies).
- Volume-dependent loudness compensation: below volume 1.0 the low shelf (130 Hz,
  Q 0.4) and high shelf (10 kHz, Q 0.7) follow the ISO 226:2003 contour difference,
  up to +12 dB bass and +4 dB treble at very low volume. It is a relative curve, not
  an absolute SPL calibration; the settings page has a 0-100% strength slider (or
  `ctl loudness amount 0.5`), which applies on release rather than on every drag
  step. The 40 ms gain
  smoothing keeps volume drags free of zipper noise, and turning it off fades the
  shelves out before bypassing them. `bitperfect` and native DSD bypass it.
- ReplayGain from existing tags (`REPLAYGAIN_TRACK/ALBUM_GAIN` and peak), applied on
  the PCM path before the ring; peak-aware gain prevents positive-gain clipping.
  Modes: `off`, `track`, `album`; native DSD bypasses it.
- EBU R128 scanning (`ctl analyze`, `ctl analyze force`) runs in a background thread,
  computes BS.1770 integrated loudness/sample peak, and stores `lufs`/`lufs_peak`.
  Tracks are grouped by album tags for a merged `album_lufs`; ReplayGain track/album
  modes fall back to scanned loudness. Target is configurable (`-18` or `-23` LUFS)
  and defaults to `-18`.
- Advanced spatial stage (default off): L/R or M/S static channel EQ (up to 16
  bands per side), 2x2 matrix presets, width/balance, IIR bass-mono crossover,
  configurable crossfeed (`off`/`weak`/`strong`/`custom`; the legacy top-level
  `crossfeed` config is migrated once into `spatial` and removed from disk), and
  FIR room correction. `ctl spatial on|off|get|set <file>|ir <file>` and
  `ctl spatial preset list|save|load|delete` manage it; `ctl eq preset bind
  <eq> <spatial|none>` binds an EQ preset to a spatial preset. Signals run
  `EQ -> spatial -> loudness -> volume -> limiter`; bit-perfect, DoP and native
  DSD bypass the whole stage. Named spatial presets are saved in
  `config.json.spatial`.
- FIR room correction loads WAV and AIFF/AIFF-C impulse responses (PCM
  16/24/32-bit or 32/64-bit float; 10 s and 64 MB limits; channel counts above
  16 are rejected). Mono IRs are duplicated to L/R, 2-channel IRs fill the
  direct LL/RR paths, 4-channel IRs map in file order to true-stereo LL/LR/RL/RR
  paths, and other multichannel IRs use only the first two channels with a note
  in `player.spatial.get` (shown by the UI). Convolution is true-stereo
  four-path, two-stage partitioned FFT (`fft-convolver`, head 256 frames, tail
  computed), with dry/wet mix, preamp, pre-delay 0-100 ms and peak
  normalization; the IR is resampled offline to the connected stream rate and
  rebuilt with a crossfade on rate changes. The fixed FIR latency (256 frames
  plus pre-delay) is reported in `PlayerState` and compensated in the displayed
  position; seek/flush clears the convolution history. A missing or malformed
  IR bypasses only the room-correction module, keeps the path/parameters and
  surfaces the error in `player.spatial.get` status.
- Headphone crossfeed (`off`/`weak`/`strong`) now lives in the spatial preset;
  the default is off and native DSD/bit-perfect bypass it.
- Static HRTF binaural (`SpatialPreset.hrtf`) is a SOFA-based headphone stage:
  bundled MIT KEMAR Normal/Large profiles (Gardner & Martin 1995 citation in
  `THIRD_PARTY_NOTICES.md`), two unmodified CC BY 4.0 Meta Sound Sphere 2
  individual listeners (`Meta SS2 A` = MQJ641, `Meta SS2 B` = SSQ718; the SS2
  metadata has no per-subject ethnicity label, so these are not claimed as
  Asian profiles) or a custom `.sofa` path loaded with pure-Rust `sofar`;
  left/right channels drive virtual speakers at ±30° (adjustable 0–90°,
  elevation −40–+40°) with mix/preamp. It sits before FIR room correction,
  bypasses crossfeed while active, and adds 256 frames latency (total latency is
  FIR + HRTF and is reported/compensated like FIR). SADIE II is not bundled because
  its embedded SOFA license says non-commercial; custom SOFA files remain the
  user's responsibility. `ctl spatial hrtf [kemar_normal|kemar_large|meta_ss2_a|meta_ss2_b|custom <file.sofa>]`
  loads one; a malformed/missing file reports `hrtf_error` and bypasses HRTF.
- The `空间` section of `均衡` is the layered spatial editor: a simple view with the
  Spatial Enhancement, HRTF 双耳 and Room Correction cards (module switches,
  width/balance, bass mono, crossfeed presets, KEMAR/Meta SS2/custom SOFA profile,
  SOFA path
  field with explicit Import, mix/preamp, metadata/citation, source label and a
  small normalized four-path HRTF frequency-response preview, errors and a small
  normalized IR frequency-response preview) and an advanced view adding channel
  mode, matrix presets (直通/交换/单声道/自定义) with a 2×2 numeric coefficient
  panel, dual L/R or M/S curves with static per-channel band editing, custom
  crossfeed parameters, HRTF virtual-speaker angle/elevation, and IR channel
  mode/pre-delay/normalize/reload/clear. A preset card loads saved spatial presets
  and saves/renames/deletes them asynchronously (the IR path and HRTF config
  travel with the preset; a save-as/rename does not rewrite existing EQ bindings)
  and keeps session-only A/B snapshots (copy current draft to B, preview-only
  switch). Sliders preview for 60 ms and commit on release/leave; undo/redo keep
  32 drafts per session; IR/HRTF import is asynchronous and a failure keeps the
  previous working configuration. The settings page also has a 空间处理 switch and
  an 打开空间编辑 button. On the 参数均衡 section, the preset area has a 空间绑定
  picker (无绑定 / saved spatial presets / missing marker); the binding is stored
  when the EQ preset is saved, and loading that EQ preset applies its bound spatial
  preset asynchronously (a stale binding keeps the current spatial config and
  shows a warning).
- Tabs are `播放` / `曲库` / `均衡` / `设备`, plus `设置`; `均衡` hides below 980 px and
  the settings page keeps an entry to it. The `播放` page shows a 150px cover,
  title/artist/album, an **add to playlist** button and a scrolling lyric panel; the
  active line is pinned to the middle without measuring row heights, and the wheel
  browses ahead for 3s before the panel follows playback again.
- `曲库` is a cover wall: albums are grouped by album tag, ordered largest first, and
  packed by weighted recursive bisection (weight = √track count, capped). The top bar's
  `分组` switch (wall only) flips the emphasis between album and artist; tiles stay one
  per album, so only the two labels (album/artist swapped) and the order change, and
  artist mode keeps one artist's albums adjacent instead of merging them. Hovering a
  tile keeps it lit and dims the rest with a flat 0.36 scrim (no blur); with no tile
  under the pointer (a floating bar, the search panel, outside the wall) the whole wall
  stays dimmed instead of flashing back to full brightness. The settings page's
  「封面墙效果」 can also tint the dimmed tiles with each cover's own accent (着色) or
  swap them for a duotone accent→white/black ramp (双色); both are off by default. Tiles are
  edge-to-edge, keep a fixed average size as the window grows, and the wall wraps
  horizontally always and vertically when it is taller than the pane. Drag or wheel pans
  it; a click (movement under 6px) opens the album page, which lists tracks with a play
  button per row. Right-clicking a tile opens a floating album info card with the album
  name, vocal/instrumental/unknown song counts and an audio-quality histogram (long
  content scrolls inside the card); it flips/clamps inside the pane, and scrolling,
  dragging, leaving the wall, opening bars/search/drawer or changing album/filter/view
  dismisses it. Thumbnails keep the cover's aspect ratio, fit in 480px and are
  stored as JPEGs under `~/.cache/v1vid/thumbs-v2/`; the playing album gets an accent
  border. The player and album pages show these thumbnails instead of the full cover.
- `均衡` has two in-page sections (`参数均衡` / `空间`, remembered as
  `ui.json.eq_section`). The equalizer section is a form page for the current preset:
  enable/disable, preset picker, flat and
  refresh, a response curve with a 1-2-5 frequency grid, the ISO 226 60-vs-80 phon
  reference and the compensation the loudness stage is applying at the current volume,
  then a 16-band list with per-band ON/OFF. The selected band has buttons for the eight
  RBJ types (gain hides for LP/HP/BP/notch/all-pass), frequency/gain/Q sliders and an
  optional dynamic stage (Cut/Boost, threshold, ratio, range, attack, release and
  auto/manual detect Q). SOLO auditions one band without saving it, bands can be added
  (in frequency order, taking the selected band's type and Q) or removed (one must
  remain), and the toolbar saves/renames/deletes named
  presets and imports AutoEQ text. A/B keeps two drafts in memory; switching only
  previews the target. Every band has a dot on the curve. A left press on empty plot
  adds a band at the pointer and drags it; a press on a dot selects it and drags it, so
  the band follows the pointer exactly. The wheel over a dot adjusts Q, Shift+wheel
  adjusts gain, and the arrow keys nudge the selected band (left/right by a twelfth of an
  octave, up/down by 0.5 dB; a held key is one undo step). Esc cancels a press that is
  still held. The wheel zooms around the cursor, middle-button drag pans, and the toolbar
  reset button returns to 20 Hz–20 kHz. The range above the plot shows the visible span,
  and the readout in the plot corner shows the frequency and gain under the pointer. A
  grey area behind the curves is the track's static average spectrum
  (sampled 8–24 four-second windows, at most 96 s decoded, reduced to 1/24-octave bands
  and normalized to its loudest band); it uses its own vertical scale, is cached in
  daemon memory, and has a `频谱` toggle by the refresh button. While it analyses, the
  page says so; a silent or very short track shows no grey area. The curve is drawn at
  the live output rate; slider moves preview the draft every 60 ms, releasing writes
  `config.json`, and undo/redo keep 32 steps in memory for the UI session. Loading a
  preset or Flat turns EQ on, matching `ctl eq`; the page says when the stage is off.
- Top and bottom chrome float over the wall and only appear while the pointer rests on
  the matching edge. The top bar is a wordmark, text tabs (the current page carries a
  2px accent underline; the wordmark and the `曲库` tab both return to the wall) and a
  right-aligned action cluster with the track/album counts. The tail shows a warning or
  error — a lost sink, a rejected write, a failed scan — in place of the counts, and
  routine confirmations stay out of the bar. A mini-search overlay filters
  album/artist/title live and opens matches with “在曲库中查看”; opening an album with a
  query still active highlights the tracks that match on their own and scrolls to the
  first one. The bottom bar hosts
  progress, transport, loop/crossfade/DSD/EQ/ReplayGain/crossfeed toggles and
  PCM volume.
- Queue drawer (fixed 340px, animated slide) with two tabs: the live queue (click to
  jump) and playlists. It can save the current queue as a playlist, create/delete
  playlists, open one, play from a row and remove items.
- Playlists are stored in SQLite (`playlists` / `playlist_items`). A song appears at most
  once per playlist; entries keep their stored position, and missing files are skipped
  when playing. `我的喜欢` is seeded once and stays deleted if removed. The playing
  track can be added to any playlist from the `播放` page.
- The last active tab and the EQ page section are persisted in
  `~/.local/share/v1vid/ui.json` (`view`, `eq_section`). The `设置` page holds the
  general options:
  - cold-start page (`default_view`: follow the last tab, or a fixed `播放` / `曲库` /
    `均衡` / `设备` / `设置` / `关于`);
  - wheel direction (`natural_scroll`: traditional or natural/reversed for the cover
    wall and lyric browsing; list scrolling keeps following the system setting);
  - UI font family (`font_family`): the system default or any family reported by
    `fc-list`, narrowed with a search box. The first 24 matches are listed with each
    family name rendered in that family, so the result list doubles as a preview; a
    family without Latin glyphs shows tofu for its own name, which is the honest
    coverage signal (the missing glyphs are a font/system limitation, not the app's);
  - text scale (`text_scale`: `小` 90% / `标准` 100% / `大` 115%): every text size in
    the main window comes from `crates/v1vid-ui/src/typography.rs` and scales
    immediately; the lyric overlay uses the same base sizes;
  - UI theme (`ui_theme`): a file under `<data>/themes/<name>.json` can own the
    palette (`source`: `theme` / `cover` / `desktop`) and the surface alphas
    (panel, frost, wall scrim). The default has no file and keeps following the
    cover. `assets/themes/midnight.json` is a complete example that the unit
    tests parse; copy it into `themes/` and pick it under 设置 → 主题. Every
    field is listed in `docs/ui-theme.md`. Selecting a theme does not change
    scene shaders, the `壁纸` tab's clear surface, or the wallpaper input
    region; its bars and panels are themed like other pages;
  - watermark (`watermark`): a text or image mark on the window background,
    with opacity, size, angle, spacing, single/repeat, grouping, anchor and an
    optional colour; image width is a fraction of the window. Grouping is
    opt-in: with it on, `;` separates text or image alternatives (quote an item
    to keep a semicolon, full-width `；` and Windows backslashes stay literal);
    with it off the value is used exactly as typed. It is drawn on `播放`, the
    album detail page and the form pages (also in wallpaper mode), but not on
    the wall, the stage or the `壁纸` tab; the wallpaper input region is
    untouched;
  - display mode (`window_mode`): `窗口` is a normal toplevel (default); on
    Linux `壁纸层` renders the same main window into a layer-shell **bottom** surface
    (namespace `v1vid`, `exclusive_zone = -1`, on-demand keyboard focus) that
    fills the whole output behind normal windows and behind the bar/dock.
    Switching restarts the UI only; the lyric overlay keeps its own setting.
    In niri the surface is covered by tiled windows and is interactive only
    where it is visible. Lyrics on the `background` layer sit below it; use the
    overlay layer when both should be visible.
    On Windows the same mode parents an iced window behind the desktop icons
    through Explorer's undocumented `WorkerW` layer; it is experimental, covers
    the primary monitor, and forwards mouse input only over the toolbar strip.
    A vendored `iced_wgpu` patch enables DirectComposition, so the window has
    per-pixel alpha and the theme's translucent background shows the live
    desktop wallpaper when frost is off. See `docs/windows-wallpaper.md` for the
    24H2 differences, the fallback environment variables and the limits.
    In wallpaper mode the toolbar has a `壁纸` tab between `设备` and `设置`.
    Selecting it hides everything except the toolbar and makes the surface
    transparent, so another program's wallpaper shows through; selecting any
    other tab restores the UI. Only the toolbar strip takes input while
    disguised, so the desktop stays clickable. It is an ordinary page, so the
    cold-start page setting can choose it (the UI then starts disguised).
    Because the surface fills the output, a top inset (`ui.json.safe_inset`,
    default 48px) keeps the top bar,
    settings/device forms, album detail, search panel and queue drawer clear of
    the compositor bar; normal window mode uses no inset.
  Changing the font family applies at once to the main window and the lyric
  overlay: every text widget reads the chosen family when it is built, and the
  overlay picks the change up on its next poll.
- The `设备` tab shows USB identity, firmware,
  sample rate, filter, output, DAC class, HVC, LED, vendor volume and balance
  when a LETECIEL DAC is detected. Hardware writes for filter / output / DAC
  class / HVC / LED and left/right balance are allowed only while playback is
  stopped and are read back immediately; the vendor numeric volume remains
  read-only to avoid fighting the ALSA/DSD volume control.
- Output selection: `设备` lists PipeWire sinks with description, default marker,
  virtual/real state and DSD capability; ★ marks the preferred sink. Selecting one
  sets the **system default sink**, remembers it as the preferred sink and asks the
  player to reconnect its PCM stream; virtual sinks are rejected. `ctl output`,
  `ctl output set <sink>`, `ctl output preferred` and `ctl output preferred off`
  expose the same actions.
  A PipeWire registry monitor watches `Audio/Sink` globals and the system default:
  the preferred sink is claimed at daemon start, when it appears, and when the
  current default disappears or becomes virtual; a working default chosen by
  another application is respected. A claim is confirmed on the next tick: if
  something else immediately kept the default (Sunshine's virtual sink rewrites
  it after every `pactl set-default-sink`), v1vid stops claiming until that
  default changes instead of re-claiming once per second. If the sink carrying audio disappears,
  playback pauses and the window shows a notice; once the preferred sink is back
  the notice becomes `首选输出已恢复…（按播放继续）` but playback stays paused.
  Verified live: startup claimed the DAC from the built-in Speaker; an external
  default change was not fought; plugging the DAC back while playing on the
  Speaker moved the sink-input back (62 → 2242); a card removal paused with
  `输出设备已断开`, then the recovery hint appeared without auto-resume.
- Play / pause / resume / stop, volume, seek, previous/next.
- Queue playback, loop off/all/one (off stops after the current track), draggable
  progress slider.
- Gapless playback: the next track is appended to the same ring without flushing.
  The ring is filled to 3 s at the actual stream rate, so a decoder that reaches
  end-of-file early cannot strand tens of seconds of unplayed audio.
- FLAC files whose STREAMINFO declares a few frames more than the file contains
  (`symphonia` logs "expected N frames but only read M") now end cleanly instead of
  skipping to the next track. Verified with `告白气球` (3:35): before the fix it cut
  at about 3:08, now it plays to 215.0 s; loop `all` advances and loop `off` stops.
- Linear crossfade (0 / 2s / 5s via UI and CLI, arbitrary ms via `ctl crossfade`),
  implemented by holding the outgoing tail and mixing it with the incoming head.
- LRC sidecar parsing, encoding detection, `ctl lyric`. Same-timestamp rows group into
  one line (a word-timed row wins, otherwise the first row); remaining rows become
  translations, so a bilingual/trilingual local LRC no longer produces zero-duration
  duplicate lines. Language-tagged sidecars (`song.zh.lrc`/`song.en.lrc`/`song.ja.lrc`/
  `song.trans.lrc`/`song.tlyric.lrc`) merge with the base `.lrc`/`.ttml` sidecar by role;
  online `trans` tracks align by order with a 500 ms timestamp tolerance (repeated chorus
  lines pair in order, `//` placeholders skip). `LyricLine.translations` keeps text,
  script language and source; the legacy single `translation` field remains for old
  caches and clients. UI/overlay/lite show one selected translation (system locale first,
  then zh→en→ja→ko, skipping the primary language) under the original; the stage accepts
  a `translation` text bind. Local lyric completion through the external `lyrics-lrc-rs`
  command is documented as a contingency plan in `docs/local-lyrics-fixup-plan.md`
  (not yet implemented in Tools); it is expected to gate inventory/start/worker on the
  existing vocal classification (`track_vocal`, only `VocalClass::Vocal`; unknown and
  instrumental tracks are not generated).
- TTML/AMLL sidecars (`.ttml` preferred over `.lrc`): `hh:mm:ss.mmm`/offset timings,
  timed word spans (fed into `LyricLine.words`), `ttm:role="x-translation"` inline
  translations with `xml:lang`, separate translation `<p>` elements; `x-bg` and `x-roman`
  are excluded from the primary line. Embedded lyrics support multiple ID3v2 `USLT`
  frames (per-frame language and description) and TTML in tags; the track's `language`
  tag or a non-translation description picks the primary track and the others are
  aligned as translations. Locale preference format: `zh`, `ja`, `ko`, `en`, other.
- Online lyric lookup via `api.vkeys.cn` with title/artist/album matching and a
  local cache; after that, AMLL Hub (`GET /v1/lyrics/search`, 10 s timeout,
  artist-filter then title-only fallback) is tried as a second built-in source.
  Search metadata supplies platform IDs; the stable TTML is fetched directly from
  the public [AMLL TTML DB](https://github.com/amll-dev/amll-ttml-db) raw repository
  (`ncm-lyrics`/`qq-lyrics`/`am-lyrics`/`spotify-lyrics/{id}.ttml`, NCM first), with
  Hub `/v1/lyrics/get` as fallback, then parsed as TTML (word timing + `x-translation`
  multilingual lines), before the optional Meting fallback. The desktop lyric overlay can sit on the `overlay` or
  `background` layer (`ctl lyrics overlay|background`). Tracks classified as
  instrumental (including active album references inheriting the keeper verdict)
  keep local/cached lyrics but skip online requests; reclassification resumes
  fetching. `lyrics.lookup` is state-aware (`found`/`pending`/`missing`/
  `instrumental`/`invalid_reference`, `lyrics.get` remains legacy); UI, overlay
  and lite stop IPC retries on terminal states and only poll while pending (1 s
  throttle). The main UI re-queries the current track after reclassification;
  overlay/lite pick the change up on the next track.
- The PipeWire process callback pins itself to the kernel's isolated CPUs
  (`/sys/devices/system/cpu/isolated`) on its first run, when any are configured.
- iced_exwlshell overlay: bottom-anchored, transparent, `events_transparent: true`.
- Tray `ksni` registration; supervisor spawns/kills UI and lyrics; clean `ctl quit`.

## Prototype / not yet wired

- Audio-test and safe library downsampling remain a read-only A1 prototype: P0/P2 prototype
  benches, the P3 read-only logic layer, the A1 Rust evidence core and read-only task/IPC/CLI
  live in `v1vid-core::audio_test` + `engine/handlers/audio_test.rs` + `ctl audio-test`
  (strict FLAC including 16/24/32-bit integer samples and a bounded optional leading
  ID3v2 tag, strict ALAC MP4/M4A 16/24-bit 1–8 channels with packet/declared-count checks
  and sequential spans, strict CAF LPCM 16/24/32-bit integer and float32/64 little/big
  endian, CAF ALAC low-level decoding, and lossy CAF AAC/MP3/Opus (ESDS/AudioSpecificConfig,
  OpusHead/layout fallback, pakt priming/remainder/valid-frame and per-packet frame checks,
  low-level codecs, sequential spans, multichannel Opus downmix) with bounded
  chunk/pakt/chan/kuki validation,
  WAV/RF64/BW64/Wave64 + `WAVE_FORMAT_EXTENSIBLE` integer 16/24/32-bit
  and IEEE float32/64 1–8 channels, AIFF/AIFF-C big/little-endian integer 16/24/32-bit
  and fl32/fl64 1–8 channels; multichannel lossless evidence is per source channel and
  never downmixed, lossless 16/24/32-bit integer (including shifted/large-int32 profiles)
  and 32-bit float 1–8-channel WavPack member sets with `0x0D` channel-info validation,
  strict DSD WavPack 1–8 channels (DSD64–1024 `0x0E` stored/fast/high, per-block CRC,
  per-channel bitstream validation, exact bit spans, `DsdCompression::WavPack`, no
  spectral inference), and 16/24-bit
  mono/stereo APE (lossless sample-rate whitelist includes
  352.8/384/705.6/768 kHz; FLAC is capped at 655350 Hz so FLAC covers 352.8/384, while
  WAV/RF64/Wave64/AIFF/WavPack/APE/TTA/SHN cover all four; lossy stays ≤192 kHz and high-rate evidence
  algorithm updates remain pending), strict TTA (TTA1 format 1, 16–24-bit, 1–6 channels per-channel,
  bounded header/seek-table/frame CRC32 validation, optional ID3v2 and trailing APEv2/ID3v1 tags,
  frame-aligned `SeekSpan`/quick and FullFile full-frame verification, no container checksum),
  strict SHN (independent v2/v3 integer driver, U8/S16HL/S16LH, mono/stereo, WAV/AIFF verbatim
  header rate/declared-frame validation, bounded commands/verbatim, `FullFile` frame-count/QUIT
  verification, sequential `SeekSpan`/quick, u8 centered by 128 for evidence, lossy/skipbytes/
  unsupported shapes rejected), native DSD read-only bitstream support for
  DSF/DSDIFF raw/DST (DSD64–1024; DSF channel types 1–7 up to 6 channels, raw DSDIFF
  1–8 channels, DST 1–6 channels; exact 1-bit spans, DST via low-level decoder with
  failures rejected, `DsdObservation` with `spectral_analysis=false` and per-channel
  bitstream validation with no spectral inference; UI shows `WavPack 无损压缩` and notes
  per-block CRC rather than a whole-file container checksum), and read-only lossy comparison for MP3/AAC/Opus including CAF (`lossy=true`, decoded float
  output, no claim of original lossless bit depth/rate, sequential exact spans; Opus
  mapping family 1 3–8 channels is downmixed to stereo with the playback Vorbis-surround
  coefficients and marked `downmixed_from_channels`); explicit
  `FullFile`/`SeekSpan` CUE span modes; shared trailing APEv2/ID3v1 validation; file identity, CUE/reference source
  resolution, bounded cancel/limit helpers, two-pass streaming
  split spectral evidence in `spectrum.rs`/`evidence.rs`, bounded core-counted parallel
  `AudioTestJob` worker pool (largest-first, single-flight media/span cache, ordered report)
  with `paths`/`high_rate`/`library` scopes, one paginated complete report, report-level search/
  category/declared-quality filters and max-cliff/declared-rate sorting applied before
  pagination (`matched` + echoed `query`), stale report/job rejection, cancellation and
  two-way mutual exclusion with other background jobs), with
  malformed fixtures, an `audio_test` fuzz corpus and long-file stress/alignment scripts under
  `scripts/audio_test_proto/` and results in `docs/audio-test-prototype-results.md`. A small P1 pilot on 3
  independent user-authorized model-generated groups found 1/3 false-positive
  `suspected_upsample` and 0/2 derived 48→96 kHz source matches; an anonymous 40-group
  local-library observation pilot (37 wideband, 3 insufficient, 0 suspected, 0 targets,
  unknown provenance) has no positive ground truth, and a user-provided confirmed
  upsampled real 192 kHz album (13 tracks, one release cluster) was missed 0/13 by the
  frozen P0 analyzer. The cliff-first v2 prototype (`analyze_v2.py`) now separates
  steep cliffs, mirror images and fixed conversion tones instead of judging HF
  presence: v2 bench 7/7, model direct 48k 3/3 negative, derived 48→96 2/2 suspected,
  local 40 groups 37 wideband + 3 bandlimited; the confirmed album is 13/13 via fixed
  48/72 kHz tones but has no qualifying average-spectrum cliff. The A1 Rust core now
  computes split evidence (`band_limit_cliffs`, `mirror_images`, `fixed_conversion_tones`,
  `ultrasonic_content`, `insufficient`) over `StrictReader` with bounded two-pass streaming
  and no production classification/targets; `a1_align.py` matched 7/7 synthetic fixtures
  (plus two authorized spot-check files with 0 mismatches), and long-file stress held
  memory/cancel bounds. A1 now also exposes `library.audio_test.{analyze,status,result,detail,
  cancel}` and `ctl audio-test` with read-only full mode, paths/high_rate/library scopes,
  50-entry pages, per-entry errors and stale report/job invalidation. The fifth Tools
  sub-tab `音频测试` (`ToolsTab::AudioTest`) adds explicit current-track/high-rate/library
  starts, status polling, job-id cancellation, paginated text evidence, old-daemon and
  stale-report handling, `calibrated=false` warnings, and a bounded 256-point peak-hold
  spectrum curve chart with left/right/overlay channel switching and cliff/tone markers,
  plus searchable multi-path/album-range pickers that start explicit `scope=paths` jobs and
  a full/quick mode toggle (quick samples at most 12 × 4 s ranges with coverage/range/silence
  metadata and `complete=false`; quick FLAC/WavPack/APE/TTA use span seeks, with FLAC skipping
  whole-file MD5 and TTA/WavPack/APE checking only covered-frame/block CRCs; SHN and ALAC decode
  sequentially from the start to the span end without a full-stream checksum; WAV/RF64/Wave64/AIFF seek directly;
  lossy formats decode sequentially to keep codec state exact and stop at
  the span end; lossy quick mode decodes one first-to-last sampled-range envelope and
  collects only sampled ranges in memory before the equivalent RMS/PSD passes; DSD quick
  mode only validates covered bitstream ranges and emits no spectral evidence).
  Unsupported container/codec/rate/format entries are reported as skipped rather than errors
  and show a Chinese skip reason; tab entry and job completion refresh the library snapshot.
  A3–A5 trial/write UI, DB writes,
  encoder/replacement path, production classification/targets and threshold calibration
  remain disabled; playback `decode::Reader`, `player.spectrum` and `slim` are unchanged.
  See `docs/audio-test-plan.md` and `docs/audio-test-risks-and-tests.md`.

## Known limitations / next steps

- UI themes cover the palette and the panel/frost/wall alphas; glass button
  state alphas, per-widget style matrices and per-role typography sizes are not
  in the file yet. The lyric overlay keeps its fixed white palette and follows
  only the font family and text scale. `重新扫描` reloads a theme file; there is
  no filesystem watcher, and no export/import command — a theme is a file and
  the watermark is one object in `ui.json` (see `docs/ui-theme.md`).
- Output routing is global: selecting a sink calls `pactl set-default-sink`, so it
  affects every application, not just v1vid. There is no per-app pinned target yet.
- Recovery never auto-resumes: the preferred sink is made the default again and
  the notice becomes a "press play" hint, but the transport stays paused.
- Preferred claiming is event-based (startup, appearance, broken default), not
  continuously enforced: if another application changes the system default while
  the preferred sink stays plugged in, v1vid follows that choice. A claim that
  another policy undoes is not repeated until that default changes, so two
  applications cannot end up switching the default every second.
- If no real sink remains, a virtual/null sink can still become the system default;
  manual selection refuses virtual sinks, but automatic fallback to one is not
  intercepted (playback is already paused by the loss notice).
- Native DSD ignores an output change until the DSD stream ends; switching sinks while
  native DSD is active changes the system default but not the live DSD link, and the
  monitor neither claims the preferred sink nor rewrites the DSD link while DSD runs.
- Crossfade start uses the track's duration metadata; unusual VBR duration metadata can
  shift or shorten the fade.
- Manual next/previous is an immediate flush, not a crossfade.
- Cover palette is computed in memory per cover; the accent/contrast cannot be
  overridden manually. The frosted backdrop and wall thumbnails are cached on disk but
  never pruned, so they grow with the library.
- The wall groups by album name only (album artist is not part of the key), so two
  different albums with the same name merge; a single artist name is shown per tile,
  otherwise `群星`. Layout is recomputed from the full track list per frame and there is
  no virtualisation for very large libraries.
- Playlists: the UI can create, delete, open, play and remove items, but it does not
  expose playlist rename (`playlist.rename` exists over IPC) or item reordering, and a
  delete happens immediately with no confirmation.
- Search in the UI is a case-insensitive local filter over the loaded track list; the
  DB also exposes a `LIKE` search (`library.search`) that matches title, artist, album,
  file path and CUE media path; the UI filters its loaded tracks locally with the same
  fields. No
  FTS5 or pinyin matching yet.
- The wall's order is fixed (largest first; artist mode orders artists by total track
  count with their albums adjacent), with no date/genre sort and no list view; the album
  page is the only per-album view.
- PCM resampling uses an own rational polyphase FIR (one SIMD dot product per output
  frame, exact phase table); it replaced rubato, which cost 27% of a core on every track
  at every rate and now measures 0.2%. The DSD→PCM path still uses its final linear
  176.4→48 kHz stage.
- MPRIS, media keys, tray menu refresh polish.
- Crossfeed is a simplified delay/low-pass design, not a full bs2b implementation;
  it is bypassed in native DSD mode.
- ReplayGain tags take priority; `ctl analyze` fills missing loudness with EBU R128.
  Album LUFS merges per-track 400ms blocks, so windows crossing track boundaries are
  approximated. Native DSD bypasses ReplayGain. Analysis is CPU-heavy and currently
  scans one file at a time.
- EQ is PCM-only: native DSD bypasses it. Dynamic thresholds are absolute band-RMS
  dBFS (they do not follow program loudness yet), detect Q defaults to
  `min(band.q, 1.0)`, and the dynamic stage always uses a bell shape regardless of the
  band's static type. Dynamic boost needs preamp headroom: `auto_preamp` accounts for
  it on import, but hand-written presets must set `preamp_db` themselves. Static edits
  glide for 30 ms and structural changes fade 5 ms out/in, so the editor no longer
  clicks. The UI edits types, gain/frequency/Q, per-band enable, dynamic parameters,
  presets (save-as/rename/delete), solo and A/B; parameter values are still set with
  sliders (the exact value is shown next to each one), and the CLI remains available
  (`ctl eq band/dyn/preset`, `ctl eq import`). Solo is a runtime preview only and is
  released when the page is left; A/B switches are also not written to `config.json`
  until an edit is committed. The grey spectrum is a sampled static
  average, not a real-time analyser: it takes 8–24 four-second windows (at most 96 s of
  audio), is cached in daemon memory only, and is recomputed after a restart. Silent
  windows are skipped, so a quiet track may have a shorter coverage than its duration.
- Loudness compensation is relative to the software volume, not calibrated to an
  absolute SPL, and the ISO 226 pure-tone contours only approximate music. It boosts
  below 1.0, so the default volume already gets a small lift; `ctl loudness amount`
  scales it. It is bypassed in `bitperfect` and native DSD.
- DSD is converted to PCM in `pcm` mode; native DSD is optional. Native mode is
  exclusive: no PCM mixing, no crossfade, and software volume is not applied. The
  toolbar's 硬件音量 slider uses the card's ALSA `PCM`/`Master` mixer when the card exposes
  one; otherwise it shows 无硬件音量 (slider disabled, output at unity) and the DAC knob
  remains the volume control. If the mixer has no playback switch, position 0 can only
  reach its minimum dB (often around −63 dB), not silence. It relies on PipeWire/WirePlumber
  accepting `PortConfig` passthrough and on `pactl`/`pw-cli`/`pw-link`; failure falls
  back to PCM in `auto` (a file above `dsd_max` never enters the passthrough path at
  all). Three forms are reported: native passthrough, native with a down-converted rate
  (`converted`, opt-in, see above), and PCM. The Pro
  Audio profile and the `passthrough` node are card-wide:
  if a build is killed while they are active the whole card plays nothing for every
  application (the toolbar still shows levels). The next v1vid start repairs it from the
  journal; otherwise `pactl set-card-profile <card> output:analog-stereo` or a re-plug
  restores the normal profile.
- DSD decoding is cheap now: the wide decimation stage is a 4th-order integer CIC and the
  remaining FIRs run at 352.8 kHz through an AVX2+FMA/NEON dot product (scalar on other
  targets); complete factor-bit CIC groups use precomputed per-byte tables with a
  bit-identical per-bit fallback for partial tails. Measured 6% of a core per channel
  for DSD512 (it was 47%), and the 44.1 kHz
  resampler is 0.2% (it was rubato at 27%). End to end a DSD512 PCM track costs ~27% of a
  core where it used to saturate one, and a 44.1 kHz FLAC 4% where it was 24%.
  `v1vid-core` is still built with `opt-level = 3` in the dev profile so debug playback
  keeps up.
- Bit-perfect uses hardware volume only when the selected output exposes it: on Linux
  that means the PipeWire sink advertises `HW_VOLUME_CTRL` (ALSA hardware controls and
  Bluetooth AVRCP; native DSD uses the ALSA card mixer), and Windows uses the endpoint
  volume. Sinks with only software volume (virtual outputs, HDMI with software volume
  only) report `volume_control: unavailable`, stay at unity and disable the slider in
  that mode; crossfade is skipped because mixing would alter the samples. A rate change
  flushes the ring, so consecutive tracks at different rates are not gapless.
- DST decoding is an MIT-licensed port, but MIT grants copyright permissions only.
  DST is part of MPEG-4 Audio; no patent licence is claimed, and whether one is
  needed has not been assessed.
- AAC decoding uses `fdk-aac-rs`, a pure-Rust port of Fraunhofer FDK-AAC; its upstream
  license/patent terms apply. MP4 AAC channel metadata from the container can be wrong
  (xHE-AAC often reports a placeholder count); the decoder's stream info is authoritative.
- WMA decoding, and an *exclusive* bit-perfect path: PipeWire stays in the chain, so
  `bitperfect` means "no resampling and no DSP inside v1vid", not a DMA link around
  the sound server. `follow`/`bitperfect` force the PipeWire graph to the track rate;
  the switch is system-wide (other apps are resampled to it), costs one short gap per
  rate change, and falls back to the sink's own rate when it cannot follow.
- CUE limits: only single-`FILE` sheets are expanded; a span boundary costs one decoder
  seek (free for WavPack, ~0.5 s for APE because a frame is 6.7 s long); a `.dsf` sheet
  keeps playing as one file; loudness is measured per media file, not per span.
  Each span re-opens the media, but the WavPack block index is cached by file identity,
  so only the first span of an album pays the scan (measured 43 ms → 12 ms per track
  change over 17 spans of the 1.9 GB Abbey Road file).
- Mapped files (`.wv`, `.ape`) are guarded against a file that shrinks under playback:
  reads re-check the length and return `file shrank while playing` instead of faulting.
  An in-place truncation in the microseconds between that check and the read can still
  raise `SIGBUS`, which a `panic = "abort"` binary cannot catch. A rename over the path
  is safe and keeps playing, because the mapping holds the old inode.
- QRC/YRC/KRC lyric formats (TTML/AMLL timed words and translations are supported).
- GNOME/Mutter fallback for the lyrics overlay.
- `all` in-process mode.
- Multi-output/multi-monitor lyric surfaces.
