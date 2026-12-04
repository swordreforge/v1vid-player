# 场景 DSL 与设置界面：缺陷清单

- 日期：2026-12-03
- 基线：`894a33a`（工作区另有与本功能无关的未跟踪文件，未纳入评估）
- 范围：场景 JSON schema（`crates/v1vid-ui/src/stage/scene.rs`）、场景编辑路径（`stage/scene_edit.rs`）、
  演出页与工作台的设置界面（`app/view/stage.rs`、`app/view/shader_edit.rs`），以及 `docs/lyrics-stage.md`。
- 方法：初检只读代码与现有场景文件；修复记录中的改动已跑测试与 clippy（见文末）。行号以基线为准。
- 状态：2026-12-03 全部 D1–D24 已处理：D1–D7、D9–D10、D12–D24 为代码修复，D8 为文档明确，D11 顺带修复。修复记录见文末。

## 总体评价

| 维度 | 评级 | 说明 |
|---|---|---|
| DSL 类型与反序列化 | 良 | `deny_unknown_fields`、默认值、加载时钳值、校验拒绝不支持的组合，测试覆盖较好 |
| 合法性约束 | 中 | 部分非法或无效取值要到加载后的 `validate()` 才报；有些只在 stderr 出现 |
| 默认值一致性 | 中低 | 同一默认值在多处写字面量，同类元素默认值不一致 |
| 编辑路径 | 中低 | 两套写入方式，输出格式不统一，且无冲突检测与撤销 |
| 文档 | 中低 | 设计、计划、状态、参考混在一处，多处与代码矛盾 |
| 设置界面可描述性 | 中 | 渲染设置说明清楚；叠加层与视差几乎没有说明 |
| 设置界面可编辑性 | 中低 | 结构可编辑，数值、动画、背景参数、新增元素均不可编辑 |

## 一、DSL 类型与校验

### D1 `Bind` 接受了不能用的变体　〔中〕

- 位置：`stage/scene.rs` 的 `enum Bind`（约 851 行）与 `Scene::validate()`（约 96 行）。
- 现象：`Bind` 有 8 个变体，但 `text` 只接受 `line`/`token`，`tokens` 只接受 `line_tokens`。其余变体（`translation`、`line_progress`、`token_progress`、`token_index`、`accent`）能被 serde 解析，再由 `validate()` 拒绝。
- 影响：serde 的 "unknown variant" 报错会列出这些不能用的变体，用户会以为它们可用。`accent` 看起来像颜色，实际不是。
- 建议：按元素拆成 `TextBind` 与 `TokensBind`，让类型直接约束；删除尚未实现的变体，或在文档中标明未实现。
- 状态：**已修复**。`Bind` 拆成 `TextBind`（`line` / `token`）与 `TokensBind`（`line_tokens`），
  未实现的变体已删除；`Scene::validate()` 不再检查绑定，非法值在反序列化阶段就报错。

### D2 `exit` 被接受但从不绘制　〔中〕

- 位置：`TextElement.exit`、`TokensElement.exit`（`scene.rs`）。
- 现象：`exit` 会被解析、钳值，但渲染层从不调用（`animate.rs` 中的 `exit()` 只在测试里用到）。
- 影响：与 `Scene::validate()` 注释 "Anything accepted here is drawn" 矛盾。场景作者写了出场动画，看不到任何效果，也没有提示。
- 建议：加载时对 `exit` 给出警告，或在实现出场前拒绝非 `none` 的值。
- 状态：**已修复**。「校验场景」对每个非 `none` 的 `exit` 给出一条警告，应用场景时也会立即显示。

### D3 `Bind::Token { index }` 越界时静默不画　〔中〕

- 位置：`stage/render.rs:521`。
- 现象：`line.tokens.get(*index)` 越界时返回 `None`，文字直接不绘制，没有任何错误。
- 建议：加载时无法知道行内 token 数，因此应在渲染时记录一次警告，或在面板中提示"该元素没有可显示的内容"。
- 状态：**已修复**。「校验场景」用当前歌词每行的最大 token 数判断；元素下方的只读说明还会对照
  当前行，索引越界时显示「当前行只有 N 个 token，索引 M 不绘制」并用警示色。

### D4 图片缺失只写 stderr　〔中〕

- 位置：`stage/mod.rs:586`（`load_image`）。
- 现象：文件不存在或尺寸为零时只 `eprintln!`，元素被跳过。
- 影响：面板不显示，也不在"校验"中出现。`校验着色器` 只检查 shader，不检查图片。
- 建议：把图片缺失纳入场景校验结果，与缺失的 shader 文件一起列出。
- 状态：**已修复**。`校验场景` 与场景应用都会检查图片：文件不存在、无法解码、尺寸为零都会列为错误。

### D5 层数没有上限　〔低〕

- 位置：`Scene::validate()`。
- 现象：`lyrics-stage.md` 写"层数控制在 4 以内"，代码中没有任何检查。
- 建议：要么校验，要么把它改写成"建议"，并说明超过后的开销。
- 状态：**已修复**。不设硬上限；「校验场景」在层数超过 4 时给警告，文档也说明每层/元素都是独立
  canvas。

### D6 背景视差藏在 `layers[0]` 里　〔高〕

- 位置：`app/view/stage.rs:77`，`scene.layers.first().map_or(0.15, |layer| layer.parallax)`。
- 现象：背景层的位移取的是第 0 个图层的 `parallax`。`background` 本身是独立字段，没有自己的视差。
- 影响：用户看到的是一个没有元素的第 0 层，无法理解它在控制背景。这是 DSL 里最反直觉的耦合，也是后续编辑最容易出错的地方。
- 建议（实际采用）：做成顶层 `Scene.background_parallax`，而不是塞进四个 `Background` 变体——它是相机
  参数，和 `line_advance` 同级，放进枚举会重复四份。反序列化时如果文件没有这个字段，回退到
  `layers[0].parallax`，旧场景不漂移。
- 状态：**已修复**。渲染改用 `scene.background_parallax`；面板新增「背景视差」下拉；`layers[0]` 的
  `parallax` 现在只影响该层自己的元素。改动第 1 层之前，编辑器先把旧文件隐含的背景视差写成显式
  字段，避免「改层连带移动背景」。

### D7 默认值重复且不一致　〔中〕

- 位置：`default_dim`（约 825 行）、`Scene::default`、`Background::default`、各个 `sanitize()`。
- 现象：
  - `dim` 的 0.45 在 `default_dim`、`Scene::default`、`Background::default` 三处各写一遍。
  - 字号 34、字重 500 在 `FontSpec::default` 与 `TokensElement::default` 中各写一遍。
  - 文字默认色：`FontSpec` 是 `Text`，`TokensElement` 是 `Muted`。
  - 入场动画：`TextElement` 默认 `None`，`TokensElement` 默认弹簧。
  - `sanitize` 的回退值又重写了一遍字面量，效果元素的 220、0.12、0.04 等。
- 影响：改一个默认值要改好几处，容易漂移；同类元素的默认行为不一致，用户很难预测。
- 建议：每个默认值只定义一次（常量或 `Default` 实现），`sanitize` 的回退引用同一常量。
- 状态：**已修复**。默认值集中到常量与各类型的 `Default`：`Scene::default` 使用
  `Background::default()`，`TokensElement` 从 `FontSpec::default()` 取字号/字重，`sanitize` 的
  回退直接引用 `EffectElement` / `TokensElement` / `Motion` / `Anchor` / `ImageElement` 的默认值，
  `rgba` 按 `default_rgba()` 逐通道回退。颜色与入场动画的差异保留：词行用 `Muted` 作扫色基色并默认
  弹簧入场，文字元素默认静止，这是行为差异而不是重复字面量，代码里已注明。

### D8 颜色有两种写法　〔低〕

- 位置：`ColorSpec`（约 693 行）与 `Background::Color`。
- 现象：`ColorSpec` 用字符串（`"accent"`）表示命名色，用 `{"rgba":[...]}` 表示自定义色；`Background::Color` 直接是 `rgba` 数组字段。
- 建议：统一为一种写法，或至少在文档中并列给出两种的规则。
- 状态：**已修复（文档）**。`docs/scene-fields.md` 明确 `ColorSpec`（命名色或 RGB​A）与
  `Background::Color` 的裸 `rgba` 是两种语义，后者不能写 `"accent"`。

### D9 没有 schema 版本号　〔低〕

- 现象：目前依赖 serde 默认值兼容旧文件。但 `deny_unknown_fields` 下，任何字段重命名都会让旧文件直接加载失败。
- 建议：加一个可选的 `"version": 1`（缺省视为 1），为将来的迁移留出入口。
- 状态：**已修复**。`Scene.version` 缺省 1，类型化写回写入 1；读到 2 及以上直接拒绝并给出
  「unsupported scene version」；字段参考和示例已同步。

## 二、编辑路径

### D10 两套写入方式，输出格式不统一　〔中〕

- 位置：`stage/scene_edit.rs` 用 `serde_json::Value` 手写键名（`"anchor"`、`"font"`、`"layout"`、`"builtin"`、`"buffer_a"` 等）；`create_scene` 用类型序列化（`to_string_pretty(&Scene::default())`）。
- 现象：同一个目录下的场景文件有两种风格。`stage-trails.json` 是展开的完整形式，带有每个默认值和大量 `null`；`stage-shader.json` 是手写的紧凑形式。
- 影响：键名拼错不会在写入时发现，要等下次加载才报错；文件可读性下降。
- 建议：编辑时先反序列化为 `Scene`，修改类型值后再写回；或保留 `Value` 编辑，但加一条"写回后必须能被 `Scene` 解析"的测试。
- 状态：**已修复**。`scene_edit` 的重写、加删 pass/Common、通道、视差、元素编辑全部改为
  `edit_scene`：`Scene::load` → 闭包修改 → `write_scene` 先 `sanitized()` 再 `validate()`，最后整体
  写回；不再手写 `"anchor"`、`"font"`、`"builtin"` 等键。代价是第一次编辑后文件会展开为完整类型格式，
  加载时被钳制的值也会写回（例如 `line_advance: 9000` 变成 `400`）；无法加载的场景不会被重写。

### D11 视差写入带浮点噪声　〔低〕

- 位置：`scene_edit.rs:261`（`set_parallax`，`Value::from(f64::from(parallax))`）。
- 现象：`stage-trails.json` 中出现 `"parallax": 0.119999997317791`，下拉里明明选的是 0.12。
- 建议：按 f32 的最短表示写出，或在写入前用同一个常量表取值。
- 状态：**已修复（顺带）**。`set_parallax` 与 `set_background_parallax` 用 f32 的最短十进制写法，
  `0.12` 现在写成 `0.12`。已有文件里的长尾值要等下一次编辑才会被改写。

### D12 `ElementEdit::Bind` 与 `ElementEdit::Wrap` 是死代码　〔低〕

- 位置：`scene_edit.rs:302`、`305`。
- 现象：`edit_element` 实现了这两个分支，但 UI 从不构造它们，只有测试在用。
- 建议：要么在 UI 里提供入口，要么删除。
- 状态：**已修复**。`ElementEdit::Bind` 已随 D1 删除；`ElementEdit::Wrap` 现在接到词行的开/关按钮上，
  `edit_element` 只对 `tokens` 生效，对文字元素返回错误。

### D13 没有冲突检测，也没有撤销　〔中〕

- 现象：
  - 叠加层下拉改动直接落盘，点错了没有撤销。
  - 面板与外部编辑器同时修改同一文件时，后写入者覆盖前者，没有任何提示。
- 建议：写入前比对文件修改时间或内容哈希；叠加层编辑至少提供一步撤销，或在保存前给出确认。
- 状态：**已修复**。场景面板和着色器工作台共用一个多文件快照栈：面板写场景，工作台的代码应用写
  GLSL，增删 pass/Common 同时记录场景和文件，通道选择写场景；最多 32 步撤销/重做。任何新编辑清空
  redo；撤销/重做前逐个文件比对当前内容，外部修改或文件缺失不匹配时拒绝并提示重新加载；切换场景或
  重新加载清空两侧。未保存的工作台草稿不进入撤销栈，也没有多用户合并。

## 三、文档

### D14 `lyrics-stage.md` 内部矛盾　〔中〕

- 现象：
  - 6.1 写"v1 只绘制 tokens"，而 6.3 的生效表写 text、image、effect 也生效。
  - 6.1 写"Effect 是预留的第 4 类"，但代码中已实现。
  - 状态表的 M6 行写"其余未开始"，而同一表的"本轮"行已包含叠加层下拉和通道选择器，两处状态不一致。
  - 第 15 节写"schema 定义三类节点"，与第 6.1 节定义的四类元素（含 `effect`）不一致。
- 影响：读文档的人无法判断哪些是现状、哪些是计划。
- 建议：拆成设计文档与字段参考两份，状态表只保留一处；修正上面列出的矛盾。
- 状态：**已修复**。0 节、1 节、6.1/6.3、7.2、11（M6-1/M6-2/M6-3、执行记录）、12、14、15
  已按当前实现重写：四类元素都绘制；背景不再占 `layers[0]`；M6 状态和测试数更新；6.1/6.3 的字段
  细节移到 `docs/scene-fields.md`，不再保留第二份容易漂移的表。

### D15 知识分散在三处　〔低〕

- 现象：场景设计同时写在 `docs/lyrics-stage.md`、`AGENTS.md` 与代码注释里，三处已经有漂移。
- 建议：`AGENTS.md` 只保留入口与约束，字段细节以字段参考为准。
- 状态：**已修复**。`AGENTS.md` 的 lyrics stage 条目缩到架构与约束，并指向
  `docs/scene-fields.md`（字段）和 `docs/lyrics-stage.md`（设计）；字段细节只在参考里维护。

### D16 缺少字段参考　〔中〕

- 现象：没有字段清单（类型、默认值、取值范围、是否生效），也没有 JSON Schema 或示例文件，用户只能读 Rust 源码或猜。
- 建议：按 `scene.rs` 的类型手写一份字段参考，每个字段标注"生效 / 接受但不绘制 / 仅加载时校验"。
- 状态：**已修复**。新增 `docs/scene-fields.md`：Scene / Background / Shader / Layer / 四类元素 /
  公共子结构的类型、默认值、钳制范围、生效状态、界面覆盖和迁移记录。

## 四、设置界面

### D17 叠加层标签与坐标没有说明　〔中〕

- 位置：`app/view/stage.rs` 的 `overlay_row`（约 322 行）。
- 现象：标签只有"文字 / 词行 / 图片 / 效果"，锚点只有"左/居中/右""顶/居中/底"。`dx`、`dy` 没有入口，偏移单位也没有说明。
- 建议：标签附带简短说明；`dx`、`dy` 提供数值输入并标注单位（像素）。
- 状态：**已修复**。叠加层说明标明了行结构和 `dx`/`dy` 的像素单位；D23 的元素下方输入框现已直接
  编辑 `dx`/`dy`，不再需要手改 `anchor`。

### D18 视差没有说明　〔中〕

- 现象：视差下拉只显示 0.12、0.15 这样的数字，不说明 0 是静止、1 是随歌词、负值反向。
- 建议：下拉项附带文字说明，如"0 静止 · 1 随歌词"。
- 状态：**已修复**。下拉里 0 显示「0.00× 静止」、1 显示「1.00× 同速」、负值显示「× 反向」；
  上方另有一行说明：「0 静止 · 1 与歌词同速 · 负值反向；背景行控制底图，层行只影响该层元素」。

### D19 层没有名字，顺序不明　〔中〕

- 现象：界面只显示"层 N"，不说明顺序是从下到上，也不说明层与文档中"氛围 / 歌词 / 前景"的对应
  关系。D6 修复后第 0 层不再控制背景，但界面上仍只有编号。
- 建议：显示层序与用途说明；与 D6 一并修正。
- 状态：**已修复（派生用途）**。层行显示「层 N」、底/顶标记、派生用途（歌词 / 元素 / 空）和元素数；
  上方说明「层从下往上排列、空层不绘制」。用途是按内容推断的，没有新增可持久化的自定义层名字段。

### D20 动画与样式参数完全不可见　〔中〕

- 现象：`enter`、`rise`、`exit` 的类型与参数，字号、字重、间距、token 样式的各状态 alpha，在界面上都看不到；`exit` 无效也没有任何提示（见 D2）。
- 建议：至少在界面上显示当前动画类型，并标出无效项。
- 状态：**已修复**。元素行下只读显示字重、间距、三档 alpha（已/当前/未来）和入/出/抬升动画
  （弹簧显示刚度/阻尼，补间显示毫秒）；字号、偏移、透明度和效果半径改为输入框（D23）。非 `none`
  的 `exit` 标为「未绘制」并用警示色。

### D21 校验只覆盖 shader，不覆盖场景　〔中〕

- 现象：`校验着色器` 只检查 shader 文件。场景 JSON 的错误只在"应用"时才显示；没有"校验场景"按钮，`ctl` 也没有场景相关命令。
- 建议：增加"校验场景"，复用 `Scene::load` 并检查图片与 shader 文件是否存在，结果与着色器校验一并列出。
- 状态：**已修复**。原来的「校验着色器」改为「校验场景」，先检查场景文件、图片和无效动画，再编译
  所有 pass；纯 canvas 场景也能检查。应用场景时会自动跑不需要编译器的部分。

### D22 背景参数无法在界面中修改　〔中〕

- 现象：`frost` / `cover` 的 `dim` 与 `zoom`、`color` 的 `rgba` 都只能在 JSON 中修改；界面也无法在背景类型之间切换。
- 建议：至少为 `dim` 提供滑块，为 `color` 提供颜色选择。
- 状态：**已修复**。背景区块顶部有「类型」下拉：frost / cover / color 立即切换，frost 与 cover
  共享压暗，新 cover 的 zoom 从 1 开始；color 用默认黑。shader 先展开路径输入，确认后创建空
  channels/buffers/common 的着色器背景。切换走类型化写回，可撤销；切走 shader 不会删除文件。

### D23 数值参数整体不可编辑　〔高〕

- 现象：字号、`dx`/`dy`、半径、透明度、`line_advance`、弹簧参数、token 样式 alpha、tick 数、自转速度，界面上都不能改。
- 影响：结构可以改、参数改不了；想做一个非 shader 的新场景，必须手改 JSON。
- 建议：按优先级逐步补数值输入，先做 `line_advance`、字号、`dx`/`dy`、透明度。
- 状态：**已修复**。数值输入覆盖所有数值字段：行距、背景/层视差、偏移、字号/字重、图片/效果透明度、
  效果半径与其余参数、token 间距/最大宽度/三档 alpha、弹簧刚度/阻尼/质量与 `from`、补间的 `ms` 与
  `to`。输入后回车应用，越界值由写回时的 `sanitize` 钳制。仍非数值的项（颜色、动画类型、换行开关、
  图片路径、重排）另列。

### D24 无法在界面中新增元素或层　〔中〕

- 现象：界面只能删除元素，不能新增元素（文字、词行、图片、效果）或层，也不能调整顺序。
- 建议：新增时写入类型默认值（与 D7 的默认值统一），避免又写一遍字面量。
- 状态：**已修复**。每层末尾有「添加」按钮（文字 / 词行 / 效果 / 图片）；图片会展开一个路径输入框
  （相对数据目录或绝对路径）。层列表末尾有「＋ 添加层」，新层追加到最上面、使用 `Layer::default`
  （视差 0）。新元素直接使用类型的 `Default`，不复制字面量。层行和元素行都有 ↑/↓：层按从下到上的栈
  移动，元素按列表顺序移动（后面的在上层），首末项禁用对应按钮。新增和重排都走类型化写回，可撤销；
  删除元素仍是两次点击。

## 五、修复优先级（建议）

1. **先修"接受却不生效"的问题**：D2、D3、D4，并加"校验场景"（D21）。改动小，直接减少静默失败。
2. **再修类型约束**：D1 拆分 `Bind`，删除未实现变体。
3. **修背景视差的耦合**：D6 与 D19 一起，需要迁移旧文件。
4. **统一编辑与默认值**：D7、D10、D11。
5. **补界面可描述性与可编辑性**：D17、D18、D20、D22、D23、D24。
6. **整理文档**：D14、D15、D16，拆分并建立字段参考。

## 六、本次修复记录（2026-12-03）

| 缺陷 | 状态 | 改动 |
|---|---|---|
| D1 `Bind` 过宽 | 已修复 | 拆成 `TextBind` / `TokensBind`，删除未实现变体 |
| D2 `exit` 不绘制 | 已修复（警告） | 场景检查对非 `none` 的 `exit` 给出警告 |
| D3 token 越界 | 已修复 | 校验场景按歌词上限警告，面板按当前行提示 |
| D4 图片缺失静默 | 已修复 | 场景检查报告缺失、无法解码、零尺寸的图片 |
| D5 层数无上限 | 已修复 | 不设硬上限；超过 4 层时校验场景警告 |
| D6 背景视差耦合 | 已修复 | 顶层 `background_parallax`，旧文件回退到 `layers[0].parallax` |
| D7 默认值重复 | 已修复 | 默认值集中到常量/`Default`，`sanitize` 回退引用同一来源 |
| D10 两套写入方式 | 已修复 | `scene_edit` 统一为 `Scene` 加载、修改、校验后整体写回 |
| D8 颜色两种写法 | 已修复（文档） | 字段参考明确 ColorSpec 与 Background::Color 的语义 |
| D9 无 schema 版本 | 已修复 | `version` 缺省 1，未来版本拒绝 |
| D11 浮点噪声 | 已修复（顺带） | 视差按 f32 最短表示写出 |
| D12 死代码 | 已修复 | `ElementEdit::Bind` 已删；`Wrap` 接到词行换行开关 |
| D13 无撤销/冲突 | 已修复 | 面板 + 工作台多文件快照；32 步撤销/重做；编辑/撤销前比对文件；外部修改拒绝 |
| D14 文档矛盾 | 已修复 | 0/1/6/7/11/12/14/15 节按当前实现重写，字段细节移出 |
| D15 知识分散 | 已修复 | AGENTS 只留架构/约束，指向字段参考与设计文档 |
| D16 缺字段参考 | 已修复 | 新增 `docs/scene-fields.md` |
| D17 锚点说明 | 已修复 | 叠加层说明补上锚点、颜色/预设与 `dx/dy`；元素下方可直接输入 |
| D18 视差说明 | 已修复 | 下拉 0/1/负值标「静止/同速/反向」，上方补语义说明 |
| D19 层没有名字 | 已修复（派生） | 层行显示底/顶、派生用途与元素数，说明从下往上、空层不绘制 |
| D22 背景参数不可编辑 | 已修复 | dim/zoom/rgba 滑块；「类型」下拉切换四种背景。shader 最初要求先手填路径，且不创建文件，从空场景必定报「No such file or directory」；2026-12-04 改为选中即在场景目录创建模板，路径输入框已删除（见 `stage_scene_flow.rs`） |
| D20 动画不可见 | 已修复 | 元素行下显示字重/间距/alpha 与入出抬升，`exit` 标「未绘制」 |
| D23 数值不可编辑 | 已修复 | 所有数值字段输入：视差、字重、token 布局/alpha、效果与动画参数 |
| D21 校验只覆盖 shader | 已修复 | 「校验着色器」改为「校验场景」，应用场景时也跑文件检查 |
| D24 无法新增/重排元素或层 | 已修复 | 每层添加四种元素（图片要路径）、添加层；层/元素 ↑/↓ 重排 |

实现位置：

- `stage/scene.rs`：`version` 字段（缺省 1，未来版本拒绝）；`TextBind` / `TokensBind` 取代
  `Bind`；`SceneFile` 手写反序列化，在缺少
  `background_parallax` 时回退到 `layers[0].parallax`；`sanitize` 钳制背景视差；默认值收敛到常量与
  `Default`，`sanitize` 不再重复字面量；`ShaderBuffers::slot_mut` 与 `ShaderBuffer::pass_mut`
  供类型化编辑使用。
- `stage/scene_edit.rs`：全部改为 `edit_scene` + `write_scene` 的类型化写回；`set_parallax`
  通过加载时物化 `background_parallax` 自动冻结旧背景视差；新增 `set_background_dim` /
  `set_background_cover` / `set_background_color`、`StageNumber` / `OffsetAxis` / `MotionSlot` /
  `MotionField` 与 `set_number`、`ElementKind` / `add_element` / `add_layer`；删除
  `ElementEdit::Bind` 与所有手写 JSON 键的辅助函数。
- `stage/render.rs`、`stage/mod.rs`、`tests/stage_headless.rs`：跟随 `TextBind` 改名。
- `app/types.rs`：`BackgroundDraft`（dim/zoom/rgba 的滑块草稿，含 `differs_from` 避免空写回）、
  `StageNumberDraft`（数值输入框的文本草稿）、`StageImageDraft`（图片路径输入）、`StageUndo` /
  `StageFileEdit`（多文件前后快照）。
- 文档：`docs/scene-fields.md` 作为字段单一来源；`docs/lyrics-stage.md` 只保留设计/约束并链接它；
  `AGENTS.md` 只保留进程模型、模块边界与关键约束。
- `app/shader_edit.rs`：代码应用、通道、增删 pass/Common 都把场景/GLSL 文件的前后内容记入
  `StageUndo`；代码应用写盘前比对外部修改，缺失的新 Image 文件例外。
- `app/services/stage.rs`：`edit_stage_scene` 在写前比对 `stage_loaded_text`、写后记录多文件快照；
  `restore_stage_undo` / `restore_stage_redo` 先校验所有文件再恢复；`apply_stage_scene` 更新加载文本，
  并清空失效的历史；`undo_stage_scene` / `redo_stage_scene` 维护两侧栈。工作台的代码应用、通道、
  增删 pass/Common 也调用 `remember_stage_files`。
- `app/message.rs`、`app/services/stage.rs`、`app/view/stage.rs`：`BackgroundParallax` 消息与
  「背景视差」下拉；渲染读取 `scene.background_parallax`。叠加层新增说明行与只读参数行（字号、字重、
  间距、三档 alpha、入/出/抬升；`exit` 标「未绘制」），`detail_lines` 负责生成文案。背景区块按类型显示
  压暗/缩放/RGBA 滑块，拖动走 `BackgroundPreview`、松开走 `BackgroundCommit`；层行显示底/顶、派生用途
  和元素数。`preview_background` 只影响背景绘制，不改场景。数值输入 `number_input` / `number_row`
  覆盖行距、`dx`/`dy`、字号、透明度、半径，回车提交，解析失败保留草稿并显示错误。每层有「添加」
  行（文字/词行/效果/图片），图片展开路径输入；列表末尾有「＋ 添加层」。
- `stage/mod.rs`：`StageIssue` / `StageIssueLevel`（由 `ShaderIssue` 泛化，`pass` 字段改为 `label`）、
  `check_scene_file`、`check_scene`、`scene_file_issues`。
- `stage/timeline.rs`、`stage/mod.rs`：`Timeline::max_tokens`、`StageState::max_tokens`。
- `app/message.rs`、`app/services/stage.rs`、`app/view/stage.rs`、`app.rs`：`CheckShaders` 改为
  `CheckScene`，`stage_shader_issues` 改为 `stage_issues`，面板显示不再限于 shader 场景。
- 测试：`stage/mod.rs` 新增坏文件、缺失图片 + 无效动画 + 越界索引、干净场景、token 上限四个用例；
  `stage/scene.rs` 新增绑定拒绝、背景视差迁移/优先级/钳制五个用例；`stage/scene_edit.rs` 新增背景
  视差写回、旧文件冻结、无效场景不重写、写回值被钳制四个用例，视差下拉语义一个，背景参数写回一个；
  `app/view/stage.rs` 新增 `exit` 标记、词行样式/动画、图片无动画行、层用途、数值格式、当前行 token
  越界六个用例；`app/types.rs` 新增草稿取值/差异两个用例；`stage/scene_edit.rs` 新增数值写回/钳制、
  元素/层新增、其余数值字段、换行开关、层/元素重排、背景类型切换六个用例；`stage/mod.rs` 新增层数
  警告一个用例；`stage/scene.rs` 新增版本拒绝一个用例；`app/services/stage.rs` 新增文件撤销/外部修改
  保护、创建文件撤销/重做两个用例；最短十进制由类型化写回覆盖；无头测试跟随类型改名。

验证：UI 226 通过（相对首次修复前的 193，新增 35 个、替换 2 个），无头 23 通过，core 201，
`cargo fmt` 与 `cargo clippy --workspace --all-targets` 干净。字段参考与 `scene.rs` 的默认值/范围已
人工核对。没有重新构建 release 二进制，也没有实机点击面板。

## 七、未覆盖的部分

- 初检未运行测试；修复后的测试与 clippy 结果见第六节。
- 未实机点击界面，界面文案与布局按代码中的构造方式验证；新增文案有单元测试。
- 未检查 shader 的 GLSL 兼容性（已有 31 个语料和 oracle 覆盖，不在本次范围）。
