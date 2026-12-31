# 本地歌词补全工具方案（预案）

状态：**预案/文档落盘（2026-12-31）；尚未实现代码**。

本机已配置并编译好外部命令 `lyrics-lrc-rs`，可直接作为命令行/常驻 JSONL worker 调用。
本文记录把「本地歌词补全」接入 v1vid Tools 的边界、架构、安全约束、测试和阶段拆分，
供后续实现使用。

外部来源：

- 仓库：<https://github.com/swordreforge/v1vid-lyric-fixup>
- 本地对应 Rust workspace：`realtime-lyrics` 的 `rust/`（crate `realtime-lyrics-core` 0.3.0 + CLI `lyrics-lrc-rs`）
- 许可证：**MIT OR Apache-2.0**（代码）；模型权重、OpenVINO 运行时不随本仓库或 v1vid 分发

## 1. 定位与目标

### 目标

- 在工具页新增同级子页签「本地歌词补全」，作为**离线歌词缺失时的预案**。
- 用户显式发起：只读盘点 → 选择曲目/语言/格式 → 后台逐首生成 → 保存到 v1vid 自己的本地歌词层。
- **只处理已判定为人声的歌曲**：与人声/纯音乐分类系统（`track_vocal`）严格挂钩，
  仅 `VocalClass::Vocal` 可进入盘点候选和生成任务；纯音乐和未判定/未知歌曲不运行本地补全。
- 复用 `lyrics-lrc-rs` 的离线 ASR 管线（SCNet 人声分离 + whisper.cpp 转写 + wav2vec2 对齐），
  输出完整 LRC 或 TTML，**不实时流式输出、不写半截文件**。
- 默认不碰音乐目录：生成结果先存 v1vid 数据目录，不改原有 sidecar/标签。
- 复用现有歌词解析和显示链路：生成结果进入统一 `LyricDoc`/`LyricLine`，支持增强 LRC 词级时间
  或 TTML 词级 span，舞台和主窗口无需新渲染路径。
- 结果只读可丢弃，不改变歌曲的人声/纯音乐分类、元数据和无歌词/在线查找策略。

### 非目标

- 不把 `realtime-lyrics-core` 作为 `v1vid` 的默认 Cargo 依赖，不把 OpenVINO/whisper.cpp/模型
  权重打进 v1vid 构建或发布包。
- 不在扫描、启动、播放、在线歌词失败、无歌词轮询时自动触发；必须由用户点击开始。
- 不自动运行人声/纯音乐分类：未分类或 `VocalClass::Unknown` 的歌曲必须先由用户通过现有
  人声分类/人工分类工具判定为 `Vocal`，本地歌词补全不会代跑分类、不会把 `Unknown` 当人声。
- 不生成翻译、不做歌词翻译对齐、不做在线歌词搜索替代；首版只生成单语言原文歌词。
- 不自动覆盖已有 `.lrc`/`.ttml` sidecar、内嵌歌词或已有本地生成结果。
- 第一阶段不写音乐目录；可选导出 sidecar 放到后续阶段，带计划/确认/日志/回滚。
- 不做歌词文本编辑器的完整替代；不承诺 ASR 文字完全正确（尤其纯音乐、无人声、造语、小语种）。
- 不处理 QRC/YRC/KRC 等额外格式。

## 2. 外部命令契约

### 2.1 命令解析

- 默认命令：`lyrics-lrc-rs`（从 `PATH` 解析，符合本机已编译并作为命令调用的现状）。
- 后续可选覆盖顺序（实现时确定）：
  1. 配置项 `lyrics_lrc_rs`（非空）；
  2. 环境变量 `V1VID_LYRICS_LRC_RS`；
  3. 默认 `lyrics-lrc-rs`。
- 不经过 shell 拼接；命令/参数作为独立 argv 传递，路径通过 JSON 请求传递。
- 子进程继承 daemon 环境变量（`RL_MODEL_DIR`、`RL_SCNET_ONNX`、`RL_WHISPER_MODEL`、
  `RL_ALIGN_DIR`、`RL_OPENVINO_RUNTIME`、`RL_OPENVINO_CACHE_DIR` 等由该工具默认行为和用户环境处理）。
- 启动前用 `lyrics-lrc-rs doctor --json` 做一次只读能力检查（不每次轮询执行），
  结果缓存到本次盘点/任务；缺少命令、模型、OpenVINO 或平台不支持时在工具页显示原因并禁用生成。

### 2.2 使用常驻 `serve` JSONL worker

由 daemon 在任务开始时启动一个子进程：

```text
lyrics-lrc-rs serve --format ttml --enhanced --language auto ...
```

- 模型在 worker 生命周期内常驻，批量逐首复用，避免每首重新加载 SCNet/whisper/wav2vec2。
- `serve` 是单线程顺序处理 stdin/stdout JSONL：每次发送一首，收到响应后再发下一首。
- 初始阶段固定 `--format ttml` + `--enhanced`（行级 `<p>` + 词级 `<span>`），
  可选提供增强 LRC 作为后续选项；默认语言 `auto`，UI 可显式选 `zh`/`en`/`ja` 等。
- 请求示例（`write: false`，强制 worker 不写任何文件）：

```json
{
  "id": "track-42",
  "input": "/music/album/song.flac",
  "write": false,
  "title": "Song",
  "artist": "Artist",
  "album": "Album"
}
```

- 响应读取 `ok`、`format`、`lrc`（当前格式的完整渲染文本）、`document`、`stats`、`error`；
  `id` 必须与当前请求匹配，不匹配视为 worker 协议错误。
- 不传 `output`/`json_out`，不启用 `write`，不依赖 worker 的原子写文件；落盘完全由 v1vid 自己控制。
- 错误处理：
  - 单个请求返回 `{"ok":false,"error":"..."}` → 标记该曲失败，继续下一首；
  - worker 启动失败、意外退出、stdout 关闭 → 当前曲失败，任务终止/标记剩余未处理；
  - 取消任务：标记 cancel 后关闭 stdin，短暂等待后 kill 子进程并回收；
  - 响应按行读取，设置单行上限（如 32 MiB）并丢弃超限行，防止异常 worker 撑爆内存；
  - stderr 只保留有界尾部用于错误提示，不无限缓存日志。
- 任务运行期间持有现有 operation gate；第一版要求停止播放后再生成（与元数据补全/整理一致），
  避免 CPU/GPU 推理抢占导致音频卡顿；只读盘点不要求停止播放。

## 3. 曲目盘点与筛选

盘点只读，不触发在线歌词请求、不调用 worker、不写文件。

### 3.1 盘点输入

从曲库 DB/快照读取曲目，结合现有本地歌词判断：

- 检查普通曲目路径对应的本地歌词来源：
  1. 同目录 `.ttml`/`.lrc`（含语言 sidecar）；
  2. 内嵌标签歌词（含多 USLT/TTML）；
  3. `data_dir/lyrics-local/` 已生成的本地补全；
  4. 在线缓存 `cache_dir/lyrics/<hash>.json` 只作为状态标记，不主动联网。
- 输出每首曲目：标题/艺术家/专辑/路径、已有来源（无/本地/已生成/仅在线缓存）、
  分类（vocal/unknown/instrumental）、跳过原因。
- 默认勾选：无本地歌词且无在线缓存的普通曲目；
- 可选勾选：仅有在线缓存或已有本地生成结果的曲目（明确用户主动重跑）。

### 3.2 与人声/纯音乐分类系统挂钩（只查人声）

盘点、任务启动和 worker 逐首请求前都必须读取现有分类结果（`track_vocal`，使用与
`lyrics_lookup` 相同的 `Db::vocal_class(path)` 规则，活动专辑引用继承 keeper 判决）：

| 分类 | 处理 |
|---|---|
| `VocalClass::Vocal` | 唯一允许进入候选和生成任务的类别 |
| `VocalClass::Instrumental` | 跳过，原因 `不是人声/纯音乐` |
| `VocalClass::Unknown` / 无分类记录 | 跳过，原因 `未判定为人声（请先运行人声分析或人工分类）`；不自动代跑分类、不默认运行 |

- 盘点结果带分类列；UI 仅对 `Vocal` 曲目启用勾选和「开始生成」，非人声/未判定行置灰并显示原因；
  顶部可提示未判定数量，引导用户到「人工分类」/人声分析，但不自动跳转执行。
- `library.lyrics_fix.start` 在服务端重新校验每个选中路径当前分类，不能信任 UI 传入状态；
  非 `Vocal` 路径被拒绝或标为 `skipped_not_vocal`，不发给 worker。
- 任务运行中每首开始前再次检查当前分类：若用户/人工改判为 `Instrumental`/`Unknown`，当前及
  后续曲目按 `classification_changed` 跳过，不自动重新排队；之后重新判定为 `Vocal` 需用户重新
  盘点/发起任务。
- 本地歌词生成**只读分类，不写 `track_vocal`**：生成成功/失败/取消都不改变分类结果、不标
  stale；现有“元数据改写/重扫不影响分类”的规则保持不变。
- 分类只限制**生成入口**，不改变已存在歌词的显示规则：已有 sidecar/内嵌/本地生成/在线缓存
  歌词仍按现有 `lyrics_lookup` 规则返回（纯音乐仍跳过在线请求但保留本地/缓存歌词），不会因为
  之后改判纯音乐就隐藏用户已生成的本地歌词。
- CUE 虚拟分轨即使每个 span 判定为 `Vocal`，首版仍因共享媒体问题跳过（见下）；
  活动专辑引用只有在能安全映射到普通媒体路径且分类继承为 `Vocal` 时才进入后续设计评估，
  首版直接跳过虚拟引用。

### 3.3 首版跳过项

- **CUE 虚拟分轨**：多个 span 共享同一媒体文件，生成器按整文件处理会产生整张专辑歌词，
  且 sidecar 归属整轨；首版盘点明确跳过并给出原因，不放默认列表。后续如支持，需按 span
  裁剪输入音频并保存到按虚拟路径索引的本地缓存，单独设计。
- **活动专辑引用/虚拟路径**：沿用现有媒体路径规则；首版仅处理普通物理文件，虚拟引用跳过或
  由后续显式支持。
- **非人声/未判定曲目**：严格执行 3.2 的分类门禁（纯音乐与未知/未分类都不生成）。
- 缺陷/失效路径：沿用曲库 `invalid_reference_error`/缺失文件检查，跳过并报告。
- 同一媒体多个质量变体：按曲目路径独立看待（不清洗/不合并），但盘点可按标题提示重复组，
  避免用户无意对同一逻辑歌曲跑多份。

## 4. 本地生成结果存储与查找顺序

### 4.1 数据目录

第一阶段只写 v1vid 数据目录，不写音乐目录：

```text
<data_dir>/lyrics-local/
  <path-hash>.json
```

文件为带版本的外层文档（原子写：同目录临时文件 + flush/sync + rename）：

```json
{
  "version": 1,
  "kind": "local_fixup",
  "track_path": "/music/album/song.flac",
  "media_path": "/music/album/song.flac",
  "source": "local:lyrics-lrc-rs",
  "format": "ttml",
  "language": "auto",
  "generated_at_unix_ms": 0,
  "stats": { "lines": 0, "words": 0, "total_s": 0.0 },
  "doc": {
    "source": "local:lyrics-lrc-rs",
    "format": "ttml",
    "offset_ms": 0,
    "lines": []
  }
}
```

- `doc` 使用现有 `LyricDoc` JSON；`source` 标明本地生成；`format` 为 `ttml`/`lrc`。
- 读取时校验 version、kind、路径一致、`lines` 非空；损坏/过期/路径不匹配的条目忽略并可在状态中
  显示为“需重新生成”，不得导致播放或 UI panic。
- 不清空已有在线缓存；本地生成与在线缓存独立存放。

### 4.2 歌词查找优先级

`lyrics_lookup`/`load_for_track` 读取顺序调整为：

1. 音乐目录本地 `.ttml`/`.lrc`（含语言 sidecar）；
2. 内嵌标签歌词（多 USLT/TTML）；
3. **`data_dir/lyrics-local` 本地生成结果**；
4. 在线缓存 `cache_dir/lyrics/<hash>.json`；
5. 在线源（vkeys → AMLL → Meting，纯音乐仍跳过）。

这样本地生成结果作为用户主动产出的本地歌词，优先于旧在线缓存；同时不会覆盖用户在音乐目录中
已有的 sidecar/内嵌歌词。删除/忽略本地生成条目的入口放在后续阶段；第一阶段可通过工具页显示
文件位置或重新生成覆盖同一 key。

### 4.3 生成结果校验

- 使用现有 `lyrics::parse_ttml`（`format=ttml`）或 `parse_lrc`（`format=lrc`）解析 worker 返回文本；
- 拒绝空结果、畸形时间（解析器自然丢弃/返回空）、无有效行、超出大小上限的响应；
- 保持原文格式的 `LyricLine.words`（TTML 词级 span / 增强 LRC 词）以支持舞台逐字；
- 不把本地生成结果自动标记为翻译或改歌词语言偏好；语言只记录为元数据；
- 不在失败时写入占位文档，不覆盖已有成功结果，除非用户显式“重新生成”。

## 5. 核心模块 / IPC / CLI / UI 设计

### 5.1 核心模块

建议新增 `crates/v1vid-core/src/lyrics_local/`（或 `lyrics_fix`，实现时统一命名）：

- `inventory`：只读曲库盘点、来源判定、**`Db::vocal_class` 分类门禁**、跳过原因、
  doctor 能力缓存；
- `runner`：外部 `lyrics-lrc-rs` 进程启动、JSONL 读写、取消/超时/协议校验、stderr 有界采集；
- `store`：`data_dir/lyrics-local` 原子读写、校验、按路径 hash；
- `job`：单飞后台任务、进度/计数/当前曲目/错误列表、取消、job_id 过期保护；
- `LyricsLocalDoc` 类型定义/序列化，不改变现有 `LyricDoc` schema。

任务模型与 `metadata`/`audio_test` 对齐：

- 只允许一个本地歌词任务运行；
- `start` 服务端复核分类，只允许 `VocalClass::Vocal`，并返回 `status`（job_id、状态、总数、
  完成/失败/跳过数、当前曲目、阶段、错误列表）；
- worker 逐首发送请求前再次复核 `Db::vocal_class`，分类变化立即跳过且不写结果，不修改分类；
- `cancel` 置取消标记并终止 worker；
- 状态查询带 job_id，旧 job 的轮询结果不得覆盖新状态；
- operation gate 互斥；停止播放要求；不自动触发；
- 运行时可刷新曲库/歌词 UI：生成成功后当前曲目若正在播放/显示，下一次歌词查询即能命中本地结果
  （主窗口主动重查当前曲目的逻辑可复用）。

### 5.2 IPC 与 CLI

按现有 `api/dto.rs` + `Engine::dispatch` + `ctl` 模式实现：

- `library.lyrics_fix.inventory`：只读盘点 + 运行时帮助信息（binary/doctor 可用性）；
- `library.lyrics_fix.start`：参数含选中路径列表/范围、语言、输出格式；返回 job 状态；
- `library.lyrics_fix.status`：查询进度/错误/当前文件；
- `library.lyrics_fix.cancel`：取消当前任务；
- 旧 daemon 返回未知方法时，UI/CLI 给出“当前 daemon 不支持本地歌词补全（请更新或重启）”，
  不影响其他工具。

CLI 建议：

```text
v1vid ctl lyrics-fix inventory [--json]
v1vid ctl lyrics-fix start [paths...] [--language auto|zh|en|ja] [--format ttml|lrc]
v1vid ctl lyrics-fix status
v1vid ctl lyrics-fix cancel
```

具体子命令名实现时定，但保持只读 inventory 与写生成分离。

### 5.3 UI

工具页新增同级子页签 `本地歌词补全`（`ToolsTab::Lyrics`，会话内状态，不写 `ui.json`）：

- 进入不自动盘点/启动；可手动「盘点缺失」；
- 顶部显示外部工具状态：`lyrics-lrc-rs` 是否找到、`doctor` 结果、模型/OpenVINO 是否就绪；
  不可用时明确显示原因，不显示空失败；
- 列表显示曲目、人声分类、已有歌词来源、跳过原因、已生成时间、选择框；
  只有 `Vocal` 行可勾选，`Instrumental`/`Unknown`/无分类行置灰并提示原因；
- 选项：语言（auto/zh/en/ja）、输出格式（TTML 词级默认 / 增强 LRC 可选）；
- 按钮：开始生成（需要停止播放）、取消、刷新状态；
- 生成中显示当前曲目、完成/失败计数、耗时统计、错误摘要；
- 生成完成后刷新本地歌词状态；当前播放曲目重新查询歌词；
- 旧 daemon/模型缺失/worker 失败/空结果分别有明确文案；
- 第一阶段不提供任何写音乐目录按钮；不做覆盖已有 sidecar 的开关。

## 6. 分阶段实施

### 阶段 0：文档（本次）

- 落盘本方案；更新 `AGENTS.md` 文档索引、`docs/feature-status.md`、`docs/PROGRESS.md`。
- 不新增代码/依赖/路由；保持本机命令调用契约。

### 阶段 1：核心盘点、缓存存储与 worker

- `lyrics_local` store/inventory/runner，inventory 接入 `Db::vocal_class` 只取 `Vocal`；
- `data_dir/lyrics-local` 读写与查找优先级接入 `lyrics_lookup`（不改变现有分类跳过在线规则）；
- fake worker 测试（无需模型）：JSONL 请求/响应、错误、空结果、挂起取消、协议错配、超限行；
- CLI/只读盘点；不接 UI。

### 阶段 2：IPC/任务与工具页

- 单飞 job/operation gate/停止播放/取消/旧 job 保护；
- `start` 与逐首请求前分类复核、`skipped_not_vocal`/`classification_changed` 状态；
- `library.lyrics_fix.*` + `ctl` + `ToolsTab::Lyrics` UI；
- 当前曲目歌词刷新；
- 真命令手动验证（用本机已编译 `lyrics-lrc-rs`，不跑真实曲库批量写入；仅临时合成/单曲样本）。

### 阶段 3：可选导出 sidecar

- 仅在明确需要时再做：计划/确认/写 `.ttml`/`.lrc` sidecar；
- 拒绝覆盖已有歌词、CUE 共享媒体跳过、stopped playback、journal/回滚/崩溃恢复；
- 先做仅导出新文件，不自动删除本地缓存。

### 阶段 4：体验与配置

- 设置页/配置项覆盖命令路径、模型目录、默认语言/格式/线程/GPU；
- 清理/重新生成/查看 provenance、批量范围选择（按专辑/艺术家/缺失状态）；
- 可选参考歌词模式（已有纯文本/旧 LRC 时走 `--lyrics`/`lyrics-hybrid`）；
- 若模型运行成本高，再评估任务限流、后台优先级和超时策略。

## 7. 测试与验收

### 自动化（无模型）

- 单元测试：inventory 仅接纳 `VocalClass::Vocal`，跳过 CUE/参考/纯音乐/`Unknown`/无分类/
  已有本地歌词的逻辑；活动专辑引用继承 keeper 分类；缓存 key/版本/损坏忽略；
  path hash 与 JSON 圆整；lookup 优先级（sidecar > embedded > local generated > online cache）
  且本地生成/已有歌词显示不受分类改判影响；生成不写 `track_vocal`。
- fake worker 脚本/测试替身：按 JSONL 返回固定 TTML/LRC、错误、空结果、延迟后取消、
  非 JSON/超长行/错误 id；验证请求字段 `write:false`、无 shell 拼接、stderr 有界。
- job 测试：单飞、旧 job 状态过期、取消回收进程、operation gate/停止播放拒绝；
  `start` 拒绝非 Vocal、任务中改判分类后跳过且不发送 worker 请求、分类不变。
- UI/service 测试：旧 daemon 降级、doctor 不可用、进度/失败/取消状态、完成刷新。
- CLI 测试：inventory/start/status/cancel 输出与错误码。

### 手动/集成（本机真命令）

- `lyrics-lrc-rs doctor --json` 通过后，用临时音频样本和临时 `data_dir` 跑单首，验证：
  - worker 不写任何音乐目录文件；
  - 生成的 `data_dir/lyrics-local/<hash>.json` 能被 `lyrics_lookup` 命中并显示；
  - 主窗口/浮层/舞台（TTML 词级）正常显示；
  - 取消后 worker 进程无残留。
- 真实曲库：先只跑 inventory；确认只列出 `Vocal` 候选；生成仅由用户明确选择曲目并在确认后执行，
  不自动全库跑、不自动分类。

## 8. 风险与边界

- **外部工具/模型不在 v1vid 构建内**：命令缺失、模型未下载、OpenVINO 未部署、Windows/非 Linux
  环境时只能显示不可用；不得回退成静默“无歌词”或触发在线请求。
- **耗时与资源**：单曲推理可能数秒到数十秒，首次模型加载更久；批量逐首顺序处理，不并行
  多 worker（`serve` 单线程）；任务取消必须可及时终止子进程。
- **文字质量**：ASR 可能错字、漏字、空结果；界面/结果明确标注来源为本地生成，不冒充人工/在线
  歌词，不自动改写已有歌词。
- **日志/路径**：stderr 有界；错误信息不得无界泄露路径之外的数据；命令参数不解释 shell。
- **许可证/分发**：`lyrics-lrc-rs` 代码 MIT OR Apache-2.0 兼容，但不随 v1vid 分发模型/OpenVINO；
  SCNet/MUSDB18 训练数据残余风险需在用户自行准备模型时说明；后续若考虑打包外部二进制，
  需按该项目的 `THIRD_PARTY_NOTICES.md`/`licenses/` 重新审计。
- **CUE/虚拟引用**：首版明确跳过，不生成错误归属的 sidecar/缓存；后续单独设计 span 裁切与归属。
- **分类依赖**：本地补全只服务 `VocalClass::Vocal` 歌曲；未分类/`Unknown` 不会自动进入，
  需用户先使用现有分类工具。分类状态读取失败时按“未判定/不可生成”处理并报错，不默认放行。
  分类改判与 lyrics 查询互不影响：新生成受门禁限制，已有本地歌词仍按本地来源显示。
- **离线语义**：此工具是本地缺失歌词的预案，不改变在线歌词源优先级，也不改变纯音乐跳过在线
  请求的现有规则。
