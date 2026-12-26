# 元数据辅助补全工具方案

状态：**主要功能已落地（2026-12-25）**；保留部分可选/未验证格式边界（见第 8 节）。
目标是把 `~/音乐/元数据工具/` 原型的补标签/封面流程，做成 v1vid 内置、可选、
用户显式发起的原生工具；不调用 Python 脚本，不引入常驻联网行为，不改变现有整理
（`library.organize.*`）的职责边界。可执行拆分见 @docs/metadata-completion-impl-plan.md。

已落地：`core/src/metadata/` 盘点/本地推断/联网匹配/写入/journal/恢复、`library.metadata.*`
IPC、`ctl metadata`、工具页 `元数据补全` 同级子页签、五种格式标签+封面写入、只填空/白名单覆盖、
停止播放与 operation gate、写后定向重扫、回滚与启动恢复。

## 1. 背景与原型

`~/音乐/元数据工具/` 已有一套基于 `mutagen` + `requests` + `fpcalc` 的脚本：

- `盘点.py`：只读盘点标签/封面缺口。
- `补漏.py`：只根据本地事实补缺（目录名、CUE、文件名规则）。
- `补齐.py`：核心原型。
  - 按目录聚成专辑，已有标签优先、目录结构兜底；
  - 查询 Deezer / iTunes / QQ 音乐，可选 AcoustID 声纹；
  - 按「专辑名 + 艺术家 + 曲目数 + 逐首时长」打分；
  - 时长用有序 DP 对齐，容忍顺序不同、多一首/少一首；
  - 中文/日文专辑名对不上时按艺人 discography 时长指纹兜底；
  - 默认只填空字段，`--force` 才覆盖；
  - 写前生成标签快照，嵌入封面，可选 `--sidecar` 写 `cover.jpg`；
  - 已知覆盖不到：发烧自选合辑、游戏 OST、古典合辑（需要单曲级或人工补）。
- `本地封面.py` / `贴封面.py` / `cue标签.py`：本地封面、九宫格切图、CUE 事实补标签。

按 2026-12-13 的盘点快照，当前曲库 1304 个文件中缺口已不大：
缺 title 12、artist 14、album 13、albumartist 373、track 121、date 71、封面 5。
因此本工具定位为**补缺 + 人工确认**，而不是默认批量覆盖全库。

## 2. 目标与非目标

### 目标

- 提供内置的只读盘点：按目录/专辑列出缺字段、缺封面、可匹配候选。
- 默认只读预览：展示候选来源、置信度、预计修改字段、跳过的目录及原因。
- 默认只填空白字段；覆盖已有值必须显式选择字段并二次确认。
- 写入音频标签/嵌入封面，可选写同目录 `cover.jpg` sidecar。
- 写入前记录旧值与文件状态，支持回滚和崩溃恢复。
- 通过现有 operation gate 与扫描、分类、响度分析、文件整理互斥。
- 写入后只重扫受影响文件并刷新曲库快照，不整库重写，不自动改其他文件。
- 复用这套标签写入层给后续待办：把 `(Instrumental)` 写入音频实际标签。

### 非目标

- 不自动在扫描、启动、播放、刷新时运行，不自动联网。
- 不把元数据补全并入 `organize`（文件移动）逻辑，不互相调用。
- 不等于人工修错工具：第一版不做完整标签编辑器，只做补缺预览/应用/回滚。
- 不保证覆盖所有容器；第一版明确跳过未验证格式。
- 不承诺识别合辑/OST/古典合集的正确专辑级匹配；这些保留跳过或后续单曲级兜底。

## 3. 分层设计

### 3.1 纯逻辑/匹配层（`v1vid-core` 新模块，如 `metadata/`）

不依赖 UI、不依赖文件写入，便于测试：

- 曲目分组：按目录聚成“专辑”，复用扫描得到的元数据；
- 归一化：标题/艺术家/专辑清理、括号限定词与规格词处理；
- 检索源：Deezer、iTunes、QQ；可选 AcoustID；
- 打分：专辑名 0.40、时长 0.30、曲目数 0.15、艺术家 0.15
  （艺术家仅同文种参与），低分/歧义跳过；
- 对齐：逐首时长有序 DP 对齐；
- CJK 兜底：艺人 discography 时长指纹匹配，结果接近时宁可放弃；
- 声纹兜底：用户提供 AcoustID key 且系统有 `fpcalc` 时启用；
- 输出确定性的 proposal：每个目录/文件的候选、字段、分数、跳过原因。

网络使用现有 `ureq`，不新增重型 HTTP 依赖；缓存放在应用数据目录
（例如 `data_dir/cache/metadata`），不写进曲库目录。带超时、重试、限速和离线降级；
协议/响应结构变化只影响对应来源，不中断本地盘点与其他来源。

### 3.2 盘点与本地事实层

- 盘点：读取现有曲库与扫描结果生成缺口报告，不修改文件。
- 本地补漏（`补漏.py` 思路）：只从目录名、文件名、CUE 等本地事实推断，
  不联网猜；作为确定性低风险来源优先。
- 本地封面/CUE：后续可选，支持本地图片嵌入和 `cover.jpg` sidecar；
  webp/png 转换若需要图像库再单独评估依赖与许可证。
- 所有建议仍走“预览 → 确认 → 应用”流程，不因本地来源跳过确认。

### 3.3 写入层与安全边界

- 标签读写使用现有 `lofty`；DSF/DFF 等已有 `id3` 读取路径需单独设计写入与头部更新，
  未验证前跳过并明确报告。
- 首版支持格式聚焦主流：FLAC / Opus / MP3 / MP4(M4A) / WAV；
  APEv2（`.ape`/`.wv`）与 DSD（`.dsf`/`.dff`）数量很少，阶段 4 再处理。
- 默认只填空字段；覆盖已有字段必须显式选择并确认，不提供无确认的全局 force。
- 写前记录旧字段、旧封面 hash、文件 size/mtime/content hash；
  写入通过同目录临时文件 + `sync_all` + 原子替换，避免半写损坏。
- 独立 metadata journal（类似 organize journal v2）：带 format/version/checksum/state/phase，
  应用前检查计划 token/文件状态是否变化；支持回滚旧标签/封面和崩溃恢复。
- 纳入 `Engine` 的 operation gate：
  - 应用期间拒绝扫描、响度分析、人声分类、整理启动；
  - 其他后台任务运行时拒绝元数据写入；
  - 第一版应用要求停止播放（与整理一致），避免重写正在播放的文件。
- 写入后只重扫受影响文件，刷新曲库快照；不改未涉及文件。
- **元数据操作对歌曲分类无副作用**：标签/封面重写与重扫不得删除、改判或标记
  `track_vocal` 过期；不按 `mtime/size` 判 stale，也不保存音频指纹/不提供清理记录补丁。
  只有用户显式重新分析或人工判决才改变分类；元数据补全与分类通过 operation gate
  互斥并发。

### 3.4 IPC / CLI / UI

- IPC：
  - `library.metadata.inventory`：只读盘点缺口；
  - `library.metadata.plan`：生成预览与 token；
  - `library.metadata.apply`：校验 token/确认后应用；
  - `library.metadata.status`：进度、计数、当前文件、错误；
  - `library.metadata.rollback`：回滚最近一次成功应用（先做最近一次，按需扩展）；
  - `library.metadata.cancel`：在当前文件后停止（如需要）。
- 方法名最终实现时按现有 `api/dto.rs` 风格定型；旧 daemon 返回 unknown method 时 UI/CLI
  显示“当前 daemon 不支持工具（请更新或重启 daemon）”，不影响其他页面。
- CLI：`ctl metadata inventory|plan|apply|status|rollback`（具体参数实现时定）。
- UI：工具页顶部沿用现有子页签（`分类与整理` / `人工分类 (269)`），新增同级子页签
  `元数据补全`（`ToolsTab::Metadata`，会话内状态，不写 `ui.json`；不放进“分类与整理”的卡片区）。
  进入工具页默认仍停在 `分类与整理`，不会自动触发盘点/联网/写入。子页签内最小交互：
  - 盘点摘要：缺字段/缺封面/可匹配/歧义跳过数量；
  - 预览列表或报告：目录、来源、分数、预计修改字段、跳过原因；
  - 选项：联网检索开关默认关闭，sidecar 可选；第一版 UI 不提供覆盖字段开关；
  - “应用”需确认；显示进度、错误与回滚入口；
  - 不默认显示/记录 AcoustID key 等敏感配置。
- 配置（可选，默认关闭联网）：
  - 检索源选择（默认仅本地盘点；用户启用后再联网）；
  - 最低匹配分数（默认沿用原型 0.72 左右，实现前用样本校准）；
  - AcoustID key（可选，存于配置/环境变量，不进日志与报告）。
- 报告导出为 TSV/JSON 到数据目录，便于对照试听/人工补齐；不写进曲库目录。

## 4. 分阶段实施

### 阶段 0：文档与边界

- 本计划落盘；更新 `docs/vocal-classification-plan.md` 中
  “元数据补全继续由 `~/音乐` 脚本负责”的边界说明，指向本计划；
- 更新 `AGENTS.md` 的文档索引。

### 阶段 1：只读盘点与本地事实预览

- `metadata/` 模型与分组/缺口读取；
- `inventory` / `plan`（仅本地事实，不联网、不写文件）；
- CLI 预览与报告；测试覆盖分组、缺口统计、本地推断规则；
- 不接 UI 写入按钮，不增加写入依赖。

### 阶段 2：联网专辑匹配（dry-run）

- Deezer / iTunes / QQ 检索、缓存、速率/超时控制；
- 打分、时长 DP 对齐、CJK discography 兜底；
- 生成稳定 proposal 与 plan token（纳入源文件 size/mtime/hash、字段与封面变更指纹）；
- 样本测试与阈值校准；歧义/低分/合辑默认跳过；
- 仍不写音频文件。

### 阶段 3：安全写入、journal 与回滚

- FLAC / Opus / MP3 / MP4 / WAV 标签写入与封面嵌入（含封面宽高）；
- 临时文件原子替换、旧值记录、独立 metadata journal（format/checksum/version 1）、启动恢复；
- operation gate / 停止播放 / 写入后定向重扫；
- 回滚与 CAS：写入后用户/外部改动过的字段不被静默覆盖，给出 warning；
- 测试：只填空、显式覆盖、写入中断恢复、回滚、篡改/过期 token、并发互斥、格式兼容。

### 阶段 4：UI、CLI 完整化与可选高级能力

- 工具页新增“元数据补全”子页签（与 `分类与整理` / `人工分类` 同级）、进度/确认/回滚；
- 可选 AcoustID + `fpcalc` 声纹兜底；
- 本地封面/CUE/`补漏` 规则接入；
- 按需要支持 APEv2 / DSF / DFF；
- 评估单曲级匹配、标签编辑/人工修正的最小范围（不默认扩张）。

## 5. 测试与验收

- 单元测试：归一化、打分、DP 对齐、分组、token、journal 校验；
- 集成测试：临时目录+临时 SQLite，覆盖只读预览不写文件、只填空、覆盖确认、
  写入后重扫与快照刷新、回滚恢复旧标签/封面、崩溃中断恢复、与 organize/scan 互斥；
- 格式回归：每种支持容器写前/写后保持音频流可解码，保留未修改的标签帧/封面；
- 网络测试：用固定响应做离线 fixture，不依赖真实 Deezer/iTunes/QQ 可用性；
- 手动验收：真实曲库只跑 `inventory/plan`，不修改曲库；得到用户明确确认后再 `apply`。

## 6. 风险与边界

- 外部接口非官方、可能变更或限流：必须有缓存、超时、重试、降级与明确错误；
- 错误匹配会污染曲库：默认只填空、低分/歧义跳过、应用前可见证据、支持回滚；
- 写入安全：原子替换、journal、崩溃恢复、CAS 回滚，避免覆盖用户后续修改；
- 分类边界：元数据/重扫不改变歌曲分类、不产生过期/清理；
- CUE 虚拟曲目：不同 span 共享一个媒体文件，第一版应跳过 CUE 虚拟曲目或仅处理整轨，
  不做逐 span 标签写入；
- 未验证容器（APEv2/DSF/DFF）第一阶段跳过，不静默失败；
- 不自动上传音频：AcoustID 仅上传用户明确启用的声纹指纹，需提示；
- 文档同步：实现后更新本计划、`docs/engine-architecture.md`、`docs/ui-architecture.md`、
  `docs/technical-debt.md` 与 `docs/vocal-classification-plan.md` 的边界；
- 新增依赖（若有图像转换/其他库）需更新 `THIRD_PARTY_NOTICES.md` 与 `deny.toml` 策略检查。

## 7. 实施状态（2026-12-25）

- 代码：`crates/v1vid-core/src/metadata/`（`probe`、`normalize`、`providers/`、`matching`、
  `plan`、`write`、`journal`、`job`、`util`）。
- IPC/CLI：`library.metadata.inventory|plan|apply|status|rollback`，`ctl metadata
  inventory|plan|apply|status|rollback`。
- UI：工具页同级子页签 `元数据补全`（`ToolsTab::Metadata`），默认停在 `分类与整理`，
  子页签内提供盘点/本地或联网预览/sidecar 开关/确认写入/回滚/状态；
  盘点与预览显示阶段进度条（250 ms 轮询），写入/回滚显示逐文件进度。
- 异步计划：`library.metadata.plan` 后台启动、`library.metadata.plan_result` 取结果；
  状态含 `planning`、总进度与当前阶段进度；不再以同步长请求阻塞/超时。无需补全且本地有封面
  的目录不再联网；UI 对“无计划/无可写项/播放中/计划已就绪”分别给出明确提示。
- 写入格式：FLAC / Opus / MP3 / MP4(M4A) / WAV（写后强制读回校验并用解码器回归）；
  实机/夹具覆盖音频流写入后仍可解析。APEv2（`.ape`/`.wv`）、DSF/DFF、CUE 虚拟曲目
  不写音频标签，但保留只读缺口预览；开启时可用 `cover.jpg` sidecar 只补封面。
- 安全：副本上改标签 + 原子替换、metadata journal（checksum/恢复/重叠阻断）、
  文件 hash CAS 回滚、已有字段/封面默认保护、停止播放、operation gate 双向互斥、
  写后只重扫受影响文件、`lufs`/`album_lufs` 保留、`track_vocal` 原样保留（无 stale/
  无清理/无重判）。
- 真实网络仅做过只读冒烟：Carpenters《A Song For You》目录命中 iTunes 候选（0.866，
  12/13 曲目），未改真实曲库；其余过滤/覆盖/回滚逻辑由临时目录测试覆盖。
- 仍保留的边界：AcoustID 需要外部 `fpcalc` + key（环境变量或 `data_dir/acoustid.key`）；
  CUE sheet 本地只读推断尚未实现（CUE 虚拟曲目直接跳过）；未实现 apply 前剩余空间预检
  （单文件写失败只跳过该文件并记录原因，已成功写入的文件保留且可回滚）；`(Instrumental)` 实际音频标签写入作为 organizer split 的必需步骤（设计已确认，见 vocal-classification-plan 第 7 节）；
  未实现单曲级合辑/OST/古典匹配。
