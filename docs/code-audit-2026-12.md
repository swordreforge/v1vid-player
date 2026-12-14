# v1vid 代码质量审计：分层与模块拆分

- 日期：2026-12-02
- 范围：`crates/v1vid-core`、`crates/v1vid-ui`、`crates/v1vid`
- 目的：找出分层和模块聚合的问题，给出可小步执行的拆分方案
- 原则：只重构结构，不改行为；每步都能编译、测试、单独提交、单独回退

## 1. 结论

**分层方向没有问题，问题在单文件体量与聚合度。**

检查过的依赖关系：

- `core` 内部无环。`analysis` 与 `spectrum` 只依赖 `decode` / `model` / `error`，不反向依赖 `player`；`player` 依赖 `eq`、`equal_loudness`，这两者不反向依赖 `player`。
- UI 侧方向正确。`view/eq.rs` 依赖 `app/eq.rs` 与 `services/eq.rs`；`services/**` 中没有任何 `view::` 引用，没有反向依赖。
- 已有的拆分是正面例子：`db/` 拆成 `db.rs` + schema/tracks/playlists/settings；`player/` 拆成 8 个子模块；`engine/handlers/` 按领域拆成 7 个。

因此这次审计不做"重新分层"，只做"把过大的模块按关注点切开"，优先处理 EQ 相关的三个文件。

## 2. 证据

### 2.1 体量

| 文件 | 行数 | 备注 |
|---|---|---|
| `core/src/eq.rs` | 2386 | 其中 930 行是测试 |
| `ui/src/app/view/eq.rs` | 1810 | 页面 + 行控件 + canvas 程序 |
| `ui/src/app/services/eq.rs` | 954 | `impl App` 52 个方法 |
| 其余 UI 文件（审计当天） | ≤ 696 | `view/shell.rs` 696、`view/settings.rs` 671 |

2026-12-14 的主题/水印刷新让 `view/settings.rs` 增长到约 1390 行、`view/shell.rs`
约 1018 行；上表保留审计当天的数字，下一次拆分评估应以当前 `wc -l` 为准。

### 2.2 方法数对比（`impl App`）

`services` 下各文件的方法数：`playback` 18、`settings` 18、`library` 12、`playlists` 10、`device` 7、`session` 1，**`eq` 52**。

`services/eq.rs` 是第二名的约 3 倍，且明显混合了五类职责：生命周期、段编辑、曲线手势、动态参数、预设管理。

### 2.3 已知耦合点（记录，本轮不处理）

- UI 直接调用 IPC 的 `api::*` 共约 60 处（`playback` 15、`eq` 11 最多）。这是 UI 直接耦合协议，但 `ctl`、daemon、UI 都依赖它，抽一层端口的收益目前不足。
- `App` 有 103 个字段（未处理）。`Message::Eq*` 的 48 个变体已收拢为 `Message::Eq(EqMessage)`，`update.rs` 只剩一个分支，路由在 `services/eq/mod.rs::update_eq`。

## 3. 拆分方案（按执行顺序）

### 3.1 `core/src/eq.rs` → `eq/`

最安全的一步：纯移动，不改逻辑。

| 新文件 | 内容 | 来源行 |
|---|---|---|
| `eq/mod.rs` | 常量、`FilterKind`、`EqBand`、`EqPreset`、`EqConfig`、`EqControl`、`impl EqControl` | 1–547、548–633 |
| `eq/response.rs` | `EqResponse` 及 `response_db` / `auto_preamp` | 456–518 |
| `eq/dsp.rs` | `identity_coefficients`、`impl Biquad`、动态常量、`Svf`、`DynamicBand`、`BandSpec`、`EqProcessor` | 634–1452 |
| `eq/tests.rs` | `#[cfg(test)] mod tests` 整体迁移 | 1453–2386 |

注意：

- `equal_loudness.rs` 只使用 `eq` 的 `Biquad` 与 `FilterKind`，拆分后仍然可用，无需改动。
- `EqResponse` 被 `EqPreset::response_db` 使用，`dsp` 使用模型类型，依赖方向为 `mod` ← `response` ← `dsp`，不产生循环。
- 测试整体先放在 `eq/tests.rs`，保持对 `pub(crate)` 和私有成员的访问，避免一次改动里同时动可见性。后续如有需要再把测试跟代码走。

### 3.2 `ui/src/app/services/eq.rs` → `services/eq/`

收益最大的一步。`impl App` 可以跨文件写，调用方与 `Message` 都不用改。

| 新文件 | 内容 |
|---|---|
| `services/eq/mod.rs` | `open_eq`、`apply_eq_loaded`、启用、预览/提交、undo/redo、`leave_eq`、`eq_ready`、`send_eq` 等 |
| `services/eq/band.rs` | 选中、增删段、类型、solo、Q/增益微调、方向键、`step_eq_band` |
| `services/eq/curve.rs` | `curve_press`、`cancel_curve_press`、`move_selected_band`、`end_nudge`、替换/新建段的辅助 |
| `services/eq/dynamic.rs` | 动态参数开关与编辑 |
| `services/eq/preset.rs` | 保存为/重命名/删除/导入/A-B/`merge_saved` |

### 3.3 `ui/src/app/view/eq.rs` → `view/eq/`

和后续交互调整最相关，放最后。

| 新文件 | 内容 | 来源行 |
|---|---|---|
| `view/eq/mod.rs` | `eq_page` 主体 | 45–461 |
| `view/eq/editor.rs` | `selected_band_editor`、`kind_row`、`dynamic_editor`、`slider_row`、`band_row`、样式结构 | 520–971 |
| `view/eq/curve.rs` | `CurveProgram`、`CurveState`、绘制、命中测试、坐标映射、`draw_readout` | 1049–1624 |

纯格式化函数（`format_freq`、`format_axis_freq`、`format_range`、`grid_frequencies`、`spectrum_db_at`）可随 `curve.rs` 走，或放进 `view/eq/format.rs`；优先选择改动最小的位置。

## 4. 测试与验证

每一步执行后：

```bash
cargo fmt --all
cargo clippy --workspace --all-targets
cargo test -p v1vid-core -p v1vid-ui
```

基线（拆分前）：core 179 通过 + 2 忽略，UI 58 通过。拆分后数量必须保持一致。

提交策略：

- 文档一个提交；
- 每个文件族的拆分一个提交（`core/eq`、`services/eq`、`view/eq` 各一个）；
- 提交信息写明"纯移动，无行为变化"；
- 每步可独立回退。

## 5. 本轮不做

- 不抽象 `api::*` 端口层；

- 不改 `app/eq.rs`（635 行，状态 + 视口数学，聚合度尚可）；
- 不调整 `App` 的 103 个字段；
- 不做任何功能性改动。

## 6. 进度记录

| 日期 | 步骤 | 提交 |
|---|---|---|
| 2026-12-02 | 审计文档 | `820f301` 之后的提交，见 `git log docs/code-audit-2026-12.md` |
| 2026-12-02 | `core/eq.rs` 拆为 model / response / dsp / tests（2386 → 684 + 53 + 745 + 931） | `ee670c8` |
| 2026-12-02 | `services/eq.rs` 拆为 mod / band / curve / dynamic / preset / spectrum（954 → 264 + 139 + 228 + 117 + 127 + 124） | `11f3aeb` |
| 2026-12-02 | `view/eq.rs` 拆为 mod / editor / format / curve / tests（1810 → 537 + 463 + 68 + 602 + 182） | `b782733` |
| 2026-12-02 | `Message::Eq*`（48 个）收拢为 `Message::Eq(EqMessage)`，`update.rs` 的 49 个分支移入 `services/eq/mod.rs::update_eq` | `4bb3358` |

每一步之后 `cargo clippy --workspace --all-targets` 无警告，core 179 + 2 忽略、UI 58 全部通过。
