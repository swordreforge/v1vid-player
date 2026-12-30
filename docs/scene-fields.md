# 场景字段参考（scene schema）

- 日期：2026-12-03
- 代码来源：`crates/v1vid-ui/src/stage/scene.rs`（类型即 schema）
- 适用范围：`ui.json.stage_scene` 指向的 JSON，以及 `docs/lyrics-stage.md` 描述的场景 DSL
- 配套文档：设计意图、渲染约束和里程碑见 `docs/lyrics-stage.md`；缺陷跟踪见
  `docs/scene-dsl-review.md`

本文是字段的单一来源：类型、默认值、钳制范围和是否生效。代码里的 `Default` 与
`sanitize` 是最终判据；文档与代码不一致时以代码为准，并请修本文。

## 0. 通用规则

- 文件位于数据目录（`~/.local/share/v1vid/`）下，`ui.json.stage_scene` 存相对路径；相对路径
  按数据目录解析，绝对路径原样使用。
- 所有字段都有默认值；旧文件缺字段仍能加载。未知字段报错（`deny_unknown_fields`）。
- 加载时先 `sanitize` 再 `validate`；`sanitize` 把越界/非有限数钳到范围（非有限数用默认值），
  `validate` 只拒绝渲染器根本无法兑现的组合。
- 字符串路径（图片、着色器、Common、Buffer）都相对数据目录解析，也可以写绝对路径。
- 类型化写回（场景面板）会写完整字段；手写的紧凑文件在第一次面板编辑后会展开。

## 1. `Scene`

| 字段 | 类型 | 默认 | 范围 / 说明 | 生效 |
|---|---|---|---|---|
| `version` | `u32` | `1` | 目前只支持 1；缺字段按 1，读到更高版本直接拒绝 | — |
| `background` | `Background` | `{ "kind": "frost", "dim": 0.45 }` | 见第 2 节 | 是 |
| `line_advance` | `f32` | `120` | 钳 `0..=400`；每行推进的像素，相机位移 = 行号 × 该值 | 是 |
| `background_parallax` | `f32` | `0.15` | 钳 `-2..=2`；背景层跟随相机的比例。旧文件没有该字段时取 `layers[0].parallax`，再没有层则 0.15 | 是 |
| `layers` | `Vec<Layer>` | 4 层，见下 | 从下到上；层数没有硬上限，超过 4 层时「校验场景」警告 | 是 |

默认 `layers`：

| 索引 | `parallax` | 内容 |
|---|---|---|
| 0 | 0.15 | 空（历史占位；背景视差已移到 `background_parallax`） |
| 1 | 0.35 | 空 |
| 2 | 1.0 | 一个 `tokens` 元素（默认词行） |
| 3 | 0.0 | 空 |

## 2. `Background`

`kind` 是枚举标签，四种取值：

### 2.1 `frost`

```json
{ "kind": "frost", "dim": 0.45 }
```

| 字段 | 类型 | 默认 | 范围 | 说明 |
|---|---|---|---|---|
| `dim` | `f32` | `0.45` | `0..=1` | 模糊封面 + 压暗；没有封面时只留窗口底色 |

### 2.2 `cover`

```json
{ "kind": "cover", "zoom": 1.0, "dim": 0.45 }
```

| 字段 | 类型 | 默认 | 范围 | 说明 |
|---|---|---|---|---|
| `zoom` | `f32` | `1.0` | `0.25..=4` | 以中心为原点缩放封面 |
| `dim` | `f32` | `0.45` | `0..=1` | 压暗封面 |

### 2.3 `color`

```json
{ "kind": "color", "rgba": [0.0, 0.0, 0.0, 1.0] }
```

| 字段 | 类型 | 默认 | 范围 | 说明 |
|---|---|---|---|---|
| `rgba` | `[f32; 4]` | `[0, 0, 0, 1]` | 每通道 `0..=1` | 背景层填充色，替换窗口底色 |

### 2.4 `shader`

```json
{
  "kind": "shader",
  "source": "shaders/aurora.glsl",
  "channels": [{ "builtin": "noise" }],
  "buffers": { "a": { "source": "shaders/a.glsl", "channels": [] } },
  "common": "shaders/common.glsl"
}
```

| 字段 | 类型 | 默认 | 说明 |
|---|---|---|---|
| `source` | `String` | 必填 | 非空；Image pass 的 Shadertoy 风格 GLSL |
| `channels` | `Vec<ShaderChannel>` | `[]` | 最多 4 个，映射到 `iChannel0..3`；空列表保持旧行为：通道 0 是封面 |
| `buffers` | `ShaderBuffers` | 全 `null` | `a`–`d`，每项是路径字符串或一个 pass |
| `common` | `Option<String>` | `null` | 前置到每个 pass 的共享 GLSL，不写 `mainImage` |

Shader 通道 `ShaderChannel`：

| 字段 | 类型 | 默认 | 说明 |
|---|---|---|---|
| `source` | `Option<String>` | `null` | 图片文件，相对数据目录 |
| `builtin` | `Option<ChannelBuiltin>` | `null` | `noise` / `cover` / `buffer_a`–`buffer_d` |
| `wrap` | `ChannelWrap` | `repeat` | `repeat` / `clamp` |
| `filter` | `ChannelFilter` | `linear` | `linear` / `nearest` |
| `depth` | `u32` | `1` | 切片数。`1` 是普通 2D 图；大于 1 时该通道是体积纹理，`texture(iChannelN, vec3)` 采样，见下 |

- 一个通道不能同时写 `source` 和 `builtin`；两者都不写等于未绑定（1×1 占位纹理）。
- 每个 pass 最多 4 个通道。
- `builtin` 引用未定义的 buffer 会被 `validate` 拒绝。
- `buffer_a`–`buffer_d` 采样的是对应 pass 的上一帧结果。
- `depth > 1` 只能用 `source`：内置纹理和 buffer 目标都是 2D，写了会在 `validate` 报错。
- 体积图是一张竖排图集：从上到下 `depth` 片，每片高 `height / depth`，不能整除时「校验场景」报错。
  第 0 片是图集最上面那片，`w = 0` 从它开始；`v = 0` 仍是每片的底边。`iChannelResolution.z` 是片数。

`ShaderBuffers` / `ShaderPass`：

| 字段 | 类型 | 默认 | 说明 |
|---|---|---|---|
| `a`–`d` | `Option<ShaderBuffer>` | `null` | 顺序渲染 A → B → C → D → Image |
| buffer 的简写 | `String` | — | 等价于 `{ "source": "...", "channels": [] }` |
| pass 的 `source` | `String` | 通常必填 | GLSL 文件；空路径不会被 `validate` 拒绝，运行时会读取失败 |
| pass 的 `channels` | `Vec<ShaderChannel>` | `[]` | 规则同 Image |
| pass 的 `depth` | `u32` | `1` | 大于 1 时该 buffer 是体积目标：每片渲染一次，`iSlice` 是当前片；采样它的通道自动按 3D 读 |

- 自采样（buffer 采样自己）进入反馈模式；渲染前复制上一帧到 scratch。
- 不自采样的 buffer 每帧以透明清空；采样后面的 buffer 读到的是它上一帧的内容。
- Buffer 的 `iResolution` / `iChannelResolution` 是 buffer 自己的尺寸；Image 是窗口尺寸。
- 体积 buffer（`depth > 1`）每片一次 draw，`iSlice` 从 0 到 `depth - 1`；采样它的通道用
  `texture(iChannelN, vec3)`，`iChannelResolution.z` 是片数。通道自己写的 `depth` 必须等于
  buffer 的片数（不写则跟随 buffer）。每帧重跑整个体积，片数越多越贵。
- `shader_scale` / `image_scale` / `auto_scale` 属于 `ui.json`，不是场景字段。

## 3. `Layer`

| 字段 | 类型 | 默认 | 范围 | 说明 |
|---|---|---|---|---|
| `parallax` | `f32` | `0.0` | 钳 `-2..=2` | 该层元素跟随相机的比例；0 静止，1 与歌词同速，负值反向 |
| `elements` | `Vec<Element>` | `[]` | — | 该层的元素，按写入顺序绘制 |

`parallax` 只影响该层自己的元素，不再影响背景（D6 之前它取第 0 层作为背景视差）。

## 4. 元素

`Element` 的 `kind`：`text` / `tokens` / `image` / `effect`。四类都已实现。

### 4.1 公共子结构

`Anchor`：

| 字段 | 类型 | 默认 | 范围 | 说明 |
|---|---|---|---|---|
| `h` | `Horizontal` | `center` | `left` / `center` / `right` | 水平锚点 |
| `v` | `Vertical` | `center` | `top` / `center` / `bottom` | 垂直锚点 |
| `dx` | `f32` | `0` | 钳 `-4000..=4000` | 像素偏移 |
| `dy` | `f32` | `0` | 钳 `-4000..=4000` | 像素偏移 |

`FontSpec`：

| 字段 | 类型 | 默认 | 范围 | 说明 |
|---|---|---|---|---|
| `size` | `f32` | `34` | 钳 `8..=200` | 字号（像素）；缩放会打断文字缓存，所以动画不改字号 |
| `weight` | `u16` | `500` | 钳 `100..=900` | CSS 风格字重 |
| `color` | `ColorSpec` | `text` | 命名色或 RGBA | 基色；`tokens` 的默认基色在元素里覆盖为 `muted` |

`ColorSpec`：`accent` / `text`（默认）/ `muted` / `{ "rgba": [r, g, b, a] }`。

**颜色的两种写法。** `ColorSpec` 用于元素、字体和 token 样式，可以写命名色或 `{"rgba": [...]}`；
`Background::Color` 的 `rgba` 是裸数组 `[r, g, b, a]`，没有调色板语义，不能写 `"accent"`。
两者都是 0–1 的 f32，加载/写回时按通道钳制。

`TokenLayout`：

| 字段 | 类型 | 默认 | 范围 | 说明 |
|---|---|---|---|---|
| `space` | `f32` | `0.28` | 钳 `0..=1` | 原文空格宽度，按字号比例；只有 `space_before` 为真的 token 前才加 |
| `max_width` | `f32` | `0.78` | 钳 `0.1..=1` | 一行可用宽度，舞台宽度的比例 |
| `wrap` | `bool` | `true` | — | 是否换行 |

`TokenStyle`：

| 字段 | 类型 | 默认 | 范围 | 说明 |
|---|---|---|---|---|
| `past` | `f32` | `1.0` | 钳 `0..=1` | 已唱 token 的 alpha |
| `active` | `f32` | `1.0` | 钳 `0..=1` | 当前 token 的 alpha |
| `future` | `f32` | `0.35` | 钳 `0..=1` | 未唱 token 的 alpha |
| `past_color` | `Option<ColorSpec>` | `null` | — | 覆盖已唱颜色；`null` 用 accent |
| `active_color` | `Option<ColorSpec>` | `null` | — | 覆盖当前颜色；`null` 用 accent |
| `future_color` | `Option<ColorSpec>` | `null` | — | 覆盖未唱颜色；`null` 用元素的 `font.color` |

`Motion`：

| `kind` | 字段 | 默认 | 说明 |
|---|---|---|---|
| `none` | — | 默认 | 直接落到目标 |
| `spring` | `stiffness` | `180`，钳 `0.1..=2000` | 刚度 |
|  | `damping` | `18`，钳 `0..=400` | 阻尼 |
|  | `mass` | `1.0`，钳 `0.05..=20` | 质量 |
|  | `from` | `Property { dy: 0, opacity: 1 }` | 元素远离时的值 |
| `tween` | `ms` | `0`，最大 `10000` | 时长（毫秒） |
|  | `ease` | `out_cubic` | `linear` / `out_cubic` / `in_out_cubic` |
|  | `to` | `Property { dy: 0, opacity: 1 }` | 离开时的目标 |

- `Property` 只有 `dy`（像素）与 `opacity`（0–1）；动画不改字号、旋转或缩放。
- `spring` / `tween` 的 `opacity` 在加载时钳 `0..=1`；`dy` 不钳。
- `exit` 目前**不绘制**；加载接受，但「校验场景」会给警告。

### 4.2 `text`

| 字段 | 类型 | 默认 | 说明 |
|---|---|---|---|
| `bind` | `TextBind` | `line` | `line`、`{ "token": { "index": N } }` 或 `translation`（当前行选中的译文）；当前行没有该索引/译文时不绘制，面板会提示 |
| `anchor` | `Anchor` | 居中 | 位置 |
| `font` | `FontSpec` | 34 / 500 / text | 字号、字重、颜色 |
| `enter` | `Motion` | `none` | 当前行进入 |
| `exit` | `Motion` | `none` | 定义但不绘制（警告） |

### 4.3 `tokens`

| 字段 | 类型 | 默认 | 说明 |
|---|---|---|---|
| `bind` | `TokensBind` | `line_tokens` | 只能是 `line_tokens` |
| `anchor` | `Anchor` | 居中 | 位置 |
| `font` | `FontSpec` | 34 / 500 / **muted** | 基色是扫色的起点 |
| `layout` | `TokenLayout` | 见上 | 空格、最大宽度、换行 |
| `style` | `TokenStyle` | 见上 | 三态 alpha / 可选颜色 |
| `enter` | `Motion` | `spring 160/24/1, from dy 18, opacity 0` | 当前行进入 |
| `exit` | `Motion` | `none` | 定义但不绘制（警告） |
| `rise` | `Motion` | `spring 420/26/1, from dy 6, opacity 1` | 当前 token 的纵向抬升 |
| `line_colors` | `Vec<ColorSpec>` | `[]` | 按 `line_index % len` 循环的基色；空则用 `font.color` |

### 4.4 `image`

| 字段 | 类型 | 默认 | 说明 |
|---|---|---|---|
| `source` | `String` | 必填 | 非空；相对数据目录或绝对路径 |
| `anchor` | `Anchor` | 居中 | 位置 |
| `opacity` | `f32` | `1.0`，钳 `0..=1` | 透明度 |

- 没有 `enter` / `exit`；图片按内在尺寸放置，缺文件时元素不绘制，并由「校验场景」报告。

### 4.5 `effect`

| 字段 | 类型 | 默认 | 范围 | 说明 |
|---|---|---|---|---|
| `preset` | `EffectPreset` | `orb` | 目前只有 `orb` | 内置图形 |
| `anchor` | `Anchor` | 居中 | — | 位置 |
| `radius` | `f32` | `220` | 钳 `8..=2000` | 基础半径（像素） |
| `opacity` | `f32` | `0.8` | 钳 `0..=1` | 透明度 |
| `color` | `ColorSpec` | `accent` | — | 主色 |
| `wobble` | `f32` | `0.12` | 钳 `0..=0.3` | 外圈柔光的起伏幅度 |
| `response` | `f32` | `0.6` | 钳 `0..=1` | 响度对外圈/亮度的影响 |
| `ticks` | `u32` | `48` | 最大 `180` | 内圈刻度数；0 不画 |
| `tick_length` | `f32` | `26` | 钳 `0..=200` | 刻度长度（像素） |
| `spin` | `f32` | `0.12` | 钳 `-2..=2` | 每秒圈数，负值反向 |
| `pulse` | `f32` | `0.04` | 钳 `0..=0.3` | 呼吸缩放 |
| `pulse_hz` | `f32` | `0.25` | 钳 `0..=2` | 呼吸频率 |
| `glow` | `f32` | `0.8` | 钳 `0..=1` | 多层描边的光晕强度 |
| `phase` | `f32` | `0` | 钳 `-TAU..=TAU` | 初始角度 |

- `effect` 用实例化 SDF shader 程序绘制（静态实例按场景 revision 持久缓冲，逐帧只更新 batch uniform；每个 `EffectProgram` 一次 instanced quad draw，解析抗锯齿，不再走 canvas 路径 tessellation/MSAA）；不需要素材，旋转/缩放只作用于图形，不受文字缓存限制。

## 5. 解析与生效状态

| 项目 | 状态 |
|---|---|
| 所有字段 | 有默认值；旧文件缺字段仍能加载 |
| 未知字段 | 反序列化报错 |
| 非法 `bind` | 反序列化报错（`TextBind` / `TokensBind`） |
| 空图片 `source` | `validate` 拒绝 |
| 图片文件缺失 / 无法解码 | 加载成功，元素不绘制；「校验场景」报告 |
| 空 shader `source`（Image pass） | `validate` 拒绝 |
| 空 Buffer pass `source` | 不拒绝加载；检查/渲染时报文件读取失败 |
| 通道同时写 `source` 和 `builtin` | `validate` 拒绝 |
| 通道引用未定义 buffer | `validate` 拒绝 |
| `exit` | 加载接受，但不绘制；「校验场景」警告 |
| 超出范围 / 非有限数值 | `sanitize` 钳到范围或回退默认值 |
| `layers[0].parallax` 影响背景 | 仅作为旧文件缺少 `background_parallax` 时的回退 |

## 6. 界面可编辑范围（2026-12-03）

| 字段 | 界面 |
|---|---|
| `line_advance` | 数值输入（回车） |
| `background_parallax` | 下拉（常用值）+ 数值输入 |
| `background` 的 `dim` / `zoom` / `rgba` | 滑块；`shader` 只提示去工作台 |
| 背景 `kind` 切换 | 「类型」下拉；选 `shader` 时在 `shaders/<场景名>/image.glsl` 用模板创建图像 pass（已有则沿用，不覆盖），立即可用 |
| `Layer.parallax` | 下拉（常用值）+ 数值输入 |
| 元素 `anchor` 的 `h` / `v` | 下拉 |
| 元素 `anchor.dx` / `dy` | 数值输入（回车） |
| `text` / `tokens` 的 `font.size` / `font.weight` | 数值输入（回车） |
| `image` / `effect` 的 `opacity` | 数值输入（回车） |
| `effect` 的 `radius` / `wobble` / `response` / `ticks` / `tick_length` / `spin` / `pulse` / `pulse_hz` / `glow` / `phase` | 数值输入（回车） |
| `tokens` 的 `layout.space` / `max_width`、`style.past/active/future` | 数值输入（回车） |
| `tokens` 的 `layout.wrap` | 开/关按钮 |
| `enter` / `exit` / `rise` 的 `stiffness` / `damping` / `mass` / `from` / `ms` / `to` | 数值输入（回车） |
| 元素颜色、`effect.preset` | 下拉 |
| 新增/删除元素、新增层 | 每层「添加」行 / 「＋ 添加层」 |
| 层顺序 | 层行 ↑/↓（从下到上的栈） |
| 元素顺序 | 元素行「顺序」↑/↓（列表顺序即绘制顺序，后面的在上层） |
| `line_colors`、动画类型/缓动、图片路径（新增后修改） | 仍需 JSON |


## 7. 迁移记录

- `background_parallax`（2026-12-03）：旧文件没有该字段时取 `layers[0].parallax`；第一次类型化写回
  会把该值物化为显式字段。新文件始终写 `background_parallax`。
- `version`（2026-12-03）：缺字段按 1；类型化写回写入 `"version": 1`；读到 2 及以上直接拒绝。
- `Bind` → `TextBind` / `TokensBind`（2026-12-03，`text` 后补 `translation`）：`tokens` 只能是 `line_tokens`，`text` 只能是
  `line` / `token` / `translation`；旧文件里的其他绑定现在在反序列化时报错。
- 场景写回自 2026-12-03 起走类型化 `Scene`：第一次编辑会把紧凑手写文件展开为完整字段。
