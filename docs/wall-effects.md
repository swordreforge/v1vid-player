# 封面墙悬停与色调效果

状态：**阶段 1（聚焦压暗）和阶段 2（可选着色/双色）都已实现**。范围只限 `曲库`
的固定封面墙；专辑详情页、播放页和壁纸模式不参与。

## 共同规则

- “焦点”是鼠标所在的那张瓦片；指针在墙外、拖动、浮动栏显形或搜索面板打开时
  没有焦点，此时**整面墙保持压暗**（默认态），不会回到全亮；
- 只有**焦点**瓦片保持原始封面，其余瓦片（包括没有焦点时的全部瓦片）被处理；
- 命中复用 `wall_hover` + `wall_tile_at(x, y)`，不给每个瓦片加 `on_enter` /
  `on_exit`（墙会复制瓦片做无限环绕，同一 key 的副本会闪）；
- 墙的 `mouse_area` 有 `on_exit` → `WallLeave`；指针离开时焦点清空，所有瓦片
  回到默认的压暗状态。

## 阶段 1：聚焦压暗（默认行为）

非焦点瓦片在 caption 之上叠一层 `rgba(0,0,0,0.36)` 的平面 scrim。**不模糊**，
标题也会一起变暗（参考图的效果）。焦点瓦片不加任何遮罩；没有焦点时，所有瓦片都
带这层压暗，这就是墙的默认外观。

默认值在 `ui_theme::MaterialTokens::wall_dim`（0.36），主题文件的 `material.wall_dim`
可以覆盖；`app/view/wall.rs` 通过 `self.material()` 读取，不再是文件内常量。

## 阶段 2：每封面色调（可选）

`ui.json.wall_effect`：

```json
{ "wall_effect": "off" | "tint" | "duotone" }
```

默认 `off`。设置页「曲库」小节的「封面墙效果」行提供 关 / 着色 / 双色 三个选项。
只在非焦点瓦片上生效，焦点瓦片恢复原图。

### `tint`

在压暗层之上再叠一层该封面自己的 accent，alpha `0.18`
（`MaterialTokens::wall_tint`，主题可覆盖）。颜色来自封面 palette，不是模糊或网格。

### `duotone`

非焦点瓦片换成预生成的 `<stem>-tone.jpg`：

- 亮度用与 Photon 相同的整数公式
  `(2126R + 7152G + 722B) / 10000`；
- 渐变的两端是 accent 和黑/白：accent 偏暗时用 `accent → 白`，偏亮时用
  `黑 → accent`，始终保留对比度；
- `-tone.jpg` 只在当前模式是 `duotone` 时生成，缓存到
  `~/.cache/v1vid/thumbs-v2/`；从其他模式切到双色会清空墙的 artwork 缓存并重建，
  切回关/着色则直接复用已加载的缩略图；
- 如果 tone 文件生成失败（解码问题等），瓦片回退到普通封面 + 压暗。

### 每封面 accent 的来源

缩略图 worker 在解码/生成 480px 缩略图后，用同一张图调用
`palette::from_image`（32×32 采样）取 accent，和缩略图一起通过 `WallArt` 缓存：

```rust
struct WallArt {
    thumb: ImageHandle,
    tone: Option<ImageHandle>,
    accent: Color,
}
```

因此正常浏览不会为了取色再解码一次封面；只有 `duotone` 模式才会多一次 tone 编码，
缓存约每张封面 20–40 KB。

## 代码落点

- `app/view/wall.rs`：从 `wall_hover` + `wall_tile_at` 得到焦点，
  `dimmed = focus.is_none_or(|focused| focused != key)`；`self.material().wall_dim` /
  `.wall_tint` 和 duotone 的 tone 选择；
- `wall.rs`：`make_thumb(cover, with_tone)`、`make_tone`、`duotone_colors`、
  `gradient`；`spawn` 接收 `with_tone`；
- `palette.rs`：`from_image(&RgbImage)`，`extract(path)` 只是解码后转调它；
- `app/services/library.rs`：`request_thumbs` 按当前模式传 `with_tone`；
  `set_wall_effect` 在进入 `duotone` 时清空并重建 `wall_thumbs`；
- `app/update.rs`：`ThumbReady` 把 worker 的三个路径/颜色装成 `WallArt`；
- `ui.json.wall_effect` 的读写与设置页在 `prefs.rs` / `view/settings.rs`。

## 评估：Photon-rs 与 `photon-wasm-patched-rs`

**结论：没有引入，只作为后续特效的参考。**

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
  `image 0.25.10`；多一份 image/imageproc 的编译和体积成本是实打实的。
- **默认 WASM**：`default = ["enable_wasm"]` 会拉 wasm-bindgen/web-sys/node-sys。

**原型实测**（2026-12-13，临时 crate 在 `/tmp`，未合并）：用现有 `image 0.25`
自写 tint / duotone，与 `photon-rs` 0.3.3 对同一份 RGBA 缓冲比较——

- 500×500 不透明 JPEG：`tint 20/10/0` 与两组 `duotone` 都是**逐像素 0 差异**；
- 256×256 带 alpha 的 PNG：`duotone` 仍然 0 差异；`tint` 的 RGB 一致，但 Photon
  会把 alpha 强制写成 255，自写版本保留原 alpha；
- 依赖计数：只加 `image` 的临时 crate 是 19 个包，加上 `photon-rs` 变成 84 个，
  并同时出现 `image 0.24.9` 和 `image 0.25.10`。

**后续再考虑的路径**：

1. 需要 blur / 边缘 / 绘制这类基础能力时，优先 `imageproc` 0.25（与 image 0.25
   对齐、crates.io、MIT）；
2. 需要 Photon 的整套滤镜函数时，用上游 `photon-rs`（Apache-2.0，crates.io），
   `default-features = false`，接受重复 image；
3. 只有确实需要你 fork 的额外函数/性能优化时，才 vendor 一个 pin 住 commit 的
   快照，并补 license/notices。

## 可调参数与后续

- `wall_dim`（默认 0.36）和 `wall_tint`（默认 0.18）是默认观感值，可按实际封面调；
  主题文件可通过 `material` 覆盖；
- 壁纸模式默认不启用；
- 如果以后要交叉淡入，`iced_widget::image::Image` 有 `.opacity()`，但需要 16 ms
  的 frame 订阅和过渡状态，暂不做；
- 非焦点瓦片的标题目前和封面一起压暗。如果希望只压封面、标题保持全亮，把遮罩层
  放到 caption 之前即可。

## 测试

- `wall::tests`：`duotone_colors` 的对比端点选择、`gradient` 两端、缩略图比例；
- `library::tests`：`WallEffect` 的 key 往返；
- `app::prefs::tests`：`wall_effect` 的 `ui.json` 往返和未知值回退；
- 视觉回归仍需人工：切到 着色/双色，检查 hover 边缘、播放边框、浮动栏遮挡、
  拖动和环绕副本。
