# v1vid 歌词演出场景（lyrics stage）设计

- 日期：2026-12-02
- 范围：`crates/v1vid-core`（歌词分词与时序）、`crates/v1vid-ui`（新页面、场景运行时）
- 目的：给歌词提供一套声明式、可调参的演出系统，写法接近前端动画 DSL
- 原则：不碰音频路径；不加依赖；每个里程碑可单独回退；先测量再优化

## 0. 结论

做一套**场景 DSL**，不做通用 UI DSL。场景只有三类节点、两类动画、一个绑定枚举，
渲染在新增的 `View::Stage` 页面上。分词与时序推导放在 core，弹簧、补间与布局放在
UI 的独立 `stage` 模块。v1 场景用 Rust 类型构造，外部文件用 JSON（复用现有
`serde_json`），Rust 类型就是 schema，后续编辑器只做序列化与写回。

## 1. 目标与非目标

目标：

- 歌词按词/字扫色，当前行有入场、出场、位移、缩放等演出效果。
- 演出参数由场景描述决定，不埋死在绘制代码里。
- 复用现有封面模糊背景与取色，但两者都不是必需依赖。
- 暂停、拖动进度、切歌后场景回到正确状态，不残留弹簧速度。

非目标（v1）：

- 通用 widget DSL 或任意布局编辑器。
- 表达式语言。绑定用枚举，够用为止。
- 中文词典分词（jieba/kuromoji）。
- 应用内可视化编辑器（列为 M6，不排期）。
- 新依赖。

## 2. 宿主与进程模型

新增 `View::Stage` 页面，和 `View::Eq` 同级：

- `prefs::view_key` / `view_from_key` 增加 `"stage"`，`ui.json.view` 能记住。
- 工具栏加一个 tab；窄窗口下与 `View::Eq` 一样可隐藏。
- 页面自身只持有 `StageState`，渲染入口是
  `stage::view(&StageState, &StageInput) -> Element<Message>`。
- `StageInput` 只包含 `{ doc, position_ms, size, accent, frost, playing }`。

不新起进程。现有 `lyrics` 进程已经是 `Layer::Background` 的全屏 surface，等 `stage`
模块稳定后可以把它嵌进去做全屏演出，不必重写渲染。反过来，如果一开始就做成独立
进程，IPC、状态同步和调试成本都会翻倍。

## 3. 数据层：分词与时序

`LyricLine.words` 已经存在，增强 LRC（`<mm:ss.xx>`）直接给出词级时间。缺的是普通
LRC：只有行时间，没有词时间。

新增 `core/src/lyrics/tokens.rs`，把 `core/src/lyrics.rs` 改成 `lyrics/mod.rs`
（纯移动，测试数不变）：

- **切分**：CJK 按字（grapheme cluster，不拆组合符号），拉丁按词，标点粘到前一个
  token，空白只作分隔、不单独成 token。
- **时序**：行内按显示宽度加权均分。权重 CJK 记 2、拉丁按字符数记 1；每 token 有
  最小停留（60 ms），超出时按比例回收；结果单调递增，总和等于行时长。
- **优先级**：增强 LRC 已有的词优先；没覆盖到的片段按时序推导补齐。
- **行尾**：`end_ms` 为 `None` 的最后一行用 `start + 4s` 兜底，再钳到曲目时长。

不引入词典分词：卡拉 OK 扫色按字是标准做法；中文按词切分反而会让节奏忽快忽慢，
并且引入一个几十 MB 的词典依赖。

## 4. 时间线模型

`LyricDoc` 变化时构建一次：

```text
TokenSpan  { start_ms, end_ms, text, index }
LineTimeline { start_ms, end_ms, spans: Vec<TokenSpan>, translation: Option<String> }
```

- 当前行：沿用 `line_at` 的 `partition_point`。
- 当前 token：优先用单调游标（正常播放只前进）；检测到 seek（位置大幅回退）时退回
  二分查找并 `snap()` 动画状态。
- 每帧产出只读快照：`line_index`、`line_progress`、`token_index`、
  `token_progress`、`since_line_ms`。绘制代码不反过来查文档。

## 5. 动画运行时

`stage/spring.rs`，全部是纯函数，可单测：

- 弹簧：`x'' = (-k(x - target) - c·x') / m`，半隐式欧拉，固定子步 1/240 s；
  帧 `dt` 先钳到 50 ms 再拆子步，保证不同帧率轨迹一致。
- 静止判定：`|x - target| < 1e-3` 且 `|v| < 1e-3` 连续 3 帧，之后不再推进。
- 补间：`Tween { ms, ease }`，记录起始时刻与起始值，用于可预期的淡出。
- **触发语义**：弹簧的目标值由状态机翻转（元素进入活跃状态 → 目标 1，离开 → 目标 0），
  不是写死一条时间轴。`from` 只在元素第一次出现时作为初值；重新进入时从当前值继续。
- 速度在暂停时冻结，seek 时归零并直接落到目标值，避免拖动进度后出现长距离追赶。

## 6. 场景 DSL

### 6.1 类型

```rust
pub struct Scene {
    pub background: Background,      // Frost | Cover(scale, dim) | Color
    pub layers: Vec<Layer>,          // 从下到上
}

pub struct Layer { pub elements: Vec<Element> }

pub enum Element {
    Text(TextElement),
    Tokens(TokensElement),
    Image(ImageElement),
}

pub struct TextElement {
    pub bind: Bind,                  // Line | Translation | Token(index)
    pub anchor: Anchor,              // h/v + 像素偏移
    pub font: FontSpec,              // size / weight / color
    pub enter: Motion,
    pub exit: Motion,
}

pub struct TokensElement {
    pub bind: Bind,                  // LineTokens
    pub anchor: Anchor,
    pub layout: TokenLayout,         // row gap / wrap / max_width
    pub style: TokenStyle,           // past / active / future 透明度
    pub lift: Motion,                // 当前 token 的缩放或位移
}

pub enum Motion {
    None,
    Spring { stiffness: f32, damping: f32, mass: f32, from: Property },
    Tween  { ms: u32, ease: Ease, to: Property },
}

pub enum Bind {
    Line,
    Translation,
    LineTokens,
    Token(usize),
    LineProgress,
    TokenProgress,
    TokenIndex,
    Accent,
}
```

### 6.2 示例（JSON，仅示意结构）

```json
{
  "background": { "kind": "frost", "dim": 0.45 },
  "layers": [
    {
      "elements": [
        {
          "kind": "text",
          "bind": "line",
          "anchor": { "h": "center", "v": "center", "dy": 40.0 },
          "font": { "size": 42.0, "weight": 600, "color": "accent" },
          "enter": { "kind": "spring", "stiffness": 180.0, "damping": 18.0 },
          "exit": { "kind": "tween", "ms": 240, "ease": "out_cubic" }
        },
        {
          "kind": "tokens",
          "bind": "line_tokens",
          "anchor": { "h": "center", "v": "center", "dy": 96.0 },
          "layout": { "gap": 2.0, "wrap": true },
          "style": { "past": 0.15, "active": 1.0, "future": 0.35 },
          "lift": { "kind": "spring", "stiffness": 420.0, "damping": 26.0 }
        }
      ]
    }
  ]
}
```

### 6.3 边界

- 不做表达式语言。需要 `a + b` 时先在 Rust 里加一个 `Bind`，比引入求值器便宜。
- 节点种类控制在 3 类；新增一类必须同时给出布局、命中测试和序列化。
- 每个字段都有 serde 默认值，旧场景文件缺字段仍能加载。

## 7. 渲染层

### 7.1 已验证的 iced 约束

阅读 iced 0.14 后端源码后确认，以下三条直接决定渲染结构：

1. 同一个 canvas 里，`fill_text` 的文字**全部最后绘制**，压在所有图形之上
   （`iced_tiny_skia-0.14.1/src/geometry.rs` 里是 `// TODO: Honor layering!`），
   并且 `clip_bounds` 被设成无限，文字不受 frame 裁剪。
2. 文字支持平移与等比缩放；旋转和斜切会退化成逐字形描边，每帧使用代价高。
3. `canvas::Program::draw` 拿到的是具体 `iced::Renderer`，它实现了 `text::Renderer`，
   可以直接 `measure_text` 取宽度；不要把 Program 泛型化到 `geometry::Renderer`，
   否则拿不到测量能力。

### 7.2 结构

- 背景：`ArtResult.frost`（`art.rs` 已经在工作线程准备好 96 px 模糊封面）作为最底层
  `image`，按 `scale` 放大、按 `dim` 压暗。没有封面时退回纯色。
- 歌词：每个 `Layer` 一个 canvas，用 `stack` 从上到下排 z 序。这是绕开"文字永远在
  最上层"的唯一干净办法，层数控制在 3–4。
- 绘制顺序：同一层内先图形后文字；不要依赖二者的交错顺序。
- 剔除：文字不受裁剪，离屏 token 必须在布局阶段跳过；每层只处理视口上下各一屏。
- 颜色：`palette` 的 accent 作为默认高亮；`style` 里可以按 token 进度混合。
- 行布局：逐 token `measure_text`，按 `max_width` 换行，每行居中。测量结果缓存在
  canvas `State` 里，键是 `(text, size, font, weight)`，文档或字体变化时清空。

## 8. 帧循环

沿用 `drawer.is_animating` 的模式：

```rust
if state.view == View::Stage && state.stage.is_animating() {
    subscriptions.push(iced::window::frames().map(Message::Stage(StageMessage::Frame)));
}
```

- 播放中且舞台可见时才订阅；弹簧全部静止后自动停止，不空转。
- 暂停时保留当前行画面，弹簧冻结；恢复播放继续推进。
- `Frame` 消息只做两件事：推进运行时、触发重绘。不做 IPC。

## 9. 性能预算与测量

- 目标：1080p、单行最多 48 个可见 token 时，单帧 CPU 不超过 4 ms。
- 先测再优化：M3 完成后用 release 构建加临时计时测试（完成后移除，做法与
  `docs/perf-audit-2026-12.md` 一致），记录布局、测量、绘制三段耗时。
- 文字动画顺序：先只动位置和透明度（走缓存段落路径），确认开销后再给当前 token
  加缩放；缩放值量化到 0.01，避免每帧生成新的段落尺寸。
- 热路径不分配：token 布局缓冲放在 canvas `State` 里复用；`draw` 内不 `collect`。

## 10. 模块划分

| 位置 | 内容 |
|---|---|
| `core/src/lyrics/tokens.rs` | 切分、权重、时序推导 |
| `ui/src/stage/scene.rs` | 场景类型与 serde（即文件 schema） |
| `ui/src/stage/spring.rs` | 弹簧、补间、缓动 |
| `ui/src/stage/timeline.rs` | 位置 → 行 / token / 进度 |
| `ui/src/stage/render.rs` | 锚点、token 换行、canvas 程序 |
| `ui/src/app/view/stage.rs` | 页面装配与工具栏入口 |
| `ui/src/app/services/stage.rs` | 切页、重载场景、seek 后同步 |

`stage` 是 UI crate 内的叶子模块，只依赖 `v1vid_core::lyrics` 和 iced，不引用 `App`。
`App` 只持有 `StageState` 并通过 `StageInput` 喂数据，这样它以后能被 `lyrics` 进程复用。

## 11. 里程碑

每个里程碑一个提交，可单独回退；每个都跑 `fmt` / `clippy` / 测试。

### M1 core 分词与时序

- 普通 LRC：token 单调、覆盖整行、无空 token；总和等于行时长。
- 增强 LRC：已有词原样保留，缺口补齐。
- 中英混排、标点、最后一行兜底各有测试。
- 移动 `lyrics.rs` 到 `lyrics/mod.rs` 为纯移动，测试数不变。

### M2 动画运行时

- 弹簧静止判定、过冲随阻尼单调下降、子步与帧率无关（不同 `dt` 序列结果一致）。
- 补间端点精确，缓动函数有界。

### M3 静态页面

- `View::Stage` 可见，给定位置渲染当前行、逐字扫色、模糊封面。
- 不做入场动画；测量单帧耗时，记录在本文档。

### M4 演出动画

- 行入场/出场、当前行居中滚动、token 抬升。
- 暂停冻结、seek 归零并落到目标值。
- 帧订阅在静止后停止（用状态断言，不靠截图）。

### M5 场景文件

- `ui.json.stage_scene` 指向 JSON；加载失败记录告警并回退内置默认场景。
- 未知字段报错，缺省字段用默认值。
- 场景与 `ui.json` 的读写都走现有配置路径，不新增文件位置。

### M6（不排期）应用内编辑器

拖锚点、调弹簧参数、实时预览、写回 JSON。到这一步，最初的"从界面上定义 DSL"
才真正成立；前五步不依赖它。

## 12. 风险

| 风险 | 影响 | 处理 |
|---|---|---|
| 每帧文字 shaping | 帧时间超预算 | 先只动透明度和位置；缩放只给当前 token；M3 实测后再定 |
| 多 canvas 分层 | 每层一次绘制 | 层数限 3–4；同层不交错图文 |
| 场景文件兼容性 | 旧文件失效 | 所有字段有默认值；未知字段报错；回退默认场景 |
| 长句按宽度均分 | 慢歌显得拖沓 | M1 先按标点加停顿权重，实测后再调 |
| 全屏 60 fps 占用 | 影响整机响应 | 帧订阅可停；不做常驻动画 |

## 13. 开放问题

- 普通 LRC 的时序权重：纯字宽均分在慢歌长句上是否足够，还是按标点/换气加停顿？
- 分层数量：单层能否满足第一版效果，还是从 M3 就需要两层（背景文字 + 前景文字）？
- 场景文件 v1 就外置，是否现在就要承担 schema 版本与迁移？
- 翻译行与原文行是否同屏；如果同屏，是第二个 `Text` 节点还是 `Tokens` 的附属行？

## 14. 决策记录

- **场景 DSL，而非通用 UI DSL**：`Element<'a, Message>` 绑定单一消息类型，widget
  不可序列化；通用布局 DSL 会退化成第二套 UI 框架。场景只需要三类节点。
- **页面，而非新进程**：`lyrics` 进程已经存在，等 `stage` 模块稳定后可直接复用；
  先做进程会引入 IPC 与状态同步成本。
- **不做词典分词**：依赖大、收益低；按字扫色是卡拉 OK 的常规做法。
- **JSON 而非 RON/TOML**：`serde_json` 已是依赖；手写体验差一些，但类型与格式解耦，
  以后换格式只改加载器。
- **不做表达式语言**：绑定枚举 + Rust 侧扩展足够覆盖演出需求，求值器会持续长大。
