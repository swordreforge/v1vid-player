# 元数据辅助补全工具实施计划

状态：**阶段 1–4 主要任务已实现（2026-12-25）**，可选/未验证边界见第 8 节。
设计/范围见 @docs/metadata-completion-plan.md；本文保留代码落点、接口契约、
写入协议、阶段任务和验收门槛。

## 1. 实施原则与默认值

| 项目 | 默认值 / 规则 |
|---|---|
| 实现位置 | `v1vid-core` 新模块 `metadata/`，原生 Rust；不调用 Python/mutagen |
| 触发方式 | 只由用户显式发起；扫描、启动、播放、刷新都不自动运行 |
| 网络 | 默认仅本地事实；Deezer/iTunes/QQ 必须显式启用；AcoustID 默认关闭 |
| 匹配门槛 | 沿用原型 0.72 左右，实施阶段 2 用样本/测试校准；低分与歧义跳过 |
| 字段写入 | 默认只填空字段；覆盖已有值必须通过 plan 的 `overwrite` 白名单显式授权 |
| 封面 | 默认只在文件没有内嵌封面时嵌入；不覆盖已有封面；sidecar 默认关闭 |
| 写后处理 | 只重扫受影响文件/目录，刷新快照；`track_vocal` 原样保留，不判 stale/不清理/不重判 |
| 播放/并发 | 需要停止播放；通过 `Engine` operation gate 与扫描/分析/分类/整理互斥 |
| 回滚 | 独立 metadata journal；按文件 hash CAS 回滚，外部已修改则保留并 warning |
| 第一版格式 | 写入仅 FLAC / Opus / MP3 / MP4(M4A) / WAV；APEv2、DSF/DFF、CUE span 显式跳过 |
| 读取格式 | 盘点尽量覆盖扫描器支持的所有格式；读得到的只报告，不可写则标 `unsupported_format` |

不新增 Python 运行时，不把补全并入 `organize`。M1–M3 不预期新增 crate；
网络复用 `ureq`，标签复用 `lofty`/`id3`，正则/图片宽高/哈希用现有能力或小型手写解析。

## 2. 可复用的现有基础

| 现有代码 | 复用方式 |
|---|---|
| `crates/v1vid-core/src/scan.rs`、`scan/track.rs` | 扫描/重扫单个文件；`ScanOptions`、`read_track_cached` 作为写入后刷新数据库的入口 |
| `crates/v1vid-core/src/scan/cover.rs` | 封面读取约定（FLAC Picture / APEv2 / ID3 APIC / Ogg `metadata_block_picture`） |
| `crates/v1vid-core/src/album.rs` | `album_dir_for_media`、Disc N 归并、`group_is_cue`；元数据分组沿用目录习惯 |
| `crates/v1vid-core/src/organize.rs` | journal v2 的原子写盘、checksum、临时文件清理、启动恢复、重叠 journal 拒绝、路径顺序模式 |
| `crates/v1vid-core/src/db.rs`、`db/tracks.rs` | `list_tracks`、`upsert_tracks`（更新标签字段但保留 `lufs`/`album_lufs` 列）；`library_revision` |
| `crates/v1vid-core/src/engine.rs` | `operation_gate`、`lock_operations`、后台任务拒绝模式和启动恢复挂点 |
| `crates/v1vid-core/src/engine/handlers/library.rs` | `LIBRARY_ROUTES` 路由表与 `library.vocal.*`/`library.organize.*` 方法风格 |
| `crates/v1vid-core/src/api/dto.rs`、`client.rs` | API DTO 与 typed client 函数；JSON-only 方法不需要 rkyv schema 变更 |
| `crates/v1vid-core/src/engine/handlers/organize.rs` | apply/rollback 的参数校验、token 校验、返回 `{started,status}` 的风格 |
| `crates/v1vid-ui/src/app/services/organize.rs` | UI 后台服务模式：worker 请求、状态轮询、unsupported 处理、完成后刷新 |
| `crates/v1vid-ui/src/app/view/tools.rs` | 工具页子页签（`分类与整理` / `人工分类`）；新增同级 `元数据补全` 子页签，并同步 `view/form_cache.rs` 指纹 |
| `crates/v1vid/src/ctl.rs` | `ctl organize`/`ctl vocal` 子命令风格与进度等待 |
| `crates/v1vid-core/src/config.rs`、`paths.rs` | 缓存/日志目录；配置项或独立 key 文件 |

## 3. 代码落点

### 3.1 新增文件

- `crates/v1vid-core/src/metadata/mod.rs`
  - 公共入口：`MetadataJob`、`MetadataStatus`、`start_plan`/`start_apply`/`start_rollback`/`start_recovery`、`inventory`。
  - 组织各子模块，不直接在 UI/DB 中散落逻辑。
- `crates/v1vid-core/src/metadata/probe.rs`
  - 只读探测每个文件的真实原始标签、缺失字段、内嵌封面有无、格式、size/mtime/duration。
  - 关键：**不能用 `Track.title` 等判断缺失**，因为扫描器会用文件名兜底标题；
    inventory/plan 必须直接读原始标签。DSF/DFF 用现有 DSD header + `id3` 读取；
    APEv2 封面复用 `scan/cover.rs::ape_cover` 的读取方式。
- `crates/v1vid-core/src/metadata/normalize.rs`
  - 从 `补齐.py` 移植：`norm`、相似度、`base_title`、`clean_album`、规格/版本词清理、
    曲目文件名解析、`album_context` 推断、技术规格目录跳过。
  - 不引入完整 regex 依赖；用小型手写扫描函数，并保留原型样例作为表驱动测试。
- `crates/v1vid-core/src/metadata/providers/mod.rs` + `deezer.rs` / `itunes.rs` / `qq.rs` / `acoustid.rs`
  - provider 抽象 + `ureq` 实现；可注入假 provider/本地 fixture 做离线测试。
  - 缓存键/读写、超时、重试、限速、错误归一化集中在此。
- `crates/v1vid-core/src/metadata/matching.rs`
  - 候选粗排/精排、`score` 权重、时长有序 DP 对齐、CJK `discography_match`、
    单轨长录音规则、歧义拒绝规则。
- `crates/v1vid-core/src/metadata/plan.rs`
  - 分组 → 本地事实/联网检索 → proposal → `MetadataPlan` + token；隐藏可执行细节，
    类似 `organize::BuiltPlan`。
- `crates/v1vid-core/src/metadata/write.rs`
  - 格式探测、字段映射、封面嵌入、临时文件原子替换、写后校验。
  - 对外提供窄接口 `rewrite(path, changes, cover) -> WrittenFile`；后续 `(Instrumental)`
    标签写入可复用，但本次不接入 organizer。
- `crates/v1vid-core/src/metadata/journal.rs`
  - metadata journal schema、checksum、原子写、scan/load、恢复、重叠检查。
  - 复用/抽出 `organize.rs` 已验证的通用文件工具（原子写盘、hash、目录 fsync）
    时，优先小范围提取共享模块，避免复制出两套逐渐漂移的实现。
- `crates/v1vid-core/src/metadata/job.rs`
  - 后台线程任务、取消/进度、apply/rollback 状态机、启动恢复、写后定向重扫。
- `crates/v1vid-ui/src/app/services/metadata.rs`
  - UI 后台 worker、状态轮询、计划/应用/回滚、完成后刷新 library/vocal。

### 3.2 修改既有文件

- `crates/v1vid-core/src/lib.rs`：`pub mod metadata;`
- `crates/v1vid-core/src/paths.rs`：
  - `metadata_journal_dir() -> data_dir/metadata`
  - `metadata_cache_dir() -> cache_dir/metadata`（响应缓存；封面缓存在其 `covers/`）
  - `ensure_dirs()` 创建目录
- `crates/v1vid-core/src/api/dto.rs`、`api/mod.rs`：
  - 新增 `Metadata*` DTO 并 `pub use`。
- `crates/v1vid-core/src/api/client.rs`：新增 typed client。
- `crates/v1vid-core/src/engine.rs`：
  - `Engine` 增加 `metadata: Arc<MetadataJob>`；
  - `Engine::new` 创建并在组织恢复旁启动 `metadata.start_recovery(...)`；
  - 增加 `reject_while_metadata_running` / `reject_background_before_metadata`，
    并把 metadata 纳入现有的 organize 互斥检查。
- `crates/v1vid-core/src/engine/handlers/library.rs`：
  - `LIBRARY_ROUTES` 注册 `library.metadata.*`；
  - `library_scan`、`library_analyze`、`library_vocal_analyze`、`library_vocal_set`、
    `library_roots_add`、`library_covers`（会触发扫描时）拒绝 metadata 运行中；
  - metadata handler 模块 `engine/handlers/metadata.rs`（或并入 library.rs，按现有
    organize/vocal 的模块边界决定）。
- `crates/v1vid-core/src/engine/handlers/organize.rs`：
  - apply/rollback 前拒绝 metadata 运行中。
- `crates/v1vid-core/src/scan.rs`：
  - 新增 `rescan_paths(db, paths, options)`（或类似命名）：对给定媒体路径
    `read_track_cached` 后批量 `upsert_tracks`；不执行根目录 prune，不扩散扫全库；
  - 对 sidecar 新写入且 `strict_covers=false` 的情况，重扫该目录已索引音频；
  - 保持 `upsert_tracks` 不触碰响度列；测试确认 metadata 写入不丢 `lufs`/`album_lufs`。
- `crates/v1vid/src/ctl.rs`：新增 `ctl metadata ...`。
- `crates/v1vid-ui/src/app/types.rs`：`ToolsTab` 新增 `Metadata`，`label()` 返回
  `元数据补全`；保持会话内状态，不持久化到 `ui.json`。
- `crates/v1vid-ui/src/app.rs`、`app/message.rs`、`app/update.rs`：
  - App 字段、Metadata 消息、进入 Tools/运行中轮询、unsupported 状态；
  - 在 `update.rs` 的页面入口和周期性 tick 挂 `request_metadata_status`/`poll_metadata`。
- `crates/v1vid-ui/src/app/view/tools.rs`：
  - 在顶部子页签行新增 `元数据补全`（与 `分类与整理`、`人工分类 (N)` 同级）；
  - `tools_page_owned` 按 `ToolsTab` 分派：`Overview` 保留现有分类/整理卡片，
    `Manual` 保留人工分类列表，`Metadata` 渲染独立的元数据补全面板（不是塞进
    `Overview` 的又一张卡片）；
  - 进入工具页仍默认 `ToolsTab::Overview`，不自动执行盘点/计划/写入。
- `crates/v1vid-ui/src/app/view/form_cache.rs`：把所有 metadata 状态/计划字段加入
  `fingerprint_tools`（遗漏会导致子页签内容不重绘）。
- `docs/engine-architecture.md`、`docs/ui-architecture.md`、`docs/technical-debt.md`、
  `docs/vocal-classification-plan.md`：实现后同步边界与现状。

## 4. 数据契约

### 4.1 DTO（`api/dto.rs`）

```rust
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MetadataField {
    Title, Artist, Album, AlbumArtist, TrackNo, DiscNo, Year, Genre, Cover,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum MetadataSource { Local, Deezer, Itunes, Qq, Acoustid }

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum MetadataAction { Apply, Skip }

pub struct MetadataFieldChange {
    pub field: MetadataField,
    pub old: Option<String>,
    pub new: String,
    pub overwrite: bool, // 计划中是否属于显式覆盖已有值
}

pub struct MetadataCoverPlan {
    pub action: String, // "embed" | "sidecar" | "skip"
    pub reason: Option<String>,
    pub source: Option<String>, // provider URL/hash/本地路径摘要，不写敏感信息
}

pub struct MetadataFilePlan {
    pub path: String,
    pub format: String,
    pub writable: bool,
    pub changes: Vec<MetadataFieldChange>,
    pub cover: Option<MetadataCoverPlan>,
    pub warnings: Vec<String>,
}

pub struct MetadataPlanEntry {
    pub folder: String, // 目录路径（album key）
    pub action: MetadataAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<MetadataSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate: Option<MetadataCandidate>, // artist/album/date/cover source summary
    pub files: Vec<MetadataFilePlan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

pub struct MetadataPlan {
    pub token: String,
    pub summary: MetadataSummary, // albums/files/changes/covers/skipped/ambiguous/unsupported
    pub entries: Vec<MetadataPlanEntry>,
}

pub struct MetadataJournalSummary {
    pub id: String, pub created_at: u64, pub updated_at: u64,
    pub state: String, // applying|applied|rolling_back|rolled_back
    pub files: usize, pub fields: usize, pub covers: usize,
    #[serde(default)] pub error: Option<String>,
}

pub struct MetadataStatus {
    pub running: bool,
    #[serde(default)] pub operation: Option<String>, // apply|rollback
    pub total: usize, pub done: usize, pub changed: usize, pub errors: usize,
    pub current: Option<String>, pub last_error: Option<String>,
    pub journal_id: Option<String>,
    #[serde(default)] pub last_journal: Option<MetadataJournalSummary>,
    #[serde(default)] pub rollback_journal: Option<MetadataJournalSummary>,
}
```

盘点 DTO：

```rust
pub struct MetadataInventoryFieldCounts {
    pub title: usize, pub artist: usize, pub album: usize, pub album_artist: usize,
    pub track_no: usize, pub disc_no: usize, pub year: usize, pub genre: usize,
    pub cover: usize,
}
pub struct MetadataInventoryFolder {
    pub folder: String,
    pub files: usize,
    pub missing: MetadataInventoryFieldCounts,
    pub writable: bool,
    #[serde(default)] pub skip_reason: Option<String>,
}
pub struct MetadataInventory {
    pub files: usize,
    pub folders: usize,
    pub missing: MetadataInventoryFieldCounts,
    pub folders_detail: Vec<MetadataInventoryFolder>,
    #[serde(default)] pub skipped: Vec<String>, // 无法读取/不支持的条目摘要
}
```

说明：
- 字段值在 wire 上统一用字符串表示（`track_no` 可保留 `"3/12"`，`year` 可保留
  `"2016-06-03"`），映射到各容器标签时再解析；重扫后数据库仍按现有 `Track` 规则取整数/年份。
- `MetadataPlan` 的 token 是确定性的：对排序后的 plan 条目/文件/字段/封面变更、
  `overwrite` /source 等选项、以及每个拟修改文件的 `size + mtime + content_hash`
  做 FNV-1a 或现有同等哈希摘要。仅对拟修改文件计算流式 `content_hash`；
  `token` 不含临时绝对编号。
- 隐藏的可执行计划（完整候选曲目表、provider 原始响应引用、计算出的封面字节/哈希）
  保存在 daemon 内存 `MetadataJob`/内置结构中，不序列化给客户端。

### 4.2 IPC 方法

| 方法 | 参数 | 返回 |
|---|---|---|
| `library.metadata.inventory` | `{}`（可选 `root`/`only` 过滤，阶段 1 可只做全库） | `MetadataInventory` |
| `library.metadata.plan` | `{ sources?, min_score?, overwrite?, embed_cover?, sidecar?, only?, offline? }` | `MetadataPlan` |
| `library.metadata.apply` | `{ token, confirm: true }` | `{ started: bool, status: MetadataStatus }` |
| `library.metadata.status` | `{}` | `MetadataStatus` |
| `library.metadata.rollback` | `{ id?: string }` | `{ started: bool, status: MetadataStatus }` |
| `library.metadata.cancel`（可选） | `{}` | `MetadataStatus` |

- `plan` 默认 `sources=["local"]`；`embed_cover=true`；`sidecar=false`；`overwrite=[]`；
  `min_score` 默认 0.72；`only` 可按目录/路径子串过滤（测试和局部预览用）。
- `sources` 包含 `deezer`/`itunes`/`qq` 才发起网络请求；包含 `acoustid` 还需要 key+`fpcalc`，
  缺失时该来源记 warning/`acoustid_unavailable`，不使整个 plan 失败。
- `apply` 前重新校验 token（重新生成/校验受影响文件状态），计划变化返回“计划已变化，请重新预览”。
- 旧 daemon 无这些方法时，UI/CLI 按 existing `unknown method` 模式显示不支持。

### 4.3 CLI

```text
v1vid ctl metadata inventory
v1vid ctl metadata plan [--online [deezer,itunes,qq]] [--acoustid] [--min-score 0.72]
                        [--overwrite field1,field2] [--sidecar] [--only SUBSTR]
v1vid ctl metadata apply [token]
v1vid ctl metadata status
v1vid ctl metadata rollback [id]
```

- `ctl metadata apply` 不带 token 时可按 `organize apply` 的做法现生成计划并使用其 token；
  有冲突/过期则报错不执行。输出状态并等待任务结束。
- `plan` 打印完整 JSON，不默认写曲库目录报告；如需 TSV 报告由 CLI 输出到 stdout 重定向，
  daemon 不生成额外文件。

## 5. 关键流程细节

### 5.1 盘点/探针（阶段 1）

1. 从 `Db::list_tracks()` 读取当前已索引曲目，以 `track.media()` 归并到文件；
   忽略 CUE `#cueN` 虚拟曲目的 `path` 身份，但标出该目录/媒体属于 CUE，
   阶段 1–3 对 CUE 目录/文件默认 `skip_reason = "cue_span_unsupported"`。
2. 对每个媒体文件运行 `metadata::probe::probe_file(path)`：
   - 检测容器格式；读取原始 title/artist/album/album_artist/track/disc/year/genre；
   - 判断是否真的有内嵌封面（不只是 lofty `pictures()`，APEv2 走 `ape_cover`）；
   - 返回 `size`、`mtime`、`duration_ms`（优先 DB 值，缺失时 probe 取得）。
3. 按 `album::album_dir_for_media` 和原型目录习惯聚成“专辑文件夹”：
   - 多碟 `Disc N`/`CD N` 沿用现有归并；
   - 技术规格子目录（Hi-Res、96kHz-24bit 等）在推断专辑名/艺术家时向上找，但每个
     实际文件保持真实路径；
   - 已有标签优先；缺失时用目录/文件名本地规则推断（`补漏.py`/`补齐.py` 规则）。
4. 生成 `MetadataInventory`：统计缺口、每文件夹缺失字段、可写性、跳过原因。
   全流程只读，不创建/修改曲库文件；不联网。

### 5.2 匹配与预览（阶段 2）

按原型的流水线移植，所有函数可离线单测：

1. **分组上下文**：`album_context` 推断 `(artist, album)`；艺术家用多数票；
   专辑名与艺术家高度相同则清空 artist；`YYYY - Name` 拆艺人/专辑；目录层级跳过
   技术规格目录；`单曲|未收录|精选|合辑|collection|misc` 等自选合集目录
   在文件数 >3 时直接 skip（`compilation_skip`）。
2. **查询构造**：`album_variants`（去括号限定词、年份前缀、介质/版本噪声词）、
   `build_queries`（artist/other artists/空 artist × 变体，去重取前 6；≤2 首文件取前 2）。
3. **provider 检索**：
   - Deezer `search/album`（limit 8）、`album/{id}`、`search/artist`、`artist/{id}/albums`；
   - iTunes `search?entity=album&limit=8&country=us`、`lookup?id=...&entity=song&limit=200`；
   - QQ `client_search_cp`（t=8, n=8, Referer `https://y.qq.com/`）、
     `fcg_v8_album_info_cp.fcg`（albummid）。
   - 每来源独立错误隔离；请求间隔/重试有上限；响应缓存到 `cache_dir/metadata/`。
4. **候选打分**：
   - 粗排：`0.6*album_sim + 0.4*(n_tracks_match)`，取前 5 拉曲目表；
   - 精排权重：专辑名 0.40 + 时长 0.30 + 曲目数 0.15 + 艺术家 0.15（仅同文种）；
   - 单文件长录音（>600s）：时长比总和，w_dur=0.45、不计曲目数；
   - 同文种但 artist 相似度 <0.35 时分数乘 0.6；
   - CJK 兜底：主候选低分或分数 <0.88 时跑 `discography_match`（艺人全部专辑，
     曲目数差 ≤1，时长 DP ≥0.75，最近两张分差 <0.02 则放弃）。
5. **时长对齐**：`align()` 同曲目数按 `(disc, track)` 排序逐位配对；数量不同则按
   最近时长贪心配，上限差 6 秒；`dur_score` 用排序后的 DP（本地 n × 曲目 m），
   平均误差 ≤1s = 1.0，≤3s 线性降，≤10s 继续降，否则 0。
6. **接受/拒绝**：
   - 主候选分数 `< min_score` → `score_too_low`；
   - 顶部分数接近/证据不足时按原型规则放弃，记录 `ambiguous`；
   - 无专辑/自选合集/CUE/不支持格式分别记录机器可读 `reason_code`；
   - 未命中但已启用 AcoustID 且满足原型触发条件（缺标签或文件数 ≤3 且弱匹配/文种不符）：
     逐文件 `fpcalc` + AcoustID，投票命中率 ≥0.5 才接受；否则跳过。
7. **生成字段变更**：
   - 只把空白/缺失字段放入 `changes`；若某字段在 `overwrite` 白名单且候选值非空，
     才产生 `overwrite: true` 的变更；
   - 已有非空字段不在白名单 → 不写并可在 warnings 说明“保留已有值”；
   - `albumartist` 同文种规则同原型：候选本地化艺名与已有 artist 文种不同则用已有 artist；
   - 无任何变更的目录仍可显示在计划中，`action=Skip`、`reason_code=no_changes`，不参与 apply。
8. **封面**：
   - 候选无封面时按 `artist album` 再搜一次，专辑名相似 >0.6 取首个有封面候选；
   - 仅当至少一个文件缺封面且允许 embed 时下载；sidecar 仅在目录无 `cover.jpg` 时计划；
   - 封面字节解析 JPEG/PNG 头取宽高，非 JPEG/PNG 先跳过（`cover_format_unsupported`）；
   - 封面缓存按 URL hash 保存到 `cache_dir/metadata/covers/`。

### 5.3 Plan token 与过期校验

- plan 生成时对每个将有变更的文件记录 `before_size`、`before_mtime`，并计算内容 hash
  （只在拟修改文件上计算，流式 FNV-1a 或共享 hash helper）。
- token 覆盖：plan 可执行条目（目录、文件、字段旧值/新值、封面目标/hash）、选项、
  源文件 size/mtime/hash、插件的 DB 元数据版本（如需）。
- `apply` 校验：
  1. token 与当前重建/内存保存的 built plan 完全匹配；
  2. 每个拟写文件当前 `size/mtime/hash` 仍与 plan 一致，否则整体拒绝并要求重新预览；
  3. 若目标 sidecar 已出现，过期/冲突拒绝，不覆盖。
- 预览后任何外部标签修改、移动、删除都会使 token 失效；不会部分应用旧计划。

### 5.4 写入协议（阶段 3）

第一版支持格式：`.flac`、`.opus`、`.mp3`、`.m4a`/`.mp4`、`.wav`。
不支持的格式在 plan 中 `writable=false`，即使候选命中也不产生变更。

#### 字段映射

| 字段 | Vorbis/FLAC/Opus | MP3/WAV ID3v2 | MP4 ilst |
|---|---|---|---|
| title | `TITLE` | `TIT2` | `©nam` |
| artist | `ARTIST` | `TPE1` | `©ART` |
| album | `ALBUM` | `TALB` | `©alb` |
| album_artist | `ALBUMARTIST` | `TPE2` | `aART` |
| track_no | `TRACKNUMBER` | `TRCK` | `trkn` |
| disc_no | `DISCNUMBER` | `TPOS` | `disk` |
| year | `DATE` | `TDRC` | `©day` |
| genre | `GENRE` | `TCON` | `©gen` |
| cover | FLAC `Picture`/Opus `metadata_block_picture` | ID3 `APIC` CoverFront | `covr` JPEG/PNG |

- 写入时保留未修改的标签项/帧、已有歌词、ReplayGain、已有封面；
  不确定的自定义帧不改写。
- 写入前重新读取并确认 `old` 值与 plan 中一致（字段级 CAS）；不一致则计划过期/跳过并 warning。
- 封面仅在当前无内嵌封面且计划 `embed` 时插入；不覆盖已有封面。
  FLAC 用 `Picture::CoverFront` 并填 mime/宽高；Opus 用 base64 `METADATA_BLOCK_PICTURE`；
  MP3/WAV 用 `APIC`；MP4 用 `MP4Cover`。

#### 原子写入步骤（每个文件）

1. 检查路径不是 symlink（第一版 symlink 跳过并 warning）；确认文件存在、可读、可写；
   记录 `before_size/before_mtime/before_hash`。
2. 在同一目录创建独占临时文件（确定性名称含 journal id/序号，权限复制原文件），
   流式复制原文件到临时文件，保留权限；在副本上读取/编辑标签并 `save` 到副本路径
   （或按 lofty API 写入副本），不要在原文件上原地保存。
3. 校验副本：重新用 `lofty`/probe 读回目标字段和封面，确认变更生效、未修改字段保留；
   `sync_all` 副本并计算 `after_hash/after_size/after_mtime`。
4. 写 journal 文件项 `planned` + `after_*`，原子落盘并 fsync（见 5.5）。
5. 原子替换目标文件（Unix 同目录 `rename`；Windows 使用替换已有文件的原子 API/封装，
   保持现有跨平台构建；保留原文件权限）。父目录 fsync（Unix）。
6. 写 journal 文件项 `written`，更新进度。
7. sidecar：目标存在则跳过/warning；不存在时同样通过独占临时文件 + fsync + 不覆盖 rename
   写入 `cover.jpg`，journal 记录类型 `sidecar` 和写入 hash。

失败处理：单文件失败清理临时文件、记录文件级错误原因并继续处理其余文件；已写入成功的
文件保留且可回滚，失败文件保持原样（不因一个文件失败而整批回滚）。

### 5.5 Metadata journal、回滚与崩溃恢复

独立目录 `data_dir/metadata/`，文件 `metadata-<id>.json`（或 `journal-<id>.json`），
schema 与 organize 类似但字段针对标签写入：

```rust
struct MetadataJournal {
    format: String,      // "v1vid-metadata-journal"
    version: u32,        // 1
    checksum: String,    // 清空 checksum 后计算；损坏/篡改拒绝加载
    id: String,
    created_at: u64, updated_at: u64,
    state: String,       // applying | applied | rolling_back | rolled_back
    phase: Option<String>, // prepared | files_written | db_rescanned ...
    files: Vec<MetadataJournalFile>,
    error: Option<String>,
    warnings: Vec<String>,
}

struct MetadataJournalFile {
    path: String,
    kind: String, // "audio" | "sidecar"
    state: String, // planned | written | restored / skipped
    before_size: Option<u64>, before_mtime: Option<i64>, before_hash: Option<String>,
    after_size: Option<u64>, after_mtime: Option<i64>, after_hash: Option<String>,
    changes: Vec<JournalFieldChange>, // field, old: Option<String>, new: String
    had_cover: bool,
    cover_added: bool,
    cover_after_hash: Option<String>,
}
```

- **checksum/防篡改**：同样用清空 checksum 后的 canonical JSON 计算；v1 不支持旧格式
  自动恢复；校验失败拒绝加载并报错。
- **写盘**：journal 更新走“独占临时文件 + `sync_all` + rename + 父目录 fsync”，
  每次关键状态变更后落盘；不写半截 JSON。
- **启动恢复**：`Engine::new` 启动 `MetadataJob::start_recovery`：
  - `state=applying`/`rolling_back` 的 journal：
    - 清理确定性临时文件；
    - 对每个文件比较当前 hash：
      - 等于 `before_hash`：未替换，无需恢复；
      - 等于 `after_hash`：已替换，按回滚逻辑恢复原标签/封面（反向重写临时文件+原子替换）；
      - 两者都不是：文件被外部修改，停止恢复并记录冲突 warning，不静默覆盖；
    - 恢复文件后调用定向重扫刷新 DB（修复“文件已写、DB 重扫到一半崩溃”的不一致）；
    - journal 写 `rolled_back`，保留供诊断；
  - 若恢复失败/存在冲突：保留 journal，`MetadataJob` 报告错误并拒绝新 apply，
    需人工处理；不自动删除证据。
- **手动回滚**：
  - 只允许 stop playback + gate；先拒绝存在更新的、未 rolled_back 且路径重叠的
    metadata journal（防止跳级回滚）；
  - 对每个已写文件：先校验当前 hash 是否等于 `after_hash`；不相等说明 apply 后被用户/
    外部修改 → 跳过该文件并 warning（CAS 保护）；相等则重建“旧字段值 + 移除新增封面”
    的临时副本并原子替换，写 journal 状态；
  - sidecar：仅当当前文件存在且 hash 等于写入 hash 时删除；被替换/缺失只 warning；
  - 回滚完成后重新定向重扫所有涉及路径/目录；journal 标 `rolled_back`。
- **journal 裁剪**：像 organize 一样保留最近 N 份（如 50），但绝不裁剪
  `applying`/`rolling_back` 或冲突未解决日志。
- **apply 前置**：存在未完成 metadata journal 时拒绝新 apply；与 organize 的 pending
  journal 也互不干扰但操作 gate 互斥（不禁止用户先回滚 organize 再元数据写入）。

### 5.6 写入后数据库刷新（分类无副作用）

- `MetadataJob` 在文件写入完成后调用新增的 `scan::rescan_paths`：
  - 对每个实际写入的音频路径重新 `scan::track::read_track_cached`（共享 `SidecarCache`），
    批量 `db.upsert_tracks`；
  - 不删除未涉及曲目；保留 `lufs`/`album_lufs` 等不被 UPSERT 覆盖的列；
  - 若新建了 `cover.jpg` 且 `strict_covers == false`，重扫该目录所有已索引音频；
  - 更新后 `library_revision` 正常递增，`Engine::snapshot_cache` 自动失效。
- 元数据写入/重扫对 `track_vocal` **零副作用**：不删除、不重置、不改判、不标记过期；
  不因 `mtime/size` 变化设置 `stale`，不新增音频指纹，不提供清理过期记录。manual 与
  model 分类结果全部原样保留；只有用户显式 `vocal analyze force` 或人工 `vocal.set`
  才改变分类。重跑非 force 时已有 model 行直接跳过。
- 回滚后同样重扫受影响路径，使 DB/封面路径恢复到文件现状。

### 5.7 Operation gate 与播放状态

当前 `Engine` 的 gate 规则扩展为对称检查：

- metadata `plan`/`inventory`：
  - 不持有文件写入锁，但若 scan/analysis/vocal/organize/metadata apply 正在运行，
    返回“任务正在运行，请稍后”；或仅盘点的本地读取可允许（实现选保守拒绝，
    避免计划基于变动中的状态；错误信息清晰）。
- metadata `apply`/`rollback` handler：
  - `let _operation = self.lock_operations()?;`
  - 拒绝 metadata 自身重复运行、organize 运行、scan/analysis/vocal 运行；
  - `player.state().status != PlaybackStatus::Stopped` 返回“请先停止播放再写入元数据”；
  - 启动后台线程失败时清理 journal/恢复原 journal 状态（沿用 organize 的 spawn failure 处理）。
- 反向检查：`library_scan`、`library_analyze`、`library_vocal_analyze`、
  `library_vocal_set`、`library_roots_add`、`library_covers(设置触发扫描)`、
  organize apply/rollback 在开始时拒绝 `metadata.running()`。
- 恢复任务在启动时运行：若恢复进行中，相关 apply 也拒绝直到结束；
  `library.metadata.status` 反映恢复错误。

## 6. 阶段化任务清单

> 每个阶段结束都必须满足：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、
> 对应测试通过；不破坏现有 workspace 测试与 Windows/cross-platform 编译门。

### 阶段 1：探针、盘点与本地预览（无网络、无写入）

任务：

- [x] 建立 `metadata/` 模块骨架、`MetadataJob` 占位状态与 `paths` 目录。
- [x] `probe.rs`：读取原始标签缺口/封面/格式/size/mtime/duration；对 FLAC/Opus/MP3/MP4/WAV/
      AIFF/APE/WV/DSF/DFF 至少能正确判断是否缺失和是否 CUE。
- [x] `normalize.rs`：移植归一化、标题清理、文件名解析、目录上下文推断与规格目录跳过；
      表驱动测试对照原型样例。
- [x] `plan.rs` 本地来源：只根据已有标签/目录/文件名生成本地补缺 proposal；
      不联网、不写文件；CUE/不支持写格式/无候选均记录 `reason_code`。
- [x] API DTO + `library.metadata.inventory` / `library.metadata.plan`；
      client 与 `ctl metadata inventory|plan`。
- [x] 单元/集成测试：探针缺失判断（特别验证扫描器 filename fallback 不会被误当已有 title）、
      分组/上下文/本地规则、只读不修改文件、不支持格式跳过、CUE 跳过。
- 退出标准：对临时曲库可以盘点与本地预览；`git diff` 确认没有任何曲库文件被写入；
  plan 输出稳定可复现 token。

### 阶段 2：联网专辑匹配（仍 dry-run，不写音频）

任务：

- [x] `providers/`：ureq agent、超时/重试/限速、JSON 响应解析、缓存、
      本地 fixture/假 provider 测试；Deezer/iTunes/QQ 各自端点与 UA/Referer 按 5.2。
- [x] `matching.rs`：完整移植打分、时长 DP、候选粗排/精排、CJK discography 兜底、
      单轨长录音规则、歧义拒绝；用固定候选/时长样例做黄金测试。
- [x] `plan.rs` 接入 `sources` 选项、`only` 过滤、`min_score`、查询变体、封面候选二次检索；
      默认仍不联网（只有显式 sources 包含在线源才发请求）。
- [x] 缓存/错误处理：provider 单独失败不影响其他来源；网络不可用时回退缓存并给出 warning；
      不缓存错误响应；日志不输出 key/完整敏感查询参数。
- [x] 阈值/歧义规则校准记录（测试样本或临时曲库副本，不动真实曲库）。
- 退出标准：联网 plan 可离线 fixture 稳定测试；真实网络失败时能降级且不写文件；
  plan 中每个目录有明确来源、分数、变更字段或跳过原因。

### 阶段 3：写入、journal、回滚与 DB 刷新

任务：

- [x] `write.rs`：五种格式字段映射、封面嵌入、副本上编辑、读回校验；
      对未支持容器/覆盖已有封面/symlink 返回明确 skip/warning。
- [x] 原子替换与跨平台封装：Unix rename + dir fsync；Windows 替换已有文件 API；
      临时文件确定性清理、权限保留。
- [x] `journal.rs`：schema/checksum/原子写/加载/裁剪/重叠 journal 检查；
      与 organize 共享工具提取（若提取，回归 organize 测试）。
- [x] `job.rs`：apply 状态机（plan token 校验 → 逐文件写 → files_written → 定向重扫 → applied）、
      rollback（CAS 校验 → 反向重建/原子替换/删除 sidecar → 重扫 → rolled_back）、
      启动自动恢复、spawn 失败清理。
- [x] `scan::rescan_paths` + DB 集成：只重扫受影响文件/目录，保留 lufs/album_lufs，
      更新 library revision；测试 `track_vocal` 行完全保留、无 stale/清理行为。
- [x] Operation gate 对称接入：metadata apply/rollback 与 scan/analyze/vocal/organize 互斥；
      停止播放要求。
- [x] API/IPC `apply/status/rollback` + client + `ctl metadata apply|status|rollback`；
      `overwrite` 白名单仅由 plan 传入；apply 不允许无 token。
- [x] 测试：只填空、覆盖白名单、已有封面保护、未修改标签/帧保留、写中断模拟恢复、
      DB 已重扫一半崩溃恢复、回滚 CAS 保留外部修改、sidecar 被替换不误删、
      journal 篡改拒绝、过期 token 拒绝、并发互斥。
- 退出标准：临时曲库完整 apply → 重扫 → 可播放/可解析 → rollback 后字节级标签/封面恢复
  （或对外部已改文件给出 warning）；真实曲库只允许用户明确确认后运行，测试不触碰。

### 阶段 4：UI、CLI 完善与可选高级能力

任务：

- [x] UI `services/metadata.rs` + App 状态/消息/轮询；`form_cache` 指纹同步。
- [x] 工具页新增同级子页签 `元数据补全`（`ToolsTab::Metadata`，位于顶部
      `分类与整理` / `人工分类 (269)` 旁，不放进 Overview 卡片区）：
      盘点摘要、预览选项（联网检索复选框默认关、sidecar 可选）、预览结果
      （可匹配/跳过/歧义/不支持）、确认应用、回滚（二次确认）、
      进度/当前文件/错误/最近日志；unsupported daemon 提示。
      第一版 UI 不提供字段覆盖开关（保持只填空）；覆盖仅 CLI 显式白名单。
- [x] 应用/回滚完成后刷新 library + vocal（分类结果保持有效，无过期提示/清理）。
- [x] AcoustID：`data_dir/acoustid.key`（Unix 0600）或 `ACOUSTID_KEY` 环境变量；
      检测 `fpcalc`；`acoustid` source 按原逻辑触发；不记录 key。
- [ ] 本地封面/CUE/`补漏` 规则接入（实施记录：本地封面与本地推断已接入；CUE 元数据只读推断未做；（实施记录：本地封面/本地规则已接入；CUE 虚拟曲目仍跳过）
      CUE 虚拟曲目写入仍跳过除非单独设计多 span 一致性）。
- [ ] 按需要评估 APEv2（`.ape`/`.wv`）与 DSF/DFF 写入；实现前先有格式安全测试，（实施记录：仍显式跳过，未启用写入）
      没有验证就继续显式跳过。
- [x] CLI 完整帮助/用法；报告输出可选 TSV（由 CLI 本地生成）。
- 退出标准：UI 端到端可用且无 UI 线程网络/文件 I/O；所有操作有确认/错误/回滚路径；
  文档同步 `engine-architecture`/`ui-architecture`/`vocal-classification-plan` 边界。

## 7. 测试矩阵

| 层 | 测试 |
|---|---|
| 探针 | 多格式缺失字段/封面检测；filename fallback 不影响缺失判断；DSF/APE 读取；损坏文件报错 |
| 归一化 | 标题清理、规格/版本词、技术目录跳过、艺人多重投票、`YYYY -` 拆分 |
| 匹配 | 打分权重；artist 文种规则；时长 DP（多/少/乱序曲目）；长录音；CJK discography 接近时放弃；低分/歧义 skip |
| provider | 用固定 JSON fixture 测解析；超时/重试/429；缓存命中与损坏缓存；provider 互不影响 |
| plan | 只填空、overwrite 白名单、封面已有保护、候选字段映射、确定性 token、文件 mtime/size/hash 变化致 token 失效、CUE/不支持跳过 |
| 写入 | 每种支持格式：音频流解码仍可播放、未修改标签帧/歌词/ReplayGain/原封面保留、新增封面宽高正确、写后 probe 读回一致；WAV 音频数据不变 |
| journal | checksum 篡改拒绝、原子写入、临时文件清理、崩溃在 rename 前/后/重扫前恢复、重叠 journal 阻塞旧回滚、保留最近 N 条 |
| 回滚 | 字段/封面恢复旧值；apply 后外部改文件 → 保留外部修改并 warning；sidecar 被替换/删除安全处理；无播放时才能回滚 |
| DB/快照 | 写后 rescan 更新 metadata/cover/size/mtime、保留 lufs/album_lufs、library revision 递增、snapshot 一致；track_vocal 原样保留且不产生 stale/清理 |
| 并发 | metadata apply 拒绝 scan/analyze/vocal/organize 启动，反之亦然；重复 apply 拒绝；operation gate 锁不跨网络 plan |
| UI | 顶部子页签切换（分类与整理 / 人工分类 / 元数据补全），默认 Overview；元数据面板状态渲染/按钮禁用；轮询完成刷新 library/vocal；unsupported daemon；form_cache 指纹触发重绘；测试不写真实曲库 |
| 跨平台 | Linux 完整测试；Windows 目标 `cargo check`/现有 `test-windows` 门；替换已有文件封装单测/条件编译检查 |

## 8. 风险与待定项

- **阈值/歧义规则**：原型对分数和 0.02 差距已有经验值，但移植后 Rust 相似度实现可能与
  Python `SequenceMatcher` 有细微差异；阶段 2 必须用固定样例校准，不直接假设数值一致。
- **缓存/接口变化**：Deezer/iTunes/QQ 非官方端点可能限流或变更；provider 错误必须隔离，
  缓存可离线回退，不能阻塞 UI 或影响已有整理/分类功能。
- **大体量复制**：标签写入采用完整副本原子替换，需要临时空间；apply 前检查剩余空间
  （类似 organize `space_ok`），空间不足拒绝；大库分批逐文件释放临时副本。
- **封面写坏/播放器兼容**：先验证 FLAC/Opus/ID3/MP4 常见播放器与 v1vid 扫描/解码；
  不支持的容器继续跳过。
- **`(Instrumental)` 标签写入**：本工具提供可复用的写入/校验/回滚层；organizer split
  将接入该层写入实际 Album 标签 `原专辑名 (Instrumental)`（见 vocal-classification-plan
  第 7 节），分类本身不受元数据改写影响。
- **CUE 多 span**：第一版跳过，避免一个媒体文件被多个 span 的不同标题覆盖；
  若未来支持需设计 CUE sheet 自身字段与媒体统一变更规则。
- **v1vid-lite**：本次不要求 lite 工具页接入；daemon IPC 可用后可按需加最小 CLI/子页签，
  不改变 lite 现有主窗口优先范围。

## 9. 总体验收

- 完整执行完某个临时曲库的 `inventory → plan → apply → status → rollback`，
  所有修改均可追溯/恢复，且不触碰未计划文件。
- 任何写入失败、进程中断、外部并发修改都不会静默覆盖用户数据：损坏 journal 被拒绝，
  冲突给出 warning 并保留证据。
- 默认离线、默认只填空、默认不覆盖封面、默认不在扫描/播放/分类/整理中运行。
- 真实曲库验收只从只读 `inventory` / `plan` 开始；只有用户明确确认后才执行 `apply`。

## 10. 实施记录（2026-12-25）

- 主要提交内容：上述阶段 1–3 与阶段 4 的 UI/CLI/AcoustID/本地盘点和封面规则已完成；
  未新增三方可执行依赖（网络用现有 `ureq`，标签用现有 `lofty`/`id3`）。
- 新增测试夹具：`crates/v1vid-core/tests/fixtures/tag_test.flac|mp3|m4a`（用于多容器
  写入/解码回归），连同已有 Opus 夹具覆盖五种支持格式；WAV 测试在临时目录生成。
- 验证：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、
  `cargo test --workspace`；核心 metadata 测试覆盖本地/在线字段白名单、
  过期 token、journal checksum/裁剪/重叠、崩溃恢复、CAS 回滚、sidecar、五种格式解码回归、
  `lufs` 保留、`track_vocal` 原样保留（无 stale/清理）；UI 工具页覆盖子页签与旧 daemon 状态。
- 进度反馈：`MetadataStatus` 以真实计数上报总进度（目录 `done/total`）与当前阶段
  （`stage_done/stage_total` + 标签：磁盘探测/联网检索 n/m/候选专辑 n/m/封面等），
  不再使用 0–1000 刻度；UI 在 `metadata_planning`/`metadata_inventory_in_flight` 时
  以 250 ms 轮询状态并显示两条进度条（总进度 + 当前阶段）。计划为异步后台任务，
  使用加长 IPC 超时（盘点 30 s、计划启动/结果 120 s 下限），apply/rollback 保留逐文件进度条。
- 真实网络只读冒烟：`V1VID_SMOKE_ALBUM_DIR=<Carpenters - A Song For You 目录>` 运行
  `metadata::plan::tests::live_online_plan_smoke`（`#[ignore]`，默认不运行），
  iTunes 命中 0.866（12/13 曲目），没有修改曲库。
- 阶段 4 未做/保留边界：CUE sheet 本地只读推断未实现；APEv2/DSF/DFF 写入未实现；
  CLI 未增加 TSV 报告文件；apply 前未做剩余空间预检；未做单曲级 OST/合辑匹配。

## 11. 修订（2026-12-25，异步计划/进度与状态修复）

- `library.metadata.plan` 改为后台异步启动（返回 `{started,status}`），新增
  `library.metadata.plan_result` 取结果；`MetadataStatus` 增加 `planning`、
  `stage_done`、`stage_total`。CLI `ctl metadata plan`/UI 后台 worker 轮询完成后取结果。
- 计划进度拆成两条：总进度（0–100%）与当前阶段进度（阶段 n/m + 标签
  “读取标签/联网检索/候选专辑/声纹/下载封面/整理变更”）；UI 在 planning/inventory
  期间 250 ms 轮询并同时渲染两条进度条。
- 修复状态不同步：状态轮询错误独立为 `metadata_status_error`，成功轮询不再清除
  `metadata_error`；延迟到达的 planning 状态不会复活已结束的计划；计划成功/失败均
  写入状态栏提示。
- 修复“确认写入”灰而无解释：面板新增就绪/禁用原因行（无计划、无可写项、播放中、
  进行中、计划已就绪）；计划生成后明确显示可写入文件/字段/封面数量并高亮按钮。
- 减少无效联网：只对存在可写缺失字段或缺少封面且无本地封面的目录请求 provider；
  多数完整目录直接本地跳过；在线查询结果仍按目录缓存。
- 质量修复：字段值相同不再生成覆盖变更（即使该字段在 overwrite 白名单）；
  曲目时长对齐改为保序 DP，缺失中间曲目不再把后续曲目整体错配。
- 端到端验证：临时库（2 个 WAV + 本地封面）通过真实临时 daemon + CLI：
  `ctl metadata plan` → `ctl metadata apply <token>` → `ctl metadata inventory`（缺标题/
  艺术家/专辑/封面从 2 降为 0，缺少 `album_artist` 等也已写入）→ `ctl metadata rollback`
  → 盘点恢复缺失 2。另有单元测试 `async_plan_apply_and_rollback_complete_metadata_on_disk`
  覆盖异步计划、写盘、重扫、回滚；不触碰真实曲库。

## 12. 修订（2026-12-25，track_no 写入校验修复）

- 实机试写入暴露：缺失 track_no 但已有 TRACKTOTAL 的文件，写入数字编号后读回为
  `编号/总数`，旧校验要求完全等于计划值而报 `tag: 写入校验失败: track_no`，随后
  journal 自动回滚整批。
- 修复：校验编号/总数对字段时，计划值无 `/总数` 时只校验编号；编号/总数写入按
  一个字段单元处理，写编号时清理旧 total，回滚缺失值同时清理编号与 total，避免
  lofty 暴露 `0/旧总数`。
- 回归测试覆盖：FLAC 仅存在 TRACKTOTAL、缺失 TRACKNUMBER 时写入 `1` 并回滚清空；
  五种容器夹具同时写入 track_no=3 并回滚。

## 13. 鲁棒性测试补充（2026-12-25）

新增回归/边界覆盖（均在临时目录，不触碰真实曲库）：

- 写入层：保留未修改的 Comment/已有封面；track_no 覆盖与回滚恢复 `编号/总数` 对；
  FLAC 仅存在 TRACKTOTAL、缺失 TRACKNUMBER；符号链接拒绝；中文/emoji 路径临时文件与回滚；
  空文件/截断 FLAC/Opus/MP3/M4A/DSF/DFF 探针不 panic。
- 计划层：完整目录即使开启在线源也不发请求（<2s 返回 no_changes）；坏文件与正常文件同目录
  时跳过坏文件并把 unreadable 写入 warning；中文/emoji 目录与文件名；Unicode 括号清理。
- journal/job：损坏/空/截断/错误 format journal 被报告且不被 prune 删除；损坏 journal 阻塞
  apply/rollback 并返回错误；启动恢复清理遗留确定性 temp 并恢复未写文件；sidecar 在 apply
  前已存在时保留用户文件并回滚已写音频（本次测试发现并修复了未写 sidecar 被误判为冲突的 bug）；
  FLAC 仅 TRACKTOTAL 经异步计划→apply→rollback 全流程成功。
- provider：缺失/null/错误类型 JSON 字段容错；Unicode/保留字符 query 编码。
- UI：计划失败后迟到的成功状态轮询不会清除操作错误；空计划报告无可写项及跳过原因；
  双进度条/禁用原因/状态读取错误与操作错误分离的状态构建覆盖。

## 14. 鲁棒性测试扩展（2026-12-25）

- 新增 libFuzzer 目标 `fuzz/fuzz_targets/metadata_text.rs`（`metadata_text`，已接入
  `scripts/fuzz.sh` 与 `fuzz/README.md`）：任意 UTF-8 文本进入 normalization、括号/规格
  清理、曲目名解析、上下文推断、查询构造、相似度、时长评分和曲目对齐，断言分数有限且在
  0..1、对齐索引不越界。
- 写入回归：RIFF INFO/非主标签容器写新主标签时复制旧字段（避免写 ID3v2 后读回丢失
  标题/艺术家）；保留已有 Comment/内嵌封面；只读文件失败会跳过并保留此前已写文件（见第 15 节）；
  Unicode 路径临时文件/回滚；不存在/目录/符号链接目标拒绝。
- 计划回归：`only` 过滤、合集目录跳过、本地 overwrite 白名单、索引文件缺失时其余专辑
  继续、完整目录跳过在线请求、坏文件与正常文件共存、中文/emoji 目录。
- Job 回归：5 种支持格式（FLAC/MP3/M4A/Opus/WAV）经临时库异步计划 → apply → rollback
  全流程；FLAC 仅 TRACKTOTAL 全流程；apply 前已存在 sidecar 保留且其余文件仍写入；损坏
  journal 阻塞；恢复清理遗留 temp。
- Provider 回归：本地 HTTP 服务验证缓存命中不发第二次请求、过期缓存离线回退、无效 JSON
  不写入缓存；缺失/null/错误类型字段解析；Unicode/保留字符 URL 编码。
- Probe 回归：4 种真实夹具格式可读/可写/时长/无标签识别；空/乱码/截断文件不 panic。

### fuzz 实测

- `cargo fuzz run metadata_text fuzz/corpus/metadata_text -- -max_total_time=15 -max_len=4096 -rss_limit_mb=1024`：
  完成 **23,261** 次执行无 crash；随后 10 秒复测 **17,285** 次执行无 crash。目标同时断言
  评分有限且在 `0..=1`、对齐索引不越界、query 非空且不超过 6 条。

## 15. 修订（2026-12-26，部分写入、错误归因与联网降速）

- **真实失败根因修复**：封面 sidecar 写入时 `hash_file` 按 64 KiB 分块，每块都混入
  0xFF 分隔，和一次算完的 `hash_bytes` 不一致；超过 64 KiB 的封面在写后校验必然报
  “缓存的封面内容校验失败”并整批回滚。现统一为纯 FNV 流式哈希（不插分隔），新增
  `hash_bytes == hash_file` 跨块边界回归及 >64 KiB 封面 sidecar 应用+回滚测试。
- **改为部分写入（不再一错全回滚）**：单个音频/封面失败（打开/复制/改标签/校验/
  替换/目标已存在/只读/无权限等）只在 journal 中把该文件记为 `failed` 并写明路径、
  阶段与底层错误，继续处理后续文件；成功文件状态 `written` 并保留，`state=applied`、
  `phase=applied_with_errors`，`MetadataStatus.last_error`/journal `error` 汇总结论（成功/失败数量与
  前几条原因）。仅当所有文件都失败（无任何写入）时返回硬错误。全部失败/部分失败都
  不再自动回滚整批；需要恢复时用户可对成功项执行手动回滚，失败文件被回滚逻辑跳过并
  保留失败记录。
- **错误归因**：runner/写入/校验/journal/重扫/回滚错误统一带路径、操作阶段、格式/
  字段、当前值与期望值、OS 错误；journal 每个文件新增 `error`，summary 新增
  `failed` 与 `failures[{path,error}]`。UI 元数据页显示“部分失败（已写入文件保留）”、
  日志错误行、最多 5 条失败文件及原因，状态栏提示“已写入 N 个文件，M 个失败；已写入
  部分会保留，可回滚”；`ctl metadata status/apply/rollback` 同样输出这些字段。
- **联网提速**：provider 单请求超时 20 s → 10 s；目录内各 query×provider 检索与候选
  专辑读取改为线程并行（进度按完成数更新，结果按计划顺序汇总）；同一 provider 连续
  2 次网络失败后在本次计划内熔断跳过（有缓存仍回退缓存），避免每个专辑重复等超时。
- 回归测试：部分写入（只读第二个文件失败时第一个仍写入并可回滚；已有 cover.jpg 只
  使 sidecar 失败、音频仍写入）、>64 KiB 封面 sidecar、错误包含文件路径/阶段/原因、
  provider 熔断后第三次立即跳过且不影响其他来源、UI 部分失败提示与失败明细渲染。
- **已落地修订（2026-12-26）**：废弃 `mtime/size` stale 判定与
  `library.vocal.cleanup`/清理按钮；`VocalEntry`/UI/组织器不再有 stale 分支；
  元数据补全/重扫对 `track_vocal` 无副作用（保留 class/source/score，不清理）；
  organizer split 实际写音频 Album 标签 `(Instrumental)`（metadata writer + organizer
  journal v3 tags CAS/失败回滚，未支持格式计划期冲突）。详见
  @docs/vocal-classification-plan.md 第 7 节。

## 16. 修订（2026-12-26，不支持格式/CUE 只读预览与封面 sidecar 特殊处理）

- **不再只显示“跳过”而隐藏缺口**：APEv2（`.ape/.wv`）等不支持写入的格式仍做只读探测，
  `MetadataFilePlan` 保留拟补字段（`writable=false` + “仅预览，不写入音频标签”警告），
  但不进入可执行 `PlannedFolder`，apply 永远不会修改这些音频文件；盘点也保留目录级
  缺失计数与不可写原因。开启联网检索时可生成只读候选预览供查看，不会因此写入。
- **CUE 特殊处理**：CUE 专辑不再完全跳过盘点/计划；会只读探测共享媒体并显示缺失
  字段，目录/条目标 `cue_span_unsupported` 或 `writable=false`。可执行计划仍不写音频
  标签（CUE 多 span 一致性问题保留原边界）。
- **封面像之前 sidecar 一样独立处理**：即使专辑只有不可写格式或 CUE 虚拟曲目，只要
  开启“写入 cover.jpg”，仍可用本地封面或已匹配的在线封面只写同目录 `cover.jpg`，
  不改音频文件字节/标签；计划中该文件 `cover.action=sidecar`，未开启时 `skip` 并
  提示可开启 `cover.jpg`。回滚仅删除新建的 sidecar，音频不受影响。
- **UI/CLI 呈现**：盘点摘要增加“仅只读预览 N”，列出最多 5 个不可写目录及缺字段/
  原因；计划页区分“写入 N 项”和“仅预览 N 项（不写音频标签）”，列出最多 5 个
  只读文件及缺失字段/CUE/格式原因，并提示用 `ctl metadata plan` 看全量（JSON 中
  保留完整 `files[].changes` 与 `writable=false`）。
- 回归测试：`.wv` 不可写格式在默认计划中保留缺失字段且不产生可执行文件夹；
  不可写格式专辑开启 sidecar 只写 `cover.jpg` 且音频字节不变；CUE 盘点/计划显示
  只读缺口，开启 sidecar 只写 `cover.jpg` 不改媒体文件；UI 只读目录/文件提示渲染。
