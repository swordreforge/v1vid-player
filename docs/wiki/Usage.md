# Usage

[English](Usage) | [中文](Usage-zh)

## Main window

See [Screenshots](Screenshots) for the player, stage and wallpaper captures.

The top and bottom bars float over the current page and appear when the pointer approaches the matching edge. The top bar contains the wordmark, page tabs, search and library actions; the bottom bar contains progress, transport, loop/crossfade/DSD/EQ/ReplayGain/crossfeed toggles and volume.

Main pages:

- **播放 (Player)** — cover, title/artist/album, add-to-playlist button, synced lyric panel and playback controls.
- **曲库 (Library)** — cover wall, album/artist grouping, search and album detail page.
- **均衡 (Equalizer)** — two in-page sections: 参数均衡 (EQ) and 空间 (spatial). Hidden below 980 px; the settings page keeps entries to both sections.
- **设备 (Device)** — output sink selection and LETECIEL DAC controls when detected.
- **设置 (Settings)** — library roots, covers, scan, output quality, DSD, loudness, ReplayGain, spatial switch, default page, UI font/text scale, theme, watermark, window mode, safe inset and other preferences.
- **关于 (About)** — build version/commit/time, MIT license and third-party crate table with full notice texts.
- **壁纸 (Wallpaper)** — only in wallpaper mode; hides the UI except the toolbar and clears the surface so the desktop wallpaper shows through.

Search is a floating overlay available on every page. Opening an album keeps the active query: matching rows are highlighted and the first match is scrolled into view.

## Library, queue and playlists

- Add or remove scan roots in 设置 → 曲库, or with `v1vid ctl roots add <path>` / `v1vid ctl roots remove <path>`.
- Removing a root stops future scans but keeps already-indexed rows.
- 设置 → 封面严格模式 toggles `strict_covers` and rescans: on (default) only embedded covers are used; off allows sidecar cover files in the track directory.
- The queue drawer opens from the toolbar: the first tab is the live queue (click to jump), the second is playlists.
- Playlists support save-current-queue, create, delete, open, play from a row and remove entries. Missing files stay in the playlist but are skipped when playing.
- On an album page, quality variants of one song share a row with quality chips. The default choice follows `quality_preference` (`lossless` or `bitrate`); a manual choice lasts for the UI session.

## Lyrics and overlay

- Put a `.lrc` file next to the track (same base name, or next to the CUE media file) for local synced lyrics. Encoding detection handles UTF-8/UTF-16/GBK/GB18030.
- Without a local file, v1vid queries `api.vkeys.cn` in the background and caches the result under `~/.cache/v1vid/lyrics/`.
- On the player page, the active line stays centered; wheel browsing temporarily holds the view for 3 seconds. Click a lyric line to seek to its timestamp.
- Desktop lyric overlay (Linux/Wayland):

```bash
v1vid ctl lyrics on
v1vid ctl lyrics off
v1vid ctl lyrics overlay
v1vid ctl lyrics background
```

In wallpaper mode, lyrics on the `background` layer sit below the wallpaper surface; use `overlay` when both should be visible.

## Equalizer and spatial processing

Open 均衡 and choose 参数均衡 or 空间 at the top of the page.

### 参数均衡

- Move slider values for a 60 ms live preview; releasing the slider commits to `config.json`.
- Drag a band dot on the curve, click empty plot to create a band, wheel over a dot to change Q, Shift+wheel for gain, arrow keys to nudge the selected band. Middle-button drag pans; wheel zooms around the cursor.
- Presets can be saved, renamed, deleted, imported from AutoEQ `ParametricEQ.txt`, and bound to a spatial preset.
- Dynamic bands add level-dependent cut or boost; choose Cut/Boost, threshold, ratio, attack, release, range and detector Q.

### 空间

- 空间增强: width/balance, bass mono, crossfeed presets and advanced matrix/M-S channel EQ.
- HRTF 双耳: choose KEMAR Normal/Large, Meta SS2 A/B or import a custom `.sofa` file; set mix, preamp, speaker angle and elevation.
- 房间校正: import WAV/AIFF/AIFF-C impulse responses; set mix, preamp, pre-delay, channel mode and normalization.
- Spatial presets save/load/rename/delete asynchronously and travel with their IR/HRTF config. A failed IR/HRTF load keeps the previous working configuration and reports the error.
- `bitperfect`, DoP and native DSD bypass the whole spatial stage and EQ.

## Themes, watermark and stage

User customization files live in the data directory (`~/.local/share/v1vid/` on Linux):

- `themes/<name>.json` — UI themes; select under 设置 → 主题. `assets/themes/midnight.json` in the repository is a complete example. A theme can own the palette or keep following the cover/desktop palette and tune panel/frost/wall alphas.
- `ui.json` — UI preferences including `watermark`, `view`, `eq_section`, font/text scale, window mode and stage scene.
- `scenes/` and `shaders/` — lyrics stage scenes and GLSL backgrounds. The stage page includes a scene editor and a shader workbench; `docs/lyrics-stage.md`, `docs/scene-fields.md` and `docs/shader-support.md` describe the schema and supported GLSL subset.

The watermark is drawn on 播放, album detail and form pages, but not on the cover wall, the stage or the `壁纸` tab.

## Wallpaper mode

Set 设置 → 显示模式 to 壁纸层 (or `ui.json.window_mode = "wallpaper"`). On Linux this creates a layer-shell bottom surface with namespace `v1vid` and `exclusive_zone = -1`; on niri it is covered by tiled windows and interactive where visible. On Windows it uses an experimental `WorkerW` host behind desktop icons. See [Platform Notes](Platform-Notes).

## CLI

Common commands:

```bash
v1vid ctl status
v1vid ctl play /path/to/song.flac
v1vid ctl next
v1vid ctl seek 42000
v1vid ctl quality follow       # fixed48 / follow / bitperfect
v1vid ctl dsd auto             # auto / pcm / native / dop
v1vid ctl volume 0.6
v1vid ctl output set <sink>
v1vid ctl analyze              # background EBU R128 scan
v1vid ctl lyrics on            # toggle lyric overlay
v1vid ctl quit
```

The full command list (EQ/spatial, DAC, queue, roots, loudness, ReplayGain) is in [docs/cli.md](https://github.com/swordreforge/v1vid-player/blob/main/docs/cli.md).

## `v1vid-lite`

Launch `v1vid-lite`. It uses the same daemon and IPC, starts a missing daemon if needed, and provides 曲库 / 队列 / 歌单 / 歌词 tabs in one window. Click a library row to play the library queue from that index; queue rows jump; playlist rows play from that index; lyric rows seek when clicked.
