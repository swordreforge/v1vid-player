# v1vid 进度追踪

最后更新：2026-11-11

- 当前分支：`main`（项目内独立 git 仓库，无 remote）
- 当前阶段：Phase 0 垂直切片可用；播放闭环、gapless/交叉淡化、ID3/封面已接入
- 基线提交：`9433744`（Phase 0: Rust music player with gapless/crossfade playback）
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
  v1vid-core/   配置、SQLite 曲库、扫描/标签/封面、LRC、Symphonia 解码、PipeWire 输出、IPC、supervisor
  v1vid-ui/     iced 主窗口 + iced_exwlshell 悬浮歌词
  v1vid/        单二进制的 daemon / ui / lyrics / ctl / all 角色
```

关键依赖（已实测可编译）：

- `iced 0.14.0`
- `iced_exwlshell 0.21.4`（不要用 `iced_layershell 0.19.1`，其 `iced_exdevtools` 与新版 `winit-core` 不兼容）
- `symphonia 0.6`
- `lofty 0.24`
- `pipewire 0.10.1`
- `rtrb 0.4`
- `ksni 0.3`

## 3. 已完成

### 3.1 曲库与标签

- 默认曲库：`~/音乐`；如果 `config.json` 显式写了 `music_roots`，以配置为准
- 扫描：按扩展名识别 mp3/flac/m4a/mp4/aac/ogg/oga/opus/wav/aif/aiff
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
- UI 正在播放面板显示 190x190 封面缩略图

### 3.3 播放

- Symphonia 解码 → 双声道 → 线性重采样到 48 kHz → i16 → rtrb 环形缓冲 → PipeWire
- PipeWire 节点保持 always-process，避免空闲挂起导致 flush 竞态
- 播放 / 暂停 / 继续 / 停止 / 音量
- seek（Symphonia `SeekMode::Accurate`）
- 队列、上一首/下一首、队列计数
- 循环：off / all / one
- 进度滑块：拖动时本地预览，释放才提交 seek

### 3.4 Gapless 与交叉淡化

- Gapless：自动切歌不 flush 环形缓冲，下一首 PCM 直接追加；标题/位置/队列索引延迟到音频真正到达边界再切换
- 末尾停止用 `finish_at`：等缓冲区里的音频实际播完才把状态改成 stopped
- 交叉淡化：
  - 解码器保留当前曲目末尾 N 秒 PCM
  - 切歌时解码下一首头部 N 秒，与尾部线性混合
  - UI 按钮循环 关 / 2s / 5s
  - CLI 支持任意毫秒：`v1vid ctl crossfade 3000`
  - 手动上一首/下一首仍是立即 flush，不做淡化
- 选线性而非等功率曲线，避免中段叠加 +3dB 造成削波

### 3.5 歌词与 UI

- LRC sidecar 解析，支持基础 LRC 和增强 LRC
- 中文编码探测：UTF-8 / UTF-16 / GBK / GB18030，含中文优先启发式
- `ctl lyric` 获取当前歌词
- iced 主窗口：搜索、曲库列表、正在播放、封面、歌词、进度条、播放控制
- iced_exwlshell 悬浮歌词：底部锚定、透明、点击穿透
- ksni 托盘注册；supervisor 按 state 拉起/关闭 ui/lyrics
- `ctl quit` 干净退出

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
./target/debug/v1vid ctl lyric
./target/debug/v1vid ctl ui on
./target/debug/v1vid ctl quit
```

配置与数据：

- `~/.local/share/v1vid/config.json`：曲库根目录、音量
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

- `cargo test -p v1vid-core`：9 个测试通过
  - LRC 基础/增强解析
  - GBK 编码识别
  - 交叉淡化混合
  - 队列前进/循环
  - 默认曲库为 `~/音乐`
  - 同目录 `cover.jpg` 识别
  - 单张通用图片回退
- clippy 无警告，build 通过

手工验证：

- 两首测试曲 gapless：第一首 6s 播完才切第二首，末尾缓冲播完才 stopped
- 3s 交叉淡化：约 3.4s 切入第二首，总长从 10s 缩短到约 7s
- 录制输出频谱：440Hz 淡出与 660Hz 淡入重叠，过渡区无静音
- 内嵌封面 MP3：提取到缓存并在 UI 显示；同目录封面回退也验证通过

## 6. 已知限制

- 交叉淡化起点依赖曲目 duration 元数据；VBR/异常元数据可能让淡化提前或缩短
- 手动上一首/下一首是立即 flush，不是交叉淡化
- 封面缓存不会自动清理；封面取色/主题未实现
- 重采样仍是线性插值，计划换 `rubato` 或 soxr
- 扫描只 upsert，不删除已不存在的文件；无增量 mtime 优化
- 搜索是 `LIKE`，未做 FTS5 / 拼音
- 歌词只有 LRC；QRC/YRC/KRC/TTML、逐字、翻译、内嵌 USLT/SYLT 未做
- 格式覆盖取决于 Symphonia；APE/DSD/WMA/HE-AAC/Opus 等未验证或不完整
- MPRIS、媒体键、EQ、ReplayGain、crossfeed 未做

## 7. 下一步候选

1. 封面取色 + 主题（从 `cover_path` 提取主色，驱动 UI 强调色/背景）
2. 歌词格式：TTML/QRC 逐字、翻译、内嵌歌词
3. 音质：rubato 重采样、ReplayGain/EBU R128、EQ
4. 曲库体验：FTS5/拼音搜索、增量扫描、删除失效记录
5. 系统集成：MPRIS、媒体键、托盘菜单完善

## 8. 变更记录

| 日期 | 内容 |
| --- | --- |
| 2026-11-11 | Phase 0 骨架、曲库扫描、播放、seek/队列/循环、UI、悬浮歌词、托盘 |
| 2026-11-11 | gapless 连续环形缓冲、线性交叉淡化、边界切换/末尾停止修正 |
| 2026-11-11 | 默认曲库改 `~/音乐`；ID3/FLAC 内嵌封面提取、同目录封面回退、DB 迁移、UI 显示 |
| 2026-11-11 | 增加本进度文档 |
