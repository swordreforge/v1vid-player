# UI themes and the watermark layer

Status: phase 1 implemented. This covers the main window's **UI** colours,
surface alphas and the watermark layer. It does not change scene shaders, the
`壁纸` tab's clear surface, or the wallpaper input region.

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

```jsonc
{
  "version": 1,
  "name": "midnight",
  "palette": {
    "source": "theme",
    "background": "#101014",
    "surface": "#181a22",
    "text": "#eceef4",
    "muted": "#9aa0ad",
    "accent": "#6f8cff",
    "window_opacity": 0.72
  },
  "material": {
    "panel_window": 0.96,
    "panel_wallpaper": 0.42,
    "frost_cover": 0.5,
    "frost_scrim": 0.55,
    "wall_dim": 0.36,
    "wall_tint": 0.18
  }
}
```

Every field except `version` is optional. Unknown keys are rejected, so a typo
cannot look like "this parameter does nothing".

### `palette.source`

| Value | Colours come from |
|---|---|
| `theme` (default for a file) | The file. A new cover only changes the artwork; it does not re-tint the window. |
| `cover` | The playing cover, or the last one / desktop palette when idle — the pre-theme behaviour. Palette fields in the file are ignored. |
| `desktop` | The compositor palette (`nyxuri/palette.toml` or `niri/colors.kdl`), resolved once when the theme loads. |

Colours accept `#rrggbb` or `#rrggbbaa`. When the theme owns the palette and
`background` is set, `window_opacity` multiplies that colour's alpha (clamped to
at least 0.25), so an opaque-looking file still lets the compositor's blur show
through. Omitting `background` keeps the built-in 0.72 tint instead of applying
the multiplier twice. `surface` is the colour under a large floating panel
(window and wallpaper mode both use it; the alpha differs via
`panel_window`/`panel_wallpaper`); it defaults to the background. A missing
`muted` is mixed from `text` toward `background`.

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

All values are clamped to `0..=1`.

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

```jsonc
{
  "watermark": {
    "enabled": true,
    "kind": "text",          // "text" | "image"
    "text": "v1vid; local; since 2024",
    "font": null,            // null follows the window font
    "size": 48,
    "opacity": 0.08,
    "angle": -24,
    "spacing": [320, 240],
    "repeat": true,
    "group": true,            // true: ';' separates alternatives
    "position": [0.5, 0.5],
    "image": null,
    "image_scale": 0.22,
    "color": null            // #rrggbb; null uses the theme text colour
  }
}
```

- **Text**: font family (optional), pixel size, opacity, rotation in degrees,
  spacing, single/repeat, grouping, anchor/phase, optional colour.
- **Image**: a path (absolute, or relative to the data directory), width as a
  fraction of the window width (height follows the header's aspect ratio),
  opacity, rotation, spacing, single/repeat, grouping, anchor/phase.
- `repeat` tiles a grid covering the circle that encloses the window, rotated
  as one sheet around the window centre. `position` is the grid phase; in
  single mode it is the anchor. A negative or zero spacing is clamped to 24 px
  and the grid is capped at 4096 copies, so a bad file cannot stall the UI.
- `group` is opt-in and applies to both modes:
  - `false` (default) keeps `text`/`image` exactly as typed. A semicolon in a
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

## Testing

```bash
cargo test -p v1vid-ui --lib ui_theme
cargo test -p v1vid-ui --lib watermark
cargo test -p v1vid-ui --lib watermark_snapshot -- --ignored --nocapture
```

`watermark_snapshot` writes `/tmp/opencode/watermark.png`; it is ignored
because it is a visual check, not a pixel gate. The headless renderer is not
the wgpu/niri path the window uses.

## Known limits (next phases)

- Glass button alphas, per-widget state matrices (button/tab/chip/slider/input)
  and per-role typography sizes are not part of the schema yet. They require
  threading a token struct through the style closures rather than a wider file
  format.
- No live file watching: `重新扫描` reloads on demand.
- A theme cannot create a watermark; that is a separate preference.
- The lyric overlay is a separate process with a fixed white palette; it
  follows the font family and text scale, not the theme. Wiring the same
  palette there is a later phase.
- The duotone ramp is generated per cover with the current accent, so changing
  a theme's accent clears the wall-art cache when `wall_effect = duotone`.
