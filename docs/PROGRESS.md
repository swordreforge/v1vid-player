# v1vid 进度追踪

最后更新：2026-11-11

- 当前分支：`main`（项目内独立 git 仓库，无 remote）
- 当前阶段：Phase 0 垂直切片可用；播放闭环、gapless/交叉淡化、f32+rubato DSP、ID3/封面、封面取色主题、Opus/AAC/xHE-AAC、DSF/DSD256、可选 native DSD、EQ、ReplayGain/EBU R128、crossfeed 已接入
- 基线提交：`9433744`（Phase 0: Rust music player with gapless/crossfade playback）
- 当前 HEAD：`04a22a9`（xHE-AAC + 列表点击播放；实际以 `git log -1` 为准）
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
  v1vid-core/   配置、SQLite 曲库、扫描/标签/封面、LRC、Symphonia/Opus/AAC/DSF 解码、EQ/R128/ReplayGain/crossfeed、PipeWire 输出、IPC、supervisor
  v1vid-ui/     iced 主窗口 + iced_exwlshell 悬浮歌词
  v1vid/        单二进制的 daemon / ui / lyrics / ctl / all 角色
```

关键依赖（已实测可编译）：

- `iced 0.14.0`
- `iced_exwlshell 0.21.4`（不要用 `iced_layershell 0.19.1`，其 `iced_exdevtools` 与新版 `winit-core` 不兼容）
- `symphonia 0.6`
- `rusty-opus 1.0.2`（纯 Rust Opus 解码）
- `fdk-aac-rs 0.1`（纯 Rust FDK-AAC 移植；AAC-LC/HE-AAC/xHE-AAC，需遵守上游许可证/专利条款）
- `rubato 0.16.2`（流式 sinc 重采样）
- `alsa 0.9.1`（native DSD 的硬件音量 mixer）
- `nusb 0.2`（LETECIEL USB DAC 只读状态查询；纯 Rust）
- `lofty 0.24`
- `id3 1.17.3`（DSF 的 ID3v2 标签）
- `pipewire 0.10.1`
- `rtrb 0.4`
- `ksni 0.3`
- `ureq 3.5`（在线歌词 HTTP；rustls，纯 Rust）

## 3. 已完成

### 3.1 曲库与标签

- 默认曲库：`~/音乐`；如果 `config.json` 显式写了 `music_roots`，以配置为准
- 扫描：按扩展名识别 mp3/flac/m4a/mp4/aac/ogg/oga/opus/dsf/wav/aif/aiff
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

- Symphonia/Opus 解码 → 双声道 f32 → rubato 流式重采样到 48 kHz → f32 rtrb 环形缓冲 → PipeWire F32LE
- PipeWire 节点保持 always-process，避免空闲挂起导致 flush 竞态
- 播放 / 暂停 / 继续 / 停止 / 音量
- seek（Symphonia `SeekMode::Accurate`）
- 队列、上一首/下一首、队列计数
- 循环：off / all / one
- 进度滑块：拖动时本地预览，释放才提交 seek

### 3.4 扫描、标签容错与 WavPack

- 扫描只做 upsert，从不删除；现在每轮扫描结束会清理磁盘上已不存在的记录，并把数量写进 `ScanReport.removed`
- 清理范围严格限制在“本次实际遍历且根目录存在”的路径下；根目录缺失（移动盘未挂载）时跳过，不会误删整盘记录
- MP3 标签容错：部分 ID3v2.4 文件带非法 UTF-16 帧（奇数长度），`lofty::read_from_path` 会整体报 `TextDecode` 失败；现在先退回 `ParseOptions::read_tags(false)` 只读音频属性，再用 `id3` 单独读标签补回标题/艺术家/专辑等
- 实测该修复把音乐库从 12 首恢复到 383/384 首，扫描错误从 373 降到 0
- WavPack（`.wv`）不支持：Symphonia 无解码器，扫描白名单也不含 `wv`；需要先用 `ffmpeg -i in.wv -c:a flac out.flac` 转换

### 3.5 Opus、AAC 与 DSF/DSD

- AAC/M4A：Symphonia 做 MP4 demux，`fdk-aac-rs` 解码；支持 AAC-LC / HE-AAC / xHE-AAC/USAC（`mp4a.40.42`），seek 后重建解码器
- AAC 输出采样率/声道以 FDK `stream_info` 为准；MP4 容器里的声道数偶有占位值（例如 32），不能直接使用
- Opus：Symphonia 做 Ogg demux，`rusty-opus` 解码；48 kHz 输出，处理 Ogg `trim_start/trim_end`，seek 后重建解码器
- DSF：自己解析 `DSD `/`fmt `/`data` 容器头，支持 DSD64/128/256、单/双声道、LSB-first、block size
- DSF 元数据：读取 header 的 metadata pointer，用 `id3` 解析 ID3v2；标题/艺术家/专辑/音轨/年份/流派/封面
- DSD → PCM：多级 FIR（191 taps + 127 taps，Kaiser 窗）低通/抽取到 176.4 kHz，再线性重采样到 48 kHz
- DSD256 在 release 下单核约 33%；`v1vid-core` 在 dev profile 也开 `opt-level = 3`，避免默认 debug 播放欠载
- native DSD（可选）：`dsd_mode = auto|pcm|native`，默认 `auto`
  - auto 检测 PipeWire sink 的 DSD EnumFormat，失败自动回退 FIR→PCM
  - native 播放前断开 PCM stream，切 card 到 Pro Audio，把 sink/stream 两端 adapter 设为 `PortConfig=passthrough`
  - 创建 `v1vid-dsd` DSD_U32_BE 流并手动 link 到 sink DSD 端口；DSF 块做 LSB→MSB bit-reverse + 4 字节/声道交错
  - 播完/停止后恢复原 card profile 和默认 sink，PCM stream 自动重连
  - native 是独占模式：无 PCM 混音、无交叉淡化、软件音量不生效
  - native 激活时 UI 额外显示「DSD 硬件音量」滑条，直接控制 card 的 ALSA `PCM`/`Master` mixer；`ctl hwvolume <0..1>` 等价；没有 mixer 时显示不可用，改用 DAC 旋钮
  - 硬件音量 0 会关闭 mixer 的 playback switch（真正 mute）；若 card 没有 pswitch，则只能到最小 dB（MAGIVANT 为 −63.5 dB）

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

### 3.7 歌词与 UI

- LRC sidecar 解析，支持基础 LRC 和增强 LRC
- 中文编码探测：UTF-8 / UTF-16 / GBK / GB18030，含中文优先启发式
- 在线歌词：本地 sidecar → 内嵌标签 → `api.vkeys.cn`（搜索 + 歌词）
  - 搜索按 `title + artist` 查询，匹配优先级为 标题+歌手 → 标题+专辑 → 仅标题
  - 标题规范化后双向包含，兼容从文件名派生的标题（如 `Mili - world.execute (me) ;_20k`）
  - 反向包含要求标题至少 4 个字符，避免短标题误配
  - 结果缓存到 `~/.cache/v1vid/lyrics/{hash}.json`，二次播放不再请求
  - 翻译轨（`trans`）按起始时间合并到对应行
- 浮动歌词层可在 `overlay` 与 `background` 之间切换：`ctl lyrics overlay|background` 或托盘「歌词层级」；配置项 `lyrics_layer`
  - 切换通过 `frontend.set` 的 `restart_lyrics` 递增 `lyrics_generation`，supervisor 检测到变化后 kill 再拉起 lyrics 进程
  - 早期用「关/开 + sleep」的做法会因间隔小于 supervisor 的 500ms 轮询而失效，已废弃
- `ctl lyric` 获取当前歌词
- iced 主窗口：搜索、曲库列表、正在播放、封面、歌词、进度条、播放控制
- 点击列表行即选择并播放；外部 `ctl` 切歌后，500ms 轮询会回写列表选中项
- 控制行提供 EQ / ReplayGain / crossfeed 开关；PCM 音量与 native DSD 硬件音量分开显示
- 顶部「播放 / 设备」简洁标签页；设备页展示 LETECIEL 小尾巴的 USB 身份、固件、采样率、filter、output、DAC class、HVC、LED、厂商音量（只读）/balance（可写）
- 设备页通过 `nusb` 走厂商控制帧 `C1 A7 <cmd> ... checksum`（0xA0–0xA4 查询）；无 udev 权限时仍显示 USB 身份并提示 `USB 权限受限`
- 硬件设置写入 filter/output/DAC class/HVC/LED：仅在播放状态为 stopped 时允许，写后立即回读；厂商数字音量暂不写入，避免与 ALSA/DSD 音量条冲突
- 左右平衡：UI 单滑条范围 ±200，映射到左右衰减 0..200；`d0=left`、`d1=right`（参考脚本的 L/R 注释是反的），写后回读；仅 stopped 状态允许
- `depop` 命令实测写入后回读不变（固件 3.0.0 未生效），已从状态和设置界面移除
- `docs/70-leteciel-dac.rules` 提供 `TAG+="uaccess"` 规则，安装后普通会话即可读取厂商状态
- `packaging/v1vid.desktop` + `assets/v1vid-icon.png`（从 `cK.png` 截取上方方形区域并缩放到 512×512）；Noctalia 启动器只认系统安装，README 已把系统级 `/usr/local` 安装列为主路径
- 浮动歌词底部锚定、透明、点击穿透
- ksni 托盘只注册菜单；supervisor 按 state 拉起/关闭 `ui`/`lyrics`，不会后台拉起 `ctl`
- `ctl quit` 干净退出

### 3.8 DSP 与响度

- ReplayGain：优先 `REPLAYGAIN_TRACK/ALBUM_GAIN/PEAK` 标签；无标签时回退到 EBU R128 扫描值；在 PCM 进 ring 前应用，peak 限制正增益
- EBU R128：BS.1770 K-weighting、400ms/100ms 门限；后台 `ctl analyze` 扫描，按专辑 tag 合并 400ms block 得到 `album_lufs`，target 可配 −18/−23 LUFS
- EQ：10 段 RBJ peaking、preamp、−1 dBFS 软限幅；支持 AutoEQ `ParametricEQ.txt` 导入；内置 Leteciel MIRA (JM-1) preset，默认关闭
- Crossfeed：简化延迟/低通/对侧衰减，off/weak/strong；与 EQ 同在 RT 回调、音量之前
- 软件 DSP 只作用于 PCM 路径；native DSD 旁路软件 EQ/ReplayGain/crossfeed（硬件滤波仍有效）

## 4. 常用命令

```bash
cargo build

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
./target/debug/v1vid ctl eq on        # on / off / import <file>
./target/debug/v1vid ctl replaygain track   # off / track / album
./target/debug/v1vid ctl replaygain target -18
./target/debug/v1vid ctl analyze      # status / force
./target/debug/v1vid ctl hwvolume 0.6  # native DSD 硬件音量
./target/debug/v1vid ctl dac            # 小尾巴状态
./target/debug/v1vid ctl dac set filter 4  # 停止播放后写 hardware setting
./target/debug/v1vid ctl dac balance 0 5   # 左/右衰减 0..200
./target/debug/v1vid ctl lyric
./target/debug/v1vid ctl lyrics background  # overlay / background
./target/debug/v1vid ctl ui on
./target/debug/v1vid ctl quit
```

配置与数据：

- `~/.local/share/v1vid/config.json`：曲库根目录、音量、DSD/EQ/ReplayGain/crossfeed 模式与 target
- `~/.local/share/v1vid/library.db`：SQLite 曲库
- `~/.local/share/v1vid/state.json`：ui/lyrics 期望状态
- `~/.cache/v1vid/lyrics/`：歌词缓存
- `~/.cache/v1vid/covers/`：内嵌封面提取缓存
- `$XDG_RUNTIME_DIR/v1vid/control.sock`：本地 IPC

## 5. 验证状态

自动检查：

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets
cargo test -p v1vid-core
cargo build
```

当前结果：

- `cargo test -p v1vid-core`：32 个测试通过
  - LRC 基础/增强解析、GBK 编码识别
  - 交叉淡化混合、队列前进/循环
  - 默认曲库为 `~/音乐`、同目录封面/通用图片回退
  - DSD 低通 DC 增益、DSD64/128/256 抽取、DSF raw bit-reverse/交错
  - rubato 44.1k→48k、48k 直通
  - EQ biquad/参数解析/preamp/软限幅
  - ReplayGain 标签解析、tag/scanned fallback、peak 限制
  - R128 K-weighting/gating、单声道/立体声、专辑分组
  - crossfeed off/weak/strong 与低通混合
- `v1vid-ui`：2 个调色测试（纯色封面取色、HSL 往返）
- clippy 无警告，build 通过

手工验证：

- 两首测试曲 gapless：第一首 6s 播完才切第二首，末尾缓冲播完才 stopped
- 3s 交叉淡化：约 3.4s 切入第二首，总长从 10s 缩短到约 7s
- 录制输出频谱：440Hz 淡出与 660Hz 淡入重叠，过渡区无静音
- 内嵌封面 MP3：提取到缓存并在 UI 显示；同目录封面回退也验证通过
- Opus：实际 `.opus` 文件扫描、播放、seek（120s）正常
- xHE-AAC：实际 `mp4a.40.42` M4A（exhale 编码）通过 Symphonia MP4 demux + `fdk-aac-rs` 解码播放正常；AAC-LC/HE-AAC 走同一 FDK 路径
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
- 封面取色主题：带封面曲目切歌后 UI 自动变色；无封面回退 Dark；播放面板/列表使用深色封面色底
- DSP 基础：44.1k 单声道测试曲经 rubato 到 48k，PipeWire 流为 F32LE 48k 2ch，录音电平正常
- EQ：10 段 RBJ peaking + preamp + −1 dBFS 软限幅；`ctl eq on/off/import`、config 持久化、native DSD 旁路；用 Leteciel MIRA L/R 平均 + JM-1 target 生成内置 preset
- ReplayGain：读取 `REPLAYGAIN_TRACK/ALBUM_GAIN/PEAK` 标签，写入 DB，`ctl replaygain off/track/album`，播放前应用并做 peak 限制；metaflac 标签测试通过
- EBU R128：后台 `ctl analyze [force|status]` 用 BS.1770 K-weighting + 400ms/100ms 门限扫描，写入 `lufs/lufs_peak`；按专辑 tag 合并 block 得到 `album_lufs`；单声道/双声道分别与 ffmpeg −21.6/−21.8 LUFS 对齐
- Crossfeed：简化延迟 + 低通 + 对侧衰减，off/weak/strong，UI/CLI/config，native DSD 旁路
- UI：release 下点击列表行立即切歌播放；外部 `ctl play` 后列表选中项在下一轮 poll 同步
- AAC 容器声道占位值：xHE-AAC M4A 的 `channels` 元数据显示 32，但 FDK `stream_info` 输出 1 声道，播放按实际值处理

## 6. 已知限制

- 交叉淡化起点依赖曲目 duration 元数据；VBR/异常元数据可能让淡化提前或缩短
- 手动上一首/下一首是立即 flush，不是交叉淡化
- 封面缓存不会自动清理；取色只在内存计算，没有磁盘缓存/手动强调色覆盖
- PCM 重采样已换 rubato；DSD→PCM 路径的最后一级仍是线性 176.4→48k
- 扫描会在每轮结束时清理失效记录，但没有增量 mtime 优化，每轮仍全量读取标签
- 失效清理以 `Path::exists()` 为准；若把音乐根目录临时改名或卸载后又扫描，未挂载期间不会被误删，但挂载点被替换成空目录时会删除该路径下记录
- 搜索是 `LIKE`，未做 FTS5 / 拼音
- 歌词本地只有 LRC / 内嵌标签；在线来源只有 vkeys（QQ 音乐），未接网易云/酷狗/AMLL TTML；逐字 `yrc` 已能取到但暂未渲染
- Opus/DSF/AAC（含 xHE-AAC）已原生支持；APE/WMA/WavPack（`.wv`）未支持，WavPack 需先用 ffmpeg 转 FLAC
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
- EQ 仅作用于 PCM 路径；native DSD 自动旁路。UI 目前只有开关，逐段编辑和 preset 选择器未做，导入用 `ctl eq import`
- ReplayGain 优先标签；无标签时需先跑 `ctl analyze`。album LUFS 用每轨 400ms block 合并，跨轨边界的窗口是近似值；分析仍逐文件串行
- AAC 的 MP4 容器声道元数据可能不准（xHE-AAC 常见），播放以 FDK `stream_info` 为准；AAC seek/gapless 尚未做专门回归
- UI 列表点击现在会直接播放；若只想选择不播放，暂时没有单独的“仅选中”手势

## 7. 下一步候选

1. 歌词格式：TTML/QRC 逐字、翻译、内嵌歌词
2. 音质：R128 LRA/True Peak；EQ 逐段编辑/preset 选择器；DSD→PCM 最终重采样可换 rubato
3. 曲库体验：FTS5/拼音搜索、增量扫描、删除失效记录；AAC seek/gapless 回归
4. 系统集成：MPRIS、媒体键、托盘菜单完善
5. 可选：独占 ALSA 的 native DSD/DoP 输出（与 PipeWire 互斥）

## 8. 变更记录

| 日期 | 内容 |
| --- | --- |
| 2026-11-11 | Phase 0 骨架、曲库扫描、播放、seek/队列/循环、UI、悬浮歌词、托盘 |
| 2026-11-11 | gapless 连续环形缓冲、线性交叉淡化、边界切换/末尾停止修正 |
| 2026-11-11 | 默认曲库改 `~/音乐`；ID3/FLAC 内嵌封面提取、同目录封面回退、DB 迁移、UI 显示 |
| 2026-11-11 | 原生 Opus（rusty-opus）与 DSF/DSD64/128/256（多级 FIR 转 PCM）、DSF ID3/封面 |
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
| 2026-11-13 | 在线歌词（vkeys 搜索+歌词、标题匹配、本地缓存、翻译合并）；歌词层 overlay/background 切换 |
| 2026-11-13 | 托盘增加「歌词层级」单选；`restart_lyrics` + `lyrics_generation` 让 supervisor 真正重建歌词 surface |
| 2026-11-11 | 增加本进度文档 |
