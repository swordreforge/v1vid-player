# v1vid 进度追踪

最后更新：2026-12-29

- 当前分支：`main`（remote：`origin`）
- 当前阶段：Phase 0 垂直切片可用；播放闭环、gapless/交叉淡化、f32+rubato DSP、ID3/封面、Opus/AAC/xHE-AAC、DSF/DSD64–1024、WavPack、Monkey's Audio（APE）、CUE 虚拟分轨、可选 native DSD、EQ、ReplayGain/EBU R128、crossfeed 与 spatial 阶段（矩阵/M-S/每声道 EQ/bass mono/FIR 房间校正/静态 HRTF 双耳）及其空间页 UI 已接入；主窗口完成封面墙、毛玻璃/取色、浮动控制条、队列抽屉与本地歌单；输出设备支持手动切换、首选设备记忆与出现时自动切回、PipeWire 热插拔监听、断开暂停/提示（恢复不自动续播）；新增设置页（冷启动页面、滚动手势、字体族与字号三档、UI 主题、水印）；支持同一逻辑歌曲的多音质变体分组/默认无损优先/手动切换与队列歌单去重；模块拆分阶段 1–5 已收口
- 基线提交：`9433744`（Phase 0: Rust music player with gapless/crossfade playback）
- 当前 HEAD：以 `git log -1` 为准（最近功能：同曲多音质变体去重、UI 主题、水印分组）
- 工作方式：架构级决策先确认；本地自用优先，不追求通用播放器功能齐全

## 1. 目标与约束

目标是一个 Wayland 本地自用音乐播放器，核心体验是曲库、播放和透明悬浮歌词。

硬约束：

- 语言优先 C++/Rust，Go 可接受；不使用 Java，尽量不用 Python
- 目标合成器：niri（Smithay 系，支持 `wlr-layer-shell`）
- 进程拓扑：单二进制多角色，daemon 常驻，ui/lyrics 可独立拉起和关闭
- 托盘只在 daemon 里注册，避免多图标

## 2. 当前架构

```text
crates/
  v1vid-core/   配置、SQLite 曲库/歌单、扫描/标签/封面、LRC、Symphonia/Opus/AAC/DSF 解码、EQ/R128/ReplayGain/spatial/crossfeed、PipeWire 输出（含输出枚举/热插拔）、IPC、supervisor
  v1vid-ui/     iced 主窗口（播放 / 曲库 / 均衡（参数 EQ + 空间）/ 设备、封面墙、队列抽屉、取色/主题、水印、毛玻璃、玻璃控件）+ iced_exwlshell 悬浮歌词
  v1vid/        单二进制的 daemon / ui / lyrics / ctl / all 角色（main / daemon / ctl / tray 分文件）
```

模块拆分与解耦方案（阶段 1–5 已完成）见 `docs/refactor-plan.md`。

关键依赖（已实测可编译）：

- `iced 0.14.0`
- `iced_exwlshell 0.21.4`（不要用 `iced_layershell 0.19.1`，其 `iced_exdevtools` 与新版 `winit-core` 不兼容）
- `image 0.25`（UI：封面墙缩略图、毛玻璃底图、取色）
- `symphonia 0.6`
- `oxideav-wavpack 0.0.5`（纯 Rust WavPack 解码；本库只用块层：头部扫描建索引 + 逐块解码；`rust-version` 1.95，实际 MSRV 由它决定）
- `oxideav-ape 0.0.5`（纯 Rust Monkey's Audio 解码；MIT，`default-features = false` 关掉 oxideav 框架注册）
- `memmap2 0.9.12`（`.wv`/`.ape` 只读整文件映射）
- `rusty-opus 1.2.1`（纯 Rust Opus 解码）
- `fdk-aac-rs 0.1`（纯 Rust FDK-AAC 移植；AAC-LC/HE-AAC/xHE-AAC，需遵守上游许可证/专利条款）
- `alsa 0.9.1`（native DSD 的硬件音量 mixer）
- `nusb 0.2`（LETECIEL USB DAC 只读状态查询；纯 Rust）
- `lofty 0.24`
- `id3 1.17.3`（DSF/DSDIFF 的 ID3v2 标签）
- `pipewire 0.10.1`
- `rtrb 0.4`
- `ksni 0.3`
- `ureq 3.5`（在线歌词 HTTP；rustls，纯 Rust）

## 3. 已完成

### 3.1 曲库与标签

- 默认曲库：`~/音乐`；如果 `config.json` 显式写了 `music_roots`，以配置为准
- 扫描：按扩展名识别 mp3/flac/m4a/mp4/aac/ogg/oga/opus/dsf/wv/ape/wav/aif/aiff，并单独收集 `.cue`
- SQLite 曲库：路径唯一，重复扫描 upsert；按艺术家/专辑/碟号/音轨号/标题排序
- 搜索：标题/艺术家/专辑的 `LIKE` 查询
- ID3/标签通过 lofty：
  - 标题、艺术家、专辑、专辑艺术家
  - 音轨号、碟号、年份、流派
  - 时长、码率、采样率、声道、编码
  - ID3v2 / ID3v1 由 lofty 处理；标题为空回退到文件名

### 3.2 封面

- 优先读取内嵌封面：
  - ID3v2 APIC（MP3）
  - FLAC picture
  - 优先 `CoverFront`，否则取第一张图
  - 提取到 `~/.cache/v1vid/covers/`
- 没有内嵌封面时，扫描音频同目录图片：
  - 优先名：`cover`、`folder`、`front`、`album`、`albumart`、`album_art`、`artwork`、`封面`、`专辑封面`
  - 支持 jpg/jpeg/png/webp/bmp/gif/tif/tiff
  - 目录里只有一张图片时，也会作为封面
- `Track.cover_path` 已加入模型和 SQLite；旧库启动时自动 `ALTER TABLE` 加列
- 封面取色主题：UI 解码当前封面，按饱和度/亮度加权选主色，生成强调色、深色背景/面板和文字色
- 主题通过 iced `Theme::custom` 应用；标题/歌词用强调色，列表/播放面板用封面色深色底；无封面回退内置 Dark
- 热更新：切歌或封面文件 mtime 变化时自动重新取色换主题，无需重启；500ms 轮询一次
- UI 正在播放面板显示 190x190 封面缩略图

### 3.3 播放

- Symphonia/Opus 解码 → 双声道 f32 → 自研有理多相重采样到 48 kHz（每输出帧一次 SIMD 点积，相位表精确） → f32 rtrb 环形缓冲 → PipeWire F32LE
- PipeWire 节点保持 always-process，避免空闲挂起导致 flush 竞态
- 播放 / 暂停 / 继续 / 停止 / 音量
- seek（Symphonia `SeekMode::Accurate`）
- 队列、上一首/下一首、队列计数
- 循环：off（当前曲目结束即停）/ all（列表循环）/ one（单曲循环）
- 进度滑块：拖动时本地预览，释放才提交 seek
- PipeWire process 回调首次运行时读取 `/sys/devices/system/cpu/isolated`，用 `sched_setaffinity` 把音频线程钉到隔离核；没有配置隔离核时保持默认调度

### 3.4 扫描、标签容错与 WavPack

- 扫描只做 upsert，从不删除；现在每轮扫描结束会清理磁盘上已不存在的记录，并把数量写进 `ScanReport.removed`
- 扫描作为后台任务运行（`scan::ScanJob`，独立线程，同一时间只跑一个）：
  - IPC `library.scan` 立即返回 `ScanStatus`（已在运行则返回正在运行的那次）；`library.scan.status` 查询进度：`running`、`current`（已读取 / 入库 / 错误 / 删除计数）、`last`（上次完成的报告）、`generation`（每次完成加一）、`last_error`
  - 守护进程启动时的初始扫描也走这个入口
  - `ctl scan` 用 `api::library_scan_wait()` 轮询到结束后输出完整状态
  - UI 每 2 秒查询一次（`App::poll_scan`）：扫描中显示进度；代数增加且不再运行时重新加载曲库（`refresh_library`，后台执行）
  - 实测（隔离守护进程，696 首，缓存热）：`library.scan` 0.3ms 返回；扫描期间 `ping` 最长 0.2ms；扫描本身约 0.4 秒
- 清理范围严格限制在“本次实际遍历且根目录存在”的路径下；根目录缺失（移动盘未挂载）时跳过，不会误删整盘记录
- MP3 标签容错：部分 ID3v2.4 文件带非法 UTF-16 帧（奇数长度），`lofty::read_from_path` 会整体报 `TextDecode` 失败；现在先退回 `ParseOptions::read_tags(false)` 只读音频属性，再用 `id3` 单独读标签补回标题/艺术家/专辑等
- 实测该修复把音乐库从 12 首恢复到 383/384 首，扫描错误从 373 降到 0
- WavPack/APE 曾不在扫描白名单里，`.wv`/`.ape` 根本不会进库；现在两者都已接入扫描与播放，见 3.5

### 3.5 Opus、AAC、DSF/DSD、WavPack、APE 与 CUE 分轨

- AAC/M4A：Symphonia 做 MP4 demux，`fdk-aac-rs` 解码；支持 AAC-LC / HE-AAC / xHE-AAC/USAC（`mp4a.40.42`），seek 后重建解码器
- AAC 输出采样率/声道以 FDK `stream_info` 为准；MP4 容器里的声道数偶有占位值（例如 32），不能直接使用
- Opus：Symphonia 做 Ogg demux，`rusty-opus` 解码（含 OpusHead mapping family 1 多声道 multistream，4.0/5.1/7.1 下混为 stereo）；48 kHz 输出，处理 Ogg `trim_start/trim_end`，seek 后重建解码器
- DSF：自己解析 `DSD `/`fmt `/`data` 容器头，支持 DSD64/128/256/512/1024、单/双声道、LSB-first、block size
- DSF 元数据：读取 header 的 metadata pointer，用 `id3` 解析 ID3v2；标题/艺术家/专辑/音轨/年份/流派/封面
- DSDIFF（`.dff`）：lofty 不支持，自己解析 FRM8 容器：`FVER`（必需，缺了 ffmpeg 会把文件当成 iff 拒绝）、`PROP`（`SND ` 下的 `FS  `/`CHNL`/`CMPR`）、`DSD ` 或 `DST ` 声音块、可选 `ID3 ` 块
  - 数据是 MSB-first 且按字节逐声道交错，读取时逐字节 `reverse_bits` 后喂给同一套 FIR，所以输出与同样比特的 DSF 逐样点相同
  - DST 压缩（`CMPR` = `DST `）：`decode/dst.rs` 是 [orpheic-decoders](https://github.com/orpheic/orpheic-decoders) DST 解码器的 Rust 移植（ISO/IEC 14496-3 Subpart 10）；`DST ` 块里的每个 `DSTF` 解压成 1/75 秒的 DSD（DSD64 每声道 4704 字节），再走同一条 FIR/native 路径。FATE 样本 `testdata/v1vid-dst.dff` 与参考解码器 `dsthash` 的输出逐字节相同（单测；样本不入库，缺失时测试跳过）
  - DST 支持 1–6 声道（SACD 立体声/多声道）；seek 落在帧边界，再丢弃帧内前导字节
  - 元数据、封面、ReplayGain 与 DSF 共用 `dsd_track()`，扫描白名单加 `dff`
  - native 直通：`DffRawReader` 把字节逐声道交错的数据按每声道 4 字节重组成 `DSD_U32_BE`，不做位反转；与同比特 DSF 的 raw 流逐字节相同（单测）。native 模块只依赖 `DsdLayout` 与 `DsdRawSource` trait，DSF/DFF 共用同一条路径
  - `.cue` 分轨不进入 native（`native_candidate()` 要求无 span），保证分轨起止点生效；整文件 DFF 在 `auto` 下与 DSF 一样走 native
  - 实测（真实 DAC，DSD256）：`.dff` 整文件 `native_dsd=true`，DAC 流 352.8 kHz，seek/暂停/继续/停止正常，停止后 profile 与默认输出恢复；真实 `.dsf` 回归同样正常；分轨 `#cue2` 走 PCM（`native_dsd=false`），位置从分轨起点计时
- DSD → PCM：多级 FIR（191 taps + 127 taps，Kaiser 窗）低通/抽取到 176.4 kHz，再线性重采样到 48 kHz
- DSD256 在 release 下单核约 33%；`v1vid-core` 在 dev profile 也开 `opt-level = 3`，避免默认 debug 播放欠载
- native DSD（可选）：`dsd_mode = auto|pcm|native`，默认 `auto`
  - auto 检测 PipeWire sink 的 DSD EnumFormat，失败自动回退 FIR→PCM
  - native 受 `config.json.dsd_max`（64/128/256/512/1024，默认 256）约束，auto 与 native 共用这一上限；超过上限的文件不切 profile、直接 PCM 并提示。设备广播的 DSD 速率是范围而非能力表（本机 LECITEL 广播到 DSD512，实际只有噪音），所以默认停在 DSD256
  - `player.dsd.max` / `ctl dsd max <64|128|256|512|1024>` 读写上限；`status` 的 `dsd_form` 给出 native/converted/pcm 三态，converted（降率直通）当前是 stub
  - native 播放前断开 PCM stream，切 card 到 Pro Audio，把 sink/stream 两端 adapter 设为 `PortConfig=passthrough`
  - 创建 `v1vid-dsd` DSD_U32_BE 流并手动 link 到 sink DSD 端口；DSF 块做 LSB→MSB bit-reverse + 4 字节/声道交错，DSDIFF 已是 MSB-first，只做 4 字节/声道重排
  - 播完/停止后恢复原 card profile、sink `PortConfig=dsp` 和默认 sink，PCM stream 自动重连；改动前先把（card, profile, 默认 sink, node id）写入数据目录的 `native-dsd-restore.json`，正常结束时删除，进程被杀则下次启动 `Player::new` 读回并还原
  - `PortConfig=passthrough` 与 Pro Audio profile 是整张 card 的共享状态：残留时该 card 上所有程序都无声（电平条照常动），所以恢复必须在 PipeWire 对象析构前完成，链接建立 6 秒不成功即判失败
  - native 是独占模式：无 PCM 混音、无交叉淡化、软件音量不生效
  - native/bitperfect 时工具条滑条标为「硬件音量」，直接控制 card 的 ALSA `PCM`/`Master` mixer；`ctl hwvolume <0..1>` 等价；没有 mixer 时音量控制报错，改用 DAC 旋钮
  - 硬件音量 0 会关闭 mixer 的 playback switch（真正 mute）；若 card 没有 pswitch，则只能到最小 dB（MAGIVANT 为 −63.5 dB）
- WavPack（`.wv`）：`oxideav-wavpack` 只暴露整文件 API，对 1.9 GB 单文件专辑不适用，因此只用了它的块层
  - 打开时扫描 32 字节块头（`ck_size` 决定跳转长度），11,373 个块约 6.5 ms，得到「块字节区间 → 起始采样」索引；尾部 APEv2 标签在扫描前按 `wvpk` 魔数截断
  - 解码按块进行（48,000 采样/块）：`parse_block` → `decode_samples`，i32 按 `effective_bit_depth()` 缩放成 f32；内存不随文件增长
  - seek 二分定位到块，再丢弃块内前置采样，采样级精确
  - 实测（debug，单核）：`ffmpeg` 对比前 20 s（7.68M 采样）与 600 s 处 seek 逐采样差 0；解码吞吐约 6.7× 实时
  - 混合模式只解 `.wv` 本体（有损但不失败），`.wvc` 修正文件不读；WavPack 里的 DSD 负载（子块 `0x0e`）直接报错，不当 PCM 放
  - 全线均为 f32 → 单文件 24/192 专辑仍走固定 48 kHz 管线（rubato 重采样），bit-perfect/采样率跟随仍未做
- Monkey's Audio（`.ape`）：`oxideav-ape` 是整文件解码模型，因此映射整个文件（本机最大 50 MB），逐帧解码
  - 一帧最多 294,912 采样（44.1 kHz 约 6.7 s），seek 落到帧边界后再丢弃帧内前置采样，代价是解一帧（约 0.5 s）
  - v3.99 文件会写出远超真实帧数的 seek 表，解码器按条目校验时报 `seek table entry outside frame payload`；打开时把 seek 表截断到 `total_frames` 即恢复
  - 实测：4 个 APE 文件全曲与 `ffmpeg` f32le 对比差 0；60 s 处 seek 后 2.6 s 内逐采样差 0
  - 标签/封面/时长仍走 lofty（`codec` 显示 `Ape` / `WavPack`），扫描 1149 个文件 0 错误
- 放弃 `ape-decoder 0.3.2`：`unprepare.rs` 里 `y / 2` 与 C 版的算术右移不等价，且带硬性 16-bit 溢出判断；本地打补丁后仍卡在 range coder 越界，改用 `oxideav-ape`
- CUE 虚拟分轨（`cue.rs` + 扫描两阶段）：
  - 解析器只认需要的部分：`FILE`、`TRACK nn AUDIO`、`INDEX 00/01`（`mm:ss:ff`，75 帧/秒）、`TITLE`/`PERFORMER`、`REM DATE/GENRE/REPLAYGAIN_*`；编码先 UTF-8，失败按 GB18030 重解
  - 只有「单个 `FILE` + ≥2 轨」才展开：整轨专辑拆成一条条虚拟音轨；多 `FILE` 的 "tracks+.cue" rip（每个 FILE 一首、`INDEX 01` 多为 00:00:00）跳过，音频按普通文件入库
  - 身份仍是 `tracks.path`（UNIQUE），虚拟轨写成 `…/album.wv#cue3`，新增 `media_path`（真正打开的文件，也是备份用的原路径）与 `cue_start_ms`/`cue_end_ms`；`Track::media()`/`cue_span()` 统一取值
  - 扫描改成「收集 → 解析 cue → 入库未覆盖音频 → 入库分轨 → 清理」两阶段：被 cue 覆盖的整文件不再单独入库；cue 被删或改指向时，旧分轨行按 `media_path` 存在性 + 本次覆盖集合清掉，整文件行自动回来
  - 播放用 `Reader::Span` 包一层：打开时 `seek(start_ms)`，`remaining_frames` 记到 `end_ms`，跨界的块直接截断，耗尽即 EOF——`playback.rs` 的交叉淡化/尾音/结束逻辑原样工作；`seek(ms)` 是分轨内相对位置（内部按 `start + ms`）
  - 元数据：cue 的 `TITLE`/`PERFORMER`/`REM DATE`/`REM GENRE` 优先，缺失回落音频标签；`REM REPLAYGAIN_*` 号入现有 rg 列（轨级优先、专辑级兜底）
  - `ctl play <整文件>` 与 `player.play`/`queue` 遇到被覆盖的媒体路径会展开成整张分轨入队（`db.spans_for_media`）
  - 响度按媒体文件测一次、写给该媒体的所有分轨（`set_loudness` 同时匹配 `path` 与 `media_path`）；LRC 侧车与内嵌歌词按 `media_path` 找（`#cue` 片段先剥掉）
  - `.dsf` + cue 不展开（native DSD 有独立 seek 路径）；单测覆盖 75fps 换算、单/多 FILE 判定、INDEX 00 兜底、GBK 回退、偏移越界

### 3.6 Gapless 与交叉淡化

- Gapless：自动切歌不 flush 环形缓冲，下一首 PCM 直接追加；标题/位置/队列索引延迟到音频真正到达边界再切换
- 末尾停止用 `finish_at`：等缓冲区里的音频实际播完才把状态改成 stopped
- 交叉淡化：
  - 解码器保留当前曲目末尾 N 秒 PCM
  - 切歌时解码下一首头部 N 秒，与尾部线性混合
  - UI 按钮循环 关 / 2s / 5s
  - CLI 支持任意毫秒：`v1vid ctl crossfade 3000`
  - 手动上一首/下一首仍是立即 flush，不做淡化
- 选线性而非等功率曲线，避免中段叠加 +3dB 造成削波

### 3.7 歌词

- LRC sidecar 解析，支持基础 LRC 和增强 LRC；同一时间戳的连续多行归组（优先增强 LRC 词时间行作原文，其余为译文），支持多语言 sidecar 与翻译轨对齐
- 翻译轨（`trans`）解析后按顺序 + 500ms 容差对齐到主轨；`LyricLine` 保存 `translations` 列表并兼容旧 `translation`
- 中文编码探测：UTF-8 / UTF-16 / GBK / GB18030，含中文优先启发式
- 在线歌词：本地 sidecar → 内嵌标签 → `api.vkeys.cn`（搜索 + 歌词）
  - 查找不阻塞请求：`core::lyrics_lookup`。`lyrics.get` 只做本地查找（内存、在线磁盘缓存、sidecar、内嵌标签），缺失时入队并立即返回 `None`；单个后台 worker `v1vid-lyrics` 顺序执行在线查找
  - 每首歌三种状态：`Found`（永久）、`Pending`（查找中，不重复入队）、`Missing`（无结果，10 分钟后允许再查）
  - UI 主窗口与歌词层在「切歌」或「当前歌无歌词」时每次轮询都会重取，守护进程从内存回答，在线结果出现后下一次轮询即显示
  - 搜索按 `title + artist` 查询，匹配优先级为 标题+歌手 → 标题+专辑 → 仅标题
  - 标题规范化后双向包含，兼容从文件名派生的标题（如 `Mili - world.execute (me) ;_20k`）
  - 反向包含要求标题至少 4 个字符，避免短标题误配
  - 结果缓存到 `~/.cache/v1vid/lyrics/{hash}.json`，二次播放不再请求
  - 翻译轨（`trans`）解析为独立行后按时间顺序与容差对齐到主轨，再写入每行的 `translations`（同一时间戳重复行按顺序匹配，不再只取第一条）
- 浮动歌词层可在 `overlay` 与 `background` 之间切换：`ctl lyrics overlay|background` 或托盘「歌词层级」；配置项 `lyrics_layer`
  - 切换通过 `frontend.set` 的 `restart_lyrics` 递增 `lyrics_generation`，supervisor 检测到变化后 kill 再拉起 lyrics 进程
  - 早期用「关/开 + sleep」的做法会因间隔小于 supervisor 的 500ms 轮询而失效，已废弃
  - overlay 底部锚定、透明、点击穿透；background 铺满整个输出
- `ctl lyric` 获取当前歌词
- 主窗口「播放」页的歌词不是逐行滚动容器，而是固定中线的滚动列表：上半区 `align_y(End)` + clip，下半区 `align_y(Start)`，中行单独渲染，因此无需测量行高也能让当前行始终居中；滚轮可临时浏览，3 秒后自动回到播放位置
- 逐字歌词（QRC/YRC/KRC）尚未渲染，vkeys 的逐字 `yrc` 目前只取到不显示；TTML 的定时 span 词级时间会写入 `LyricLine.words`，舞台 token 渲染可用

### 3.8 DSP 与响度

- ReplayGain：优先 `REPLAYGAIN_TRACK/ALBUM_GAIN/PEAK` 标签；无标签时回退到 EBU R128 扫描值；在 PCM 进 ring 前应用，peak 限制正增益
- EBU R128：BS.1770 K-weighting、400ms/100ms 门限；后台 `ctl analyze` 扫描，按专辑 tag 合并 400ms block 得到 `album_lufs`，target 可配 −18/−23 LUFS
- EQ：16 段 RBJ biquad（peaking/low shelf/high shelf/LP/HP/BP/notch/all-pass）、preamp、−1 dBFS 软限幅；系数按实际 stream rate 设计（`follow` 模式随 44.1/96/192 kHz 重算，不再固定 48 kHz）；支持 AutoEQ `ParametricEQ.txt` 的 PK/LSC/HSC/LPQ/HPQ 导入；`config.json` 保存 active preset、命名 preset 列表和 schema version；`ctl eq get/set/band/dyn/preset/flat` 可逐段编辑；内置 Leteciel MIRA (JM-1) preset，默认关闭；每段有 `enabled`（默认 true），禁用时静态链为 identity、动态检测关闭；编辑器支持 8 种类型、逐段动态参数（Cut/Boost、阈值、比率、范围、attack/release、检测 Q 自动/手动）、solo（只发运行时预览，不写盘）、增删段（上限 16）、保存为/重命名/删除、A/B 内存快照与 AutoEQ 路径导入（错误带行号）；`EqPreset::response_db` 只汇总启用段，供编辑器曲线使用（不含 preamp 与动态增益）；参数编辑 30 ms 滑音、每 32 样本 `retune` 保状态，增删段/换类型/启用/动态开关 5 ms 淡出/淡入，`EqControl::apply` 同率走 `queue_preset`、换采样率才整链重建。每段可挂电平相关动态处理：cut 在 band 电平超过 threshold 时按 ratio 衰减，boost 在低于 threshold 时提升，soft-knee 6 dB、range 限制最大变化，attack/release 在 dB 域平滑；左右声道先分别检测再按较大侧联动，boost 的最大 range 计入 auto preamp。均衡页的灰色背景来自 `spectrum` 模块：在曲目 5–95% 范围抽样 8–24 个 4 秒窗口（总解码 ≤96 秒，短曲目整首），16384 点 Hann/50% 重叠 FFT 平均到 1/24 倍频程 240 点并归一化到峰值 0 dB；静音窗口跳过，daemon 单任务后台分析与内存缓存，`player.spectrum` 返回 none/running/ready/error 和曲目 key
- 空间处理（spatial 阶段，默认关闭，位于 EQ 之后、响度补偿/音量之前）：2x2 矩阵 / M-S / Stereo 互斥、width 0–200%、balance ±100%、IIR bass mono、每声道/每声像静态 EQ 最多 16 段（30 ms 滑音与 5 ms 结构淡入淡出）、可配置 crossfeed（off/weak/strong/custom，旧 `config.crossfeed` 一次性迁移后移除）、静态 HRTF 双耳（`SpatialPreset.hrtf`；`sofar` 0.4.1 纯 Rust SOFA 解析，关闭 dsp/resample 特性；内置 MIT KEMAR Normal/Large、CC BY 4.0 Meta SS2 A/B（未标注族裔，中位年龄一男一女筛选）`.sofa` 或自定义 `.sofa`；左右声道驱动 ±夹角、可调仰角的两个虚拟扬声器，四路分块卷积、干湿比/preamp、与 crossfeed 互斥、独立 256 帧延迟并与 FIR 合计补偿；SADIE II 因内嵌非商业许可不随包分发）、命名预设与 `EqPreset.spatial_preset` 绑定；`player.spatial*` IPC、`ctl spatial`、`config.json.spatial`。FIR 房间校正支持 WAV 与 AIFF/AIFF-C PCM 16/24/32-bit 与 float 32/64-bit IR（10 s/64 MB 上限、最多 16 声道；单声道复制到 L/R，2 声道填 LL/RR 直通，4 声道按文件顺序填 LL/LR/RL/RR 真立体声四路，其余多声道取前两路并在 `ir_info.note` 提示）、离线重采样到流率、峰值归一化、干湿比/preamp/预延迟 0–100 ms、四路真立体声两级分块 FFT 卷积（`fft-convolver` 头块 256 帧）与缺失 IR 回退状态；固定延迟通过 `PlayerState.spatial_latency_frames/ms` 报告并在播放位置中补偿；seek/flush 清空卷积历史，换率后台重建并淡出/淡入；bitperfect/DoP/native DSD 旁路。`player.spatial.get` 返回配置+状态（含 `hrtf_loaded`/`hrtf_error`/`hrtf_info`，其中 `hrtf_info.response` 为四路平均归一化频响预览），`player.spatial.ir.load` / `ctl spatial ir <file>` 加载 IR，`player.spatial.hrtf.load` / `ctl spatial hrtf [kemar_normal|kemar_large|meta_ss2_a|meta_ss2_b|custom <file.sofa>]` 加载 HRTF
- Crossfeed：简化延迟/低通/对侧衰减，off/weak/strong；已迁入 spatial 阶段，与 EQ 同在 RT 回调、音量之前
- 响度补偿：音量相关的 ISO 226:2003 相对等响曲线，130 Hz low shelf（0.4 Q）+ 10 kHz high shelf（0.7 Q）；按 `−20·log10(volume)` 的衰减线性缩放，30 dB 衰减上限、12/4 dB 增益上限，`amount` 可整体缩放；40 ms 平滑、每 32 帧重调系数并保留状态，关闭时淡出后旁路；`config.json` 的 `equal_loudness` 持久化，`ctl loudness on/off/amount`、设置页「音质」开关与 0–100% 强度滑条（松手提交，拖动不写盘）；滤波位于 crossfeed 之后、音量之前，bitperfect/native DSD 旁路
- 软件 DSP 只作用于 PCM 路径；native DSD 旁路软件 EQ/ReplayGain/crossfeed/响度补偿（硬件滤波仍有效）

### 3.9 主窗口壳层与封面墙

- 主窗口：1100×720，透明 + `application_id=v1vid`；最后停留的页写入 `~/.local/share/v1vid/ui.json`（`player`/`library`/`eq`/`device`/`settings`）
- 页面：`播放`（正在播放 + 歌词）、`曲库`（封面墙 + 专辑页）、`均衡`（参数均衡 / 空间两个页内分区）、`设备`（LETECIEL）、`设置`、`关于`
- 均衡页二级导航（M4.4）：`EqSection { Equalizer, Spatial }`，`ui.json.eq_section` 持久化；离开/切换分区先提交当前草稿；设置页音质区新增「空间处理」总开关与「打开空间编辑」。空间页默认简洁视图：空间预设卡片（已保存预设列表加载、名称输入、保存/重命名/删除异步、处理中状态、当前预设已保存/有未保存修改提示、IR 路径与 HRTF 配置随预设保存、A/B 内存快照复制/切换仅试听不落盘）、空间增强卡片（增强模块开关、宽度 0–200%、平衡 ±100、低频单声道 20–500 Hz、crossfeed 关/弱/强）、HRTF 双耳卡片（模块开关、内置 MIT KEMAR 标准/大耳、Meta SS2 A/B、自定义 SOFA、自定义路径文本框+异步导入、加载状态/错误保留旧配置、来源/采样率/抽头/方向数/引用、只读归一化四路平均 HRTF 频响预览、干湿比/preamp、交叉馈送旁路说明）、房间校正卡片（模块开关、IR 路径文本框+导入（回车同提交）、异步加载状态/元数据/错误保留旧 IR、干湿比、前级增益、只读归一化 IR 频响预览）；高级区含通道模式（立体声/Mid-Side/矩阵）与矩阵预设（直通/交换/单声道/自定义）及矩阵模式下的 2×2 数值面板（LL/LR/RL/RR，范围 ±2，拖动预览/松手落盘）、L/R 或 M/S 双曲线（主实线 accent / 副冷蓝虚线，复用 `EqResponse`）与每声道静态段编辑（最多 16 段，与 EQ 同构滑条/曲线手势/60 ms 预览/松手落盘/32 层 undo-redo）、高级区 HRTF 追加虚拟扬声器夹角/仰角滑条；自定义 crossfeed、IR 声道模式/预延迟/归一化/重新加载/清除；底部状态显示输出流率、设计流率、合计空间处理延迟与进度补偿、旁路/关闭/IR 重采样提示；键盘/指针/预览事件经 EQ 监听按分区转发；参数均衡页预设区新增空间绑定选择器（无绑定/已保存空间预设/缺失警告），绑定修改随当前 EQ 配置提交、点「保存」写入命名 EQ 预设；加载带绑定的 EQ 预设时后台加载对应空间预设（失败保留当前空间配置并在均衡页警告）；空间预设重命名/删除不反向改写 EQ 绑定
- 均衡页参数 EQ（M3-3/M3-4）：顶栏「均衡」（<980 px 隐藏，设置页保留入口）；启用开关走 `player.eq`；曲线画总静态响应、ISO 226 60↔80 phon 虚线参考和当前音量下的响度补偿，1-2-5 频率网格；滚轮以光标为中心缩放、左键拖动平移、双击或按钮复位；16 段列表带 ON/OFF，选中段有 8 种类型按钮、频率/增益/Q 滑条和动态参数（Cut/Boost、阈值、比率、范围、attack/release、检测 Q），还有 SOLO、增删段、保存为/重命名/删除预设、A/B 与导入路径；曲线上每段有圆点，拖动圆点改频率/增益，空白拖动平移，曲线下方显示视口起止频率和倍频程数；拖动立即更新曲线并每 60 ms 发一次 `persist=false` 预览，松手/离开/重开页面 `persist=true`；撤销/重做 32 层只存内存；加载预设/平坦自动开启 EQ；灰色区域显示当前曲目的静态平均频谱（独立纵向刻度），可用「频谱」按钮关闭，分析中/不可用会显示提示；换曲立即清掉旧图。`EqResponse` 每次重绘只设计一次系数，避免缩放/拖动时每采样点重算
- 封面准备：`app/art.rs` 在 `v1vid-art` 线程上从 480px 缩略图派生三样产物（缩略图、调色板、毛玻璃底图），结果以 `Message::ArtReady` 回到 UI；`App::art_requested` 只接受最新请求，过期结果丢弃。`App::update` 每条消息后调用一次 `ensure_palette`，所以切歌不需要各调用点各自触发，`poll()` 不再解码
  - 原做法在 `poll()` 里同步解码两次原图（调色板、毛玻璃各一次），本机 3000×3000 封面约 90ms×2 加 48ms，阻塞 UI 线程
  - 播放页与专辑页改用缩略图：播放页读 `App::now_art`，专辑页读 `wall_thumbs[album_key]`，不再解码原图（首次绘制时在渲染线程解码，原图约 90ms）
  - 缩略图改为保持宽高比（`thumbnail` 后不再 `resize` 成正方形），缓存目录改为 `thumbs-v2`；旧 `thumbs/` 不再读取，可手动删除
  - 临时文件改为按调用唯一的 `*.{pid}.{n}.part`：墙 worker 与封面 worker 可能同时生成同一张缩略图，共用 `.part` 会互相截断
- 取色主题：封面缩到 32×32，按色相分 24 桶，用饱和度 × 中间亮度加权；取权重最高的桶得到主色，饱和度夹到 0.55–0.85、亮度 0.58 作为强调色，再派生 0.72 透明度的窗底色、文字色和 muted 色；无封面或无可取颜色时回退到应用自身的深色调（不使用 iced 默认灰）
- 毛玻璃：封面缩到 384px、`imageops::blur`（半径 7）后再缩到 96px，缓存在 `~/.cache/v1vid/frost/{stem}.png`，拉伸到窗口作为底图。winit 的 `blur` 请求在 niri 上会被丢弃（niri 暴露 `ext_background_effect_manager_v1`，不是 `org_kde_kwin_blur_manager`），所以可见的磨砂来自这张自绘底图
- 玻璃控件：`glass.rs` 用低透明度填充 + 1px 强调色描边 + 顶部高光；hover/pressed/selected 逐级加深强调色，让按钮读作玻璃而不是灰色块
- 封面墙：按专辑 tag 分组（同名专辑合并，空专辑归「未知专辑」，多艺术家显示「群星」），大专辑优先；权重 `sqrt(曲目数)` 上限 6，用加权递归二分切分矩形，切分比例带按专辑名派生的确定性抖动（0.34–0.66），因此无缝隙、无重叠且重扫后布局稳定
- 墙的瓦片平均边长固定 250px，窗口变宽是增加列数而不是放大封面；`WALL_GAP = 0`，贴边铺满
- 平移：水平方向按窗口宽度无限环绕；内容高于面板时垂直也环绕，否则只显示单份。拖动超过 6px 才算拖动，否则松手视为点击；滚轮同样平移
- 缩略图：每张专辑最多取 3 个候选封面，4 个 worker 生成不超过 480px、保持宽高比的 JPEG 到 `~/.cache/v1vid/thumbs-v2/`，失败/无封面时显示强调色首字母块；正在播放的专辑瓦片有强调色边框
- 专辑页：260px 封面、艺术家/曲目数/总时长、「播放全部」、逐行曲目（点击从该行开始播放），返回按钮回到墙
- 浮动 chrome：顶部栏（标签页、mini-search、状态、队列按钮）和底部栏（进度、上一首/暂停/停止/下一首、循环/淡化/DSD/EQ/ReplayGain/crossfeed、队列计数、PCM 音量；native DSD 时再加硬件音量）浮在内容上，只在指针进入对应边缘时展开，隐藏时保留一条细边提示
- mini-search：停靠在顶栏下方的居中面板，实时过滤墙（专辑/艺术家/标题/曲目艺术家，忽略大小写），回车或「在曲库中查看」跳到曲库；面板在曲库页保留较淡的遮罩，便于继续改查询
- 设备页：`nusb` 走厂商控制帧 `C1 A7 <cmd> ... checksum`（0xA0–0xA4 查询）；无 udev 权限时仍显示 USB 身份并提示 `USB 权限受限`
- 硬件写入 filter/output/DAC class/HVC/LED：仅在 stopped 状态允许，写后立即回读；厂商数字音量只读，避免与 ALSA/DSD 音量条冲突
- 左右平衡：UI 单滑条 ±200，映射到左右衰减 0..200；`d0=left`、`d1=right`（参考脚本的 L/R 注释是反的），写后回读；仅 stopped 状态允许
- `depop` 命令实测写入后回读不变（固件 3.0.0 未生效），已从状态和设置界面移除
- `docs/70-leteciel-dac.rules` 提供 `TAG+="uaccess"` 规则，安装后普通会话即可读取厂商状态
- `packaging/v1vid.desktop` + `assets/v1vid-icon.png`（从 `cK.png` 截取上方方形区域并缩放到 512×512）；Noctalia 启动器只认系统安装，README 已把系统级 `/usr/local` 安装列为主路径
- ksni 托盘只注册菜单；supervisor 按 state 拉起/关闭 `ui`/`lyrics`，不会后台拉起 `ctl`
- `ctl quit` 干净退出

### 3.10 歌单与队列抽屉

- SQLite 新增 `playlists(id, name, created_at)` 与 `playlist_items(playlist_id, position, path)`；位置是主键的一部分，删除歌单时 `ON DELETE CASCADE` 清理条目
- 第一次打开库时播种 `我的喜欢`，并用 `settings` 里的 `playlists.seeded_favorites` 标记，删除后不会复活
- 同一首歌在一个歌单里最多出现一次：`append_playlist_item` 用 `NOT EXISTS` 跳过重复，`set_playlist_items` 在事务里按首次出现折叠重复路径
- 旧版本 `playlist_items(track_path, sort_order)` 布局在启动时整表重建；随后清理历史重复项并重排 `position`，避免空洞
- 条目按 `position` 读取；文件已不在库中时保留 `path`、`track = null`，重扫后自动恢复元数据
- `playlist.play` 以 UI 看到的存储位置为 `index`，跳过缺失文件：从 `index` 及之后第一个可播放项开始，没有则回到第一个可播放项
- IPC：`playlist.list/create/rename/delete/get/save_queue/add_item/remove_item/set_items/play`
- UI：固定 340px 的抽屉，动画展开；两个 tab：
  - 队列：当前队列（点击跳转）+「保存为歌单」
  - 歌单：列表、删除、就地新建；打开后显示条目，可播放、移除
- 「播放」页的「＋ 加入歌单」选择一个已有歌单，或直接新建并加入当前曲目
- 外部 `ctl` 切歌后 500ms 轮询会同步队列/正在播放状态

### 3.11 输出设备与首选设备

- `core/src/sink.rs` 用 `pw-dump` 枚举 PipeWire `Audio/Sink`，返回 `SinkInfo`：`node_name`、描述、是否默认、是否虚拟、是否支持 DSD（检查 `info.params.EnumFormat` 的 `mediaSubtype=dsd`）、`card_name`（`api.alsa.card.name`）与 `is_preferred`
- 虚拟 sink 识别：`node.virtual`、名称含 `auto_null`/`dummy`/`null_sink`；手动选择和首选认领都拒绝虚拟 sink
- 默认 sink 通过 `pactl get-default-sink` 读取；选择调用 `pactl set-default-sink`
- `Player::reconnect_output()` 递增 `output_epoch`，音频线程 timer 检测到变化后断开 PCM 流，下一 tick 重新 `connect`，从而跟随新的系统默认 sink
- 首选设备：`Config.output_preferred` 保存 `{node_name, card_name, description}`；匹配依次比 node name、ALSA card name、描述，USB 重插导致节点名里的卡序号变化后仍能认回同一台设备
- 认领策略（`player/hotplug.rs` 的 `should_claim`）：
  - daemon 启动时首选在线 → 切为系统默认（若 daemon 比设备先起则挂起，设备出现后补做）
  - 首选设备从无到有（插回、profile off→on）→ 立即抢占，即使正在其他真实设备上播放
  - 当前默认缺失或虚拟 → 切回首选
  - 稳定后其他应用改默认 → 跟随，不每秒纠偏；认领失败 5s 后重试；native DSD 期间不认领
  - 认领要在下一拍确认：若认领后默认仍被别人按着（Sunshine 串流会在每次 `pactl set-default-sink` 后把自己的虚拟 sink 改回来），记下「谁按着默认」并停止认领，直到那个默认发生变化（消失/换成别的）或用户显式重选/设备重新出现；没有这一条时两边会每秒互抢一次，日志刷屏且每次切换都可能爆音
  - 确认失败但默认完全缺失（metadata 没给值）时，仍把首选视为有效输出，只停止重试，避免误判「输出断开」而暂停
- 热插拔：独立线程建立自己的 PipeWire 连接，registry 维护 `Audio/Sink` 的 `{name, card_name, description}`
  - 系统默认 sink 由事件得到：绑定 `metadata.name == "default"` 的 metadata 对象，监听 `default.audio.sink`（值为 `{"name":"..."}`）的 property 事件；绑定时 PipeWire 会推送已有值，所以启动时无需再问 `pactl`；metadata 被移除时清空缓存，重新出现时重新绑定
  - 只接受 `subject == 0` 的事件：同一个 `default` metadata 对象里还挂着每个客户端的 `target.node` 等条目，客户端注销时会发 `key=None`（清空该 subject），以前会被误当成「默认设备消失」——串流软件（Sunshine）反复建连/断开正是每秒刷盘的触发条件
  - 1 秒定时器保留，用于认领重试、断开提示与 `output_recovered`，但不再起子进程
  - 启动时 `Player::new` 仍取一次 `watched`（`pactl get-default-sink`），之后不再重复
  - 出声 sink 被移除：`Shared::output_lost` 暂停播放并写入 `output_notice`
  - 默认变成虚拟/不存在：同样暂停并提示，同一轮不重复刷
  - 首选回来后：`Shared::output_recovered` 把提示改为「首选输出已恢复：<desc>（按播放继续）」，**不自动续播**
  - `PlayerState.output_notice` 在 UI 顶栏以橙色显示；`play` / `resume` 清除提示，`resume` 另触发一次重连
- IPC：`output.sinks`（带 ★）、`output.select`（选择并记住首选）、`output.preferred`、`output.preferred.clear`
  - 设备页的所有 IPC 都在后台执行（`app/services/device.rs` + `background::task`），UI 线程不等待：`output.sinks` 会在守护进程里跑 `pw-dump`，`output.select` 还会再跑一次；`dac.status` / `dac.set` / `dac.balance` 同样走后台
  - 结果以 `DeviceUpdate` 回到 UI：刷新用 `DeviceRefreshed`（同时只允许一次，`device_refreshing`），写入与切换输出用 `DeviceChanged`；`None` 字段保持原值
- CLI/UI：`ctl output`、`ctl output set <sink>`、`ctl output preferred [off]`；`设备` 页默认项高亮，★ 标出首选，显示「虚拟」与「DSD」
- 实测：
  - 启动前把默认切到内置扬声器，daemon 启动 1s 内自动切回 LETECIEL
  - 外部 `pactl set-default-sink` 切到扬声器后不被抢回；播放中让 DAC 节点重建，默认与 `sink-input` 从 62 回到 LETECIEL 的 2242，播放不中断
  - DAC 移除后状态变 paused 并提示「输出设备已断开」；节点恢复后提示变为「首选输出已恢复…（按播放继续）」，状态仍为 paused；手动 `resume` 后 `sink-input` 回到 LETECIEL
  - `ctl output preferred off` 后不再认领，外部默认切换保持
  - 认领互抢回归（单测，`claim_step`）：启动丢了一次认领后默认始终缺失 → 后续每拍 `Blocked`，不再每秒 claim；认领被别的策略改回 → 一直 `Blocked`，直到那个默认消失才允许再试一次；别人给的可用默认 → 跟随
  - 实测（用户环境，Sunshine 串流期间切换输出、再手动切回后重启 daemon）：不再每秒刷 `preferred output claimed`，而是最多一次认领 + 一次「没保持住」记录，之后安静，爆音消失
- 限制：切换的是系统默认输出，会影响其他应用；尚未做 per-app pinned；恢复不自动续播；native DSD 播放中不会立即迁移 DSD link

### 3.12 主窗口设置页

- 新增 `View::Settings`，顶栏第 4 个 tab「设置」；与设备页共用表单页布局：只有顶栏浮动，正文留 `FORM_TOP_INSET` 上内边距避开悬浮栏
- 常规设置一：冷启动默认页面，选项为「跟上次一样」/ 播放 / 曲库 / 设备 / 设置
- 常规设置二：滚动手势，`传统` / `自然（反向）`，只翻转应用自己处理的滚轮手势（封面墙平移、歌词浏览）；列表滚动仍由 iced/合成器处理，不受影响
- 常规设置三：显示模式 `window_mode`
  - `窗口`（默认）：现有 `iced::application` → `xdg_toplevel`，行为不变
  - `壁纸层`：同一个 `App` / `update` / `view` 改用 `iced_exwlshell::layershell::application`，`Layer::Bottom`、`Anchor::all`、`LayerSize::FILL`、`exclusive_zone -1`、`KeyboardInteractivity::OnDemand`、`StartMode::Active`，namespace 为 `v1vid`
  - 安全上边距：壁纸模式下 `App::safe_top_inset()` 返回 `ui.json.safe_inset`（默认 48px，设置页滑条 0–200），应用到浮动顶栏（`top_slot`）、设置/设备表单（`FORM_TOP_INSET` 之上叠加）、搜索面板、曲库详情页、右侧抽屉；普通窗口为 0。歌单选择器居中，不需要处理。封面墙/播放页的全屏背景不加，顶部的点击由 compositor bar 接管
  - `exclusive_zone -1` 是关键：负值不套用其他 panel 的 exclusive zone，于是和参考项目 `bevy_live_wallpaper` 一样全屏铺满，顶栏/Dock 只是浮在它上面；之前用 `0` 会被 noctalia bar 挤出一条壁纸
  - `Message` 手写 `TryFrom<Message> for ExWlShellCustomActionWithId`：只有 `Message::ShellAction` 转换成功，其余都返回 `Err` 走 `update`；layer 动作只由 `App::wallpaper_input_task` 产生，不把 layer action 变体散落到业务消息里
  - 伪装壁纸是一个页面 `View::Wallpaper`（页签「壁纸」，位于「设备」与「设置」之间，仅壁纸模式显示），进入/离开由页签切换；`App::wallpaper_disguised()` = 壁纸模式且当前页为 `Wallpaper`
    - 它是普通页面，持久化走 `ui.json.view` / `default_view`，冷启动默认页面可选「壁纸」；窗口模式下读到 `wallpaper` 会回退到播放页（`prefs::startup_view`）
    - 伪装态下 `view()` 在工具栏之后直接返回，只画悬浮顶栏（同样叠加 48px 安全边距），不画封面墙、播放页、歌单抽屉、搜索面板和底栏；`frost_layer` 也不画
    - 窗口底色经 `.style()` 改为 `Color::TRANSPARENT`，非伪装时仍是 `theme.base()`；合成器里透出的就是下层的壁纸（如 noctalia 的 Background 层）
    - 输入区域用 `ExWlShellCustomAction::SetInputRegion`：伪装且工具栏收起时只保留收起态细线所在的条带（`y = 48`、高 3px），其他位置点击直通桌面；工具栏展开（`bar_hover` 非空）时整张 surface 接收输入，避免写死顶栏高度
    - 输入区域在首个 `Tick` 应用（layer surface 出现之后；`iced_exwlshell` 对 `None` 窗口 ID 的动作在窗口不存在时直接丢弃），之后只在切换和 `BarsEnter` / `BarsExit` 时重设；库不释放 `wl_region`，所以不在每个 tick 上重设
    - 切换只改页面和输入区域（`SelectView` 在伪装状态变化时才重设输入区域），不重启 UI
    - 隐藏的顶栏细线（`floating_bar` 的 3px hairline）仍然保留，作为可悬停的提示
  - 切换写入 `ui.json` 后调用 `frontend.set restart_ui`，只重启 UI（`ui_generation`），歌词层不受影响
  - 实测：`niri msg layers` 的 Bottom 层出现 `Namespace: "v1vid"`、`Keyboard interactivity: on-demand`；封面墙从屏幕左上到右下全屏铺满，noctalia 顶栏与 Dock 浮在其上；`niri msg windows` 不再出现 v1vid toplevel
  - 限制：壁纸层被普通窗口覆盖时不可见；键盘焦点是 on-demand（点击才拿到），搜索框 IME 尚未实测；多屏暂用 `StartMode::Active`（当前输出）；歌词若设为 `background` 会被它盖住，同时显示需改用 overlay
- 常规设置四：字体族与字号
  - `typography.rs` 收编全部文本尺寸（`CAPTION 11` … `HERO 48`），`App::px()` 统一乘字号系数；view 里不再出现裸 `.size(数字)`
  - 字号三档：小 0.9 / 标准 1.0 / 大 1.15，当前窗口立即生效，歌词层共用同一基准（34/20、64/32）
  - 字体族通过 iced `.default_font()` 在窗口创建时应用，主窗口与歌词层共用 `ui.json` 的选择
  - 字体列表来自 `fc-list : family`（本机 699 个 family），设置页用 `text_input` 过滤，最多显示 24 个，避免一次渲染上千行
  - 每个搜索结果自带预览：字体名直接用该字体渲染（14px）；缺拉丁字形的族会把自己的名字显示成方块，这是字体/系统覆盖范围的真实反馈，不用默认字体掩盖
  - 预览字体句柄在枚举时一次性生产（`Family::Name` 需要 `'static`），每个族名只 leak 一次，枚举至多执行一次，不会随帧或随进入设置页增长
  - 枚举不在启动时进行：`App::default` 不调用 `fc-list`；第一次进入设置页时 `ensure_fonts()` 在后台线程读取，结果以 `Message::FontsReady` 回到 UI。读取期间设置页显示「正在读取已安装字体…」；没有读取到时显示提示而不是「没有匹配」
  - 改字体后提供「重启界面」按钮：`frontend.set restart_ui` → daemon 递增 `DesiredState.ui_generation` → supervisor 杀掉并重建 UI，同时递增 `lyrics_generation` 让歌词层也换字体
- 常规设置五：响度补偿开关（`player.loudness`）与强度滑条（0–100%），说明为 ISO 226 相对曲线、音量 1.0 时不动、bit-perfect/native DSD 旁路；滑条拖动只改本地 `PlayerState.loudness_amount`，`on_release` 才提交 IPC，避免连续写 `config.json`；`poll()` 在拖动期间保留草稿
- 持久化仍由 UI 进程直接读写 `ui.json`：`view`、`eq_section`、`default_view`、`window_mode`、`natural_scroll`、`font_family`、`text_scale`
- `app/prefs.rs` 统一 `View` ↔ 字符串映射、字号 key、字体族读写与 `startup_view()`（固定页优先，否则回落最后页面），并补 key 往返与字体搜索单测；`app/services/settings.rs` 负责保存与状态栏提示，`app/view/settings.rs` 负责页面渲染
- `app/prefs.rs` 统一 `View` ↔ 字符串映射与 `startup_view()`（固定页优先，否则回落最后页面），并补 key 往返单测；`app/services/settings.rs` 负责保存与状态栏提示，`app/view/settings.rs` 负责页面渲染
- 实测：把 `default_view` 设为 `settings` 后启动 debug UI，窗口直接停在设置页且「设置」按钮为选中态；`ui.json` 恢复后原窗口不受影响；字号设为 `large`、字体设为 `Noto Sans CJK SC` 后重启 debug UI，设置页与顶栏文本按 115% 渲染，字体列表显示「699 个已安装字体」；搜索 `DejaVu` 时 Sans / Mono / Serif 的名字字形明显不同
- 限制：滚动手势只覆盖自定义手势面（墙、歌词），不改变列表滚动；字体族必须重启 UI 才生效（iced 只在建窗时取默认字体），字号可即时；字体列表含字重变体，靠搜索收窄；以后新增常规项继续放在同一页面，仍按 `view/` + `services/` 拆分

### 3.13 采样率跟随与 bit-perfect

- 三档 `Config.audio_mode` / `queue` 无关的全局设置：`fixed48`（默认，原行为）、`follow`（跟随曲目采样率）、`bitperfect`（跟随 + 旁路一切改样点的处理）；`ctl quality [mode]` 读写，设置页「音质」一栏三选一，`PlayerState.audio_mode`/`output_rate`/`bitperfect` 回显
- 解码侧：`Reader::rate()`（Symphonia 取容器参数、WV/APE 取文件头、DSF 取 FIR 输出 176.4k）决定目标频率；`Reader::set_target_rate()` 让 `Pipeline` 只在源/目标不同频率时才建 rubato，同频直通；`fixed48` 仍是 48k
- 输出侧：ring 按 `MAX_RATE = 384 kHz × 3 s` 预分配（约 9 MB），stream 格式 pod 改为按需重建；音频线程 20 ms 定时器发现 `requested_rate != connected_rate` 就断开重连（日志 `output rate X Hz -> Y Hz`），`stream_rate` 原子量是唯一的「当前输出频率」，位置/时长/交叉淡化都按它换算
- PipeWire 侧：`follow`/`bitperfect` 在开播前 `pw-metadata -n settings 0 clock.force-rate <rate>`，让 graph 和 DAC 一起切频；Stream 以同频率 `F32LE` 连接，PipeWire 全程不重采样
  - 该版本 PipeWire 的 `clock.rate` 元数据不刷新（sink 实际已在 44100，元数据仍写 48000），所以不能用它判断成功：改为重新连接后轮询 `pactl list sinks` 的 `Sample Specification`（`wait_for_sink_rate`，最多 700 ms），sink 跟不上就把 stream 退回 sink 自带频率并按该频率重采样
  - 停止/队列结束/退出时清 `clock.force-rate 0` 并把 stream 放回 48k；native DSD 开始前也清一次，避免和 passthrough 抢频率
- bit-perfect 语义：回调里增益固定 1.0、跳过 EQ/crossfeed；解码侧跳过 ReplayGain、交叉淡化设为 0（淡化混音本身就改样点）；音量命令改走 DAC 硬件 mixer（`default_sink_alsa_card()` → `HardwareVolume::open`，状态里 `volume` 回显硬件音量，`hardware_volume` 同步）
  - 没有 ALSA mixer 的 sink（虚拟输出、只有软件音量的 HDMI）在 bitperfect 下拒绝音量命令并提示用 DAC 旋钮，而不是偷偷改软件增益
- 频率变化会 flush ring（旧频率的样点不能和新频率混播），所以跨频率的相邻曲目不是无缝的；同频率仍走原 gapless 路径
- 实测（隔离守护进程 + 真实 DAC，模式 `follow`）：44.1k APE → `output_rate` 44100、`pw-top` 显示 DAC `S32LE 44100`、本进程 stream `F32LE 44100`；192k WavPack → 192000；两种频率下播放位置每秒推进 1000 ms，seek 到 120 s 后位置正确；`ctl stop` 后 `clock.force-rate` 回 0、stream 回 48000
- 实测（bitperfect）：启动即读出 DAC 硬件音量（0.638），`ctl volume 0.5` 把 `hardware_volume` 改成 0.503937（硬件档位），软件音量原子量不变；DAC 拔掉后默认输出变内置扬声器（48k-only），播放 44.1k 曲目时按预期先试 44100 再退回 48000 并重采样，硬件音量落到 HDA `Master`（测试后已复位为 0）

## 4. 常用命令

```bash
cargo build
cargo build --release      # Rust 1.95 是项目 MSRV；stable 支持 profile.release 的 panic=abort

./target/debug/v1vid daemon
./target/debug/v1vid ctl scan
./target/debug/v1vid ctl list
./target/debug/v1vid ctl play /path/to/song.flac
./target/debug/v1vid ctl queue 0 /path/a.mp3 /path/b.flac
./target/debug/v1vid ctl seek 3000
./target/debug/v1vid ctl next      # prev / loop all|one|off
./target/debug/v1vid ctl crossfade 3000
./target/debug/v1vid ctl crossfeed weak   # off / weak / strong
./target/debug/v1vid ctl dsd auto      # auto / pcm / native
./target/debug/v1vid ctl quality follow # fixed48 / follow / bitperfect；不带参数显示当前模式与输出频率
./target/debug/v1vid ctl eq on        # on / off / import <file>
./target/debug/v1vid ctl replaygain track   # off / track / album
./target/debug/v1vid ctl replaygain target -18
./target/debug/v1vid ctl analyze      # status / force
./target/debug/v1vid ctl hwvolume 0.6  # native DSD 硬件音量
./target/debug/v1vid ctl dac            # 小尾巴状态
./target/debug/v1vid ctl dac set filter 4  # 停止播放后写 hardware setting
./target/debug/v1vid ctl dac balance 0 5   # 左/右衰减 0..200
./target/debug/v1vid ctl output            # 列出输出 sink
./target/debug/v1vid ctl output set <sink> # 切换系统默认输出并重连播放流
./target/debug/v1vid ctl lyric
./target/debug/v1vid ctl lyrics background  # overlay / background
./target/debug/v1vid ctl ui on
./target/debug/v1vid ctl quit
```

歌单暂无 `ctl` 子命令；UI 通过 `playlist.*` IPC 方法管理，`v1vid ctl` 目前只覆盖播放/曲库/DAC/EQ/歌词等入口。

配置与数据：

- `~/.local/share/v1vid/config.json`：曲库根目录、音量、DSD/EQ/ReplayGain/spatial（含 IR 路径）/crossfeed 模式与 target、首选输出设备
- `~/.local/share/v1vid/library.db`：SQLite 曲库、歌单、歌单条目
- `~/.local/share/v1vid/state.json`：ui/lyrics 期望状态
- `~/.local/share/v1vid/ui.json`：上次停留的页（`player`/`library`/`stage`/`eq`/`device`/`settings`/`about`）与页内 `eq_section`（`eq` / `spatial`）
- `~/.cache/v1vid/lyrics/`：歌词缓存
- `~/.cache/v1vid/covers/`：内嵌封面提取缓存
- `~/.cache/v1vid/thumbs-v2/`：封面缩略图（不超过 480px、保持宽高比的 JPEG；播放页与墙共用）
- `~/.cache/v1vid/frost/`：毛玻璃底图（96×96 PNG）
- `$XDG_RUNTIME_DIR/v1vid/control.sock`：本地 IPC

## 5. 验证状态

自动检查：

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets
cargo test -p v1vid-core
cargo test -p v1vid-ui
cargo build
```

当前结果（2026-11-25）：

- `cargo test -p v1vid-core`：172 个测试通过（另有 2 个 `#[ignore]`：192 kHz CPU 基准、手动响度文件测量）
  - LRC 基础/增强解析、GBK 编码识别
  - CUE：75 帧/秒换算、单/多 FILE 判定、INDEX 00 兜底、GBK 解码、偏移越界拒绝
  - 交叉淡化混合、队列前进/循环/跳转
  - 默认曲库为 `~/音乐`、同目录封面/通用图片回退、失效记录清理与根目录边界
  - DSD 低通 DC 增益、DSD64/128/256/512/1024 抽取、DSF raw bit-reverse/交错；DSDIFF 与同比特 DSF 的 PCM 逐样点相等、DST 容器与解码
  - rubato 44.1k→48k、48k 直通
  - EQ biquad/参数解析/preamp/软限幅
  - 动态 EQ：soft-knee 曲线、cut/boost 增益量、44.1/96/192 kHz 一致性、频段选择性、立体声联动、attack/release 时间常数、boost headroom、极端输入有限性
  - EQ 高级编辑：增删段时 solo/选中索引保持有效、A/B 两份快照往返、非增益类型隐藏增益、导入错误带行号
  - 静态频谱：FFT 单音落在对应 1/24 倍频程、静音/过短窗口跳过、窗口位置不越界、峰值归一化、WAV 端到端 1 kHz 峰值、空/静音曲目无频谱、缓存 key 区分 CUE span 与文件版本
  - 响度补偿：ISO 226 1 kHz 归一化、20 Hz/12.5 kHz 斜率与标准表一致、50–70 phon 线性近似、音量 1.0 bit-exact、低频/高频提升量、amount 缩放、30 dB 衰减与 12/4 dB cap、40 ms 平滑、关闭淡出、44.1/96/192 kHz 一致性、极端输入有限性
  - 播放边界：`UnexpectedEof` 视为正常结束；环形缓冲按实际采样率限制为 3 s
  - ReplayGain 标签解析、tag/scanned fallback、peak 限制
  - R128 K-weighting/gating、单声道/立体声、专辑分组
  - crossfeed off/weak/strong 与低通混合
  - 歌单：同曲只存一次（append / set_items）、缺文件保持位置、删除歌单只删自身条目、`我的喜欢` 只播种一次且删除后不复活、旧表重建、append 返回值
  - 专辑分组与单曲专辑保留
- `cargo test -p v1vid-ui`：51 个测试通过
  - 封面墙 pack：无缝覆盖、不重叠、同输入稳定、窗口变宽不放大瓦片、大专辑面积更大
  - 取色：纯色封面主色、低饱和回退、HSL 往返
  - 毛玻璃：底图尺寸与模糊几何
- 本次文档更新重跑了完整检查：`fmt --check`、`clippy --workspace --all-targets`、`cargo test -p v1vid-core -p v1vid-ui`（core 117 / ui 34）、`cargo build`，全部通过

手工验证：

- 两首测试曲 gapless：第一首 6s 播完才切第二首，末尾缓冲播完才 stopped
- 3s 交叉淡化：约 3.4s 切入第二首，总长从 10s 缩短到约 7s
- 录制输出频谱：440Hz 淡出与 660Hz 淡入重叠，过渡区无静音
- 内嵌封面 MP3：提取到缓存并在 UI 显示；同目录封面回退也验证通过
- Opus：实际 `.opus` 文件扫描、播放、seek（120s）正常
- xHE-AAC：实际 `mp4a.40.42` M4A（exhale 编码）通过 Symphonia MP4 demux + `fdk-aac-rs` 解码播放正常；AAC-LC/HE-AAC 走同一 FDK 路径
- WavPack：实际 1.9 GB / 24-bit / 192 kHz 整轨专辑被扫描入库（`codec=WavPack`、时长 47:22），隔离守护进程播放、`ctl seek 1200000` 即时跳转并继续播放；解码输出与 `ffmpeg` f32le 逐采样一致（前 20 s 与 600 s 处 seek 各 0 差异），块内非对齐 seek（600.001 s）同样 0 差异
- APE：4 个实际 `.ape`（含 v3.99 seek 表异常的那个）扫描、播放、seek 正常；整曲与 `ffmpeg` f32le 逐采样 0 差异，60 s 处 seek 后 2.6 s 内 0 差异；扫描 1149 个文件 0 错误
- CUE 分轨：`Abbey Road.cue` 在隔离守护进程里拆成 17 条（`Come Together` 260.5 s … `Her Majesty` 27.8 s），整文件行消失（1151 扫描 / 1165 入库 / 0 错误）；`ctl play 整文件.wv` 入队 17 轨并从第 1 轨开始；seek 到 256 s 后 4.83 s（即 cue 边界 260.533 s）切到第 2 轨且位置从 0 继续（旧 Off 语义；现 Off 在曲末停止，见下一条）；`next`/`prev` 在分轨间正常；删掉 cue 再扫描把 17 条换回一条 47:22 的整轨行，放回 cue 再扫描又换回 17 条
- 循环 off 回归：`Abbey Road.wv` 第 1 轨 seek 到 258 s，结束后 `status=stopped`、track 仍是 `Come Together`、位置停在 260.533 s；修复前会进入第 2 轨
- CUE 单测：75 帧/秒换算、单/多 FILE 判定、INDEX 00 兜底、GBK 解码、偏移越界拒绝（core 测试 83 → 90）
- DSD256：实际 11.2MHz `.dsf` 扫描/封面/播放/seek 正常；release 频谱有正常音乐内容，电平正常
- native DSD：实际 DSD256 自动切到 Pro Audio，ALSA 进入 `DSD_U32_BE`、352.8kHz；停止后恢复 analog-stereo，PCM 流重新接回；`pcm` 模式强制走 FIR→PCM
- native DSD 硬件音量：DSD 激活时状态返回 `native_dsd=true` / `hardware_volume=0.299`，UI 显示独立滑条；`ctl hwvolume 0.35` 将 ALSA `PCM` 从 30% 改到 35%，再恢复 30% 验证通过；`ctl hwvolume 0` 将 `PCM` 置 0% 并显示 `[off]`，确认是 switch mute 而非仅最小音量
- 设备页（安装 udev 前）：`ctl dac` 返回 `detected=true`、`2fc6:f13b`、`LETECIEL MAGIVANT` 和 `permission=false`；UI「设备」标签页显示基础信息与权限提示，验证了无权限降级路径；厂商控制帧校验/音量档位有单测覆盖
- udev：`docs/70-leteciel-dac.rules` 已安装；`ctl dac` 可读出固件 `3.0.0`、filter `NOS`、output `High`、DAC class `Class AB`、HVC `开`，LED/balance 状态也可读
- DAC 写入：停止状态下把 filter/output/dac_class/hvc/led 逐项写回当前相同值，全部成功并回读一致；另把 filter 从 NOS 写到 Slow/相位补偿再恢复 NOS，两次回读一致；播放中调用 `ctl dac set filter 4` 被拒绝，提示先停止播放
- balance：`ctl dac balance 0 0` 居中；`0 5` 回读 `L0 R5`（左移）；`0 200` / `200 0` 两端分别回读 `L0 R200` / `L200 R0`，201 被范围校验拒绝，最后恢复 `0 0`；0x05 帧单测覆盖
- depop：写 1 后回读仍为 0，确认当前固件不支持，已移除相关 UI/命令
- 失效清理：库中 100 行里有 87 条指向已删文件，重扫后降到 12 行，`removed` 只在首轮增长，第二轮为 0
- MP3 容错：`TextDecode("UTF-16 string has an odd length")` 的 ID3v2.4 文件改用 no-tags 属性 + `id3` 标签后全部解析成功；实际库 `scanned 384 / indexed 384 / errors 0`
- WavPack：`Yesterday Once More.wav` 实为 `wvpk`（384kHz/32-bit 标称，低 8 位为抖动噪声）；`ffmpeg -c:a flac` 转 24-bit FLAC 后扫描/播放正常，证明该文件是 24-bit 内容
- 封面取色主题：带封面曲目切歌后 UI 自动变色；无封面回退应用自身深色底；播放页/封面墙/抽屉使用封面色面板
- DSP 基础：44.1k 单声道测试曲经 rubato 到 48k，PipeWire 流为 F32LE 48k 2ch，录音电平正常
- EQ：当时 10 段 RBJ peaking + preamp + −1 dBFS 软限幅；`ctl eq on/off/import`、config 持久化、native DSD 旁路；用 Leteciel MIRA L/R 平均 + JM-1 target 生成内置 preset
- EQ IPC：隔离守护进程里 `ctl eq get/band/dyn/preset save|list|load|delete/flat` 全流程通过，`config.json` 的 active/saved/version 持久化；`ctl eq dyn` 现在会真正驱动 DSP
- 动态 EQ 实测：隔离守护进程里 `eq flat` + 第 1 段 `dyn -24 3 10 150 10 boost` + `eq on` 连续播放 5 s 无 panic/NaN/断流，位置正常前进；release 基准 16 段静态 192 kHz 0.85% 单核、16 段中 10 段动态 2.87% 单核（34.8× 实时）
- 提前切歌修复：`告白气球`（FLAC，STREAMINFO 多报 1632 帧）在旧逻辑下解码到文件尾时 Symphonia 返回 `UnexpectedEof`，错误分支 `queue.next` + `begin()` 清空约 26 s 已解码缓冲，3:08 就切到下一轨。现在 `UnexpectedEof` 视为正常结束，buffer 按实际采样率限制为 3 s；seek 到 212 s 后 loop all 在 215.0 s 切到 `床边故事`，loop off 在 215.146 s 停止，日志不再出现 `play ...: packet: unexpected end of file`
- 响度补偿实测：隔离守护进程里 `ctl loudness on`、`amount 0.5`、音量 0.1 播放 3 s，位置正常前进、无 panic/NaN；`config.json` 写入 `equal_loudness`，重启后保留 `amount`；`bitperfect` 下状态显示 `bitperfect: true`，响度链路旁路；`ctl loudness amount 1.5` 被拒绝
- 响度补偿量化（`Punishing Gray Raven Vol.1/1-11 Final Creation.flac` 前 60 s，48 kHz，实际 `EqualLoudness`）：音量 0.4 → 宽带 +2.11 dB，31.5 Hz +3.06、63 Hz +2.73、125 Hz +2.35、1 kHz +0.35、12 kHz +0.69；音量 0.2 → 宽带 +3.84 dB、31.5 Hz +5.40；音量 0.1 → 宽带 +5.66 dB、31.5 Hz +7.78。手动复现：`V1VID_LOUDNESS_SAMPLE=<file> V1VID_LOUDNESS_VOLUME=0.4 cargo test --release -p v1vid-core loudness_compensation_on_file -- --ignored --nocapture`
- ReplayGain：读取 `REPLAYGAIN_TRACK/ALBUM_GAIN/PEAK` 标签，写入 DB，`ctl replaygain off/track/album`，播放前应用并做 peak 限制；metaflac 标签测试通过
- EBU R128：后台 `ctl analyze [force|status]` 用 BS.1770 K-weighting + 400ms/100ms 门限扫描，写入 `lufs/lufs_peak`；按专辑 tag 合并 block 得到 `album_lufs`；单声道/双声道分别与 ffmpeg −21.6/−21.8 LUFS 对齐
- Crossfeed：简化延迟 + 低通 + 对侧衰减，off/weak/strong，UI/CLI/config，native DSD 旁路
- 设置页：显示模式写成 `window_mode`，`wallpaper` 启动后 `niri msg layers` 的 Bottom 层出现 namespace `v1vid`、on-demand 焦点，封面墙全屏铺满且没有新 toplevel；冷启动默认页面写成 `ui.json` 的 `default_view`，设为 `settings` 后重启 UI 直接停在设置页；滚动手势写入 `natural_scroll`，`WallWheel` / `LyricsWheel` 按 `scroll_sign()` 取反；字体族与字号写入 `font_family` / `text_scale`，字号即时生效，字体族经 `ui_generation` 重启 UI/歌词后生效
- 输出设备：`ctl output` 枚举出 LETECIEL、内置扬声器、HDMI；播放中 `ctl output set` 切换，`pactl list sink-inputs` 的 sink 从 151 → 62 → 151；首选设为 LETECIEL 后，启动时从扬声器自动认领、外部改默认不被抢、DAC 节点重建时播放中自动切回；`pactl set-card-profile ... off` 后状态变 paused 且提示“输出设备已断开”，节点恢复后提示变“首选输出已恢复（按播放继续）”但仍暂停，`resume` 后重新连上；`ctl output preferred off` 后停止认领
- 内核：7.4-rc2 的 SOF/HDA ASoC 回归（`fail to add hda routes, ret -19`）在 7.3.1 稳定内核上消失，`sof-hda-dsp` 与内置扬声器正常枚举
- UI：release 下封面墙可拖动/滚轮平移并环绕；点击专辑进入专辑页，点击曲目从该行开始播放；外部 `ctl play` 后 500ms 轮询会同步当前曲目与队列；毛玻璃底图与强调色随封面切换
- 歌单：`我的喜欢` 首次启动自动出现；同一首歌重复加入不会产生重复条目；保存队列、新建/删除歌单、播放歌单时缺失文件被跳过
- AAC 容器声道占位值：xHE-AAC M4A 的 `channels` 元数据显示 32，但 FDK `stream_info` 输出 1 声道，播放按实际值处理

## 6. 已知限制

- 输出选择是系统级默认 sink（`pactl set-default-sink`），会影响其他应用；尚未做 per-app pinned
- 首选设备按“启动/出现/默认失效”认领，不常驻强制；其他应用改默认后 v1vid 会跟随
- 热插拔只做暂停/提示和切回首选，不自动恢复播放；native DSD 播放中不认领首选、也不会立即迁移 DSD link；默认 sink 为虚拟/缺失时会被 monitor 判为不可用并暂停
- 交叉淡化起点依赖曲目 duration 元数据；VBR/异常元数据可能让淡化提前或缩短
- 手动上一首/下一首是立即 flush，不是交叉淡化
- 封面缓存、墙缩略图和毛玻璃底图都不会自动清理，随曲库增长占用 `~/.cache/v1vid/`
- 取色只在内存计算（每次封面变化重新算），没有手动强调色/对比度覆盖；无曲目时的桌面色板只在启动时读一次，主题切换需重启 UI 才反映
- 封面墙按专辑名分组，不把 album artist 纳入 key：同名但不同艺术家的专辑会合并；没有按艺术家/年份/添加时间排序，也没有列表视图
- 墙每帧从完整曲目列表重新分组和 pack（只实例化可见的环绕副本），超大曲库没有虚拟化/缓存布局
- 搜索在 UI 侧对已加载的完整列表做大小写不敏感过滤；DB 另有 `library.search`（`LIKE`），但 UI 未调用；没有 FTS5 / 拼音
- 歌单：UI 只提供新建/删除/打开/播放/移除条目；`playlist.rename` 虽在 IPC 中可用但 UI 未接，条目不能拖动排序，删除歌单无确认弹窗
- 项目 MSRV 为 Rust 1.95（`oxideav-wavpack`/`oxideav-ape` 的编译器要求）；发布构建使用 stable，release profile 使用 stable 支持的 `panic = "abort"`
- PCM 重采样已换 rubato；DSD→PCM 路径的最后一级仍是线性 176.4→48k
- 扫描会在每轮结束时清理失效记录，但没有增量 mtime 优化，每轮仍全量读取标签
- 失效清理以 `Path::exists()` 为准；若把音乐根目录临时改名或卸载后又扫描，未挂载期间不会被误删，但挂载点被替换成空目录时会删除该路径下记录
- 歌词本地支持 LRC / TTML(AMLL) / 内嵌多语言 USLT 标签；在线来源为 vkeys（QQ 音乐）→ AMLL（Hub 搜索 + amll-ttml-db GitHub Raw 直链，Hub `/v1/lyrics/get` 兜底）→ 可选 Meting，未接网易云/酷狗；逐字 `yrc` 已能取到但暂未渲染
- WavPack/APE 已原生支持；WMA/MPC/TTA/TAK/SHN/Speex 仍未支持。WavPack 的 `.wvc` 修正文件不读（hybrid 明确拒绝，不按有损播放）；WavPack 内 DSD 支持 DSD64–1024 单/双声道与多声道（0x0D mask 下混 stereo；raw/native/DoP 仅单/双声道）
- `fixed48` 仍是默认：24/192 的 WavPack、44.1 kHz 的 APE 都被 rubato 重采样；要用原生频率需手动切到 `follow`/`bitperfect`（设置页或 `ctl quality`）
- `follow`/`bitperfect` 的频率切换是系统级的：graph 换频会把其他应用的流一起重采样，切换瞬间有一次短暂中断；不支持该频率的 sink 会回落并在本进程重采样
- `bitperfect` 在 Linux 下只对带 `HW_VOLUME_CTRL` 的 PipeWire sink 调硬件音量（ALSA 设备与蓝牙 AVRCP 均可，HDMI 纯软件音量不可），native DSD 用 ALSA card mixer；没有硬件音量的输出保持满幅、禁用滑条（`volume_control: unavailable`），不再猜任意 ALSA control 或显示旧设备残留值。PipeWire 仍在链路里（非独占 DMA），所以是「v1vid 不重采样、不改样点」，不是绕过声音服务器的绝对位精确
- 跨采样率的相邻曲目会 flush ring，不是无缝；同采样率仍 gapless。native DSD 不受这三个模式影响（本来就是独立 passthrough 路径）
- 多声道 WavPack（PCM/DSD）、FLAC/ALAC/WAV/CAF、DSF/DSDIFF 按扬声器布局下混 stereo；多声道 APE 与 >3 声道 AIFF 明确拒绝；raw/native/DoP 直通仅单/双声道
- CUE 分轨只支持单 `FILE` 整轨；分轨边界要重新 open + seek，WavPack 有块索引基本无缝，APE 一帧 6.7 s、seek 要解一帧（约 0.5 s），整轨 APE + cue 连播会有一次可听的停顿
- 分轨的响度是整文件测一次的同一个值，没有按区间分析；LRC 侧车按媒体文件名找，整轨专辑只能有一个同名 LRC（分轨共享），在线歌词按分轨 title/artist 查
- `.dsf` + cue 仍按整文件播放；cue 里的 `REM DISCID`/`REM COMMENT` 等未入库
- MP3 标签容错只在 `lofty` 整体失败时启用；若只是单个字段解码失败但 `lofty` 仍返回成功，该字段会按 lofty 的结果处理
- AAC 解码使用 `fdk-aac-rs`（FDK-AAC 纯 Rust 移植），需遵守其上游许可证/专利条款
- DSD 是转 PCM 播放或可选 native；native 依赖 PipeWire/WirePlumber `PortConfig` passthrough 和 `pactl`/`pw-cli`/`pw-link`
- native DSD 为独占模式：无 PCM 混音、无交叉淡化、软件音量不生效；硬件音量条依赖 card 的 ALSA `PCM`/`Master` mixer，card 不暴露 mixer 时只能用 DAC 旋钮；无 playback switch 的 mixer 在 0 时只是最小 dB，不是真正静音
- DSD256 的 FIR 较重；核心 crate 在 dev profile 用 `opt-level = 3`，release 更省
- 设备页仅识别 LETECIEL `2fc6:f13a/f13b`；硬件写入只开放 filter/output/DAC class/HVC/LED 和左右平衡（UI ±200，衰减 0..200），且只在 stopped 状态允许；厂商数字 volume 和 UAC2 Bass/Mid 未开放（后者 detach `snd-usb-audio` 会中断播放）；depop 固件不支持
- 设备页的厂商状态/写入依赖 `/dev/bus/usb` 权限；未安装 `docs/70-leteciel-dac.rules` 时只显示 USB 身份和权限提示
- 硬件写入没有额外确认弹窗；依赖“必须停止播放”作为防误触门槛，output High 和 DAC class 切换仍可能明显改变声音
- MPRIS、媒体键未做
- Crossfeed 是简化延迟/低通设计，不是完整 bs2b；native DSD 旁路
- EQ 仅作用于 PCM 路径；native DSD 自动旁路。UI 已支持逐段频率/增益/Q、ON/OFF、preset 选择和撤销/重做；类型/动态参数编辑、保存为、A/B 与导入仍在 CLI 或下一步（`ctl eq band/dyn/preset`、`ctl eq import`）
- 响度补偿是相对音量曲线的相对补偿，没有实际 SPL 校准；ISO 226 纯音曲线对音乐只是近似，2–4 kHz 的小凹陷未建模；只提升不衰减，音量 1.0 时完全旁路；bitperfect/native DSD 旁路
- ReplayGain 优先标签；无标签时需先跑 `ctl analyze`。album LUFS 用每轨 400ms block 合并，跨轨边界的窗口是近似值；分析仍逐文件串行
- AAC 的 MP4 容器声道元数据可能不准（xHE-AAC 常见），播放以 FDK `stream_info` 为准；AAC seek/gapless 尚未做专门回归
- 墙瓦片点击即打开专辑，专辑内点击曲目即播放；没有单独的“仅选中”手势，也没有多选/批量加入歌单

## 7. 下一步候选

1. 歌词格式：QRC 逐字、更多在线源（本地 TTML、多语言 USLT 与 AMLL Hub 远程 TTML 已支持）
2. 音质：R128 LRA/True Peak；EQ 高级模式 `View::Eq`（M3，方案见 `docs/eq-plan.md`）；DSD→PCM 最终重采样可换 rubato
3. 曲库体验：歌单重命名/拖动排序、FTS5/拼音搜索、增量扫描；AAC seek/gapless 回归
4. 输出：per-app pinned、断线自动续播策略（当前只切回设备）、native DSD 输出切换
5. 封面墙：按艺术家/年份/添加时间排序或筛选、超大曲库虚拟化、缓存清理、手动强调色
6. 系统集成：MPRIS、媒体键、托盘菜单完善
7. 可选：独占 ALSA 的 native DSD/DoP 输出（与 PipeWire 互斥）
8. 高清格式：多声道 DSD（DSF/DFF/WavPack 已支持）、白名单小缺口（mka/webm/m4b/mp2）、WMA/MPC/TTA/TAK

## 8. 变更记录

| 日期 | 内容 |
| --- | --- |
| 2026-11-11 | Phase 0 骨架、曲库扫描、播放、seek/队列/循环、UI、悬浮歌词、托盘 |
| 2026-11-11 | gapless 连续环形缓冲、线性交叉淡化、边界切换/末尾停止修正 |
| 2026-11-11 | 默认曲库改 `~/音乐`；ID3/FLAC 内嵌封面提取、同目录封面回退、DB 迁移、UI 显示 |
| 2026-11-11 | 原生 Opus（rusty-opus）与 DSF/DSD64/128/256（多级 FIR 转 PCM）、DSF ID3/封面 |
| 2026-11-23 | DSDIFF（`.dff`）PCM 播放：FRM8/PROP/DSD 解析、MSB-first 交错读取、`dsd_track()` 与 DSF 共用元数据；与同比特 DSF 逐样点一致 |
| 2026-11-23 | DSDIFF native 直通（与 DSF 共用 `DsdRawSource`/`DsdLayout`，整文件生效，分轨走 PCM）；修复守护进程被强制结束后 `clock.force-rate` 残留，启动时清零 |
| 2026-11-23 | DST 压缩的 DSDIFF：移植 orpheic-decoders 的 MIT DST 解码器（`decode/dst.rs`），`DSTF` 帧解压成 1/75 秒 DSD 后走 FIR/native；FATE 样本与参考解码器逐字节一致；1–6 声道、seek 按帧对齐 |
| 2026-11-11 | 可选 native DSD over PipeWire：auto/pcm/native、Pro Audio 切换、PortConfig passthrough、手动 link、profile 恢复 |
| 2026-11-11 | 封面取色主题：主色提取、iced 动态主题、强调色标题/歌词、封面色面板 |
| 2026-11-11 | DSP 基础：PCM 链改 f32、rubato 流式重采样、PipeWire F32LE、crossfade/tail 改 f32 |
| 2026-11-11 | 10 段 parametric EQ：RBJ peaking、preamp、软限幅、AutoEQ 导入、UI/CLI 开关、native DSD 旁路 |
| 2026-11-11 | ReplayGain：标签读取/DB 迁移、track/album 模式、peak 限制、UI/CLI 开关、PCM 路径应用 |
| 2026-11-11 | EBU R128：K-weighting、400ms/100ms gating、`ctl analyze`、LUFS/peak 入库、ReplayGain 回退 |
| 2026-11-11 | R128 收尾：后台分析/状态轮询、专辑 block 合并、target −18/−23 可配置 |
| 2026-11-11 | Crossfeed：延迟/低通对侧混合、off/weak/strong、UI/CLI/config |
| 2026-11-11 | xHE-AAC：Symphonia MP4 demux + fdk-aac-rs 解码、M4A 播放；列表点击即播放/状态回写选中项 |
| 2026-11-11 | native DSD 独立硬件音量：ALSA PCM/Master mixer、`native_dsd`/`hardware_volume` 状态、UI 滑条与 `ctl hwvolume`；0 映射到 playback switch off |
| 2026-11-11 | 顶部「播放 / 设备」标签页；设备页只读 LETECIEL USB 身份与厂商状态（`nusb`、0xA0–0xA4）、权限提示、`ctl dac` |
| 2026-11-11 | DAC 硬件写入：filter/output/DAC class/HVC/LED，仅在 stopped 状态允许，写后回读；`ctl dac set`；新增左右平衡 UI ±200 / 衰减 0..200；无效 depop 已移除 |
| 2026-11-11 | 增加 `v1vid.desktop` 和从 `cK.png` 截取的 512×512 应用图标 |
| 2026-11-11 | 增加本进度文档 |
| 2026-11-12 | 失效曲目清理（限定根目录、不误删未挂载盘）+ MP3 标签容错（lofty 失败时退回 no-tags + `id3`）；release profile 精简；桌面入口/图标 |
| 2026-11-13 | 在线歌词（vkeys 搜索+歌词、标题匹配、本地缓存、翻译合并）；歌词层 overlay/background 切换 |
| 2026-11-13 | 托盘增加「歌词层级」单选；`restart_lyrics` + `lyrics_generation` 让 supervisor 真正重建歌词 surface |
| 2026-11-13 | 曲库按专辑分组；音频回调绑定内核隔离核 |
| 2026-11-13 | 主窗口歌词改滚动列表，当前行固定中线，滚轮浏览 3 秒后回到播放位置 |
| 2026-11-14 | 「曲库」标签页 + 封面墙：专辑分组、加权递归二分、无缝瓦片、水平/垂直环绕、拖动/滚轮平移、专辑页与缩略图缓存 |
| 2026-11-14 | 浮动顶部/底部 chrome，仅在指针靠近边缘时展开；搜索改为实时过滤墙面的 mini-search |
| 2026-11-14 | 队列抽屉 + SQLite 歌单：`我的喜欢`、同曲唯一、保存队列、新建/删除/播放/移除；`ui.json` 记住上次页面 |
| 2026-11-14 | 毛玻璃封面底图、玻璃按钮、封面色窗口底色；强调色修正 |
| 2026-11-14 | 文档同步到封面墙/歌单版本（README、PROGRESS，测试数 56 + 9） |
| 2026-11-14 | 新增 `docs/refactor-plan.md`：模块拆分、类型化 IPC 边界与分阶段迁移方案（未执行） |
| 2026-11-15 | 扫描后台化：`ScanJob` 独立线程，`library.scan` 立即返回、`library.scan.status` 报进度；初始扫描与 `ctl scan` 同路径；UI 扫描完成后后台重载曲库；`poll()` 只在连接状态变化时改状态文字（此前每 500ms 覆盖一次，进度与提示不可见） |
| 2026-11-15 | 热插拔默认 sink 改为事件驱动：监听 `default` metadata 的 `default.audio.sink`，监视器不再每秒 `spawn` `pactl`（strace 实测空闲 15 秒仅启动时一次） |
| 2026-11-15 | 设备页 IPC 不阻塞：刷新、输出切换、DAC 写入与平衡全部后台执行（`DeviceUpdate`）；刷新只允许一个在途请求；新增 `background` 模块统一「后台执行一次、结果转消息」 |
| 2026-11-15 | 字体枚举移出启动路径：`fc-list` 改为进入设置页时在后台线程执行（`FontsReady`），启动不再枚举 |
| 2026-11-15 | 封面准备不阻塞：调色板、毛玻璃与播放页/专辑页封面改用 480px 缩略图，在 `v1vid-art` 线程完成；缩略图保持宽高比（缓存目录 `thumbs-v2`） |
| 2026-11-15 | 歌词查找不阻塞：在线查找移入后台 worker（`core::lyrics_lookup`），`lyrics.get` 本地即答；无结果的歌曲 10 分钟内不重复联网 |
| 2026-11-15 | 模块拆分进度：`app.rs` 3056 → 155 行，拆出 message/update/theme/services/view/prefs/format/types/subscription；core 外移 queue、mix、scan cover。阶段 1、2 完成 |
| 2026-11-15 | 阶段 3：新增 `core::api` 类型化客户端与 DTO，UI/`ctl` 全部改走该入口，删除 UI 的 IPC 包装与本地歌单 DTO；模式枚举新增 `as_str()` |
| 2026-11-15 | 阶段 4：`player.rs` 3025 → 454 行，拆出 `player/{cpu,decode,state,playback,output,native_dsd}.rs`；Player 公开 API 与 Engine 未变 |
| 2026-11-15 | 阶段 5：`engine.rs` 669 → 56 行（domain handlers）、`db.rs` 767 → 327 行（schema/tracks/playlists/settings）、`main.rs` 340 → 30 行（daemon/ctl） |
| 2026-11-15 | 模块拆分收口：最终功能回归通过；fmt/clippy/tests/build 全部通过，无行为变化 |
| 2026-11-15 | 输出设备切换（方案 A）：`output.sinks/select`、`ctl output`、设备页选择器、`Player::reconnect_output`；实测播放中 LETECIEL ↔ 内置扬声器切换正常 |
| 2026-11-15 | 输出热插拔：PipeWire registry 监听 sink 移除 + 默认 sink 轮询；断开时暂停并写入 `output_notice`，恢复后 `resume` 重连 |
| 2026-11-15 | 首选输出设备：`Config.output_preferred`（node/card/描述三级匹配）、`output.preferred[.clear]`、★ 标记；启动/出现/默认失效时认领，恢复只切设备不续播 |
| 2026-11-15 | 设置页：`View::Settings` + `view/settings.rs` + `services/settings.rs`；主窗口冷启动页面写入 `ui.json.default_view`，`startup_view()` 优先固定页 |
| 2026-11-15 | 滚动手势设置：`ui.json.natural_scroll`，反向封面墙平移与歌词浏览（`scroll_sign()`），列表滚动保持系统方向 |
| 2026-11-15 | 字体系统：`typography.rs` 收编全部文本尺寸与三档字号；`font_family` 经 `.default_font()` 应用；`fc-list` 字体搜索；`ui_generation` + 「重启界面」按钮 |
| 2026-11-15 | 字体预览：搜索结果的字体名按该字体本身渲染，方块表示该族缺对应字形；预览句柄一次构建，避免重复 leak |
| 2026-11-15 | 壁纸模式安全边距：顶栏、表单、搜索、曲库详情、抽屉统一下移 48px，避开 noctalia 顶栏点击区 |
| 2026-11-17 | 顶栏提示线可隐藏：`ui.json.bar_hint`（默认开）。收起态那条 3px 强调色 hairline 受它控制；隐藏后仍保留同高透明区域用于唤出栏。壁纸安全区高度改为 `ui.json.safe_inset`（默认 48，0–200 滑条），改高度同步重建输入区域 |
| 2026-11-15 | 伪装壁纸：壁纸模式下新增「壁纸」页签（设备与设置之间），选中即只留工具栏、窗口透明，输入区域只留收起态条带；归冷启动默认页面管，切换不重启 UI |
| 2026-11-15 | 主窗口双模式：`ui.json.window_mode` = `window` / `wallpaper`；复用同一 App/view，经 layershell Bottom 层 + `exclusive_zone -1` 全屏渲染，切换走 `restart_ui` |
| 2026-11-15 | 无曲目底色跟随桌面：新增 `system_theme`，依次读 `~/.cache/nyxuri/palette.toml`（Material You）与 `~/.config/niri/colors.kdl`；兜底链为当前封面 → `ui.json.last_palette` → 桌面色板 → 内置深色，启动时解析一次；设置页显示当前来源 |
| 2026-11-15 | 封面模糊可开关：`ui.json.frost`，默认开；关闭后不绘制模糊封面底图，只留半透明底色，壁纸直接透出 |
| 2026-11-17 | 封面句柄复用：调色板结果直接给出 `iced::widget::image::Handle`，墙/播放页/专辑页每帧改为克隆已缓存的句柄（重建 32.7ns → 克隆 7.9ns），不再每帧重算路径哈希 |
| 2026-11-22 | WavPack（`.wv`）原生解码：`oxideav-wavpack` 块层 + 头部扫描索引，采样级 seek，与 `ffmpeg` 逐采样一致；`.wv` 进扫描白名单 |
| 2026-11-22 | Monkey's Audio（`.ape`）原生解码：`oxideav-ape` + memmap 整文件逐帧解码，v3.99 seek 表截断修复；4 个文件全曲与 `ffmpeg` 差 0 |
| 2026-11-22 | CUE 虚拟分轨：`cue.rs` 解析器（单 FILE、75fps、GBK 回退、REM ReplayGain），扫描两阶段 + 覆盖抑制/清理，`media_path`/`cue_start_ms`/`cue_end_ms` 迁移，`Reader::Span` 精确切分，整文件路径入队展开为整张分轨 |
| 2026-11-23 | 首选输出认领不再每秒重抢：metadata 只接受 `subject == 0` 的事件（客户端注销的 `key=None` 曾把默认清空），认领结果下一拍确认，被别的策略按住时记下来并停手，直到该默认变化或用户重选/设备重现 |
| 2026-11-23 | 采样率跟随 + bit-perfect：`audio_mode` 三档、`Reader::rate/set_target_rate`、按需重建 stream、`clock.force-rate` + sink 回读校验、bitperfect 旁路软件音量/EQ/crossfeed/ReplayGain/淡化并改用 DAC 硬件音量；`ctl quality` 与设置页入口 |
| 2026-11-27 | EQ 系数改按实际 stream rate 设计：`follow` 模式 44.1/96/192 kHz 曲线不再整体偏移；rate 变化重建，AutoEQ preamp 与响应计算同率；core 120 测试 |
| 2026-11-27 | EQ 完整 RBJ 类型：引入 `biquad 0.6`，新增 `FilterKind`（peaking/shelf/LP/HP/BP/notch/all-pass），AutoEQ 支持 LSC/HSC/LPQ/HPQ，旧配置默认 peaking；core 124 测试 |
| 2026-11-27 | EQ 数据模型与 IPC：`DynamicParams` 占位、`EqConfig.saved/version`、16 段（模型 32）、`player.eq.get/set` 与 preset CRUD、`ctl eq get/set/band/dyn/preset/flat`；core 129 测试 |
| 2026-11-27 | 循环 off 语义修正：当前曲目结束即停，不再自动进入下一队列项；修复单文件 CUE 专辑（APE/WV）在 Off 下继续下一分轨；实测 Abbey Road.wv 第 1 轨结束停在同轨；core 131 测试 |
| 2026-11-27 | 动态 EQ：每段可选 cut/boost，TPT SVF 检测 + 固定 SVF bell、功率包络、6 dB soft-knee、attack/release/range、左右联动、boost headroom、FTZ/DAZ；192 kHz 10 段动态 2.87% 单核；core 140 测试 |
| 2026-11-27 | EQ M1 文档收尾：README 写明动态 EQ 的语义和限制，AGENTS 增加 EQ 架构与许可证说明，THIRD_PARTY_NOTICES 更新为 396 个包（393 个第三方）并注明动态 SVF 为自研 |
| 2026-11-27 | 提前切歌修复：FLAC STREAMINFO 多报帧数时 Symphonia 的 `UnexpectedEof` 按正常结束处理；解码错误不再用 `begin()` 清空缓冲，而是走 `advance_on_eof` / 播完缓冲再停；环形缓冲按实际采样率限制为 3 s（44.1 kHz 不再预读 26 s）；实测 `告白气球` 播到 215.0 s；core 142 测试 |
| 2026-11-27 | M2 响度补偿：ISO 226:2003 相对等响曲线，130 Hz low shelf + 10 kHz high shelf，按音量衰减线性缩放（30 dB 衰减上限、12/4 dB cap、`amount` 缩放）；40 ms 平滑、淡出后旁路；`config.equal_loudness`、`player.loudness[.get]`、`ctl loudness`、设置页「音质」开关与强度滑条；bitperfect/native DSD 旁路；core 156 测试 |
| 2026-11-27 | 响度强度滑条：设置页 0–100%，拖动只改 `PlayerState.loudness_amount`，`on_release` 才提交 `player.loudness` 并落盘；`poll()` 在拖动期间保留草稿；`PlayerState.loudness_amount` serde 默认 1.0 |
| 2026-11-27 | M3-1 数据模型与响应：`EqBand.enabled`（serde 默认 true；禁用段静态 identity、动态检测关闭）、`EqPreset::response_db`（启用段静态和，不含 preamp/动态）、`auto_preamp` 复用、`EqControl::snapshot` + `Player::eq_runtime`、`player.eq.get` 返回运行时预设；隔离 daemon 验证 `persist=false` 不写盘、`persist=true` 写入 `enabled`；core 161 测试 |
| 2026-11-28 | M3-5 EQ 高级编辑：8 种类型、动态 Cut/Boost + 阈值/比率/范围/attack/release/检测 Q、solo（运行时单段预览，不落盘）、增删段、保存为/重命名/删除、A/B 内存快照、AutoEQ 导入（错误带行号）；core 179 / UI 51 测试 |
| 2026-11-28 | M3-6 静态平均频谱：daemon `spectrum` 模块（8–24 个 4 s 窗口、自研 16384 点 FFT、1/24 倍频程 240 点、静音跳过、单任务后台线程与内存缓存）、`player.spectrum`、均衡页灰色区域与「频谱」开关、换曲清图；release 实测 257.6 s FLAC 首次 0.60 s、缓存 0.1 ms；core 179 / UI 49 测试 |
| 2026-11-28 | M3-4 EQ 基础编辑：选中段频率/增益/Q 滑条、每段 ON/OFF、60 ms 尾随预览（`persist=false`）、松手/离开/重开页面 `persist=true`、undo/redo（32 层，内存）、预设加载/平坦改为本地草稿并自动开启 EQ；曲线圆点拖动改频率/增益、视口范围读数、窄范围 3 刻度；禁用段选中曲线 muted、总响应排除；core 172 / UI 48 测试 |
| 2026-11-28 | M3-3 均衡页：`View::Eq`（tab + 设置页入口）、`eq_editor` 状态、`player.eq.get` 加载、启用/预设加载/平坦、总响应 + ISO 60↔80 phon 参考 + 当前响度补偿、滚轮缩放/拖动平移/双击复位、只读 band 列表；`EqResponse` 预计算系数、`iso_contour_difference_db`/`EqualLoudness::response_db`；core 172 / UI 44 测试 |
| 2026-11-27 | M3-2 无爆音实时更新：`EqProcessor` 保存当前/目标参数，30 ms 滑音（log 频率/log Q、dB 增益）、每 32 样本 `retune` 保状态、5 ms 结构性淡出/淡入、preamp ramp；`EqControl::apply` 同率 `queue_preset`、换率硬重建；`reset` 应用 pending target；禁用段不参与插值；1 kHz −24→+24 dB 实测最大差分 1.00× 稳态、结构性切换 1.24×；192 kHz 10 段动态 2.89% 单核；core 168 测试 |
| 2026-12-01 | 曲线直接编辑（`acee640`）：左键按空白处新建段并拖动，按圆点选中并拖动，指针严格映射；满 16 段时替换最近段；新段继承选中段的类型与 Q 并按频率插入；拖动只越过真正经过的邻居，无序预设不被重排；滚轮悬停圆点调 Q（每格 ×1.1，撤销一步）；中键拖动平移，移除双击复位（保留按钮与滚轮缩放）；添加段改为按频率插入 |
| 2026-12-01 | 曲线 P0-b（`f45f90c`、`3a0ade5`、`e31aaca`、`7b38449`）：Shift+滚轮调圆点增益（每格 0.5 dB）；指针处频率/增益读数；方向键微调选中段（左右 1/12 倍频程，上下 0.5 dB），长按合并为一步撤销；Esc 取消按住中的按下/拖动，恢复按下前的草稿与选中；名称/导入框有焦点时方向键不生效；按下统一记录手势，新建/替换段只产生一步撤销 |
| 2026-12-03 | 场景 DSL 缺陷修复：`校验场景`（文件/图片/无效 `exit`/token 越界 + shader pass）、`TextBind`/`TokensBind`、顶层 `background_parallax` 与旧文件迁移、默认值收敛、`scene_edit` 改为类型化整体写回；详见 `docs/scene-dsl-review.md` |
| 2026-12-03 | 场景面板可描述性：叠加层说明锚点/`dx`/`dy`（像素）；视差下拉 0/1/负值标「静止/同速/反向」；元素行下只读显示字号/字重/间距/三档 alpha/入出抬升（弹簧刚度/阻尼、补间 ms），`exit` 标「未绘制」 |
| 2026-12-03 | 场景背景与层可编辑性：frost/cover 的 dim/zoom、color 的 rgba 滑块（草稿预览、松开类型化写回、无变化不写）；层行显示底/顶、派生用途与元素数 |
| 2026-12-03 | 场景数值输入：行距、元素 `dx`/`dy`、字号、图片/效果透明度、效果半径；回车提交，解析失败保留草稿，越界值由 sanitize 钳制 |
| 2026-12-03 | 场景新增元素/层：每层「添加」文字/词行/效果/图片（图片路径输入），列表末尾添加层；新值用类型默认，图片缺失由校验场景报告 |
| 2026-12-03 | 场景面板撤销与冲突保护：32 步文件快照撤销；编辑前比对上次加载文本，撤销前比对编辑后文本，外部修改拒绝覆盖；工作台编辑清空历史 |
| 2026-12-03 | 场景文档收口：新增 `docs/scene-fields.md` 作为字段/默认值/范围/界面覆盖的单一来源；`lyrics-stage.md` 修正四类元素、背景视差、M6 状态与测试数；`AGENTS.md` 缩为架构与约束 |
| 2026-12-03 | 场景收尾：当前行 token 越界提示、超过 4 层的校验警告、颜色写法文档、`version: 1`（缺省 1，未来版本拒绝） |
| 2026-12-03 | 场景编辑收尾：多文件快照撤销/重做（工作台代码应用、通道、增删 pass/Common）；全部数值字段输入（视差、字重、token 布局/alpha、效果/动画参数） |
| 2026-12-03 | 词行换行开关：`ElementEdit::Wrap` 接到 tokens 的开/关按钮，文字元素返回错误；D12 死代码清零 |
| 2026-12-03 | 层/元素重排：层 ↑/↓ 调整从下到上的栈，元素 ↑/↓ 调整列表绘制顺序；首末项禁用箭头，走类型化写回并可撤销 |
| 2026-12-03 | 背景类型切换：「类型」下拉在 frost/cover/color/shader 间切换；frost/cover 保留压暗，shader 先填路径并创建空通道/缓冲；类型化写回可撤销 |
| 2026-12-04 | 着色器方向与 Shadertoy 对齐：文件通道倒序上传（`v = 0` 为底边），仅直出屏幕的 Image pass 把 `fragCoord` 翻到左下原点（uniform `v1vid_flip`），Buffer 不翻转；三条非对称无头用例 |
| 2026-12-04 | 着色器工作台加 GLSL 语法高亮：自写行内词法器（`app/glsl_highlight.rs`，`text_editor::highlight_with`），注释/预处理/数字/关键字/类型/uniform/调用分色，无新依赖；9 条单元测试 |
| 2026-12-04 | 场景配置窗改为居中大窗：左列场景列表/新建，右列当前场景设置且只滚动一次；舞台加暗色遮罩，点遮罩或 `×` 关闭；去掉三处嵌套固定高度滚动区和右下角贴边的 320px 卡片 |
| 2026-12-04 | 着色器工作台同样改为居中大窗：左列 pass 列表（新增/删除），右列 pass 名+路径+关闭、工具栏、铺满的代码区、渲染设置一行、通道条；去掉贴右边的 720px 面板 |
| 2026-12-04 | 空场景切到着色器可用：选「着色器」在 `shaders/<场景名>/image.glsl` 创建模板并立即指向它（已有则沿用）；工作台应用时创建缺失目录；删除路径输入框；`stage_scene_flow.rs` 端到端覆盖新建→着色器→Common→Buffer→通道 |
| 2026-12-04 | 撤销「切到着色器」时一并删除刚创建的模板：场景编辑的记账泛化成可带附文件的撤销条目，`before = none` 的文件在撤销时删除、重做时写回；已存在的文件不进条目 |
| 2026-12-05 | 工作台 pass 列表区分文件：每项第二行显示文件名（外部文件带目录），标题行改用相对数据目录的路径并在超宽时折叠中间、保留文件名；渲染设置在窄窗折成两行，修掉竖直溢出 |
| 2026-12-05 | 着色器体积通道（路线 A）：`channels[].depth` 切片数 → 头部按维度声明 `texture3D`/`sampler3D`、绑定布局按 pass 生成、竖排图集上传为 3D 纹理；`glsl_fix` 特化 `sampler3D` 参数；校验整除；无头测试覆盖 3D 采样 |
| 2026-12-05 | 程序化体积目标：buffer 的 `depth > 1` 渲染成 3D 纹理，每片一次 pass（`depth_slice` + `iSlice` 动态 uniform 偏移），通道自动按 3D 采样；校验通道深度必须等于 buffer 片数；无头测试覆盖两片不同内容 |
| 2026-12-05 | 覆盖扩容：语料支持 `// channels: 3d` 并补 7 条（体积、sampler3D 参数、SDF、cube 已知失败、同通道 texture/textureLod/texelFetch、2D+3D 混用、iChannelResolution.z）；无头加体积矩阵（深度×缩放）、片数上报、体积 buffer 被另一个 buffer 采样 |
| 2026-12-05 | 场景 JSON 的 libFuzzer 目标：反序列化 → sanitize → validate → 写回 → 再解析，断言往返一致与通道/buffer 片数落在 1..=128；种子 3 个（默认、token、shader+体积）；`scripts/fuzz.sh` 加入 scene |
| 2026-12-05 | 面板级端到端：`App::update`/`Message` 公开，新增 `stage_app_flow.rs` 在隔离数据目录里发真实消息（新建/非法名、切背景、撤销重做、元素增删、外部修改拒绝与重载、删除场景、损坏场景不替换）；两处变异验证能抓住回归 |
| 2026-12-05 | 覆盖率/变异基线：`scripts/coverage.sh`（v1vid-ui 62.9% 行，按未覆盖行排序）、`docs/testing.md` 记录各层与缺口；对 `app/services/stage.rs` 跑 114 个变异体（91 抓 19 漏 4 不可编译），按漏网清单补了 DRS/响度跟随时序、背景滑条提交、数字输入、元素两步删除等测试；顺带把 `App::update`/`Message`/两个 draft 类型公开给集成测试 |
| 2026-12-05 | 内建函数矩阵：`shader_builtins.rs` 每个 GLSL 内建一条最小用例（含 prelude 的 7 个 shim），80 支持、5 已知缺口（textureGather / imulExtended / umulExtended / mix+bvec / interpolateAtCentroid）；支持数下降或缺口开始编译都会失败 |
| 2026-12-05 | 扫描器升级：`shadertoy_scan` 支持 `// channels:`、`--summary`、`--top`、`--oracle`（glslang 对照，320 es，标注 naga 缺口 / shader 错）；对语料跑出 37/38 通过、cube 为 shader 错；真实样例只作发现，不提交 |
| 2026-12-05 | 语法支持面盘点：struct/数组/循环/switch/位运算/矩形矩阵/out-inout/重载/宏/#if/discard/gl_FragDepth 等都支持；把 `iTimeDelta` 等全局量、`sampler2DShadow`、`imageLoad/Store` 三条缺口固化成语料 `expect: fail`；记录「能编译但不能跑」的两类（用户 UBO binding、额外 out） |
| 2026-12-05 | 支持面落成文档：新增 `docs/shader-support.md`（入口/阶段、全局量、语法、内建 80+5、通道类型、能编译但不能跑的两类、如何用测试与扫描器保持更新），`testing.md` 改为指引，`AGENTS.md` 与 `lyrics-stage.md` 加链接 |
| 2026-12-05 | 编译期拒绝：用户声明的全局 `out`（含 `layout(location=N)`）与 `uniform`/`buffer` 块（含 `layout(binding=N)`）在 parse 前被拦下，报出文件名行号；新增语料 `42_user_output.glsl`、`43_user_uniform.glsl`，`shader-support.md` 的「能编译但不能跑」改为「编译期拒绝」 |
| 2026-12-05 | 补齐 Shadertoy 时钟全局量：`iTimeDelta`/`iFrameRate`（按 `iTime` 差值，首帧 0）、`iDate`（UTC，自算公历）、`iSampleRate`（44100）、`iChannelTime[4]`（都用 `iTime`；因 WGSL uniform 不支持 4 字节步长数组，改为 vec4 传入后在 footer 解包成私有全局数组），语料 39 翻为 pass，高亮补 `iDate`，无头测试验证五个值到达 shader |
| 2026-12-05 | 真实导出扫描发现 `iFrame` 类型错误：Shadertoy 声明为 `int`，我们写成 `float`，导致 `min(iFrame, 0)` 这类写法在 naga 校验时报 float→int；头部改为 `int iFrame`，`Globals.frame` 改 `i32` 并按整数打包，oracle/glsl_fix 包装同步；真实 `bufferA`/`image` 两个 pass 现在都能编译，语料 39 增加 `min(iFrame, 0)`，无头测试检查 `iFrame == 750` |
| 2026-12-05 | 补 `mix` 的 bool 选择器：naga 不认识 GLSL 4.5 的 `mix(genType, genType, genBType)`，在 `HEADER_HELPERS` 用 `v1vid_mix` 重载 + `#define mix v1vid_mix` 实现（float 选择器重载转发给内建，函数体在宏之前，避免 WGSL 里同名用户函数遮蔽内建），内建矩阵 82 通过 / 4 缺口，语料加 `44_mix_bvec.glsl`，无头测试验证四个分量选择结果 |
| 2026-12-05 | 补 `textureGather`：naga GLSL 前端不认识、WGSL 又无法从 GLSL 直接调用，改为在 `HEADER_GATHER` 里用 `textureLod(..., 0)` 采 2x2 footprint 的四个 texel 中心（通道无 mip 链，LOD 0 正确；保留 sampler wrap），`glsl_fix` 按参数个数把 `textureGather`/`textureGatherOffset` 改到 `v1vid_gather2/3/3o/4` 并特化 sampler 参数，未用到的 sampler 函数会被删掉；内建矩阵 85 通过 / 3 缺口，语料 `45_texture_gather.glsl`，无头测试与 `texelFetch` 对拍 |
| 2026-12-05 | 补 `imulExtended`/`umulExtended`：把 32 位操作数拆成 16 位半字做完整 64 位乘积，标量 + ivec/uvec 2/3/4 重载；有符号高字按负数操作数减去其幅值，并避免越界 int/uint 转换；内建矩阵 89 通过 / 1 缺口（`interpolateAtCentroid`），语料 `46_extended_mul.glsl`，无头测试覆盖高位/负数/向量结果 |
| 2026-12-05 | `interpolateAtCentroid` 改为阶段模型缺口：管线无 varying，给它专用报错；从内建矩阵移除无效用例（参数必须是 fragment input，`0.5` 本身非法），矩阵变为 89 通过 / 0 缺口；文档注明它是输入模型限制，不是缺函数 |
| 2026-12-05 | `sampler2DShadow` 改为输入模型缺口：通道是颜色纹理，没有深度纹理/比较采样器可绑；新增源码预扫描（`find_shadow_sampler`，识别 2D/cube/array shadow 类型）在 naga 前给出 `unsupported declaration` 消息，扫描器标为 policy；语料 40 改成真实的 uniform shadow 用法，文档同步 |
| 2026-12-05 | `cube` 改为数据模型缺口：通道是一张 2D 图，没有六面 cube view；`find_sampler_type` 识别 `samplerCube`/`samplerCubeArray`/`textureCube` 等类型，在 naga 前给出 `unsupported declaration` 消息并标为 policy；语料 35 改成真实 uniform samplerCube 用法，文档注明可用 equirectangular 图手动转换 |
| 2026-12-07 | 跨平台计划：先做 Linux 构建矩阵（x86_64/aarch64 × glibc/musl），新增 `.github/workflows/linux.yml` 与 `alpine-musl.Dockerfile`；musl 用 Alpine 3.24 的 apk rust（动态链接，静态 rustup 工具链无法 dlopen libclang，pipewire-sys 的 bindgen 会失败），产物依赖 Alpine 的 pipewire/alsa 运行库；`docs/cross-platform.md` 记录矩阵、本地复现和移植阶段；决定 `bitperfect`/DSD 为所有平台必做（非 Linux 用 DoP），壁纸模式与桌面歌词为非核心、保持 Linux-only；README 修正过期的 nightly/panic-immediate-abort 说明 |
| 2026-12-07 | 补 RISC-V 计划：`riscv64gc-unknown-linux-gnu`/`-musl` 均为 Tier 2 with host tools，源码无需移植（同一套 Wayland/PipeWire/ALSA）；新增手动 `riscv64-spike` 工作流，在 `riscv64/ubuntu:22.04` 里用 QEMU 跑原生 rustup 工具链构建 glibc 产物（`workflow_dispatch` + `continue-on-error`，冷启动数小时，只做编译验证）；文档记录 glibc 下限、`gc` 基线（不用 `+v`）、llvmpipe/Imagination/AMD 的 Vulkan 差异、无 FTZ、环回验收条件，以及 LoongArch64 作为第四个选项 |
| 2026-12-07 | 编译门禁：`linux.yml` 加 `check-riscv64`（交叉 gcc 编 C 依赖、bindgen 指回 host 目标做 `cargo check`，约 1 分钟，只查 cfg/指针宽度，不链接）；本地用 zig 交叉验证 aarch64/riscv64 全 workspace `cargo check` 通过；修掉 `a_missing_level_sample_decays_toward_silence` 依赖运行中 daemon 的问题（拆出 `stage_level_from(Option<f32>)`，守护进程不在时按静音处理），UI lib 282 通过 |
| 2026-12-07 | CI 拆分：`linux.yml` 拆成 `ci.yml`（main/PR + 代码路径过滤，fmt/clippy/test/check-riscv64，无产物）和 `release.yml`（`v*` tag 或手动，gnu/musl × x86_64/aarch64，产物保留 7 天）；避免每次 push 跑全矩阵和上传 artifact，公开仓库的分钟数虽免费但 500 MB artifact/10 GB cache 仍有限；`riscv64.yml` 保持手动 |
| 2026-12-07 | Windows 编译门禁：`pipewire`/`alsa`/`libc`/`ksni`/`iced_exwlshell` 改为 Linux 目标依赖；`player/output`、`player/hotplug`、`hardware_volume`、`ipc` 用 `#[path]` 分派 Linux 实现或桩；`dac` 在 Windows 保留枚举但 USB 控制传输报未实现；`mmap` 用创建/写入时间做身份；壁纸输入区域和歌词层 `cfg`；`ci.yml` 加 `check-windows`（windows-latest，msvc，`--all-targets`）；本机 zig 交叉 `cargo check --target x86_64-pc-windows-gnu` 通过，Linux clippy/测试保持全绿 |
| 2026-12-07 | 落盘 WASAPI 设计：`docs/wasapi.md` 记录 COM 对象图、shared/exclusive/bitperfect/DoP 的模式映射、渲染线程与 ring 的数据流、模块布局、`output/process.rs` 的 DSP 抽取前提、格式协商、endpoint ID/热插拔/`IPolicyConfig`、端点音量、DoP 无法探测的限制、HRESULT 恢复表、托管 CI 无音频端点的测试边界和 P2a–P3e 实施顺序 |
| 2026-12-07 | P2a：把 `output/linux.rs` 的每块 DSP（flush、paused、bitperfect 旁路、EQ、crossfeed、响度、limiter、level、position）抽到后端无关的 `output/process.rs` 的 `Processor`；`AudioControl` 也移到那里，PipeWire 回调和 WASAPI 桩共用；新增 6 个 Processor 单测（bitperfect、软件音量、paused、underrun、flush、native silence），core 测试 201→207，Linux clippy/测试全绿，Windows 交叉 check 无警告 |
| 2026-12-07 | P2b：新增 `platform/format.rs`（共享 48k f32、exclusive 16/24/32-bit 候选、DoP 176.4/352.8k 的纯格式协商，7 个单测在 Linux 跑）和 `platform/windows/audio.rs`（COM apartment、`EnumAudioEndpoints`/`GetDefaultAudioEndpoint`、endpoint ID + `PKEY_Device_FriendlyName`/`PKEY_DeviceInterface_FriendlyName`、`OutputPreference` 映射、`WAVEFORMATEXTENSIBLE` 构造）；`windows` 0.62 目标依赖；core 测试 207→214，Windows 交叉 `cargo check --all-targets` 干净 |
| 2026-12-07 | P3a：`player/output/windows.rs` 实现 WASAPI shared-mode fixed48——COM MTA、默认 endpoint、`IAudioClient::Initialize`（48k f32 + `AUTOCONVERTPCM`/`SRC_DEFAULT_QUALITY`/事件回调）、`IAudioRenderClient` 预填与事件循环、复用 `Processor`；`follow`/`bitperfect` 明确报错直到 exclusive；`wave_format` 对 f32 使用 `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT`（新增纯测试），core 215；Windows 交叉 check 干净，真机运行未测 |
| 2026-12-07 | P3b：WASAPI exclusive follow——`follow_candidates`（f32 优先，24-in-32/packed24/i32/i16 兜底）、`IsFormatSupported(EXCLUSIVE)` + `Initialize` 探测、`GetDevicePeriod`×4 缓冲、按轨率重建 client（Stop 后重新 Activate，WASAPI 不允许二次 Initialize）；全部格式被拒时回落共享 48k，写回 `requested_rate` 让解码器重采样，并通过新增的 `AudioControl::backend_note` → `output_notice` 显示原因；`format.rs::write_stereo_frame` 处理整数左对齐与饱和，7 个纯测试；固定 48k ↔ follow 运行时可切换；core 215→222，Windows 交叉 check 干净，真机未测 |
| 2026-12-08 | P3c：WASAPI bitperfect——`decode::Reader::output_bits()`（Symphonia `bits_per_sample`、WavPack/APE 声明的位深、DSD FIR→PCM 记 24）经 `Shared::set_source_bits` 传到音频线程，独占格式改用 `exclusive_candidates(rate, source_bits)`（16-bit→I16、24-bit→24-in-32/packed、32-bit→I32）；`platform/windows/volume.rs` 用 `IAudioEndpointVolume` 实现 `HardwareVolume`，每次读写重新进入 MTA 打开 endpoint，0 静音/非 0 解除，端点消失时回落当前默认；`HardwareVolume::open_default()` 统一 Linux/Windows；主音量滑块在 bitperfect 下显示“硬件音量”；所有独占格式被拒时回落共享 48k、保留 DSP 旁路并注明非 bit-perfect；core 222→223，Windows 交叉 check 干净，真机未测 |
| 2026-12-08 | P3d：DSD over PCM——`DsdMode::Dop`（ctl/工具栏显式 opt-in，Windows 上 Auto→Dop→Pcm，Linux 上 Dop 提示后回退 PCM）；`platform/format.rs::DopPacker` 把 `DSD_U32_BE` 按 4 字节/声道分组打成 24-bit DoP 字（0x05/0xFA 交替、跨块保持相位、seek 复位），3 个纯测试验证标记、字节序和 24-bit 写回；Windows-only `decode/dop.rs` 包装 `DsdRawSource`，`Reader::Dop` 走普通 f32 ring，DSF/DSDIFF/DST 共用；Windows 独占打开 176.4/352.8k 24-in-32 或 packed 24，`dop_active` 让 Processor 旁路所有 DSP、电平表归零、音量走 endpoint；拒绝或 DSD256 时回退 FIR PCM 并显示通知，DoP 激活时持续提示 DAC 必须支持 DoP；core 223→227，Windows/Linux clippy 与测试通过，真机未测 |
| 2026-12-08 | P3e：Windows 输出热插拔——新增 `platform/windows/notify.rs`（`IMMNotificationClient`，回调只向容量 1 的通道发唤醒）和 `player/hotplug/windows.rs`（MTA 监听线程 + 1s 安全 tick，复用抽到 `hotplug/watch.rs` 的 `OutputWatch`/`claim_step` 策略）；`platform/windows/policy.rs` 用自定义 `#[interface]` 声明未公开的 `IPolicyConfig` vtable（12 个槽位，只调 `SetDefaultEndpoint(eMultimedia)`），启动探针失败时明确回退跟随系统默认；`sink.rs` 在 Windows 上用 WASAPI 枚举/选择端点，`output.sinks/select/preferred` 与 `ctl output` 可用；render 线程监听 `output_epoch` 重新获取默认 endpoint，`AUDCLNT_E_DEVICE_INVALIDATED` 等错误进入 200ms 重试循环而不是结束音频线程；Linux 热插拔策略抽出后测试 10 个纯策略单测全部保留，core 227，Windows/Linux clippy 与测试通过，真机未测 |
| 2026-12-08 | Windows 打包：新增 `.github/workflows/windows.yml`（`workflow_dispatch` + `v*` 标签，windows-latest 上 `x86_64-pc-windows-msvc` release 构建，`RUSTFLAGS=-C target-feature=+crt-static` 静态 CRT），打包 `v1vid.exe` + README/LICENSE/THIRD_PARTY_NOTICES 为 zip；构建后先跑 `v1vid.exe nope`（退出码 2）并用 `dumpbin /dependents` 确认只依赖系统 DLL（无 vcruntime），产物约 10.7 MB zip / 23 MB exe；`docs/cross-platform.md` 记录产物内容和 console/无签名限制；手动触发 run 47978355952 成功 |
| 2026-12-08 | Windows 启动器与 tray 规划：新增 `crates/v1vid/src/bin/v1vid-ui.rs`（`windows_subsystem = "windows"`，初始化 tracing/paths 后调用 `v1vid_ui::run_ui()`）；`Supervisor::new` 在 Windows 上优先使用同目录的 `v1vid-ui.exe`，不存在时回退 `v1vid.exe ui`；`windows.yml` 打包两个 exe；新增 `docs/windows-tray.md`，用 raw Win32 `Shell_NotifyIconW` + message-only window 分 T1–T4 规划 tray（图标/打开主界面/退出、播放控制、快捷开关、图标资源/自启动/单实例），并说明不使用 ksni |
| 2026-12-08 | Windows tray T1：`crates/v1vid/src/tray.rs` 拆成 `tray/mod.rs` + `tray/linux.rs`（ksni 原样）+ `tray/windows.rs`；Windows 用隐藏顶层窗口（不能用 HWND_MESSAGE，否则收不到 `TaskbarCreated` 广播）+ `Shell_NotifyIconW`，右键菜单「主界面」/「退出」，左键双击切换主界面，`TaskbarCreated` 自动重建，500ms 定时器检查 shutdown，`TrayHandle::drop` post WM_CLOSE 并 join；daemon 的 cfg 扩到 windows；`supervisor::toggle_main_window` 抽出并新增 1 个单测（core 227→228）；`v1vid` 增加 windows 目标依赖；未真机测试 |
| 2026-12-08 | Windows IPC：`ipc.rs` 拆成 `ipc/mod.rs` + `protocol.rs` + `unix.rs` + `windows.rs`（+ 仅非 Unix/Windows 用的 `stub.rs`），两端共用换行 JSON 协议；Windows 用每用户命名管道 `\\.\pipe\v1vid-<SID>`，名字和单实例互斥量 `Local\v1vid-daemon-<SID>` 都由 `platform/windows/identity.rs` 从 token SID 得出（失败回退用户名），管道沿用创建令牌的默认 DACL 只允许本用户和 SYSTEM；daemon 启动前先抢互斥量，第二个实例直接报错退出；`ipc/windows.rs` 每连接一线程、`PeekNamedPipe` 截止时间轮询保持同步并保留 Unix 端超时语义，daemon 未启动时明确报“the v1vid daemon is not running”；`protocol.rs` 新增 2 个 wire-shape 单测（core 228→230），Linux/Windows clippy 与测试通过，Wine 下 daemon + ctl 端到端验证 |
| 2026-12-08 | Windows tray T2：`tray/windows.rs` 的 `spawn` 接收 `Arc<Engine>`，窗口线程只 `try_send` 菜单动作，`v1vid-tray-engine` 线程独占 engine 并执行 `player.pause/resume/previous/next`（无曲目时播放键不动作，避免 `resume` 在空队列上假装播放），每秒轮询 `player.state`，只在 tip 或 status 变化时 `PostMessageW(WM_TRAY_TIP)` 并 `NIM_MODIFY` 更新 tooltip；菜单为「播放/暂停、上一首、下一首、主界面、退出」，播放/暂停的文案跟随状态；tooltip `v1vid · [已暂停/已停止 ·] 标题 — 艺术家`，按 `szTip` 的 128 UTF-16 上限在字符边界截断；纯映射（tooltip、播放/暂停文案、`play_pause_method`）抽到 `tray/status.rs`，新增 6 个单测（bin 5→11，Linux 也跑），Linux/Windows clippy 与测试通过，真机未测 |
| 2026-12-08 | Windows tray 规划收口：取消 T3 快捷开关——EQ 与音频质量（fixed48/follow/bit-perfect、DoP）留在设置页和播放器工具栏，托盘不做 DSP/切流切换，避免第二个控制面和误点；T4 收敛为内嵌图标与溢出行为（单实例已完成，自启不进托盘菜单）；`docs/windows-tray.md` 增加“音频质量不是托盘职责”一节 |
| 2026-12-08 | 设置页新增「DSD 输出」：`Message::SetDsdMode` → `App::set_dsd_mode` 走 `player.dsd` 后台任务，与播放器工具栏 DSD 按钮共享同一状态；Windows 显示「自动 / DoP / PCM」，Linux 显示「自动 / 原生 / PCM」，各带回落说明（Windows DoP 不支持时回落 PCM；Linux「原生」严格报错、自动回落）；补充 AGENTS、wasapi 与 windows-tray 文档；UI 测试 282 保持 |
| 2026-12-08 | 修复 WASAPI 格式指针：`open_exclusive`/`initialize_exclusive`/`open_client` 原先把 `WAVEFORMATEXTENSIBLE.Format` 复制成 18 字节局部变量再传给 `IsFormatSupported`/`Initialize`，但 `cbSize=22` 会让 WASAPI 从其后读取 `Samples`/`dwChannelMask`/`SubFormat`，导致所有独占探测报 `0x88890008`、共享初始化报 `E_INVALIDARG (0x80070057)` 并每 2 秒重试；改为传整个结构体的 `&wave.Format`，并在 `platform/windows/audio.rs` 加 18/40 字节布局的编译期断言；WinBoat 实机日志确认 UI 能开窗，剩下等新包复测音频 |
| 2026-12-08 | 曲库目录可配置：新增 `library.roots.add/remove` IPC 与 `ctl roots add|remove`，添加时校验目录存在、写回 `config.json` 并立即扫描，移除只停止后续扫描；设置页新增「曲库」区（列表 + 路径输入 + 添加/移除，进入页面时从 daemon 读取）；默认曲库从硬编码 `~/音乐` 改为 `dirs::audio_dir()`（Linux XDG 音乐目录、Windows `%USERPROFILE%\Music`），旧配置仍以 `music_roots` 为准；config 单测改为断言单一路径且为绝对路径；core 230、UI 282、Linux/Windows clippy 通过 |
| 2026-12-09 | bit-perfect 状态诚实化：新增 `AudioControl::exclusive_active`，Windows 后端只在独占流真正打开时置位，共享回退清空；`PlayerState.bitperfect` 现在遵循实际流而不是请求的模式（DoP 仍算），回退后显示 `false` + `output_notice`；新增 `PlayerState::dsp_bypassed()` 让回退时音量滑块仍标“硬件音量”、EQ 页仍显示旁路，纯函数单测 2 个（core 230→232）；文档补充“f32 ring 下 16/24-bit 与 DoP 可精确往返、32-bit 不是 bit-exact”，以及 VM/loopback 不能验证、真机需数字捕获 |
| 2026-12-09 | 非 Linux 隐藏壁纸模式：设置页只在 `cfg!(target_os = "linux")` 时显示「壁纸层」选项与说明，`App::new` 在非 Linux 强制 `WindowMode::Window`，避免旧 `ui.json` 或 `V1VID_SURFACE=wallpaper` 让 UI 以为处于壁纸层却实际开普通窗口；`launch_window_mode` 在非 Linux 标 `allow(dead_code)`；UI 282、Linux/Windows clippy 与测试通过 |
| 2026-12-09 | Windows 壁纸模式：新增 `crates/v1vid-ui/src/wallpaper.rs`，向 Progman 发 `0x052C`，优先挂到 24H2 的 Progman 子 `WorkerW`、经典布局挂顶层 `WorkerW`、找不到时回退 `Progman + WS_EX_LAYERED`（24H2 的 Progman 无重定向位图且 flip-model DXGI 与 layered 不兼容，所以 WorkerW 优先）；窗口改 `WS_CHILD` + `WS_EX_NOACTIVATE/TOOLWINDOW`，按主显示器尺寸 `SetWindowPos`，首 tick 用 `window::raw_id` 取 HWND，失败则请求普通窗口；`WH_MOUSE_LL` 线程在桌面为前台时转发 hover、仅在 `safe_inset + 96px` 工具栏区转发并吞掉点击/滚轮，拖动期间持续转发；设置页在 Windows 重新显示「壁纸层」，新增 `docs/windows-wallpaper.md`；Linux/Windows clippy、UI 282 通过，真机未测 |
| 2026-12-09 | Windows 透明窗口 spike：vendor `iced_wgpu` 0.14.0（MIT，`vendor/iced_wgpu`），在 `window/compositor.rs` 加 `backend_options: wgpu::BackendOptions::from_env_or_default()`，让 `WGPU_DX12_PRESENTATION_SYSTEM=Visual` 选中 wgpu 27 的 DirectComposition 路径；`run_ui` 在 Windows 默认设 `Visual` + `WGPU_BACKEND=dx12`（显式环境变量可覆盖回 `Hwnd`/Vulkan）；iced_wgpu 原本就会在 surface 支持时选 `PostMultiplied`，而主题背景 0.72 alpha 因此能透出窗口后面的实时壁纸，不再依赖截图；Windows 壁纸 builder 增加与 Linux 相同的 disguised 透明 style；`[patch.crates-io]` + vendor 的 recursion_limit；Linux/Windows clippy、core 232、UI 282 通过，DComp 真机未测 |
| 2026-12-09 | Windows 壁纸层软件适配器回退：RDP/VirtIO 机器只枚举到 `Microsoft Basic Render Driver`（`DeviceType::Cpu`），`CreateSwapChainForComposition` 返回 `DXGI_ERROR_INVALID_CALL`，原 DComp 路径在 `Surface::configure` panic；`run_ui` 现在先枚举 DX12 适配器，只有软件适配器时改用 `WGPU_DX12_PRESENTATION_SYSTEM=Hwnd` 并置 `SOFTWARE_ADAPTER`；壁纸层因此是不透明子窗口，`App::wallpaper_background` 把 `%LOCALAPPDATA%\rs-shell\wallpaper.bmp`（回退 `TranscodedWallpaper` / `SPI_GETDESKWALLPAPER`）解码缓存为 `~/.cache/v1vid/wallpaper.png`，`view::view` 用 `stack` 画在页面后面，静态壁纸看起来与透出桌面一致；硬件适配器仍走 DComp 实时透出；本机验证日志 `dx12 adapters: [\"Microsoft Basic Render Driver\"] (software=true)`、`wgpu selected Bgra8Unorm with alpha mode Auto`，截图中桌面壁纸与图标均正常；`docs/windows-wallpaper.md` 增加软件适配器一节 |
| 2026-12-10 | DSD512/1024：`decode/dsd.rs` 的 `MAX_DSD_RATE` 白名单改为 `DSD_RATES`（2.8224/5.6448/11.2896/22.5792/45.1584 MHz），DSF 与 DSDIFF 头解析都接受；FIR 抽取 ratio 128/256（`OUTPUT_RATE` 176.4 kHz）沿用现有两级滤波，DSF/DFF 曲目现在会正常入库，不再被扫描器静默丢弃；Windows 的 DoP 仍只到 DSD128（`DopReader` 对更高率报“不支持”并回退 FIR PCM），native DSD512/1024 取决于 DAC 是否接受 705.6/1411.2 kHz；新增 DSF 头、抽取和 `read_track` 索引测试（core 新增 3 个，当前 276）；README/wasapi 文档同步 |
| 2026-12-10 | 音量持久化：`Config.hardware_volume: Option<f32>`（旧配置缺字段为 `None`）；`player.hardware_volume` 以及 bit-perfect 下的 `player.volume` 写回 `config.json`；`Player::set_startup_volume` 恢复软件音量并把硬件值放入 `saved_hardware`，`set_audio_mode(Bitperfect)` 和 native DSD 的 `Shared::set_hardware` 在打开 DAC mixer 时写回，daemon 重启/重插后不再自动弹回设备默认的 60%；UI 滑条拖动时 `persist=false`，`on_release` 的 `VolumeCommit`/`HardwareVolumeCommit` 才写盘，避免每步重写 config；新增 1 个 config 兼容测试（core 274→275） |
| 2026-12-10 | 搜索包含文件名：UI 的 `visible_groups` 在专辑/艺术家未命中时继续匹配 `Track.title/artist` 和 `path`/`media_path`，DB 的 `library.search` 的 LIKE 也加上这两列；文件名与标签语言不一致（例如文件叫“老鹰...”但 title 是 Hotel California）时仍能找到；新增 UI 2 个搜索单测和 DB 1 个路径搜索测试（core 275→276、UI 282→284） |
| 2026-12-10 | 封面严格模式：新增 `Config.strict_covers`（默认开）和 `ScanOptions`，无内嵌封面时不再借用同目录 `cover.jpg`/`folder.jpg`，设置页「封面严格模式」通过 `library.covers` 读写并在切换时重扫；`player.play` 的直接读取也遵守同一策略；新增 config 1 个默认值测试和 scan 1 个 sidecar 策略测试（core 276→278） |
| 2026-12-10 | native DSD 恢复：native 会把整张 card 切到 `pro-audio` 并把 sink 的 `PortConfig` 设为 `passthrough`，这两项是全局状态，残留时该 card 上所有程序都无声（UI 电平仍动），拔插一次才恢复。现在切换前把 (card, 原 profile, 默认 sink, node id) 写入 `native-dsd-restore.json`，正常结束在析构 PipeWire 对象**之前**恢复并删除，进程被杀则由 `Player::new` 的 `native_dsd::recover_leftover()` 读回还原；`NativeSetup::restore()` 幂等，profile 未切换时也会把 `PortConfig` 复位为 `dsp`。同时修正三处相关逻辑：`pcm_stream_present()` 改按 `application.process.id` + `state=running` 判断（旧代码按 node name 判断，断流后节点仍在，导致 native 永远退回 PCM 而“不再切 Pro Audio”）；链接 6 秒未建立即判失败，`auto` 下回退 FIR→PCM（旧行为是整轨报错无声）；`set_volume` 把 native DSD 也算进硬件音量分支，工具条滑条就是 DAC mixer，删掉重复的「DSD 硬件音量」行。实测 DSD512（`Miles Davis-Milestones, Yuko Mabuchi-DSD512.dsf`，22.5792 MHz）native 成功、停止后 profile/默认 sink/PortConfig 全部还原；`kill -9` 后重启 daemon 由 journal 自动修复；core 279、UI 284、Linux/Windows clippy 通过 |
| 2026-12-10 | native DSD 上限：设备广播的 DSD 速率是 PipeWire 的**范围**（本机 pro 节点给 352800–3072000），不代表 DAC 真能播——LECITEL 在 DSD512 上只有垃圾噪音，原逻辑却把它当“支持”。新增 `Config.dsd_max`（64/128/256/512/1024，默认 256），`auto` 与 `native` 共用；超过上限的文件在 `play_native_dsd` 入口即返回 PCM，不切 profile、不动 card，并通过 `output_notice` 提示「DSD512 超过上限 DSD256，已转 PCM」。`player.dsd.max` / `ctl dsd max` 读写，设置页新增「native DSD 上限」选项行与「当前：…」状态行；`PlayerState` 新增 `dsd_form`（native/converted/pcm），`native_dsd` 改由新的 `Shared::native_playing` 驱动——只有 passthrough 真正开始出样才算 native，失败的尝试不再自称原生；`converted`（降率直通）保留枚举与标黄渲染，实现留 stub。验证：DSD512 + 上限 256 → PCM、card 不动；DSD256 → native、停止后恢复；`ctl dsd max 512` 持久化、非法值 300 被拒；core 282、UI 284、Linux/Windows clippy 通过 |
| 2026-12-10 | DSD 降率直通（转换版）：新增 `decode/dsd_convert.rs`——先把 1-bit 流用“宽首级 + 352.8k 末级”的抽取级联解到 176.4 kHz（末级 255 taps、24 kHz，20 kHz 平直），再用二阶 delta-sigma（双积分 + 输出反馈）重调制回 DSD256；`Config.dsd_convert` 默认关，开时 `open_converted` 把超上限文件降率后走 native，`PlayerState.dsd_form=converted`、提示「DSD512 → DSD256（转换版，非直通）」，设置页新增开关与说明。同时 `Stage` 从 `VecDeque` 改成“双写环形窗口 + 连续切片点积”（逐位相同，含 DSD 解码回归），转换块长度精确为输入的一半（新增单测）。实测质量：1 kHz 满幅带内噪声 −95 dBFS，19 kHz 满幅 −69 dBFS（−26 dBFS 时 −89），即**并不完全无感**，因此默认关、文档写明；e2e：DSD512 → converted、`native_dsd=true`、停止后 profile/默认 sink 复原。core 288、UI 284、Linux/Windows clippy 通过 |
| 2026-12-10 | DSD→PCM 性能与高频：`ChannelFilter` 的第一级从“22.58 MHz 上的 191 taps FIR”改成 **4 阶整数 CIC**（4 组回绕的积分/梳状器，÷8，纯整数无乘法），后面接 63/255 taps 的级联，末级落在 352.8 kHz、24 kHz——所以 20 kHz 现在平直（旧滤波器的 −6 dB 点正好在 20 kHz，这是“PCM 比 mpv 闷”的根因）。点积换成 `dot`：AVX2+FMA 8-wide、4 个独立累加器（Rust 不会自动向量化浮点归约），aarch64 走 NEON，其余标量回退；累加顺序按 ISA 固定，运行可复现。`Stage` 改成“双写环形窗口 + 连续切片”，逐位不变。实测（单声道 1 s）：DSD64 7%→1%，DSD512 **47%→6%**；`decode/dsd_convert.rs` 复用同一 `Stage`/`dot`。新增 `the_top_octave_is_flat`（1 kHz vs 19 kHz 差 < 0.5 dB，DSD64/256/512）和两个 `#[ignore]` 计时基准（`dsd_realtime_factor`、`resample_realtime_factor`）。此外把 rubato 的相位插值从 Cubic 改成 Linear（256 相位下误差远低于滤波器本身），通用重采样从 27% 降到 13%——它现在是固定 48k 模式的主要开销，`follow` 实测仅 3%。core 288、UI 284、Linux/Windows clippy 通过 |
| 2026-12-10 | 重采样换成自研 SIMD 多相：去掉 `rubato`，新增 `simd.rs`（`dot`：AVX2+FMA 8-wide、4 累加器；NEON；标量回退）和有理多相 `StreamResampler`（比例约简为 L/M，44.1→48 是 160 相位、每相位 128 taps 的 Kaiser sinc，每输出帧一次 `dot`，L>4096 才放弃）。修了相位符号：窗口比整数位置早一个样本，所以 `distance = k - half - offset`；写成 `+offset` 会把 19 kHz 变成 23 kHz 鬼影（新测试 `the_audio_band_is_flat` 覆盖 44.1→48 / 176.4→48 / 96→48，1 kHz 与 19 kHz 都在 ±0.5 dB 内）。实测：44.1→48、176.4→48 均 **0.2% 单核**（rubato 是 27%），e2e FLAC fixed48 从 24% 降到个位数；新增 `content_above_the_new_nyquist_is_removed`（96→48 的 30 kHz 折叠 < −60 dBFS）和 `--ignored` 计时。`THIRD_PARTY_NOTICES.md` 去掉 rubato |
| 2026-12-10 | 重采样与 CIC 的收尾：`resample.rs` 换成自研有理多相（去掉 rubato），`simd.rs` 提供共享 `dot`；DSD 端把一级换成 **4 阶整数 CIC**——一阶 boxcar 在 ÷8 处的折叠只有 −21 dB 且正好落在 22 kHz 音频带内，实测 −47 dBFS 的信号相关噪声（把合成 SDM 的 1 kHz 满幅音染成嘶声），升到 4 阶后同一测量是 −70/−84/−89 dBFS（DSD64/128/256）。e2e：FLAC 44.1k fixed48 24%→**4%**、PCM DSD512 47%→**27%**、转换版 79%→64%（其调制器仍在音频回调里）。`THIRD_PARTY_NOTICES.md` 去掉 rubato，`cargo machete` 干净 |
| 2026-12-11 | 原生 DSD 的读盘/转换移出音频回调：`native_dsd` 新增 `spawn_source`——独立线程读 `DsdRawSource`（转换版在这里做 CIC+级联+重调制）并经有界 channel 送块，passthrough 回调只做 memcpy，欠载填空静音而不再阻塞 RT 线程；开播前预填 32 块（最长等 2 秒），seek 通过 channel 回传并清空已排队块，EOF 后线程不退出以便回 seek，teardown 时置 stop + 丢接收端解除阻塞并限时 join。实测转换版 31% 单核（`conversion_realtime_factor`），此前它整个跑在回调里，一个 16 KB 块 ≈2.9 ms 音频 + 同步读盘，抖动就欠载，这正是"转换版卡顿"的原因。新增 `the_producer_serves_blocks_and_seeks`（整文件→EOF→seek→续读）；core 292、UI 284、Linux/Windows clippy 通过。注意本机 DAC 未插，转换/原生无法 e2e 复测 |
| 2026-12-11 | 打包：新增 `scripts/package.sh`（把二进制、`.desktop`、hicolor 图标、AppStream metainfo、LETECIEL udev 规则装成一棵 `usr/` 树，并可选打成 `v1vid-<target>.tar.gz`），`release.yml` 改为调用它并在构建后逐项检查产物（少一个图标就失败，而不是等用户装上才发现），同时把 release 构建从 nightly 换成 stable——AUR 源码包用的是发行版 rust，只有这样才能保证发出去的二进制和 AUR 能编出来的是同一个东西（依赖的实际下限是 1.95，manifest 的 `rust-version` 只是本仓库代码的下限）。新增 `packaging/io.github.swordreforge.v1vid.metainfo.xml`（`appstreamcli validate` 通过）和 `packaging/aur/{v1vid,v1vid-bin}/PKGBUILD`：依赖按产物实测（NEEDED 是 libpipewire-0.3/libasound，winit/wgpu 再 dlopen libwayland-client/libxkbcommon/libEGL/libX11，路由与字体分别 spawn `pactl`/`pw-*`/`fc-list`），`-bin` 同时支持 x86_64/aarch64 资源。打包不设 `target-cpu`：热点已经由 `simd.rs` 在运行时派发 AVX2/FMA，`-C target-cpu=native` 只会让包在别的机器上 SIGILL，安装脚本按 CPU 重编译同理不做。顺带补上真正的单实例：Linux 上 `ipc::serve` 在 bind 前会 unlink 旧 socket，第二个 daemon 会接管控制通道并重复打开音频设备（这正是 native DSD 报 ALSA `EIO` 的原因），现在 `daemon` 在 socket 有人应答时直接拒绝启动；`.desktop` 的 `Exec` 改成新的 `v1vid open`（有 daemon 就请求主窗口，没有才启动并显示 UI）。本地用 makepkg 实际打了 `v1vid-bin`（12.3 MB，`pacman -Qlp` 校验文件表），源码包经 `--printsrcinfo` + 完整 makepkg 构建验证；首次构建失败暴露了两件真实的事：本地 makepkg 会注入 `RUSTFLAGS="-C target-cpu=native"`（CachyOS 的 rust.conf，属于用户本地策略，包本身不设），以及 makepkg 的 `lto` 选项给 gcc 加 `-flto`、而 rustc 1.90 起用 lld 链接，GCC 位码 lld 读不了，ring/bundled sqlite 的 C 符号全部 undefined——源码包因此 `options=('!lto')`（Rust 自己的 `lto="fat"` 不受影响），改后源码包 12.5 MB 构建通过。事后单独验证了机制：同一份 gcc 位码对象在 lld 下缺符号、加 `-ffat-lto-objects` 后正常链接（最小 C 用例 + 只依赖 ring 0.17.14 / rusqlite 0.41.1 的探针都复现），但 lld 仍不消费位码，所以采用 `!lto` 而不是让它多编一遍。`check()` 改用 release 模式复用 `build()` 产物，避免 dev 档重编整棵依赖树 |
| 2026-12-12 | 正式图标：`assets/v1vid-icon.png` 原来是从仓库根的 `cK.png`（一张第三方动漫插画）截的 512×512 RGB 图——没有 alpha、没有小尺寸，且作为 MIT 仓库要发行的资产是别人的版权画，`THIRD_PARTY_NOTICES.md` 里根本没有任何授权。新增原创几何图标 `assets/icon/v1vid.svg`：512 画布留 32 px 透明边、448 圆角方块，渐变取自 `palette.rs` 的 fallback accent（0.43/0.55/0.95），白色播放三角重心对齐画面中心，外加两道低透明度唱片纹（128 px 以上才有存在感，不会在 24 px 糊成一团）；`scripts/icons.sh` 用 rsvg-convert 光栅化 16/24/32/48/64/128/256/512 八档并校验方形，`package.sh`、源码 PKGBUILD、`release.yml` 的产物检查都改成安装/核验整套 hicolor（含 `scalable/apps/v1vid.svg`）。实测 `v1vid-bin` 重打 12.5 MB，`pacman -Qlp` 文件表含八档图标与 scalable，namcap 只剩已知的 dlopen 误报；旧 PNG 已从 assets 删除，README/docs 不再引用 `cK.png` |
| 2026-12-12 | Linux 托盘图标统一：`tray/linux.rs` 原来固定报系统图标 `media-playback-start`，和应用图标、启动器条目都对不上，而且从 `target/` 直接跑时主题里根本没有 `v1vid` 可查。改为 `icon_name = "v1vid"` 并实现 ksni 的 `icon_pixmap`：`tray/icons.rs` 用 `include_bytes!` 嵌入 `assets/icon/v1vid-{16,24,32,48}.png`、`OnceLock` 只解码一次，RGBA 逐像素 `rotate_right(1)` 转成规范要求的 ARGB32 网络字节序，解不出来只 warn 不 panic；`crates/v1vid` 的 Linux 依赖加了 `image`（`default-features = false, features = ["png"]`，与 UI 同一个 crate，不增加构建）。新增单测断言四档尺寸递增、字节数为 w×h×4、角点 alpha=0、中心像素是白色三角。实测 `gdbus`：`IconName = v1vid`，`IconPixmap` 返回 16/24/32/48 四档共 99,898 字节，首字节 0 |
| 2026-12-12 | X11/Windows 窗口图标：`run_window` 的 `iced::window::Settings` 新增 `icon`，新增 `v1vid-ui/src/window_icon.rs`——把提交的 256 px hicolor PNG `include_bytes!`、`OnceLock` 解码成 `iced::window::icon::Icon`（RGBA8，失败返回 None 而不是 panic），Wayland 仍由 `application_id` 决定（winit 忽略该字段）；单测断言 256×256、RGBA 字节数与角点 alpha=0。依据 winit 0.30.13 源码：X11 的 `set_icon_inner` 写 `_NET_WM_ICON`、Windows 发 `WM_SETICON`，都取自这一个字段；本机没有 Xvfb，X11 端只有单测与源码依据，没有实际 `xprop` 验证 |
| 2026-12-12 | Windows 图标：`crates/v1vid/build.rs` 用 `winresource` 把 `assets/icon/v1vid.ico` 编成两个 exe 的 `ICON` 资源（id 1），供资源管理器、快捷方式和任务栏读取；`tray/windows.rs` 不再固定 `IDI_APPLICATION`，改为 `LoadIconW(Some(instance), MAKEINTRESOURCE(1))` 并回退到系统图标（Linux 宿主交叉编译没有资源编译器时不至于起不来）。`scripts/ico.py` 从已提交的 PNG 生成 ico：16/24/32/48/64/128 是逐像素一致的 DIB 帧、256 用 PNG 帧（ImageMagick 直出是 372 KB 全未压缩，现在是 128 KB，`magick compare` 逐帧 AE=0）；`scripts/icons.sh` 一并调用。`windows.yml` 增加 `Icon::ExtractAssociatedIcon` 断言并在 zip 里带上 `.ico`，资源没编进去就失败而不是发一个默认图标的 exe。本机无 Windows、无 windres，只有交叉 `cargo clippy`（走的是回退分支）与 ico 文件本身的校验 |
| 2026-12-13 | APEv2 封面：整轨 WavPack/Monkey's Audio（以及部分 MP3）把封面写成 APEv2 binary item `Cover Art (Front)`，而 lofty 的统一 `Tag` 不把 binary item 转进 `pictures()`（其 APE 文档明确写着 "Pictures are stored as `ItemValue::Binary`"，`split_tag` 把剩余项留在源 tag 里），所以 `strict_covers` 开着时这些专辑一张封面都没有，关掉时也只是拿目录图冒充，文件自己的封面从没被读过。新增 `scan/cover.rs::ape_cover`：只对 `.wv`/`.ape`/`.mp3` 读 APEv2 footer（同时试探 ID3v1 尾块之前的 footer），按 item 数量和 32 MiB 单图上限遍历，键长 ≤255，值用 `Picture::from_ape_bytes` 解析（兼容 `filename\0` 前缀，失败再按 magic 认裸图，非图片键直接跳过）；`read_track` 在 `embedded_cover` 之后、sidecar 之前调用，CUE 整轨 spans 通过 `..base.clone()` 继承同一张图。测试：5 个 cover 单测（front、ID3v1 尾块、无图 tag、非 APE 扩展名、front 优先于 back）+ 1 个端到端（`fuzz/corpus/wavpack/tone.wv` 换掉原 encoder tag 再 `read_track`，strict 默认下拿到内嵌 PNG），core 292→298 |
| 2026-12-13 | 曲库专辑详情页的搜索按钮：`shell.rs` 的专辑分支用普通 `column` 排 header + `library_page()`，忘了像 wall/stage/player/form 页那样把 `search` overlay 叠进去，于是标题栏按钮只会把 `search_open` 翻转、标签变成「关闭搜索」，面板永远不显示。改为 `stack([page, search])`；搜索仍是全局行为，`Message::Search` 会关掉专辑并带着筛选回到 wall。纯 UI 视图修正，没有新增状态或依赖 |
| 2026-12-13 | 搜索进入专辑：wall 的过滤本来会留在 `query` 上，但专辑页没有任何体现。现在 `album_page` 用 `track_matches_query` 的**单曲级**匹配（标题/艺术家/文件名/media 路径）给匹配行加 `glass_match` 淡色底与强调色标题，并在头部加「搜索「q」匹配 N 首」；只匹配专辑名/艺术家组的专辑不会把所有行都点亮。`OpenAlbum` 记住首个匹配行号，`Message::AlbumScroll` 由一个 30 ms 的一次性订阅触发 `scroll_to`——iced 的 widget operation 作用于上一帧的树，在 `OpenAlbum` 里直接发会打在 wall 上。行高固定为 `px(32)`、间距 2，滚动偏移和视图共用这组常量。没有加搜索建议/自动补全：没有历史或排名数据时只是噪声；也没有把专辑页裁成只剩匹配行，保留完整上下文。UI 285 项、workspace 与 Windows 交叉 clippy 通过；实际窗口未在本机驱动验证 |
| 2026-12-13 | 封面墙分组切换（第一版）：新增 `WallFacet`（专辑/艺术家），瓦片仍是**一专辑一格**，不合并作曲家/艺术家的多张专辑，也不做两层。artist 模式只换强调字段：大字=艺术家、小字=专辑、角标=`歌手 N`；排序先按艺术家的曲目总数、再按名称，保证同一艺术家的专辑相邻，专辑模式保持“最大专辑优先”。顶栏只在 wall 且未进入专辑时显示 `分组: 专辑`，点一下循环切换并存进 `ui.json.wall_facet`；切换不改组 key、缩略图和专辑页，只重建排序并复位滚动。新增 5 个 `library` 单测 + 1 个 prefs 往返测试。作曲家模式等 `composer` 字段落地后再按同样的一专辑一格接入 |
| 2026-12-13 | 封面墙瓦片去掉左上角的圆角角标（原 `专辑 N`/`歌手 N`）：分组强调已经由大字/小字表达，数量角标信息价值低还遮挡封面；`WallFacet::badge` 与角标图层一并删除，tile 的 `muted` 参数也不再需要。on-hover 美化按用户意见留到后续提案，本次不做 |
| 2026-12-13 | 新增 `docs/wall-effects.md` 悬停效果提案（未实现）：效果 A 聚焦暗化，效果 B 非悬停瓦片 duotone/mesh gradient 处理、悬停恢复原图；推荐预生成 `<stem>-tone.jpg` 而不是 shader，复用 `wall_hover`/`wall_tile_at` 做命中，避免逐瓦片 enter/exit（环绕副本会闪）。记录可选的 `ui.json.wall_effect`、缓存/性能、交叉淡入成本和待确认项（mesh 具体指哪种、壁纸模式是否启用） |
| 2026-12-13 | 封面墙悬停聚焦（阶段 1）：鼠标所在瓦片保持原样，其余瓦片叠 `rgba(0,0,0,0.36)` 的平面 scrim（不模糊）。复用 `wall_hover` + `wall_tile_at` 命中（不新增逐瓦片 enter/exit，环绕副本会闪）；`wall_dragging`/`bar_hover`/`search_open` 时视为无焦点；墙的 `mouse_area` 新增 `on_exit` → `WallLeave` 清 `wall_hover`，移出墙后不会留下最后一张常亮。阶段 2 的每封面颜色滤镜（颜色叠加，不是模糊/网格）仍是可选提案，见 `docs/wall-effects.md` |
| 2026-12-13 | 评估 Photon-rs / `photon-wasm-patched-rs`：上游 0.3.3 是 Apache-2.0、功能齐全；fork 根包是 wasm-bindgen demo、内层 crate 固定 `image 0.24.8`/`imageproc 0.23`/fontdue 等，仓库根无 LICENSE、不是 workspace，接入要 vendor 或改 `deny.toml` 的 git 白名单并 pin rev，还会重复一份 image。阶段 2 的 tint/duotone 用现有 `image` + `palette.rs` 即可（duotone 核心约 20 行），故不引入；结论和后续路径写进 `docs/wall-effects.md`，滤镜管线优先 `imageproc` 0.25 或自写 |
| 2026-12-13 | Photon 对比原型（临时 crate，未合并）：用现有 `image 0.25` 自写 tint/duotone，与 `photon-rs` 0.3.3 在同一份 RGBA 缓冲上比较——不透明封面上全部逐像素 0 差异；带 alpha PNG 上 duotone 0 差异、tint 仅 alpha 不同（Photon 强制 255，自写保留原 alpha）。依赖：仅 image 19 包，加 photon 84 包并出现 `image 0.24.9` + `0.25.10` 两份。结论：阶段 2 自写，继续不引入 Photon；结果补进 `docs/wall-effects.md` |
| 2026-12-13 | 封面墙阶段 2（可选色调）：`ui.json.wall_effect = off/tint/duotone`，设置页「曲库」新增「封面墙效果」关/着色/双色。非焦点瓦片在 0.36 压暗之上，`tint` 叠 0.18 的该封面 accent；`duotone` 换成预生成的 `<stem>-tone.jpg`（亮度公式与 Photon 一致，accent 偏暗时 accent→白、偏亮时黑→accent）。缩略图 worker 现在用同一张 480px 图跑 `palette::from_image` 取 accent，结果装进 `WallArt { thumb, tone, accent }`；tone 只在双色模式生成，切到双色会清空 artwork 缓存并重建，切回关/着色直接复用。新增 2 个 wall 单测 + 1 个 effect key 测试 + 1 个 prefs 往返；Photon 对比结论仍是自写、不引入依赖 |
| 2026-12-13 | 修复封面墙离开时爆闪：新增 `wall_focus` + `wall_dim: Animation<bool>`（100 ms），`refresh_wall_focus` 在 hover/滚轮/释放时更新焦点，拖动、浮动栏、离开时只把目标设为 false；视图把 `wall_dim` 的插值乘到压暗/着色 alpha 和 duotone 的 tone opacity 上，指针离开时保留最后焦点直到淡出结束，所以不会整面墙瞬间变亮。duotone 的 tone 也按同一进度交叉淡入；`WallDimFrame` 只在动画期间订阅帧。`SearchChanged`/`ClearSearch`/切换专辑/切换分组/库重载/切页都会清焦点并淡出 |
| 2026-12-13 | 修正封面墙默认态：改成“默认整面墙压暗”，只有指针所在瓦片保持原亮度；没有焦点（离开墙、浮动栏、搜索面板、拖动）时 `focus = None`，`dimmed = focus.is_none_or(...)` 让所有瓦片都压暗，不再回到全亮，所以离开时不会爆闪。移除上一版的 `wall_focus` / `wall_dim` 淡出动画和 `WallDimFrame`；着色/双色在默认态同样作用于所有非焦点瓦片 |
| 2026-12-14 | 新增无头墙面性能基准 `app::perf::wall_hover_frame`（`#[ignore]`，`iced_test::Emulator` + 真实 `App` + 320 张合成专辑 + 96 个指针位置）：release/1920×1080 下每次移动的 update+view/layout 为 mean 0.25 ms / p95 0.30 ms / max 0.38 ms，说明悬停的 CPU 侧不需要懒渲染；无头 draw 约 75 ms 是首次管线/纹理上传和 headless 后端，不能当真实帧预算。命令与解释写进 `docs/testing.md` |
| 2026-12-14 | CI：Ubuntu runner 镜像默认启用 `packages.microsoft.com` 的 apt 源，高峰期 403 会让整个 `apt-get update` 失败，而 CI 安装的包都来自 Ubuntu 源；`ci.yml`/`release.yml` 在 update 前删掉 `/etc/apt/sources.list.d` 下含该域名的源文件，避免无关仓库拖垮任务 |
| 2026-12-14 | 顶栏独立模糊：`ui.json.bar_blur`（0–20px，默认等于窗口的 7）让顶部浮动栏用自己的一张霜图，不再共用窗口那层。`frost::backdrop` 增加半径参数，缓存名按半径区分（窗口半径沿用旧的 `{stem}.png`，其余为 `{stem}-r{radius}.png`），所以已有缓存不失效；半径进 art key，改强度会重建而不是命中旧图。绘制靠 `Stack::push_under`：面板仍是 base layer，图像按栏高布局，避免 Fill 撑满页面。设置页「外观」新增滑条，拖动只改 `bar_blur_pending`，松开才写 `ui.json` 并重建底图（同响度滑条）；等于窗口半径时不额外叠一层（页面那层已经在栏后面，否则默认就会变亮），0 表示关闭；该层与「封面模糊」开关独立，因为壁纸模式下栏悬在桌面上，页面那层霜并不存在。新增 2 个单测：半径进 art key、窗口半径不加层 |
| 2026-12-14 | 「关于」独立 tab 与页面（`View::About`，标签栏在「设置」右侧；之前一版塞在设置页里，改掉）：内置 128px 图标、工作区版本、commit、构建时刻、MIT 全文，以及第三方依赖表。依赖表由 `scripts/third-party.py` 从 `cargo tree --edges normal,build` 与 `cargo metadata` 的 license 字段生成到 `crates/v1vid-ui/src/dependencies.rs`（464 个 crate，含过程宏与构建脚本），按 SPDX 声明分组、可按名字/版本/许可证过滤；`lint` job 跑 `--check`，依赖变动忘了重生成就会失败。许可证全文仍只在随包发布的 `THIRD_PARTY_NOTICES.md` 里，界面只列 crate 名与声明（9 个 `fdk-aac-rs` 无 SPDX 字段，脚本按 deny.toml 的 `LicenseRef-FDK-AAC` 补）。新增 `crates/v1vid-ui/build.rs`，靠「watch 一个永不存在的路径」每次构建都重跑，所以时间戳是这次编译的时刻（代价：每次 `cargo build` 多约 3s 的 UI 重编译，故放在 UI crate 而不是 core）；时间用不依赖日期库的 `civil_from_days` 按 UTC 显示，遵循 `SOURCE_DATE_EPOCH`，无 `.git` 时记 `unknown`。顺带补上 `ctl version`——`app.version` 早已注册但没有任何调用者 |
| 2026-12-14 | 「关于」页可展开许可原文：`scripts/third-party.py` 现在同时产出 `crates/v1vid-ui/src/license_texts.rs`——把 `THIRD_PARTY_NOTICES.md` 里的围栏文本块按声明切出来（11 段：FDK AAC、MPL-2.0、Unicode、Unlicense、Apache-2.0、MIT、BSD-3-Clause ×2、BSD-2-Clause、ISC、Zlib），页面上每组表头多一个「原文 / 收起」按钮，默认全部折叠（仅 MPL 就 373 行），按 SPDX 标识分词匹配，所以 `MIT OR Apache-2.0 OR Zlib` 会展开三段。声明里没有对应原文的组（CC0-1.0、CDLA-Permissive-2.0）不显示按钮。末尾再放一个「完整声明」折叠，装的是 `THIRD_PARTY_NOTICES.md` 原文，DST 移植、Opus、CA 数据协议、编码表这些非许可授予的署名说明因此也能在界面里读到。脚本对「有文本块但没归类」的 section 直接报错，新增许可不会被静默漏掉；单测再验一遍每段原文都至少被表里某个 crate 声明引用 |
| 2026-12-14 | 顶栏改版：导航从 9 个同样的玻璃 chip 改成“文字 + 2px 强调色下划线”（选中页），滚动/刷新/搜索/分组保留 chip 并整体右对齐，状态尾端只在 `Warn`/`Error` 或输出设备异常时显示，否则显示“N 首 · N 专辑”；wordmark 与「曲库」tab 都会退出已打开的专辑；`App::status` 增加 `status_level`（`set_status` = Info，`set_status_level` 用于拒绝/失败），`DeviceUpdate` 携带错误级别；同时去掉会改变按钮宽度的匹配计数和单独的「清除筛选」按钮（搜索面板里仍有清除）；`clear_status` 让播放/歌单等成功路径收回上一条警告 |
| 2026-12-14 | 顶栏宽度统一：播放/演出页的顶栏原来没有 16px 外边距（文字从 12px 开始），曲库页还多一个 2px 占位，切换到这些页面时 wordmark 会横移、顶栏高度也变；五个浮动页面统一走 `top_bar`（12px 浮动条内边距 + 16px 内容内边距，内容高度一致），左端 wordmark 和右端统计在所有页面保持同一锚点。专辑详情页仍是普通内容布局（顶栏不浮动），这是有意的 |
| 2026-12-14 | 修复硬件音量绑定错误：bitperfect 的 mixer 原来在进入模式时按当时的系统默认 sink 缓存，之后在设备页换到小尾巴只重连 PCM 流、不清 mixer，滑杆继续写旧卡，表现为“显示硬件音量但没反应”；现在 `Player` 记录 `output_card`/`output_device`（`default_output()` 一次解析 sink、描述和 ALSA card），`reconnect_output` 清空缓存并按新默认重开（bitperfect 下恢复上次硬件音量），`snapshot` 发现卡不一致时重开，native DSD 结束也会刷新并 bump epoch 让 PCM 流回到恢复后的默认；底栏在宽度 ≥1200 时显示 `硬件音量 · 设备名`。同时修 hotplug 误报：native DSD 的 pro-audio 切换会移除 analog sink，`global_remove` 原先当成拔插而暂停并显示“输出设备已断开”，现在 `native_active` 或同卡仍有 sink 时视为 profile 切换 |
| 2026-12-14 | UI 主题文件与「水印」层：`ui_theme.rs` 读取 `~/.local/share/v1vid/themes/<name>.json`（`ui.json.ui_theme` 选择），`palette.source` 决定颜色归谁——`theme`（文件固定，换封面只换图）、`cover`（保持原有的封面取色）、`desktop`（合成器色板）；`material` 可调面板/磨砂/封面墙遮罩的 alpha。未知字段和更高 `version` 直接拒绝并保留上一个主题，设置页显示原因；主题名按文件名处理，不能带 `/`、`..`。`App::palette()` 在 `theme` 源下优先主题，`apply_art` 仍更新封面缓存（磨砂与舞台 cover 通道要用），所以新歌不会把主题色冲掉。新增 `watermark.rs`：文字/图像水印，透明度、字号、角度、间距、单次/重复、锚点/相位、可选颜色与图像宽度；画在 `播放` 与表单页的磨砂层之后、内容之前，以及专辑详情页的底层（壁纸模式下这些页面照常画），封面墙/舞台/`壁纸` tab 不画，壁纸输入区域完全不变。画布几何缓存在 `App::watermark_cache`，滑条松开或回车才提交并重建；文字用 canvas 路径绘制，不引新依赖。新增主题/水印单测与 `watermark_snapshot`（ignored，写 `/tmp/opencode/watermark.png`），文档在 `docs/ui-theme.md` |
| 2026-12-14 | 水印分组：`watermark.group`（默认 false）开启后，文字/图像值按 ASCII `;` 拆成组，重复模式下每个 tile 用 `(row*7+col*11)%n` 选一项，避免整屏同一个词/图。默认关闭时值原样使用，所以已有的分号文本、路径和普通输入不受影响；开启后整项用 `"..."` 包住可保留分号（`""` 变字面引号），全角 `；` 不分割，反斜杠不做转义（Windows/UNC 路径安全）。空项丢弃，文字上限 64、图像 16；图像组里坏路径只跳过该项并在设置页列出，好的继续画。新增 `split_group`/quote/分组上限/网格槽位单测，设置页加「单值 / 分组」开关与说明 |
| 2026-12-14 | 主题/水印全字段文档：新增 `assets/themes/midnight.json`（version、name、palette 的 source/background/surface/text/muted/accent/window_opacity、material 六个 alpha 全部显式设置），`the_example_theme_sets_every_field` 用生产 schema 解析并断言解析结果，示例与字段表不会再漂移。`docs/ui-theme.md` 补全三张字段表（顶层、palette、material）与水印 14 个字段的类型/默认值/夹取范围/对应控件，并说明：`config.json` 首次启动写全量默认，`ui.json` 只在改动时写且只存动过的键，`themes/` 目录自动建但内容需自己放；手改 `ui.json.watermark` 解析失败会静默回落默认值（主题文件则保留上一个并报错）；复制外观只带主题文件与 `watermark` 对象，`last_cover`/`last_palette` 等是机器状态。设置页两处“壁纸模式保持透明穿透”的旧说明改为“封面墙、舞台与「壁纸」页不绘制”（专辑详情与壁纸模式的其他页面照常绘制）。README/AGENTS 同步示例与“无导入导出命令”的限制。顺带修正 `font` 留空的语义：`typography::font(None)` 是 iced 的 `Font::DEFAULT`（sans-serif），并不等于界面所选字体，水印改用 `typography::watermark_font`——显式族优先，否则取 `ui_font()`，设置页“留空跟随界面”才成立 |
| 2026-12-17 | 同曲多音质变体：新增 `core/src/variant.rs`，按规范化 `title/artist/album` 识别逻辑歌曲，音质按 DSD > 无损 > 有损、再按码率/采样率/声道/大小排序；`player.play_queue` 合并变体并保持首位置，`playlist_items` 读取/追加/批量写入均去重，追加另一音质时原位替换路径，重开数据库清理历史重复条目并保留最佳文件。专辑页按逻辑歌曲一行，附音质标签与手动选择按钮（`App::variant_choices`，默认选最高音质），队列/歌单行显示音质；同轮把 138 处 `super::`/`super::super::` 路径引用机械替换为 `crate::...` 绝对路径（测试的 `use super::*` 与 `pub(super)` 可见性保留），`cargo fmt --check`、`cargo test --workspace`、`cargo clippy --workspace --all-targets -- -D warnings` 通过 |
| 2026-12-17 | 性能/可读性审计第 2 块（扫描/标签/元数据层），并纠正上一块码率单位误判：`lofty::audio_bitrate()` 与 DSD 扫描路径的单位是 kbps，故 `variant.rs` 恢复 `MP4_LOSSLESS_HINT_KBPS = 500`、`quality_label` 直接输出 `{bitrate}k`（原 `/1000` 会让真实 320/1014 kbps 显示成 `0k`），`model.rs` 标注单位；`scan.rs` 新增无分配 `extension_is`（`is_dsd` 同认 `dsf/dff`，补单测），无 CUE 时跳过逐文件 canonicalize；单文件元数据/DSD 提取拆到 `scan/track.rs`（保留 `pub use read_track`），DSD replaygain 一次遍历且 peak 改用 `parse_peak`；`scan/cover.rs` 在一次扫描内按目录缓存 sidecar 查找、去掉逐条目小写分配；`cue::resolve_media` 单次流式遍历目录并用 `Cow` 按需替换反斜杠；`analysis::group_tracks` 单次 entry 查找+有序 Vec，CUE 媒体去重借用 `HashSet<&str>`，新增 `db::remove_tracks_by_paths` 并把 `set_album_loudness`/缺失清理改为单事务；`spectrum.rs` 用 `OnceLock` 共享 FFT plan/Hann 窗、`sample_starts` 用 u128 防溢出（新增 `u64::MAX` 测试）；歌词解析去逐时间戳/逐行 Vec 与小写克隆、tokens 后向 `strip_suffix`，在线歌词缓存先写临时文件再 rename；`Config::load` 仅 NotFound 写默认配置，读取/解析失败保留原文件（新增 2 单测）；audit 记录在 `docs/perf-readability-audit-2026-12-17.md`，`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`（core 317 passed / 5 ignored，UI 347 passed / 2 ignored）通过 |
| 2026-12-17 | 第 2 块低优先级补做：`scan/cover.rs::ape_picture` 跳过非图片 APEv2 item 改 `SeekFrom::Current`（显式区域剩余字节，越界仍报 EOF，新增 64KB 跳过测试）；`lyrics_lookup` 的 `Found` 文档内存缓存加 FIFO 上限 32（磁盘缓存兜底，新增淘汰测试）；`cue.rs` 关键字/REM 键用 `eq_ignore_ascii_case` 守卫匹配去掉逐行大写分配、`parse_year` 切片解析（新增混合大小写测试）；`db::paths_under_root` 用 `[prefix, upper)` 范围查询走 `idx_tracks_path` 再用 `Path::starts_with` 组件过滤（新增尾部斜杠/兄弟目录测试）。`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`（core 321 passed / 5 ignored，UI 347 passed / 2 ignored）通过 |
| 2026-12-17 | 性能/可读性审计第 3 块（解码与容器解析 `decode/*`）：`Pipeline::convert` 双声道直接移动原 Vec、单/多声道预分配（`into_stereo` 新增单测），`Decoder::Opus` 复用 `OPUS_MAX_FRAMES * channels` scratch 去掉每包临时分配；`dst.rs` 去掉成功路径整帧清零、`Vec<Chan>` 改栈数组、去掉系数预清零并精简概率表初始化；`dsd_convert.rs` 复用 `channel_bytes`/`channel_pcm`/`pcm`/调制器 scratch，调制器按声道遍历，`ConvertedSource` 用 `split_off` 并修复 EOF 不足一组时返回空块循环，新增位序布局与尾部单测；统一 `ms_to_frames` 饱和换算修复 APE/WavPack/DSF/DSDIFF seek 超大位置截断；DSF/DSDIFF 读取器复用输入/去交织/过滤/ DST 帧缓冲；新增 `open_raw_with_layout`/`convert_source` 消除 DSD 打开与转换路径重复头/DST 帧表解析（`DopReader`、`native_dsd` 同步接入）；WavPack `audio_region_end` checked 算术、缓存命中不再重复 `bytes()`；`Reader::open` 无小写分配扩展名匹配、`output_bits` 单次查询、AAC 删除恒真分支；`decode/dsd.rs` 拆为 `decode/dsd/{mod,dsf,dff,readers,filter,tests}.rs`。审计与执行记录在 `docs/perf-readability-audit-2026-12-17.md`，`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`（core 328 passed / 5 ignored，UI 347 passed / 2 ignored）通过 |
| 2026-12-17 | 性能/可读性审计第 4 块（音频播放与 DSP 热路径）：`Processor::process` 拆出暂停/bit-perfect-DoP/普通链并在 bypass 原样输出样本；`push_limited` 用 `push_partial_slice` 替换逐样本环形缓冲查询，`PlaybackContext` 缓存 ReplayGain 并原位缩放去掉每块 `Cow` 分配；`Biquad::coefficients`/`set_coefficients` 让 EQ 渐变与响度平滑左右声道共享一次设计，缓存响度 `smoothing_alpha`，flat 响应跳过滤波器设计；Crossfeed 按流速率缩放延迟和 cutoff（`MAX_DELAY=160` 覆盖 384 kHz）；`EqProcessor` 用有效 band 索引链跳过 identity/动态未激活级；重采样器按 rate 对缓存最多 16 张 `Arc<[f32]>` 相位表、`push_owned` 避免 passthrough 复制；修复 `EqResponse` 断裂注释，响应曲线每点单次 trig、`auto_preamp` 预构建动态 boost 响应；`sink.rs` 排序缓存小写键、虚拟名零分配匹配；Linux/Windows 回调改用 `chunks_exact_mut`，hotplug 不再每秒 clone sink 列表，isolated CPU 用 `OnceLock` 缓存；`Player::resume` 单次锁、`identity::scope` 缓存 SID、`Shared::begin` 去重。审计与执行记录在 `docs/perf-readability-audit-2026-12-17.md`，`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo doc --no-deps`、`cargo test --workspace`（core 334 passed / 5 ignored，UI 347 passed / 2 ignored）以及 Windows 交叉 `cargo check -p v1vid-core --target x86_64-pc-windows-gnu` 通过 |
| 2026-12-17 | 性能/可读性审计第 6 块（UI 状态/服务/视图：`app.rs`、`services/*`、`prefs.rs`、`message.rs`、`view/*`、`stage/*`、`shader_edit.rs`）：`ensure_palette` 增加路径/blur 快路径与 1 秒封面元数据检查节流；封面墙缓存 `query_lower`/可见索引/布局，搜索匹配用零分配 ASCII 与无大写 Unicode 快路径，`wall::pack` 去掉中间布局 Vec；专辑页直接遍历缓存歌曲组并借用文本；`StageState` 增加 revision，`App` 缓存阶段通道并由 `BackgroundShader::with_pass_channels_ref` 在未变时跳过 `ShaderSpec` 克隆；stage 画布缓存 `row_widths` 与文本测宽，`LineTimeline` 预计算文本和布局哈希，token/提示改为借用；`poll` 去掉每 tick 路径克隆/全库扫描/无歌词反复 `stage.sync`；播放页、抽屉、专辑行去掉逐帧文本克隆；Shader 工作台缓存行号与字符数、`elide_middle` 不再收集 `Vec<char>`、`reconcile` 不再重读全部 pass 文件；`apply_library` 用借用路径清理变体选择；`prefs.rs` 新增 `PrefsSnapshot` 单次解析启动配置、`startup_view` 用实际启动模式、`write_prefs` 原子临时文件+rename。审计与执行记录在 `docs/perf-readability-audit-2026-12-17.md`；`cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo doc --no-deps`、`cargo test --workspace`（core 334 passed / 5 ignored，UI 352 passed / 2 ignored，其余集成/文档测试全过） |
| 2026-12-17 | 性能/可读性审计第 5 块（引擎/IPC/守护进程/平台：`engine.rs`、`engine/*`、`ipc/*`、`api/*`、`supervisor.rs`、`crates/v1vid/src/*`）：IPC Unix socket 与 Windows named pipe 的 serve 改用 `ipc/pool.rs` 有界常驻 worker pool，不再每连接创建 OS 线程；两端共享 `MAX_MESSAGE = 1 MiB`，Unix 增加受限读取并静默处理空探测连接；Windows pipe 创建瞬时失败改为退避重试；`Db::tracks_by_paths`/`spans_for_media_many` 批量解析队列并避免 upsert 后二次查询；`Engine::config_lock` 统一并让 output/lyrics/library 传播锁中毒错误；`Player::queue_paths` 避免保存歌单克隆完整 Track；Windows tray 轮询直接读取 `Player::state()` 去掉 JSON 往返；`supervisor::save_state` 使用 pid 后缀临时文件并清理失败残留；`ctl.rs` 清理不可达条件和路径克隆。审计与执行记录在 `docs/perf-readability-audit-2026-12-17.md`；验证：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo doc --no-deps`、`cargo test --workspace`、`cargo check -p v1vid-core --target x86_64-pc-windows-gnu` 通过 |
| 2026-12-17 | 封面墙冷启动预读：`wall.rs` 为缓存缩略图新增 `*.accent` sidecar 色值（临时文件+rename），`cached_thumb`/`cached_thumb_for` 在不解析 JPEG 的情况下直接命中缩略图+accent（duotone 时还校验 tone 文件）；`make_thumb` 完整命中时跳解码与调色板提取，旧缓存首次解码后补写 sidecar；`wall::spawn` 用 `Arc` 共享候选避免 worker 克隆整表；`request_thumbs` 先同步预填磁盘缓存缩略图、仅把未命中专辑交 worker；`LibraryLoaded` 在曲库页立即触发（不再等 500 ms tick）。新增 sidecar/缓存命中单测；`cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo doc --no-deps`、`cargo test --workspace` 通过（core 338 passed / 5 ignored，UI 353 passed / 2 ignored） |
| 2026-12-17 | 动态分配点治理 D1–D5：工具栏播放时间/总时长/队列计数改由 `TransportLabels` 缓存并在状态变化时更新，`crossfade_label` 常值借用静态串、音量标签拆为片段；顶栏计数与搜索摘要缓存，`shorten` 返回 `Cow`；专辑序号/时长缓存，专辑行改用 `PlayAlbumAt`/`SelectVariant(index)` 去掉每帧 key/路径克隆；EQ 预览借用 draft、仅持久化时克隆 preset 到配置、`saved_names` 缓存；Shader 工作台缓存 `data_dir`/workspace/光标与字符标签/通道选项，路径与状态返回 `Cow`，修复行号刷新比较并去掉每帧 4 次 options 克隆。新增相关单测；`cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo doc --no-deps`、`cargo test --workspace` 通过（core 338 passed / 5 ignored，UI 358 passed / 2 ignored） |
| 2026-12-17 | 动态分配点治理 D6/D8/D9：歌词浮层用 `ui.json` 元数据指纹最多每秒检查一次，仅变更时重载字体/字号，显示文本改为借用 `LyricDoc`；`db/tracks.rs` 与 `db/playlists.rs` 用宏 + `concat!` 静态 SQL 去掉每次查询的 `format!`；播放队列/`Pending`/`mirror_queue` 改用 `Arc<Track>`/`Arc<[Arc<Track>]>`，切歌与队列镜像不再深拷贝整份 Track 或整条队列。验证：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo doc --no-deps`、`cargo test --workspace`（core 339 passed / 5 ignored，UI 359 passed / 2 ignored）、Windows 交叉 `cargo check -p v1vid-core --target x86_64-pc-windows-gnu` 通过 |
| 2026-12-17 | 动态分配点治理 D7/D10–D15：Linux 热插拔每秒 timer 借用 `default`/`sinks`，比较与选择使用 `&str`，仅在状态变化时 clone 默认名/偏好/节点；`lyrics_lookup` 缓存值改 `Arc<LyricDoc>`、键与 worker 队列共用 `Arc<str>`，engine handler 序列化借用；`loudness::integrated_from_blocks` 改两遍累加计数去掉两个中间 `Vec`；`prefs`/`config`/`supervisor` 写入改临时文件 + `BufWriter` + `to_writer_pretty` + rename；「关于」页缓存 `about_groups`（仅查询变化时重算），`texts_for` 无分配迭代器 + `OnceLock` 计数；缩略图任务用 `Arc<str>` 专辑键与 `Arc<[String]>` 候选；`PlayerState.track` 与 `PlayerCommand`/`Flow`/`PendingTrack`/`Shared::begin`/`native_dsd` 全链路改 `Arc<Track>`，快照不再深拷贝曲目。验证：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo doc --no-deps`、`cargo test --workspace`（core 340 passed / 5 ignored，UI 360 passed / 2 ignored）、Windows 交叉 `cargo check -p v1vid-core --target x86_64-pc-windows-gnu` 通过 |
| 2026-12-17 | 舞台着色器持久目标与 bind group 缓存：`stage/shader.rs` 编译时从 `mainImage` 调用图提取每个 pass 的 `iTime` 族/`iLevel` 依赖，并经 buffer 通道传递与反馈环标记；每帧只重画输入变化的 pass，静态 Image 在 `image_scale=1.0` 也保留持久离屏目标、后续只 blit，`image_scale<1` 未变化时同样跳过 Image shader；`PassRuntime` 按通道替换与 `targets_version` 缓存 wgpu bind group，`Entry` 记录各目标有效性和运行位图。新增依赖/反馈/跳过单测与静态 shader 连续两帧缓存回放测试；`cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo doc --no-deps`、`cargo test --workspace`（core 340 passed / 5 ignored，UI 363 passed / 2 ignored，stage_headless 37 passed）、Windows 交叉 `cargo check -p v1vid-core --target x86_64-pc-windows-gnu` 通过 |
| 2026-12-17 | 舞台通道缓存与 Effect 实例化 SDF shader：`stage/shader.rs` 的 `BackgroundPipeline` 新增按 `ChannelSpec` 键控的共享 `ChannelCache`（多 pass/重编译场景复用已解码上传的图片/噪声纹理，Arc 无引用后 prune；通道规格变化强制整条 pass 链重画）；新增 `stage/effect.rs`，将 `orb` 从 canvas lyon 路径/多重描边改为 instanced quad + 解析 SDF（圆、刻度、波纹 halo 填充与 6 层柔光一次片元合成，按 viewport scale 解析抗锯齿，按连续 run 共用一个 `EffectPipeline` 的 instanced draw 与复用顶点缓冲槽）；`app/view/stage.rs` 按层内连续 effect run 组装 `EffectProgram` batch，保持元素堆叠顺序；移除旧 canvas `EffectProgram`/`halo_path`，更新无头测试与场景/阶段文档。验证：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo doc --no-deps`、`cargo test --workspace`（core 340 passed / 5 ignored，UI 365 passed / 2 ignored，stage_headless 37 passed）、Windows 交叉 `cargo check -p v1vid-core --target x86_64-pc-windows-gnu` 通过 |
| 2026-12-17 | Effect 实例缓冲持久化 + GPU 参数计算（借鉴 Blender GPU draw manager 的持久 batch/UBO 思路）：`stage/effect.rs` 将实例数据拆为按场景 revision 缓存的静态 batch（`EffectInstance` 含 anchor/radius/opacity/wobble/response/spin/pulse/pulse_hz/phase/ticks/tick_length/glow/颜色 spec），`StageState::rebuild_scene` 生成 `effect_batches`，view 不再每帧重建实例数组；`EffectPipeline` 每槽持久顶点缓冲只在场景 revision/batch key 变化时上传，新增每槽 80 字节 uniform（clock/level/camera/parallax/bounds/inv_scale/palette），vertex shader 计算锚点中心、旋转、呼吸 pulse、halo 半径/幅度、颜色解析和局部坐标范围；片元只做解析 SDF。修正旧 shader 的 pulse 二次缩放裁剪问题（quad 用未缩放 extent，pulse 只作用于世界坐标变换）。无头测试验证双实例同批 instanced draw 与连续两帧复用持久实例缓冲；`cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo doc --no-deps`、`cargo test --workspace`（core 340 passed / 5 ignored，UI 368 passed / 2 ignored，stage_headless 37 passed）、Windows 交叉 `cargo check -p v1vid-core --target x86_64-pc-windows-gnu` 通过 |
| 2026-12-18 | 空间处理 M4.0–M4.3：`spatial/` 模块（配置/校验/控制、矩阵/M-S/width/balance、每声道静态 EQ、IIR bass mono、crossfeed 迁移）、`player.spatial*` IPC 与 `ctl spatial`、预设保存/加载/删除与 EQ 绑定；属性测试通过。FIR 房间校正接入 `fft-convolver` 两级分块卷积（MIT/Apache-2.0 依赖审计与 `scripts/third-party.py` 更新）、WAV PCM/float IR 解析与边界测试、离线 sinc 重采样、峰值归一化、干湿比/preamp/pre-delay、缺失 IR 回退、延迟状态与位置补偿、IR 切换/重置测试；core 376 passed / 5 ignored |
| 2026-12-18 | 空间页 UI M4.4 首版：`EqSection` 二级导航与 `ui.json.eq_section`、设置页空间开关/入口；`SpatialEditor`（草稿、60 ms 预览、提交、32 层 undo/redo、IR 异步加载与错误保留旧 IR、简洁/高级会话态）；空间增强/房间校正卡片、IR 状态与只读频响预览、高级区通道模式/矩阵预设、L/R 与 M/S 双曲线及静态段编辑、自定义 crossfeed、IR 高级参数；核心新增 `SpatialPreset.enhance_enabled` 模块旁路开关及单测；新增 UI 空间状态/页面单测与 prefs 测试；验证 `cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`（core 378 passed / 5 ignored，UI 380 passed / 2 ignored）通过 |
| 2026-12-18 | 空间页 UI M4.4 后续预设/绑定迭代：空间页新增命名预设卡片（加载/保存/重命名/删除异步、`preset_busy`、未保存修改提示、IR 路径随预设）；参数均衡页新增空间绑定选择器（无绑定/已保存/缺失标记与警告）、打开均衡页顺带加载空间预设列表、刷新同时刷新两份列表；加载 EQ 预设的绑定改为后台 `player.spatial.preset.load` 并应用返回状态，失败保留当前空间配置并警告；重命名/删除空间预设不反向改写 EQ 绑定；SpatialEditor 增加保存名缓存/预设名草稿/合并保存列表/已保存状态；新增空间状态/页面与均衡绑定测试；验证 fmt/clippy/测试通过 |
| 2026-12-18 | 空间处理 M4.5 静态 HRTF/SOFA：新增 `spatial/hrtf.rs` 与内置 `assets/hrtf/mit_kemar_{normal,large}_pinna.sofa`（MIT KEMAR，引用写入 `THIRD_PARTY_NOTICES.md`；核对 SADIE II 内嵌非商业许可后不随包分发，仅支持自定义 SOFA 路径）；引入 `sofar` 0.4.1（默认特性关闭，MIT OR Apache-2.0）并更新依赖表/notices；`HrtfConfig`/`HrtfProfile`/`HrtfInfo` 与 `SpatialPreset.hrtf`、`SpatialStatus.hrtf_*`、`player.spatial.hrtf.load`/`ctl spatial hrtf`；双虚拟扬声器四路内核复用分块卷积，窗函数 sinc 重采样，mix/preamp，HRTF 激活时 crossfeed 旁路，延迟与 FIR 相加补偿；后台 worker 缓存 SOFA 源；空间页 HRTF 卡片与高级夹角/仰角；新增 core/UI HRTF 单测与 `spatial_hrtf` fuzz 目标；收尾验证：隔离 daemon 实测 KEMAR Normal/Large 与自定义 SADIE II H3、失败保留旧配置、重启持久化、HRTF/FIR 合计延迟 512 帧；fuzz 无 crash/OOM；CPU 基准 48/96/192 kHz 约 0.50%/1.45%/3.55% 单核；验证 fmt/clippy/测试通过 |
| 2026-12-19 | 增加 CC BY 4.0 Meta SS2 A/B 内置 HRTF 预设：内嵌未修改 `assets/hrtf/meta_ss2_a_mqj641.sofa` 与 `meta_ss2_b_ssq718.sofa`（48 kHz，384 taps，1625 方向，各约 8.5 MB，内嵌 `License = CC-BY-4.0`）；`HrtfProfile::{MetaSs2A,MetaSs2B}`、空间页 chips、`ctl spatial hrtf meta_ss2_a/ss2_b`、`THIRD_PARTY_NOTICES.md` 归属与链接；SS2 元数据无个体族裔标注，按年龄中位数一男一女筛选并明确不宣称为亚洲人；core/UI 测试更新 |
| 2026-12-18 | 空间处理 M4.3 后续（AIFF / 多声道 IR）：`load_ir` 支持 WAV 与 AIFF/AIFF-C（PCM 16/24/32-bit、float 32/64-bit，含 AIFF-C `sowt` 16-bit），复用 Symphonia 的 AIFF/AIFC 探测与解码；`LoadedIr` 增加四路字段，4 声道按文件顺序映射 LL/LR/RL/RR 真立体声交叉路径并参与峰值归一化/频响预览，3/6 等多声道取前两路并生成 `IrInfo.note` 提示，>16 声道/8-bit/畸形文件清晰报错；空间页房间校正卡片显示 AIFF/多声道提示与更新后的格式说明；`spatial_ir` fuzz 目标同时覆盖 `.wav` 与 `.aiff` 路径；新增 WAV/AIFF/AIFC 格式、声道映射/四路卷积集成与错误回归测试 |
| 2026-12-18 | 空间处理 M4.4 剩余 UI（可选补齐）：空间 A/B 内存快照（`SpatialEditor.slot_a`/`slot_b`/`on_b`、预设卡片复制到 B/切换，切换仅 `persist=false` 试听并刷新只读状态、不写 `config.json`）；高级区矩阵模式下的自定义 2×2 数值面板（LL/LR/RL/RR ±2 滑条，60 ms 预览/松手提交/撤销、自动进入矩阵模式与预设识别）；HRTF 卡片增加预设来源标注与缓存归一化四路平均频响预览（`HrtfInfo.response`）；新增空间 A/B、矩阵与 HRTF 预览 UI 状态/页面测试 |
| 2026-12-19 | 降低 ALSA 热插拔/切卡噪声：新增 Linux `alsa_log` 模块，首次打开硬件音量 mixer 前安装 libasound 日志处理器（优先 1.2.15+ `snd_lib_log_set_handler`，旧版回退 `snd_lib_error_set_handler`），把 `confmisc.c ... Cannot get card index for N` 等 ALSA 内部错误降级为 `tracing::warn!`，同一消息 5 秒内只输出一行（`Dedup` 限流、日志折成单行），不再直接刷 stderr；新增去重/单行/缺失卡探针单测 |
| 2026-12-21 | 空间 EQ / 处理链 perf：`EqBank` 增加全有效段快路径（直接遍历 `filters[..count]`，有禁用/0 dB 段时回退跳过逻辑）；`SpatialSpec` 预计算 HRTF/FIR 湿干与归一化增益，移出音频回路的逐采样 `powf`/`clamp`/查找；`SpatialControl::apply` 稳态无 retired runtime 时不再每回调尝试加锁/搬移槽位；新增 ignored `spatial_eq_processing_cpu_benchmark`（10 s 立体声、48/96/192 kHz：Stereo 16 段 16.3/34.7/68.6 ms = 0.16/0.35/0.69% 单核，Mid/Side 16 段 17.4/34.7/70.2 ms，声场组合 3.6/7.2/14.2 ms，16 段+声场 0.19/0.39/0.77%，1 s 4 路 FIR 1.25/3.93/9.08%）；同构建对比优化前 Stereo 16 段 48 kHz 约快 15%；CPU 预算与实测写入 `docs/eq-spatial-plan.md` §5.7；新增 HRTF 混合增益/滑音回归测试 |
| 2026-12-22 | IPC 大响应加固：`Track` 的 `Option`/空文本字段序列化跳过默认值（实测 1510 首曲库 `library.list` 从约 1.15 MB 降到约 0.77 MB，兼容旧 1 MiB 读取上限且反序列化保持默认值）；新增 `Error::MessageTooLarge` 区分超限消息与连接失败，客户端映射为明确的 16 MiB 上限提示（指出曲库过大或组件版本不一致），UI 曲库/轮询错误不再一律显示 daemon offline；新增 Track JSON 精简/往返/最小兼容和 IPC 超限类型测试 |
| 2026-12-22 | IPC 载荷瘦身与去 `Value` 中转（设计见 `docs/ipc-slimming.md`）：`serde_json` 启用 `raw_value`，新增 `Reply`（`Raw(Box<RawValue>)`/`Value`/`Null`）并让 `Response.result` 内嵌已序列化 JSON；Unix/Windows/stub `serve`、`Engine::dispatch` 改返回 `Reply`，客户端 `request_with_timeout<T>` 用借用 `&RawValue` 直接反序列化目标类型，`api::client::get` 不再经 `from_value`、`send` 用 `IgnoredAny`；新增 `LibrarySnapshot`/`LibraryTrack` 字典式曲库快照与 `library.snapshot`（去重 artist/album/album_artist/codec/cover_path/media_path，省略 `id`/`year`/`genre`/`mtime`/ReplayGain/LUFS/CUE span），UI/lite 改调该接口并还原为 `Vec<Track>`，`library.list` 保留旧完整形状；新增协议 raw 嵌入/客户端 null/error 解析与 DTO 去重/往返单测；当前 1510 首曲库 `library.snapshot` 约 0.57 MiB（597 KB），验证 fmt/clippy/rustdoc/Windows check 与 workspace 全量测试通过（core 395 passed / 7 ignored，UI 413 passed / 2 ignored，lite 13 passed，stage_headless 37 passed） |
| 2026-12-22 | rkyv 0.8.18 试点基准（真实 1510 首 `LibrarySnapshot`，JSON 597,443 B）：`unaligned` archived 445,110 B（JSON 的 74.5%），编码 0.101 ms（JSON 0.658 ms，约 6.5×），校验+零拷贝扫描 0.309 ms（JSON 解码 1.583 ms，约 5.1×），校验+反序列化+UI owned 还原 0.769 ms（JSON 同路径 1.858 ms，约 2.4×）；结论与接入约束（长度前缀帧、版本标记、bytecheck 校验、固定格式 features、UI 需持有 archived buffer 才拿到零拷贝收益）记录在 `docs/ipc-slimming.md` |
| 2026-12-22 | rkyv 大响应接入第一版（按 `docs/rkyv-ipc-plan.md`）：`v1vid-core` 固定引入 `rkyv 0.8.18`（`std/bytecheck/little_endian/pointer_width_32/unaligned`，关闭默认 feature）；`LibrarySnapshot`/`LibraryTrack` 派生 rkyv 并提供 `to_rkyv`/`from_rkyv`；协议新增 `V1RK` 长度前缀二进制帧（format u8、schema u16 LE、length u32 LE，payload ≤ `MAX_MESSAGE`）与 `Reply::Binary`/`RawResponse`；Unix socket 与 Windows named pipe 写帧、窥探首字节分流 JSON/二进制读取，stub 对齐；`library.snapshot` 支持 `params.format = "rkyv"`（默认仍 JSON，旧 daemon 返回 JSON 时新客户端自动回退，格式/schema 不匹配明确报错）；UI/lite 调用不变；新增 rkyv 往返/损坏字节/帧头/超限/Unix raw 读取/格式协商/回退测试；同步依赖表与 notices 计数并验证 fmt/clippy/rustdoc/workspace 测试/Windows check/third-party 检查/deny/machete |
| 2026-12-22 | 曲库快照直出 + Engine revision 缓存：`Db` 新增 `library_revision`（`AtomicU64`），`upsert_track`/`upsert_tracks`（有成功行时）/`remove_track_by_path`/`remove_tracks_by_paths`（有删除时）递增，响度字段不失效；`Db::library_snapshot` 只查询 `LibrarySnapshot` 所需 15 列并直接 interning 到 `SnapshotInterner`，不再构造 `Vec<Track>` 临时对象；`Engine` 增加 `snapshot_cache`，按 revision 缓存 `Arc<RawValue>` JSON 与 `Arc<[u8]>` rkyv payload，`Reply::Raw`/`Reply::Binary` 改持有 `Arc` 以零拷贝复用；`library.snapshot` 命中缓存直接返回，未命中时锁外构建后按 revision 写回；新增 DB 直接快照与完整 Track 路径等价/各变更递增 revision 测试、缓存 JSON/rkyv 响应与 revision 匹配测试；验证 fmt/clippy/rustdoc/workspace 测试/Windows check/third-party 检查/deny/machete |
| 2026-12-22 | UI/lite 改持有 `Arc<LibrarySnapshot>` + 摘要行：core `api::dto` 新增 `LibraryRow<'a>`（解析字符串表下标，提供 path/title/artist/album/album_artist/track_no/disc_no/duration_ms/bitrate/sample_rate/channels/codec/cover_path/media_path/media/size）与 `LibrarySnapshot::{len,is_empty,row,rows}`，删除 `into_tracks()`；`variant` 抽出 `TrackInfo` trait 并泛化 `quality_label`/`quality_rank`/`compare_quality`/`lostless`/`dsd` 判定，`Track` 与 `LibraryRow` 共用；UI `App.tracks` 与 lite `LiteApp.tracks` 改 `Arc<LibrarySnapshot>`，`LibraryLoaded`/`Event::Library` 携带 `Arc<LibrarySnapshot>`，`wall_groups`/专辑/曲库/搜索/音质标签/变体选择/lite 列表与队列路径直接借用行读取；capture/perf 夹具适配；同步更新测试与 AGENTS/`docs/ipc-slimming.md`/`docs/rkyv-ipc-plan.md`；验证 fmt/clippy/rustdoc/workspace 测试/Windows check/third-party/deny/machete 通过 |
| 2026-12-22 | `player.queue` / `playlist.get` 迁移 typed/rkyv：protocol 新增 format id 2/3（`BINARY_FORMAT_QUEUE_RKYV`/`BINARY_SCHEMA_QUEUE`、`BINARY_FORMAT_PLAYLIST_RKYV`/`BINARY_SCHEMA_PLAYLIST`）；`api::dto` 新增 `PlaylistSnapshot`/`PlaylistEntryLink`/`PlaylistRow`（内嵌 `LibrarySnapshot` 与可选条目曲目下标，保留缺失路径）、`PlaylistEntry` 可序列化；`Engine::handle_player`/`handle_playlist` 返回 `Reply` 并对 `player.queue`/`playlist.get` 分流 `format=rkyv`，缺省仍 `Reply::typed` 旧 `Vec<Track>`/`Vec<PlaylistEntry>` JSON；客户端 `player_queue()` 返回 `LibrarySnapshot`、`playlist_get()` 返回 `PlaylistSnapshot`，二进制校验 format/schema 并支持旧 daemon JSON 回退转换；UI `App.queue`/lite queue 改 `Arc<LibrarySnapshot>`，UI `open_playlist_entries`/lite `playlist_entries` 改 `Arc<PlaylistSnapshot>`，drawer/lite 队列与歌单用 `LibraryRow`/`PlaylistRow` 渲染；新增 DTO/client 往返/回退/格式错配测试并更新测试与文档；验证 fmt/clippy/rustdoc/workspace 测试/Windows check/third-party/deny/machete 通过 |
| 2026-12-22 | `library.snapshot` 增量同步（`docs/library-sync-plan.md`）：SQLite 新增 `tracks.library_rev`、`library_state`、`library_deletions` 墓碑及迁移，revision 持久化并在事务内每个 upsert/remove 批次递增一次（全失败回滚、重加清墓碑、响度不递增）；`Db::library_sync` 同锁返回 full/empty/delta；新增 `LibrarySync` DTO（JSON/rkyv format id 4/schema 1）与 `LibrarySnapshot::merge_delta`（字符串表重映射、按 path 增删改、update 优先）；`library.snapshot` 带 `since_revision` 返回增量、不带保持旧形状，缓存全量 sync payload；`api::library_sync` 兼容旧 format 1/旧 JSON 回退；UI `App.library_revision`、刷新 in-flight/pending 合并、增量后按 path 保留选中与变体选择并清理已删专辑，lite worker 持有 revision、UI 复用 merge；更新 AGENTS/docs/依赖无变更；验证 fmt/clippy/rustdoc/workspace 测试/Windows check/third-party/deny/machete |
| 2026-12-22 | rkyv 缓冲复用/fuzz/UI 后台派生：`to_rkyv_into(&mut Vec)` 走 `to_bytes_in` 复用容量，去掉 `AlignedVec` 与 `into_vec()` 复制；`Reply::Binary` payload 改 `Arc<Vec<u8>>` 直接移动新 Vec，Unix/Windows `write_response` 直接写 11 字节帧头+payload、不再构造整帧缓冲；新增 `fuzz/fuzz_targets/rkyv_ipc.rs` 与有效 snapshot/sync/playlist corpus，覆盖 `from_rkyv`、重编码往返、字符串表访问与 `merge_delta`；UI `LibraryPrepared`/`LibraryDerived` 在后台 worker 完成 delta 合并、标签缓存、wall groups 与 summary，apply 仅交换结果、恢复选中/变体选择并兼容刷新中切换 facet（`sort_wall_groups`），facet 切换复用已有分组；新增缓冲复用/派生准备/facet 重排测试并更新计划文档；验证 fmt/clippy/rustdoc/workspace 测试/Windows check/fuzz target check/third-party/deny/machete |
| 2026-12-27 | 曲库瘦身阶段 1（只读分析，方案与风险/样例矩阵见 `docs/library-slimming-plan.md`）：新增 `core/src/slim/`（快照筛选、CUE/缺失/符号链接/零字节跳过、Unix 硬链接 E6、E1 全文件 SHA-256、E2 无损原生采样率解码 PCM 哈希、E3 同曲变体/E4 跨专辑元数据+时长容差+版本词/人声/音轨碟号冲突+本地音频指纹确认、成对一致聚类防止传递连坐、Review-only 降级、确定性保留建议）；指纹在本地用现有 `decode::Reader` 重采样到 8 kHz 单声道、Hann 1024 点 FFT/64 ms hop、16 对数频带每帧 32 位增益无关描述子，匹配支持 ±2.56 s 偏移并要求 8 s/60% 重叠（阈值 E3 0.78/E4 0.84，另加帧级相似度≥0.75、有效帧覆盖率≥90%、最长连续差异≤12 帧约 0.77 s 门禁，部分匹配/局部和声编曲差异落 `fingerprint_partial_match`/`fingerprint_mismatch` 的 Review-only，待真实样本校准）；SHA-256 直接使用已在依赖图中的 `ring`（不新增第三方 crate）；新增 `library.slim.analyze/status/result/cancel`、API DTO/client、`ctl slim analyze|status|result|cancel`（`--no-fingerprint`、`--quality`），后台单实例任务与扫描/响度/人声/整理/元数据补全互斥，仍只读、无 apply/quarantine/UI；同步方案文档、AGENTS、feature-status；新增 15 个 slim 测试（字节重复、PCM 容器差异、44.1/48 kHz 跨采样率匹配、不同录音/部分相同改奏/局部差异覆盖率门禁/关闭指纹降级 Review、人工人声与版本/音轨冲突、硬链接、CUE 跳过、取消、指纹偏移/无关/静音、采样哈希预筛仍需全文哈希）；逻辑层提前性能优化（E1 大小分桶+首中尾 64 KiB 采样摘要预筛后才全文 SHA-256、E2 时长窗口收紧 100 ms+按内容哈希去重解码、E3/E4 元数据桶只构建一次并复用、固定 FFT 计划/布局与每指纹活跃帧预计算、时长预估帧容量、PCM 哈希按块批量 update、4 worker 并行进度）并验证 fmt、slim 测试、workspace clippy `-D warnings` |
| 2026-12-27 | 曲库瘦身阶段 2（本地部分）：新增 `core/src/slim/cache.rs` + `paths::slim_cache_dir`，advisory 指纹缓存位于 `cache_dir/slim/fingerprints`，文件名 `SHA-256(version+NUL+path)`、二进制保存 version/path/size/mtime/rate/频谱上限/帧描述子，加载逐项校验（损坏/截断/版本/状态不符按 miss 重建），`metadata::util::atomic_write` 原子写、失败只 debug 不使分析失败；分析结束按 20,000 文件/256 MiB 裁剪最旧 `*.bin`；`SlimSummary.fingerprints_cached` 记录命中，命中结果与重算一致；指纹解码改为先 48 kHz（同一次解码新增 Hann 2048/16,384 hop 平均功率谱，100–4000 Hz 为参考取 -50 dB 上限）再内部 `StreamResampler(48000→8000)` 到 8 kHz 指纹域，`SlimEntry` 增加 `spectral_ceiling_khz`/`quality_hint`（无损上限<16.5 kHz 提示可能有损转码/低通，仅参考，不参与身份/keeper）；8.5 s 确定性多频正弦混合自生成夹具（`crates/v1vid-core/tests/fixtures/slim/` + `scripts/gen-slim-fixtures.py` + README）：FLAC 44.1/48 kHz、MP3 128/320、AAC 128、Opus 128、异曲 FLAC、前 7 s 相同后 1.5 s 改奏 partial FLAC，测试用 `include_bytes!` 不依赖 ffmpeg；新增 9 项阶段 2 测试（24 项 slim：44.1/48/96/192 kHz 同录音匹配、六种真实有损/无损夹具全部同组、夹具异曲/部分重叠 Review、缓存命中/损坏重建/版本失效、缓存数量与字节上限裁剪、频谱上限高低频与 LAME 有损频带提示）；同步更新方案 §11/12/15、AGENTS、feature-status；真实曲库阈值校准与阶段 3 写路径仍待完成；验证 fmt、slim 测试（24 项）、workspace 测试、clippy `-D warnings` |
| 2026-12-27 | 曲库瘦身阶段 3（显式计划/隔离移出/回滚/恢复，方案 §13/16）：新增 `slim::plan`（显式 remove/keeper 校验、SHA-256 绑定 token、保留项/分组冲突、CUE/符号链接/重复/root 重叠拒绝、organize/metadata 未回滚 journal 引用阻断含损坏保守阻断）、`slim::journal`（独立 `v1vid-slim-journal` 格式/校验/原子写，保存 Track+track_vocal+歌单 before/after+停止队列快照，仅裁剪旧 rolled_back）、`slim::apply`（apply 全量 CAS 重校验、同盘 rename 或跨盘复制临时文件+fsync+哈希校验+删源、隔离区 `data_dir/quarantine/slimming/<id>`、失败/取消自动回滚、回滚冲突不覆盖外部文件/篡改隔离文件、启动恢复等待 organize/metadata 恢复后只扫描自身日志）、`core/src/db/slim.rs`（单事务删 track/vocal 快照、tombstone+library revision、歌单 remap 与精确回滚、vocal_state revision、幂等曲目/vocal 恢复）与 `PlayerQueueSnapshot`/队列 remove→keeper 去重/恢复；IPC/API/CLI 新增 `library.slim.plan/apply/rollback`、`ctl slim plan/apply/rollback`，`SlimStatus` 扩展 operation/moved/bytes/journal 摘要，`Engine::new` 接入恢复且 `files_busy` 阻止写/恢复期间播放；slim 测试增至 34 项（新增 10 项阶段 3：apply/rollback 文件+DB+vocal+歌单精确恢复、错误 token/计划后文件变化拒绝、root 重叠与跨模块日志/无效选择/过期 revision、回滚外部文件冲突保隔离、完整恢复与 checksum 篡改拒绝、部分移动崩溃恢复、取消自动回滚、队列 remap、跨盘复制取消清理与隔离文件篡改拒绝）；同步方案 §13/15/16、AGENTS、feature-status；UI 子页签、隔离区清空和真实曲库校准仍待后续；验证 fmt、slim 测试（34 项）、workspace 测试、clippy `-D warnings` |
| 2026-12-27 | 曲库瘦身阶段 4（UI 工具页 `曲库瘦身` 子页签，方案 §17）：新增 `crates/v1vid-ui/src/app/services/slim.rs`（选项默认开指纹/无损优先、状态与结果读取、开始/取消分析、后台计划预览、确认移出、两击确认回滚、250 ms 运行轮询/3 s 错误重试、丢弃过期状态读取、完成提示与库/vocal 刷新、选择/计划请求派生、E4 手动保留项、冲突/Review/硬链接不可选、旧 daemon unknown method 单独标记）与 `view/tools/slim.rs`（只读分析/隔离不释放空间说明、分组结果全部六类、标题/路径/专辑/时长/大小/quality_label/频谱上限/质量提示/依据/冲突、保留高亮、默认不勾选、单组批量选择/清空、计划面板含冲突/token/隔离目录/歌单影响、进度/取消/错误/过期 revision、最近与可回滚日志摘要）；接入 `ToolsTab::Slim` 第四页签、工具页消息路由/tick 轮询/导航刷新与 `form_revision` 全字段指纹；新增服务/视图/form_cache 测试并跑通 `cargo test -p v1vid-ui`、workspace 全量测试与 clippy `-D warnings`；同步方案 §11/13/15/16/17、AGENTS、docs/ui-architecture、feature-status；隔离区清空、真实曲库阈值校准与实机交互验收仍待后续 |
| 2026-12-27 | 曲库瘦身阶段 5（隔离区占用预览/永久清空，方案 §18）：新增 `core/src/slim/purge.rs` 与 `SlimPurgeRequest`/`SlimQuarantineList`/`SlimQuarantineOperation`/`SlimQuarantineEntry`/`SlimPurgePlan` 等 DTO；只读 list 按 metadata 统计隔离区实际占用/文件状态/可清空标记，plan 仅接收 `ids` 或 `all`，逐项校验规范化路径位于 quarantine_root 内且为普通非符号链接文件、大小与 SHA-256 一致，token 绑定日志 id/checksum/路径/大小/哈希（冲突时 token 空）；purge 要求 token+confirm、停止播放、operation gate+后台互斥，重新扫描日志并重算 token 后预校验全部文件，逐日志写入 `purging`、删除并标记条目 `purged`/日志 `purged`（不可回滚，回滚逻辑拒绝 purging/purged），清理空操作目录并分别裁剪旧 `rolled_back`/`purged` 日志各 50 条；不可取消；启动恢复新增 `purging` 分支，校验剩余文件缺失/大小/哈希后继续删除，篡改/不可读则保留文件并记录 `purge_error`；IPC 新增 `library.slim.quarantine.list/plan/purge`、API client 与 CLI `ctl slim quarantine [list|plan (--all|--id <id>...)|purge <token> --confirm]`；UI 新增隔离区面板（占用/逐操作条目/刷新/预览清空此项或全部）、清空计划面板（永久删除警告/冲突/token/取消预览/独立两击确认/播放中禁用）、purge 运行进度（隐藏取消）与完成/失败后隔离区刷新，quarantine 方法未知只禁用该区域，`form_revision` 纳入列表与清空状态；核心 slim 测试增至 39 项（新增 5 项：预览/计划/不可逆删除与回滚拒绝、改动/缺失/越界路径拒绝、purging 恢复与篡改拒绝、purged 日志有界裁剪保留 applied、后台 start_purge 流程），UI slim 相关测试 23 项（新增 6 服务状态与 1 视图全状态测试）；同步方案 §6/11/13/15/16/17/18、AGENTS、ui-architecture、feature-status；真实曲库校准与实机验收仍待后续；验证 fmt、core/UI/workspace 测试、clippy `-D warnings` |
| 2026-12-27 | 曲库瘦身专辑引用清单实施计划文档（仅文档，未实现）：新增 `docs/library-slim-album-references-impl-plan.md`，把设计拆到可执行阶段 R0-R4：原则/复用基础、核心新增 `references/{manifest,identity,resolve,cascade,journal,tests}` 与 DB `db/references.rs`/迁移、模型与 rkyv schema/API DTO/slim preserve 字段、现有 scan/player/organize/metadata/vocal/lyrics/spectrum/UI/CLI 精确落点、`track_refs` SQL 草案与清单 v1 二进制冻结步骤、每阶段任务清单/测试门槛/提交顺序/回退阀；同步设计文档 §10 链接、AGENTS 文档索引、feature-status；代码/DB/IPC 未改 |
| 2026-12-27 | 专辑引用清单 R0 审查（默认策略已确认，仅文档）：设计 §11 六条默认策略确认（`.v1vid-album-refs.bin` v1 自定义二进制、仅跨专辑 opt-in、失效保留标记、唯一 identity 自动重指向、分类跟随 keeper、展示快照/k音技术字段刷新）；impl plan 新增 §7：全量审计 `media_path`/`media()`/`cue_span()` 调用点并分类（模型/DTO、scan `remove_missing` 虚拟行保护、player CUE 分流/失效拒绝、slim 跳过/keeper 保护、loudness/vocal/metadata/organize 跳过与级联、snapshot revision/rkyv、lyrics 策略等），记录必须提前固定的 TrackReference 显式字段/CUE 谓词/级联计划/快照失效结论及 REF-FIX-01..07 夹具矩阵；R0 退出条件满足；代码/DB/IPC 未改 |
| 2026-12-27 | 专辑引用清单 R3（扫描投影/失效/级联）：扫描发现并投影 `.v1vid-album-refs.bin`（损坏忽略、碰撞真实文件优先、`remove_missing` 保护、DB 删除重扫重建、`rescan_paths` 边界）；`resolve_entry` 状态机 + `track_refs.keeper_size/keeper_mtime` quick path、唯一 identity 自动重指向原子改写清单、歧义/缺失/变更/越界/碰撞/链/不可写失效码；快照 SQL 联表引用状态/keeper/失效原因；player/decoder/engine 拒绝 invalid、spectrum key 纳入引用与 keeper 版本、vocal 跳过并重定向纠偏/继承、analysis/metadata 跳过虚拟行、metadata 改写 keeper 标签后仍 active、lyrics 虚拟 sidecar 优先+keeper 内嵌回退；album 分组保留虚拟原专辑；organizer 新增 `reference.rs` 级联（keeper/目录移动重写清单、`track_refs` 四路径与虚拟 Track/歌单/队列、journal v5 before/after 清单字节与恢复/外部冲突保留、隐藏清单不计目录统计）；启动恢复顺序 organize→metadata→slim；新增 13 项确定性测试；同步设计/impl 计划 §10、AGENTS、feature-status；R4 失效 UI/CLI 与真实 Mili 样本验收未做；core 622/UI 476 测试通过 |
| 2026-12-27 | 专辑引用清单 R2（slim opt-in 生成/回滚）：`slim::analysis` 通过 DB `track_refs` 投影跳过引用虚拟行并统计 `skipped_reference`；`SlimRemoval.preserve_album_entry` 默认 false，计划校验跨专辑/非 CUE/DSD/普通文件/指纹身份/清单 v1 格式/path/可写/虚拟路径碰撞，token v2 绑定清单 before/after/ref id/identity/metadata，支持同计划合并多引用与替代 keeper 级联重指向/`keeper_referenced` 冲突保护；新增 `slim/identity.rs` 指纹描述子摘要；journal v2 保存 hex 清单 before/after/preserve 虚拟行/repoint checkpoint，v1 旧日志仍可加载并恢复，apply 原子写清单+单事务虚拟 Track/`track_refs`/vocal 删除/歌单队列策略/rollback 精确恢复；外部修改/损坏清单冲突保留不覆盖；新增 9 项 slim 集成测试（跨专辑 apply/rollback/合并清单/冲突/取消恢复/计划守卫/分析跳过/keeper 重指向/v1 加载与恢复）；UI Tools 增加保留专辑条目开关与清单预览、CLI `--preserve-album-entry` 按组 flag；同步设计/impl 计划 §9、AGENTS、feature-status；R3 扫描投影/播放/整理级联与 R4 未实现；core 609/UI 476 测试通过 |
| 2026-12-27 | 专辑引用清单 R0/R1：R0 审查记录及默认策略确认（见 impl plan §7/§8）。R1 新增 `core/src/references/{identity,manifest,resolve,cascade,journal}.rs` 与 `.v1vid-album-refs.bin` 自定义有界二进制格式（80B header/`V1AR`/版本/flags/124B 固定 record/字符串表/`ring` SHA-256/规范排序/边界与路径检查/原子写/Windows hidden/检查点/debug JSON）；`model::Track.reference` + active `media()`/invalid 不解析；`LibraryTrack`/`LibraryRow`/`LibrarySnapshot` 引用字段与 rkyv snapshot/queue/playlist/sync schema→2；`track_refs` DB 表/3 索引/迁移与 CRUD 查询；新增 references 11 项测试（golden bytes、fuzz seed、损坏/截断/溢出/UTF-8/路径/identity/原子文件/解析状态/cascade/journal/模型 DTO/rkyv/merge_delta）与 DB 迁移/约束/FK 测试；新增 `fuzz/fuzz_targets/album_refs.rs` + corpus seed + script/README，fuzz target 编译通过但未跑 release harness；同步 impl plan R1 记录、AGENTS、feature-status；R2-R4 集成/入口未实现；未新增依赖 |
| 2026-12-27 | 曲库瘦身 UI 折叠优化：结果分类改为默认折叠的分类按钮汇总（组数、建议可移出数量/字节、已选数量/字节、跨专辑/复核/硬链接提示），点击分类一次只展开一个分类（`slim_open_category`，会话内状态），再次点击收起；修复结果/计划/进度重复渲染块；`form_revision` 纳入展开分类；新增服务分类折叠测试并扩展视图测试覆盖全部分类展开与选中状态，验证 UI slim 测试（24 项）、clippy `-D warnings`；同步方案 §17、ui-architecture；T-MANUAL-01 待用真实曲库（含 Mili 重复样本）只读校准 |
| 2026-12-27 | 曲库瘦身专辑引用清单设计文档（仅文档，未实现）：新增 `docs/library-slim-album-references-plan.md`，提案只在跨专辑移出可选生成 `.v1vid-album-refs.bin` 隐藏清单保留 v1vid 专辑条目（不生成软链接/硬链接、不服务其他播放器），清单采用 v1 自定义有界小端二进制格式（`V1AR` magic/版本/flags/长度/固定 record/字符串表/`ring` SHA-256/规范排序/显式边界校验，不选 JSON/rkyv，另留只读 CLI dump），定义路径安全/音频身份、`track_refs` DB 与快照兼容、解析状态机、唯一 identity 自动重指向/失效标记、清单+DB+歌单/队列+日志级联改写矩阵、slim opt-in plan/apply/rollback 与 organizer/metadata/vocal/CUE 集成边界、风险和测试矩阵（含 golden bytes/fuzz/截断溢出）、分阶段 R1-R4；同步 AGENTS 文档索引、slimming 方案状态链接与 feature-status；代码/DB/IPC 未改 |
| 2026-12-27 | 专辑引用清单 R4（失效 UI/CLI、人工移除、性能加固、真实 Mili 临时副本验收）：新增 DTO `ReferenceInfo/List/VerifyReport/RemoveResult` 与引擎/API/CLI `library.refs.list/verify/remove`、`ctl refs list|verify|remove <id|path> --confirm`（`verify` 只读遍历清单/校验 identity/比对 DB，问题非零退出；解析单测）；`references/manage.rs` 显式移除按 id/路径定位，拒绝损坏或外部修改清单，原子移除条目（最后一条删除隐藏清单），单事务删 `track_refs`/虚拟 `Track`/vocal 残留、写墓碑、推进 revision；`virtual_collision` 保留真实文件与物理 Track，不删 keeper/音频，歌单虚拟 path 保留；API 要求 confirm/停播/operation gate 且拒绝后台任务；UI 专辑行显示 `专辑引用`/`引用失效：原因`、失效播放不绑定点击、两击确认 `移除引用`（状态提示不删音频，切/关专辑或失败清除），队列/歌单行追加徽标并禁用失效点击，`library.rs` 原因映射与 `reference_playable_row`；性能 `compute_identity_cached` 跨条目/候选共享 identity、未变 keeper quick path、候选 ±2 s 窗口两阶段计数并设 `MAX_REPOINT_CANDIDATES=256` 超限直接 `keeper_ambiguous` 不解码；新增核心 5 项测试（移除/碰撞/损坏清单、verify 只读漂移/损坏、160 条大清单首次 1 次/未变 0 次/移动后 1 次与 257 候选零解码）、UI 5 项、CLI 解析测试与 ignored `real_mili_sample_acceptance`（临时复制真实 Mili 重复样本 `013-Gentle scent.flac`，跑通 apply/rollback/失效/恢复/重指向/清空隔离区/显式移除且源哈希不变）；真实库只读盘点 2133 音频/约 97.1 GiB/29 同大小重复组，未改真实文件/DB；同步设计/impl plan §12、AGENTS、feature-status、ui-architecture、testing、cli、README；验证 fmt/clippy `-D warnings`/workspace tests/fuzz check/diff check |
| 2026-12-27 | 曲库瘦身 UI 复选框与分类全选优化：结果面板改用真实 iced `checkbox` 玻璃样式（方形边框+白色勾选标记，选中高亮）；分类标题行新增全选框 `全选本类（N）` / `取消全选本类（N）` / 部分选中提示，按 `SlimSelectKind` 仅增删该分类当前可选非保留项（不影响其他分类；Review/Hardlink 禁用；跨专辑未设保留时禁用并提示先设保留）；组内 `选择本组其余项（N）` 与条目 `移出此文件`/`已选移出此文件` 均改为真实复选框并显示可选项数量；新增服务单测覆盖分类全选/取消/跨分类保留/占用忽略；同步 ui-architecture；验证 fmt/clippy/UI lib 482 项/workspace 测试 |
| 2026-12-27 | 曲库瘦身全选冲突修复：分类/组/条目复选框与全选不再产生 `keeper_selected_for_removal` 冲突——`slim_entry_selectable` 通过 `slim_path_is_keeper` 排除任意可操作分组的当前保留项（含手动跨专辑保留项），条目显示 `【其他分组保留项，不可移出】` 与禁用复选框；`slim_plan_request` 跳过不可选残留选择并按路径去重，避免重叠分组产生重复移出/重复字节；分类已选计数与 `slim_selection_bytes` 按路径去重且只统计可选条目；新增交叉分组保留项保护/去重/残留选择忽略测试；同步 ui-architecture；验证 fmt/clippy/UI lib 483 项/workspace 测试 |
| 2026-12-27 | 曲库瘦身旧日志阻塞解除：现场真实数据目录存在 2026-12-24/26 生成的 applied organize（`1798127703134-479865` 1211 文件、`1798289699698-1305702` 231 文件、`1798293942467-1345049` 1 文件、`1798294210849-1345049` 152 文件）与 metadata（635/34/2 文件）日志，slim 目录为空；`cross_journal_blocker` 因非 rolled_back 日志保守阻止导致 `organize_journal` 冲突而非本次操作产生。新增 DTO `JournalArchiveResult`、IPC `library.organize.archive`/`library.metadata.archive`（`confirm=true`、operation gate、拒绝后台任务）、API client、CLI `ctl organize archive [id] --confirm` / `ctl metadata archive [id] --confirm`；`organize/journal.rs` 与 `metadata/journal.rs` 只归档 settled `applied` 日志（organize 按 operation_id 成组）到各自 `archive/` 子目录并保留 JSON 审计、拒绝 pending/corrupt 日志、重名加后缀、fsync 目录，不改音频/标签/DB；OrganizeJob/MetadataJob 刷新状态/缓存；UI 按分类整理与元数据补全卡片在存在 `rollback_journal` 时显示两击 `归档旧日志（放弃回滚）` 按钮与安全说明，新增消息/字段/服务处理及 `form_cache` 指纹；新增 organize/metadata 归档核心测试与 UI 服务测试；同步 cli/ui-architecture/impl plan §12；验证 fmt/clippy/core 629/UI 485/workspace 测试；未修改真实库日志 |
| 2026-12-27 | UI 剪贴板增强：新增 `Message::CopyPath(String)` 与 `services/clipboard.rs::copy_path`（`iced::clipboard::write` 写入系统剪贴板并状态提示已复制路径），`view/mod.rs` 提供统一玻璃 `copy_path_button`；瘦身结果每个条目路径新增 `复制路径`（长路径 WordOrGlyph 换行+按钮不挤压），瘦身计划行新增 `复制移出路径`/`复制保留路径`，隔离区条目录与永久清空计划行新增 `复制隔离路径`/`复制原路径`，歌曲详情纠错浮层路径新增 `复制路径`；service 单测覆盖复制状态；同步 ui-architecture；验证 fmt/clippy/UI lib 486 项/workspace 测试 |
| 2026-12-27 | 曲库瘦身文案精简：结果摘要改为单行扫描/分组/建议移出/字节/版本 + 仅非零跳过计数；分类标题仅保留简名/组数/可移出或已选统计（去掉展开/收起字样与仅报告提示），分类复选框 0 可选时显示 `不可选`/`先设保留`；组卡片去掉调试 id/置信度/仅报告说明，只保留类别/项数/可移出字节与简短依据/冲突/不可移出提示；空闲完成态隐藏进度条；隔离区零可清空时隐藏清空按钮、空列表文案去掉、历史脚注/占用/操作行/永久清空说明压缩；顶部提示、readiness 文案与底部隔离区/日志说明压缩为短句；移除未使用的 slim_confidence_label；同步 ui-architecture；验证 fmt/clippy/workspace 测试 |
| 2026-12-27 | CI 修复（Windows test/check + cargo-deny audit）：`scan/references/tests.rs` 的不可写清单测试与 `INVALID_MANIFEST_UNWRITABLE` 导入加 `#[cfg(unix)]`，`references/tests.rs` 的 `INVALID_KEEPER_NOT_REGULAR` 与 `metadata/job/tests.rs::cancel_none_title` 加 `#[cfg(unix)]`；`v1vid-ui` 的 `route` 改为全分支尾表达式并让 Linux `ShellAction` 返回 `Task::none()`，消除 Windows 下 `unreachable_code`；audit 通过升级 `ksni 0.4.0`（zbus 6.9.0，托盘菜单闭包适配 activation token 参数）并在 `iced`/`iced_exwlshell` 关闭 `linux-theme-detection`（去掉 `mundy` -> 有 RUSTSEC-2026-0724 的 zbus 5，v1vid 仍使用自己的 `system_theme` 桌面取色），同步升级 `owned_ttf_parser 0.25.3` + `ab_glyph 0.2.33` 清除 yanked 警告；重新生成 `dependencies.rs`/`license_texts.rs` 并更新 notices 版本与计数；验证 fmt/clippy `-D warnings`/workspace 测试/Windows GNU 交叉 check/third-party 检查/cargo deny/machete/rustdoc/MSRV 1.95 check |
| 2026-12-27 | 音频测试原型 P0：新增 `docs/audio-test-prototype-plan.md`/`results.md`，落盘 `scripts/audio_test_proto/generate_fixtures.py`（固定种子 20261227，32 个合成夹具含 16-bit、首/中/尾/接缝突发、非理想升频）与 `analyze_proto.py`（原率逐声道 STFT + 250 Hz 边界估计 + 10 ms 峰保持带外否决），56/56 断言通过；每步结果记录在结果文档 |
| 2026-12-27 | 音频测试原型 P2：新增 `scripts/audio_test_proto/filter_bench.py`（Kaiser β=10.5，1025/2049 taps 联合 6 个允许组合，通带误差 0.00003 dB、阻带 109.8–109.9 dB，帧数/边界/声道隔离/量化确定性 33/33）与 `encoder_bench.py`（外部 flac/metaflac 1.5.0 oracle，标签/图片/SEEKTABLE/损坏/策略阻断/空间 29/29）；新增 `stream_bench.py` 对真实 Beatles Abbey Road 47:22.8/192 kHz/24-bit 1.9 GB WavPack 只读流式测试，父进程峰值约 113 MiB、wvunpack 8.35 MiB、两个目标帧数/哈希正确且源文件未变；未引入运行时依赖 |
| 2026-12-28 | 音频测试原型 P3 逻辑层首版（`a7ccb34`）：`crates/v1vid-core/src/audio_test/` 新增错误码、跨平台打开句柄身份/快照（Unix dev+ino+nlink，Windows `GetFileInformationByHandle` 卷+文件 ID，位置读取 SHA-256）、严格 FLAC 包装（Symphonia verify+时间戳/帧数/MD5+有界元数据扫描）、自写窄范围 RIFF/WAV PCM 解析与流式整数块、WAV/FLAC CUE span、Track/失效引用/活跃 keeper 解析、根/符号链接/非普通文件校验、有界取消/限额 job helper；新增 24-bit/96 kHz 双声道 FLAC 测试夹具与 11 个单测；验证 fmt/clippy `-D warnings`/workspace 测试（core 640）/Windows GNU 交叉 check/rustdoc；文档同步 AGENTS/原型结果/plan；未接 daemon/IPC/UI/DB，未改播放 decode/spectrum/slim |
| 2026-12-28 | 音频测试 P3 收尾（`1b4c2ac`）：严格 FLAC 元数据扫描前置校验 STREAMINFO（采样率/声道/位深/帧数/非零 MD5/重复块）、WAV extensible cbSize/GUID 校验、CUE 无效 span 不回退整轨且连续 span 不串音、中途变采样率/声道（修复 CRC8）拒绝；新增 `FlacSpanMode::{FullFile,SeekSpan}`（默认全文件 MD5；SeekSpan 按 span seek+提前停止，仅校验帧/CRC/精确帧数）；新增 `fuzz` `audio_test` 目标与 13 个有效/坏语料种子、`p3_bad_fixtures.py`（25 夹具+manifest）、`p3_long_stress.py`；10 分钟 44.1k/16 stereo FLAC（26,460,000 帧）debug 解码 8.235 s、VmHWM 增长 6,104 KiB、90% 处 500 ms SeekSpan 6 ms、取消延迟 1 ms、源 SHA 未变；16 单测通过/1 ignored，fmt/clippy/workspace 测试/Windows GNU check/fuzz check 通过；`cargo deny` 因网络 TLS 未刷新（依赖未变） |
| 2026-12-28 | 音频测试 P1 模型生成音频观察 pilot（`bf002cd`）：按用户授权只读 ACE-Music-V1-Flash `outputs/artifacts/` 9 个 48 kHz/24-bit FLAC（3 个独立模型输出组，原文件 SHA/时间不变）；`p1_pilot.py` 冻结 P0 参数，`vocal-short` 4 变体均 `suspected_upsample` 假阳性（边缘 20 kHz、相容 44100、无目标）、`vocal-long` 4 文件与 `audiocpp-vocal-short` 均 `wideband` 真阴性；组级假阳性 1/3（Wilson 95% CI 6.15–79.23%）；2 个内存派生 48→96 kHz 对照命中期望源率 0/2、允许目标 0/2；P3 严格读取 9 文件 18,898,560 帧全通过（debug 8.20 s）；未调阈值、未达校准门槛，生产疑似分类/目标联动不启用；新增 manifest/pilot 脚本与被忽略严格读取测试，文档同步结果/方案 |
| 2026-12-28 | 音频测试 P1 本地曲库观察 pilot（`f77f57c`）：新增 `p1_library_pilot.py` 只读扫描 `~/音乐` 1,803 个 FLAC/WAV，按相对路径哈希每父目录取 1 个、60–360 s、≤18M 帧，确定性选 10 层 40 个独立目录组（35 FLAC+5 WAV，44.1/48/88.2/96/192 kHz，16/24-bit）；冻结 P0 得 37 `wideband`、3 `insufficient`（宽带激励 0.0625–0.0938）、0 疑似、0 允许目标；1 个候选 FLAC 外部解码失败跳过；`p1_real_samples_strict_read` 对 40 文件 429,009,545 帧全通过（debug 148.8 s），原文件 SHA/size/mtime 不变；报告匿名仅哈希/聚合；缺真值/正例/留出集，未调阈值、未达校准放行；扩展 ignored 严格测试支持路径清单与 FLAC/WAV；文档同步 |
| 2026-12-28 | 音频测试 P1 真实已知升频专辑复核（`a8e829b`）：用户提供真实专辑（非生成，压缩包 SHA-256 `b0b1241f…`）13 首 192 kHz/24-bit 双声道 FLAC，只解压到 `/tmp/opencode`，13 首外部完整解码通过且源文件/解压文件未变；代表性标题曲 P3 严格读取 46,901,316 帧通过（debug 14.83 s）；冻结 P0（未调阈值）结果 10 `wideband` + 3 `insufficient`（含标题曲，激励 0.044–0.094）、0 疑似、0 目标，已知正例召回 0/13 轨（1 个发行簇 0/1）；新增 `p1_known_upsample_manifest.json` 并泛化 `p1_pilot.py` 正例/簇汇总；结论：原型无法识别真实已知升频，需重做特征/检测而非只调阈值，P1 校准仍不放行；文档同步 |
| 2026-12-28 | 音频测试 v2 断崖优先检测器重做（`d956c69`）：新增 `analyze_v2.py`（全曲平均谱 100Hz 中位窗断崖 ≥15dB 且 ≥120dB/oct、镜像相关 ≥0.90、高采样率 fs/4+3fs/8 固定转换尖峰 ≥5dB 分开判定，不用“有无超声”分类；≤48k 断崖判 bandlimited，目标全关）与 `cliff_v2_bench.py` 7/7；P1 脚本默认 v2（`--analyzer v1` 可复现旧结果）；复测：模型直接 48k 3/3 真阴性（v1 1/3 假阳性）、派生 48→96 2/2 命中候选源率、真实已知专辑 13/13 由 48/72k 固定尖峰检出（其平均谱 `cliffs=[]`，断崖单独仍漏检）、本地 40 组 37 wideband+3 bandlimited（L023/L025 ~46.05k、L028 ~22.05k）0 疑似；原文件未变；校准仍未放行；文档同步 |
| 2026-12-28 | 音频测试后续路线落盘：`docs/audio-test-prototype-plan.md` 新增 §8（v2 证据拆分契约：`band_limit_cliff` / `mirror_image` / `fixed_conversion_tones` / `ultrasonic_content` / `insufficient`，固定尖峰不单独等同升频；P1 校准集正负例与匿名/发行簇分组要求；A1 Rust 流式证据计算→Python 对齐→只读 CLI/IPC/A2 页顺序），`docs/audio-test-prototype-results.md` §6 与 `docs/audio-test-plan.md` 同步；目标/试算/生产分类继续关闭 |
| 2026-12-28 | 音频测试 A1 只读证据核心（`c41f36c`）：新增 `audio_test/spectrum.rs`（两遍有界 `StrictReader` 流式：逐声道最大窗 RMS → 活跃窗 Hann 单边 PSD，`realfft`，块间取消/限额，短流补零/无活跃回退，两遍核对帧数）与 `evidence.rs`（拆分 `BandLimitCliff`/`MirrorImage`/`FixedConversionTones`/`UltrasonicContent`/`InsufficientReason`，`analyze_file`/`analyze_source` 核对快照/身份/路径；无生产分类与目标）；6 新常规单测，`audio_test` 22 通过+4 ignored；`a1_align.py` 7/7 合成夹具与 Python v2 对齐，另抽检 48 kHz 模型 FLAC 与已知专辑标题曲（192 kHz，46,901,316 帧）0 差异；10 分钟 44.1k/16 stereo FLAC 26,460,000 帧约 16.4 s、HWM +3.2 MiB、取消延迟 <1 ms、源 SHA 不变；fmt/clippy workspace/`cargo test -p v1vid-core`（651 通过/14 ignored）通过；生产分类/目标/写路径继续关闭，A1 IPC/UI 待做；文档同步 |
| 2026-12-28 | 音频测试 A1 只读任务/IPC/CLI（`02400d9`）：新增 `audio_test/task.rs` `AudioTestJob`（单 worker，paths/high_rate/library 范围，full 模式，逐项错误隔离与同 media/span 复用，单份完成报告，新任务立即清空旧报告/换 job_id，分页 limit 1..=50 与 cursor 校验，cancel 绑定 job_id）与 `engine/handlers/audio_test.rs`；注册 `library.audio_test.{analyze,status,result,detail,cancel}`、类型化 api client/DTO 与 `ctl audio-test {analyze,status,result,detail,cancel}`；只读任务与扫描/响度/分类/整理/元数据/瘦身/引用变更及 roots/covers 双向互斥（可与播放共存）；`EvidenceReport` 增加 container/bits_per_sample；新增 job 测试（显式路径去重、not_found/unsupported_container 隔离、范围、分页/失效与限额错误）；`audio_test` 23 通过/4 ignored、`cargo test -p v1vid-core` 652 通过/14 ignored、workspace clippy/fmt 通过；临时 XDG daemon+CLI 端到端验证 analyze/--high-rate/result/detail/limit 校验/缺失路径与源+配置 SHA 不变；生产分类/目标/试算/UI/DB 写入仍关闭；文档同步 |
| 2026-12-28 | 音频测试 A2 基础只读工具页（`714d1df`）：`v1vid-ui` 新增 `ToolsTab::AudioTest` 第五页签、`app/services/audio_test.rs` 与 `app/view/tools/audio_test.rs`；进入不自动开工，仅当前曲目/高采样率/全部曲库按钮，250 ms 运行轮询/3 s 状态错误重试，按 job_id 取消，50 条报告分页（新增 report page `cursor` 字段），丢弃过期状态/旧报告页面；逐项显示错误、标称/观测规格、引用/CUE、复制路径及逐声道文字证据（断崖候选/镜像/固定尖峰/超声描述量/证据不足），报告头含只读/calibrated=false/算法版本/曲库版本/过期警告；无目标/试算/替换/写入控件，旧 daemon 显示不支持；`form_revision` 纳入状态与页面摘要/证据；新增 3 个 UI 服务/视图状态测试；UI lib 489 通过/2 ignored+37 headless 通过，audio_test 23 通过/4 ignored；workspace clippy/fmt 通过；频谱曲线图/多路径/专辑范围/quick 模式待补；文档同步 |
| 2026-12-28 | 音频测试 A2 频谱曲线图（`99a9a8d`）：`ChannelEvidence` 增加每声道 256 点线性峰值保持 `spectrum_curve_dbfs`（0–Nyquist、dBFS，仅展示不参与判定，`SPECTRUM_CURVE_POINTS=256`）；新增 `view/tools/audio_test_chart.rs` 只读 canvas 图（0–Nyquist 频率网格、-140–0 dBFS、断崖/固定尖峰竖线、左/右/叠加切换、选中条目显示），第五页签加 `查看频谱` 与图表状态（`audio_test_chart_entry/channel`、form_cache 指纹）；更新 core/UI 测试含双声道曲线/叠加路径；`a1_align.py` 7/7 仍通过；`audio_test` 23 通过/4 ignored，UI lib 489 通过/2 ignored，workspace clippy/fmt 通过；无目标/试算/写入；多路径/专辑范围选择与 quick 模式待补；文档同步 |
| 2026-12-28 | 音频测试 A2 多路径/专辑范围选择（`3b6076f`）：`ToolsTab::AudioTest` 增加 `选择文件…`/`专辑范围…` inline picker：可搜索（标题/艺术家/专辑/路径）、文件默认仅高采样率可切换、按路径/专辑复选框多选、清空、列表显示上限 50 行；专辑按 `wall_groups` 合并曲目路径，均以 `scope=paths` 提交 `library.audio_test.analyze`；picker 在启动后自动关闭，选择态会话内保留并纳入 form_revision；新增服务空路径错误测试、视图测试覆盖文件/专辑搜索选择与专辑路径解析；UI lib 490 通过/2 ignored，workspace clippy/fmt 通过；quick 模式仍待补，无目标/试算/写入；文档同步 |
| 2026-12-28 | 音频测试 A2 quick 抽样模式（`0774a55`）：`AudioTestMode::Quick` 按最多 12 段×4s（含首尾，短曲重叠/相接合并，`QUICK_SEGMENT_MS=4000`/`QUICK_MAX_SEGMENTS=12`）规划区间；逐段用绝对媒体 span 打开 `StrictReader`（FLAC `SeekSpan` 提前停止、不全文件 MD5，WAV seek），两遍计算全局最大窗 RMS 与按活跃窗数加权合并 PSD，段间核对快照/身份/路径，支持取消/限额；`EvidenceReport.coverage=Some(SampledCoverage)`（source/sampled ms、analyzed frames、coverage fraction、segments、effective seconds、silence fraction、ranges），quick 报告 `complete=false`；第五页签加模式切换与 quick 警告/覆盖率行；`ctl audio-test analyze --quick/--mode quick`；新增范围/50s quick 集成/job quick/UI quick/CLI 解析测试；core `audio_test` 25 通过/4 ignored，UI lib 490 通过/2 ignored，`a1_align.py` 7/7，workspace clippy/fmt 通过；无目标/试算/写入；真实显示环境验收/校准/Windows 待做；文档同步 |
| 2026-12-28 | 音频测试实测反馈修正（`bda289b`）：新增 `AudioTestEntryStatus::Skipped` 与 `AudioTestStatus/AudioTestReportSummary.skipped`；`unsupported_container/codec/sample_format/sample_rate` 改为跳过并列中文“跳过原因”，不再计入 errors；UI 进度/报告/本页计数拆为成功/跳过/错误，form_cache 纳入 skipped；进入 `AudioTest` 页签、首次 tick 与任务结束时 `refresh_library()` 同步曲库版本（修复 `845 → 841` 误报）；更新 core job/UI 测试；无目标/试算/写入；文档同步 |
| 2026-12-28 | 音频测试格式扩展：WavPack + CUE span 严格只读。新增 `audio_test/wavpack.rs`：有界块头扫描（不映射整文件，32 MiB/块、1M 帧/块、1M 块上限）、严格音频块连续性/声明帧数/规格一致校验、metadata-only 块跳过、边界自洽 APEv2/ID3v1 尾标签校验、逐块 `decode_samples_muted` CRC 门控解码、拒绝 hybrid/float/int32/32-bit/多声道/DSD/low-latency；`ContainerKind::WavPack`（JSON `wavpack`）与 `CodecKind::WavPackInteger`；`FlacSpanMode::FullFile` 全块 CRC 后输出 CUE span，`SeekSpan` 仅解码覆盖块并在 span 末停止，quick 复用；CUE 相邻轨隔离/尾部损坏不需读取。新增 96k/24-bit tracked 夹具、36 个坏夹具脚本用例、19 个 fuzz 种子（215 KiB）、5 个常规单测（`audio_test` 30 通过/6 ignored）、`wvunpack` 原始 PCM SHA 对齐、真实 2 个大型 `.wv` 专辑 1 s SeekSpan 冒烟、10 分钟 WavPack 长文件压力（全量 14.1s、HWM +3.1 MiB、span 11ms、cancel 4ms）、CUE job 端到端与 UI 跳过/quick 文案；无目标/试算/写入/校准变化 |
| 2026-12-28 | 音频测试格式扩展：Monkey's Audio（APE）+ CUE span 严格只读。新增 `audio_test/ape.rs`（16/24-bit 单/双声道，new-era/支持 old-era 头，16 MiB 有界头前缀、有界帧窗口、逐帧 `decode_frame_residuals`/`frame_pcm` 与 `crc32(PCM)>>1` 核对、seek 表/帧边界校验、最多 1M 帧/294,912 blocks-per-frame/16 MiB 帧）、共享 `audio_test/tags.rs`（APEv2 头可有可无 + ID3v1 边界校验，WavPack 复用）；`ContainerKind::Ape`（JSON `ape`）与 `CodecKind::ApeInteger`；`FlacSpanMode::FullFile` 全帧 CRC 后输出 CUE span，`SeekSpan` 仅解码覆盖帧并提前停止，quick 复用。新增 48k/16b 与 96k/24b tracked APE 夹具、47 个坏夹具脚本用例、25 个 fuzz 种子（约 417 KiB）、6 个常规单测（`audio_test` 36 通过/6 ignored），`ffmpeg` 原始 PCM SHA 对齐、old-era 静音合成与单声道 round-trip、CUE 隔离与 job 端到端、quick 覆盖；按用户要求未跑真实测试/未加 APE 长文件脚本；无目标/试算/写入/校准变化 |
| 2026-12-28 | 音频测试格式扩展：PCM 变体。`AudioChunk`/`AudioProbe`/`EvidenceReport` 增加 `sample_format`（整数/浮点）并原生保留浮点样本（NaN/Inf 拒绝、频谱直接按归一化 f64 处理）；WAV 解析扩展 32-bit 整数、IEEE float32/64、WAVE_FORMAT_EXTENSIBLE float、RF64/BW64+ds64（64-bit 大小/帧数一致性与边界）；新增 `audio_test/aiff.rs` 支持 AIFF/AIFF-C 整数 16/24/32（大端/sowt 小端）与 fl32/fl64 浮点、COMM/SSND/80-bit 采样率/帧数校验和直接 span seek；`ContainerKind::{Rf64,Aiff}`、`CodecKind::PcmFloat`；UI 显示整数/浮点规格并更新跳过/quick 文案；新增 3 个单测（`audio_test` 39 通过/6 ignored）、58 个坏夹具脚本用例、32 个 fuzz 种子（约 427 KiB）；无目标/试算/写入/校准变化，按用户要求未跑真实测试 |
| 2026-12-28 | 音频测试格式扩展：有损格式只读对照（MP3/AAC/Opus）。新增 `audio_test/lossy.rs`：Symphonia 容器/MP3、fdk-aac 直接解码 AAC、rusty-opus 直接解码 Opus，应用 packet delay/padding trim、逐包完整消费与错误拒绝、声明帧数核对、原生浮点输出、顺序精确 SeekSpan/quick；`AudioProbe`/`EvidenceReport` 增加 `lossy` 标记，`ContainerKind::{Mp3,Aac,Opus}`、`CodecKind::{Mp3Float,AacFloat,OpusFloat}`；UI 显示“有损解码浮点（非原始规格）”与只读对照提示并纳入 form_cache；新增 2 个单测（`audio_test` 41 通过/6 ignored）、64 个坏夹具脚本用例、38 个 fuzz 种子（约 459 KiB）；无目标/试算/写入/校准变化，按用户要求未跑真实测试 |
| 2026-12-28 | 音频测试格式扩展：DSD 只读位流（DSF/DSDIFF raw/DST）。新增 `audio_test/dsd.rs`：严格 DSF/DSDIFF 容器解析（DSF 头/fmt/data 块校验、块填充/位序/可选 ID3v2 指针；DSDIFF FRM8/PROP/FS/CHNL/CMPR/FRTE/DSTF 边界校验），DSD64–1024 单/双声道 1-bit 位精确流；DST 通过低层 `decode::dst` 直接解压、失败拒绝而非静音；`AudioChunk` 紧凑 MSB-first DSD 位平面，`SampleFormat::Dsd`、`ContainerKind::{Dsf,Dff}`、`CodecKind::{DsdRaw,DsdDst}`；FullFile 校验全位流/所有 DST 帧，SeekSpan 对 raw 按块/字节 seek、对 DST 只解覆盖帧；报告新增 `DsdObservation { dsd_multiple, channels, compression, spectral_analysis: false }`，DSD `channels=[]` 且不输出断崖/镜像/固定尖峰/源率/频谱结论，UI 显示只读 DSD 规格/无频域证据并纳入 form_cache；新增 5 个单测（`audio_test` 46 通过/6 ignored），FATE DST 参考哈希对齐，78 个坏夹具用例、46 个 fuzz 种子（约 560 KiB）；无目标/试算/写入/校准变化，未跑真实测试 |
| 2026-12-28 | 音频测试模块通用性能优化：DSD 位流拷贝改为按字节窗口提取+字节对齐直接切片（替换逐位循环）；DST 复用压缩输入/解码缓冲并移除 DSD pending 队列；DSD full/quick 只读校验使用 MAX_CHUNK_FRAMES（约 1/4 块数与分配）；浮点 PCM 频谱直达滑动窗缓冲避免逐块克隆；quick 模式跨采样段复用 `FftWorkspace`（FFT plan/scratch），full 保持一次性 workspace；算法/阈值/报告/DSD 无频域语义不变。验证 audio_test 46 通过/6 ignored、core 675/16 ignored、UI lib 490/2 ignored、CLI 14、fmt/clippy `-D warnings`、fuzz check；本机 debug 临时 20s DSD64 流读取 DSF ~17.5→~6 ms、DFF ~22→~10–13 ms、DST 改善有限；未跑真实测试/release 基准 |
| 2026-12-28 | 音频测试任务按核心数并行化：`AudioTestJob` 改为有界 worker 池（可用逻辑核数-1、上限 32、不超过条目数；本机 22 核→21 worker），原子任务索引动态领取、大文件优先调度、按原索引 `OnceLock` 槽位顺序组装报告；`AnalysisCache` 单飞缓存 `(media_path,span_ms)` 复用并发 CUE/媒体分析并支持取消唤醒；状态计数线程安全，互斥/stale job/report/分页/取消语义不变；新增单/多 worker 报告 JSON 一致+重复 CUE 缓存+缺失/跳过与并行取消测试 2 个（audio_test 48 通过/6 ignored，core 677/16 ignored，UI 490/2 ignored，CLI 14，fmt/clippy/fuzz check 通过）；临时 12×8.5s FLAC full 基准 1→4→12 worker 为 1847/567/224 ms（约 3.3×/8.2×，test 构建） |
| 2026-12-28 | 有损 quick 模式单遍收集：`evidence.rs` 有损 quick 改为以首抽样段到末抽样段包络打开一次 `SeekSpan` reader，顺序解码一次后按精确帧边界把各抽样区间 `f64` 样本收集到内存（跳过间隙，保留 CUE span 绝对毫秒/boundary 与快照/句柄校验），再用新增 `spectrum::{scan_max_rms_segment,accumulate_active_psd_segment}` 在内存做与旧路径完全等价的逐段 RMS/PSD 两遍统计并复用 FFT workspace；旧流式 quick 路径保留作非有损与测试参考。新增 1 单测验证 MP3/AAC/Opus、MP3 CUE span 和 48.5s 长 Opus 12 区间单遍与流式参考 `EvidenceReport` 完全一致（audio_test 49 通过/6 ignored，core 678/16 ignored，UI 490/2 ignored，CLI 14，fmt/clippy/fuzz check）；避免长有损 quick 多段重复从文件头解码 |
| 2026-12-28 | 只读音频测试报告 UI 筛选/排序：新增 `AudioTestQuery`/`AudioTestCategory`/`AudioTestDeclaredQuality`/`AudioTestSort` 与 `AudioTestReportPage.{matched,query}`；daemon `result_with_query` 在完整报告上按标题/路径/条目 ID/错误码搜索、证据类别（断崖/镜像/固定尖峰/证据不足/DSD/跳过/错误）、标称规格（>48k/≤48k/未知/标称与观测不一致）筛选，并按最大断崖跌落或标称采样率排序后再分页，旧 `result` 默认 query 兼容；engine handler 解析可选 query、client 新增 with_query；UI 报告面板增加搜索+应用/重置、类别/标称/排序 chips、匹配计数、筛选空态，支持请求中 query 合并/过期回显丢弃/旧 daemon 回退全量提示，form_cache 纳入 query/draft/matched；新增 core 查询/并行分页测试与 UI 服务/视图测试（audio_test 50 通过/6 ignored，core 679/16 ignored，UI 491/2 ignored，CLI 14，fmt/clippy/fuzz check） |
| 2026-12-28 | 音频测试格式覆盖补齐：当前曲库此前跳过的 19 条已按头检查/合成夹具补齐（未跑全库真实分析）。FLAC 严格层支持可选前置 ID3v2（v2.2–v2.4 同步安全长度/v2.4 footer 边界校验，仅标签末尾命中 `fLaC` 才识别，`OffsetMediaSource` 供 Symphonia 解码/seek，FullFile MD5 与 SeekSpan 一致，metadata_blocks 记录 id3v2）；Opus 严格有损对照支持 mapping family 0 与 family 1 1–8 声道，>2 声道通过低层 rusty-opus multistream 解码并用播放器共享的 Vorbis 环绕 downmix 系数下混 stereo，`AudioProbe`/`EvidenceReport.downmixed_from_channels` 记录原声道数，UI 显示 `2 声道（由 N 声道 downmix）` 与只读说明并纳入 form_cache；拒绝非 0/1 mapping family/超 8 声道/截断 mapping。新增 ID3v2 FLAC 与 4/6 声道 Opus 测试（audio_test 52 通过/6 ignored，core 681/16 ignored，UI lib 491/2 ignored，CLI 14，fmt/clippy/fuzz check 通过） |
| 2026-12-28 | 高解析采样率格式覆盖：`SUPPORTED_SAMPLE_RATES` 增加 352800/384000/705600/768000 Hz；WAV/RF64/AIFF/WavPack/APE 覆盖四个高采样率（WavPack custom rate），FLAC 因 frame header/Symphonia 655350 Hz 上限支持 352.8/384 并将 705.6/768 作为 `unsupported_sample_rate` 跳过；有损保持 8–192 kHz。新增 6 个 tracked 2 ms/24-bit 立体声高采样率 FLAC/WavPack 夹具，测试覆盖 WAV/AIFF 合成、APE 改写首部采样率、FLAC 352.8/384 全流/SeekSpan/768 拒绝、WavPack 四速率全流/Span、384 kHz WAV full/quick 分析路径、1,411,200 Hz 拒绝与 UI 352.8/768 kHz 标签。仅格式覆盖，证据算法 80 kHz 断崖上限/STANDARD_RATES/NFFT 校准仍待后续（audio_test 54 通过/6 ignored，core 683/16 ignored，UI lib 491/2 ignored，CLI 14，fmt/clippy/fuzz check 通过） |
| 2026-12-28 | 纯音乐跳过在线歌词请求：`db::vocal::Db::vocal_class` 查询歌曲级判决（活动专辑引用继承 keeper 判决，CUE span 查自身 `#cueN` 行）；`lyrics_lookup` 新增 `Slot::Instrumental`，纯音乐先返回本地 `.lrc`/内嵌歌词与已有在线缓存，缺失时不入队联网并记住跳过状态；每次查找复核分类，人工改判/重新分析到 `vocal`/`unknown` 时立即恢复在线请求；后台 worker 联网前二次检查分类，避免排队后已完成分类仍发请求。新增 DB 单测及 local/纯音乐跳过/改判恢复/引用继承测试（lyrics_lookup 9 通过，core 686 通过/16 ignored）；不改变歌词格式、IPC 或 UI 重试策略 |
| 2026-12-29 | 歌词查询状态化并停止终端 IPC 轮询：新增 `lyrics.lookup`（`LyricsReply { state, doc }`，状态 `found`/`pending`/`missing`/`instrumental`/`invalid_reference`），旧 `lyrics.get` 保持文档/null 兼容 `ctl` 与旧客户端；新客户端在旧 daemon 无该方法时回退 `lyrics.get`（文档→found，null→pending）。主窗口、悬浮歌词层与 lite 仅在 `pending` 时按 1 s 节流重试，`missing`/`instrumental`/`invalid_reference` 停止轮询直到切歌；主窗口在手动改判或分类刷新使当前曲目脱离纯音乐时立即重查歌词，浮层/lite 切歌或重开后生效。新增 `LyricsReply` 序列化/重试判断、lookup 状态、UI 终端状态与 lite 停止重试测试（core 687 通过/16 ignored，UI lib 494 通过/2 ignored，lite 15 通过，CLI 14，fmt/clippy `-D warnings` 通过） |
| 2026-12-29 | 音量三态与硬件音量修正：`PlayerState.volume_control` 显式区分 `software`/`hardware`/`unavailable`（旧 daemon 缺字段按 `dsp_bypassed`/`hardware_volume` 回退）；Linux PCM bit-perfect/DoP 改用当前 PipeWire sink 的硬件音量，仅在 `pactl list sinks` 的 flags 含 `HW_VOLUME_CTRL` 时开启（修复 FIIL CC Pro 2 等蓝牙 sink 死滑条；HDMI 纯软件音量不再误猜 ALSA card mixer），native DSD 保留 ALSA card mixer，Windows 保留端点音量；无硬件输出保持满幅、UI 不显示滑条并忽略拖动、`player.volume` 拒绝写入，不再显示旧设备残留值。`Config.hardware_volumes` 按稳定设备 key（`bluez_card...`/`alsa_card...`/Windows endpoint id）持久化硬件音量，旧 `hardware_volume` 不再跨设备应用；`OutputState` 缓存探测结果并在输出变化/热插拔时重解析，修复 card 0 与未知冲突及缓存陈旧。UI 底栏按三态显示「PCM 音量 / 硬件音量 · 设备名 / 无硬件音量 + 使用设备音量」，更新设置页与文档。新增硬件音量解析/配置/三态/UI 忽略测试；core 691 通过/16 ignored，UI lib 495 通过/2 ignored，lite 15，CLI 14，fmt/clippy `-D warnings` 通过 |
| 2026-12-29 | P0-2 32-bit/float 无损与 P0-3 WavPack hybrid：FLAC 严格层允许 32-bit；WavPack 严格层允许 32-bit 整数与 32-bit 浮点（`decode_samples_muted` CRC/扩展 CRC 门控，int32/float 标志校验，浮点 NaN/Inf 拒绝，`CodecKind::WavPackFloat`）；APE 格式仅定义到 24-bit，不扩展 32-bit。新增 tracked `pcm32_48k_2ch.flac`/`.wv`、`float32_48k_2ch.wv` 与 `float32_nan_48k_2ch.wv`，及坏夹具/语料、严格层与播放层样本测试（32-bit FLAC/WavPack 与源公式逐样本一致，float WavPack 与源公式一致，NaN 拒绝）；播放 `decode/wavpack.rs` 对 hybrid 首块/任意块明确拒绝（提示需要 `.wvc`）不再播放有损基流，新增回归测试；文档同步 |
| 2026-12-29 | 无损格式补全计划与 P0-1 ALAC：新增 `docs/lossless-format-plan.md`（P0/P1、许可证边界、验收）；新增 `audio_test/alac.rs` 严格只读 ALAC（Symphonia ISO/MP4 demux + 低层 ALAC 解码器，不经播放 `decode::Reader`；16/24-bit 单/双声道、无损采样率白名单、magic cookie/声道/帧数/包时长校验、左对齐 S32 还原整数、无流校验和、FullFile/SeekSpan/quick 顺序解码精确截取）；新增 `ContainerKind::Alac`/`CodecKind::AlacInteger` 并接入 `StrictReader`、报告、job、UI 文案/显示；扫描用 `Mp4File::properties().codec()` 区分 ALAC/AAC（不再只靠 M4A 码率猜无损）。新增 tracked `alac_44k_16b_mono.m4a`、`alac_96k_24b_stereo.m4a`（与源 FLAC/ffmpeg PCM 一致）、坏夹具脚本 6 例与 5 个 fuzz 种子、2 个常规单测与扫描/UI 测试；无生产分类/目标/写入变化 |
| 2026-12-29 | P0-4a 多声道无损（播放布局下混 + 音频测试逐声道）：新增 `core/src/downmix.rs` 按 Symphonia `Channels::Positioned` 的扬声器位置下混到 stereo（FL/FR 直通、FC/RL/RR/SL/SR/RC 各 `1/√2`、LFE1/2 丢弃、无布局/缺 FL/FR 拒绝），不复用 Vorbis 顺序假设；`decode/mod.rs` Symphonia 解码分支对 >2 声道按布局下混，DFF >2 声道明确拒绝，WavPack/APE 多声道改为明确拒绝不再截前两路。`audio_test` FLAC/ALAC/WAV/AIFF 放宽到 1–8 声道并保留逐声道证据（不下混，`downmixed_from_channels` 仅 Opus）；新增 5.1 48k/24b tracked FLAC/WAV/ALAC/AIFF 夹具与坏/语料（wav-9ch 等）、播放首帧下混与音频测试 6 声道逐声道 FullFile/SeekSpan/CUE/quick 测试、APE/WavPack 多声道拒绝测试；UI 报告逐声道说明、动态 `声道 N` 图表按钮（2 声道保留 左/右/叠加）及测试；文档同步 |
| 2026-12-29 | P0-4b WavPack 多声道（set 分组 + `0x0D` channel mask 布局）：播放 `decode/wavpack.rs` 逐 set/逐成员 `decode_member_samples` 解码并交错，解析首成员 `ChannelInfo`，`downmix.rs` 新增 `channels_from_wave_mask`/`downmix_wave_mask_to_stereo` 将 Microsoft WAVE speaker mask 映射到 `Channels::Positioned` 下混 stereo（FL/FR 直通、FC/RL/RR/SL/SR/RC `1/√2`、LFE 丢弃；无 mask、mask 位数不符、越界位置、缺 FL/FR、set 成员规格变化均明确拒绝）；严格层 `audio_test/wavpack.rs` 改为按块标记分组 set，逐成员 `decode_member_samples_muted` CRC 门控并交错源声道，首成员 `0x0D` 校验声道数与 mask，允许无 mask 的逐声道分析，并支持 wavpack 5.x 16/24-bit shifted/large-int32 `0x09` profile（校验 profile 存在/格式，拒绝缺 profile）；新增 tracked `wavpack_51_48k_24b.wv`（5 个 set/6 声道/24-bit/0x0D=0x3F）、fuzz 语料与 bad fixtures（channel-info mismatch/missing、malformed set）、播放首帧下混与跨 set seek、严格层 FullFile/SeekSpan 多 set span/float multichannel/坏 channel-info/9 声道拒绝测试；文档同步 |
| 2026-12-29 | P1 首批：CAF（LPCM/ALAC）+ RF64/BW64/Wave64 播放/扫描/严格层：新增 `decode/wave.rs` 有界解析 RF64/BW64/Wave64（PCM 16/24/32-bit、float32/64、WAVE_FORMAT_EXTENSIBLE 声道掩码下混、帧级 seek），`decode/mod.rs` 对特殊扩展/魔数路由；CAF 播放走 Symphonia CAF，扫描 `scan/track.rs` 解析 CAF desc/data/pakt/info 与 RF64/BW64/W64 头部、扩展白名单及无损识别；音频测试新增 `audio_test/caf.rs` 严格 LPCM（大/小端、整数/浮点、span）与 ALAC（低层解码器、pakt/remainder/尾包裁剪、chan/kuki/info 校验）并接入 `StrictReader`；新增 tracked `caf_lpcm_51_48k_24b.caf`、`caf_alac_96k_24b_stereo.caf`、坏夹具/语料、播放/扫描/严格层测试与文档同步 |
| 2026-12-29 | P1 DSD-in-WavPack：将 `oxideav-wavpack` 0.0.5 升级到 0.0.7（MIT，`oxideav-core` 0.3.0）以复用其 CRC 门控 `0x0E` DSD 块解码。播放 `decode/wavpack.rs` 支持 DSD64–1024 单/双声道（stored/fast/high 模式）：PCM 路径把 MSB-first 1-bit 字节反序后送入共享 `ChannelFilter`（176.4 kHz/24-bit），raw/native/DoP 路径通过 `open_dsd_raw` 输出 MSB-first `DSD_U32_BE` 四字节组（每声道字节数须为 4 倍数），多声道 DSD 明确拒绝，hybrid 仍拒绝；扫描 `probe_dsd` 识别 `.wv` DSD 并写 `codec=DSD`/1-bit 时钟/声道/时长，`scan.rs::is_dsd` 覆盖 DSD `.wv` CUE 防护，`playback.rs` 的 native/DoP 候选支持 `.wv` DSD。严格层 `audio_test/wavpack.rs` 检测 DSD 标志与 `0x0E`/速率/声道 1–2、逐块 CRC、复用 `audio_test/dsd.rs::slice_dsd_bits` 支持非字节对齐 span 与 FullFile/SeekSpan/quick，新增 `CodecKind::WavPackDsd`/`DsdCompression::WavPack`（JSON `wavpack`），报告 `DsdObservation` 仍 `spectral_analysis=false` 且不输出频域证据；UI 显示 `WavPack 无损压缩` 并注明逐块 CRC。新增 tracked 夹具 `dsd64_tone.wv`（多 set/fast）、`dsd64_stored.wv`、`dsd512_stereo.wv`、`dsd64_mc4.wv`（4 声道拒绝），由确定性合成 DSF 经外部 `wavpack` 5.9.0 生成并与 `wvunpack -r` 原始位流哈希核对（外部工具仅作夹具/oracle）；新增坏夹具/语料、播放 PCM/raw/seek 与严格层 span/CRC/速率/模式/声道拒绝/UI 测试。验证：core 719 通过/16 ignored（`audio_test` 61 通过/6 ignored），UI lib 495 通过/2 ignored，lite 15、CLI 14，fmt/clippy `-D warnings`、rustdoc、fuzz `audio_test` check；未跑真实曲库/真实显示环境/release 基准 |
| 2026-12-29 | 在线歌词兼容 Meting 返回形状：`meting.rs` 的 `SearchHit.name`/`artist` 兼容字符串或字符串数组（数组以 ` / ` 拼接，修复 `invalid type: sequence, expected a string` 导致整次搜索失败）；歌词 payload 先请求 `type=lrc`，失败或无可用内容时回退 `type=lyric`，支持 JSON `lrc`/`lyric` 字段、裸 URL 与内联 LRC 文本；`online_lyrics.rs` 在搜索空结果且 API 返回非成功 code 时记录明确错误（如 vkeys `code 500`）以便区分网络/上游问题。新增 2 个单测；core 721 通过/16 ignored，UI lib 495/2 ignored，lite 15、CLI 14，fmt/clippy `-D warnings` 通过 |
| 2026-12-29 | 修复队列结束尾音被截与进度回跳：`player/state.rs::schedule_finish` 不再立即 `clear_clock_force()`；此前在缓冲尚未播完时恢复 48 kHz 会先 `flush()` 丢掉环形缓冲最后几秒，并改变 `stream_rate`，使累计帧数按新采样率换算导致进度瞬间回退（44.1→48 kHz 约 8%，4 分钟曲目约 20 秒），随后直接停止。现在尾音按原采样率播完后在 `Player::state()` 检测 `finished` 时恢复默认时钟/请求采样率；`connect_stream_rate` 同时检查当前与请求采样率，避免刚结束后的速率请求竞态；新增 2 个回归单测。core 723 通过/16 ignored，UI lib 495/2 ignored，fmt/clippy `-D warnings` 通过 |
| 2026-12-29 | 播放器采样率切换同类问题排查：`Player::set_audio_mode(Fixed48)` 不再在当前曲目播放中改写 `requested_rate`，避免解码器仍按原采样率输出时输出流提前重连（切模式仅解除时钟强制，下一首再切 48 kHz）；自动下一首遇到采样率/格式切换（混合采样率 PCM、Linux 原生 DSD 接管、Windows DoP）时新增 `track_needs_stream_switch` 与 `drain_before_switch`，先把上一首环形缓冲及 crossfade 暂存尾音按原采样率播完并响应暂停/停止/切歌等命令，再执行重连；`sync_output_rate` 在已连接到目标速率时跳过重连与 sink 轮询，避免同速率切换误清缓冲。新增 3 个单测覆盖已连接速率、缓冲尾音排空和切换判定；core 726 通过/16 ignored，UI lib 495/2 ignored，fmt/clippy `-D warnings`、Windows 交叉 check 通过 |
| 2026-12-30 | P1 多声道 DSF/DSDIFF：`downmix.rs` 新增按显式有序扬声器位置列表的 `downmix_positions_to_stereo`（校验重复位置与 FL/FR）；`decode/dsd` 按 DSF `channel type` 1–7（mono/stereo/3ch/quad/3.1/5.0/5.1）与 DSDIFF `CHNL` 1–5 声道 ID（SLFT/MLFT、SRGT/MRGT、C、LFE、LS、RS）映射布局，多声道 `DsfReader`/`DffReader` 在 176.4 kHz FIR 后下混 stereo，缺少前左/右、重复/未知/上下文 ID 明确拒绝；raw/native/DoP 直通仍只支持 mono/stereo（`open_raw_with_layout` 拒绝多声道，`native_candidate`/`dop_candidate` 检查声道数，多声道自动走 PCM 下混，`decode/mod.rs` 移除 DSDIFF 多声道拒绝）；严格层 `audio_test/dsd.rs` 校验 DSF channel type/声道数一致与 CHNL 已知且唯一 ID（允许 C000–C999 仅逐声道校验），支持 DSF 1–6 声道、raw DSDIFF 1–8 声道、DST 1–6 声道逐声道位流/span/quick，仍无 DSD 频域推断；扫描写入真实声道数；新增 tracked 确定性合成 `dsd64_51.dsf`/`dsd64_51.dff`（5.1 DSD64，seed 20261230）、坏夹具/语料 `valid_dsd64_51.*` 与 CHNL/channel-type 拒绝用例、播放/扫描/严格层测试；UI 说明改为逐声道校验。验证：core 733 通过/16 ignored（`audio_test` 63 通过/6 ignored），UI lib 495 通过/2 ignored，lite 15、CLI 14，fmt/clippy `-D warnings`、rustdoc、Windows 交叉 check、fuzz `audio_test`/`dsf`/`dff`/`pipeline` check；未跑真实曲库/真实显示环境/release 基准 |
| 2026-12-30 | P1 多声道 DSD-in-WavPack：`decode/wavpack.rs` 允许 >2 声道 DSD set，要求首成员 `0x0D` speaker mask 存在、非空且位置数等于声道数（缺/部分 mask 明确拒绝），逐成员 CRC 门控解码并交错后在 176.4 kHz 滤波后按 mask 下混 stereo；raw/native/DoP `open_dsd_raw` 仍仅 mono/stereo，多声道自动走 PCM 下混；播放 `dsd64_51.wv` 与同源 `dsd64_51.dsf` 下混 PCM 逐样本一致，`dsd64_mc4.wv` 因部分 mask 播放拒绝。严格层 `audio_test/wavpack.rs` 支持 DSD 1–8 声道逐声道位流、逐块 CRC、多 set 分组与精确 FullFile/SeekSpan/quick 位跨度，首成员 `0x0D` 缺失报 `SpecMismatch`，仍无 DSD 频域推断；新增 tracked `dsd64_51.wv`（由 tracked 5.1 `dsd64_51.dsf` 经外部 `wavpack` 5.9.0 生成，仅测试夹具/oracle；测试交叉核对同源 DSF 位流与 PCM），更新 `p3_bad_fixtures.py` 与 fuzz 语料 `valid_dsd64_wavpack_51.wv`/`wv-dsd-multichannel-missing-info.wv`，新增播放/扫描/严格层测试并同步文档。验证：core 735 通过/16 ignored（`audio_test` 64 通过/6 ignored），UI lib 495 通过/2 ignored，lite 15、CLI 14，fmt/clippy `-D warnings`、rustdoc、Windows 交叉 check、fuzz `audio_test`/`dsf`/`dff`/`pipeline` check、third-party check 通过；未跑真实曲库/真实显示环境/release 基准 |
| 2026-12-30 | P1 Wave64 严格只读层：`audio_test/strict.rs` 新增 `ContainerKind::Wave64` 与 `parse_w64`，按 16 字节 RIFF/WAVE/fmt/data GUID、40 字节文件头、24 字节 chunk 头与 8 字节对齐有界解析；校验声明大小/尾随字节、chunk 边界、重复/缺失 fmt/data、数据 block align 与格式标签，复用 WAVE PCM 16/24/32-bit、IEEE float32/64、`WAVE_FORMAT_EXTENSIBLE` 逐声道解码与直接帧级 span/quick；新增合成 PCM16 与 wrapping tracked 5.1 WAV 测试、畸形 Wave64 拒绝测试、UI 容器标签/跳过文案与 `p3_bad_fixtures.py` 有效/坏 W64 用例及 fuzz 语料 `valid_wav64_16b.w64`/`w64-truncated.w64`/`w64-chunk-past-end.w64`/`w64-duplicate-fmt.w64`；文档同步。验证：core 737 通过/16 ignored（`audio_test` 66 通过/6 ignored），UI lib 495 通过/2 ignored，lite 15、CLI 14，fmt/clippy `-D warnings`、rustdoc、Windows 交叉 check、fuzz `audio_test`/`dsf`/`dff`/`pipeline` check、third-party check 通过；未跑真实曲库/真实显示环境/release 基准 |
| 2026-12-30 | P1 有损 CAF 严格只读层：`audio_test/caf.rs` 支持 CAF AAC（有界解析 ESDS/AudioSpecificConfig、对象类型/重复 DSI 校验）、MP3（拒绝意外 kuki）与 Opus（OpusHead/缺省标准布局、48 kHz、声道一致、多声道 Vorbis-surround 下混与 `downmixed_from_channels`），统一校验 pakt priming/remainder/valid 帧关系、变长/定长表与 data 对齐，跨 packet 精确裁剪并在解码后逐包核验原始帧数；`audio_test/lossy.rs` 抽取 CAF packet source 并统一用 `gapless=false` + 严格层裁剪（MP3/AAC/Opus 复用既有底层解码器，不经播放 `decode::Reader`），保留严格顺序 FullFile/SeekSpan/quick。新增 `scripts/audio_test_proto/caf_lossy_fixtures.py` 从 tracked `tone.m4a`/`tone.mp3`/`tone.opus`/`opus_5_1.opus` 生成 `caf_aac_48k_stereo.caf`/`caf_mp3_48k_stereo.caf`/`caf_opus_48k_stereo.caf`/`caf_opus_51_48k.caf`，测试与源严格解码切片逐样本一致，新增非法 CAF lossy 容器/ESDS/pakt/帧数拒绝测试、扫描器 CAF lossy 标签测试与 UI 文案/测试；`p3_bad_fixtures.py` 增至 141 用例并新增 8 个 fuzz 语料种子；文档同步。验证：core 740 通过/16 ignored（`audio_test` 69 通过/6 ignored），UI lib 495 通过/2 ignored，lite 15、CLI 14，fmt/clippy `-D warnings`、rustdoc、Windows 交叉 check、fuzz `audio_test`/`dsf`/`dff`/`pipeline` check、third-party check、cargo deny check 通过；未跑真实曲库/真实显示环境/release 基准 |
| 2026-12-30 | TAK 公开规范/许可证可行性审计：确认官方仅发布非商业 Windows SDK 与 `takStream.pas` 容器源码，无官方音频码流规范，SDK 源码不含编解码算法且许可限制商业使用；FFmpeg TAK 解码器为 LGPL-2.1+ 逆向实现，不符合项目许可证策略。发现 crates.io `tak-rs` 0.1.0（MPL-2.0，仓库 `Shizuku-in/tak-rs`，纯 Rust，无依赖/build.rs/unsafe，含 TAK 1.x/2.x 1–6 声道、8/16/24-bit、seek/恢复/APEv2/CUE）及仓库 `docs/format.md` 非官方格式草案；对 crates.io 0.1.0 解包复核校验和/内容/tag（signed tag `4eba332`），本地测试 41 通过/1 ignored（TAKC interop 需外部运行器），clippy/fmt 通过，源文件 SPDX MPL-2.0，未发现 FFmpeg/LGPL 标识。关键风险：发布版缺 master 后 3 个提交（`fa80e10` 频道滤波器最小长度、`649747a` 格式草案、`5d56aa5` 末帧 14-bit 长度修正），单维护者/新账号/仅 19 次下载，非官方逆向来源有残留法务风险，TAKC 测试夹具来源需确认。结论：无官方规范可独立净室；MPL-2.0 依赖法律上可用但发布版滞后且成熟度不足，暂缓接入，待上游新版+法务确认+TAKC 互操作/fuzz 验证；未接入代码 |
| 2026-12-30 | TTA/Shorten 公开规范、许可证与供应链可行性审计：TTA 官方格式说明公开且允许商用（实现 GPL/LGPL 不使用）；`oxideav-tta` 0.0.6 MIT（Karpelès Lab，85 提交，6730 下载，无 unsafe/build.rs，256 测试通过，发布内容吻合 release `5cde0e2`），支持 TTA1 format 1/2、16–24-bit、1–6 声道，拒绝 8-bit/format=3；清洗室文档 `OxideAV/docs` 不可公开访问，残留在同源 OxideAV 信任链。Shorten 参考实现非商业许可（不使用），公开算法可净室；`oxideav-shorten` 0.0.6 MIT（77 提交，2026-05-18 orphan 重建，2641 下载，无 unsafe/build.rs，516 测试通过，发布吻合 `9267373`），但仅 v2/v3 整数、v1 拒绝、仅 filetype 2/3/5、v3 差异未验证、SHNAMPSK 仅检测不解析 seek；清洗室文档同样不可访问。结论：TTA 可行且建议优先接入；Shorten 条件可行且覆盖有限（是否限定常见 16-bit v2/v3 由用户决定）；未接入代码 |
| 2026-12-30 | `oxideav-shorten 0.0.6` 实际 API/互操作复核（未接入）：确认公开头字段只有 version/filetype/channels/blocksize/maxlpcorder/meanblocks/skipbytes（无采样率/总帧数/校验和），filetype 仅 2=u8、3=s16hl、5=s16lh，v1 解析拒绝、v2/v3 共用布局，`StreamDecoder` 按声道块借用输入、`ShortenStreamingDecoder` 缓冲完整压缩文件，SHNAMPSK 只检测边界不解析 seek。用 FFmpeg n9.1 作独立 oracle 复现 3 个实质互操作缺陷：① `ZERO` 被 crate 解/编为 `mu_chan` 而格式/FFmpeg 语义是全 0（手工 `[DIFF1 1000×4, ZERO]`：FFmpeg `[1000×4,0×4]` vs crate `[1000×4,250×4]`；crate 4096 帧常量 1000 流 FFmpeg 仅前 1024 帧为 1000）；② u8 初始均值 FFmpeg 为 `0x80`、crate 为 0（手工 u8 DIFF0 残差 `[-28,-18,-8,2]`：FFmpeg `[100,110,120,130]` vs crate `[-28,-18,-8,2]`）；③ `H_skipbytes` crate 不写/不跳原始字节（`skipbytes=44` 流 FFmpeg 报 missing verbatim section；置 0 后 WAV 包装 s16lh/s16hl/u8 变化信号可与 FFmpeg 逐样本一致）。另有 u8 8-bit 证据表示、`-q` bitshift 拒绝、无 seek/总帧数等集成约束。结论：暂缓接入，等上游修复并补外部参考夹具后再评估；未引入依赖/代码，仅更新审计文档 |
| 2026-12-30 | P1 TTA 播放/扫描/严格只读层：`oxideav-tta 0.0.6`（MIT，default-features=false）加入 `v1vid-core` 并刷新 lock/第三方通知与依赖表；新增 `decode/tta.rs` 映射 TTA1 文件并逐帧解码 format 1 整数 16–24-bit mono/stereo（format 2 密码/format 3 浮点/8-bit/>2 声道明确拒绝，无声道布局，损坏 seek 表 CRC 仍可线性播放但拒绝随机 seek），`decode/mod.rs` 路由 `.tta`；扫描 `scan/track.rs` 解析可选 ID3v2 前缀、TTA1 头/seek 几何与 ID3v2/APEv2/ID3v1 文本标签、APEv2 封面，扩展名白名单与 `variant` 无损识别覆盖 `.tta`。新增 `audio_test/tta.rs`：自行有界解析 TTA1 头/seek 表并校验 IEEE CRC32、低层 `oxideav-tta::decode_frame` 逐帧解码并校验帧 CRC/样本数/位深范围，支持 1–6 声道逐声道证据、`ContainerKind::Tta`/`CodecKind::TtaInteger`、FullFile 全帧校验与帧对齐 SeekSpan/quick、可选 ID3v2 前缀与尾随 APEv2/ID3v1 边界校验（无全文件校验和）；UI 更新跳过/quick/多声道 TTA 文案并加测试。新增 `scripts/audio_test_proto/tta_fixtures.py` 从固定 LCG 种子经外部 `ffmpeg -c:a tta` 生成 3 个 tracked 夹具（22.05k/16 stereo 两帧、48k/24 mono、48k/16 5.1），测试逐样本对齐并覆盖坏头/坏 seek/坏帧/截断/尾随垃圾/格式 2/3/声道/位深/采样率与标签；`p3_bad_fixtures.py` 增至 150 例并新增 fuzz 语料与 `tta` fuzz 目标，`pipeline` fuzz 路由增加 `.tta`。验证：core 748 通过/16 ignored（`audio_test` 73 通过/6 ignored），UI lib 495 通过/2 ignored，lite 15、CLI 14，fmt/clippy `-D warnings`、rustdoc、Windows GNU 交叉 check、fuzz `tta`/`audio_test`/`pipeline` check、`cargo machete`、third-party check、`cargo deny check` 通过；未跑真实曲库/真实显示环境/release 基准 |

| 2026-12-30 | P1 Shorten 独立驱动（播放/扫描/严格只读层）：按公开 Shorten 格式/算法说明新增不依赖 `oxideav-shorten`/参考实现的 `decode/shn.rs` 独立 v2/v3 整数驱动；支持 `H_filetype` 2=U8、3=S16HL、5=S16LH，mono/stereo，要求领先 `VERBATIM` WAV 或 AIFF/AIFC 头（提取采样率/声明帧数并校验声道/位深/帧对齐，AIFF 缺 8 字节 SSND 子头时按帧跳过编码采样），接受 v2/v3；拒绝 v0/v1、其他 filetype、>2 声道、非零 `H_skipbytes`、有损非零 `BITSHIFT` 与缺失/畸形主机头；实现并验证 DIFF0..3、QLPC（`svar(5)` 系数、energy→order→coeffs→residuals、v2 offset 32、参考 order-0 `mean+1`）、`ZERO`=全 0 采样并参与均值更新、u8 起始均值 128、块轮转/等长、`BLOCKSIZE` 递减、`QUIT`，样本范围检查与 f32 归一化；`ShnReader` 内存映射按位位置逐块解码并支持线性 seek，`decode/mod.rs` 路由 `.shn`。扫描 `scan/track.rs` 解析 SHN 头/主机头/声明时长，读取 ID3v2/APEv2/ID3v1 标签及 APEv2 封面，扩展名白名单与 `variant` 无损识别覆盖 `.shn`。严格层 `audio_test/shn.rs` 直接用低层 `ShnDecoder`/`FileBitReader`（不经播放 `decode::Reader`），有界命令/verbatim/资源上限，U8 证据居中 `s-128`，`FullFile` 解码到 QUIT 并核对声明帧数，`SeekSpan`/quick 从头顺序解码到区间末（无 seek 表/无流校验和），新增 `ContainerKind::Shn`/`CodecKind::ShnInteger`。新增 `scripts/audio_test_proto/shn_fixtures.py` 固定 LCG 种子独立生成 4 个 tracked 夹具（`shn_44k_16b_stereo.shn`、`shn_48k_16b_mono_qlpc.shn`、`shn_22k_8b_mono.shn`、`shn_44k_16b_aiff_mono.shn`），测试重建样本逐样本对齐并覆盖 DIFF/QLPC/order-0/ZERO/u8/AIFF skip/坏头/版本/类型/声道/命令/截断/有损/skipbytes/主机头/span/quick/播放 seek/扫描标签；开发期以本机 FFmpeg n9.1 作为独立 oracle 解码 4 个夹具全部逐样本一致（FFmpeg 仅测试 oracle，已知其旧 order-0 QLPC 与参考语义不同）。`p3_bad_fixtures.py` 增至 161 例并新增 SHN valid/bad 语料，新增 `shn` fuzz 目标与 `pipeline` 的 `.shn` 路由；UI 更新 SHN 跳过/quick/规格文案与测试；文档同步。验证：core 756 通过/16 ignored（`audio_test` 75 通过/6 ignored），UI lib 495 通过/2 ignored（含 headless/integration），lite 15、CLI 14，fmt/clippy `-D warnings`、rustdoc、Windows GNU 交叉 check、fuzz `shn`/`audio_test`/`pipeline`/all-targets check、`cargo machete`、third-party check、`cargo deny check` 通过；未跑真实曲库/真实显示环境/release 基准 |
| 2026-12-30 | 性能采样与 `pactl` 子进程风暴修复：先落盘 `docs/perf-audit-2026-12-30.md`（cargo-perf 0.6.0 静态结果仅噪声/误报；`perf record` 68.14s/27862 样本，确认 `player.state` 500ms 轮询在 `bitperfect` 下每次触发 `HardwareVolume::read()`→`pactl list sinks`，68s 内 199 个 pactl 进程占 10.6% 样本；另记录 DSD filter 6.7%、PipeWire audioconvert 重采样 4.3%、启动扫描 15.6%、UI/封面等热点）；修复 `Player::state()` 改为只读 `PlayerState` 缓存（`cached_volume_control`），新增 `apply_hardware_volume_state`/`Player::refresh_hardware_state`/`Shared::refresh_hardware_state`，只在进入 bitperfect、reconnect_output、默认输出变化/native DSD 结束（`Shared::refresh_output`）、mixer 安装和硬件音量写入时刷新一次；`NativeAudioGuard` 统一持有 `Shared`；补充缓存三态/回退单测；同步引擎/功能/AGENTS 文档。验证：core 758 通过/16 ignored、UI lib 495 通过/2 ignored、fmt/clippy `-D warnings`、rustdoc、Windows 交叉 check 通过；未跑真实曲库写入/真实显示环境/release 基准 |
| 2026-12-30 | DSD 滤波性能优化：`decode/dsd/filter.rs` 将 4 阶 CIC 的整组 `factor` 位（8/16/32）改为 `push_group` 仿射展开 + 按字节预计算 `B0..B3` 表（4/8/16 KiB），保留逐 bit `push` 作为 phase 未对齐/尾字节回退；`Stage` 固定 ×2 抽取改为 `skip_next` 布尔相位，`ChannelFilter::decimate` 增加单 stage 快路径并缓存 `decimation`。新增随机字节 512 组逐 bit 等价测试（积分器/comb/phase/输出 bits）及跨块边界/尾字节一致性测试；`decode::dsd::` 全过。测试 profile `dsd_realtime_factor` 单声道 1s：DSD512 约 22 ms→11–13 ms，DSD64 约 7 ms→5–6 ms（短测有波动）；perf 显示剩余主要开销为 255-tap `dot_avx2`。验证：core 760 通过/16 ignored，fmt/clippy `-D warnings`、Windows 交叉 check 通过；未跑 release 基准/真实曲库 |
| 2026-12-30 | 歌词多语言分组与翻译鲁棒合并：新增 `lyrics/translation.rs`（`LyricLanguage` 脚本检测、`LyricTranslation`/来源、`DEFAULT_TRANSLATION_PREFERENCE`、`translation_text` 选择助手、`parse_translation_rows`、按顺序+500ms 容差 DP/贪心对齐）；`parse_lrc` 将同时间戳连续行归组（优先增强 LRC 词时间行，否则首个非空行），其余行作为译文（支持中英日三语多条），消除 0 时长覆盖；`LyricLine` 新增 `translations`/`language` 并保留旧 `translation` 兼容旧缓存；`load_for_track` 支持 `.zh/.en/.ja/.ko/.trans/.tlyric` 等语言 sidecar 合并、无主轨单语言文件与旧编码解码；在线 `trans` 改用同一对齐合并；主窗口/歌词浮层/lite 改用 `translation_text`；舞台 `TextBind` 新增 `translation` 并更新场景文档。新增同时间戳分组/词时间优先/三语/去重/偏移与重复副歌对齐/跳过 `//`/翻译轨 offset/语言检测/首选语言跳过原文/多语言 sidecar/单语言 sidecar 测试；core 772 通过/16 ignored，UI lib 495 通过/2 ignored，lite 15 通过；fmt/clippy `-D warnings`/rustdoc/Windows 交叉 check 已验；未跑真实曲库/release 基准 |
| 2026-12-30 | 歌词 TTML/AMLL 多语言与内嵌多 USLT：新增 `lyrics/ttml.rs`（roxmltree 0.20，已存在于依赖图；支持 `tt` 根校验、有界大小、`hh:mm:ss.mmm`/`mm:ss.mmm`/`ms/s/m/h` 时间、`begin/end/dur`、定时 span 词级时间写入 `words`、`ttm:role="x-translation"` 内联翻译 + `xml:lang`、独立翻译 `<p>` 对齐、跳过 `x-bg`/`x-roman`、剥离 XML 缩进空白并对齐 CJK/Latin 空格）；新增 `lyrics/embedded.rs`（lofty `get_items` 读取多 `USLT` 帧 `lang`+`description` 及 Vorbis/MP4 `Lyrics`/`UnsyncLyrics`，`language` 标签/描述选择主轨，其余按顺序+500ms 容差合并为翻译，支持嵌入 TTML 自动识别）；`load_for_track` 支持 `.ttml` 优先于 `.lrc`、`.ttml` 语言 sidecar 合并、TTML 内容自动识别；翻译偏好改为 `system_translation_preference()`（sys-locale，系统语言优先，再 zh→en→ja→ko），主窗口/浮层/lite 接入；新增 `ttml` fuzz 目标与语料；补充 TTML 词时间/翻译/独立翻译 p/时间解析/畸形拒绝、多 USLT（含真实 MP3 标签写入回读）、TTML sidecar、系统 locale 偏好测试；core 781 通过/16 ignored，UI lib 495 通过/2 ignored，lite 15 通过；fmt/clippy `-D warnings`/rustdoc/Windows 交叉 check、third-party check、fuzz `ttml` check、cargo machete、cargo deny check 均通过；未跑真实曲库/release 基准 |
| 2026-12-30 | 在线歌词新增 AMLL Hub TTML 回退源：`core/src/amll.rs` 通过公共只读 `/v1/lyrics/search`（`musicName` + 可选 `artistName`，0 结果时退回仅 `musicName`；`pageSize=10`）与 `/v1/lyrics/get?id=`（10s 超时，解析 `data.lyrics`/`data.format`），按标题+歌手 → 标题+专辑 → 仅标题归一化匹配，TTML 走 `parse_ttml`（词级时间 + `x-translation` 多语言行），非 TTML 文本回退 `parse_lrc`；`lyrics_lookup` 顺序改为 vkeys → AMLL Hub → 可选 Meting，沿用 `OnlineLyric` 与磁盘缓存。用真实公共接口手工验证 2 首 TTML（晴天 62 行/494 词、吉祥话 96 行/848 词/2 条翻译）解析成功；新增 5 个单元测试（匹配优先级/退避拒绝/响应解析/错误响应），core 786 通过/16 ignored；fmt/clippy `-D warnings`/rustdoc/Windows 交叉 check/third-party check/fuzz `ttml` check/cargo machete/cargo deny check 已验；未跑真实曲库/release 基准 |
| 2026-12-31 | AMLL 在线源优先走公开仓库直链：`core/src/amll.rs` 解析搜索结果的 `ncmMusicIds`/`qqMusicIds`/`appleMusicIds`/`spotifyIds`，按 NCM → QQ → Apple(`am-lyrics`) → Spotify 顺序校验 ID（仅字母数字/`-`/`_`，限长 128）后请求 `raw.githubusercontent.com/amll-dev/amll-ttml-db/refs/heads/main/{platform-folder}/{id}.ttml`，404/解析失败继续下一候选，网络错误或全部未命中回退 Hub `/v1/lyrics/get`；TTML/LRC 文本解析共用 `parse_online_text`，保留匹配元数据与缓存逻辑。新增 2 单元测试（平台顺序/非法 ID 跳过、平台 ID 反序列化与 TTML/LRC 文本解析），core 788 通过/16 ignored；fmt/clippy `-D warnings`/rustdoc/Windows 交叉 check/third-party/fuzz/machete/deny 已验；未跑真实曲库/release 基准 |
| 2026-12-31 | 落地本地歌词补全预案文档：新增 `docs/local-lyrics-fixup-plan.md`，明确工具页「本地歌词补全」作为离线预案（外部命令 `lyrics-lrc-rs`，默认 PATH 调用，已有本机编译命令；不把 `realtime-lyrics-core` 作为默认 Cargo 依赖、不捆绑模型/OpenVINO）；规划只读盘点（跳过 CUE 虚拟分轨/已知纯音乐/已有本地歌词）、常驻 `serve` JSONL worker（`write:false`）、`data_dir/lyrics-local/<hash>.json` 本地缓存与 `lyrics_lookup` 优先级（sidecar/embedded > 本地生成 > 在线缓存 > 在线）、operation gate/停止播放/取消/旧 job 保护、IPC/CLI/UI、fake worker 测试与阶段 1-4 拆分，以及模型许可/质量/资源风险；更新 AGENTS 文档索引与 feature-status；仅文档变更，未实现代码 |
| 2026-12-31 | 本地歌词补全预案文档补充人声分类门禁：`docs/local-lyrics-fixup-plan.md` §3.2 明确只处理 `VocalClass::Vocal`（读 `track_vocal`/`Db::vocal_class`，活动专辑引用继承 keeper 判决）；`Instrumental` 与 `Unknown`/无记录跳过且不自动代跑分类；`inventory` 带分类列、`start` 服务端复核、worker 逐首请求前复核，任务中改判后跳过（`skipped_not_vocal`/`classification_changed`），不写 `track_vocal`；分类只限制生成入口，已有 sidecar/内嵌/本地生成/在线缓存歌词显示规则不变；补充对应单元/任务测试与风险条目；仅文档变更 |
