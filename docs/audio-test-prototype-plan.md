# 音频测试与降采样：原型测试方案

状态：**P0/P2/P3、A1 只读引擎（核心 + 任务/IPC/CLI）与 A2 只读页（含频谱曲线图、多路径/专辑范围选择、quick 抽样）已完成；A2 真实显示环境验收待做；P1 观察/复核与 v2 断崖优先检测器已实现，但校准放行仍关闭（原型阶段）**。上游设计：[实施计划](audio-test-plan.md) · [风险与边界测试](audio-test-risks-and-tests.md)。
原型基线：`e0802f9`。结果见[原型测试结果](audio-test-prototype-results.md)。

## 1. 目的与边界

本方案把实施计划中 A0/A1/A3 的关键假设拆成可在主程序之外快速执行的实验，先回答“算法和
转换链路是否值得进入产品实现”，再决定 A1/A2/A3 的实现顺序。

- 原型不接入 daemon、IPC、UI 或数据库写入路径，不改 `player.spectrum`、`slim`、`decode`
  的现有行为。
- 所有合成夹具使用固定种子和版本；所有输出写入独立临时目录。真实音频校准另行授权，只读，
  不修改文件、标签或曲库，不上传网络。
- 原型结果只用于验证假设和筛选参数，**不把原型阈值写成生产默认值**。
- 正常验证使用 `scripts/audio_test_proto/`；真实文件故障注入和写入测试在 A4/A5 前单独进行。

## 2. 第一阶段：合成夹具与频谱原型

### 2.1 夹具生成器

新增 `scripts/audio_test_proto/generate_fixtures.py`，生成确定性的 PCM 数组/临时音频文件、
参考真值和 SHA-256 清单；每次运行记录种子、NumPy/生成器版本和参数。

至少覆盖：

| 维度 | 原型夹具 |
|---|---|
| 采样率 | 44.1 / 48 / 88.2 / 96 / 176.4 / 192 kHz |
| 声道/位深 | 16/24 bit；单声道、双声道 |
| 原生高解析 | 20 kHz 以上真实宽带内容、自然缓降、老录音式低通 |
| 已知升频 | 44.1→88.2/96/176.4/192、48→96/192，多个插值器/滤波器 |
| 错误形态 | 镜像频谱、零阶保持升频、噪声整形、超声尖峰、抖动 |
| 声道反例 | 高频只在右声道、左右等幅反相、单声道相消 |
| 时间位置 | 30 kHz 10 ms 突发放在首窗、抽样空档、窗接缝、末尾不足窗 |
| 基础信号 | 静音、直流、单音、扫频、渐弱、脉冲、多频混合、极低电平 |
| 异常输入 | 截断/坏 CRC/声明长度错误/浮点/多声道（供后续严格解码原型使用） |

夹具 ID 对应风险测试文档的 `F/S/D/W` 编号。真值字段至少包含：声学来源、是否升频、原始
采样率候选、有效带宽、带外事件时间/声道/电平、预期目标、预期分类。

### 2.2 独立频谱分析原型

新增 `scripts/audio_test_proto/analyze_proto.py`，独立于主程序实现：

- 原采样率、逐声道处理；
- 85 ms 左右 Hann STFT 的中位/峰值/高分位汇总与候选边界检测；
- 短时（≤ 20 ms）峰值保持/残差带外检测，覆盖首尾、窗接缝和 10 ms 瞬态；
- 输出每个夹具的观测：截止候选、跌落 dB、过渡宽度、逐段支持/反例、带外命中与阻断原因；
- 对合成集输出按场景分组的通过/失败表与可复现实验摘要。

第一批原型断言：

1. 相同 PCM 的不同处理历史产生相同声学证据；
2. 原生低通/静音/单音/渐弱不被当作升频支持；
3. 10 ms 和 1 s 带外突发被短时层检出，否则进入不确定并拒绝目标；
4. 右声道单边高频、左右反相不被平均谱掩盖；
5. 96/192 kHz 源未被 48 kHz 中间处理影响（仅作为算法验证，不替代生产解码）。

## 3. 第二阶段：真实样本小规模试校准

在合成集稳定后，按风险文档 §3 分层选取 20–50 个独立来源的小规模 pilot：

- 现代高解析、老录音、古典/现场、电子、模拟转录、主动低通母带、有损后升频、DSD 转 PCM；
- 同一录音的剪辑、转码和升频版本必须留在一个分区，避免样本泄漏；
- 先调阈值，再冻结算法，最后跑留出集；
- 输出分层混淆矩阵、精确率/召回率/原生误报率、无法判断率和失败样例；样本不足只显示
  观测，不授予写资格。

真实素材必须另行确认授权与来源可核实性。只有商品标签或未知来源的文件只进观察集。

## 4. 第三阶段：离线滤波与编码台架

在候选依赖进入项目前，用独立台架验证：

- 允许组合的离线抗混叠滤波器：通带误差建议 ≤ 0.05 dB、目标奈奎斯特起阻带 ≥ 100 dB，
  实测各组合通带上界 `P(T)`；
- 输出帧数 `round(N_in × T / Fs)`（半帧向上）、首尾边界、滤波尾部、块大小变化；
- 量化前溢出/量化后饱和/抖动序列固定，重复运行与不同 CPU 路径成品逐字节一致；
- 候选 FLAC 编码器：Vorbis Comment 多值/未知字段、内嵌图片/歌词、STREAMINFO/SEEKTABLE、
  不支持区块拒绝、速度/内存/临时空间；未通过项不进入 A3；
- 实测 `D < S` 判定、`D ≥ S` 拒绝、备份期额外占用与净节省。

对应 `D01–D08`，任何一项未达标就保持“只读观测”，不开放替换。

## 5. 第四阶段：只读解码与安全原型

在 A1 实现前用隔离 harness 验证：

- 截断/坏包/CRC/帧缺口/NaN/中途变采样率必须失败，不退回容错跳帧；
- CUE span 边界、越界、错位跳过；引用失效先报错；不误读同名虚拟路径；
- 符号链接、目录联接点、硬链接、大小写/短长路径、Windows 卷+文件 ID；
- 分析/试算前后文件 SHA、DB、配置和 `library_revision` 完全不变；
- 播放中分析不阻塞实时音频；记录内存峰值、取消延迟和 I/O 行为。

在 Linux 和 Windows 分别跑；交叉编译不等于文件身份/锁/句柄实测。

## 6. 第五阶段：替换/回滚故障注入

用临时副本和独立 harness 模拟状态机：

`preparing → staged → backed_up → installed → applied → rolling_back → rolled_back`

覆盖每个关键切点的进程退出、I/O 错误、空间不足、DB 锁定、队列刷新失败；验证重启恢复
幂等、外部占位/篡改/换链冲突保留、备份同卷限制、永久清除拒绝回滚。该阶段只读真实曲库，
所有写入只用临时副本。

## 7. 原型进度与放行

- **P0（数组级已完成）**：夹具生成器 + 频谱原型 + 合成断言（32 夹具/56 断言通过，
  含 16-bit、边界估计、非理想升频、首/尾/接缝突发、扫频/衰减/短文件）。损坏容器/真实解码
  夹具归入 P3 的严格解码 harness，不在数组级频谱原型中伪造解码结果。
- **P1（观察/复核与 v2 重做已完成，未达放行）**：用户授权的 ACE-Music-V1-Flash
  `outputs/artifacts/` 9 个模型输出文件（3 组）在 v1 下 1/3 假阳性；用户授权 `~/音乐` 只读
  选取 40 个独立父目录组作观察（v1 37 wideband+3 insufficient）；用户提供的真实已知升频
  192 kHz/24-bit 专辑 13 首（1 个发行簇）在 v1 下 0/13 检出。按“断崖而非有无高频”重做
  `analyze_v2.py`：中位数窗口断崖（≥15 dB、≥120 dB/oct）、镜像（≥0.90）和固定 fs/4、3fs/8
  转换尖峰分开判定，`cliff_v2_bench.py` 7/7；复测 v2 模型直接 48 kHz 3/3 真阴性、派生
  48→96 kHz 2/2 命中候选、已知专辑 13/13 由 48/72 kHz 固定尖峰检出（**该专辑平均谱无合格断崖**，
  断崖单独仍会漏检）、本地 40 组 37 wideband + 3 bandlimited、0 疑似。缺少独立原生高解析
  阴性、正例和留出集，固定尖峰阈值未做多设备误报校准；**未调生产阈值、未达校准放行**，目标与
  生产疑似分类继续关闭。详见[原型测试结果](audio-test-prototype-results.md)。
- **P2（原型台架已完成）**：离线 Kaiser FIR 与 `flac`/`metaflac` 1.5.0 台架通过 6 个允许组合的
  响应、帧数、边界、元数据和损坏拒绝检查；真实 47 分钟 WavPack 文件流式内存测试通过（父进程
  峰值 113.1 MiB、解码子进程 8.35 MiB，47 分钟全程不随长度增长）。依赖选型和生产集成仍需单独评审。
- **P3（逻辑层核心与收尾已完成，Windows 实机待补）**：`crates/v1vid-core/src/audio_test/`
  已有严格 FLAC（Symphonia 包装，16/24/32-bit 整数 + STREAMINFO/声明帧数/时间戳/MD5 校验；可选前置 ID3v2
  同步安全长度校验并通过偏移媒体源跳过，供解码与 seek 使用）、严格 ALAC（MP4/M4A，Symphonia
  ISO/MP4 demux + 低层 ALAC 解码器，16/24-bit 1–8 声道、magic cookie/帧数/包时长核对，无流校验和，
  span 顺序解码）、严格 WAV PCM 变体
  （RIFF/RF64·BW64+ds64、Wave64 GUID/24B chunk、WAVE_FORMAT_EXTENSIBLE、16/24/32-bit
  整数与 float32/64，非有限浮点拒绝）、严格 AIFF/AIFF-C（大端 16/24/32-bit、sowt 小端、fl32/fl64，COMM/SSND 与帧数
  校验）、严格 CAF（LPCM 16/24/32-bit 整数与 float32/64 大/小端、ALAC 低层解码，或有损
  AAC/MP3/Opus 低层解码与 ESDS/OpusHead/pakt 裁剪/逐包帧校验；有界 CAF
  chunk/desc/pakt/chan/kuki/info 校验与首块 desc 要求）；FLAC/ALAC/WAV/AIFF/WavPack/CAF
  支持 1–8 声道并逐声道输出证据（无损多声道不做下混）、无损 WavPack 严格只读层（16/24/32-bit 整数含 shifted/int32 配置与 32-bit 浮点，标准及受支持
  custom 采样率，块头扫描不映射整文件，按块标记分组多声道 set 并校验首成员 `0x0D` 声道数/掩码，
  逐成员 CRC 门控解码含 int32/float 扩展 CRC，浮点 NaN/Inf
  拒绝，尾随 APEv2/ID3v1 边界校验；拒绝 hybrid/缺失或错配 channel-info/中途规格变化；DSD 1–8 声道
  （`0x0E` 块，逐块 CRC，逐声道位流，精确 1-bit span，`DsdCompression::WavPack`，无频域证据）与 Monkey's Audio 严格只读层（16/24-bit 单/双声道，
  16 MiB 有界头前缀、new-era/支持 old-era 容器头、有界帧窗口、逐帧 CRC 与 seek 表边界校验，
  拒绝 <3930/8/32-bit/多声道/畸形头/尾随垃圾）、True Audio 严格只读层（TTA1 format 1 整数 16–24-bit
  1–6 声道逐声道、有界头/seek 表 CRC32、低层 `oxideav-tta::decode_frame` 逐帧 CRC/声道/位深校验、
  可选 ID3v2 前缀与尾随 APEv2/ID3v1 边界、FullFile 全帧与帧对齐 `SeekSpan`/quick）、Shorten 严格只读层
  （不依赖 `oxideav-shorten` 的独立 v2/v3 整数驱动，U8/S16HL/S16LH、mono/stereo、领先 WAV/AIFF
  `VERBATIM` 头采样率/声明帧数校验、ZERO 静音/u8 均值 128/DIFF0..3/QLPC 参考公式、FullFile
  帧数核对与从头顺序 `SeekSpan`/quick、拒绝 v0/v1/其他 filetype/多声道/非零 skipbytes/有损
  bitshift）、无损采样率白名单扩展到
  352.8/384/705.6/768 kHz（FLAC frame header/Symphonia 上限 655350 Hz，故 FLAC 支持
  352.8/384；WAV/AIFF/WavPack/APE/TTA/SHN 支持全部四个；有损保持 ≤192 kHz；80 kHz 断崖搜索上限、
  `STANDARD_RATES` 与 NFFT/证据校准仍待后续算法阶段）、原生 DSD 只读位流层（DSF/DSDIFF raw/
  DST；DSF/DSDIFF 有界头与块校验、DSF 块填充/位序/可选 ID3v2 指针、DSDIFF PROP/FS/CHNL/
  CMPR/FRTE 校验与已知且唯一 CHNL 声道 ID，DST 通过低层 `decode::dst` 直接解码且失败拒绝；
  DSD64–1024：DSF channel type 1–7 到 6 声道、raw DSDIFF 1–8 声道、DST 1–6 声道逐声道，
  1-bit 位精确 CUE span/raw seek/DST 帧解码；WavPack DSD 1–8 声道（含多声道逐声道校验，首成员
  `0x0D` 缺失拒绝）经 `0x0E` 块逐块 CRC 解码并复用同一位切片；无容器校验和）、有损格式只读对照层（MP3/AAC/Opus，含 CAF 有损容器与 pakt 裁剪校验，使用与
  播放相同的底层解码器但不经 `decode::Reader` 的重采样/混音/容错路径；校验容器帧数、应用
  packet delay/padding trim、拒绝 NaN/Inf/不支持的 Vorbis 等；Opus mapping family 1 的
  3–8 声道按播放器相同的 Vorbis 环绕系数 downmix 为 stereo，并记录
  `downmixed_from_channels`；`lossy=true` 且不声称
  原始位深/采样率；损失格式无流校验和，`SeekSpan`/quick 顺序解码保证 codec 状态精确；
  有损 quick 仅一次解码首尾抽样包络并收集抽样区间，再在内存做等价两遍）、
  显式 `DsdObservation`（`spectral_analysis=false`，`channels=[]`，不输出任何 DSD 频域/源率
  证据；DSD 位流只读校验与后续频域校准分开）、
  共享标签校验、跨平台文件身份/快照、Track/CUE/引用源解析、有界流式取消/限额 harness；
  显式 `FlacSpanMode`（默认 `FullFile`：FLAC 全文件 MD5、WavPack 全块 CRC、APE 全帧 CRC；
  `SeekSpan` 可按 span seek 并提前停止，只验证覆盖帧/块 CRC 与精确 span 帧数；无损 PCM
  直接 seek；TTA 帧对齐并校验覆盖帧 CRC；SHN 从头顺序解码到 span 末；有损顺序解码到 span 末；DSD 只读覆盖位流/帧且不做频域推断）、`audio_test` fuzz
  目标与 WavPack/APE/TTA/SHN/PCM/有损/DSD 语料、坏夹具生成器、FLAC 与 WavPack 10 分钟长文件压力/取消
  测试；外部 `wvunpack`/`ffmpeg` 仅作夹具/对齐 oracle。Windows 实机行为仍待实测。
- **A1 只读引擎（核心 + 任务/IPC/CLI 已完成，A2 UI 待做）**：`crates/v1vid-core/src/audio_test/{spectrum,evidence}.rs`
  用 `StrictReader` + `realfft` 做两遍有界流式计算（最大窗 RMS → 活跃窗 Hann 单边平均 PSD），
  块间检查取消/限额并在两遍核对帧数与文件快照/身份/路径；`analyze_file`/`analyze_source`
  输出拆分证据 `BandLimitCliff`（含 `source_rate_candidates`/`non_standard`）、`MirrorImage`、
  `FixedConversionTones`、`UltrasonicContent`、`InsufficientReason`，并附容器/位深/源帧数；
  不输出生产分类或目标，不写 DB/配置/音频。`audio_test/task.rs` 的 `AudioTestJob` 使用按核心数
  配置的有界只读 worker 池（逻辑核数减 1、上限 32、不超过条目数；大文件优先调度；单飞缓存按
  同媒体同 span 复用；保持报告顺序，取消会唤醒等待者并回收线程），支持 `paths`/`high_rate`/
  `library` 范围与 `full`/`quick` 模式，逐项错误隔离；
  只保留 1 份完成报告，新任务立即作废旧 `job_id`/`report_id`，分页每页最多 50 条，取消绑定
  `job_id`。`library.audio_test.{analyze,status,result,detail,cancel}` 经 `Engine::dispatch` 注册，
  与扫描/响度/分类/整理/元数据/瘦身/引用变更双向互斥（只读检查可与播放共存），
  `ctl audio-test {analyze,status,result,detail,cancel}` 可用。7 个新常规单测（`audio_test` 共
  23 通过/4 ignored；另临时 XDG daemon/CLI 端到端验证分页、缺失路径逐项报错与源/配置 SHA
  不变）；`a1_align.py` 7/7 合成夹具与 Python v2 全字段按容差一致，另授权抽检 48 kHz 模型
  FLAC 与已知专辑标题曲（192 kHz，46,901,316 帧）0 差异；10 分钟 44.1 kHz/16-bit 双声道
  FLAC（26,460,000 帧）分析约 16.4 s、VmHWM 增约 3.2 MiB、取消延迟 <1 ms 量级、源 SHA 不变。
  Windows 实机与正式校准/留出集仍待做。
- **A2 基础只读页（已完成，图表/范围选择待补）**：`crates/v1vid-ui` 新增第五个工具页签
  `ToolsTab::AudioTest`（`app/services/audio_test.rs`、`app/view/tools/audio_test.rs`）。进入只读状态、
  不自动开工；按钮只提供当前曲目/高采样率/全部曲库 `full` 模式；运行中 250 ms 轮询、3 s 状态重试、
  按 `job_id` 取消；报告按 50 条分页并丢弃过期页面/状态回复；逐项展示错误、标称/观测规格、引用/CUE、
  复制路径及逐声道文字证据（断崖候选、镜像、固定尖峰、超声描述量、证据不足）；并带
  `spectrum_curve_dbfs`（每声道 256 点线性峰值保持 dBFS 曲线，不作为判定依据）的只读 canvas
  频谱图（0–Nyquist、-140–0 dBFS、断崖/固定尖峰竖线、左/右/叠加切换、`查看频谱`选条目），以及
  `read_only`/`calibrated=false`/曲库版本过期提示；旧 daemon 显示页签内不支持说明。无目标、试算、
  替换或写入控件；可搜索的多路径选择（默认仅高采样率、50 行上限、可清空）与专辑范围选择
  （按专辑勾选并合并曲目路径，通过 `scope=paths` 提交），picker/选择状态仅在会话内并进入
  `form_revision`。`模式：全曲复核 / 快速抽检` 支持 quick：最多 12 段 × 4 s 均匀含首尾、短曲
  合并重叠区间、分段 span 读取（FLAC/WavPack/APE/TTA `SeekSpan`，FLAC 不校验全文件 MD5、
  TTA/WavPack/APE 仅校验覆盖帧/块 CRC；SHN 与 ALAC 从头顺序解码到区间末；WAV/RF64/Wave64/AIFF 直接 seek；有损 quick 单次解码首尾抽样
  包络并只收集抽样区间（在内存做 RMS/PSD 两遍，避免每段从头重解码）；DSD 仅校验覆盖位流
  范围且不输出频域证据）、输出
  采样段数/覆盖率/帧数/有效秒/静音占比/实际区间，报告
  `complete=false` 并显示警告；`ctl audio-test analyze --quick` 可用。多声道 Opus downmix
  条目显示 `2 声道（由 N 声道 downmix）` 与只读下混说明。只读报告支持按标题/路径/
  条目 ID 搜索、按证据类别（断崖/镜像/固定尖峰/证据不足/DSD 只读/跳过/错误）、标称规格（高采样率
  >48k/≤48k/未知/标称与观测不一致）筛选，并按最大断崖跌落或标称采样率排序；筛选在 daemon 端
  全报告分页前完成，不改证据/目标/写入。`ctl audio-test analyze --quick` 可用；`cargo test
  -p v1vid-ui` lib 491 通过/2 ignored（另 37 个 headless 通过），workspace clippy/fmt 通过。
- **P4**：替换/回滚故障注入；为 A4/A5 提供实测基线。

每个阶段的结果都记录：提交、平台、工具版本、种子/参数、夹具或样本数量、预期与实测、
前后哈希、失败复现、内存/耗时和未测项。只有通过相应放行条件，才进入下一阶段。

## 8. v2 证据拆分与后续接入路线（A1 与 A2 只读页已实现；显示环境验收待做）

v2 原型验证了断崖、镜像和固定转换尖峰各自有独立价值。`analyze_v2.py` 仍保留旧的
`suspected_upsample` 字段仅供既有 pilot 对照；Rust A1 核心已按下列证据拆分输出，禁止把不同证据
混成一个“真假 Hi-Res”结论，也不输出生产分类/目标：

| 输出项 | 内容 | 结论边界 |
|---|---|---|
| `band_limit_cliff` | 边缘频率、跌落 dB、斜率 dB/oct、标准源率候选（80%–103% 奈奎斯特）、是否非标准 | 标准源率断崖可给“疑似由低采样率升频”证据；母带低通/原生窄带不可区分 |
| `mirror_image` | 标准源率、上下频带相关、衰减 dB | 廉价/非理想重采样的镜像证据，不等同断崖 |
| `fixed_conversion_tones` | fs/4、3fs/8 等窄尖峰位置与突出度 | 加工链/转换杂音证据，**不单独证明升频**，需与断崖/镜像分开显示 |
| `ultrasonic_content` | >24 kHz 相对/绝对能量、平坦度等描述量 | 只作观测，不能因“有/无超声”判真伪 |
| `insufficient` | 活跃时长/激励/覆盖不足 | 不允许推断 |

- UI/CLI 文案按证据分列（例如“检测到标准源率断崖/镜像/加工链固定尖峰/仅有超声能量”），不把
  “有超声能量”等价成高解析，也不把固定尖峰等价成升频实锤。
- 生产 `suspected_upsample` 分类与目标联动在 P1 校准通过前保持关闭；v1/v2 分类字段只用于原型
  对照，不作为产品结论。

### 8.1 P1 校准集要求

- **正例**（按原始录音/发行簇分组）：44.1/48→88.2/96/176.4/192 的典型陡崖升频、廉价线性/零阶
  保持镜像、96→192 等中间速率升频、固定转换尖峰加工链样本；每个正例注明来源、源率假设和
  证据类型（断崖/镜像/尖峰/组合），不只写“假 Hi-Res”。
- **阴性/对照**：可核实原生 88.2/96/176.4/192 录音、老母带/主动低通、模拟转录、DSD→PCM 噪声
  整形、不同转换器/声卡固定杂音、本地未知来源观察集（单列，不作真值）。
- 每个独立录音/发行簇只计一个观测单位；同源变体/片段留在同组。音频不入库，只保存匿名清单、
  特征、哈希和来源说明；先调阈值，再冻结，再跑独立留出集。
- 校准前必须报告每条证据的精确率/召回/原生误报和失败样例；样本不足继续只开放观察，不启用
  生产分类或目标资格。

### 8.2 A1 Rust 只读实现顺序

1. **已完成（`c41f36c`）**：纯 Rust 证据计算在 `core/src/audio_test/{spectrum,evidence}.rs`：
   `StrictReader`/`OpenFile` 两遍有界流式读取、块间取消、平均功率谱与拆分证据结构，不接试算/写入。
2. **已完成算法对齐，正式校准仍需样本**：`a1_align.py` 的 7/7 合成夹具按容差全部字段一致；
   另授权抽检模型 48 kHz 文件与已知专辑标题曲（192 kHz）各 1 个，0 差异；长文件
   26,460,000 帧双声道 FLAC 约 16.4 s、HWM 增约 3.2 MiB、取消延迟 <1 ms 量级；见结果 §5.7。
   算法对齐不等于校准放行，仍需 §8.1 的独立分层样本/留出集。
3. **已完成（`02400d9`、`714d1df`）**：只读任务/IPC/CLI（`AudioTestJob`、`library.audio_test.*`、
   `ctl audio-test`、报告分页/过期/取消及双向互斥）与 A2 基础只读页（第五页签、逐声道文字证据、
   分页、取消、旧 daemon 降级、未校准/过期提示、256 点频谱曲线及左/右/叠加切换）；**待补**：
   多路径/专辑范围选择与 quick/全曲模式；不提供目标试算按钮。A2 真实显示环境验收待做。
4. **已完成（DSD 只读位流）**：DSF / DSDIFF raw / DST 严格只读支持（`audio_test/dsd.rs`；
   DSF 1–6 声道、raw DSDIFF 1–8 声道、DST 1–6 声道逐声道）、WavPack DSD 1–8 声道
   （`0x0E` 块逐块 CRC、多声道逐声道，无频域推断）与 `DsdObservation` 报告标记；仅做容器与
   1-bit 位流/DST 解压校验，不输出 DSD 频域证据、源率候选或目标；DSD→PCM 观测抽取口径/校准留待独立评审。
5. **待做**：Windows 实机验证文件身份、reparse/共享冲突等路径行为；P4 故障注入和 A3/A4/A5
   写入阶段在校准与单独评审之后再进入。
