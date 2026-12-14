# UI themes and the watermark layer

Status: phase 1 implemented. This covers the main window's **UI** colours,
surface alphas and the watermark layer. It does not change scene shaders, the
`壁纸` tab's clear surface, or the wallpaper input region.

## Where the settings live

| Thing | File | Who writes it |
|---|---|---|
| Audio/library settings | `<data>/config.json` | written with the full built-in defaults on first start |
| Window preferences | `<data>/ui.json` | written on the first setting change; only touched keys are stored |
| A theme | `<data>/themes/<name>.json` | you author it; `themes/` is created empty |
| The watermark | `ui.json` → `watermark` | the settings page |

A missing key falls back to a default in code, so a fresh data directory
reproduces the default look with no file at all. Reproducing a *custom* look
needs the theme file and/or the `watermark` block; there is no export/import
command, the files are the format.

`ui.json` also carries machine state (`last_cover`, `last_palette`, `view`,
`safe_inset`, ...). Do not copy the whole file to share a look — copy the
`watermark` object and the theme file instead.

[`assets/themes/midnight.json`](../assets/themes/midnight.json) in the source
tree is the complete example: it sets every theme field. The `ui_theme` unit
tests parse it, so the example cannot drift from the schema.

## Why a separate theme file

`ui.json` is a preference file the app writes; a theme is something a user
authors, copies between machines and diffs. Themes therefore live in
`<data>/themes/<name>.json`, and `ui.json` only names the selected one:

```json
{ "ui_theme": "midnight" }
```

`ui_theme` absent (or removed) means the built-in cover palette: the window
keeps taking its colours from the playing artwork, exactly as before themes
existed. The settings page lists the installed files and reloads them on
demand.

## Scope

| In scope | Not in scope |
|---|---|
| Window background tint and opacity | Scene shader (WGSL/GLSL) output |
| Floating panel fills (drawer, search, scene modal, workbench) | The `壁纸` tab's clear surface and input region |
| Frosted cover opacity and scrim | Compositor blur / DirectComposition |
| Cover-wall dim and tint alphas | Cover and thumbnail pixels (except the duotone ramp endpoints, which follow the accent) |
| Watermark text/image layer | Layout, widget geometry, element ordering |

The **`壁纸` tab** is deliberately excluded from the watermark. That page
exists to hide the UI and show the desktop wallpaper through a clear surface;
a mark there would either cover the wallpaper or need its own input region.
`View::Wallpaper` therefore keeps its existing "only the toolbar strip takes
input while disguised" behaviour. Other pages rendered in wallpaper mode
(`播放`, `设置`, ...) still paint the UI background, so they get the mark like
in window mode.

## Theme schema (version 1)

The complete file, field for field (`assets/themes/midnight.json`):

```json
{
  "version": 1,
  "name": "Midnight",
  "palette": {
    "source": "theme",
    "background": "#12141c",
    "surface": "#1a1d27",
    "text": "#eceef4",
    "muted": "#9aa1b0",
    "accent": "#7c8cff",
    "window_opacity": 0.78
  },
  "material": {
    "panel_window": 0.9,
    "panel_wallpaper": 0.35,
    "frost_cover": 0.45,
    "frost_scrim": 0.6,
    "wall_dim": 0.5,
    "wall_tint": 0.22
  }
}
```

### Top level

| Key | Type | Required | Notes |
|---|---|---|---|
| `version` | integer | yes | Highest supported is `1`; a higher number refuses the whole file |
| `name` | string | no | Display name in the status line; the file stem when absent or blank (the settings list always shows the stem) |
| `palette` | object | no | Colours and who owns them (defaults below) |
| `material` | object | no | Six surface alphas (defaults below) |

Every object is parsed with `deny_unknown_fields`: a misspelled key is an error,
not a silently ignored line.

### `palette`

| Key | Type | Default | Notes |
|---|---|---|---|
| `source` | string | `"theme"` | `"theme"`, `"cover"` or `"desktop"`; see the table below |
| `background` | colour | built-in deep tint at 0.72 alpha | Window fill; the only colour `window_opacity` multiplies |
| `surface` | colour | the resolved `background` | Base colour under large floating panels. Its own alpha is replaced by `panel_window` / `panel_wallpaper` |
| `text` | colour | built-in near-white | Body text, titles, controls |
| `muted` | colour | `text` mixed 45% toward `background` | Captions, hints, inactive labels |
| `accent` | colour | built-in blue | Selection, focus, tab underline, glass borders, duotone endpoint |
| `window_opacity` | number | 0.72 | `0.25..=1.0`. Multiplies `background`'s alpha, but only when the file sets `background`; the result is clamped to at least 0.25 |

Colours are `#rrggbb` or `#rrggbbaa`; the leading `#` is required. When the
file owns the palette (`source: theme`), an invalid colour string refuses the
file with a message in the settings page.

`palette.source`:

| Value | Colours come from |
|---|---|
| `theme` (default for a file) | The file. A new cover only changes the artwork; it does not re-tint the window. |
| `cover` | The playing cover, or the last one / desktop palette when idle — the pre-theme behaviour. Palette fields in the file are ignored. |
| `desktop` | The compositor palette (`nyxuri/palette.toml` or `niri/colors.kdl`), resolved once when the theme loads. |

When the theme owns the palette, `window_opacity` multiplies `background`'s
alpha (clamped to at least 0.25), so an opaque-looking file still lets the
compositor's blur show through. Omitting `background` keeps the built-in 0.72
tint instead of applying the multiplier twice.

A source of `theme` is the reason `apply_art` no longer always replaces
`App::palette`: the cover cache is still updated (the frost image and the stage
cover channel need it), but `App::palette()` prefers the theme's colours. This
is pinned by `a_theme_source_wins_over_the_cover_colours`.

### `material`

| Key | Default | Effect |
|---|---|---|
| `panel_window` | 0.96 | Fill alpha of a floating panel in window mode |
| `panel_wallpaper` | 0.42 | Same panel over a wallpaper |
| `frost_cover` | 0.5 | Opacity of the blurred cover image |
| `frost_scrim` | 0.55 | Scrim over that image, for text contrast |
| `wall_dim` | 0.36 | Black scrim on every wall tile except the focused one |
| `wall_tint` | 0.18 | Accent wash on a dimmed tile in `tint` mode |

All values are clamped to `0..=1`. An omitted key keeps its default, so a file
may tune only one surface.

## Validation and failure behaviour

- `version` above the supported one is refused, so a newer file cannot be
  half-applied.
- A theme name is treated as a file stem: `/`, `\` and `..` are refused instead
  of being joined into the data directory.
- On a parse or load error the previous theme stays active and the settings
  page shows the reason. Startup logs the same message and keeps the built-in
  palette.
- `重新扫描` re-lists `themes/` and reloads the selected file, so a hand edit
  does not need a window restart.
- The font family is still a `ui.json` setting; changing it restarts the UI,
  because iced fixes the default font when the window is created.

## Watermark layer

The watermark is a `canvas` layer inside the page: above the window material
and the frost, below the page content. It is stored in `ui.json` under
`watermark` (the settings page owns it); a theme does not silently replace it.

Every field, text mark:

```json
{
  "watermark": {
    "enabled": true,
    "kind": "text",
    "text": "v1vid; local; since 2024",
    "font": null,
    "size": 48,
    "opacity": 0.08,
    "angle": -24,
    "spacing": [320, 240],
    "repeat": true,
    "group": true,
    "position": [0.5, 0.5],
    "image": null,
    "image_scale": 0.22,
    "color": null
  }
}
```

Every field, image mark:

```json
{
  "watermark": {
    "enabled": true,
    "kind": "image",
    "text": "v1vid",
    "font": null,
    "size": 48,
    "opacity": 0.08,
    "angle": -24,
    "spacing": [320, 240],
    "repeat": true,
    "group": true,
    "position": [0.5, 0.5],
    "image": "marks/logo.png; marks/monogram.png",
    "image_scale": 0.12,
    "color": null
  }
}
```

| Key | Type | Default | Clamp | Settings control | Notes |
|---|---|---|---|---|---|
| `enabled` | bool | `false` | — | 关 / 开 | Off (or `opacity <= 0`) draws no layer |
| `kind` | string | `"text"` | — | 文字 / 图像 | `"text"` or `"image"`; only the matching content value is read |
| `text` | string | `"v1vid"` | — | text input | Text of a text mark; `;` only splits when `group` is on |
| `font` | string / null | `null` | — | text input | Family name; `null` follows the window font (`ui.json.font_family`) |
| `size` | number | `48` | `8..=240` px | 字号 | Font size in pixels |
| `opacity` | number | `0.08` | `0..=0.8` | 不透明度 | Alpha of the mark; the slider stops at 0.6 because above that it stops reading as a watermark |
| `angle` | number | `-24` | `-180..=180` | 倾斜角度 | Degrees, clockwise. Text rotates around the window centre; each image tile rotates around its own centre |
| `spacing` | `[x, y]` | `[320, 240]` | `24..=1600` px each | 水平/垂直间距 | Grid step between repeats. A smaller value is clamped, and the grid is capped at 4096 copies |
| `repeat` | bool | `true` | — | 单个 / 重复 | `true` tiles the window; `false` draws one mark at `position` |
| `group` | bool | `false` | — | 单值 / 分组 | Opt-in `;` list for `text` and `image`; off keeps the value literal |
| `position` | `[x, y]` | `[0.5, 0.5]` | `0..=1` each | 水平/垂直位置 | Window fractions. With `repeat` it is the grid phase; in single mode it is the anchor |
| `image` | string / null | `null` | — | text input | Absolute path, or relative to the data directory. `;` list when `group` is on |
| `image_scale` | number | `0.22` | `0.02..=1.0` | 图像宽度 | Width as a fraction of the window width; height follows the file's aspect ratio. The slider stops at 0.05 |
| `color` | string / null | `null` | — | text input | `#rrggbb` / `#rrggbbaa` text colour; `null` or an unparsable value uses the theme text colour |

`ui.json` is parsed with `deny_unknown_fields` for this block: a hand-edited
unknown key or a wrong type makes the whole block fall back to the built-in
defaults (disabled mark), without a settings-page message. Move the edit to
the settings page if a value does not seem to apply. The settings page writes
the whole block back, so a stale hand edit is replaced on the next commit.

### Grouping

- `false` (default) keeps `text` / `image` exactly as typed. A semicolon in a
  phrase or a path is never re-read, so existing values and normal input are
  untouched.
- `true` splits on ASCII `;`; an item wrapped entirely in `"..."` keeps its
  semicolons (`""` inside becomes a literal `"`). Full-width `；` is an
  ordinary character, and there is no backslash escape, so Windows paths and
  UNC prefixes keep every `\`.
- Empty items are dropped; the list is capped at 64 text items or 16 images.
- In repeat mode each tile picks an item from `(row * 7 + col * 11) % n`, so
  adjacent tiles do not repeat in vertical/horizontal stripes and the choice
  is stable across repaints. Single mode uses the first item.

### Drawing behaviour

- `repeat` tiles a grid covering the circle that encloses the window, rotated
  as one sheet around the window centre.
- The canvas is cached in `App::watermark_cache` and cleared on commit.
  Sliders edit a draft and commit on release; text and paths commit on Enter.
  A drag therefore does not re-tessellate every intermediate value.
- Image paths are resolved once per commit (`image::image_dimensions` plus
  `Handle::from_path`); in a group a missing file is listed in the settings page
  and skipped, while the images that loaded keep drawing. If none load, the
  layer draws nothing.
- Pages that draw it: `播放`, the album detail page, and the form pages
  (`设置`, `设备`, `均衡`, `关于`), in window mode and in wallpaper mode. Not
  the wall (a full-bleed mosaic of covers), not `演出` (scene shader), and not
  the `壁纸` tab (the clear desktop surface). This is a UI background feature,
  not an overlay on content.

## Copying a look between machines

1. **Theme** — copy the JSON file into `<data>/themes/` and pick it under
   设置 → 主题. `ui.json` stores only the file stem (`ui_theme`), so the same
   name can be reused. `assets/themes/midnight.json` is a complete starting
   point; a partial file is valid and leaves the other defaults alone.
2. **Watermark** — copy the `watermark` object from `ui.json`. Prefer relative
   image paths (resolved against the data directory) or paths that exist on
   both machines; the settings page lists the ones that failed to load.
3. **What not to copy** — `last_cover`, `last_palette`, `view`, `safe_inset`,
   `window_mode` and the rest of `ui.json` are machine state, not a theme.
   `config.json` also carries `music_roots` and output preferences.

There is no live file watcher: after copying a theme file, press `重新扫描`.

## Testing

```bash
cargo test -p v1vid-ui --lib ui_theme      # includes the example-theme schema check
cargo test -p v1vid-ui --lib watermark
cargo test -p v1vid-ui --lib watermark_snapshot -- --ignored --nocapture
```

`the_example_theme_sets_every_field` parses `assets/themes/midnight.json` with
the production schema and asserts the resolved colours and material tokens, so
a schema change that breaks the documented example fails a unit test.
`watermark_snapshot` writes `/tmp/opencode/watermark.png`; it is ignored
because it is a visual check, not a pixel gate. The headless renderer is not
the wgpu/niri path the window uses.

## Known limits (next phases)

- Glass button alphas, per-widget state matrices (button/tab/chip/slider/input)
  and per-role typography sizes are not part of the schema yet. They require
  threading a token struct through the style closures rather than a wider file
  format.
- No live file watching: `重新扫描` reloads on demand.
- No export/import command: themes and the watermark are copied as files.
- A theme cannot create a watermark; that is a separate preference.
- The lyric overlay is a separate process with a fixed white palette; it
  follows the font family and text scale, not the theme. Wiring the same
  palette there is a later phase.
- The duotone ramp is generated per cover with the current accent, so changing
  a theme's accent clears the wall-art cache when `wall_effect = duotone`.
- A malformed `watermark` block in a hand-edited `ui.json` falls back to the
  built-in defaults without a notice; the settings page is the safe path.
