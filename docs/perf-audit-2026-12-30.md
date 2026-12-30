# v1vid 性能审计：cargo-perf 与 perf 采样（2026-12-30）

- 日期：2026-12-30
- 范围：`crates/v1vid-core`、`crates/v1vid-ui`、`crates/v1vid`；重点覆盖播放/解码、扫描、UI 和子进程开销。
- 方法：
  1. `cargo-perf 0.6.0 check .` 静态规则扫描（仅作粗筛）。
  2. 本机临时 profiling 构建：`RUSTFLAGS` 追加 `-C force-frame-pointers=yes -C debuginfo=1 -C strip=none`，保留帧指针/符号；`CFLAGS`/`CXXFLAGS` 追加 `-fno-omit-frame-pointer -mno-omit-leaf-frame-pointer -g`。不修改仓库 profile。
  3. `perf record -g --call-graph fp -o /tmp/... -- .../v1vid daemon`，录制期间由用户实际操作播放/切歌/窗口/设备页面，继承采样 `v1vid ui` 及子进程；共 **68.14 秒、27862 个样本**（每事件 4000 Hz，约 7 核·秒活跃 CPU）。

## 1. cargo-perf 结论

- 共 27 error + 1251 warning；`--strict` 为 0。
- 27 个 `n-plus-one-query` 全是误报：把 `Atomic*::load()` 和 `HashSet::insert()` 识别成数据库查询。
- 其余命中集中在一次性工具路径（`organize/`、`slim/`、`metadata/`）和测试；错误路径的 `format!`、EOF 的 `Vec::new()` 等不在音频热路径。
- 结论：**不按 cargo-perf 清单机械改代码**；它不能替代运行时采样。

## 2. perf 采样总览

采样总样本按进程/组（占总样本）：

| 进程/组 | 占比 | 说明 |
|---|---:|---|
| daemon（`v1vid` 主进程，含所有线程） | 45.6% | scan、decoder、spectrum、data-loop 等 |
| UI 进程（`v1vid ui`，当前窗口） | 33.9% | 实时 UI 主线程、封面解码线程、tokio/clipboard |
| 旧 UI 进程（启动/切换窗口阶段） | 6.8% | 被新窗口替换前的初始化/壁纸 UI |
| `pactl` 子进程（199 个） | 10.6% | 轮询 `player.state` 触发 |
| `pw-dump`（12 个） | 2.1% | 输出解析/设备枚举 |
| `pw-metadata`（5 个） | 0.2% | `clock.force-rate` 写入 |

按命令名（占总样本）：

| Command | 占比 | 典型位置 |
|---|---:|---|
| `v1vid`（UI + daemon 未命名线程） | 37.8% | UI 渲染/封面、daemon 初始化 |
| `v1vid-scan` | 15.6% | 启动前 ~5 秒扫描 1911 文件 |
| `v1vid-decoder` | 10.9% | DSD/FLAC 解码与重采样 |
| `pactl` | 10.6% | 每次 `player.state` 轮询起进程 |
| `data-loop.0` | 7.6% | PipeWire 回调 + `libspa-audioconvert` 重采样 |
| `v1vid-spectrum` | 3.9% | EQ 页静态频谱分析（一次性） |

## 3. 确认的问题与热点

### P0：`player.state` 轮询导致 `pactl` 子进程风暴

- 现象：68 秒内出现 **199 个不同 `pactl` 进程**、2961 个样本（10.6%），另有 `pw-dump` 594（2.1%）、`pw-metadata` 69（0.2%）。
- 根因链：
  1. 配置 `audio_mode = "bitperfect"`，`Player::volume_bypasses()` 恒为真；
  2. UI 周期 tick 调 `request_poll()` -> `api::player_state()`，播放时 500ms 一次；
  3. `Player::state()`（`crates/v1vid-core/src/player.rs`）每次都 `hardware_for_mode(false).and_then(HardwareVolume::read)`；
  4. Linux PipeWire 后端的 `HardwareVolume::read()` 走 `read_sink()` -> `Command::new("pactl").args(["list", "sinks"])`。
- 附带的 `pw-dump`/`pactl` 调用来自输出解析/热插拔刷新，本身频率低；问题集中在 `Player::state()`。
- 修复方向：`state()` 只读缓存；在明确事件（启动/进入 bitperfect、输出变化/热插拔、native DSD/DoP 进出、用户写音量）刷新缓存，禁止在 500ms 状态轮询里起子进程。

### P1：DSD 解码 + 重采样

- `<ChannelFilter>::process_into`（DSD 抽取滤波器）：1879 样本 = **6.7%** 总样本，主要在 DSD 播放期间。
- `<StreamResampler>::push_frames`：584 样本 = **2.1%**（decoder 296 + spectrum 288）。
- PipeWire `libspa-audioconvert.so::do_resample_full_avx2`：1200 样本 = **4.3%**，位于 `data-loop.0` 线程；与源流/图速率协商有关，需确认是否可与 forced clock rate 对齐避免重采样。
- `symphonia_bundle_flac` Rice/LPC 解码合计约 1% 左右；不是首要问题。

### P2：启动扫描

- `v1vid-scan`：4346 样本 = **15.6%**，但集中在录制开始的 ~5 秒（约 1.1 核·秒 CPU，1911 文件）。
- 其中 `SipHash::write` 1087 样本（3.9%），另有 `libc` memcpy 和内核时间；属于启动成本而非持续播放开销。

### P3：UI

- 当前 UI 进程 9444 样本（33.9%）+ 旧 UI 启动进程 1886（6.8%）。
- 分散在文本 shaping/hinting（`harfrust`、`skrifa`、`cosmic_text`）、`iced_wgpu` 文本准备/绘制、`zeno` rasterizer、`App::wall_canvas`，以及封面 JPEG 解码（`zune_jpeg`、`image::thumbnail_exact`）。
- 没有单点主导函数；若用户感知 UI 卡顿，优先按具体操作（开窗/封面墙/EQ 页）再单独采样。

### P4：EQ 静态频谱

- `spectrum::Accumulator::add_window` 542 样本（1.9%）+ 该线程自己的解码/重采样；只在打开 EQ 页时一次性触发，缓存已存在，优先级低。

## 4. 修复顺序

1. **立刻修复 P0 `pactl` 风暴**：缓存硬件音量，状态轮询零子进程；行为变化记录在架构/状态文档。
2. 后续检查 PipeWire 重采样与 v1vid 自身重采样是否重复（bit-perfect/采样率协商）。
3. 启动扫描 SipHash/memcpy 优化（若启动延迟成为问题）。
4. UI 封面/字体与 DSD 滤波器按实际卡顿/CPU 预算再评估。

## 5. P0 修复记录（2026-12-30）

已在同一轮完成：

- `Player::state()` 改为**只读缓存**：通过 `cached_volume_control` 使用 `PlayerState.hardware_volume`，不再调用 `HardwareVolume::read()`；500ms UI 轮询零子进程。
- 新增 `apply_hardware_volume_state` / `Player::refresh_hardware_state` / `Shared::refresh_hardware_state`，只在明确转换时读取一次硬件音量并更新 `volume_control`/`hardware_volume`/`volume`：
  - 进入 `bitperfect`（`set_audio_mode`）
  - 选择/重连输出（`reconnect_output`）
  - 默认输出变化与 native DSD 结束（`Shared::refresh_output`，覆盖 hotplug 与 `NativeAudioGuard` drop）
  - native/DoP 安装专用 mixer（`Shared::set_hardware` 仍只读一次）
  - 用户写硬件音量（`set_bitperfect_volume`/`set_hardware_volume` 直接写缓存）
- 行为边界：外部混音器变化不再由 500ms 状态轮询拉取，而是在上述显式转换/操作时刷新；若以后要求实时跟随外部混音器，应改为事件驱动（PipeWire/Pulse 原生监听），不要恢复轮询子进程。
- 新增 `player/state.rs` 单测覆盖缓存三态选择与 software/unavailable 回退；验证 `cargo test -p v1vid-core` 758 passed/16 ignored、`cargo test -p v1vid-ui` 495 passed/2 ignored、fmt/clippy/rustdoc/Windows 交叉 check 通过。
- 注：`Shared::sync_output_rate` 的 `wait_for_sink_rate` 仍在速率协商的 ~700ms 窗口内每 40ms 调一次 `pactl list sinks`；这是独立的一次性握手路径，不属于 `player.state` 风暴。

## 6. DSD 滤波优化记录（2026-12-30）

- 位置：`crates/v1vid-core/src/decode/dsd/filter.rs`。
- 观察：旧 `push` 每 1 bit 更新 4 级 64 位整数积分器，且 `process_into` 每 bit 走一次 `Option`/`decimate`；perf 中约占 `process_into` 的 62%。新代码保持 4 阶 CIC 数学和 wrapping 语义不变：
  1. `CicStage::push_group` 用 `factor`（8/16/32）位一次更新：将 R 步积分展开为 `B0..B3` 仿射增量，按字节预计算 4/8/16 KiB 表（LSB-first）直接求和，再更新 4 级积分器和 4 级 comb；输出 `sample as i64 as f32 / gain` 与旧路径一致。
  2. 对齐的整组走 `push_group`；`phase != 0` 或字节末尾不足一组时仍走原逐 bit `push`，保证跨块/尾字节行为不变。
  3. FIR `Stage` 固定 ×2 抽取，改为 `skip_next` 布尔相位；`ChannelFilter::decimate` 增加单 stage 快路径；`decimation` 缓存在 `ChannelFilter`，不再每块通过 `Vec` 重算。
- 验证：新增 `filter.rs` 单测，512 组随机字节对 factor 8/16/32 比较 `push_group` 与逐 bit `push` 的 `to_bits`/积分器/comb/phase 完全一致；新增跨块边界与尾字节一致性测试。`cargo test -p v1vid-core --lib decode::dsd::` 全过；`dsd_realtime_factor`（测试 profile，单声道 1s）DSD512 从约 22 ms 降至约 11–13 ms，DSD64 从约 7 ms 降至约 5–6 ms（短时测试有波动）。
- 说明：FIR 255-tap 点积仍是主要剩余开销（新采样中约一半以上），继续压缩空间有限；本轮未改 `simd::dot` 的求和顺序，保持既有数值结果确定性。

## 7. 复现说明

- 本地 profiling 构建命令（临时，不提交）：
  `RUSTFLAGS="-C force-frame-pointers=yes -C debuginfo=1 -C strip=none ..." cargo +nightly build --release --target x86_64-unknown-linux-gnu -Zbuild-std`
- 采集：`perf record -g --call-graph fp -o /tmp/opencode/v1vid-perf.data -- ./target/x86_64-unknown-linux-gnu/release/v1vid daemon`，随后用 `v1vid open` 打开窗口并操作。
- `perf` 需 `kernel.perf_event_paranoid <= 1`（或 root）才能启用 `-g` 采样。
- 采样文件/临时构建产物不进入仓库。
