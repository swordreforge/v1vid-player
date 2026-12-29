# 平台说明

[English](Platform-Notes) | **中文**

## Linux（主要平台）

- **目标环境**：支持 `wlr-layer-shell` 的 Wayland，主要针对 **niri** 开发。GNOME/Mutter 回退尚未实现。
- **音频**：直接使用 PipeWire（`libpipewire-0.3`），并通过 ALSA 做设备控制/混音器访问。输出选择和原生 DSD 需要 `pactl`、`pw-dump`、`pw-cli`、`pw-link`。
- **发布产物**：
  - `x86_64-unknown-linux-gnu`
  - `aarch64-unknown-linux-gnu`
  - `x86_64-unknown-linux-musl`
  - `aarch64-unknown-linux-musl`
  - `riscv64` glibc 目前是手动 QEMU 验证，不是常规发布产物。
- **AUR**：`v1vid-bin`（release tarball）和 `v1vid`（源码构建）。
- **桌面歌词**：透明 layer-shell 浮层，可放在 `overlay` 或 `background` 层；需要 `wlr-layer-shell`。
- **壁纸模式**：layer-shell 底层表面，namespace 为 `v1vid`，`exclusive_zone = -1`；在 niri 中会被平铺窗口覆盖，只在可见区域响应交互。
- **原生 DSD**：PipeWire 直通，带声卡 profile 切换和恢复日志。`dsd_max` 默认 256；某些标称更高码率的硬件可能拒绝 DSD512/1024。
- **LETECIEL DAC**：设备页需要 `docs/70-leteciel-dac.rules`；硬件写入只在停止播放时允许。

## Windows（实验性）

Windows 由单独工作流构建，产物为 `v1vid-x86_64-pc-windows-msvc.zip`，包含：

- `v1vid.exe` — 控制台程序，提供 `daemon` / `ui` / `lyrics` / `ctl` 角色
- `v1vid-ui.exe` — 无控制台 UI 启动器，supervisor 优先使用
- `v1vid.ico` — 内嵌图标
- `README.md`、`LICENSE`、`THIRD_PARTY_NOTICES.md`

代码中已实现：

- WASAPI 共享 fixed48、独占 `follow`、独占 `bitperfect`，以及可选 DoP（DSD64/DSD128；更高码率回退 PCM）。
- 端点硬件音量、热插拔/设备通知。
- 每用户命名管道 IPC，以及保证单 daemon 的命名互斥量。
- 原生托盘（`Shell_NotifyIcon`）：主窗口开关、退出、播放/暂停、上一首/下一首、正在播放提示。
- 实验性 `WorkerW` 壁纸模式，在硬件适配器上使用 DirectComposition 透明。

重要限制：

- 本仓库仍缺少真实 Windows 硬件测试；VM/CI 只做可移植性和链接检查，不是硬件运行验证。
- 桌面歌词浮层**仅支持 Linux**。
- DoP 1.0 最高 DSD128；DSD256/512/1024 走 PCM 路径。
- 输出选择/热插拔/托盘仍需要真实硬件手动验证。
- zip **未签名**。

详见 [docs/cross-platform.md](https://github.com/swordreforge/v1vid-player/blob/main/docs/cross-platform.md)、[docs/wasapi.md](https://github.com/swordreforge/v1vid-player/blob/main/docs/wasapi.md)、[docs/windows-tray.md](https://github.com/swordreforge/v1vid-player/blob/main/docs/windows-tray.md) 和 [docs/windows-wallpaper.md](https://github.com/swordreforge/v1vid-player/blob/main/docs/windows-wallpaper.md)。

## macOS / 其他平台

目前还没有可用的 macOS 后端。项目当前围绕 PipeWire 和 Wayland layer-shell 构建；移植 macOS 需要独立的音频后端、托盘/进程模型以及壁纸/歌词表面方案。

## 已知限制速览

- 输出路由是全局的（修改系统默认 sink），不是按应用隔离；输出恢复后不会自动继续播放。
- 原生 DSD 播放期间会忽略输出切换，直到 DSD 流结束。
- EQ 和空间处理仅作用于 PCM；bit-perfect/DoP/原生 DSD 会旁路软件 DSP。
- 歌词：支持同目录 LRC 和在线查找；尚未支持内嵌 USLT/SYLT、QRC/YRC/KRC/TTML、GNOME 浮层回退或多显示器歌词表面。
- 主题覆盖配色和面板/毛玻璃/墙面透明度，不覆盖所有控件状态；歌词浮层保持固定白色配色，只跟随字体和文字缩放。
- 不支持 WavPack `.wvc` 校正文件；DSD WavPack 支持 DSD64–1024 单/双声道与多声道（按扬声器 mask 下混 stereo；raw/native/DoP 直通仅单/双声道）；不支持 WMA。
- 多 `FILE` 的 CUE 不会展开为虚拟音轨。
- Windows 仍属实验性，本仓库缺少真实硬件验证。

完整已验证行为和限制见 [docs/feature-status.md](https://github.com/swordreforge/v1vid-player/blob/main/docs/feature-status.md)。
