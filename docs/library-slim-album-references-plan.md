# 曲库瘦身：专辑引用清单（Album References）方案

状态：**R0–R4 已完成（清单基础、slim opt-in、扫描投影/失效重指向/级联、失效 UI/CLI 诊断与人工移除、性能加固及真实 Mili 样本临时副本验收）（2026-12-27）**。
定位：在曲库瘦身移出跨专辑重复音频时，用 v1vid 自己的隐藏引用清单保留被移出专辑的歌曲条目，
让专辑仍显示完整曲目并可播放到保留项；不生成软链接/硬链接，不把引用机制暴露给其他播放器。
R0–R4 已完成二进制清单/路径校验/identity/DB `track_refs`/模型与 DTO、slim opt-in 计划/apply/
rollback/恢复、扫描投影与失效状态/唯一自动重指向、播放/分析/元数据/歌词隔离、organizer
级联、`library.refs.list/verify/remove` + `ctl refs` 诊断与显式移除、专辑/队列/歌单失效展示与
禁用播放、共享身份缓存/候选上限性能加固和真实 Mili 样本临时副本验收；真实曲库本身未被修改。
前置方案：@docs/library-slimming-plan.md（阶段 1-5 已实现）。

已确认约束：

- 隐藏 filelist **只服务 v1vid 的专辑完整性**，不是通用 `.m3u`/CUE 替代，也不保证其他播放器识别。
- 保留引用后，当保留项移动/改名时应**自动重指向**；无法确认时**标记失效**且不猜；
  相关数据库行、清单、歌单、队列和日志按规则**级联改写**。
- 先完成本设计文档；**本文件定稿前不写实现代码、不修改现有 slim/DTO/DB 行为**。
- 不改变现有“默认移出后不保留专辑条目”的语义；引用是显式 opt-in，默认关闭。

## 1. 目标与非目标

### 目标

- 跨专辑重复音频被移出曲库（文件进入隔离区）时，可选生成一条 **专辑引用（album reference）**：
  - 原专辑路径仍作为 v1vid 的虚拟曲目条目出现，保持标题/艺术家/专辑/音轨号/碟号/封面等展示信息；
  - 播放、响度、频谱等实际读取解析到保留项（keeper）的物理文件；
  - 不产生第二份音频数据，不依赖 OS 软链接/硬链接权限。
- 引用以专辑目录内的隐藏清单持久化，删除数据库后重新扫描可重建虚拟条目。
- keeper 移动、改名或被另一个显式操作重指向时，自动更新引用与级联记录；无法唯一确认时标记失效。
- 文件/清单/DB 更新与 slim、organize、metadata 现有 journal/回滚/启动恢复保持同一套安全边界。

### 非目标

- 不把引用做成通用播放列表格式（m3u/m3u8）、通用 CUE 替代或跨播放器标准。
- 不生成软链接、目录联接（junction）或硬链接；不依赖 `symlink`/`hard_link` 权限与同一文件系统。
- 不把引用做成自动清理/自动修复 keeper 的功能；失效只标记，不静默重新编码或猜文件。
- 不处理 CUE 虚拟 span 的跨专辑引用（第一版仅支持普通音频文件；CUE/DSD 引用返回冲突）。
- 不为同一专辑内部重复文件默认保留引用；仅在跨专辑移出且用户显式勾选时生成。
- 不改变歌单缺失路径保留、保留项分类判决、metadata 不覆盖已有标签等既有契约。

## 2. 术语

| 术语 | 含义 |
|---|---|
| 物理曲目 | 磁盘上真实存在的音频文件，DB 中普通 `Track` |
| 引用曲目（reference track） | 没有实体音频文件、由清单声明的虚拟 `Track`；`path` 是专辑内虚拟路径 |
| keeper | 引用实际播放/解析到的物理音频文件，必须是非 reference 的普通曲目 |
| 清单（manifest） | 专辑目录下隐藏的 `.v1vid-album-refs.bin`（v1 自定义二进制格式），v1vid 自己读写 |
| 音频身份（identity） | 用于确认 keeper 仍是同一录音的音频内容身份，不是文件字节 SHA-256 |
| 重指向（repoint） | keeper 路径变化后把引用目标更新到新的物理路径并级联改写 |
| 失效（invalid） | 无法确认 keeper 存在/身份/路径唯一性或清单不可写；保留展示但禁止播放 |

## 3. 文件系统侧车清单

### 3.1 位置与命名

- 文件名固定为专辑目录下的 `.v1vid-album-refs.bin`（点开头；Windows 额外设置
  `FILE_ATTRIBUTE_HIDDEN`；Unix/macOS 使用点文件隐藏）。
- 只放在**被移出曲目原来的专辑目录**（即虚拟条目所在目录），不放在 keeper 目录。
- 每目录最多一个清单；合并 refs；一个引用对应一个虚拟曲目路径。
- 不是音频扩展名，扫描器/封面扫描/元数据工具/整理索引都必须显式忽略它；不得把它当作歌曲、
  封面、歌词或 `.cue`。
- 不覆盖无法识别/损坏/其它版本的清单：解析失败只告警并拒绝该目录的引用操作，保留原文件。

### 3.2 专用二进制格式（版本 1 草案）

**格式选择**：清单只由 v1vid 自己读写，且需要频繁在目录扫描/重指向/级联改写中读取和原子
重写，因此默认采用自定义有界二进制格式，而不是 JSON 或 rkyv。

| 方案 | 优点 | 代价/结论 |
|---|---|---|
| JSON 文本 | 可直接阅读、调试简单 | 字符串转义/UTF-8 解码、浮点格式、对象分配与逐字段解析成本更高；体积更大；需要额外处理非规范文本（重复键/数字精度）；本提案改为仅调试时由 CLI 导出 JSON |
| 自定义二进制（选用） | 紧凑、线性解码、无第三方依赖、显式小端与长度边界、字节确定可复现、易做 fuzz/版本拒绝 | 不可直接用文本编辑器阅读；需要 CLI dump/verify 和严格格式测试 |
| rkyv | 零拷贝、Rust 结构直接归档 | 归档布局/对齐/相对指针/版本演进约束强，持久化侧车需要长期稳定格式；当前主要是 IPC 用途。小型清单无需零拷贝，且要避免未校验归档访问，故不选用 |
| 其它序列化 crate | 开发快 | 需新增依赖/notices/deny，且仍要自己做 manifest 版本/路径/校验规则；不引入 |

**文件布局**（所有整数小端；写入方生成规范字节，读取方逐字节显式解析，不使用 `transmute`/
`from_ne_bytes`/依赖对齐的强转）：

```
Header (固定 80 字节)
  magic[4]        = b"V1AR"
  version u16     = 1
  flags u16       = 0（保留位必须为 0；未知标志拒绝）
  header_len u32  = 80（v1 精确校验）
  payload_len u32 = 后续字节数（不含 header，含字符串表+记录+字符串区）
  ref_count u32   = 引用条数（<= 1024）
  string_count u32= 字符串条数
  string_blob_len u32
  record_size u32 = v1 固定引用记录长度（写入/读取都校验）
  updated_at i64  = Unix 秒
  checksum[32]    = SHA-256（覆盖 checksum 字段置零后的整个文件）
  reserved[8]     = 0

Payload
  string_table: string_count 项 { offset u32, len u32 }  // 指向后面的字符串区
  records:      ref_count 项，固定 record_size 字节
  string_blob:  UTF-8 字节块（字符串 offset/len 必须完全落在块内、无重叠越界）
```

**引用记录逻辑字段**（固定宽度，具体字节偏移在实现时冻结并写入格式测试；不依赖 Rust
`#[repr(C)]`）：

- `id[16]`：稳定引用 id 的 16 字节原始值（显示时可转 hex）。
- `virtual_path: u32`、`keeper_path: u32`：字符串表下标（必填）。
- `identity`: `kind u8`（1=指纹，2=PCM）、`algorithm_id u16`（版本化算法枚举）、
  `value[32]`（摘要原始 32 字节）、`duration_ms u64`。
- `created_at: i64`、`source_journal: u32`（字符串表下标，`u32::MAX` 表示无）。
- `metadata`: 字符串下标 `title/artist/album/album_artist/genre/codec/cover_path`
  （`u32::MAX` 表示缺失）+ 数值字段 `track_no/disc_no/year` 及存在位 flags；
  技术字段（采样率/码率等）可由 keeper 重算，不必固化进清单。
- 字段值约束：字符串 UTF-8、禁止 NUL；路径统一 `/` 分隔；不允许未知 `identity.kind`/
  `algorithm_id` 或非零保留位；`header_len`/`record_size` 与 v1 不符直接整份拒绝。

规则：

- `magic`、`version`、`flags`、`header_len`、`record_size` 必须精确匹配；未知版本/标志/
  算法不解释、不自动升级、不覆盖原文件。读取失败时整份清单作废并告警。
- `checksum` 覆盖 checksum 字段视为全零后的整个文件（header 其它字段 + payload）；
  SHA-256 复用现有 `ring` 依赖（不新增 crate）；校验失败整份清单作废。
- 所有长度/下标做 `checked_add`/边界检查后才分配或切片；限制：最大文件 1 MiB、
  最多 1024 条引用、字符串表/字符串 blob 各自有上限；尾部多余字节、重复/重叠字符串范围、
  重复 id/路径均拒绝。
- 写入规范：ref 按 `(virtual_path, id)` 排序；字符串去重并按字节字典序排列（不含 NUL）；
  header 保留区清零；因此同一声明内容生成完全确定的字节/checksum，便于 journal before/after
  比对、测试固定样例和同步冲突判断。
- `id` 是稳定引用 id（创建时生成、重指向不变），用于跨日志/UI/级联记录定位。
- `path` 是相对清单所在目录的虚拟曲目路径（不含 `/` 或 `\` 的逃逸；必须位于该专辑目录内）；
  允许保留原扩展名以复用现有逻辑曲目分组/歌词 sidecar 查找。虚拟路径不得与真实文件同名。
- `keeper` 是相对清单目录的路径；允许 `..` 以跨专辑/跨同根子目录，但规范化后必须落在**当前
  配置的某个 music root 内**，且拒绝绝对路径、盘符、UNC、NUL、越出所有 roots。
- `metadata` 是移出前的展示快照（标题/艺术家/专辑/音轨号/碟号/年/流派/封面等）；技术字段
  （采样率/码率/时长）可随 keeper 刷新，但原专辑名与曲目号必须来自快照，不能用 keeper 标签覆盖。
- `identity` 使用音频身份而不是整文件 SHA-256：metadata 补全改写 keeper 标签后仍应保持有效。
  - 首选指纹身份：`v1vid-slim-fp-v1` 指纹描述子序列的摘要 + 时长 + 算法版本；
  - 无损候选可选附加 PCM 身份（PCM 哈希算法版本 + 采样率/声道/帧数/摘要）；
  - 算法版本升级时旧引用必须可按旧版本校验；无法按旧版本验证则标记 `identity_unavailable`，
    不静默当作同录音。
- 清单写入：在内存构造完整规范字节（受 1 MiB 上限约束）→ 同目录临时文件 → 写全 → fsync →
  原子替换 → 父目录 fsync → 重新应用 Windows 隐藏属性；不原地修改、不追加写入（checksum
  与原子替换要求重写整份文件）。
- 读出/排错 API：运行时只走二进制解码器；提供只读 CLI（如后续 `v1vid ctl refs dump`）把
  清单转成文本/JSON 供人工检查或测试对比，但不把 JSON 作为磁盘格式。
- 清单写入失败（目录只读/权限/保存冲突）时整次引用操作冲突/回滚，不回退为软链接。

### 3.3 权威来源与 DB 缓存

- 清单是**持久声明来源**（换库/删 DB 后重扫可重建虚拟曲目）；SQLite `track_refs` 和 `tracks`
  虚拟行是运行时解析缓存，不是第二份手工可编辑状态。
- 扫描器把清单解析/校验结果投影到 DB；DB 重建不会删除清单文件。
- 运行态有效性（`active`/`invalid` + 原因）只在 DB 记录，不写回清单，避免普通扫描变成修改
  专辑目录；重指向需要改 keeper 时写入清单，失败则标记 `manifest_unwritable`/回滚操作。

## 4. 数据模型与兼容性

### 4.1 新表 `track_refs`

建议字段（具体 SQL 在实现阶段定型）：

| 字段 | 用途 |
|---|---|
| `id TEXT PRIMARY KEY` | 清单引用 id，重指向/移动不变 |
| `album_manifest TEXT NOT NULL` | 所属清单绝对路径（或 root-relative 规范化路径） |
| `virtual_path TEXT NOT NULL UNIQUE` | 专辑内虚拟路径（= `tracks.path`） |
| `album_dir TEXT NOT NULL` | 清单所在目录，便于移动/冲突校验 |
| `keeper_path TEXT NOT NULL` | 当前解析的 keeper 物理路径 |
| `identity_kind/algorithm/value/duration_ms` | 音频身份，来自清单并参与校验 |
| `state TEXT NOT NULL` | `active` / `invalid` |
| `invalid_code TEXT` / `invalid_detail TEXT` | 失效原因；active 时为空 |
| `checked_at INTEGER` | 最近一次解析校验时间 |
| `created_at` / `updated_at` | 审计 |

- `tracks` 行：虚拟路径仍占一行以显示在专辑/快照中，元数据来自清单快照；不写真实 `size/mtime`
  长期值，可由 keeper 派生。
- **不要复用 `media_path` 表达引用**：现有 `media_path`/`media_path.is_some()` 大量用于 CUE span
  语义（`#cueN`、span 展开、slim 跳过、organize 路径映射）。新增明确的
  `TrackKind`/`reference_id`/`reference_state` 或在读取时 join `track_refs`，并审计所有
  `media_path.is_some()` 调用点，区分 CUE 与 reference。
- `Track` / `LibrarySnapshot` / `LibraryRow` 增加可选引用信息（id、state、keeper、失效原因）；
  API DTO 的 JSON 向后兼容默认缺省；rkyv 二进制快照/同步 schema **必须递增版本**并同步旧版本
  拒绝测试；清单一律使用 §3.2 的二进制格式，不随 API DTO 使用 JSON。
- DB schema 迁移加入 `Db::migrate` 与回归测试；`library_revision`/`vocal_state` 在引用新增/
  重指向/失效/删除时按需推进，避免 UI/lite 残留幽灵或旧 keeper。

### 4.2 与其他表的策略

- `track_vocal`：引用曲目不拥有独立可变判决。分类查询/纠错把 reference 映射到 keeper 的
  `track_vocal`；对引用条目的手动修正作用于 keeper（或者 UI 明确禁止并指向 keeper，实现前二选一，
  但不得产生两行互相漂移的判决）。vocal 分析/分类任务跳过 reference 行。
- 歌单/队列：保留虚拟 `path` 作为稳定条目（播放时解析到 keeper）；keeper 重指向不需要改
  歌单/队列；虚拟路径/专辑目录移动时按既有路径迁移规则级联改写。
- 歌词：优先虚拟路径的专辑内 `.lrc` sidecar（保留原专辑歌词语境）；没有时可配置回退 keeper
  sidecar/内嵌歌词，第一版建议只走虚拟路径+keeper 内嵌，不回退到另一个专辑的 `.lrc` 以免串歌词。
- 封面：沿用原专辑 DB/目录封面；虚拟条目不生成封面缓存文件。
- 旧版本/旧客户端：旧版本重扫会丢掉 DB 虚拟行，但清单仍在；升级/重扫恢复。旧版本不能播放
  引用曲目时可忽略/提示，不删除清单。

## 5. 解析、校验、失效与自动重指向

### 5.1 解析顺序

统一解析入口（核心模块 API，UI 线程不可做）：

```
resolve_reference(paths, ref_id/virtual_path) -> ResolvedReference { state, keeper_path, ... }
```

1. 读取清单并验证格式/版本/checksum/大小/条目数；无效则整份忽略并告警。
2. 验证虚拟路径在清单目录内、无真实文件冲突、无重复；keeper 路径合法且解析后位于 roots 内。
3. 验证 keeper 为普通非符号链接文件；按保存的 identity 校验音频身份：
   - 文件 `size+mtime`/inode 未变且此前校验通过：走缓存快路径；
   - 文件变化或首次解析：用旧算法版本计算 identity；失败/版本不可用则 `invalid(identity_unavailable)`。
4. 成功 → `active`，引用可播放；失败进入以下分类：
   - `keeper_missing`：原路径不存在，且在允许的候选集中找不到唯一旧身份；
   - `keeper_changed`：原路径存在但 identity 不一致，且找不到唯一旧身份；
   - `keeper_ambiguous`：多个候选 identity 相同；
   - `keeper_outside_root` / `keeper_not_regular` / `path_outside_root` / `virtual_collision`。
5. 任何失效都**不删除文件、不覆盖真实文件、不猜 keeper**；DB 保留虚拟行与 metadata，
   UI 显示失效标记，播放/响度/频谱/下载歌词等拒绝并返回原因。

### 5.2 自动重指向规则

- **显式操作优先**：organize 移动/改名、slim 移出/回滚/keeper 替换时，规划器知道精确的
  `old_path -> new_path`/keeper 映射，直接事务级联改写清单+DB+歌单/队列，不依赖重扫猜测。
- **外部移动后的重扫解析**（唯一自动猜测入口）：
  - 只考虑当前 music root 内、非 reference 的物理曲目；
  - 先用时长容差 + 同 root（可选同规范化标题/艺术家作为缩小候选）构建有界候选集，再计算/读取
    缓存 identity；
  - 仅当候选集中**恰好一个**曲目 identity 与引用一致时重指向；0 个标记 `keeper_missing`/
    `keeper_changed`，≥2 个标记 `keeper_ambiguous`；
  - 重指向必须原子改写清单中的 `keeper` 路径并更新 `track_refs`、虚拟 Track 解析目标，
    成功后再激活；清单写入失败则保持原状态并标记 `manifest_unwritable`/失效，不产生 DB 与
    清单长期分叉；
  - 若原路径存在但内容已变，而旧 identity 在候选集中唯一出现，可重指向到该候选（视为移动
    后原路径被新文件占用）；不唯一则失效。
- **不做链式引用**：keeper 必须是 `tracks` 中非 reference 的物理曲目；清单指向另一个引用路径
  直接判为 `reference_chain`，解析时压平或拒绝；任何环检测在写入/校验时阻断。
- **算法版本迁移**：指纹/PCM 算法版本改变时保留旧算法验证器或标记失效；不允许用新算法重算
  keeper 后直接把旧引用当作已验证。

### 5.3 状态机

```
           创建/重指向成功
   [无引用] ───────────────▶ active
      ▲                        │
      │ 删除引用/回滚            │ keeper 缺失/变化/歧义/越界/冲突
      └────────────────────────┴──────────▶ invalid(reason)
                                               │
                                               ├─ 扫描/显式修复找到唯一原 identity → active
                                               └─ 真实文件重新出现在原 keeper 路径且 identity 匹配 → active
```

- `invalid` 是可恢复状态：保留清单条目/虚拟行/元数据快照；可由扫描、organize 显式重映射或用户
  手动处理恢复。失效条目播放按钮禁用，专辑列表仍计数并显示“引用失效”原因。
- 不自动删除失效引用条目；删除引用需显式操作（用户确认后仅移除清单条目/虚拟行，不删除任何
  物理文件）。若失效原因是 `virtual_collision`，先让用户处理真实文件，不能覆盖真实文件。

## 6. 级联改写记录矩阵

实现时所有级联必须在一个 DB 事务/操作日志检查点内完成；跨文件先写 journal 再改，失败按
slim/organize 既有回滚/恢复处理。

| 事件 | 清单 | `track_refs` / `tracks` | 歌单 / 队列 / 当前曲目 | 其他 |
|---|---|---|---|---|
| slim apply 生成引用 | 在原专辑目录原子插入/合并 ref | 原 path 行从真实变为虚拟；写 keeper 关联 | 可选择保留虚拟 path（不再强制 remap）；保留原有回滚快照 | journal 记录清单 before/after 字节、id、keeper identity、旧 Track/vocal |
| slim rollback / 启动恢复 | 恢复清单原字节（原本不存在则删除新清单文件；保留已有其他 refs） | 删除虚拟行/恢复原真实 Track 行；清墓碑/恢复 vocal/歌单/队列 | 恢复原 path/队列快照 | 恢复校验清单 checksum；冲突保留并报错 |
| slim 移出 keeper | 先检查引用：无替代 keeper 则计划冲突 `keeper_referenced`；有替代且 identity 一致则同事务重指向 | 所有指向旧 keeper 的 ref 更新 keeper，必要时刷新媒体技术字段 | 虚拟 path 不变；若队列里有 keeper 物理 path 按既有 remap | 递归影响所有专辑清单；写 journal；禁止删除最后一个可解析 keeper |
| organize 移动 keeper 文件/目录 | 更新每个引用清单中的 keeper 相对路径，重算 checksum；必要时写清单随目录移动 | 更新 `track_refs.keeper_path`、虚拟 Track 解析目标；若移动的是虚拟条目所在专辑目录，更新 `virtual_path`/`album_dir`/manifest 路径 | 按 organize 路径迁移规则改写歌单/队列/当前曲目；虚拟路径移动时同步 | organize journal 记录清单 before/after；rollback 精确恢复 |
| metadata 补全改写 keeper 标签 | 不改 keeper 字段（路径未变，identity 是音频身份）；可更新缓存校验时间 | 校验 keeper 音频 identity 未变（必要时重算），保持 active | 不变 | 不得用文件 SHA-256 做引用身份；参考 metadata journal 顺序 |
| 外部手动移动/改名 keeper | 重扫唯一 identity 时重写清单 keeper 路径；失败/歧义标失效 | 更新 `track_refs.keeper_path`；状态 active/invalid | 虚拟 path 不变；仅引用虚拟 path 的歌单/队列不变 | 外部移动不自动改普通（非引用）歌单路径，沿用缺失保留语义 |
| 外部把真实文件放回 `virtual_path` | 不覆盖清单/真实文件；该目录引用操作冲突 | `virtual_collision`，真实文件正常入库为物理曲目；引用失效并保留元数据 | 虚拟 path 冲突需用户解决，禁止双行同 path | 扫描报告冲突，不自动删除真实文件 |
| music root 移除/重排 | 清单仍在磁盘；不修改 | 临时失效 `root_unavailable` 或移除 DB 投影；重新加入 root 可恢复 active | 依赖现有 root 移除/扫描清理语义 | 不删除清单 |
| quarantine purge | 不受影响（引用指向 keeper，不指向隔离区文件） | 不变 | 不变 | 清空隔离副本不会破坏引用 |
| 删除失效引用（显式） | 原子删除该 ref；清单为空则删除文件（或保留空版本待定） | 删除虚拟 Track/`track_refs` 行，bump revision，写 tombstone 以清理旧客户端 | 保留路径作为缺失项（沿用现有缺失歌单语义）或用户确认移除 | 不删除 keeper/任何物理文件 |

级联范围约束：

- 路径改写必须用统一路径规范化/相对路径 API；Windows 大小写不敏感、`\` 与 `/`、盘符/UNC、
  长路径、非 UTF-8（Unix）路径都要在比较/写入清单时明确处理。清单内字符串统一用 `/` 分隔的
  相对路径，读入时按平台转换并校验往返一致。
- 任何清单修改都先写 journal 检查点（before 字节或不存在标记），再原子替换；DB 事务与日志
  状态机对齐。恢复时遇到外部已修改清单不覆盖，记录冲突并保留现场（与 slim 回滚冲突语义一致）。
- 重指向可能影响多个专辑的多个引用；必须使用稳定 `ref.id` 与确定性顺序，避免重复/循环写。

## 7. 与曲库瘦身流程的集成

### 7.1 计划/请求/DTO（拟新增，不改变旧默认）

- `SlimRemoval` 增加 opt-in 字段（建议名 `preserve_album_entry: bool`，默认 `false`）：
  - 仅当 `remove` 与 `keeper` 不相邻/不同专辑分组时允许；同专辑引用返回 `reference_same_album`
    或忽略；CUE/DSD/虚拟 track 返回冲突。
  - 要求二者具备可用的音频 identity；若分析时关闭指纹且无法从 PCM/缓存得到，生成计划时计算
    指纹，失败返回 `reference_identity_unavailable`。
  - 计划 token 额外绑定 preserve 标记、清单路径/原字节 checksum（若已存在）、目标 ref id、
    keeper identity、原 metadata 快照。
- `SlimPlanEntry`/`SlimPlanSummary` 增加引用预览（清单相对路径、新增/复用清单、预计 ref 数、
  失效风险提示）；计划面板显示“移出但保留专辑条目（生成 v1vid 引用清单）”。
- CLI：`ctl slim plan ... --preserve-album-entry` 或在每个 `--remove/--keeper` 组支持选项
  （具体语法实现时定型）；`apply` 仍必须 `--confirm` 且停播；`rollback` 恢复清单与真实文件。
- UI 计划预览对勾选引用的条目显示清单写入路径/是否新增清单文件；未勾选保持现有行为。

### 7.2 应用/回滚顺序

1. 校验所有 remove/keeper 文件、identity、清单格式（若存在）、路径在 roots 内、虚拟路径无
   真实文件/重复、专辑目录可写、磁盘空间（清单很小）。
2. 快照原 Track、`track_vocal`、歌单、队列与清单 before 字节/不存在状态，写 journal
   `references_planned` 检查点。
3. 移动 remove 到隔离区（沿用现有同盘 rename/跨盘复制校验删除流程）。
4. 原子写清单新增引用（先临时文件+fsync+replace），更新 DB：移除原物理行→插入/转为虚拟行及
   `track_refs`，保留专辑元数据快照，歌单/队列按引用策略保持虚拟 path（或配置 remap；实现前
   定稿，但必须在计划预览显示）。
5. 写 journal `references_committed`/`applied`；失败或取消按日志恢复清单原字节、移回文件、
   恢复 DB/歌单/队列/vocal。
6. rollback：校验清单当前字节/引用 id/keeper 未冲突，删除/恢复清单条目，恢复原文件与 DB
   行（完整字段），清理 tombstone，推进 revision；任何外部改动冲突不覆盖、保留隔离文件并报错。
7. 启动恢复：`applying`/`rolling_back` 中一并恢复清单检查点；清单损坏/被改/不可写按冲突
   报告，不静默丢弃引用。

### 7.3 与现有排除规则

- 引用行在分析阶段视为虚拟曲目：不参与 E1/E2/E3/E4 候选/硬链接/字节统计，不产生新的物理
  可回收字节；也不会被 `plan` 再次选中为 remove/keeper（keeper 指向物理曲目）。
- 引用虚拟路径不进入 `library.scan` 的真实文件缺失清理；由清单存在性决定生命周期。
- organize 计划默认忽略虚拟行；移动 keeper 或专辑目录时按 §6 级联更新清单/DB。
- metadata inventory/apply 跳过引用虚拟行与清单文件；不改写虚拟路径。
- 人工分类/vocal job 跳过引用行；纠错路径解析到 keeper（避免产生两份判决）。
- 歌单/队列里的虚拟 path 继续可播放；失效时返回明确错误，不自动跳到其他歌曲。

## 8. 跨平台、安全与性能

- **路径安全**：清单是不可信输入；拒绝绝对路径/盘符/UNC/`..` 逃出 roots/符号链接/特殊文件/
  重复 `id`/重复 `path`/超长路径；虚拟路径必须直接在清单目录下且不含子目录逃逸。
- **Windows**：点文件本身不一定隐藏，写入/替换后设置 `FILE_ATTRIBUTE_HIDDEN`；原子替换后重新
  应用属性；大小写不敏感冲突检查；长路径/编码往返失败拒绝写清单。
- **Unix**：点文件隐藏；权限继承目录；fsync 父目录；不要跟随符号链接读写清单或 keeper。
- **只读/云同步**：专辑目录不可写 ⇒ 计划/应用冲突 `manifest_unwritable`，可取消引用或放弃
  引用继续普通移出；同步工具冲突不能被静默覆盖，rollback 见到外部修改保留现场。
- **性能**：解析/验证只对存在清单的专辑目录；运行时直接走自定义二进制线性解码（无 JSON
  解析/字符串转义分配，单次顺序读入并做边界校验），重扫快速路径按 `size+mtime/inode` 缓存；
  仅在 unresolved/文件变化时计算 identity，候选集按 root+时长有界缩小，不因少量引用扫描整库
  解码。清单有大小/条目上限，避免恶意/损坏文件拖垮扫描。清单规模小且写入频率低，性能收益
  主要来自解码路径确定、无额外分配和规范字节可校验；不做 release 基准，按仓库规则仅在
  开发/调试测试中验证。
- **隐私**：清单只存本地相对路径、展示元数据与音频身份摘要，不存原始指纹描述子音频样本，
  不联网。

## 9. 风险与测试矩阵（草案）

| ID | 风险/场景 | 期望与测试 |
|---|---|---|
| REF-R-01 | 清单损坏/截断/版本/checksum 失败/超限/非法 magic/标志/偏移/UTF-8 | 忽略整份清单并告警，不生成虚拟行、不删除/覆盖清单；fuzz 目标 `album_refs` 加入 `fuzz/`，固定 golden bytes 与错误字节回归 |
| REF-R-02 | 清单路径穿越/绝对路径/盘符/UNC/符号链接/越出 roots | 拒绝并报 conflict；真实文件不动；Windows/Unix 路径用例 |
| REF-R-03 | keeper 缺失/内容替换/同曲多个候选 | 分别 `keeper_missing`/`keeper_changed`/`keeper_ambiguous`，不猜、不播放、不删文件 |
| REF-R-04 | metadata 改写 keeper 标签后误判失效 | 身份用音频指纹/PCM 而非文件 SHA-256，改写后仍 active |
| REF-R-05 | 删除/重建 DB 后重扫 | 清单重建虚拟 Track/引用状态与元数据快照 |
| REF-R-06 | album 目录/keeper 被 organize 移动或改名 | 清单/DB/歌单/队列级联改写；journal rollback 精确恢复清单 before 字节与路径 |
| REF-R-07 | 外部手动移动 keeper 后可唯一识别 | 自动重指向并写回清单；歧义时不猜并标失效 |
| REF-R-08 | 虚拟路径被真实文件占用 | 真实文件正常入库，引用冲突失效；不覆盖真实文件 |
| REF-R-09 | slim 移出被引用 keeper / 全部副本 | 计划冲突 `keeper_referenced`，除非同事务有等 identity 替代 keeper；不允许孤儿引用 |
| REF-R-10 | slim apply/rollback 崩溃在清单写入/DB 提交之间 | journal 检查点/启动恢复恢复文件、清单原字节、DB/歌单/队列，重复恢复幂等 |
| REF-R-11 | 引用链/循环/keeper 本身是引用 | 解析拒绝或压平为物理 keeper，写入禁止环/链 |
| REF-R-12 | 清单目录只读/替换失败/外部同步修改 | 操作冲突回滚，不产生 DB/磁盘长期分叉；外部修改不覆盖 |
| REF-R-13 | 同一专辑多条引用/清空最后一条引用 | 合并条目；删除 last ref 时清单文件删除或保留空清单策略测试 |
| REF-R-14 | CUE/DSD/虚拟曲目申请引用 | 返回明确冲突，不混用 `media_path`/CUE span |
| REF-R-15 | 歌单/队列指向虚拟路径、播放器解析/失效 | active 解析到 keeper 播放；invalid 明确失败且不跳到别曲 |
| REF-R-16 | 分类/歌词/封面/音质显示 | 引用继承 keeper 分类（或纠错重定向 keeper），保留原专辑元数据/封面/歌词策略测试 |
| REF-R-17 | 旧客户端/旧快照 schema 不兼容 | API DTO 的 JSON 新增字段可缺省；rkyv schema 版本递增且有旧版本拒绝测试；清单二进制版本未知时拒绝且不覆盖；旧重扫不删清单 |
| REF-R-18 | 大清单/多引用扫描与候选搜索性能 | 仅解析有清单目录、候选搜索有界、缓存复用；大库回归测试 |

## 10. 分阶段实施（待本文件定稿后）

具体代码落点、任务清单、契约与每阶段门槛见
@docs/library-slim-album-references-impl-plan.md；本节保留阶段概要：

1. **阶段 R1：数据模型与清单 API**
   - `core/src/slim/references.rs`（或独立 `references` 模块）：自定义二进制 schema 编解码/
     校验（magic/version/LE/上限/checksum/规范排序、显式边界检查）、路径安全校验、原子写、
     清单合并/删除、内部解析 API；只读 debug dump（文本/JSON）仅用于诊断；
   - DB `track_refs` 迁移、`Track`/snapshot DTO 字段、rkyv 版本递增；
   - fuzz target `album_refs` + golden bytes/截断/溢出/重复下标/非法 UTF-8/路径安全/Windows
     隐藏属性测试；确认二进制解码不依赖未对齐访问或平台端序。
2. **阶段 R2：slim opt-in 引用**
   - `SlimRemoval::preserve_album_entry`、计划预览/token、journal 清单检查点、apply/rollback/
     启动恢复、UI 计划选项和 CLI 参数；测试完整 apply/rollback 及失效场景。
3. **阶段 R3：解析/失效/自动重指向与级联**
   - 扫描器读取清单、虚拟 Track 投影、rescan 唯一 identity 重指向、失效状态与 UI/API 展示；
   - organize 移动/改名级联清单+DB+歌单/队列；metadata/vocal/slim 排除和 keeper 保护；
   - 跨模块日志互斥、恢复冲突测试。
4. **阶段 R4：体验与验收**
   - 专辑页/工具页显示引用标识与失效原因、手动移除失效引用、CLI 诊断（可选 `ctl refs`）；
   - 真实 Mili 跨专辑样本/临时目录夹具 T-MANUAL-02 验收；性能与平台测试。

## 11. 已确认的默认策略（2026-12-27 确认）

以下保守默认已由用户确认，实现按此执行；如需变更先改设计/实现计划并补测试：

1. 清单文件名 `.v1vid-album-refs.bin`（v1 自定义小端二进制格式）放在原专辑目录；专辑目录
   不可写时拒绝引用选项（不落 `data_dir` 备用清单）。
2. 引用默认关闭（`preserve_album_entry=false`），跨专辑显式勾选；同专辑重复不生成引用。
3. 失效引用仍保留在专辑条目中并显示“引用失效”标记，播放/分析禁用；不自动删除引用，只有
   显式“移除引用”/回滚/删除引用操作才清理清单条目。
4. 自动重指向只在唯一 identity 匹配时发生；0/多候选分别按缺失/歧义失效，不猜。
5. 引用分类跟随 keeper；纠正引用条目应写入 keeper 的 `track_vocal`（避免双判决）。
6. 清单中的技术字段（采样率/码率/时长）从 keeper 刷新；标题/专辑/音轨/碟号/年/流派以快照
   为准，保证原专辑展示稳定。

确认日期：2026-12-27。后续实现/回填记录见 @docs/library-slim-album-references-impl-plan.md。


## 12. R4 完成记录与排错摘要（2026-12-27）

- **展示与播放门禁**：专辑详情行显示 `专辑引用` 或 `引用失效：<原因>`；失效引用的播放按钮
  不再绑定点击（引擎层仍以统一 `invalid_reference_error` 拒绝），队列抽屉与歌单详情行追加
  引用/失效徽标并禁止点击失效条目，队列/歌单中保留的虚拟 path 仍遵循缺失语义。
- **显式移除**：专辑引用行提供两击确认的 `移除引用`（第一次武装并提示“仅删除清单条目与虚拟
  曲目，不删除任何音频文件”，第二次调用 `library.refs.remove`）；CLI 为
  `ctl refs remove <虚拟路径|引用 id> --confirm`。要求停止播放、占用 operation gate 并拒绝
  扫描/分析/人声/整理/元数据/曲库任务运行。只原子删除清单中的该条目（最后一条则删除隐藏清单
  文件）并单事务删除虚拟 `Track`/`track_refs`、写墓碑、推进 library/vocal revision；不修改
  keeper/物理文件；`virtual_collision` 只删引用行，真实文件与其物理 Track 保留；损坏/外部修改
  的清单拒绝覆盖并保留现场；歌单中的虚拟 path 保留为缺失项。
- **只读诊断**：`library.refs.list` / `ctl refs list` 返回 DB 投影；`library.refs.verify` /
  `ctl refs verify` 只读遍历 roots 的清单、解析路径/碰撞/引用链/identity 并比对 DB，报告
  有效/失效清单、`db_only` 陈旧投影、未索引条目、状态/keeper 不一致与问题总数（有问题时 CLI
  非零退出），绝不写清单或 DB。
- **性能加固**：扫描仍先走 `keeper_size/keeper_mtime` 快速路径（未变化 0 次身份解码）；同一
  keeper 被多个引用共享时复用一次身份计算结果（含候选搜索）；候选重指向只扫描声明时长 ±2 s
  窗口内的物理曲目并设 `MAX_REPOINT_CANDIDATES=256` 防御上限，超限直接报
  `keeper_ambiguous` 而不猜、不继续解码。调试测试覆盖 160 条大清单首次 1 次/未变 0 次/移动后
  1 次身份计算以及 257 候选零解码中止。
- **真实样本验收**：只读盘点 `/home/swordreforge/音乐/{Mili,mili}` 及整库音频（2133 个音频
  文件 / 约 97.1 GiB，29 组同大小文件）确认存在 Mili 跨专辑重复（如 `GIVE ME RICE`、
  `Paper Bouquet`、Skin-Deep Comedy、DEEMO 原声等），未修改任何真实文件或真实 DB。随后以
  ignored 测试 `real_mili_sample_acceptance_preserve_invalid_repoint_remove_and_purge` 把真实
  Mili 重复样本 `013-Gentle scent.flac` 复制到临时目录，通过真实 FLAC 走完 apply/回滚（清单、
  虚拟行、歌单、分类、快照与隔离区精确恢复）、删除 keeper→`keeper_missing` 失效/verify、恢复
  →active、外部移动唯一重指向、清空隔离区不影响引用、显式移除引用后清单/虚拟行消失且 keeper
  仍在，并断言源文件哈希不变。
- **排错顺序**：先 `ctl refs list` 看 DB 投影，再 `ctl refs verify` 看磁盘/清单/DB 是否漂移
  （`keeper_missing`/`changed` 可在恢复或移动 keeper 后重新扫描，唯一身份命中会自动重指向；
  `ambiguous` 需先处理多个候选；`outside_root` 检查 roots；`virtual_collision` 先处理占用虚拟
  路径的真实文件；`manifest_unwritable` 修复目录权限；清单损坏不会被自动覆盖，需人工修复/
  处理清单后重扫）；确认要永久放弃某条声明时用 UI 两击 `移除引用` 或
  `ctl refs remove ... --confirm`；真实曲库上的任何非只读操作仍需用户显式确认。
