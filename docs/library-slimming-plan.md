# 曲库瘦身（重复检测与安全隔离）方案

状态：**阶段 1-5 已实现（2026-12-27）**：只读分析、本地指纹缓存/频谱提示、显式
计划 + 隔离移出 + 日志 + 回滚 + 启动恢复、工具页 `曲库瘦身` 子页签，以及独立的
隔离区预览/计划/两击确认永久清空（不可回滚，逐项校验路径/大小/SHA-256，记录 `purged`
与崩溃恢复）。真实曲库阈值校准（`T-MANUAL-01`）与实机验收（`T-MANUAL-02`）仍待完成
（见第 12、15、16、17、18 节）。跨专辑移除后保留专辑条目的隐藏引用清单已完成 R0–R4，
见[专辑引用实施记录](library-slim-album-references-impl-plan.md)。

后续提案：[音频测试与缩减音频大小](audio-test-plan.md) · [风险与边界测试](audio-test-risks-and-tests.md) · [原型测试方案](audio-test-prototype-plan.md)。
该提案单独评估原采样率频谱与降采样，现有去重、保留项推荐和隔离清空行为不变。

定位：本地曲库管理的最后一块拼图——找出重复文件、同曲不同音质变体和跨专辑重复录音，
在充分证据与人工确认后把多余文件移出曲库；默认不删除、不修改标签、不联网。
已确认范围：第一阶段只做只读分析和报告；音频指纹为本地实现，优先纯 Rust，必要时可引入
许可证兼容的本地库（仍需同步 notices/deny）；算法必须对不同采样率鲁棒、与元数据联合判断。

## 1. 目标与非目标

### 目标

- **只读分析**：扫描现有曲库，按证据层级给出候选组、保留建议、冲突原因和歌单影响。
- **谨慎去重**：字节相同、解码后音频相同、同曲不同音质、跨专辑同录音分层处理；
  宁可漏报，不可误删。
- **安全落盘**：用户显式选择并确认后，把多余文件移入独立隔离区（quarantine），
  记录可校验日志，可回滚、可崩溃恢复。
- 隔离区清空是独立的第二阶段操作，二次确认后才真正释放磁盘空间。
- 与扫描、响度分析、人声分类、文件整理、元数据补全互斥；应用时必须停止播放。
- 不修改音频标签、封面或 `track_vocal` 的既有判决。

### 非目标

- 不做自动清理，不在扫描/启动/播放/刷新时运行；不默认联网。
- 不合并或改写元数据（那是 `metadata` 的职责），不移动分类目录（那是 `organize` 的职责）。
- 不生成专辑级分类判决；不把 `v1vid-tool` 的人声/器乐模型当作歌曲身份特征。
  “声纹”在这里指**音频指纹（acoustic fingerprint）**，用于判断同一录音/同源音频；
  现有 MusicNN 人声分类只作为冲突校验信号，不参与身份判定。
- 不根据码率/扩展名直接断言音质优劣；`variant::quality_rank` 的排序只作为推荐依据，
  并明确标出有损转码等疑点，最终由用户决定。
- 不处理歌词、封面等附属文件的独立去重；除非被选中音频独占，否则原样保留。

## 2. 可复用的现有能力

| 现有模块 | 用途 |
|---|---|
| `core/src/variant.rs` | `SongKey(title, artist, album)`、`QualityPreference`、`quality_rank`、`compare_quality`、`quality_label`、`is_lossless`、`is_dsd` |
| `core/src/model.rs` / 曲库 DB | `Track` 元数据、时长、码率、采样率、声道、大小、封面、CUE span |
| `core/src/decode/` | `Reader` 解码现有格式（含 DSF/DFF/WavPack/APE/CUE span），给 PCM 哈希和指纹使用 |
| `core/src/vocal.rs` / `track_vocal` | 人工判决和模型判决可做冲突校验；本工具不改判决 |
| `core/src/metadata/util.rs` | 原子写、目录 fsync、复制到临时文件、文件哈希模式 |
| `core/src/organize/` | “预览 → token → 确认 → 后台应用 → 日志 → 回滚/启动恢复”流程与操作门互斥的参考实现 |
| `core/src/db/organize.rs`、`tracks.rs` | 路径迁移、歌单引用改写、`library_deletions` 墓碑、revision 更新模式 |
| `core/src/engine.rs` | `lock_operations`、后台任务互斥检查、播放状态检查 |
| `core/src/lyrics` 等 IPC/CLI/UI 结构 | 新路由、DTO、`ctl`、工具页子页签的接入方式 |

注意：`metadata::util::hash_file` 是 64 位 FNV，用于 journal CAS 足够，但**不能**作为去重身份；
去重内容哈希必须使用强哈希（例如 SHA-256，可评估直接使用已有依赖或显式加入 `ring`/`sha2`，
并同步 `THIRD_PARTY_NOTICES.md`/`deny.toml` 检查），避免碰撞造成误删。

## 3. 重复类型与判定层级

按证据从强到弱分层，只有前几层允许产生“建议移出”，其余仅提示或直接阻断。

| 层级 | 名称 | 证据 | 默认行为 |
|---|---|---|---|
| E1 | 文件字节相同 | 大小相同 + 全文件强哈希相同 | 可建议移出多余副本；保留哪份按元数据/封面完整度与路径稳定性推荐 |
| E2 | 解码 PCM 相同 | 无损格式解码后的采样序列、采样率、声道、帧数一致（忽略标签/封面/容器） | 同一音频不同封装或标签；保留元数据/封面更完整的一份 |
| E3 | 同曲不同音质变体 | 同一 `SongKey` + 时长在容差内 + 音轨/碟号不矛盾 + 音频指纹确认是同一录音 | 按显式音质偏好推荐保留，默认不自动勾选移出 |
| E4 | 跨专辑同录音 | 规范化 `title + artist` 相同、专辑不同 + 时长接近 + 强音频指纹匹配 | **只报告**，不预选移出；用户自行选择保留与移出 |
| E5 | 疑似但不充分 | 仅标题/时长相似、指纹弱、标题带 live/remix/伴奏等版本词差异、缺元数据 | 仅人工复核，不允许在本工具直接应用移出 |
| E6 | 硬链接/同 inode | 两个路径指向同一 inode（Unix）或同一文件标识 | 单独提示“未占用额外空间”，不当作可瘦身副本处理 |
| E7 | CUE 虚拟曲目 | 同一媒体文件的多个 span | 以媒体文件为原子单位；只有整张媒体文件的全部 span 都可判定冗余时才可移出，混合/未知/单 span 冗余一律跳过并说明 |

补充规则：

- **硬冲突**（该组不得给出移出建议，应用阶段直接拒绝）：
  - 保留项缺失、不可读、文件在计划后被改动；
  - 会把一个逻辑歌曲/媒体文件的所有副本都移出；
  - CUE 组只移出部分 span，或一个候选是 CUE span、另一个是独立文件且无法确认同一媒体；
  - 同一路径重复出现在计划中，或目标隔离路径冲突/覆盖；
  - 音轨号/碟号互相矛盾，或标题版本词（live/remix/acoustic/instrumental/伴奏/纯音乐/清唱等）不一致；
  - 人工 `track_vocal` 判决相反（如一份人工人声、一份人工纯音乐）——先作为冲突展示，
    不因为音频指纹相同就替用户判断版本意图。
- **时长容差**：E1/E2 要求时长/帧数严格一致；E3/E4 使用有界容差（初始建议
  `max(1500 ms, 0.5%)`，并用样本校准）；CUE span 用 span 时长。丢失时长信息的文件只能靠
  强哈希或明确的人工复核，不自动进入 E3/E4。
- **标题版本词**只降低置信度、阻止自动建议，不删改用户标签。
- **元数据缺失**降低置信度，不阻断 E1/E2 强证据，但不作为保留项排序的唯一依据。
- **推荐保留者**：
  - E1/E2：优先标签/封面更完整、非人工冲突、被歌单/队列引用、路径不在临时命名规则下；
    平局用确定性规则（如路径字典序），结果稳定可复现。
  - E3：复用 `compare_quality`，音质偏好由用户在分析选项中显式选择
    （默认 `LosslessFirst`，可选 `BitrateFirst`）；同分按元数据完整度/大小/路径确定性排序。
    显示 `quality_label`，并注明无损/码率只是排序提示，不能证明没有有损转码。
  - E4：无默认保留建议，必须由用户指定保留项。

### 3.1 边界情况：同曲但编曲/和声不同、只有局部相似或细微差别

原则：本工具只对**同一录音资产**（不同编码/重采样副本，或同一录音的不同音质版本）给移出
建议；同一首作品的不同编曲、和声、混音、重录、现场版、采样改编只算“不同版本”，默认都保留。
不能把“作品相同/旋律相似”当作“文件重复”。

判定与降级规则：

- **同一录音、仅采样率/编码/容器不同**：重采样到统一分析域后应保持单一全局时移对齐，
  整体描述子相似度过阈值，且**有效帧覆盖率 ≥ 90%、最长连续差异 ≤ 12 帧（约 0.77 s）**，
  同时无版本词/人工分类/音轨碟号冲突。满足这些条件才进入 E3 候选；E4 使用更严阈值
  （0.84）且只报告。
- **只有部分内容相似**（例如主歌不同、副歌相同，或前段相同后段改奏）：按内容帧与整段
  对齐统计，会出现覆盖率不足或较长连续不匹配段；即使全曲平均 bit 相似度勉强过阈值，
  覆盖率和最长连续差异门禁仍将其降级为 Review-only（`fingerprint_partial_match`），
  不给 `keeper`、不计 `bytes_reclaimable`，应用阶段不可选。
- **和声/编曲/混音差异**：频谱形状与频带能量在差异段发生变化，导致对应帧相似度下降并形成
  连续不匹配段；同时版本词（live/remix/acoustic/instrumental/伴奏等）或人工 `track_vocal`
  冲突会先阻断。不要使用 chroma/和弦/调性/旋律相似度作为重复身份：同曲不同编曲共享这些
  特征最容易被误判。
- **细微差别**：编码器、重采样、相位/起始偏移造成的是零散、短时的帧差异，允许在门禁内；
  真正改变乐句/和声/配器的局部编辑通常会跨多个连续帧，超过 0.77 s 即降级 Review。
  阈值（0.78/0.84、90% 覆盖率、12 帧）是保守初值，阶段 2 需用真实曲库样本校准；
  任何阈值调整都必须保持“局部/部分匹配不可产生移出建议”的安全不变量。
- **人机边界**：即使 E3 指纹全曲通过，也只提供只读建议；阶段 3 应用前仍需用户显式确认。
  若用户认为两个和声/采样版本都值得保留，直接不选或拒绝即可；分类和标签不会被本工具改写。

## 4. 多阶段证据管线

原则：**先用便宜证据分桶，只对碰撞桶升级到昂贵证据**；避免全库两两比较。

### 阶段 0：范围快照

- 从 DB 读取 `tracks` 快照、配置的 music roots、当前播放状态、歌单引用、`track_vocal` 判决。
- 规范化路径并按 media 文件聚合 CUE span；跳过符号链接或越出配置根目录的路径（冲突提示）。
- 记录起始 `library_revision` 与每个文件 `(path, size, mtime)`，供 token/CAS 使用。

### 阶段 1：便宜分桶

- **字节重复桶**：按 `size` 分组（`size > 0` 才有意义），组内只有多个文件时才计算全文件强哈希。
- **逻辑歌曲桶**：按 `SongKey` 分桶（现有变体规则）找 E3。
- **跨专辑桶**：按规范化 `title + artist` 分桶，排除同专辑，找 E4。
- **时长辅助键**：按容差量化时长分桶（允许相邻桶，避免边界漏配），只在同桶内比较，
  防止全库笛卡尔积。
- 不做全库无键模糊匹配；如果用户需要“深度扫描”，后续可作为单独的显式选项提供
  （建立全库音频指纹索引），不改变默认的保守漏报策略。

### 阶段 2：元数据与质量审阅

- 计算时长差、音轨/碟号一致性、版本词冲突、人工/模型人声判决冲突。
- 计算元数据完整度（标题/艺术家/专辑/音轨号/封面等）和歌单/队列引用情况。
- 质量排序使用 `variant` 现成逻辑，不复制一套码率规则。
- 生成每个候选的 `reasons` 与 `conflicts`，UI 必须能看到“为什么推荐保留/为什么不可应用”。

### 阶段 3：音频证据升级

1. **全文件强哈希（E1）**：对 size 碰撞组流式计算 SHA-256 类强哈希，流式读、可取消。
   同 inode/硬链接先识别为 E6，不重复读大文件。
2. **无损 PCM 哈希（E2）**：对无损候选（或 E1 之外仅标签差异的同源文件）用 `decode::Reader`
   完整解码，在统一表示下计算采样序列摘要；必须把采样格式/声道/帧数纳入键，
   避免不同规格误判相同。仅对确定性无损路径启用；有损解码受编码延迟、解码器版本影响，
   不做 PCM 相等判定。
3. **本地音频指纹（E3/E4）**：
   - 指纹算法优先本地纯 Rust 实现；若有必要可引入许可证兼容的本地库（需同步 notices/deny），
     禁止联网或依赖外部程序。
   - 必须对不同采样率（44.1/48/96/192 kHz 及 DSD 转换路径）和编码延迟保持鲁棒：
     统一到固定分析采样率/频带归一化，特征与匹配支持时间偏移重采样/微小时长偏差；
     置信度不足时降级为人工复核。
   - 身份判定始终与元数据联合：元数据用于分桶、版本冲突和保留排序，指纹用于证据确认，
     两者都不能单独决定移出。
   - 利用现有 `decode::Reader` 解码为单声道低采样率（如 8/11 kHz），用已有 `realfft`
     做短时频谱/峰值特征，生成带时间位置的紧凑特征序列（如频谱峰值/频带能量描述子或
     星座图哈希），同时估计有效频带截止，给出“疑似有损转码/升频”的提示。
   - 匹配支持时间偏移和编码器延迟：用偏移投票/带容差序列对齐，要求覆盖较短曲目足够比例
     （例如重叠 ≥ 60%）且多个不重叠片段同时支持，不能只凭少量峰值命中。
   - 阈值、窗口和容差必须用真实曲库样本（同录音不同编码、live/remix、伴奏、现场噪声）
     校准后再决定是否允许进入 E3 建议；未校准前只输出证据/低置信度。
   - 缓存：`data_dir/cache/slim/` 下按 (规范化路径, size, mtime, 指纹算法版本) 缓存特征；
     只作加速，token/应用前仍校验文件状态。缓存不进入曲库 DB，不需要 schema 迁移。
   - 不把 `track_vocal` 作为身份特征；它只用于阶段 2 的冲突检查。

### 阶段 4：聚类与建议

- 不强依赖全局 union-find：以最强证据为锚分组，遇到关系不传递（A~B、B~C 但 A 与 C 冲突）
  或跨证据冲突时拆开并标为人工复核，避免“连坐”误删。
- 每个组输出：类型/置信度、条目（路径、音质标签、大小、时长、专辑、是否在歌单）、
  建议保留项、可移出候选、字节数估计、冲突/警告、是否可应用。
- 只有 E1/E2/E3 在无硬冲突时生成可应用候选；E4 需要用户手动选边并确认；E5 只读展示。
- 保留项校验：应用前保留项必须仍存在、可读、未被标记移出。

## 5. 计划、应用、回滚与隔离区

### 5.1 隔离而非直接删除

- 默认隔离目录：`data_dir/quarantine/slimming/<operation>/`，必须校验其不在任何 music root 下，
  否则拒绝应用（避免再次被扫描进曲库）。
- 同一文件系统用原子 rename；跨文件系统用“复制到隔离区临时文件 → fsync → 强哈希校验 →
  再删除源文件”，任何一步失败保留源文件并记录错误。禁止覆盖已有隔离文件。
- 移出曲库不等于释放磁盘：隔离区文件仍占空间。真正释放空间需要后续显式的
  “清空隔离区”操作（独立确认、校验哈希未变、逐项或整批永久删除、记录 `purged` 状态），
  第一版先不提供自动过期清理。

### 5.2 计划 token 与验证

- 分析结果只读；用户选择移出项后生成计划 token（或由 `slim.plan` 生成），绑定：
  - 当前 `library_revision`、分析选项/指纹版本/阈值；
  - 每个条目的 `old_path`、保留项路径、`size`、`mtime`、去重强哈希；
  - CUE 媒体分组、歌单影响摘要。
- 应用时重新校验 token 与文件状态；任何曲库 revision 变化、文件改动、保留项缺失、
  隔离目录/目标变化都返回明确冲突，要求重新生成计划。

### 5.3 应用步骤与日志

1. 操作门 + 检查无扫描/分析/人声/整理/元数据任务运行 + 播放状态必须是 `Stopped`。
2. 逐项校验保留项与待移出项（存在、CAS 哈希、目标空闲、空间预检）。
3. 移动文件到隔离区；日志按文件记录
   `planned/copied/moved/db_done/failed`，带移动前后强哈希；大批次分批持久化检查点。
4. DB 事务同步：
   - 删除被移出曲目的 `tracks` 行，为新 `library_revision` 写 `library_deletions` 墓碑，
     让 UI/lite 的增量同步删除该行；
   - `track_vocal` 行是 `ON DELETE CASCADE`，因此必须先把该曲目的完整判决行快照写入日志；
     删除只通过该显式迁移发生，**保留曲目的 `track_vocal` 判决绝不修改**；
   - 歌单：默认把被移出路径的歌单项改指保留项（若同一歌单已有保留项则合并为最早位置），
     并在日志中保存受影响 `playlist_items` 原始行（playlist_id/position/path）以便精确回滚；
     若无法安全重映射则标记冲突而不是静默丢失；
   - 播放器队列：通过现有 `relocate_paths` 类似机制把队列中的被移出路径改指保留项/去重
     （需新增“删除路径并重映射”的辅助方法，处理队列与当前曲目）；
   - 专辑/封面墙等由曲目派生展示的数据随 DB 刷新，不删共享封面或附属文件；
   - 附属 `.lrc`/封面只在被该文件独占且日志能证明无其他引用时随文件移动，否则原样保留。
5. 更新 revision 与客户端快照；失败项保留原因，已完成项可整批回滚。

### 5.4 回滚与恢复

- 独立日志格式 `v1vid-slim-journal`（带 format/version/checksum/state/phase），
  保存每条曲目原始 `tracks` 行、`track_vocal` 行、歌单项原始位置、文件哈希与隔离路径；
  不复用或改写 organize journal 格式。
- 回滚：校验隔离文件哈希未变、原路径未被新文件占用（冲突则保留隔离文件并告警，不覆盖）；
  移回文件，恢复 tracks/`track_vocal`/歌单项/队列引用，清墓碑并推进 revision。
- 启动恢复：daemon 启动时检查未完成/中断的 slimming journal，按状态完成回滚或修复
  DB/文件不一致，规则与 organizer 恢复相似但独立实现。
- 日志保留策略与 organize 类似，有界保留最近 N 次；已永久清空隔离文件的日志保留
  不可回滚标记。

## 6. IPC / CLI / UI

### IPC（沿用 `library.*` 风格）

建议方法（最终名称按 `api/dto.rs` 定型）：

- `library.slim.analyze`：启动只读后台分析，参数含范围（当前曲库 roots）、是否启用指纹、
  音质偏好；返回 `started/status`。
- `library.slim.status`：分析/应用/回滚进度、阶段、计数、当前条目、错误、是否可取消。
- `library.slim.result`：取得只读分析结果（分组、证据、冲突、建议）；大量分组时可压缩 DTO，
  必要时沿用 organize/metadata 的后台 `*_result` 模式。
- `library.slim.plan`：按用户选择的移出项和保留项生成应用计划与 token。
- `library.slim.apply`：校验 token + `confirm=true` 后后台应用，返回状态。
- `library.slim.cancel`：分析或应用在安全边界后停止。
- `library.slim.rollback`：按操作 id 或最近一次成功应用回滚。
- `library.slim.quarantine.list`：只读列出各操作日志的隔离占用量、可清空计数与文件状态。
- `library.slim.quarantine.plan`：`{ids:[...]}` 或 `{all:true}` 只读预览永久清空，逐项校验
  路径在隔离区内、普通文件、大小/SHA-256，返回绑定日志校验和与文件哈希的 token；冲突时
  token 为空且无条目。
- `library.slim.quarantine.purge`：`{token, confirm:true}` 后台永久删除已确认计划的隔离
  文件；要求停止播放/操作门/后台互斥，不提供取消，结束后日志标记 `purged` 且不可回滚。

旧 daemon 对未知方法返回错误，UI 与 CLI 按现有工具页模式显示“当前 daemon 不支持/请更新重启”。

### CLI

`v1vid ctl slim analyze|status|result|plan|apply|rollback` 并新增
`v1vid ctl slim quarantine [list|plan (--all|--id <id>...)|purge <token> --confirm]`
（具体参数实现时随 DTO 定型），
输出与 UI 一致的摘要/冲突/字节数；`apply` 需显式 token 与确认参数。

### UI

- 工具页新增同级子页签 **`曲库瘦身`**（`ToolsTab::Slim`，会话内状态，不写 `ui.json`），
  默认仍停在“分类与整理”，进入不自动开始分析。
- 分析面板：
  - 说明“只读分析，不删除、不移动文件”；
  - 选项：是否启用音频指纹、音质偏好（无损优先/码率优先）、开始分析；
  - 进度条/阶段/当前文件/取消；错误原因可见。
- 结果分组：`完全相同` / `同曲不同音质` / `跨专辑重复` / `需人工复核`；
  - 每组显示条目标题、路径、专辑、时长、大小、`quality_label`、证据/警告/冲突；
  - 建议保留项高亮；移出候选项默认不自动勾选（E4 必须手动选边，E5 不可操作）；
  - 显示歌单影响、预计移出字节数、隔离目录说明（移出不等于释放磁盘）；
  - 逐组或批量选择后生成计划。
- 计划确认面板：摘要、冲突阻断项、token；确认后应用；应用/回滚显示进度和结果，
  提供回滚入口与最近日志摘要。
- 复用现有玻璃卡片/表单样式和 `lazy`/`form_revision` 约束，避免在 UI 线程做文件读取/哈希。

## 7. 模块与文件建议

- `crates/v1vid-core/src/slim/`
  - `mod.rs`：类型、常量、入口；
  - `job.rs`：后台分析与应用/回滚任务状态、取消、进度；
  - `snapshot.rs`：曲库快照、CUE/路径分组、候选桶；
  - `evidence.rs`：元数据/时长/冲突/保留排序；
  - `hash.rs`：强内容哈希、无损 PCM 哈希、硬链接识别；
  - `fingerprint.rs`：音频指纹特征、匹配、缓存、频谱截止提示；
  - `plan.rs`：分组、计划、token；
  - `apply.rs`、`journal.rs`、`rollback.rs`、`sync.rs`：隔离移动、DB/歌单/队列/分类行同步与恢复；
  - `tests.rs` 或子模块测试。
- `crates/v1vid-core/src/api/dto.rs`、`api/client.rs`、`api/mod.rs`：Slim DTO、客户端方法；
- `crates/v1vid-core/src/engine/handlers/slim.rs`、`handlers/library.rs`：路由与操作门；
- `crates/v1vid-core/src/db/slim.rs`（或复用/扩展 `db/tracks.rs`、`db/playlists.rs`）：
  删行/墓碑/歌单重映射/恢复与 `track_vocal` 快照恢复的事务方法；
- `crates/v1vid/src/ctl/slim.rs` 或在现有 ctl 结构下新增子命令；
- `crates/v1vid-ui/src/app/{types.rs,message.rs,update/*,services/*,view/tools/*}`：
  `ToolsTab::Slim` 与瘦身面板；
- 文档：本文件、`AGENTS.md` 索引、`docs/engine-architecture.md`、
  `docs/ui-architecture.md`、`docs/technical-debt.md`，实现后更新 `docs/PROGRESS.md` 与
  `docs/feature-status.md`。
- 不改现有 IPC 方法签名、organize/metadata journal 格式、分类与整理语义；若新增共享文件
  操作工具，先抽低层 helper，不让 `slim` 依赖 `organize` 的内部状态。

## 8. 分阶段实施

### 阶段 0：设计与边界（当前）

- 落盘本方案并在文档索引登记；确定命名、DTO 草案和安全不变量；不改运行代码。
- 风险/副作用评估与测试样例矩阵见第 10、11 节，作为各阶段测试设计和评审的追踪基线。

### 阶段 1：只读分析引擎

- `slim` 快照/分桶、E1 强哈希、E3/E4 元数据+时长候选、E2 无损 PCM 哈希、冲突和推荐排序；
- 后台 `analyze/status/result`，只读、可取消、进度与缓存；
- CLI 只读预览与测试；不提供应用入口，不改任何文件。

### 阶段 2：音频指纹与音质审阅

- 本地指纹特征/匹配/缓存、频谱截止提示、阈值校准样本与测试；
- E3/E4 置信度接入，保证未校准或弱证据只进入人工复核。

### 阶段 3：计划、隔离应用、日志与回滚

- `slim.plan/apply/status/rollback/cancel`；隔离区移动、强哈希校验、日志、启动恢复；
- DB 墓碑/歌单重映射/队列同步/`track_vocal` 行快照恢复、操作门互斥、停播要求；
- 临时目录集成测试覆盖成功、冲突、外部修改、跨设备复制、崩溃恢复与回滚。

### 阶段 4：UI 工具页与 CLI 完整化

- `曲库瘦身` 子页签、确认/进度/回滚；CLI 完整命令；
- 实机只读分析验证误报/漏报，取得用户确认后再对真实曲库执行应用。

### 阶段 5：可选增强

- 隔离区清空（不可回滚，独立二次确认）；
- 深度全库指纹索引、报告导出（TSV/JSON）、更精细的转码/频带分析；
- 如结果体量需要再评估 rkyv 或分页压缩。

## 9. 测试与验收原则

- 详细风险、副作用和测试样例矩阵见第 10、11 节；实现时每个 `R-xx`/`S-xx` 都必须映射到
  至少一个可复现测试或人工验收步骤，新增缺陷必须补确定性回归测试。
- 测试使用 `std::env::temp_dir()` 下的临时目录和临时 SQLite，不写真实曲库；不运行 release
  构建/基准，除非用户明确要求。
- 真实曲库只做只读分析与报告核对；应用、回滚和隔离操作先在样本目录验证，取得用户确认后
  再对真实文件执行。

## 10. 风险与副作用评估

### 10.1 风险分级

- **严重**：可能造成不可恢复的数据丢失、误删或曲库损坏（即使默认隔离，清空隔离区、
  回滚覆盖或日志误清理也会达到此级）。
- **高**：曲库/文件/歌单/分类状态不一致，需要人工修复或可能误导用户。
- **中**：局部功能错误或可回滚的副作用，清理/重试可恢复。
- **低**：性能、体积、日志或体验问题，不改变数据正确性。

概率用“高/中/低”标注实现前的预期，实现和实测后必须回填真实结果与残余风险。
所有风险默认处理原则：**宁可漏报，不可误移；冲突即阻断；所有写操作日志化且可回滚。**

### 10.2 风险清单

| ID | 风险点 / 触发 | 直接后果 | 等级 / 概率 | 防护、检测与缓释 | 样例 |
|---|---|---|---|---|---|
| R-01 | 强度不足的哈希（如 64 位 FNV）被用作去重身份，或大小相同碰撞 | 不同音频被判为同一文件而移出 | 严重 / 低 | 去重只用强内容哈希（SHA-256 类）；不得复用 `metadata::util::hash_file` 的 FNV 作为去重依据；哈希前先按大小过滤，流式校验并记录算法版本 | T-DET-01, T-DET-02 |
| R-02 | 无损 PCM 哈希遗漏采样率/位深/声道/帧数，或对有损解码结果做 PCM 相等判定 | 不同版本/不同解码延迟被误判相同 | 严重 / 中 | PCM 键包含解码格式、采样率、声道、帧数；仅对确定性无损路径启用；有损只走指纹并保留人工复核 | T-DET-02, T-DET-03 |
| R-03 | 音频指纹误匹配（同名 live/remix/伴奏/清唱/翻唱、噪声、变速、截取片段、局部和声/编曲差异） | 给出错误保留建议或错误合并 | 严重 / 中 | 指纹仅在元数据+时长桶内升级；要求重叠比例、多个不重叠片段、时间偏移对齐，并增加有效帧覆盖率≥90%与最长连续差异≤12帧门禁；部分匹配只能产生 Review，不生成 keeper/可回收字节；版本词/人工判决冲突直接阻断；阈值用真实样本校准前不进入可应用建议 | T-DET-04, T-DET-05, T-DET-10, T-MANUAL-01 |
| R-04 | 元数据键相同但录音不同（同名不同曲、标签缺失/被补全后趋同、合辑/精选重复） | 误合并或漏报 | 高 / 中 | 同一 `SongKey` 仍要求时长容差与指纹确认；跨专辑 E4 只报告不强选；缺元数据不自动进入 E3/E4 | T-DET-04, T-DET-06 |
| R-05 | 聚类传递导致“连坐”（A~B、B~C 但 A、C 冲突） | 整组被误判并建议移出 | 严重 / 中 | 不做全局无约束 union-find；冲突拆分/人工复核；锚定最强证据；计划中逐项复核 | T-DET-07 |
| R-06 | 用户/程序移出全部副本、保留项丢失或保留项本身也被选中 | 逻辑歌曲在曲库中消失 | 严重 / 中 | 生成计划与 apply 前双重校验保留项存在、可读、未选中移出；每组至少留一份；冲突阻断并给出原因 | T-SAFE-01, T-FAIL-01 |
| R-07 | `track_vocal` 受 `FOREIGN KEY ... ON DELETE CASCADE` 影响，删除 `tracks` 行时判决被级联删除；恢复不完整或误改保留项 | 人工分类/模型判决丢失或被改判 | 高 / 中 | 删除前把完整判决行快照写日志；回滚原样恢复并推进 revision；保留项判决不修改；不引入 stale/清理规则 | T-SAFE-02 |
| R-08 | 歌单项重映射/合并错误、位置丢失，或删除歌单最后引用 | 歌单内容变化或顺序错乱 | 高 / 中 | 计划展示歌单影响；默认重映射到保留项并去重；日志记录完整原始行（含 position）用于精确回滚；无法安全映射则阻断 | T-SAFE-03, T-FAIL-02 |
| R-09 | 队列/当前曲目仍持有被移出路径（停止状态下也可能保留当前曲目） | 后续播放失败、界面显示幽灵条目 | 高 / 中 | 应用前要求 `Stopped`；队列路径重映射/去重并清理当前曲目；日志化并回滚；检查 `PlayerState` 与 UI 同步 | T-SAFE-04 |
| R-10 | 计划后文件被外部修改/移动/删除，或曲库 revision 变化（TOCTOU） | 移动错文件或基于过期信息操作 | 严重 / 中 | token 绑定 revision、path、size、mtime、强哈希；apply 逐项 CAS 校验，不一致即拒绝并要求重新计划 | T-FAIL-03 |
| R-11 | 跨文件系统复制中断、空间不足、权限错误或 fsync 失败 | 半截隔离文件、源文件丢失/损坏 | 严重 / 中 | 同盘优先 rename；跨盘“临时副本 → 写出 → fsync → 强哈希复核 → 删除源”；失败保留源并清理临时文件；预检空间与可写性 | T-FAIL-04, T-FAIL-05 |
| R-12 | 隔离路径冲突/覆盖已有文件，或隔离目录落在 music root 内 | 覆盖用户文件；被扫描器重新收录 | 严重 / 低 | 隔离目录独立于 roots 且 apply 时校验；隔离文件名唯一并拒绝覆盖；目标存在即冲突 | T-FAIL-06, T-RUN-03 |
| R-13 | 删除 track 后墓碑/增量同步处理错误，或隔离文件被重扫 | UI/lite 残留幽灵行或重复出现 | 高 / 中 | 写 `library_deletions` 并推进 `library_revision`；校验全量/增量快照一致；隔离区不在 roots；回滚清墓碑 | T-SAFE-05, T-RUN-01 |
| R-14 | 进程崩溃/断电发生在文件移动、复制、DB 事务或日志检查点之间 | 文件与 DB 不一致、部分应用 | 严重 / 中 | 每步先写日志状态再操作并带哈希；启动恢复按状态修复/回滚；测试在每两个步骤之间注入崩溃 | T-FAIL-07, T-FAIL-08 |
| R-15 | 回滚时原路径已有新文件，或隔离文件被外部修改；直接覆盖会破坏数据 | 用户新文件或隔离文件被覆盖 | 严重 / 中 | 回滚前校验隔离文件哈希与目标空闲；任何冲突只告警/保留文件，不覆盖；要求人工处理 | T-FAIL-09 |
| R-16 | 与扫描/分析/人声/整理/元数据任务并发，或应用期间开始播放；分析阶段重 I/O | 状态竞争、文件被占用/改动、播放卡顿 | 高 / 中 | 复用并扩展 operation gate：写操作互斥；apply 要求停止播放且拒绝后台任务；播放启动检查 slimming busy；分析后台限流、可取消 | T-CONC-01, T-CONC-02 |
| R-17 | 日志损坏/被截断/被篡改；日志保留策略误删仍可回滚的隔离文件或记录 | 无法回滚或误删隔离文件 | 严重 / 低 | journal 带 format/version/checksum/state/phase；校验失败拒绝静默恢复；只要隔离文件存在就保留对应记录；清空需单独记录 | T-FAIL-10, T-RUN-04 |
| R-18 | 符号链接指向库外、硬链接共享 inode、特殊/非 UTF-8/超长文件名 | 删除目标文件或误判重复/空间 | 高 / 中 | 跳过符号链接或按链接本身处理，不跟随目标；硬链接识别为 E6 不按副本；路径用 `PathBuf` 与长度/编码校验 | T-DET-08, T-FAIL-11 |
| R-19 | Windows 文件锁/杀毒占用/rename 语义、大小写不敏感路径、长路径；Linux 权限/只读目录 | 移动失败、部分条目已处理或路径冲突漏检 | 高 / 中 | 逐项错误记录与可继续/回滚；同盘 rename 与跨盘回退；路径冲突按平台规则校验；测试跨平台和失败后状态 | T-FAIL-12, T-PLATFORM-01 |
| R-20 | 大曲库全量比较/全量解码造成 CPU、磁盘、内存压力；UI 同步阻塞或取消失效 | 界面卡死、扫描耗时过长或磁盘打满 | 中 / 中 | 分桶避免两两比较；昂贵解码只对碰撞组；后台任务限并发、进度/取消检查；UI 仅轮询状态；大库性能测试 | T-PERF-01, T-PERF-02 |
| R-21 | 指纹缓存因路径/大小/mtime 未变但内容替换、版本升级或缓存损坏而复用旧结果 | 错误证据或漏报 | 中 / 低 | 缓存键含算法版本与路径/size/mtime；apply 仍做内容 CAS；损坏缓存忽略重建；升级版本自动失效 | T-DET-09 |
| R-22 | 用户以为“瘦身”已释放空间，实际隔离区仍占空间并可能占满磁盘 | 磁盘空间未释放或新写入失败 | 中 / 高 | UI/CLI 明确区分“移出曲库”和“清空隔离区”；计划展示 quarantine 字节数；空间预检；清空前二次确认 | T-RUN-04, T-MANUAL-02 |
| R-23 | 移出/回滚后重扫、元数据补全、整理或组织缓存与墓碑/封面/附属文件交互异常 | 重复行、封面丢失、缓存误导或误改分类 | 高 / 中 | 应用后不自动重扫但验证扫描不复活；回滚清墓碑并恢复行；保留共享封面/附属文件；`organize_probe_cache` 验证；分类规则不变 | T-RUN-01, T-RUN-02, T-SAFE-06 |
| R-24 | 用户在确认/清空时误解操作范围、误选大量条目或确认疲劳 | 批量误移或不可逆清空 | 高 / 中 | 默认不自动勾选；显示分组证据/冲突/字节数/歌单影响；操作摘要与明确二次确认；第一版不提供永久删除 | T-MANUAL-02, T-UI-01 |
| R-25 | 日志/报告泄露本地路径或指纹/分类数据；报告或缓存被外部读取 | 隐私/信息暴露 | 低 / 中 | 全部本地处理、不联网；缓存/日志放 `data_dir`；报告不包含原始指纹字节，只显示摘要；访问权限随 data_dir | T-DET-09, T-MANUAL-02 |
| R-26 | 旧 daemon/UI/CLI 版本不匹配，IPC 方法或 DTO 不兼容 | 工具页报错或行为不一致 | 中 / 中 | 沿用未知方法错误与“请更新/重启 daemon”提示；新 DTO 只加新方法，不改现有方法签名/格式 | T-CONC-03 |
| R-27 | 未来“清空隔离区”阶段权限校验不足或哈希校验遗漏 | 不可逆误删 | 严重 / 中 | 独立操作、逐项/整批哈希校验未变、显式二次确认、记录 `purged` 不可回滚标记；不与常规应用共用确认 | T-RUN-04 |
| R-28 | slim 启动恢复与 organize/metadata 恢复并发或越界读取/改写它们的日志 | 恢复互相抢锁、误恢复/覆盖别的模块状态 | 严重 / 低 | slim 使用独立日志目录/格式/校验和，恢复只扫描自身目录；启动恢复与 organize/metadata 恢复串行互斥（各自 running/busy 标志 + operation gate），不共享 journal 格式或状态字段；阶段 3 必须接入并测试 | T-RUN-05 |
| R-29 | slim 移出/回滚路径与 organize/metadata 的历史可回滚日志交叉，之后它们回滚找不到文件或部分失败 | 其他模块回滚被阻塞或需人工处理 | 高 / 中 | 阶段 3 apply 前检查目标路径是否被未回滚的 organize/metadata 日志引用并警告/阻断；回滚只做校验后移动，缺文件/哈希不符一律告警不覆盖；文档明确先回滚旧操作再瘦身的顺序 | T-RUN-06 |
| R-30 | slim 删除/恢复曲目未正确推进共享 revision/墓碑或未完整恢复 `track_vocal`，污染 UI/lite/元数据用的快照缓存 | 全量/增量快照不一致、分类判决丢失、其他模块看到幽灵行 | 高 / 中 | 复用 DB 事务/墓碑/revision 语义；删除前快照 `tracks`+`track_vocal` 行；回滚恢复行与歌单项并推进 library/vocal revision；保留曲目判决不改；验证全量/增量同步与其它模块后续操作 | T-SAFE-07 |

### 10.3 副作用清单（写入操作时逐项核对）

| ID | 对象 / 操作 | 副作用 | 可逆性 | 验证点 |
|---|---|---|---|---|
| S-01 | 源音频文件（移出） | 原路径消失；同盘 rename 保留内容/权限，跨盘复制后删除源；源内容必须逐字节不变 | 可回滚（隔离文件保持原样） | 移动前后强哈希/大小一致；未被选文件不动；权限/时间策略有记录 |
| S-02 | 隔离区目录与磁盘 | 生成唯一操作目录和原样文件；占用与曲库同等空间 | 可回滚删除隔离副本；清空不可逆 | 不覆盖既有文件；隔离区不在 roots；磁盘空间预检与剩余空间提示 |
| S-03 | 跨盘临时文件 | 写入隔离区旁的临时副本，失败/崩溃可能遗留 | 临时文件清理/恢复扫描 | 成功后无临时残留；中断后源仍在、临时文件不冒充隔离结果 |
| S-04 | 附属文件（`.lrc`、CUE、sidecar 封面、缓存封面） | 默认不随音频删除；仅确认独占时随隔离文件移动；可能留下无主歌词/封面 | 随日志可回滚；未移动者不动 | 共享附属文件保持；独占附属文件随行且回滚恢复；封面缓存不误删 |
| S-05 | `tracks` / `library_deletions` / `library_state` | 删除被选中行、写墓碑、推进 `library_revision`；保留行及其响度/ReplayGain/封面字段不变 | 由日志快照恢复并推进 revision | 全量快照与 `since_revision` 增量结果一致；列表/搜索/专辑视图刷新 |
| S-06 | `track_vocal` / `vocal_state` | 被移除行因外键级联删除，`vocal_state` 变化；保留行判决不改；手册判决需快照 | 回滚原样恢复行、来源/分数/模型/时间字段 | 应用后仅被移出行消失；回滚后含人工/模型判决完全一致；不产生 stale/清理 |
| S-07 | 专辑派生展示与 `album_vocal` | 专辑曲目数/封面墙/音质统计变化；休眠的 `album_vocal` 不作为删除依据 | 随曲库数据恢复 | 保留项分组正确；无专辑级分类判决变更；封面共享不丢失 |
| S-08 | `playlist_items` | 被移出路径重映射到保留项；同歌单重复项折叠到最早位置；需保留原行快照以精确回滚 | 日志恢复原 playlist_id/position/path | 歌单影响与计划一致；缺失/stale 项不被误改；回滚顺序恢复 |
| S-09 | 播放器队列/当前曲目/状态 | 停止播放后队列路径重映射/去重；当前曲目引用需清理或重映射；停止状态不应残留幽灵路径 | 回滚同步播放器内存状态（若仍运行） | `PlayerState`/队列/播放下一首/UI 当前曲目均无失效路径；恢复原路径 |
| S-10 | UI / lite / IPC 快照缓存 | 客户端通过墓碑/revision 删除行；已加载的分析结果/选择状态可能过期需清空或提示重跑 | 重新分析可恢复；无 `ui.json` 改动 | UI 与 lite 行数一致；旧分析结果标记过期；不会自动重扫/自动应用 |
| S-11 | 扫描/整理/元数据缓存（`organize_probe_cache` 等） | 移除曲目可能留下无害缓存条目；后续重扫/整理读取应不受误导 | 可重建缓存 | 应用/回滚后整理预览和重扫结果正确；不依赖过期路径 |
| S-12 | `cache_dir/slim/fingerprints`、后续 `data_dir/slim` 日志/隔离区 | advisory 指纹缓存、未来 slim 日志、隔离音频增加占用；缓存只用自身目录并按 20k/256 MiB 裁剪；清空历史不会自动删除仍可回滚的隔离文件 | 缓存可删/重建，写失败忽略；日志有界保留；隔离需显式清空 | 缓存损坏/不匹配重建；裁剪不删其它目录；日志有界且保留未清空隔离记录 |
| S-13 | 元数据/音频内容/音频配置 | 设计上无标签/封面写入、无重采样、无 EQ/音量/输出设备/配置文件变更、无网络请求 | 不适用（应零副作用） | apply/rollback 前后未选文件字节哈希不变；`config.json`/`ui.json` 不变；进程无网络访问 |
| S-14 | 外部程序/系统监视器 | 文件 move/unlink 会触发 inotify/备份软件/外部播放器观察；外部程序可能占用文件或重新创建原路径 | 工具无法撤销外部行为，需冲突检测 | 文件被锁/被占用时报错不破坏；回滚遇到外部新文件拒绝覆盖 |
| S-15 | 用户界面/日志/通知 | 新增分析与失败日志/进度；不应刷屏或泄露敏感信息 | 无数据副作用 | 日志限流与级别正确；错误信息含明确原因但不打印原始音频/密钥 |
| S-16 | 阶段 1/2 内存与后台任务 | `SlimJob` 在内存保存状态/结果直到下一次分析或 daemon 重启；运行期间短暂拒绝其他后台任务；允许播放但共享磁盘 I/O | 无库数据副作用；唯一持久化是 `cache_dir/slim/fingerprints` 有界 advisory 缓存 | 结果重启即失；取消后线程退出；不写 DB/曲库文件/日志文件/journal；缓存写失败忽略；互斥释放后可继续其它工具 |

## 11. 测试样例矩阵

实现阶段按下表准备可复现样例；每个测试只使用临时目录/临时 SQLite，样本文件用脚本或测试
夹具生成（自生成/自编码，不引入许可证不明的真实歌曲）。

### 11.1 样例素材夹具

| 夹具 ID | 内容 | 用途 |
|---|---|---|
| FIX-01 | 两个字节完全相同的确定性 WAV；另一份只改文件名/目录 | E1、硬链接对照、保留项平局排序 |
| FIX-02 | 同一 PCM 的 WAV 与无损封装（如 FLAC/ALAC）及仅标签/内嵌封面不同的副本 | E2、CAS、封面共享 |
| FIX-03 | 同一录音的多音质版本（无损 + 有损 192/320/Opus 等）及元数据一致/缺失两种情况 | E3、音质偏好、码率排序提示 |
| FIX-04 | 同名但不同录音（live/remix/伴奏/清唱/长度差在容差内外）；跨专辑/合辑重复录音 | E4/E5、冲突与人工复核 |
| FIX-05 | 含 CUE + 整轨媒体的专辑：全部 span 重复、部分 span 重复、未知/混合 span、standalone 与 CUE 混合 | E7、CUE 原子性 |
| FIX-06 | 硬链接对、指向曲目的符号链接、指向库外的符号链接、特殊/长路径/中文空格文件名 | E6、路径安全 |
| FIX-07 | 带歌单引用、队列引用、人工与模型 `track_vocal` 判决、封面路径、附属 `.lrc` 的曲目 | S-04..S-09 |
| FIX-08 | 损坏/截断音频、零时长、缺标签、无解码器支持的样本 | R-02/R-03/R-04 降级与跳过 |
| FIX-09 | 不可写目录、目标已存在、磁盘空间不足模拟、文件计划后被外部修改/占用（含 Windows 锁定场景） | R-10..R-15、R-19 |
| FIX-10 | 同一作品的部分相同版本：前 7 s 相同后 3 s 改奏/换和声、整曲重新编曲、仅一段细微变化（<0.5 s 与 >1 s 各一）、变速/剪辑版 | 局部相似边界判断与 Review 降级 |
| FIX-11 | `crates/v1vid-core/tests/fixtures/slim/` 自生成真实编码夹具（8.5 s 连续多频正弦混合）：FLAC 44.1/48 kHz、MP3 128/320、AAC 128、Opus 128、异曲 FLAC、前 7 s 相同后 1.5 s 改奏的 partial FLAC；由 `scripts/gen-slim-fixtures.py` 生成，测试用 `include_bytes!` 不依赖编码器 | 阶段 2 真实解码路径/有损鲁棒性/频谱上限/异曲与部分重叠 |

### 11.2 测试组与覆盖范围

| 测试 ID | 场景 | 覆盖风险 / 副作用 |
|---|---|---|
| T-DET-01 | 大小分桶、全量强哈希、碰撞/不同大小/零字节、流式哈希边界 | R-01 |
| T-DET-02 | 无损 PCM 哈希：同 PCM 不同容器/标签相等，不同采样率/声道/位深/帧数不相等；有损不走 PCM | R-01, R-02 |
| T-DET-03 | DSD/DSF/DFF/WavPack/APE/有损格式解码可比性、失败降级与不支持格式 | R-02, R-03, FIX-08 |
| T-DET-04 | 时长容差边界、版本词（live/remix/伴奏/清唱等）、元数据缺失、人工人声/纯音乐判决冲突 | R-03, R-04 |
| T-DET-05 | 指纹匹配：编码延迟/时间偏移/片段截取/噪声/变速/错误样本；未校准阈值只进人工复核 | R-03 |
| T-DET-10 | 局部相似与细微差异：部分相同/换了和声或编曲/局部编辑的样例必须落入 Review（`fingerprint_partial_match` 或 `fingerprint_mismatch`），不得有 keeper 或可回收字节；跨采样率同录音仍通过覆盖率门禁 | R-03, FIX-10 |
| T-DET-06 | 同 `SongKey` 不同曲、跨专辑同曲、合辑/单曲重复；E4 不预选、E5 不可应用 | R-04, R-05 |
| T-DET-07 | 传递聚类冲突拆分、重复路径去重、候选组稳定性/确定性排序 | R-05 |
| T-DET-08 | 硬链接/符号链接/同 inode 处理、CUE 组不整组删除时阻断 | R-18, E6/E7 |
| T-DET-09 | 指纹缓存命中/路径或大小或 mtime 变化/版本升级/缓存损坏/隐私字段/容量裁剪（数量与字节上限，不动非 `.bin`） | R-21, R-25, S-12 |
| T-DET-11 | 44.1/48/96/192 kHz 跨采样率同录音归组；真实 FLAC/MP3 128/320/AAC 128/Opus 128 夹具同组；夹具异曲/部分重叠落 Review；48 kHz 频谱上限区分低频、含高频与真实 LAME 有损频带；提示不改变 keeper/指纹身份 | R-02, R-03, R-21, FIX-11 |
| T-SAFE-01 | 生成计划后应用与回滚；验证保留项和未选文件不变、每组至少保留一份 | R-06, S-01 |
| T-SAFE-02 | `track_vocal` 人工/模型行在应用被级联删除后回滚完整恢复，保留项判决不变，`vocal_state`/快照一致 | R-07, S-06 |
| T-SAFE-03 | 歌单含单/双重复项、多歌单、缺失项：重映射/合并/位置与回滚精确恢复 | R-08, S-08 |
| T-SAFE-04 | 停止状态下当前曲目/队列含被移出路径：应用重映射/清理、下一首播放、回滚恢复 | R-09, S-09 |
| T-SAFE-05 | `library_deletions` 墓碑 + `library_revision`：全量快照与 `since_revision` 增量、UI/lite 行一致 | R-13, S-05, S-10 |
| T-SAFE-06 | 共享/独占 `.lrc`、封面、CUE 附属文件应用/回滚；`organize_probe_cache` 与后续整理/扫描 | S-04, S-07, S-11, R-23 |
| T-FAIL-01 | 保留项缺失/被选移出/不可读、移出全部副本、计划重复路径 | R-06, R-10 |
| T-FAIL-02 | 歌单引用无法安全重映射时的阻断与原因 | R-08 |
| T-FAIL-03 | 计划后文件 size/mtime/哈希变化、曲库 revision 变化、token 过期/篡改/重复使用 | R-10, R-17 |
| T-FAIL-04 | 跨设备复制路径：成功、复制中断、fsync/哈希校验失败、未删除源、临时文件清理 | R-11, S-03 |
| T-FAIL-05 | 磁盘空间不足/只读目录/权限不足/目标被占用 | R-11, R-19 |
| T-FAIL-06 | 隔离区位于 music root、目标已存在、路径长度/父子目标冲突 | R-12 |
| T-FAIL-07 | 在文件移动/复制/DB 事务/日志检查点每两个步骤之间注入崩溃，重启恢复 | R-14 |
| T-FAIL-08 | 日志截断/损坏/校验失败、半批应用、部分失败后继续或整批回滚 | R-14, R-17 |
| T-FAIL-09 | 回滚时原路径被外部新文件占用、隔离文件被修改；应告警保留而不覆盖 | R-15 |
| T-FAIL-10 | 日志篡改导致 checksum 失败；过期 token 与 journal 保留策略 | R-17 |
| T-FAIL-11 | 符号链接目标、硬链接 inode、非 UTF-8/特殊/超长路径不误删 | R-18 |
| T-FAIL-12 | Windows 文件占用/rename/大小写/长路径，Linux 权限/只读与网络挂载失败 | R-19 |
| T-CONC-01 | analysis/apply/rollback 与扫描/分析/人声/整理/元数据任务互斥矩阵 | R-16 |
| T-CONC-02 | apply 期间尝试播放、播放中 apply；后台分析可取消与进度 | R-16, R-20 |
| T-CONC-03 | 旧 daemon 未知方法提示、新 DTO 兼容、daemon 重启后 UI 状态 | R-26, S-10 |
| T-RUN-01 | apply 后重扫不复活被移出路径；回滚后重扫恢复正常；全量/增量同步一致 | R-13, R-23 |
| T-RUN-02 | 元数据补全/整理/人声分析在 apply 或 rollback 后运行，分类语义不变 | R-23, S-06, S-11 |
| T-RUN-03 | 隔离区被加入 music root 的防护与提示 | R-12, R-13 |
| T-RUN-04 | 隔离文件占用空间/清理预览；未来清空需二次确认且哈希变化拒绝 | R-17, R-22, R-27 |
| T-SAFE-07 | 应用/回滚后 `tracks`/`library_deletions`/`library_revision`、`track_vocal`/`vocal_state`、歌单/队列/`library_snapshot` 全量与增量一致；保留曲目判决与元数据不变 | R-30, S-05, S-06, S-08 |
| T-RUN-05 | 启动时同时存在 slim/organize/metadata 日志（含损坏/已完成/可恢复组合）：slim 只恢复自身日志，与另两个恢复串行，不改变其日志/状态；无 slim 日志时不启动恢复线程 | R-28 |
| T-RUN-06 | 存在未回滚 organize/metadata 日志时对相关路径瘦身：预检警告/阻断；交叉回滚时缺文件/哈希不符只告警不覆盖，不破坏另一模块日志 | R-29 |
| T-PERF-01 | 大规模合成曲库分桶复杂度（避免 O(n²)）、昂贵解码只针对碰撞桶、缓存复用 | R-20 |
| T-PERF-02 | 大库 analyze/apply 进度、内存上限、取消延迟、UI 不阻塞（debug/ignored 基准按仓库规则） | R-20 |
| T-PLATFORM-01 | Linux/Windows（可用 `cargo check --target` 或平台条件测试）路径/rename/锁差异 | R-19 |
| T-UI-01 | 结果分组展示、默认不勾选、冲突不可选、歌单/空间提示、确认/回滚/过期结果提示 | R-24, S-10 |
| T-MANUAL-01 | 真实曲库只读分析抽样：live/remix/伴奏/合辑/多音质，统计误报漏报并校准指纹阈值 | R-03, R-04 |
| T-MANUAL-02 | 真实样本目录应用/回滚/清空演练（用户确认后），核对 UI/CLI/磁盘/歌单/分类 | R-22, R-24, R-25 |

### 11.3 阶段准入门槛

- 阶段 1 只读分析：T-DET-01..09 通过；无真实文件写入；真实曲库只做只读抽样。
- 阶段 2 指纹：T-DET-04/05/09/11 已通过本地测试；T-MANUAL-01 真实曲库校准
  （含真实有损转码样本）仍待完成，未校准前未达阈值只保留人工复核。
- 阶段 3 应用/回滚：T-SAFE-01..07、T-FAIL-01..12、T-CONC-01..03、T-RUN-01..06 必须通过后
  才允许默认提供应用入口；任何崩溃注入失败必须先修复并补回归测试。
- 阶段 4 UI：`曲库瘦身` 子页签的 T-UI-01 状态构建/选择/冲突不可选/旧 daemon 提示测试与
  `services/slim.rs` 交互状态测试、`form_revision` 测试已通过（见 §17）；真实 daemon/UI
  实机交互验收仍待 T-MANUAL-02；T-CONC-03、T-RUN-01 走已有本地测试与旧 daemon 路径。
- 阶段 5 清空隔离区已在第 18 节实现并通过本地 T-RUN-04/失败回归测试；真实样本目录演练
  与 T-MANUAL-02 仍待用户确认后执行。
- 实现完成后在本节回填各风险的实际等级/概率、已关闭/残余风险和对应测试名。

## 12. 阶段 1 实现记录（2026-12-27）

已落地只读分析，范围严格限制为报告，不包含 `plan/apply/rollback/quarantine`，也不写
曲库文件或数据库：

- 核心模块 `crates/v1vid-core/src/slim/`：
  - `analysis.rs`：快照筛选（跳过 CUE/缺失/符号链接/零字节，大小与 mtime 校验）、
    硬链接 E6（Unix dev/ino，不报可回收字节）、E1 全文件 SHA-256、E2 无损解码 PCM 哈希
    （原生采样率、采样序列+采样率+声道/单声道标记+帧数，不做有损 PCM 判定）、
    E3/E4 元数据键+时长容差+版本词/人声分类/音轨碟号冲突+指纹确认、成对一致聚类
    （禁止传递连坐），证据不足或冲突形成 Review 组，E4 只报告无保留建议。
  - `fingerprint.rs`：纯本地 Rust 音频指纹。解码先到现有 48 kHz DSP 管线率（同时提取
    高频截止提示），再用内部 `StreamResampler` 降到固定 8 kHz 单声道（覆盖
    44.1/48/96/192 kHz 与 DSD 转换路径），Hann 1024 点 FFT、64 ms hop、
    80–3600 Hz 的 16 个对数频带，每帧 32 位（16 位相对帧均值的频谱形状 + 16 位相对上一帧
    的时序方向），增益无关；匹配搜索 ±40 帧（约 ±2.56 s）的编码器/重采样延迟偏移，要求
    至少 8 s 且不少于较短曲目 60% 的重叠、足够活跃帧与多帧 bit 一致率；E3 阈值 0.78、
    E4 阈值 0.84。比较结果还统计帧级匹配（帧相似度 ≥0.75）、有效帧覆盖率（≥90%）与
    最长连续差异（≤12 帧，约 0.77 s）；覆盖不足/局部差异超限/相似度不足分别降级为
    Review 的 `fingerprint_partial_match`/`fingerprint_mismatch`，不产生 keeper 或可回收
    字节。阈值仍需阶段 2 用真实曲库样本校准，当前阶段不会触发任何移出操作。阶段 2 追加
    了缓存、48 kHz 频谱上限提示与多采样率测试，见第 15 节。
  - `hash.rs`：直接使用已在依赖图中的 `ring`（0.17.14）做流式 SHA-256（不引入新的第三方
    crate），避免把 64 位 FNV journal 哈希用于去重身份；读前/读后文件状态不一致按错误跳过。
  - `evidence.rs`：元数据完整度、保留下来的较优项排序（E1/E2 按元数据/封面、较小文件、
    路径；E3 按用户音质偏好 `QualityPreference`、元数据、路径），版本词
    live/remix/acoustic/instrumental/伴奏/纯音乐/清唱/现场/翻唱等与人工/模型
    `VocalClass` 冲突阻断建议。
  - `job.rs`：后台单实例任务、进度阶段（snapshot/hash/pcm/fingerprint/compare）、取消；
    分析期间通过 operation gate 与扫描/响度/人声/整理/元数据补全互斥，允许只读播放。
- IPC/API：新增 `library.slim.analyze`（选项 `fingerprint`、`quality_preference`）、
  `library.slim.status`、`library.slim.result`、`library.slim.cancel`，并在 API client
  与 DTO 中暴露 `SlimAnalyzeOptions`/`SlimStatus`/`SlimResult`/`SlimGroup`/`SlimEntry` 等。
- CLI：`v1vid ctl slim [analyze [--no-fingerprint] [--quality lossless|bitrate]|status|result|cancel]`，
  正式报告以 JSON 输出（`report` 为 `result` 别名）；旧 daemon 返回未知方法错误。
- UI：尚未接入（按阶段 4 计划）；不会影响现有工具页和 `ui.json`。
- 已通过的验证：`cargo fmt --all`、`cargo test -p v1vid-core slim`（阶段 1 的 15 项 +
  阶段 2 新增 9 项共 24 项：字节重复、不同封装 PCM 相同、44.1/48 及 44.1/48/96/192 kHz
  同录音匹配、真实 FLAC/MP3(128/320)/AAC(128)/Opus(128) 夹具全部归入同曲变体、
  夹具异曲/部分重叠降级 Review、不同录音降级 Review、部分相同/改奏降级
  `fingerprint_partial_match`、局部差异在平均相似度过阈时仍被覆盖率/连续差异门禁拒绝、
  关闭指纹降级、人工人声冲突、版本/音轨冲突、硬链接、CUE 跳过、取消失败、指纹偏移/
  无关样本、静音拒绝、采样哈希预筛仍需全文哈希复核、指纹缓存命中/版本失效/损坏重建、
  缓存容量裁剪（数量/字节）、频谱上限高低频内容区分与真实有损夹具频带提示）、
  `cargo clippy --workspace --all-targets -- -D warnings`。
- 阶段 2 已完成本地缓存、频谱提示、真实有损编码夹具与相关测试（第 15 节）；仍待：真实
  曲库指纹阈值校准与 T-MANUAL-01 样本评测、阶段 3 隔离区/应用/回滚/日志、歌单/队列/
  分类联动、UI 子页签；当前没有移出/应用入口，真实曲库仅可运行只读分析（会写有界
  advisory 缓存）。

## 13. 副作用最小化与对 organize / metadata 快照恢复的影响评估

### 13.1 当前阶段（阶段 1-3）剩余副作用

`analyze` / `plan` 仍只读（仅 advisory 指纹缓存与临时读文件）；只有用户显式执行
`plan` 得到无冲突 token、再 `apply --confirm` 且停止播放后，才会进入阶段 3 写路径：
移动文件到隔离区、写 `data_dir/slim` journal、修改 DB/歌单/队列、推进 revision。所有
路径都受 token/CAS/操作门保护，且可回滚。

| 项目 | 说明 | 是否可接受 / 边界 |
|---|---|---|
| 分析/计划只读 I/O | 大小碰撞文件的采样/全文 SHA-256、无损碰撞组的原生采样率 PCM 解码、E3/E4 候选的 48 kHz 解码+指纹/频谱提示；计划只哈希用户选中的 remove/keeper 文件 | 读前/读后校验 size+mtime/hash；不修改源文件；失败/取消按错误处理 |
| 指纹缓存写入 | 仅 `cache_dir/slim/fingerprints/*.bin`；按算法版本+路径+size/mtime，原子写、损坏/不匹配重建、写失败忽略，上限 20k 文件/256 MiB，最旧裁剪仅删自身 `*.bin` | advisory，可删除重建；不参与身份；不是快照/恢复日志 |
| 隔离区与 journal | 仅 `apply` 后生成 `data_dir/quarantine/slimming/<id>/` 原样文件与 `data_dir/slim/<id>.json`；隔离目录拒绝与曲库根重叠 | 移出不释放磁盘；应用后 journal 保留（支持回滚/审计）；仅旧的 `rolled_back`/`purged` 日志各按 50 条裁剪；永久清空属阶段 5 独立操作（见 §18） |
| DB/歌单/队列/分类 | `apply` DB 事务删除 remove 行、写 `library_deletions`+`library_revision`、迁移歌单到 keeper、重写停止队列；删除前快照完整 `tracks`+`track_vocal` 行；保留项与其它曲目判决不变 | 全部同事务/日志可回滚；外部修改/冲突不覆盖；回滚恢复行、判决、歌单原位置、队列快照并推进 revision |
| 恢复与互斥 | 写任务要求停止播放并经 operation gate 与扫描/分析/人声/整理/元数据互斥；启动恢复只扫描 `data_dir/slim`，先等 organize/metadata 恢复结束 | 分析期间仍允许播放；应用/回滚/恢复期间 `files_busy` 阻止播放；不触碰别模块 journal |
| 状态/日志 | 状态、进度、警告通过 IPC/CLI 返回；journal 之外不新增磁盘日志文件 | 无额外持久化副作用 |

因此阶段 1-3 对曲库数据/快照/恢复语义是**受控且可回滚的副作用**：不会污染其他两个模块
（organize、metadata）的 journal 或恢复流程；仅共享 DB 事实来源并遵守其 revision/墓碑/
快照语义。跨模块日志在 plan/apply 预检阻断；详见 §16 与测试 T-RUN-05/06、T-SAFE-07。

### 13.2 写阶段副作用最小化现状（已实现）

- **独立命名空间**：日志在 `data_dir/slim/`、格式 `v1vid-slim-journal`（独立 magic/
  version/checksum/state），隔离区在 `data_dir/quarantine/slimming/`；恢复只扫描自身目录。
- **启动恢复串行**：`SlimJob::start_recovery` 在等待 `organize.running()` / `metadata.busy()`
  结束后才恢复自身可恢复日志；没有 slim 日志不启动线程；应用/回滚/恢复期间 handler 与播放
  都被互斥阻止。
- **不越界改日志**：slim 只读取自己日志保存的 `tracks`/`track_vocal`/歌单项/队列快照，
  不修改 organize/metadata journal 或其缓存。
- **共享快照一致性**：`apply` 删除写 `library_deletions` 墓碑并推进 `library_revision`，
  `LibrarySnapshotCache` 按 revision 失效；日志保存完整 `tracks`+`track_vocal` 行，回滚
  恢复行、歌单（当前歌单不等于 applied 状态时告警跳过）与队列并由事务推进 library/vocal
  revision；保留曲目的 `track_vocal` 判决不修改，不引入 mtime/size stale 规则。
- **跨日志保护**：plan 与 apply 预检 remove 路径是否出现在未回滚的 organize/metadata
  journal（含损坏日志保守阻断）；`rolled_back` 日志不阻断。其他模块回滚遇到缺失文件/哈希
  不符按既有语义报冲突，不覆盖、不静默成功；slim 回滚遇到外部新文件同样告警保留隔离文件。
- **文件安全**：plan token 绑定 revision/remove/keeper/大小/mtime/SHA-256/隔离目标；apply
  重新校验全部文件并逐项 CAS；同盘 rename，跨盘复制到临时文件→fsync→哈希校验→删除源，
  失败清理并保留源；隔离目标禁止覆盖；空间不足拒绝。
- **可观测性与测试**：`T-SAFE-07`、`T-RUN-05`、`T-RUN-06` 及 `T-FAIL-*` 关键项已落在
  slim 测试中（见 §16）；`曲库瘦身` UI 子页签已接入（见 §17），隔离区清空已实现（见 §18）。

### 13.3 对 organize / metadata 快照与恢复的结论

- **当前（阶段 1-3）**：两者恢复只看各自 `data_dir/organize` / `data_dir/metadata` 的
  持久化日志；slim 日志/隔离区/缓存都在独立目录，恢复只扫自己的目录且等待另两个恢复先
  结束；操作门阻止并发写入。**经 plan/apply 预检后，被未回滚 organize/metadata 日志引用
  的路径不会被 slim 移出**，因此不会把另一个模块的回滚日志变成缺文件半失败。
- **残余交互（已缓解）**：如果先完成某模块 apply、之后 slim 移出、再回滚旧模块，旧模块
  仍可能因路径被隔离而报冲突；slim 预检在通常顺序下直接阻断，即便绕过预检，另一模块
  只报冲突不覆盖，slim 隔离文件保持完整。恢复冲突测试与回滚冲突测试已覆盖。
- 结论：当前实现下 slim 的恢复/回滚不会破坏 organize/metadata 快照与恢复；跨模块顺序
  风险已降低为可解释阻断/告警，需继续在所有写操作入口保持 operation gate 与跨日志预检。

## 14. 逻辑层性能优化（阶段 1 提前实施）

参照 metadata 的后台异步计划 + 并行分阶段哈希、organize 的探针缓存/按需探测/进度回调和
结果压缩思路，在只读逻辑层先做以下优化，不改变任何判定语义：

- **分级廉价预筛，避免读整库**：
  - E1 先按大小分桶；碰撞桶先做 3 个 64 KiB 窗口（首/中/尾）的 SHA-256 采样摘要，
    只有采样摘要碰撞才读全文做 SHA-256（采样摘要绝不作为重复身份，必须有全文复核）。
    大小唯一的文件不读内容。
  - E2 只对无损且时长差 ≤100 ms、采样率/声道兼容的碰撞组解码；无损哈希任务按已知内容
    哈希去重，同一份字节即使出现多次也只解码一次。
  - 音频指纹只为 E3/E4 中通过元数据、时长、版本词、人工分类冲突预检的条目计算；
    同曲/跨专辑键只规范化构建一次并复用给指纹筛选与成对判定，避免重复归一化与重复分桶。
- **指纹计算与比较复用**：
  - FFT 计划与 Hann 窗/频带边界使用 `OnceLock` 进程级复用，不再为每个文件重建
    `RealFftPlanner` 与窗口/频带表；频谱截止分析共用一次 48 kHz 解码，再用内部
    `StreamResampler` 降到 8 kHz 指纹域，避免二次解码。
  - 每个指纹提取时一次计算活跃帧位图与计数并存入结果；成对比较直接复用，不再为每个
    候选对重新扫描全曲分配 `Vec<bool>`。
  - 用曲库时长预估帧数预分配帧向量，减少长曲目扩容拷贝。
  - 帧级匹配、整体相似度、覆盖率与最长连续差异在同一个偏移循环内完成，不额外扫帧。
- **哈希缓冲批处理**：无损 PCM 按解码块一次性把 f32 位模式装入复用字节缓冲后提交
  `ring`，不再逐采样调用 digest update；文件哈希保持 64 KiB 流式缓冲并支持取消检查。
- **并行与后台边界**：沿用 metadata/organize 的 `parallel_map_progress` 做有界 4 worker
  文件读取/解码/指纹提取，主线程只更新进度；分析本身在后台线程，IPC 启动立即返回，
  CLI/后续 UI 轮询状态；进度回调按完成索引报告当前文件。
- **避免无界结果/元数据操作**：只输出候选组与证据，不把全部原始指纹/哈希写入结果；
  分组排序与 ID 确定性生成，不重复构造 Track 列表。
- **阶段 2 已实施的缓存**：`crates/v1vid-core/src/slim/cache.rs` 按算法版本+路径哈希
  命名，文件内复核 version/path/size/mtime，二进制保存帧描述子、rate 与频谱上限；原子写
  `cache/slim/fingerprints/`，损坏/版本/状态不匹配当作 miss 重建，写失败忽略；每次分析
  结束按 20,000 文件 / 256 MiB 上限裁剪最旧缓存。命中计入 `SlimSummary.fingerprints_cached`
  而非 `fingerprints_computed`，结果与未命中一致；缓存只加速，未来 apply 仍做 CAS。
- **仍保留的优化空间**：可选 PCM 哈希/文件强哈希缓存（同样只作加速，必须有完整键与上限）；
  阶段 3 复用同一分桶/并行管线，新增失败重试与日志批量持久化。

## 15. 阶段 2 实现记录（2026-12-27）

本阶段先完成可在本地验证和落地的部分；真实曲库阈值校准（`T-MANUAL-01`）仍待用户重启
新 daemon 后执行，期间阈值保持保守初值且没有 apply 写入口：

- **指纹缓存（`slim/cache.rs` + `paths::slim_cache_dir`）**：
  - 目录 `cache_dir/slim/fingerprints/`，文件名由 `SHA-256(version + NUL + path)` 生成，
    文件内保存 magic/version/path/size/mtime/rate/spectral ceiling/帧序列；加载时逐项
    校验，损坏、截断、版本/路径/size/mtime 不符或格式越界一律 miss 重算。
  - 二进制每帧 8 字节（bits+log_power），原子写经 `metadata::util::atomic_write`，失败
    只记 debug 日志不影响分析；最多 20,000 个文件 / 256 MiB，超过后于分析结束按 mtime
    最旧裁剪，仅删除自身目录的 `*.bin`。
  - `SlimSummary` 增加 `fingerprints_cached`；相同分析第二次执行缓存全部命中时
    `fingerprints_computed = 0`，结果分组/keeper 与首次一致；单个缓存损坏时仅该文件重算。
  - 缓存只是 advisory 加速，不参与重复身份；未来 apply/rollback 仍按文件哈希/revision
    CAS，缓存错误或删除不会导致错误判定。
- **频谱上限提示（`fingerprint.rs` 48 kHz 支路 + DTO）**：
  - 同一次解码输出 48 kHz 音频，Hann 2048 点 FFT、每 16,384 采样取窗（385 点/hop），
    跳过静音窗，累计平均功率谱；以 100–4000 Hz 平均功率为参考，找最高超过 -50 dB
    参考能量的平滑频点作为 `spectral_ceiling_khz`（最高统计到 22 kHz，至少需 4 个有效窗）。
  - `SlimEntry` 增加 `spectral_ceiling_khz` 与 `quality_hint`：无损/高码率文件若上限
    低于 16.5 kHz 给出“可能有损转码/低通，仅供参考”的中性提示；不参与指纹身份、keeper
    排序或任何移出判断。
  - 指纹域仍固定 8 kHz 单声道（48 kHz 输出经 `StreamResampler::new_to(48000, 8000)`
    内部降采样），跨 44.1/48/96/192 kHz 合成样本测试全部匹配同一组。
- **测试夹具与测试**（`crates/v1vid-core/tests/fixtures/slim/`、`scripts/gen-slim-fixtures.py`）：
  - 夹具由仓库脚本用确定性多频调制信号自生成，不含第三方录音：`song_44k.flac`、
    `song_48k.flac`、`song_mp3_128.mp3`、`song_mp3_320.mp3`、`song_aac_128.m4a`、
    `song_opus_128.opus`、`other_44k.flac`（异曲）、`partial_44k.flac`（前 7 s 相同、
    后 1.5 s 改奏），附 `README.md` 说明来源/许可/再生成方式；测试用 `include_bytes!`
    复制到临时目录，测试运行不依赖 ffmpeg。
  - 新增 6 个测试：`lossy_codec_fixtures_match_lossless_reference`（六种真实有损/无损
    编码全部归入同曲变体，并验证 FLAC 上限约 20.6 kHz vs MP3 约 18.1–18.4 kHz 的提示）、
    `fixture_other_recording_stays_review_only`、
    `fixture_partial_overlap_stays_review_only`、
    `fingerprint_cache_invalidates_when_file_version_changes`，以及 `cache.rs` 内
    `prune_respects_count_limit_and_leaves_other_files` / `prune_respects_byte_limit`
    两个缓存容量裁剪测试；加上原有阶段 2 三项，slim 共 24 项测试。
  - `same_recording_across_sample_rates_matches_by_fingerprint` 增加无损低频频谱提示
    文案校验；`same_recording_matches_across_many_sample_rates` 覆盖 44.1/48/96/192 kHz。
- **仍未完成**：真实曲库样本校准与阈值表更新（需要实际曲库只读报告复核，`T-MANUAL-01`）、
  阶段 5 清空隔离区（阶段 3 写路径见第 16 节，阶段 4 UI 见第 17 节，阶段 5 见第 18 节）。
- 验证：`cargo fmt --all --check`、`cargo test -p v1vid-core slim`（阶段 2 时为 24 项，
  阶段 3 后总计 34 项）、`cargo test --workspace --no-fail-fast`、
  `cargo clippy --workspace --all-targets -- -D warnings`。

## 16. 阶段 3 实现记录（2026-12-27）

已完成显式计划、隔离移出、日志、回滚与启动恢复（UI 与隔离区清空后续在 §17/§18 补齐）。

- **模块**：
  - `core/src/slim/plan.rs`：`SlimPlanRequest`（显式 remove/keeper 对）→ `SlimPlan`；
    校验分析 revision、分组类型/冲突、非 CUE、文件存在/普通文件/非符号链接、remove 与
    keeper 不同且 keeper 未被移出、重复选择、隔离目录不与 roots 重叠、未回滚的
    organize/metadata journal 引用（损坏 journal 保守阻断）；计算 remove/keeper 的
    `FileVersion` 与 SHA-256；生成 `sha256` token 绑定 revision/组/路径/大小/mtime/哈希/
    隔离目标；冲突时 token 为空。
  - `core/src/slim/journal.rs`：独立 `v1vid-slim-journal` v1（magic/version/checksum/
    state/phase），原子写 `data_dir/slim/<id>.json`；保存全部 `Track` 行、`track_vocal`
    快照、隔离路径/哈希、歌单 before/after、播放器队列快照、字节数；损坏校验拒绝；
    `applied`/`applying` 日志在隔离文件存在时保留不裁剪（仅将超过 50 条的历史
    `rolled_back` 日志裁剪）。
  - `core/src/slim/apply.rs`：apply 前校验 token/计划/revision、全部 remove/keeper 文件状态
    和哈希、隔离目标不冲突与操作目录；快照 DB/分类/歌单/停止队列；move 到隔离区（同盘
    rename；失败则跨盘行为：空间检查→临时文件复制→fsync→权限/mtime→SHA-256 校验→删除源，
    清理临时文件并保留源；取消检查）；写 journal 检查点；`db.slim_apply_db`；停止队列
    重写 remove→keeper 并去重；失败/取消自动调用回滚；回滚按哈希恢复文件（原路径已有不同
    文件/隔离文件被改/缺失均冲突告警不覆盖）、恢复 DB/歌单/vocal/队列、推进 revision，
    冲突时保留隔离文件并写 `rolled_back` + error；`recover_interrupted` 从启动时处理
    `applying`/`rolling_back` 日志。
  - `core/src/db/slim.rs`：`slim_vocal_snapshot` 保存全部 `track_vocal` 字段；播放单影响统计；
    `slim_playlist_changes` 生成 before/after（remap remove→keeper、同歌单重复项保留最早位置）；
    `slim_apply_db` 校验歌单/曲目仍为计划状态后单事务改歌单、删 vocal（bump 分类/专辑
    revision）、删 tracks、写 `library_deletions` 与 `library_revision`；
    `slim_restore_db` 幂等恢复曲目行/歌单/vocal 快照、清墓碑、推进 library/vocal revision，
    外部歌单变化告警跳过而不覆盖。
  - `core/src/player.rs`：`PlayerQueueSnapshot`、`queue_snapshot`、`slim_remap_removed`
    （停止状态队列 remove→keeper + 去重 + 当前曲目跟随）、`restore_queue_snapshot` 与纯函数
    `remap_queue_snapshot`；写任务期间 `SlimJob.files_busy()` 阻止播放启动。
  - `core/src/slim/job.rs`：扩展单实例任务状态到 `analyze/apply/rollback/recovery`；
    `start_apply`/`start_rollback` 后台执行并互斥；`start_recovery` 等待 organize/metadata
    恢复结束后再恢复，并扫描 `data_dir/slim` 才决定是否启动；`plan` 仅保留一份无冲突计划，
    新分析/计划/应用/回滚清空旧结果或计划；`Status` 动态附带 last/rollback journal 摘要。
  - IPC/API/CLI：新增 `library.slim.plan`、`library.slim.apply`、`library.slim.rollback`
    与客户端类型；`ctl slim plan --remove <path> --keeper <path> ...`、`apply <token> --confirm`、
    `rollback [id]`；`analyze/status/result/cancel` 保持原有语义；plan 客户端超时 180 s。
    旧 daemon 仍返回 unknown method。
  - 启动接入：`Engine::new` 在有 slim 可恢复日志时启动 slim recovery，并先等待
    organize/metadata 恢复不处于运行/忙碌状态。
- **测试**（slim 共 34 项，新增阶段 3 10 项）：
  - `apply_and_rollback_restore_files_db_vocal_and_playlists`：完整 apply→隔离→DB 墓碑/
    revision/歌单 remap/vocal 删除→按 journal id 回滚→文件哈希/原字段/歌单/vocal 精确恢复、
    全量/增量同步含 tombstone 清除。
  - `apply_rejects_changed_file_and_wrong_token`：错误 token 与计划后文件大小/哈希变化拒绝，
    不移动文件、不写 journal。
  - `plan_blocks_root_overlap_invalid_selection_and_cross_module_journals`：隔离目录与
    music root 重叠拒绝、organize/metadata 未回滚日志阻断（损坏保守阻断、`rolled_back`
    放行）、重复/同路径/keeper 被选移出冲突、revision 过期拒绝。
  - `rollback_conflict_preserves_external_file_and_quarantine`：原路径被外部文件占用时不覆盖，
    隔离文件保留、日志告警/错误、DB 不恢复该曲目。
  - `recovery_waits_and_rolls_back_interrupted_journal`：模拟 DB 已提交但日志仍 applying
    的崩溃 + checksum 篡改拒绝 + 启动恢复等待另两模块 + 恢复完成后回滚；再次恢复幂等。
  - `recovery_restores_partial_move_interrupted_before_db_commit`：两条目只移动第一条后
    崩溃（DB 未改）恢复文件/歌单且日志 rolled_back。
  - `cancel_during_apply_rolls_back_moved_files`：apply 取消触发回滚，文件/歌单/DB 保持。
  - `queue_remap_follows_keeper_and_dedupes_first_slot`：纯队列 remap 语义。
  - `apply.rs` 单测：`cancellable_copy_cleans_temp_target_and_keeps_source`、
    `restore_rejects_modified_quarantine_and_removes_identical_duplicate`（跨盘复制取消清理、
    隔离文件篡改拒绝、原/隔离同内容幂等清理）。
- **当前边界/未做**：
  - 阶段 4 UI `曲库瘦身` 子页签已补齐（见第 17 节）；隔离区清空/永久释放空间已在第 18 节实现；
  - `slim.plan` 为同步哈希（IPC 超时 180 s），后续如需大数量选择可改异步 plan；
  - 真实跨文件系统挂载仅由复制/恢复辅助单测覆盖，未在真实跨设备挂载上跑集成；
  - 真实曲库阈值校准、真实有损夹具之外的人工抽样仍待 `T-MANUAL-01`；
  - 仅 `rolled_back` 日志会被裁剪，`applied` 日志保留直到未来隔离区清空功能实现。
- 验证：`cargo fmt --all --check`、`cargo test -p v1vid-core slim`（34 项）、
  `cargo test --workspace --no-fail-fast`、`cargo clippy --workspace --all-targets -- -D warnings`。

## 17. 阶段 4 实现记录（2026-12-27）

已完成工具页 `曲库瘦身` 子页签与完整按钮流；进入页签不自动开始分析，旧 daemon 返回
`unknown method` 时显示“不支持/请更新或重启 daemon”，不产生全局错误。CLI 阶段 1-3 已
覆盖 `analyze/status/result/cancel/plan/apply/rollback`，本阶段未改 IPC/DTO 契约。

- **状态与消息**：
  - `core/api` 现有 `SlimAnalyzeOptions`/`SlimStatus`/`SlimResult`/`SlimGroup`/`SlimEntry`/
    `SlimPlan` 直接接入 UI，无新增 IPC 或 schema 修改。
  - `crates/v1vid-ui/src/app/services/slim.rs`：分析选项（默认开指纹、无损优先）、
    状态/结果读取、开始/取消分析、后台 plan 预览、确认 apply、两击确认 rollback；
    状态轮询（运行中 250 ms、读取失败/结果重试 3 s）只在 `ToolsTab::Slim` 且工具页
    可见时进行；开始/取消/移出/回滚回复会丢弃此前发出的过期状态读取；结果/计划请求
    与状态操作以本地 `slim_running`/`slim_starting`/`slim_action_in_flight` 门控，避免
    旧结果覆盖新任务；分析/移出/回滚/恢复结束分别提示错误/取消/完成并触发
    `refresh_library`+`refresh_vocal`（仅写库任务完成后）。
  - `crates/v1vid-ui/src/app/view/tools/slim.rs`：玻璃卡片内分选项、分析动作、计划动作、
    就绪状态、进度、计划、结果分组、日志与区路径说明；复用 `lazy`/`form_revision`，
    `fingerprint_tools` 纳入所有 slim 选项/状态/选择/结果/计划字段。
- **选择与安全交互**：
  - 结果按 `完全相同`、`解码 PCM 相同`、`同曲不同音质`、`跨专辑重复`、`需人工复核`、
    `硬链接` 分类汇总，默认折叠（只显示组数/可移出估算/已选数量）；点击分类按钮一次只
    展开一个分类的分组，再次点击收起，展开后每组显示标题/艺术家/专辑/时长/大小/`quality_label`
    （缺失时 codec/码率/采样率）、频谱上限/质量提示、路径、依据、冲突/警告、置信度、
    预计可移出字节；仅展示前 40 组/类并在末尾提示用 `v1vid ctl slim result` 查看完整结果。
  - 所有移出候选默认不勾选；E1/E2/E3 使用确定性的推荐保留项并只允许勾选其他项；
    E4 没有默认保留项，必须先点选 `设为保留` 才能选择其余项，切换保留项会取消新保留项
    的移出勾选；`Review`/`Hardlink`/有冲突组无选择按钮并显示原因；支持逐项、`选择本组
    其余项`/`取消本组选择` 和清空选择并清空跨专辑手动保留项。
  - 只将无冲突分组中的显式 `remove`/`keeper` 对发送到 `library.slim.plan`；计划面板
    显示文件/字节、歌单影响条目、冲突明细、隔离目录和 token；冲突或空 token 禁用确认
    移出。确认移出/回滚要求停止播放；`取消并回滚` 可在 apply 运行中调用取消；回滚入口
    使用 `rollback_journal` 并需两次点击确认。页面明确提示“移出到隔离区 ≠ 释放磁盘，
    本页不提供永久清空”（阶段 5 已按第 18 节补充隔离区清空入口），并显示最近/
    可回滚日志摘要及隔离区、日志路径。
  - 分析结果/计划过期（曲库 revision 变化、文件/哈希变化、日志冲突）由 daemon 拒绝并
    在 UI 错误区显示；UI 同时在 `result.revision != library_revision` 时提示重新分析。
  - 播放中允许只读分析与预览，禁止确认移出/回滚；运行中禁用选项/选择/计划按钮。
- **测试**：
  - `services/slim.rs` 单测覆盖：旧 daemon 状态/计划/结果 unknown method 标记不可用而不
    污染全局提醒、普通错误保留、选项仅在空闲时可切换、默认空选择 + E4 必须手动保留 +
    Review/Hardlink 不可选 + 切换保留项清理勾选、全组批量选择/清空不选保留项、冲突
    计划可展示但不可应用、播放中不可移出、运行中忽略选择/旧结果读取、daemon 重启清理
    过期结果、过期状态读取丢弃、结束后的提示与清理、分类折叠一次只展开一个分类。
  - `view/tools/tests.rs` 构建覆盖加载/旧 daemon/分析中/移出中/取消/结果全部分组（含
    质量提示、冲突、跨专辑手动保留、勾选）/计划冲突与就绪/过期 revision/错误/回滚
    待确认/读取结果状态，验证 `ToolsTab::Slim` 标签、分组/阶段/日志格式化；既有工具页
    测试同步覆盖第四个页签。
  - `view/form_cache.rs` 新增测试验证 `form_revision` 跟随 slim 选项/选择/清空/分类展开变化。
  - 验证：`cargo fmt --all --check`、`cargo test -p v1vid-ui --lib slim`、
    `cargo test -p v1vid-ui`、`cargo test --workspace --no-fail-fast`、
    `cargo clippy --workspace --all-targets -- -D warnings`。
- **仍未完成**：
  - 真实曲库阈值校准与 T-MANUAL-01（需要用户重建/重启 daemon 后只读分析样本，再校准）；
  - 阶段 5 清空隔离区/永久释放空间已补齐（见第 18 节）；
  - 真实 daemon/UI 实机交互验收 T-MANUAL-02（需用户操作）；UI 信息量大时每类分页
    上限 40 组，完整清单走 `v1vid ctl slim result`。

## 18. 阶段 5 实现记录（2026-12-27）

已实现独立的隔离区占用预览、永久清空计划/token 与不可回滚删除，并接入 CLI 与 `曲库
瘦身` UI。永久清空只删除隔离区原样副本，不恢复曲目、不改歌单/队列/分类判决。

- **核心模块** `crates/v1vid-core/src/slim/purge.rs`：
  - `quarantine_list`：只读扫描 `data_dir/slim` 日志，按最新在前返回每个操作的隔离状态、
    当前真实占用文件数/字节（按普通文件 metadata 大小统计，不改文件）、可清空标记、
    错误与条目状态（`present`/`missing`/`size_changed`/`not_regular`/`unreadable`/`purged`）；
    列表不计算哈希，以免打开页签时重读全部文件。
  - `build_plan`：`{ids:[...]}` 或 `{all:true}`（不能同时给出）选择 `applied` 日志；
    显式缺失 id、非 applied 状态、空日志均为冲突。逐项在 hash 前确认隔离路径是普通
    非符号链接文件、规范化后在 `quarantine_root` 内（防日志伪造/目录穿越）、大小一致、
    SHA-256 与日志 `remove_hash` 一致；任何冲突使 token 为空且不生成可执行条目。
    token = SHA-256(`v1vid-slim-purge-v1` + 按 id 排序的日志 id/checksum/条目
    quarantine_path/size/remove_hash)，绑定日志状态与文件内容；计划留在 `SlimJob` 内存中
    一次性消费，重启/新日志变化即失效。
  - `run_purge`：重新扫描日志、逐字重算 token、复核所有文件路径/大小/SHA-256 与计划计数，
    全部通过后才开始删除；调用 `begin_operation("purge", files, bytes)`；逐日志将状态
    从 `applied` 改为 `purging` 写盘，逐条删除隔离文件并标记条目 `purged`，完成后写
    `state="purged"`/`phase="purged"`、尽力删除空的隔离操作目录、裁剪旧 `rolled_back`/
    `purged` 日志（各 50 条，保留 applied/applying/rolling_back/purging）。删除失败记录
    `phase="purge_error"`/`state="purging"` 并报错；已删除项不可恢复，未处理日志保持原状态。
    该任务不可取消（`request_cancel`/handler 拒绝 purge），避免不可逆操作半途而废；
    仍要求停止播放、操作门与后台任务互斥，`files_busy` 在运行期阻止播放启动。
  - 启动恢复：`purging` 日志纳入 `journal::is_recoverable` 与 `recover_interrupted`；
    恢复时先确认剩余文件路径安全/大小/哈希（缺失视为已删），通过后完成删除并标记
    `purged`，发现文件被改/不可读则保留文件、写 `purge_error` 并报告错误，不删除篡改文件；
    回滚选择逻辑收紧为 `is_rollback_recoverable`/`applied`，`purged`/`purging` 永不走回滚。
  - 安全边界：永久删除只接受 `quarantine_root` 规范化目录内普通文件；拒绝符号链接、
    越界路径、重复隔离路径、大小/哈希变化、缺失、非 applied/purged 状态；日志校验和损坏
    在扫描时忽略（不会凭损坏日志删文件）。
- **IPC / API / CLI**：
  - DTO：`SlimPurgeRequest`、`SlimQuarantineEntry`、`SlimQuarantineOperation`、
    `SlimQuarantineList`、`SlimPurgePlanEntry`、`SlimPurgePlanSummary`、`SlimPurgePlan`；
    复用 `SlimPlanConflict`/`SlimJournalSummary`；导出并附加客户端方法。
  - IPC：`library.slim.quarantine.list`、`library.slim.quarantine.plan`（同步哈希，客户端
    180 s floor，操作门+后台互斥）、`library.slim.quarantine.purge`（要求 token +
    `confirm=true`、停止播放、操作门+后台互斥；返回 `{started,status}`）；`cancel` 对
    purge 明确报错。
  - CLI：`v1vid ctl slim quarantine [list]`、`quarantine plan [--all|--id <id>...]`、
    `quarantine purge <token> --confirm`；存在冲突时 plan 返回错误。
- **UI**（`app/services/slim.rs`、`app/view/tools/slim.rs`）：
  - 进入 slim 页签同时读取状态与隔离区列表（只读，不自动开始分析/清空）；隔离区面板显示
    当前占用文件数/字节、可清空计数、逐操作状态/错误/前 3 个隔离条目路径与原路径，
    支持“刷新隔离区”“预览清空此项”“预览清空全部可清空项”；列表读取失败可重试，
    旧/部分 daemon 的 quarantine 方法未知只标记隔离区不可用，不影响分析/移出/回滚。
  - 清空计划面板显示操作日志、隔离目录、文件数/字节、前 8 个待删文件/冲突、token 与
    红色“永久删除、不可回滚”警告；冲突或空 token 禁用确认。独立二次确认：先点击
    “永久删除（不可回滚）”进入 armed，再点击“再次点击确认永久删除”才调用 purge；
    `取消预览`/切换预览/刷新列表/启动状态回复会清除 armed 与旧计划；播放中/运行中禁用。
  - 进度/完成提示区分“正在清空隔离区（永久删除）…”“清空隔离区完成：隔离文件已永久
    删除，不可回滚”，purge 运行时不显示取消按钮；完成/失败后刷新隔离区列表，不刷新
    曲库/vocal（数据未变）；`form_revision` 纳入隔离区列表、错误、清空计划/planning/armed。
- **日志保留**：`prune_journals` 分别保留最近 50 条 `rolled_back` 与 50 条 `purged`，绝不
  裁剪 `applied`/`applying`/`rolling_back`/`purging`；`purged` 日志保留不可回滚审计标记。
- **测试**（slim 共 39 项，新增阶段 5 5 项核心测试）：
  - `purge_preview_plan_and_irreversible_delete`：列表占用/字节/可清空、拒绝空/冲突请求、
    plan 只读不改文件、错 token 拒绝、正确 purge 删除文件并标记日志/条目 purged、DB 保持
    不恢复曲目、回滚被拒绝、token 复用失效、列表归零。
  - `purge_rejects_modified_missing_and_outside_files`：同大小内容变化 plan 冲突
    `quarantine_hash_changed`；plan 后修改文件 run_purge 校验失败不删且日志保持 applied
    可回滚；隔离文件缺失/非 applied/缺失日志 id 冲突；路径指向隔离区外（即使 checksum
    有效）被 `path_outside_quarantine` 拒绝且保留文件。
  - `purge_recovers_purging_journal_and_rejects_tampered_file`：purging 日志下剩余文件被改
    时恢复拒绝并保留文件/写错误；恢复原字节后 `start_recovery` 完成删除并标记 purged；
    保持曲库已移除状态。
  - `prune_journals_bounds_purged_history_and_keeps_applied`：55 条 purged 裁剪到 50，
    applied 保留。
  - `start_purge_runs_in_background_and_records_status`：后台启动、状态完成、文件删除、
    日志 purged 与 DB 语义。
  - UI 新增 6 项服务状态测试（列表/旧 daemon 错误、清空计划冲突与两次点击 armed、播放中
    拒绝/取消预览、plan 失败/旧 daemon、完成/失败后的永久删除提示与列表刷新、purge 启动
    状态）与 1 项视图全状态构建测试（隔离区不可用/加载/错误/多状态操作列表/冲突/有效计划/
    armed/播放中/purge 运行进度），`form_revision` 测试扩展覆盖隔离区列表与 purge armed。
  - 验证：`cargo fmt --all --check`、`cargo test -p v1vid-core slim`（39 项）、
    `cargo test -p v1vid-ui --lib slim`（23 项）、`cargo test -p v1vid-ui`、
    `cargo test --workspace --no-fail-fast`、`cargo clippy --workspace --all-targets -- -D warnings`。
- **残余风险/未做**：
  - 永久删除本质不可逆；UI 通过预览 + 两次确认 + 停止播放降低误操作，但无系统级回收站。
  - 清理失败/恢复冲突时日志保留 `purging` 与 `purge_error`，需要修复权限/文件占用后重启
    daemon 或处理剩余文件；此时部分文件可能已删除，不再可回滚。
  - 列表本身只按 metadata 统计占用，不逐文件哈希（生成清空计划/执行/恢复时才校验）；
    真实大隔离区列表/计划耗时与实机交互仍待 T-MANUAL-02。
