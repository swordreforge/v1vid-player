# v1vid 空间 EQ / 空间处理 UI/UX 与分层设置方案

- 状态：M4.4 首版 UI、预设/绑定 UI 迭代、空间 A/B、自定义 2×2 矩阵数值面板、HRTF 来源/频响预览、M4.5 静态 HRTF 卡片、Meta SS2 A/B 内置预设与 M4.3 后续 AIFF/多声道 IR 提示已实现（2026-12-19）
- 日期：2026-12-18
- 基线：`292672f`（含 `docs/eq-spatial-plan.md` 与依赖选型结论，选型结论已并入该文件第 10 节）
- 适用范围：`crates/v1vid-ui/src/app/{types,prefs,message,update,eq,spatial}.rs`、`crates/v1vid-ui/src/app/services/{eq,spatial}/`、`crates/v1vid-ui/src/app/view/{eq,spatial,settings,shell}/`、`crates/v1vid-core/src/{api,engine/handlers/player}.rs`、`crates/v1vid/src/ctl.rs`
- 目标：在不新增顶栏一级 tab、不挤占现有 1100 px 布局的前提下，把空间处理做成「默认简洁、按需高级、状态透明」的设置体系，与现有 EQ 页的草稿/预览/提交、曲线编辑、撤销/重做体验保持一致。
- 前置文档：`docs/eq-spatial-plan.md`（DSP、数据模型、里程碑）

## 0. 已确认决策（2026-12-18）

- 页内分区命名采用「参数均衡 / 空间」，设置页入口文案用「空间处理」。
- 空间 EQ 首版只做静态段；L/R 与 M/S 互斥；每声道/每声像至少支持 16 段；矩阵自定义 UI 首版延后，后续已补齐矩阵模式下的 2×2 数值面板。
- 房间校正首版支持 WAV（含 32-bit float）；后续已补齐 AIFF/AIFF-C、4 声道真立体声与其余多声道取前两路的提示；FIR 延迟明显时需要对播放进度做补偿，目标是和不过 FIR 时的播放位置对齐。
- 默认简洁视图保留小型只读 IR 频响预览。
- IR 路径继续用文本框 + 按钮/回车，不引入原生文件选择器 `rfd`（跨平台依赖兼容考虑）。
- 进入空间分区/刷新时拉取 `player.spatial.get`，不把空间 `get` 放进 500 ms 空闲轮询。
- 数据模型/IPC/CLI 支持独立命名空间预设及与 EQ 预设的可选绑定；**UI 首版先做活动配置 + 模块内置预设 + reset/undo**，命名预设管理与绑定界面放到后续 UI 迭代（与 DSP 计划一致，避免首版被预设/IR 依赖关系拖慢）；后续迭代现已补齐命名空间预设管理、EQ 绑定控件（见 §8.2）与空间 A/B 内存快照。
- 底部栏现有 crossfeed 循环按钮保留并映射到 `spatial.crossfeed`（旧 `Config.crossfeed` 字段本身按 DSP 计划彻底迁移并移除）；底栏是否长期承担该入口仍待实现阶段确认。

## 1. 现状观察

### 1.1 顶栏与页面骨架

- `View`（`app/types.rs`）现有：播放 / 曲库 / 演出 / 均衡 / 设备 / 壁纸（仅壁纸模式）/ 设置 / 关于。
- `view/shell/header.rs` 的注释已明确：七个 tab + 右侧动作在 1100 px 默认宽度下刚好；`window_width < 980` 时「均衡」tab 隐藏，由设置页入口兜底。**不能再增加一级 tab。**
- `view/shell/mod.rs` 中 `View::Device | View::Settings | View::Eq | View::About` 共用表单页分支：只有顶栏浮层，内容区顶部 `FORM_TOP_INSET + safe_top_inset`，由各页自己提供 `scrollable`。
- 当前均衡页 `view/eq/mod.rs` 是单列纵向滚动：标题/曲目上下文 → 工具栏 → 频段操作 → 预设名 → 导入 → 图例 → 曲线 canvas（240 px）→ 交互说明 → 选中段编辑器 → 频段列表。

### 1.2 均衡页状态与交互约定

- `app/eq.rs::EqEditor` 保存：`config`、`draft`、`enabled`、`selected`、`freq_view`、`undo/redo`（32 层）、`dirty`、`preview_pending`、`gesture`、`curve_press`、`text_focused`、`solo`、A/B 槽、`cache`、`spectrum`。
- 拖动滑条只改本地 `draft`，由 60 ms 订阅发 `persist=false` 预览；松手、加载预设、离开页面等立即 `persist=true`。
- `app/update.rs` 在 `SelectView` 切走页面时会提交/收尾；进入 `View::Eq` 时懒加载 `player.eq.get`。
- 所有尺寸走 `self.px(typography::*)`，颜色走 `self.accent()/muted()/text_color()`；按钮样式复用 `glass::glass` / `glass_selected`。
- 曲线 `view/eq/curve.rs` 已支持 canvas 缓存、左键建段/拖动、滚轮、中键平移、虚线图例、指针读数、Esc 取消。

### 1.3 设置页入口

- `view/settings/audio.rs`「音质」区块已有：输出质量、DSD、DSD 上限、超上限降率、响度补偿/强度、均衡编辑（一个「打开均衡编辑」按钮）。
- 空间处理的入口最自然的位置就是紧挨「均衡编辑」，而不是底部工具栏。底部工具栏已有 EQ/DSD/crossfeed/质量/ReplayGain 等多个控件，且历史记录提到 1100 px 下会溢出，不再加按钮。

### 1.4 当前没有的

- 没有空间/通道/矩阵/IR 的 UI 状态、消息、服务或页面。
- 没有页内二级导航（`View::Eq` 下只有参数 EQ 一种内容）。
- 没有异步文件加载状态（AutoEQ 导入是路径文本框 + 同步 IPC 调用并显示状态；频谱是后台分析 + 500 ms 轮询）。
- 没有 L/R 双曲线、模块卡片、可折叠高级区、IR 频响预览。

## 2. UX 原则

1. **默认只露常用项**：打开空间页先看到「空间增强」和「房间校正」两张卡片和少量滑条/开关；通道矩阵、每声道 EQ、自定义 crossfeed、IR 高级参数都在「高级」展开后出现。
2. **不新增一级入口**：空间作为均衡页的第二个页内分区，设置页保留总开关与直达按钮；窄窗口仍可达。
3. **模块可单独关闭且不丢参数**：关闭某个模块只旁路，字段保留；总开关关闭整个 spatial 阶段，字段同样保留。
4. **状态透明**：始终能看到当前链路是否旁路（bit-perfect / native DSD）、输出采样率、IR 是否加载、延迟、文件缺失/解析错误。
5. **与 EQ 页同构**：同样的草稿/60 ms 预览/松手落盘/离开提交、同样的 undo/redo、同样的曲线手势与颜色语义；用户不需要学第二套操作。
6. **不为视觉新增重依赖**：IR 路径继续用现有 `text_input` + 按钮/回车（与 AutoEQ 导入一致），不引入原生文件对话框依赖；错误就地显示。
7. **不依赖颜色单独传意**：L/R 或 M/S 曲线同时用颜色 + 线型/图例文字区分；禁用态、旁路态、错误态都有文字。

## 3. 分层设置模型

空间设置分为四层，从浅到深：

### Layer 0：全局入口层（总开关 + 状态）

| 位置 | 内容 | 行为 |
|---|---|---|
| 设置页「音质」 | 「空间处理」行：开关（开/关）+ 一句说明 + 「打开空间编辑」按钮 | 开/关直接调用 `player.spatial`（立即落盘）；按钮切到 `View::Eq` 并选中「空间」分区 |
| 空间页工具栏 | 同样的开/关 + 状态文字（试听中/读取中/已旁路） | 与设置页共享同一份 `spatial.enabled` |
| 底部工具栏（保留现有 crossfeed 控件） | 现有 `CycleCrossfeed` 不删除，改为读写 `spatial.crossfeed` 的兼容预设 | 与空间页 crossfeed 选择双向同步；不新增按钮 |

说明：设置页的「均衡编辑」入口保留；新增「空间处理」行放在其下方或同组，文案明确「通道/声场、交叉馈送与房间校正」。

### Layer 1：页内二级导航（参数均衡 / 空间）

- `View::Eq` 不变；页面标题仍是「均衡」，标题下加一排页内分段导航（下划线式或 `choice`/`glass_selected`，与顶栏 tab 的语言呼应但不抢顶栏）：
  - `参数均衡`：现有 EQ 页内容原样保留。
  - `空间`：本方案的新页面主体。
- 页内二级导航位于 EQ 页顶部、工具栏之上，**始终可见**，不受 980 px 顶栏隐藏规则影响；窄窗口从设置页进入后同样能切换。
- 记住上次分区：`ui.json` 新增可选键 `eq_section: "eq" | "spatial"`（缺失默认 `"eq"`）。设置页「打开空间编辑」与页内切换都写入该键。
- 切分区视同离开当前编辑视图：先走与 `SelectView` 相同的提交路径（`persist = true`），再显示另一个分区；未完成的拖动/预览不得丢失。
- 顶栏「均衡」tab 高亮条件仍是 `state.view == View::Eq`，不因分区变化。

### Layer 2：常用层（空间页默认视图）

默认不展开「高级」，显示两张模块卡片：

```text
均衡                                周杰伦 · 范特西
[ 参数均衡 ]  [ 空间 ]
空间处理   [开] [关]            [简洁 | 高级]   [重置] [撤销] [重做]   试听中…
────────────────────────────────────────────────────────────────────
▾ 空间增强                                            [模块 开]
  宽度      ───────●───────  100%
  平衡      ───────●───────  0
  低频单声道 [开 / 关]   截止频率 ───●────  120 Hz
  交叉馈送   [关] [弱] [强]                 （高级中可自定义参数）
────────────────────────────────────────────────────────────────────
▾ 房间校正                                            [模块 关]
  脉冲响应  [ /path/to/room_correction.wav              ] [导入]
  状态：未加载 / 已加载 44.1 kHz · 2 声道 · 1.28 s · 延迟 0 ms
  干湿比    ─────────●─────  100%
  前级增益  ─────●─────────  0.0 dB
  ┌ 频响预览（归一化，独立刻度） ─────────────────────┐
  │  ~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~  │
  └────────────────────────────────────────────────────┘
────────────────────────────────────────────────────────────────────
说明/旁路提示行（bit-perfect / native DSD / EQ 已关闭 / IR 缺失等）
```

默认视图只放：

- **空间增强卡片**
  - 模块开关（`矩阵/声场` 是否启用）。
  - 宽度：0–200%，默认 100%，数值与滑条。
  - 平衡：-100…+100，默认 0。
  - 低频单声道：开关 + 截止频率（例如 60–300 Hz；最终范围跟 core 校验一致）。
  - 交叉馈送：`关 / 弱 / 强` 三个预设按钮（对应旧 `CrossfeedMode`）；自定义参数在高级层。
- **房间校正卡片**
  - 模块开关。
  - IR 路径文本框 + 「导入」按钮（回车同提交）；不引入文件选择器。
  - 加载状态行：未加载 / 加载中 / 已加载（采样率、声道数、IR 时长、延迟 ms）/ 错误（路径不存在、格式不支持、超出上限、声道数不支持）/ 文件已变更或缺失。
  - 干湿比 0–100%、前级增益；归一化策略沿用 core 默认并在状态行展示结果。
  - 小型只读频响预览（由 IR FFT 得到，归一化，独立刻度；复用现有 canvas 绘制/缓存方式，可先固定 100–120 px 高）。
- **无关项不出现**：L/R 或 M/S EQ、矩阵数值、crossfeed 截止/延迟/串音、IR 预延迟/声道模式/归一化开关全部留在高级层。
- **曲线只放在高级层**：默认视图不放 240 px 交互曲线，避免页面又长又难读；房间校正频响预览是小型只读图。

### Layer 3：高级层（工具栏「高级」展开）

打开「高级」后，在两张基础卡片之上/之下增加精调区块，页面状态只保留在本次 UI 会话（不写 `ui.json`），重开默认关闭：

1. **响应曲线区（可交互，复用 EQ 曲线编辑器）**
   - 高度沿用 240 px；横轴 20 Hz–20 kHz log，纵轴 ±24 dB；支持滚轮缩放/中键平移/重置视图（同现有 `app/eq.rs` 视口逻辑）。
   - 声道视图由「通道模式」决定：
     - `立体声`：显示 `L` 与 `R` 两条曲线；
     - `Mid/Side`：显示 `M` 与 `S` 两条曲线；
     - `矩阵`：曲线区只显示两条输入/输出参考或隐藏，避免画错二维转移关系；用矩阵面板和文字说明替代。
   - 曲线图例：主声道 `L`/`M` 用主题 accent 实线；副声道 `R`/`S` 用冷蓝 `rgb(0.55, 0.72, 0.95)` 虚线；选中段单独细线；状态/警告沿用 `WARNING_COLOR`；不引入新的固定主题色，冷蓝色在深浅主题都保持可读（实现时按主题对比度微调）。
   - 交互沿用现有 EQ 曲线：左键空白建段、按点选中并拖动频率/增益、滚轮悬停调 Q、Shift+滚轮调增益、方向键微调、Esc 取消按住、文本焦点不抢方向键。
2. **通道 / 矩阵区块**
   - 通道模式三选一：`立体声` / `Mid-Side` / `矩阵`（互斥，与 `docs/eq-spatial-plan.md` 方案 A 一致）。
   - 矩阵模式提供预设按钮 `直通 / 左右交换 / 单声道 / 自定义`，并在矩阵模式下显示自定义 2×2 数值面板：LL/LR/RL/RR 四条 ±2.00 滑条，拖动 60 ms 预览、松手提交并进入撤销栈。
3. **每声道 / 每声像 EQ 区块**
   - 声道切换：`立体声` 下 `L | R`，`Mid/Side` 下 `M | S`；切换只切编辑目标，不丢另一边的草稿。
   - 复用现有 EQ 的段列表与选中段编辑器（`view/eq/editor.rs` 的布局、8 种类型、频率/增益/Q、启用/旁路、增删段）；首版空间 EQ 只做静态，不提供动态参数，也不提供 solo（核心没有该字段；见 §11 实现差异）。
   - 每声道/每声像至少支持 16 段，最终上限由 core 常量导出并在 UI 显示 `n / 上限`；加段按钮在达到上限时禁用；至少保留 1 段或允许 0 段按 core 约定，UI 必须与校验一致。
   - 若默认层看到「每声道 EQ 已有设置」，在空间增强卡片底部显示摘要（如 `L: 3 段 · R: 2 段`）和「编辑高级」链接，避免隐藏配置造成困惑。
4. **交叉馈送高级**
   - 预设 chips `关 / 弱 / 强 / 自定义`；选自定义显示：截止频率、延迟 ms、串音电平、直接增益补偿（或自动补偿，以 core 字段为准）。
   - 「恢复为弱/强」按钮；预设与自定义切换走淡出/淡入，不重置整个空间链。
5. **房间校正高级**
   - 声道模式：`立体声（2 路）` / `真立体声（4 路）`。
   - 预延迟（ms）、前级增益（可在基础层，也可移到这里）、归一化开/关、重新加载/清除 IR。
   - 格式说明：接受 WAV 与 AIFF/AIFF-C（PCM 16/24/32-bit 与 float 32/64-bit）；单声道复制到 L/R，2 声道填 LL/RR 直通，4 声道按文件顺序映射 LL/LR/RL/RR 真立体声四路，其余多声道取前两路并显示提示；超过 16 声道或 8-bit 拒绝。
   - 只读信息：IR 采样率（与当前流率不同时显示「将重采样到 48 kHz/96 kHz」）、IR 长度样本/毫秒、延迟 frames/ms、加载时间、错误详情；若 FIR 延迟明显并启用了进度补偿，显示「进度已按 FIR 延迟补偿」。
   - 缺失/加载失败时只旁路房间校正模块并保留路径和参数，不阻塞播放；卡片用 `WARNING_COLOR` 文案说明。
6. **高级区默认折叠**：在工具栏右侧 `[简洁 | 高级]` 切换，旁边保持「重置/撤销/重做」。切回简洁不丢参数，只收起。

### Layer 4：诊断 / 脚本层

- 页面底部状态行：
  - 当前流率与设计采样率（如 `48 kHz` / `96 kHz`）。
  - 空间阶段总延迟（无 FIR 时 0 ms）；若延迟明显并禁用/启用补偿，按状态显示。
  - 旁路提示：`bit-perfect / native DSD 旁路软件 EQ、空间处理与响度补偿，曲线和参数只作参考。`
  - 空间总开关关闭时的提示：`空间处理当前关闭；打开「开」后滑条预览才有声音。`
- 精确矩阵数值、IR 路径、配置校验细节通过 `ctl spatial get/set` 与 `config.json` 可达；页面不额外做开发者面板。
- 现有底栏提示文案风格保持一致（小字号 `CAPTION`、`muted`）。

## 4. 各设置项归属总表

| 设置项 | 层级 | 位置 | 控件 | 默认 | 提交/落盘 |
|---|---|---|---|---|---|
| 空间处理总开关 | L0 | 设置页音质 + 空间页工具栏 | 开/关按钮 | 关 | 立即 `player.spatial` 写配置 |
| 打开空间编辑 | L0 | 设置页音质 | 按钮 | — | 切 `View::Eq` 且 `eq_section=spatial` |
| 参数均衡 / 空间切换 | L1 | 均衡页顶部 | 二级导航 | 参数均衡 | 先提交当前草稿，再切换；写 `ui.json.eq_section` |
| 空间增强模块开关 | L2 | 空间增强卡片 | 开/关 | 开（总开关关闭时仍可保留） | 松手/点击立即提交 |
| 宽度 / 平衡 | L2 | 空间增强卡片 | 滑条 + 数值 | 100% / 0 | 拖动 60 ms 预览；松手落盘 |
| 低频单声道 + 截止频率 | L2 | 空间增强卡片 | 开关 + 滑条 | 关 / core 默认 | 同上 |
| 交叉馈送弱/强/关 | L2 | 空间增强卡片 | 三段选择 | 关 | 点击立即提交 |
| IR 路径 + 导入 | L2 | 房间校正卡片 | 文本框 + 按钮/回车 | 空 | 仅点击/回车触发，后台加载，结果回显 |
| IR 干湿比 / 前级 | L2 | 房间校正卡片 | 滑条 + 数值 | 100% / 0 dB | 拖动预览；松手落盘 |
| IR 频响预览 | L2 | 房间校正卡片 | 只读 canvas | — | 随 IR 数据更新 |
| 高级/简洁切换 | L2/L3 | 空间页工具栏 | 分段按钮 | 简洁 | 仅 UI 会话状态 |
| 重置 / 撤销 / 重做 | L2/L3 | 空间页工具栏 | 按钮 | — | 重置写当前配置；undo/redo 会话内 32 层 |
| 通道模式 / 矩阵 | L3 | 高级区块 | 分段 + 预设/数值 | 直通 | 结构性变化立即提交 |
| 每声道 EQ 段 | L3 | 高级区块 | 曲线 + 段列表 + 选中段编辑器 | 空 | 同 EQ 页：拖动预览、松手/结构变化提交 |
| Custom crossfeed 参数 | L3 | 高级区块 | 滑条/数值 | 弱档映射 | 拖动预览、松手提交 |
| IR 高级参数 | L3 | 高级区块 | 开关/滑条/数值 | core 默认 | 松手/结构变化提交 |
| 诊断/精确值 | L4 | 状态行 + CLI | 文本 / `ctl` | — | 只读状态 |

说明：命名空间预设的保存/重命名/删除/加载与 EQ 绑定由 core、IPC、CLI 先行支持（见 `docs/eq-spatial-plan.md` 第 4/6 节）；UI 首版先管理活动配置，后续迭代已补上空间页预设卡片与参数均衡页的空间绑定选择器（交互细节见 §8.2）。

## 5. 页面与导航改动

### 5.1 顶栏

- 不改 `View` 枚举，不新增一级 tab。
- `header.rs` 的「均衡」tab 仍然只在 `window_width >= 980` 显示；高亮条件保持 `View::Eq`。
- 设置页「打开空间编辑」按钮与「打开均衡编辑」并排/同组，前者发送 `SelectView(View::Eq)` 并设置 `eq_section = Spatial`。实现上建议给 `Message` 增加专门的 `OpenEqSection(EqSection)`，在 `update.rs` 中统一处理提交/切换，避免两个消息顺序竞态。
- 现有底部栏 crossfeed 控件（`CycleCrossfeed`）保留，并映射到新 `SpatialConfig.crossfeed`；页面内修改后，工具栏状态通过 `PlayerState`/`player.spatial.get` 刷新。

### 5.2 均衡页页内结构

- `app/view/eq/mod.rs::eq_page` 拆为：
  - `eq_page`：标题、曲目上下文、页内二级导航（`EqSection`）、按分区分发到 `eq_body()` 或 `spatial_body()`。
  - 原 EQ 内容移入 `eq_body()` 保持原顺序与消息。
- 二级导航样式：与顶栏 tab 同源的下划线/选中色，或复用 `choice` 的 `glass_selected`；两枚固定宽度按钮「参数均衡」「空间」，宽度足够窄时不换行。
- 分区切换提交逻辑：
  - 离开 `参数均衡`：调用现有 `commit_eq()`（确保松手/离开语义）。
  - 离开 `空间`：调用 `commit_spatial()`；若 IR 加载中不取消加载，但切换页面前不阻塞 UI。
- 页面滚动：沿用 `scrollable(column(rows).spacing(10))`；第一版单列，与现有均衡/设置页一致，不做侧栏/双列。

### 5.3 设置页

在 `view/settings/audio.rs` 的「均衡编辑」之后插入：

```text
空间处理
通道/声场宽度、可配置交叉馈送与 FIR 房间校正；bit-perfect / native DSD 自动旁路
[开] [关]
[打开空间编辑]
```

- 文案说明与现有 EQ/响度补偿行一致（正文 + `CAPTION` 灰字）。
- 开关直接调 `player.spatial`；`PlayerState` 增加回显字段（`spatial_enabled` 或等价）避免刷新丢失状态。
- 「打开空间编辑」调用 `OpenEqSection(EqSection::Spatial)`。

## 6. 关键交互与状态

### 6.1 草稿、预览、提交（与 EQ 页一致）

- `SpatialEditor` 在 `app/spatial.rs` 中维护 `draft: SpatialPreset`、`config: Option<SpatialConfig>`（saved/version）、`status: SpatialStatus`、`dirty`、`preview_pending`、`gesture`、`undo/redo`、`advanced`、`selected_*`、`ir_path_input`/`ir_loading`/`ir_error`、`notice`/`ui_error`。
- 滑条 `on_input` 只改草稿并置 `preview_pending`；沿用 60 ms 订阅发 `player.spatial.set(persist=false)`；`on_release` 发 `persist=true` 并入撤销栈。
- 开关、预设 chips、通道模式、矩阵预设、加载/删除 IR 等离散操作立即提交并入撤销栈。
- 离开 `View::Eq`、切换页内分区、刷新/重开页面：先 `commit_spatial()`（`persist=true`）。
- 撤销/重做 32 层、会话内保留，不持久化；重置只重置空间配置（模块参数恢复默认并关闭/按默认关闭），入撤销栈。
- **命名预设与绑定**：空间页预设卡片提供命名空间预设的加载/保存/重命名/删除；参数均衡页预设区提供空间绑定选择器（无绑定/已保存空间预设/缺失占位）。空间预设重命名或删除不反向改写 EQ 绑定；缺失绑定在加载 EQ 预设时保留当前空间配置并在均衡页警告。绑定修改随 EQ 预设的「保存/重命名」写入命名预设，不自动写回。
- **空间 A/B**：空间预设卡片提供「复制到 B」与「A/B 切换」，快照只存本次 UI 会话；切换仅 `persist=false` 试听并刷新只读状态，不写入 `config.json`，之后编辑并松手/保存预设才落盘；切换入撤销栈，重新加载 daemon 状态时清空 A/B 槽。
- **设置拉取**：进入空间分区或点击「刷新」时发一次 `player.spatial.get`，不纳入 500 ms 空闲轮询；页面未修改时用返回结果同步开关/配置，有未提交草稿时提示而不覆盖。

### 6.2 IR 文件加载

- 触发：点击「导入」或在路径框按 Enter；输入路径本身不触发加载。继续使用文本框（不引入 `rfd`/系统文件对话框），跨平台依赖更可控。
- 首版格式：WAV/AIFF（PCM 16/24/32-bit、float 32/64-bit）；多声道按上述规则映射/取前两路并在卡片内显示 `IrInfo.note`。
- 异步：在 worker/background task 中调用 daemon 的 `player.spatial.ir.load` 加载/校验并应用，UI 记 `ir_loading` 防止重复提交（与 `eq_editor.loading` / spectrum 请求去重同思路）。
- 成功：更新 IR 只读信息（采样率/声道/长度/延迟）、频响预览、模块状态；输入框保留路径。
- 失败：不清空旧的有效 IR，页面在卡片内以 `WARNING_COLOR` 显示错误，并保留旧状态的可听性；如果旧 IR 也不存在则该模块旁路。
- 缺失/变更：daemon 重启或文件被删后，`get` 返回明确状态；页面显示「文件缺失，房间校正已旁路」，允许重新输入路径或清除。
- 加载/切换 IR 在 daemon 侧做淡出/淡入，UI 不锁死播放；若加载耗时较长，显示「加载中…」。

### 6.3 旁路与不可用状态

沿用 EQ 页的 `player.dsp_bypassed()` 判断与文案风格：

- bit-perfect / native DSD：顶部/底部提示「旁路软件 EQ、空间处理与响度补偿，曲线和参数只作参考」；控件仍可编辑（配置保存），只是试听无效果，避免用户不知道为何没声音变化。
- 空间总开关关闭：提示「空间处理当前关闭；打开『开』后滑条预览才有声音」。
- 空间页内只显示与空间相关的旁路提示，不重复 EQ 的详细说明；参数均衡分区沿用原提示。
- 输出采样率低于某 IR 频率或 IR 需要重采样时，用 `CAPTION` 说明实际处理流率（如「房间校正按 48 kHz 流处理，IR 将重采样」），不静默。
- FIR 延迟：若延迟明显并启用进度补偿，状态行说明「进度已按 FIR 延迟补偿」；若未补偿则显示当前延迟 ms，避免用户误以为播放位置/seek 异常。

### 6.4 焦点与键盘

- IR 路径文本框获得焦点时，方向键/空格不触发空间曲线或段微调；沿用 `text_focused` + `is_focused` 的 `FocusChecked` 模式，但空间字段需要独立的输入 Id 常量（例如 `SPATIAL_IR_PATH_INPUT`）。
- 曲线焦点逻辑复用现有 EQ 的 Esc 取消、方向键微调、滚轮 Q/Shift 增益；滑条拖动期间不抢焦点。
- 所有按钮在禁用时（达到段数上限、没有可撤销项、IR 未加载时的干湿比等）用 `on_press_maybe` 并保持文案不变，不凭空消失。

### 6.5 编号/单位/文案约定

- 频率用现有 `format::format_freq`（Hz/kHz），增益 `{:+ .1} dB`，宽度用百分比（`100%`），平衡用 `-100…+100` 或 ± 数值需固定一种并写测试。
- 延迟显示 `ms`（内部有 frames 时可同时显示样本数在高级区）。
- 段编号沿用 `#01/#02`，类型标签沿用 `kind_label` 的缩写。
- 不使用「专业」「母带级」等营销词；说明文案描述实际行为和限制（如 IR 需外部测量工具生成）。

## 7. 曲线与颜色规范

| 元素 | 颜色/线型 | 说明 |
|---|---|---|
| 通道 EQ 主声道 L / M | `accent`，实线约 2.2 px | 与现有总响应主曲线一致 |
| 通道 EQ 副声道 R / S | `Color::from_rgb(0.55, 0.72, 0.95)`，虚线约 1.8 px | 不单靠颜色区分，图例写明 L/R 或 M/S |
| 选中频段单段曲线 | accent 低透明度细线 | 复用现有单段预览思路 |
| 房间校正 IR 频响预览 | `SPECTRUM_COLOR` 或同色系实线，独立归一化刻度 | 图例必须标注「归一化 · 独立刻度」，不与 ±24 dB EQ 轴混读 |
| 参考/警告 | 现有 `ISO_COLOR` / `WARNING_COLOR` | 不新增语义色 |
| 网格、边框、卡片 | 现有 `eq` 页的 0.02/0.03 底色、1 px 白 0.06/0.08 边框、圆角 8/10 | 与 `eq` 页和设置卡片一致，全部通过 `self.accent()/muted()/text_color()` 适配主题 |

- 曲线缓存键至少包含：分区/高级状态、通道视图、选中声道、空间草稿 revision、IR 数据 revision、采样率、`freq_view`、主题 accent/muted。任一变化清缓存，避免拖动时重算旧图。
- 指针读数、图例文字大小走 `self.px(typography::CAPTION)`；曲线区高度/边距常量与 `view/eq/mod.rs` 对齐并抽成共享常量，避免两边视觉漂移。

## 8. 代码落点

建议新增/修改：

| 文件 | 改动 |
|---|---|
| `app/types.rs` | 新增 `EqSection { Equalizer, Spatial }`（不新增 `View`） |
| `app/prefs.rs` | 读写 `ui.json.eq_section`（可选键，缺失默认 Equalizer） |
| `app/spatial.rs` | 新 `SpatialEditor`（草稿、预览、undo/redo、advanced、IR 状态、选中声道/段、曲线缓存、错误/提示） |
| `app/message.rs` | 新增 `SpatialMessage` 并在 `Message` 中加 `Spatial(SpatialMessage)`；新增 `OpenEqSection(EqSection)`（或并入 `SelectView` 流程） |
| `app/update.rs` | 录入分区切换与提交时序、`SpatialMessage` 分发、60 ms 预览 tick、IR 加载结果、文本焦点检查、Esc 取消手势 |
| `app/services/spatial/mod.rs` | 仿 `services/eq/`：load、preview/commit、undo/redo、IR load、refresh（首版合并在一个文件） |
| `app/view/eq/mod.rs` | 加二级导航并按 `EqSection` 分发 `spatial_body()`（保留原 `eq_page()`，未单独拆 `eq_body()`） |
| `app/view/spatial/*.rs` | 新建：`mod.rs` 页面/卡片、`curve.rs` 双曲线/只读 IR 预览、`editor.rs` 每声道段编辑（尽量复用 `view/eq/editor.rs` 的 `slider_row`/`band_row`，可先抽共享组件）、`format.rs` |
| `app/view/eq/editor.rs` | 首版未抽共享组件；空间段编辑在 `view/spatial/editor.rs` 独立实现，复用 `EqResponse` 与视口数学 |
| `app/view/settings/audio.rs` | 音质区块加「空间处理」开关 + 打开按钮 |
| `app/view/shell/mod.rs` | `View::Eq` 仍走 `eq_page()`；确认提交/安全 inset/水印/搜索层不回归 |
| `app/eq.rs` / `app/services/eq/*` | 补提交外部入口（分区切换与 `SelectView` 共用收尾逻辑，避免重复实现） |
| `v1vid-core/src/player/output/process.rs` / `model.rs` | 后续接 `PlayerState` 状态回显（`spatial_enabled`、延迟等，具体字段随 M4.1/M4.3） |
| `v1vid-core/src/api/client.rs` / `engine/handlers/player.rs` | `player.spatial.get/set` 及 IR 加载/状态返回；`persist=false` 预览不写盘 |
| `ctl.rs` | 对应 `ctl spatial` 子命令映射（若需要与 UI 同步） |

复用而非重写：

- 曲线手势/视口数学：`app/eq.rs` 的 `zoom_view`、`pan_view`、`normalize_view`、`frequency_at`、`clamp_log_view`（可提为共享工具）。
- 滑条/段编辑样式：`view/eq/editor.rs`。
- 卡片样式与文案层级：`view/settings/form.rs` 的 `scope`/`label_row`/`note`/`option` 风格；空间页卡片可仿 `selected_band_editor` 的 `container` 边框/底色。
- 预览订阅与后台任务：现有 `eq` 的 60 ms preview、`spectrum` 的 in-flight 去重、`background::task`。

### 8.1 实现差异（M4.4 首版）

- `services/spatial/` 首版落在单个 `mod.rs`，没有拆成多个动作文件；`view/eq/mod.rs` 保留原 `eq_page()`，在其标题后加入二级导航并按 `EqSection` 分流 `spatial_body()`，未单独拆 `eq_body()`。
- 空间段编辑复用 `EqResponse`（把 `SpatialEqBand` 适配为 `EqBand`）和视口数学，但行/滑条组件在 `view/spatial/editor.rs` 独立实现；首版没有 SOLO（核心空间预设无 solo 字段），动态段也按计划不做。
- 增强模块开关实际落到 `SpatialPreset.enhance_enabled`（默认 true）；关闭只旁路矩阵/M-S/通道 EQ/width/balance/bass mono/crossfeed，参数保留，FIR 不受影响。
- IR 路径框/回车触发异步 `player.spatial.ir.load`；失败只设置 `ir_error`，旧有效 IR 与状态保留；成功以返回的 `SpatialState` 覆盖草稿路径/状态。
- 键盘/指针与 60 ms 预览事件继续由 EQ 的全局订阅发出，在 `update_eq` 中按 `eq_section == Spatial` 转发给 `SpatialMessage`，避免新增第二套窗口监听。
- 首版最初未包含命名预设管理与 EQ 绑定控件；后续迭代 §8.2 已补齐两者，§8.4 补齐空间 A/B、自定义矩阵数值面板与 HRTF 频响预览；核心、IPC、CLI 早已支持命名预设与绑定。

### 8.2 后续迭代：命名预设与 EQ 绑定 UI（2026-12-18）

- **空间页预设卡片**（`view/spatial/mod.rs::preset_card`，始终显示在工具栏与状态区之后）：
  - 当前预设名与「已保存 / 有未保存修改 / 未保存」状态，`SpatialEditor::{preset_is_saved, saved_modified}` 判定；显示已保存数量。
  - 已保存预设 `pick_list` 加载；保存/重命名/删除按钮与名称输入框（`SPATIAL_PRESET_NAME_INPUT`，回车等同保存）。
  - 保存调用 `player.spatial.preset.save`，同名覆盖；重命名先保存新名再删除旧名（旧名删除失败会保留新条目并附警告）；删除调用 `player.spatial.preset.delete`。三者都在后台线程执行，`preset_busy` 期间禁用按钮并显示「预设处理中…」，避免阻塞 UI 与重复提交。
  - IR 路径随 `SpatialPreset.convolution` 一起保存；加载含 IR 的预设由 daemon 重新加载 IR，缺失/坏文件时仍加载预设、保留路径与参数，状态行显示 IR 错误/旁路提示。
  - 保存成功后活动配置名同步为新名称并 `persist=true` 写回，入 undo/redo 栈的既有语义不变。
- **`SpatialEditor` 状态**：新增 `saved_names` 缓存（`refresh_saved_names`/`saved_names`）、`preset_name` 名称输入草稿、`preset_busy`；`merge_saved` 只替换 `config.saved/version`，不覆盖活动草稿/撤销栈；`apply_config`、重置、undo/redo 同步 `preset_name`；焦点检查同时覆盖预设名输入框与 IR 路径输入框（`SPATIAL_PRESET_NAME_INPUT` / `SPATIAL_IR_PATH_INPUT`）。
- **参数均衡页空间绑定行**（`view/eq/mod.rs::eq_spatial_binding_row`，位于预设名操作行之后）：
  - `pick_list` 提供「无绑定」、`spatial.saved` 中每个预设名；当前绑定已不存在时额外显示 `名称（缺失）` 并给出警告文案。
  - 选择后更新当前 EQ 草稿的 `spatial_preset`，入 EQ 撤销栈并以 `persist=true` 写当前活动 EQ 配置；提示用户点击「保存」把绑定写入命名 EQ 预设（不自动改写已保存预设）。`set_eq_spatial_binding` 仅在当前 EQ 页面可用。
  - 打开参数均衡页时会顺带拉取一次 `player.spatial.get` 以填充绑定候选（空间分区进入/刷新仍独立拉取）；刷新均衡页同时刷新空间预设列表。
- **加载 EQ 预设时的绑定联动**：`load_eq_preset` 在本地应用 EQ 预设并落盘后，若 `spatial_preset` 非空，则在后台调用 `player.spatial.preset.load`；成功应用返回的 `SpatialState`（含启用状态、草稿、IR 状态、延迟）并在均衡页提示「已加载预设，并应用空间绑定」；失败/目标不存在不改当前空间配置，并在均衡页警告行显示原因。
- **反向写回策略**：空间预设重命名/删除只改空间配置；已有 EQ 预设中的旧绑定保持原值，删除提示会说明影响，均衡页把缺失项标出，用户可在绑定行选择新名称或「无绑定」后保存 EQ 预设。
- **A/B**：空间页已补齐会话内 A/B 内存快照（复制到 B、切换仅试听不落盘）；EQ 页 A/B 仍只作用于参数 EQ 草稿。

### 8.3 M4.5 静态 HRTF 卡片（2026-12-18）

- **空间页 HRTF 卡片**（`view/spatial/mod.rs::hrtf_card`，位于空间增强卡片与房间校正卡片之间）：
  - 模块开关；未配置时仅显示说明与引用提示，点「开」用默认 `HrtfConfig`（内置 MIT KEMAR Normal）后台加载。
  - 配置文件 chips：`KEMAR 标准`（Normal Pinna）、`KEMAR 大耳`（Large Pinna）、`Meta SS2 A`（MQJ641）、`Meta SS2 B`（SSQ718）、`自定义 SOFA`；内置配置切换走异步 `player.spatial.hrtf.load`，加载成功才替换当前草稿与状态，失败保留旧配置并显示错误。SS2 两个文件内嵌 `CC-BY-4.0`，元数据未标注个体族裔，界面不宣称其为亚洲人预设。
  - `自定义 SOFA` 显示路径文本输入框（`SPATIAL_HRTF_PATH_INPUT`，回车/按钮异步导入），失败保留旧有效 HRTF；路径输入不触发加载；焦点检查同时覆盖 IR、HRTF 与预设名文本框。
  - 状态行：加载中 / 本地/后台错误（保留当前 HRTF）/ `SpatialStatus.hrtf_error`（HRTF 已旁路）/ 已加载（来源名、源采样率→流率、抽头数、测量方向数）/ 未加载；`info.note` 显示 KEMAR 或 SS2 引用/CC BY 4.0 提示；已加载时显示预设来源与只读归一化四路平均频响预览（`HrtfInfo.response`，独立 canvas 缓存，状态变化时清空）。
  - 简洁层提供干湿比与前级增益滑条；高级层增加虚拟扬声器夹角（±0–90°，默认 ±30°）与仰角（−40–+40°，默认 0°）滑条，并说明 HRTF 启用时 crossfeed 旁路、参数保留与额外固定 256 帧延迟。
  - 删除/重命名/保存空间预设都会携带 `SpatialPreset.hrtf`；底部状态行/房间校正高级区的延迟文案改为合计的“空间处理延迟”，进度补偿包含 FIR + HRTF。
- **状态与交互**：`SpatialEditor` 新增 `hrtf_path_input`/`hrtf_loading`/`hrtf_error`、`hrtf_cache`/`hrtf_revision`；`HrtfEnabled`/`HrtfProfile`/`HrtfPathChanged`/`ImportHrtf`/`HrtfLoaded`/`HrtfMix`/`HrtfPreamp`/`HrtfAngle`/`HrtfElevation` 消息；导入成功 `apply_spatial_state` 更新配置/状态/引用并刷新频响缓存，失败只写 `hrtf_error`。角度/仰角/干湿比/前级走既有 60 ms 预览/松手落盘；HRTF 配置或状态与 crossfeed/IR 一样在 `apply_spatial_state` 后刷新。
- **CLI/API**：`player.spatial.hrtf.load` 与 `ctl spatial hrtf [kemar_normal|kemar_large|meta_ss2_a|meta_ss2_b|custom <file.sofa>]`；`player.spatial.get` 返回 `hrtf_loaded`/`hrtf_error`/`hrtf_info` 与合计延迟。
- **许可**：内嵌 MIT KEMAR Normal/Large 与 CC BY 4.0 Meta SS2 A/B；SADIE II 因本地 SOFA 内嵌非商业许可不随包分发，用户自定义 SOFA 路径自负许可；引用与 CC BY 4.0 链接写入 `THIRD_PARTY_NOTICES.md`（关于页完整声明可见）。

### 8.4 M4.4 剩余可选 UI（2026-12-18）

- **空间 A/B 内存快照**：`SpatialEditor` 增加 `slot_a`/`slot_b`/`on_b`；预设卡片提供「复制到 B」与「A/B 切换」（`SpatialMessage::CopyToB`/`ToggleAB`）。切换前提交未完成手势，换槽入撤销栈并同步 `preset_name`、IR/HRTF 路径输入框与声道选择；`spatial_toggle_ab` 以 `persist=false` 发送目标草稿试听，并只刷新只读 `SpatialStatus`/延迟，不覆盖草稿或撤销栈，不写入 `config.json`；重新加载 daemon 状态或重置时清空 A/B 槽与 `on_b`。切换后的编辑仍在松手/保存预设时正常提交。
- **自定义 2×2 矩阵数值面板**：`view/spatial/mod.rs::channel_matrix_card` 在矩阵模式下显示 LL（L→L）、LR（R→L）、RL（L→R）、RR（R→R）四条 ±2.00 滑条，并显示「自定义」选中态；新增 `SpatialMessage::MatrixLl/Lr/Rl/Rr`，拖动走 60 ms 预览/松手提交与 32 层撤销，数值范围与 core 校验一致，编辑时保证 `channel_mode = Matrix`。预设按钮 `直通/左右交换/单声道` 仍保留。
- **HRTF 卡片来源与频响预览**：`HrtfInfo` 增加 `response: Vec<IrResponsePoint>`（core 在 `prepare_hrtf` 中复用 `frequency_response` 对四路准备后的耳滤波器计算归一化平均频响，峰值 0 dB／64 点）；HRTF 卡片已加载时在引用文案下显示「预设来源 + 四路平均归一化频响」及与 IR 预览同构的只读 canvas（独立 `hrtf_cache`/`hrtf_revision`，`apply_spatial_state` 状态变化、关闭或切自定义时清空）。
- **测试**：`app/spatial.rs` 增加 A/B 换槽/字段同步与状态重置覆盖；`view/spatial/tests.rs` 覆盖 A/B 控件、自定义矩阵面板与四条滑条消息、HRTF 频响预览页面构建；核心 HRTF 测试断言 `response` 为 64 点、范围有效且峰值 0 dB。

## 9. 响应式与适配

- 顶栏：`window_width >= 980` 显示「均衡」tab；更窄时只能从设置页进入，空间二级导航仍在页面内。
- 内容区：沿用表单页 `padding(left/right 16, top FORM_TOP_INSET + safe_top_inset)` 和单列滚动；不新增水平滚动。
- 工具栏行较长时（宽度约 980–1100 px）允许自然换行或拆成两行：第一行开关/模式/重置/撤销，第二行状态；实现时优先保证按钮不挤压、不溢出，必要时把「简洁|高级」放到第二行。
- 卡片内滑条使用 `Length::Fill`，数值列沿用 EQ 的固定宽度（约 82 px），小窗口下数值不截断；长路径文本框 `Length::Fill`，错误/状态文字用 `note` 换行。
- 高度：默认简洁视图不显示 240 px 曲线，页面总高接近现有 EQ 页；高级展开后变长，依赖页面 `scrollable`，不新增内部滚动嵌套（IR 预览 canvas 固定高度）。
- 文本缩放：所有字号走 `self.px(...)`；`text_scale` 变化后布局不得重叠；测试手动检查 80%/125% 档（若现有测试方式覆盖）。

## 10. 验收与测试

### UI 状态单测（不依赖窗口）

- `EqSection` 切换：切分区先提交当前草稿；`ui.json.eq_section` 往返读写；缺失键回退 `Equalizer`。
- 进入空间分区/点击刷新会触发一次 `player.spatial.get`；空闲 tick 不重复请求；有未提交草稿时外部更新不覆盖。
- `SpatialEditor`：滑条改动只置 preview/dirty，不写盘；commit 后入 undo 栈；undo/redo 上限 32；reset 入栈；切回简洁不丢高级参数。
- 模块开关：关闭某模块保留字段；总开关关闭保留全部字段；重新开启恢复。
- IR 状态机：未加载 → 加载中 → 已加载/错误；错误保留旧 IR；路径输入不触发加载；焦点文本框不触发曲线快捷键。
- 旁路/关闭提示：`dsp_bypassed()`、`spatial.enabled=false`、IR 缺失三种文案分支。
- 曲线缓存键：切换 L/R、M/S、高级展开、IR 更新、采样率变化会 bump revision。

> 当前自动化覆盖（M4.4、预设/绑定迭代、A/B/自定义矩阵/HRTF 预览与 M4.5 HRTF）：`app/spatial.rs` 单测覆盖状态应用/保留未保存草稿/声道与频段/undo 上限/矩阵识别/保存列表缓存与合并/未保存修改判定/HRTF 路径输入状态/空间 A/B 换槽与字段同步；`view/spatial/tests.rs` 覆盖简洁、高级、矩阵自定义数值面板、错误态页面构建、预设卡片 A/B 控件、HRTF 卡片（无配置/关闭/内置/自定义 SOFA/加载中/错误/高级角度/来源与频响预览）与预设/HRTF 结果路由及矩阵滑条/复制到 B 消息；`view/eq/tests.rs` 覆盖空间绑定行与结果应用/告警；`prefs.rs` 覆盖 `eq_section` 往返与非法值回退。核心覆盖 KEMAR 与 Meta SS2 加载/准备/四路路由/延迟/crossfeed 互斥；daemon 往返（真实自定义 SOFA 导入、预设 IPC 往返）与真实聆听仍依赖手工验收与隔离 daemon。

### 页面/交互手工验收

- 980/1100/1440 px 宽度：顶栏不溢出；窄窗口从设置页进入空间分区；二级导航可点击。
- 设置页开关与空间页开关同步；底部栏 crossfeed 与空间页弱/强同步。
- 默认视图只显示常用控件；打开高级后出现曲线、矩阵/通道模式、自定义 2×2 数值面板、每声道 EQ、自定义 crossfeed、IR 高级项。
- 拖动宽度/干湿比时有 60 ms 预览、松手落盘；切换页面/分区自动提交；重启保留。
- IR 导入成功显示元数据、频响与声道映射提示（单声道/4 声道/取前两路）；坏路径/畸形文件/超限文件显示可读错误且不破坏旧配置；切歌/seek/换率无异常；显式验证 WAV/AIFF 32-bit float 与 PCM。
- FIR 延迟明显时进度补偿生效，播放位置与不过 FIR 时一致；状态行显示补偿/延迟信息。
- bit-perfect / native DSD 下显示旁路提示且不误报空间处理生效。
- 颜色：L/R、M/S 不依赖颜色单独区分（图例、线型可见）；深浅主题/封面取色下可读。
- 长跑：页面打开、切换高级、IR 反复加载/切换下无内存持续增长、无卡顿/爆音。

### 文档与报告

- 实现后更新 `docs/PROGRESS.md`、`AGENTS.md` 的 UI/EQ 架构段、README（如有用户可见说明）。
- 已确认问题已并入本文件第 0 节与 `docs/eq-spatial-plan.md` 第 13 节；实现前如再发现歧义，更新决策记录。

## 11. 分阶段实施（M4.4）

| 步骤 | 内容 | 验收 |
|---|---|---|
| 1 | 导航骨架：`EqSection`、页内二级导航、`OpenEqSection`、设置页入口与开关、`ui.json.eq_section` | 分区切换提交正确；窄窗口可达；旧 `ui.json` 兼容 |
| 2 | 空间页主体（简洁）：两张卡片、模块开关、宽度/平衡/低频单声道/crossfeed 预设、草稿/预览/提交/undo/reset | 滑条试听/落盘/撤销；开关同步；无溢出 |
| 3 | 房间校正卡片：IR 路径异步加载、元数据/延迟/错误状态、干湿比/preamp、只读频响预览 | 坏文件/缺文件不破坏旧配置；加载中不阻塞 |
| 4 | 高级区：通道模式/矩阵、L/R 或 M/S 双曲线与每声道段编辑、自定义 crossfeed、IR 高级参数 | 曲线交互与 EQ 页一致；缓存正确；参数校验一致 |
| 5 | 交互打磨与验收：焦点/键盘、旁路提示、主题/缩放、测试与文档、手工听感记录 | 第 10 节验收项通过 |
| 6 | 后续 UI 迭代（已完成）：空间页命名预设卡片（加载/保存/重命名/删除，异步与 IR 路径随预设）；参数均衡页空间绑定选择器与缺失提示；加载绑定预设异步联动；A/B 仍暂缓 | 预设/绑定状态与提示测试通过；daemon 往返留手工验收 |
| 7 | M4.5 HRTF 卡片（已完成）：内置 KEMAR Normal/Large 与自定义 SOFA、异步导入失败保留旧配置、状态/引用提示、干湿比/前级、高级虚拟扬声器夹角/仰角、交叉馈送旁路与合计延迟提示 | 页面/消息/核心测试通过；自定义 SOFA 真实文件与听感留手工验收 |
| 8 | M4.3 后续 IR 格式/声道提示（已完成）：房间校正卡片标题/路径提示更新为 WAV/AIFF，简洁与高级卡片均显示单声道/4 声道真立体声/多声道取前两路提示，错误仍保留旧 IR | 页面构建测试覆盖；核心 WAV/AIFF/AIFC 与声道映射测试通过 |
| 9 | M4.4 剩余可选 UI（已完成）：空间预设卡片 A/B 内存快照（复制到 B、试听切换、状态刷新、不落盘）；高级区矩阵模式自定义 2×2 数值面板；HRTF 卡片预设来源与缓存频响预览（`HrtfInfo.response`） | 状态/页面/核心测试通过；手工听感与长跑仍留手工验收 |
| 8 | M4.3 后续 IR 格式/声道提示（已完成）：房间校正卡片标题/路径提示更新为 WAV/AIFF，简洁与高级卡片均显示单声道/4 声道真立体声/多声道取前两路提示，错误仍保留旧 IR | 页面构建测试覆盖；核心 WAV/AIFF/AIFC 与声道映射测试通过 |

## 12. 已确认问题（2026-12-18）

1. **分区命名**：采用「参数均衡 / 空间」（页内更短），设置页入口文案用「空间处理」。
2. **底栏 crossfeed 按钮**：保留并映射到 `spatial.crossfeed`；底栏是否长期承担该入口仍待实现阶段确认。
3. **预设范围**：UI 首版只做活动配置 + 模块内置预设 + reset/undo；后续迭代已加入命名空间预设管理、EQ 绑定控件与空间 A/B 内存快照；绑定修改随 EQ 预设保存写入、不自动写回，空间预设重命名/删除不反向改写绑定。
4. **每声道/每声像 EQ**：至少 16 段；矩阵自定义 UI 首版延后，后续已补齐矩阵模式自定义 2×2 数值面板。
5. **默认简洁视图**：保留小型只读 IR 频响预览，首版就画。
6. **IR 路径控件**：继续用文本框 + 按钮/回车，不引入 `rfd`/系统文件选择器，优先跨平台依赖兼容。
7. **数据拉取**：进入空间分区/刷新时拉取 `player.spatial.get`，不纳入 500 ms 空闲轮询。

已解决与仍待确认：
- 命名预设绑定 UI 交互已定：EQ 页显式保存绑定、缺失绑定警告保留当前空间配置、空间预设重命名/删除不反向写回。
- 底栏 crossfeed 入口是否长期保留的 UX 取舍仍待确认。
- 空间 A/B 已按 EQ 语义补齐（会话内快照、切换仅试听不落盘）；底栏 crossfeed 入口是否长期保留仍待确认。

## 13. 变更记录

| 日期 | 内容 |
|---|---|
| 2026-12-18 | 创建空间 EQ UI/UX 与分层设置方案：基于现有顶栏/EQ 页/设置页/编辑器状态，定义 L0–L4 四层设置、均衡页页内二级导航、简洁/高级页面线框、各控件归属与提交语义、颜色/曲线规范、代码落点、响应式与测试验收；仅文档，未写代码 |
| 2026-12-18 | 汇入开放问题确认结果：分区命名、每边≥16 段与矩阵自定义延后、首版画 IR 频响预览、不引入文件选择器、进入分区/刷新时拉取 `player.spatial.get`；补充 IR 格式阶段、延迟补偿状态、命名预设 UI 排期与 UI 后续步骤 |
| 2026-12-18 | M4.3 后续 AIFF/多声道 IR UI：房间校正卡片标题与路径提示改为 WAV/AIFF，简洁/高级卡片显示 `IrInfo.note`（单声道复制、4 声道 LL/LR/RL/RR、其他多声道取前两路），更新格式说明；页面测试覆盖 4 声道元数据与提示渲染 |
| 2026-12-18 | M4.4 剩余可选 UI：空间预设卡片新增 A/B 内存快照（复制到 B、切换只试听不落盘、刷新只读状态、换槽入撤销栈）；高级区矩阵模式新增自定义 2×2 数值面板（LL/LR/RL/RR ±2 滑条、60 ms 预览/松手提交）；HRTF 卡片新增预设来源标注与缓存归一化四路平均频响预览（`HrtfInfo.response`），core 准备 HRTF 时生成；新增 A/B/矩阵/HRTF 预览测试 |
| 2026-12-19 | 增加 CC BY 4.0 Meta SS2 A/B 内置 HRTF 卡片项：chips 增加 `Meta SS2 A` / `Meta SS2 B`，SS2 状态显示来源/引用/CC BY 4.0 与频响预览，未标注族裔；`ctl spatial hrtf` 同步支持 `meta_ss2_a|meta_ss2_b`，页面测试覆盖新增 profile |
| 2026-12-18 | 实现 M4.5 静态 HRTF UI：空间页新增 HRTF 双耳卡片（内置 MIT KEMAR 标准/大耳、自定义 SOFA 路径+异步导入/错误保留旧配置、状态元数据与引用、干湿比/前级增益、高级虚拟扬声器夹角/仰角、交叉馈送旁路说明）；`SpatialEditor` 增加 HRTF 路径/加载/错误状态与消息；空间预设随带 HRTF 配置；顶部/高级延迟文案改为合计空间处理延迟；焦点检查覆盖 HRTF 路径框；新增页面/消息/核心 HRTF 单测与 `spatial_hrtf` fuzz 目标；许可仅内嵌 KEMAR、SADIE II 不随包分发 |
| 2026-12-18 | 完成 M4.4 后续预设/绑定 UI 迭代：空间页预设卡片（已保存列表加载、名称输入、保存/重命名/删除异步、`preset_busy`、保存状态/未保存修改提示、IR 路径随预设）；`SpatialEditor` 增加 `saved_names`/`preset_name`/`merge_saved`/`preset_is_saved`/`saved_modified` 与双文本框焦点检查；参数均衡页增加空间绑定选择器（无绑定/已保存/缺失警告），打开均衡页顺带拉取空间预设列表；加载 EQ 预设的绑定改为后台应用，失败保留当前空间配置并在 EQ 页警告；空间预设重命名/删除不反向改写 EQ 绑定；新增状态/页面测试；验证 fmt/clippy/测试通过 |
| 2026-12-18 | 实现 M4.4 首版：`ui.json.eq_section` + `EqSection` 二级导航（参数均衡/空间）、设置页空间开关与入口；`SpatialEditor` 草稿/预览/提交/undo/reset、简洁与高级分层、空间增强与房间校正卡片、IR 路径文本框 + 异步导入/错误保留旧 IR、只读 IR 频响预览；高级区通道模式/矩阵预设、L/R 与 M/S 双曲线（复用 `EqResponse`）与静态段编辑、自定义 crossfeed、IR 声道模式/预延迟/归一化/清除；`SpatialPreset.enhance_enabled` 作为增强模块旁路开关；键盘/指针/60 ms 预览与 EQ 共用监听并按分区转发；新增 8 个空间 UI/状态单测与 prefs 测试 |
