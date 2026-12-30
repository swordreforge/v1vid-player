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
`stage/shader/` converts Shadertoy GLSL to WGSL with the `glsl_fix` AST pass and a naga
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

## UI — tools and vocal classification

`View::Tools` is a form page (`app/view/tools/`, cached via `form_cache`) with five
sub-tabs: `分类与整理` (overview cards: `人声 / 纯音乐分类` and `按分类整理文件`),
`人工分类`, `元数据补全`, `曲库瘦身`, and `音频测试` (`ToolsTab::Slim` /
`ToolsTab::AudioTest`, session-only; the page still opens on `分类与整理`). The slim tab does not auto-start analysis on entry; it reads
`library.slim.status` on entry/refresh, offers local fingerprint and quality-preference
toggles, and starts read-only `library.slim.analyze` only on click (polling status every
250 ms while running, cancelable via `library.slim.cancel`). Results are grouped into
`完全相同` / `解码 PCM 相同` / `同曲不同音质` / `跨专辑重复` / `需人工复核` / `硬链接`
with per-entry title/artist/album/duration/size/`quality_label`/spectral hint/path,
evidence and conflict lines, keeper highlight and estimated bytes. Categories are
collapsed by default with group count, suggested removals/bytes and selected count;
clicking one category expands its groups and collapses the previously open category
(session-only `slim_open_category`). Each category header carries a real glass-styled
checkbox that selects/clears all currently selectable non-keeper entries in that category
(other categories stay untouched; disabled for Review/Hardlink and cross-album before a
keeper is chosen); the per-group `选择本组其余项（N）` checkbox and each selectable entry's
`移出此文件` checkbox use the same native iced checkbox with a checkmark, while keepers stay
unchecked. The panel keeps copy compact: result summary counts live in one scan line plus
nonzero skip counters, category headers show only label/group count/selectable-or-selected
totals without `展开/收起` words, group cards omit debug ids/confidence and report-only notes,
completed idle progress bars are hidden, disabled zero-file purge buttons are omitted, and long
safety hints collapse to one caption line. Every slim result entry path now has a `复制路径` button, and plan/quarantine/purge
entry rows have `复制移出路径`/`复制保留路径`/`复制隔离路径`/`复制原路径` buttons wired to
`Message::CopyPath` (`app/services/clipboard.rs`: `iced::clipboard::write` + status confirmation,
also used on the correction overlay path). Selection also skips any path that is the effective keeper of another actionable
group (`slim_path_is_keeper`, marked `【其他分组保留项，不可移出】` with a disabled checkbox),
and plan emission deduplicates overlapping groups before `library.slim.plan` so category
select-all cannot create `keeper_selected_for_removal` or `duplicate_removal` conflicts.
Removal candidates default unchecked and only 40 groups per category render with a
CLI pointer for the full report. E1–E3 use the recommended keeper; E4 cross-album groups
require an explicit `设为保留` choice before other entries can be selected; `Review`,
`Hardlink` and groups with conflicts have no selection controls. Explicit remove/keeper pairs go to
`library.slim.plan` on a worker (token/conflict/quarantine preview, playlist impact);
`确认移出` requires stopped playback + valid conflict-free token and polls
`library.slim.status`; `取消并回滚` cancels an apply; `回滚上次移出` is two-click armed
via `rollback_journal` and also requires stopped playback. The panel states that
quarantine is not disk reclamation until the separate cleanup section is confirmed,
and shows the latest/rollback journal summary plus quarantine/journal paths. Stale
results (`revision != library_revision`), plan conflicts and operation errors are
explained in place; old daemons answering `unknown method` show a daemon-unsupported
note without a global alert. Successful apply/rollback/recovery refreshes library and
vocal snapshots; `form_revision` fingerprints all slim options/status/selection/result/
plan fields.

The same slim tab has an independent `隔离区清空（永久删除，不可回滚）` section: it loads
`library.slim.quarantine.list` on entry/refresh, shows current quarantine files/bytes and
per-operation state/errors/entry statuses, and offers `预览清空此项` / `预览清空全部可清空项`
calls to `library.slim.quarantine.plan` on the background pool. The purge preview panel
shows journal ids, quarantine root, files/bytes, entries/conflicts and a red irreversible
warning; conflicts or empty tokens disable confirmation. Confirmation is an independent
two-click arm (`永久删除（不可回滚）` then `再次点击确认永久删除`) and requires stopped
playback; `取消预览`/list refresh/start replies disarm. Running purge polls status (no
cancel button; daemon rejects cancel), shows permanent-delete progress, and refreshes the
quarantine list (not library/vocal) on completion/error. A daemon missing the quarantine
methods is marked unavailable only for this section; analysis/apply/rollback stay usable. The metadata tab requests status on entry/refresh, runs inventory and a
read-only `library.metadata.plan` on click (online providers off by default; sidecar optional),
shows proposed/skip entries and counts, starts a stopped-playback confirmed
`library.metadata.apply`, polls status while running, and rolls back the latest journal with a
two-click arm. Plan generation is an async daemon job (`library.metadata.plan` starts it,
`library.metadata.plan_result` collects the finished plan/error; status polls show `planning`);
inventory remains a bounded local call (30 s floor, plan start/result 120 s floor). While
inventory or async planning is active the tools page ticks/polls every 250 ms and renders two
progress bars: overall progress (0–100%) and current-stage progress (`stage_done/stage_total`
with labels such as tag probe, provider query n/m, candidate album n/m, cover download). A
status-poll error is tracked separately from operation errors and never clears a failed plan
message; successful plan generation toast-reports counts and a readiness line explains why
"确认写入" is enabled or disabled (no plan / no changes / playing / ready). It never runs on page entry and refreshes library/vocal after apply/rollback
(classification state stays untouched; tag rewrites have no vocal side effects). The overview hides the verbose skip list and long
explanatory paragraphs. `app/services/vocal.rs` fetches
`library.vocal.snapshot` on the background pool, derives the per-path lookup, pending-song count
and counters there (`VocalDerived`), and stores the snapshot as `Arc<VocalSnapshot>`. The vocal
card shows classified/total, vocal/instrumental/unknown/unclassified/manual counts, one start
(`library.vocal.analyze`) or re-analysis (`force`) button, cancel while running, a progress
bar/current track/error line and one short local-offline note; it never starts a job on entry.
`library.vocal.status` is polled only while `vocal_running`, through the background pool;
entering the tools page does one status read and one snapshot refresh. An old daemon answering
`unknown method` shows `当前 daemon 不支持工具（请更新或重启 daemon）` on the tools page only,
without a global error.

The tools page has a second card, `按分类整理文件` (`app/services/organize.rs`). It requests a
read-only `library.organize.plan` with `mode: album` on click and renders movable album count /
file count / skipped / conflict / space summary plus up to 12 preview rows (album entries show
`移动整张专辑` / split-side entries; skips include `unknown` songs left in place and CUE/manual reviews); `确认移动` sends the previewed plan token
with `confirm=true`, requires stopped playback, and polls `library.organize.status` only while
running. Organizer plan/apply/move IPC uses a 180 s client timeout floor because planning probes
tags and hashes tag-rewrite candidates on large libraries (apply rebuilds the plan to verify the
token before starting the background job). Progress shows current path, done/total, moved/error counts; `回滚上次移动` is two-click
armed and confirms against the latest journal; `刷新状态` re-reads journals/status. Old daemons
without `library.organize.*` show a separate unsupported note in that card; old daemons returning
a legacy file-mode plan deserialize with `mode: file` and remain usable. No organize action runs
on page entry. When `rollback_journal` exists, both 按分类整理 and 元数据补全 cards show a
two-click `归档旧日志（放弃回滚）` button (`OrganizeArchive`/`MetadataArchive`): the first click
arms, the second calls `library.organize.archive`/`library.metadata.archive` with `confirm=true`,
moves settled applied journal JSON into `organize/archive/` or `metadata/archive/`, refreshes
status, and clears the cross-journal blocker that otherwise makes slim report `organize_journal`
or `metadata_journal` conflicts. The note warns that archived operations can no longer be
rolled back; pending or corrupt journals are refused and no audio/tag/DB state changes occur.

The fifth sub-tab `音频测试` (`app/services/audio_test.rs`, `app/view/tools/audio_test.rs`) is
read-only and never starts analysis on entry: it requests `library.audio_test.status` on entry/refresh,
with up to 50-entry report pages from `library.audio_test.result` (`cursor`/prev/next) and starts
`library.audio_test.analyze` only on click (`检查当前曲目` when a playback track exists, `检查高采样率
(>48 kHz)`, `检查全部曲库`; full mode only). While running it polls status every 250 ms (3 s retry on
status errors), allows `library.audio_test.cancel` bound to the current job id, and drops stale status
replies after start/cancel as well as stale page replies from an older report id. Entries render
status/error codes, declared vs observed container/rate/bits/channels/frames, reference/CUE span,
`复制路径`, and per-channel split evidence text: cliffs with source-rate candidates, mirror
correlation/attenuation, fixed fs/4+3fs/8 tones, ultrasonic absolute/relative/flatness and insufficient
reasons. Report headers show `read_only`, `calibrated=false`, algorithm version, library revision,
stale-revision warning and current-page evidence counts. There are no target/trial/replace/write
controls; old daemons answering `unknown method` show a tab-local unsupported note; `form_revision`
fingerprints status/page/error/chart state. Each report channel also carries a bounded 256-point
linear peak-hold curve (`spectrum_curve_dbfs`, 0 Hz to Nyquist, dBFS); the selected entry renders a
read-only canvas chart (`view/tools/audio_test_chart.rs`) with 0–Nyquist frequency grid,
-140–0 dBFS scale, cliff and fixed-tone vertical markers, and `左声道/右声道/叠加` switching for
stereo (per-channel `声道 N` buttons for multichannel lossless files) plus `查看频谱` entry selection. The inline picker (`选择文件…` / `专辑范围…`) offers searchable
file rows (default `仅高采样率 (>48 kHz)`, 50 visible rows, per-path checkboxes and clear) and
searchable album rows (50 visible, per-album checkboxes), starting `scope=paths` with the
selected paths or the union of tracks in selected albums; picker/selection state is session-only
and fingerprinted in `form_revision`. The `模式：全曲复核 / 快速抽检` toggle switches between
full-file review and quick sampled review (at most 12 × 4 s ranges evenly spread including both
ends; overlapping/touching short-file ranges merge to one range; quick uses span seeks and
`SeekSpan`, so FLAC does not verify the whole-file MD5 and TTA/WavPack/APE check only covering
frames or blocks; SHN and ALAC decode sequentially from the start to the span end; WAV/RF64/Wave64/AIFF seek directly; lossy MP3/AAC/Opus (including CAF) decode sequentially
to preserve codec state, with quick mode decoding one first-to-last range envelope and
collecting only sampled ranges in memory; DSD validates only covered bitstream ranges and emits
no spectral evidence). Quick report pages carry a warning and
`SampledCoverage` lines (segment count, sampled/source ms, analyzed frames/coverage %, effective
seconds, silence %, sampled ranges); quick summary sets `complete=false`. Unsupported
container/codec/sample-format/sample-rate entries are classified as `skipped` (not `errors`) and
shown with a friendly "跳过原因"; report/status summaries count `analyzed / skipped / errors`
separately (friendly container text names native FLAC/ALAC/CAF, WAV/RF64/Wave64/AIFF PCM or float,
lossless WavPack/APE/TTA/SHN and lossy MP3/AAC/Opus (including CAF); the observed sample spec renders integer/float bit depth
separately; lossy entries show “有损解码浮点（非原始规格）” and a read-only comparison note
instead of claiming an original bit depth/sample rate; multichannel lossless entries keep
their source channel count (1–8, TTA 1–6) and show a per-channel-analysis note (TTA notes
its header has no channel layout and playback is mono/stereo only), while multichannel
Opus entries show `2 声道（由 N 声道 downmix）` with an explicit read-only downmix note; DSD entries (`dsd` observation) show
the native DSD64–DSD1024 1-bit clock, source channel count (including multichannel), raw/DST
compression, container and
bits-per-channel, with “DSD 只读位流 / 频谱证据未启用 / 无容器校验和” notes, status label
“只读”, no chart and no cliff/mirror/tone/source-rate inference). The report panel keeps
read-only filters/sort across the full daemon report before pagination: search by title/path/
entry ID/error code, category chips (cliff/mirror/fixed-tone/insufficient/DSD/skipped/error),
declared quality chips (>48k/≤48k/unknown/mismatch) and sort chips (report order/max cliff/
declared rate), with an explicit “匹配 N / 全部 M 项” line and “当前筛选没有匹配条目” empty
state; old daemons that ignore the query are detected by the missing echo and fall back to the
full report with a notice. Entering the tab and finishing a job trigger `refresh_library` so
the report's `library_revision` stale warning tracks the current snapshot.

The `人工分类` sub-tab is a compact list of songs that still need a human decision (no vocal row or
model `unknown`; manual verdicts including manual `未判定` leave the list; metadata/mtime changes never make a row stale).
Each row shows title/artist/album and pending reason, with inline buttons: `试听` (plays the
pending-song queue from this row; same row toggles pause/resume), `下一首`, `人声`, `纯音乐`, and
`未判定`. Every verdict calls `library.vocal.set` for that one song path only and removes the row
from the pending list. In this review list, `人声` and `纯音乐` immediately call
`library.organize.move` for the same path: `album` layout moves that album/side into `人声/` or
`纯音乐/` (including the `(Instrumental)` album/tag rewrite), merging into an existing target
album directory while still refusing existing files; the regular album organizer preview uses
the same merge rule, so manually classified leftovers from before this shortcut are moved by
`按分类整理文件` preview/apply. Playback must be stopped and the album must
not be blocked by conflicts; if the move fails the verdict stays saved and the top bar shows a
warning, while a started move polls `library.organize.status` and refreshes library/vocal. The
`未判定` verdict records classification without moving. There is no album-level verdict or album
classification anywhere in the UI.

The library header adds a session-only `筛选: 全部 / 人声 / 纯音乐 / 未判定` cycle chip next to
`分组` (not written to `ui.json`). The filter applies to the cover wall (albums without a
matching track are hidden) and the album detail page (rows are filtered and the heading shows
`筛选中：<filter>（N 首）`; playback queues only visible rows). Each album row has a classification
badge (`人声` / `纯音乐` / `未定` / `未分类`); clicking it cycles the manual override
`unknown → vocal → instrumental → unknown` and writes `library.vocal.set` in the background.
Manual badges use the accent-selected glass while model badges stay neutral. CUE tracks are
keyed by their virtual `#cueN` path so each span is marked separately. The album detail page keeps its cover/track layout and shows no album classification badge.

### Playback correction loop

The now-playing header shows only a restrained one-line current-song classification (`人声/纯音乐/
未判定/未分类`) and a small `纠错` action; it is not a cycle badge.
Clicking opens the `view/correction.rs` overlay, which shows the current track's title/artist/
album/meta/path and track class/score, with explicit per-song `人声 / 纯音乐 / 未判定` buttons
(`library.vocal.set`). There are no album verdict controls. Corrections update only that song's
classification, never move files, and the tools organize plan remains the move step. The overlay
closes with `关闭` or `CloseCorrection` and updates live after a write.

### Album reference rows (`R4`)

Album detail rows render the `reference_status_label` badge (`专辑引用` for active references or
`引用失效：<Chinese reason>` for invalid ones) and the Chinese mapping in `library.rs`
(`keeper_missing` → 保留项缺失, `keeper_changed` → 保留项内容已变化, `keeper_ambiguous` →
保留项存在多个匹配, `keeper_outside_root` → 保留项不在音乐目录内, `virtual_collision` →
虚拟路径被真实文件占用, `reference_chain` → 引用指向另一个引用, `manifest_unwritable` →
引用清单不可写, etc.). Invalid reference rows stay visible but their play button has no click
handler (the engine still rejects them with the same reason), and the queue drawer / playlist
detail rows append the same badge and disable clicking invalid entries via
`reference_playable_row`; playlist/wall grouping keeps original album metadata. Reference rows
carry an inline `移除引用` button: the first click arms `reference_remove_armed` and shows a
warning that only the manifest entry and virtual row are removed (no audio files), the second
click calls `library.refs.remove`, clears the armed state and refreshes the library; opening,
closing/changing album or an error clears the arm. The armed state is session-only and
`app/view/form_cache.rs` is unaffected because the album page is not a lazy form page.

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
Right-clicking a tile opens a floating album info card (album name, artist,
logical-song count, physical-file count, selected-variant duration, four
song-class counts, a capped file-specification summary, and a conditional
album-reference warning) anchored at the pointer and clamped or flipped inside
the canvas. The card keeps the specification summary compact instead of
creating an inner scroll region. `WallWheel`, a left press/drag, `WallLeave`,
bars/search/drawer actions, album/view/filter/layout changes and a right-click
on empty wall dismiss `wall_info`. Scroll/drag events cannot leave the card
behind because the next pan offset invalidates its canvas-coordinate anchor.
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
clear an open album. Tabs are ordered `播放 / 曲库 / 演出 / 均衡 / 设备 / 工具 / 设置 / 关于`
(with `壁纸` in wallpaper mode); when the window is narrow or text scale is large, `均衡` and
`关于` drop first while `工具` stays visible, and the settings page always ends with an
`打开关于页` button so About is never stranded. `分组`/`筛选`/`定位播放`/`刷新曲库`/`搜索` sit in a
right-aligned action cluster; `定位播放` (wall only, while a playing track exists) pans the
infinite wall so the playing album's packed tile is centered, or warns without touching the
active search/vocal filter when that album is hidden or missing; the tail holds the track/album counts unless
`App::status_level` is `Warn`/`Error` or
`PlayerState.output_notice` exists; `App::set_status` records routine confirmations,
which the bar deliberately does not repeat. Every floating page builds the bar through
`top_bar`, so the wordmark and the counts keep the same inset when the page changes;
the album detail page is the exception, because it keeps the header in flow as ordinary
content. Pages live in
`app/view/*` with actions in `app/services/*`; `View` covers player/library/stage/eq/device/tools/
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
