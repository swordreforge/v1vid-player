# 快速开始

[English](Quick-Start) | **中文**

## 系统要求

v1vid 首先面向 **Linux + Wayland**，目标合成器为 **niri**（wlr-layer-shell）。

运行时需要：

- PipeWire（`libpipewire-0.3`）和 ALSA（构建时需要 `libasound2-dev`）
- `wayland-client`
- SQLite（构建时由 `rusqlite` 捆绑）
- 输出选择 / 原生 DSD 相关命令：`pactl`、`pw-dump`、`pw-cli`、`pw-link`
- 字体选择器需要 `fc-list`

可选：

- LETECIEL USB DAC，以及 `docs/70-leteciel-dac.rules` 中的 udev 规则，用于启用「设备」页的硬件控制。

## 安装

### Linux 预编译包

GitHub Releases 提供：

- `x86_64` 和 `aarch64`
- glibc 与 Alpine musl

`riscv64` glibc 目前是手动 QEMU 验证，不是常规发布产物。

解压后把 `usr/` 目录中的文件安装到系统，或在源码目录执行：

```bash
./scripts/package.sh target/release/v1vid /tmp/v1vid-x86_64.tar.gz
sudo cp -a dist/v1vid-*/usr/ /
```

打包会安装可执行文件、桌面入口、hicolor 图标、AppStream 元数据、LETECIEL udev 规则和许可文件。详见[打包文档](https://github.com/swordreforge/v1vid-player/blob/main/docs/packaging.md)。

### Arch Linux / AUR

仓库提供两个 AUR 包：

- `v1vid-bin` — 安装 release tarball。
- `v1vid` — 使用发行版稳定版 Rust 从源码构建。

### 从源码构建

实际需要 **Rust 1.95+**（当前 WavPack/APE 依赖的要求）。

```bash
cargo build --release
cargo build --release -p v1vid-lite   # 可选：纯 CPU 轻量伴随程序
```

## 启动

```bash
v1vid open       # 显示主窗口；没有 daemon 时自动启动
v1vid daemon     # 引擎 + 托盘 + 子进程管理
v1vid ui         # 完整 iced 主窗口（通常由 daemon 拉起）
v1vid lyrics     # 桌面歌词浮层
v1vid ctl ...    # 控制正在运行的 daemon
v1vid-lite       # 纯 CPU 伴随窗口；需要时自动启动 daemon
```

桌面入口执行的是 `v1vid open`。同一个会话只能运行一个 daemon；第二个 daemon 会拒绝启动，避免抢占控制 socket 并重新打开音频设备。

## 第一次使用

1. 执行 `v1vid open` 或从应用菜单启动 v1vid。
2. 添加音乐目录：
   - 在界面中：设置 → 曲库 / 扫描目录。
   - 或在终端执行：`v1vid ctl roots add /path/to/music`（保存配置并立即开始扫描）。
   - 没有配置目录时，默认使用系统音乐目录（Linux 为 `~/音乐` 或 `~/Music`，Windows 为 `%USERPROFILE%\Music`）。
3. 等待扫描完成。索引时会读取标签和内嵌封面；同目录封面默认关闭（`strict_covers`）。
4. 打开「曲库」查看封面墙，或打开「播放」查看播放页与同步歌词。

界面截图见[截图](Screenshots-zh)。

## 可选：LETECIEL DAC

复制 udev 规则并重新加载：

```bash
sudo cp docs/70-leteciel-dac.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules
sudo udevadm trigger
```

没有该规则时，「设备」页仍会显示 USB 身份信息，但会提示 USB 权限受限。

## Windows（实验性）

Windows 由单独的工作流构建，压缩包包含 `v1vid.exe`、无控制台的 `v1vid-ui.exe`、`v1vid.ico` 和许可文件。用 `v1vid.exe daemon` 启动 daemon；supervisor 会优先使用 `v1vid-ui.exe` 作为 UI 子进程。在依赖 Windows 音频功能前请先阅读[平台说明](Platform-Notes-zh) — 目前仍缺少真实硬件验证，且构建未签名。
