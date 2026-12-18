# Headless showcase capture

`v1vid capture` is a headless rendering role for the product page and other
showcase material. It drives the real `App` (`crates/v1vid-ui`) through the
iced `UserInterface` loop and the `iced_wgpu` headless renderer, one frame at a
time.

## Command

```bash
v1vid capture --scene <wall|player|stage|eq> [OPTIONS]
```

| Flag | Default | Description |
| --- | --- | --- |
| `--scene` | `wall` | `wall` (cover wall), `player` (now playing/lyrics), `stage` (performance scene), `eq` (equalizer) |
| `--out` | `capture-out` | output directory for `frame-0000.png`, `frame-0001.png`, … |
| `--width` / `--height` | `1280` / `800` | logical viewport |
| `--fps` | `30` | animation frames per second; used to compute time |
| `--frames` | `1` | number of frames |
| `--seconds` | — | alternative to `--frames` (`ceil(seconds * fps)` frames) |
| `--scale` | `1.0` | pixel density passed to the offscreen renderer |
| `--data-dir <DIR>` | local v1vid data dir | snapshot an existing data directory for the real library |
| `--synthetic` | off | force the deterministic generated fixture library |

Example 6 s clip at 24 fps:

```bash
v1vid capture --scene wall --out frames/wall \
  --width 1100 --height 720 --fps 24 --frames 144
ffmpeg -framerate 24 -i frames/wall/frame-%04d.png \
  -an -c:v libvpx-vp9 -b:v 0 -crf 35 -row-mt 1 -cpu-used 3 \
  -pix_fmt yuv420p wall.webm
```

## Real data and isolation

The capture creates a temporary `XDG_DATA_HOME` / `XDG_CACHE_HOME` tree and
removes it at the end. When the local v1vid data directory contains
`library.db` (or `--data-dir` names one), the capture copies `library.db` and
its WAL, `config.json`, `scenes/` and `shaders/` read-only into that tree and
renders the real data:

- all tracks/albums from the snapshot database, with cover thumbnails and
  accents loaded from the real thumbnail cache (decoded RGBA handles, so the
  offscreen renderer does not wait on async file loads);
- the featured track is the local track with a real `.lrc` sidecar and cover;
  lyrics are parsed from that file and start at its densest six-second window;
- the configured EQ preset from `config.json`, with its grey band average
  computed from the real audio file (same in-tree FFT analyzer as the daemon);
- EBU R128 loudness blocks decoded from the featured audio drive the stage
  effect response;
- `ui.json`'s configured stage scene and shader are loaded when they compile,
  otherwise the generated orb fallback is used;
- pointer movement, wall drag/release and lyric hover are sent through
  `App::update` as real messages rather than poking view fields directly.

The wall hover path and camera motion still follow frame time, so a given
invocation is deterministic; `--synthetic` switches to the generated 18-album
fixture for a redistribution-safe capture that needs no local files.

## Honest limits

This is the real Rust view tree rendered by `iced_wgpu` offscreen, but it is
not a hardware desktop recording. It does not reproduce the niri compositor's
backdrop blur, real wallpaper/overlay surfaces, audio output, or LETECIEL USB
state. Record those separately with the real binary on a hardware session if
needed; label the two sources accordingly.
