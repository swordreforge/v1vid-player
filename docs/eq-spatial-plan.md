# v1vid 高级空间 EQ / 空间处理方案

- 状态：计划阶段，仅文档，未写代码
- 日期：2026-12-18
- 基线：`25b0e49`
- 适用范围：`crates/v1vid-core/src/eq/`、`crates/v1vid-core/src/crossfeed.rs`、`crates/v1vid-core/src/player/output/process.rs`、`crates/v1vid-core/src/model.rs`、`crates/v1vid-core/src/config.rs`、`crates/v1vid-core/src/engine/handlers/player.rs`、`crates/v1vid-core/src/api/client.rs`、`crates/v1vid/src/ctl.rs`、`crates/v1vid-ui`
- 目标：在保持现有参数 EQ / 动态 EQ 与 bit-perfect 语义不变的前提下，补齐「通道级 EQ + M/S + 立体声宽度 + 可配置 crossfeed + FIR 房间校正卷积」这一层空间处理能力，达到 Foobar2000 搭配矩阵混音 / crossfeed / 卷积器组件的 prosumer 深度。
- 非目标：不做 VST/CLAP 宿主、不做多声道/环绕/Atmos 解码与输出、不做实时麦克风测量与自动房间拟合、首版不做头动 HRTF。

## 决策记录（2026-12-18）

| 项目 | 决定 |
|---|---|
| 空间处理归属 | 独立模块与独立 DSP 阶段，不把空间字段塞进 `EqBand` / `EqPreset` |
| 能力边界 | 做到 FIR 房间校正卷积（真立体声）为止；HRTF/头动、多声道列为远期可选 |
| 信号位置 | `EQ(静态+动态) → spatial 阶段（矩阵/每声道 EQ/M-S/width/bass mono/crossfeed/FIR）→ 响度补偿 → 音量 → soft_limit` |
| Crossfeed | 迁入 spatial 阶段并保留旧 `CrossfeedMode` 配置映射，升级为可调参数 + 内置风格预设 |
| 每声道 EQ | 首版支持 L/R 独立与 M/S 两套视图；动态段检测策略显式可选（联动 / 独立），默认沿用联动 |
| FIR 房间校正 | 首版只做 IR 文件导入（WAV/AIFF），不做麦克风测量；使用分块 FFT 卷积，回调内零分配 |
| 延迟 | FIR 引入可报告延迟；seek/flush/切 IR 需要对齐；bitperfect/DoP/native DSD 继续完全旁路 |
| 采样率 | IIR 参数按实际流率设计；IR 在加载/重建时按流率处理（重采样或离线设计），换率重建并淡入淡出 |
| 配置存储 | `config.json` 新增独立 `spatial`/`spatial` 配置与版本号，独立 IPC / CLI |
| 拆 crate | 暂不拆；保持 `spatial/` 为 crate-ready module，规则同 `eq/` |
| 实施节奏 | 先文档评审；M4.1 矩阵/每声道 EQ → M4.2 crossfeed → M4.3 FIR → M4.4 UI → M4.5 可选 HRTF |

## 1. 现状审视

### 1.1 已有能力

`crates/v1vid-core/src/eq/` 当前提供：

- `mod.rs`：8 种 RBJ 类型（Peaking、LowShelf、HighShelf、LowPass、HighPass、BandPass、Notch、AllPass），16 段（`MAX_BANDS`），模型上限 32（`MAX_MODEL_BANDS`），AutoEQ 文本导入，auto preamp，校验。
- `dsp.rs`：`EqProcessor` 固定数组无分配；静态 biquad TDF2；每段电平相关动态 Cut/Boost，TPT SVF 检测/应用，L/R 联动（取大者），48 kHz 控制率，软膝、attack/release/range；数值参数 30 ms 滑音，结构变化 5 ms 淡出/淡入；换采样率硬重建。
- `response.rs`：`EqResponse` 每红绘只设计一次系数，求幅频响应；动态 boost 的最坏情况用于 `auto_preamp`。
- `crossfeed.rs`：`off / weak / strong` 两档固定设置，延迟线 + 一阶低通，延迟和低通系数随流率缩放。
- `player/output/process.rs`：后端无关块处理链 `EQ → crossfeed → equal_loudness → 音量 → soft_limit`；`bitperfect`、DoP、native DSD 旁路。
- `engine/handlers/player.rs` + `api/client.rs` + `ctl.rs`：`player.eq.*`、`player.loudness.*` 等 IPC/CLI 入口。
- UI：`crates/v1vid-ui/src/app/eq.rs` 与 `view/eq.rs` 提供草稿、60 ms 预览去抖、undo/redo、A/B、曲线缩放/平移、静态平均频谱灰区。

### 1.2 与空间处理相关的约束

1. **声道耦合**：所有 EQ 段左右声道共用同一组系数，无法做 L/R 独立修正或 M/S 均衡。
2. **响应模型只含幅度**：`EqResponse` 只求幅频，不能表达相位、声道间延时或 FIR 脉冲响应。
3. **crossfeed 参数固定**：只有两档，没有可调 ITD/ILD、截止频率、串音电平或插值模型。
4. **链路硬编码**：`process.rs` 中效果顺序固定，缺少可插拔/可配置的 DSP 阶段边界。
5. **单声道化上游**：解码层对 >2 声道只保留 FL/FR，当前架构不支持多声道空间音频。
6. **实时约束**：音频回调内不能分配、不能阻塞锁；参数更新必须平滑，结构变化必须淡入淡出。
7. **旁路语义**：`bitperfect`、DoP、native DSD 不改动采样；空间处理也必须遵守。
8. **环形缓冲与位置**：`position` 按回调消费帧数推进；FIR 引入固定延迟后，需要决定是否在 `PlayerState` 暴露延迟或做位置补偿。

## 2. 定位与边界

### 2.1 专业层级

| 层级 | 代表能力 | 本方案 |
|---|---|---|
| 消费级 | 固定多段 EQ、balance | 已超出 |
| 进阶参数 EQ | 参数 EQ、动态 EQ | 已有 |
| 空间增强 | 通道矩阵、M/S、width、bass mono、可配置 crossfeed | **目标（M4.1–M4.2）** |
| 房间校正 | FIR 卷积、IR 导入、干湿比、延迟管理 | **目标（M4.3）** |
| 耳机双耳 | 静态 HRTF / SOFA | 可选远期（M4.5），首版不做 |
| 多声道空间音频 | 环绕/对象/Ambisonics | **不做** |

### 2.2 「类似 Foobar2000」的实际含义

Foobar2000 自带 EQ 本身并不复杂，其高级空间处理体验主要来自 DSP 链及矩阵混音、crossfeed、卷积器类组件。因此本方案的重点不是增加 EQ 段数，而是：

1. 让 `process.rs` 形成清晰的 DSP 阶段边界；
2. 提供通道级处理与可配置 crossfeed；
3. 提供可用的 FIR 卷积房间校正；
4. 保持配置、IPC、CLI、UI 的一致与可回滚。

### 2.3 明确不做

- VST3 / CLAP / AU / LV2 插件宿主
- 多声道解码、环绕上混/下混、Atmos/Ambisonics
- 实时频谱分析仪与实时麦克风测量
- 自动生成房间校正参数 / 自动 EQ 拟合（可导入外部工具生成的 IR）
- 线性相位 EQ 全链替换（FIR 仅用于卷积阶段）
- 头动追踪与动态 HRTF
- 工程文件、自动化包络、离线渲染

## 3. 架构设计

### 3.1 DSP 链路

```text
ReplayGain（解码侧）→ ring
  → 静态 EQ → 动态 EQ
  → spatial 阶段：
      通道矩阵（L/R → M/S 或矩阵混合）
      → 每声道/每声像 EQ（IIR）
      → 立体声宽度 / balance / bass mono
      → crossfeed（可配置；旧 weak/strong 映射）
      → FIR 房间校正卷积（可选，真立体声）
  → 响度补偿
  → 音量
  → soft_limit
```

约束：

- spatial 阶段关闭时逐位透传，不增加延迟。
- 结构变化（开关空间处理、切矩阵模式、切 IR）走淡出/替换/淡入。
- 数值变化（width、干湿比、EQ 参数）走滑音或短平滑。
- `bitperfect`、DoP、native DSD 继续旁路整个 spatial 阶段。
- 低频单声道化（bass mono）首版用 IIR 分频或短 FIR；若用 FIR 必须计入延迟预算。

### 3.2 模块边界

建议新增 `crates/v1vid-core/src/spatial/`：

```text
spatial/
  mod.rs        // 数据模型、校验、SpatialControl、配置版本
  matrix.rs     // 通道矩阵、M/S 变换、width、balance
  channel_eq.rs // 每声道/每声像 IIR 与响应
  crossfeed.rs  // 可配置 crossfeed（或从旧 crossfeed.rs 迁移并保留兼容导出）
  convolution.rs// IR 解析、分块 FFT 卷积、延迟/干湿比
  response.rs   // 空间阶段响应计算（IIR 幅频、FIR 频响）
  tests.rs
```

边界规则：

- `spatial/` 不依赖 `player`、`engine`、`config`、PipeWire、UI。
- 依赖限制：`std`、`serde`、现有 `biquad`；FFT 依赖需单独评估（见第 10 节）。
- 对外只暴露小 API：`SpatialConfig` / `SpatialProcessor` / `SpatialControl`。
- `Crossfeed` 旧 API 可保留一层薄封装，避免一次改动波及现有测试与配置。

## 4. 数据模型

### 4.1 `SpatialConfig`

建议结构（字段名可在实现前再定，原则不变）：

| 字段 | 类型 | 默认 | 说明 |
|---|---|---|---|
| `enabled` | bool | false | 总开关 |
| `version` | u32 | 1 | schema 版本 |
| `matrix` | `MatrixConfig` | 直通 | 通道混合与 M/S 模式 |
| `left_eq` / `right_eq` | `Vec<SpatialEqBand>` | 空 | L/R 独立参数 EQ |
| `mid_eq` / `side_eq` | `Vec<SpatialEqBand>` | 空 | M/S 参数 EQ，与 L/R 二选一或串接需明确 |
| `width` | f32 | 1.0 | 立体声宽度，0–2（范围待定） |
| `balance` | f32 | 0.0 | 左右平衡，-1…+1 |
| `bass_mono` | `Option<BassMonoConfig>` | None | 截止频率、斜率 |
| `crossfeed` | `CrossfeedConfig` | Off | 可配置参数或预设引用 |
| `convolution` | `Option<ConvolutionConfig>` | None | IR 路径、干湿比、预延迟、增益 |

`SpatialEqBand` 可复用现有 `FilterKind`、`freq/gain_db/q/enabled`，但**不包含** `dynamic`（首版空间 EQ 只做静态；动态每声道涉及检测联动策略，放后续）。如果后续要加动态，单独定义检测通道（L/R/M/S/linked）而不是复用 `EqBand.dynamic`。

### 4.2 通道模式

需要先明确三种处理方式的互斥/串联关系，避免用户困惑：

- 方案 A：`Stereo` 模式（L/R 独立 EQ）与 `MidSide` 模式（M/S EQ）互斥选择，曲线显示对应声道。
- 方案 B：串联：L/R 先做，再转 M/S 做，最后转回。灵活但参数多、响应难直观展示。

**建议首版采用方案 A（互斥），降低 UI 和曲线复杂度；矩阵混合单独提供直通/交换/单声道/自定义 2×2 矩阵。**

### 4.3 Crossfeed 配置

| 字段 | 类型 | 默认 | 范围/说明 |
|---|---|---|---|
| `preset` | enum | `Off` | `Off / Weak / Strong / Custom`，兼容旧值 |
| `cutoff_hz` | f32 | 700 | 100–3000 Hz |
| `delay_ms` / `delay_samples` | f32 | 0.30 ms 等效 | 0.1–1.0 ms，按流率换算样本 |
| `cross_gain` | f32 | 0.2 | 0.0–0.5 |
| `direct_gain_comp` | f32 | 1.0 | 或由增益公式自动推导 |
| `headphone_profile` | Option<String> | None | 可选预设名，不参与 DSP 校验 |

旧 `Config.crossfeed` / `CrossfeedMode` 加载时迁移到 `SpatialConfig.crossfeed`，或保留旧字段并在处理器中映射；迁移规则必须在实现前测试旧配置向后兼容。

### 4.4 FIR 卷积配置

| 字段 | 类型 | 默认 | 说明 |
|---|---|---|---|
| `ir_path` | String | 空 | WAV/AIFF 路径；相对/绝对路径规则与现有预设一致 |
| `mix` | f32 | 100% | 0–100%，干湿比 |
| `preamp_db` | f32 | 0 | 防止卷积后削波 |
| `pre_delay_ms` | f32 | 0 | 可选额外预延迟，0–100 ms |
| `channel_mode` | enum | `TrueStereo` | `Stereo` 两路 / `TrueStereo` 四路 |
| `normalize` | bool | true | 按 IR 能量或峰值归一化，策略需固定并测试 |
| `latency_frames` | u32 | 只读 | 由 IR 长度与分块算法推导，运行时报告，不手填 |

IR 文件不直接写进 `config.json`，只存路径与元数据；daemon 重启后若 IR 缺失则回退旁路并给出状态提示，不阻塞播放。

## 5. DSP 设计

### 5.1 通道矩阵 / M-S / width / balance

- 2×2 矩阵：`L' = aL + bR`、`R' = cL + dR`；直通、交换、单声道、自定义矩阵都应可验证。
- M/S：`M = (L + R) / 2`、`S = (L - R) / 2`，逆变换 `L = M + S`、`R = M - S`。注意幅度约定，避免 +6 dB 或 −6 dB 错误。
- width：对 S 分量做增益，`width = 0` 为单声道、`1` 为原样；范围上限需防削波，结合 auto headroom/limiter。
- balance：按 dB 或线性增益调整左右；与 width 的先后顺序固定并写入文档。
- 所有矩阵系数在控制率上平滑过渡，结构切换淡出/淡入。
- 响应计算：矩阵本身在频域是常数增益；M/S 与 width 的“响应”以 L/R 转移矩阵展示或只在 UI 标注，避免错误地画成单条频响曲线。

### 5.2 每声道 / 每声像 EQ

- 复用 `biquad` 的 RBJ 系数与 TDF2，或复用现有 `Biquad` 封装。
- 每声道独立固定数组状态，`MAX_SPATIAL_BANDS` 初期建议 16（每声道/每声像各自上限需明确，避免总 CPU 失控）。
- 参数更新沿用 30 ms 滑音、每 32 样本重算系数并保留状态；增删段/换类型/开关走 5 ms 淡入淡出。
- L/R 或 M/S 响应曲线分别计算、分别显示；跨声道总响应需要矩阵合成，不在首版强求单条曲线。
- 动态检测策略：若后续给空间 EQ 加动态，必须定义检测取自 L、R、M、S 还是联动；不得直接复用当前“取左右较大者”的隐含行为。

### 5.3 可配置 Crossfeed

- 沿用当前结构：交叉延迟线 + 一阶低通 + 直接增益补偿。
- 参数随流率缩放：延迟样本数按 `sample_rate / REFERENCE_RATE` 缩放并限制最大延迟；低通 alpha 用实际流率计算。
- 预设映射：
  - `Weak` / `Strong` 保持现有听感与测试近似不变；
  - `Custom` 暴露 cutoff / delay / cross_gain。
- 预设切换和参数拖动必须平滑：当前实现切模式会 `reset()`，升级时对 `Custom` 数值编辑走参数平滑，模式切换淡出/淡入。
- CPU 极低，无需 FFT。

### 5.4 FIR 房间校正卷积

#### 算法

采用分块 FFT 卷积（partitioned convolution），推荐结构：

- 固定块长，如 256/512/1024 样本（实现前按延迟与 CPU 基准选择）；
- Uniform partitioned 或 non-uniform partitioned（前段小块降延迟，后段大块降 CPU）；
- 立体声模式：2 路 IR（L→L、R→R）；
- 真立体声模式：4 路 IR（L→L、L→R、R→L、R→R），兼容交叉路径；
- 频域复数乘加、重叠保留/重叠相加需与 FFT 约定一致，写单测对比直接卷积参考实现。

#### 实时约束

- 所有 FFT 缓冲、频域 IR、输入历史在加载 IR / 换流率时分配好；音频回调内不分配、不加锁、不做文件 IO。
- 参数（mix、preamp、pre_delay）可平滑；切换/清空 IR 走淡出/淡入。
- 换采样率：经 `EqControl::apply` 同样的版本/采样率检查路径，重新处理 IR（建议离线重采样到流率或按流率重新分块设计），期间淡出淡入。
- 旁路：`bitperfect`、DoP、native DSD 完全跳过，不引入延迟也不改动样本。
- 延迟：FIR 会带来固定处理延迟；`PlayerState` 应能报告 `spatial_latency_frames`/毫秒，实现时再决定位置显示是否补偿。seek/flush 必须清空卷积历史并保证时间轴一致。
- 与 crossfade/gapless 的交互：ring 不 flush 时卷积状态连续；跨曲淡入淡出不得让旧曲尾音无限循环。

#### IR 导入与解析

- 支持 PCM WAV（16/24/32-bit int、32/64-bit float）与常见 AIFF；单声道 IR 可复制到双声道并提示，多声道 IR 需明确拒绝或映射规则。
- 按项目规范把长度/块大小/声道数当敌意输入：`checked_add`/`saturating_add`、上限（IR 时长、声道数、采样率、文件大小）。
- 解析错误带原因；daemon 侧加载并缓存，配置写入失败或文件缺失要反馈到 UI/CLI。
- IR 资源随配置路径引用；删除/移动文件后进入明确回退状态。

#### 依赖评估

项目已有自研 FFT 用于 `spectrum`（16384 点真实信号）。卷积需要复数 FFT 与正反变换，可选：

1. 复用/扩展现有 FFT（无新依赖，但需验证性能与正确性）；
2. 引入 `rustfft`（MIT，需查许可证并更新 `THIRD_PARTY_NOTICES.md` 与 `deny.toml` 允许列表，若允许）。

实现 M4.3 前先做小型基准：在 48/96/192 kHz 下比较块长与 CPU，再定依赖。不得未经测量承诺 CPU 数字。

### 5.5 平滑与切换

- 数值编辑：空间参数滑音 30 ms（width/balance/mix/preamp/IIR 参数），沿用 `EqProcessor` 的控制率与 `retune` 思路。
- 结构性变化：spatial 总开关、矩阵模式切换、IR 更换、IIR 段增删/换类型走 5 ms 淡出/淡入。
- 关闭空间阶段并稳定后回到透传路径，避免无意义运算。
- 所有增益变化在 `soft_limit` 之前完成；auto preamp / headroom 要覆盖 width、矩阵与卷积增益。

## 6. 线程、IPC、配置、CLI

### 6.1 实时数据通道

沿用 `EqControl` 模式：

- `SpatialControl`：`AtomicBool` 开关 + `AtomicU64` 版本号 + `Mutex<SpatialConfig>`（或只拷贝标量/固定数组的快照）。
- 音频回调只 `try_lock`，锁定后拷贝到栈上固定结构，不做堆分配；IR 的 FFT 频域数据通过只读共享句柄（实现时确保释放时机安全，不阻塞回调）。
- 处理器检测版本与流率变化；同率编辑走平滑路径，换率重建。

### 6.2 IPC / CLI

建议接口（实现前可再定命名）：

- `player.spatial.get`：返回当前配置与运行时状态（IR 是否已加载、延迟、错误信息）。
- `player.spatial.set`：接收完整 config 与 `persist` 标志，校验后写入；`persist=false` 用于 UI 预览。
- `player.spatial.ir.load` / 也可由 `set` 携带路径并返回加载结果（需明确文件读取在 daemon 侧、返回错误）。
- CLI：`ctl spatial get|set|on|off|ir <file>|crossfeed <off|weak|strong|custom>` 等，保持与现有 `ctl eq *` 风格一致。
- `Engine` 侧负责 serde 解析、校验、写 `config.json`；失败返回错误而不是静默忽略。
- `bitperfect` / native DSD 旁路提示由 UI/CLI 读取模式状态展示，不改变现有语义。

### 6.3 配置兼容

- `Config` 新增 `spatial: SpatialConfig`，`serde(default)`，旧配置无损加载为关闭。
- 旧 `crossfeed` 字段处理：保留反序列化兼容并迁移/映射到 `SpatialConfig.crossfeed`，或双写期间以新字段为准；迁移表见第 13 节风险。
- `SpatialConfig.version` 预留迁移；未知更高版本拒绝而不是猜字段。
- 所有新增参数范围在 IPC/导入边界校验，音频回调再做防御性 clamp。

## 7. UI 设计

### 7.1 入口与页面

- 在均衡页增加「空间」子页或独立 tab（窄窗口仍保持设置页入口兜底），复用 `View::Eq` 的页面骨架或新增 `View::Spatial`，实现前评估顶栏空间与导航一致性。
- 页面状态可复用 `EqEditor` 的草稿、60 ms 去抖预览、松手提交、离开提交、undo/redo、A/B 语义。

### 7.2 内容

1. **总开关与状态**：当前处理链路、IR 加载状态与延迟、bitperfect/native DSD 旁路提示。
2. **通道 / 声场**：模式选择（Stereo / MidSide / Matrix）、width、balance、bass mono 频率与开关。
3. **EQ 编辑**：复用曲线绘制与拖拽交互；在 L/R 或 M/S 视图下分别显示对应两声道曲线；支持段增删、类型、频率/增益/Q、启用、solo（仅预览，不落盘）。
4. **Crossfeed**：预设与自定义参数滑条/数值，保留旧 weak/strong 选择。
5. **房间校正**：IR 路径输入与加载按钮、加载错误、干湿比、preamp、预延迟；展示 IR 长度/采样率/延迟；显示由 IR FFT 得到的频响预览（如有需要单独刻度或归一化说明）。
6. **预设/配置**：保存为命名预设、加载、删除、A/B、undo/redo 与 EQ 页体验一致；若首版不做空间预设管理，至少支持配置保存与重置为默认，计划需明确取舍。

### 7.3 交互注意

- 曲线视口缩放/平移可复用 `app/eq.rs` 的纯函数与测试；曲线缓存键需包含声道视图、空间模式、IR 版本。
- 拖动预览仍走 60 ms 尾随去抖且 `persist=false`，松手/离开/重开页面 `persist=true`。
- IR 加载为重操作，只在文件选择/路径提交时执行，不在每次滑条拖动执行；加载过程不阻塞音频回调。
- 窄窗口与无障碍：控件不溢出，数值输入与滑条并存。

## 8. 分阶段实施

每一步独立提交，保持可编译、可测试、可回滚；代码与文档分开提交。

### M4.0：决策与骨架（无用户可见功能）

| 步骤 | 内容 | 验收 |
|---|---|---|
| 0 | 本计划文档评审并确认能力边界、数据模型、IR 格式与延迟策略 | 文档审阅通过 |
| 1 | 定义 `SpatialConfig` / `SpatialProcessor` / `SpatialControl` 骨架与配置版本；`process.rs` 预留 spatial 阶段位置（默认关闭透传） | 旧配置无损加载；关闭时 bit-exact/null test；core 测试通过 |

### M4.1：矩阵 / 每声道 EQ / 声场参数

| 步骤 | 内容 | 验收 |
|---|---|---|
| 1 | 2×2 矩阵、M/S 变换、width、balance 的纯 DSP 与单元测试 | 直通/交换/单声道/width/balance 数学正确；无 NaN；旁路逐位一致 |
| 2 | L/R 或 M/S 每声道静态参数 EQ（复用 biquad 与响应计算），含无爆音参数更新 | 与解析响应误差 < 0.01 dB；切换/拖动无 click；CPU 预算实测 |
| 3 | bass mono（IIR 分频实现，若改为 FIR 需在文档更新延迟说明） | 频率响应测试；与矩阵/width 顺序固定并有测试 |
| 4 | 接入 `process.rs`、`SpatialControl`、IPC/CLI/配置持久化 | 预览 `persist=false` 不写盘；`persist=true` 往返；重启保留；bitperfect/DoP/DSD 旁路 |

### M4.2：Crossfeed 升级与迁移

| 步骤 | 内容 | 验收 |
|---|---|---|
| 1 | 可配置 crossfeed 参数与 `Weak/Strong` 兼容映射；延迟/低通随流率缩放 | 旧配置/旧模式行为保持；多采样率测试 |
| 2 | 参数平滑与模式切换淡入淡出；迁入 spatial 阶段 | 切换无 click；与旧链路对比无明显回退 |
| 3 | 内置风格预设与 UI/CLI 接线 | 参数校验；预设切换测试 |

### M4.3：FIR 房间校正

| 步骤 | 内容 | 验收 |
|---|---|---|
| 1 | WAV/AIFF IR 解析（严格边界检查与 fuzz/回归测试） | 恶意长度/声道数不 panic、不 OOM；错误信息明确 |
| 2 | 分块 FFT 卷积离线原型与参考直接卷积对比 | 输出误差在目标范围内；立体声/真立体声路径正确 |
| 3 | 实时无分配卷积接入处理器；换率、flush/seek、切 IR 淡入淡出；延迟报告 | 回调零分配；切换无 click；旁路逐位一致；位置/延迟符合设计 |
| 4 | 干湿比、preamp、预延迟、缺失 IR 回退、状态回报 | 文件缺失不阻塞播放；错误在 UI/CLI 可见 |
| 5 | CPU/内存基准与依赖决策记录（自研 FFT 或 `rustfft` + 许可证更新） | 48/96/192 kHz 实测数据落文档；门禁内 |

### M4.4：空间页 UI

| 步骤 | 内容 | 验收 |
|---|---|---|
| 1 | 页面骨架、入口、状态同步、草稿/预览/提交机制 | 页面可开；窄窗口入口可用；离开页面保存 |
| 2 | 通道/声场控件与 L/R 或 M/S 曲线编辑（复用 eq 编辑交互） | 交互与曲线一致；切换声道视图缓存正确 |
| 3 | Crossfeed 控件、IR 导入与频响预览、错误提示 | 导入错误不破坏当前配置；延迟/状态可见 |
| 4 | 预设/重置/undo/A-B（范围按决策记录确认）与文档收尾 | UI 测试通过；手工听感与长跑记录 |

### M4.5（可选远期）：静态 HRTF / SOFA

- 仅在明确需求与 HRTF 资产许可确认后启动。
- 首版只做固定预设静态双耳，不做头动追踪。
- 需单独评估资产许可、重采样/延迟、与现有 crossfeed 的互斥关系和 CPU。

## 9. 质量门禁

| 指标 | 目标 | 验证 |
|---|---|---|
| 关闭/旁路 | bit-exact | null test（含 bitperfect/DoP/DSD 路径） |
| 默认关闭透传 | 与当前输出逐位一致 | 现有 process 测试 + 新增 null test |
| 矩阵/M-S | 各模式数学关系误差 < 1e-5（浮点容差内）；无幅度约定错误 | 单元测试 |
| 每声道 EQ | 解析响应误差 < 0.01 dB；实测 ≤ 0.1 dB | 解析 + 离线扫频 |
| 参数平滑 | 拖动/切换最大样本差分 ≤ 1.5× 稳态目标（沿用 EQ 门禁） | 离线正弦测试 |
| 结构性切换 | 无尖峰/click | 5 ms 淡入淡出 + 听感 |
| Crossfeed 兼容 | 旧 weak/strong 行为不退化；多采样率缩放正确 | 回归测试 |
| 卷积正确性 | 与直接卷积参考误差在设定阈值内（离线/单测） | 单测 + 参考实现 |
| IR 解析健壮性 | 任意畸形 IR 不 panic、不 OOM、耗时受限 | 单测 + fuzz 目标（若加解析器） |
| 换采样率 | 44.1/48/88.2/96/176.4/192 kHz 正确重建 | 单测 |
| 延迟 | 报告值与实际冲激响应位置一致 | 冲激测试 |
| 实时安全 | 回调内无分配、无阻塞锁、无 panic、无文件 IO | 代码审查 + 长跑 |
| CPU | 16 段每声道 EQ 与卷积在预算内（预算在 M4.3 基准后确定并写入文档） | release 实测 |
| 内存 | 卷积缓冲有上限；IR 长度/声道数限制明确 | 代码审查 + 测试 |
| 稳定性 | 连续 1 小时无 NaN/denormal/漂移/爆音 | 长跑测试 |
| 配置兼容 | 旧配置无损加载；新字段默认关闭；缺失 IR 可恢复 | 序列化往返 + 隔离 daemon |
| UI 预览节流 | 拖动期间 IPC ≤ ~17 次/s；IR 只在提交时加载 | 订阅计数/日志 |

## 10. 依赖与许可证

| 候选 | 许可证 | 用途 | 决策 |
|---|---|---|---|
| `biquad 0.6` | MIT/Apache-2.0 | 每声道静态 EQ 系数 + TDF2 | 已有，复用 |
| 自研 FFT（`spectrum` 现有） | 项目 MIT | 卷积 FFT（如需扩展为复数 IFFT） | 优先评估性能后决定 |
| `rustfft` | MIT | 分块卷积 FFT | 若自研不满足性能/正确性要求再引入；引入需更新 `THIRD_PARTY_NOTICES.md`、`deny.toml` 与 UI 依赖表 |
| HRTF/SOFA 资产 | 取决于来源 | M4.5 | 未确认前不引入；不得使用许可不明数据 |

## 11. 风险与边界

- **延迟与时间轴**：FIR 会引入固定延迟；seek/flush/切 IR/换率/跨曲淡出都必须对齐，否则出现定位偏移或残留尾音。
- **内存与 CPU**：长 IR 在 192 kHz 下频域缓冲与乘法成本上升；必须设 IR 时长/声道/采样率上限并实测。
- **音频回调安全**：IR 加载、解析、重采样不能在回调内发生；共享状态释放必须保证回调侧不会悬垂。
- **旁路一致性**：bitperfect/DoP/native DSD 的逐位保证不能被空间阶段破坏；关闭与稳定后必须回到零成本透传路径。
- **配置迁移**：旧 `crossfeed` 字段与新 `SpatialConfig` 的优先级、双写或迁移规则要明确，避免用户听感突然变化。
- **UI 复杂度**：L/R 与 M/S 两套曲线、矩阵模式、IR 预览容易让页面拥挤；首版坚持互斥模式并复用 eq 页交互。
- **响应展示**：M/S/矩阵是二维转移关系，不能只画一条“总响应”误导用户；文档和 UI 图例要说明。
- **Wave/IR 解析安全**：按项目规范把长度/声道数/块大小当敌意输入，防止 OOM/越界/panic。
- **不要过度承诺**：不称“母带级”或“专业校准”，用门禁与实测数据说话。

## 12. 验证方法

- **单元测试**：矩阵、M/S、width、balance、每声道 EQ 响应、crossfeed 多采样率缩放、IR 解析边界、卷积与参考实现对比、延迟位置。
- **Null test**：空间关闭、默认配置、bitperfect/DoP/DSD 路径逐位一致；检测透传与旁路无隐藏增益或延迟。
- **离线端到端**：用冲激响应与扫频/白噪声验证频响、干湿比与卷积幅度；对 IR 卷积用直接卷积作 oracle。
- **实时性能**：release 构建在 48/96/192 kHz 实测每声道 16 段 EQ、crossfeed、不同 IR 长度卷积的单核占用与内存；记录到本文件。
- **长跑**：至少 1 小时播放，含切 IR、切模式、换率、seek、跨曲，观察 NaN/CPU/内存/爆音。
- **实机**：隔离 daemon + 真实 DAC/耳机/音箱，验证听感、模式切换与 bitperfect 行为；用户做听感确认。
- **UI 测试**：空间页草稿/预览/提交、离开页面保存、IR 错误提示、曲线视图切换、窄窗口入口。

## 13. 开放问题

1. 首版空间 EQ 是否只做静态、动态每声道延后？当前计划建议首版静态。
2. L/R 与 M/S 采用互斥模式（建议）还是串联？
3. IR 文件格式最小集合：WAV 是否必须支持 AIFF？是否支持 32-bit float？多声道 IR 拒绝还是取前两路？
4. FIR 延迟是否在 UI 播放进度中补偿，还是仅显示提示？是否需要整体延迟校准（视频/歌词同步）？
5. 卷积 FFT 用自研扩展还是引入 `rustfft`？需先做基准与许可证检查。
6. 空间配置是否需要独立命名预设，还是复用式「当前配置 + 保存为」管理？是否与 EQ 预设绑定？
7. bass mono 用 IIR 分频还是短 FIR？若用 FIR 会增加延迟预算。
8. 是否需要把旧 `crossfeed` 字段彻底迁移，还是长期保留双字段兼容？
9. 耳机目标用户是否足以支撑 M4.5 静态 HRTF？资产来源与许可如何解决？
10. CPU/内存预算与最低支持平台（包括 Windows WASAPI、aarch64/riscv64）由谁验收？

## 14. Definition of Done（M4.1–M4.3 核心部分）

- 旧配置无损加载；默认关闭空间处理且输出逐位不变。
- 支持 2×2 矩阵、M/S、width、balance、bass mono、L/R 或 M/S 静态每声道 EQ，参数范围受校验。
- Crossfeed 可配置并与旧 weak/strong 兼容；延迟/低通随流率缩放。
- 支持 WAV/AIFF IR 导入、立体声与真立体声分块 FFT 卷积、干湿比、preamp、预延迟、延迟报告与缺失回退。
- 音频回调内无分配、无阻塞锁、无文件 IO；bitperfect/DoP/native DSD 旁路语义不变。
- 换采样率、seek/flush、切 IR/模式均平滑且无 click、无残留尾音。
- IPC/CLI/配置/UI 闭环；`persist=false` 预览不写盘，`persist=true` 重启保留。
- 质量门禁与基准数据记录在文档；`cargo fmt/clippy/test` 与许可证检查通过。
- 文档更新：README、`docs/PROGRESS.md`、`AGENTS.md`、`THIRD_PARTY_NOTICES.md`（如有新依赖）。

## 15. 变更记录

| 日期 | 内容 |
|---|---|
| 2026-12-18 | 创建空间 EQ / 空间处理计划：现状审视、能力分层、独立的 spatial 阶段与配置模型、矩阵/M-S/每声道 EQ、可配置 crossfeed、分块 FFT 卷积房间校正、IPC/CLI/UI、M4.0–M4.5 里程碑与质量门禁；仅文档，未写代码 |
