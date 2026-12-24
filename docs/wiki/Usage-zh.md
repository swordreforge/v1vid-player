# 使用指南

[English](Usage) | **中文**

## 主窗口

播放、歌词舞台和壁纸模式的截图见[截图](Screenshots-zh)。

顶栏和底栏浮在当前页面之上，鼠标靠近对应边缘时出现。顶栏包含 wordmark、页面标签、搜索和曲库操作；底栏包含进度、播放控制、循环/交叉淡化/DSD/EQ/ReplayGain/crossfeed 开关和音量。

主要页面：

- **播放** — 封面、标题/艺术家/专辑、加入歌单按钮、同步歌词面板和播放控制。
- **曲库** — 封面墙、专辑/艺术家分组、搜索和专辑详情页。
- **均衡** — 页内分「参数均衡」和「空间」两部分；窗口宽度小于 980 px 时隐藏，设置页仍保留入口。
- **设备** — 输出 sink 选择，以及检测到 LETECIEL DAC 时的硬件控制。
- **设置** — 曲库目录、封面、扫描、输出质量、DSD、等响补偿、ReplayGain、空间处理开关、默认页面、字体/文字缩放、主题、水印、窗口模式、安全边距等。
- **关于** — 构建版本/提交/时间、MIT 许可和第三方 crate 列表及完整许可原文。
- **壁纸** — 仅壁纸模式下出现；除工具栏外隐藏界面并清空表面，让桌面壁纸透出。

搜索是每个页面都可用的浮动面板。打开专辑时会保留当前搜索词：匹配行会高亮，并自动滚动到第一条匹配项。

## 曲库、队列与歌单

- 在 设置 → 曲库 中增删扫描目录，或使用 `v1vid ctl roots add <path>` / `v1vid ctl roots remove <path>`。
- 移除扫描目录只会停止后续扫描，已索引的曲目行会保留。
- 设置 → 封面严格模式切换 `strict_covers` 并重新扫描：开启（默认）只使用内嵌封面；关闭后允许使用曲目目录中的同目录封面文件。
- 工具栏打开队列抽屉：第一页是实时队列（点击跳转），第二页是歌单。
- 歌单支持保存当前队列、新建、删除、打开、从某行播放、移除条目。缺失文件会保留在歌单中，播放时跳过。
- 专辑页中同一首歌的音质变体合并在同一行并显示音质标签。默认选择遵循 `quality_preference`（`lossless` 或 `bitrate`）；手动选择在当前 UI 会话内有效。

## 歌词与浮层

- 将 `.lrc` 文件放在曲目同目录（同基本名，或 CUE 的媒体文件旁）即可使用本地同步歌词。支持 UTF-8/UTF-16/GBK/GB18030 编码检测。
- 没有本地歌词时，v1vid 会在后台请求 `api.vkeys.cn`，并缓存到 `~/.cache/v1vid/lyrics/`。
- 播放页中当前行固定在中间；滚轮浏览会临时保持视图 3 秒。点击歌词行可跳转到对应时间。
- Linux/Wayland 桌面歌词浮层：

```bash
v1vid ctl lyrics on
v1vid ctl lyrics off
v1vid ctl lyrics overlay
v1vid ctl lyrics background
```

壁纸模式下，`background` 层歌词位于壁纸表面下方；需要同时看见时使用 `overlay`。

## 均衡与空间处理

打开「均衡」，在页面顶部选择「参数均衡」或「空间」。

### 参数均衡

- 拖动滑条会以 60 ms 预览；松开后写入 `config.json`。
- 在曲线上拖动频段圆点；点击空白处新建频段并拖动；圆点上滚轮调 Q，Shift+滚轮调增益，方向键微调选中频段。中键拖动平移，滚轮围绕光标缩放。
- 预设可保存、重命名、删除、从 AutoEQ `ParametricEQ.txt` 导入，并可绑定空间预设。
- 动态段提供电平相关 Cut/Boost：阈值、比率、启动/释放、范围和检测 Q。

### 空间

- 空间增强：宽度/平衡、低频单声道、crossfeed 预设，以及高级矩阵/M-S 声道均衡。
- HRTF 双耳：选择 KEMAR Normal/Large、Meta SS2 A/B，或导入自定义 `.sofa`；可调干湿比、前级、虚拟扬声器夹角和仰角。
- 房间校正：导入 WAV/AIFF/AIFF-C 脉冲响应；可调干湿比、前级、预延迟、声道模式和归一化。
- 空间预设支持异步保存/加载/重命名/删除，并携带 IR/HRTF 配置。IR/HRTF 加载失败会保留之前的可用配置并显示错误。
- `bitperfect`、DoP 和原生 DSD 会旁路整个空间处理与 EQ。

## 主题、水印与歌词舞台

用户自定义文件位于数据目录（Linux 为 `~/.local/share/v1vid/`）：

- `themes/<name>.json` — UI 主题，在 设置 → 主题 选择。仓库中的 `assets/themes/midnight.json` 是完整示例。主题可以接管配色，也可以继续跟随封面/桌面配色，并调整面板/毛玻璃/墙面的透明度。
- `ui.json` — UI 偏好，包括 `watermark`、`view`、`eq_section`、字体/文字缩放、窗口模式和舞台场景。
- `scenes/` 与 `shaders/` — 歌词舞台场景和 GLSL 背景。舞台页带场景编辑器和着色器工作台；schema 与支持的 GLSL 子集见 `docs/lyrics-stage.md`、`docs/scene-fields.md`、`docs/shader-support.md`。

水印会绘制在「播放」、专辑详情和表单页，但不会出现在封面墙、歌词舞台和「壁纸」页。

## 壁纸模式

在 设置 → 显示模式 选择「壁纸层」（或设置 `ui.json.window_mode = "wallpaper"`）。Linux 下会创建 namespace 为 `v1vid`、`exclusive_zone = -1` 的 layer-shell 底层表面；在 niri 中会被平铺窗口覆盖，只在可见区域响应交互。Windows 下使用实验性的 `WorkerW` 宿主挂在桌面图标后方。详见[平台说明](Platform-Notes-zh)。

## CLI

常用命令：

```bash
v1vid ctl status
v1vid ctl play /path/to/song.flac
v1vid ctl next
v1vid ctl seek 42000
v1vid ctl quality follow       # fixed48 / follow / bitperfect
v1vid ctl dsd auto             # auto / pcm / native / dop
v1vid ctl volume 0.6
v1vid ctl output set <sink>
v1vid ctl analyze              # 后台 EBU R128 扫描
v1vid ctl lyrics on            # 切换桌面歌词浮层
v1vid ctl quit
```

完整命令列表（EQ/空间、DAC、队列、目录、等响、ReplayGain）见 [docs/cli.md](https://github.com/swordreforge/v1vid-player/blob/main/docs/cli.md)。

## `v1vid-lite`

直接运行 `v1vid-lite`。它使用同一个 daemon 和 IPC，缺少 daemon 时会自动启动，并在一个窗口里提供 曲库 / 队列 / 歌单 / 歌词 标签页。点击曲库行会从该索引播放整个曲库队列；点击队列行跳转；点击歌单行从该索引播放；点击歌词行跳转。
