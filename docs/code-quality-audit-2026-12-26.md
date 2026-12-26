# v1vid 代码质量与大文件模块拆分审计（2026-12-26）

- 日期：2026-12-26
- 代码基线：`3c2f848`（metadata probe/hash 并行化之后）
- 范围：`crates/v1vid-core`、`crates/v1vid-ui`、`crates/v1vid-lite`、`crates/v1vid-tool`、`crates/v1vid`
- 性质：只读审计，不修改代码、行为、IPC、DB schema 或 journal 格式
- 相关文档：
  - `docs/code-audit-2026-12.md`（2026-12-02 分层与模块拆分审计）
  - `docs/refactor-plan.md`（阶段 1–5 模块拆分历史）
  - `docs/perf-audit-2026-12.md`、`docs/perf-readability-audit-2026-12-17.md`
  - `docs/technical-debt.md`

## 1. 结论

**整体架构方向没有问题，问题是少数文件重新长成了单体模块，并出现超长函数。**

- crate 依赖方向保持单向：`v1vid` → `v1vid-ui` → `v1vid-core`；`v1vid-lite` 和
  `v1vid-tool` 独立；没有发现新的反向依赖。
- `metadata/`、`db/`、`player/`、`engine/handlers/`、`stage/`、`app/services/eq/`
  等既有子模块结构仍然清楚。
- `cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`
  和全量测试此前均已通过；本审计不重复改动代码。
- 主要复杂度集中在少数文件，尤其是 `organize.rs`：
  - 生产代码 5106 行 + 测试 2731 行；
  - 单个 `build_album_plan_filtered` 约 1191 行；
  - 同时承担文件/专辑计划、标签探测、封面规划、冲突校验、空间检查、token 生成。
- 第二梯队是 `metadata/plan.rs`、`metadata/job.rs`、`stage/shader.rs`、UI 的
  `view/stage.rs` / `view/tools.rs` / `view/spatial/mod.rs` 和 `ctl.rs`。
- 其余大文件多数是单一职责算法、配置 schema、静态文本或集中 DTO，不应仅按行数拆分。

拆分优先级：

| 优先级 | 文件 | 主要原因 |
|---|---|---|
| **P0** | `v1vid-core/src/organize.rs` | 1191 行怪物函数；规划、标签、封面、apply、rollback、journal 全在一个文件 |
| **P1** | `v1vid-core/src/metadata/plan.rs` | 本地/在线/封面/哈希阶段混合；`finalize_entry` 约 570 行 |
| **P1** | `v1vid-core/src/metadata/job.rs` | job 生命周期、状态缓存、apply、rollback 混合；约 1500 行生产 + 1136 行测试 |
| **P1** | `v1vid-ui/src/stage/shader.rs` | GLSL 编译前端与 wgpu/iced 运行时混在 3916 行文件中 |
| **P1** | `v1vid/src/ctl.rs` | `run()` 单函数约 995 行，全部 CLI 子命令串行堆叠 |
| **P1** | UI `view/stage.rs`、`view/tools.rs`、`view/spatial/mod.rs` | 页面/编辑器/卡片 builder 及其长函数集中 |
| **P2** | UI services、scene、lite app、native_dsd、capture | 先把测试或部分职责分离，收益中等 |
| **不优先** | `api/dto.rs`、`spatial/mod.rs`、`decode/dst.rs`、`spatial/dsp.rs`、`license_texts.rs` | 数据契约、配置 schema、单一算法或静态数据，拆开反而增加查找成本 |

---

## 2. 统计口径与现状

统计口径：

- 生产行数：`#[cfg(test)] mod tests` 之前的行数；没有测试模块的文件按全部行数计。
- 测试行数：文件内 `#[cfg(test)] mod tests` 部分；独立测试文件（`tests.rs`、
  `tests/*.rs`）单独按测试文件看待。
- 行数为当前工作树近似值，后续代码变化后以 `wc -l` 为准。

### 2.1 大文件总表（生产代码 ≥ 1000 行或总行数 ≥ 1500）

| 文件 | 生产 | 测试 | 合计 | 判断 |
|---|---:|---:|---:|---|
| `crates/v1vid-core/src/organize.rs` | 5105 | 2731 | 7836 | **P0，必须拆** |
| `crates/v1vid-ui/src/stage/shader.rs` | 3284 | 632 | 3916 | **P1，编译期/运行期分离** |
| `crates/v1vid-ui/src/app/view/stage.rs` | 1974 | 171 | 2145 | **P1，页面/overlay/编辑器分离** |
| `crates/v1vid-ui/src/app/view/spatial/mod.rs` | 1834 | 2 | 1836 | **P1，按卡片拆分** |
| `crates/v1vid-core/src/spatial/tests.rs` | 0 | 1826 | 1826 | 纯测试文件，可后拆 |
| `crates/v1vid-ui/tests/stage_headless.rs` | 0 | 1753 | 1753 | 集成测试，可后拆 |
| `crates/v1vid-core/src/metadata/plan.rs` | 1648 | 902 | 2550 | **P1，按阶段拆分** |
| `crates/v1vid-ui/src/app/view/tools.rs` | 1563 | 312 | 1875 | **P1，按工具卡片拆分** |
| `crates/v1vid-core/src/metadata/job.rs` | 1518 | 1136 | 2654 | **P1，按状态机职责拆分** |
| `crates/v1vid-core/src/player/native_dsd.rs` | 1395 | 279 | 1674 | P2，Linux DSD 子系统，凝聚度较高 |
| `crates/v1vid-ui/src/app/capture.rs` | 1340 | 65 | 1405 | P2，headless capture 流程较长 |
| `crates/v1vid-core/src/player.rs` | 1288 | 64 | 1352 | 不建议大拆，已是门面 + 子模块 |
| `crates/v1vid-lite/src/app.rs` | 1266 | 404 | 1670 | P2，可随后按状态/更新/视图拆 |
| `crates/v1vid-core/src/api/dto.rs` | 1220 | 325 | 1545 | 不建议按行数拆，属于集中协议契约 |
| `crates/v1vid-core/src/spatial/mod.rs` | 1189 | 0 | 1189 | 不建议拆，配置 schema 已有子模块 |
| `crates/v1vid-ui/src/app/services/spatial/mod.rs` | 1184 | 0 | 1184 | P2，可按消息域拆 |
| `crates/v1vid-ui/src/stage/scene_edit.rs` | 1113 | 980 | 2093 | 测试占比高，先把测试外移 |
| `crates/v1vid-ui/src/stage/scene.rs` | 1112 | 482 | 1594 | 单一 schema/sanitize 职责，可保留 |
| `crates/v1vid-ui/src/app/ipc_queue.rs` | 1083 | 133 | 1216 | 队列/协议状态集中，暂可接受 |
| `crates/v1vid-ui/src/app/services/library.rs` | 1072 | 925 | 1997 | P2，测试外移后生产部分尚可 |
| `crates/v1vid/src/ctl.rs` | 1044 | 0 | 1044 | **P1，`run()` 约 995 行** |
| `crates/v1vid-core/src/decode/dst.rs` | 1041 | 54 | 1095 | 单一解码算法，不建议硬拆 |
| `crates/v1vid-core/src/spatial/dsp.rs` | 1029 | 0 | 1029 | 单一 DSP 实现，不建议硬拆 |
| `crates/v1vid-core/src/eq/tests.rs` | 0 | 956 | 956 | 纯测试文件 |
| `crates/v1vid-core/src/db.rs` | 137 | 971 | 1108 | 测试占绝大多数，生产部分已拆分 |
| `crates/v1vid-ui/src/app/view/eq/mod.rs` | 61 | 671 | 732 | 测试占绝大多数 |

### 2.2 超长函数（生产代码）

以下为粗略函数长度，按当前基线统计；注释、字符串不计入括号匹配，但数值用于定位
复杂度热点而非逐行审计指标。

| 文件 | 函数 | 约行数 |
|---|---|---:|
| `core/src/organize.rs` | `build_album_plan_filtered` | 1191 |
| `src/ctl.rs` | `run` | 995 |
| `ui/src/app/view/stage.rs` | `stage_editor_content` | 634 |
| `ui/src/app/update.rs` | `route` | 632 |
| `ui/src/app/view/tools.rs` | `metadata_tool_panel` | 605 |
| `core/src/metadata/plan.rs` | `finalize_entry` | 570 |
| `ui/src/app/view/stage.rs` | `overlay_row` | 482 |
| `ui/src/app/view/shader_edit.rs` | `shader_editor_body` | 414 |
| `ui/src/app/view/settings/themes.rs` | `push` | 397 |
| `core/src/organize.rs` | `build_file_plan` | 390 |
| `ui/src/app/view/settings/audio.rs` | `push` | 379 |
| `ui/src/app/services/spatial/mod.rs` | `update_spatial` | 345 |
| `ui/src/app/view/tools.rs` | `organize_tool_card` | 323 |
| `core/src/player.rs` | `new` | 313 |
| `ui/src/app/view/stage.rs` | `stage_page` | 306 |
| `ui/src/app/view/shell/mod.rs` | `view` | 305 |
| `ui/src/app/view/device.rs` | `device_page_owned` | 303 |
| `ui/src/app.rs` | `default` | 293 |
| `core/src/player/native_dsd.rs` | `native_play` | 272 |
| `core/src/metadata/job.rs` | `rollback_journal` / `apply_journal` | 约 249 / 247 |
| `ui/src/app/view/tools.rs` | `vocal_tool_card` | 191 |
| `ui/src/app/view/spatial/mod.rs` | 各卡片函数 | 160–226 |

注意：UI 的长 builder 函数通常是大量顺序布局代码，正确性风险低于
`build_album_plan_filtered`，但 review 成本和冲突概率高。

---

## 3. 分级拆分方案

### 3.1 P0：`core/src/organize.rs` → `organize/`（已完成，2026-12-26）

`organize.rs` 原先加载、文件和专辑计划、标签探测缓存、封面规划、空间检查、journal IO、
apply、rollback、后台 job 和测试全部放在一个文件里，是唯一同时满足“超大文件 + 超长函数 +
多职责”的模块。

实施结果：

- `crates/v1vid-core/src/organize.rs`（7836 行）已拆为 `crates/v1vid-core/src/organize/`
  下 15 个模块文件，原公共路径 `crate::organize::*` 保持兼容；
- `build_album_plan_filtered` 从 1191 行降到约 535 行，拆出 tag probe、uniform 曲目映射、
  split side 规划、共享封面、split 目标校验、最终空间/汇总/token 构造六组 helper；
- 原 2731 行测试移动到 `organize/tests.rs`，`include_bytes!` 夹具路径同步调整；
- organize 相关 40 个测试及 workspace 全量测试保持通过。

实际模块结构：

```text
core/src/organize/
  mod.rs              # 公共入口、共享常量/类型与 re-export，保持 crate::organize::* 路径
  categories.rs       # class_category / instrumental_* / 分类路径规则
  index.rs            # DirectoryIndex、目录统计、封面文件收集
  fs_ops.rs           # 路径/哈希/复制/移动/空间检查/文件对比
  probe_cache.rs      # TagProbeInfo、probe cache、collect_tag_probe_tasks、resolve_tag_probes
  plan.rs             # plan_token、build_plan、build_plan_mode、compact_plan
  plan_file.rs        # build_file_plan
  plan_album.rs       # album 入口、build_album_plan_filtered、plan_uniform_track_moves、finish_album_plan
  plan_album_split.rs # SplitSidePlan、plan_split_side_moves、plan_shared_covers、validate_split_sides
  journal.rs          # journal checksum/write/load/prune/recover/overlap、JournalBatchBuilder
  job.rs              # OrganizeJob 状态机、plan/apply/rollback/recovery 线程
  sync.rs             # DB/播放器路径同步、inverse moves
  apply.rs            # apply_journal、标签写入、批处理 apply
  rollback.rs         # restore_files/tags、run_rollback
  tests.rs            # 原测试模块
```

`build_album_plan_filtered` 已拆出的阶段：

1. `collect_tag_probe_tasks` + `resolve_tag_probes`：生成标签探测任务，使用 organizer
   probe cache，未命中并行探测并回写缓存。
2. `plan_uniform_track_moves`：整张专辑统一归类时的曲目路径/标签映射与冲突错误。
3. `plan_split_side_moves`：人声/纯音乐/未判定混合专辑的 side 分组、路径映射、标签和
   `.lrc` companion 规划。
4. `plan_shared_covers`：合并已有目标专辑时的共享封面复制/移动策略。
5. `validate_split_sides`：目标目录、目标文件、已有文件、OS 路径长度、计划内重复冲突。
6. `finish_album_plan`：汇总 entries/summary/空间检查/token 并构造 `BuiltPlan`。

额外的简化机会：

- uniform 分支和 mixed side 分支存在大量相似的媒体路径映射、CUE `#cueN` 路径派生、
  标签目标冲突、封面路径映射逻辑；提取共享 helper 可减少两边行为漂移风险。
- `plan_token`、journal parts 构造和测试辅助函数可以在模块移动后按职责归位。
- 仅内部可见性变动，不修改 IPC 方法名、DTO、journal schema 或数据库行为。

验收重点：

- 现有 2731 行测试全部保持通过；
- 同一数据库/磁盘状态下 `plan_token` 与条目顺序不变；
- 人工 `人声/纯音乐` 移动、CUE 人工分类门槛、`(Instrumental)` 标签写入、共享封面复制、
  多批次 apply/rollback、崩溃恢复和部分失败回滚语义不变。

### 3.2 P1：`core/src/metadata/plan.rs` → `metadata/plan/`

当前 `plan.rs` 把盘点、本地字段判定、在线搜索/匹配、封面选择、字段变更应用、
并行哈希和 token 生成放在一个文件。

建议：

```text
metadata/plan.rs            # 入口、进度、token、编排、re-export
metadata/plan/probe.rs      # Group、collect_groups、probe_all_groups
metadata/plan/local.rs      # local_changes、local_cover、context、year_hint
metadata/plan/online.rs     # search_candidates、choose_best、propose_online_changes
metadata/plan/finalize.rs   # finalize_entry、candidate_dto
```

拆分重点：

- `finalize_entry`（约 570 行）同时做：本地候选、在线命中合并、字段覆盖策略、封面选择、
  只读/不支持格式 warning、变更集输出。建议分成“匹配结果解析”和“字段/封面计划应用”
  两阶段，命中/覆盖回调不再直接修改长局部变量集合。
- `inventory_with_progress` 与 `build_plan_with_progress` 共用 probe 结果的部分保持
  同一份结构，避免复制进度与跳过原因逻辑。
- 在线检索继续按专辑串行；并行只用于本地 probe 和 `before_hash`，不要因为拆分引入
  provider 并发。

### 3.3 P1：`core/src/metadata/job.rs` → `metadata/job/`

当前文件约 1518 行生产代码 + 1136 行测试，职责包括：

- `MetadataJob` 生命周期、plan/status/progress；
- journal status 缓存与解析；
- apply 批处理、sidecar 临时写入、rescan、失败归因；
- rollback、冲突/恢复统计；
- 多个仅测试调用的 blocking 入口。

建议：

```text
metadata/job.rs              # MetadataJob handle、状态/进度、start_* 入口
metadata/job/status.rs       # JournalStatusCache、file_stamp、cached_journal_status
metadata/job/apply.rs        # apply_journal、sidecar、临时文件、rescan
metadata/job/rollback.rs     # rollback_journal、恢复/冲突统计
metadata/job/journal.rs      # journal_from_plan、sidecar 查找、失败归因
metadata/job/tests.rs        # 现有测试，按 apply/rollback/status cache 分组
```

这次移动保持 batch apply/rollback checkpoint、journal 摘要缓存和 playback guard 行为不变。

### 3.4 P1：`ui/src/stage/shader.rs` → `stage/shader/`

`shader.rs` 不是单个函数失控，而是把两套不同生命周期的代码放在一起：

- **编译前端**：Shadertoy/GLSL → WGSL：`HEADER_TOP`、`HEADER_HELPERS`、`HEADER_GATHER`、
  `sanitize_source`、`mask_non_code`、`UnsupportedDeclaration`、`parse_glsl`、
  matrix 修复、错误位置映射、`compile_*`。
- **运行时**：`ShaderSpec` / `PassSpec` / `Globals` / `ChannelSpec` /
  `BackgroundShader` / `BackgroundSampler` / `BackgroundPrimitive` /
  `BackgroundPipeline` / `Entry` / `PassRuntime` / `ChannelCache` / `ChannelTexture` /
  `Blit`。

建议：

```text
ui/src/stage/shader/
  mod.rs          # 公共导出，保持 stage::shader::* 路径
  headers.rs      # GLSL header / helper / WGSL 常量
  compile.rs      # 清洗、声明拒绝、解析、matrix 修复、编译/报错
  runtime.rs      # BackgroundShader、ShaderSpec、Globals、通道
  render.rs       # Pipeline/Primitive/PassRuntime/ChannelTexture/Blit
  tests.rs
```

对外继续通过 `stage::shader::*` 导出。拆分时保持现有 coarse cache key、
`unsupported_declaration` 文案、错误行号迁移和 shader 编译测试全部不变。

### 3.5 P1：UI 视图页面拆分

#### `ui/src/app/view/stage.rs` → `view/stage/`

| 新文件 | 内容 |
|---|---|
| `view/stage/mod.rs` | `stage_page`、`push_effect_batch`、公共导出 |
| `view/stage/overlay.rs` | `overlay_row`、`detail_lines`、`layer_role`、`motion_label` |
| `view/stage/editor.rs` | `stage_editor_content`、`stage_editor_panel`、`stage_editor_sidebar`、`motion_rows`、`number_row`、`number_input`、`move_button`、`background_slider_row` |

重点减少 `stage_editor_content`（约 634 行）和 `overlay_row`（约 482 行）的单函数体量。

#### `ui/src/app/view/spatial/mod.rs` → 按卡片拆分

文件已按卡片分段，直接对应为文件：

```text
view/spatial/
  mod.rs          # spatial_body + 公共导出
  preset.rs       # preset_card
  enhancement.rs  # enhancement_card
  hrtf.rs         # hrtf_card
  room.rs         # room_card + room_advanced_card
  matrix.rs       # channel_matrix_card
  channel_eq.rs   # channel_eq_card
  crossfeed.rs    # crossfeed_card
  widgets.rs      # card / choice / chip / slider_row / legend_line
```

现有 `curve.rs`、`editor.rs`、`format.rs` 保留。

#### `ui/src/app/view/tools.rs` → `view/tools/`

```text
view/tools/
  mod.rs          # tools_page_owned、tab 按钮
  manual.rs       # tools_manual_rows、manual_action_button
  vocal.rs        # vocal_tool_card
  metadata.rs     # metadata_tool_panel + metadata 只读格式化
  organize.rs     # organize_tool_card
  labels.rs       # journal_state_label / metadata_journal_state_label 等
```

`metadata_tool_panel`（约 605 行）和 `organize_tool_card`（约 323 行）拆成
小卡片/状态块后，后续调整 metadata/organizer UI 不必在同一大函数内定位。

### 3.6 P1：`v1vid/src/ctl.rs` → `ctl/`

当前 `run()` 约 995 行，所有子命令都在连续 `if command == ...` 块里，并内嵌
`wait_for_status`、`show_plan`、`parse_sources`、`parse_plan_options`、`run_plan` 等
局部函数。

建议：

```text
v1vid/src/ctl/
  mod.rs          # run() 解析命令后分派，错误映射
  args.rs         # parse_usize_arg / parse_f32_arg / 通用选项辅助
  playback.rs     # queue / play / pause / next / prev / seek / mode / volume 等
  library.rs      # scan / roots / search / refresh 等
  playlist.rs     # playlist 操作
  eq.rs           # eq preset/band 操作
  spatial.rs      # spatial 配置操作
  device.rs       # dac / output / sink 操作
  vocal.rs        # vocal analyze/status/set 等
  metadata.rs     # metadata inventory/plan/apply/rollback/status
  organize.rs     # organize plan/apply/rollback/status
```

保持所有命令行语法、stdout JSON 形状和退出码不变。`wait_for_status` / `show_plan` /
`parse_plan_options` 等公用逻辑提到 args 或对应领域文件，避免每次新增命令就在 `run()`
里加分支。

---

## 4. P2：后续可做，不建议本轮优先

| 文件 | 问题 | 建议 |
|---|---|---|
| `ui/src/app/update.rs` | `route` 约 632 行 | 按 View/领域拆成 `route_*` 子函数，`update` 顶层保持薄路由 |
| `ui/src/app/services/library.rs` | 测试 925 行 | 先移测试到 `services/library/tests.rs`；生产代码按 `prepare_library`、筛选、预热、播放拆 |
| `ui/src/stage/scene_edit.rs` | 测试 980 行 | 测试移出后生产约 1113 行；再按变更命令类型拆 |
| `ui/src/stage/scene.rs` | 1594 行（482 测试） | schema + sanitize 仍是单一职责；字段继续增长后再拆 schema 与 sanitize |
| `ui/src/app/services/stage.rs` | 测试 481 行；舞台通道解析逻辑 | 移测试，按通道解析/提交拆 |
| `ui/src/app/services/spatial/mod.rs` | `update_spatial` 约 345 行 | 按 preset/convolution/hrtf/crossfeed/matrix/eq 消息类别拆处理函数 |
| `ui/src/app/capture.rs` | 1340 行 | 按 CLI 参数、合成夹具、数据目录快照、headless 渲染、截图写出拆 |
| `v1vid-lite/src/app.rs` | 1266 行生产 + 404 测试 | 按 state/update、library tab、queue tab、playlists、lyrics 拆 |
| `core/src/player/native_dsd.rs` | 1395 行 | 如需继续增长，再拆 setup/device probe、journal/restore、stream 控制、playback loop |
| `core/src/player.rs` | 1288 行，`new` 约 313 行 | 已是门面 + 子模块；可把构造过程按 state/decoder/output 分段 |
| `ui/src/app/ipc_queue.rs` | 1083 行 | 队列与协议状态集中；如继续增长，把 control outcome 处理拆出 |
| `core/src/spatial/tests.rs`、`ui/tests/stage_headless.rs` | 大型纯测试文件 | 按能力分组拆文件即可，不影响生产结构 |
| `core/src/scan.rs`、`metadata/write.rs` 等 700–1000 行文件 | 单一职责较清楚 | 只在继续增长或出现跨领域改动时再拆 |

### 测试块外移说明

`organize.rs`、`metadata/job.rs`、`metadata/plan.rs`、`ui/stage/scene_edit.rs`、
`ui/app/services/library.rs`、`ui/app/services/stage.rs`、`core/db.rs`、
`ui/app/view/eq/mod.rs` 等文件的测试占比很高，可以先机械改为同级测试文件：

```rust
#[cfg(test)]
mod tests;
```

并新建 `tests.rs`。这样做：

- 不改变测试可见性（仍可访问私有成员）；
- 不改变测试数量和运行时间；
- 降低主文件的行数，便于拆分生产代码；
- 为后续目录模块拆分留出空间。

---

## 5. 不建议仅按行数拆的文件

| 文件 | 原因 |
|---|---|
| `core/src/api/dto.rs` | 集中 DTO 协议契约；拆散后调用方查找和 schema 对照成本上升，除非整理出明确子域且通过 `pub use` 保持路径 |
| `core/src/spatial/mod.rs` | 配置 schema、默认值、校验；已分 `dsp` / `convolution` / `crossfeed` / `hrtf` 子模块 |
| `core/src/decode/dst.rs` | 单一 DSD/DST 解码算法与常量表 |
| `core/src/spatial/dsp.rs` | 单一 DSP 数学实现 |
| `core/src/eq/dsp.rs` 等算法型文件 | 数学公式、系数和 SIMD/表驱动代码在一个模块中更易核对，不应为了行数制造碎片 |
| `ui/src/license_texts.rs` | 静态许可证文本 |
| `v1vid-core/src/spatial/tests.rs` 等纯测试文件 | 测试按能力可拆，但不是生产架构问题 |

拆分判断标准：

1. 是否同时承担多个不同变化原因；
2. 是否存在难以 review 的超长函数或多个独立状态机；
3. 是否因文件过大导致模块内辅助函数/测试互相遮挡；
4. 拆完后是否有清晰依赖方向和公共导出路径；
5. 而不是“超过某个行数就必须切”。

---

## 6. 建议执行顺序

按风险和收益综合排序，每一步独立提交、可回退：

1. **测试外移（机械）**
   - `organize`、`metadata/job`、`metadata/plan`、`scene_edit`、`services/library`、
     `services/stage` 等先建立同级 `tests.rs`。
   - 生产代码零改动，先减少主文件体量。
2. **拆分 `ui/src/stage/shader.rs`**
   - 编译前端与运行时边界清晰，纯模块移动，风险低。
3. **拆分 UI 页面**
   - `view/stage.rs`、`view/tools.rs`、`view/spatial/mod.rs`。
   - 页面 builder 的拆分主要是移动与 re-export，测试覆盖 UI 行为。
4. **拆分 `metadata/plan.rs`、`metadata/job.rs`**
   - 先提取 `finalize_entry` 阶段函数，再移入 `plan/` 与 `job/` 子目录。
5. **拆分 `organize.rs` → `organize/`**
   - 先提取 `build_album_plan_filtered` 阶段 helper，再移动类型、规划、journal、apply、
     rollback、job。
   - 这是最大的一步，放在前面结构性拆分经验建立之后做。
6. **拆分 `ctl.rs`**
   - 按 CLI 子命令领域分文件，最后用命令输出对比验证兼容性。
7. **P2 清理**
   - `app/update.rs`、`services/library.rs`、`services/spatial/mod.rs`、`lite/app.rs`、
     `capture.rs`、`native_dsd.rs` 等根据后续改动频率逐步处理。

---

## 7. 拆分时的约束与门禁

每次模块拆分为保持行为不变，必须遵守：

- 不修改 IPC 方法名、DTO、数据库 schema、metadata/organize journal 格式和 token 算法；
- 不改变 metadata apply 的串行文件写入、batch checkpoint、sidecar 临时文件和
  rollback/冲突语义；
- 不改变 online provider 的专辑级串行检索策略；
- 不改变 `track_vocal` 人工/模型分类规则，以及 metadata/tag 写入对分类零副作用的约定；
- 不改变 organizer 的 `mode: album` 分类目录、`(Instrumental)` 标签写入、CUE 规则、
  共享封面和回滚语义；
- 模块拆目录后通过 `mod.rs` + `pub use` / `pub(crate) use` 保持既有 import 路径；
- 跨平台文件 I/O 规则继续遵守 `AGENTS.md`（Windows 可写句柄后再 sync、
  `PathBuf`/`Path::join`/`temp_dir` 路径构造）。

每步提交前运行：

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

拆分后的验收除现有单测外，还应保留/补充：

- metadata：inventory/plan 多文件哈希确定性与 token 稳定性、batch apply/rollback、
  sidecar 冲突、journal status cache；
- organize：album plan 的统一/混合/未知/CUE、合并已有目录、`(Instrumental)` 写标签、
  rollback 恢复标签与文件、probe cache 失效；
- stage：shader 编译/不支持声明/matrix 重写/错误位置，scene sanitize 与编辑写回；
- UI：tools 各状态卡片、stage 编辑器写入、spatial 各卡片消息映射、headless capture。

---

## 8. 小结

- 当前不需要重做架构；需要的是**把小步模块化重新收口**。
- 第一优先只做 `organize.rs` 的结构化拆分；第二优先是 `metadata/plan.rs`、
  `metadata/job.rs`、`stage/shader.rs`、`ctl.rs` 和 UI 的三个视图页面。
- 拆分顺序应先测试外移和纯移动，再提取阶段函数，最后迁移为目录模块；避免在一次提交中
  同时移动文件、改逻辑和调整公共 API。
- 不应按行数机械拆分 DTO、配置 schema、算法实现和静态数据文件。


---

## 9. P1 实施进展（2026-12-26，已完成）

- **`core/src/metadata/plan.rs`** → `core/src/metadata/plan/`：
  `mod.rs`（共享类型、inventory/plan 编排、token）、`probe.rs`、`local.rs`、`online.rs`、
  `finalize.rs`、`tests.rs`。`finalize_entry` 从约 570 行降到约 380 行，抽出
  `resolve_entry_covers`、`plan_folder_files` / `FilePlanContext`。
- **`core/src/metadata/job.rs`** → `core/src/metadata/job/`：
  `mod.rs`（MetadataJob 生命周期/状态入口）、`status.rs`（journal 摘要缓存）、
  `journal.rs`（journal 构造/临时 sidecar/清理）、`apply.rs`、`rollback.rs`、`tests.rs`。
- **`ui/src/stage/shader.rs`** → `ui/src/stage/shader/`：
  `mod.rs`、`headers.rs`、`compile.rs`、`runtime.rs`、`render.rs`、`tests.rs`
  （提交 `3148c9c`）。
- **UI 页面**：
  - `view/stage.rs` → `view/stage/{mod,overlay,editor,tests}.rs`
  - `view/tools.rs` → `view/tools/{mod,manual,vocal,metadata,organize,labels,tests}.rs`
  - `view/spatial/mod.rs` 卡片拆到 `preset/enhancement/hrtf/room/matrix/channel_eq/crossfeed/widgets.rs`
- **`v1vid/src/ctl.rs`** → `v1vid/src/ctl/`：
  `mod.rs`（参数解析 + 领域分派）、`args.rs`（输出/参数 helper/show macro）、
  `playback.rs`、`library.rs`、`lyrics.rs`、`eq.rs`、`spatial.rs`、`device.rs`、
  `vocal.rs`、`metadata.rs`、`organize.rs`、`simple.rs`。

验证结果：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、
`cargo test --workspace` 全部通过（core 550 passed / 9 ignored；UI 447 passed / 2 ignored）。


---

## 10. P2 实施进展（2026-12-26，已完成）

按“先外移测试、再按职责拆目录、保持对外路径与行为不变”的顺序完成。
提交：`b1dc955`（测试外移）、`0267bdb`（scene_edit）、`4935f9f`（library）、
`c27f29e`（stage）、`c5d06df`（spatial）、`3d50abc`（update）、`4fe47b0`（capture）、
`74aea09`（lite app）、`5f3d47c`（native DSD）、`c3e0b6f`（player 构造）、
`90f9cd6`（拆分后 clippy 清理）。

### 10.1 测试外移与纯职责模块

- `core/src/db.rs` 保留 137 行生产代码，测试移到 `core/src/db/tests.rs`。
- `ui/src/stage/scene_edit.rs` → `ui/src/stage/scene_edit/`：
  `mod.rs`（公共类型/编辑事务与共享 helper）、`buffers.rs`（Buffer/Common 与源文件）、
  `background.rs`（背景类型与参数）、`elements.rs`（层/元素/通道/数值与下拉编辑）、
  `files.rs`（场景列表/新建/shader 归属检查）、`options.rs`（下拉选项与 Display）、
  `tests.rs`（原 969 行测试）。
- `ui/src/app/services/library.rs` → `ui/src/app/services/library/`：
  `mod.rs`、`prepare.rs`（快照合并与派生缓存）、`scan.rs`、`sync.rs`（刷新/应用/墙面筛选）、
  `thumbs.rs`（墙面/专辑封面预热与分配）、`albums.rs`（专辑行/变体/播放/定位）、`tests.rs`。
- `ui/src/app/services/stage.rs` → `ui/src/app/services/stage/`：
  `mod.rs`（帧步进/响度/场景消息）、`channels.rs`（通道解析与缓存）、
  `files.rs`（场景文件读取、撤销/重做校验、切换 shader 的文件编辑）、`tests.rs`。
- `ui/src/app/services/spatial/mod.rs`：
  `mod.rs`（常量/模块入口）、`lifecycle.rs`（加载/应用/发送/预览提交/A-B/撤销重做）、
  `ir.rs`（IR/HRTF 加载与状态）、`presets.rs`（预设读写删）、`bands.rs`（EQ 频段/曲线编辑）、
  `dispatch.rs`（按状态、资产、频段、视图消息分组路由）。
- `ui/src/app/update.rs` → `ui/src/app/update/`：
  `mod.rs`（薄顶部分派）、`tick.rs`、`navigation.rs`、`library.rs`、`drawer.rs`、
  `tools.rs`、`settings.rs`、`playback.rs`、`tests.rs`。
- `ui/src/app/capture.rs` → `ui/src/app/capture/`：
  `mod.rs`（run/临时目录/清理）、`args.rs`、`snapshot.rs`、`art.rs`、
  `fixture.rs`、`program.rs`、`render.rs`、`tests.rs`。
- `v1vid-lite/src/app.rs` → `v1vid-lite/src/app/`：
  `mod.rs`（类型/常量/构造）、`events.rs`、`state.rs`、`view.rs`、
  `library.rs`、`queue.rs`、`lyrics.rs`、`playlists.rs`、`tests.rs`。
- `core/src/player/native_dsd.rs` → `core/src/player/native_dsd/`：
  `mod.rs`（入口/协程编排/AudioGuard）、`journal.rs`（设备恢复日志与启动修复）、
  `device.rs`（PipeWire/sink/card/profile/端口探测与设置）、`stream.rs`（生产者、状态机、
  passthrough 回调与 timer tick）、`tests.rs`。
- `core/src/player.rs`：`Player::new` 抽出 `recover_startup_devices` 与
  `spawn_spatial_worker`；共享状态字段仍集中在构造函数内，保持原有启动顺序。

### 10.2 保持不拆的部分

- `core/src/player.rs` 未为了拆而拆共享状态构造：`Shared` 与输出/解码线程共享大量 `Arc`
  通道，进一步拆分需要引入跨模块构造上下文，收益低于风险；只抽出了独立启动修复与空间
  IR/HRTF 后台 worker。
- `ui/src/app/ipc_queue.rs` 仍是串行队列与 outcome 状态机；按审计建议等继续增长时再拆。
- `core/src/spatial/tests.rs`、`ui/tests/stage_headless.rs` 保持纯测试文件，不作为生产模块拆分对象。
- `ui/src/stage/scene.rs`、`core/src/scan.rs`、`core/src/metadata/write.rs` 保持单一职责；
  `ui/src/app/view/eq/mod.rs` 的测试在基线时已位于同级 `tests.rs`，本轮未改。
- IPC 方法名、DTO、DB schema、journal 格式、metadata/organize 语义、分类规则均未变更。

### 10.3 验证

- `cargo fmt --all --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace`
  - core：550 passed / 9 ignored
  - UI：447 passed / 2 ignored
  - lite：14 passed；stage headless / Windows gate / 其余集成测试通过
