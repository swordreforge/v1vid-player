# 常见问题

[English](FAQ) | **中文**

## 数据、配置和缓存放在哪里？

Linux：

- `~/.local/share/v1vid/library.db` — SQLite 曲库、歌单和歌单条目
- `~/.local/share/v1vid/config.json` — 音乐目录、音量、输出质量、DSD、EQ、空间、等响、ReplayGain、首选输出
- `~/.local/share/v1vid/state.json` — 期望的 UI/歌词状态和待处理表面请求
- `~/.local/share/v1vid/ui.json` — UI 偏好（页面、字体、文字缩放、主题、水印、舞台场景、缩放、窗口模式）
- `~/.local/share/v1vid/themes/`、`scenes/`、`shaders/` — 用户主题、舞台场景、GLSL 背景
- `$XDG_RUNTIME_DIR/v1vid/control.sock` — IPC socket
- `~/.cache/v1vid/` — 封面、歌词、缩略图、毛玻璃背景缓存

Windows 的数据/配置在 `%APPDATA%\v1vid\`，缓存在 `%LOCALAPPDATA%\v1vid\`。

## 为什么有些曲目没有封面？

`strict_covers` 默认开启：只使用内嵌图片。文件没有内嵌封面时，v1vid 故意不会借用目录中的 `cover.jpg` / `folder.jpg` 等文件。

要允许同目录封面，在 设置 → 封面严格模式 中关闭它。该设置会影响索引结果，因此会触发重新扫描。

如果内嵌封面仍未显示，可以检查图片是否以 APEv2 `Cover Art (Front)` 保存 — v1vid 对 WavPack、APE 和 MP3 会显式读取这种条目。

## v1vid 提示已有 daemon 在运行

同一个会话只允许一个 daemon。第二个 daemon 会替换控制 socket 并重新打开音频设备，所以 `v1vid daemon` 在 socket 已有响应时会拒绝启动。

直接使用正在运行的 daemon：

```bash
v1vid open      # 请求现有 daemon 显示主窗口
v1vid ctl quit  # 停止正在运行的 daemon
```

Windows 下通过每用户命名管道互斥量实现同样限制。

## 原生 DSD 没声音、有噪声，或切换了声卡配置

原生 DSD 会在播放时把 ALSA 声卡切到 `pro-audio`，并把 sink 节点设为 passthrough。之前的配置、默认 sink 和节点 id 会先记录到 `native-dsd-restore.json`，播放结束后恢复；如果 daemon 在切换过程中被杀，下次启动会修复声卡。

注意：

- `dsd_max`（默认 256）限制接受的码率。DAC 宣称的最大值不一定是真实能力：有些设备标称 DSD512 但实际只输出噪声。
- 超过上限的文件默认走 FIR→PCM 路径，除非开启 `config.dsd_convert`。转换版会输出真正的 1-bit DSD，但高频噪声比 PCM 差，默认关闭。
- 原生/bit-perfect 模式没有软件音量；只有当前输出支持硬件音量（ALSA/PipeWire `HW_VOLUME_CTRL`、蓝牙 AVRCP 或 Windows 端点）时滑条才变成「硬件音量」，否则显示「无硬件音量」并保持满幅，请使用设备音量键或切回固定/跟随模式。
- 原生尝试失败时，`auto` 会回退到 PCM，不会停留在无声的“播放中”。

强制使用 PCM：

```bash
v1vid ctl dsd pcm
v1vid ctl dsd max 256
```

## 为什么 bit-perfect 下 EQ、空间和等响补偿不生效？

这是设计如此。`bitperfect` 表示“v1vid 内部不重采样、不做 DSP”，不是绕过 PipeWire 的 DMA 直通。软件音量、EQ、空间处理、等响补偿、ReplayGain 和交叉淡化都会被旁路；音量交给 DAC 硬件混音器。如果希望保留原始采样率同时使用软件 DSP，请选择 `follow`。

## 「设备」页能看到 DAC，但控制受限

LETECIEL 页面需要安装随包提供的 udev 规则：

```bash
sudo cp docs/70-leteciel-dac.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules
sudo udevadm trigger
```

没有规则时页面仍显示 USB 身份信息，但会提示 `USB 权限受限`。另外，硬件写入只允许在播放停止时进行。

## 为什么其他应用的输出也被改了？

选择输出会通过 `pactl set-default-sink` 修改 PipeWire/PulseAudio 的**系统默认 sink**，这是全局设置，不是按应用隔离的。v1vid 会把选择的 sink 记为首选，只在启动、首选出现、当前默认缺失或为虚拟 sink 时尝试切回；其他应用主动设置的默认输出会被尊重。

当前输出消失时播放会暂停并显示提示。首选输出回来后提示会变成“按播放继续”，但不会自动恢复播放。

## 歌词不显示

- v1vid 目前只读取同目录 `.lrc` 文件，尚未支持内嵌 USLT/SYLT 标签。
- 将 `.lrc` 放在音频文件旁（或 CUE 的媒体文件旁），并使用相同基本名。
- 没有本地歌词时会后台请求 `api.vkeys.cn`；请检查网络和标题/艺术家/专辑标签。
- 结果缓存于 `~/.cache/v1vid/lyrics/`。
- 尚不支持 QRC/YRC/KRC/TTML 格式。

## 为什么同一首歌出现多行？

这是音质变体（例如 FLAC 和 MP3）。它们在曲库中保留为不同曲目行，但在队列和歌单中会折叠为同一首逻辑歌曲，并优先选择更高质量文件。默认偏好由 `ui.json.quality_preference`（`lossless` 或 `bitrate`）决定；手动点击音质标签的选择只在当前 UI 会话内保留。

## 为什么 CUE 专辑没有分轨？

v1vid 只在 cue 包含单个 `FILE` 且至少有两个带 `INDEX 01` 的音轨时展开虚拟音轨。多 `FILE` 的 "tracks+.cue" 仍按独立文件处理。DSDIFF 的 CUE 片段会走 PCM 路径，以便遵守片段的起止位置。

## 其他格式限制

- WavPack 的 `.wvc` 校正文件不会读取。
- WavPack 中的 DSD 支持 DSD64–1024 单/双声道与多声道（按 WavPack 扬声器 mask 下混 stereo；raw/native/DoP 直通仅单/双声道）。
- AAC 使用 `fdk-aac-rs`（Fraunhofer FDK AAC 许可，见 `THIRD_PARTY_NOTICES.md`）。
- 不支持 WMA。
- DSDIFF 的 CUE 片段不能使用原生 DSD 直通。

## 为什么在 GNOME 上看不到界面 / 歌词浮层？

桌面歌词浮层和 layer-shell 壁纸模式依赖 `wlr-layer-shell`，目标合成器是 niri。GNOME/Mutter 回退尚未实现。如果完整 iced 界面太重，可以尝试 `v1vid-lite`（纯 CPU，不含舞台/壁纸/浮层），它仍使用同一个 daemon。

## 支持 Windows 吗？

Windows 构建已经存在，适合测试，但仍属实验性：

- WASAPI shared/exclusive、bit-perfect、DoP、端点音量、命名管道 IPC、托盘和 WorkerW 壁纸都已在代码中实现。
- 本仓库仍缺少真实 Windows 硬件验证。
- 桌面歌词仅支持 Linux。
- Windows zip 未签名。

详见[平台说明](Platform-Notes-zh)。

## 构建失败或二进制在当前系统跑不起来

- 源码构建需要 Rust **1.95+**（当前 WavPack/APE 依赖的实际要求）。
- Linux 构建需要 PipeWire 和 ALSA 开发头文件（`libpipewire-0.3`、`libasound2-dev`），以及 `wayland-client`。
- musl 产物动态链接 musl/PipeWire，不是完全静态链接。
- 发布二进制保持 baseline x86-64；不要用 `-C target-cpu=native` 作为打包前提。

更多已验证行为和完整限制见 [docs/feature-status.md](https://github.com/swordreforge/v1vid-player/blob/main/docs/feature-status.md)。
