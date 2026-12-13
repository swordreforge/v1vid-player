# 封面墙悬停效果提案

状态：**阶段 1 已实现，阶段 2 仍是提案**。只针对 `曲库` 的固定封面墙；专辑详情页、
播放页和壁纸模式默认不参与。两个阶段彼此独立：阶段 1 是平面压暗，阶段 2 是可选的
每封面颜色滤镜。

## 阶段 1：聚焦暗化（已实现）

鼠标停在哪张封面上，只保留这一张正常亮度，其余瓦片整体压暗：固定
`rgba(0,0,0,0.36)` 的平面 scrim，**不模糊**。它不是瓦片自己的 hover 边框，而是
整面墙的“焦点”。

实现方式（`app/view/wall.rs`）：

- 复用 `wall_hover` 和 `wall_tile_at(x, y)` 的指针命中，不给每个瓦片加
  `on_enter`/`on_exit`（墙会复制瓦片做无限环绕，进出事件会闪）；
- 非聚焦瓦片在 `caption` 之上叠一层全尺寸黑色容器；聚焦瓦片不叠；
- `wall_dragging`、`bar_hover.is_some()`、`search_open` 时视为没有焦点，避免拖动
  时闪、浮动栏或搜索面板接管指针后还亮着一张；
- 墙的 `mouse_area` 加了 `on_exit` → `WallLeave`，指针离开墙时清掉 `wall_hover`，
  不会留下最后一张常亮。

## 阶段 2：每封面颜色滤镜（可选，提案）

非聚焦瓦片在压暗之上再叠一层**取自该封面自己的颜色滤镜**，悬停时恢复原图。它是
颜色叠加，不是模糊，也不是网格/线框：

- 颜色来源现成：`palette.rs` 已经能从 32×32 采样里取出强调色，墙只需要按分组
  缓存每张封面的 palette（cover path + mtime 做键）；
- 实现是一个半透明的 accent 色层（例如 `Color { a: 0.18, ..accent }`）叠在压暗
  层之上，本质是“滤镜叠在图像上”；如果要更接近真正的 multiply，可以在生成缩略图
  时把色调烘焙进去；
- 参考图里非聚焦瓦片各自的蓝/紫/粉/绿色偏就是这一层，不需要 mesh 纹理；
- 悬停瓦片恢复全彩，可以再加强调色描边/轻微发光（描边可复用现有 `glass`；发光
  需要柔和的半透明外框）。

之前的 "mesh gradient / mesh lines" 只是对参考图的猜测，按现在确认的口径不做。

## 推荐形态

阶段 1 现在是 wall 的默认行为，没有开关。阶段 2 落地时再加一个可选项，默认关闭：

```json
{ "wall_tint": true }
```

- 关闭：只有阶段 1 的压暗；
- 打开：压暗 + 每封面颜色滤镜；
- 强度可以后续再加滑块；阶段 1 固定 0.36，阶段 2 建议我先用 0.15–0.20 的 accent
  alpha 试，避免颜色盖过封面细节。

只在 `View::Library` 且 `wall_album.is_none()` 时生效；壁纸模式默认关闭，避免在
桌面上整片变暗。

## 当前代码的落点

- **hover 判定**：墙是一个整体 `mouse_area`，`on_move` 已经持续更新
  `wall_hover`；`wall_tile_at(x, y)` 已用同一套 `wall::pack` + 环绕偏移做命中
  测试（现在用于松手打开专辑）。直接复用即可，不要给每个瓦片加
  `on_enter`/`on_exit`：墙会复制瓦片做无限环绕，同一 key 有多个副本，进出事件会
  闪，浮动栏覆盖时也不可靠。
- **视图**：`app/view/wall.rs::wall_canvas` 每帧已经算出 groups/placements，
  顺手得到 hovered key，把它传给 `tile()`；非 hovered 瓦片在 backdrop 之后叠
  一层暗化/色调/网格。遮罩放在 caption 之前还是之后是一个设计选择：
  - 放 caption 之前：文字保持可读，只有封面变暗；
  - 放 caption 之后：整块瓦片压暗，视觉更“聚焦”。
  参考图更接近后者，但非 hovered 的标题仍然可读，应该是 0.3~0.4 的轻度压暗。
- **缩略图**：`wall::spawn` 已经按 cover 生成 480px JPEG
  (`~/.cache/v1vid/thumbs-v2/`)；处理版可以在同一个 worker 里生成
  `<stem>-tone.jpg`，或者只在内存里生成 `image::Handle::from_bytes` 并按
  cover 缓存。磁盘成本约每张封面 20–40 KB，418 张约 12 MB。
- **交叉淡入**：`iced_widget::image::Image` 有 `.opacity()`，可以把原图和
  处理版叠在一起，用 opacity 做过渡；需要 16 ms 的 frame 订阅和少量过渡状态。
  第一版可以瞬时切换，先不做动画。
- **设置**：`ui.json` 加 `wall_effect`（以及后续的强度），设置页「封面墙」小节
  负责读写；和 `wall_facet` 一样在启动时加载。

## 实现路径（按成本）

1. **叠加色层（阶段 2 最小实现，推荐）**：非聚焦瓦片在压暗层之上再叠一层半透明
   accent 色，颜色来自缓存的每封面 palette。没有预生成、没有 shader；alpha 低时
   足以表达参考图的色偏。
2. **预生成处理版缩略图（更“滤镜”）**：缩略图 worker 里把封面灰度化后映射到
   palette 的双色，生成 `<stem>-tone.jpg`；hover 时切回原图。渲染只是换 handle，
   适合将来想加真正的 multiply/duotone。
3. **自定义 wgpu shader（最贵）**：暂不建议，墙现在是普通 iced 控件树。

## 评估：Photon-rs 与 `photon-wasm-patched-rs`

**结论：阶段 2 不引入；留作后续特效的参考。**

上游 `photon-rs` 0.3.3（Apache-2.0，2026-09 仍有提交）功能齐全，`effects::tint`、
`effects::duotone`、`halftone`、`frosted_glass`、`oil`、`dither` 等都有。你的 fork
把核心放在 `photon-master/crate`，根包 `photon-wasm` 是 wasm-bindgen/web-sys 的
cdylib demo，额外做了 fontdue 换 rusttype、rayon 并行等优化。问题在于接入成本：

- **不是可直接引用的 workspace**：根包是 `photon-wasm`，内层 crate 在子目录；
  `deny.toml` 目前 `unknown-git = "deny"`、`allow-git = []`，要用 git 依赖必须加
  白名单并 pin rev，或者像 `vendor/iced_wgpu` 一样整棵 vendor。
- **仓库根没有 LICENSE**（GitHub 识别为 null），只有内层 `Cargo.toml` 写
  Apache-2.0；vendor 时要补 LICENSE、归属和 `THIRD_PARTY_NOTICES.md`。
- **重复 `image`**：内层固定 `image 0.24.8` + `imageproc 0.23`，项目现在是
  `image 0.25.10`；`[bans] multiple-versions = "warn"` 只会警告，但多一份 image
  和 imageproc 的编译/体积成本是实打实的。它还带 `palette`、`rand`、`perlin2d`、
  `fontdue`、`serde`、`thiserror`、`time` 等，对一面墙的 tint 来说过重。
- **默认 WASM**：`default = ["enable_wasm"]` 会拉 wasm-bindgen/web-sys/node-sys，
  native 用必须 `default-features = false`，但仍然躲不开上面那棵树。

对阶段 2 来说，`duotone` 的核心只有约 20 行（亮度 → gradient map），`tint` 就是
逐像素加偏移；墙的缩略图是 480px、每张封面只处理一次，Photon 的性能优势在这个
场景没有意义。用现有的 `image` + `palette.rs` 自己写更小、更快，也不会引入第二份
image。

**原型实测**（2026-12-13，临时 crate 在 `/tmp`，未合并）：用现有 `image 0.25`
自写 tint / duotone，与 `photon-rs` 0.3.3 对同一份 RGBA 缓冲比较——

- 500×500 不透明 JPEG：`tint 20/10/0` 与两组 `duotone` 都是**逐像素 0 差异**；
- 256×256 带 alpha 的 PNG：`duotone` 仍然 0 差异；`tint` 的 RGB 一致，但 Photon
  会把 alpha 强制写成 255，自写版本保留原 alpha（对带透明边的封面更合适）；
- 依赖计数：只加 `image` 的临时 crate 是 19 个包，加上 `photon-rs` 变成 84 个，
  并同时出现 `image 0.24.9` 和 `image 0.25.10`。

**后续再考虑的路径**：

1. 需要 blur / 边缘 / 绘制这类基础能力时，优先 `imageproc` 0.25（与 image 0.25
   对齐、crates.io、MIT）；
2. 需要 Photon 的整套滤镜函数时，用上游 `photon-rs`（Apache-2.0，crates.io），
   `default-features = false`，接受重复 image；
3. 只有确实需要你 fork 的额外函数/性能优化时，才 vendor 一个 pin 住 commit 的
   快照，并补 license/notices。

## 需要确认

- 阶段 2 的颜色滤镜用简单的 alpha 叠加，还是烘焙成处理版缩略图？
- 阶段 1 现在把标题也一起压暗（scrim 在 caption 之上），是否要改成只压封面、
  标题保持全亮？
- 壁纸模式是否也允许打开（默认建议关闭）。
- 是否需要过渡动画；如果需要，是否接受为此加一个常驻的 frame 订阅。

## 测试计划

- `library`/`palette` 的纯函数：accent 提取、双色映射、tone 缩略图生成后的
  像素范围（暗部仍是暗部、色相符合）；
- 视觉回归只能人工看：切到 `focus`/`duotone`，检查 hover 边缘、播放边框、
  浮动栏遮挡、拖动和环绕副本；
- 性能：418 张封面的 hover 切换不应触发图像解码；确认只换了 handle。
