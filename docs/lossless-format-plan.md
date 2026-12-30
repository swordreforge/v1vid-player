# 无损格式补全计划

状态：**P1 实施中**（P0-1 ALAC、P0-2 32-bit/float、P0-3 WavPack hybrid、P0-4a 多声道播放/逐声道测试、P0-4b WavPack 多声道 set/mask 已完成；P1 首批 CAF（LPCM/ALAC 扫描/播放/音频测试严格层）、有损 CAF（AAC/MP3/Opus 严格只读层）、RF64/BW64/Wave64 播放/扫描/严格层、DSD-in-WavPack（DSD64–1024，单/双声道与多声道 0x0D mask 下混，播放/扫描/音频测试严格层）、多声道 DSF/DSDIFF（DSF channel type 1–7 到 5.1、DSDIFF CHNL 布局下混 stereo，播放/扫描/严格层）、TTA（TTA1 format 1 整数 16–24-bit，播放/扫描/严格只读层）与 Shorten（独立 v2/v3 整数驱动，WAV/AIFF 头，filetype 2/3/5 mono/stereo，播放/扫描/严格只读层）已完成，其余 P1 候选待排期；不改变生产分类、目标、试算或写路径）。
范围：播放/曲库扫描格式覆盖与 `audio_test` 严格只读层；不包含新增编码器、转码或替换流程。
基线：`99dc8f9`（2026-12-29）。

## 1. 目标与边界

从 Hi-Fi 曲库角度补齐常见无损格式与边界，按以下规则决策：

- 许可证优先：只引入许可证兼容的格式/实现，或按公开规范做净室实现；不复制 GPL/LGPL
  或其他不兼容代码。提案必须记录许可证、专利/二进制分发义务与夹具来源。
- 无损路径不静默降级：例如 WavPack hybrid 缺 `.wvc` 时不能把有损基流当作无损播放；
  不支持的情况必须明确拒绝或跳过，并给出原因。
- `audio_test` 仍是只读证据层，不使用播放 `decode::Reader` 的重采样/下混/回退行为；
  原始位深/采样率/声道保留到 probe；生产「疑似升频」分类、目标和 A3–A5 写入保持关闭。
- 已存在的 `symphonia`（MPL-2.0，不修改源码）、`oxideav-wavpack`、`oxideav-ape`、
  `oxideav-tta`、`rusty-opus`、`fdk-aac-rs` 依赖继续复用；不因新格式引入许可不明确的实现。
- 真实曲库只读；测试夹具必须自行合成或来自许可证兼容来源，不提交私有文件名/路径。

## 2. 现状与缺口

| 格式 | 播放/扫描 | 音频测试严格层 | 主要缺口 |
|---|---|---|---|
| FLAC | Symphonia，16/24/32-bit；多声道按布局下混 stereo | 16/24/32-bit 整数、1–8 声道逐声道，352.8/384 kHz | 无 |
| ALAC（M4A/MP4） | Symphonia ALAC；多声道按布局下混 stereo；扫描记 `ALAC`/`AAC` | 16/24-bit、1–8 声道逐声道，顺序 span/quick | 无 |
| WAV / RF64 / BW64 / Wave64 | Symphonia WAV（RIFF）；`decode/wave.rs` 播放 RF64/BW64/Wave64 PCM/float（多声道按布局下混 stereo）；扫描含 `wav`/`rf64`/`bw64`/`w64` | 16/24/32-bit 整数、32/64-bit 浮点、1–8 声道逐声道，RF64/BW64+ds64 与 Wave64（严格只读层） | 无 |
| AIFF / AIFF-C | Symphonia AIFF/AIFC（≤3.0 下混 stereo，>3 声道拒绝）；扫描含 `aif`/`aiff` | 16/24/32-bit 整数、fl32/fl64、1–8 声道逐声道 | `.aifc` 扩展名扫描；播放 >3 声道无标准布局 |
| WavPack | 16/24/32-bit 整数/float；多声道 PCM/DSD set 按首成员 `0x0D` speaker mask 布局下混 stereo，无可用/精确 mask 明确拒绝；DSD64–1024（`0x0E` 块解码，PCM 经共享抽取到 176.4 kHz，多声道下混 stereo，native/DoP 输出 MSB-first `DSD_U32_BE` 且仅 mono/stereo，每声道字节数为 4 倍数）；hybrid 拒绝 | 16/24/32-bit 整数（含 shifted/int32 profile）、32-bit 浮点、1–8 声道逐声道，按 set 分组并校验 `0x0D` 声道数/掩码；DSD 1–8 声道（DSD64–1024，逐块 CRC、逐声道位流、精确 1-bit span、无频域推断），`DsdCompression::WavPack`；拒绝 hybrid | 无（raw/native/DoP 多声道不支持） |
| APE | 16/24-bit 整数（格式本身不定义 32-bit）；多声道明确拒绝 | 16/24-bit 单/双声道 | 多声道（oxideav/格式支持有限） |
| DSF / DSDIFF | DSD64–1024；DSF channel type 1–7（1–6 声道，5.1）按声道布局下混 stereo；DSDIFF raw 1–8 声道、DST 1–6 声道按 CHNL 声道 ID 布局下混 stereo；raw/native/DoP 仅 mono/stereo（多声道走 PCM） | 位流/容器/DST 只读校验，逐声道，无频域推断；DSF channel type/声道数一致与 DSDIFF CHNL 已知且唯一声道 ID 校验；DSF 最多 6 声道、raw DSDIFF 最多 8 声道、DST 最多 6 声道 | 无（raw/native/DoP 多声道不支持） |
| CAF | Symphonia CAF 播放（LPCM/ALAC 等）；扫描含 `caf`，读取 desc/data/pakt/info | 严格只读 LPCM（16/24/32-bit 整数、float32/64，大/小端，1–8 声道）、ALAC（低层解码器，pakt/壳校验）与有损 AAC/MP3/Opus（低层解码器，ESDS/OpusHead、pakt priming/remainder/帧校验、Opus 多声道下混），FullFile/SeekSpan/quick | 无 |
| TTA | `oxideav-tta` 0.0.6：TTA1 format 1 整数 16–24-bit mono/stereo 播放（format 2/3、>2 声道明确拒绝，无声道布局），内存映射逐帧解码，损坏 seek 表 CRC 仅线性播放并拒绝 seek；扫描解析 TTA1 头/seek 几何、ID3v2/APEv2/ID3v1 标签/封面并标记无损 | TTA1 format 1 整数 16–24-bit 1–6 声道逐声道；自解析有界头/seek 表 CRC32 + 低层 `oxideav-tta::decode_frame` 逐帧 CRC；可选 ID3v2 前缀、尾随 APEv2/ID3v1 边界校验；FullFile 全帧校验、SeekSpan/quick 帧对齐并校验覆盖帧 | 8-bit/format 2/format 3 拒绝；播放多声道不支持（头部无布局）；无全文件校验和 |
| Shorten | 独立驱动 `decode/shn.rs`：v2/v3 整数 `u8`/`s16hl`/`s16lh` mono/stereo，领先 WAV/AIFF `VERBATIM` 头提供采样率/声明帧数；`ZERO`=静音、u8 初始均值 128、DIFF0..3/QLPC（5 位小数、v2 offset 32、参考 order-0 `mean+1`）；拒绝 v0/v1、其他 filetype、>2 声道、非零 `H_skipbytes` 与有损 `BITSHIFT`；线性顺序解码/seek（无 seek 表）；扫描读取 ID3v2/APEv2/ID3v1 标签及 APEv2 封面并标记无损 | 独立低层驱动 `audio_test/shn.rs`：`ContainerKind::Shn`/`CodecKind::ShnInteger`，有界头/命令/verbatim 解析，WAV/AIFF 头率/声道/位深/声明帧数校验，逐块 predictor/历史/均值状态，u8 居中 128 输出，FullFile 全块/QUIT/帧数校验、从头顺序 SeekSpan/quick（无全流校验和） | 仅 v2/v3、filetype 2/3/5、mono/stereo、WAV/AIFF 头；无 seek 表（seek/span 线性解码）；无 24-bit/其他 filetype；非零 skipbytes 拒绝 |
| TAK | 不支持 | 不支持 | 可行性/供应链评审完成（2026-12-30）：无官方码流规范；`tak-rs` 0.1.0 MPL-2.0 可作候选但发布版缺 master 修复且采用率低，暂缓接入；FFmpeg LGPL 解码器不使用 |
| WMA Lossless / TrueHD / DTS-HD MA | 不支持 | 不支持 | 专有/专利格式，不纳入 |

ALAC 与现有 AArch/测试限制说明：

- ALAC 播放已通过 Symphonia 进入播放路径，但缺少明确夹具回归与扫描无损识别。
- 现有 `audio_test` 把 M4A 的 AAC 走有损对照；ALAC 必须走无损整数严格路径，不能用
  有损浮点路径代替。

## 3. P0 实施顺序与验收

### P0-1 ALAC 严格只读与扫描识别

实施：

1. 新增 `audio_test/alac.rs`：Symphonia ISO MP4 demux 直接读取轨道，低层 ALAC 解码器
   直接解码（不经过 `decode::Reader`），按 packet 顺序消费并核对：
   - 仅 ALAC codec；MP4/M4A 容器；有限且非零声明总帧数；
   - 采样率走无损白名单（22.05–192 kHz，后续高采样率同层扩展）；首版单/双声道；
   - 位深 16/24/32-bit，解码输出的 32-bit 左对齐样本按位深还原为整数平面；
   - 每包解码失败/空包/重复或缺口时间戳/超过声明帧数立即失败；
   - FullFile 必须解出声明帧数；SeekSpan/quick 顺序解码并精确截取 span，保证 codec 状态
     与 CUE 边界准确；尾包/声明帧数不一致报错；
   - 容器/标签尾部等结构错误不吞掉；与现有 Lossy/FLAC 路径一致接入 `StrictReader`、
     `AudioChunk`、`AudioProbe`、`EvidenceReport`、job/quick/UI 格式显示。
2. `ContainerKind`/`CodecKind` 增加 ALAC 标识；UI 报告显示 `alac` 与整数位深，
   quick 文案更新（ALAC 顺序解码覆盖 span，无全流校验和）。
3. 扫描：M4A/MP4 通过 lofty `Mp4Properties::codec()` 识别 ALAC，写入 `Track.codec`
   （或等价无损识别信号），不再只靠码率阈值判断 M4A 是否无损；AAC 仍是有损。
4. 夹具：用 `ffmpeg` 仅作为测试夹具生成器，生成 tracked 的 48 kHz/16-bit 与
   96 kHz/24-bit ALAC（可加 32-bit 验证），另生成畸形/截断/破包样本用例；
   验证解码 PCM 与 ffmpeg 参考一致。
5. 测试：probe/位深/声道/全流/span/quick/CUE、坏夹具（截断、非 ALAC MP4、声明长度
   不符、坏 packet、超限声道/位深/采样率）、UI 显示/跳过文案、fuzz 语料更新。

验收：ALAC 测试夹具在 `audio_test` 返回整数样本、完整帧数与 span 精确一致；MP4 AAC
仍走有损路径；扫描将 ALAC 稳定判为无损且不把 AAC 误判为无损。

### P0-2 32-bit 与浮点无损

实施：

- FLAC 严格层允许 32-bit（Symphonia 已输出左对齐 S32；按位深去移位），补夹具/坏位深用例。
- WavPack 严格层允许 32-bit 整数与 float（逐块 CRC/有界窗口不变；float 走低层 f32 输出，
  拒绝 NaN/Inf），保留 hybrid/multichannel/DSD 拒绝，补测试。
- APE 格式只定义 8/16/24-bit，不存在 32-bit 样本；严格层继续明确拒绝 32-bit（不做无效扩展）。
- 播放层核对 32-bit/float 归一化与 bit-perfect 输出语义；不改变既有 16/24 输出。

验收：新建 32-bit/float tracked 夹具可 FullFile/SeekSpan/quick；坏位深、NaN/Inf、CRC
损坏失败；播放/测试样本与参考 PCM 一致。

### P0-3 WavPack hybrid 不静默降级

实施：

- 播放 `decode/wavpack.rs` 检测 block hybrid 标志；没有读取 `.wvc` 时不播放有损基流，
  返回明确错误（含 hybrid/需要 `.wvc` 信息），扫描到的文件仍可列出但播放给出原因。
- 音频测试继续明确以 `unsupported_codec` 跳过 hybrid；补播放/扫描/音频测试回归测试。
- 后续若单独实现 `.wvc` 校正文件支持，再移除该拒绝并增加逐样本 bit-exact 验收。

验收：hybrid `.wv` 不再被当作无损播放；普通 `.wv` 与既有 WavPack 测试不回退。

### P0-4 多声道无损

P0-4a 已落地，策略相对初稿调整如下：

- 播放保持 stereo 输出；Symphonia `Channels::Positioned` 按扬声器位置下混（新增
  `src/downmix.rs`），FL/FR 直通、中置/后置/侧置 `1/√2`、LFE 丢弃；不复用 Vorbis
  声道顺序假设，也不默默取前两声道。
- `Channels::Discrete` >2（AIFF >3）与多声道 APE 明确拒绝；多声道 DSF/DSDIFF 按
  `downmix.rs` 下混 stereo（见 P1 多声道 DSD 条目）。
- `audio_test` 改为**逐声道分析**：FLAC/ALAC/WAV/AIFF/WavPack 允许 1–8 声道，保留源声道数与
  每声道证据，不做下混（`downmixed_from_channels` 只留给有损 Opus）；UI 多声道显示
  动态 `声道 N` 按钮与逐声道说明。
- P0-4b WavPack：播放按 `StreamIndex` set 分组逐成员解码并按 `0x0D` 的 Microsoft
  WAVE channel mask 映射到 `downmix.rs` 布局下混 stereo；无 0x0D、mask 为 0、掩码位数
  与声道数不符、缺少 FL/FR 或成员规格变化明确拒绝，不截前两路。严格层按块标记分组 set，
  逐成员 CRC 门控解码并交错源声道，首成员 `0x0D` 校验声道数与 mask 合法性（无 mask 时
  仅逐声道分析仍可接受），同时接受 wavpack 5.x 常见的 16/24-bit shifted/large-int32
  `0x09` 配置并校验 profile 存在/格式。

验收：5.1 FLAC/ALAC/WAV/WavPack 播放首帧按布局产生预期下混样本；5.1
FLAC/ALAC/WAV/AIFF/WavPack 严格层返回 6 个逐声道证据、FullFile/SeekSpan/quick 一致；
>3 AIFF、多声道 APE、多声道 DST 及畸形/无 mask WavPack 明确报错/跳过。

## 4. P1 候选

P1 首批（2026-12-29）：已完成 **CAF（LPCM/ALAC）扫描/播放/严格只读层** 与
**RF64/BW64/Wave64 播放/扫描**。CAF 扫描解析 `desc`/`data`/`pakt`/`info` 并识别
LPCM/ALAC/FLAC/AAC/MP3/Opus 标签；播放走 Symphonia CAF；严格只读层要求 `desc`
首个 chunk、有界 chunk 校验、零 edit-count、packet table/remainder/有效帧一致性，
LPCM 直接输出原生整数/浮点，ALAC 复用低层 ALAC 解码并校验 cookie/包表/尾包裁剪。
`decode/wave.rs` 以有界 chunk 解析支持 RF64/BW64/Wave64 的 PCM 16/24/32-bit、
float32/64 与 WAVE_FORMAT_EXTENSIBLE 声道布局下混（输出采样级 seek）。

P1 后续（2026-12-29）：已完成 **DSD-in-WavPack**（DSD64–1024 单/双声道，含 stored/fast/high
三种 `0x0E` 负载模式）。依赖 `oxideav-wavpack` 0.0.7（MIT，随 `oxideav-core` 0.3.0 MIT）
复用其块层与 CRC 门控 DSD 解码；播放 PCM 路径将 WavPack MSB-first 1-bit 字节反序后送入共享
`ChannelFilter`（176.4 kHz/24-bit 输出），native/DoP 以 MSB-first `DSD_U32_BE` 原始组输出
（每声道字节数必须为 4 的倍数）；当时多声道 DSD WavPack 明确拒绝（2026-12-30 已补齐）。扫描通过首块探针识别 `.wv` DSD
（`codec=DSD`、1-bit 时钟、声道、时长），`scan.rs::is_dsd` 覆盖 DSD `.wv` 的 CUE 防护。严格只读层
复用 `audio_test/dsd.rs::slice_dsd_bits`，校验块头/标志/速率、逐块 CRC 与精确位跨度，
`CodecKind::WavPackDsd` 与 `DsdCompression::WavPack` 进入报告/JSON/UI，仍不启用 DSD 频域证据。
测试夹具为确定性合成 DSF 经外部 `wavpack` 5.9.0 生成（仅测试夹具工具，不是运行时依赖），
并与 `wvunpack -r` 原始位流哈希交叉核对：`dsd64_tone.wv`（多 set/fast）、`dsd64_stored.wv`
（stored）、`dsd512_stereo.wv`（DSD512）及 `dsd64_mc4.wv`（4 声道拒绝用例）。

P1 后续（2026-12-30）：已完成 **多声道 DSF/DSDIFF**。DSF 校验 `channel type`
1–7（mono/stereo/3ch/quad/3.1/5.0/5.1）与 `channel num` 一致；DSDIFF 解析 CHNL
声道 ID（`SLFT`/`MLFT`、`SRGT`/`MRGT`、`C`、`LFE`、`LS`、`RS`；`C000`–`C999`
仅接受于严格层逐声道校验），多声道播放按文件实际声道顺序映射到扬声器位置后经
`downmix::downmix_positions_to_stereo` 下混 stereo，缺前左/右或重复/未知 ID 明确拒绝；
raw/native/DoP 直通仍只接受 mono/stereo，多声道自动走 PCM 下混。严格层逐声道保留
位流，DSF 支持 1–6 声道、raw DSDIFF 1–8 声道、DST 1–6 声道，仍不做 DSD 频域推断。
新增 tracked `dsd64_51.dsf` / `dsd64_51.dff`（确定性合成 5.1 DSD64 位流，seed
`20261230`）与坏夹具/语料（channel type/计数不一致、未知/重复 CHNL ID、超 8 声道等）。

P1 后续（2026-12-30）：已完成 **多声道 DSD-in-WavPack**。播放按 set 成员逐个 CRC 门控解码
并交错为源声道，再以首成员 `0x0D` speaker mask 经 `downmix::downmix_wave_mask_to_stereo`
下混 stereo；缺 0x0D、mask 为空或声道位置数不匹配（如 `dsd64_mc4.wv` 仅 FL/FR mask）明确拒绝；
raw/native/DoP 直通仍仅 mono/stereo。严格只读层复用多 set 分组与同一位切片，支持 DSD64–1024
1–8 声道逐声道位流、逐块 CRC、FullFile/SeekSpan/quick 精确位跨度，首成员 `0x0D` 声道数/掩码
校验及缺失拒绝，仍不启用 DSD 频域证据。新增 tracked `dsd64_51.wv`（由 `dsd64_51.dsf`
经外部 `wavpack` 5.9.0 生成，`wvunpack -r` 校验；测试与同源 DSF 逐位流和 PCM 下混对齐，
同时保留 `dsd64_mc4.wv` 为部分 mask 播放拒绝与严格逐声道有效用例）及坏夹具/语料。

P1 后续（2026-12-30）：已完成 **Wave64 严格只读层**（`ContainerKind::Wave64`）。严格层按
Wave64 GUID 头（40 字节）与 24 字节 chunk 头/8 字节对齐解析，有界读取 `fmt`/`data` 及未知
chunk，验证声明大小与文件长度、chunk 边界、重复/缺失块、数据块 block align；复用 WAVE
`WAVE_FORMAT_EXTENSIBLE`/PCM 整数 16/24/32-bit/浮点 32/64 解码与逐声道证据，支持直接
帧级 seek/span 与 FullFile/SeekSpan/quick 同路径报告（无容器校验和）；拒绝畸形 chunk、
越界/截断/尾随字节与超大 fmt。坏夹具与 fuzz 语料新增 `valid_wav64_16b.w64` 及坏示例。

P1 后续（2026-12-30）：已完成 **TTA 播放/扫描与严格只读层**。播放 `decode/tta.rs` 依赖 `oxideav-tta 0.0.6`
（MIT，`default-features = false`）的帧原语，映射整个文件并逐帧解码（16–24-bit 整数，1–2 声道）；
format 2（密码）/format 3（浮点）、8-bit、>2 声道明确拒绝，TTA1 头部没有声道布局故不做多声道
下混；seek 精确到帧内样本偏移，seek 表 CRC 损坏时保持线性播放但拒绝随机 seek。扫描 `scan/track.rs`
解析可选 ID3v2 前缀、TTA1 头与 seek 几何、ID3v2/APEv2/ID3v1 文本标签及 APEv2 封面，标记 `TTA`
为无损并扩展音频扩展名白名单。严格层 `audio_test/tta.rs` 自行有界解析头/seek 表并验证 IEEE
CRC32、用低层 `decode_frame` 逐帧解码并校验帧 CRC/声道/位深范围，支持 1–6 声道逐声道证据、
FullFile 全帧校验与帧对齐 `SeekSpan`/quick、可选前置 ID3v2 与尾随 APEv2/ID3v1 边界校验，新增
`ContainerKind::Tta`/`CodecKind::TtaInteger`。夹具由 `scripts/audio_test_proto/tta_fixtures.py`
从确定性合成 PCM（固定 LCG 种子）经外部 `ffmpeg -c:a tta` 生成 3 个小 tracked 文件
（`tta_22k_16b_stereo.tta` 两帧、`tta_48k_24b_mono.tta`、`tta_51_48k_16b.tta` 六声道）；测试与
LCG 预期样本逐样本对齐、覆盖 seek/span/quick/坏头/坏 seek/坏帧/尾随垃圾/标签/多声道边界与
UI 文案；坏夹具脚本增至 150 例并新增 fuzz `tta` 目标与语料。

P1 后续（2026-12-30）：已完成 **有损 CAF 严格只读层**（仍为 `ContainerKind::Caf`，`CodecKind::{AacFloat,Mp3Float,OpusFloat}`、`lossy=true`）。严格层在既有 CAF chunk/pakt 校验上支持 `aac `（kuki 为 ESDS 描述符或 4 字节全零版本/flags 前缀，有界解析 ESDS/DecoderConfig/DecoderSpecificInfo 得到 ASC，校验 AAC 对象类型并拒绝重复/空 DSI）、`.mp3`（拒绝意外 kuki）与 `opus`（kuki 为 OpusHead，缺失时按 desc 声道数使用标准 family 0/1 布局；校验 OpusHead 声道与 desc 一致、48 kHz；多声道 Opus 复用播放的 Vorbis-surround 下混 stereo 并记录 `downmixed_from_channels`）。pakt 支持变长/定长 packet 表，按 `priming + valid + remainder == decoded packet frames` 校验并跨 packet 精确裁剪（Opus 在 pakt 关系不成立时可回退 OpusHead pre-skip），拒绝缺 pakt/变长无条目/大小或有效帧不符、非零 bits/flags、缺失或畸形 ESDS、截断与包帧数不符；解码复用 `lossy.rs` 的底层 fdk-aac/Symphonia MP3/rusty-opus 路径以及顺序 `FullFile`/`SeekSpan`/quick。新增由 tracked `tone.m4a`/`tone.mp3`/`tone.opus` 与 `opus_5_1.opus` 经 `scripts/audio_test_proto/caf_lossy_fixtures.py` 生成的 4 个 tracked CAF 夹具（`caf_aac_48k_stereo.caf`、`caf_mp3_48k_stereo.caf`、`caf_opus_48k_stereo.caf`、`caf_opus_51_48k.caf`），测试与源有损解码逐样本/切片对齐（含 5.1 downmix）、坏夹具/语料与 UI 文案/测试。

其余候选（待排期）：

| 项 | 许可证/路径 | 优先级理由 |
|---|---|---|
| TAK | 无官方码流规范；`tak-rs` 0.1.0 供应链/法务评审完成（见上），暂缓接入 | 小众无损，待上游修复/法务确认 |

### TAK 公开规范/许可证可行性审计（2026-12-30）

- **官方公开资料**：`thbeck.de/Tak/Tak.html` 将 TAK 容器称为专有格式；官方 TAK 2.3.3
  ZIP（2022-06-30）的 SDK 仅提供 Windows DLL 解码接口与 `takStream.pas` 容器源码，许可为
  freeware、仅限私人/非商业/教育科研用途，商业应用需作者书面许可；`takStream.pas`
  头部注明容器模块“Do with it, whatever you want”，但要求不得脱离 SDK 分发且修改版需标明
  非官方。该源码描述容器/帧头/CRC/元数据/seek 结构，**不包含音频压缩码流算法规范**。
- **码流规范现状**：未找到 Thomas Becker 发布的官方 TAK 音频码流规范；公开可用的解码实现
  长期只有 FFmpeg `libavcodec/takdec.c`（LGPL-2.1+，社区资料称其为逆向实现）及派生的
  `pure-tak-decoder`（同样取自 FFmpeg）。按本项目许可证策略，不能复制或静态并入这些 LGPL
  代码，官方 Windows 非商业 SDK/DLL 也不能作为跨平台运行时依赖。
- **新可选实现**：crates.io `tak-rs` 0.1.0（MPL-2.0，仓库 `Shizuku-in/tak-rs`，2026-12-15
  发布；纯 Rust、`#![forbid(unsafe_code)]`，无任何第三方依赖、无 build.rs/proc-macro；
  提供 TAK 1.x/2.x 编解码、1–6 声道、8/16/24-bit、seek、损坏恢复、APEv2 与 CUE 支持）。
  仓库 master 的 `docs/format.md`（MPL-2.0）是 “unofficial TAK format draft”，含帧/残差/预测/
  立体声/旧版 codec 0 规则与测试向量；**该文档未包含在 crates.io 0.1.0 包中**。
- **供应链/法务评审（2026-12-30）**：
  - **许可证**：crate 声明 MPL-2.0，`LICENSE` 为 MPL-2.0 全文，所有 `src/**/*.rs` 与
    `tests/*.rs` 带 `SPDX-License-Identifier: MPL-2.0`；`deny.toml` 已允许 MPL-2.0（与
    Symphonia 同样的文件级 copyleft）。若作为**未修改的外部 crate 依赖**使用，不 patch 进树，
    需更新 `THIRD_PARTY_NOTICES.md`、生成依赖表并保留 LICENSE；MPL-2.0 包含贡献者专利许可，
    但不覆盖第三方未知专利。
  - **来源独立性**：来源为单作者 `gkouen <mcrleo@foxmail.com>`、crates.io 发布者
    `Shizuku-in`（GitHub 账号 2026-09-07 创建，`github_username_matches=true`）；仓库 31 个
    提交全部集中在 2026-12-15（最后一个修复在 2026-12-21），无其他贡献者。源码为 Rust 独立
    模块结构（`predict/residual/stereo/legacy/frame`），全文未发现 FFmpeg/libav/Paul B Mahol/
    LGPL 标注或 FFmpeg 特有标识符（`xcode/uval/decode_subframe` 等），但仓库自述 `docs/format.md`
    为对 TAK 文件与自身解码器的独立分析，无法仅凭仓库证明完全 clean-room；TAK 无官方公开码流
    规范，仍有未公开逆向来源的残留法务风险。
  - **供应链安全**：crate 无依赖、无 `build.rs`、无 `unsafe`、无网络调用，库代码不执行外部
    进程；`tests/interop.rs` 仅在 ignored 测试中按环境变量调用外部 `TAKC`（Windows 参考编码器）
    作为 oracle，不进入运行时。`crates.io` 包校验和与 API 一致，包内容与 tag `v0.1.0`
    （signed tag，`.cargo_vcs_info` `4eba332`）除 Cargo 规范化文件外一致。
  - **发布版本滞后（阻断项）**：crates.io 0.1.0 停在 tag `v0.1.0`（`4eba332`），缺少 master
    之后 3 个提交：`fa80e10`（TAKC 频道滤波器最小长度，避免生成 TAKC 拒绝的文件）、
    `649747a`（格式草案文档）、`5d56aa5`（末帧长度按 14 bit 读取并忽略 2 bit；0.1.0 仍按
    16 bit 读取）。发布的 0.1.0 自身测试 **41 通过 / 1 ignored**（lib 10 + main 1 + CLI 2 +
    codec 8 + stream 18 + tags 2），clippy `-D warnings`/fmt 通过；但修复只在 master，若接入必须
    等上游发布含修复的新版本（当前 `deny.toml` 不允许 git 依赖，且不应在树内修改 MPL 文件）。
  - **成熟度/夹具**：crate 下载量仅 19（截至审计日），0.1.0 首次发布且仅一个维护者、无长期
    实战验证；`tests/data/*.tak` 注释为 TAKC 2.3.3/1.0.4 编码的合成信号，若采用需确认测试
    夹具再分发合规或改用我们自行生成的夹具；官方 TAKC 仅能作为本地测试 oracle，不能作为
    运行时依赖或打包分发。
- **结论**：**没有官方公开码流规范可直接做独立净室实现**；`tak-rs` 许可证兼容且技术/供应链
  结构简单，但 0.1.0 缺少 master 上的关键修复、采用率极低且来源无法完全证明 clean-room。
  评审结论为**暂缓接入**：等上游发布包含上述修复的新版本（如 0.1.1）并完成法务签字；
  接入前还需用官方 TAKC 2.3.3 生成 tracked 夹具做互操作验证（2.x stereo/multichannel、1.x
  legacy、24-bit、损坏恢复、seek），并用本地 fuzz/坏夹具覆盖其解析器；满足后再接播放/扫描/
  严格只读层。

### TTA 公开规范/许可证与供应链可行性审计（2026-12-30）

- **官方规范/许可**：`tta.sourceforge.net` 明确 TTA 为 royalty-free open audio format，
  公开格式说明（头部/seek/frame/CRC 结构）与压缩理论，并写明技术规范可用于私人和商业用途；
  官方软件/参考库为 GPL/LGPL，本项目不复制其代码。官方格式说明页面还注明内容为 FDL 1.2
  （仅作事实查阅，不复制文档原文）。公开官方规范 + 独立实现符合项目政策。
- **现有实现**：`oxideav-tta` 0.0.6，MIT（Copyright 2026 Karpelès Lab Inc. / Mark Karpelès），
  与项目现有 `oxideav-wavpack`/`oxideav-ape` 同一组织/维护者。仓库 85 个提交（2026-05-06 起），
  6 个 crates.io 版本，下载 6730 次（截至审计日）；crates.io 校验和与 API 一致，发布内容与
  仓库 HEAD（release 提交 `5cde0e2`）一致（仅 Cargo 规范化差异）。纯 Rust、`#![forbid(unsafe_code)]`、
  无 build.rs/网络/外部进程；`oxideav-core 0.3` 为默认 feature 的可选依赖，项目已使用同一
  0.3 系列。本地复测：**256 通过 / 0 ignored**（lib 243 + bitexact 2 + malformed 11），
  clippy `-D warnings`/fmt 通过；无二进制外部夹具（`tables/*.csv` 为 3+4 行数值表，源码内嵌）。
- **清洗室与残留风险**：crate README/源码声明 clean-room（`docs/audio/tta-cleanroom/` 为墙，
  只读 spec/tables/参考文档），并记录与独立 `ffmpeg` 二进制双向外围黑盒对齐、若干 spec 步骤
  手算测试及大量负路径/fuzz；`OxideAV/oxideav-workspace` 公开了严格的 clean-room 政策
  （禁止查阅/引用外部实现源码，仅允许 spec/行为 trace/黑盒验证）。但 `OxideAV/docs` 清洗室
  文档仓库在 GitHub 上不可访问（404/私有），无法独立复核 `spec/` 与 `tables/*.meta` 的
  Extractor 溯源；这是主要证据缺口，依赖同一 OxideAV 维护者既有信任链。
- **能力边界**：支持 TTA1 format=1 与 format=2（password 派生 `qm` 初始值）、整数 PCM
  16..=24-bit、1–6 声道；**拒绝 8-bit**（官方格式有 8-bit，crate 未支持）与 **format=3**
  （IEEE float，上游未定义）；seek-table CRC 损坏时只能线性解码，不能随机 seek；有 ID3v1/
  APEv2 尾部识别；提供流式/随机访问 API 与 CRC32 校验（帧/表/头）。
- **结论**：**可行，建议作为下一个接入候选**。许可证兼容（MIT）、官方规范允许商用、实现
  成熟度和测试覆盖好、与现有 OxideAV 依赖同源；接入时需按标准流程更新
  `THIRD_PARTY_NOTICES.md`/依赖表，并在我们的严格层显式处理 8-bit/format=3/多声道边界与
  自有 fuzz/夹具。

### Shorten 公开规范/许可证与供应链可行性审计（2026-12-30）

- **官方资料/许可**：Shorten 由 Tony Robinson/SoftSound 于 1993–1994 开发，公开技术报告
  *SHORTEN: Simple lossless and near-lossless waveform compression* 与 etree.org/shnutils
  文档；原始 `shorten` 3.6.1 参考实现/代码为免费非商业许可（LoC 格式描述：generally
  available for public non-commercial use），不能复制或并入 MIT 项目。基于公开算法文档/规范
  做净室实现符合项目政策，但官方没有类似 TTA 的现代统一许可声明，需按公开报告与行为规范
  做独立实现。
- **现有实现**：`oxideav-shorten` 0.0.6，MIT（Karpelès Lab Inc. / Mark Karpelès），同一
  OxideAV 维护者；仓库 77 个提交，2026-05-18 审计后 orphan 重建（`clean-room rebuild`），
  6 个 crates.io 版本（0.0.1/0.0.2 已 yanked），下载 2641 次；crates.io 校验和与 API 一致，
  发布内容与仓库 HEAD（release `9267373`）一致（仅 Cargo 规范化差异）。纯 Rust、
  `#![forbid(unsafe_code)]`、无 build.rs/网络/外部进程；`oxideav-core 0.3` 为可选依赖。
  本地复测：**516 通过 / 0 ignored**（31 个测试目标/套件），clippy 基本通过（仅 manifest
  `redundant_homepage` 警告）、fmt 通过；无二进制夹具，行为锚点由 spec 脚注手工构造。
- **清洗室与残留风险**：源码/README 声明按 `docs/audio/shorten/spec/` 净室重建，并有
  fixture-anchored 锚点、hostile-input 500+ 用例 fuzzer 与结构 fuzz；但清洗室 spec 文档同样
  位于不可公开访问的 `OxideAV/docs` 路径，无法独立复核；参考实现非商业许可，未发现其代码
  被复制（无原始 C 源码/标识符，测试不引用外部 `.shn` 二进制）。
- **能力边界（重要）**：仅完整覆盖 **v2/v3 整数 PCM**；**v1 直接拒绝**（`UnsupportedVersion`，
  参数块布局未固定），v3 的版本差异未验证（可达夹具只有 v2）；`H_filetype` 仅固定
  3 个编码：2=`u8`、3=`s16hl`（大端）、5=`s16lh`（小端）；其余 8 个标签
  （`ulaw`、`s8`、`s16`、`u16`、`s16x`、`u16x`、`u16hl`、`u16lh`）未固定/未支持；`SHNAMPSK` 尾部只能检测/剥离，内部
  seek 记录 schema 不解析（不能依赖其 seek）；编码端 `-q` 会产出有损（严格只读层必须禁用）。
  常见 etree CD 16-bit SHN 多数应可读，但不能宣称完整 Shorten 格式兼容。
- **结论**：**条件可行**。法律/许可证路径优于 TAK（MIT + 公开算法 + 独立实现），但与现有
  OxideAV 依赖同源且覆盖范围有限；若要接入，建议限定“严格层 v2/v3 + 支持 filetype 2/3/5、
  不支持 v1/其他 filetype/SHNAMPSK seek 时明确跳过”，并按普通整数 PCM 走 FullFile/顺序
  span；不建议为补齐 Shorten 全部历史变体投入大量工作。优先级低于 TTA。

### Shorten `oxideav-shorten 0.0.6` 实际 API/互操作复核（2026-12-30）

- **实际公开 API**（已解包复核 crate 源码与默认 feature）：
  - 头解析：`parse_stream_header(&[u8]) -> Result<ParsedHeader>`；`ShortenStreamHeader` 只有
    `version/filetype/channels/blocksize/maxlpcorder/meanblocks/skipbytes`，**无采样率、
    总帧数、校验和或编码器元数据**；代码明确拒绝 version 1（`UnsupportedVersion(1)`），
    version 2/3 共用六字段布局（v3 差异仍无真实夹具）；`filetype_pinned()` 仅识别
    `2=u8`、`3=s16hl`、`5=s16lh`（无 24-bit）；资源上限为 channels 1024、LPC order 1024、
    meanblocks 4096。
  - 解码：`decode_stream(&[u8])` 返回 `DecodedStream { header, verbatim, channels,
    stream_proper_len, quit_padding }`，一次把全部声道解到 `Vec<Vec<i32>>`；`StreamDecoder::new(&[u8])`
    / `decode_stream_iter` 按块流式返回 `DecodedBlock::Samples { channel, samples }` 或
    `Verbatim { bytes }`，吸收 `BLOCKSIZE`/`BITSHIFT`，`stream_proper_len`/`quit_padding`/
    `trailer_len` 在 QUIT 后可用；它不负责“每轮全声道等长”校验，且借用了输入切片。默认
    `registry` feature 还提供 `ShortenDecoder`（整文件缓冲为单个帧）与
    `ShortenStreamingDecoder`（持有完整压缩字节缓冲、按声道轮次出帧，并校验 QUIT 半轮/
    轮中变块长）。
  - sidecar/编码：`detect_shnampsk_trailer` / `split_off_shnampsk_trailer` 只校验尾部
    `len_u32 + SHNAMPSK + SEEK` 锚点并暴露 `seek_format_version`，**不解析** seek 记录或
    存留长度；`encode_stream` / `encode_stream_lossy` 仅接受 version 2/3，`write_verbatim_block`
    上限 64 KiB。
- **已复现的互操作问题**（用本机 FFmpeg n9.1 的 Shorten 解码器作为独立 oracle，临时探测
  夹具未入库）：
  1. **`ZERO`（function 8）语义错误**：格式/FFmpeg 将 `ZERO` 解为全 0 采样且该零块仍参与
     均值更新；crate 的 `fill_zero_block` 填入 `mu_chan`（如手工流 `[DIFF1 1000×4, ZERO]`
     时 FFmpeg 输出 `[1000×4, 0×4]`，crate 输出 `[1000×4, 250×4]`）。crate 编码器也会对
     非零常量块选 `ZERO`：4096 帧常量 1000 的流在 crate 中全为 1000，FFmpeg 解出后 3072
     帧为 0（从第 1024 帧起全部不一致）。真实文件中的静音/零块会因此被错误还原。
  2. **u8 初始均值错误**：FFmpeg/格式对 `H_filetype=2`（u8）把均值缓冲区初始化为 `0x80`
     （保持 u8 无符号范围中心）；crate `MeanEstimator` 对所有格式都从 0 初始化。手工
     u8 DIFF0 流（残差 `[-28,-18,-8,2]`）FFmpeg 输出 `[100,110,120,130]`，crate 输出
     `[-28,-18,-8,2]`；使用 DIFF0/ZERO 的真实 u8 文件会错位 128。
  3. **`H_skipbytes` 未实现**：FFmpeg 在参数块后跳过 `H_skipbytes` 个原始字节再要求
     `VERBATIM`；crate 的 encoder 只写字段而不写被跳过的原始字节、decoder 也不跳过。
     crate 生成的 `skipbytes=44` 流会被 FFmpeg 报 `missing verbatim section at beginning of
     stream`；把 `skipbytes` 置 0 后，同一 crate 生成的 WAV 包装 s16lh/s16hl/u8 变化信号
     流可与 FFmpeg 逐样本对齐。
  4. **版本/夹具**：README 的“accepts v1/v3”与实际头解析矛盾（v1 明确拒绝）；crate 测试
     只用 spec 脚注手工比特流或自编码回环，没有外部参考 `.shn` 夹具，无法发现上述语义
     偏差；错误语义的 `ZERO` 也会影响用 crate 自编码夹具做严格层验证的可信度。
- **对播放/扫描/严格层的额外硬约束**：
  - `ajkg` 头没有采样率/总帧数；必须有 `VERBATIM` 的 RIFF/WAVE 或 AIFF/C FORM 头才能得到
    采样率（无头原始流无法确定采样率，应拒绝）；扫描时长只能依赖头内 WAV 长度或全量解码；
  - 无容器 CRC/全流校验和；`SHNAMPSK` 内部 seek schema 未解析；播放 seek、CUE 和严格层
    `SeekSpan`/quick 都只能从头线性解码；`StrictReader` probe 若需要 `total_frames` 才能
    生成 quick 区间，将被迫在 open 阶段完整解码（quick 失去抽样收益）；
  - `StreamDecoder` 借用 `&[u8]`，做成拥有文件映射的 Reader 需要自引用/整文件拷贝
    （或改用会缓冲完整压缩文件的 `ShortenStreamingDecoder`）；多声道无布局，播放/严格层
    应先限定 mono/stereo；
  - 严格层现有整数证据只接受 16/24/32-bit，u8 需额外定义无符号 8-bit 的归一化与证据表示；
    `-q N` 会通过 `BITSHIFT` 产生有损/近无损流，严格无损路径必须检测并拒绝非零 bitshift。
- **结论**：**暂缓接入 `oxideav-shorten 0.0.6`**。这不是可忽略的边界缺口，而是主路径中
  `ZERO`/u8 均值与 `skipbytes` 的格式语义不一致，会使真实或自生成流在解码/互操作上出错。
  后续选项：向上游报告上述最小复现并等待修复版本（含外部参考夹具/FFmpeg 对照测试），或
  另行按公开算法说明做独立净室实现并用 FFmpeg/参考流做 oracle；在此之前不引入该依赖、
  不写 `.shn` 播放/扫描/严格层代码。本轮未修改代码或提交夹具。

P1 后续（2026-12-30）：已完成 **Shorten 独立驱动**（`decode/shn.rs`、`audio_test/shn.rs`、
`scan/track.rs`、`decode/mod.rs`），不引入 `oxideav-shorten` 或参考实现代码，按公开格式/算法
说明实现 v2/v3 整数路径：仅 filetype 2=`u8`、3=`s16hl`、5=`s16lh`，mono/stereo，要求领先
`VERBATIM` 为完整 WAV（`fmt `/`data` 头）或 AIFF/AIFC（`COMM`/`SSND` 头，按需跳过 8 字节 SSND
子头采样帧），从主机头读取采样率/声明帧数并校验声道/位深/帧对齐；拒绝版本 0/1、未知 filetype、
>2 声道、非零 `H_skipbytes` 与有损非零 `BITSHIFT`。解码公式按公开文档修正了 crate 的缺陷：
`ZERO` 产生全 0 采样并参与均值更新，u8 均值初始为 128，QLPC 系数 `svar(5)`、能量先于 order、
v2 `lpcqoffset=32` 与 `ZERO` 语义，参考 order-0 QLPC 预测 `mean+1`；`BITSHIFT=0` 无损路径；
每块轮转声道、等长校验、块级 `BLOCKSIZE` 只允许不大于当前值。播放端 `ShnReader` 映射文件、
按位位置逐块解码（避免借用自引用）、支持顺序线性 seek；`decode/mod.rs` 路由 `.shn`。扫描
`parse_file` 读取头/WAV-AIFF 头/声明时长，合并 ID3v2/APEv2/ID3v1 文本与 APEv2 封面并标记
`SHN` 无损。严格层 `audio_test/shn.rs` 用独立低层 `ShnDecoder`/`FileBitReader`（不经播放
`decode::Reader`），有界解析命令/verbatim/资源上限，校验样本范围（u8 居中为 `s-128` 供证据）、
FullFile 解码到 QUIT 并核对声明帧数、SeekSpan/quick 从头顺序解码到 span 末（无 seek 表/无流
校验和），新增 `ContainerKind::Shn`/`CodecKind::ShnInteger`。

夹具由 `scripts/audio_test_proto/shn_fixtures.py` 以固定 LCG 种子独立写出 4 个 tracked
`.shn`：`shn_44k_16b_stereo.shn`（WAV 44.1k/16/stereo/12,345 帧，覆盖 DIFF0..3、零块、尾块）、
`shn_48k_16b_mono_qlpc.shn`（48k/16 mono，QLPC order1/2 + DIFF3/DIFF0/ZERO）、
`shn_22k_8b_mono.shn`（22.05k/8 u8，DIFF0 起始均值 128 + 中段 ZERO + 尾块）、
`shn_44k_16b_aiff_mono.shn`（AIFF 44.1k/16 mono，S16HL + 8 字节 SSND 子头跳过）。开发期用本机
FFmpeg n9.1 对 4 个夹具逐样本解码核对全部一致（FFmpeg 仅作测试 oracle；order-0 QLPC 参考语义
另由 Rust 单测固定，已知 FFmpeg 旧 order-0 路径与参考程序不同）。测试覆盖合成 header/坏
version/filetype/channels/block/order/mean/skipbytes/命令/有损 bitshift/坏主机头/位深不匹配、
播放/路由/seek、扫描与标签、严格层全量/span/quick/坏输入；`p3_bad_fixtures.py` 增至 161 例并
扩充 fuzz `audio_test` 语料，新增 `shn` fuzz 目标与 `pipeline` `.shn` 路由；UI 更新跳过/quick/
容器标签文案与测试。限制：v0/v1 不支持，filetype 仅 2/3/5，无 24-bit，mono/stereo，必须有
WAV/AIFF 头，非零 `H_skipbytes`/有损 `BITSHIFT` 明确拒绝，无流校验和，无 seek 表（seek/span
线性从头解码），quick 可能从头重复解码。

明确不纳入：WMA Lossless、Dolby TrueHD/MLP、DTS-HD MA（专有/专利且缺少符合当前
许可证政策的公开净室路径）。

## 5. 文档与测试同步

每完成一个 P0 子项，同步更新本文件状态、`AGENTS.md` 对应格式/音频测试说明、
`docs/feature-status.md`、`docs/PROGRESS.md` 与 UI 文案；运行
`cargo fmt --all --check`、`cargo test -p v1vid-core`、受影响 UI/CLI 测试与
`cargo clippy --workspace --all-targets -- -D warnings`。不执行 release 构建或真实曲库写入。

## 6. 进度

| 日期 | 项 | 状态 | 说明 |
|---|---|---|---|
| 2026-12-29 | 计划落盘 | 完成 | 建立 P0/P1 范围、许可证边界与验收条件 |
| 2026-12-29 | P0-1 ALAC | 已完成 | 新增 `audio_test/alac.rs`（严格 MP4/ALAC 低层解码、整数样本、FullFile/SeekSpan/quick、帧数/包时长核对）；`ContainerKind::Alac`/`CodecKind::AlacInteger`；扫描用 `Mp4File` 属性区分 ALAC/AAC；新增 44.1k/16 mono 与 96k/24 stereo tracked ALAC 夹具（PCM 与源 FLAC/ffmpeg 一致）、坏夹具/语料、UI 文案与测试 |
| 2026-12-29 | P0-2 32-bit/float | 已完成 | FLAC 32-bit；WavPack 32-bit 整数/32-bit 浮点；APE 格式仅到 24-bit 不扩展；新增 tracked 32-bit/float 夹具、NaN 坏夹具、播放层测试；严格层/播放层与预期样本一致 |
| 2026-12-29 | P0-3 WavPack hybrid | 已完成 | 播放扫描首块与每块拒绝 hybrid（错误含 `.wvc` 说明），不再播放有损基流；音频测试继续 `unsupported_codec`；新增播放回归测试 |
| 2026-12-29 | P0-4a 多声道播放/逐声道测试 | 已完成 | 新增 `downmix.rs` 按 `Channels::Positioned` 下混（矩阵周期系数、LFE 丢弃）；Symphonia FLAC/ALAC/WAV 5.1 播放下混测试；AIFF >3、APE/WavPack/DFF 多声道明确拒绝；audio_test FLAC/ALAC/WAV/AIFF 1–8 声道逐声道证据 + 5.1 夹具与坏夹具/语料；UI 动态声道按钮与多声道说明 |
| 2026-12-29 | P0-4b WavPack 多声道 | 已完成 | 播放按 `StreamIndex` set 成员逐个 `decode_member_samples` 并交错，`0x0D` mask 经 `downmix::channels_from_wave_mask` 下混 stereo；严格层按块标记分组 set、逐成员 `decode_member_samples_muted` CRC 与逐声道证据，校验 `0x0D` 声道数/掩码并支持 16/24/32-bit int32/shifted profile；新增 5.1 24-bit 多 set tracked WavPack 夹具、坏夹具/语料、播放 seek 与严格层 span/rapid shape 测试；文档同步 |
| 2026-12-29 | P1 首批 CAF + RF64/BW64/Wave64 | 已完成 | 播放新增 `decode/wave.rs` 支持 RF64/BW64/Wave64 PCM/float 与多声道布局下混；CAF 播放走 Symphonia，扫描解析 CAF/Wave64/RF64/BW64 并标记无损；音频测试新增 `audio_test/caf.rs` 严格 LPCM/ALAC（chunk/pakt/chan/kuki/info、帧数/尾包裁剪，复用低层 ALAC）；新增 tracked CAF 5.1 LPCM 与 96k ALAC 夹具、坏夹具/语料、播放/扫描/严格层测试；文档同步 |
| 2026-12-29 | P1 DSD-in-WavPack | 已完成 | 升级 `oxideav-wavpack` 0.0.7（MIT，新增 DSD 块解码）；`decode/wavpack.rs` 支持 DSD64–1024 单/双声道（`0x0E` stored/fast/high，逐块 CRC，PCM 经共享抽取到 176.4 kHz，raw/native/DoP 输出 MSB-first `DSD_U32_BE`，多声道 DSD 明确拒绝）；扫描识别 `.wv` DSD 并设置 `DSD`/bit clock/时长，`is_dsd` 覆盖 CUE；严格层 `audio_test/wavpack.rs` 复用 `slice_dsd_bits`，支持 FullFile/SeekSpan/quick 精确位跨度与 `DsdCompression::WavPack`，仍无 DSD 频域推断；新增 tracked `dsd64_tone.wv`/`dsd64_stored.wv`/`dsd512_stereo.wv`/`dsd64_mc4.wv`、坏夹具/语料、播放/扫描/严格层/UI 测试；文档同步 |
| 2026-12-30 | P1 多声道 DSF/DSDIFF | 已完成 | DSF channel type 1–7 / 声道数校验与 DSDIFF CHNL 声道 ID 解析；多声道播放按声道顺序布局下混 stereo（`downmix_positions_to_stereo`），raw/native/DoP 仅 mono/stereo 并自动回退 PCM；严格层支持 DSF 1–6 声道、raw DSDIFF 1–8 声道、DST 1–6 声道并校验 channel type/CHNL ID，仍无 DSD 频域推断；新增 tracked `dsd64_51.dsf`/`dsd64_51.dff`、坏夹具/语料、播放/扫描/严格层测试；文档同步 |
| 2026-12-30 | P1 多声道 DSD-in-WavPack | 已完成 | 首成员 `0x0D` speaker mask 多声道 DSD set 逐成员 CRC 解码并下混 stereo，缺/部分 mask 播放拒绝，raw/native/DoP 仅 mono/stereo；严格层支持 DSD 1–8 声道逐声道位流/span/quick 与缺失 channel info 拒绝，仍无频域推断；新增 tracked `dsd64_51.wv`（由 tracked 5.1 DSF 生成）与坏夹具/语料、播放/扫描/严格层测试；文档同步 |
| 2026-12-30 | P1 Wave64 严格只读层 | 已完成 | 新增 `ContainerKind::Wave64` 与严格 `parse_w64`（GUID 头/24B chunk/8B 对齐、声明大小/边界/重复/缺失/对齐校验）；复用 PCM/float/WAVE_FORMAT_EXTENSIBLE 逐声道解码与 span/quick；新增合成 PCM16/5.1 夹具测试、坏容器测试、fuzz 语料 `valid_wav64_16b.w64` 及坏种子、UI 文案/测试；文档同步 |
| 2026-12-30 | P1 有损 CAF 严格只读层 | 已完成 | `caf.rs` 支持 CAF AAC（有界 ESDS/ASC）、MP3（无 kuki）与 Opus（OpusHead/缺省布局、多声道下混），校验 pakt priming/remainder/valid 与逐包帧数；复用 `lossy.rs` 底层解码与顺序 span/quick；新增 4 个 tracked CAF 夹具、衍生脚本、坏夹具/fuzz 语料、UI 文案/测试与文档 |
| 2026-12-30 | P1 TTA 播放/扫描/严格只读层 | 已完成 | 新增 `oxideav-tta 0.0.6`（MIT）与 `decode/tta.rs`（format 1 16–24-bit mono/stereo，逐帧解码/seek，拒绝 format 2/3/多声道，无声道布局）；扫描 TTA1 头/seek 几何与 ID3v2/APEv2/ID3v1 标签/封面并标记无损；`audio_test/tta.rs` 支持 1–6 声道逐声道、头/seek/帧 CRC32、FullFile/帧对齐 SeekSpan/quick、尾随标签校验；新增 3 个 tracked 确定性夹具与生成脚本、坏夹具/fuzz 语料/`tta` fuzz 目标、UI 文案/测试与文档 |
| 2026-12-30 | P1 Shorten 独立驱动（播放/扫描/严格只读层） | 已完成 | 新增不依赖 `oxideav-shorten` 的 v2/v3 整数独立驱动 `decode/shn.rs`（U8/S16HL/S16LH、mono/stereo、WAV/AIFF 头校验、正确 ZERO/u8 均值/QLPC、拒绝 v0/v1/未知类型/多声道/skipbytes/有损 bitshift、线性 seek）；扫描 ID3v2/APEv2/ID3v1/封面并标记 SHN 无损；严格层 `audio_test/shn.rs` 支持 FullFile 帧数核对与从头顺序 SeekSpan/quick；4 个 tracked 夹具由 `shn_fixtures.py` 生成并与 FFmpeg oracle 核对；`p3_bad_fixtures.py` 161 例、fuzz `shn` 目标/语料与 UI 文案测试；文档同步 |
