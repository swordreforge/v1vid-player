# 人声 / 纯音乐分类方案与原型计划

状态：**逻辑层、core/IPC/CLI、UI、文件移动层与歌曲级人工纠错均已落地；判决对象始终是歌曲，不是专辑**。
`prototype/vocal-probe/` 完成全库对比，`crates/v1vid-tool` 已实现纯 Rust 逻辑层
（无新二进制、不依赖 core）；`vocal` 任务、`track_vocal` 表、`library.vocal.*`
IPC、`ctl vocal` 与 UI（工具页卡片、曲库筛选、播放页纠错、人工分类歌曲列表）已接入；
按歌曲分类移动文件作为独立的 `organize` 模块/IPC/CLI/工具卡片落地，带 dry-run 计划、
确认令牌、冲突/空间检查、持久日志与回滚。`mode: album` 按单曲判决拆分专辑：
人声部分保留原专辑名，非人声部分主动改名/移入 `专辑名 (Instrumental)`，并把实际音频
标签的 Album 写成 `原专辑名 (Instrumental)`（不只改目录/DB），两边共享封面；unknown
暂留原地（可之后手动分类/迁移）；CUE 媒体以整张为单位、混合 CUE 暂跳过。歌曲级分类
不因元数据补全、标签/封面改写、重扫或文件移动而失效或被清理；只有用户显式重新分析或
人工判决才改变分类结果。

## 当前结论（2026-12-24）

- **生产内置权重候选：MusicNN MTT**（`oriyonay/musicnn-pytorch`，原始 MusicNN 为
  ISC 风格宽松许可，约 3.1 MB）。Essentia `voice_instrumental-msd-musicnn`
  保留为原型对照/参考，其 CC BY-NC-SA 4.0 权重不进入生产。
- **Musicnn 默认候选阈值：`low=0.52`、`high=0.60`**。全量结果里 `low=0.50`
  产生 425 首 unknown；提到 `0.52` 后 vocal 数不变（1047），unknown 降到 300，
  启发式纯音乐判 instrumental 从 65/115 升到 82/115，未增加纯音乐 vocal 误报。
  最终阈值仍需用手工标注的分歧样本复核。
- **模型能力边界：只判“有人声参与”，不判断歌词语义**。无词吟唱、合唱铺底仍可能
  判成 `vocal`；保留 `unknown` 和手动标记兜底，不把规则说成能理解歌词。
- **名称/目录约定参与混合判断**：标题、专辑名、文件名与专辑目录名中的显式标记会小幅
  修正模型分数，不直接覆盖模型：`(Instrumental)` / `off vocal` / `伴奏` / `纯音乐` /
  `卡拉OK` 等减 `0.20`；`(Vocal)` / `清唱` / `a cappella` 等加 `0.06`。移动后的
  `人声/纯音乐/未判定` 分类桶名不参与提示，避免自反馈；强人声模型分数不会被单靠
  提示翻成器乐。手动标记仍永久优先。
- **分类结果只写独立元数据，不改文件**：生产落 SQLite `track_vocal`，
  `LibrarySnapshot`/V1RK schema 不动；扫描、启动、播放都不自动触发，只有用户显式发起。
- **与歌词查找联动**：`VocalClass::Instrumental`（含活动专辑引用继承的 keeper 判决）
  跳过在线歌词请求（vkeys/Meting）；本地 `.lrc`/内嵌歌词和已有在线缓存仍会返回，
  `unknown`/`vocal` 保持原联网行为。每次查找复核分类，人工改判或重跑分类后立即恢复
  在线请求；`lyrics_lookup` 后台 worker 在联网前也会再次确认分类，避免排队期间完成分类
  仍发出请求。
- **状态化查询与停止轮询**：`lyrics.lookup` 返回 `LyricsReply { state, doc }`
  （`found`/`pending`/`missing`/`instrumental`/`invalid_reference`），旧 `lyrics.get`
  继续返回文档/null 供 `ctl` 和旧客户端使用；旧 daemon 无新方法时客户端回退到
  `lyrics.get`。主窗口、悬浮歌词层和 lite 只在 `pending` 时重试（1 s 节流），
  `missing`/`instrumental`/`invalid_reference` 都停止 IPC 轮询直到切歌。主窗口在人工
  改判或分类任务把当前曲目从纯音乐改成其他类别时立即重新查询；浮层和 lite 不持有
  分类快照，改判结果在切歌/重开后生效。
- **文件按分类移动是独立一层**：`organize` 模块只读分类结果并单独执行，
  不塞进分类任务；计划/dry-run、确认令牌、冲突与空间检查、事务式路径更新、
  `data_dir/organize` 日志与回滚均已实现（见第 5 节）。
- **判决对象是歌曲，不是专辑**：`track_vocal` + `library.vocal.set` 是唯一分类/人工
  判决；不存在“人声专辑/器乐专辑”分类或专辑级 verdict。`organize.plan` 的
  `mode: album` 按单曲结果拆分/移动专辑目录：人声歌曲保留原专辑名进入 `人声/`；
  器乐/非人声歌曲主动改名 `专辑名 (Instrumental)` 进入 `纯音乐/`；拆分后的两个专辑
  共享封面，且器乐侧实际音频标签的 Album 写入 `(Instrumental)` 后缀；`unknown` 暂留原目录
  （除非用户通过工具手动迁移）。分类不按 `mtime/size` 判过期、不因元数据改写失效或清理；
  CUE 需要每个 span 都有人工判决且整张媒体一致，混合 CUE 暂不拆。
- **专辑元数据/命名约定当作提示**：`(Instrumental)`、`伴奏` 等文件名/目录名/元数据
  约定小幅修正歌曲分数（`-0.20`/`+0.06`），不另建专辑分类字段，也不把分类桶当提示。
- 下一步：继续用人工标注复核阈值/unknown 比例，并按试听结果调整阈值与名称提示权重。

## 目标

- 只把**明显歌词型演唱**判为 `vocal`：主唱、说唱、明显歌词的合唱/和声。
- 纯器乐、无词吟唱、ooh/aah 铺底、人声采样、环境人声、念白片段不算 `vocal`。
- 难判断的曲目保留 `unknown`，不要强行二选一。
- 模型结果保存分数；手动标记优先于模型。
- 分类任务只能由用户发起；扫描、启动、播放、刷新都不自动触发。
- 文件移动是后续独立的一层，分类阶段不动文件。

## 分层

### 1. 原型层（当前）

目录：`prototype/vocal-probe/`。不进入 workspace、不增加 Rust 依赖、不嵌入权重。

- `fetch-model` 下载固定版本的模型和哈希校验（`--backend essentia|musicnn`）。
- `scan` 遍历目录，输出逐曲报告：窗口分数、聚合分数、预测、耗时（`--backend` 切换模型）。
- `evaluate` 读取用户补好的 `label` 列，输出混淆矩阵、精确率/召回率/F1 和阈值扫描。
- `compare` 对比两份全库报告，输出预测转移矩阵和分歧 CSV。
- 报告保留 `label` 和 `notes` 列，重复扫描不会覆盖人工标注。
- 原型默认模型：Essentia `msd-musicnn` embedding + `voice_instrumental-msd-musicnn`
  分类头，输出 `instrumental` / `voice` 两类；另提供 `--backend musicnn`
  （MusicNN MTT，PyTorch，分数为 vocal 标签减 no-vocal 标签）做抽查对比。
  - 选择原因：YAMNet AudioSet 的 `Singing` 类在完整混音歌曲中接近 0，
    人声曲和器乐分数重叠，已从原型移除。
  - 两个 backend 的阈值尺度不同：`essentia` 默认 `low=0.35/high=0.65`、4 秒窗口；
    `musicnn` 默认 `low=0.50/high=0.60`、3 秒窗口，报告不要混用阈值。
  - `essentia` 模型权重是 CC BY-NC-SA 4.0，不能随 MIT 生产程序分发；
    `musicnn` 原始权重为 ISC 风格宽松许可（MTG/UPF 2019；HF 转换仓库声明
    Apache-2.0），可作为生产内置权重候选，分发时保留版权/许可声明并写入
    `THIRD_PARTY_NOTICES.md`；其他生产权重仍需替换为许可证明确且可再分发的模型，
    或训练/蒸馏自己的小模型。
  - 已知边界（人工边缘抽样）：模型检测到的是“有人声”，不理解歌词语义；
    无词吟唱、合唱铺底烘托气势也会得到较高 voice 分数，可能被判成 `vocal`。
    这类样本通常只有少数窗口命中（`vocal_fraction` 低），后续可试“至少多个窗口支持
    才判 vocal”或提高阈值；弦乐器边缘样本目前判为器乐，表现稳定。
    若严格排除无词人声，短期依赖手动标记/`unknown`，不假装模型已能区分歌词语义。

### 1.1 抽样验证与重复曲目

不要求人工标注整个曲库。以**逻辑歌曲**而不是 `tracks` 行作为抽样和评测单位：

- 先用现有 `SongKey(title, artist, album)` 折叠同专辑的质量变体；每个逻辑歌曲只选一个代表文件试听，
  优先无损/高码率版本。模型预测仍可保留在每一行，但评测不把多个变体当成多个独立样本。
- 同一首歌出现在不同专辑/合辑时，用归一化 `title + artist` 做“可能重复”提示，但不要自动合并：
  live、remix、不同录音可能同名。试听列表只标注重叠，由人工决定。
- CUE 虚拟曲目是不同 span，不按媒体文件去重；用 `path#cueN` 作为逻辑歌曲。
- “冷门”不能用户曲目数量代理，曲库里也没有可靠流行度字段。测试时按**艺术家分层随机抽样**，
  不按歌曲数量筛“冷门”；同时覆盖只有一两首的艺术家和曲目较多的艺术家。若需要“不熟悉的歌手”，
  由试听者主观挑选，不把“歌少”等同于“冷门”。
- 按语言分层抽查，至少覆盖中文、日语、英语；造语曲目数量少时单独列出，不混入主指标。
  聚合结果之外要分别看每种语言的 `vocal` 精确率/召回率，避免某种语言被整体平均掩盖。
  不使用语音识别/歌词转录作为主路径：它对造语和小语种天然不稳定；先靠人声声学模型，
  语言只作为评测分组，不按语言设不同阈值。
- 推荐首批抽查 40–60 首逻辑歌曲：预测 `vocal` 20–25 首（含高分和刚过阈值）、
  `instrumental` 15–20 首（含灰区附近）、`unknown`/错误 5–10 首；同一艺术家最多 1–2 首，
  固定随机种子可复现。先看人声误报率，误报集中在某类（合唱、无词吟唱、人声采样）时再定向追加该类样本。
- 试听列表按预测类别、语言和艺术家输出；后续可加 M3U/播放列表导出，当前 CSV 可直接排序或筛选试听。

### 1.2 纯 Rust 逻辑库（已落地）

`crates/v1vid-tool`：workspace 内的叶子库（只有 `[lib]`，无 bin，不依赖
`v1vid-core`），输入仅 16 kHz 单声道 `f32` PCM，已实现：

- `sample_windows`：3 秒窗口、静音过滤、8..24 窗口均匀采样
- `log_mel_patch`：96-bin Slaney log-mel，187 x 96；mel 三角滤波器只投影非零
  区间（96 个滤波器总计约 500 个非零权重，而非 96×257 全矩阵）
- `MusicnnMtt`：safetensors 解析 + 纯 Rust MusicNN MTT 前向推理，权重
  `assets/musicnn-mtt.safetensors` 内置（约 3.1 MB）；无 PyTorch/TensorFlow 运行时依赖
- 推理内核 `vocal/simd.rs`：运行时检测 x86-64 AVX2+FMA（标量回退保证其他平台/基线
  包仍可运行）；两个 timbral 卷积直接做 2D 卷积并融合 bias/ReLU/BN/max-pool，
  不构造 im2col 与整块卷积输出缓冲；temporal 与 mid 卷积使用显式向量核，
  `score_windows` 每窗口一线程（受限时按块分发）并按原顺序返回
- `classify_pcm_16k` / `classify_scores`：top25/mean/p90/max/median 聚合、
  `low=0.52` / `high=0.60` 三态判定、`vocal_fraction`
- 许可证全文在 `crates/v1vid-tool/LICENSES/MusicNN.txt`，并已加入
  `THIRD_PARTY_NOTICES.md`（`scripts/third-party.py` 的 ATTRIBUTIONS）
- golden 测试对齐 Python 原型：确定性噪声的 log-mel 和模型分数误差 < 1e-3；
  真实曲目《晴天》Python 0.7816487 == Rust 0.7816487，23 窗口一致
- 当前机器 release 实测：单窗口约 35ms，24 窗口并行约 0.13 秒（优化前约
  0.5 秒/窗口、24 窗口约 3 秒）；`vocal/simd.rs` 有 AVX2 与标量回退一致性测试

逻辑库不包含：文件解码/重采样/CUE、`track_vocal` 表、`VocalJob`、IPC、UI、
手动标记和文件移动。下一步由 `v1vid-core` 依赖 `v1vid-tool` 接入这些层。

### 1.3 与 `~/音乐` 元数据脚本的边界

- 原生可选元数据补全工具已落地（`core/src/metadata/`、`library.metadata.*`、`ctl metadata`、
  工具页 `元数据补全` 子页签），设计/边界见 @docs/metadata-completion-plan.md 与
  @docs/metadata-completion-impl-plan.md；默认离线只填空，写入后只重扫受影响文件。
- 分类任务本身不改写标签、不移动文件，只读取音频并保存分类结果（生产阶段写入独立
  `track_vocal` 表）。
- **元数据操作无分类副作用**：元数据补全（标签/封面改写、重扫、回滚）不得修改、删除或
  重新判定 `track_vocal`，也不得产生“过期”计数/清理队列；分类与元数据写入仍通过
  operation gate 互斥避免并发写文件，但元数据完成后分类结果原样保留。不引入音频指纹/
  mtime/size 重新判定分类；只有用户显式 `vocal analyze`（force 或首次缺失）或
  `library.vocal.set` 人工判决才改变歌曲分类。
- 只有真正的曲目删除/路径变更走对应生命周期：删除由 FK/删除路径清理孤儿；organizer
  移动时同步 `track_vocal.path` 保留结果。

### 2. 生产数据层（已落地）

`crates/v1vid-core/src/db/vocal.rs` + `db/schema.rs` 已新增 `track_vocal`
（`path` 主键、FK 到 `tracks(path)` 级联删除）和独立 revision 的
`vocal_state`，不改 `tracks` 和现有 `LibrarySnapshot` / V1RK schema：

```text
track_vocal
- path            TEXT PRIMARY KEY REFERENCES tracks(path) ON DELETE CASCADE
- class           INTEGER NOT NULL  -- 0 unknown, 1 vocal, 2 instrumental
- score           REAL
- source          INTEGER NOT NULL  -- model / manual
- model_id        TEXT
- analyzed_mtime  INTEGER
- analyzed_size   INTEGER
- revision        INTEGER NOT NULL
- updated_at      INTEGER NOT NULL
```

- 分类变化使用独立 revision，不使曲库 snapshot 失效；删除曲目时显式清 vocal 行并 bump vocal revision。
- `analyzed_mtime/size` 仅作历史信息保留（或后续迁移移除），**不再参与有效性/过期判断**；
  `stale` 判定从 API/UI/organizer 移除。元数据改写文件大小/时间不影响分类结果。
- CUE 虚拟曲目按 `path` 单独保存，用 `decode::Reader::open_span` 分析。
- `library.vocal.set` 写 `source=manual`、`score=NULL`；后续模型任务始终跳过 manual 行。
- `set_vocal_manual` 与 `set_vocal_model` 写分类后即长期有效，直到显式重新分析/人工改判。

### 3. 引擎与任务层（已落地）

- `crates/v1vid-core/src/vocal.rs` 的 `VocalJob` 已实现：独立 `v1vid-vocal`
  后台线程、进度/计数/当前曲目、取消标志；同一时刻只允许一个任务。
- 端到端并行：单曲按 `window_starts_ms` 切窗后，多个工作线程从共享索引领取窗口，
  各自持有自己的 `Reader`（解码器有状态、不跨线程共享）并完成 seek/解码/静音过滤/
  模型推理，解码与推理重叠；结果按原窗口索引回填保持聚合顺序；取消仍在当前曲目后生效。
  当前机器 release 实测 10–21 窗口的 MP3/FLAC 单曲端到端约 70–120ms。
- 只能由 `library.vocal.analyze` / `ctl vocal analyze` 显式启动；
  不随扫描/启动/播放运行。
- 采样窗口分析：`Reader::open_span` + `seek` 只解码 3 秒窗口，目标 16 kHz、
  立体声折单声道、`-50 dBFS` 静音跳过；首次缺失或 `force` 时分析 model 行，manual
  行始终跳过；已有非 manual 行在非 force 运行中跳过，不按 mtime/size 自动重跑。
- 模型权重已内置在 `v1vid-tool`（约 3.1 MB），离线推理、不上传音频。
- 真实 WAV 测试覆盖：首次分析写库、第二次跳过、manual 覆盖后即使 `force` 也跳过。

### 4. IPC / CLI / UI 层（已落地）

新增 `library.vocal.*`（JSON，无需新 rkyv 帧）已实现：

```text
library.vocal.snapshot   完整 map + revision
library.vocal.analyze    启动任务 {force?}
library.vocal.status     进度/统计
library.vocal.cancel     请求在当前曲目后停止
library.vocal.set        手动标记 {path, class}
```

- 新 UI + 旧 daemon：unknown method，工具页显示「当前 daemon 不支持工具（请更新或重启 daemon）」，其他页面正常。
- 旧 UI + 新 daemon：不受影响。
- CLI 已实现：`ctl vocal [snapshot]`、`ctl vocal analyze [force]`（等待并打印进度）、
  `ctl vocal status`、`ctl vocal cancel`、`ctl vocal set <path> vocal|instrumental|unknown`。
- UI 已实现：工具页卡片、状态轮询、曲库筛选、专辑行标签与手动标记，见 4.1。

### 4.1 UI 设计决定（已确认并落地）

**引入独立 `View::Tools`「工具」Tab**；不把分类任务塞进设置页。顶栏顺序：

```text
播放 / 曲库 / 演出 / 均衡 / 设备 / 工具 / 设置 / 关于
```

- 顶栏响应式：窗口太窄或字号调大时先隐藏「均衡」与「关于」Tab，不隐藏「工具」；
  「关于」始终保留在设置页底部的入口，窄窗口下不会失去入口。
- 工具页用“工具卡片”组织，当前有「人声 / 纯音乐分类」与「按分类整理文件」
  两张卡片，后续可继续追加；未实现的工具不显示空占位。
- 分类卡片内容：
  - 概览：已分类/总数、人声/纯音乐/未判定/未分类、手动标记数量（不显示过期/清理）
  - 按钮：无数据为「开始分类」；已有数据为「重新分析」(`force`)；运行中显示
    「取消」并禁用其他操作
  - 进度条、当前曲目、处理计数、错误数、最后错误
  - 说明：只判断是否有人声、不判断歌词；无词人声可能误判；本地离线不上传；
    只有点击按钮才启动
  - 「去曲库筛选」入口，跳到曲库并应用筛选
- 曲库页配合：
  - 顶栏操作区加 `[筛选: 全部]` 循环按钮（在 `分组` 旁），循环
    `全部 → 人声 → 纯音乐 → 未判定`，`未判定` 包含模型 unknown 和未分类
  - 专辑行显示 `[人声] / [纯音乐] / [未定] / [未分类]` 标签；点击做三态手动循环
    `unknown → vocal → instrumental → unknown`，写入 `library.vocal.set`；
    manual 与 model 用轻微样式区分
  - 筛选只作用于曲库墙和专辑详情：无匹配曲目的专辑隐藏；进入专辑保持筛选并显示
    `筛选中：人声（N 首）` 提示；CUE 按 span 单独处理
  - 筛选状态仅在当前会话有效，不写 `ui.json`，避免下次打开曲库意外只剩子集
- 状态与兼容：
  - 旧 daemon 没有 `library.vocal.*` 时，工具页显示“当前 daemon 不支持工具
    （请更新或重启 daemon）”，不能影响其他页面
  - 进度只用后台任务轮询 `library.vocal.status`，仅运行时轮询；不要阻塞 UI 线程
  - 分类数据用 `Arc<VocalSnapshot>`；曲库过滤、计数和派生在后台 worker 完成
  - 不加键盘快捷键
- 整体分层：工具 Tab 负责执行任务与状态；曲库负责筛选与手动修正；设置只保留偏好
  （尾部保留「打开关于页」入口）。
- 已实现的代码位置：`crates/v1vid-ui/src/app/services/vocal.rs`（后台快照/派生/轮询/
  手动标记）、`view/tools.rs`（分类卡片）、`view/album.rs` + `view/shell/header.rs`
  （标签与筛选）、`library.rs` 的 `VocalFilter`。

### 5. 文件移动层（独立功能，已实现）

分类稳定后的“按分类整理文件”是独立一层，不塞进 `VocalJob`；实现位于
`crates/v1vid-core/src/organize.rs`、`db/organize.rs`，UI 为工具页第二张卡片，
IPC 为 `library.organize.*`，CLI 为 `ctl organize ...`。

**目标布局**：每个配置扫描目录（`config.json.music_roots`）下建立分类子目录并保留
原相对路径，避免打散专辑目录：

```text
<music_root>/人声/<原相对路径>
<music_root>/纯音乐/<原相对路径>
<music_root>/未判定/<原相对路径>
```

- 有分类结果（model 或 manual，不因元数据改变失效）的文件按 `vocal / instrumental`
  归类；没有 `track_vocal` 行或模型判为 `unknown` 的归 `未判定`。
- 已在分类目录中的文件为 `skip`（已是目标路径）。
- 不在扫描目录内的文件跳过；分类记录本身不会因文件 mtime/size 变化而被判过期。
- CUE 整张媒体按所有 span 的分类分组：全部一致才移动整张媒体与匹配的 `.cue`
  工作表；分轨分类不一致或找不到/多个匹配 CUE、CUE 引用含子目录时跳过整张媒体，
  不拆分媒体文件。
- 同名 `<audio>.lrc` 歌词随音频一起移动；`cover_path` 指向封面缓存，移动后
  路径仍有效，不重写封面缓存。CUE 媒体移动时同步更新各 span 的 `path` 与
  `media_path`，并保持 CUE 与同目录文件的相对引用。

**流程与安全**：

1. `library.organize.plan` 只读生成计划（dry-run），返回 `token`、逐媒体条目
   （`move/skip/conflict` 与原因）、分类/附属文件/字节数汇总、空间检查结果。
2. `library.organize.apply {token, confirm:true}` 重新计算计划并校验：
   - 播放状态必须是 `Stopped`（播放/暂停中拒绝移动；正在播放的当前文件在计划里
     直接标记为跳过并提示先停止播放）；
   - `token` 不一致（分类、文件或冲突变化）拒绝执行，必须重新预览；
   - 存在 `conflict`（目标已存在、附属目标已存在、数据库目标路径冲突、
     目标路径不是目录等）或空间不足（按目标根目录检查可用空间）时不执行；
   - 目标目录不存在时自动创建；跨文件系统搬到同一目标根目录时回退到“复制到临时
     文件再 rename”，并检查空间。
3. 移动在后台 `v1vid-organize` 线程执行，状态通过 `library.organize.status` 轮询：
   `running/operation/total/done/moved/errors/current/last_error/journal_id`。
4. 一次 apply 先按固定顺序移动音频及附属文件，再在**单个 SQLite 事务**里更新：
   - `tracks.path`、`tracks.media_path`（CUE spans）、`tracks.library_rev`；
   - `track_vocal.path`（保留 manual/model 结果，bump `vocal_state.revision`）；
   - `playlist_items.path`（包括 CUE span 路径和裸媒体路径；若目标路径已存在则去重）；
   - `library_deletions` tombstone：旧路径写入新 revision，新路径清掉旧 tombstone，
     使增量 `library.sync` 客户端同时删除旧行、收到新行；
   - 空闲播放器队列与当前（已停止）track 的路径同步更新（`Player::relocate_paths`）。
5. 任何一步失败都会回滚已移动的文件和已提交的数据库路径；`data_dir/organize/<id>.json`
   是持久日志（状态 `applying/applied/rolling_back/rolled_back`，记录全部文件与
   曲目路径映射）。`library.organize.rollback` 默认回滚最近可回滚日志（或指定 `id`），
   同样要求停止播放，按存在性检查可重复执行，文件搬回后反向更新数据库与播放器队列。
6. UI 工具页的「按分类整理文件」卡片：预览计划、显示可移动/跳过/冲突/空间与前
   12 项预览、确认移动、两击确认回滚、进度/当前路径/错误、最近日志与刷新状态。
   只有点击按钮才生成计划或执行移动；旧 daemon 返回 `unknown method` 时卡片显示
   不支持提示。CLI：`ctl organize plan|apply [token]|status|rollback [id]`。

已知边界：

- 目标布局不提供自定义目录模板；源文件重命名/压缩/标签改写不属于移动层。
- CUE 仅支持单 FILE、同目录相对文件名的整张媒体移动；复杂 CUE 路径跳过等待手工处理。
- 目标同名冲突默认拒绝而不是自动改名；需要用户先处理目标文件后重新预览。
- 回滚撤销路径移动、队列/DB 更新以及 organizer 自己写入的 `(Instrumental)` 音频标签；
  不撤销用户之后对文件内容/标签的修改；若手动改了目标路径文件，存在性检查会拒绝冲突
  回滚并报告原因。
- 移动日志保留最近 50 份，防止无限增长；超过后最旧日志被裁剪。

### 6. 歌曲级判决与专辑整理（当前实现）

核心原则：**分类判决的对象是歌曲，不是专辑**。专辑只负责两件事：

1. 从歌曲元数据/命名约定读取 `(Instrumental)` / `伴奏` 等提示（不冒充分类结果）；
2. 在文件整理时按同目录歌曲的分类拆分/移动：人声保留原专辑名，器乐改名
   `原专辑名 (Instrumental)`，两边共享封面。

#### 6.1 数据与判决

- 唯一分类表：`track_vocal`（`vocal / instrumental / unknown`，`source=model/manual`，
  `score`、`model_id`、`analyzed_mtime/size`、独立 `vocal_state.revision`）。
- 唯一人工判决接口：`library.vocal.set { path, class }`；手动行永久优先于模型。
- 不存在专辑级分类字段/专辑 verdict；早期 `album_vocal` 表与
  `library.album.vocal.*` / `ctl album-vocal` 已停用（旧库表保留兼容但不再写入或作为
  决策依据）。

#### 6.2 名称/元数据提示（混合判断）

`v1vid-tool` 在模型分数上叠加显式名称提示，不直接覆盖模型：

- 文件标题、专辑名、文件名、专辑目录名（`Disc N` 归并到专辑目录）参与判断；
- 器乐提示：`Instrumental` / `Inst` / `Off Vocal` / `Karaoke` / `卡拉OK` / `伴奏` /
  `纯音乐` / `无人声` / `无词` → 分数 `-0.20`；
- 人声提示：`Vocal` / `Vocals` / `A Cappella` / `Acapella` / `清唱` / `阿卡贝拉` /
  `人声版` → 分数 `+0.06`；
- 移动后的分类桶 `人声` / `纯音乐` / `未判定` 不参与提示，避免自反馈；
- 强模型结果不会被提示单方面翻转；手动判决仍永久优先；
- 符合元数据规范 `(Instrumental)` 的专辑/歌曲可直接作为提示使用，不需要再造专辑分类。

#### 6.3 专辑拆分移动规则（按单曲判决）

`organize.plan`/`apply` 的 `mode: album` 按专辑目录（多碟 `Disc N` 归并父目录）读取实时
`track_vocal` 结果并严格拆分专辑，不读取任何专辑分类表：

- 全部 `vocal` → 整张目录移动到 `人声/<原相对路径>/...`（保留原专辑名）；
- 全部 `instrumental` → 整张目录移动到 `纯音乐/.../<专辑名> (Instrumental)`，
  同时把曲库 `tracks.album` 与音频文件实际嵌入的 Album 标签改为
  `<原专辑名> (Instrumental)`（已有 instrumental/伴奏命名不重复加后缀）；标签写入走
  metadata writer + organizer journal 校验/回滚；
- 同一专辑既有 `vocal` 又有 `instrumental` → 拆成两个独立专辑：
  - 人声歌曲 → `人声/<原相对路径>/...`，专辑名保持原样；
  - 非人声（器乐）歌曲 → `纯音乐/.../<专辑名> (Instrumental)`，`tracks.album` 与实际
    音频标签的 Album 都改为 `<原专辑名> (Instrumental)`；
  - 两边共享同一张封面：目录内封面图片复制/移动到两个目标并重写 `tracks.cover_path`；
    `.lrc` 跟随各自音频移动；源目录清空后再移除；
  - 同步更新 `track_vocal.path`、歌单、`tracks.album`/`cover_path`，支持整张日志回滚；
- 存在 `unknown`/未分类歌曲 → unknown 歌曲及其封面暂不动；已知的人声/器乐歌曲仍按上面
  规则拆分/移动，`entries` 额外给出 `skip` + `reason_code=unknown`；除非用户把该曲分类或
  通过工具手动迁移（legacy `mode: file` 仍是显式逐文件入口）；人工分类页的
  `人声/纯音乐` 判决会立即触发仅针对该专辑的 `album` 规划，普通整理预览的 `album`
  规划也允许把已手动判决的遗留曲目并入此前拆分留下的目标分类专辑目录（已有同名目标
  文件仍为冲突、不覆盖），与整理共享日志/回滚；

- 正在播放该专辑 → `skip` + `playing`；已在目标分类目录 → `already_organized`；
- 含 CUE 媒体 → 每个 span 都必须有人工歌曲判决；全部同为人声/器乐才移动整张 CUE 目录
  （器乐目录/专辑名同样加 `(Instrumental)`），混合 CUE/未知 CUE/复杂 CUE 暂跳过
  （`mixed` / `unknown` / `cue_complex`），因为同一媒体文件无法物理拆成两半；
- 目标目录/文件冲突、空间不足、数据库路径冲突阻止 apply；必须停止播放并校验计划 token。
- 为让拆分在重新扫描后不合并，organizer apply 必须把实际音频标签 Album 写成
  `(Instrumental)`（而不是只改目录/DB），随后重扫/播放器/外部读取均一致；扫描器的
  `(Instrumental)` 目录约定仅作为旧数据/兼容重扫兜底，不能替代音频标签写入。
- 专辑显示按歌曲元数据 `(album, artist)` 分组：标签/DB 都分裂为 `专辑名` 与
  `专辑名 (Instrumental)` 后，封面墙/专辑详情显示为两个独立专辑；回滚同时恢复音频标签、
  DB 字段与目录/封面。

#### 6.4 目录/附属文件与 JSON 回滚

- 整张目录移动仍用目录 rename；拆分专辑按文件移动音频与 `.lrc`，封面图片通过
  `cover`/`cover_copy` 操作共享（主目标移动原图，其余目标复制同一张图）；
- 单事务更新 `tracks.path` / `media_path` / `album` / `cover_path`、`track_vocal.path`、
  `playlist_items.path`、`library_deletions` tombstone、空闲队列/已停止当前曲目路径；
- 日志 `data_dir/organize/<id>.json` 记录目录/文件移动、封面复制（`copy=true`）、曲目路径
  /专辑名/封面路径映射、旧兼容专辑行快照、源/目标空目录清理与 `warnings`；回滚按逆序
  删除封面复制、移回文件、恢复数据库路径/专辑名/封面字段和队列，支持中断重试；
- 日志保留最近 50 份；旧版本日志字段缺省为 `copy=false` / 空清理列表，仍可回滚。

#### 6.5 UI / CLI

- 工具页拆成 `分类与整理` 与 `人工分类` 两个子页签；专辑详情页/封面墙不再显示专辑
  分类徽标或“手动/自动”标签；
- `人工分类` 是**歌曲列表**：只列未分类/模型 unknown 单曲（不按 mtime/size 判过期，
  不提供清理过期按钮）；每行提供 `试听`
  （按待分类列表顺序播放/暂停）、`下一首`、`人声`、`纯音乐`、`未判定` 一键歌曲判决，
  写入 `library.vocal.set` 后从列表移除；其中 `人声/纯音乐` 判决成功后 UI 立即调用
  `library.organize.move {path}`：按 `album` 规则移动该专辑/侧（器乐侧仍写实际
  `(Instrumental)` 专辑标签，允许并入已存在的目标分类专辑目录，但已有目标文件仍冲突），
  须停止播放；移动失败保留分类并告警，启动后沿用 `library.organize.status` 轮询与
  journal 回滚；`未判定` 只记录分类不移动；
- 播放页头部只显示一行克制的当前歌曲分类（`人声/纯音乐/未判定/未分类`，不显示过期标记）
  和小号 `纠错`；点击打开歌曲详情浮层（标题/艺术家/专辑/音频信息/路径/分数）并仅提供
  单曲 `人声/纯音乐/未判定` 修正，不移动文件；
- 工具页整理卡片只显示计划摘要、冲突、进度与日志，不再铺开长串 skip 明细；
- CLI：`ctl vocal snapshot|analyze [force]|status|cancel|set <path> vocal|instrumental|unknown`；
  `ctl organize plan [album|file]|apply [album|file] [token]|status|rollback [id]`。
  IPC `library.organize.move {path}` 为人工分类页面的判决后立即移动入口。

#### 6.6 验证重点

- 歌曲级 model/manual 判决与独立 revision；manual 优先、分类不因元数据/mtime/size 改写
  失效、CUE span 按 `#cueN` 单独分类；
- 名称提示对 `(Instrumental)`/`伴奏`/`清唱` 等生效，不误伤 `Vocaloid`/普通名称，忽略
  分类桶名；
- 混合专辑拆成原专辑名与 `专辑名 (Instrumental)` 两个专辑；器乐专辑主动改名；
  实际音频标签 Album 写入后缀，DB/标签/目录一致，封面共享且 `cover_path` 正确；
  unknown 留原地；混合 CUE 跳过；
- 元数据补全/标签改写/重扫后 `track_vocal` class/source/score 不变，不产生过期/清理；
- 迁移后 track/vocal/playlist/tombstone/队列/album/cover 一致，organizer 标签写入随日志
  回滚恢复，封面复制随回滚删除；重新扫描后仍保持拆分；
- 工具页人工分类列表、播放页纠错浮层与旧 daemon 回退均有构建/状态测试。

> 路径移动/元数据迁移的原子性、journal 回滚、快照与并发缺陷审计见
> [`docs/organize-path-audit-2026-12.md`](organize-path-audit-2026-12.md)。
> 已记录的分类失败技术债务见 [`docs/technical-debt.md`](technical-debt.md)。

## 备选模型测试记录

| 模型 | 权重许可证 | 体积/依赖 | 结论 |
| --- | --- | --- | --- |
| Essentia `voice_instrumental-msd-musicnn`（当前原型） | CC BY-NC-SA 4.0 | 约 3.2 MB，`essentia-tensorflow` | 人声/器乐区分强，但不能随 MIT 程序分发 |
| `oriyonay/musicnn-pytorch`（MTT） | 原始 MusicNN 为 ISC 风格宽松许可（MTG/UPF 2019）；HF 转换仓库声明 Apache-2.0 | 约 3.1 MB，PyTorch | **小型可内置候选**；用 `vocal* - no_vocal*` 差值得分，16 首难例上器乐边缘全部为负，4 首人声全为正；无词合唱仍会误报；分发保留版权/许可声明 |
| `elemusic/elemusic-voicedetect-v1` | Apache-2.0 | 约 6.4 MB，但必须配 4-stem 人声分离（Spleeter ONNX 约 79 MB） | 实测分离后效果好，弦乐/纯音乐误报低；直接把混音同时当 stem/mix 输入会全部判成人声。体积大、推理慢，适合作为参考/教师模型而非首选内置权重 |
| YAMNet（旧基线） | Apache-2.0 | 约 16 MB ONNX | 完整混音里 `Singing` 接近 0，已淘汰 |
| PANNs MobileNetV1（CC-BY-4.0）、AST（BSD-3）、CLAP（Apache-2.0） | 较宽松 | 24 MB 到数百 MB | 通用 AudioSet/音频-文本模型，不是专门 voice/instrumental；暂不优先 |

小样本测试结论（非正式指标，仅用于筛选）：

- Musicnn MTT：`vocal` 样本差值约 `+0.12..+0.23`，器乐和器乐边缘约 `-0.09..+0.00`；
  `Hikari`、`气势纯音乐`、`Dreamy Retrospect` 等边缘 EP 落在器乐侧，无词合唱仍偏高。
- elemusic + Spleeter：`青花瓷/晴天/无伴奏` voice 约 `0.97`，`气势纯音乐/蓝色多瑙河/沃尔塔瓦河`
  约 `0.09..0.13`；但 `Frieren` 无词合唱仍约 `0.98`，说明仍不能区分歌词语义。
- 已把 Musicnn 接成原型的 `--backend musicnn`（独立 `.models/mtt-musicnn`，
  默认 `low=0.50/high=0.60`，窗口 3 秒）。原始 MusicNN 许可证已确认宽松，
  可继续作为生产内置权重候选；后续只需把版权声明和许可全文并入
  `THIRD_PARTY_NOTICES.md`。若效果仍不足，再用 elemusic + Spleeter
  作为教师/参考，训练或蒸馏可再分发的小模型。

### 全量对比结果（1972 首，2026-12-24）

| 指标 | Essentia | Musicnn |
| --- | --- | --- |
| vocal | 1073 | 1047 |
| instrumental | 666 | 500 |
| unknown | 233 | 425 |

- 两套预测完全一致 1464 首（74.2%）；分歧 508 首。
- 主要转移：Essentia vocal→Musicnn vocal 964、instrumental→instrumental 388、
  instrumental→unknown 247、unknown→unknown 112、unknown→instrumental 69、
  vocal→unknown 66、unknown→vocal 52、vocal→instrumental 43、instrumental→vocal 31。
- 边界试听样本：Musicnn 把 `Hikari-入阵`、`气势 - 纯音乐版`、`Dreamy Retrospect`
  从 vocal 退到 unknown，但 `Akdilek`、`Frieren` 无词合唱仍判 vocal；
  弦乐/器乐边缘保持在 instrumental 或 unknown。
- 文件名/目录含 `Instrumental / 纯音乐 / 伴奏 / Karaoke` 的 115 首启发式纯音乐样本：
  Essentia 判 vocal 20 首，Musicnn 判 vocal 11 首；Musicnn 仍有少量明确纯音乐误报。
- Musicnn 默认 `low=0.50` 产生 425 首 unknown；仅把 `low` 提到 `0.52` 可变为
  vocal 1047 / instrumental 625 / unknown 300，启发式纯音乐中 82/115 判 instrumental，
  且没有增加启发式纯音乐的 vocal 误报。`low=0.54` 则为 726/199。
- 结论：Musicnn 更保守、协议更宽松、体积小，**确定作为生产内置权重候选**；
  当前瓶颈是阈值/unknown 偏多，以及无词人声与歌词语义无法区分。
  待用分歧样本（`reports/compare.csv`）抽查后确定最终 `low`（候选 `0.52`）。

## 原型晋级门槛

- 在人工标注样本上有可接受的 `vocal` 精确率与召回率，尤其控制纯音乐中无词人声、
  合唱铺底、人声采样的误报。
- 单曲耗时、峰值内存、模型文件大小可接受。
- 模型许可证允许随程序分发，并记录到 `THIRD_PARTY_NOTICES.md`。
- 固定特征和权重格式，Rust 推理结果与 Python 原型分数误差可接受。

## 7. 修订（2026-12-26，废弃 mtime/size stale 与清理补丁，采用真正标签分裂）

**结论：分类有效性不许依赖元数据，也不许靠清理/指纹补丁。状态：已实现并回归验证。**

实现记录：删除 `VocalEntry/AlbumVocalEntry.stale`、`VocalDerived.stale`、过期/清理 UI 与
`library.vocal.cleanup`/`ctl vocal cleanup`；元数据 rescan 不触碰 `track_vocal`；
organizer journal v3 增加 `tags` 操作（pre/post hash、旧/新 Album、CAS 回滚），
apply 先移动再写标签后 DB，任一阶段失败逆序恢复标签→文件→DB；不支持的标签格式在
需要移动时计划期 conflict，旧版本已放入目标 `(Instrumental)` 目录的则跳过原地补写
标签，不阻塞其余计划项。

- **删除 `stale` 判定**：不再比较 `analyzed_mtime/size` 与 `tracks.mtime/size`；`VocalEntry`
  不暴露过期状态，`VocalDerived`/人工分类页/播放页纠错/整理计划全部移除过期分支与
  `清理失效记录` 按钮；`library.vocal.cleanup`/`ctl vocal cleanup` 一并移除。
- **元数据操作无分类副作用**：元数据补全/标签封面改写/重扫/回滚不得删除、重置或改判
  `track_vocal`（manual 与 model 都保留）；operation gate 只阻止并发写文件，不把分类
  标 stale。只有显式 `vocal analyze`（缺失首次或 force）与 `library.vocal.set` 改变分类。
- **不保存音频指纹**：不以新增指纹元数据/额外字段作为分类身份；分类按歌曲路径持久化，
  路径变化由 organizer 事务同步 `track_vocal.path`，删除走既有清理/FK。
- **organizer 真正写专辑标签**：`mode: album` 规则不变（人声保留原专辑名、器乐
  `原专辑名 (Instrumental)`、共享封面、unknown 留原地、CUE 整张人工一致才移动）；
  但 apply 时必须把器乐侧实际音频文件的嵌入 Album 标签写成 `原专辑名 (Instrumental)`，
  并与 `tracks.album`、目录名一致。复用 metadata writer（临时副本+原子替换+写后读回校验）
  并纳入 organizer journal 回滚；标签写入失败的曲目不能只改 DB/目录后假装成功。
- **显示按标签分裂**：专辑墙按歌曲元数据 `(album, artist)` 分组，标签与 DB 同步后自然显示
  为两个独立专辑；扫描器 `(Instrumental)` 目录约定降级为旧数据/重扫兜底。
- **验收**：已分类文件经元数据补全后 `track_vocal` 行列、class、source、score 完全不变，
  人工分类页无“过期”计数/清理按钮；混合专辑 split apply 后读回实际音频标签
  `Album == "原专辑名 (Instrumental)"`、`tracks.album` 一致、目录在 `纯音乐/...`、
  封面共享且 UI 分组为两个专辑；rollback 恢复原标签/目录/DB/封面；重扫后不合并。
