# 专辑引用清单实施计划（Album References Impl Plan）

状态：**R0–R4 完成（R1 基础模块、R2 slim opt-in、R3 扫描投影/失效状态/级联、R4 失效 UI/CLI 诊断/人工移除/性能加固/真实 Mili 样本临时副本验收）（2026-12-27）**。
设计依据：@docs/library-slim-album-references-plan.md（二进制清单、自动重指向/失效/级联规则）。
本文只把设计拆成可执行任务、代码落点、契约、测试门槛和提交顺序，不重复完整设计论证；
R0 默认策略已确认，代码调用点/夹具审查见第 7 节。

## 1. 实施原则

| 项目 | 规则 |
|---|---|
| 默认行为 | 现有 slim 移出/回滚/清空语义不变；`preserve_album_entry` 默认 `false` |
| 清单格式 | `.v1vid-album-refs.bin` v1 自定义小端有界二进制；不引入 JSON/rkyv 作为磁盘格式 |
| 清单位置 | 原专辑目录；写入前校验专辑目录可写，失败直接冲突/回滚，不落备用清单 |
| 权威来源 | 清单负责持久声明；DB `track_refs` + 虚拟 `tracks` 是扫描投影/运行时缓存 |
| 身份校验 | 复用 slim 音频指纹/PCM 身份；不使用整文件 SHA-256，metadata 标签改写不应失效 |
| 自动重指向 | 显式操作走精确路径映射；重扫仅在唯一 identity 匹配时重写；0/多候选标失效 |
| 失效处理 | 保留虚拟行/快照/清单，播放与分析禁用，不自动删除物理文件或清单条目 |
| 并发 | 复用 `Engine::lock_operations`/operation gate 与后台任务互斥；停播要求沿用 slim/organize |
| 不做 | 软链接/硬链接、通用 m3u/CUE 替代、同专辑引用默认开启、跨播放器兼容、release 基准 |

实现阶段按 **R0→R4** 递增提交；每阶段结束必须通过：

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --no-fail-fast
```

涉及容器解析（清单）时按仓库规则补 `fuzz/` 目标；涉及 rkyv 快照布局时同步提升 schema 常量并
补旧版本拒绝测试；不运行 release 构建/基准，除非用户明确要求。

## 2. 可复用基础与代码落点

### 2.1 新增文件

- `crates/v1vid-core/src/references/mod.rs`
  - 独立于 `slim` 的公共入口：`ReferenceManifest`、`ReferenceEntry`、`ReferenceIdentity`、
    `ReferenceState`、`ReferenceStore`/解析函数；供 scan/player/organize/slim/metadata 调用。
  - 不依赖 `slim` 内部模块的反向引用；身份计算通过窄接口调用现有指纹/PCM 工具。
- `crates/v1vid-core/src/references/manifest.rs`
  - v1 二进制 header/string table/fixed record 编解码、规范排序/字符串去重、SHA-256（复用
    `ring`/现有 hash 辅助）、大小/数量/下标/UTF-8/保留位边界检查、原子写与隐藏属性/fsync。
  - 提供只读 debug dump（文本/JSON）供 CLI/测试；不作为磁盘读写路径。
- `crates/v1vid-core/src/references/identity.rs`
  - `ReferenceIdentity` 构造/校验、指纹版本与 PCM 身份规则、缓存 quick path（size/mtime/inode）；
   按候选集计算 identity 的有界 helper。
- `crates/v1vid-core/src/references/resolve.rs`
  - 清单解析 → `ResolvedReference`；路径规范化/root 校验；keeper 缺失/变化/歧义/碰撞/链状态；
    唯一 identity 自动重指向决策；DB 投影输入。
- `crates/v1vid-core/src/references/cascade.rs`
  - 纯路径/记录重写计划：keeper 移动、专辑目录移动、虚拟路径移动、重指向后的清单+DB+歌单/
    队列变更集合；为 slim/organize 提供事务输入。
- `crates/v1vid-core/src/references/journal.rs`
  - 清单 before/after 检查点、校验/恢复、冲突检测；与 slim/organize journal 的嵌入结构。
- `crates/v1vid-core/src/references/tests.rs` + `crates/v1vid-core/tests/fixtures/references/`
  - 二进制 golden bytes、截断/错误字节、路径/平台/重指向/级联单元/集成夹具。
- `crates/v1vid-core/src/db/references.rs`
  - `track_refs` SQL、虚拟 Track 查询/upsert/remap/mark state、按 keeper/manifest/identity 查询。
- `crates/v1vid-ui/src/app/view/tools/slim.rs` 的引用计划选项/预览在 R2 修改；若 R4 展示引用
  失效/移除，可增 `crates/v1vid-ui/src/app/view/references.rs` 或在专辑页扩展。

### 2.2 修改现有文件

| 文件 | 任务 |
|---|---|
| `core/src/model.rs` | 增加 `TrackReference`/`TrackKind`/`ReferenceState` 信息；禁止用 `media_path` 复用表达引用；`Track::media()` 只对 active reference 返回 keeper；查清 CUE span 与 reference 的互斥语义 |
| `core/src/api/dto.rs` | `LibraryTrack`/`LibraryRow` 可选引用状态/keeper/失效原因；`SlimRemoval.preserve_album_entry`、`SlimPlanEntry`/summary 引用预览；API JSON 默认向后兼容；所有未用字段默认/跳过序列化 |
| `core/src/ipc/protocol.rs` | 若 `LibraryTrack` rkyv 布局变化，递增 snapshot/queue/playlist/sync schema 常量；保留旧 schema 拒绝测试 |
| `core/src/db/schema.rs`、`core/src/db.rs` | 新增 `track_refs` 表和索引的 `Db::migrate` 迁移；新库 schema 同步；DB migration 测试 |
| `core/src/db/tracks.rs` | 列表/快照/按路径查询 join reference；引用更新不误删 `track_vocal`/响度；tombstone/revision 一致性 |
| `core/src/db/slim.rs` | slim apply/rollback 事务中虚拟 Track/`track_refs` 的转换、恢复与精确快照；与歌单/队列/cascade 同事务 |
| `core/src/db/organize.rs` | organize 路径迁移重写 `track_refs`/虚拟 path；journal 恢复 |
| `core/src/scan.rs`、`core/src/scan/track.rs`、`core/src/album.rs` | 发现/解析清单、扫描后投影虚拟行、碰撞真实文件优先、`remove_missing` 覆盖虚拟路径、递归目录忽略清单文件；`rescan_paths` 对清单/受影响目录的处理 |
| `core/src/player.rs`、`core/src/engine/handlers/player.rs`、`core/src/engine/handlers/playlist.rs` | `Track::media()` 用于解码/转码/频谱/响度；拒绝播放 invalid reference；CUE span 展开/队列 remap 与引用区分；已存储的歌单/队列虚拟 path 保持可解析 |
| `core/src/engine.rs`、`core/src/engine/handlers/{library,slim}.rs` | 扫描/播放解析/引用修复入口的 operation gate；旧 daemon/unknown method 错误语义；slim plan/apply 参数与引用检查 |
| `core/src/slim/{analysis,plan,apply,journal,job,tests}.rs` | 分析跳过 reference 物理候选；opt-in preserve 计划校验/identity；apply/rollback 清单检查点；journal 版本升级或安全兼容；测试 |
| `core/src/organize/{plan,plan_album,plan_album_split,apply,rollback,fs_ops,journal}.rs` | 移动 keeper/专辑目录时级联清单与引用行；清单文件随目录移动/原子写；journal 快照与恢复测试 |
| `core/src/metadata/{inventory,plan,apply,write,journal}.rs` | 跳过虚拟曲目/清单 sidecar；metadata 改写 keeper 后引用保持 active 的校验测试 |
| `core/src/vocal.rs`、`core/src/analysis.rs` | 跳过 reference 虚拟行；分类路径聚合到 keeper；不生成重复 `track_vocal` 判决 |
| `core/src/lyrics_lookup.rs`、`core/src/spectrum.rs` | 解析 active reference 的 keeper 媒体；失败明确错误/不读错文件 |
| `core/src/api/{client,mod}.rs`、`core/src/engine/handlers/library.rs` | 若 R4 增加 `library.refs.list/verify/remove` 则接入路由/客户端；R2 扩展现有 slim DTO 不需要新路由 |
| `crates/v1vid/src/ctl/{slim,mod}.rs` | slim plan 显式 preserve 选项；可选 `ctl refs list|verify|remove` 排错/人工移除失效条目 |
| `v1vid-ui/src/app/{services/slim,view/tools/slim}.rs` | 计划中按条目勾选“保留专辑条目（引用清单）”、清单写入/冲突/引用预览；失效标记与人工移除（R4） |
| `v1vid-ui/src/app/view/album.rs`、`app/services/library/*` | 专辑详情/曲目行展示引用标识与失效原因；失效条目不参与播放（R3/R4） |
| `v1vid-ui/src/app/view/form_cache.rs` | 所有新增引用预览/失效状态加入 fingerprint，避免 lazy 页面不刷新 |
| `docs/library-slim-album-references-plan.md` 等 | 实现后回填状态/实际字段/测试；不改变前置 slim 语义 |

## 3. 数据结构与契约（实现时冻结）

### 3.1 清单 v1

严格按设计文档 §3.2：80 字节 header（`V1AR`/version=1/flags=0/header_len=80/
payload_len/ref_count/string_count/string_blob_len/record_size/updated_at/checksum/reserved[8]）；
payload 为 string table、固定 record、UTF-8 blob；规范排序；SHA-256 覆盖 checksum 置零后的
整个文件。实现初始先写死 `record_size` 常量并加入 golden bytes 测试，再接入 writer。

### 3.2 DB `track_refs`（草案）

```sql
CREATE TABLE IF NOT EXISTS track_refs (
  id                 TEXT PRIMARY KEY,
  virtual_path       TEXT NOT NULL UNIQUE REFERENCES tracks(path) ON DELETE CASCADE,
  album_manifest     TEXT NOT NULL,
  album_dir          TEXT NOT NULL,
  keeper_path        TEXT NOT NULL,
  identity_kind      INTEGER NOT NULL,
  identity_algorithm TEXT NOT NULL,
  identity_value     BLOB NOT NULL,
  duration_ms        INTEGER NOT NULL,
  state              TEXT NOT NULL,       -- active | invalid
  invalid_code       TEXT,
  invalid_detail     TEXT,
  checked_at         INTEGER NOT NULL DEFAULT 0,
  created_at         INTEGER NOT NULL,
  updated_at         INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_track_refs_keeper ON track_refs(keeper_path);
CREATE INDEX IF NOT EXISTS idx_track_refs_manifest ON track_refs(album_manifest);
CREATE INDEX IF NOT EXISTS idx_track_refs_identity
  ON track_refs(identity_kind, identity_algorithm, identity_value);
```

迁移放在 `Db::migrate`，新建库 `SCHEMA` 同步；`tracks` 仍按虚拟 path 保存展示行，待扫描后
由 `track_refs` join 成 `Track.reference`。不把清单状态写回清单的正常成功路径只在 DB；显式
重指向/删除 ref 才原子改清单。

### 3.3 DTO/API 变化（均为显式契约）

- `TrackReference` / `ReferenceState` / `ReferenceInfo` 内部模型；JSON DTO 字段带
  `#[serde(default, skip_serializing_if = "Option::is_none")]`。
- `LibraryTrack` 新增可选 `reference_state`、`reference_keeper`（字符串表下标）、
  `reference_invalid_code`；所有二进制 schema 常量随之递增，旧 schema 报错并提示更新组件。
- `SlimRemoval.preserve_album_entry: bool`（默认 false）；`SlimPlanEntry` 增加清单/ref 预览；
  `SlimPlanSummary` 增加引用计数/字节/冲突摘要；`SlimStatus` 可增加引用操作阶段/错误（如需
  仍以不改旧字段语义为限）。
- 若 R4 增加引用管理 API，命名为 `library.refs.list/verify/remove`（只读或显式 remove，
  不自动删物理文件）；提供 CLI `ctl refs` 和 UI 失效操作时再冻结具体参数。

## 4. 分阶段任务与提交顺序

### R0：决策冻结与基线（已完成审查，待进入 R1）

- [x] 确认设计文档 §11 六条默认策略（2026-12-27）；结论见设计文档 §11“已确认”。
- [x] 列出受 `media_path`/`media()`/`cue_span()` 影响的调用点并分类，审计表见 §7.1。
- [x] 定义验证夹具范围（复用 `tests/fixtures/slim/` + 临时目录，见 §7.2）；未引入任何真实歌曲。
- 退出条件：默认策略确认；调用点清单无遗漏；不改运行代码。

### R1：独立 `references` 模块 + 二进制清单 + DB 迁移

- [x] 实现 `references/manifest.rs` binary encode/decode/checksum/limits/atomic write/
      hidden attr；`identity.rs` 身份结构/校验（指纹/PCM 身份 quick-path 缓存接入留 R3）；
      `resolve.rs` 路径安全/状态机纯函数；`cascade.rs` 纯重写计划；`journal.rs` 清单检查点；
      已用单元测试冻结契约（见 §8）。
- [x] 新 DB 表/索引迁移 + `db/references.rs` CRUD/查询；测试覆盖旧库缺表重开补齐、重复
      打开幂等、外键级联删除、重复虚拟路径/非法 identity 拒绝（见 §8）。
- [x] `TrackReference`/`Track::media()`/模型字段；API DTO 引用字段与 rkyv snapshot/queue/
      playlist/sync schema 递增到 2；R0 已完成 `media_path.is_some()` CUE 调用点审计，
      各调用点改用显式 reference/CUE 谓词按 R3 落地（本阶段不接扫描/播放行为）。
- [x] `fuzz/fuzz_targets/album_refs.rs` + `fuzz/corpus/album_refs/seed` + `scripts/fuzz.sh`
      注册 + `fuzz/README.md`；补 corrupt bytes/截断/超长/非法 magic/版本/flags/偏移/UTF-8/
      路径/重复 id/path/非法 identity/golden bytes/Windows 隐藏属性测试（fuzz campaign 因
      仓库不发 release 构建规则未在本轮运行，仅编译 target/seed 解码测试）。
- 退出条件：`cargo test -p v1vid-core references`（11 项）与 core/UI 全套通过；
      `cargo check --manifest-path fuzz/Cargo.toml --bin album_refs` 通过；清单写入无 UI
      线程参与；未新增第三方依赖。fuzz 实跑留待允许 release/fuzz harness 时用
      `./scripts/fuzz.sh` 验证。

### R2：slim opt-in 生成/回滚引用（先不接自动重指向/扫描器投影）

- [x] `slim::analysis` 跳过 DB 中 `reference` 虚拟行（`list_tracks` 投影 `track_refs` 引用状态），
      不参与 E1/E2/E3/E4/硬链接，并新增 `skipped_reference` 跳过统计/测试（UI 同步展示）。
- [x] `SlimRemoval.preserve_album_entry`：计划校验跨专辑/非 CUE/DSD/普通文件、音频 identity 可用、
      清单格式/路径安全/写入权限、虚拟路径无碰撞；token 绑定 preserve 标记、清单 before/after/
      ref id/keeper identity/metadata。
- [x] `slim::apply`：journal v2 记录清单 before/after/ref/checkpoint/重指向；移动完成后原子写清单、
      单事务转换原 Track 为虚拟行并插入 `track_refs`、preserve 保留歌单/队列虚拟 path、非 preserve
      维持原 remap 策略；失败/取消回滚恢复清单原字节/文件/DB；取消与崩溃恢复测试通过。
- [x] `slim::rollback`/启动恢复：恢复清单字节/删除新清单；恢复真实文件/Track/vocal/歌单/队列；
      清单被外部修改/损坏或关联文件冲突时冲突保留现场不覆盖；journal v1 兼容读取并恢复历史操作、
      v2 写入与校验测试。
- [x] 旧默认测试：不勾选 preserve 的现有 slim 测试全部保持原行为；`SlimPlan` 条目/摘要、CLI、UI
      显示引用 token 选项、清单路径/id/新建合并预览；`ctl slim plan --remove ... --keeper ...
      --preserve-album-entry` 显式 flag（apply 仍走计划 token + `--confirm`）。
- [x] 引用 keeper 保护：slim plan 发现被移出的 keeper 被 `track_refs` 引用时冲突
      `keeper_referenced`，除非同计划存在 identity 完全相同的替代 keeper 并完成清单+DB 级联
      重指向；apply/rollback 及冲突测试通过。
- 退出条件：完整创建→回滚/崩溃恢复/取消/keeper 冲突测试；cross-module journal 预检仍通过；
      不勾选时现有 slim 测试零回归；二进制清单/DB/文件三方一致性测试通过（见 §9）。

### R3：扫描投影、失效状态、自动重指向、级联

- [x] `scan.rs` 发现/解析清单（只读/按需写重指向）、碰撞检查、投影虚拟 Track/`track_refs`、
      `remove_missing` 保护、`rescan_paths` 边界；DB 删除重建后从清单恢复测试。
- [x] `resolve.rs` 状态机/身份 quick path/唯一候选重指向；失效 code（missing/changed/
      ambiguous/outside/not_regular/collision/chain/algorithm_unavailable/manifest_unwritable）
      在 DB/API 可见；失效不删除任何文件/不覆盖真实 collision 文件；`track_refs` 增加
      keeper size/mtime 校验缓存列与迁移。
- [x] `organize` 级联：移动 keeper 文件/专辑目录、split/rename、文件与目录拷贝保留清单；
      清单+refs+虚拟 path+歌单/队列改写；journal before/after 清单字节与启动恢复；测试
      移动后引用仍 active、回滚完全恢复、外部清单修改冲突保留。
- [x] `metadata` 改写 keeper 标签后 identity 仍 active；metadata 跳过虚拟条目/清单；
      `vocal` 映射到 keeper、无重复判决；`player`/`spectrum`/`lyrics` 使用 `Track::media()`
      且 invalid 拒绝播放并返回明确错误；lyrics 虚拟路径 sidecar 优先、keeper 内嵌回退。
- [x] 跨模块互斥/恢复顺序：slim/organize/metadata/scan 的 operation gate 矩阵；启动恢复
      按 organize → metadata → slim 排序（后两者等待前序）；冲突不覆盖外部改动。
- 退出条件：扫描/DB 重建、失效矩阵、唯一重指向/0/多候选、metadata 改写、organize 级联、
  跨界播放拒绝、跨模块恢复顺序均落确定性测试；Windows 路径/原子替换/隐藏属性逻辑保持
  平台守卫；重复恢复幂等（见 §10）。

### R4：UI/CLI 体验、失效修复、性能与验收

- [x] 工具页计划面板：“保留专辑条目（引用清单）”开关（R2 已落为全局 opt-in，仅跨专辑请求
      生效，默认关闭）及计划清单路径/合并或新建/冲突/ref 预览；分类折叠加载不影响
      `form_revision`；`form_revision` 覆盖新增引用状态。
- [x] 专辑详情/曲目行显示引用标识（`专辑引用`/`引用失效：<原因>`）与失效原因，播放按钮对
      invalid 不绑定点击（引擎同样明确拒绝）；队列/歌单行追加徽标并禁用失效项播放；两击确认
      的人工“移除引用”（显式，仅删清单条目/虚拟行，不删物理文件）与
      `ctl refs list|verify|remove <id|path> --confirm`；`library.refs.list/verify/remove`。
- [x] 扫描/重指向性能：仅在 unresolved/文件变化时解码 identity（未变 keeper 走
      size/mtime 快速路径），跨条目/候选共享 identity 缓存，候选按声明时长 ±2 s 窗口过滤并设
      256 条防御上限；新增 debug/测试计数断言与大清单/候选上限回归（不跑 release）。
- [x] 真实样本验收：只读盘点真实 Mili 跨专辑重复样本（未改真实文件/真实库）；以 ignored
      测试把真实 Mili FLAC 复制到临时目录完成 apply/rollback/失效/恢复/唯一重指向/清空隔离区
      不影响引用/显式移除/歌单与分类与快照核对；源文件哈希不变；真实曲库非只读操作仍待用户
      显式确认。
- 退出条件：真实用户确认后才在真实曲库执行非只读操作；更新设计文档状态、AGENTS、
      feature-status、docs/PROGRESS、ui-architecture 与 runbook/排错说明。

## 5. 测试与验收门槛（最小集）

| 阶段 | 必须通过 |
|---|---|
| R1 | 二进制 golden/极限/损坏字节/fuzz；路径穿越/符号链接/越界/Windows 隐藏属性；DB migration 幂等；模型/schema 旧版本拒绝 |
| R2 | slim opt-in 完整 apply/rollback/取消/启动恢复；清单 before/after 精确恢复；默认-off 全回归；keeper 引用保护；跨模块日志冲突 |
| R3 | 扫描/DB 重建投影；失效状态矩阵；唯一自动重指向/0/多候选；metadata 改写不失效；organize 级联与回滚；跨界播放拒绝；跨模块并发 |
| R4 | UI 计划预览/失效展示/移除引用；CLI 诊断；Mili 样本核验；平台/性能/文档收口 |

提交规则：每个阶段至少一个独立 commit，不把代码/R1 与行为开关混在一个大提交；阶段内先
冻结契约/测试，再接入调用点；未通过当前阶段门槛不启用下一阶段入口。

## 6. 风险与回退阀

- **兼容性**：`track_refs` 是新增表，旧版本 daemon 不应看到/破坏清单；rkyv schema 变化会
  拒绝旧二进制快照，必须与客户端升级一起发布；清单文件保持未知版本原样不覆盖。
- **数据安全**：清单写入/数据库变更/文件移动必须通过 journal；任何失败路径先恢复文件与
  清单原字节；失效引用只标记不删除。
- **清单垃圾/膨胀**：单目录 1 MiB/1024 条上限；超限冲突要求人工/后续归档，不静默截断；
  失效引用可由用户显式移除，不在普通扫描自动清理。
- **无法推广真实样本前**：R2 仅提供显式 opt-in 的本地临时目录测试；R3/R4 真实验收前不要
  对真实曲库打开 preserve 选项。

## 7. R0 审查记录（2026-12-27）

### 7.1 `media_path` / `media()` / `cue_span()` 调用点审计

审查方式：`rg -n "media_path|\\.media\\(\\)|cue_span\\(\\)" crates/v1vid-core/src
crates/v1vid-ui/src crates/v1vid-lite/src crates/v1vid/src -g '*.rs'`，逐项按“CUE 语义 /
音频实际路径 / 引用投影”分类。

| 调用点 | 当前行为 / 引用风险 | R1–R3 处理 |
|---|---|---|
| `model.rs` `Track::media_path/media()/cue_span()` | `media()` 只走 `media_path` 或 `path`，无引用概念；`media_path` 语义=CUE 媒体 | 新增显式 `reference`/`ReferenceState`（不用 `media_path` 表示引用）；`media()` 对 active reference 返回 keeper；`cue_span` 继续只服务 CUE；补模型单测 |
| `api/dto.rs` `LibraryTrack.media_path`、`LibraryRow::{media_path,media}`、`from_tracks`、`merge_delta`/remap | 快照只保存 `media_path`，虚拟引用状态/keeper 无法传递；remap 不会改引用 keeper | 增加引用状态/keeper/invalid code 字段与字符串表映射；`LibraryRow::media()` 解析 active keeper；rkyv schema 递增；同步/增量在状态变化时推送更新 |
| `scan.rs` `cue_spans`、`remove_missing`、`rescan_paths` | **关键风险**：`remove_missing` 用 `Path::new(path).exists()` 判断普通行存活，虚拟引用 path 不存在会被每次扫描删除；清单文件可能位于无音频目录 | 扫描阶段发现清单并投影虚拟行/`track_refs`；`remove_missing` 用“清单仍在/条目仍声明”保护虚拟 path（无效引用也保留）；冲突真实文件优先；本目录清单写入/重指向原子化 |
| `scan/track.rs`、`scan/cover.rs`、`album.rs` `album_dir_for_media`/`track_key_mix`/`group_is_cue` | 读轨/封面只看实际文件；`track_key_mix` 用 `media()`/`media_path`，引用状态变化可能不刷新专辑缓存；`group_is_cue` 用 media 重复判断 | 引用行不出现在普通文件扫描；`track_key_mix` 纳入 reference id/state/keeper 版本（或引用行专用 key）；`group_is_cue` 以 CUE 字段判断，避免 active reference media=keeper 被误判 CUE/错组 |
| `player/playback.rs`、`player/native_dsd/mod.rs` | 所有解码/DSD/span 读取用 `Path::new(track.media())` 与 `cue_span()` | 对 active reference 使用 `media()` keeper + 无 span；invalid 在进入播放/解码前拒绝；CUE 与 reference 明确互斥（本版不允许 DSD/CUE 引用）；队列缓存/重定位保留引用字段 |
| `engine/handlers/player.rs` `player_play`/`resolve_track_path`/`resolve_paths` | `media_path.is_none()` 才展开 CUE；`resolve_paths` 对不存在路径尝试重新 `scan::read_track`；invalid reference 若未拦截可能重复/报无关错误 | 用 `cue_span`/`is_cue`/`reference` 明确分流；先查 DB 虚拟行并拒绝 invalid（`reference_invalid` 原因）；不尝试把虚拟 path 当普通文件 `read_track`；检查 `player.play/queue/spectrum` 入口 |
| `player.rs` `relocate_paths`、`remap_queue_snapshot`、`restore_queue_snapshot` | 只重写 `path`/`media_path`/album/cover；引用 keeper 字段不会重映射 | `cascade` 输出虚拟 path/keeper 映射；`relocate_paths`/snapshot 同步改 `reference.keeper_path`，队列当前曲目保留状态；测试 rollback/队列 |
| `slim/analysis.rs` `snapshot_tracks` | 只跳过 CUE/符号链接/缺失/零字节，会把虚拟 reference 当物理文件，可能报缺失或参与重复候选 | 跳过 `reference.is_some()` 并增加跳过统计/测试；`tracks_scanned` 口径明确（物理曲目/总行） |
| `slim/plan.rs` `build_plan`/`validate_revalidated_plan` | 只拒绝 CUE/media_path；可能允许 reference 作为 remove/keeper 或删除被引用 keeper | 拒绝 reference remove/keeper；检查 keeper 被引用保护与同计划替代 keeper 级联；计划 token 绑定清单/identity/ref id |
| `slim/apply.rs`/`journal.rs`/`job.rs`/`db/slim.rs` | 只快照 `tracks`/`track_vocal`/歌单/队列；删除 remove 行没有清单/ref 快照；旧 journal 不认知清单 | journal 保存清单 before/after/ref 检查点并升版本（旧 daemon 拒绝未知版本）；apply 原子写清单+虚拟行/refs+歌单/队列策略；rollback/恢复精确恢复；`track_refs` FK/事务一致 |
| `analysis.rs` `run_analysis` | `db.list_tracks()` 包含虚拟行；`set_loudness(track.media())` 会把 keeper 当成当前 track 写，reference 行自己的响度缺失/陈旧 | 跳过 reference 行或显式映射到 keeper 且不产生虚拟行重复测量；专辑聚合按 keeper/virtual 语义测试；不调用 `set_loudness` 写虚拟 path |
| `vocal.rs` `run_vocal`/`analyze_track`、`db/vocal.rs` | `list_tracks()` 包含虚拟行；`track.media()` 指向 keeper 会为虚拟 path 写第二份 `track_vocal`；人工/模型查询按 path | 跳过 reference 分析；分类查询/手动 correction 解析到 keeper（或统一只读映射）；无重复判决测试 |
| `spectrum.rs` `track_key`/缓存/`Reader::open_span` | `track_key` 含 media/mtime/size；reference 的虚拟 path 与 keeper 变化/失效可能造成陈旧缓存或读 keeper | `track_key` 纳入 reference id/state/keeper 版本；active 用 keeper；invalid 返回不可用；不缓存失效结果或密钥带状态 |
| `metadata/plan/probe.rs` `collect_groups`/`is_cue`、`metadata/{inventory,plan,write,journal}` | 用 `track.media()` 分组，会把虚拟引用归到 keeper 专辑；metadata inventory 可能扫描虚拟 missing path；写 keeper 标签会改变文件 mtime/hash，若引用按文件 hash 会误失效 | metadata 显式跳过 reference 行/清单 sidecar；keeper 标签写入后引用按音频 identity 校验仍 active；`rescan_paths` 不丢 ref；测试 metadata 改写 keeper |
| `organize/index.rs` `directory_stats`、`organize/plan*.rs`、`probe_cache.rs`、`fs_ops.rs`、`db/organize.rs` | 目录统计会把隐藏清单算进 bytes/files；`track.media()` 分组可能把引用归到 keeper 专辑；tag write 对 virtual path 无文件；archive/move 需携带清单并改 `track_refs`/virtual path；现有 `copy_symlink` 只处理 symlink，普通清单文件靠目录递归复制但 journal/token 未记录 | `directory_stats` 明确是否排除隐藏清单（建议排除并在预览单列）；organize plan 跳过虚拟行进入普通 move/tag，新增引用 cascade 计划；目录移动/复制随带清单并 journal before/after；keeper 移动重写清单/ref/歌单/队列；rollback 恢复 |
| `organize/plan_album*.rs`/`plan_file.rs` `track.media_path.is_some()`、`media_old_path.strip_prefix(source_dir)` | 用 CUE media 映射路径；若 reference 的 `media()` 是 keeper，会错误按 keeper 目录生成移动/标签计划；`media_path` 判 CUE 会误判 | 用 `track.is_cue()`/`cue_span` 区分；引用虚拟条目随专辑目录移动只更新 virtual path/manifest；keeper 移动按 cascade 更新引用；不生成 keeper 标签写入到虚拟条目 |
| `db/tracks.rs` `set_loudness`/`spans_for_media_many`/`paths_under_root`/`search` | `set_loudness` 用 `path OR media_path` 更新；`paths_under_root` 返回 `(path,media_path)` 无法区分虚拟引用；搜索 SQL 查 media_path | 新查询 join `track_refs` 返回 reference 状态；响度/分类跳过或映射；搜索保留 virtual path 命中（可按需匹配 keeper 名）；`remove_missing` 用新路径信息 |
| `db/organize.rs`、`db/slim.rs`、`api/dto.rs` `LibrarySync` 同步 | 路径/专辑 remap 只更新 tracks/playlists；虚拟引用状态变化不一定推进 revision/墓碑；`track_refs` FK 需清理 | 新增 `db/references.rs` cascade 原语；所有影响引用的路径/状态变化在同一事务 bump `library_revision` 并让快照缓存失效；删除虚拟 path 写 tombstone；回滚恢复引用/队列 |
| `lyrics_lookup.rs`、`lyrics` sidecar | 用 `track.path` 查歌词/胶水路径；引用虚拟 path 可以命中专辑内 `.lrc`，但内嵌歌词/在线缓存可能应读 keeper；写歌词标签不能写到虚拟 path | 明确策略：virtual path sidecar 优先，回退 keeper 内嵌；在线查询以 keeper 音频身份；不写引用 path 标签；单测 |
| `paths.rs` / `cache.rs` | 无 media_path 依赖；引用清单不进 `cache_dir`（在专辑目录） | 不新增 paths 目录；`cache` 继续 advisory；清单路径加入 journal/排除规则 |
| `slim/purge.rs`、`slim/journal.rs` 的 purging 恢复 | purge 只删除隔离区文件，不碰 track_refs/清单（引用只指向 keeper），预期无改动 | 回归测试：purge 隔离区后引用仍 active/可播放；purge 不把引用当引用目标 |
| `engine.rs` / handlers 后台互斥 | `reject_background_before_slim`/`reject_while_*` 需覆盖引用清单写入/级联路径（发生在 scan/organize/slim/metadata） | 复用现有 operation gate；新增引用写路径加入互斥矩阵与 `files_busy` 讨论（仅当写清单可视为写任务） |

### 7.2 审查结论与必须提前固定的接口

1. **`TrackReference` 必须是显式一等字段**：`Track`（模型/DTO）、`track_refs` 表、`Track::media()`、`LibraryRow` 一致；禁止靠 `media_path` 复用 CUE 语义。先做纯模型/编解码/解析 R1，再接扫描/播放。
2. **`scan::remove_missing` 与版本投影是最大数据安全点**：R3 接入前必须先把“清单声明覆盖虚拟 path”测试跑通，否则一次扫描会删掉所有虚拟曲目；且引用状态/keeper 变化必须 bump revision 并推送快照。
3. **分析/元数据/整理默认跳过虚拟引用，只由 cascade 更新**：响度、vocal、metadata、slim 分析不能把虚拟 path 当真实音频重复处理；metadata 改写 keeper 标签必须按音频 identity 保持 active（反对用文件 SHA-256）。
4. **CUE 判别统一为 `cue_span()/is_cue_media`，引用判别统一为 `reference`**：审计发现 CUE 与引用混用会导致 player_play/resolve_paths、slim plan、organize plan_album/probe 误判；R1 先抽辅助谓词并加单元测试再替换调用点。
5. **organizer 需要引用级联的独立计划项**：目录复制/重命名要携带隐藏清单，journal/token 必须覆盖清单 before/after；虚拟条目随专辑目录移动，keeper 移动重写清单/ref；不能在现有 tag/move 循环里隐式处理。
6. **歌词/封面/技术字段策略在 R3 实现前落测试**：推荐 virtual path sidecar 歌词优先、keeper 内嵌回退；展示字段用快照，技术字段从 keeper 刷新；不向虚拟路径写标签。
7. **purge 依赖已收敛**：清空隔离区只删隔离文件，不触碰 keeper/清单/`track_refs`；R2/R3 仅需补回归测试确认引用仍 active。

### 7.3 R0 夹具矩阵（已确定，R1 开始落 fixture/测试辅助）

复用 `crates/v1vid-core/tests/fixtures/slim/` 的真实编码文件（FLAC 44.1/48k、MP3 128/320、
AAC 128、Opus 128、异曲、partial）和 `tests.rs` 的临时目录/临时 SQLite 辅助，不引入真实
受版权歌曲：

| 夹具 | 构造 | 用途 |
|---|---|---|
| REF-FIX-01 | 同一确定性 WAV 复制到两个专辑目录（不同路径、同 metadata/封面） | 同字节 E1 生成的 reference、manifest 创建/回滚/重扫重建 |
| REF-FIX-02 | 同一音频不同容器（WAV 与 FLAC / 复制现有 slim fixture 到另一目录） | E2/同录音不同标签场景：快照保留原专辑显示，keeper identity 校验 |
| REF-FIX-03 | 同曲有损/无损（复用 MP3/AAC/Opus/FLAC fixtures 分放两个专辑目录） | E3/E4 跨专辑 opt-in 引用、原 metadata 快照/质量字段刷新策略 |
| REF-FIX-04 | 两专辑目录 + 第二目录脏度/缺目录/只读权限（测试进程权限允许时） | 清单写入失败冲突/回滚、虚拟路径碰撞 |
| REF-FIX-05 | 手工构造二进制 manifest：有效 golden bytes、截断/checksum 错、未知版本/flags、重复 id/path、非法 UTF-8、越界路径、符号链接、keeper 缺失/被改、两候选同 identity | R1 解析/安全/fuzz 种子；R3 状态机/重指向/级联 |
| REF-FIX-06 | 一个 keeper 放入 playlist/当前队列、第二个虚拟路径放入 playlist；含 track_vocal 人工判决 | R2/R3 队列/歌单改写、分类映射、恢复精确性 |
| REF-FIX-07 | 临时目录 + `slim::apply` 结果（applied journal + quarantine 文件）再生成 reference，随后 purge | purge 不影响引用、journal/清单/DB 三方一致性 |

R0 退出确认：默认策略已定、调用点审计完成、夹具矩阵已定义；以上仅为文档审查，
没有修改运行代码、DB schema、IPC/DTO 或真实曲库。

## 8. R1 实现记录（2026-12-27）

已完成独立基础模块与 DB 迁移，尚未接入 slim/scan/player 行为开关（R2/R3）：

- **新增模块**：
  - `core/src/references/identity.rs`：`ReferenceIdentity`（fingerprint/PCM kind、算法
    id、32 字节摘要、duration_ms）、校验（kind/algorithm 一致、非零摘要、非零时长）。
  - `core/src/references/manifest.rs`：`.v1vid-album-refs.bin` v1 80 字节 header（`V1AR`/
    version/flags/长度/数量/record_size/updated_at/checksum/reserved）、fixed 124-byte
    record、UTF-8 字符串表/blob、规范排序/去重、SHA-256（checksum 字段置零）校验、大小
    （1 MiB/1024 条/4096 字节字符串）与全部边界检查、原子写 temp+fsync+replace、Unix
    点文件/Windows hidden 属性（OpenOptionsExt attributes）、读取拒绝 symlink/非普通/
    超限、debug JSON、upsert/remove 条目 API。
  - `core/src/references/resolve.rs`：虚拟路径单组件/keeper 相对路径语法检查、canonical
    路径 roots 范围校验、虚拟路径真实文件碰撞/keeper 缺失/非普通/越界/身份变化状态解析、
    注入式 identity 校验回调、`choose_unique_candidate`（唯一/缺失/歧义）。
  - `core/src/references/cascade.rs`：lexical normalize/relative path、`rewrite_keeper_moves`、
    `rewrite_manifest_move`、`rewrite_virtual_paths` 纯改写 helper。
  - `core/src/references/journal.rs`：manifest before/after 原始字节检查点、恢复（原本不存在
    则删除新清单）。
  - `core/src/db/references.rs` + `db/schema.rs`：`track_refs` 表/3 索引（FK 到
    `tracks.path` ON DELETE CASCADE，identity_value 长度/state CHECK）、CRUD/按 virtual/
    keeper/manifest 查询/状态更新/删除；`Db::migrate` 由 schema 幂等建表，测试覆盖旧库缺表。
- **模型/DTO/快照兼容**：
  - `model::Track.reference: Option<TrackReference>`（显式区分 CUE `media_path`），active
    reference 的 `Track::media()` 返回 keeper，invalid 不解析；`is_reference*`/
    `reference_state` helper。
  - `LibraryTrack` 增加 `reference_state/reference_keeper/reference_invalid_code`（JSON 默认
    缺省），`LibrarySnapshot::from_tracks`/`merge_delta`/`LibraryRow` 支持 keeper 字符串表
    映射、状态/失效原因查询和 `media()` 解析；rkyv snapshot/queue/playlist/sync schema
    常量从 1 升到 2（旧 schema 拒绝测试仍通过）；fuzz `rkyv_ipc` 同步字段比较。
- **测试**：`references::tests` 11 项（golden bytes/规范确定性、fuzz seed 解码、截断/损坏/
  校验和/版本/flags/长度/非法 UTF-8/重复 id/路径/identity/大小上限、atomic file+hidden 名称+
  Windows hidden cfg、resolve active/碰撞/缺失/越界/符号链接/改 identity/候选去重、cascade
  keeper/目录/虚拟路径改写、journal checkpoint 恢复、Track/DTO/rkyv/merge_delta 引用状态）
  + `db::references::tests` 覆盖 CRUD/FK 级联/约束/迁移幂等。验证：`cargo fmt --all --check`、
  `cargo test -p v1vid-core`（599 项）、`cargo test -p v1vid-ui --lib`（475 项）、
  `cargo clippy --workspace --all-targets -- -D warnings`、
  `cargo check --manifest-path fuzz/Cargo.toml --bin album_refs`、`git diff --check`。
- **未做/后续**：R2 slim opt-in apply/rollback 与清单 journal 集成；R3 扫描投影/remove_missing
  保护/自动重指向/级联、调用点引用谓词替换；R4 UI/CLI；fuzz 实跑（release harness）留待允许时。

## 9. R2 实现记录（2026-12-27）

R2 在 R1 基础上把 slim 的显式 opt-in 引用生成/回滚/恢复完整接入；扫描投影、播放、整理/元数据
级联与 R4 诊断入口仍未接入（R3/R4）：

- **分析跳过与投影**：`db::list_tracks`/`search`/`get_track*`/`tracks_by_paths`/`spans_for_media`
  统一附加 `track_refs` 投影的 `Track.reference`；`slim::analysis::snapshot_tracks` 跳过
  `track.is_reference()` 计入 `SlimSummary.skipped_reference`，不参与候选/硬链接/字节统计。
- **计划与 token**：`SlimRemoval.preserve_album_entry`（默认 `false`）；`SlimPlanEntry`/
  `SlimPlanSummary` 增加引用预览字段（`preserve_album_entry`/`album_manifest`/`reference_id`/
  `manifest_exists`/`preserve_entries`/`manifest_updates`）；计划校验跨专辑、非 CUE/DSD、
  普通文件、指纹 identity、已有清单格式、目录/清单可写、虚拟路径碰撞；清单合并按路径分组，
  同计划替换 keeper 的级联重指向与新增引用合并为最终 after 字节；plan token v2 绑定 preserve
  标记/清单 before/after 摘要/ref id/identity/metadata/重指向。
- **身份与路径**：`references::fingerprint_descriptor_digest` + `slim/identity.rs`
  （`v1vid-slim-fp-v1` 指纹描述子摘要，PCM kind 验证辅助）保证引用身份不是整文件 SHA-256；
  相对 keeper 路径由 `references::relative_path` 生成并经清单校验。
- **apply/journal**：slim journal 升级到 v2（hex 编码清单 before/after 字节、preserve 记录含
  virtual row 快照、repoint 记录、manifest checkpoint 状态）；v1 journal 仍可校验加载并回滚，
  v2 写入拒绝未知版本。apply 顺序：快照/日志→移动文件→校验并原子写清单→单事务 tombstone/
  `track_vocal` 删除/`tracks` 转虚拟行/`track_refs` 插入或 keeper 更新→歌单/队列（preserve
  保持虚拟 path，非 preserve 原 remap 行为）；失败/取消调用回滚。
- **rollback/恢复**：先按 before/after 字节分类清单（已恢复/可恢复/冲突），可恢复清单在文件
  恢复后原子回写或删除新清单（原本不存在）；外部修改/损坏清单或关联文件冲突时保留现场并报错，
  不覆盖清单、不恢复该虚拟条目的物理文件/DB；成功时删除引用行、恢复原物理 Track/vocal/
  歌单/队列与 repoint keeper；启动恢复复用同一路径且幂等。
- **UI/CLI**：Tools 页 `曲库瘦身` 增加“保留专辑条目”开关（默认关，仅跨专辑请求启用）与计划
  摘要/清单预览；分析摘要展示引用跳过数；`ctl slim plan ... --preserve-album-entry` 按组显式
  开启（`apply` 仍用 token+`--confirm`）。
- **测试**：新增 9 项 slim/DB 集成测试：跨专辑 preserve apply→manifest/虚拟行/`track_refs`/
  vocal/歌单/文件哈希三方一致→rollback、合并已有清单并精确恢复原字节、外部改清单冲突保留、
  取消/崩溃恢复、同专辑/损坏清单/路径碰撞计划冲突、分析跳过引用、keeper 保护/替代 keeper
  重指向与回滚、v1 journal 加载与历史部分移动恢复；另更新 UI 开关测试。验证：`cargo fmt --all
  --check`、`cargo test --workspace --no-fail-fast`（core 609 项/UI 476 项）、
  `cargo clippy --workspace --all-targets -- -D warnings`、`git diff --check`。fuzz 实跑仍留待
  允许 release/fuzz harness 时执行。
- **后续风险**：R3 扫描投影必须按清单声明保护虚拟行（否则 `remove_missing` 会删除虚拟 Track）；
  metadata 改写 keeper 标签仍须以指纹 identity 判 active；organize 目录移动/截断等需要复用
  journal manifest checkpoint 并保持虚拟 path 重写；UI/CLI 失效管理与真实 Mili 样本验收在 R4。

## 10. R3 实现记录（2026-12-27）

R3 接通扫描器权威投影、失效状态、唯一自动重指向、播放/分析/元数据隔离与 organizer 级联；
UI/CLI 失效展示/人工移除与真实样本验收仍属 R4：

- **扫描发现与投影**：`scan.rs` 在目录遍历中收集 `.v1vid-album-refs.bin`（隐藏清单文件不当作
  音频/CUE），物理音频/CUE 入库后调用 `scan/references.rs::project`；损坏/非法清单仅告警忽略、
  不覆盖原文件；有效清单逐条验证虚拟碰撞/引用链/keeper 路径/roots/identity，投影虚拟
  `tracks` + `track_refs` 并在单事务 `Db::project_track_references` 清理过期 ref/虚拟行、
  bump revision；`remove_missing` 对仍被清单声明的虚拟 path 保护，清单删除后清理投影；
  DB 删除后重扫从清单重建；`rescan_paths` 不丢引用。
- **解析与失效状态**：`resolve_entry` 状态机 + `track_refs.keeper_size/keeper_mtime` 迁移列
  提供未变化 keeper 的扫描 quick path；外部移动 keeper 在允许 roots 内唯一 identity 命中时
  原子重写清单 `keeper` 相对路径并同步 `track_refs`；0/多候选、missing/changed/ambiguous、
  outside root、virtual collision（真实文件优先入库为物理 Track，ref 保留 invalid collision）、
  reference chain、manifest_unwritable 等失效原因在 `track_refs`/`Track::reference`/快照
  API 可见；失效永不删除/覆盖文件或清单。
- **快照/API**：`LibrarySnapshot` SQL 联表投影引用 state/keeper/invalid_code（virtual collision
  不污染物理行），`Db::list_tracks`/search/get/tracks_by_paths/spans 统一附加引用投影；
  `Track::invalid_reference_error()` 提供统一拒绝信息。
- **播放/分析/元数据/歌词隔离**：
  - `Player::load`/`play_queue`/decoder 与 Engine `resolve_track_path`/`resolve_paths` 拒绝
    invalid 引用并给出原因；active 引用通过 `Track::media()` 解析 keeper/CUE 判别仍显式；
    `relocate_paths` 同步队列/当前引用的 keeper 路径。
  - `analysis`、`vocal` 任务跳过虚拟行；`vocal.set` 把 active 引用纠错重定向到 keeper，
    `vocal_snapshot` 继承 keeper 判决而不产生独立 `track_vocal` 行（invalid 拒绝）。
  - `metadata::plan::collect_groups` 跳过虚拟行/清单；`metadata.apply` 改写 keeper 标签后
    rescan 仍按音频 identity 保持 active；测试覆盖标签改写后清单不变+active。
  - `spectrum::track_key` 纳入引用 id/state/keeper 及 keeper 文件版本，`analyze_track` 拒绝
    invalid；`lyrics_lookup` 虚拟路径专辑内 `.lrc` sidecar 优先、keeper 仅回退内嵌歌词
    （不借用 keeper 专辑 sidecar），invalid 不触发在线查询。
- **Album 分组**：`album::album_groups` 将引用虚拟条目留在原专辑目录（不归到 keeper 专辑），
  `group_is_cue` 仅按 CUE 字段/共享媒体判断，避免引用被误判 CUE。
- **Organizer 级联**：新增 `organize/reference.rs`；基于准确 file/dir 移动映射计算受影响清单、
  keeper 相对路径重写、`track_refs` 四路径（virtual/manifest/album_dir/keeper）更新及虚拟
  Track 移动；`OrganizeJournal` v5 保存清单 before/after 字节与 `ReferenceRelocate`（保留旧
  journal 兼容）；apply 在文件移动后原子写清单再同事务改 DB/歌单/队列，rollback/启动恢复先
  恢复文件/标签/清单字节（外部修改冲突保留现场不覆盖）；带引用级联的计划强制单批次；
  `directory_stats`/DirectoryIndex 排除隐藏清单计数；目录移动由 `copy_dir_tree`/move 携带清单。
- **跨模块恢复顺序**：启动恢复新增 `MetadataJob::start_recovery_after`，顺序为 organize →
  metadata（等待 organize）→ slim（等待 organize+metadata）；operation gate 复用现有矩阵。
- **测试**：新增 13 项确定性测试：扫描投影/remove_missing/DB 重建、失效矩阵/唯一重指向/
  歧义/unwritable manifest、virtual collision+chain、损坏清单/outside root、metadata 标签改写、
  metadata/vocal 过滤与继承、lyrics sidecar 优先级/拒绝、organizer keeper 文件级联与回滚、
  专辑目录移动携带清单与回滚、organizer 崩溃恢复与外部清单冲突、purge 不影响引用。
  验证：`cargo fmt --all --check`、`cargo test --workspace --no-fail-fast`（core 622 项/UI 476
  项）、`cargo clippy --workspace --all-targets -- -D warnings`、
  `cargo check --manifest-path fuzz/Cargo.toml --bin album_refs`、`git diff --check`；fuzz 实跑
  仍留待允许 release/fuzz harness 时执行。
- **后续**：R4 失效引用 UI/CLI 诊断与人工移除、真实 Mili 样本验收/阈值校准、性能加固
  （大清单/候选集回归）及 runbook/文档收口；元数据/整理跨模块恢复顺序已有等待但尚无
  并发压力测试。


## 12. R4 实现记录（2026-12-27）

R4 接通失效引用的展示/禁用播放/只读诊断/显式移除、性能加固与真实样本临时副本验收；
未对真实曲库执行任何非只读操作。**验证**：`cargo fmt --all --check`、workspace tests、
`cargo clippy --workspace --all-targets -- -D warnings`、`cargo check --manifest-path
fuzz/Cargo.toml --bin album_refs`、`git diff --check`；真实样本 ignored 测试通过。

- **DTO/API/CLI**：`api::dto` 新增 `ReferenceInfo`/`ReferenceList`/`ReferenceManifestVerify`/
  `ReferenceVerifyEntry`/`ReferenceVerifyReport`/`ReferenceRemoveResult`；引擎路由
  `library.refs.list/verify/remove`，API client 对应函数（verify 120 s 超时）；CLI
  `ctl refs list|verify|remove <32hex id|path> --confirm`（verify 有问题时非零退出，解析单测）。
- **只读 verify**：`scan::references::verify_references` 只读遍历 roots 内
  `.v1vid-album-refs.bin`，解码/校验每份清单，按碰撞/引用链/keeper 路径/roots/音频 identity
  解析每个条目并比对 `track_refs`，输出有效/无效清单、条目状态/原因、`db_only`、缺失索引、
  DB 漂移计数与 problems；不写清单/DB（测试验证外部删清单/损坏清单/DB 漂移只报告不修复）。
- **显式移除**：新增 `references/manage.rs`：按 id 或虚拟路径定位；只读解码校验清单，移除
  对应条目并原子重写（最后一条则删除清单文件）；清单损坏/被外部修改拒绝覆盖；随后
  `Db::remove_reference_projection` 单事务删 `track_refs` 与虚拟 `tracks`（含清理虚拟行
  vocal 残留）、写墓碑、推进 library/vocal revision；`virtual_collision` 仅删引用行保留真实
  物理文件与物理 Track；不删除 keeper/任何音频文件；歌单虚拟 path 保留为缺失项；无清单时仍可
  清理陈旧 DB 投影。API 要求 `confirm=true`、停止播放、operation gate，并拒绝扫描/分析/人声/
  整理（含 planning）/元数据/曲库任务运行。
- **UI**：`services/references.rs` 两击武装（第一次提示不删除音频；第二次调用 API；结果刷新
  曲库；切专辑/关闭专辑/失败清除武装）；`view/album.rs` 行内引用徽标/失效原因/失效播放按钮
  不触发/行尾 `移除引用`→`确认移除引用`；`view/drawer.rs` 队列与歌单行追加引用徽标并禁用失效
  点击；`library.rs` 统一中文原因标签与 `reference_playable_row` 门禁（单测覆盖 active/invalid/
  队列/歌单/未知原因）；专辑页视图测试覆盖徽标与武装状态。
- **性能**：`scan/references.rs` 将 identity 计算统一为 `compute_identity_cached`（跨条目及
  候选搜索共享，key=路径+kind+算法+duration）；未变 keeper 先走 `keeper_size/keeper_mtime`
  快速路径；候选搜索两阶段：先按时长 ±2 s 窗口计数，超过 `MAX_REPOINT_CANDIDATES=256` 立即
  以 `keeper_ambiguous` 失效（不猜、不解码），再在窗口内计算/复用身份。测试用 160 条共享
  keeper 大清单断言首次扫描 1 次计算、未变重扫 0 次且清单字节不变、keeper 外部移动后 1 次
  计算且 160 条全部重指向；257 候选直接 `TooMany` 且 0 次解码。
- **测试**：核心新增 5 项确定性测试（显式移除单条/多条目/碰撞/损坏清单拒绝/无 keeper 删除、
  verify 只读漂移与损坏报告、大清单 quick path/共享缓存/候选上限）并使 ignored 真实样本
  验收测试落地；UI 新增 5 项（标签/原因映射、播放门禁、专辑页徽标与武装、移除服务两击/结果
  文案）；CLI 新增参数解析测试。workspace 测试结果见提交前验证记录。
- **真实样本验收**：真实库 `音乐` 只读盘点 2133 个音频文件（~97.1 GiB，29 组同大小文件），
  确认 Mili `人声`/`纯音乐`/`_个体相关专辑`/`_单曲`/`_合作相关专辑` 存在跨专辑重复（如
  `GIVE ME RICE`、`Paper Bouquet`、Skin-Deep Comedy、DEEMO 原声等）；未改动真实文件/DB。
  `V1VID_REAL_MILI_SAMPLE="<real duplicate>.flac" cargo test -p v1vid-core
  real_mili_sample_acceptance -- --ignored --nocapture`（实际使用真实 Mili 重复样本
  `013-Gentle scent.flac` 复制到临时目录）通过：preserve apply→清单/虚拟行/快照/歌单/分类/
  keeper 校验→rollback 精确恢复；再次 apply→删除 keeper 标 `keeper_missing`/verify→恢复
  active→外部移动唯一自动重指向/verify problems=0→清空隔离区引用仍 active→显式移除清单与
  虚拟行且 keeper/源文件哈希不变、歌单保留虚拟 path。真实曲库任何非只读操作仍需用户确认。
- **跨模块旧日志归档**：历史 `applied` organize/metadata journal 会被 slim 的保守跨模块保护
  阻止（冲突 `organize_journal`/`metadata_journal`，并非本次 slim 操作产生；真实库 2026-12-27
  现场存在 12-24/12-26 的 applied organize/metadata 日志）。新增 `library.organize.archive`/
  `library.metadata.archive`（`confirm=true`；CLI `ctl organize archive [<id>] --confirm` /
  `ctl metadata archive [<id>] --confirm`；UI 按分类整理/元数据补全卡片两击 `归档旧日志（放弃
  回滚）`）：只把 settled `applied` journal JSON 原子移入各自 `archive/` 子目录（保留审计、
  不改音频/标签/DB），归档后不可由 v1vid 回滚且不再阻塞 slim；未完成/损坏日志拒绝归档；
  organize 指定 id 会同时归档同一 operation 组。需前台任务空闲且占用 operation gate。测试覆盖
  仅移 applied、保留 rolled_back、拒绝 pending、归档重名后缀与 UI 两击状态。
- **排错/runbook**：`ctl refs list` 查 DB 投影 → `ctl refs verify` 只读比对磁盘清单/identity/DB
  →按无效原因处理（`keeper_missing`/`changed`：恢复/移动 keeper 后重新扫描可唯一重指向；
  `ambiguous`：处理多余同身份候选；`outside_root`：检查音乐 roots；`virtual_collision`：先处理
  占用虚拟路径的真实文件；`manifest_unwritable`：修复专辑目录/清单权限；清单损坏不会被覆盖，
  需人工处理清单文件；`db_only` 说明清单已删/未扫描，可重扫或显式移除陈旧投影）→确认永久放弃
  声明时用 UI 两次点击 `移除引用` 或 `ctl refs remove <path|id> --confirm`（要求停止播放且无
  后台任务）。具体命令示例同步 `docs/cli.md` / `README.md`，测试入口同步 `docs/testing.md`。
