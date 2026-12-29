# 功能一览

[English](Features) | **中文**

v1vid 围绕本地曲库和音频质量设计。本页是面向用户的概览；完整已验证行为和已知限制请查看 [docs/feature-status.md](https://github.com/swordreforge/v1vid-player/blob/main/docs/feature-status.md)。主窗口、壁纸模式、均衡、舞台和 lite 的实际截图见[截图](Screenshots-zh)。

## 曲库与格式

- 本地 SQLite 曲库，支持扫描目录、搜索和歌单。
- **支持格式**：MP3、FLAC、Opus、AAC-LC / HE-AAC / xHE-AAC（M4A）、WavPack（含 DSD）、Monkey's Audio（APE）、WAV/AIFF、DSF/DSDIFF（含 DST 压缩的 DSDIFF）以及 CUE 虚拟音轨。
- **CUE**：单 `FILE` 且包含两首以上音轨的 cue 会展开为虚拟音轨（`path#cueN`），标签来自 cue 表；多 `FILE` 的 "tracks+.cue" 仍按独立文件处理。
- **封面**：提取内嵌图片，包括 WavPack / APE / MP3 中的 APEv2 `Cover Art (Front)`。同目录封面回退默认关闭，可通过 `strict_covers` 开启。
- **音质变体**：同一逻辑歌曲的不同文件（如 FLAC + MP3）仍保留为独立曲目行，但在队列和歌单中折叠为一条并优先选择更高质量文件。手动选择只在当前 UI 会话内保留。
- **歌单**：保存在 SQLite；每首歌在歌单中最多出现一次，缺失路径会保留，`我的喜欢` 只初始化一次。

## 音频

- **PipeWire 输出**：f32 立体声流（`node.name=v1vid`）。
- **三种输出质量**：
  - `fixed48` — 全部重采样到 48 kHz。
  - `follow` — 流和 PipeWire 图跟随曲目原始采样率。
  - `bitperfect` — `follow` 并旁路软件音量、EQ、空间处理、等响补偿、ReplayGain 和交叉淡化；音量交给 DAC 硬件混音器。
- **原生 DSD**：可选的 PipeWire 直通，支持带 DSD 格式的 sink，并带恢复日志（`native-dsd-restore.json`）。`dsd_max` 限制可接受码率（默认 DSD256）；超过上限的文件默认走 PCM，除非开启可选的转换版路径。原生 DSD 会旁路软件 DSP。
- **Windows DSD**：通过 DoP 支持 DSD64/DSD128；更高码率回退 PCM。
- **无缝播放与线性交叉淡化**（0 / 2 s / 5 s 预设，或 `ctl crossfade` 任意毫秒）。
- **ReplayGain 与 EBU R128**：支持标签 ReplayGain 和后台响度分析（`ctl analyze`），提供 track/album 模式和可配置目标响度。
- **音量相关等响补偿**：低音量下按 ISO 226:2003 思路提升低频和高频，可调整强度。
- **输出路由与热插拔**：选择 PipeWire sink、记住首选输出、在合适时切回首选；当前输出消失时暂停并提示。切换输出会修改系统默认 sink。

## 均衡与空间处理

- **16 段参数均衡**：峰值、低/高搁架、低/高通、带通、陷波、全通；支持前级增益、软限幅、AutoEQ 文本导入、命名预设、32 步撤销/重做、A/B 对比和响应曲线。
- **动态段**：每段可选电平相关 Cut/Boost，带阈值、比率、启动/释放、范围和检测 Q。
- **空间处理**（默认关闭，仅 PCM）：
  - L/R 或 M/S 静态声道均衡（每侧最多 16 段）
  - 2×2 矩阵预设
  - 宽度 / 平衡、IIR 低频单声道
  - crossfeed 预设和自定义 crossfeed
  - **FIR 房间校正**：支持 WAV/AIFF/AIFF-C 脉冲响应（支持真立体声 4 声道，带干湿比/前级/预延迟/归一化）
  - **静态 SOFA HRTF 双耳**：内置 MIT KEMAR Normal/Large 与 Meta SS2 A/B，也支持自定义 `.sofa`
  - 命名空间预设，并可由 EQ 预设绑定

## 歌词

- 同目录 LRC 同步歌词，支持编码检测（UTF-8、UTF-16、GBK/GB18030 等）。
- 找不到本地歌词时通过 `api.vkeys.cn` 在线查找，并缓存到本地。
- 播放页有同步歌词面板，Linux/Wayland 下有透明桌面歌词浮层。
- 浮层可放在 `overlay` 或 `background` 层（`ctl lyrics overlay|background`）。
- 当前限制：尚未实现内嵌 USLT/SYLT 标签，也不支持 QRC/YRC/KRC/TTML 格式。

## 界面

- **封面墙** — 加权排版的专辑墙，专辑/艺术家分组切换，悬停聚焦/压暗，可选着色或双色处理，搜索和专辑详情页。
- **播放页** — 封面、曲目信息、加入歌单按钮、滚动同步歌词，以及跟随封面的配色。
- **队列与歌单抽屉** — 实时队列、跳转、歌单、保存当前队列、新建/删除歌单、添加/移除当前曲目。
- **主题与水印** — `<data>/themes/` 下的 JSON 主题，支持封面/主题/桌面配色来源，可配置文字或图片水印及分组/平铺。
- **字体与文字缩放** — 从系统字体（`fc-list`）选择字体，设置文字缩放（90 / 100 / 115%）。
- **歌词舞台** — 场景驱动的视觉背景，可编辑图层、文本/token 绑定和 Shadertoy 兼容 GLSL 背景（见 `docs/lyrics-stage.md` 与 `docs/scene-fields.md`）。
- **壁纸模式** — Linux 下为 layer-shell 底层表面（可在 niri 使用），Windows 下为实验性的 `WorkerW` 宿主。
- **LETECIEL DAC 页面** — 检测到支持的 DAC 时显示 USB 身份、固件、采样率、滤波器、输出、DAC class、HVC、LED、厂商音量和平衡。

## `v1vid-lite`

基于 `taut` 1.0 的纯 CPU 伴随程序，面向旧机器/低功耗设备：

- 一个扁平窗口，包含曲库 / 队列 / 歌单 / 歌词标签页。
- 可搜索的虚拟化曲库、队列跳转、歌单管理和点击歌词跳转。
- 不包含歌词舞台、壁纸层和桌面歌词浮层。
- 冷启动时如果 daemon 未运行，会自己启动它。

