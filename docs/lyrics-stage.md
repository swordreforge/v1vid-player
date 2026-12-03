# v1vid 歌词演出场景（lyrics stage）设计

- 日期：2026-12-02
- 范围：`crates/v1vid-core`（歌词分词与时序）、`crates/v1vid-ui`（新页面、场景运行时）
- 目的：给歌词提供一套声明式、可调参的演出系统，写法接近前端动画 DSL
- 原则：不碰音频路径；不加依赖；每个里程碑可单独回退；先测量再优化
- 状态：M1–M5 已实现；v1 实际生效范围见第 6.3 节，以代码为准。
- 缺陷清单：场景 DSL 与设置界面的已知问题见 `docs/scene-dsl-review.md`（2026-12-03 评估，均未修复）。

## 0. 结论

做一套**场景 DSL**，不做通用 UI DSL。场景 schema 有三类节点、两类动画、一个绑定枚举（v1 实际只绘制 `tokens`，见 6.3），
渲染在新增的 `View::Stage` 页面上。分词与时序推导放在 core，弹簧、补间与布局放在
UI 的独立 `stage` 模块。v1 场景用 Rust 类型构造，外部文件用 JSON（复用现有
`serde_json`），Rust 类型就是 schema，后续编辑器只做序列化与写回。

整页按层合成：背景、氛围、歌词、前景各占一层，动画只做位移、颜色和透明度。
**不做缩放**；背景层可以加载 Shadertoy 风格的 GLSL（6.4），但它读不到其他层，原因见 7.4 与 7.6。

## 1. 目标与非目标

目标：

- 歌词按词/字扫色，当前行有入场、出场、位移、透明度等演出效果。
- 演出参数由场景描述决定，不埋死在绘制代码里。
- 复用现有封面模糊背景与取色，但两者都不是必需依赖。
- 暂停、拖动进度、切歌后场景回到正确状态，不残留弹簧速度。

非目标（v1）：

- 通用 widget DSL 或任意布局编辑器。
- 表达式语言。绑定用枚举，够用为止。
- 中文词典分词（jieba/kuromoji）。
- 缩放与旋转动画：字号变化会打断文字缓存，旋转时字形轮廓改为路径填充，每帧成本高。
- 加载外部 WGSL 着色器。
- 应用内可视化编辑器（列为 M6，不排期）。
- 新依赖。

## 2. 宿主与进程模型

新增 `View::Stage` 页面，和 `View::Eq` 同级：

- `prefs::view_key` / `view_from_key` 增加 `"stage"`，`ui.json.view` 能记住。
- 主标签行加一个「演出」tab，始终显示。「均衡」在窗口宽度 980 px 以下隐藏，「演出」没有这个处理；
  窄窗口会不会挤掉状态文字仍需实测（见第 13 节）。
- `App` 持有 `StageState`。页面在 `app/view/stage.rs` 的 `stage_page` 里组装两个 canvas（背景层、
  歌词层），从 `App` 取出数据后作为参数传给 `stage` 模块的程序（`BackdropProgram`、`StageProgram`）。
- `stage` 模块不依赖 `App`，只依赖 `v1vid_core::lyrics` 与 iced 类型。没有单独的 `StageInput` 结构，
  参数直接传入。

不新起进程。现有 `lyrics` 进程有两种 surface：默认 `LyricsLayer::Overlay`，是屏幕底部
的条带（`fill_width(220)`）；设为 `background` 时才是全屏 `Layer::Background`。全屏演出
需要后一种，所以复用时要同时决定 surface 形态，不能默认全屏。等 `stage` 模块稳定后，
可以把它嵌进去做演出，不必重写渲染。反过来，如果一开始就做成独立
进程，IPC、状态同步和调试成本都会翻倍。

## 3. 数据层：分词与时序

`LyricLine.words` 已经存在，增强 LRC（`<mm:ss.xx>`）直接给出词级时间。缺的是普通
LRC：只有行时间，没有词时间。

新增 `core/src/lyrics/tokens.rs`，把 `core/src/lyrics.rs` 改成 `lyrics/mod.rs`
（纯移动，测试数不变）：

- **切分**：CJK 按字，拉丁按词，标点粘到前一个 token，空白只作分隔、不单独成 token。
  组合符号和变体选择符附着到前一个字符；这不是完整的 grapheme cluster 算法，ZWJ emoji
  序列会按字符拆开。
- **时序**：行内按显示宽度加权均分。CJK 每字符记 2，拉丁每字符记 1；每 token 有最小
  停留（60 ms），行时长够时先给下限、余量按权重分配，不够时按比例分配；结果单调递增、
  首尾相接，总和等于行时长。
- **API**：`LyricLine::tokens() -> Vec<LyricToken>`，`LyricToken { start_ms, end_ms, text, space_before }`。
  `space_before` 表示原文在该 token 之前有空白，渲染只在这里加空格（见第 15 节）。第一个 token 恒为 false。
  零长度的行仍返回 token（时长为 0），保证文字可见。
- **优先级**：增强 LRC 的词不再二次切分；词文本去掉首尾空白，空白转为下一个 token 的 `space_before`。解析器只会留下首个 `<` 之前的
  文本没有时间戳，这段从行首派生到第一个词；其余文本都在某个词的区间内。
- **行尾**：`end_ms` 为 `None` 的最后一行用 `start + 4s` 兜底。**未实现**钳到曲目时长：分词不接收
  曲目时长，兜底时间可能超出曲目末尾，只是最后一行的扫色结束得晚一些。

不引入词典分词：卡拉 OK 扫色按字是标准做法；中文按词切分反而会让节奏忽快忽慢，
并且引入一个几十 MB 的词典依赖。

## 4. 时间线模型

`LyricDoc` 变化时构建一次：

```text
LineTimeline { start_ms, end_ms, tokens: Vec<LyricToken> }
```

实际结构如上：没有单独的 `TokenSpan` 和 `index`，`LineTimeline` 也没有翻译字段（解析器不产生翻译，见第 13 节）。

- 当前行：`partition_point`（二分）。
- 当前 token：同样每帧二分。**没有单调游标**：每帧一次二分的成本可以忽略，也省去了 seek 检测。
  检测到跳变（位置回退或前跳超过 `SEEK_JUMP_MS`）时，`StageState` 把动画器直接落到目标值（见第 5 节）。
- 每帧产出只读快照：`line_index`、`line_progress`、`token_index`、
  `token_progress`、`since_line_ms`、`camera_dy`。绘制代码不反过来查文档。
- `camera_dy` 是舞台相机位移，由行切换和 `Scene.line_advance` 算一次，所有层
  按自己的 `Layer.parallax` 取用（见 7.2）。
- 播放位置不是每帧向 daemon 要：daemon 每 500 ms 报一次，舞台以最近一次报告为锚点
  按帧外推，上限 1 s；暂停时直接用 daemon 的值，不外推。

## 5. 动画运行时

`stage/spring.rs`，全部是纯函数，可单测：

- 弹簧：`x'' = (-k(x - target) - c·x') / m`，半隐式欧拉，固定子步 1/240 s；
  帧 `dt` 先钳到 50 ms 再拆子步，保证不同帧率轨迹一致。
- 静止判定：`|x - target| < 1e-3` 且 `|v| < 1e-3` 连续 3 帧，之后不再推进。
- 补间：`Tween { ms, ease }`，记录起始时刻与起始值，用于可预期的淡出。
- **触发语义**：`enter`/`exit` 共用一个 "away" 状态——`Spring.from` 或 `Tween.to`
  就是元素远离时的值。进入是从 away 到静止，离开是从当前值到 away，所以动画中途
  被打断也不会跳变。`Motion::None` 直接落到目标。
- 当前单行阶段只绘制进入的行：`exit` 已在场景里定义，但要等多行布局同时绘制上一行
  才会真正可见。
- 动画只作用于 `dy` 与 `opacity` 两个数值属性，不改变字号、字重和字体。
- 速度在暂停时冻结，seek 时归零并直接落到目标值，避免拖动进度后出现长距离追赶。

## 6. 场景 DSL

### 6.1 类型

```rust
pub struct Scene {
    pub background: Background,      // Frost { dim } | Cover { zoom, dim } | Color | Shader
    /// 每行歌词推进的距离（像素），相机位移 = 行号 × 该值。
    pub line_advance: f32,
    /// 背景层跟随相机的比例。旧文件没有这个字段时取 `layers[0].parallax`。
    pub background_parallax: f32,
    pub layers: Vec<Layer>,          // 从下到上
}

pub struct Layer {
    /// 跟随相机位移的比例：0 静止，1 与歌词同速，负值反向。
    pub parallax: f32,
    pub elements: Vec<Element>,
}

pub enum Element {
    Text(TextElement),
    Tokens(TokensElement),
    Image(ImageElement),
    Effect(EffectElement),          // 内置预设，v1 只有 orb
}

pub struct TextElement {
    pub bind: TextBind,              // Line | Token(index)
    pub anchor: Anchor,              // h/v + 像素偏移
    pub font: FontSpec,              // size / weight / color
    pub enter: Motion,
    pub exit: Motion,
}

pub struct TokensElement {
    pub bind: TokensBind,            // LineTokens
    pub anchor: Anchor,
    pub layout: TokenLayout,         // 原文空格宽度 / wrap / max_width
    pub style: TokenStyle,           // past / active / future 颜色与透明度
    pub rise: Motion,                // 当前 token 的纵向抬升
    pub line_colors: Vec<ColorSpec>, // 可选：按行循环的基色
}

pub struct EffectElement {
    pub preset: EffectPreset,        // Orb
    pub anchor: Anchor,
    pub radius: f32,
    pub opacity: f32,
    pub color: ColorSpec,
    pub wobble: f32,                 // 外圈柔光的起伏幅度
    pub response: f32,               // 响度对光晕大小与亮度的影响
    pub ticks: u32,                  // 内圈刻度数，0 为不画
    pub tick_length: f32,
    pub spin: f32,                   // 每秒圈数，负值反向
    pub pulse: f32,                  // 呼吸缩放
    pub pulse_hz: f32,
    pub glow: f32,                   // 多重描边的光晕强度
    pub phase: f32,                  // 初始角度
}

/// 动画只作用于这两个属性。字号不在其中：缩放会改变文字缓存键。
pub struct Property {
    pub dy: f32,
    pub opacity: f32,
}

pub enum Motion {
    None,
    Spring { stiffness: f32, damping: f32, mass: f32, from: Property },
    Tween  { ms: u32, ease: Ease, to: Property },
}

pub enum TextBind {
    Line,
    Token { index: usize },
}

pub enum TokensBind {
    LineTokens,
}
```

以下类型已实现（字段见 `stage/scene.rs`）：`Anchor`、`FontSpec`、`TokenLayout`、`TokenStyle`、`ImageElement`、`Ease`。
`Motion::Spring` 的 `mass` 缺省为 1，`from` 缺省为静止位置 `Property { dy: 0, opacity: 1 }`。
JSON 形状（serde）：`TextBind` / `TokensBind` 的单元变体写作字符串（`"line"`、`"line_tokens"`），
`Token` 写作 `{"token": {"index": 3}}`；`Background::Color` 的字段是 `rgba: [f32; 4]`。
绑定不能混用：`tokens` 只接受 `line_tokens`，`text` 只接受 `line` / `token`，其他值在反序列化阶段
就报错，不再等到 `validate()`。

场景文件由 `ui.json` 的 `stage_scene` 指定，相对路径相对数据目录。示例结构如下，
完整默认值见 `Scene::default()`。

### 6.2 示例（JSON，仅示意结构）

> 示例里的节点与颜色字段现在都会生效；每个字段的具体语义见 6.3 的表。

```json
{
  "background": { "kind": "frost", "dim": 0.45 },
  "line_advance": 120.0,
  "background_parallax": 0.15,
  "layers": [
    {
      "parallax": 1.0,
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
          "layout": { "space": 0.28, "wrap": true },
          "style": { "past": 0.15, "active": 1.0, "future": 0.35 },
          "rise": { "kind": "spring", "stiffness": 420.0, "damping": 26.0 }
        }
      ]
    }
  ]
}
```

### 6.3 边界

- 不做表达式语言。需要 `a + b` 时先在 Rust 里加一个绑定变体，比引入求值器便宜。
- 不做缩放和旋转：前者改变字号、打断文字缓存，后者把字形轮廓转为路径填充，成本高。
- 层与层之间只做 alpha 覆盖，不做混合模式，也不让一层采样另一层。`Effect` 内部的 `blend` 不是层间混合。
- `Scene.line_advance` 钳在 `[0, 400]`，缺省 120；`Scene.background_parallax` 与
  `Layer.parallax` 钳在 `[-2, 2]`，缺省分别是 0.15 和 0。
- schema 定义了 3 类节点（`Effect` 是预留的第 4 类）；v1 只绘制 `tokens`，见下表。新增一类必须同时给出
  布局、命中测试和序列化。
- 每个字段都有 serde 默认值，旧场景文件缺字段仍能加载。

#### v1 实际生效范围

| 字段或节点 | 状态 |
|---|---|
| 背景 `frost` / `cover` 的 `dim` | 生效：封面 + 压暗（压暗只作用于封面） |
| 背景 `cover` 的 `zoom` | 生效：封面以中心为原点缩放，钳在 0.25–4 |
| 背景 `color` 的 `rgba` | 生效：背景层用它填充，替换窗口底色，不显示封面 |
| 背景 `shader` 的 `source` | 生效：加载时把 Shadertoy 风格 GLSL 转成 WGSL，作为背景层绘制；失败时跳过并显示原因，场景其余部分照常 |
| 窗口底色（主题背景） | 由窗口绘制一次；背景层**不重复绘制**，否则两层 0.72 叠加成 0.92，壁纸几乎不可见 |
| 背景 `frost` / `cover` 无封面时 | 只保留窗口底色，与其他页面一致 |
| `line_advance` | 生效 |
| `background_parallax` | 生效：背景层位移 = 相机 × 该值。旧文件没有这个字段时取 `layers[0].parallax`，已有场景不漂移 |
| 每个 `tokens` 元素所在层的 `parallax` | 生效：该元素按自己所在层的比例位移，元素之间互不影响 |
| `tokens` 的 `anchor`、`layout`、`style` | 生效 |
| `tokens` 的 `font.size`、`font.weight` | 生效 |
| `tokens` 的 `font.color` | 生效：未来 token 的基色，扫色从它混合到 accent |
| `tokens` 的 `style.past_color` / `active_color` / `future_color` | 生效：可选，覆盖各状态的默认颜色 |
| `tokens` 的 `line_colors` | 生效：按 `line_index % len` 循环取基色，覆盖 `font.color` |
| `tokens` 的 `bind` | 只能是 `line_tokens`，其他值在反序列化时报错 |
| `tokens` 的 `enter`、`rise` | 生效 |
| `tokens` 的 `exit` | 不生效：单行阶段不绘制出场 |
| 多个元素 | 每个元素各画一个 canvas，按各自所在层差速 |
| `text` 的 `anchor`、`font`（含 `color`）、`enter` | 生效：绘制当前行的文本 |
| `text` 的 `bind` | 只能是 `line` / `token`，其他值在反序列化时报错（翻译与进度绑定暂无数据源） |
| `text` 的 `exit` | 不生效：单行阶段不绘制出场 |
| `image` 的 `source`、`anchor`、`opacity` | 生效：按内在尺寸放置；`source` 与场景文件同样解析，缺文件时跳过并记录 |
| `effect`（`preset: "orb"`）的全部参数 | 生效：canvas 向量绘制硬边圆、刻度环、圆盘和柔光外圈；按播放时钟旋转/呼吸，并按实时响度张开外圈、提亮光晕；不需要 shader 或素材 |
| 实时响度 | `player.level` 返回音频回调的峰值（0–1）；舞台播放时每 40 ms 取样，快攻慢放平滑，暂停归零 |
| 每个元素所在层的 `parallax` | 生效：`tokens` / `text` / `image` 都按自己所在层位移，不再影响背景 |

加载时只对无法兑现的组合报错（目前只剩空图片路径）；不支持的 `bind` 在反序列化阶段就被拒绝。
目前唯一合法但不绘制的是 `exit`，文档从 M4 起就注明单行阶段不绘制，「校验场景」会给出警告。

### 6.4 背景着色器（已实现）

背景层可以指向一个 **Shadertoy 风格** 的 GLSL 文件，加载时转成 WGSL 并交给 wgpu 绘制。
着色器只生成自己的像素，**读不到其他层**，所以「让歌词发光」这类效果仍然做不到。

```json
"background": {
  "kind": "shader",
  "source": "shaders/aurora.glsl",
  "channels": [
    { "builtin": "noise" },
    { "source": "textures/grain.png", "wrap": "repeat", "filter": "linear" }
  ]
}
```

`channels` 可选，最多 4 个，对应 `iChannel0..3`。不写 `channels` 时保持旧行为：
`iChannel0` 是当前曲目封面。

文件格式：

```glsl
void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    vec2 uv = fragCoord / iResolution.xy;
    vec3 col = 0.5 + 0.5 * cos(iTime + uv.xyx + vec3(0.0, 2.0, 4.0));
    fragColor = vec4(col, 1.0);  // 最后一位是 alpha
}
```

- 入口是 `void mainImage(out vec4 fragColor, in vec2 fragCoord)`，和 Shadertoy 一致。
- 自动提供这些全局量：
  - `vec3 iResolution`：物理像素尺寸。
  - `float iTime`：播放秒数（暂停时冻结）。
  - `float iFrame`：`iTime × 60`。
  - `float iLevel`：实时响度 0–1（v1vid 扩展，非 Shadertoy）。
  - `vec4 iMouse`：暂为 0。
  - `vec4 iChannelResolution[4]`：每个通道的真实尺寸；未提供的是 0。
  - `sampler2D iChannel0..3`：由 `channels` 配置，见下。
- 通道配置（`channels`，最多 4 个）：
  - `source`：相对数据目录的图片路径；`builtin`：`noise`（256×256 确定性噪声，非 Shadertoy 原图）
    或 `cover`（当前曲目封面）。没有曲目时 `cover` 用上一次准备好的封面，和空闲配色同源；
    连这一次都没有（从未播放过带封面的曲目）才绑 1×1 占位纹理。
  - `wrap`：`repeat`（默认）或 `clamp`。
  - `filter`：`linear`（默认）或 `nearest`。
  - 未提供的通道绑定 1×1 占位纹理，读它不会崩。
  - 立方体贴图、体积纹理、视频、音频 FFT、键盘通道不支持；声明为普通图片即可。
- 多 pass（Buffer A–D）：

  ```json
  "buffers": {
    "a": "shaders/buffer_a.glsl",
    "b": { "source": "shaders/buffer_b.glsl", "channels": [{ "builtin": "buffer_a" }] }
  }
  ```

  - 每个 buffer 可以只写路径，也可以写 `{ source, channels }`；通道规则与 Image 相同。
  - 每帧按 A → B → C → D → Image 的顺序渲染；buffer 输出是窗口大小的纹理，Image 通过
    `{ "builtin": "buffer_a" }` 等采样，`iChannelResolution` 给出窗口尺寸。
  - **自反馈已支持**：一个 buffer 采样自己时自动进入反馈模式。渲染前把它上一帧的内容
    复制到一张 scratch 纹理，pass 通过通道读到的是这份拷贝；写入目标时用 `LoadOp::Load`
    并保留 alpha 混合，所以 `o = previous * 0.96 + dot` 这类写法会累积出拖影。
  - 不自采样的 buffer 每帧以透明清空。采样一个排在后面的 buffer，读到的是它上一帧的内容。
  - 离屏 pass 默认按窗口的 **50%** 渲染（`ui.json.shader_scale`，工作台里可在 25/50/75/100% 之间切）。
    buffer 的 `iResolution` 和 `iChannelResolution` 是 buffer 自己的尺寸。2880×1620 的物理分辨率下，
    这一档对 raymarch 类 shader 是最有效的优化；再往下会明显变糊。
  - **Image 比例**（`ui.json.image_scale`，默认 1.0，工作台 25/50/75/100%）：低于 100% 时 Image pass
    先渲染到同格式的离屏纹理，再用一次线性采样的 blit 放大到窗口。离屏内容是预乘 alpha（Image pass 在
    透明底上按 `SrcAlpha` 混合），所以 blit 用 `One / OneMinusSrcAlpha`，重叠后与直出路径同一个结果。
    `iResolution` 报告的是离屏尺寸，按像素定义的模糊半径在放大后视觉上保持不变。
  - **自动 DRS**（`ui.json.auto_scale`，默认关，工作台可开）：按重绘间隔（vsync 下即帧时间）调整缓冲比例，
    高于 22 ms 降一档（×0.75，最低 25%），低于 10 ms 且已稳定 5 s 再升一档；永不超过用户选的
    `shader_scale`。每次调整至少间隔 1.2 s，因为换比例会重建离屏纹理。一次「升了又被迫降」会把上限锁在
    降回的那一档，避免每隔几秒来回抖。Image 比例不参与自动调整，避免清晰度漂移。
  - Image pass 以 `LoadOp::Load` 叠加在已有内容上，所以半透明的 shader 不会盖掉背景。
- 实现：拼上 `#version 450`、uniform block 和 `main`，再用 naga 的 GLSL 前端解析、校验，
  最后输出 WGSL。`iChannel0` 通过宏映射到分离的 `texture2D` + `sampler`，因为 naga 不支持合并
  sampler。

- 场景面板里的「编辑着色器」打开工作台：每个已定义的 pass 一个标签（Image、Buffer A…），
  标签上的 `*` 表示有未保存修改。编辑的是文件内容；`编译` 只检查不落盘，`应用` 先编译、
  通过后写回文件并重载场景，左侧舞台立刻更新；`还原` 重新读盘。失败的代码不会被写入。
- 文件不存在的 pass 不生成标签（工作台只编辑文件；场景检查仍会报出缺的是哪个文件）。Image 例外，
  它保留标签且显示加载错误，这样「应用」可以重新创建文件。
- 标签栏左侧的 `+`：场景还没有 Common 时先新增 Common（`shaders/<场景名>/common.glsl`，只有注释）；
  之后每按一次新增第一个未定义的 Buffer（`buffer_<x>.glsl`，写入最小 `mainImage`，输出 `vec4(0.0)`）。
  新文件把场景指向它然后打开。已存在的文件不会被覆盖；四个 Buffer 都定义后报错。每个场景有自己的目录，
  多个场景之间不会互相覆盖。
- **Common**（标签最左，同 Shadertoy）：场景的 `common` 指向一个 GLSL 文件，它的内容放在每个 pass 的
  前面，所以 Image 和 Buffer 都能调用里面的函数。Common 本身不写 `mainImage`，单独校验时会补一个桩。
  Common 没有通道，它的标签不显示通道条。编译错误按位置归属：Common 里的错误报 `Common line L:C`，
  pass 里的错误仍是 pass 自己的行号。Common 的 `×` 删除的是 `common` 声明和它的文件（文件仍被别的场景
  引用时保留）。
- Buffer 标签的 `×`，以及动作行的「删除 pass」，都是同一个两次点击的删除：第一次变成「确认」，第二次从场景
  文件里去掉该 pass，清掉其他通道对它的采样，再删除它的 `.glsl`（文件不存在时只改场景）。若别的场景仍
  引用这个文件则保留文件，状态栏写明原因。Image 没有删除按钮，场景必须有 Image。
- 状态栏显示编译耗时、光标行列、字符数和文件路径，错误带 `line:column` 和完整的原因链。
- 行号槽和代码区放在**同一个 `scrollable`** 里：编辑器按内容高度撑开（`Length::Shrink`），行号是
  同样字号/行高的右对齐文本，所以两者不可能各自滚动。滚轮事件由外层滚动容器处理（编辑器在无限
  高度下不拦截），光标移出可视区时用 `scroll_to` 把外层滚到最小必要位置。
- 工具栏下面有「缓冲分辨率」25/50/75/100%，立即生效并写入 `ui.json`；只影响 A–D，不影响 Image。
- 通道条是四个下拉框：`未绑定 / 封面 / 噪声 / Buffer A–D`，只列出场景里已定义的 buffer（采样未定义的
  buffer 会被校验拒绝）。选择后写回当前 pass 的 `channels` 并重载场景；写之前若 `channels` 为空，先把
  隐式的封面写成 `iChannel0` 的显式声明，所以改通道 1 不会让通道 0 悄悄变成未绑定。文件通道只能看，
  没有文件对话框，需要改时直接编辑场景 JSON。3D 噪声（`noise3d`）目前没有。
- 工作台是舞台上的浮层，不是独立页面：编辑时左侧就是实时画面。打开时场景面板自动收起。

限制与失败处理：

- naga 的 GLSL 子集不等于 Shadertoy 全集；部分内置函数和复杂宏可能转不过去。
- 内置噪声是白噪声，不是 Shadertoy 那张平滑噪声；依赖具体噪声值的 shader 观感会不同。
- 编译失败：stderr 记录路径与 naga 错误，演出页顶部显示「着色器加载失败：…」，背景退回封面/纯色，
  场景其他元素照常绘制。错误信息会带文件内的 `line:column`（源码经过 sampler 改写时只剩原因，
  因为行号对应的是改写后的文本）。naga 的校验错误本身只显示最外层（例如
  `Function [9] 'mainImage' is invalid`），实现会把 `source` 链一起展开，否则看不到真正的原因；
  赋值类型不匹配会额外给出 `(assigning float to int)`，并且用左值表达式的 span 定位到那一行。
  内建函数参数类型不对时 naga 报的是 `Unknown function 'textureLod'`，现在会补一句
  `(a builtin called with the wrong argument types is reported this way)`，免得看起来像函数缺失。
- 场景面板里的「校验场景」先做不需要编译器的检查：场景文件能否解析、图片是否存在且尺寸非零、
  接受但不会绘制的 `exit` 动画，以及超出当前歌词每行最多 token 数的 `text` 绑定（索引只对部分行
  越界的情况仍是运行时条件，检查抓不到）。随后逐 pass 编译 Image 和 A–D，列出每个失败的文件与位置，
  缺失文件也单独列出；全部通过时显示 pass 数（纯 canvas 场景显示「场景检查通过」）。应用场景时也会
  立即跑前一组文件检查，所以坏图片和无效动画不必等到按按钮才出现。校验不应用场景，改完文件再按
  「重新加载」。
- 校验还做通道引用检查：源码用了 `iChannelN` 而场景没有声明它（不写 `channels` 时只有
  `iChannel0` 算声明，它是封面）会给一条警告。运行时这种通道绑的是 1×1 占位纹理，画面只会
  「某块全黑」，不会报错，所以这是唯一会静默出错的写法。声明为 `cover`、但当前没有可用封面时
  也给同样的警告——检查按 `stage_cover()` 的实际结果判断，不是只看声明。警告不阻止绘制，
  只有错误才阻止。
- 只有 wgpu 后端绘制；tiny-skia 兜底时这一层是空的，底下的 canvas 背景仍在，场景不会坏。
- 全屏片元无法抢占，一个过重的 shader 可能拖慢甚至挂起 GPU；这是外部文件固有的风险。
- 多 pass 每帧多 1–4 个 pass；A–D 默认按窗口的 50% 渲染，可在工作台调整，但不是每个 pass
  各自设置分辨率。
- 同一个源只编译一次；封面变化时重新上传通道。
- 文件里的 `#version` 和 `precision` 行会被剥掉，因为包装层自己写了 `#version 450`。
- 头部带一小段兼容实现，补上 naga 前端或 WGSL 后端没有的内建函数：`modf`、`frexp`（float 和
  vec2/3/4）、`matrixCompMult`、`outerProduct`、`isnan`、`isinf`，以及 `texture2D` 到 `texture`
  的别名。它们都是普通 GLSL 函数，用 `#define` 映射回原名；没用到的函数也会被编译，但代价很小。
  `isnan`/`isinf` 只保证源码可编译：WGSL 没有这两个内建，`0/0` 是否产生 NaN、`1/0` 是否产生 inf
  取决于驱动（实机测试里 `0/0` 被折叠成 0），不能拿来做严格的数值判断。
- 仍然没有：`noise1..4`（Shadertoy 也不提供）、整数进位/乘加（`uaddCarry`、`umulExtended` 等）、
  `interpolateAt*`（全屏片元用不到）。`saturate` 是 HLSL 名字，Shadertoy 也没有，不提供。
- 通道只有 2D 纹理，没有 `sampler3D`：`textureLod` 只能采二维切片。3D 噪声用哈希实现，
  语料 `31_noise3d.glsl` 是一份可直接抄的值噪声 + fbm。

#### 兼容性实测

`crates/v1vid-ui/tests/shaders/` 有 31 个覆盖常见写法的 shader，每个第一行标注 `expect: pass`
或 `expect: fail`；`tests/shadertoy_compat.rs` 逐个跑真实的包装层，结果不符合标注就失败。

- 当前 **31 / 31 通过**，包括链式特化、兼容内建函数、`textureLod` 采样参数和 3D 值噪声的用例；
  额外的真实样本（一个 40 次循环的景深 shader）也通过。
- 之前失败的两类写法由 `stage/glsl_fix.rs` 处理，不再依赖 naga：
  - `sampler2D` 局部变量：解析后把初始化表达式复制传播到使用点。
  - `sampler2D` 函数参数：按调用点特化成独立函数（参数被实参替换，特化体放在原函数的位置，
    因为 naga 要求先声明后调用），原函数在没有未处理调用时移除。
  - 特化体本身会再走一遍同样的改写，所以 `outer -> inner` 这种链式调用也会一起特化；
    嵌套副本先创建、排在被调用者之前。深度上限 16，只作为异常输入的保险。
  - 源码解析失败、或遇到无法安全改写的写法时，原样返回，仍由 naga 报错；重写不会让原本能用的
    shader 变坏。
  - `mat2(vec4)`：合法的 GLSL，但 naga 的前端把它降成「一个 vec4 作为矩阵列」的 compose，校验器
    随后拒绝。编译器从模块里找出这个 compose 的源码区间，把调用改成
    `mat2((expr).xy, (expr).zw)` 再解析一次；`mat2(mat2)`、`mat2(scalar)` 走别的路径，不受影响。
    参数会被求值两次，只对无副作用的表达式安全，这也是这类写法在 Shadertoy 里的常规用法。
- 代价：新增 `glsl-lang` 依赖（BSD-3-Clause，见 `THIRD_PARTY_NOTICES.md`），每个 shader 多一次
  解析和打印。
- 检查自己的 shader：

  ```bash
  cargo run -p v1vid-ui --example shadertoy_scan -- path/to/shaders
  ```

## 7. 渲染层

### 7.1 已验证的 iced 约束

阅读 iced 0.14 后端源码后确认（`iced_tiny_skia-0.14.1`、`iced_wgpu-0.14.0`），以下四条决定渲染结构：

1. 文字的层级与裁剪依后端而不同。
   - tiny-skia：`fill_text` 的文字进入单独列表，源码注释为 `// TODO: Honor layering!`，
     `clip_bounds` 固定为无限大，**不受 frame 裁剪**。
   - wgpu：文字记录的 `clip_bounds` 取自 frame，**受 frame 裁剪**，并在每层的单独 pass 中绘制。
     它与同层三角网格的先后顺序尚未逐行核对。
   - 结论：不能依赖"文字永远在最上层"或"文字不被裁剪"。分层靠 `stack`，离屏内容靠我们在布局阶段剔除。
2. 文字缓存键是 `content / size / line_height / font / bounds（尺寸）/ shaping / align_x`，
   **不含颜色和位置**。改颜色、透明度、平移命中缓存；改字号会让每帧重新排版。
   舞台文字统一用 `Shaping::Advanced`：`Basic` 不做字体回退，缺字时直接画方块。
3. 经 transform 缩放时，后端把 `size × scale` 写入缓存键，效果等同改字号。旋转和斜切不走缓存路径，
   `draw_with` 把字形轮廓转为路径后 **fill**。两者都不用于场景。
4. canvas 的 `Program::draw` 接收的 `renderer` 是泛型参数 `Renderer`。要测量文字宽度，需要在
   `Program` 上加 `Renderer: text::Renderer` 约束，然后用 `Renderer::Paragraph::with_text(...)`
   配合 `min_width()` 测量，`draw_with` 内部即此用法。iced 中没有 `measure_text` 这个 API。

### 7.2 整页分层合成

`view` 返回一棵 `stack`：第一个元素是底层，后续每个元素各自绘制一层。`Stack::draw` 对第 2 个及以后的子元素调用 `with_layer`，第一个直接绘制。舞台固定四层：

| 层 | 内容 | v1 实现 | 默认 `parallax` 与动画 |
|---|---|---|---|
| 0 背景 | 模糊封面或纯色 | 已实现（`BackdropProgram`），位移 = 相机 × `background_parallax` | 0.15，极慢位移、压暗 |
| 1 氛围 | 渐变、光晕、粒子 | 绘制其中的 `tokens` / `text` / `image` 元素 | 0.35 |
| 2 歌词 | 行文字 + token | 已实现（`StageProgram`），位移固定 = 相机 × 1.0 | 1.0，弹簧位移 + 扫色 |
| 3 前景 | 暗角、进度、翻译行 | 绘制其中的 `tokens` / `text` / `image` 元素 | 0（静止） |

- 差速写进场景：`Scene.line_advance` 给出每行推进的像素。舞台每帧算一次相机位移（相机本身是弹簧），
  背景层的位移为相机 × `Scene.background_parallax`，其他元素按各自所在层的 `parallax` 位移。
  **层与层之间不各自平滑**，只共享相机这一个标量；层之间仍不读取对方的绘制结果。默认场景的比例是
  背景 0.15 / 氛围 0.35 / 歌词 1.0 / 前景 0；v1 里只有背景层的 0.15 和歌词层的 1.0 真正生效
  （氛围与前景层默认没有元素）。
- 层数控制在 4 以内。`Stack` 的每个后续元素都单独绘制一层，层数直接换成绘制开销；
  没有元素的层直接跳过，所以 M3 的实际合成只有「模糊封面 + 歌词」两层。
- 背景用 `ArtResult.frost`（`art.rs` 已经在工作线程准备好 96 px 模糊封面），
  没有封面或封面关闭时退回窗口底色，与其他页面一致。
- 同一层内先图形后文字；不要依赖二者的交错顺序。
- 剔除：不能依赖后端裁剪（tiny-skia 不裁剪文字），离屏 token 必须在布局阶段跳过；每层只处理视口上下各一屏。
- 颜色：`palette` 的 accent 作为默认高亮；`style` 里可以按 token 进度混合。
- 行布局：逐 token 用 `Paragraph::min_width()` 测量（见 7.1 第 4 条），按 `max_width` 换行，每行居中。测量结果按行缓存在
  canvas `State` 里：键是行的时间范围、token 数、字号、字体（含字重）、可用宽度、换行宽度和空格宽度，
  任一变化即重算。

### 7.3 合成规则

- 合成是画家算法：按层顺序覆盖，只有 alpha 混合，没有 `multiply` / `screen` 等模式。
- 层与层之间不能互相采样。需要"文字发光"时，只能在歌词层里再画一遍更大、更淡的
  文字，而不能把歌词层当成纹理再处理。
- 每层都是自洽的：只读调用方传入的参数和本层数据，不依赖其他层的绘制结果。

### 7.4 文字代价

| 动画 | 代价 | 结论 |
|---|---|---|
| 颜色、透明度 | 缓存命中 | 免费，逐 token 扫色随便用 |
| 平移 | 绘制时应用变换 | 免费 |
| 字号 / 缩放 | 每帧新键，重新排版 | **不做** |
| 旋转 / 斜切 | 字形轮廓转路径后填充，不走缓存 | **不做** |

这条决定了文字的写法：**逐字扫色 + 纵向位移 + 透明度**。整行缩放、逐字旋转
都不在文字能力范围内。图形（`effect`）不受这条限制：它不进文字缓存，旋转和缩放只是 canvas
变换，可以自由使用。

彩色字体（emoji、COLR/CBDT）由后端按字形原色绘制：wgpu 的彩色图集直接返回采样值，`color` 被忽略，
所以扫色、past/future 透明度对彩色字形不起作用；tiny-skia 会乘 alpha，两个后端表现不同。

canvas 文字也不能按 token 内部裁剪，所以扫色以 token 为单位：CJK 的分词本来就按字，
看起来是逐字；拉丁按词，整个词的底色一起过渡。要真正的字形渐变只能自己渲染字形纹理，
不在 v1 范围内。

### 7.5 为什么不用 widget 树

- 没有通用的 widget 透明度属性，只有 `image` / `svg` 提供 `opacity()`。
- `Float` 的变换只在 overlay 路径生效（`scale > 1.0` 或有 `translate` 时）。overlay 绘制在普通内容之上，
  是否会压住工具栏需要实测，这里只是推断。
- `Row::wrap()` 提供了 widget 级换行，但 token 是在 canvas 里绘制的，换行仍须自己算。
  换行不是否决 widget 树的理由，否决理由是上面两条和文字缓存的约束。

### 7.6 着色器

背景层已经使用 `shader` widget（见 6.4）。它随默认的 `wgpu` 特性可用，提供
`Program` / `Primitive` / `Pipeline`，WGSL 可以编进二进制。但自定义 primitive 只在 wgpu 渲染器下绘制：
`iced_renderer` 的 fallback 在 tiny-skia 下调用 `draw_primitive` 只记录一条警告、不绘制。默认顺序是
wgpu 优先、tiny-skia 兜底，所以 shader 路径必须有静态回退。背景层已经采用这条路径，边界如下：

1. 着色器采样不到已绘制的文字或其他层（iced 没有离屏图层纹理接口），"歌词发光/扭曲"做不了。
2. 加载的是 Shadertoy 风格的 GLSL，不是任意 WGSL；管线、bind group 和顶点缓冲由 `stage/shader.rs`
   固定提供，场景只给文件路径。
3. 外部文件仍带来版本漂移、运行时编译失败和驱动差异；处理方式是加载时编译 + 失败回退。
4. 透明是逐像素的：image pass 以 `LoadOp::Load` + `ALPHA_BLENDING` 画进主 surface，
   `mainImage` 写 alpha 就会和下层合成。着色器背景的场景底盘只画窗口色调、不画封面，
   所以 alpha 透出的是桌面；要用封面就声明 `cover` 通道自己采样。混合是 straight alpha，
   不能写预乘颜色；反馈 buffer 的 alpha 会逐帧累积到接近 1，不是半透明图层。
5. 平移画布之外的区域用 scissor 裁剪（`clip_bounds`），没有脏矩形：iced 每帧重绘整窗，
   buffer 也按窗口比例渲染（默认 50%）。省下的只有输入不变时的空转——`Entry` 记住上一次的
   `(iTime, iLevel)`，相同就跳过 A–D（反馈 pass 也不会在冻结时间上多累积一步）；
   image pass 仍要每帧画一次，因为 surface 每帧被清空。窗口尺寸变化会重建纹理并强制
   重跑一次。没有 GPU 的无头测试覆盖这条路径，只能靠实机确认。

要让着色器参与文字或层间合成，需要 iced 之上的离屏管线，不在当前范围内。

## 8. 帧循环

沿用 `drawer.is_animating` 的模式：

```rust
if state.view == View::Stage
    && (state.player.status == PlaybackStatus::Playing || !state.stage.has_position())
{
    subscriptions.push(iced::window::frames().map(|_| Message::Stage(StageMessage::Frame)));
}
```

- 播放中且舞台可见时逐帧订阅。扫色本身随位置移动，所以即使弹簧静止也需要重绘；
  "静止就停"在这里不适用。
- 暂停时不订阅，弹簧冻结，画面停在最后位置。`!has_position()` 只为了让暂停状态下
  打开页面时跑一帧，把 daemon 位置记下来。
- `Frame` 消息只做两件事：推进舞台时钟与弹簧、触发重绘。不做 IPC。
- 效果时钟（`iTime`、orb 相位）只随播放前进。歌词重新同步（没有歌词的曲目每 500 ms 会重拉一次）
  不会清零它，否则时间驱动的 shader 会变成半秒循环。切歌也不清零：新曲目接着用同一个时钟。

## 9. 性能预算与测量

- 目标：1080p、四层、单行最多 48 个可见 token 时，单帧 CPU 不超过 4 ms。
- 先测再优化：M3 完成后用 release 构建加临时计时测试（完成后移除，做法与
  `docs/perf-audit-2026-12.md` 一致），分别记录布局、测量、四层合成的耗时。
- 文字只动颜色、透明度和位置；字号固定，避免每帧重新排版。
- 热路径不分配：token 布局缓冲放在 canvas `State` 里复用；`draw` 内不 `collect`。
- 若超预算，先减层或合并氛围层，再减可见 token；不通过降帧率掩盖。

## 10. 模块划分

| 位置 | 内容 |
|---|---|
| `crates/v1vid-core/src/lyrics/tokens.rs` | 切分、权重、时序推导 |
| `crates/v1vid-ui/src/stage/mod.rs` | `StageState`：场景 + 时间线，叶子边界 |
| `crates/v1vid-ui/src/stage/animate.rs` | `enter`/`exit` 的 away 语义与动画器 |
| `crates/v1vid-ui/src/stage/scene.rs` | 场景类型与 serde（即文件 schema） |
| `crates/v1vid-ui/src/stage/scene_edit.rs` | 场景的类型化修改：加载 `Scene`、改字段、sanitize + validate 后整体写回；删 pass/场景、加 Common/Buffer、改通道、背景 dim/zoom/rgba、叠加层的视差/锚点/颜色/预设、按场景名建着色器目录 |
| `crates/v1vid-ui/src/stage/shader.rs` | Shadertoy GLSL → WGSL、通道/多 pass/反馈、校验与错误定位 |
| `crates/v1vid-ui/src/stage/glsl_fix.rs` | naga 前端不支持的 sampler 写法重写 |
| `crates/v1vid-ui/src/stage/spring.rs` | 弹簧、补间、缓动 |
| `crates/v1vid-ui/src/stage/timeline.rs` | 位置 → 行 / token / 进度 |
| `crates/v1vid-ui/src/stage/render.rs` | 锚点、token 换行、canvas 程序 |
| `crates/v1vid-ui/src/app/view/stage.rs` | 页面装配、场景面板与入口 |
| `crates/v1vid-ui/src/app/services/stage.rs` | 帧步进、响度采样、场景列表与应用/重载 |
| `crates/v1vid-ui/src/app/shader_edit.rs` | 着色器工作台状态：草稿、编译（带 Common）、应用、增删 pass、通道绑定、滚动与行号定位 |
| `crates/v1vid-ui/src/app/view/shader_edit.rs` | 工作台浮层：pass 标签（`+` / `×`）、编辑器、行号、通道下拉 |

设计约束：`stage` 模块不引用 `App`，只接收调用方传入的参数，并依赖 `v1vid_core::lyrics` 与 iced 类型。
这样 `App` 与 `lyrics` 进程都能使用它。该约束在 M3 落地时用模块可见性检查。

## 11. 里程碑

每个里程碑一个提交，可单独回退；每个都跑 `fmt` / `clippy` / 测试。

### M1 core 分词与时序

- 普通 LRC：token 单调、覆盖整行、无空 token；总和等于行时长。
- 增强 LRC：已有词原样保留；首个词标签之前的文本补一个派生 token。
- 中英混排、标点、最后一行兜底各有测试。
- 移动 `lyrics.rs` 到 `lyrics/mod.rs` 为纯移动，测试数不变。

### M2 动画运行时

- 弹簧静止判定、过冲随阻尼单调下降、子步与帧率无关（不同 `dt` 序列结果一致）。
- 补间端点精确，缓动函数有界。

### M3 静态页面

- `View::Stage` 可见：模糊封面 + 歌词层；空的氛围/前景层跳过。
- 当前行按 token 进度扫色（CJK 逐字、拉丁逐词），断行与居中由 canvas 自己算。
- 不做入场动画；测量实际合成层数的单帧耗时，记录在本文档。

### M4 演出动画

- 行入场（从下方淡入）、相机滚动、当前 token 纵向抬升（无缩放）。
- 出场动画已定义但单行阶段不绘制，等多行布局。
- 按 `Scene.line_advance` 差速位移：背景层按 `Scene.background_parallax`，歌词层固定 1.0。
  **未完成**：原定的「`parallax = 0` 的层切行位移为 0」断言没有写；v1 不绘制其他层，断言没有对象（见 6.3）。
- 暂停冻结、seek 归零并落到目标值。
- 帧订阅：播放中且舞台可见时订阅，与第 8 节一致。原定的「全部层静止后停止」已废弃：扫色随位置移动，
  静止时仍需重绘。

### M5 场景文件

- `ui.json.stage_scene` 指向 JSON。相对路径按数据目录解析（`ui.json` 旁边），
  绝对路径原样使用。
- 加载失败：stderr 记录路径与 serde 错误，回退内置默认场景，并在演出页顶部显示原因。
- 未知字段报错（`deny_unknown_fields`），缺省字段用默认值；数值在加载时 `sanitize`。
- 场景与 `ui.json` 的读写都走现有配置路径，不新增文件位置。

### M6-1 场景选择器

- 演出页右上角「场景」按钮打开检视面板，再点「收起场景」关闭。面板叠在页面上，不占
  导航栏，也不停止播放和滚动——视差和入场动画只有在滚动时才看得出来。
- 面板列出数据目录 `scenes/` 下的 `.json`，按文件名排序；目录和大小写扩展名不同时
  按扩展名忽略大小写。当前场景若在目录之外也会追加进列表，保证仍可重新加载。
- 选中即应用：重新读取场景、重建动画与图片、重新编译背景着色器，并把路径写回
  `ui.json.stage_scene`（在数据目录内时存相对路径）。不需要重启窗口。
- 解析或校验失败**不应用**：舞台继续画原来的场景，错误显示在面板里。着色器编译失败
  则应用场景但清空着色器，错误同样留在面板。改完文件点「重新加载」。
- 面板顶部的输入框 + 「新建」创建场景：写入 `scenes/<名字>.json`，内容是默认场景（frost 背景、
  token 层），然后立刻切换过去。名字末尾的 `.json` 会被去掉；空名字、带路径分隔符的名字、已存在的
  文件都会被拒绝，原因显示在面板里。
- 「叠加层」编辑器列出每层和其中的元素，下拉修改后立即写回场景 JSON 并重载。写回走
  `stage/scene_edit.rs` 的类型化路径：先 `Scene::load`，改字段，再 sanitize + validate 后整体写回；
  第一次编辑后文件会展开为完整类型格式，加载时被钳制的值也会写回。无法加载的场景不会被改写。
- 每层末尾有「添加」行：文字 / 词行 / 效果直接追加一个类型默认元素，图片先展开路径输入框
  （相对数据目录或绝对路径）；列表末尾的「＋ 添加层」追加一个 `Layer::default` 到最上面（视差 0）。
  删除元素仍是两次点击。
- 面板编辑可撤销（最多 32 步，按钮在底部）。编辑前比对上次成功加载的文件文本，外部修改未重新加载时
  拒绝编辑；撤销前也要求文件仍等于编辑后的文本，避免覆盖外部修改。切换场景或「重新加载」会清空撤销
  记录；着色器工作台的 pass/通道编辑不进入撤销栈。
- 面板的说明文字覆盖了不能被下拉编辑的部分：锚点行与元素下方输入说明 `dx`/`dy` 以像素为单位；
  视差下拉把 0/1/负值显示成「静止/同速/反向」，上方另有一行语义说明；每个元素行下面只读显示字重、
  间距、三档 alpha（已/当前/未来）和入/出/抬升动画（弹簧显示刚度/阻尼，补间显示毫秒），
  非 `none` 的 `exit` 标为「未绘制」。
- 数值输入覆盖行距、`dx`/`dy`、文字/词行字号、图片/效果透明度、效果半径；输入后回车应用，越界值
  由写回时的 sanitize 钳制。解析失败保留输入并显示错误，成功写回后重载场景。
- 背景区块按类型给控件：`frost` / `cover` 的压暗（封面还有缩放）是滑块，`color` 是 R/G/B/A 滑块，
  `shader` 只提示去工作台。拖动时用 `BackgroundDraft` 预览背景，松开后才写回场景；值没变不会重写。
  背景类型切换仍在 JSON 里。层行显示「层 N」、底/顶、派生用途（歌词 / 元素 / 空）和元素数。
  背景视差与各层视差（0 / 0.12 / 0.15 / 0.25 / 0.35 / 0.5 / 1.0，手写的其它值保留原样；
  背景视差写顶层 `background_parallax`）；
  元素的位置（左/居中/右、顶/居中/底）；颜色（强调/文字/柔和，自定义 RGBA 显示为色值）；
  效果预设；以及每个元素右侧的 `×`（两次点击删除元素）。行距、偏移、字号、透明度和效果半径已可直接
  输入；其余数字字段（字重、间距、动画参数、效果刻度等）仍在 JSON 里改。
- 「刷新列表」用于新增或删除场景文件后不重开面板。
- 非当前场景的行右侧有垃圾桶：第一次点变成「确认删除」，第二次删除 `.json`。当前场景没有删除按钮；
  着色器文件不随场景删除，要删 pass 用工作台的「删除 pass」。
- 除了新建、删除、选文件和叠加层下拉，面板不改其他参数；其余参数仍在场景 JSON 里。

### 执行记录

基线：core 181 通过 + 2 ignored，UI 58 通过。
当前（2026-12-03）：core 199 通过 + 2 ignored；UI 193 通过；无头集成测试 23。

| 里程碑 | 提交 | 结果 |
|---|---|---|
| M1 分词与时序 | `6e569a1`（移动）、`00fa720`（实现） | core 194 通过 |
| M2 动画运行时 | `c4c8686` | UI 69 通过 |
| M3 静态页面 | `0ff770c` | UI 88 通过 |
| M4 演出动画 | `bd734df`、`82a480c` | UI 98 通过 |
| M5 场景文件 | `04dfb8b` | UI 106 通过 |
| 无头快照测试 | `d9891ba` | UI 106 + 1 个集成测试 |
| 补齐渲染（颜色/差速/zoom/校验） | `e62d4a1` | UI 118 + 2 个集成测试 |
| 补齐 `text` / `image` / 逐行颜色 | `865325e` | UI 125 + 3 个集成测试 |
| 内置 `effect` / `orb` | `3494f96` | UI 126 + 4 个集成测试 |
| Shadertoy 背景 + 通道 + 兼容性语料 | `83246e7`、`101721c` | 24 / 26 语料通过 |
| sampler AST 重写 | `3b30566` | 26 / 26 语料通过 |
| 链式特化 | `86c088b` | 27 / 27 语料通过 |
| 响度响应 | 本轮 | UI 126 + 5 个集成测试 |
| M6-1 场景选择器 | `4ccc65a` | UI 139 + 12 个集成测试 |
| buffer 输入复用 | `c9008d0` | 无 GPU 测试，实机确认 |
| 着色器校验（逐 pass + 行号 + 通道/封面警告） | `9b8d426`、`43254a2`、`6f70389` | UI 146 + 17 个集成测试 |
| 着色器工作台（pass 标签 + 编辑 + 编译/应用） | `5ae6a00` | UI 151 + 17 个集成测试 |
| `mat2(vec4)` 改写 + 校验错误定位 | `0b8fe46` | 28 / 28 语料，UI 152 |
| 离屏 pass 分辨率缩放 | `4f35e5f` | UI 153 |
| 编辑器行号槽 | `1ccfcab` | UI 154 |
| 效果时钟不被歌词重同步清零 | `bf0e92e` | UI 155 |
| 内建函数兼容层（`modf`/`frexp`/`matrixCompMult` 等） | 本轮 | 29 / 29 语料 |
| `textureLod` 经 `sampler2D` 参数（含实机渲染） | 本轮 | 30 / 30 语料，无头 18 |
| 内建函数参数错误的提示 | 本轮 | UI 156 |
| 3D 值噪声语料 | 本轮 | 31 / 31 语料 |
| 语义渲染断言 + glslang oracle | 本轮 | 无头 20，oracle 29 一致 |
| 场景错误定位到字段、通道下拉、pass/场景删除、`+`、Common、新建场景、叠加层下拉、Image 比例/自动 DRS | 本轮 | UI 193，无头 23 |
| DSL 缺陷修复：校验场景、`TextBind`/`TokensBind`、背景视差迁移、默认值收敛、类型化写回 | 本轮 | UI 205，无头 23；详见 `docs/scene-dsl-review.md` |
| 整窗截图脚本 | `79fea93`、`60fa008` | `scripts/stage-shot.sh` |
| M6 | — | M6-0 / M6-1 完成，其余未开始 |

M3 的实测尚未做：页面已经能渲染，但单帧耗时需要在有显示环境的机器上跑 release
构建后再填。空层跳过意味着当前只有两个绘制层，M4 加氛围层后要重新测。

### M6 应用内编辑器

到这一步，最初的"从界面上定义 DSL"才真正成立；前五步不依赖它。

- **M6-0 着色器工作台**（已实现）：每个 pass 一个标签页、代码编辑、行号槽、编译/应用/还原、
  只读通道条、`ui.json.shader_scale` 的 25/50/75/100% 切换。
- **M6-1 场景选择器**（已实现，见上）：换文件、热重载、错误内联，取代手改 `ui.json`。
- **M6-2 图层与元素**：图层列表、视差滑条、选中图层时其余层压暗、在画布上直接拖动
  文字/图片元素并写回场景文件（草稿 + 撤销）。
- **M6-3 背景**：着色器文件、`iChannel0..3` 来源与采样方式、缓冲编辑，编译错误内联。

形态已定：编辑态覆盖在演出页上，不做独立选项卡。演出的产物是整窗构图，切到别的
页面就看不见正在调的东西；均衡页能独立成页，是因为它的产物就是那张曲线。

## 12. 风险

| 风险 | 影响 | 处理 |
|---|---|---|
| 四层合成开销 | 帧时间超预算 | 层数上限 4；先合并氛围层；M3 实测后定 |
| 每帧 token 布局 | 帧时间超预算 | 只在换行/字号变化时重排；缓冲复用 |
| 场景文件兼容性 | 旧文件失效 | 所有字段有默认值；未知字段报错；回退默认场景 |
| 长句按宽度均分 | 慢歌显得拖沓 | 标点停顿权重**未实现**，目前只按显示宽度均分；实测后再调 |
| 全屏 60 fps 占用 | 影响整机响应 | 帧订阅可停；不做常驻动画 |
| 全屏 shader 在集显上跑不动 | 掉帧、界面发卡 | 离屏 pass 默认 50%（可降到 25%），Image 仍全分辨率；输入未变时跳过 A–D |

## 13. 开放问题

- 普通 LRC 的时序权重：纯字宽均分在慢歌长句上是否足够，还是按标点/换气加停顿？
- 前景层是否值得独立：暗角、进度、翻译行能不能并进歌词层？
- 场景文件 v1 就外置，是否现在就要承担 schema 版本与迁移？
- 翻译行与原文行是否同屏；如果同屏，是第二个 `Text` 节点还是 `Tokens` 的附属行？
- 工具栏在 980 px 以上现在最多有 6 个 tab（加了「演出」），窄窗口是否会挤掉状态文字，
  需要在实际窗口里确认。

## 14. 无头测试

`crates/v1vid-ui/tests/stage_headless.rs` 用 `iced_test`（仅 dev-dependency）跑无头
widget 模拟，不需要 Wayland、X11 或合成器：

- 测试构建和页面相同的 canvas 树（`BackdropProgram` + `StageProgram`），给定歌词与
  位置，调用 `Simulator::snapshot`，由软件渲染出 RGBA。
- 快照写到 `/tmp/v1vid-stage-<pid>/`，测试会打印路径，随时可以打开检查。
- 断言保持粗粒度：两个位置生成的像素必须不同，且进入歌词后强调色像素显著增加。
  不做逐像素黄金图——canvas 文字不在 widget 树里，字体 shaping 也随机器变化。

- 兼容性语料额外做一层 WGSL 回读：`compile` 的结果交给 naga 的 WGSL 前端再解析、校验。
  GLSL 前端可能输出「IR 合法、文本非法」的 WGSL（`out` 参数取分量地址就真实发生过一次），
  这一层不需要 GPU，普通的 `cargo test` 就能拦住。
- 4 个 shader 测试走真实的 wgpu 管线渲染并读回像素，覆盖通道绑定、buffer 反馈、Image 合成和
  `textureLod` 经 sampler 参数。
- 语义测试把计算结果编码成颜色再断言中心像素：`mat2(vec4)` 的列主序，以及预置函数的
  `modf` / `frexp` / `matrixCompMult` / `outerProduct` 返回值。编译通过但算错时这些会失败。
- `tests/shadertoy_oracle.rs` 是**手动**的差分判据：用 `glslangValidator`（ES 300 包装）编同一批
  语料，分类为「一致 / naga 缺口 / 我们更宽松」。默认 `#[ignore]`：

  ```bash
  cargo test -p v1vid-ui --test shadertoy_oracle -- --ignored --nocapture
  ```

  当前：29 一致、0 个 naga 缺口、2 个有意的宽松：`sampler2D` 局部拷贝（严格 GLSL 认为非法，
  我们的改写器接受）；以及预置的 `frexp` / `texture2D`（ES 3.0 没有这两个名字，glslang 会拒绝，
  我们为了让桌面写法能跑而补上）。

覆盖不到的部分：整窗布局（tab 是否挤掉状态文字）、exwlshell 的 layer surface、
真实帧率、shader 的视觉正确性（只验证「非全黑」，不做逐像素对照）。这些用 `scripts/stage-shot.sh` 补：

```bash
scripts/stage-shot.sh                 # 私有 sway headless，2/5/9 秒各截一张
scripts/stage-shot.sh --attach        # 直接截当前 WAYLAND_DISPLAY
scripts/stage-shot.sh --play song.flac --seconds 3,8
```

- 默认用 sway 的 headless 后端起一个私有合成器，以 `V1VID_VIEW=stage` 启动 UI，
  用 grim 截图；`--attach` 跳过合成器，截当前会话。
- `V1VID_VIEW` 是只读环境变量，用来固定启动页，不改 `ui.json`。
- 截图写到 `target/stage-shots/stage-N.png`；daemon 是共享的，曲目就是正在播放的那首。
- 需要 sway / swaymsg / grim 和可用的 Vulkan。脚本不进 CI，属于手动烟测。

## 15. 决策记录

- **场景 DSL，而非通用 UI DSL**：`Element<'a, Message>` 绑定单一消息类型，widget
  不可序列化；通用布局 DSL 会退化成第二套 UI 框架。schema 定义三类节点，v1 只绘制 `tokens`（见 6.3）。
- **整页分层合成**：背景、氛围、歌词、前景各占一层，动画参数独立，层间不采样。
  这既是 iced 文字绘制顺序的要求，也是背景与歌词需要不同节奏的要求。
- **差速比例在场景里**：`Scene.line_advance`、`Scene.background_parallax` 与
  `Layer.parallax` 都是场景字段，不硬编码。舞台每帧算一次 `camera_dy`，各层只做乘法，
  保持层间独立。
- **不做缩放与旋转**：字号进入文字缓存键，缩放等于每帧重新排版；旋转时字形轮廓转为路径填充，
  不走缓存。演出只使用扫色、位移和透明度。
- **背景着色器用 Shadertoy GLSL，不是任意 WGSL**：只允许 `mainImage` + 固定的一组 uniform，
  管线与绑定由 Rust 提供，DSL 不会退化成 wgpu 配置；加载时编译，失败回退。
- **页面，而非新进程**：`lyrics` 进程已经存在，等 `stage` 模块稳定后可直接复用；
  先做进程会引入 IPC 与状态同步成本。复用时需决定 surface 形态（Overlay 条带或全屏 Background）。
- **不做词典分词**：依赖大、收益低；按字扫色是卡拉 OK 的常规做法。
- **空格跟随原文**：分词记录每个 token 前是否有空白（`space_before`），渲染只在有空白处加
  `TokenLayout.space`（字号比例）。中文逐字紧贴，英文单词之间保留空格。
- **封面开关只有一个入口**：`App::frost_handle` 同时供封面层和演出页读取，设置里关掉模糊，
  所有页面一起变成纯色底。
- **动态图形用 canvas，不上 shader**：`effect` 的 `orb` 用路径画硬边圆、刻度、圆盘，柔光外圈用多重
  描边近似，旋转与呼吸由播放时钟驱动，外圈随 `player.level` 张开。背景着色器（6.4）能做全屏的
  噪声与泛光，但它采样不到这一层，所以圆的真泛光仍然做不到。
- **响度来自音频回调**：`Shared` 之外只多一个原子变量，回调里取峰值；`player.level` 只读它，不进
  `PlayerState`，也不参与 500 ms 的状态轮询。舞台可见且播放时，UI 每 40 ms 取样一次。
- **`text` 与 `image` 也画**：每个元素一个 canvas，按所在层差速；`text` 只支持 `line` / `token`
  绑定（翻译与进度没有数据源），`image` 在场景装载时读一次尺寸与句柄，缺文件跳过。
- **颜色：基色 + 三态可选色**：`tokens.font.color` 是未来 token 的基色，扫色从它混合到 accent；
  `style.past_color/active_color/future_color` 可以逐状态覆盖。彩色字体（COLR/CBDT）由渲染器直接
  画原色，wgpu 的着色器会忽略我们传的颜色，所以扫色与淡入对彩色字形不生效，这一点写进第 7.4 节。
- **背景层不画窗口底色**：窗口本身已用主题底色（0.72 透明度）清屏一次。背景层只画两样东西——
  场景纯色（替换窗口底色），或封面图 + 压暗（`dim`）。曾经背景层也填了一遍同样的底色，两层叠加成 0.92，
  壁纸只剩 8%，演出页看起来就是一片深色。歌词层不画背景。
- **字体热更新，只有一个来源**：所有文字控件构建时读 `typography::ui_font()`，
  设置页切换时由 `set_ui_font` 唯一写入；舞台测量缓存键含字体，EQ 曲线缓存在切换时清空。
  场景 JSON 不含字体家族。主窗口与 `lyrics` 悬浮窗各自的进程内只有这一个值，悬浮窗在轮询时同步。
  不用 iced 的渲染器默认字体（运行期不可改）。
- **JSON 而非 RON/TOML**：`serde_json` 已是依赖；手写体验差一些，但类型与格式解耦，
  以后换格式只改加载器。
- **不做表达式语言**：绑定枚举 + Rust 侧扩展足够覆盖演出需求，求值器会持续长大。
