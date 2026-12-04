# Linux 本地音乐播放器（for Wayland）技术调研

> 目标：本地自用、Wayland 原生、优先 C++/Rust（Go 可接受，不用 Java，尽量不碰 Python）。
> 核心功能：格式识别与处理、ID3/标签、歌词（含透明悬浮桌面歌词）、播放、播放条/控制、
> Folia 风格 / 封面取色 UI、高级音效（暂不接 AI 算法）。

---

## 0. 结论速览（TL;DR）

| 决策点 | 推荐 |
|---|---|
| 语言 | **Rust**（类型安全 + 生态已够用）；C++ 仅当你想用 GStreamer/Qt 生态最大化时选 |
| 解码 | 自建管线：`symphonia`（Rust）或 GStreamer/libmpv（C++） |
| 标签 | `lofty`（Rust，读写统一）/ TagLib 2.x（C++，事实标准） |
| 输出 | PipeWire（`pipewire-rs` / `cpal`，Rust）；PipeWire 是现在 Linux 音频事实标准 |
| UI | Rust：GTK4 + libadwaita（`gtk4-rs`）；C++：Qt6/QML |
| 桌面歌词 | **zwlr_layer_shell_v1**（gtk4-layer-shell / LayerShellQt）——这是 Wayland 上透明悬浮歌词唯一正路 |
| 系统控制 | MPRIS（D-Bus，`zbus`）+ 托盘（StatusNotifierItem） |
| 音效 | 纯 DSP：biquad EQ + bass boost + 立体声展宽 + 卷积混响 + ReplayGain（EBU R128） |
| 取色 | k-means / median-cut 从封面提取主色 → 动态 CSS/QSS 变量 |
| 参考项目 | Amberol（Rust/GTK4）、Strawberry（C++/Qt）、mpv、cmus、lx-music-desktop（桌面歌词交互参考） |

两套完整技术栈：

- **Rust 栈**：`symphonia` + `lofty` + `pipewire-rs`(或 `cpal`) + `rubato` + `rustfft` + `gtk4-rs` + `gtk4-layer-shell` + `zbus`
- **C++ 栈**：TagLib 2.x + GStreamer `playbin3`（或 libmpv）+ Qt6/QML + LayerShellQt + libebur128 + SoundTouch

关键风险提前说：
1. **GNOME 不支持 layer-shell**。桌面歌词在 Sway/Hyprland/river/labwc/KWin（Plasma）上可行；GNOME 上需要自己写 Shell 扩展或放弃全局悬浮。
2. 中文歌的 ID3 乱码（GBK 写入 v2.3）是本地曲库必踩的坑，要做编码探测兜底。
3. 逐字歌词（QRC/KRC/Enhanced-LRC）比行级 LRC 工作量大得多，建议 MVP 先做行级。

---

## 1. 音频格式识别与处理

### 1.1 需要覆盖的格式（本地曲库现实分布）

| 容器/编码 | 说明 | 优先级 |
|---|---|---|
| MP3 (MPEG-1/2 Layer III) | 最普遍，注意 ID3v2 头在文件头、Xing/VBRI 帧信息 | P0 |
| FLAC | 无损主流，原生 metadata block（含封面） | P0 |
| WAV | PCM 容器，注意 Tag 可能是 RIFF INFO / ID3 / bext | P1 |
| AAC / M4A (MP4 容器) | iTunes 生态，标签是 `ilst` atom | P0 |
| Ogg Vorbis / Opus | 标签是 Vorbis Comment | P1 |
| APE (Monkey's Audio) | APEv2 标签 | P2 |
| WavPack (wv) | APEv2 | P3 |
| DSF / DFF (DSD) | SACD 撕轨，发烧友常见；DSF 内含 ID3v2 | P3（可后期） |
| WMA (ASF) | 老 Windows 曲库 | P3 |
| AIFF / ALAC | 小众 | P3 |

### 1.2 格式识别（probe）

- **不要信扩展名**。必须做文件头嗅探（magic bytes）：`ID3`/`0xFF Ex`（MPEG sync）、`fLaC`、`RIFF....WAVE`、`ftyp`（MP4）、`OggS`、`MAC `（APE）、`wvpk`、`DSD `。
- Rust：`symphonia::default::get_probe()` 一行完成，`FormatReader` 同时给你元数据。纯 Rust、无 ffmpeg 依赖，覆盖 MP3/FLAC/OGG/WAV/AAC/MP4/MKA/AIFF/APE（部分实验）。
- C++：GStreamer `typefind` 或 libavformat 的 av_probe；TagLib 自己也有 `FileRef::create` 的类型识别。

### 1.3 解码与输出管线（两条路线）

**路线 A：自建解码管线（Rust 生态已成熟）**

```
文件 → symphonia probe → Frame/Packet 解码 → SampleBuffer(i16/f32)
  → [DSP 链] → resample(rubato) → cpal / pipewire-rs → PipeWire → 声卡
```

- `symphonia`：解码到 `f32`，支持逐包 seek（`SeekableMediaSource` 按时间 seek 需要自己用 `TimeBase` 换算到 byte/frame）。
- `cpal`：跨平台音频输出抽象，Linux 上走 ALSA 或 PulseAudio；更推荐直接用 `pipewire-rs` 建 stream，延迟低、跟桌面会话一致。
- 缓冲：解码线程 → 环形 FIFO（如 `ringbuf` crate）→ 回调消费。 seeking 与暂停在回调层处理。
- Gapless：FLAC/MP3 专辑无缝靠「解码下轨到同一 FIFO、按样本计数衔接」，需要提前预解码下轨头部。

**路线 B：委托后端（C++ 最省事）**

- **GStreamer `playbin3`**：格式覆盖最广（装插件即可），自带 gapless、音量、seek；缺点是 DSP 插入要用 `audiofilter`/pad probe 写 GstElement，EQ 官方有 `equalizer-10n` 元素可直接用。
- **libmpv**：把 mpv 当解码引擎（`ao=pipewire`），格式覆盖天花板最高，API 简单；但嵌入 Qt/GTK 需要自己管理音频（不用渲染视频时其实很干净）。Rust 有 `libmpv-rs`。
- 结论：想要「自用 + 快出功能」选 B；想要「完全掌控 + 学习价值」选 A。也可以 A 为主、对不认识的格式 fallback 到 libmpv。

---

## 2. ID3 / 标签识别

### 2.1 需要支持的标签体系

| 体系 | 文件 | 要点 |
|---|---|---|
| ID3v2.3 / v2.4 | MP3（也可能贴在 WAV/AIFF/DIC DSF 上） | v2.4 用 UTF-8 + syncsafe 整数；APIC 帧存封面（picture type=3 是 front cover） |
| ID3v1 | MP3 尾部 128 字节 | 只读兜底 |
| APEv2 | MP3/FLAC/WV | 尾部标签 |
| Vorbis Comment | FLAC / Ogg / Opus | `METADATA_BLOCK_PICTURE`（base64）存封面；字段全大写：`TITLE`/`ARTIST`/`ALBUM`/`ALBUMARTIST`/`TRACKNUMBER`/`DISCNUMBER`/`LYRICS` |
| MP4 ilst | M4A/ALAC | `©nam ©ART ©alb aART trkn disk covr ©lyr` |
| RIFF INFO | WAV | 少数播放器用 |

### 2.2 中文曲库三大坑（必做）

1. **GBK 乱码**：大量老 MP3 的 ID3v2.3 文本帧用 GBK 编码但帧编码字节标 0（ISO-8859-1）。策略：读出字节后先按声明编码解，解出「典型乱码特征」（U+FFFD、奇怪 CJK 区段）时尝试 GBK/Big5 解码兜底（Rust: `encoding_rs` + 手写启发式，或 `chardetng`）。
2. **Artist 字段含 `_feat.`/`/` 多艺术家**：ID3v2.4 有 `TPE2`/`TMCL`，但现实混乱；用 `albumartist` 做专辑分组而不是 artist。
3. **封面尺寸/格式**：APIC 里可能是 PNG/JPEG/甚至 BMP；`image` crate 的 `ImageReader::with_guessed_format()` 解。封面缓存到磁盘缩略图（`~/.cache/你的播放器/covers/`）而不是每次解码原图——多图层封面图可能 10MB+。

### 2.3 库选型

- **Rust**：
  - [`lofty`](https://docs.rs/lofty)：统一读写 MP3/FLAC/OGG/MP4/WAV/AIFF/APE 全套标签 + 封面，**首选**。
  - 补充/替代：`id3`、`metaflac`、`mp4ameta`（各自更细）；`symphonia` 的 `metadata` 模块只读（播放时顺带读，不用重复 IO）。
  - `audiotags`：统一抽象但更新慢，不推荐。
- **C++**：**TagLib 2.x**——事实标准，Strawberry/Elisa/音乐播放器都在用；`PropertyMap` 统一接口，支持 `TIFF`/`ID3v2.4`/封面导出。

### 2.4 曲库扫描

- 后台线程 + `notify`/`inotify` 监听音乐目录增量更新。
- 数据库：**SQLite**（Rust `rusqlite`，C++ `QSqlDatabase`/`sqlite3`），表：track / album / artist / playlist / cover_cache。全文搜索用 FTS5。
- 扫描时只读标签头（lofty 支持只读必要部分；或自己 seek 到 tag 区域），避免一次扫 1 万首全量解码。

---

## 3. 歌词识别（含透明悬浮桌面歌词）

### 3.1 歌词来源优先级

1. **内嵌**：ID3 `USLT`(行级)/`SYLT`(同步) → FLAC `LYRICS` Vorbis 字段 → MP4 `©lyr`。lofty 都能读出字符串。
2. **同目录外挂**：`同名.lrc` > `同名.trc/.krc` > `歌手 - 标题.lrc`。
3. **网络源（可选，本地自用可先不做）**：LRCLIB（lrclib.net，免费无 key）、NetEase QRC（需解密）。

### 3.2 歌词格式矩阵

| 格式 | 时间粒度 | 说明 |
|---|---|---|
| LRC | 行级 `[mm:ss.xx]` | 必做，最简单（一个 ~200 行的解析器） |
| Enhanced LRC / A2 | **逐字** `<mm:ss.xx>` | 卡拉OK效果，主流苹果/QQ音乐导出格式 |
| SYLT | 事件级 | ID3 内嵌同步歌词，少见 |
| QRC（QQ音乐）/ KRC（酷狗，加密） | 逐字 | 需解密 + 解析，工作量中等，可后期 |
| TTML / Apple lyrics | 逐字/逐行 | 新趋势，XML，可后期 |

数据模型建议（内部统一）：

```rust
struct LyricLine { time_ms: u32, text: String, syllables: Option<Vec<Syllable>> }
struct Syllable { start_ms: u32, dur_ms: u32, text: String }
```

行级和逐字统一到这个模型，UI 层按有无 `syllables` 渲染卡拉OK效果。

### 3.3 桌面歌词：Wayland 上怎么实现（核心难点）

**Wayland 基本约束**：没有全局坐标、没有 override-redirect 窗口、合成器管理窗口位置。想要「置顶、无边框、透明、鼠标穿透、不进任务栏」的歌词条，唯一的跨合成器方案是 **layer-shell 协议（`zwlr_layer_shell_v1`）**：

- `layer = OVERLAY/TOP`（置顶）；
- `set_exclusive_zone(0)` + `set_margin` 自己摆位置（屏幕顶部/底部居中）；
- `keyboard_interactivity = NONE`（不抢键盘）；
- **鼠标穿透**：`wl_surface.set_input_region(空 region)`——这是 X11 `click-through` 的 Wayland 等价物，layer-shell 完全支持；
- `anchor` 四边锚定 + 双歌词行渲染（当前行 + 下一行）。

**合成器支持矩阵**：

| 合成器 | layer-shell | 桌面歌词可行性 |
|---|---|---|
| KWin（Plasma） | ✅（1.0+） | ✅ 一等公民 |
| Sway / river / labwc / Hyprland | ✅ | ✅ |
| GNOME (Mutter) | ❌ | ❌ 需另写 GJS Shell 扩展（像 Blur my Shell 那样），或降级为「歌词画中画小窗」 |

**实现选择**：

- Rust：**`gtk4-layer-shell` crate**（GTK4 窗口直接绑定 layer-shell），配合 `gtk4-rs`；用 GTK 的 RGBA 透明窗口 + Pango 渲染文字，描边/阴影用 `css` `text-shadow`。这是目前 Rust 侧最顺的路。
- C++：**LayerShellQt**（KDE 官方，Plasma 一等支持），Qt6 QML 透明窗 + `Text` with `style: OutlineTextStyle`。
- 自绘路线（更轻）：直接用 `wayland-rs` 手写 Wayland 客户端（`wl_surface` + EGL/`vulkan` 绘制），代码量更大但无 GTK 依赖。除非你想要极小二进制，否则不建议首发走这条。

**渲染细节**：

- 透明窗口：GTK4 `set_default_rgba(0,0,0,0)` + `gtk_widget_set_opaque_region`；Qt: `Qt::WA_TranslucentBackground` + `FramelessWindowHint`。
- 每帧更新节流：歌词行切换才重绘（行级），逐字歌词按 `进度条时间` 每 ~33ms 更新一次填充比例。
- 拖动定位：layer-shell 窗口不可自由拖动，需实现「拖动 → 改 margin 位置」或提供设置面板锁定到上/下边。
- 双显屏：layer-shell 按 `wl_output` 绑定，记住用户选择的 output。

### 3.4 窗口内歌词视图

主窗口歌词页 = 垂直滚动列表 + 平滑插值（`进度` 驱动 `current line`），当前行高亮 + 两侧淡出（`adw:gtk CSS` gradient mask 或 Qt `ShaderEffect`）。

---

## 4. 歌曲播放引擎细节

### 4.1 播放核心

- 状态机：`Stopped / Playing / Paused`，`seek` 精确到采样。
- **Gapless**（专辑无缝）：预解码下一首到同一缓冲，样本流无缝拼接；CUE 分轨同样按这个逻辑处理。
- ReplayGain：读 `REPLAYGAIN_TRACK_GAIN` / `ALBUM_GAIN` 标签（FLAC/OGG 常见），播放前 `gain = 标签值 + preamp`，用 float 音量乘法实现（有 `smooth gain ramp` 防爆音）。
- 音量：`cubic` 曲线（人耳感知），不是线性。

### 4.2 DSP / 高级音效（不接 AI）

处理顺序建议（全 float32）：

```
解码 f32 → ReplayGain/音量 → EQ(参数均衡) → Bass Boost → 立体声展宽
        → 混响(可选) → 动态响度压缩 → 限幅器 → resample → 输出
```

| 效果 | 实现 | Rust | C++ |
|---|---|---|---|
| 10 段参数 EQ | biquad peaking 级联 | `biquad` crate / 手写 ~100 行 | `gst-equalizer` 或手写 |
| 低音增强 | low-shelf biquad + 谐波 | 同上 | 同上 |
| 立体声展宽 | M/S 处理 + Haas 延迟 | 手写，~50 行 | 同上 |
| 混响 | Freeverb / 卷积小 IR | `rustfft` + 自己写 FDN | SoundTouch / gst freeverb |
| 动态响度 | EBU R128 响度计 + soft knee 压缩 | `ebur128` crate | `libebur128` |
| 变速不变调 | SoundTouch / Signalsmith Stretch | `signalsmith-stretch` 绑定可用 | SoundTouch 库 |
| 预设 | EQ 预设（流行/古典/人声…）+ 用户自定义 | 存 SQLite/JSON | 同 |

> 所有 DSP 在固定采样率域（如 44.1k/48k）做，最后统一 resample（`rubato` / `gst audioconvert`）。避免边播放边切换参数产生爆音——用参数平滑（`one-pole` 滤波器过渡 gain/频率）。

---

## 5. 播放条与控制

### 5.1 MPRIS（必须做，10 分钟出效果）

实现 `org.mpris.MediaPlayer2` 接口：

- 桌面媒体控件（Plasma/GNOME 的 media controls、Waybar mpd 模块、音量 OSD）自动出现；
- 蓝牙耳机/键盘多媒体键自动可用；
- Rust：`zbus`（async，~200 行）；C++：Qt `QDBusAbstractAdaptor`。
- 暴露：`PlaybackStatus / Metadata(title, artist, album, artUrl, length) / Position / Volume / Shuffle / LoopStatus`，实现 `Play/Pause/PlayPause/Stop/Next/Previous/Seek/SeekRelative`。

### 5.2 全局快捷键（Wayland 特性）

Wayland 上应用不能自己抢全局键，两个途径：

1. **MPRIS 已覆盖**大多数媒体键场景（推荐，零成本）；
2. 真正的任意快捷键：让用户在合成器里绑定（Hyprland `bind = , XF86AudioPlay, 你的播放器 --toggle`；Plasma 用系统快捷键设置）→ 提供一个 `--play-pause` 这类 CLI 子命令 + 单实例 D-Bus 激活。

### 5.3 托盘

Wayland 原生 tray 协议还在草案（`ext-tray`），现实是 **StatusNotifierItem（D-Bus）**：Rust 有 `ksni`，Qt 自带。提供：播放/暂停/上一首/下一首/退出 + 滚轮调音量。

### 5.4 播放条 UI（歌词条）

- 主窗口底部：封面缩略图 + 标题/歌手滚动（超出宽度跑马灯）+ seek bar（拖动时 hover 显示目标时间，`show seek preview` 音频可不动或做短预听）+ 音量 + 循环/随机 + 歌词开关。
- 迷你模式：可折叠成小条（类似主界面 corner），复用同一 state。

---

## 6. 界面风格

### 6.1 「Folia 风格 / 封面取色」怎么落

无论具体指哪一种现代风格（大圆角、玻璃拟态、柔和渐变），落地组件是同一套：

**封面取色（Palette extraction）**：

1. 封面缩到 ~64×64；
2. 转 Lab 色彩空间，k-means（k=5~8）或 median-cut 聚类；
3. 按「饱和度 × 面积」加权挑主色 + 次色 + 文本色（自动黑/白对比，WCAG 4.5:1）；
4. 生成一套 CSS 变量：`--accent / --accent-soft / --on-accent / --bg-gradient`。

- Rust：`palette` crate（Lab 转换）+ 手写 k-means（~80 行）或移植 Vibrant.js 逻辑；
- C++：Qt `QColor` + 自己聚类，或 `KDynamicWallpaper` 思路。

**动态主题应用**：

- GTK4：把取到的颜色写成程序化 `CssProvider`（`@define-color accent rgb(...)`），窗口背景用 `linear-gradient` + 封面虚化大图（`gtk4::Snapshot` 或预生成 blur 图缓存）。
- Qt6：`QPalette` + QML `Material`/自定义 theme；玻璃感用 `MultiEffect`（Qt6.5+ 内置 blur/saturation）。

### 6.2 工具链选型对比（Wayland 原生视角）

| UI 框架 | 语言 | Wayland | layer-shell | 取色/动态主题 | 结论 |
|---|---|---|---|---|---|
| **GTK4 + libadwaita** | Rust (`gtk4-rs`) | 一等 | ✅ `gtk4-layer-shell` | CSS 全可动态 | **Rust 首选** |
| **Qt6 + QML** | C++ | 一等 | ✅ `LayerShellQt` | QPalette/QML | **C++ 首选**，生态最全 |
| iced | Rust | 良好（winit） | ❌ 要自己接 | 全手绘 | 适合无桌面歌词的极简版 |
| egui | Rust | 良好 | ❌ | 全手绘 | 即时模式，做工具合适，做播放器一般 |
| Slint | Rust/C++ | 良好 | ❌ | 部分支持 | 双语言通用，可备选 |

> 结论：**要桌面歌词 → GTK4(gtk4-rs) 或 Qt6(QML) 二选一**。Rust 选 GTK，C++ 选 Qt，别混搭。

### 6.3 视觉细节清单（现代风格）

- 窗口：`libadwaita` 的圆角 + `blur-behind`（部分合成器支持）/ 自带深色渐变；
- 封面：主页大封面 + 折叠时小封面，圆角 12~16px，柔和投影；
- 进度条：细条 + hover 放大 + 缓冲段显示；
- 动效：页面切换 crossfade、封面切换 crossfade + 缩放、桌面歌词逐行滑动；
- 空状态、骨架屏（扫描曲库时）；
- 字体：默认系统字体（Cantarell/Noto Sans CJK），标题用 SemiBold。

---

## 7. 现有项目参考（读代码/借鉴）

| 项目 | 语言/栈 | 值得看什么 |
|---|---|---|
| **Amberol** | Rust/GTK4 | 极简 GTK4 播放器，取色+自适应 UI，MPRIS 实现 |
| **Strawberry** | C++/Qt | 最完整的标签/曲库/CUE/流媒体，TagLib 用法范本 |
| **Elisa** (KDE) | C++/Qt/Kirigami | 现代风格 + 封面取色，QML 架构 |
| **Lollypop** | C/GTK | GTK 播放器功能天花板，专辑视图 |
| **mpv** | C | 解码引擎，若走 libmpv 路线必读 |
| **cmus** | C | 终端播放器，极简音频循环实现 |
| **mpd** | C | 播放守护进程架构（分离前后端思想） |
| **lx-music-desktop** | Electron | 桌面歌词交互细节（拖动/锁定/双行/逐字）最佳参考 |
| **gtk4-layer-shell demo** | C/Rust | layer-shell API 用法示例，起步直接抄 |
| **Symphonia examples** | Rust | probe/decode 最小可运行示例 |
| **Lofty 文档** | Rust | 各格式标签读写 |

> 桌面歌词在 Linux Wayland 上**几乎没有成熟开源实现**（lx-music 是 Electron + X11 思路）——这是你的差异化点，也是工作量最大的模块，估 2~3 周单独打磨。

---

## 8. 建议的里程碑

**M0（1~2 周）骨架**
GTK4/Qt 窗口 + symphonia/playbin3 播放 MP3/FLAC/M4A + 播放/暂停/seek + SQLite 扫描曲库 + 列表 UI。

**M1（1~2 周）标签与曲库**
lofty/TagLib 全格式标签 + 封面缓存 + 专辑/艺术家视图 + MPRIS + 托盘。

**M2（2~3 周）歌词**
LRC 解析（行级）→ 内嵌歌词读取 → 主窗口歌词页 → **layer-shell 桌面歌词**（透明/穿透/双行）→ 逐字歌词（Enhanced LRC）。

**M3（1~2 周）风格**
封面取色 pipeline + 动态 CSS/QSS 主题 + 玻璃/渐变细节 + 迷你播放条。

**M4（2 周）音效**
10 段 EQ + Bass boost + 立体声展宽 + ReplayGain + 预设系统 + EBU R128 响度归一。

**M5（可选）**
QRC/KRC 逐字歌词、CUE、DSD、混响/变调、网络歌词（LRCLIB）。

---

## 9. 一页决策卡

```text
语言     : Rust（gtk4-rs 全家桶）     —— 或 C++（Qt6 全家桶）
解码     : symphonia                 —— 或 GStreamer playbin3 / libmpv
输出     : PipeWire (pipewire-rs/cpal)
标签     : lofty + encoding_rs 兜底   —— 或 TagLib 2.x
数据库   : SQLite (rusqlite, FTS5)
歌词     : LRC/Enhanced-LRC/SYLT 统一模型；桌面歌词 = layer-shell + 鼠标穿透
控制     : MPRIS(zbus) + StatusNotifierItem(ksni) + 合成器快捷键
音效     : biquad EQ → bass → 宽场 → 混响 → R128 压缩；全 float32 + 参数平滑
UI 风格  : 封面 k-means 取色 → 动态 CSS 变量 → 圆角玻璃 + 封面虚化
首座山   : layer-shell 桌面歌词（Wayland 差异化点）
```
