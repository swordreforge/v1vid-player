# v1vid EQ 高级模式与动态 EQ 方案

- 状态：M1 实现完成（步骤 0–4）；M2 响度补偿实现完成，待实机听感确认；M3 步骤 1–6（数据模型/响应、无爆音实时更新、页面与曲线、基础编辑、高级编辑、静态平均频谱）已完成，步骤 7（文档与验收）待补实机听感/长跑记录
- 日期：2026-11-27
- 基线：`24b7bbf`
- 适用范围：`crates/v1vid-core/src/eq.rs`、`crates/v1vid-core/src/player/output.rs`、`crates/v1vid-core/src/config.rs`、`crates/v1vid-core/src/engine/handlers/player.rs`、`crates/v1vid-ui`、`crates/v1vid/src/ctl.rs`
- 目标：在不破坏 bit-perfect / native DSD 语义的前提下，把 EQ 从「10 段固定 peaking + 开关」扩展到「可手动编辑的高级参数 EQ + 每段动态处理」，达到 prosumer / 房间校正级，而不是母带级。

## 决策记录（2026-11-27）

| 项目 | 决定 |
|---|---|
| 动态 EQ 语义 | 先做电平相关；响度补偿放 M2；实时编辑放 M3 |
| 动态模式 | M1 直接做 cut + boost，不只做 cut |
| 高级模式页面 | M3 新建 `View::Eq` 页，与当前歌曲上下文对应 |
| M3 页面入口 | 顶栏加「均衡」tab；`window_width < 980` 时隐藏，设置页「音质」保留入口 |
| M3 首版交互 | 滑条 + 数值显示 + 类型/动态表单 + 曲线圆点拖动改频率/增益；滚轮调 Q 放 M4 |
| M3 预览提交 | 拖动只改本地草稿，音频预览 60 ms 尾随去抖；松手/离开页面立即 `persist=true` |
| M3 预设语义 | 草稿就是当前预设；命名预设是独立快照，「保存为」才写入 `saved` |
| M3 solo | UI 临时状态，只影响预览，不写入 `config.json` |
| M3 采样率 | 曲线按 `PlayerState.output_rate` 设计；停止且无流时回退 48 kHz |
| 灰色频谱 | 当前曲目静态平均频谱，抽样窗口（上限约 96 s 音频），daemon 后台分析并缓存；不做实时频谱，不做 tilemap |
| ISO 参考 | 60 vs 80 phon 差值虚线 + 当前音量实际补偿实线；绝对 ISO 等响曲线不进 ±24 dB 图 |
| 曲线缩放 | 滚轮以光标为中心缩放频率轴；中键拖动平移；双击复位已移除，保留工具栏按钮；框选缩放不做 |
| 曲线直接编辑 | 左键按空白处新建段并拖动，按圆点选中并拖动，指针严格映射到频率/增益；滚轮悬停圆点调 Q，Shift+滚轮调增益，方向键微调选中段；Esc 取消按住中的操作；不做 MCP，`ctl` 与 IPC 已覆盖脚本场景 |
| per-track / per-album 绑定 | 由 M3 延后到 M4：可选功能，默认关闭，未绑定回退全局，绑定数据放 `config.json` |
| 段数 | 先 16 段；数据模型上限 32 段 |
| 静态滤波器 | 引入 `biquad 0.6`（MIT/Apache）；动态段仍用自研 TPT SVF |
| L/R 独立 EQ | 首版只做立体声联动；L/R 独立放到 M3 之后 |
| EasyEffects 导入 | 放到 M3 之后；首版只做 AutoEQ / APO 文本 |
| 独立 crate | 暂不拆，保持 crate-ready module（见第 15 节） |
| 计划阶段 | 先记录决策，不改代码；实现从 M1 步骤 0 开始（见执行进展） |

`View::Eq` 的「与歌曲对应」按当前播放歌曲上下文呈现；per-track / per-album 绑定是**可选功能**，默认关闭，不强制存储。未绑定回退全局预设；绑定数据放 `config.json`，查找顺序 track → album → global，只有显式绑定才存储。

## 执行进展

| 日期 | 里程碑 | 内容 | 提交 |
|---|---|---|---|
| 2026-11-27 | M1 步骤 0 | EQ 系数按实际 stream rate 设计；rate 变化重建；`auto_preamp`/`magnitude_db` 同率；44.1/48/96/192 kHz 单测 | `29d9d70` |
| 2026-11-27 | M1 步骤 1 | 引入 `biquad 0.6`；`FilterKind` 八种 RBJ 类型；AutoEQ LSC/HSC/LPQ/HPQ；旧配置默认 peaking；各类型响应测试 | `44d1075` |
| 2026-11-27 | M1 步骤 2 | `EqBand.dynamic` 占位；`EqConfig.saved/version`；`MAX_BANDS=16`（模型 32）；`player.eq.get/set` 与 preset 增删改查；`ctl eq get/set/band/dyn/preset/flat`；IPC 边界校验 | `0055421` |
| 2026-11-27 | M1 步骤 3 | 动态 cut + boost：TPT SVF 检测/应用、功率包络、6 dB soft-knee、attack/release/range、左右联动、boost headroom、FTZ/DAZ；192 kHz 实测 10 段动态 2.87% 单核 | `d8f66bf` |
| 2026-11-27 | M1 步骤 4 | 文档与许可证：README 决策/限制、AGENTS EQ 架构与许可证段、PROGRESS 记录、THIRD_PARTY_NOTICES 更新 crate 计数（396 含 workspace / 393 第三方）与 biquad 说明 | 本次文档提交 |
| 2026-11-27 | M2 步骤 0 | 定稿响度补偿：ISO 226:2003 相对曲线、音量→衰减映射、30 dB 衰减与 12/4 dB 增益上限、130 Hz low shelf + 10 kHz high shelf、40 ms 平滑、开关放 `ctl loudness` 与设置页「音质」 | `549c6d9` |
| 2026-11-27 | M2 步骤 1 | `equal_loudness.rs`：ISO 226 斜率常数、双 shelf DSP、音量相关增益、平滑/淡出/旁路、13 个单测（曲线、斜率、cap、各采样率、极端输入） | `259688f` |
| 2026-11-27 | M2 步骤 2 | 配置/IPC/CLI/UI 接线：`config.equal_loudness`、`player.loudness[.get]`、`ctl loudness on/off/amount`、设置页「音质」开关、bitperfect/native DSD 旁路 | `259688f` |
| 2026-11-27 | M2 步骤 3 | 开关从底部栏移到设置页「音质」，避免 1100px 下控制栏溢出；`SetLoudness(bool)` 替代循环切换 | `0393b24` |
| 2026-11-27 | M2 步骤 4 | 设置页增加强度滑条（0–100%，松手提交），`PlayerState.loudness_amount` 回显；拖动时本地预览、poll 保留草稿 | `fe27daf` |
| 2026-11-27 | M3 步骤 0 | 计划 `View::Eq`：入口与窄窗口兜底、曲线缓存、60 ms 预览去抖、松手/离开持久化、预设/A-B/undo 语义；拆成 M3-1…M3-7；静态平均频谱、ISO 参考与频率缩放纳入 M3；per-track 绑定、曲线拖拽和实时频谱延后 M4 | 本次文档提交 |
| 2026-11-27 | M3 步骤 1 | 数据模型与响应：`EqBand.enabled`（serde 默认 true，禁用段静态 identity、动态检测关闭）；`EqPreset::response_db` 汇总启用段；`auto_preamp` 复用它；`EqControl::snapshot` + `Player::eq_runtime`；`player.eq.get` 返回运行时预设（`persist=false` 预览可回读） | `504e288` |
| 2026-11-27 | M3 步骤 2 | 无爆音实时更新：30 ms 参数滑音（log 频率/log Q、dB 增益）、每 32 样本 `retune` 保状态、5 ms 结构性淡出/淡入、preamp ramp；`EqControl::apply` 同率走 `queue_preset`，换采样率仍硬重建；`reset` 先应用 pending target；禁用段不参与插值 | `62b95f0` |
| 2026-11-28 | M3 步骤 3 | 页面与曲线：`View::Eq`、顶栏「均衡」（<980 px 隐藏，设置页保留入口）、`eq_editor` 状态、`player.eq.get` 加载、启用/预设加载/平坦、总响应 + ISO 60↔80 phon 虚线 + 当前响度补偿、1-2-5 网格、滚轮缩放/拖动平移/双击复位、只读 band 列表；`EqResponse` 预计算系数、`iso_contour_difference_db`/`EqualLoudness::response_db` 供曲线使用 | `399f745` |
| 2026-11-28 | M3 步骤 4 | 基础编辑：选中段频率/增益/Q 滑条、每段 ON/OFF、60 ms 尾随预览（`persist=false`）、松手/离开/重开页面 `persist=true`、undo/redo（32 层，内存）、预设加载/平坦改为本地草稿并自动开启 EQ；曲线圆点拖动改频率/增益、视口范围读数、窄范围 3 刻度；禁用段保留选中曲线但总响应排除 | `ef29970`、`494da5f`、`25e73da` |
| 2026-11-28 | M3 步骤 5 | 高级编辑：8 种类型按钮（LP/HP/BP/Notch/AllPass 隐藏增益）、动态 Cut/Boost + 阈值/比率/范围/attack/release/检测 Q（自动 = `min(q,1)`）、solo（单段预览不落盘，离开页面恢复全链）、增删段（1 kHz 插入，至少保留 1 段，上限 16）、保存为/重命名/删除预设、A/B 内存快照、AutoEQ 导入路径（错误带行号）；core 179 / UI 51 测试 | `de66789`、`4c60b04` |
| 2026-11-28 | M3 步骤 6 | 静态平均频谱：`spectrum` 模块抽样 8–24 个 4 s 窗口（≤96 s 音频），自研 16384 点 FFT、Hann/50% 重叠、1/24 倍频程 240 点、峰值归一化；静音窗口跳过；daemon 单任务后台线程 + 内存缓存（path/mtime/size/CUE span）；`player.spectrum`；均衡页 500 ms 轮询、换曲清图、独立纵向刻度的灰色区域与「频谱」开关。实测 257.6 s FLAC 首次 0.6 s、缓存 0.1 ms | `02a60cc` |

## 0. 结论

- **可以支持高级模式手动调节 EQ**：16–32 段、全部常用 RBJ 类型、数值输入、曲线、预设、导入导出。
- **可以支持每段动态 EQ**：电平相关，按段独立 threshold/ratio/attack/release/range；M1 直接支持 cut + boost。
- **专业程度**：参数 EQ 接近 Equalizer APO / Roon 的 IIR 引擎；动态 EQ 接近基础版 TDR Nova；整体属于 prosumer / 房间校正级。不是母带级，也不做 VST/CLAP 插件宿主、M/S、多声道、自动化。
- **里程碑**：M1 电平相关动态 EQ（cut + boost）→ M2 响度补偿 → M3 实时编辑（`View::Eq`）。
- **先修一个现有 bug**：EQ 系数固定按 48 kHz 设计，`audio_mode=follow` 时曲线会整体偏移。

## 1. 现状

`crates/v1vid-core/src/eq.rs` 目前提供：

- 10 段固定 RBJ peaking，TDF2 实现，f32 处理
- `preamp_db` + `soft_limit()`（−1 dBFS 软限幅）
- AutoEQ `ParametricEQ.txt` 导入，但只接受 `PK` / `PEAKING`
- 内置 `Leteciel MIRA (JM-1)` preset，默认关闭
- 预设存在 `~/.local/share/v1vid/config.json` 的 `eq` 字段
- `ctl eq on|off|import <file>`；UI 只有底部栏开关

音频路径：

```text
解码线程 → ReplayGain（PCM 进 ring 之前）→ rtrb ring
  → PipeWire 回调：EQ → crossfeed → 音量 → soft_limit → sink
```

约束：

- EQ 在 PipeWire 实时回调里逐样本执行；**不能分配、不能阻塞锁**
- `bitperfect` 模式完全旁路 EQ/crossfeed/软件音量
- native DSD 是独立路径，软件 EQ 不生效
- UI 与 daemon 是两个进程，通过 IPC + `config.json` 同步

已知问题：

- `SAMPLE_RATE = 48_000` 写死。`fixed48` 默认模式没问题；`follow` 模式下 44.1/96/192 kHz 的流会让曲线整体偏移（例如 1 kHz band 在 96 kHz 流上实际约 2 kHz）。
- 只有 peaking，AutoEQ 常见的 `LSC` / `HSC` / `LPQ` / `HPQ` 无法导入。
- 预设切换会重建 biquad、清空状态，可能有轻微 click；拖动参数时也没有平滑。

## 2. 定位与非目标

### 2.1 「动态 EQ」的语义

本方案 M1 中的动态 EQ 指**电平相关**的处理：某个频段超过阈值时自动衰减，低于阈值时（可选）提升。类似 TDR Nova、Pro-Q 的 Dynamic EQ。

另外两项单独排期，不要和动态 band 混在一起：

- **M2：响度补偿**——音量相关的等响曲线，放在音量链路，单独开关。
- **M3：实时编辑**——高级模式 UI、曲线、拖动参数；这是交互层，不是动态处理本身。

如果最终要做的是等响度补偿，不应该占用 M1 的动态 band 实现。

### 2.2 专业层级

| 层级 | 代表 | 本方案 |
|---|---|---|
| 消费级播放器 EQ | 固定 10 段、无 Q、无动态 | 超出 |
| 进阶参数 EQ | Equalizer APO、Roon IIR、EasyEffects | **目标** |
| 动态 EQ | TDR Nova、Pro-Q Dynamic | **基础功能目标**，无 look-ahead / 外部侧链 / 过采样 |
| 母带级 | Pro-Q 4、Crave、Weiss | **不做** |

「母带级」需要的能力：VST3/CLAP/AU 宿主、线性相位、M/S、多声道、过采样、look-ahead true-peak、自动化、工程文件。这些不在播放器范围内。

## 3. 功能范围

### 3.1 简单模式

保留现有用法：

- 底部栏 EQ 开关
- 内置 preset + AutoEQ 导入
- 10 段预设的快速选择
- 不强迫普通用户接触 Q、动态参数

### 3.2 高级模式

高级模式放在 M3 新增的「均衡」页（`View::Eq`），与当前播放歌曲上下文对应；不放进设置页。M1/M2 通过配置文件和 `ctl` 使用，不依赖交互 UI。

功能：

- 16 段起步，数据模型上限 32 段
- 每段可选类型：Peaking、LowShelf、HighShelf、LowPass、HighPass、BandPass、Notch、AllPass
- 每段：频率、增益、Q、启用/旁路、solo
- 每段可选动态参数：模式（cut/boost）、threshold、ratio、attack、release、range、detect Q
- 实时总响应曲线 + 单段曲线；动态段显示 ±range 阴影（M3）
- 数值输入 + 滑条优先；曲线拖动作为后续增强（M3）
- 预设：新建、保存、重命名、删除、加载、A/B、undo、reset（M3）
- 可选：把预设绑定到当前歌曲/专辑（默认关闭；未绑定回退全局；绑定数据放 `config.json`；M3）
- AutoEQ / Equalizer APO 文本导入；APO 文本导出（M1 先做 CLI）
- auto preamp：根据总响应自动留 headroom
- 可选 L/R 独立 EQ（后期）
- 参数平滑：拖动/切换预设不爆音

### 3.3 明确不做

- VST3 / CLAP / AU / LV2 插件宿主
- M/S 处理、多声道、多轨侧链
- 自动化包络、工程文件、离线渲染
- look-ahead true-peak limiter、过采样动态处理
- 线性相位 / FIR / 卷积房间校正（可作为后续独立项目）
- 实时频谱分析仪、麦克风测量、EQ matching（可作为后续增强；M3 的静态平均频谱是只读参考，不是实时分析仪）
- 母带级认证或「专业」营销声明

## 4. 数据模型

### 4.1 类型

| 字段 | 类型 | 默认 | 说明 |
|---|---|---|---|
| `kind` | 枚举 | `Peaking` | 8 种 RBJ 类型 |
| `freq` | f32 | 1000 | Hz；设计时 clamp 到 10 Hz–0.49×fs |
| `gain_db` | f32 | 0 | −24…+24 dB；LP/HP 忽略 |
| `q` | f32 | 1.0 | 0.1…10；shelf/LP/HP 也使用 Q |
| `enabled` | bool | true | 旧配置没有该字段时保持启用 |
| `dynamic` | Option | None | 动态参数；None 表示静态段 |

### 4.2 动态参数

| 字段 | 类型 | 默认 | 范围 |
|---|---|---|---|
| `mode` | 枚举 | `Cut` | `Cut` / `Boost`（Boost 第二步） |
| `threshold_db` | f32 | −24 | −60…0 dBFS |
| `ratio` | f32 | 2.0 | 1…20 |
| `attack_ms` | f32 | 5.0 | 0.5…200 ms |
| `release_ms` | f32 | 100 | 5…2000 ms |
| `range_db` | f32 | 12 | 0…24 dB，最大动态变化量 |
| `detect_q` | Option<f32> | None | None 时用 `min(q, 1.0)` 或固定 1.0 |

### 4.3 预设与配置

| 结构 | 字段 | 说明 |
|---|---|---|
| `EqPreset` | `name`、`preamp_db`、`bands` | 现有结构，保持 |
| `EqConfig` | `enabled`、`preset`、`saved`、`version` | 新增 `saved` 用户预设列表和 schema 版本 |
| `EqProcessor` | 固定数组 `[BandState; MAX_BANDS]` | 回调内不分配 |

兼容性：

- 所有新字段用 serde default；旧 `config.json` 直接加载，旧 band 仍按 peaking、启用、无动态处理。
- `MAX_BANDS` 从 10 提到 16（数据模型上限 32）。预设超过上限时导入报错，不静默截断。
- `EqConfig.version` 用于未来迁移；当前写 1。

## 5. DSP 设计

### 5.1 静态段

- 使用 RBJ cookbook 系数，采用 `biquad 0.6`（MIT/Apache）的 `Coefficients` + `DirectForm2Transposed`，删除 `eq.rs` 里手写的系数代码。
- 系数用 f64 设计；状态默认 f32，高级模式可切换 f64（CPU 仍很低）。
- 设计频率按**实际 stream rate**，不再用常量 48 kHz。
- 频率 clamp 到 `10 Hz…0.49×fs`；44.1 kHz 下 20 kHz 的 shelf 会接近 Nyquist，UI 给出提示。
- `magnitude_db` 保留，改为接收实际采样率；曲线和 auto preamp 共用。

### 5.2 动态段

动态部分不复用 RBJ 系数逐样本重算，而使用固定 TPT SVF + 可变增益的 bell：

```text
g  = tan(pi * f0 / fs)
k  = 1 / Q
a1 = 1 / (1 + g * (g + k))
a2 = g * a1

v3 = x - ic2
v1 = a1 * ic1 + a2 * v3          // bandpass
v2 = ic2 + g * v1
ic1 = 2 * v1 - ic1
ic2 = 2 * v2 - ic2

y = x + (A - 1) * k * v1
```

`A = 10^(dyn_gain_db/20)`。在 f0 处 `k×bandpass` 峰值为 1，所以中心频率增益正好是 `A`。滤波器系数只由 f0/Q 决定，增益可以逐样本变化，稳定且无 zipper。

每段处理（已按实现更新）：

1. 检测：从 pre-EQ 的原始输入取两个 SVF bandpass（左右各一，detect Q 默认 `min(band.q, 1.0)`），把各自输出按 `1/Q_detect` 归一化后取较大者，作为两声道共用的检测量。先分声道滤波再取大，和先取大再滤波相比，单侧强信号不会污染另一侧的频段选择性。
2. 包络：对归一化幅度平方做峰值保持，再按一阶低通得到功率包络；时间常数取 `max(1 ms, 1/f0)`，上限 30 ms，避免低频段以 2×f0 泵动。转 dB 后得到 band 的 RMS 电平。
3. 增益计算：6 dB soft-knee 曲线；cut 传入 `level - threshold`，boost 传入 `threshold - level`，两者共用一个 `slope = 1 - 1/ratio`、上限 `range_db` 的曲线。
4. attack/release：在 dB 域一阶平滑；cut 时目标更小算 attack，boost 时目标更大算 attack。
5. 应用：静态 biquad 输出作为动态 bell 的输入，`y = x + (A-1)×k×bp`。

控制率与实现：

- 每段把电平/gain 的 `log10`/`exp2` 降到约 48 kHz 控制率（44.1/48 kHz 每样本，192 kHz 每 4 样本），两次控制点之间对线性增益 `A` 做斜坡，避免 zipper。
- 检测/应用 SVF 仍逐样本运行，滤波状态连续，换 gain 不重置。
- 动态段不是 RBJ 系数重算：f0/Q 固定，增益只改 `A`。

设计选择：

- **不做 look-ahead**：音乐回放不需要齿音级零攻击；避免延迟和整条链的延迟补偿。
- **不做外部侧链**：播放器没有第二路输入。
- **检测器从 pre-EQ 输入取**：所有 band 共用同一个输入样本，band 顺序和静态 EQ 不影响检测。
- **动态段与静态段分离**：静态增益设 0 就只做动态；设 +3 dB 再叠 −6 dB 动态，中心总增益为 −3 dB。UI 分开显示。
- **系数只在换频点/Q/类型时重算**；动态增益不重算系数。
- **回调线程开启 FTZ/DAZ**：流保持 always-process，空闲时滤波器尾巴会衰减到 subnormal；MXCSR 的 flush-to-zero / denormals-are-zero 只作用于音频线程。

### 5.3 信号顺序

```text
ReplayGain（解码侧）→ ring → 静态 EQ → 动态 bell → crossfeed → 音量 → soft_limit
```

- `bitperfect` 仍完全旁路 EQ。
- native DSD 仍旁路软件 EQ。
- 动态检测器取 pre-EQ、post-ReplayGain 的信号，阈值在不同曲目间更一致。
- 自动 preamp 计算总静态响应最大值；允许 boost 时把最大 boost 也算进去，再加 0.2–0.5 dB 余量；limiter 只作安全网。

### 5.4 平滑与切换

- 动态段：电平/gain 在控制率上平滑，线性增益在两个控制点之间斜坡，已经消除动态 gain 的 zipper。
- 静态段（M3-2）：参数在 30 ms 内平滑，频率与 Q 走 log 域、增益走 dB 域；每 32 样本用 `Biquad::retune` 重算系数并保留状态，静止时不再重算。
- 结构性变化（增删段、换类型、启用/旁路、动态开关）：5 ms 淡出到零，替换链后 5 ms 淡入；`reset()` 会先应用 pending target，避免 flush 丢掉刚到的预设。
- 预设切换：非结构性变化走参数滑音，结构性变化走淡出/淡入；换采样率仍整链重建。
- 回调内不做 `Vec` 分配；`EqProcessor` 用固定数组保存每段状态和当前/目标参数。
- 拖动曲线时通过 IPC 预览，松手/保存时落盘；预览可合并/去抖，避免每次移动都写 `config.json`。

### 5.5 性能实测

本机 release 构建，立体声逐样本，`cargo test --release -p v1vid-core
dynamic_processor_realtime_budget -- --ignored --nocapture`（5 s 音频）：

| 配置 | 192 kHz 实时倍率 | 单核占用 |
|---|---|---|
| 16 段静态 | 117.9× | 0.85% |
| 16 段中 10 段动态 | 34.8× | 2.87% |

- 目标 16 段静态 < 2%、10 段动态 < 8%，实测都在预算内。
- 32 段静态尚未实测；按线性估算约 1.7%。
- 控制率已经按 48 kHz 做了降频；如果以后增加更多动态段，`log10`/`exp2` 仍是主要成本。

## 6. 线程与 IPC

- `EqControl` 继续用 `AtomicBool` + `AtomicU64` 版本号 + `Mutex<EqPreset>`；音频回调只 `try_lock` + 拷贝标量，不分配。
- 新增 `player.eq.get`：返回当前预设和已保存预设列表，供 UI 编辑。
- 新增 `player.eq.set`：接收完整预设，`persist` 标志控制是否写 `config.json`；UI 预览用 `persist=false`，保存时 `persist=true`。
- 保留 `player.eq`（开关）和 `player.eq.import`；旧 CLI 不变。
- `Engine` 侧负责 serde 解析和写配置；音频线程只接收已经构造好的 `EqPreset`。
- 写入失败（磁盘/权限）向 UI 返回错误，不静默丢参数。

## 7. UI 设计（M3）

本节是 M3 的实现规格；M1/M2 只用配置文件和 CLI，不依赖这个页面。

### 7.1 页面与入口

- 新增 `View::Eq`（「均衡」），顶栏顺序为 播放 / 曲库 / 均衡 / 设备 / 设置；`prefs.rs` 增加 `"eq"` 键，旧 `ui.json` 没有该键时照常回退。
- `window_width < 980` 时隐藏「均衡」tab，避免窄窗口挤掉状态文字；设置页「音质」区块保留「打开均衡编辑」按钮，入口不会消失。
- 页面归入 `shell.rs` 已有的表单分支（`View::Device | View::Settings` 那一条），沿用 `FORM_TOP_INSET`；body 是 `scrollable`，顶部工具行不滚动。
- 页面顶部显示当前曲目上下文（标题 / 专辑；没有播放时显示「未播放」）。M3 只显示上下文，不做 per-track 绑定。
- 工具行：启用开关、当前预设名、加载预设、平坦、保存为、删除、导入、A/B、撤销/重做。
- 曲线区高 220 px；下面是 band 列表。默认只显示「启用 + 增益」，打开「高级」后显示类型、频率、Q 和动态参数。

### 7.2 曲线

图层从下到上：网格 → 频谱灰色区域 → ISO 参考 → 总 EQ 曲线 → 选中段曲线/阴影 → 选中点。

- `canvas::Program` + `canvas::Cache`；缓存由 `revision`、`output_rate`、`freq_view` 和 `spectrum_revision` 共同决定，变化时 `Cache::clear()`。
- 横轴默认 log 20 Hz–20 kHz，纵轴固定 ±24 dB；网格按 20/50/100/200/500/1k/2k/5k/10k/20k 和 ±6/±12/±18 dB 绘制。
- 总曲线 = 所有启用段的 `EqPreset::response_db`；动态段在总曲线上叠加 ±`range_db` 的半透明阴影（boost 向上、cut 向下）。
- 只画选中段的单段曲线，避免 16 条线重叠；所有段的圆点显示在总曲线上，拖动圆点改频率/增益，点击选中。
- 频点超过 `0.49 × output_rate` 时手柄改为警告色，并提示「该段在当前采样率下会被 clamp」。
- 曲线每倍频程约 24 点（20 Hz–20 kHz 约 240 点）；缩放后按可见范围重采样，仍然每像素 2–4 点，成本可以忽略。

**频谱灰色区域**

- 数据来自 M3-6 的 `player.spectrum`：当前曲目的长期平均频谱，约 240 个 1/24 倍频程点，已归一化到最大值为 0 dB。
- 频谱用独立纵向刻度铺满曲线区（顶部留 8% 内边距），不跟左侧 ±24 dB 轴一一对应；图例写「归一化平均频谱（独立刻度）」，避免把灰色高度误读成 EQ 增益。
- 灰色填充透明度约 0.25，画在网格之上、所有曲线之下；提供「显示频谱」开关，默认开；数据未就绪时只显示「分析中…」。
- 分析中/失败时不阻塞页面，也不影响 EQ 曲线；换曲目时清空旧的灰色区域，避免张冠李戴。

**ISO 与响度补偿**

- 橙色虚线：ISO 226 的 60 vs 80 phon 差值，1 kHz 归一化；20 Hz 约 +10.5 dB、12.5 kHz 约 +3.2 dB、1 kHz 0 dB。它对应 20 dB 衰减，是 M2 的目标形状，不是 EQ 目标，图例要写清楚。
- 绿色实线：当前音量下的实际补偿，由 `EqualLoudness` 的双 shelf 响应计算；音量 0.4 时约 +4.2/+1.3 dB，约为参考线的 40%，音量 0.1 时两者基本重合。
- 绝对 ISO 等响曲线（20 Hz 可到 +45 dB）不画进 ±24 dB 图，避免压扁 EQ 曲线。
- 响度补偿关闭时绿色线不画；bitperfect/native DSD 旁路时加一行「当前旁路」提示。

**缩放**

- `freq_view: (f32, f32)` 保存当前频率范围，默认 `(20, 20_000)`；纵轴固定 ±24 dB，不做纵向缩放。
- 滚轮以光标所在频率为中心缩放，每次约 1.3×；范围限制在 20 Hz–20 kHz，最小跨度 1/6 倍频程。
- 按住左键在曲线空白处拖动平移；双击或「重置视图」按钮回到 20 Hz–20 kHz。
- 不做框选缩放：它会引入额外模式并与后续 band 手柄拖动冲突；也不做 tilemap，一维曲线按可见范围重采样即可。

### 7.3 交互

M3 用滑条 + 曲线圆点拖动：

- 频率滑条映射 `log10(freq)`（20 Hz–20 kHz）；增益 −24…+24 dB；Q 用 `log10(q)`（0.1–10）。
- 曲线圆点：左右拖动改频率（log 轴），上下拖动改增益；点击只选中，空白拖动平移；Q 仍用滑条。
- 曲线下方显示当前视口范围（起止频率 + 倍频程数）；窄到 1-2-5 网格不足两个刻度时，补三个参考刻度。
- 滑条旁显示格式化数值；拖动只更新草稿，音频预览走 60 ms 尾随去抖；`on_release` 立即提交。
- 类型：选中段的 8 个类型按钮（Peaking / LowShelf / HighShelf / LowPass / HighPass / BandPass / Notch / AllPass）；LP/HP 不显示增益滑条。
- 动态参数：模式 Cut/Boost、threshold −60…0 dB、ratio 1–20、attack 0.5–200 ms、release 5–2000 ms、range 0–24 dB、detect Q（空 = `min(q, 1.0)`）。
- 每段可启用/旁路；solo 是 UI 临时状态，预览时只保留该段，不写入 `config.json`。
- 「增加段」在 1 kHz 插入 peaking（0 dB、Q 1.4），上限 `MAX_BANDS = 16`；「删除段」至少保留一段。
- 预设：加载替换草稿；「保存为」按名字 upsert 到 `config.eq.saved`；重命名 = 用新名字保存后删除旧名字；删除只允许命名预设。
- A/B：两个内存快照；「复制到 B」保存当前，之后切换只影响预览，不落盘。
- undo/redo：内存保留 32 个草稿快照，在滑条松手、加载预设、增删段时入栈；不持久化。
- 导入：路径文本框 + 按钮，成功后重新 `player.eq.get`；失败把错误写到状态栏，不破坏当前草稿。
- 字体/尺寸走现有 `px()` 和 `typography.rs`；颜色走主题强调色。

### 7.4 状态同步与提交

- 进入页面时 `api::player_eq_get()` 一次，得到运行时预设（见 M3-1）和 `saved` 列表；失败时页面显示错误，保留上次草稿。
- `poll()` 不覆盖正在编辑的草稿；页面未修改时只同步 `eq_enabled` / `eq_preset` 显示。
- 编辑立即更新 `draft`、`revision`，并置 `preview_pending = true`。
- 订阅：`preview_pending` 为真时挂 60 ms 的 `iced::time::every`，收到 tick 后发送一次 `player_eq_set(&draft, enabled, persist = false)` 并清除标志；连续拖动时最多每 60 ms 一次。
- 滑条 `on_release`、加载预设、平坦、撤销/重做都立即提交 `persist = true`；60 ms 尾随订阅只发 `persist = false` 预览。
- 离开页面、重新选中「均衡」tab 或点刷新时，先把 pending 草稿以 `persist = true` 提交，再加载/切换。
- 启用开关直接走 `player.eq`（daemon 负责写 config），不经过草稿提交。
- 外部 CLI 修改：页面未修改时下次进入或 `poll()` 刷新；有未提交草稿时不合并，状态栏提示「有未保存的均衡修改」。

### 7.5 UI 状态

`EqEditor` 放在 `crates/v1vid-ui/src/app/eq.rs`，字段不进入 `PlayerState`：

| 字段 | 作用 |
|---|---|
| `config: Option<EqConfig>` | 最近一次 `player.eq.get` 的结果（`saved` 列表） |
| `draft: EqPreset` | 当前编辑的预设，编辑只改它 |
| `selected: Option<usize>` | 选中段 |
| `solo: Option<usize>` | 临时单段试听，只发 `persist=false` |
| `enabled: bool` | 页面启用开关的回显 |
| `dirty: bool` | 草稿与已提交值不同 |
| `preview_pending: bool` | 等待 60 ms 去抖预览 |
| `gesture: Option<EqPreset>` | 本次拖动开始前的快照，用于 undo |
| `undo` / `redo: Vec<EqPreset>` | 内存历史，各上限 32 |
| `slot_a` / `slot_b: Option<EqPreset>` / `on_b: bool` | A/B 内存快照 |
| `preset_name` / `import_path: String` | 保存名与导入路径 |
| `spectrum: Option<Spectrum>` / `spectrum_status` | 灰色频谱数据与 `none/running/ready/error` 状态 |
| `spectrum_key: Option<String>` | 频谱对应的曲目键；换曲时清空旧图 |
| `freq_view: (f32, f32)` / `panning: bool` | 当前频率范围与拖动状态 |
| `curve_cache: canvas::Cache` | 响应曲线缓存 |
| `revision: u64` | 曲线/预览版本号 |

消息按现有 `Message` 枚举风格增加：`EqLoaded`、`EqEnable`、`EqSelectBand`、`EqToggleBand`、`EqBandGain/Freq/Q`、`EqBandCommit`、`EqKind`、`EqDynamic…`、`EqAddBand`、`EqRemoveBand`、`EqSolo`、`EqPresetLoad/Save/Delete`、`EqNameChanged`、`EqImportPath/Import`、`EqUndo/Redo`、`EqCopyB/EqToggleAB`、`EqPreviewTick`、`EqToggleSpectrum`、`EqSpectrumLoaded`、`EqZoom`、`EqPan`、`EqResetView`。

### 7.6 静态频谱分析（M3-6）

- daemon 新增 `spectrum` 模块，复用 `decode::Reader`；不进入音频回调，也不干扰解码线程的实时路径。FFT 为自研 radix-2（无新依赖），固定 16384 点。
- 取样：在 `[5%, 95%]` 内均匀取 `N = clamp(duration_s / 10, 8, 24)` 个窗口，每窗 4 秒；总解码量上限约 96 秒，和曲目长度无关。短曲目直接整首。
- 每窗用 16384 点 Hann 窗、50% 重叠做 FFT，平均功率后插值到 1/24 倍频程（20 Hz–20 kHz，约 240 点），归一化到最大 0 dB。
- 静音窗口（RMS < −60 dBFS）跳过；全部静音则返回空频谱，UI 不画灰色区域。
- 缓存键：`media path + mtime + size + cue_start_ms + cue_end_ms`；先做 daemon 内存缓存，重启后按需重算。磁盘缓存留到 M4。
- IPC：`player.spectrum` 返回 `{ status: "ready" | "running" | "none" | "error", key, bands: [f32], coverage_ms, message? }`；按需在后台线程启动分析（同一时间只跑一个任务），UI 在 500 ms Tick 里轮询，只有均衡页可见、灰色区域打开且曲目匹配时才发请求。`key` 是 `media path + mtime + size + cue_start_ms + cue_end_ms`，UI 用它丢弃换曲后迟到的答案；停止播放时 `player.state().track` 仍是最后一首，因此频谱也保留。
- DSD/CUE 走 `Reader::open_span` 的 PCM 输出；bitperfect 与 native DSD 旁路不影响频谱，因为频谱是源文件内容，不是输出信号。
- 性能目标：2 小时 PCM 曲目首次分析 ≤ 3 秒，DSD 按解码速度放宽到 ≤ 10 秒（release，后台）；缓存命中 < 20 ms；解码总量与曲目时长无关。M3-6 实测：257.6 s FLAC（24 窗口）release 首次 0.60 s，缓存命中 0.1 ms；2 小时曲目仍只取 24 窗口，解码量不变。

## 8. CLI

CLI 是 M1 的配置入口，先于 UI。

保留：

- `ctl eq on|off`
- `ctl eq import <file>`

新增（建议）：

- `ctl eq get`：输出当前预设 JSON
- `ctl eq set <file>`：从 JSON 文件加载预设
- `ctl eq band <n> <type> <freq> <gain> <q>`
- `ctl eq dyn <n> <threshold> <ratio> <attack> <release> <range>`
- `ctl eq preset list|save <name>|load <name>|delete <name>`
- `ctl eq flat`
- `ctl eq export <file>`：导出 APO 文本

## 9. 预设与互操作

- 预设 JSON 带 `version`；未来字段变化时迁移，不直接破坏旧配置。
- AutoEQ / Equalizer APO 文本导入：
  - 支持 `PK` / `PEAKING` / `LSC` / `HSC` / `LPQ` / `HPQ`
  - `OFF` 跳过
  - 未知类型报错并指出行号
  - `Preamp:` 保留；auto preamp 取更保守的值
- APO 文本导出：每段一行 `Filter n: ON <TYPE> Fc ... Hz Gain ... dB Q ...`
- EasyEffects 预设 JSON 导入作为可选后续（本机已安装 EasyEffects，可做兼容测试）
- 不支持 Roon 私有格式、VST preset

## 10. 里程碑与分阶段实施

每一步单独提交，代码与文档分开；每步都保持可编译、可测试、可回滚。

### M1：电平相关动态 EQ（核心）

M1 不依赖交互 UI；通过配置文件和 `ctl` 配置，先保证 DSP 与数据模型稳定。

| 步骤 | 内容 | 验收 |
|---|---|---|
| 0 | **采样率修复（已完成 `29d9d70`）**：`EqProcessor` 记录实际 stream rate；`set_preset`、`auto_preamp`、`magnitude_db` 都按它设计；流率变化时重算并重置状态 | 44.1/48/96/192 kHz 单测；`follow` 模式曲线正确 |
| 1 | **完整滤波类型（已完成 `44d1075`）**：引入 `biquad`（或补 RBJ 公式）；加 `kind`；AutoEQ 支持 LSC/HSC/LPQ/HPQ；测试各类型响应 | 单元测试；旧配置兼容 |
| 2 | **数据模型与 IPC/CLI（已完成 `0055421`）**：`EqBand`/`DynamicParams`/`EqConfig.saved`/`version`；`player.eq.get/set`；CLI `get/set/band/dyn/preset`；持久化 | 序列化往返；旧 config 加载；IPC 测试 |
| 3 | **动态 cut + boost（已完成 `d8f66bf`）**：TPT SVF 检测/应用、包络、soft-knee、attack/release/range；cut 与 boost 同一套增益计算 | 单音突发/频段选择性/立体声联动/boost headroom/无 NaN；CPU 实测 |
| 4 | **文档与许可证（已完成，本次文档提交）**：README、PROGRESS、AGENTS、THIRD_PARTY_NOTICES；记录目标/非目标/限制 | 文档审阅 |

### M2：响度补偿（已实现，待听感确认）

- 语义：音量相关的**相对**等响补偿，不是绝对 SPL 校准。以音量 1.0 为 0 dB 衰减，按 ISO 226:2003 等响曲线在低频和高频做提升；1 kHz 保持 0 dB，中频不变。
- 曲线：取 80 phon 与 60 phon 轮廓差并归一化到 1 kHz，20 Hz 为 +10.52 dB、12.5 kHz 为 +3.22 dB。该差值在 20–40 dB 衰减范围内近似线性，所以按 dB 衰减缩放，而不是每个控制周期重算整条等响曲线。
- 实现：RBJ low shelf 130 Hz、Q 0.4 + high shelf 10 kHz、Q 0.7；对 20 Hz–12.5 kHz 的 ISO 目标 RMS 误差约 0.4 dB，最大约 0.7 dB（2–4 kHz 的小凹陷未建模）。12.5 kHz 以上按 shelf 平台处理。
- 映射：`attenuation = −20·log10(volume)`，限制 0–30 dB；`low = min(12 dB, 0.526 × attenuation × amount)`，`high = min(4 dB, 0.161 × attenuation × amount)`。`amount` 默认 1.0，可整体缩放；音量 1.0 时两条 shelf 都是 0 dB。
- 平滑：40 ms 一阶平滑，每 32 帧重算一次 shelf 系数并保留滤波器状态；关闭时先淡出再旁路，避免爆音。参数变化不会重置滤波器，只有 flush/换采样率才清状态。
- 位置：静态 EQ → 动态 EQ → crossfeed → 响度 shelf → 音量 → soft_limit。滤波在音量之前，所以低频提升会被随后的音量衰减，不会额外占用 headroom；bitperfect 与 native DSD 仍完全旁路。
- 开关与强度：`ctl loudness [on|off|amount <0..1>]`；设置页「音质」有「响度补偿」开关和 0–100% 强度滑条。滑条拖动时只更新界面，松手才写 IPC/config，避免每次移动都落盘。持久化在 `config.json` 的 `equal_loudness`（`enabled`、`amount`）。
- 限制：没有校准实际 SPL，只能做相对补偿；ISO 226 是纯音等响曲线，对宽带音乐只是近似；不做 L/R 独立、实时频谱或房间校正；耳机与音箱的差异未区分。

### M3：实时编辑

M3 的 DSP 前提是「改参数不重置滤波器状态」。现有 `EqProcessor::set_preset` 每次都会新建 `Biquad`（状态清零），直接给实时编辑用会每拖一下爆一次音，所以先做 M3-1/M3-2，再做页面。

| 步骤 | 内容 | 验收 |
|---|---|---|
| 0 | **计划（本次）**：页面、曲线、预览/提交、预设语义、步骤拆分 | 文档审阅 |
| 1 | **数据模型与响应**：`EqBand.enabled`（serde 默认 true）；`EqPreset::response_db(freq, rate)`；`EqControl::snapshot()`；`player.eq.get` 返回运行时预设而不是只读 config | 旧配置兼容；禁用段贡献 0 dB；响应与解析式误差 < 0.01 dB；IPC 往返测试 |
| 2 | **无爆音实时更新**：`EqProcessor` 保存当前/目标参数（log 频率、dB 增益、log Q），控制率 30 ms 线性过渡并 `Biquad::retune` 保持状态；preamp 同步 ramp；类型/段数变化先 5 ms 淡出、替换后淡入；`EqControl::apply` 走平滑路径，换采样率仍硬重建 | 1 kHz 正弦、−24→+24 dB 阶跃：过渡段最大样本差分 ≤ 1.5× 稳态目标值；结构性切换无尖峰；无 NaN；CPU 仍在门禁内 |
| 3 | **页面骨架与曲线**：`View::Eq`、顶栏 tab（窄窗口隐藏）、设置页入口、`EqEditor`、进入页面加载、启用/平坦/预设加载、只读总曲线 + ISO 参考 + 当前补偿 + 滚轮缩放/拖动平移 + band 列表 | 页面可开；曲线与 `response_db` 一致；缩放范围正确；缓存只在输入变化时重算 |
| 4 | **基础编辑**：增益/频率/Q 滑条、段启用、60 ms 预览去抖、松手提交、离开页面 `persist=true`、undo/redo | 拖动无爆音；离开页面后重启保留；拖动期间 IPC ≤ ~17 次/s |
| 5 | **高级编辑（已完成 `de66789`/`4c60b04`）**：8 种类型、动态参数、solo、增删段、保存/重命名/删除、A/B、导入、Nyquist 提示；数值输入仍用滑条 + 实时数值显示 | 参数范围与 `validate` 一致；solo 不落盘；导入错误含行号；UI 测试 |
| 6 | **静态平均频谱**：`spectrum` 模块、抽样窗口 + FFT + 1/24 倍频程、daemon 内存缓存、`player.spectrum` IPC、灰色区域 + 「显示频谱」开关 | 2 小时 PCM 曲目首次 ≤ 3 s（DSD ≤ 10 s）；总量与时长无关；换曲不串图；空/静音曲目不画 |
| 7 | **文档与验收**：README、PROGRESS、AGENTS、本文件；手动听感、长跑、CPU 记录 | 第 11 节门禁；core/UI 测试；fmt/clippy |

per-track / per-album 绑定、滚轮调 Q、框选缩放、实时频谱和 tilemap 不在 M3：绑定需要独立的查找/存储与冲突规则，滚轮 Q/框选需要额外手势模式和提交时机，实时频谱需要解码 tap + 独立 FFT 线程 + 20–30 Hz IPC；这些都放到 M4。M3 只做立体声联动；L/R 独立仍在更后面。

### 后续

- relative 检测、L/R 独立、EasyEffects 导入、线性相位/卷积房间校正等。

建议提交信息（示例，不要求逐字）：

- `eq: design filters at the stream sample rate`
- `eq: add the full RBJ filter set`
- `eq: expose preset editing over IPC`
- `eq: add level-dependent dynamic bands`
- `eq: add dynamic boost and range`
- `ui: add the EQ page`（M3）
- `docs: document the EQ plan and its limits`

## 11. 质量门禁

| 指标 | 目标 | 验证 |
|---|---|---|
| 关闭 EQ / 旁路 | bit-exact | null test |
| 平坦预设残余 | < −120 dBFS | 离线渲染 + 差值 |
| 幅频响应误差 | 设计 < 0.01 dB；实测 ≤ 0.1 dB | 解析计算 + SoX 扫频/FFT |
| 类型正确性 | Peaking 中心增益、shelf 平台、LP/HP −3 dB 点、Notch 深度 | 单测 |
| 采样率 | 44.1/48/88.2/96/176.4/192 kHz 均按实际流率设计 | 单测 |
| 响度补偿 | 与 ISO 226 相对轮廓的 RMS 误差 < 0.5 dB（20 Hz–12.5 kHz，60 phon）；音量 1.0 时 bit-exact | 单测 + 拟合 |
| 动态增益量 | 与设定 ratio/range 一致，误差 ≤ 0.5 dB | 单音突发 |
| attack/release | 时间常数与设定一致，误差 ≤ 20% | 包络测量 |
| 频段选择性 | 相邻频段强信号不误触发 | 双音测试 |
| 立体声联动 | 单侧大信号时两侧等量衰减 | 单测 |
| 爆音 | 预设切换/参数拖动无可闻 click | 5 ms 淡入淡出 + 听感 |
| 实时参数更新 | 拖动/切换时最大样本差分 ≤ 1.5× 稳态目标值 | 离线测试（1 kHz 正弦，−24→+24 dB）；实测 1.00×，结构性切换 1.24× |
| 预览节流 | 拖动期间 `player.eq.set` ≤ ~17 次/s | 订阅计数/日志 |
| 曲线一致性 | 画布采样点与 `response_db` 误差 < 0.01 dB | 单测或快照 |
| 页面状态 | 离开页面后 `config.eq.preset` 与草稿一致，重启保留 | 隔离 daemon |
| 页面响应 | 16 段页面打开到可交互 < 200 ms | 手测 |
| 频谱分析 | 2 小时 PCM 曲目首次 ≤ 3 s，DSD ≤ 10 s；缓存命中 < 20 ms；解码总量与时长无关 | 已测 257.6 s FLAC 首次 0.60 s、缓存 0.1 ms（release）；2 h 复用 24 窗口 |
| 频谱正确性 | 1 kHz 单音落在对应 band；与离线 FFT 参考误差 ≤ 3 dB | 单测 + 真实文件 |
| 频谱状态 | 换曲不串图；静音/空曲目不出灰色区域 | UI 测试 |
| 曲线缩放 | 范围始终在 20 Hz–20 kHz，最小跨度 1/6 倍频程，光标频率不漂 | 纯函数测试 |
| 曲线重绘 | 16 段 + 240 点频谱缩放/拖动 < 16 ms | 手测/计时 |
| 实时安全 | 回调内无分配、无阻塞锁、无 panic | 代码审查 + 长跑 |
| 稳定性 | 连续 1 小时无 NaN/denormal/漂移 | 长跑测试 |
| CPU | 16 段静态 @192k < 2%；10 段动态 < 8% | 实测 0.85% / 2.87%（release，单核） |
| 解析健壮性 | 任意 AutoEQ 文本不 panic、band 数有上限 | fuzz 或属性测试 |

## 12. 验证方法

- **单元测试**：每种滤波器在多个采样率下的解析响应；AutoEQ 解析；动态包络阶跃响应；限幅/NaN。
- **频谱参考**：用 ffmpeg/sox 解码同一段音频，独立 FFT 算 1/24 倍频程平均谱，与 `spectrum` 模块对比；窗长和归一化不同，允许 ±3 dB。M3 已用 `1-11 Final Creation.flac` 前 60 s 做过一次（峰值约 80 Hz，1 kHz 约 −22 dB，12.5 kHz 约 −38 dB，相对峰值）；M3-6 的整曲 24 窗口抽样峰值为 87.2 Hz，1 kHz −30.8 dB、12.5 kHz −39.7 dB，符合抽样窗口与平均方式差异。
- **长曲目**：对 2 小时文件或拼接的长噪声记录首次分析耗时、解码样本数与缓存命中时间，确认总量不随曲目长度增长。
- **离线端到端**：测试里用 EQ 处理一段 WAV（仅测试用途），SoX 生成 log sweep 或白噪声，`ffmpeg astats` / SoX `stats` / 自写 FFT 对比目标曲线；误差超出 ±0.1 dB 失败。
- **Null test**：关闭 EQ 与平坦预设分别与原始信号比较；关闭应逐位相同，平坦应低于 −120 dBFS。
- **互操作**：用真实 AutoEQ 文件（本机 `Leteciel_MIRA_*.txt`，不提交）做导入回归；EasyEffects 预设等后续支持时再测。
- **实机**：隔离 daemon + 真实 DAC，检查播放、seek、切预设、拖动参数、CPU、无爆音；用户做听感确认。
- **长跑**：至少 1 小时连续播放，观察 CPU/内存/NaN。

## 13. 风险与边界

- **UI 工作量大于 DSP**：曲线编辑、band 列表、预设管理、A/B/undo 是主要成本；不要低估 iced canvas 的交互实现。
- **系数平滑**：直接每样本改 RBJ 系数会不稳定；必须用参数平滑 + 控制率重算，或对动态段用固定 SVF。
- **预设切换 click**：结构性变化需要淡出/淡入；非结构性变化保留状态。
- **实时编辑的 IPC 频率**：滑条每次移动都会发消息，直接每步调用 `player.eq.set` 会让 daemon 序列化整份预设；用 60 ms 尾随去抖，且预览一律 `persist=false`，不写盘。
- **顶栏空间**：1100 px 下多一个 88 px tab，最先被挤的是状态文字；窄窗口隐藏「均衡」tab，用设置页入口兜底。
- **44.1 kHz 的 Nyquist**：20 kHz shelf 接近边界；clamp + UI 提示，不承诺 20 kHz 以上精度。
- **动态阈值依赖节目电平**：绝对 dBFS 阈值在不同曲目间不一致；先做绝对模式，必要时再加 relative。
- **动态 boost 的 headroom**：boost 会推高电平；auto preamp 必须把最大 boost 计入，limiter 只作安全网。
- **CPU**：动态段的 `log10`/`powf` 在 192 kHz 可能成为热点；必要时降控制率。
- **延迟**：IIR 无算法延迟，但有最小相位群延迟；不做 look-ahead，动态 attack 下限约 0.5–1 ms。
- **许可证**：`biquad` / `deesser` 是 MIT/Apache；`autoeq-iir`、`autoeq-core`、`surge-biquad`、`eqtui`、`rockbox-dsp` 是 GPL，不引入。移植 `deesser` 代码时保留版权并写入 `THIRD_PARTY_NOTICES.md`。
- **不要过度承诺「专业」**：用可测量的门禁说话，避免「母带级」表述。

## 14. 依赖与许可证

| 依赖 | 许可证 | 用途 | 决策 |
|---|---|---|---|
| `biquad 0.6` | MIT/Apache-2.0 | 静态 RBJ 系数 + TDF2 | 引入；只新增 `num-traits`（已在树里） |
| `deesser 0.1` | MIT/Apache-2.0 | 动态 EQ 算法参考（单段 cut） | 参考/移植，不作为运行时依赖 |
| `math-iir-fir 0.5` | ISC | 响应计算/格式导出的测试 oracle | 可选 dev-dependency，不进入二进制 |
| `rust-motion-audio-dsp 1.1` | MIT/Apache-2.0 | 完整 PEQ/动态参考 | 太新，仅参考 |
| `autoeq-iir` / `autoeq-core` | GPL-3.0-or-later | AutoEQ 解析/优化 | **排除** |
| `surge-biquad` / `eqtui` / `rockbox-dsp` | GPL | — | **排除** |
| `fundsp` | MIT/Apache-2.0 | 图式 DSP | 不引入 |

引入 `biquad` 或移植 `deesser` 代码后，更新 `THIRD_PARTY_NOTICES.md` 和 `AGENTS.md` 的许可证段落。

## 15. 模块边界：是否拆成独立 crate

**当前决定：不拆独立 crate，但把 EQ 做成「crate-ready module」。**

理由：

- 目前只有播放器回调一个消费者；本地自用优先，先不为假想的复用付版本、文档和 API 冻结成本。
- 动态 EQ、UI、预设格式都还在演进；过早定义公共 crate API 会限制后续调整。
- 独立 crate 的收益（独立版本、独立测试、被别的项目依赖）只有在第二个消费者出现时才兑现。
- 不拆 crate 也能复用和测试：`decode/` 已经是模块级复用，`fuzz/` 也能直接覆盖 core 里的解析器。

但模块边界要提前守住，避免以后拆的时候大改：

- `eq/` 不依赖 `player`、`engine`、`config`、PipeWire 或 UI；只依赖标准库、`serde` 和已引入的 `biquad`。
- 对外 API 保持小：`EqPreset` / `EqBand` / `FilterKind` / `DynamicParams` + `EqProcessor`（`set_preset`、`set_sample_rate`、`process`、`reset`）。
- `EqConfig` 留在 core，包住 `EqPreset`；`EqControl` 这种原子量/锁适配也留在 core（或 `eq/control.rs`），不进入纯 DSP 模块。
- 离线渲染/块处理接口只用于测试和将来的复用，不进入实时回调路径。

满足以下任一条件时再拆成 `crates/v1vid-eq`：

1. 出现第二个消费者：独立 EQ CLI、PipeWire filter、另一个项目或测量工具。
2. DSP 规模明显增长（约 1500 行以上），或加入 FIR/卷积/可选后端，继续放在 core 会拖慢编译和测试。
3. 需要独立版本节奏或发布到 crates.io。

拆的时候只做机械移动：`crates/v1vid-core/src/eq/` → `crates/v1vid-eq/src/`，core 依赖并 re-export；播放器 API 不变，许可证仍是 MIT，`deesser` 的归属声明跟着模块走。

## 16. 开放问题

已确认：动态 EQ 先做电平相关；M1 直接 cut + boost；M3 新建 `View::Eq` 页；先 16 段（模型上限 32）；暂不拆独立 crate；per-track / per-album 绑定是可选功能、延后到 M4，默认关闭、不强制存储，绑定数据放 `config.json`；L/R 独立放 M3 之后；静态滤波器引入 `biquad 0.6`；EasyEffects 导入放 M3 之后；M2 响度补偿采用 ISO 226:2003 相对曲线、按音量衰减线性缩放。

仍待定：

1. M2 的实机听感确认：低频/高频提升量是否适合用户的音量习惯；`amount` 默认 1.0 是否合适。
2. M3 页面按第 7 节的「基础 + 高级开关」实现，不再单独做简单/高级两套页面；如果实际使用中仍嫌拥挤，再拆模式。
3. per-track / per-album 绑定延后到 M4；滚轮调 Q、框选缩放、实时频谱和 tilemap 也延后到 M4；曲线圆点拖动已提前到 M3-4。
4. 频谱灰色区域默认开；如果和 EQ 曲线叠加后太乱，再改成默认关或降低透明度。
5. 首次分析 3 秒的上限是否可接受；如果不可接受，把磁盘缓存提前到 M3-6，而不是等 M4。
6. 滚轮缩放/左键拖动需要 canvas 捕获事件，是否和页面 `scrollable` 冲突要实机确认；冲突时改成按住 Shift 才缩放。

## 17. Definition of Done

- 旧 `config.json` 无损加载；旧 preset/AutoEQ 文件仍可用。
- 高级模式可编辑 16 段（模型上限 32），支持全部 RBJ 类型。
- per-track / per-album 绑定是可选功能（M4）：默认关闭、不写绑定数据；开启后绑定数据存 `config.json`，未绑定回退全局。
- 每段可启用/旁路/solo；动态 cut + boost 可用，参数范围受校验。
- 曲线与实际响应一致；预设保存/加载/删除/A-B/undo 可用。
- `follow` 模式在任何支持的采样率下曲线正确。
- 关闭 EQ bit-exact；平坦预设残余 < −120 dBFS。
- 回调内无分配、无阻塞锁；1 小时长跑稳定。
- 16 段静态 @192k CPU < 2%；10 段动态 < 8%（目标值，实测记录）。
- 文档更新：README、PROGRESS、AGENTS、THIRD_PARTY_NOTICES（如有新依赖/移植代码）。
- 用户完成实机听感确认。

## 18. 变更记录

| 日期 | 内容 |
|---|---|
| 2026-11-27 | 创建计划：高级模式、动态 EQ、数据模型、DSP 方案、分阶段与质量门禁；确认 M1 电平相关动态 EQ（cut + boost）、M2 响度补偿、M3 实时编辑/`View::Eq`；先 16 段（模型 32）；per-track/per-album 绑定可选、默认关闭；暂不拆独立 crate；未写代码 |
| 2026-11-27 | 确认静态滤波器引入 `biquad 0.6`、L/R 独立放 M3 之后、EasyEffects 导入放 M3 之后；M1 范围确定；未写代码 |
| 2026-11-27 | per-track / per-album 绑定存储定为 `config.json`（track → album → global）；仅 M2 响度补偿设计待定；提交计划文档 |
| 2026-11-27 | M1 步骤 0 完成：EQ 按实际 stream rate 设计，rate 变化重建；`auto_preamp`/`magnitude_db` 同率；44.1/48/96/192 kHz 单测；core 120 测试 |
| 2026-11-27 | M1 步骤 1 完成：引入 `biquad 0.6`，`FilterKind` 八类型，AutoEQ LSC/HSC/LPQ/HPQ，旧配置默认 peaking，各类型响应测试；core 124 测试 |
| 2026-11-27 | M1 步骤 2 完成：`DynamicParams` 占位、`EqConfig.saved/version`、16 段（模型 32）、`player.eq.get/set` 与 preset CRUD、`ctl eq get/set/band/dyn/preset/flat`；core 129 测试 |
| 2026-11-27 | M1 完成：步骤 3 动态 cut + boost（TPT SVF、软膝、attack/release、range、联动、boost headroom、FTZ/DAZ）；步骤 4 文档与许可证审阅；192 kHz 10 段动态 2.87% 单核；core 140 测试 |
| 2026-11-27 | M2 完成：ISO 226:2003 相对响度补偿（130 Hz low shelf + 10 kHz high shelf，30 dB 衰减上限，12/4 dB 增益 cap，40 ms 平滑、淡出后旁路）；`config.equal_loudness`、`player.loudness[.get]`、`ctl loudness`、设置页「音质」开关与强度滑条；bitperfect/native DSD 旁路；core 156 测试 |
| 2026-11-27 | M3 计划：`View::Eq` 独立页 + 顶栏入口（窄窗口回退设置页）、曲线缓存与采样率标注、60 ms 预览去抖 + 松手/离开持久化、草稿即当前预设、命名预设独立快照、A/B 与 undo 只存内存；步骤 M3-1 数据模型/响应、M3-2 无爆音实时更新、M3-3 页面/曲线、M3-4 基础编辑、M3-5 高级编辑、M3-6 文档验收；per-track 绑定与曲线拖拽延后 M4 |
| 2026-11-27 | M3 曲线显示定稿：灰色区域用当前曲目的静态平均频谱（抽样窗口，最多约 96 s 音频，daemon 后台分析 + 内存缓存），ISO 参考画 60 vs 80 phon 差值 + 当前音量实际补偿；频率轴滚轮缩放 + 拖动平移；不做实时频谱、tilemap、框选；新增 M3-6 频谱步骤，文档验收顺延 M3-7 |
| 2026-11-27 | M3-1 完成：`EqBand.enabled`（serde 默认 true；禁用段静态 identity、动态检测关闭）、`EqPreset::response_db`（只汇总启用段，不含 preamp/动态）、`auto_preamp` 复用它、`EqControl::snapshot` + `Player::eq_runtime`、`player.eq.get` 返回运行时预设；隔离 daemon 验证 `persist=false` 不写盘、`persist=true` 写入 `enabled`；core 161 测试 |
| 2026-11-27 | M3-2 完成：`EqProcessor` 当前/目标参数、30 ms 滑音、每 32 样本 `retune`、5 ms 结构性淡出/淡入、preamp ramp；`EqControl::apply` 同率 `queue_preset`、换率硬重建；`reset` 应用 pending target；1 kHz −24→+24 dB 实测最大差分 1.00× 稳态，结构性切换 1.24×；192 kHz 10 段动态 2.89% 单核；core 168 测试 |
| 2026-11-28 | M3-3 完成：`View::Eq` 均衡页（tab + 设置页入口）、`eq_editor` 草稿/视图状态、`player.eq.get` 加载、启用/预设加载/平坦、总曲线 + ISO 60↔80 phon 参考 + 当前响度补偿、滚轮缩放/拖动平移/双击复位、只读 band 列表；`EqResponse` 预计算系数（16 段一次设计而不是每采样点重算）、`iso_contour_difference_db` 与 `EqualLoudness::response_db`；core 172 / UI 44 测试 |
| 2026-11-28 | M3-4 完成：选中段频率/增益/Q 滑条、每段 ON/OFF、60 ms 尾随预览（`persist=false`）、松手/离开/重开页面 `persist=true`、undo/redo（32 层，内存）、预设加载/平坦改为本地草稿；曲线圆点拖动改频率/增益、视口范围读数、窄范围 3 刻度；禁用段选中曲线以 muted 显示、总响应排除；core 172 / UI 48 测试 |
| 2026-11-28 | M3-5 完成：8 种类型（非增益类型隐藏增益滑条）、每段动态 Cut/Boost + 阈值/比率/范围/attack/release/检测 Q（自动/手动）、solo（运行时单段预览，不写 config.json，离开页面恢复全链）、增删段（1 kHz、至少 1 段、最多 16）、保存为/重命名/删除、AutoEQ 导入（错误带行号）、A/B 内存快照；core 179 / UI 51 测试 |
| 2026-11-28 | M3-6 完成：daemon `spectrum` 模块（抽样 4 s 窗口、自研 FFT、1/24 倍频程、静音跳过、内存缓存）、`player.spectrum`、均衡页灰色频谱与开关、换曲清图、独立刻度；core 179 / UI 49 测试；release 实测 257.6 s FLAC 首次 0.60 s、缓存 0.1 ms |
| 2026-12-01 | 曲线直接编辑（`acee640`）：左键按空白处新建段并拖动，按圆点选中并拖动，指针严格映射；满 16 段时替换最近段；新段继承选中段的类型与 Q 并按频率插入；拖动只越过真正经过的邻居，无序预设不被重排；滚轮悬停圆点调 Q（每格 ×1.1，撤销一步）；中键拖动平移，移除双击复位（保留按钮与滚轮缩放）；添加段改为按频率插入 |
| 2026-12-01 | 曲线 P0-b（`f45f90c`、`3a0ade5`、`e31aaca`、`7b38449`）：Shift+滚轮调圆点增益（每格 0.5 dB）；指针处频率/增益读数；方向键微调选中段（左右 1/12 倍频程，上下 0.5 dB），长按合并为一步撤销；Esc 取消按住中的按下/拖动，恢复按下前的草稿与选中；名称/导入框有焦点时方向键不生效；按下统一记录手势，新建/替换段只产生一步撤销 |
