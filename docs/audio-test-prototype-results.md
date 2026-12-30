# 音频测试与降采样：原型测试结果

对应[原型测试方案](audio-test-prototype-plan.md)。状态：**P0 数组级合成夹具 + 频谱原型**、
**P2 离线滤波/编码器原型台架**、**P3 只读逻辑层核心与收尾**、**P1 模型生成音频 pilot**、
**P1 本地曲库只读观察 pilot**、**P1 真实已知升频专辑复核**、**v2 断崖优先检测器重做**、
**A1 Rust 只读证据核心**、**A1 只读任务/IPC/CLI** 与 **A2 只读工具页** 已完成（P0 32 夹具 /
56 断言；P2 filter 33 + encoder 29 断言；P3 16 个常规单测 + 2 个 ignored 外部样本/长文件测试；
v2 7/7 断言；A1/A2 新增常规单测，`audio_test` 共 75 通过/6 ignored（含 WavPack/APE/TTA/SHN/PCM
变体/有损对照/DSD 只读位流/DSD-in-WavPack/并行任务/有损 quick 单遍/报告筛选/ID3v2 FLAC/
多声道 Opus downmix/高解析采样率扩展，见 §5.7–§5.8、§5.10、§5.12–§5.26），`a1_align.py` 7/7 合成
夹具并抽检 2 个授权真实文件 0 差异；A2 新增 4 个
UI 服务/视图测试，UI lib 491 通过 / 2 ignored，见 §5.9；P1 的 v1 结果为模型输出 1/3 假阳性、真实已知升频专辑 0/13，v2 结果见
§5.6；均未达校准放行门槛）；A2 真实显示环境验收、Windows 实机、正式有真值分层校准与替换故障
注入尚未完成。

## 1. P0 运行记录

- 日期：2026-12-27
- 平台：Linux x86_64
- Python 3.14.10，NumPy 2.5.5
- 种子：`20261227`
- 脚本：`scripts/audio_test_proto/generate_fixtures.py`、`scripts/audio_test_proto/analyze_proto.py`
- 输出：生成到 `/tmp/opencode/audio-test-proto`（不入库），分析报告写同目录 `report.json`
- 夹具：32 个，24-bit（其中 4 个 16-bit），单/双声道；除短文件夹具外为 4 s

覆盖：

- 相同 PCM 的两种处理历史（直接 96 kHz 与 48 kHz 往返）——PCM SHA-256 完全一致；
- 原生宽带 96/192 kHz（24/16-bit）对照；
- 44.1→88.2/96/192、48→96/192 理想重采样升频；
- 近奈奎斯特满带升频样本（44.1→96 与 48→96），另含线性插值非理想升频；
- 96 kHz 20 kHz 低通歧义对照（24/16-bit）；
- 30/35 kHz 高频：右声道单边、左右反相、10 ms 中段突发、5 ms 尾端突发、10 ms 首窗和接缝突发、1 s -80 dBFS 窄带（24/16-bit）；
- 静音、1 kHz 单音、六频点复音、20 Hz–40 kHz 扫频、宽带指数衰减、0.5 s 短升频文件；
- 零阶保持镜像；25–45 kHz 超声噪声整形。

分析结果：**56/56 条原型断言通过**。

| 观察 | 结果 |
|---|---|
| 相同 PCM 不同历史 | 证据完全一致；边界候选仅 `[44100]`，允许 48 kHz 目标 |
| 原生 96/192 宽带 | 无低采样率边界候选，目标为空 |
| 已知升频样本（理想） | 全部进入 `suspected_upsample`；44.1 与 48 边界通过 250 Hz 细带边缘估计区分，允许目标符合预期 |
| 单边/反相高频 | 逐声道短时否决层阻断 48 kHz 目标；反相样本分类为 `wideband` 但目标仍为空 |
| 10 ms 中段/首窗/接缝、5 ms 尾端突发 | 均被短时层否决 |
| 1 s -80 dBFS 30 kHz 窄带 | 24-bit 与 16-bit 均被短时层否决 |
| 16-bit 升频/低通对照 | 量化底噪未误阻断 48 kHz 目标；`oob` 约 -103 dBFS，低于当前 -90 dBFS 门限 |
| 满带 44.1/48 到 96 | 满带内容边缘分别被估为约 21.75/22.25 kHz；44.1 候选 `[44100]`、48 候选 `[48000]`，各自 48 kHz 目标在 `P(48)=22.8 kHz` 下允许 |
| 线性插值非理想升频 | 未进入可试目标（`wideband`、目标为空），未被镜像/残留漏放 |
| 静音/单音/复音/短文件 | 进入 `insufficient`，不允许目标 |
| 扫频/衰减 | 原生高频内容存在，目标为空 |
| 镜像 ZOH / 超声噪声 | 目标被带外能量阻断；未当作干净高解析 |

## 2. 当前原型的已知限制

- 合成集之外只有 3 组模型生成音频观察 pilot（§5），仍未校准真实音乐、母带低通、模拟转录、
  DSD 转 PCM 噪声整形，且 pilot 已出现假阳性和派生升频漏检；
- 4 s 夹具只有 4 个 1 s 时段，原型最少支持 2 个有效秒段；生产方案要求 8 个有充分激励的时段，
  当前稳定性参数只是原型级；
- 当前边界容差（约 ±2.2 kHz 过渡带）、-90 dBFS 带外门限和 250 Hz 细带仍属试验参数；
- 16-bit 只覆盖中等电平信号，尚未测极低电平/抖动/不同量化策略；
- 未验证真实解码路径（Symphonia 等）的严格原率读取；截断/坏 CRC/浮点/多声道等损坏容器夹具
  归入 P3 严格解码 harness；
- 未接入 daemon/UI/IPC，也未测真实文件身份、播放并发和替换/回滚故障注入。

## 3. P2：离线滤波与 FLAC 编码器台架

- 提交：`eb351ac`（P2 台架；长文件流式补测 `0d5df56`）
- 日期：2026-12-27
- 平台：Linux x86_64；Python 3.14.10，NumPy 2.5.5；`flac 1.5.0`/`metaflac 1.5.0`
- 脚本：`scripts/audio_test_proto/filter_bench.py`、`scripts/audio_test_proto/encoder_bench.py`
- 输出：`/tmp/opencode/audio-test-proto-p2/`（不入库）

### 3.1 滤波器台架（33/33 通过）

设计：Kaiser β=10.5 线性相位低通；2x 抽取用 1025 taps，4x 抽取用 2049 taps；通带边缘
`0.95 × (目标采样率 / 2)`，对称边界扩展，零相位对齐裁剪；输出帧数
`round(N_in × T / Fs)`（半帧向上）。

| 项目 | 六个允许组合实测 |
|---|---|
| 通带纹波/误差 | 0.00003 dB（限值 ≤ 0.05 dB） |
| 目标奈奎斯特起阻带衰减 | 109.80–109.87 dB（限值 ≥ 100 dB） |
| 帧数公式 | 各组合覆盖 0/1/2/3/4/5、factor±1、4096×factor±1 等长度，全部一致 |
| 常数首尾边界 | 最大误差 0（对称扩展，无新增淡入/淡出静音） |
| 左声道脉冲串扰 | 0（逐声道独立） |
| 尾端脉冲 | 未被丢弃（边缘能量保留） |
| 重复量化/抖动（24-bit） | 两次 SHA-256 完全一致；误差 RMS −144.52 dBFS |
| 过满幅（1.2） | 检出 clipped 样本并拒绝，不静默截幅 |

### 3.2 编码器/元数据台架（29/29 通过）

覆盖 96→48 kHz 24-bit 双声道 2 s 主流程和 6 个允许组合的编码/解码/帧数快速验证，外加 16-bit 路径：

| 项目 | 结果 |
|---|---|
| 源文件 | STREAMINFO + SEEKTABLE + VORBIS_COMMENT + PICTURE；多值 `ARTIST`、未知字段、中文标题均保留 |
| 标签/图片往返 | `metaflac` 导出标签逐字节一致；图片导出字节一致 |
| 技术块 | 目标重新生成 SEEKTABLE（180 字节/10 个 seekpoint），STREAMINFO 采样率/声道/位深/总帧数正确 |
| 无损与编码确定性 | `flac --verify` + 解码原始 PCM 逐字节一致；同输入重复编码 SHA-256 一致 |
| 大小与空间 | 2 s 源 FLAC 682,837 B → 48 kHz 目标 462,540 B，净省 220,297 B；按 D<S 与含安全余量空间判定允许 |
| 损坏拒绝 | 翻转音频字节、截断、篡改 STREAMINFO 采样率均被 `flac --test` 拒绝 |
| 策略阻断 | CUESHEET 块、APPLICATION 块、`REPLAYGAIN_*` 标签被 policy 阻断；源/目标普通元数据允许 |
| 六组合与 16-bit | 6 个允许组合全部编码/解码/帧数一致；16-bit 路径通过 |

### 3.3 长文件流式内存台架（真实 47 分钟 WavPack）

新增 `scripts/audio_test_proto/stream_bench.py`：`wvunpack -r -q -o -` 将原始 PCM 通过管道送入
2 s 分块、零相位等价滤波器；全程不把整轨 PCM/输出写入磁盘。父进程/子进程 RSS 通过
`/proc` 与 `getrusage` 采样，输出写入 SHA-256 并核对精确帧数。

- 输入（只读，前后 size/mtime 不变）：
  `/home/swordreforge/音乐/The Beatles/Abbey Road/The Beatles - Abbey Road.wv`
  1,911,082,898 B，192 kHz / 24-bit / 双声道，545,816,923 帧，2,842.80 s（47:22.8）；
  相邻 CUE 记录 17 轨（本次验证整文件连续流）。
- 解码子进程：`wvunpack 5.9.0` 峰值 RSS 8.34–8.35 MiB。

| 目标 | 输出帧数 | 耗时 | 实时倍率 | 父进程峰值 RSS | 子进程峰值 RSS | 削波样本 | 输出 SHA-256 前缀 |
|---|---:|---:|---:|---:|---:|---:|---|
| 192→96 kHz | 272,908,462 | 50.71 s | 0.0178 | 113.1 MiB | 8.34 MiB | 0 | `094b613917a3d804` |
| 192→48 kHz | 136,454,231 | 47.24 s | 0.0166 | 113.1 MiB | 8.35 MiB | 0 | `0b3ae2b53281f5b1` |

- 分块流式与离线单数组 `downsample_filtered` 的短信号对照：形状一致，最大绝对误差
  `3.89e-16`。
- 全文件按 25%/50%/75%/99% 采样父 RSS 约 60–115 MiB，没有随 47 分钟时长增长；
  113 MiB 峰值仅约为原始文件 1.9 GB 的 6%、解码后 3.27 GB PCM 的 3.5%。
- 8/8 断言通过（帧数、内存上限、只读未变、流式等价）。

限制：这是 Python/NumPy 原型与外部 `wvunpack` 的流式行为验证，不等同于 `v1vid-core` 原生
Rust 解码器的内存实测；CUE 17 个独立 span 的边界/逐轨分析留到 P3/主实现验证。

### 3.4 P2 已知限制与待决事项

- 滤波器是 Python/NumPy f64 FFT 卷积原型，不是最终生产编码链；只覆盖整数 2x/4x 抽取；
  长文件流式内存已用 47 分钟真实 WavPack 验证，但不同 CPU 路径逐字节确定性和生产级
  流式延迟/内存仍需在 Rust 实现中复测。
- FLAC 台架用外部 CLI 1.5.0 作为候选与 oracle，尚未选定 Rust 编码库/依赖，也未实现嵌入图片、
  未知区块顺序和 CUESHEET/ReplayGain 的生产级检查器；当前策略检查仅覆盖原型已测类型。
- 使用的是合成混合信号与合成压缩比，不能外推到用户曲库；黑盒文件系统空间/备份/COW 行为未测。
- 真实 WavPack 只读测试未修改音频、标签或 CUE；仍未触碰 DB、daemon、UI 或替换日志。

## 4. P3：只读逻辑层核心首版

- 提交：`a7ccb34`
- 日期：2026-12-28
- 位置：`crates/v1vid-core/src/audio_test/{mod,error,identity,strict,source,job}.rs`
- 测试夹具：新增 `crates/v1vid-core/tests/fixtures/audio_test/stereo_96k_24b.flac`（11,161 B，96 kHz、
  24-bit、双声道、9,600 帧）；16-bit/44.1 kHz 使用既有 `tag_test.flac`；WAV 在测试内临时生成。
- 生态决策（调研记录）：FLAC 读取复用项目已有的 Symphonia 0.6.1（MPL-2.0，已在依赖树/声明中）
  并加严格包装；WAV 自写窄范围 RIFF/PCM 解析器；不新增 `claxon`/`hound` 依赖；`flacenc 0.5.1`
  （Apache-2.0）留作 A3 编码候选。外部 `flac`/`metaflac` 仅是测试 oracle。

实现内容：

- **严格 FLAC 读取**：要求单个 FLAC 音轨、支持采样率白名单、单/双声道、16/24-bit；要求非零
  STREAMINFO MD5；`gapless=false`、`verify=true`；校验每个 packet 时间戳连续无缺口、总帧数等于
  声明值、最终 `verify_ok == Some(true)`；拒绝损坏/截断/缺 MD5/元数据超界/非 FLAC；元数据块
  先以有界扫描检查 32 MiB/4096 块上限并记录块类型。
- **严格 WAV 读取**：只接受 RIFF/WAVE PCM 或 `WAVE_FORMAT_EXTENSIBLE` PCM 16/24-bit 单/双声道；
  校验 fmt 参数（byte rate、block align、valid bits、支持采样率）、data 对齐/重复/截断、RIFF/chunk
  越界、chunk 数量上限；按块流式输出整数样本，支持按帧范围精确 seek。
- **CUE span**：WAV 直接按 sample frame seek；FLAC 暂按全文件顺序解码并只输出 span（同时保留
  全文件 MD5 校验），内存有界但延迟未优化。
- **文件身份/快照**：Unix `dev+ino+nlink`；Windows 用已有 `windows 0.62` 的
  `GetFileInformationByHandle` 取卷序列号+文件 ID；`OpenFile` 只读打开，校验 handle/path
  size/mtime/identity 变化，SHA-256 使用位置读取不扰动解码器 clone 的文件偏移。
- **源解析**：先拒绝失效引用；活跃引用经 `Track::media()` 使用 keeper 并保留引用来源；CUE
  `cue_span()` 转 span ms；拒绝根外/目录/缺失/相对路径/符号链接或 reparse component；暴露
  hardlink 数量供后续写策略判断。
- **有界任务 helper**：分块流式回调、取消检查、frame/chunk 上限、源帧数核对，以及 handle/path/
  SHA 未变校验。

首版测试结果（`cargo test -p v1vid-core --lib audio_test`）：**11/11 通过**。覆盖：

- WAV 16-bit 双声道流式、CUE ms span 精确帧切片、归一化；24-bit 符号扩展极值；
  `WAVE_FORMAT_EXTENSIBLE` 24-bit；拒绝浮点 WAV、多声道、错误 block align/byte rate/采样率、
  截断、未对齐 data、重复 data、非法 span；
- FLAC 16-bit mono 44.1 kHz 与 24-bit stereo 96 kHz 全量/分块解码、FLAC CUE span 与整文件切片
  比对；拒绝中间损坏、截断、零 MD5、超界 metadata、非音频容器；
- 源解析 physical/CUE/active reference/keeper；拒绝失效引用、根外、缺失、目录、相对路径、
  Unix 符号链接；识别 hardlink 计数；
- job 8 分块流式、取消、chunk/frame 限额、文件变化检测；Unix 身份/路径变化/符号链接/hardlink。

### 4.1 P3 收尾（`1b4c2ac`）

- 日期：2026-12-28
- 平台：Linux x86_64；Rust debug 测试构建；`flac 1.5.0` 仅作为临时测试夹具生成器
- 位置：`crates/v1vid-core/src/audio_test/{strict,source,tests}.rs`、
  `fuzz/fuzz_targets/audio_test.rs`、`scripts/audio_test_proto/{p3_bad_fixtures,p3_long_stress}.py`

**坏夹具与 fuzz 语料**

- `p3_bad_fixtures.py` 生成 25 个确定性坏夹具并写出 SHA-256 清单，覆盖坏音频字节/CRC、截断、
  零 MD5、超界 metadata 长度、超过 4096 个 metadata block、非法采样率/位深/声道、中途变采样率/
  声道（修复帧头 CRC8 后仍拒绝）、浮点/多声道/重复 data/未对齐/非法 WAVE_FORMAT_EXTENSIBLE
  GUID 与超大 fmt chunk。脚本也把 13 个精简种子写入 `fuzz/corpus/audio_test/`（约 128 KiB）。
- 新增 libFuzzer 目标 `audio_test`（同时走严格全量与 `SeekSpan` 路径），接入 `fuzz/Cargo.toml`、
  `scripts/fuzz.sh` 和 `fuzz/README.md`；`cargo check --manifest-path fuzz/Cargo.toml --bin
  audio_test --locked` 与 `--all-targets --locked` 通过。新增确定性测试回放全部 13 个语料种子。
  受“不执行 release 构建”的仓库约束，本轮没有运行产生 release/ASan 二进制的完整 libFuzzer
  campaign。
- 严格层加固：有界 metadata 扫描提前校验 STREAMINFO（采样率/声道/16 或 24-bit/非零声明帧数/
  非零 MD5/拒绝重复块），WAVE_FORMAT_EXTENSIBLE 校验 `cbSize` 边界与 PCM GUID 尾部；源解析在
  打开文件前拒绝单端或 `end <= start` 的 CUE span（不再回退整轨），连续两个 span 不串音，
  硬链接计数仍可见。

**FLAC CUE span seek**

- 新增 `FlacSpanMode`：默认 `FullFile` 保持全文件顺序解码、声明帧数核对和 STREAMINFO MD5 校验；
  显式 `SeekSpan` 按 span 起点 seek 并在 span 末尾提前停止，仍校验帧头/帧 CRC、时间戳连续与
  精确 span 帧数，但**不校验整文件 MD5，也不检查 span 之外的损坏**。
- 测试用尾部损坏夹具验证：默认全文件模式拒绝；`SeekSpan` 读取 44–50 ms span 成功且与正常
  整文件切片逐样本一致，说明确实未读取尾部；无 span 时 `SeekSpan` 返回 `spec_mismatch`。
- 默认 API 不改变严格语义；产品若使用快速 span，需要明确接受该权衡或先用全量任务校验文件。

**长文件严格原生解码与取消压力**

- 脚本：`p3_long_stress.py`；忽略测试：`audio_test::tests::long_file_flac_stream_cancel_stress`
- 输入：10 分钟 44.1 kHz / 16-bit / 双声道 FLAC，26,460,000 帧，47,216,648 B，
  SHA-256 `d892bb083fc9ca56b48ea98b07c8bb8ba17666ae4f4f2fa5d28fa80daee8674b`，固定种子 20261228；
  生成到 `/tmp/opencode/audio-test-proto-p3/`（不入库）。
- 结果（debug 测试）：全量严格流式解码 8.235 s，6,460 个回调块，进程 `VmHWM` 仅增长
  6,104 KiB（约 6.0 MiB）；90% 处 500 ms `SeekSpan` 输出 22,050 帧仅 6 ms；取消标志在
  25 ms 后触发，检测到 `cancelled` 延迟 1 ms；源文件前后 SHA/身份未变。
- 压力测试断言：内存增长 ≤ 128 MiB、span 耗时小于全量、取消延迟 < 2 s、帧数与源文件校验一致。
  该测试默认 ignored，需要 `V1VID_AUDIO_TEST_LONG_FLAC` 或脚本运行。

P3 剩余事项：

1. Windows 实机运行上述测试与卷/文件 ID、共享冲突、reparse point 行为（当前仅完成 GNU 目标
   交叉 `cargo check`）；
2. 正式 P1 需要带可核实来源/真值的大规模授权样本集（独立已知升频正例、原生高解析分层与
   留出集）；当前 3 组模型输出与 40 组本地曲库仅作观察 pilot，未达校准放行；
3. 可选在允许 release/fuzz 构建后运行 `audio_test` libFuzzer campaign；随后进入 P4 替换/回滚
   故障注入。

## 5. P1：只读观察 pilot（未达放行）

- 提交：`bf002cd`
- 日期：2026-12-28
- 平台：Linux x86_64；Python 3.14.10，NumPy 2.5.5；外部 `flac`/`metaflac` 1.5.0 仅作解码与规格
  检查 oracle
- 用户授权范围：ACE-Music-V1-Flash `outputs/artifacts/` 下的本地模型生成音频，只读；未读取或
  改写用户曲库，没有复制音频到本仓库，报告只记录文件名/哈希/聚合结果
- 脚本与清单：`scripts/audio_test_proto/p1_pilot.py`、`p1_artifacts_manifest.json`
- 输出：`/tmp/opencode/audio-test-proto-p1/report.json`（不入库）
- 输入：9 个 FLAC，全部 48 kHz / 24-bit / 双声道，共 18,898,560 帧（约 393.7 s）；按来源分成
  **3 个独立模型输出组**：
  - `vocal-short`：A/B/C/D 四个解码器/精度变体，同一模型输出，只能算一个观测；
  - `vocal-long`：B/C 两个变体加两个 1.9 s（96.3–98.2 s）片段，仍算一个观测；
  - `audiocpp-vocal-short`：与 short 参考不相关（波形相关约 0.05），单独一个观测。
- 来源核查：`vocal-short` 四变体波形相关 0.99956–0.99961，SNR 30.5–31.1 dB；`vocal-long` B/C 相关
  0.9978、SNR 23.6 dB；片段与对应长文件逐字节位置匹配（96.3 s）。原文件前后 size/mtime/SHA-256
  全部不变；P3 严格读取 ignored 测试 `p1_real_samples_strict_read`（Symphonia 全文件 MD5）
  对 9 个文件共 18,898,560 帧全部通过，debug 耗时约 8.20 s。

### 5.1 冻结的 P0 原型直接结果（未调阈值）

| 独立组 | 文件数 | 结果 | 观测 |
|---|---:|---|---|
| `vocal-short` | 4 | `suspected_upsample`（假阳性） | 两声道边缘均约 20.0 kHz，64.4–65.4 dB 跌落；相容源 `[44100]`；无允许目标；四变体分类一致 |
| `vocal-long` | 4 | `wideband`（真阴性） | 完整文件边缘约 18.25 kHz，片段约 18.5/18.25 kHz；无相容源、无目标 |
| `audiocpp-vocal-short` | 1 | `wideband`（真阴性） | 左右边缘约 19.25/18.50 kHz；无相容源、无目标 |

- 组级：3 个独立组中 1 个假阳性、2 个真阴性、0 个证据不足；假阳性率 1/3（33.3%，Wilson 95%
  CI 6.15%–79.23%）；文件级 4/9 被判 `suspected_upsample`；同组变体分类全部一致。
- 所有直接文件均无可试目标。`vocal-short` 是模型直接输出的 48 kHz 文件，约 20 kHz 带宽来自模型/
  解码器内容形态，不应据此断言存在 44.1→48 kHz 文件级重采样；这正是 R01“自然/处理低通被误报”
  的原型级反例。
- `vocal-long` 与 `audiocpp-vocal-short` 的 48 kHz 内容以自然滚降结束，当前边缘估计（18.25–
  19.25 kHz）离 44.1 kHz 边界 22.05 kHz 超过 2.2 kHz 容差，因此未命中候选。

### 5.2 内存中派生的已知 48→96 kHz 对照（非独立样本）

从两个 30 s 短文件在内存中做理想 FFT 48→96 kHz 升频（不写盘；复用原组，不计独立来源）：

| 派生项 | 结果 | 观测 |
|---|---|---|
| `vocal-short-A` → 96 kHz | `suspected_upsample` | 相容源仍为 `[44100]`（不是期望的 48000），边缘 20.0 kHz；目标 48000 因左声道 `oob=-89.993 dBFS` 略高于 -90 dBFS 门限被否决，无允许目标 |
| `audiocpp-vocal-short` → 96 kHz | `wideband` | 边缘 19.25/18.50 kHz，未识别出 48 kHz 升频；目标 48000 未进入分类，无允许目标 |

派生对照中“任意疑似”1/2、命中期望源率 0/2、允许目标 0/2；没有产生不安全的可试目标，但说明当前
原型对真实复杂内容上的已知升频召回和源率识别都未校准。

### 5.3 放行结论与剩余门槛

- **P1 校准放行未通过**；本轮未调整任何 P0 参数，`analyze_proto.py` 保持冻结，阈值仍只是原型值。
- 正式门槛不足：只有 3 个独立录音组（远少于 20–50 个 pilot 目标及风险文档建议的独立样本量）；
  全部直接文件只有 48 kHz/24-bit；没有独立已知升频正例、88.2/96/176.4/192 kHz 原生高解析、
  老母带/模拟转录/有损后升频/DSD 转 PCM 等分层，也没有留出集。
- 结论：保持只读观测和“证据不足/原型校准未通过”限制，不启用生产「疑似升频」分类，不开放
  目标联动或试算。后续需在更大授权样本集上按来源分组重跑 P0/P1，并先调阈值再冻结再跑留出集。

### 5.4 本地 `~/音乐` 曲库只读观察 pilot（匿名）

- 提交：`f77f57c`
- 用户授权：从 `~/音乐` 只读查找样本；未修改、移动或写入任何音频、标签或数据库
- 位置：`scripts/audio_test_proto/p1_library_pilot.py`；输出
  `/tmp/opencode/audio-test-proto-p1-library/report.json`（不入库，仅匿名 ID/哈希/聚合；
  不写文件名或完整路径）
- 选择规则：扫描 1,803 个 FLAC/WAV 头部，1,229 个文件（266 个父目录组）满足支持规格、
  60–360 s 且 ≤18,000,000 帧；按相对路径 SHA-256 确定性排序，每个父目录最多取 1 个文件，
  分为 10 个采样率/位深/容器层，共选 40 个独立目录组（35 FLAC + 5 WAV）：

| 层 | 配额/选中 | 结果 |
|---|---:|---|
| FLAC 192 kHz/24-bit | 1/1 | 1 `insufficient` |
| FLAC 88.2 kHz/24-bit | 4/4 | 4 `wideband` |
| FLAC 96 kHz/24-bit | 8/8 | 7 `wideband` + 1 `insufficient` |
| FLAC 48 kHz/24-bit | 8/8 | 8 `wideband` |
| FLAC 48 kHz/16-bit | 4/4 | 4 `wideband` |
| FLAC 44.1 kHz/24-bit | 4/4 | 4 `wideband` |
| FLAC 44.1 kHz/16-bit | 6/6 | 6 `wideband` |
| WAV 96 kHz/24-bit | 2/2 | 1 `wideband` + 1 `insufficient` |
| WAV 48 kHz/24-bit | 1/1 | 1 `wideband` |
| WAV 44.1 kHz/16-bit | 2/2 | 2 `wideband` |

- 选择/解码失败：`flac_48000_24` 层有 1 个候选外部 `flac` 解码报错（曲库原文件损坏或读错误，
  未修改），跳过并由下一个确定性候选补足；未进入统计。
- 冻结 P0 结果：40 组中 **37 `wideband`、3 `insufficient`、0 `suspected_upsample`、
  0 `bandlimited`、0 允许目标**；疑似率 0/40（Wilson 95% CI 0–8.76%）。3 个 `insufficient`
  样本有效秒数 73–139 s，但宽带激励比例仅 0.0625–0.0938（低于 0.10 门限），未给出边缘或目标。
- 严格读取：对同一 40 个选中文件运行 `p1_real_samples_strict_read`（Symphonia 全文件 MD5
  与 WAV 原率读取）全部通过，共 429,009,545 帧，debug 耗时约 148.80 s；原文件前后 size/mtime/
  SHA-256 全部不变。
- 限制：本地曲库没有可核实的原始来源/标签，也没有已知升频正例、独立真值或留出集，按风险规则
  只能进入观察集；零疑似只说明这批样本在冻结原型下未命中，不能证明曲库无升频或软件无误报，
  也不能据此调参或放行生产分类。结合 §5.1 模型输出假阳性与 §5.2 派生升频漏检，**P1 正式校准
  仍未通过**，生产疑似分类与目标联动保持关闭。

### 5.5 真实已知升频正例：用户提供 192 kHz/24-bit 专辑

- 提交：`a8e829b`（清单 `scripts/audio_test_proto/p1_known_upsample_manifest.json`）
- 输入：用户提供的真实商业专辑压缩包（非生成音频）；压缩包 SHA-256
  `b0b1241fb58ec2e5c1cbbdd4b5564fced9cd093cf11aa460fac231577fe6b371`，只解压到
  `/tmp/opencode/audio-test-proto-p1-known/` 分析，未提交或写入曲库
- 内容：13 首，全部 192 kHz / 24-bit / 双声道 FLAC，共 649,918,472 帧（约 56.4 分钟）、
  2,084,349,828 B；按保守分组全部视为 1 个发行/转码簇（`cluster=faye-wong-gift-album-192k`），
  仍保留 13 行逐轨诊断
- 完整性与只读：外部 `flac -d` 完整解码 13 首并通过；代表性标题曲另经 P3 严格读取
  （Symphonia 全文件 MD5）46,901,316 帧通过（debug 14.83 s）；原压缩包/解压文件前后哈希与
  size/mtime 未变
- **冻结 P0 结果（未调阈值）**：13 首全部未判为 `suspected_upsample`——**10 首 `wideband`、
  3 首 `insufficient`、0 首 `bandlimited`、0 个允许目标**；已知正例召回 **0/13 轨（发行簇 0/1）**。
  - 3 首 `insufficient`（含标题曲）宽带激励比例 0.0443–0.0938，低于 0.10 门限；
  - 10 首 `wideband` 估计边缘在约 13.75–23.5 kHz，均未命中候选低采样率边界（含 ±2.2 kHz 容差）；
  - 说明当前原型“参考带 -20 dB 边缘 + 0.10 宽带激励”等形态假设无法识别该真实已知升频样本，
    不是简单调一个阈值能解决；需要针对重采样残留/高频噪声结构/镜像等重新设计特征，并在独立
    标注样本与留出集上验证。
- 该结果把 P1 的问题从“本地曲库缺少正例”进一步确认到算法召回本身：模型生成 48 kHz 直接输出
  有 1/3 假阳性、同源派生 48→96 升频 0/2 命中、真实确认升频专辑 0/13 检出。**P1 校准放行
  仍未通过，生产疑似分类/目标联动保持关闭**；本轮继续未调整任何 P0 参数。

### 5.6 重做：断崖优先检测器 v2（`d956c69`）

按“高频是否真实不看有没有、要看断崖”的判据重做检测核心，新增
`scripts/audio_test_proto/analyze_v2.py`，P1 脚本默认使用 v2（`--analyzer v1` 可复现旧结果）。

**判定不再基于“有无超声能量”**

- 全曲活跃窗平均功率谱，100 Hz 分箱；断崖用中位数窗口（避免窄固定尖峰伪装成断崖）扫描
  10 kHz–80 kHz，两尺度比较：下降 ≥15 dB、平均斜率 ≥120 dB/oct，且断崖上方 90 分位相对
  断崖下电平回落 ≥6 dB；标准源率候选须落在该源率奈奎斯特的 80%–103%。
  `<=48 kHz` 文件上的断崖判为 `bandlimited`（不冒充 Hi-Res 升频）；目标/试算继续全部关闭。
- 独立检测镜像（标准源率附近的折返相关 ≥0.90）和固定转换尖峰（≥88.2 kHz 文件的 fs/4 与
  3fs/8，两峰各自突出 ≥5 dB），原因码分开记录；不再以“有超声 = 真”或“无超声 = 假”判定。
- 活跃时长 <2 s 或宽带激励 <0.03 才判 `insufficient`。

**确定性 bench（`cliff_v2_bench.py`）：7/7 通过**

- 全带噪波无断崖 → `wideband`；理想 48→96 kHz 升频在约 24 kHz 检出错峰/断崖，候选源率含
  48000；48 kHz 文件上的 20 kHz 断崖 → `bandlimited`；固定 48/72 kHz 尖峰 → `suspected_upsample`
  且 `fixed_tones.present`、无断崖；线性插值升频 → 镜像相关约 0.998、候选 48000；静音和 0.5 s
  短文件 → `insufficient`。

**在已有授权数据上复测 v2**

| 数据 | v1 结果 | v2 结果 |
|---|---|---|
| 模型生成 3 个直接 48 kHz 组 | 1/3 假阳性 | **3/3 真阴性**（0 假阳性）；文件级 7 `bandlimited` + 2 短片段 `insufficient` |
| 模型 48→96 kHz 派生 2 项 | 0/2 命中期望源率 | **2/2 `suspected_upsample`**，候选源率 `[44100,48000]` 含期望 48000 |
| 真实已知升频 192 kHz 专辑 13 首（1 发行簇） | 0/13 检出 | **13/13 `suspected_upsample`** |
| `~/音乐` 40 组匿名观察 | 37 wideband + 3 insufficient | 37 `wideband` + 3 `bandlimited`（其中 96 kHz 两文件约 46.05 kHz 断崖、48 kHz 一文件约 22.05 kHz 断崖）；0 疑似、0 目标 |

**关键发现：已知升频专辑本身并不呈现单一陡峭断崖**

- v2 对 13 首的 `cliffs` 全部为空（没有达到 15 dB/120 dB/oct 的主谱断崖）；它们被检出是因为
  每首都存在约 **48 kHz 与 72 kHz 的固定转换尖峰**（如标题曲两声道约 +14/+13 dB），与
  `analyze_v2` 单独记录的固定尖峰特征一致；这属于加工链/转换杂音，不是“超声能量多”。
- 因此 v2 的 13/13 是“加工链痕迹判定”，不是“断崖判定”；如果只允许断崖证据，这份专辑仍会
  漏检。该结果说明“有无超声”确实不能当判据，但也要接受：并非所有真实升频样本都留下单一断崖；
  需要断崖、镜像、固定尖峰/加工链、V1 的能量/边缘证据分开输出，不能互相冒充。
- v2 结果仍**未达正式校准放行**：只有 1 个已知正例发行簇和 3 个模型负例簇，无独立原生高解析
  阴性/留出集；固定尖峰阈值需要更多设备/专辑误报测试；断崖本身无法区分母带低通与升频。
  生产「疑似升频」分类、目标联动与试算继续保持关闭。

### 5.7 A1 Rust 只读证据核心（`c41f36c`）

在 `crates/v1vid-core/src/audio_test/` 新增纯 Rust 证据计算：

- `spectrum.rs`：基于 `realfft` 与 `StrictReader` 的两遍有界流式计算。第一遍只记录逐声道窗口
  最大 RMS，第二遍按全局活跃阈值累计 Hann 窗单边功率谱；内存与文件长度无关，块间检查取消和
  `StreamLimits`，两遍都核对帧数。短于一窗的流与 Python `active_spectrum` 一样只补零一窗；
  无活跃窗时回退 `1e-30` 谱并报告 0 活跃时长。
- `evidence.rs`：输出拆分后的 `EvidenceReport`/`ChannelEvidence`：`BandLimitCliff`（含
  `source_rate_candidates` 与 `non_standard`）、`MirrorImage`、`FixedConversionTones`、
  `UltrasonicContent`（>24 kHz 绝对/相对能量与线性平坦度）、`InsufficientReason`
  （活跃时长/激励不足）。**不输出** `suspected_upsample` 生产分类或 `allowed_targets`。
  `analyze_file`/`analyze_source` 支持 FLAC/WAV/CUE span，在两遍前后及重开时核对文件
  快照/身份/路径；不写数据库、配置或音频。
- 验证：`audio_test` 22 个常规单测通过（新增 6 个覆盖全带无断崖、48→96 断崖、线性插值镜像、
  48/72 kHz 固定尖峰、静音/短流/零补窗、取消/限额/CUE span/文件不变/`analyze_source`），4 个
  ignored 测试包含新的长文件/对齐入口。`a1_align.py` 对 7 个确定性合成夹具与 Python v2 的
  逐声道 max RMS、活跃时长、激励、断崖、镜像、固定尖峰、>24 kHz 能量按容差全部一致（7/7）；
  另抽检用户授权的 48 kHz 模型输出与真实已知升频专辑标题曲（192 kHz，46,901,316 帧）各 1 个，
  均 0 差异（不记录文件名/路径）。10 分钟 44.1 kHz/16-bit 双声道 FLAC（26,460,000 帧）全曲
  分析约 16.4 s，VmHWM 增约 3.2 MiB；分析中触发取消后返回 `Cancelled`（取消延迟 <1 ms 量级），
  源 SHA-256 不变。`cargo fmt --all --check`、workspace clippy `-D warnings`、`cargo test
  -p v1vid-core`（651 通过 / 14 ignored）通过。
- 边界：Python `analyze_v2.py` 仍保留旧 pilot 对照字段；生产分类/目标/试算继续关闭，尚未接
  daemon/IPC/CLI/UI（A1 剩余步骤）或 A2 页；Windows 实机、正式校准/留出集和 P4 仍未完成。
  A1 对齐只证明实现一致，不构成校准放行。

### 5.8 A1 只读任务、IPC 与 CLI（`02400d9`）

- **任务**：新增 `audio_test/task.rs` 的 `AudioTestJob` 单 worker。`library.audio_test.analyze`
  接受 `{scope, mode, paths}`：`scope` 为 `paths`（显式逻辑路径，去重）、`high_rate`（库中声明
  >48 kHz）或 `library`（全部行）；`mode` 当前仅 `full`（整文件/span 全曲复核）。逐项记录
  `ok` 或错误码/消息（如 `not_found`、`unsupported_container`），损坏/不支持单项不阻断其他行；
  同一 `(media_path, span_ms)` 在一次任务内复用结果；不写 DB/配置/音频。`EvidenceReport` 新增
  `container` 与 `bits_per_sample` 字段。
- **报告**：同时只保留 1 份完成报告；新任务启动立即清空旧报告并更换 `job_id`，旧
  `job_id`/`report_id` 均被拒绝。报告含 `report_id / library_revision / algorithm_version /
  mode / read_only / calibrated=false / complete / created_at / total / analyzed / errors` 与
  逐项 `AudioTestEntry`；`result` 校验 `cursor` 与 `limit`（1..=50）并返回 `next_cursor`，
  `detail` 查单条。无 `allowed_targets`、无生产分类字段。`cancel {job_id}` 绑定当前任务。
- **接入**：`engine/handlers/audio_test.rs` 注册 `library.audio_test.{analyze,status,result,
  detail,cancel}`；`api` 增加 DTO 与类型化客户端函数；`ctl audio-test {analyze,status,result,
  detail,cancel}` 支持 `--high-rate`、`--all`、显式路径、`--report-id/--cursor/--limit`。
  与扫描/响度/分类/整理/元数据/瘦身/引用变更及根/封面配置变更双向互斥；只读分析可与播放
  共存；播放/队列写入不受只读任务阻断。
- **验证**：新增 job 测试覆盖显式路径去重、缺失/不支持项隔离、`high_rate`/`library` 范围、
  分页游标/限额/报告与 `job_id` 失效、错误载荷；`cargo test -p v1vid-core` 652 通过 / 14
  ignored，`audio_test` 23 通过 / 4 ignored；workspace clippy `-D warnings`、`cargo fmt --all
  --check` 通过。另用临时 XDG 目录启动 debug daemon 做端到端 CLI 检查：扫描 2 个合成 WAV 后，
  `audio-test analyze <96k 路径>` 得到 1 条 ok；`--high-rate` 仅选 96k；`result`/`detail` 分页
  正常；`--limit 99` 被拒绝；有效 + 不存在路径得到 ok=1/err=1（`not_found`）；源 WAV 与
  `config.json` SHA-256 前后一致，随后 `ctl quit` 结束 daemon。未在文档或仓库写入合成音频。
- **边界**：只读、无 A2 UI、无 quick/抽样模式、无生产分类/目标/试算/替换；校准仍未放行；
  Windows 实机与正式分层校准/留出集未完成。

### 5.9 A2 基础只读工具页、频谱曲线图与范围选择（`714d1df`、`99a9a8d`、`3b6076f`）

- **UI 状态与服务**：新增 `v1vid-ui` `app/services/audio_test.rs` 与
  `app/view/tools/audio_test.rs`，`ToolsTab` 增加第五页签 `AudioTest`（“音频测试”）。进入页签只读取
  `library.audio_test.status`，不自动开工；状态轮询 250 ms（状态读取错误 3 s 重试），启动/取消期间
  丢弃过期状态回复，报告分页请求丢弃旧 `report_id` 的迟到页面。`form_revision` 纳入全部音频测试
  状态/页面摘要/逐项证据字段，避免缓存页不刷新。
- **交互与展示**：按钮仅提供 `检查当前曲目`（需要播放曲目）、`检查高采样率 (>48 kHz)`、
  `检查全部曲库`（均为 `full` 只读模式），运行中按 `job_id` 取消；报告每页 50 条并支持上一页/
  下一页与刷新状态。每项显示状态/错误码、标称/观测容器/采样率/位深/声道/帧数、引用/CUE 边界、
  `复制路径`，以及逐声道文本证据：断崖及源率候选、镜像相关/衰减、48/72 kHz 类固定尖峰、
  >24 kHz 绝对/相对能量与平坦度、证据不足原因；`选择文件…` 提供默认仅高采样率（可切换）、
  搜索与复选框的多路径选择（列表上限 50 行、可清空，`检查所选文件` 提交 `scope=paths` 与选中
  逻辑路径），`专辑范围…` 提供可搜索的专辑复选列表（按 `wall_groups` 合并所选专辑曲目路径后
  提交 `scope=paths`）；每个声道附加 256 点线性峰值保持
  `spectrum_curve_dbfs`（0–Nyquist，dBFS，仅用于展示，不参与判定），选中条目在只读 canvas 图中
  绘制曲线、0–Nyquist 频率网格、-140–0 dBFS 轴、断崖/固定尖峰竖线及左/右/叠加切换；报告头显示
  只读、`calibrated=false`、算法版本、曲库版本、当前页证据计数和曲库变更过期警告。无目标、试算、
  替换、删除或写入控件；旧 daemon `unknown method` 在页签内显示不支持提示。
- **验证**：视图测试覆盖加载/运行/取消/分页/旧 daemon/未校准/过期/错误与证据文本；服务测试覆盖
  旧报告页面拒绝、旧 daemon 降级以及启动后丢弃过期状态回复。`cargo test -p v1vid-ui` lib 489
  通过 / 2 ignored（另有 37 个 headless 测试通过），workspace clippy `-D warnings` 与
  `cargo fmt --all --check` 通过；`audio_test` 仍 23 通过 / 4 ignored。未做真实显示环境交互/截图验证。
- **边界**：当前为**文字证据 + 256 点频谱曲线 + 多路径/专辑范围基础页**；quick/抽样模式
  尚未实现，未做真实显示环境截图/交互验收；仍无 `allowed_targets`/试算/写入/替换、无生产分类；
  校准未放行；Windows 实机待测。

### 5.10 A2 快速抽检模式（`0774a55`）

- **抽样规则**：`AudioTestMode::Quick` 按全曲/span 时长规划最多 12 段 × 4 s（`QUICK_SEGMENT_MS=4000`,
  `QUICK_MAX_SEGMENTS=12`），首尾包含，均匀分布；短于/等于 48 s 的重叠/相接区间合并为一个范围，
  长于 48 s 时保持 12 个非重叠窗口。每段相对原 track/span 起点记录实际区间。
- **流式计算**：每个采样区间以绝对媒体时间 span 打开 `StrictReader`（FLAC 用
  `FlacSpanMode::SeekSpan` 并提前停止，不校验全文件 MD5；WAV 直接 seek），两遍分别累计全局最大
  窗 RMS 与按活跃窗数加权合并的 PSD；段间核对文件快照/身份/路径，支持取消与 `StreamLimits`。
  `EvidenceReport` 新增 `coverage: Option<SampledCoverage>`（仅 quick 有）：`source_ms`、
  `sampled_ms`、`analyzed_frames`、`coverage_fraction`、`sampled_segments`、`effective_seconds`、
  `silence_fraction`、`ranges`；quick 报告 `complete=false`。
- **UI/CLI**：第五页签增加 `模式：全曲复核 / 快速抽检` 切换；quick 报告头显示“仅抽样区间 / FLAC
  不校验全文件 MD5 / 完整复核请切全曲”的警告；逐项证据首行显示采样段数、覆盖秒/总秒、帧覆盖率、
  有效秒、静音占比和实际区间。`ctl audio-test analyze ... --quick` 或 `--mode quick` 已支持。
- **验证**：新增范围规划测试（短/10 s/48 s/60 s）、50 s WAV quick 集成测试（12 段、采样覆盖
  约 0.96、区间首尾、span 限界、源 SHA 不变）、job quick 测试（`mode=quick`、
  `complete=false`、coverage）、UI quick 覆盖/警告构建测试和 CLI `--quick/--mode` 解析测试；
  `audio_test` 25 通过 / 4 ignored，UI lib 490 通过 / 2 ignored，CLI 单测通过；`a1_align.py`
  7/7 仍通过；workspace clippy/fmt 通过。
- **边界**：quick 结果是部分覆盖观测，不替代全曲复核；FLAC quick 不做全文件 MD5/区间外完整性
  校验；仍无招标/试算/写入/生产分类；真实显示环境、校准和 Windows 实机未做。

### 5.11 测试反馈修正：不支持格式改为跳过、刷新曲库版本（`bda289b`）

截图实测反馈中，真实曲库的 WavPack/CUE 等首版不支持格式被计为 `errors` 并显示红色
`unsupported_container`。现新增 `AudioTestEntryStatus::Skipped` 与状态/报告 `skipped` 计数：
`unsupported_container/codec/sample_format/sample_rate` 归为跳过，不再算错误；UI 显示“跳过”及
中文“跳过原因”（首版仅支持原生 FLAC / 整数 PCM WAV 等），报告/进度按成功/跳过/错误分列。
进入音频测试页签及任务结束时刷新 `library` 快照，减少截图中的 `曲库已变化 (845 → 841)` 误报
（真正发生变更时仍显示过期警告）。现有 25 core `audio_test` 与 490 UI lib 测试继续通过；无目标、
试算或写入变更。

### 5.12 格式扩展：WavPack + CUE span 严格只读（2026-12-28）

- 位置：`crates/v1vid-core/src/audio_test/wavpack.rs`、`strict.rs`、`mod.rs`、`tests.rs`；
  `crates/v1vid-ui/src/app/view/tools/audio_test.rs`；`scripts/audio_test_proto/{p3_bad_fixtures,p3_long_stress}.py`；
  `fuzz/corpus/audio_test/`；测试夹具 `crates/v1vid-core/tests/fixtures/audio_test/stereo_96k_24b.wv`
  （31,832 B，96 kHz/24-bit/双声道，WavPack 5.9.0 从既有 FLAC 转换，外部编码器只作夹具生成）。
- **严格范围**：WavPack 无损 16/24-bit、单/双声道、受支持采样率（22.05/24/32/44.1/48/88.2/96/
  176.4/192 kHz，含受支持 custom 0x27 采样率）；只走 `oxideav-wavpack` 块层，不复用播放
  `decode::Reader` 或整文件 `StreamIndex`。逐块扫描 32-byte 块头，不映射整文件、不整文件载入；
  最多 1,000,000 块、32 MiB/块、1,048,576 帧/块，单块解码后即释放。`ContainerKind::WavPack`
  （JSON `wavpack`）与 `CodecKind::WavPackInteger`。
- **容器与完整性**：音频块块号必须从 0 连续、帧数累计一致；首块声明的 `total_samples`（已知时）
  必须等于块帧数之和；中途拒绝采样格式/采样率/版本变化；跳过 metadata-only 块（真实 WavPack
  专辑尾部 MD5/标签块存在）；尾随仅接受边界自洽的 APEv2（含可选 ID3v1）或 128 B ID3v1，
  截断/尾随垃圾拒绝。拒绝 hybrid/lossy、low-latency、浮点、int32/32-bit、非整字节位深、
  多声道分组及 DSD-in-WavPack（`0x0e`），并解析首块 MD5/channel-info 元数据以拒绝畸形数据。
  全曲模式顺序解码全部块并用 `decode_samples_muted` 的块 CRC 门控（CRC 失败即 `bad_checksum`，
  不静音继续），校验 `decoded_frames == total_frames` 与精确输出帧数；WavPack 可选 MD5 仅做
  元数据合法性解析、不作为强制校验（块 CRC 是强制校验）。
- **Span/quick**：沿用 `FlacSpanMode`。`FullFile` 全文件解码/全块 CRC 后只输出 CUE span；
  `SeekSpan` 按帧号定位并只解码覆盖 span 的块，在 span 结束处停止，校验覆盖块 CRC、精确 span
  帧数及相邻 CUE 轨不串音，但不检查 span 外块。WAV 仍直接 seek；quick 模式对 FLAC/WavPack
  使用 `SeekSpan`，WAV/全曲默认不变。CUE 任务缓存键仍为 `(media_path, span)`。
- **验证（oracle 与夹具）**：外部 `wvunpack 5.9.0 --raw` 仅作测试 oracle，与严格解码的原始
  PCM SHA-256 对齐：`fuzz/corpus/wavpack/tone.wv`（16-bit 48 kHz 双声道 19,200 帧）为
  `78f1f3cf…ef90`，`stereo_96k_24b.wv`（24-bit 96 kHz 双声道 9,600 帧）为 `342e76aa…f5a5`。
  新常规单测 5 个：16/24-bit probe/流式/span 全模式与逐样本一致、CUE 相邻轨隔离与拼接还原、
  损坏/截断/尾块损坏 SeekSpan 绕过/尾随垃圾/超大块/帧数不符/hybrid/float/int32/多声道/
  low-shift/非法采样率拒绝、quick 覆盖与 tail-corrupt 行为、WavPack CUE 任务端到端；
  `audio_test` 共 **30 通过 / 6 ignored**，UI lib 音频测试 4 通过（全量 490 通过/2 ignored）。
  `p3_bad_fixtures.py` 现生成 36 个确定性夹具（新增 WavPack valid/corrupt/truncated/hybrid/
  float/int32/multichannel/bad-rate/huge-block/trailing-garbage），fuzz 语料更新为 19 个种子
  （约 215 KiB）；`fuzz_corpus_audio_test_is_handled_without_panics` 回放通过。
- **真实曲库只读冒烟**：2 个本地既有 WavPack 专辑（约 1.0 GB / 1.9 GB，24-bit 双声道 88.2/
  96 kHz，分别 6,112 / 11,373 块，含 metadata-only 尾块与大于 100 KB 的 APEv2 尾标签），
  以 `V1VID_AUDIO_TEST_REAL_LIST` 本地路径列表运行 ignored `p1_real_wavpack_span_smoke`：
  块头扫描 + 60–61 s 处 1 s `SeekSpan` 通过，共 3.73 s，源文件 SHA 前后不变；未在文档/仓库
  记录真实路径，未运行两文件全曲解码（按本地 debug 吞吐估算约 7 分钟）或 UI 截图复测。
- **长文件压力/取消**：`p3_long_stress.py --format wavpack` 生成 10 分钟 44.1 kHz/16-bit 双声道
  WavPack（26,460,000 帧、51,678,406 B、SHA-256 `e696e153…acd4`，固定种子 20261228，
  `wavpack 5.9.0`）；ignored `long_file_wavpack_stream_cancel_stress` debug 全量流式 14.102 s、
  2,400 块回调、`VmHWM` 仅增 3,192 KiB；90% 处 500 ms `SeekSpan` 22,050 帧 11 ms，取消延迟
  4 ms，源文件 SHA 不变；断言内存增长 ≤128 MiB、span 快于全量、取消 <2 s。
- **UI/文案**：跳过原因改为“当前支持原生 FLAC / 整数 PCM WAV / 无损整数 WavPack”；quick
  警告区分“FLAC 不校验全文件 MD5，WavPack 仅校验覆盖块 CRC”。无真实显示环境交互/截图复测。
- **边界**：本扩展不改变 A3–A5、生产分类、目标授权、试算/替换/写入、DB 配置或播放
  `decode::Reader`/`player.spectrum`/`slim`；不支持格式仍为 `skipped`；P1 校准门槛继续关闭。
  未支持：WavPack hybrid+`.wvc`、浮点/int32/32-bit、多声道、DSD、前置 ID3v2 或非 wvpk 开头、
  跨 CUE 多轨复用全文件校验（全曲模式每 span 仍重新完整校验）。

### 5.13 格式扩展：Monkey's Audio（APE）+ CUE span 严格只读（2026-12-28）

- 位置：`crates/v1vid-core/src/audio_test/ape.rs`、共享 `tags.rs`、`strict.rs`、`mod.rs`、
  `tests.rs`；UI 跳过/quick 文案；`p3_bad_fixtures.py`；fuzz 语料；测试夹具
  `stereo_48k_16b.ape`（41,984 B，48 kHz/16-bit/双声道，10 帧）与 `stereo_96k_24b.ape`
  （39,184 B，96 kHz/24-bit/双声道，5 帧），由 `oxideav-ape` 编码器生成，`ffmpeg` 解码仅作
  原始 PCM oracle。
- **严格范围**：16/24-bit、单/双声道、受支持采样率（22.05/24/32/44.1/48/88.2/96/176.4/
  192 kHz）。只支持可解码的 APE ≥ 3930；new-era（≥3980）用 52 B descriptor + 24 B header，
  old-era（3930–3979）支持平铺头/可选 peak/seek count/WAV blob/seek 表（≤3800 含 bit 表）。
  不映射整文件：先按头字段读取最多 16 MiB 头前缀并调用 `FileInfo::parse`，再按 seek 表构造
  逐帧字节区间；逐帧只读取从 4-byte 对齐边界开始的有界窗口（帧上限 16 MiB、窗口额外 64 B
  lookahead），调用 `decode_frame_residuals`/`frame_pcm`/`interleave_pcm_bytes` 并核对每帧
  `crc32(PCM) >> 1` 与头存值。最多 1,000,000 帧、294,912 blocks/frame；拒绝 8/32-bit、多声道、
  <3930、畸形压缩等级/头长度/seek 表、帧范围越界、需超限窗口、非整字节头与尾随垃圾。
- **尾部标签**：从 WavPack 提取共享 `tags.rs`，WavPack/APE 都校验 APEv2（头可选或带 header）
  与 ID3v1 边界；APE new-era 要求标签起点等于 `audio_data_offset + audio_data_len +
  terminating_data_bytes`，old-era 用尾标签起点反推音频结束。尾随无效/截断/垃圾拒绝。
- **Span/quick**：`FullFile` 全帧解码并校验全部帧 CRC 后只输出 CUE span；`SeekSpan` 定位覆盖
  span 的帧并提前停止，仅校验覆盖帧 CRC 与精确 span 帧数、相邻 CUE 不串音，不检查 span 外帧；
  quick 模式复用 `SeekSpan`，WAV 不变。
- **验证与 oracle**：`ffmpeg` 解码 tracked APE 夹具的原始 PCM SHA-256 对齐：16-bit 夹具
  `9e1e0dcc…51f7`（76,800 B），24-bit 夹具 `9e337db8…8fbe`（57,600 B）；严格解码逐样本一致。
  新增 6 个常规单测（16/24-bit probe/流式/多帧 span 全模式逐样本一致、CUE 相邻轨隔离与拼接、
  old-era 全静音合成文件与生成器单声道 round-trip、损坏/截断/尾块损坏 SeekSpan 绕过/尾随垃圾/
  合法 APEv2 标签/超大头/超长音频/坏压缩等级/零 block/非法帧/8-bit/6 声道/坏采样率/越界 seek
  表拒绝、quick 覆盖与 tail-corrupt 行为、APE CUE 任务端到端）；`audio_test` 共 **36 通过 /
  6 ignored**，UI lib 音频测试 4 通过（全量 490 通过/2 ignored）。`p3_bad_fixtures.py` 现生成
  **47** 个确定性夹具（新增 valid 16/24/old-silent、corrupt、truncated、huge-header、bits-8、
  channels-6、bad-rate、bad-seek、trailing-garbage），fuzz 语料 **25** 个种子（约 417 KiB），
  `fuzz_corpus_audio_test_is_handled_without_panics` 回放通过。
- **验证边界**：本轮按用户要求未跑真实曲库/真实显示环境测试，也未新增 APE 长文件/取消 ignored
  脚本（无外部 APE 编码器；编码器仅用于生成长度可控的 tracked 夹具；10 分钟 APE 编码夹具未
  生成）；后续真实库验收可单独做。无目标/试算/写入/生产分类变更，P1 校准门槛继续关闭。未支持
  8-bit/32-bit、多声道、<3930、前置 junk/ID3v2 和非 `MAC ` 开头文件。

### 5.14 格式扩展：PCM 变体（WAV 32-bit/float、RF64、AIFF/AIFF-C）（2026-12-28）

- 位置：`crates/v1vid-core/src/audio_test/{strict,aiff,spectrum,evidence}.rs`、`tests.rs`；
  UI 格式展示/跳过/quick 文案（`app/view/tools/audio_test.rs`、`form_cache.rs`）；
  `scripts/audio_test_proto/p3_bad_fixtures.py`；fuzz 语料。
- **样本模型**：`SampleFormat::{Integer, Float}` 写入 `AudioProbe`/`EvidenceReport`；`AudioChunk`
  支持原生整数或 `f64` 浮点平面，构造时拒绝 NaN/Inf；`to_normalized_f64` 对整数按位深归一化、
  对浮点原样透传（不再量化 float 为整数）；`spectrum.rs` 两遍流式与活跃窗 PSD 直接使用归一化
  样本。UI 观测规格分开显示 `N bit 整数` / `N-bit 浮点`（`24 bit 整数` 等），form_cache
  纳入 `sample_format`。`ContainerKind` 新增 `rf64`、`aiff`，`CodecKind` 新增 `PcmFloat`。
- **WAV/RF64**：RIFF 与 RF64/BW64 共用解析器。RF64 要求 `ds64` 为首块、`riff size` 与
  `0xFFFFFFFF` 占位、64-bit `dataSize`/`sampleCount` 精确一致，`ds64` 表长度与块大小受限
  （1 MiB）。`fmt ` 格式标签 1（PCM 16/24/32-bit）或 3（IEEE float32/64）、
  `WAVE_FORMAT_EXTENSIBLE` 对应 subformat GUID（PCM=1、float=3，`validBits == containerBits`）；
  拒绝 8-bit、浮点 16/24-bit、未知格式/部分有效位、畸形 GUID、块对齐/字节率/采样率错误、
  RF64 大小不一致与重复 `data`。浮点解码逐样本检查 NaN/Inf，失败返回 `decode_failed`。
- **AIFF/AIFF-C**：严格 FORM/AIFF 或 FORM/AIFC，检查 FORM 长度/块边界/奇数补位；`COMM` 校验
  声道（1/2）、帧数（>0）、80-bit extended 采样率（整数值、受支持列表）、位深；经典 AIFF
  大端整数 16/24/32-bit，AIFF-C 支持 `NONE`/`twos`（大端整数）、`sowt`（小端整数）、
  `fl32`/`fl64`（大端浮点），校验压缩名长度、8-bit/未知压缩拒绝；`SSND` 支持 offset 并拒绝
  非零 blockSize 与不完整帧；COMM 帧数必须等于 SSND 数据帧数。AIFF 浮点同样拒绝 NaN/Inf。
  文件可含 FVER/未知标准块，chunk 数上限 4096、COMM 上限 4096 B。
- **Span/quick**：WAV/RF64/AIFF span 直接按帧 seek（无容器校验和）；全曲模式对 FLAC/WavPack/
  APE 仍校验全文件校验，quick 警告区分“FLAC 不校验全文件 MD5，WavPack/APE 仅校验覆盖块或帧
  CRC，WAV/RF64/AIFF 直接 seek”。CUE span 精确 slicing 与 `FrameSpan` 规则沿用。
- **验证**：新增 3 个常规单测（32-bit PCM/float32/float64 WAV、extensible float32、RF64
  流式/span/错误分支、NaN+Inf 拒绝；AIFF/AIFC 大端/小端整数、fl32/fl64、span、坏压缩/
  8-bit/帧数不符/坏采样率/blockSize/截断拒绝；float32 全曲证据与 quick 报告 sample_format），
  `audio_test` 共 **39 通过 / 6 ignored**；UI lib 490 通过/2 ignored，CLI 14 通过；
  workspace clippy/fmt 通过。`p3_bad_fixtures.py` 扩展至 **58** 个确定性夹具（新增 PCM32、
  float32/64、float NaN、RF64、AIFF/AIFF-C 有效与坏压缩/截断），fuzz 语料 **32** 个种子
  （约 427 KiB），`fuzz_corpus_audio_test_is_handled_without_panics` 与 fuzz check 通过。
- **边界**：未跑真实曲库/真实显示测试（按用户要求本轮跳过）；不支持 8-bit WAV/16-bit 浮点、
  RIFX（大端 RIFF）、WAVE64、AIFF 8-bit/4-bit/压缩、非有限浮点以外的部分有效位/ADPCM 等；
  无目标/试算/写入/生产分类变更，P1 校准门槛继续关闭。

### 5.15 格式扩展：有损格式只读对照（MP3 / AAC / Opus）（2026-12-28）

- 位置：`crates/v1vid-core/src/audio_test/lossy.rs`、`strict.rs`、`evidence.rs`、`tests.rs`；
  UI 规格/跳过/对照提示（`view/tools/audio_test.rs`、`form_cache.rs`）；
  `scripts/audio_test_proto/p3_bad_fixtures.py`；fuzz 语料。
- **定位与标记**：仅作只读对照/观察，不声称原始无损位深或原始采样率，不输出目标/试算/替换
  路径。`AudioProbe`/`EvidenceReport` 增加 `lossy: bool`（旧 JSON 默认 false）；MP3/AAC/Opus
  使用 `ContainerKind::{Mp3,Aac,Opus}`（JSON `mp3`/`aac`/`opus`）、`CodecKind::{Mp3Float,
  AacFloat,OpusFloat}`、`SampleFormat::Float`、`bits_per_sample=32`（声明为解码输出，不作
  原始位深）。UI 观测规格显示“有损解码浮点（非原始规格）”，证据首行提示“有损格式只读对照：
  仅分析解码输出；采样率/位深不代表原始无损规格，不进入目标或替换链路”，form_cache 纳入
  `lossy`。
- **解码路径**：不经过播放 `decode::Reader`（其重采样/混音/容错不进入证据）。MP3 用
  Symphonia 容器探测 + 默认 MP3 解码器（`gapless=false`，由严格层统一应用 packet trim 并核验原始解码帧数）；AAC 用 Symphonia
  容器探测/读取 ASC、以 `fdk-aac-rs` 直接解码并核对每个 packet 全部被接收、拒绝 concealed
  decode error、应用 packet delay/padding trim；Opus 用 Symphonia Ogg 读取 OpusHead
  （要求头完整、mapping family 0、1/2 声道、48 kHz 输出）和 `rusty-opus` 直接解码并应用
  packet trim；所有路径输出原生解码采样率、原生单/双声道（>2 声道拒绝）的 `f64` 浮点平面，
  非有限浮点拒绝。容器必须声明有限 `num_frames > 0`；解码帧累计不得超过声明值，FullFile
  结束时必须等于声明值；帧规格中途变化、截断/解码错误/多声道均拒绝。
- **Span/quick**：有损流没有校验和；`FullFile` 全量解码后输出 span 并核对声明帧数，
  `SeekSpan`/quick 为保证有损 codec 状态与完整解码一致，从文件头顺序解码、丢弃 span 前缀、
  在 span 末尾提前停止（不依赖有损帧级 seek），精确裁剪并与整段切片逐样本一致。保留
  `FlacSpanMode` API 与 WAV/PCM 直接 seek、无损全文件校验语义。CAF 有损容器同样走该顺序
  span 路径（详见 §5.24）。
- **验证**：使用 tracked `tests/fixtures/slim/` 的 MP3（44.1 kHz/8.5 s/374,850 帧）、AAC M4A
  （44.1 kHz/376,832 帧）、Opus（48 kHz/408,312 帧）及小型 pipeline 夹具；2 个新增常规单测
  覆盖三格式 probe/流式帧数/非静音/有限浮点、3 组 ms span 的 FullFile 与 SeekSpan 逐样本一致、
  MP3 CUE 相邻轨隔离、quick 记录 `lossy=true`/覆盖率、AAC 全曲证据、Ogg Vorbis 为
  `unsupported_codec`、5.1 Opus 为 `unsupported_sample_format`、垃圾输入为
  `unsupported_container`、三格式 2/3 截断均失败；`audio_test` 共 **41 通过 / 6 ignored**，
  UI lib 490 通过/2 ignored（另 4 个音频测试），CLI 14 通过；clippy/fmt 通过。
  `p3_bad_fixtures.py` 现生成 **64** 个确定性夹具（新增三格式有效/截断种子），fuzz 语料
  **38** 个种子（约 459 KiB），`fuzz_corpus_audio_test_is_handled_without_panics` 与 fuzz
  check 通过。
- **边界**：按用户要求本轮不做真实曲库/真实显示测试；有损解码器的 PCM 输出依赖 fdk-aac/
  rusty-opus/Symphonia 版本，不作为独立编码真值；不支持 Vorbis/其他有损 codec、多声道有损、
  Ogg/容器无有限帧数的流、无 OpusHead 的 Opus、编码器 delay 由容器未声明且无法从 packet 推导
  的流；未新增有损长文件压力/取消脚本（现有取消框架与只读流式验证可覆盖基础路径）。

### 5.16 格式扩展：DSD 只读位流（DSF / DSDIFF raw / DST）（2026-12-28）

- 位置：`crates/v1vid-core/src/audio_test/dsd.rs`、`strict.rs`、`evidence.rs`、`tests.rs`；
  `crates/v1vid-ui/src/app/view/tools/audio_test.rs`、`form_cache.rs`、工具页测试；
  `scripts/audio_test_proto/p3_bad_fixtures.py`；fuzz 语料。
- **范围决策**：按评估结论分两层，先完成“严格只读位流层”，**不启用 DSD 频域/源率证据**；
  不把播放 `decode::dsd::ChannelFilter` 的 176.4 kHz 低通输出或 `decode::Reader` 当作原率证据。
  `decode::dst::DstDecoder` 仅作为低层 DST 解压器直接调用，解压失败返回 `decode_failed`，不会像
  播放路径那样以 `DSD_SILENCE` 填充。
- **容器与流**：支持 DSD64/128/256/512/1024、单/双声道、1-bit 原生流：
  - DSF：校验 28 字节 DSD 头、文件总长、`fmt ` 52 字节布局（版本 1、format ID 0、1-bit、
    channel type/count 一致、受支持 DSD 率、sample count > 0、block size 4 倍数且 ≤1 MiB、
    reserved 0）、`data` 大小 = `ceil(sample_count / (block_size*8)) × channels × block_size`、
    block/channel 排列与 LSB-first 位序、最后一块仅按 sample_count 截取有效位；可选 ID3v2
    指针必须紧跟 data、头/大小合法且无尾部多余字节；拒绝尾随垃圾、重复/缺失块、截断、坏长度。
  - DSDIFF：校验 `FRM8/DSD ` 总长与尾随字节、有界顶层 chunk 数、`FVER`/`PROP` 重复、
    `PROP/SND ` 内 `FS`/`CHNL`/`CMPR`（size/重复/范围，CHNL size=2+4×channels）、
    raw `DSD ` 数据非空且按声道整除、CMPR 与 DSD/DST 一致性、chunk 越界/溢出/截断/缺 pad；
    raw 数据 MSB-first、字节交错；`CMPR` 缺失按 raw。
  - DST：`DST ` 内 `FRTE`（恰好 6 字节、frame count>0、fps=75、与 DSTF 数量一致、上限
    1,000,000 帧/16 MiB 单帧）、逐帧 `DSTF` 有界读取与低层解码、帧大小
    `sample_rate/75/8` 字节/声道。
  - 采样模型：`SampleFormat::Dsd`（新增）、`ContainerKind::{Dsf,Dff}`、`CodecKind::{DsdRaw,
    DsdDst}`；`AudioChunk` 新增紧凑 DSD 位平面（每字节 MSB-first、精确有效位数、尾部 padding
    必须为 0）；拒绝把 DSD 当 PCM 归一化。`AudioProbe.total_frames/source_frames` 为每声道
    1-bit 样本数，`bits_per_sample=1`，`sample_rate` 为 DSD bit clock。
- **Span/quick**：`FullFile` 全量校验位流与所有 DST 帧后只输出 span；`SeekSpan` 对 raw DSF/DFF
  只读取目标范围（DSF 按块/channel、DFF 按字节交错），对 DST 只解码覆盖 span 的帧并在 span 末
  停止；精确位裁剪与整段逐位一致。DSD 无容器校验和，只能保证结构、长度、帧数与 DST 解压成功，
  不能检测所有位级损坏；报告明确提示。quick 模式只流式校验覆盖位流并报告覆盖率（`analyzed_frames`
  为位数），不计算 RMS/频谱，`effective_seconds=0`、`silence_fraction=0`，不输出频域行。
- **报告/UI/CLI 语义**：`EvidenceReport` 新增 `dsd: Option<DsdObservation>`（`dsd_multiple`、
  `channels`、`compression`、`spectral_analysis=false`）；DSD 报告 `channels=[]`、
  `insufficient=false`、`sample_format=Dsd`、`bits_per_sample=1`、无任何断崖/镜像/固定尖峰/
  源率/频谱曲线，也不进入目标或替换链路。UI 规格显示“观测 DSD64 原始 1-bit / DST 无损压缩 ·
  2 声道 · 2.8224 MHz 1-bit · dsf/dff · N 位/声道”，证据行显示“DSD 只读位流 /
  DSD 频谱证据未启用 / 无容器校验和，仅做结构、帧数与 DST 解压校验”，条目状态显示“只读”，
  本页计数新增“DSD 只读 N 项”，`form_cache` 纳入 DSD 字段；无 DSD 频谱图。CLI `ctl audio-test`
  输出同一 JSON 报告。
- **验证**：新增 5 个常规单测（`audio_test` 共 **46 通过 / 6 ignored**）：
  DSF/DFF raw probe/非字节对齐分块流/DSF 填充/ID3v2/FullFile 与 SeekSpan 逐位一致；
  FATE `dst-64fs44-2ch.dff`（10 帧、376,320 位/声道）DST 解压结果 FNV 与参考解码器哈希
  `0x2131_2de5_94ef_8567` 一致、跨帧/非帧边界 SeekSpan 与整段一致；DST 第二帧损坏时
  FullFile 校验尾部的 span 失败而 SeekSpan 在 span 末停止成功；DSD 证据仅位流（全曲/quick/
  CUE 三段隔离/job 端到端，无 channels/figures）；DSF/DFF/DST 畸形与不支持场景（位深/声道/
  速率/块大小/保留字段/fmt 大小/长度/尾随/ID3/缺 PROP/未知压缩/溢出 chunk/截断/重复块/
  FRTE 数量不符/DST 帧解压失败）均按严格错误码拒绝。
  UI 测试覆盖 DSD 规格/证据/quick 覆盖文案、只读状态与计数；workspace clippy/fmt、UI lib 490
  通过/2 ignored、CLI 14 通过、fuzz `audio_test` check 通过。
  `p3_bad_fixtures.py` 现生成 **78** 个确定性夹具（新增 DSF/DFF/DST 有效与坏场景），fuzz 语料
  **46** 个种子（约 560 KiB，含 FATE DST 种子），`fuzz_corpus_audio_test_is_handled_without_panics`
  通过。
- **边界**：本轮按用户要求未跑真实曲库/真实显示环境/长文件 DSD 压力；当时不支持多声道 DSD、非
  1-bit DSD、WavPack DSD（`0x0e` 继续拒绝）、DoP、DSD 64/128/256/512/1024 之外速率、DSF/DFF
  容器校验和（不存在）、DST 输入尾部冗余字节的完全消费校验。DSD→PCM 观测抽取口径（测量滤波器、
  176.4 kHz 派生域、音频带限制、噪声整形混淆）尚未定义与校准，当前 DSD 不产生任何频域/源率/
  升频结论；后续如需 DSD 频域观察，必须另立 `DsdObservation` 派生域并先补 DSD→PCM 阴性/校准集。

### 5.17 音频测试模块通用性能优化（2026-12-28）

- 位置：`crates/v1vid-core/src/audio_test/{dsd,spectrum,evidence,tests}.rs`。
- **DSD 位操作**：DSD 位流切片/跨帧拷贝从逐位循环改为按字节窗口提取（`or_strided_msb_bits`），
  字节对齐的整字节范围直接切片复制；DSF/DFF raw 与 DST 共享该路径；DSF 保留按需字节位反转。
- **DST 解码缓冲**：`DsdState` 复用每帧压缩输入缓冲（`dst_input`）和已解码缓冲，避免每帧
  分配；移除 DSD 无用的 `VecDeque` pending 中转，直接返回 `AudioChunk`。
- **DSD 证据校验**：DSD 不做频域分析，full/quick 均使用 `MAX_CHUNK_FRAMES`（65,536 bits =
  8 KiB/声道）读取，块数/系统调用/临时分配约为默认 16,384-bit 块的 1/4；full 模式保留
  重新打开后的快照/探测/句柄/路径核对，quick 分段同样使用大块。
- **PCM 频谱路径**：浮点 WAV/AIFF 分析直接借用 `AudioChunk` 的浮点平面进入滑动窗缓冲，
  不再逐块克隆 normalized f64 副本；整数 PCM 保持原有归一化结果；`WindowBuffer` 窗口提交
  提取为共用 `emit_window`，减少重复清理代码。
- **Quick FFT 复用**：新增 `accumulate_active_psd_with_workspace`；quick 模式在同一文件
  各采样段间复用同一 `FftWorkspace`（FFT plan、输入/输出/scratch 缓冲），不再每段重建
  `RealFftPlanner`；full 模式仍使用一次性 workspace。
- **等价性/验证**：算法、阈值、输出字段与 FullFile/SeekSpan/quick 语义不变；DSD 证据仍为
  位流只读，无 DSD 频域结论。`audio_test` **46 通过 / 6 ignored**、完整 core 675 通过 /
  16 ignored、UI lib 490 通过 / 2 ignored、CLI 14 通过、fmt/clippy `-D warnings`、fuzz
  `audio_test` check 通过；`a1_align.py` 7/7 保持；坏夹具 78 / fuzz 种子 46 不变。
- **本机 debug 观测（单次/非正式基准，仅方向参考）**：20 s DSD64 立体声 14.1 MB strict 流读取
  临时夹具上，DSF 约 17.5 ms → 约 5.8–6.3 ms、DFF raw 约 22 ms → 约 10–13 ms；FATE 10 帧
  DST 约 7.9 ms → 约 7 ms（DST 算术解码占主导，位提取改善有限）；未运行 release 构建或
  release 基准。未新增 DSD 长文件压力脚本或真实曲库测试。

### 5.18 任务并行化（按核心数，2026-12-28）

- 位置：`crates/v1vid-core/src/audio_test/{task,tests}.rs`。
- **worker 数**：`audio_test_worker_count` 取 `available_parallelism - 1`（保留 1 个逻辑核给
  播放/UI/daemon），上限 `MAX_AUDIO_TEST_WORKERS = 32`，且不超过条目数；本机 22 逻辑核 → 21
  worker（条目少时按条目数）。`AudioTestJob` 仍只允许一个任务运行，互斥、job_id/report_id
  过期和取消语义不变。
- **调度与报告**：worker 共享原子索引动态领取条目，按文件大小降序调度，避免大文件落在长尾；
  每个条目写入按原始索引预分配的 `OnceLock<AudioTestEntry>` 槽位，最终按选择顺序组装报告，
  分页/条目 ID/详情完全一致；`paths` scope 输入去重和 `high_rate`/`library` 排序不变。
  状态计数/`current` 更新由既有状态锁保护，`done/analyzed/skipped/errors` 原子累加逻辑不变。
- **去重缓存**：`AnalysisCache` 按 `(media_path, span_ms)` 维护 `InFlight`/`Ready` 单飞状态：
  相同 CUE/媒体 span 并发请求只解码一次，其他 worker 等待结果；等待每 20 ms 检查取消。
  取消时 abort 当前计算并唤醒等待者，所有 worker 退出，任务返回取消且不发布部分报告。
  文件解析(`resolve_track`)仍在各自条目执行，保留路径/引用校验和错误条目行为。
- **验证**：新增 2 个常规单测（`audio_test` 共 **48 通过 / 6 ignored**）：
  单 worker 与 4 worker 对同一混合输入（7 成功含重复 CUE 媒体/span、1 跳过、1 缺失）的报告
  条目 JSON 完全一致且顺序与请求顺序一致；4 worker 运行中取消不发布报告、`report_ready=false`、
  `current=None`。现有 job/防抖/分页/CLI/UI 测试全部通过；完整 `v1vid-core` 677 通过/16 ignored、
  UI lib 490/2 ignored、CLI 14 通过、fmt/clippy `-D warnings`、fuzz `audio_test` check 通过。
  本机临时基准（12 个 8.5 s FLAC 副本、full 模式、test 构建）：1 worker 1846.7 ms、
  4 worker 566.8 ms（约 3.3×）、12 worker 224.1 ms（约 8.2×）；仅验证并行扩展方向，
  未跑 release 基准或真实曲库全扫。按当前 2,114 首/126.5 h 曲库，全库全曲复核的 CPU 时间
  预计可从单 worker 的约 1–2 小时降至约 10–20 分钟量级，实际受磁盘并发读 I/O 限制。

### 5.19 有损 quick 模式单遍收集（2026-12-28）

- 位置：`crates/v1vid-core/src/audio_test/{evidence,spectrum,tests}.rs`。
- **问题**：有损 `SeekSpan` 为保持 codec 状态精确，需要从文件头顺序解码到 span 末；旧 quick
  对每个抽样段分别打开 reader 并解码两遍，长文件最多 12 段时会把文件头到各段末尾重复解码
  多次（接近多倍全曲解码）。
- **实现**：`analyze_file_with_snapshot_quick` 对有损流在 `abs_spans` 完整时走单遍路径：
  以首段起点到末段终点的包络打开一次 `SeekSpan` reader，顺序解码一次；按精确帧边界只收集
  各抽样区间的 `f64` 浮点样本（跳过区间间隙），核对覆盖帧数、快照和句柄；随后在内存用新增
  `spectrum::scan_max_rms_segment` / `accumulate_active_psd_segment` 做与旧流式路径完全
  相同的逐段 RMS 与 PSD 两遍统计，并复用同一个 `FftWorkspace`（每段仍独立窗口边界/`finish`
  规则/加权合并）。流式 `accumulate_quick_streaming` 保留作非有损路径及测试参考，通过
  `#[cfg(test)] analyze_file_quick_streaming_reference` 对照。
- **边界**：极端退化无绝对 span（正常有损流不会出现）或 DSD 仍走原有路径；CUE span 下包络
  使用绝对媒体毫秒，样本收集按 `ms_to_frames` 精确切片；内存峰值约为所有抽样区间 PCM 之和
  （上限 12×4 s，48 kHz 双声道约 37 MB/任务；高采样率有损会更大），并行 worker 下按任务数
  线性增长但受抽样上限约束。原 coverage 字段/逐段窗口统计和报告结果保持不变。
- **验证**：新增常规单测 `lossy_quick_single_pass_matches_streaming_reference`（`audio_test`
  共 **49 通过 / 6 ignored**）：MP3/AAC/Opus 三个 tracked 夹具单段 quick、MP3 CUE span
  quick，以及由 Ogg 页复制构造的 48.5 s 长 Opus（12 个非合并区间）上，单遍结果与旧逐段流式
  参考 `EvidenceReport` 完全相等（含浮点证据/coverage/ranges）；完整 `v1vid-core` 678 通过/
  16 ignored、UI lib 490/2 ignored、CLI 14 通过、fmt/clippy `-D warnings`、fuzz `audio_test`
  check 通过。长区间测试未跑真实曲库或 release 基准。

### 5.20 只读报告 UI 筛选/排序（2026-12-28）

- 位置：`crates/v1vid-core/src/api/{dto,client,mod}.rs`、`engine/handlers/audio_test.rs`、
  `audio_test/task.rs`、`crates/v1vid-ui/src/app/{app,message,update/tools,view/form_cache,
  view/tools/audio_test,services/audio_test}.rs` 与测试。
- **数据契约**：`AudioTestReportPage` 增加 `matched`（筛选后总数）与 `query`（daemon 回显，
  旧 daemon 缺失时反序列化为默认 query）；新增 `AudioTestQuery { category, declared_quality,
  sort, search }` 及枚举：
  - `category`: all/cliff/mirror/tone/insufficient/dsd/skipped/error
  - `declared_quality`: all/high_rate (>48 kHz)/standard (≤48 kHz)/unknown/mismatch（标称
    采样率与证据观测采样率不一致）
  - `sort`: report_order/max_cliff（按全报告最大断崖 `drop_db` 降序，无断崖最后且同值保持
    原报告顺序）/declared_rate（标称采样率降序，未知最后）
  - `search`: 标题/路径/media_path/条目 ID/错误码不区分大小写子串匹配
- **daemon 端分页前过滤**：`AudioTestJob::result_with_query` 在完整报告上筛选/排序后再按
  cursor/limit 分页，`next_cursor` 基于匹配数，`detail` 仍可按 entry ID 查完整报告；默认 query
  保持原行为（`library_audio_test_result` 旧签名不变，新 `..._with_query` 供 UI/IPC 使用；
  engine handler 解析可选 `query`，非法值报 IPC 错误）。只读、不改证据/报告存储/目标或写入。
- **UI**：报告面板新增只读筛选栏：搜索输入 + 应用筛选/重置；类别两行 8 个 chips；标称规格
  5 个 chips；排序 3 个 chips；显示“匹配 N / 全部 M 项（只读筛选，不改变证据、不启用目标）”，
  空筛选显示“当前筛选没有匹配条目”，分页/本页计数按当前查询。搜索输入用草稿+应用/回车，
  不会每击键发 IPC；筛选切换在页面请求中时以 pending/reload 合并，仅安装与当前 query 一致
  的响应；旧 daemon 忽略 query 时通过回显缺失识别，回退默认 query 并提示“当前 daemon 不支持
  报告筛选，已显示全部条目”。`form_cache` 纳入 query/draft/matched/page.query。
- **验证**：新增 core 查询单测（类别/标称质量/搜索/最大断崖与标称采样率排序/默认 query 校验）
  与并行 job 的分页查询匹配/回显/cursor 校验；UI 新增筛选栏构建、旧 daemon/过期 query 回显
  测试和服务层 query 测试。`audio_test` 共 **50 通过 / 6 ignored**，完整 `v1vid-core` 679
  通过/16 ignored，UI lib **491 通过/2 ignored**，CLI 14 通过；fmt/clippy `-D warnings`、
  fuzz `audio_test` check 通过。未跑真实显示环境截图/交互验收。

### 5.21 格式覆盖补齐：ID3v2 前缀 FLAC 与多声道 Opus downmix（2026-12-28）

- 位置：`crates/v1vid-core/src/audio_test/{strict,lossy,evidence}.rs`、
  `crates/v1vid-core/src/decode/mod.rs`、`crates/v1vid-ui/src/app/view/{tools/audio_test,form_cache}.rs`
  与测试。
- **只读覆盖统计（仅 DB 副本 + 文件头抽查，未跑完整分析）**：当前曲库 2,114 条中，补齐前
  跳过 19 条：4 条 FLAC 在 `fLaC` 前带 ID3v2.3 标签（四文件约 16 KiB 标签）、15 条 Opus 为
  mapping family 1 / 4 声道 / 2 streams / 2 coupled / mapping 0..3。两项补齐后按当前严格层
  约束估算 **2,114/2,114** 可进入分析路径；未在本轮执行全库耗时/真实分析。
- **FLAC ID3v2 前缀**：`strict.rs` 解析 ID3v2 头（版本 2–4、同步安全 28-bit 长度、v2.4 footer），
  仅在计算出的标签末尾确实落在 `fLaC` 时识别为 FLAC（带 ID3 的 MP3 仍走 lossy），并校验标签
  不越过 EOF、元数据额度按 FLAC 起点相对计算。解码/seek 通过 `OffsetMediaSource` 提供逻辑
  偏移视图，`FullFile` MD5、`SeekSpan`/CUE span 与普通 FLAC 一致；`metadata_blocks` 记录
  `"id3v2"`。畸形/截断前缀不识别为 FLAC 并落回不支持/损坏路径。
- **多声道 Opus downmix**：`lossy.rs` 解析完整 `OpusHead`/`ChannelLayout`，支持 mapping
  family 0（1/2 声道）与 family 1（1–8 声道）；>2 声道用低层 `rusty-opus` multistream 解码，
  以和播放器共享的 `decode::downmix_vorbis_surround`（front 1.0，centre/rear `1/sqrt(2)`，
  LFE 丢弃）下混为 stereo 后再做证据分析。`AudioProbe`/`EvidenceReport` 新增可选
  `downmixed_from_channels`（旧 JSON 默认 `None`），UI 显示 `2 声道（由 N 声道 downmix）`
  与只读说明，`form_cache` 纳入该字段；非 0/1 mapping family、超 8 声道、截断 mapping table
  仍按 unsupported/invalid 处理。quick 单遍与流式参考、CUE span 逐样本一致。
- **验证**：新增 `flac_with_id3v2_prefix_matches_plain_stream`（v2.3 与 v2.4 footer、全流/
  `SeekSpan` 与 plain 对比、截断前缀）与 `multichannel_opus_downmixes_to_stereo`
  （4/6 声道 probe、全流/span、quick 单遍与参考相等、全曲证据 2 声道、mapping family 2
  跳过）；UI 新增 downmix 规格/证据行断言。`audio_test` **52 通过 / 6 ignored**，完整
  `v1vid-core` 681 通过/16 ignored，UI lib 491 通过/2 ignored，CLI 14 通过；fmt/clippy
  `-D warnings`、fuzz `audio_test` check 通过。未跑真实显示环境截图/交互验收。

### 5.22 高解析采样率格式覆盖（2026-12-28）

- 位置：`crates/v1vid-core/src/audio_test/{strict.rs,tests.rs}`、
  `crates/v1vid-core/tests/fixtures/audio_test/highrate_*`、
  `crates/v1vid-ui/src/app/view/tools/tests.rs`。
- **采样率白名单**：`SUPPORTED_SAMPLE_RATES` 增加 **352800 / 384000 / 705600 / 768000 Hz**。
  无损解析统一使用该白名单：WAV/RF64/BW64、AIFF/AIFF-C、WavPack、APE 覆盖全部四个高采样率；
  WavPack 高采样率走 custom-rate 子块。**FLAC 上限为 655350 Hz**（FLAC frame header/Symphonia
  的同一边界）：352.8/384 kHz 已覆盖，705.6/768 kHz 会以 `unsupported_sample_rate` 跳过，
  不因非标准/--lax 形成伪支持。有损白名单仍保持 8–192 kHz（Opus 固定 48 kHz），DSD 仍为
  DSD64–1024 只读位流无频域证据。
- **测试夹具**：新增 6 个 tracked 小夹具（均 2 ms、24-bit 立体声，确定性双正弦源，由
  `flac 1.5.0 --lax` / `wavpack 5.9.0` 从临时 WAV 生成）：`highrate_352800_24b.flac`、
  `highrate_384000_24b.flac`（8,945 / 8,980 B）和四个 `highrate_{352800,384000,705600,768000}_24b.wv`
  （2,620 / 2,768 / 4,400 / 4,706 B）。APE 用现有 `stereo_96k_24b.ape` 复制后改写 new-era header
  sample-rate 字段（PCM/CRC 不变）；WAV/AIFF 在测试内合成。
- **覆盖测试**：新增 `high_resolution_lossless_formats_probe_stream_and_span`：
  - WAV/AIFF 四个高采样率 probe/全流解码；
  - APE 四个高采样率全流解码 + FullFile/SeekSpan；
  - FLAC 352.8/384 全流（FullFile MD5）与 SeekSpan、STREAMINFO 改写为 768 kHz 的错误路径
    返回 `UnsupportedSampleRate`；
  - WavPack 四个高采样率全流与 Span；
  - 另新增 `high_resolution_analysis_path_accepts_384k_and_rejects_other_rates` 验证 384 kHz
    24-bit WAV 的 full/quick 证据路径可运行（`sample_rate=384000`），未入白名单的 1,411,200 Hz
    被拒绝；UI 断言 352.8/768 kHz 标签格式。
- **边界与后续算法**：本轮只做格式/读取覆盖，未改证据算法：
  - `find_cliffs` 仍硬编码搜索上限 80 kHz，>80 kHz 断崖尚不会报告；
  - `STANDARD_RATES` 仍只到 192 kHz，352.8→705.6/384→768 的源率候选/镜像待补；
  - `MAX_NFFT=32768` 在高采样率下频点间距变粗，高采样率窗口/固定尖峰/阈值需校准；
  - 本轮未跑真实高解析曲库样本（当前曲库最高 192 kHz + DSD512）；32-bit FLAC/WavPack/APE
    位深扩展未包含（WAV/AIFF 32-bit 已支持）。以上列入后续阶段。
- **验证**：`audio_test` **54 通过 / 6 ignored**，完整 `v1vid-core` **683 通过 / 16 ignored**，
  UI lib 491 通过 / 2 ignored，CLI 14 通过；fmt/clippy `-D warnings`、fuzz `audio_test` check
  通过。未跑真实显示环境截图/交互验收。

### 5.23 P1 DSD-in-WavPack 播放/扫描/严格只读层（2026-12-29）

- 位置：`crates/v1vid-core/src/decode/{wavpack.rs,dsd/readers.rs,dsd/mod.rs}`、
  `player/playback.rs`、`scan.rs`、`scan/track.rs`、`audio_test/{wavpack.rs,dsd.rs,strict.rs}`、
  `crates/v1vid-ui/src/app/view/tools/{audio_test.rs,tests.rs}` 与测试；依赖
  `oxideav-wavpack` 0.0.7 / `oxideav-core` 0.3.0（均 MIT），外部 `wavpack`/`wvunpack`
  5.9.0 仅作夹具生成/oracle，不是运行时依赖。
- **播放/扫描**：`decode/wavpack.rs` 检测 bit31 DSD 标志与 `0x0E` 子块，支持 DSD64–1024
  `stored`/`fast`/`high` 模式与单/双声道/多声道 DSD set，首块/逐块校验标志、`0x0E` 头与速率；
  PCM 路径经 `decode_member_samples_muted`（CRC 门控）解出 MSB-first 1-bit 字节，反序后送入
  共享 `ChannelFilter`（176.4 kHz/24-bit，多块相位连续），多声道按首成员 `0x0D` speaker mask
  下混 stereo（缺/部分 mask 明确拒绝）；原生/DoP 路径 `open_dsd_raw` 仅支持 mono/stereo，
  输出 MSB-first `DSD_U32_BE` 四字节组（每声道字节数须为 4 倍数，跨块/seek 对齐），
  `playback.rs` 的 native/DoP 候选拒绝 >2 声道，多声道自动走 PCM 下混；`decode/dsd/readers.rs`
  路由 `.wv`。扫描 `wavpack::probe_dsd` 仅读取首块设置 `codec=DSD`、原生 bit clock、
  声道、时长与 bitrate；`scan.rs::is_dsd` 把 DSD `.wv` 纳入 CUE 防护；hybrid 明确拒绝。
- **严格只读层**：`audio_test/wavpack.rs` 支持 DSD 1–8 声道（原生 bit clock 作为
  `sample_rate`，`bits_per_sample=1`，`SampleFormat::Dsd`，`total_frames/source_frames`
  为每声道 1-bit 数），校验 DSD 标志不含 float/int32/left_shift、速率白名单、逐块 CRC、
  多声道 set 分组与首成员 `0x0D` 声道数/掩码（缺失拒绝）；复用
  `audio_test/dsd.rs::slice_dsd_bits` 支持非字节对齐的 FullFile/SeekSpan 精确位跨度，
  `SeekSpan` 跳过 span 前整 set、只解覆盖块并提前停止；新增 `CodecKind::WavPackDsd`、
  `DsdCompression::WavPack`（JSON `wavpack`），报告保持 `spectral_analysis=false`、
  `channels=[]`、不输出任何频域/源率结论。UI 增加 `WavPack 无损压缩` 标签、WavPack DSD
  说明为逐块 CRC 校验（无全文件容器校验和），并更新跳过文案。
- **夹具与坏样本**：tracked 夹具 `dsd64_tone.wv`（DSD64 立体声多 set fast 模式，
  4,536 B）、`dsd64_stored.wv`（stored 模式，8,346 B）、`dsd512_stereo.wv`（DSD512，
  5,884 B）、`dsd64_mc4.wv`（4 声道部分 mask，严格层逐声道有效、播放因无精确 mask 拒绝，
  1,936 B）及 `dsd64_51.wv`（由 tracked 5.1 DSF 经外部 `wavpack` 5.9.0 生成，6 声道
  mask 0x3F，播放与严格层有效）。测试用 `wvunpack -r`/同源 DSF 交叉核对原始位流与 PCM；
  坏夹具脚本增加 DSD WavPack 坏速率/坏模式/载荷篡改/float 标志/缺 channel info 用例，
  fuzz 语料新增对应 valid/bad 种子。
- **测试/验证**：`dsd_fixtures_decimate_match_raw_and_seek` 检查 DSD64/DSD512 的 PCM
  抽取与原始位流重算逐样本一致、多 set seek 与 raw 复位；多声道播放下混/seek 与缺 mask
  拒绝；严格层覆盖 probe/流式/FullFile/SeekSpan/跨 set 位跨度/quick/报告/坏 CRC/速率/模式/
  float 标志/多声道逐声道与缺失 info 拒绝；扫描、播放候选与 UI 标签测试。后续 2026-12-30
  多声道 DSF/DSDIFF 与多声道 DSD-in-WavPack 完成后，完整 `v1vid-core` 通过数见
  `docs/PROGRESS.md`；未跑真实曲库、真实显示环境验收或 release 基准；DSD 频域观察/校准
  仍不在本轮范围。

### 5.24 P1 有损 CAF 严格只读层（2026-12-30）

- 位置：`crates/v1vid-core/src/audio_test/{caf.rs,lossy.rs,tests.rs}`、
  `crates/v1vid-core/src/scan/track.rs`、`crates/v1vid-ui/src/app/view/tools/{audio_test.rs,tests.rs}`、
  `scripts/audio_test_proto/{caf_lossy_fixtures.py,p3_bad_fixtures.py}`、fuzz 语料与
  `crates/v1vid-core/tests/fixtures/audio_test/caf_{aac_48k_stereo,mp3_48k_stereo,opus_48k_stereo,opus_51_48k}.caf`。
- **容器与解码**：仍使用 `ContainerKind::Caf` 与 `CodecKind::{Mp3Float,AacFloat,OpusFloat}`、
  `lossy=true`。严格层在既有 CAF chunk/pakt 校验上支持 `aac `（kuki 为 ESDS 描述符或 4 字节
  全零版本/flags 前缀，有界解析 ESDS/DecoderConfig/DecoderSpecificInfo 得到 ASC，校验 AAC
  对象类型、拒绝空/重复 DSI）、`.mp3`（拒绝意外 kuki）与 `opus`（kuki 为 OpusHead，缺失时按
  desc 声道使用标准 family 0/1 布局；校验 OpusHead 声道与 desc、48 kHz；多声道 Opus 复用
  Vorbis-surround 下混 stereo 并记录 `downmixed_from_channels`）。解码不使用播放
  `decode::Reader`，而是 `lossy.rs` 同一组底层解码器（Symphonia MP3、fdk-aac、rusty-opus）；
  MP3/AAC/Opus 统一 `gapless=false` 后在严格层按 packet 裁剪并核验原始解码帧数等于 packet
  `dur + trim_start + trim_end`。
- **pakt/裁剪**：支持变长或定长 packet 表；要求 `priming + valid + remainder == 所有 packet
  解码帧数`，变长表总字节/条目数与 data chunk 精确一致，定长表要求 data 对齐且 packet 数 > 0；
  Opus 在 pakt 关系不成立时可回退 OpusHead pre-skip（例如 pakt priming=0 的情况）。跨 packet
  开始/结束裁剪可覆盖多个 packet；拒绝缺失 pakt、变长无条目、大小/有效帧不符、非零
  bits/flags、截断、超限 packet 与解码帧数不符。
- **夹具与验证**：由 tracked 源经 `caf_lossy_fixtures.py` 生成 4 个小夹具：AAC 来自
  `fuzz/corpus/pipeline/tone.m4a`（ASC 与 ESDS，elst 的 priming=1024/remainder=256/valid=19200），
  MP3 来自 `tone.mp3`（省略 Xing/Info 帧，LAME delay=1105/padding=431），Opus 来自
  `tone.opus` 与 `opus_5_1.opus`（OpusHead/映射布局，Ogg granule/pre-skip 写入 pakt）。
  测试对齐源 M4A/MP3/Opus 严格解码与切片（AAC 源忽略 edit list 的全量解码切片、Opus 含
  pre-skip 切齐、5.1 Opus downmix），覆盖 probe/流式/FullFile/SeekSpan/quick、逐包帧数与
  裁剪、截断/坏 ESDS/缺 kuki/缺 pakt/pakt 不符/声道不符/未知 flag 拒绝与缺 kuki Opus 回退，
  以及扫描器 CAF lossy 标签/声道/时长。`p3_bad_fixtures.py` 增至 **141** 个确定性夹具，
  fuzz 语料新增 4 个有效与 4 个坏 CAF lossy 种子。`audio_test` **69 通过 / 6 ignored**，
  core 740 通过/16 ignored，UI lib 495/2 ignored，lite 15、CLI 14，fmt/clippy `-D warnings`、
  rustdoc、Windows 交叉 check、fuzz `audio_test`/`dsf`/`dff`/`pipeline` check、third-party 与
  cargo deny 通过；未跑真实曲库/真实显示环境/release 基准。
- **边界**：有损 CAF 的容器/解码验证仍不提供全文件校验和；多声道 AAC/MP3 CAF 未支持（与
  既有有损路径一致仅 1/2 声道），Opus >2 声道仅 downmix 到 stereo；CAF 中 FLAC 等其他
  无损/特殊 codec 仍未接入严格层。

### 5.25 P1 TTA 播放/扫描/严格只读层（2026-12-30）

- 位置：`crates/v1vid-core/src/decode/{tta.rs,mod.rs}`、`scan.rs`、`scan/{track.rs,cover.rs}`、
  `variant.rs`、`audio_test/{tta.rs,strict.rs,tags.rs,mod.rs,tests.rs}`、
  `crates/v1vid-ui/src/app/view/tools/{audio_test.rs,tests.rs}`、`scripts/audio_test_proto/{tta_fixtures.py,p3_bad_fixtures.py}`、
  `fuzz/fuzz_targets/{tta.rs,pipeline.rs}`、`fuzz/Cargo.toml`、`scripts/fuzz.sh`、`fuzz/README.md`。
- **依赖/许可**：`oxideav-tta` 0.0.6（MIT，`default-features = false`），官方 TTA 格式说明公开且允许
  商用实现；不使用官方 GPL/LGPL 参考代码。已刷新 `THIRD_PARTY_NOTICES.md`、依赖表与许可证文本。
- **播放/扫描**：`decode/tta.rs` 映射文件，用 `oxideav-tta` 逐帧解码 TTA1 format 1 整数
  16–24-bit mono/stereo；format 2（密码）/format 3（浮点）、8-bit、>2 声道明确拒绝
  （TTA1 头部不含声道布局，故不做多声道下混）；seek 到帧内样本偏移并丢弃余量，seek 表
  CRC 损坏时线性播放仍可用但随机 seek 报错。扫描 `scan/track.rs` 解析可选 ID3v2 前缀、
  TTA1 头/seek 几何、ID3v2/APEv2/ID3v1 文本标签及 APEv2 封面，标记 `TTA` 为无损并加入
  扩展名白名单；`scan/cover.rs` 的 APEv2 封面回退覆盖 `.tta`。
- **严格只读层**：`audio_test/tta.rs` 自行有界解析 22 B TTA1 头、按 `floor(rate*256/245)` 计算
  帧几何、校验头与 seek 表 IEEE CRC32、检查帧边界与尾随标签；用 `oxideav-tta::decode_frame`
  低层逐帧解码（不经播放 `decode::Reader`），校验帧 CRC、样本数及 16/24-bit 范围，保留 1–6
  声道逐声道证据。`ContainerKind::Tta`（JSON `tta`）/`CodecKind::TtaInteger`。`FullFile` 校验
  全部帧；`SeekSpan`/quick 从包含 span 起点的帧开始、只校验覆盖帧并精确裁剪输出；支持可选
  ID3v2 前缀与尾随 APEv2/ID3v1 边界校验（无全文件容器校验和）。UI 增加 `tta` 容器规格、跳过
  文案、quick 说明，并在多声道 TTA 条目说明“TTA 头部不含声道布局，播放端仅支持单/双声道”。
- **夹具/测试**：`tta_fixtures.py` 由固定 LCG 种子合成 PCM，经外部 `ffmpeg -c:a tta` 生成
  3 个 tracked 夹具：`tta_22k_16b_stereo.tta`（22.05 kHz/16-bit/2ch/1.2 s，两帧）、
  `tta_48k_24b_mono.tta`（48 kHz/24-bit/1ch/0.5 s）、`tta_51_48k_16b.tta`（48 kHz/16-bit/6ch/
  0.1 s）。测试用同一 LCG 序列逐样本核对播放与严格层、覆盖 seek/帧对齐 span/quick/坏头 CRC/
  坏 seek CRC/坏帧/format 2/format 3/8-bit/超声道/截断/尾随垃圾/ID3v2 前缀与尾随标签；
  `p3_bad_fixtures.py` 增至 **150** 例并新增有效/坏 TTA 种子，fuzz 新增 `tta` 目标（播放 +
  扫描 + 严格 `audio_test` 语料）与 `pipeline` 的 `.tta` 路由。
- **边界**：播放只支持 format 1、16–24-bit、mono/stereo；8-bit、format 2 密码、format 3 浮点
  和多声道播放明确拒绝；TTA 无全文件校验和（用帧 CRC/流 CRC 与 seek 表 CRC 校验）；不改变
  生产分类、目标、试算或写入。

### 5.26 P1 Shorten 独立驱动（2026-12-30）

- 位置：`crates/v1vid-core/src/decode/{shn.rs,mod.rs}`、`scan.rs`、`scan/{track.rs,cover.rs}`、
  `variant.rs`、`audio_test/{shn.rs,strict.rs,mod.rs,tests.rs}`、
  `crates/v1vid-ui/src/app/view/tools/{audio_test.rs,tests.rs}`、
  `scripts/audio_test_proto/{shn_fixtures.py,p3_bad_fixtures.py}`、
  `fuzz/fuzz_targets/{shn.rs,pipeline.rs}`、`fuzz/Cargo.toml`、`scripts/fuzz.sh`、`fuzz/README.md`
  及 4 个 tracked `crates/v1vid-core/tests/fixtures/audio_test/shn_*.shn`。
- **不引入外部 Shorten 库**：依据公开 Shorten 格式/算法说明实现独立 v2/v3 整数驱动；未链接
  `oxideav-shorten` 或参考实现代码。仅支持 `H_filetype` 2=`u8`、3=`s16hl`、5=`s16lh`，
  mono/stereo，必须有领先 `VERBATIM` WAV 或 AIFF/AIFC 头（解析采样率、声道、位深、声明帧数；
  AIFF 缺 8 字节 SSND 子头时按帧跳过其编码采样）；拒绝 v0/v1、未知 filetype、>2 声道、非零
  `H_skipbytes`、有损非零 `BITSHIFT`（`-q`）及缺少/畸形主机头。修正了 crate 的 ZERO、u8 初始
  均值、QLPC 位宽/字段顺序/offset 等语义；`ZERO` 输出静音并参与均值更新，u8 均值起始 128，
  QLPC 使用 `svar(5)` 系数、energy→order→coeffs→residuals、v2 `lpcqoffset=32`，order-0 QLPC
  按参考程序预测 `mean+1`（不回退 FFmpeg 旧 order-0 行为）。
- **播放/扫描**：`decode/shn.rs` 使用内存映射文件与按位位置驱动的块解码（避免自引用借用），
  每轮校验各声道块等长、样本范围（U8 0..255 / S16 -32768..32767），`next_pcm` 归一化为 f32；
  `seek` 因无索引从头线性解码到目标；`decode/mod.rs` 路由 `.shn`。扫描解析头/主机头/声明时长
  （`codec=SHN`、无损），读取 ID3v2/APEv2/ID3v1 文本与 APEv2 封面；扩展名白名单与 `variant`
  无损识别覆盖 `.shn`，APEv2 封面回退覆盖 SHN。
- **严格只读层**：`audio_test/shn.rs` 直接使用低层 `ShnDecoder`/`FileBitReader`，有界头部/命令/
  verbatim/资源 cap；`ContainerKind::Shn`（JSON `shn`）/`CodecKind::ShnInteger`；U8 证据按
  `s-128` 居中为 8-bit 有符号值；`FullFile` 解码到 QUIT 并核对已解帧数等于主机头声明帧数；
  `SeekSpan`/quick 因无 seek 表从头顺序解码到区间末（无全流校验和，quick 会重复解前缀）；
  请求 span 缺失/越界、截断、坏命令、版本/类型/声道/位深/有损/skipbytes 等明确报错。UI 增加
  SHN 容器/跳过文案、quick 顺序说明与测试。
- **夹具/验证**：`shn_fixtures.py` 由固定 LCG 种子独立生成 4 个 tracked 夹具：
  `shn_44k_16b_stereo.shn`（WAV 44.1k/16bit/2ch/12,345 帧，DIFF0..3、零块与尾块）、
  `shn_48k_16b_mono_qlpc.shn`（48k/16bit mono，QLPC order1/2+DIFF3/DIFF0/ZERO）、
  `shn_22k_8b_mono.shn`（22.05k/8bit u8，DIFF0 起始均值 128 + 中段 ZERO + 尾块）、
  `shn_44k_16b_aiff_mono.shn`（AIFF 44.1k/16bit mono，S16HL + 8 字节 SSND 子头跳帧）。开发期用
  本机 FFmpeg n9.1 解码 4 个夹具逐样本与生成 PCM 一致（FFmpeg 仅作测试 oracle；order-0 QLPC
  另有 Rust 单测按参考语义固定）。单测覆盖头字段/版本/类型/声道/命令/截断/坏主机头/有损
  bitshift/播放 seek/路由/扫描标签/严格层 FullFile/SeekSpan/quick/坏输入；`p3_bad_fixtures.py`
  增至 **161** 例并新增 SHN valid/bad 语料，fuzz 新增 `shn` 目标（播放+扫描+严格语料）与
  `pipeline` 的 `.shn` 路由。
- **边界**：仅 v2/v3 整数、filetype 2/3/5、mono/stereo、WAV/AIFF 头；无 24-bit/其他 filetype；
  非零 `H_skipbytes` 拒绝；无流校验和；无 seek 表（seek/SeekSpan/quick 线性从头解码，长文件
  quick 代价高）；不改变生产分类、目标、试算或写入。

## 6. 下一步（已落盘路线）

1. **证据拆分（Rust A1 已完成）**：`EvidenceReport` 已把 `band_limit_cliffs`、`mirror_images`、
   `fixed_conversion_tones`、`ultrasonic_content`、`insufficient` 分开；固定尖峰不再直接等同
   “疑似升频”，超声能量只作描述量。后续只在只读 IPC/UI 展示这些字段；数据契约见
   [原型方案 §8](audio-test-prototype-plan.md)。
2. **扩充有真值的校准集**：补充独立原生高解析/老母带/模拟转录/DSD 阴性，以及断崖、镜像、
   固定尖峰等不同类型正例；按发行簇分组、匿名 manifest 入库，先校准后冻结再跑留出集。当前
   1 个已知升频发行簇和 3 个模型负例簇不足以放行。
3. **A1 只读任务/IPC/CLI 与 A2 只读页已完成**：核心计算（§5.7）、任务/分页/过期/取消与 CLI
   （§5.8）、第五页签文字证据/256 点频谱曲线图与声道切换/多路径与专辑范围/分页/取消/旧 daemon
   降级（§5.9）、quick 抽样模式与覆盖率提示（§5.10）已接入；下一步做真实显示环境验收，不接
   目标/试算。
4. **平台与后续阶段**：Windows 实机验证文件身份/共享冲突/reparse point；可选在允许 release/fuzz
   构建后运行 `audio_test` campaign；高采样率证据算法调整（80 kHz 断崖上限、`STANDARD_RATES`、
   NFFT/窗口与阈值校准）在格式覆盖之后单独评审；校准评审通过后才讨论生产分类/目标与 A3 试编码，
   P4 故障注入继续独立进行。任何阈值/算法变更重跑 P0/P2/P3/v2 bench 与相关 pilot 记录。
