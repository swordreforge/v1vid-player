# UI architecture

Detailed iced UI, spatial page and lyrics-stage rules moved out of `AGENTS.md`.
Related references: `@docs/lyrics-stage.md`, `@docs/scene-fields.md`,
`@docs/shader-support.md`, `@docs/ui-theme.md`, `@docs/wall-effects.md`,
`@docs/windows-wallpaper.md`, `@docs/windows-tray.md`.

## Lyrics stage

`View::Stage` draws the scene named by `ui.json.stage_scene`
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

## UI — spatial page

`View::Eq` has an in-page secondary nav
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

## UI

`App::update(Message)` and the `Message`/`StageMessage` enums are public so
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
