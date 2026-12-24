# v1vid

[English](Home) | **中文**

**面向 Wayland（目标合成器：niri）的本地、歌词优先音乐播放器，使用 Rust 编写。**

v1vid 扫描本地曲库，读取标签、封面和同目录 LRC 歌词，通过 PipeWire 播放；它更注重完整的桌面体验，而不只是一个简单的歌曲列表。

![v1vid 播放页与同步歌词](images/main-window.webp)

主窗口的「播放」页面；完整界面截图见[截图](Screenshots-zh)。

## 包含什么

- **完整 iced 主界面** — 封面墙、带同步歌词的播放页、参数均衡与空间处理编辑器、设备/设置/关于页面、队列与歌单抽屉、跟随封面着色的毛玻璃外壳、主题、水印、歌词舞台，以及透明 layer-shell 桌面歌词浮层。
- **`v1vid-lite`** — 基于 `taut` 的纯 CPU、主窗口优先的轻量伴随程序，适合旧机器或低功耗设备。曲库 / 队列 / 歌单 / 歌词都放在一个扁平窗口里，冷启动时缺少 daemon 会自动拉起。
- **本地引擎 daemon** — 管理 SQLite 曲库、播放引擎、托盘和子进程；各个 UI 通过本地 IPC 与它通信。
- **音频优先功能** — PipeWire 输出、带恢复日志的原生 DSD 直通、Windows DoP、16 段动态参数均衡、空间处理、FIR 房间校正、SOFA HRTF、等响补偿和 ReplayGain/EBU R128。

## 从这里开始

- [快速开始](Quick-Start-zh) — 安装、启动、添加音乐目录。
- [功能一览](Features-zh) — 支持的功能与实验性功能。
- [使用指南](Usage-zh) — 界面页面、歌词、均衡/空间、主题、CLI 与 lite。
- [截图](Screenshots-zh) — 主窗口、壁纸模式、均衡、舞台和 lite 的界面展示。
- [常见问题](FAQ-zh) — 常见问题与数据文件位置。
- [平台说明](Platform-Notes-zh) — Linux 与 Windows 支持状态。

## 项目链接

- [源码仓库](https://github.com/swordreforge/v1vid-player)
- [已验证行为与已知限制](https://github.com/swordreforge/v1vid-player/blob/main/docs/feature-status.md)
- [CLI 示例](https://github.com/swordreforge/v1vid-player/blob/main/docs/cli.md)
- [打包与桌面入口](https://github.com/swordreforge/v1vid-player/blob/main/docs/packaging.md)
- [第三方许可声明](https://github.com/swordreforge/v1vid-player/blob/main/THIRD_PARTY_NOTICES.md)

## 当前状态

v1vid 是一个持续开发中的个人项目。Linux/Wayland 是主要平台；Windows 构建已提供但仍属实验性。当前限制请查看[平台说明](Platform-Notes-zh)和 `docs/feature-status.md`。
