# Linux 本地音乐播放器（Wayland）技术调研

> 目标：自用、原生、以歌词体验为核心的本地音乐播放器。Wayland 优先；主实现使用 C++/Rust（Go 可接受），不使用 Java，不把 Python 作为主实现。
>
> 本文只讨论工程选型与实现要点，不涉及在线曲库接入的合规细节。

---

## 0. 结论先行

1. **最稳的默认方案：C++20 + Qt 6/QML + FFmpeg + TagLib + libebur128 + LayerShellQt。**
   - Qt/QML 在文字排版、IME、Wayland、亚像素动画、ShaderEffect、粒子/3D 上的成熟度最高，最接近 Folia 的视觉上限。
   - FFmpeg 一次覆盖 APE/DSD/WMA/WavPack/HE-AAC 等“中文本地曲库常见但 Rust 解码器不全”的格式。
   - 单语言，构建和调试成本最低。

2. **更重视音频核心安全与长期复用的方案：Rust 核心 + Qt 6/QML 前端。**
   - Rust 负责解码、标签、扫描、歌词解析、DSP、播放状态机；Qt/QML 只做 UI。
   - 用独立进程 + 本地 IPC（推荐）或 `cxx-qt` 静态桥接。
   - 参考 `lyrica`（Rust + QML）和 `kotonoha`（Python 前端 + Qt/LayerShellQt C++ 桥）已经验证了这条路可行。

3. **坚持单语言 Rust：iced + `iced_layershell` 可以做 MVP，但不是“Folia 级动效”的捷径。**
   - 优点：MIT、纯 Rust、wgpu、单二进制、无 LGPL。
   - 代价：逐字/逐字形动画、复杂文字排版、IME 细节、粒子/3D 都需要自己补；`rodio` 的 gapless 有已知问题，必须自建解码-输出管线。

4. **解码策略：Symphonia 为主，FFmpeg 旁路兜底。**
   - Symphonia 覆盖 MP3/FLAC/Vorbis/WAV/AIFF/ALAC/AAC-LC/MP4/OGG/MKV，但 Opus/WavPack 尚未完成，APE/DSD/WMA/MPC/HE-AAC 不支持。
   - APE、DSD（DSF/DFF）、WMA、HE-AAC、CUE 等交给 FFmpeg 子进程（避免直接把 LGPL/GPL 库链进主程序，也隔离崩溃）。

5. **标签统一用 lofty（Rust）或 TagLib（C++）。**
   - ID3v1/v2.2/v2.3/v2.4、APEv2、Vorbis Comments、MP4 ilst、RIFF INFO、DSF ID3 全覆盖。
   - 中文场景最大的坑不是“读不到 ID3”，而是 **ID3v2.3 声明 Latin-1、实际写的是 GBK**，以及 LRC 的 GBK/UTF-16 编码。

6. **歌词是产品的核心，不要只写一个 LRC parser。**
   - 至少支持：LRC、增强 LRC（逐字）、QRC、YRC、Lyricify Lines/Syllable、Apple/AMLL TTML。
   - 统一模型要能表达：行时间、词时间、翻译、背景人声、对唱左右、间奏。
   - 同步时钟必须用**音频时钟**（已播放帧数 - 输出延迟），不是 `Instant::now()`。

7. **悬浮歌词：`wlr-layer-shell` 是唯一可靠的原生方案。**
   - 支持：KWin、Hyprland、Sway、river、niri、COSMIC、labwc、Wayfire、Mir 等。
   - **GNOME/Mutter 不支持**：只能退回普通窗口，让用户用系统菜单“置顶”，或让歌词进程走 XWayland。
   - 点击穿透 = `set_input_region(empty)`；不抢焦点 = `keyboard_interactivity(none)`。
   - 模糊：`ext-background-effect-v1`（KWin 6.7+/Mutter）或旧 `org_kde_kwin_blur`（Plasma ≤6.6）；没有协议就只做半透明。

8. **高级音效先做“高性价比五件套”：**
   - 参数/图形 EQ（支持 AutoEQ 导入）、ReplayGain/EBU R128、crossfeed、限幅/防削波、gapless/crossfade。
   - 插件宿主（CLAP/LV2/VST3）后置。CLAP 许可证最友好（MIT），VST3 的 SDK/授权要单独评估。

9. **架构上把“引擎”和“UI”拆开。**
   - 引擎独立进程或独立库：崩溃隔离、UI 可替换、可做 CLI/TUI、MPRIS、本地歌词 API。
   - 参考 MPD 的守护进程 + 客户端模型，但协议可以更现代（JSON-RPC/bincode + 事件流）。

---

## 1. 参考项目与可借鉴点

| 项目 | 技术栈 | 可借鉴 |
|---|---|---|
| **Folia** (`chthollyphile/folia-major`) | Electron + React 19 + TS + Vite + Tailwind + Framer Motion；AGPL-3.0 | 全屏沉浸式歌词、主题系统、逐字歌词、封面/情绪配色、本地歌词格式（.lrc/.vtt/.ttml/.qrc/.yrc/.krc）、LDDC、歌词 HTTP 接口 |
| **fooyin** | C++/Qt 6、TagLib、FFmpeg、libebur128、PipeWire、插件化 | 本地大曲库管理、可定制布局、DSP/ReplayGain、插件架构 |
| **Strawberry** | C++/Qt | 成熟的本地库、标签、封面、歌词、播放列表 |
| **Elisa** | C++/Qt/QML（KDE） | 简洁的 QML 音乐库界面 |
| **Amberol** | Rust + GTK4 + GStreamer | Rust 桌面播放器的产品化细节 |
| **DeaDBeeF / Audacious** | C，插件化 | 格式覆盖、DSP 插件、轻量播放 |
| **MPD + ncmpcpp / rmpc** | C / Rust TUI | 守护进程 + 客户端、MPRIS 生态、队列模型 |
| **Waylyrics** | Rust + GTK4，MIT | MPRIS 接入、CSS 主题、双语/翻译、桌面歌词产品化 |
| **kotonoha** | Python/PyQt6 + Qt/LayerShellQt C++ 桥，MIT | layer-shell 浮窗、点击穿透、拖拽、模糊、逐字高亮、翻译、缓存/多源匹配 |
| **lyrica** | Rust + QML，MIT | Rust + QML 的组合、Plasma 面板歌词、LRC/NetEase/Player API |
| **FloatLyrics / layrics / chorus** | GTK4/Rust、C++/Python、GTK4/Go | Wayland 浮窗的不同实现路径 |
| **osdlyrics** | GTK2/C + Python | 老牌桌面歌词、X11/XWayland 回退 |
| **AMLL / amll-ttml-db** | React/TS + TTML 数据 | Apple Music 风格逐字歌词渲染、TTML 词级数据 |
| **Lyricify** | C#/UWP | LRC/QRC/YRC/Lyricify Syllable/Apple Syllable 格式规范与背景人声规则 |
| **AutoEQ** | 数据 + 脚本 | 耳机参数 EQ 曲线，可直接导入 |

> 注意：Folia 是 AGPL-3.0。可以学习交互和视觉思路，但不要把它的代码复制进 MIT/Apache/闭源项目。它的 `docs/technical.md` 还确认了一个关键事实：**纯 Wayland 下 xdg-shell 没有“置顶”请求**，只能靠合成器窗口规则或 XWayland。

---

## 2. 技术栈决策

### 2.1 三套方案

| 维度（权重） | C++ Qt6/QML | Rust 核心 + Qt/QML | 纯 Rust（iced） |
|---|---:|---:|---:|
| UI 视觉上限（25%） | 5 | 5 | 3 |
| 音频/DSP 生态（20%） | 5 | 5 | 4 |
| Wayland / layer-shell（20%） | 5 | 5 | 4 |
| 开发速度（15%） | 5 | 4 | 3 |
| 格式覆盖（10%） | 5 | 4 | 3 |
| 内存安全（5%） | 2 | 5 | 5 |
| 单语言/维护成本（5%） | 5 | 2 | 5 |
| **加权** | **4.85** | **4.60** | **3.60** |

**建议：**

- **要最快做出接近 Folia 的成品 → 纯 C++/Qt6。** 这是单语言、生态最全、UI 上限最高的路径。
- **要把音频核心做扎实、以后复用到 CLI/守护进程/其他前端 → Rust 核心 + Qt/QML。** 多一层 IPC/FFI，但边界清晰。
- **只想用一种语言、能接受 UI 自己造轮子 → 纯 Rust + iced。** 不建议把“Folia 级动效”作为第一版目标。

### 2.2 为什么不是 GTK4 / Slint / egui / Freya

| 框架 | 优点 | 对本项目的短板 |
|---|---|---|
| **Qt 6/QML** | 文字排版（HarfBuzz）、IME、Wayland、ShaderEffect、MultiEffect、Particles、Quick3D、成熟动画系统 | LGPL 动态链接/打包；QML 与 C++ 边界要设计好 |
| **GTK4** | 原生 Wayland、`gtk4-layer-shell`、CJK 文本好 | 自定义 Shader/逐字形动画弱；CSS 不是万能的；Folia 风格要大量自绘 |
| **Slint** | 声明式、性能好、嵌入式友好 | 自定义着色器/复杂文字动效受限；layer-shell 需自己做；GPLv3/商业授权 |
| **egui** | 即时模式、wgpu 自定义绘制、`Galley` 能拿到字形布局 | 视觉精细度/布局系统要自己堆；产品化 UI 成本高 |
| **Freya** | Skia、视觉表现力强 | 生态/成熟度不足；layer-shell、IME、可访问性都要补 |
| **iced + iced_layershell** | 纯 Rust、wgpu、MIT、layer-shell 有现成桥 | 逐字形动画、复杂排版、IME 细节、控件生态仍需填坑 |

> 如果选 Qt：**不要用 QMediaPlayer/Qt Multimedia 做核心播放**，它的 gapless、DSP、格式覆盖和输出控制都不够。Qt 只做 UI，音频走自建引擎（FFmpeg 或 Rust）。

### 2.3 Go 的评估

- GUI：Gio 可做 Wayland 原生自绘，但没有 layer-shell 现成方案；Fyne 视觉偏“工具应用”；GTK/QML 绑定依赖 cgo。
- 音频：`gopxl/beep` + `oto` 能覆盖常见格式，但 gapless、DSD、APE、CUE、DSP 生态弱于 C++/Rust。
- 结论：**Go 适合做扫描器/守护进程/CLI，不适合作为这个“视觉系播放器”的主 UI 语言。**

---

## 3. 格式识别与解码

### 3.1 三个层次要分清

1. **容器（container）**：MP4、MKV、OGG、RIFF/WAV、AIFF、ASF、DSF/DFF、FLAC 原生流。
2. **编码（codec）**：AAC、ALAC、FLAC、MP3、Vorbis、Opus、APE、WavPack、WMA、PCM、DSD。
3. **标签（tag）**：ID3v1/v2、APEv2、Vorbis Comments、MP4 ilst、RIFF INFO、DSF ID3。

同一个容器可以装不同编码：`.m4a` 可能是 AAC 也可能是 ALAC；`.ogg` 可能是 Vorbis/Opus/FLAC/Speex；`.mkv` 里可能同时有音频和封面图（MJPG/PNG）流。**永远不要只看扩展名。**

### 3.2 识别顺序

1. 读文件头魔数：
   - `ID3` → ID3v2 标签，后面通常跟 MP3/AAC/DSF；
   - `fLaC` → FLAC；
   - `OggS` → OGG（再看 `OpusHead` / `\x01vorbis` / `fLaC` / `Speex`）；
   - `RIFF....WAVE` → WAV；
   - `FORM....AIFF` → AIFF；
   - `ftyp`（偏移 4）→ MP4/M4A/MOV；
   - `0x1A45DFA3` → Matroska/WebM；
   - `wvpk` → WavPack；
   - `MAC ` → Monkey's Audio；
   - `DSD ` → DSF；`FRM8` → DFF；
   - ASF GUID → WMA；
   - `APETAGEX` 在尾部 → APEv2。
2. 用解码库 probe（Symphonia `probe` / FFmpeg `av_probe_input_format`）。
3. 扩展名只作为“提示”，不作为结论。
4. 多流文件：选音频流；跳过封面/字幕流；记录声道布局和采样格式。
5. 失败时给用户可操作错误（“容器可识别但编码不支持” vs “文件损坏”）。

### 3.3 格式矩阵

| 格式 | 常见扩展名 | Symphonia | FFmpeg | 备注 |
|---|---|---|---|---|
| MP3 | `.mp3` | ✅（gapless） | ✅ | LAME/Xing 的 delay/padding 要处理 |
| FLAC | `.flac` | ✅（gapless） | ✅ | 首选无损；支持 24bit/多声道 |
| Ogg Vorbis | `.ogg` `.oga` | ✅（gapless） | ✅ | granulepos 处理 |
| Opus | `.opus` `.ogg` | ⚠️ 适配器（libopus） | ✅ | 内部 48kHz；gapless 依赖 preskip/granulepos |
| AAC-LC | `.aac` `.m4a` | ✅（无 gapless） | ✅ | HE-AAC 不支持 |
| HE-AAC / HE-AACv2 | `.m4a` `.aac` | ❌ | ✅ | 流媒体常见，本地也可能有 |
| ALAC | `.m4a` | ✅（MP4 无 gapless） | ✅ | 需要 iTunSMPB 才能 gapless |
| WAV / AIFF | `.wav` `.aif` `.aiff` | ✅（gapless） | ✅ | RIFF INFO/ID3 标签 |
| APE | `.ape` | ❌ | ✅ | 中文无损曲库常见 |
| WavPack | `.wv` | ⚠️ 未完成 | ✅ | 无损/混合模式 |
| WMA | `.wma` | ❌ | ✅ | ASF 容器 |
| Musepack | `.mpc` | ❌ | ✅ | 小众 |
| DSD | `.dsf` `.dff` | ❌ | ✅（转 PCM） | DoP/原生 DSD 需 ALSA 独占 |
| CUE + 单文件 | `.cue` + `.flac/.ape/.wav` | ❌ | ✅（demuxer） | 需要样本级虚拟分轨 |
| MKV/WebM 音频 | `.mka` `.mkv` `.webm` | ✅（Good） | ✅ | 可能含封面流 |
| CAF | `.caf` | ✅（Good） | ✅ | Apple 容器 |
| TAK/TTA/SHN | `.tak` `.tta` `.shn` | ❌ | 部分 | 小众，按需 |
| MIDI | `.mid` | ❌ | 需 soundfont | 不作为核心 |
| MQA | `.flac` 内 | ❌ | 仅解 FLAC 层 | MQA 展开需要授权解码器，建议明确“不支持” |

### 3.4 解码架构

```
文件 → 容器/编码探测 → 解码器选择
                         ├─ Symphonia（常见格式，纯 Rust，安全）
                         └─ FFmpeg 子进程（APE/DSD/WMA/HE-AAC/CUE…）
        → 统一 PCM（f32 或 s32，交错/平面按需）
        → 重采样（仅必要时）
        → DSP 链
        → 输出（ALSA/PipeWire）
```

**建议：**

- 主程序内置 Symphonia；FFmpeg 用**子进程**（`ffmpeg -i file -f f32le -ac 2 -ar 48000 -`），通过管道喂 PCM。
  - 好处：许可证边界清晰、崩溃隔离、格式覆盖最大化。
  - 代价：seek 需要重启/重新定位；gapless 要自己处理；启动延迟略高。
- 如果选 C++/Qt：直接链接 FFmpeg 的 `libavformat/libavcodec/libswresample` 也可以，但要注意 LGPL/GPL 合规和崩溃隔离。
- 解码线程与音频回调解耦：解码线程预读 1–2 秒，写入无锁环形缓冲区；回调只做 DSP + 输出。

### 3.5 gapless 的真实难点

- **MP3**：LAME/Xing 头里的 encoder delay + padding；Symphonia 支持，但自己写解码时要处理。
- **AAC/ALAC in MP4**：`iTunSMPB` 或 edit list；Symphonia 的 MP4 demuxer 目前标记为无 gapless。
- **FLAC**：样本数明确，天然 gapless。
- **Vorbis/Opus**：granulepos/preskip；Opus 还要注意 48kHz 内部采样率。
- **跨格式/跨采样率**：不要强行“无缝”，该重采样就重采样；或者用极短交叉淡化掩盖。
- **`rodio` 的坑**：社区 issue 里长期存在 “Sink 队列仍有小间隙” 的问题。要真正 gapless，自己管解码器和输出流，不要依赖 `Sink::append` 的默认行为。

---

## 4. 标签与 ID3

### 4.1 需要覆盖的标签体系

| 容器/格式 | 标签 |
|---|---|
| MP3/AAC/DSF | ID3v1、ID3v2.2/2.3/2.4、APEv2、Lyrics3 |
| FLAC/Ogg/Opus/Speex | Vorbis Comments（`METADATA_BLOCK_PICTURE`、`LYRICS`） |
| MP4/M4A | iTunes-style `ilst`（`©nam`、`©ART`、`aART`、`©alb`、`trkn`、`disk`、`covr`、`©lyr`） |
| WAV/AIFF | RIFF INFO、ID3 chunk |
| APE/WavPack/MPC | APEv2、ID3v1 |
| DSF | ID3v2 |

### 4.2 关键字段

- 标题/艺术家/专辑/专辑艺术家/作曲/编曲/作词
- 音轨号/碟号/总轨数/总碟数
- 年份/日期/流派/风格
- 封面（APIC / `covr` / `METADATA_BLOCK_PICTURE` / APE binary item）
- 歌词：`USLT`（非同步）、`SYLT`（同步，带时间戳）、Vorbis `LYRICS`/`UNSYNCEDLYRICS`、MP4 `©lyr`
- 评分：`POPM`、`RATING`
- ReplayGain：`REPLAYGAIN_TRACK_GAIN/PEAK`、`REPLAYGAIN_ALBUM_GAIN/PEAK`、`RVA2`
- MusicBrainz：`MUSICBRAINZ_TRACKID`、`MUSICBRAINZ_ALBUMID`、`MUSICBRAINZ_ARTISTID`
- 排序：`TSOT`/`TSOP`/`TSOA`、Vorbis `TITLESORT` 等
- 编译合集：`TCMP`、`COMPILATION`

### 4.3 编码坑（中文场景第一优先级）

1. **ID3v2.3 的编码字节是 0 = ISO-8859-1，但很多中文工具实际写入 GBK。**
   - 先按声明解码；如果得到大量 U+FFFD 或明显乱码，再尝试 GB18030/GBK/UTF-8。
   - 用 `chardetng` + `encoding_rs` 做启发式，并允许用户手动指定。
2. **ID3v2.4 允许 UTF-8**；v2.3 常见 UTF-16（带 BOM）。不要假设所有文本都是同一种编码。
3. **多值字段**：ID3v2.4 用 NUL 分隔；v2.3 常用 `/` 分隔。不要简单 `split('/')`，会把 “AC/DC” 拆坏。
4. **Unsynchronisation**：ID3v2.2/2.3 可能对 `0xFF 0x00` 做转义，解析前要还原。
5. **标签写入**：保留未知帧、padding、版本；尽量原地更新；失败要回滚/备份，避免把文件写坏。
6. **封面**：优先 `APIC` type=3（front cover），多张时按分辨率/类型选；没有内嵌再找同目录 `cover.jpg`/`folder.jpg`/`front.jpg`/`album.jpg`。

### 4.4 库选择

- **Rust：`lofty`**
  - 支持 AAC/ADTS、APE、AIFF、DSF、FLAC、MP3、MP4、MPC、Opus、Ogg Vorbis、Speex、WAV、WavPack。
  - 读写均可；`ID3v2`/`APE`/`Vorbis`/`ilst` 都有。
  - 缺口：`SYLT` 等帧需要自己按帧读取/解析；极端损坏文件的容错要自己兜底。
- **C++：TagLib**
  - 生态成熟，Qt 播放器常用；配合 FFmpeg 解码。
- **Go：`dhowden/tag`**
  - 纯 Go，覆盖常见格式，但写入和冷门格式弱。

---

## 5. 歌词系统

### 5.1 格式矩阵

| 格式 | 时间粒度 | 关键语法 | 备注 |
|---|---|---|---|
| **LRC** | 行 | `[mm:ss.xx]text`、`[mm:ss.xxx]`、`[ti:] [ar:] [al:] [by:] [offset:]` | 一行可有多个时间戳；允许乱序 |
| **增强 LRC** | 词/字 | `[mm:ss.xx]<mm:ss.xx>word` | 各工具实现不完全一致 |
| **QRC** | 词/字 | `[start,duration]Word (start,duration)word` | 毫秒整数；不允许乱序；可重叠（对唱） |
| **YRC** | 词/字 | `[start,duration](start,duration,0)Word` | 网易云格式；头部可含 JSON 元信息 |
| **Lyricify Lines** | 行 | `[start,end]text` | 有 `[type:LyricifyLines]` 标记 |
| **Lyricify Syllable** | 音节/词 | `[property]Word (start,duration)word` | property 编码背景人声/对唱左右 |
| **Apple / AMLL TTML** | 词/字 | `<span begin end>`、`ttm:role="x-translation"`、`itunes:timing="Word"` | 词级、翻译、背景人声；AMLL TTML DB 数据质量高 |
| **KRC** | 词/字 | `krc1` 头 + XOR + zlib；`[start,duration]<offset,duration,0>text` | 酷狗；二进制，需要解密/解压 |
| **内嵌歌词** | 行/词 | ID3 `USLT`/`SYLT`、Vorbis `LYRICS`、MP4 `©lyr` | 常被播放器忽略，值得支持 |

### 5.2 统一数据模型

```rust
struct LyricDoc {
    meta: LyricMeta,          // title/artist/album/by/offset/language
    lines: Vec<LyricLine>,
}

struct LyricLine {
    start_ms: i64,
    end_ms: Option<i64>,
    text: String,
    translation: Option<String>,
    words: Vec<LyricWord>,    // 空 = 行级歌词
    role: LineRole,           // Main / Background / DuetLeft / DuetRight / Interlude
    agent: Option<String>,
}

struct LyricWord {
    start_ms: i64,
    end_ms: Option<i64>,
    text: String,
}
```

解析后统一做：

- 排序（时间升序），同时间戳的行按原始顺序稳定排序；
- 合并同一行的多个时间戳（LRC 常见）；
- 处理重叠行（对唱/背景人声允许）；
- 补 `end_ms`：下一行 start，或音频时长；
- 空行/间奏保留（用于“呼吸点”和滚动停顿）；
- 记录来源、格式、语言、偏移、是否手动匹配。

### 5.3 编码与文件名

- LRC 可能是 UTF-8（有/无 BOM）、UTF-16LE/BE、GBK/GB18030。
- 处理顺序：BOM → 严格 UTF-8 → chardetng 猜测 → GB18030 兜底 → 替换非法字节。
- 同目录歌词命名优先级：
  1. `song.ttml`
  2. `song.lrc`
  3. `song.lys` / `song.qrc` / `song.yrc` / `song.krc`
  4. `song.trans.lrc` / `song.zh.lrc`（翻译）
  5. `Lyrics/song.lrc` 等集中目录
- 内嵌歌词只有没有 sidecar 时才用；sidecar 通常更新更及时。
- 在线获取的歌词落地为 `.auto.lrc`（或缓存 DB），不要覆盖用户手写的 `.lrc`。

### 5.4 在线歌词源

| 源 | 说明 | 注意 |
|---|---|---|
| **LRCLIB** | 开放 API，按标题/艺术家/专辑/时长匹配 | 最省事，优先接 |
| **AMLL TTML DB** | GitHub 上的社区 TTML 词级歌词库 | 质量高，词级/翻译；需要匹配 catalog |
| **Navidrome / OpenSubsonic** | `getLyricsBySongId` 等 | 自建曲库用户 |
| **网易云 / QQ / 酷狗** | 非官方 API，YRC/QRC/KRC | 合规和稳定性风险；只做可选 |
| **本地/手动** | 用户选文件、粘贴、编辑偏移 | 必须有一等公民入口 |

匹配策略：优先精确 `title + artist + duration`，再做模糊匹配；允许用户手动选择候选并锁定（`MANUAL`），下次优先使用。

### 5.5 同步：音频时钟是唯一真相

- 主时钟：`已写入设备的帧数 - 输出缓冲中的帧数`（ALSA `snd_pcm_delay` / PipeWire `pw_time`）。
- UI 每帧不要直接读系统时间做位置；在两次音频回调之间用 `Instant` 做**短距离插值**，并以音频时钟校正。
- seek/pause/resume/rate change 时立即重置插值基准，避免歌词“飘”。
- 用户偏移：全局 offset + 单曲 offset；支持 ±10ms 微调、快捷 `[`/`]`。
- 逐字高亮：当前词进度 = `(t - word.start) / (word.end - word.start)`，用渐变裁剪或逐字透明度；不要每帧重新布局。
- 长句换行：按可用宽度断行，CJK 注意避头尾（禁则处理）；换行不应改变行高导致跳动。

### 5.6 渲染与视觉

**Folia 风格拆解：**

- 全屏歌词舞台：背景是封面模糊 + 渐变/网格 + Shader/粒子/3D 透视；
- 当前行大字号，前后行缩小、变暗、模糊；
- 逐字填充/发光/描边；
- 翻译行、背景人声（括号/斜体/弱化）、对唱左右分栏；
- 主题预设（Folia 有浮名/流光/心象/云阶/群唱/倾诉/镜台/时计等）+ 参数化；
- 配色随封面/歌曲情绪变化（AI 配色可后置）。

**封面取色（更常见、性价比更高）：**

1. 扫描/导入时取封面 64–128px 缩略图；
2. 转 OKLab，做 k-means（k=5–8）或 median-cut；
3. 按占比、饱和度、对比度打分，选主色/辅色；
4. 用 Material You HCT（`material-color-utilities`）生成 tonal palette（亮/暗）；
5. 文本颜色做 WCAG 对比度检查，低饱和时退回中性色；
6. 缓存 `palette.json`（按封面 hash），切换歌曲时在 OKLab 里做 300–600ms 过渡；
7. 背景优先用**预模糊的封面纹理**（一次生成），不要在每帧做高斯模糊。

**歌词条（紧凑模式）：**

- 单行/双行（原文 + 翻译），适合顶部面板或桌面小窗；
- 可单独进程，也可由主程序开第二个 layer-shell surface；
- 暴露本地 API（例如 `GET http://127.0.0.1:<port>/v1/lyric`，返回当前行 + offset + 播放状态），方便 Waybar/Quickshell 等消费。Folia 就是这么做的（`127.0.0.1:32109/v1/lyric`）。

---

## 6. 播放引擎

### 6.1 管线

```
队列/状态机
  → 解码器（Symphonia / FFmpeg）
  → 重采样（仅必要时；soxr/rubato）
  → DSP（EQ → crossfeed → 动态 → 限幅）
  → 音量（感知曲线）
  → 输出（ALSA / PipeWire / PulseAudio / JACK）
  → 时钟回传（已播放帧数、延迟）→ UI/歌词
```

### 6.2 输出后端

| 后端 | 优点 | 缺点 |
|---|---|---|
| **ALSA** | 最低层、可独占、可 DoP/DSD、bit-perfect 可控 | 设备热插拔/多设备要自己管；会和 PipeWire 抢设备 |
| **PipeWire** | 现代 Linux 默认、设备热插拔、per-app 路由、低延迟 | 默认会重采样；bit-perfect 要配置；DSD 不原生 |
| **PulseAudio** | 兼容性好 | 逐渐被 PipeWire 取代 |
| **JACK** | 专业音频/低延迟 | 普通用户不需要 |

**建议：**

- 抽象 `AudioOutput` trait/interface；第一版用 **cpal（ALSA）** 或 **PipeWire**，把设备枚举/热插拔/采样率协商封在内部。
- Rust 的 `cpal` 在 Linux 上走 ALSA；PipeWire 通过 `pipewire-alsa` 兼容层工作。要直接控制 PipeWire 节点/quantum/rate，用 `pipewire-rs`。
- C++ 可以直接用 `libpipewire` 或 `libasound`；也可以先用 Qt 的 `QAudioSink` 做 MVP，但不要依赖它做 DSP/bit-perfect。

### 6.3 bit-perfect / 采样率切换

- 真正的 bit-perfect 需要：不解码后转浮点、不做音量缩放、不重采样、不经过 DSP、输出格式与源一致、独占设备/节点。
- PipeWire 下要允许采样率切换（WirePlumber 配置 `default.clock.allowed-rates` 等），否则会被统一重采样到 48kHz。
- 软件音量会破坏 bit-perfect；要么用 DAC/硬件音量，要么明确告诉用户“当前不是 bit-perfect”。
- 提供“直通模式”开关，自动绕过 EQ/ReplayGain/crossfeed/音量，并在 UI 上显示当前实际输出格式/采样率。
- **DSD**：PipeWire 原生不传 DSD；要么 DoP（把 DSD 标记伪装成 PCM，需要 ALSA 独占和 DAC 支持），要么转 PCM（176.4/352.8kHz）。音量控制要在 DSD 域或转 PCM 后做，不要对 DoP 流做 PCM 音量。

### 6.4 实时线程纪律

- 音频回调里：不分配、不加锁、不做系统调用、不写日志、不碰 UI。
- 用无锁环形缓冲（`rtrb`/`ringbuf`）在解码线程和音频线程之间传 PCM。
- 参数（音量、EQ 增益）通过原子变量/无锁命令队列传递；需要采样级精确的自动化时用带时间戳的事件。
- 预分配所有缓冲；处理 denormal；必要时 `flush-to-zero`。
- 内部用 f32/f64 混音，输出前按设备格式转换；降位深时加 TPDF dither。
- 输出欠载（xrun）要计数并上报，方便调 buffer。

### 6.5 队列与播放行为

- 队列：播放下一首、插播、随机（bag shuffle，避免“随机重复”）、单曲/列表循环、播完停止。
- gapless：提前打开下一首解码器，按样本拼接；跨采样率时重采样或交叉淡化。
- crossfade：等功率曲线，0–12s 可配；与 gapless 互斥或优先级明确。
- seek：flush 解码器/缓冲，重置时钟，短斜坡防爆音；样本级定位。
- 暂停/恢复：短淡入淡出，避免 click。
- 输出设备：跟随系统默认/手动选择/热插拔；每设备独立音量；蓝牙延迟提示。
- 状态持久化：当前队列、位置、播放模式、输出设备；崩溃后恢复。
- 单实例：D-Bus/Unix socket；CLI 控制。

### 6.6 系统集成

- **MPRIS2**：`org.mpris.MediaPlayer2`，提供 Metadata/PlaybackStatus/Position/CanSeek/Shuffle/Loop、`Play/Pause/Next/Previous/Seek/SetPosition`。
- **媒体键**：优先走 MPRIS；Wayland 下全局快捷键可用 XDG Desktop Portal `GlobalShortcuts`，或让用户在合成器里绑定。
- **托盘**：StatusNotifierItem（`ksni` / KDE）；GNOME 需要 AppIndicator 扩展，不要假设一定有托盘。
- **通知**：切歌通知可选，走 `org.freedesktop.Notifications`。
- **本地 API**：歌词/状态 HTTP 或 D-Bus，方便 Waybar/Quickshell/Stream Deck 等集成。
- **休眠抑制**：播放时可选 `zwp_idle_inhibit_manager_v1`（仅视频/歌词全屏时更合理）。

---

## 7. 高级音效（非 AI）

### 7.1 建议的 DSP 链顺序

```
输入增益/ReplayGain
  → 参数 EQ / 图形 EQ
  → 高低架 / 低频增强
  → crossfeed（耳机）
  → 立体声宽度 / M-S
  → 压缩/限幅（可选）
  → 重采样（仅必要时）
  → 抖动（降位深时）
  → 输出
```

原则：**任何效果都必须可 bypass**；bit-perfect 模式下整条链跳过；所有增益变更做平滑（避免 zipper noise）；内部留 -6dB headroom，末端限幅。

### 7.2 EQ

- 10 段图形 EQ（ISO 31Hz–16kHz）作为默认；参数 EQ（peaking/shelf/HP/LP，Fc/Q/Gain）作为进阶。
- RBJ Audio EQ Cookbook 双二阶滤波器，级联；系数随采样率重算。
- 支持 **AutoEQ 导入**：
  - `Preamp: -6.2 dB`
  - `Filter 1: ON PK Fc 105 Hz Gain 5.5 dB Q 0.70`
  - GraphicEQ 文本
- 预设按输出设备/耳机保存；导入/导出；A/B 对比。
- 注意：EQ 会破坏 bit-perfect；UI 要明确提示。

### 7.3 响度

- ReplayGain 2.0：track/album 增益 + peak；播放时预增益 + 峰值限幅。
- 没有 RG 标签时，后台用 EBU R128 扫描（`ebur128` crate / `libebur128`），存 integrated LUFS、LRA、true peak。
- 可选“统一到 -18/-16/-14 LUFS”，但不要默认强制，尊重用户。
- true peak 限幅器：lookahead、attack/release、避免泵动；对古典/动态大的素材保守。

### 7.4 crossfeed / 空间

- bs2b（easy/medium/hard）或 Jan Meier 算法；对耳机长时间聆听更友好。
- 立体声宽度（M/S）要有限制，避免相位问题。
- 卷积/HRTF 后置；需要分区 FFT 卷积、IR 管理、延迟补偿，CPU/复杂度高。
- 不建议第一版做“空间音频”，收益/成本比低。

### 7.5 重采样 / 抖动

- soxr（VHQ）质量最好；rubato（Rust）够用；speex 更轻。
- 只在源采样率 ≠ 输出采样率时启用；显示“正在重采样 44.1→48”。
- 降位深（如 f32→S16）时加 TPDF dither；24/32bit 输出通常不需要。

### 7.6 插件宿主（后置）

| 格式 | 许可证/生态 | 建议 |
|---|---|---|
| **CLAP** | MIT，现代，易宿主 | 首选 |
| **LV2** | 开放标准，lilv/suil | 次选 |
| **VST3** | SDK/授权需评估 | 后置，注意许可 |
| **AU** | macOS | 本项目不需要 |

插件要跑在**独立进程/沙箱**里，避免崩溃/实时线程违规；做延迟补偿、参数状态保存、bypass。

---

## 8. 界面与交互

### 8.1 信息架构

- 侧栏：曲库（专辑/艺术家/流派/最近添加）、播放列表、队列、设置。
- 主区：网格/列表/详情（专辑/艺术家）、搜索。
- 底部：封面、标题/艺术家、传输控制、进度、音量、输出、歌词/全屏、队列。
- 全屏歌词：舞台视图；可切换主题/字体/翻译/背景。
- 悬浮歌词：独立窗口/独立进程；透明度、字体、颜色、位置、点击穿透、锁定。
- 迷你模式/歌词条：单行紧凑。

### 8.2 主题系统

- 设计 token：背景/表面/文本/强调色/圆角/阴影/模糊强度/动画时长。
- 两套来源：
  1. **封面取色**（默认）：主色 + tonal palette + 对比度校正；
  2. **预设主题**（Folia 风格）：固定配色 + 动效参数 + 背景类型。
- 主题切换用 OKLab 插值；尊重“减少动态效果”；支持导入/导出主题 JSON。
- 字体：CJK 字体回退链、可变字体、字号缩放；用户可指定主字体/歌词字体。

### 8.3 歌词渲染实现（Qt 路线）

- **MVP**：按词拆成多个 `Text`/`Label`，用 `clip`/`opacity` 做逐字高亮。简单，但换行和对齐难。
- **推荐**：自定义 `QQuickItem` + `QTextLayout`：
  - `QTextLayout` 负责排版/换行/字形位置；
  - `QSGGeometryNode` 绘制字形或文本纹理；
  - 用裁剪矩形/渐变实现逐字填充；
  - 缓存 layout，只在宽度/字体/文本变化时重排。
- **Folia 级效果**：`ShaderEffect`（GLSL/WGSL）、`MultiEffect`（blur/shadow）、`QtQuick.Particles`、`QtQuick3D`（透视/景深）；背景用预模糊封面纹理 + 渐变网格。
- 性能：避免每帧 `QQuickPaintedItem` 重绘；避免 QML 属性绑定风暴；用 C++ model；只在可见时跑 60fps，不可见/暂停降帧。

### 8.4 控制与可达性

- 键盘：空格播放/暂停、方向键 seek/音量、`Ctrl+F` 搜索、`L` 歌词、`F` 全屏、`Esc` 退出全屏。
- 鼠标：进度条 hover 预览、滚轮调音量（可配）、双击封面全屏。
- 触控板：横向滑动切歌（可选）。
- 可访问性：对比度、焦点环、屏幕阅读器标签、减少动画、字体缩放。
- 搜索：标题/艺术家/专辑/拼音/首字母；即时结果；中文输入法必须正常（Qt/GTK 天然好，自绘框架要重点测 fcitx5）。

---

## 9. Wayland 专项

### 9.1 合成器支持矩阵（layer-shell）

| 合成器 | `wlr-layer-shell` | 备注 |
|---|---|---|
| KWin (KDE Plasma) | ✅ | LayerShellQt 官方支持 |
| Hyprland | ✅ | 常用；窗口规则可兜底 |
| Sway / river / labwc / Wayfire | ✅ | wlroots 系 |
| niri | ✅ | 版本较新 |
| COSMIC | ✅ | Smithay 系 |
| Mir | ✅ | 需确认协议默认开启 |
| **GNOME / Mutter** | ❌ | 只能普通窗口置顶或 XWayland |
| X11 桌面 | ❌ | 用 `_NET_WM_STATE_ABOVE` |

### 9.2 悬浮歌词窗口配方

1. 创建 `wl_surface` + `zwlr_layer_surface_v1`，`layer = overlay`，设置 namespace（如 `lyrics-overlay`）。
2. `set_size`、`set_anchor`、`set_margin`、`set_exclusive_zone(0)`（或 -1，视合成器行为）。
3. `set_keyboard_interactivity(none)`。
4. 先 commit 无 buffer，等 `configure`，`ack_configure` 后再 attach ARGB buffer。
5. 点击穿透：`wl_surface.set_input_region(empty)`；需要拖拽时，设置一个可交互区域，或在指针按下后由客户端改 margin 实现拖动并持久化位置。
6. 多显示器：监听 `wl_output`，每个输出一个 surface；按输出保存位置/缩放；处理热插拔和镜像。
7. 透明：ARGB + premultiplied alpha；不要画不透明背景；关闭窗口阴影/CSD。
8. 模糊：`ext-background-effect-v1`（KWin 6.7+/Mutter）或 `org_kde_kwin_blur`；Hyprland 用 layer rule；没有协议就只做半透明。
9. 空闲抑制：可选 `zwp_idle_inhibit_manager_v1`。
10. 帧回调：用 `wl_surface.frame` 驱动渲染，不要 busy loop；暂停/隐藏时停动画。

### 9.3 GNOME/Mutter 的回退

- 普通 `xdg_toplevel` + 无边框 + 半透明；让用户通过系统窗口菜单（右键/`Alt+Space`）选“Always on Top”。
- 或让**歌词进程**走 XWayland（`QT_QPA_PLATFORM=xcb` / `GDK_BACKEND=x11`），用 `_NET_WM_STATE_ABOVE` 实现置顶；代价是缩放/输入法/壁纸模式差异。
- 不要依赖 `Qt::WindowStaysOnTopHint` 在 Wayland 下生效；Folia 的文档已经明确说明 Chromium 的 Wayland 后端会忽略置顶请求。
- 应用内可检测 layer-shell 是否可用，并显示“当前合成器不支持悬浮置顶，已退回普通窗口”的提示。

### 9.4 其他 Wayland 细节

- **分数缩放**：`wp_fractional_scale_v1` + `wp_viewporter`；按 scale 渲染，文字用逻辑坐标。
- **IME**：`text-input-v3` + `input-method-v2`；Qt/GTK 原生支持；自绘框架要测 fcitx5 光标跟随。
- **剪贴板/拖放**：`wl_data_device`；支持拖入文件/文件夹。
- **窗口装饰**：客户端装饰（CSD）；不同合成器行为不同，别假设有标题栏。
- **截图/录屏**：不是核心；走 XDG Portal。
- **电源**：不可见时停渲染；使用 `wp_presentation` 做帧计时；高刷屏不要固定 60fps 假设。
- **沙箱**：Flatpak 下 layer-shell 可用；音乐目录通过 portal 或 `--filesystem=xdg-music`；MPRIS/托盘需要相应权限。

---

## 10. 媒体库与数据层

### 10.1 SQLite 模型（建议）

```sql
tracks(
  id INTEGER PRIMARY KEY,
  path TEXT UNIQUE NOT NULL,
  dir TEXT, filename TEXT, ext TEXT,
  size INTEGER, mtime INTEGER, inode INTEGER,
  duration_ms INTEGER, bitrate INTEGER,
  sample_rate INTEGER, channels INTEGER, bits INTEGER,
  codec TEXT, container TEXT,
  track_no INTEGER, disc_no INTEGER,
  title TEXT, sort_title TEXT,
  album_id INTEGER, artist_id INTEGER, album_artist_id INTEGER,
  genre TEXT, year INTEGER, date TEXT, compilation INTEGER,
  rg_track_gain REAL, rg_track_peak REAL,
  rg_album_gain REAL, rg_album_peak REAL,
  lufs REAL, true_peak REAL,
  cover_id INTEGER, has_embedded_lyrics INTEGER,
  added_at INTEGER, last_seen_at INTEGER
);

albums(id, title, sort_title, album_artist_id, year, cover_id, track_count, duration_ms);
artists(id, name, sort_name, name_pinyin, name_initials);
track_artists(track_id, artist_id, role, position);
covers(id, hash, source, mime, width, height, thumb_path, palette_json, blurhash);
lyrics(id, track_id, source, format, lang, offset_ms, content, fetched_at, is_manual);
playlists(id, name, created_at, updated_at);
playlist_items(playlist_id, track_id, position);
play_history(track_id, played_at, ms_played);
scan_roots(path, enabled, last_scan_at);
settings(key, value);
```

### 10.2 中文搜索

- FTS5 默认 `unicode61` 不分中文词；可选：
  1. **trigram tokenizer**（SQLite ≥3.34）：适合子串搜索，CJK 友好；
  2. **`libsimple`**：支持中文 + 拼音的 FTS5 tokenizer（C 库，有 Rust 绑定）；
  3. 预处理：把 CJK 字符间插入空格，或存“分词后”的列。
- 额外存 `pinyin_full` / `pinyin_initials`（`pinyin` crate），支持 `zhoujielun` / `zjl` 搜“周杰伦”。
- 排序：`sort_title`（标签优先，其次拼音）。
- 搜结果要能处理多音字/繁简；繁简转换可选（`opencc` 类库）。

### 10.3 扫描器

- `walkdir`/`std::filesystem`，跳过隐藏目录、系统目录、挂载点（可配）。
- 并行读标签（线程池/rayon），每文件超时 + `catch_unwind`，坏文件记录后继续。
- 增量：`size + mtime` 先筛；需要时再 hash（blake3）做移动/重复检测。
- 监听：inotify（`notify`），debounce 500ms；扫描期间暂停监听；处理 rename。
- 封面：内嵌优先 → 同目录图片；生成 256/512 缩略图（WebP/AVIF）+ palette + blurhash。
- 响度分析：低优先级队列，后台慢慢跑，结果持久化。
- DB 写入：单写线程 + 批量事务；UI 只读连接；WAL 模式。
- 进度/取消：扫描任务可暂停/取消；UI 显示阶段和计数。
- 大库：10 万级曲目要测启动、搜索、滚动、内存；避免一次性加载所有封面。

---

## 11. 架构与进程模型

### 11.1 推荐拓扑

```
┌────────────────────┐        Unix socket / JSON-RPC        ┌─────────────────────┐
│  UI 进程            │ <──────────────────────────────────> │  引擎进程 (core)     │
│  Qt/QML 或 iced     │        事件流 + 请求/响应              │  ├─ 媒体库/扫描      │
│  ├─ 主窗口          │        可选共享内存（频谱/波形）        │  ├─ 标签/封面        │
│  ├─ 歌词浮窗        │                                       │  ├─ 歌词解析/匹配    │
│  └─ 托盘/设置       │                                       │  ├─ 播放/队列        │
└────────────────────┘                                       │  ├─ DSP              │
                                                             │  └─ MPRIS/本地 API   │
                                                             └──────────┬──────────┘
                                                                        │
                                                                 ALSA / PipeWire
```

**为什么拆进程：**

- UI 崩溃不影响播放；引擎崩溃可被 UI 重启。
- 可加 CLI/TUI/面板插件/本地 API，不需要重编 UI。
- 音频线程和 UI 事件循环彻底隔离。
- 便于测试：引擎可以 headless 跑。

**代价：** IPC 设计、状态同步、打包多一个二进制。个人项目可以先把引擎做成库，接口稳定后再拆进程。

### 11.2 IPC 设计

- 传输：Unix domain socket；消息用长度前缀 + bincode（Rust）或 JSON Lines（跨语言/调试友好）。
- 请求：`{id, method, params}`；响应：`{id, ok, result|error}`。
- 事件：`state_changed`、`position`、`track_changed`、`queue_changed`、`scan_progress`、`lyrics_changed`。
- 位置更新：30–60Hz 推送或 UI 拉取；不要每帧发大对象。
- 频谱/波形：共享内存 + seqlock，或低频推送降采样后的数组。
- 版本协商：`hello` 带协议版本；未知字段忽略。
- 幂等：命令带 id，重连后可查询状态恢复。

### 11.3 线程模型

| 线程 | 职责 | 纪律 |
|---|---|---|
| 音频回调 | DSP + 写设备 | 无锁、无分配、无 syscall |
| 解码 | 解码/预读/seek | 可阻塞；向下游写环形缓冲 |
| 扫描池 | 遍历/读标签/封面 | 有界并发；可取消 |
| 网络 | 歌词/封面获取 | tokio/async；超时/重试 |
| DB 写 | 批量事务 | 单写者 |
| UI | 渲染/输入 | 不阻塞；不直接碰音频状态 |

### 11.4 错误与崩溃

- 解码失败：跳过并记录，继续队列；UI 提示。
- FFmpeg 子进程：崩溃只影响当前文件；重启进程。
- Rust：`catch_unwind` 包住解码/解析；音频线程 panic = 致命，必须避免。
- 日志：`tracing`（Rust）/ `qCDebug`（Qt）；结构化、可关闭；不要记录用户路径以外的隐私。
- 断言：debug 可用，release 不要依赖。

---

## 12. 关键风险清单（按优先级）

1. **GNOME 没有 layer-shell**：悬浮歌词无法原生置顶。必须做普通窗口/XWayland 回退，并在 UI 里解释。
2. **Wayland 没有 xdg-shell 置顶**：不要浪费时间为普通窗口实现“置顶”；用 layer-shell 或合成器规则。
3. **中文 LRC 编码**：GBK/UTF-16/无 BOM；不做启发式就会满屏乱码。
4. **ID3v2.3 伪 Latin-1**：声明与内容不一致；需要“解码失败再猜”的兜底。
5. **gapless**：`rodio` 有间隙；MP4/AAC 没有现成 gapless；必须自建管线或接受交叉淡化。
6. **音频时钟 vs 系统时钟**：歌词漂移的头号原因；必须用输出帧数。
7. **PipeWire 默认重采样**：bit-perfect 需要配置；否则 44.1kHz 会被拉到 48kHz。
8. **DSD**：PipeWire 不原生；DoP 需要 ALSA 独占；音量处理容易出错。
9. **文字排版抖动**：逐字高亮时换行/字重变化导致布局跳动；需要固定行高 + 缓存 layout。
10. **CJK 断行/禁则**：长句、标点、括号；Qt 的 `QTextLayout` 能帮一部分，仍要测。
11. **IME**：自绘 UI 在 Wayland 下 fcitx5 光标跟随/预编辑是常见坑；Qt/GTK 最稳。
12. **全屏模糊的功耗**：每帧高斯模糊会烧 GPU/电；预生成模糊纹理。
13. **大曲库/inotify 风暴**：网络挂载、批量拷贝、重复事件；debounce + 增量。
14. **QML/GTK 线程亲和**：UI 对象只能在主线程碰；音频线程只发消息。
15. **FFmpeg 许可证/崩溃**：子进程隔离；LGPL/GPL 合规；不要静态链 GPL 部分。
16. **歌词版权/API ToS**：在线源只做可选；不要随包分发歌词；尊重平台条款。
17. **多显示器/分数缩放**：per-output surface、scale、位置持久化。
18. **托盘**：GNOME 默认没有 StatusNotifierItem；不要把它当唯一入口。
19. **标签写入损坏**：原地更新失败要回滚；先备份/写临时文件；保留未知帧。
20. **主题性能**：封面取色/模糊在扫描时做，不要切歌时卡 UI。

---

## 13. 分阶段路线

### Phase 0：骨架与播放
- CMake/Cargo 工程；SQLite schema；扫描器；lofty/TagLib 读标签；封面提取；基础列表。
- 解码（Symphonia）+ 输出（cpal/ALSA）+ 队列 + seek + 音量。
- MPRIS + 单实例 + 基础 CLI。

### Phase 1：歌词与浮窗
- LRC/增强 LRC 解析；编码检测；统一歌词模型。
- 主界面歌词条 + 全屏歌词（先做行级，再做逐字）。
- layer-shell 浮窗：透明、点击穿透、拖拽、字体/颜色/位置、锁定。
- 音频时钟同步；offset 调整。

### Phase 2：曲库与视觉
- 专辑/艺术家/流派/搜索（FTS5 + 拼音）；播放列表；封面网格。
- 封面取色主题 + 预模糊背景；暗/亮；主题过渡。
- 设置、托盘、快捷键、通知。

### Phase 3：音质与格式
- EQ（图形 + 参数 + AutoEQ）、ReplayGain/EBU R128、crossfeed、限幅。
- gapless + crossfade；输出设备选择/热插拔；bit-perfect 模式。
- FFmpeg 旁路：APE/DSD/WMA/HE-AAC；CUE 虚拟分轨；DSD→PCM/DoP。

### Phase 4：进阶
- QRC/YRC/KRC/TTML/Lyricify 全格式；在线歌词（LRCLIB/AMLL）；翻译/背景人声/对唱。
- 多主题/Shader 背景/粒子；歌词编辑器/校准。
- CLAP/LV2 插件宿主（沙箱）；卷积/HRTF。
- 打包（Flatpak/deb/rpm/AUR）、性能优化、模糊测试。

---

## 14. 依赖清单

### 14.1 Rust（核心）

| 用途 | crate |
|---|---|
| 解码 | `symphonia`（含 `all-codecs`/`all-formats`） |
| 标签 | `lofty` |
| 输出 | `cpal`（ALSA）；`pipewire`（可选） |
| 重采样 | `rubato`（或绑定 soxr） |
| 响度 | `ebur128` |
| DSP | `biquad` / 自写 RBJ；`rustfft` |
| 无锁缓冲 | `rtrb` / `ringbuf` |
| 并发 | `crossbeam`、`rayon` |
| 异步/网络 | `tokio`、`reqwest` |
| DB | `rusqlite`（bundled + FTS5） |
| 文件监听 | `notify` |
| 遍历 | `walkdir` |
| 哈希 | `blake3` |
| 图像 | `image` |
| 取色 | `color-thief`、`material-color-utilities` |
| 编码检测 | `chardetng`、`encoding_rs` |
| 拼音 | `pinyin` |
| 序列化 | `serde`、`bincode` |
| 日志/错误 | `tracing`、`thiserror`、`anyhow` |
| MPRIS | `mpris-server` / `souvlaki` |
| 托盘 | `ksni` |
| D-Bus | `zbus` |
| Qt 桥 | `cxx-qt`（可选） |
| 命令行 | `clap` |

### 14.2 C++（Qt 路线）

| 用途 | 库 |
|---|---|
| UI | Qt 6（Core/Gui/Quick/QuickControls2/WaylandClient） |
| 图层 | LayerShellQt |
| 解码 | FFmpeg（libavformat/libavcodec/libswresample） |
| 标签 | TagLib |
| 响度 | libebur128 |
| 重采样 | soxr |
| DB | SQLite3（FTS5） |
| 构建 | CMake + pkg-config / vcpkg / Conan |
| 测试 | Catch2 / Qt Test |

### 14.3 可选

- `ffmpeg-sidecar` / 自写子进程管理
- `libopus`（Symphonia Opus 适配器）
- `libcue`（CUE 解析）或自己解析
- `lilv`/`suil`（LV2）、CLAP SDK
- `opencc`（繁简转换）
- `chromaprint`（重复检测，后置）

---

## 15. 许可证备忘

| 组件 | 许可证 | 注意 |
|---|---|---|
| Folia | AGPL-3.0 | 不要复制代码到非 AGPL 项目 |
| Qt 6 | LGPLv3 / 商业 | 动态链接、允许重链接；Flatpak 可行 |
| FFmpeg | LGPL-2.1+ / GPL（取决于编译） | 不要静态链 GPL 部分；子进程更干净 |
| TagLib | LGPL / MPL | 动态链接 |
| Symphonia | MPL-2.0 | 文件级 copyleft；链接无碍 |
| lofty | MIT/Apache-2.0 | 宽松 |
| libebur128 / `ebur128` | MIT | 宽松 |
| soxr | LGPL | 动态链接 |
| Rubber Band | GPL | 避免直接链；需要就隔离 |
| gtk4-layer-shell | MIT | 宽松 |
| LayerShellQt | LGPL（以仓库为准） | 动态链接 |
| iced | MIT | 宽松 |
| Slint | GPLv3 / 商业 / 免版税 | 注意授权 |
| material-color-utilities | Apache-2.0 | 宽松 |
| AutoEQ 数据 | 见项目说明 | 测量数据/曲线来源不同，商用前核对 |

> 个人自用通常不是问题；一旦分发（Flatpak/发行版仓库），就要按上述许可证合规。

---

## 16. 参考资料

- Folia：<https://github.com/chthollyphile/folia-major>（技术说明：`docs/technical.md`）
- Waylyrics：<https://github.com/waylyrics/waylyrics>
- kotonoha：<https://github.com/locez/kotonoha>
- lyrica：<https://github.com/chiyuki0325/lyrica>
- fooyin：<https://github.com/fooyin/fooyin>
- Symphonia：<https://github.com/pdeljanov/Symphonia>
- lofty：<https://github.com/Serial-ATA/lofty-rs>
- cpal：<https://github.com/RustAudio/cpal>
- ebur128：<https://github.com/sdroege/ebur128>
- gtk4-layer-shell：<https://github.com/wmww/gtk4-layer-shell>
- LayerShellQt：<https://github.com/KDE/layer-shell-qt>
- wlr-layer-shell 协议：<https://wayland.app/protocols/wlr-layer-shell-unstable-v1>
- ext-background-effect-v1：<https://wayland.app/protocols/ext-background-effect-v1>
- Lyricify 歌词格式规范：<https://github.com/WXRIW/Lyricify-App/blob/main/docs/Lyricify%204/Lyrics.md>
- AMLL TTML DB：<https://github.com/amll-dev/amll-ttml-db>
- Material Color Utilities（Rust）：<https://docs.rs/material-color-utilities>
- color-thief-rs：<https://github.com/RazrFalcon/color-thief-rs>
- AutoEQ：<https://github.com/jaakkopasanen/AutoEq>
- PipeWire：<https://pipewire.org/>
