# Design decisions

## Decisions locked so far

- **Pure Rust**: no C++/Qt, no Java/Python in the product.
- **UI**: iced 0.14 + `iced_exwlshell` 0.21.4 (the maintained successor of
  `iced_layershell`; 0.19.1 currently fails to compile against the newest
  `winit-core`). The main shell is transparent and tinted from the current cover
  (or the selected `ui_theme`);
  the cover wall, the frosted backdrop, the per-cover accent and the floating bars
  are drawn in-app (see `crates/v1vid-ui/src/{wall,frost,palette,glass,canvas,ui_theme,watermark}.rs`).
- **Audio output**: `pipewire` 0.10 directly, f32 stereo. Three quality modes:
  `fixed48` (everything resampled to 48 kHz), `follow` (the stream and the PipeWire
  graph follow the track's own rate so nothing is resampled) and `bitperfect`
  (`follow` plus bypassing software volume, EQ, spatial processing, loudness
  compensation, crossfeed, ReplayGain and crossfade; volume moves to the DAC's
  hardware mixer).
- **EQ**: 16 bands of RBJ biquads from the `biquad` crate, designed at the connected
  stream rate, plus an optional level-dependent stage per band. Dynamic cut/boost
  uses an original TPT SVF detector/apply pair, so a band ducks above its threshold
  or lifts below it without redesigning coefficients. No look-ahead, no EasyEffects
  import yet, and PCM only: native DSD bypasses it. Parameter-EQ bands are
  stereo-linked; per-channel L/R and Mid/Side static equalisation lives in the
  spatial stage below.
- **Spatial processing**: an optional stage after EQ and before loudness
  compensation (`EQ -> spatial -> loudness -> volume -> limiter`): 2x2 matrix
  presets, mutually exclusive L/R or Mid/Side static channel EQ, width/balance,
  IIR bass mono, configurable crossfeed, optional static SOFA HRTF binaural
  (bundled MIT KEMAR Normal/Large, CC BY 4.0 Meta SS2 A/B, or a custom
  `.sofa` path; virtual stereo
  speakers at ±30°, mix/preamp, crossfeed bypassed while active) and FIR
  room-correction convolution with dry/wet, preamp, pre-delay, peak normalization
  and latency-compensated position.
  Named spatial presets and optional EQ-preset binding live in `config.json.spatial`;
  bit-perfect, DoP and native DSD bypass the stage. Details are in the feature
  section and `docs/eq-spatial-plan.md`.
- **Loudness compensation**: an optional volume-dependent bass/treble lift derived
  from the ISO 226:2003 equal-loudness contours. It only boosts as the software
  volume goes down (1.0 is neutral), uses a 130 Hz low shelf and a 10 kHz high
  shelf, and bypasses itself in `bitperfect` and native DSD. It is relative, not
  an SPL-calibrated loudness control: `ctl loudness amount` scales the whole curve.
- **Decode**: Symphonia 0.6 for common containers; native Opus via `rusty-opus`
  (Ogg demux by Symphonia); AAC-LC/HE-AAC/xHE-AAC via `fdk-aac-rs` (MP4 demux by
  Symphonia); WavPack via `oxideav-wavpack` (header-scanned block index, per-block
  decode, `.wvc` correction files ignored, DSD payloads rejected); Monkey's Audio
  via `oxideav-ape` (whole-file mmap + frame decode, bit-exact against the reference);
  native DSF/DSD64/128/256/512/1024 and DSDIFF (`.dff`, uncompressed) via a multi-stage FIR PCM
  converter. WMA remains later work.
- **CUE sheets**: a single-`FILE` sheet with two or more `INDEX 01` offsets turns the
  whole-file album into virtual tracks (one row per span, tags from the sheet). The
  underlying file stops being listed on its own; multi-`FILE` "tracks+.cue" rips are
  left as individual files.
- **DSD output**: `dsd_mode = auto|pcm|native|dop` (default `auto`). `auto` tries
  native PipeWire DSD passthrough and falls back to the FIR→PCM path. Native mode
  temporarily switches the DAC to Pro Audio, creates a DSD passthrough stream, and
  restores the previous profile/default sink afterwards. `dop` is the explicit
  Windows opt-in: DSD64/128 are packed into 176.4/352.8 kHz 24-bit PCM for DACs that
  understand DoP markers; unsupported rates fall back to PCM.
- **Tags**: lofty 0.24; DSF and DSDIFF read their ID3v2 tag (DSDIFF from the `ID3 ` chunk).
- **Lyrics**: local LRC sidecar first, then embedded tags, then an online lookup
  through `api.vkeys.cn` (search + lyric). Encoding detection covers
  UTF-8/UTF-16/GBK/GB18030; online results are cached under `~/.cache/v1vid/lyrics/`.
  The online lookup runs in the background, so a track without local lyrics shows
  none for a moment and fills in when the lookup finishes. A track with no result
  anywhere is asked about again after 10 minutes.
  Embedded USLT/SYLT is not implemented yet.
- **Compositor target**: niri (wlr-layer-shell). GNOME fallback is not implemented yet.
- **Process model**: one binary, multiple roles; the daemon owns the engine and tray,
  and supervises `ui` / `lyrics` child processes.
