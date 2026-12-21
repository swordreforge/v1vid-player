# v1vid 高级空间 EQ / 空间处理方案

- 状态：M4.0–M4.5 已实现（空间页 UI 首版、预设/绑定迭代、空间 A/B/自定义矩阵面板/HRTF 频响预览、静态 HRTF/SOFA 双耳，以及 M4.3 后续 AIFF 与多声道/四路真立体声 IR）
- 日期：2026-12-18
- 基线：`25b0e49`（功能代码基线；文档在 `292672f` 之后持续更新）
- 适用范围：`crates/v1vid-core/src/eq/`、`crates/v1vid-core/src/spatial/`、`crates/v1vid-core/src/player/output/process.rs`、`crates/v1vid-core/src/model.rs`、`crates/v1vid-core/src/config.rs`、`crates/v1vid-core/src/engine/handlers/player.rs`、`crates/v1vid-core/src/api/client.rs`、`crates/v1vid/src/ctl.rs`、`crates/v1vid-ui`
- 目标：在保持现有参数 EQ / 动态 EQ 与 bit-perfect 语义不变的前提下，补齐「通道级 EQ + M/S + 立体声宽度 + 可配置 crossfeed + FIR 房间校正卷积」这一层空间处理能力，达到 Foobar2000 搭配矩阵混音 / crossfeed / 卷积器组件的 prosumer 深度。
- 非目标：不做 VST/CLAP 宿主、不做多声道/环绕/Atmos 解码与输出、不做实时麦克风测量与自动房间拟合、首版不做头动 HRTF。

## 决策记录（2026-12-18）

| 项目 | 决定 |
|---|---|
| 空间处理归属 | 独立模块与独立 DSP 阶段，不把空间字段塞进 `EqBand` / `EqPreset` |
| 能力边界 | 做到 FIR 房间校正卷积（真立体声）与静态 HRTF 双耳为止；头动追踪、多声道列为远期可选 |
| 信号位置 | `EQ(静态+动态) → spatial 阶段（矩阵/每声道 EQ/M-S/width/bass mono/crossfeed/FIR）→ 响度补偿 → 音量 → soft_limit` |
| Crossfeed | 迁入 spatial 阶段；旧 `Config.crossfeed` / `CrossfeedMode` 字段彻底迁移到 `SpatialConfig.crossfeed` 后移除旧字段，不做长期双字段兼容；`Weak` / `Strong` 作为内置预设保留 |
| 每声道 EQ | 首版只做静态段；L/R 与 M/S 采用互斥模式；每声道/每声像至少支持 16 段；动态每声道延后 |
| bass mono | 首版用 IIR 分频实现；短 FIR 方案后续再评估 |
| FIR 房间校正 | 首版做 IR 文件导入（WAV 与 32-bit float 必须支持），不做麦克风测量；使用分块 FFT 卷积，回调内零分配；AIFF 与多声道 IR（4 声道真立体声四路、其余取前两路提示）分阶段后续已补齐 |
| 延迟 | 若 FIR 延迟可感知/明显，则对播放进度做补偿，目标是和不过 FIR 时的播放位置对齐；seek/flush/切 IR 需要对齐；bitperfect/DoP/native DSD 继续完全旁路 |
| 采样率 | IIR 参数按实际流率设计；IR 在加载/重建时按流率处理（重采样或离线设计），换率重建并淡入淡出 |
| 命名预设 | 空间配置有独立命名预设；建议与 EQ 预设绑定（EQ 预设记录可选空间预设名，加载时联动加载，缺失时回退并提示） |
| FFT / 依赖 | 基准比较自研 FFT 与 `rustfft` / `realfft` / `fft-convolver`；许可证要求宽松（MIT / Apache-2.0）；实现前更新依赖与许可证记录 |
| 配置存储 | `config.json` 新增独立 `spatial` 配置与版本号，独立 IPC / CLI；旧 `crossfeed` 一次性迁移后删除旧字段 |
| 拆 crate | 暂不拆；保持 `spatial/` 为 crate-ready module，规则同 `eq/` |
| 验收方式 | 先通过自动化检查（单测、fmt/clippy、依赖与许可证检查），平台矩阵由现有 CI/CD 兜底（含 Linux/Windows 及相关目标） |
| HRTF 资产 | 随包分发 MIT KEMAR Normal/Large（无使用限制，要求引用 Gardner & Martin 1995, DOI 10.1121/1.412407）以及 CC BY 4.0 Meta SS2 两位个体（MQJ641 / SSQ718，未标注族裔，按年龄中位数一男一女筛选，不宣称为亚洲人）；SADIE II 不随包分发（本地 SOFA 内嵌 License 实为 University of York Non-Commercial，与 SONICOM 元数据摘要不一致），运行时可由用户通过自定义 `.sofa` 路径自行加载 |
| 实施节奏 | M4.1 矩阵/每声道 EQ → M4.2 crossfeed → M4.3 FIR → M4.4 UI 与预设/绑定迭代 → M4.5 静态 HRTF |

## 1. 现状审视

### 1.1 已有能力

`crates/v1vid-core/src/eq/` 当前提供：

- `mod.rs`：8 种 RBJ 类型（Peaking、LowShelf、HighShelf、LowPass、HighPass、BandPass、Notch、AllPass），16 段（`MAX_BANDS`），模型上限 32（`MAX_MODEL_BANDS`），AutoEQ 文本导入，auto preamp，校验。
- `dsp.rs`：`EqProcessor` 固定数组无分配；静态 biquad TDF2；每段电平相关动态 Cut/Boost，TPT SVF 检测/应用，L/R 联动（取大者），48 kHz 控制率，软膝、attack/release/range；数值参数 30 ms 滑音，结构变化 5 ms 淡出/淡入；换采样率硬重建。
- `response.rs`：`EqResponse` 每红绘只设计一次系数，求幅频响应；动态 boost 的最坏情况用于 `auto_preamp`。
- `crossfeed.rs`：`off / weak / strong` 两档固定设置，延迟线 + 一阶低通，延迟和低通系数随流率缩放（基线；M4.2 已迁入 `spatial/crossfeed.rs`）。
- `player/output/process.rs`：后端无关块处理链 `EQ → crossfeed → equal_loudness → 音量 → soft_limit`（基线；现链为 `EQ → spatial（含 crossfeed）→ equal_loudness → 音量 → soft_limit`）；`bitperfect`、DoP、native DSD 旁路。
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
| 空间增强 | 通道矩阵、M/S、width、bass mono、可配置 crossfeed | 已实现（M4.1–M4.2） |
| 房间校正 | FIR 卷积、IR 导入、干湿比、延迟管理 | 已实现（M4.3） |
| 耳机双耳 | 静态 HRTF / SOFA | 已实现（M4.5，固定双耳/虚拟扬声器；无头动追踪） |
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
      → crossfeed（可配置；旧 weak/strong 映射）或静态 HRTF 双耳（启用 HRTF 时交叉馈送旁路）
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
- 低频单声道化（bass mono）首版用 IIR 分频实现；短 FIR 方案后续再评估，不进入首版延迟预算。
- 静态 HRTF 双耳使用两个 ±夹角虚拟扬声器、四路分块卷积；与交叉馈送互斥（HRTF 激活时旁路交叉馈送但保留参数），固定 256 帧处理延迟，与 FIR 同时启用时延迟相加。

### 3.2 模块边界

`crates/v1vid-core/src/spatial/` 实际结构（M4.0–M4.5 已落地）：

```text
spatial/
  mod.rs        // 数据模型、校验、SpatialControl、配置版本、SpatialState/Status
  dsp.rs        // 矩阵 / M-S / width / balance、每声道静态 EQ、bass mono 与实时平滑
  crossfeed.rs  // 可配置 crossfeed（由旧 crossfeed.rs 迁入，旧配置字段一次性迁移）
  convolution.rs// WAV/AIFF IR 解析、离线重采样、频响预览、分块 FFT 卷积与延迟
  hrtf.rs       // 静态 SOFA HRTF 解析（sofar）、内置 KEMAR/Meta SS2 预设、四路双耳内核准备
  tests.rs
```

边界规则（更新）：

- `spatial/` 不依赖 `player`、`engine`、`config`、PipeWire、UI；`player.rs` 负责后台 IR/HRTF 加载与换率准备并调用 `SpatialControl`。
- 依赖：`std`、`serde`、`biquad`、`fft-convolver` 0.4（MIT）、`realfft` 3.5（MIT）、`sofar` 0.4.1（MIT OR Apache-2.0，关闭 `dsp`/`resample` 默认特性）；许可证已记录在 `THIRD_PARTY_NOTICES.md`（见第 10 节与 §5.4/§5.5 实现记录）。
- 对外只暴露小 API：`SpatialConfig` / `SpatialPreset` / `SpatialProcessor` / `SpatialControl`。
- 旧 `Crossfeed` 旧 API 在迁移期通过测试后移除，不长期保留双配置字段；`Weak` / `Strong` 的听感由新 `CrossfeedConfig` 预设覆盖。

## 4. 数据模型

### 4.1 `SpatialConfig`

`SpatialConfig` 采用与 `EqConfig` 相近的结构：`enabled`、`version`、`preset: SpatialPreset`、`saved: Vec<SpatialPreset>`；其中 `SpatialPreset` 承载下列 DSP 参数（也可先平铺在 `SpatialConfig`，但活动配置与命名预设的字段必须可无损往返）：

| 字段 | 类型 | 默认 | 说明 |
|---|---|---|---|
| `enabled` | bool | false | 总开关 |
| `version` | u32 | 1 | schema 版本 |
| `enhance_enabled` | bool | true | 「空间增强」模块开关：false 时旁路矩阵/M-S/通道 EQ/宽度/平衡/bass mono/crossfeed，字段保留；FIR 是独立模块 |
| `channel_mode` | enum | `Stereo` | `Stereo` / `MidSide` / `Matrix`；L/R 与 M/S 互斥 |
| `matrix` | `MatrixConfig` | 直通 | 通道混合 2×2 |
| `left_eq` / `right_eq` | `Vec<SpatialEqBand>` | 空 | L/R 独立参数 EQ（`Stereo` 模式） |
| `mid_eq` / `side_eq` | `Vec<SpatialEqBand>` | 空 | M/S 参数 EQ（`MidSide` 模式），与 L/R 互斥 |
| `width` | f32 | 1.0 | 立体声宽度，0–2（范围实现前定稿） |
| `balance` | f32 | 0.0 | 左右平衡，-1…+1 |
| `bass_mono` | `Option<BassMonoConfig>` | None | 截止频率、斜率（首版 IIR） |
| `crossfeed` | `CrossfeedConfig` | Off | 可配置参数或预设引用 |
| `convolution` | `Option<ConvolutionConfig>` | None | IR 路径、干湿比、预延迟、增益 |
| `hrtf` | `Option<HrtfConfig>` | None | 静态双耳 HRTF：配置来源、虚拟扬声器角度/仰角、干湿比、前级增益 |
| `preset` / `saved` | `SpatialPreset` / `Vec<SpatialPreset>` | 当前配置 / 空 | 活动配置与独立命名预设 |

- `SpatialEqBand` 可复用现有 `FilterKind`、`freq/gain_db/q/enabled`，但**不包含** `dynamic`（首版空间 EQ 只做静态；动态每声道涉及检测联动策略，放后续）。如果后续要加动态，单独定义检测通道（L/R/M/S/linked）而不是复用 `EqBand.dynamic`；每声道/每声像至少支持 16 段。
- 与 EQ 预设绑定：`EqPreset` 增加可选字段（如 `spatial_preset: Option<String>`，`serde(default)`），指向 `SpatialConfig.saved` 的名字；加载 EQ 预设时若绑定存在则联动加载对应空间预设，不存在则保留当前空间配置并在 UI 提示。无绑定不改变当前空间配置。UI 上的绑定编辑位于参数均衡页预设区，修改随 EQ 预设「保存/重命名」写入命名预设，不自动写回；空间预设重命名/删除不反向改写已有绑定，缺失项在均衡页标出并警告（见 `docs/eq-spatial-ui-plan.md` §8.2）。

### 4.2 通道模式

需要先明确三种处理方式的互斥/串联关系，避免用户困惑：

- 方案 A：`Stereo` 模式（L/R 独立 EQ）与 `MidSide` 模式（M/S EQ）互斥选择，曲线显示对应声道。
- 方案 B：串联：L/R 先做，再转 M/S 做，最后转回。灵活但参数多、响应难直观展示。

**已确认采用方案 A（互斥）：`Stereo` 与 `MidSide` 二选一，曲线显示对应声道；矩阵混合单独提供直通/交换/单声道/自定义 2×2 矩阵（UI 自定义矩阵延后）。**

### 4.3 Crossfeed 配置

| 字段 | 类型 | 默认 | 范围/说明 |
|---|---|---|---|
| `preset` | enum | `Off` | `Off / Weak / Strong / Custom`，兼容旧值 |
| `cutoff_hz` | f32 | 700 | 100–3000 Hz |
| `delay_ms` / `delay_samples` | f32 | 0.30 ms 等效 | 0.1–1.0 ms，按流率换算样本 |
| `cross_gain` | f32 | 0.2 | 0.0–0.5 |
| `direct_gain_comp` | f32 | 1.0 | 或由增益公式自动推导 |
| `headphone_profile` | Option<String> | None | 可选预设名，不参与 DSP 校验 |

旧 `Config.crossfeed` / `CrossfeedMode` 按「彻底迁移」处理：首次加载旧配置时转换到 `SpatialConfig.crossfeed` 并写回新格式；此后只读写新字段，旧字段不再序列化输出，迁移代码在兼容窗口结束后删除。迁移后的 `Weak` / `Strong` 听感必须与旧行为做回归对比。

### 4.4 FIR 卷积配置

| 字段 | 类型 | 默认 | 说明 |
|---|---|---|---|
| `ir_path` | String | 空 | IR 路径；支持 WAV 与 AIFF/AIFF-C（PCM 16/24/32-bit + float 32/64-bit）；相对/绝对路径规则与现有预设一致 |
| `mix` | f32 | 100% | 0–100%，干湿比 |
| `preamp_db` | f32 | 0 | 防止卷积后削波 |
| `pre_delay_ms` | f32 | 0 | 可选额外预延迟，0–100 ms |
| `channel_mode` | enum | `TrueStereo` | `Stereo` 两路 / `TrueStereo` 四路 |
| `normalize` | bool | true | 按 IR 能量或峰值归一化，策略需固定并测试 |
| `latency_frames` | u32 | 只读 | 由 IR 长度与分块算法推导，运行时报告，不手填 |

IR 文件不直接写进 `config.json`，只存路径与元数据；daemon 重启后若 IR 缺失则回退旁路并给出状态提示，不阻塞播放。单声道复制到 L/R；4 声道按文件顺序填 LL/LR/RL/RR 真立体声四路；其余多声道取前两路并通过 `IrInfo.note` 提示；超过 16 声道拒绝。

### 4.5 静态 HRTF 配置

`HrtfConfig` 作为 `SpatialPreset.hrtf: Option<HrtfConfig>` 保存：

| 字段 | 类型 | 默认 | 范围/说明 |
|---|---|---|---|
| `enabled` | bool | true（配置存在时） | HRTF 模块开关；关闭时旁路、参数保留 |
| `profile` | enum | `KemarNormal` | `KemarNormal` / `KemarLarge`（内置 MIT KEMAR）/ `MetaSs2A` / `MetaSs2B`（内置 CC BY 4.0 Meta SS2 个体，未标注族裔）/ `Custom`（`sofa_path`） |
| `sofa_path` | String | 空 | `Custom` 使用的 `.sofa` 路径；≤4096 字节；内置 profile 忽略 |
| `speaker_angle_deg` | f32 | 30 | 虚拟扬声器半夹角 0–90°；左声道在 +angle、右声道在 −angle（SOFA 约定正方位角向左） |
| `elevation_deg` | f32 | 0 | 虚拟扬声器仰角 −40–+40° |
| `mix` | f32 | 1.0 | 干湿比 0–1；1.0 为纯双耳 HRTF |
| `preamp_db` | f32 | 0.0 | 湿路增益 −24–+24 dB |

`SpatialStatus` 增加 `hrtf_loaded`、`hrtf_error`、`hrtf_info`（来源名、源/流采样率、重采样后滤波长度、测量方向数、备注/引用、四路平均归一化频响 `response`）；`latency_frames/ms` 表示 FIR 与 HRTF 激活阶段的合计延迟。旧配置无 `hrtf` 字段时按 `None` 无损加载。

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
- 每声道独立固定数组状态；每声道/每声像至少支持 16 段，具体 CPU 预算与固定数组上限在实现前实测确认。
- 首版只做静态段，动态每声道延后。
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
- 延迟：FIR 会带来固定处理延迟；`PlayerState` 应能报告 `spatial_latency_frames`/毫秒。若延迟可感知/明显（阈值在 M4.3 实测后确定，例如影响进度显示或 seek 定位），需要对播放进度做补偿，目标是和不过 FIR 时的播放位置对齐（不是额外追求视频/歌词同步）；若延迟很小则至少显示提示。seek/flush 必须清空卷积历史并保证时间轴一致。
- 与 crossfade/gapless 的交互：ring 不 flush 时卷积状态连续；跨曲淡入淡出不得让旧曲尾音无限循环。

#### IR 导入与解析

- 支持 PCM WAV 与 AIFF/AIFF-C（PCM 16/24/32-bit int、32/64-bit float）；AIFF-C 另接受 16-bit `sowt`，8-bit/其他压缩类型明确拒绝。
- 单声道 IR 复制到 L/R 并提示；2 声道填 LL/RR 直通；4 声道按文件顺序映射 LL/LR/RL/RR 真立体声交叉路径；其他多声道取前两路并提示；源声道数上限 16，超限或畸形输入明确报错。
- 按项目规范把长度/块大小/声道数当敌意输入：`checked_add`/`saturating_add`、上限（IR 时长、声道数、采样率、文件大小）。
- 解析错误带原因；daemon 侧加载并缓存，配置写入失败或文件缺失要反馈到 UI/CLI。
- IR 资源随配置路径引用；删除/移动文件后进入明确回退状态。

#### 依赖评估

项目已有自研 FFT 用于 `spectrum`（16384 点真实信号），同时 `rustfft` 已作为 `symphonia-core` 的传递依赖存在于 `Cargo.lock`。卷积需要复数/实数 FFT 与正反变换，已确认方向：

1. 方案一：复用/扩展现有 FFT（无新依赖，需验证性能与正确性）；
2. 方案二：使用 `realfft` (MIT) / `rustfft` (MIT OR Apache-2.0)，或更省事的 `fft-convolver` (MIT，纯 Rust，内部分块卷积封装，依赖 `realfft` + `thiserror` + `rtsan-standalone`)。

**选型前必须做基准对比（自研 vs `fft-convolver`/`realfft`），许可证只接受 MIT / Apache-2.0 等宽松许可**；引入后更新 `THIRD_PARTY_NOTICES.md`（`scripts/third-party.py` 重新生成依赖表）与 `deny.toml` 检查。基准在 48/96/192 kHz 下比较不同块长与 IR 长度的 CPU/内存，再定最终依赖；不得未经测量承诺 CPU 数字。

#### M4.3 实现记录（2026-12-18）

基准在 release 构建、本机单线程实测（临时 crate，未留在仓库）：

- FFT 单次调用：1024 点自研 radix-2 21.5 µs，realfft 1.4 µs，rustfft 1.6 µs；4096 点自研 81.6 µs，realfft 5.8 µs，rustfft 8.1 µs。自研 FFT 比 `realfft`/`rustfft` 慢约一个数量级，不扩展为卷积 FFT。
- `fft-convolver` 单路 1 s IR（单声道路径；真立体声为 4 路，按 4 倍估算）：48 kHz head=256 两级卷积 5.4 ms/秒（4 路约 2.2% 单核），uniform 256 块 19.0 ms/秒；96 kHz 两级 17.1 ms/秒（约 6.8%）；192 kHz 两级 39.2 ms/秒（约 15.7%）；48 kHz 2 s IR 8.4 ms/秒；head=1024 的 uniform 块为 5.1 ms/秒但引入 21 ms 固定延迟。选择 `fft-convolver 0.4`（MIT）两级卷积、head 256 帧、tail 按 `compute_tail_block_size` 计算；`realfft 3.5`（MIT）仅用于 IR 频响预览。依赖新增 `fft-convolver`、`realfft`、`rtsan-standalone`（Apache-2.0）、`num_cpus`；`rustfft` 原已通过 `symphonia` 传递存在。
- 固定处理延迟 = 256 帧块延迟 + 预延迟 0–100 ms：48 kHz 为 5.33 ms，96 kHz 为 2.67 ms，192 kHz 为 1.33 ms（另加 pre-delay）。块延迟超过 1 ms 即可被进度显示察觉，因此只要 FIR 激活就按 `spatial_latency_frames` 对 `PlayerState.position_ms` 做补偿（seek/flush/换率/切 IR 同样清空历史并重建），并在状态里报告 `spatial_latency_frames`/`ms`。
- IR 限制（M4.3 首版 + 同日后续完成）：支持 WAV 与 AIFF/AIFF-C（PCM 16/24/32-bit、float 32/64-bit；AIFF-C 16-bit `sowt`），文件 ≤64 MB、时长 ≤10 s、采样率 8–384 kHz、源声道数 1–16。单声道 IR 复制到 L/R 并附提示；2 声道 IR 填充 LL/RR 直通路径；4 声道 IR 按文件顺序（LL、LR、RL、RR）填充全部四路真立体声路径，峰值归一化与频响预览覆盖四路；3/6 等多声道取前两路作为 L/R 直通并在 `IrInfo.note` 提示；超过 16 声道、8-bit、非法 AIFF-C 压缩类型与畸形输入返回可读错误。归一化策略为峰值归一化到 1.0（`normalize=false` 关闭，状态给出峰值增益 dB）；IR 在加载/换流率时离线窗函数 sinc 重采样到流率（`BLOCK_FRAMES` 分块、换率时后台线程重建并淡出/淡入）。`ConvolutionChannelMode::Stereo` 只用 LL/RR，`TrueStereo` 在四路滤波器存在时使用交叉路径。
- `player.spatial.get` 返回扁平化 `SpatialState`（配置 + `status`：`ir_loaded`、`ir_path`、`ir_error`、`ir_info`、`latency_frames`、`latency_ms`、`sample_rate`）；`player.spatial.ir.load` 同步校验并应用 IR（失败不改当前配置）；缺失/畸形 IR 仅旁路房间校正模块并保留路径/参数与错误状态，不阻塞播放。

### 5.5 静态 HRTF / SOFA（M4.5 实现记录）

- **解析与依赖**：引入 `sofar` 0.4.1（MIT OR Apache-2.0，纯 Rust，HDF5 解析来自 libmysofa 移植），关闭默认 `dsp`/`resample` 特性，避免引入 `ringbuf`/`rubato`。加载前读取 HDF5 `Data.SamplingRate` 以便按源采样率打开，再用现有 `resample_channel`（32-tap 窗函数 sinc）把选中的四路滤波器重采样到流率；不依赖 sofar 的整表线性重采样。
- **安全边界**：自定义 SOFA 文件上限 64 MB、要求 `.sofa` 扩展名、源采样率 8000–384000 Hz、必须存在 `Data.SamplingRate` 与 `Data.IR`、接收器数必须为 2（双耳）、每滤波器 1–16384 抽头、准备后 ≤65536 抽头、数据内嵌延迟 ≤100 ms、滤波器非有限/静音拒绝；所有解析在后台线程/IPC worker 完成。新增 fuzz 目标 `spatial_hrtf` 覆盖 `inspect_hrtf`。
- **内置资产**：随包内嵌 `assets/hrtf/mit_kemar_normal_pinna.sofa` 与 `assets/hrtf/mit_kemar_large_pinna.sofa`（MIT KEMAR，SOFA `License` 明确无使用限制并要求引用 Gardner & Martin 1995, JASA 97, 3907–3908, DOI 10.1121/1.412407），以及 `assets/hrtf/meta_ss2_a_mqj641.sofa` 与 `assets/hrtf/meta_ss2_b_ssq718.sofa`（Meta SS2 / Sound Sphere 2，Warnecke et al. 2024，AES AVAR；两文件内嵌 `License = CC-BY-4.0`，链接与引用写入 `THIRD_PARTY_NOTICES.md`）。SS2 元数据仅含逐人年龄/性别与族裔汇总，未标注个体族裔；所选 MQJ641（34 岁男）与 SSQ718（34 岁女）按年龄中位数和性别互补筛选，不宣称为亚洲人。两文件 48 kHz、384 taps、1625 个方向，各约 8.5 MB。不内嵌 SADIE II：核对本地 SOFA 的 `License` 字段实际为 University of York Non-Commercial Licence（与 SONICOM 元数据摘要不同），因此只支持用户在 `Custom` 配置中自行提供 `.sofa` 文件，文件仍受其自身许可约束。
- **双耳内核**：固定静态双耳，不做头动追踪。立体声左/右声道分别驱动位于方位角 ±`speaker_angle_deg`、仰角 `elevation_deg`、单位半径（由 sofar 夹到数据半径）的两个虚拟扬声器；`sofar.filter` 按方向插值得到每个扬声器的左右耳 HRIR，组装为四路真立体声卷积路径（左输入→左耳/右耳、右输入→左耳/右耳），复用 `PreparedIr` 两级分块卷积（头块 256 帧，尾块 `compute_tail_block_size`），干湿比对齐在 256 帧延迟上。`HrtfSource` 在 `SpatialControl` 内按来源缓存，改角度/仰角/流率时只重新提取与重采样四路滤波器；SOFA 解析与 FFT 准备在 `v1vid-spatial-ir` 后台 worker 或显式 load 调用中完成，回调内零分配。
- **链路位置与互斥**：HRTF 位于空间增强（矩阵/M-S/通道 EQ/宽度/平衡/bass mono）之后、FIR 房间校正卷积之前；HRTF 激活时交叉馈送旁路但参数保留。与 FIR 可同时启用，两个卷积阶段按顺序各加 256 帧延迟，HRTF 无 pre-delay，故总延迟 = 256（HRTF）+ 256 + pre-delay（FIR）。
- **延迟与状态**：`SpatialStatus.latency_frames/ms` 汇总 FIR 与 HRTF；`PlayerState.spatial_latency_frames/ms` 与播放位置补偿使用同一合计值。缺失/畸形自定义 SOFA 只设置 `hrtf_error` 并旁路 HRTF（交叉馈送仍按配置工作），不阻塞播放；显式 `player.spatial.hrtf.load` 失败保持旧配置与当前运行模板不变。
- **CPU / 加载评估（2026-12-18 实测）**：`cargo test -p v1vid-core --lib hrtf_processing_cpu_benchmark -- --ignored --nocapture`（本机单线程，core dev profile `opt-level = 3`）：KEMAR Normal Pinna 首次 SOFA 解析/归一化约 481 ms，缓存后 48 kHz 准备四路滤波约 2.8 ms；10 s 立体声音频的稳定处理耗时 48 kHz 49.5 ms（约 0.50% 单核）、96 kHz 144.5 ms（1.45%）、192 kHz 354.7 ms（3.55%）。没有做 1 小时长跑，仍列为手工验收项；每 60 ms 预览时重采样/角度插值只在后台/设置更新时发生。
- **验证记录（2026-12-18）**：
  - 隔离 daemon + `ctl`：`kemar_normal`/`kemar_large` 加载成功（source 44.1 kHz → stream 48 kHz，557 taps，710 个方向）；`meta_ss2_a`/`meta_ss2_b` 加载成功（48 kHz，384 taps，1625 个方向，64 点频响预览）；自定义本地 SADIE II H3 `.sofa` 加载成功（48 kHz，256 taps，2818 个方向；`sofar` 对 NetCDF4 chunk 元数据打印 dimension-list warning 但解析正常）；bad/missing 自定义路径返回清晰错误且保留旧配置/状态；主开关关闭时 `latency_frames=0`，仅 HRTF 时 `256`，HRTF+FIR（0 预延迟）时 `512`（10.67 ms），关闭主开关后 FIR/HRTF 都旁路；重启 daemon 后持久化的 HRTF/IR 配置与加载状态保留；命名空间预设保存/加载携带 HRTF 配置。
  - `spatial_hrtf` fuzz：无种子随机跑 60 s 共 1,658,897 次执行，随后用两个有效 SOFA fixture 作为种子跑 60 s 共 84,107 次执行，均无 crash/hang/OOM resp. artifact（artifact 目录为空）。
  - 仍待真实耳机听感与 1 小时长跑验收。
- **IPC / CLI**：`player.spatial.hrtf.load`（参数 `hrtf: HrtfConfig`、`persist`）校验并安装后返回 `SpatialState`；`player.spatial.get` 状态包含 HRTF 字段；`ctl spatial hrtf [kemar_normal|kemar_large|meta_ss2_a|meta_ss2_b|custom <file.sofa>]`。

### 5.6 平滑与切换

- 数值编辑：空间参数滑音 30 ms（width/balance/mix/preamp/IIR 参数），沿用 `EqProcessor` 的控制率与 `retune` 思路。
- 结构性变化：spatial 总开关、矩阵模式切换、IR 更换、IIR 段增删/换类型走 5 ms 淡出/淡入。
- 关闭空间阶段并稳定后回到透传路径，避免无意义运算。
- 所有增益变化在 `soft_limit` 之前完成；auto preamp / headroom 要覆盖 width、矩阵与卷积增益。

### 5.7 空间 EQ / 处理链性能（2026-12-21）

**已落地的优化**

- `spatial/dsp.rs::EqBank` 增加 `all_active` 快路径：所有配置段都有效时直接遍历 `filters[..count]`，免去逐段 `active[]` 分支和索引查表；有空段/0 dB 段时仍跳过它们。数值滑音跨越 0 dB 或段布局变化时重建该标志，行为与 `static_stage_active` 一致。
- `SpatialSpec` 预计算 HRTF/FIR 的线性湿/干增益与归一化增益（`hrtf_wet_gain`/`hrtf_dry_gain`/`conv_wet_gain`/`conv_dry_gain`），只在预设或 30 ms 滑音控制步更新；回调不再逐采样执行 `10f32.powf`、`clamp` 和 `normalize_gain()` 查找。
- `SpatialControl::apply` 在版本、采样率都未变且没有待回收 runtime 时直接返回，不再每个回调都搬移 retired 槽位并尝试 `inner.try_lock()`。

**release 实测**（本机单线程，10 s 立体声音频；命令：`cargo test --release -p v1vid-core --lib spatial_eq_processing_cpu_benchmark -- --ignored --nocapture`，测试在计时前预热 0.2 s，输入信号预先生成、不含在计时内）：

| 场景 | 48 kHz | 96 kHz | 192 kHz |
|---|---|---|---|
| Stereo 16 段/声道 EQ | 16.3 ms / 0.16% | 34.7 ms / 0.35% | 68.6 ms / 0.69% |
| Stereo 8 有效段/16 段（其余禁用） | 13.2 ms / 0.13% | 27.0 ms / 0.27% | 53.7 ms / 0.54% |
| Mid/Side 16 段 EQ | 17.4 ms / 0.17% | 34.7 ms / 0.35% | 70.2 ms / 0.70% |
| Matrix + width/balance + bass mono + strong crossfeed | 3.6 ms / 0.04% | 7.2 ms / 0.07% | 14.2 ms / 0.14% |
| Stereo 16 段 + 上述声场组合 | 19.5 ms / 0.19% | 38.9 ms / 0.39% | 77.2 ms / 0.77% |
| FIR 1 s 4 路真立体声（mix 0.5，-3 dB preamp，normalize） | 125.2 ms / 1.25% | 393.0 ms / 3.93% | 907.8 ms / 9.08% |

同一构建下对比优化前的 `dsp.rs`：Stereo 16 段在 48 kHz 从 18.3–19.5 ms 降到 16.3–16.4 ms（约 15%），Mid/Side 从 19.0–20.0 ms 降到 16.6–17.4 ms；8 有效段与声场组合基本持平（噪声内）。原有 `hrtf_processing_cpu_benchmark` 的 release 实测约 0.28% / 0.81% / 2.00%（48/96/192 kHz，KEMAR Normal，含 440 Hz 测试信号生成），与优化前在噪声内持平。

**CPU 预算（回归门禁，同级别桌面 CPU、release、单核）**

- Stereo/Mid-Side 每声道 16 段空间 EQ：≤ 0.5% @48 kHz、≤ 1.0% @96 kHz、≤ 2.0% @192 kHz。
- 上述 EQ 与 matrix/width/balance/bass mono/crossfeed 同时启用：≤ 0.75% @48 kHz、≤ 1.5% @96 kHz、≤ 3.0% @192 kHz。
- 1 s 4 路真立体声 FIR（0.5 干湿比）：≤ 2.5% @48 kHz、≤ 6% @96 kHz、≤ 14% @192 kHz；HRTF 默认 KEMAR 维持既有 ≤ 1% / ≤ 2.5% / ≤ 5% 的预算。
- 超过 16 段不开放（`MAX_SPATIAL_BANDS = 16` 为模型与固定数组上限）；若未来放宽上限，必须按同一基准重新测量并更新本节预算。测量机器不同或开启 LTO 之外的本地 `RUSTFLAGS` 时，预算以同机基线对比为准，不把单机百分比当作跨架构保证。

## 6. 线程、IPC、配置、CLI

### 6.1 实时数据通道

沿用 `EqControl` 模式：

- `SpatialControl`：`AtomicBool` 开关 + `AtomicU64` 版本号 + `Mutex<SpatialConfig>`（或只拷贝标量/固定数组的快照）。
- 音频回调只 `try_lock`，锁定后拷贝到栈上固定结构，不做堆分配；IR 的 FFT 频域数据通过只读共享句柄（实现时确保释放时机安全，不阻塞回调）。
- 处理器检测版本与流率变化；同率编辑走平滑路径，换率重建。

### 6.2 IPC / CLI

建议接口（实现前可再定命名）：

- `player.spatial.get`：返回当前配置、命名预设列表与运行时状态（IR 是否已加载、延迟、错误信息）。
- `player.spatial.set`：接收完整 config 与 `persist` 标志，校验后写入；`persist=false` 用于 UI 预览。
- `player.spatial.ir.load` / 也可由 `set` 携带路径并返回加载结果（需明确文件读取在 daemon 侧、返回错误）。
- `player.spatial.hrtf.load`：接收完整 `HrtfConfig` 与 `persist`，在 daemon 侧解析 SOFA、准备四路双耳内核并应用；失败不修改当前配置。
- `player.spatial.preset.*`（list/save/load/delete；同名 save 覆盖，rename 未单独提供）与 EQ 预设绑定字段随 `player.eq.get/set` 一起往返。
- CLI：`ctl spatial on|off|get|set <file>|ir <file>|hrtf [kemar_normal|kemar_large|meta_ss2_a|meta_ss2_b|custom <file.sofa>]` 及 `ctl spatial preset list|save|load|delete`；旧 crossfeed 入口保留为 `ctl crossfeed off|weak|strong` 并映射到 `spatial.preset.crossfeed`。
- `Engine` 侧负责 serde 解析、校验、写 `config.json`；失败返回错误而不是静默忽略。
- `bitperfect` / native DSD 旁路提示由 UI/CLI 读取模式状态展示，不改变现有语义。

### 6.3 配置兼容

- `Config` 新增 `spatial: SpatialConfig`，`serde(default)`，旧配置无损加载为关闭。
- 旧 `crossfeed` 字段彻底迁移：旧 `Config.crossfeed` 转换到 `SpatialConfig.crossfeed` 后写回新格式，之后不再输出旧字段；不做长期双字段兼容。迁移测试覆盖旧配置的 off/weak/strong 及未知值。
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
6. **HRTF 双耳**：模块开关、内置 KEMAR 标准/大耳、Meta SS2 A/B 与自定义 SOFA 选择、自定义路径文本输入+异步导入、加载状态/错误/元数据与引用、预设来源标注与缓存归一化四路平均频响预览、干湿比/preamp；高级区提供虚拟扬声器夹角/仰角滑条，并提示 HRTF 启用时交叉馈送旁路。
7. **预设/配置**：独立命名空间预设（保存/重命名/删除/加载）以及与 EQ 预设的可选绑定在 core、IPC、CLI 和 UI 中形成闭环；空间页预设卡片管理命名空间预设（异步保存/重命名/删除/加载，IR 路径随预设保存）并提供会话内 A/B 内存快照（复制到 B、切换仅试听不落盘），参数均衡页预设区选择空间绑定并展示缺失警告；加载 EQ 预设时异步联动绑定空间预设，失败保留当前空间配置；重命名/删除空间预设不反向改写 EQ 绑定。A/B 与自定义矩阵数值面板已在 2026-12-18 后续 UI 迭代补齐，详见 `docs/eq-spatial-ui-plan.md` §8.2/§8.4。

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
| 1 | 2×2 矩阵、M/S 变换、width、balance 的纯 DSP 与单元测试；`Stereo` 与 `MidSide` 互斥 | 直通/交换/单声道/width/balance 数学正确；无 NaN；旁路逐位一致 |
| 2 | L/R 或 M/S 每声道静态参数 EQ（每边至少 16 段，复用 biquad 与响应计算），含无爆音参数更新 | 与解析响应误差 < 0.01 dB；切换/拖动无 click；CPU 预算实测 |
| 3 | bass mono（首版 IIR 分频实现；短 FIR 后续再评估） | 频率响应测试；与矩阵/width 顺序固定并有测试 |
| 4 | 接入 `process.rs`、`SpatialControl`、命名预设与 EQ 绑定字段、IPC/CLI/配置持久化 | 预览 `persist=false` 不写盘；`persist=true` 往返；命名预设/绑定往返；重启保留；bitperfect/DoP/DSD 旁路 |

### M4.2：Crossfeed 升级与迁移

| 步骤 | 内容 | 验收 |
|---|---|---|
| 1 | 可配置 crossfeed 参数与 `Weak/Strong` 兼容映射；延迟/低通随流率缩放 | 旧配置/旧模式行为保持；多采样率测试 |
| 2 | 参数平滑与模式切换淡入淡出；迁入 spatial 阶段 | 切换无 click；与旧链路对比无明显回退 |
| 3 | 旧 `Config.crossfeed` / `CrossfeedMode` 一次性迁移并移除旧字段，不长期双写 | 旧配置迁移测试（off/weak/strong/未知值）；新格式不再输出旧字段 |
| 4 | 内置风格预设与 UI/CLI 接线 | 参数校验；预设切换测试 |

### M4.3：FIR 房间校正

| 步骤 | 内容 | 验收 |
|---|---|---|
| 1 | WAV IR 解析（PCM 16/24/32-bit int、32/64-bit float；严格边界检查与 fuzz/回归测试）；多声道首版拒绝并提示 | 恶意长度/声道数不 panic、不 OOM；错误信息明确；多声道错误可读 |
| 2 | 分块 FFT 卷积离线原型与参考直接卷积对比 | 输出误差在目标范围内；立体声/真立体声路径正确 |
| 3 | 实时无分配卷积接入处理器；换率、flush/seek、切 IR 淡入淡出；延迟报告与必要时进度补偿 | 回调零分配；切换无 click；旁路逐位一致；有/无 FIR 进度位置对齐符合设计 |
| 4 | 干湿比、preamp、预延迟、缺失 IR 回退、状态回报 | 文件缺失不阻塞播放；错误在 UI/CLI 可见 |
| 5 | CPU/内存基准与依赖决策记录（自研 FFT vs `fft-convolver`/`realfft`/`rustfft`，许可证审计与通知更新） | 48/96/192 kHz 实测数据落文档；许可证检查通过 |
| 6 | 后续阶段（已完成）：AIFF/AIFF-C IR、多声道 IR 取前两路并提示、4 声道真立体声 LL/LR/RL/RR | 格式/声道兼容测试；错误/提示符合文档 |

### M4.4：空间页 UI

| 步骤 | 内容 | 验收 |
|---|---|---|
| 1 | 页面骨架、入口、状态同步、草稿/预览/提交机制 | 页面可开；窄窗口入口可用；离开页面保存 |
| 2 | 通道/声场控件与 L/R 或 M/S 曲线编辑（复用 eq 编辑交互） | 交互与曲线一致；切换声道视图缓存正确 |
| 3 | Crossfeed 控件、IR 导入与频响预览、错误提示 | 导入错误不破坏当前配置；延迟/状态可见 |
| 4 | 预设/重置/undo/命名预设与 EQ 绑定 UI（核心预设与绑定先行，UI 管理界面、空间 A/B、自定义矩阵数值面板与 HRTF 频响预览已在后续迭代补齐）与文档收尾 | UI 测试通过；手工听感与长跑记录 |

### M4.5：静态 HRTF / SOFA（已实现）

| 步骤 | 内容 | 验收 |
|---|---|---|
| 1 | 引入纯 Rust `sofar`（关闭 dsp/resample 特性），SOFA HDF5 解析、源采样率检测、尺寸/声道/滤波器边界校验 | 内置 KEMAR 与 Meta SS2 可加载；恶意输入 fuzz 目标 `spatial_hrtf`；错误可读 |
| 2 | 双虚拟扬声器四路 HRTF 内核：窗函数 sinc 重采样到流率、延迟处理、四路分块卷积、干湿比/preamp、与 crossfeed 互斥 | 合成路径路由/延迟/旁路测试通过；交叉馈送旁路；延迟相加 |
| 3 | 配置/IPC/CLI：`SpatialPreset.hrtf`、`SpatialStatus.hrtf_*`、`player.spatial.hrtf.load`、`ctl spatial hrtf`、总延迟补偿 | 配置往返；状态/错误回报；缺失文件不阻塞播放；位置补偿合计 |
| 4 | 内置资产与许可：内嵌 MIT KEMAR Normal/Large 与 CC BY 4.0 Meta SS2 A/B `.sofa`，`THIRD_PARTY_NOTICES.md` 记录引用与许可链接；不内嵌许可不一致的 SADIE II；支持用户自定义 SOFA 路径 | 依赖/许可检查通过；源码与发行包均含 KEMAR/SS2 归属 |
| 5 | UI：空间页 HRTF 卡片（开关、内置/自定义 SOFA、异步导入/错误保留旧配置、状态/引用、mix/preamp、高级夹角/仰角）与空间预设保存 | 页面状态/消息测试通过；手工听感与长跑待验收 |

资产与许可核对结论（2026-12-18）：
- **MIT KEMAR**：本地文件 `Normal Pinna` / `Large Pinna` 的 `License` 属性为 “provided without any usage restrictions … cite Gardner and Martin (1995)”；随包内嵌这两个约 1.17 MB 的 `.sofa`，引用写入 `THIRD_PARTY_NOTICES.md`（关于页“完整声明”可读）。
- **Meta SS2 (CC BY 4.0)**：`meta_ss2_a_mqj641.sofa` / `meta_ss2_b_ssq718.sofa` 为原始未修改 SOFA，文件内嵌 `License = CC-BY-4.0`；SS2 `Demographics.xls` 只有逐人年龄/性别、族裔仅汇总，选 MQJ641（34 岁男）与 SSQ718（34 岁女）做中位年龄与性别互补的混合筛选，不声称族裔。引用 Warnecke et al. (2024) 与协议链接写入 `THIRD_PARTY_NOTICES.md`。
- **SADIE II**：SONICOM 元数据摘要为 Apache-2.0，但本地 `.sofa` 内嵌 `License` 属性实际声明 University of York **Non-Commercial Licence**，且同目录 `CC BY 4.0 Attribution` 文件为空（0 字节）；因此不随包分发 SADIE II，仅在运行时支持用户指定自定义 SOFA 路径，避免分发许可风险。
- 未做头动追踪；自定义 SOFA 的许可与可用性由用户自行确认。

## 9. 质量门禁

| 指标 | 目标 | 验证 |
|---|---|---|
| 关闭/旁路 | bit-exact | null test（含 bitperfect/DoP/DSD 路径） |
| 默认关闭透传 | 与当前输出逐位一致 | 现有 process 测试 + 新增 null test |
| 矩阵/M-S | 各模式数学关系误差 < 1e-5（浮点容差内）；无幅度约定错误 | 单元测试 |
| 每声道 EQ | 解析响应误差 < 0.01 dB；实测 ≤ 0.1 dB；每声道/每声像至少支持 16 段 | 解析 + 离线扫频 + 段数测试 |
| 参数平滑 | 拖动/切换最大样本差分 ≤ 1.5× 稳态目标（沿用 EQ 门禁） | 离线正弦测试 |
| 结构性切换 | 无尖峰/click | 5 ms 淡入淡出 + 听感 |
| Crossfeed 迁移 | 旧 weak/strong 听感/行为不退化；多采样率缩放正确；旧字段迁移后不再输出 | 回归测试 + 旧配置迁移测试 |
| 命名预设与绑定 | 空间预设保存/删除/加载往返；EQ 预设绑定联动与缺失回退；UI 预设卡片与绑定选择器（重命名由 save+delete 组合，A/B 内存快照与自定义矩阵面板已补齐） | 序列化/UI 状态测试，IPC/CLI 往返留手工/隔离验收 |
| 卷积正确性 | 与直接卷积参考误差在设定阈值内（离线/单测） | 单测 + 参考实现 |
| IR 解析健壮性 | WAV/AIFF PCM/float 正确，畸形输入与超限声道不 panic、不 OOM、耗时受限；多声道映射/提示正确 | 单测 + `spatial_ir` fuzz（同时覆盖 `.wav` 与 `.aiff`） |
| 换采样率 | 44.1/48/88.2/96/176.4/192 kHz 正确重建 | 单测 |
| 延迟 | 报告值与实际冲激响应位置一致；需要补偿时播放进度与不过 FIR 时对齐；HRTF + FIR 合计相加 | 冲激测试 + 位置测试 |
| HRTF/SOFA | 内置 KEMAR / Meta SS2 与自定义 SOFA 解析、源率重采样、双虚拟扬声器四路双耳、缺失/畸形回退、与 crossfeed 互斥 | 单测 + `spatial_hrtf` fuzz + 手工听感 |
| 实时安全 | 回调内无分配、无阻塞锁、无 panic、无文件 IO | 代码审查 + 长跑 |
| CPU | 16 段每声道 EQ、声场组合与 1 s 4 路 FIR 在 §5.7 预算内（release 实测 0.16–0.19% / 0.35–0.39% / 0.69–0.77% @48/96/192 kHz；FIR 1.25/3.93/9.08%） | release 实测 |
| 内存 | 卷积缓冲有上限；IR 长度/声道数限制明确 | 代码审查 + 测试 |
| 稳定性 | 连续 1 小时无 NaN/denormal/漂移/爆音 | 长跑测试 |
| 配置兼容 | 旧配置无损加载；默认关闭空间处理且输出逐位不变；旧 crossfeed 一次性迁移；缺失 IR 可恢复 | 序列化往返 + 迁移测试 + 隔离 daemon |
| UI 预览节流 | 拖动期间 IPC ≤ ~17 次/s；IR 只在提交时加载 | 订阅计数/日志 |
| 自动化/平台 | 单测、fmt、clippy、deny 通过；平台矩阵由现有 CI/CD 兜底（Linux/Windows 等） | CI 记录 |

## 10. 依赖与许可证

已确认选型方向与许可证偏好：纯 Rust 优先，许可证接受 MIT / Apache-2.0 等宽松许可；具体 FFT/卷积方案须先做基准对比再定稿。

| 候选 | 版本 | 许可证 | 用途 | 决策 |
|---|---|---|---|---|
| `biquad` | 0.6 | MIT/Apache-2.0 | 每声道静态 EQ 系数 + TDF2、bass mono 分频 | **已有，复用** |
| `symphonia` | 0.6.1 | MPL-2.0（现有依赖，不修改源码） | IR 文件解码（WAV/AIFF、PCM/float，已有全部 features） | **已有，优先复用**，不新增 `hound` |
| `rustfft` | 6.4.1 | MIT OR Apache-2.0 | 底层复数 FFT（当前已通过 `symphonia-core` 在锁文件中） | 基准对比后可用；引入需记录通知/依赖表 |
| `realfft` | 3.5.1 | MIT | 实数 FFT、IR 频响计算 | 候选引入（`fft-convolver` 的依赖） |
| `fft-convolver` | 0.4.0 | MIT | 纯 Rust 分块 FFT 卷积（uniform/two-stage，回调内零分配，真实时安全） | **首选候选**；与自研方案做基准后定稿 |
| `rtsan-standalone` | 0.3.0 | Apache-2.0 | `fft-convolver` 的实时安全检查依赖 | 随 `fft-convolver` 引入；默认不启用 C runtime（仅设 `RTSAN_ENABLE` 才链接） |
| 自研 FFT（`spectrum` 现有） | 项目 MIT | 项目 MIT | 扩展为卷积 FFT | 与 `fft-convolver`/`realfft` 基准对比后决定 |
| `rubato` | 5.1.x | MIT/Apache-2.0 | IR 离线重采样 | 不优先；项目已为 CPU 换掉它，优先复用现有重采样/离线设计 |
| `fundsp` / `dasp` | — | MIT/Apache-2.0 | 整套 DSP 框架 | 不引入（过重/不维护） |
| `audionimbus` | 0.18 | MIT/Apache-2.0 包装 | Steam Audio FFI | 不引入（非纯 Rust 后端） |
| `sofar` | 0.4.1 | MIT OR Apache-2.0 | SOFA/HDF5 解析、方向插值（关闭 `dsp`/`resample` 默认特性） | **已引入 M4.5**；`scripts/third-party.py`/`THIRD_PARTY_NOTICES.md` 已更新 |
| `hrtf` | 0.10.0 | MIT | M4.5 备选 | 不引入（`sofar` 为标准 SOFA 解析且纯 Rust） |
| HRTF/SOFA 资产 | — | MIT KEMAR：无使用限制、要求引用 (DOI 10.1121/1.412407)；Meta SS2：内嵌 CC-BY-4.0；SADIE II：本地 SOFA 内嵌 License 为非商业许可 | M4.5 | 内嵌 KEMAR Normal/Large 与 Meta SS2 A/B（未标注族裔）；不内嵌 SADIE II，用户可自定义路径；`THIRD_PARTY_NOTICES.md` 记录归属 |

说明：`rustfft` 实际为 `MIT OR Apache-2.0` 双许可（宽松），`realfft` MIT，`fft-convolver` MIT，`rtsan-standalone` 及其子 crate Apache-2.0；均在现有 `deny.toml` 允许列表范围内。引入后必须运行 `scripts/third-party.py` 更新 `THIRD_PARTY_NOTICES.md` 与 UI 依赖表，并跑 `cargo deny check`。`symphonia` 已存在且为 MPL-2.0 文件级 copyleft（不修改其源码）。

## 11. 风险与边界

- **延迟与时间轴**：FIR 与 HRTF 都会引入固定 256 帧/级延迟；若明显需对播放进度/seek 做补偿以对齐不过 FIR 的播放，seek/flush/切 IR/HRTF/换率/跨曲淡出也都必须对齐，否则出现定位偏移或残留尾音。两者同时启用时合计延迟相加。
- **内存与 CPU**：长 IR 在 192 kHz 下频域缓冲与乘法成本上升；必须设 IR 时长/声道/采样率上限并实测；每声道至少 16 段 EQ 的预算也要实测。
- **音频回调安全**：IR 加载、解析、重采样不能在回调内发生；共享状态释放必须保证回调侧不会悬垂。
- **旁路一致性**：bitperfect/DoP/native DSD 的逐位保证不能被空间阶段破坏；关闭与稳定后必须回到零成本透传路径。
- **配置迁移**：旧 `crossfeed` 字段彻底迁移并在迁移窗口内充分测试，避免用户听感突然变化；迁移后删除旧字段与双写逻辑。
- **预设绑定**：EQ 预设与空间预设的绑定引用可能失效（空间预设被删/重命名），加载时需回退并提示；命名预设管理不阻塞首版 DSP。
- **UI 复杂度**：L/R 与 M/S 两套曲线、矩阵模式、IR 预览容易让页面拥挤；首版坚持互斥模式并复用 eq 页交互。
- **响应展示**：M/S/矩阵是二维转移关系，不能只画一条“总响应”误导用户；文档和 UI 图例要说明。
- **Wave/IR 解析安全**：按项目规范把长度/声道数/块大小当敌意输入，防止 OOM/越界/panic；WAV 与 AIFF/AIFF-C 均经 Symphonia 探测，并加文件/时长/声道数/采样率/位宽上限。
- **HRTF 资产许可**：MIT KEMAR 无使用限制但要求引用 Gardner & Martin (1995, JASA, DOI 10.1121/1.412407)，已记录在 `THIRD_PARTY_NOTICES.md`；Meta SS2 两文件内嵌 `License = CC-BY-4.0`，按 CC BY 4.0 署名并标注非族裔筛选；核对发现本地 SADIE II `.sofa` 内嵌 License 为 University of York Non-Commercial Licence（与 SONICOM 元数据摘要 Apache-2.0 不一致，且本地 CC BY 4.0 Attribution 文件为空），故不随包分发，仅允许用户提供自定义 SOFA 路径；不要提交整包数据集或许可不明数据。
- **不要过度承诺**：不称“母带级”或“专业校准”，用门禁与实测数据说话。

## 12. 验证方法

- **单元测试**：矩阵、M/S、width、balance、每声道 EQ 响应（每边 ≥16 段）、crossfeed 多采样率缩放与旧配置迁移、IR 解析边界（WAV/AIFF/AIFF-C PCM/float、超限声道拒绝、多声道映射/提示）、卷积与参考实现对比、延迟/补偿位置、命名预设与 EQ 绑定往返、HRTF 配置校验/内置 KEMAR 与 Meta SS2 加载/四路内核路由与 crossfeed 互斥/延迟相加。
- **Null test**：空间关闭、默认配置、bitperfect/DoP/DSD 路径逐位一致；检测透传与旁路无隐藏增益或延迟。
- **离线端到端**：用冲激响应与扫频/白噪声验证频响、干湿比与卷积幅度；对 IR 卷积用直接卷积作 oracle；验证有/无 FIR 的播放进度位置对齐。
- **实时性能**：release 构建在 48/96/192 kHz 实测每声道 16 段 EQ、crossfeed、不同 IR 长度卷积的单核占用与内存；记录到本文件。
- **长跑**：至少 1 小时播放，含切 IR、切模式、换率、seek、跨曲，观察 NaN/CPU/内存/爆音。
- **实机**：隔离 daemon + 真实 DAC/耳机/音箱，验证听感、模式切换与 bitperfect 行为；用户做听感确认。
- **UI 测试**：空间页草稿/预览/提交、离开页面保存、IR 错误提示、曲线视图切换、窄窗口入口。
- **自动化**：单测/fmt/clippy/deny/依赖表检查进本地与 CI，平台矩阵由现有 CI/CD 兜底。

## 13. 已确认问题（2026-12-18）

1. **空间 EQ 动态**：首版只做静态每声道 EQ，动态每声道延后。
2. **L/R 与 M/S**：互斥模式（`Stereo` / `MidSide`），不串联。
3. **IR 格式与声道**：WAV + 32-bit float 首版必须支持；AIFF 需要但分阶段偏后；多声道 IR 首版先拒绝，后续再实现「取前两路」。
4. **FIR 延迟**：若延迟明显/可感知则需要补偿，目标是与不过 FIR 时的正常播放位置对齐，不仅是显示提示。
5. **卷积 FFT**：先比较自研方案与 `rustfft` / `realfft` / `fft-convolver` 基准与性能，再决定依赖；许可证要求 Apache-2.0/MIT 等宽松许可。
6. **命名预设**：独立命名空间预设；建议与 EQ 预设绑定（EQ 预设记录可选空间预设名，加载联动，缺失回退提示）。
7. **bass mono**：首版 IIR 分频优先，短 FIR 后续考虑。
8. **旧 crossfeed 字段**：彻底迁移到 `spatial.crossfeed` 后移除旧字段，不做长期双字段兼容。
9. **HRTF 资产**：已核对本地 SOFA 文件属性：MIT KEMAR 允许无限制使用但要求引用 Gardner & Martin 1995, DOI 10.1121/1.412407，已内嵌 Normal/Large 两个 `.sofa` 并在 notices 保留引用；Meta SS2 两文件内嵌 `CC-BY-4.0`，已内嵌 A/B 并保留引用/协议链接，未宣称为族裔预设；SADIE II 内嵌 License 实为非商业许可，不随包分发，仅支持用户自定义 `.sofa` 路径（详见 §5.5 与 M4.5 实现记录）。
10. **验收/平台**：先通过自动化检查（单测、fmt/clippy、依赖与许可证），平台支持由现有 CI/CD 兜底。

仍待实现前细化：
- 「延迟明显」的阈值与进度补偿具体公式：已在 §5.4 实现记录中定稿（块延迟 256 帧 + pre-delay，始终补偿）。
- 每声道 EQ 上限固定为 16 段，CPU 预算与 release 实测已写入 §5.7；若未来放宽 16 段上限需重新测量。
- EQ 预设绑定交互已定稿：加载 EQ 预设异步联动绑定空间预设，失败保留当前空间配置并在 UI 警告；绑定修改随 EQ 预设保存写入，不自动写回；空间预设重命名/删除不反向改写绑定。
- 命名预设管理、EQ 绑定、空间 A/B 内存快照、自定义 2×2 矩阵数值面板与 HRTF 频响预览均已在 M4.4 后续迭代完成（见 `docs/eq-spatial-ui-plan.md` §8.2/§8.4）。
- M4.5 静态 HRTF 已实现固定预设双耳；头动追踪明确不做；SADIE II 随包分发因许可不一致取消，自定义 SOFA 路径保留。
## 14. Definition of Done（M4.1–M4.5 核心部分）

- 旧配置无损加载；默认关闭空间处理且输出逐位不变；旧 `crossfeed` 一次性迁移后不再输出旧字段。
- 支持 2×2 矩阵、M/S、width、balance、bass mono（IIR）、L/R 或 M/S 静态每声道 EQ（每边至少 16 段），参数范围受校验。
- 支持独立命名空间预设及与 EQ 预设的可选绑定（保存/加载/缺失回退）。
- Crossfeed 可配置并与旧 weak/strong 行为兼容；延迟/低通随流率缩放。
- 支持 WAV/AIFF（含 32-bit float）IR 导入、立体声与真立体声分块 FFT 卷积、干湿比、preamp、预延迟、延迟报告与缺失回退；4 声道 IR 填充 LL/LR/RL/RR，其余多声道取前两路并提示。
- FIR/HRTF 延迟明显时有进度补偿，与不过 FIR 时播放位置对齐；seek/flush/换率/切 IR/切 HRTF 无偏移或残留尾音。
- 静态 HRTF 支持内置 MIT KEMAR、CC BY 4.0 Meta SS2 A/B 与自定义 SOFA，双虚拟扬声器四路基带双耳、干湿比/preamp、缺失/畸形回退，激活时旁路 crossfeed，延迟计入合计补偿；不随包分发许可不一致的 SADIE II。
- 音频回调内无分配、无阻塞锁、无文件 IO；bitperfect/DoP/native DSD 旁路语义不变。
- IPC/CLI/配置/UI 闭环；`persist=false` 预览不写盘，`persist=true` 重启保留。
- 质量门禁、基准与依赖许可证记录在文档；自动化检查与 CI 通过。
- 文档更新：README、`docs/PROGRESS.md`、`AGENTS.md`、`THIRD_PARTY_NOTICES.md`（如有新依赖/资产）。

## 15. 变更记录

| 日期 | 内容 |
|---|---|
| 2026-12-18 | 创建空间 EQ / 空间处理计划：现状审视、能力分层、独立的 spatial 阶段与配置模型、矩阵/M-S/每声道 EQ、可配置 crossfeed、分块 FFT 卷积房间校正、IPC/CLI/UI、M4.0–M4.5 里程碑与质量门禁；仅文档，未写代码 |
| 2026-12-18 | 汇入开放问题确认结果：首版静态/互斥模式/每边≥16 段/IIR bass mono；IR 首版 WAV+float、AIFF 与多声道分阶段；延迟明显时补偿；自研 vs `rustfft`/`realfft`/`fft-convolver` 基准后定且宽松许可；独立命名预设与 EQ 绑定；旧 crossfeed 彻底迁移；本地 HRTF 资产 MIT 优先、SADIE II CC BY 4.0；自动化检查+CI/CD 验收；更新依赖选型表与里程碑 |
| 2026-12-18 | 核实并记录 HRTF 资产许可元数据：MIT KEMAR 为 SONICOM Rights: Other（无使用限制，要求引用 Gardner & Martin 1995, DOI 10.1121/1.412407）；SADIE II 为 SONICOM Rights: Apache-2.0 且本地包附 CC BY 4.0 Attribution（DOI 10.3390/app8112029）；M4.5 分发按更严格口径保留引用与署名 |
| 2026-12-18 | 实现 M4.0–M4.2：`spatial/` 配置/校验/控制、矩阵/M-S/width/balance、L/R 与 M-S 静态每声道 EQ、IIR bass mono、crossfeed 迁入（含旧 `Config.crossfeed` 一次性迁移与迁移后移除旧字段）、命名预设与 EQ 绑定、IPC/CLI；测试与 fmt/clippy 通过 |
| 2026-12-18 | 实现 M4.3 FIR 房间校正：`fft-convolver` 两级分块卷积、WAV PCM/float IR 解析、离线 sinc 重采样、峰值归一化、干湿比/preamp/pre-delay、缺失 IR 回退、状态回报与进度延迟补偿；基准与依赖决策记入 §5.4；`scripts/third-party.py` 更新 UI 依赖表；新增 `player.spatial.ir.load` / `ctl spatial ir`；core 测试通过 |
| 2026-12-18 | 实现 M4.5 静态 HRTF/SOFA：引入纯 Rust `sofar` 0.4.1（关闭 dsp/resample，MIT/Apache-2.0）与边界校验；仅内嵌 MIT KEMAR Normal/Large 两个 `.sofa`（保留 Gardner & Martin 1995 引用），核对 SADIE II 内嵌非商业许可后不随包分发、支持自定义 SOFA 路径；实现双虚拟扬声器四路 HRTF 内核（窗函数 sinc 重采样、分块卷积、mix/preamp、与 crossfeed 互斥、延迟合计），接入 `SpatialPreset.hrtf`/`SpatialStatus.hrtf_*`/后台 worker/`player.spatial.hrtf.load`/`ctl spatial hrtf`/总延迟位置补偿；空间页新增 HRTF 卡片（内置/自定义 SOFA、异步导入、错误回退、状态/引用、mix/preamp、高级夹角/仰角）；新增 `spatial_hrtf` fuzz 目标与 core/UI 单测；更新 notices/依赖表/docs |
| 2026-12-18 | 完成 M4.3 后续 AIFF / 多声道 IR：WAV 与 AIFF/AIFF-C（PCM 16/24/32-bit、float 32/64-bit、16-bit `sowt`）解析；4 声道按文件顺序映射 LL/LR/RL/RR 真立体声交叉路径并参与归一化/频响预览；3/6 等多声道取前两路并用 `IrInfo.note` 提示；>16 声道/8-bit/畸形输入报错；空间页两处房间校正卡片显示格式/声道提示；`spatial_ir` fuzz 同时覆盖 `.wav`/`.aiff`；新增格式、声道映射、四路卷积集成与错误回归测试 |
| 2026-12-18 | 完成 M4.4 剩余可选 UI：空间 A/B 内存快照（复制当前草稿到 B、切换仅 `persist=false` 试听、刷新只读状态、不写 `config.json`）；高级区矩阵模式自定义 2×2 数值面板（LL/LR/RL/RR ±2 滑条，60 ms 预览/松手提交/撤销）；HRTF 卡片预设来源标注与缓存归一化四路平均频响预览（`HrtfInfo.response` 由 core 准备时计算）；新增 UI/核心测试 |
| 2026-12-19 | 增加 CC BY 4.0 Meta SS2 A/B 内置 HRTF：内嵌未修改的 `meta_ss2_a_mqj641.sofa` / `meta_ss2_b_ssq718.sofa`（48 kHz，384 taps，1625 方向，各约 8.5 MB；内嵌 `License = CC-BY-4.0`）；`HrtfProfile::{MetaSs2A,MetaSs2B}`、UI chips、`ctl spatial hrtf meta_ss2_a|meta_ss2_b`、引用/协议链接写入 `THIRD_PARTY_NOTICES.md`；按年龄中位数一男一女混合筛选，不标注或声称族裔；补充 core/UI/CLI 测试与文档 |
| 2026-12-21 | 空间 EQ / 处理链性能优化与预算：`EqBank` 全有效段快路径（按声道跳过无效段分支）；`SpatialSpec` 预计算 HRTF/FIR 线性湿干增益与归一化增益，去掉回调控件的逐采样 `powf`/`clamp`/查找；`SpatialControl::apply` 稳态无待回收 runtime 时跳过锁尝试与槽位搬移；新增 `spatial_eq_processing_cpu_benchmark`（Stereo/Mid-Side 16 段、稀疏段、matrix/field、组合与 1 s 4 路 FIR，48/96/192 kHz）与 HRTF 混合增益/滑音回归测试；release 实测与 CPU 预算写入 §5.7，fmt/clippy/测试待收尾验证 |
| 2026-12-18 | 完成 M4.4 后续预设/绑定 UI 迭代：空间页命名预设卡片（加载/保存/重命名/删除、异步与 busy 状态、IR 路径随预设、保存/未保存修改提示）；参数均衡页空间绑定选择器（无绑定/已保存/缺失警告）、绑定随 EQ 保存、加载 EQ 预设时后台联动绑定空间预设并在失败时保留当前空间配置与警告；空间预设重命名/删除不反向改写 EQ 绑定；A/B 暂缓；新增 UI 状态/页面测试 |
| 2026-12-18 | 实现 M4.4 首版空间页 UI：`ui.json.eq_section` 二级导航（参数均衡 / 空间）；设置页空间总开关与入口；简洁视图（空间增强/房间校正卡片、模块开关、宽度/平衡/bass mono、crossfeed 预设、IR 路径文本框+异步导入、元数据/延迟/错误、干湿比/preamp、只读频响预览）与高级区（通道模式/矩阵预设、L/R 或 M/S 双曲线与每声道静态段编辑、自定义 crossfeed、IR 声道模式/预延迟/归一化/清除）；新增 `SpatialPreset.enhance_enabled` 旁路空间增强模块；键盘/指针/预览与 EQ 共用监听按分区转发；命名预设/绑定 UI 与 A/B 留给后续 UI 迭代；UI 测试通过 |
