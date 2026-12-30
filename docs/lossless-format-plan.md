# 无损格式补全计划

状态：**P1 实施中**（P0-1 ALAC、P0-2 32-bit/float、P0-3 WavPack hybrid、P0-4a 多声道播放/逐声道测试、P0-4b WavPack 多声道 set/mask 已完成；P1 首批 CAF（LPCM/ALAC 扫描/播放/音频测试严格层）、有损 CAF（AAC/MP3/Opus 严格只读层）、RF64/BW64/Wave64 播放/扫描/严格层、DSD-in-WavPack（DSD64–1024，单/双声道与多声道 0x0D mask 下混，播放/扫描/音频测试严格层）与多声道 DSF/DSDIFF（DSF channel type 1–7 到 5.1、DSDIFF CHNL 布局下混 stereo，播放/扫描/严格层）已完成，其余 P1 候选待排期；不改变生产分类、目标、试算或写路径）。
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
  `rusty-opus`、`fdk-aac-rs` 依赖继续复用；不因新格式引入许可不明确的实现。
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
| TTA / TAK / Shorten | 不支持 | 不支持 | 小众无损（P1，先做许可证/净室可行性） |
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

P1 后续（2026-12-30）：已完成 **有损 CAF 严格只读层**（仍为 `ContainerKind::Caf`，`CodecKind::{AacFloat,Mp3Float,OpusFloat}`、`lossy=true`）。严格层在既有 CAF chunk/pakt 校验上支持 `aac `（kuki 为 ESDS 描述符或 4 字节全零版本/flags 前缀，有界解析 ESDS/DecoderConfig/DecoderSpecificInfo 得到 ASC，校验 AAC 对象类型并拒绝重复/空 DSI）、`.mp3`（拒绝意外 kuki）与 `opus`（kuki 为 OpusHead，缺失时按 desc 声道数使用标准 family 0/1 布局；校验 OpusHead 声道与 desc 一致、48 kHz；多声道 Opus 复用播放的 Vorbis-surround 下混 stereo 并记录 `downmixed_from_channels`）。pakt 支持变长/定长 packet 表，按 `priming + valid + remainder == decoded packet frames` 校验并跨 packet 精确裁剪（Opus 在 pakt 关系不成立时可回退 OpusHead pre-skip），拒绝缺 pakt/变长无条目/大小或有效帧不符、非零 bits/flags、缺失或畸形 ESDS、截断与包帧数不符；解码复用 `lossy.rs` 的底层 fdk-aac/Symphonia MP3/rusty-opus 路径以及顺序 `FullFile`/`SeekSpan`/quick。新增由 tracked `tone.m4a`/`tone.mp3`/`tone.opus` 与 `opus_5_1.opus` 经 `scripts/audio_test_proto/caf_lossy_fixtures.py` 生成的 4 个 tracked CAF 夹具（`caf_aac_48k_stereo.caf`、`caf_mp3_48k_stereo.caf`、`caf_opus_48k_stereo.caf`、`caf_opus_51_48k.caf`），测试与源有损解码逐样本/切片对齐（含 5.1 downmix）、坏夹具/语料与 UI 文案/测试。

其余候选（待排期）：

| 项 | 许可证/路径 | 优先级理由 |
|---|---|---|
| TTA | 公开规范做净室实现；先审计 | 小众无损 |
| TAK | 先确认公开规范与净室可行性 | 小众无损 |
| Shorten | 旧公开算法净室实现 | 旧库兼容 |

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
