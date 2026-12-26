//! Scene edits on disk.
//!
//! Every edit loads the typed `Scene`, changes it and writes the whole file.
//! The picker and the file therefore cannot disagree about a key name, and a
//! scene that fails to load is never rewritten. `Scene::load` sanitizes on the
//! way in and `write_scene` sanitizes again, so a written file is always one
//! the stage can load.

use std::path::{Path, PathBuf};

use crate::stage::scene::{
    Anchor, Background, ChannelBuiltin, ColorSpec, EffectElement, EffectPreset, Element,
    Horizontal, ImageElement, Layer, Motion, Scene, ShaderBuffer, ShaderChannel, TextElement,
    TokensElement, Vertical,
};

const BUFFER_NAMES: [&str; 4] = ["a", "b", "c", "d"];

/// The source a new buffer starts with: a flat colour that compiles on its own.
const BUFFER_TEMPLATE: &str =
    "void mainImage(out vec4 fragColor, in vec2 fragCoord) {\n    fragColor = vec4(0.0);\n}\n";

/// Shown in a new Common file: helpers go here, `mainImage` belongs in the passes.
const COMMON_TEMPLATE: &str =
    "// Shared helpers for every pass. mainImage belongs in the passes.\n";

/// The image pass of a new shader background. It draws a gradient that moves
/// with time, so a fresh scene visibly shows a shader rather than a flat fill.
const IMAGE_TEMPLATE: &str = "void mainImage(out vec4 fragColor, in vec2 fragCoord) {\n    vec2 uv = fragCoord / iResolution.xy;\n    fragColor = vec4(uv, 0.5 + 0.5 * sin(iTime), 1.0);\n}\n";

/// Loads, edits and writes a scene. A failing closure leaves the file alone.
fn edit_scene<T>(
    scene_path: &Path,
    edit: impl FnOnce(&mut Scene) -> Result<T, String>,
) -> Result<T, String> {
    let path = Scene::resolve_path(scene_path);
    let mut scene = Scene::load(&path)?;
    let result = edit(&mut scene)?;
    write_scene(&path, &scene)?;
    Ok(result)
}

/// Sanitizes and validates before serializing, so an editor bug cannot leave a
/// file the stage would refuse to load.
fn write_scene(path: &Path, scene: &Scene) -> Result<(), String> {
    let scene = scene.clone().sanitized();
    scene
        .validate()
        .map_err(|error| format!("{}: {error}", path.display()))?;
    let mut text =
        serde_json::to_string_pretty(&scene).map_err(|error| format!("序列化场景失败：{error}"))?;
    text.push('\n');
    std::fs::write(path, text).map_err(|error| format!("{}: {error}", path.display()))
}

fn buffer_name(slot: usize) -> Result<&'static str, String> {
    BUFFER_NAMES
        .get(slot)
        .copied()
        .ok_or_else(|| "Buffer 编号无效".to_string())
}

fn buffer_builtin(slot: usize) -> Result<ChannelBuiltin, String> {
    Ok(match slot {
        0 => ChannelBuiltin::BufferA,
        1 => ChannelBuiltin::BufferB,
        2 => ChannelBuiltin::BufferC,
        3 => ChannelBuiltin::BufferD,
        _ => return Err("Buffer 编号无效".into()),
    })
}

fn clear_channels(channels: &mut [ShaderChannel], builtin: ChannelBuiltin) {
    for channel in channels {
        if channel.builtin == Some(builtin) {
            channel.builtin = None;
        }
    }
}

fn anchor_mut(element: &mut Element) -> &mut Anchor {
    match element {
        Element::Text(text) => &mut text.anchor,
        Element::Tokens(tokens) => &mut tokens.anchor,
        Element::Image(image) => &mut image.anchor,
        Element::Effect(effect) => &mut effect.anchor,
    }
}

/// Removes buffer `slot` (0 = A) from a scene file. Every channel that sampled
/// it is cleared as well, because validation rejects a channel that points at
/// an undefined buffer.
pub fn remove_buffer(scene_path: &Path, slot: usize) -> Result<(), String> {
    let name = buffer_name(slot)?;
    let builtin = buffer_builtin(slot)?;

    edit_scene(scene_path, |scene| {
        let Background::Shader {
            channels, buffers, ..
        } = &mut scene.background
        else {
            return Err("场景没有 shader 背景".into());
        };
        if buffers.slot_mut(slot).is_none_or(|entry| entry.is_none()) {
            return Err(format!("场景里没有 Buffer {}", name.to_uppercase()));
        }

        clear_channels(channels, builtin);
        for buffer in buffers.iter_mut().into_iter().flatten() {
            if let ShaderBuffer::Pass(pass) = buffer {
                clear_channels(&mut pass.channels, builtin);
            }
        }
        if let Some(entry) = buffers.slot_mut(slot) {
            *entry = None;
        }
        Ok(())
    })
}

/// Adds the first undefined buffer. Writes a minimal pass to
/// `shaders/<scene name>/buffer_<x>.glsl` under `data_dir`, points the slot at
/// it and returns the slot.
pub fn add_buffer(scene_path: &Path, data_dir: &Path) -> Result<(usize, PathBuf), String> {
    let path = Scene::resolve_path(scene_path);
    let mut scene = Scene::load(&path)?;

    let Background::Shader { buffers, .. } = &mut scene.background else {
        return Err("场景没有 shader 背景".into());
    };
    let slot = (0..BUFFER_NAMES.len())
        .find(|&slot| buffers.slot_mut(slot).is_none_or(|entry| entry.is_none()))
        .ok_or_else(|| "四个 Buffer 都已定义".to_string())?;
    let name = BUFFER_NAMES[slot];

    let (file, relative) = create_workspace_file(
        &path,
        data_dir,
        &format!("buffer_{name}.glsl"),
        BUFFER_TEMPLATE,
    )?;
    if let Some(entry) = buffers.slot_mut(slot) {
        *entry = Some(ShaderBuffer::Source(relative));
    }

    if let Err(error) = write_scene(&path, &scene) {
        let _ = std::fs::remove_file(&file);
        return Err(error);
    }
    Ok((slot, file))
}

/// Adds the Common source as `shaders/<scene name>/common.glsl`. A scene has
/// at most one.
pub fn add_common(scene_path: &Path, data_dir: &Path) -> Result<PathBuf, String> {
    let path = Scene::resolve_path(scene_path);
    let mut scene = Scene::load(&path)?;

    let Background::Shader { common, .. } = &mut scene.background else {
        return Err("场景没有 shader 背景".into());
    };
    if common.is_some() {
        return Err("场景已经有 Common".into());
    }

    let (file, relative) = create_workspace_file(&path, data_dir, "common.glsl", COMMON_TEMPLATE)?;
    *common = Some(relative);

    if let Err(error) = write_scene(&path, &scene) {
        let _ = std::fs::remove_file(&file);
        return Err(error);
    }
    Ok(file)
}

/// Removes the Common source from the scene. Its file is the caller's to
/// delete, once nothing else names it.
pub fn remove_common(scene_path: &Path) -> Result<(), String> {
    edit_scene(scene_path, |scene| {
        let Background::Shader { common, .. } = &mut scene.background else {
            return Err("场景没有 shader 背景".into());
        };
        if common.is_none() {
            return Err("场景里没有 Common".into());
        }
        *common = None;
        Ok(())
    })
}

/// The source a new shader background uses when the scene does not name one:
/// `shaders/<scene name>/image.glsl`, relative to the data directory.
pub fn default_shader_source(scene_path: &Path) -> Result<String, String> {
    let scene_name = scene_path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .ok_or_else(|| format!("{}: 场景名无效", scene_path.display()))?;
    Ok(format!("shaders/{scene_name}/image.glsl"))
}

/// Writes `template` to `path` when nothing is there yet. An existing file is
/// left alone: switching back to a shader background must not reset the work
/// that was saved in it.
fn ensure_shader_file(path: &Path, template: &str) -> Result<(), String> {
    if path.exists() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    std::fs::write(path, template).map_err(|error| format!("{}: {error}", path.display()))
}

/// Creates `shaders/<scene name>/<file_name>` under `data_dir` from a
/// template. Returns the file and the path the scene should store, relative to
/// `data_dir`. An existing file is never overwritten: it may be the user's
/// work.
fn create_workspace_file(
    scene: &Path,
    data_dir: &Path,
    file_name: &str,
    template: &str,
) -> Result<(PathBuf, String), String> {
    let scene_name = scene
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .ok_or_else(|| format!("{}: 场景名无效", scene.display()))?;
    let workspace = data_dir.join("shaders").join(&scene_name);
    let file = workspace.join(file_name);
    if file.exists() {
        return Err(format!("{} 已存在，先删除它或换个名字", file.display()));
    }

    std::fs::create_dir_all(&workspace)
        .map_err(|error| format!("{}: {error}", workspace.display()))?;
    std::fs::write(&file, template).map_err(|error| format!("{}: {error}", file.display()))?;
    let relative = file
        .strip_prefix(data_dir)
        .unwrap_or(file.as_path())
        .to_string_lossy()
        .into_owned();
    Ok((file, relative))
}

/// Layer parallax, as the picker offers it. A value not in the offered list is
/// still shown, so a hand-written number is not silently replaced.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Parallax(pub f32);

impl std::fmt::Display for Parallax {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0 == 0.0 {
            write!(formatter, "0.00× 静止")
        } else if (self.0 - 1.0).abs() < f32::EPSILON {
            write!(formatter, "1.00× 同速")
        } else if self.0 < 0.0 {
            write!(formatter, "{:.2}× 反向", self.0)
        } else {
            write!(formatter, "{:.2}×", self.0)
        }
    }
}

/// The common parallax values, plus `current` when it is not one of them.
pub fn parallax_options(current: f32) -> Vec<Parallax> {
    let mut options: Vec<Parallax> = [0.0, 0.12, 0.15, 0.25, 0.35, 0.5, 1.0]
        .into_iter()
        .map(Parallax)
        .collect();
    if !options
        .iter()
        .any(|option| (option.0 - current).abs() < f32::EPSILON)
    {
        options.push(Parallax(current));
    }
    options
}

impl std::fmt::Display for Horizontal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Left => "左",
            Self::Center => "居中",
            Self::Right => "右",
        })
    }
}

impl std::fmt::Display for Vertical {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Top => "顶",
            Self::Center => "居中",
            Self::Bottom => "底",
        })
    }
}

impl std::fmt::Display for ColorSpec {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Accent => formatter.write_str("强调色"),
            Self::Text => formatter.write_str("文字色"),
            Self::Muted => formatter.write_str("柔和色"),
            Self::Rgba(rgba) => write!(
                formatter,
                "#{:02x}{:02x}{:02x}",
                (rgba[0].clamp(0.0, 1.0) * 255.0) as u8,
                (rgba[1].clamp(0.0, 1.0) * 255.0) as u8,
                (rgba[2].clamp(0.0, 1.0) * 255.0) as u8
            ),
        }
    }
}

impl std::fmt::Display for EffectPreset {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Orb => "球体",
        })
    }
}

/// The named colours, plus `current` when it is a custom RGBA so the picker
/// still shows what the scene has.
pub fn color_options(current: ColorSpec) -> Vec<ColorSpec> {
    let mut options = vec![ColorSpec::Accent, ColorSpec::Text, ColorSpec::Muted];
    if !options.contains(&current) {
        options.push(current);
    }
    options
}

/// A numeric field the panel can edit directly. Layer and element indices are
/// part of the identity so a finished edit names the exact field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StageNumber {
    /// Pixels the camera advances per line.
    LineAdvance,
    BackgroundParallax,
    LayerParallax {
        layer: usize,
    },
    /// One anchor offset, in pixels.
    Offset {
        layer: usize,
        element: usize,
        axis: OffsetAxis,
    },
    FontSize {
        layer: usize,
        element: usize,
    },
    FontWeight {
        layer: usize,
        element: usize,
    },
    /// Image or effect opacity.
    Opacity {
        layer: usize,
        element: usize,
    },
    /// Effect radius, in pixels.
    Radius {
        layer: usize,
        element: usize,
    },
    TokenSpace {
        layer: usize,
        element: usize,
    },
    TokenMaxWidth {
        layer: usize,
        element: usize,
    },
    TokenPast {
        layer: usize,
        element: usize,
    },
    TokenActive {
        layer: usize,
        element: usize,
    },
    TokenFuture {
        layer: usize,
        element: usize,
    },
    EffectWobble {
        layer: usize,
        element: usize,
    },
    EffectResponse {
        layer: usize,
        element: usize,
    },
    EffectTicks {
        layer: usize,
        element: usize,
    },
    EffectTickLength {
        layer: usize,
        element: usize,
    },
    EffectSpin {
        layer: usize,
        element: usize,
    },
    EffectPulse {
        layer: usize,
        element: usize,
    },
    EffectPulseHz {
        layer: usize,
        element: usize,
    },
    EffectGlow {
        layer: usize,
        element: usize,
    },
    EffectPhase {
        layer: usize,
        element: usize,
    },
    Motion {
        layer: usize,
        element: usize,
        slot: MotionSlot,
        field: MotionField,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MotionSlot {
    Enter,
    Exit,
    Rise,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MotionField {
    Stiffness,
    Damping,
    Mass,
    FromDy,
    FromOpacity,
    Ms,
    ToDy,
    ToOpacity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OffsetAxis {
    X,
    Y,
}

/// The four element kinds the picker can add. The new element takes the
/// type's own defaults, so its values match a hand-written minimal node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElementKind {
    Text,
    Tokens,
    Image,
    Effect,
}

/// Appends an element to a layer. An image needs a source; the path is
/// resolved like every other scene path, against the data directory.
pub fn add_element(
    scene_path: &Path,
    layer: usize,
    kind: ElementKind,
    image_source: Option<&str>,
) -> Result<(), String> {
    edit_scene(scene_path, |scene| {
        let layer = scene
            .layers
            .get_mut(layer)
            .ok_or_else(|| "找不到这一层".to_string())?;
        let element = match kind {
            ElementKind::Text => Element::Text(TextElement::default()),
            ElementKind::Tokens => Element::Tokens(TokensElement::default()),
            ElementKind::Effect => Element::Effect(EffectElement::default()),
            ElementKind::Image => {
                let source = image_source.unwrap_or_default().trim();
                if source.is_empty() {
                    return Err("图片元素需要一个文件路径".into());
                }
                Element::Image(ImageElement {
                    source: source.to_owned(),
                    ..ImageElement::default()
                })
            }
        };
        layer.elements.push(element);
        Ok(())
    })
}

/// Appends a layer at the top of the stack. `Layer::default` has parallax 0,
/// so a new layer starts static until its picker is changed.
pub fn add_layer(scene_path: &Path) -> Result<usize, String> {
    edit_scene(scene_path, |scene| {
        scene.layers.push(Layer::default());
        Ok(scene.layers.len() - 1)
    })
}

/// Moves a layer within the bottom-to-top stack.
pub fn move_layer(scene_path: &Path, from: usize, to: usize) -> Result<(), String> {
    edit_scene(scene_path, |scene| {
        if from >= scene.layers.len() || to >= scene.layers.len() {
            return Err("找不到这一层".into());
        }
        if from == to {
            return Ok(());
        }
        let layer = scene.layers.remove(from);
        scene.layers.insert(to, layer);
        Ok(())
    })
}

/// Moves an element within a layer. Elements draw in list order, so moving
/// later also moves the element above the ones before it.
pub fn move_element(scene_path: &Path, layer: usize, from: usize, to: usize) -> Result<(), String> {
    edit_scene(scene_path, |scene| {
        let layer = scene
            .layers
            .get_mut(layer)
            .ok_or_else(|| "找不到这一层".to_string())?;
        if from >= layer.elements.len() || to >= layer.elements.len() {
            return Err("找不到这个元素".into());
        }
        if from == to {
            return Ok(());
        }
        let element = layer.elements.remove(from);
        layer.elements.insert(to, element);
        Ok(())
    })
}

fn element_mut(scene: &mut Scene, layer: usize, element: usize) -> Result<&mut Element, String> {
    scene
        .layers
        .get_mut(layer)
        .and_then(|layer| layer.elements.get_mut(element))
        .ok_or_else(|| "找不到这个元素".to_string())
}

/// Writes one numeric field. The value is sanitized by `write_scene`, so a
/// handwritten out-of-range number lands on the same bound the loader uses.
pub fn set_number(scene_path: &Path, number: StageNumber, value: f32) -> Result<(), String> {
    edit_scene(scene_path, |scene| {
        match number {
            StageNumber::LineAdvance => scene.line_advance = value,
            StageNumber::BackgroundParallax => scene.background_parallax = value,
            StageNumber::LayerParallax { layer } => {
                scene
                    .layers
                    .get_mut(layer)
                    .ok_or_else(|| "找不到这一层".to_string())?
                    .parallax = value;
            }
            StageNumber::Offset {
                layer,
                element,
                axis,
            } => {
                let anchor = anchor_mut(element_mut(scene, layer, element)?);
                match axis {
                    OffsetAxis::X => anchor.dx = value,
                    OffsetAxis::Y => anchor.dy = value,
                }
            }
            StageNumber::FontSize { layer, element } => match element_mut(scene, layer, element)? {
                Element::Text(text) => text.font.size = value,
                Element::Tokens(tokens) => tokens.font.size = value,
                _ => return Err("这个元素没有字号".into()),
            },
            StageNumber::FontWeight { layer, element } => {
                let weight = value.round().clamp(100.0, 900.0) as u16;
                match element_mut(scene, layer, element)? {
                    Element::Text(text) => text.font.weight = weight,
                    Element::Tokens(tokens) => tokens.font.weight = weight,
                    _ => return Err("这个元素没有字重".into()),
                }
            }
            StageNumber::Opacity { layer, element } => match element_mut(scene, layer, element)? {
                Element::Image(image) => image.opacity = value,
                Element::Effect(effect) => effect.opacity = value,
                _ => return Err("这个元素没有透明度".into()),
            },
            StageNumber::Radius { layer, element } => match element_mut(scene, layer, element)? {
                Element::Effect(effect) => effect.radius = value,
                _ => return Err("只有效果元素有半径".into()),
            },
            StageNumber::TokenSpace { layer, element } => {
                match element_mut(scene, layer, element)? {
                    Element::Tokens(tokens) => tokens.layout.space = value,
                    _ => return Err("只有词行元素有间距".into()),
                }
            }
            StageNumber::TokenMaxWidth { layer, element } => {
                match element_mut(scene, layer, element)? {
                    Element::Tokens(tokens) => tokens.layout.max_width = value,
                    _ => return Err("只有词行元素有最大宽度".into()),
                }
            }
            StageNumber::TokenPast { layer, element } => {
                match element_mut(scene, layer, element)? {
                    Element::Tokens(tokens) => tokens.style.past = value,
                    _ => return Err("只有词行元素有扫色 alpha".into()),
                }
            }
            StageNumber::TokenActive { layer, element } => {
                match element_mut(scene, layer, element)? {
                    Element::Tokens(tokens) => tokens.style.active = value,
                    _ => return Err("只有词行元素有扫色 alpha".into()),
                }
            }
            StageNumber::TokenFuture { layer, element } => {
                match element_mut(scene, layer, element)? {
                    Element::Tokens(tokens) => tokens.style.future = value,
                    _ => return Err("只有词行元素有扫色 alpha".into()),
                }
            }
            StageNumber::EffectWobble { layer, element } => {
                match element_mut(scene, layer, element)? {
                    Element::Effect(effect) => effect.wobble = value,
                    _ => return Err("只有效果元素有摆动".into()),
                }
            }
            StageNumber::EffectResponse { layer, element } => {
                match element_mut(scene, layer, element)? {
                    Element::Effect(effect) => effect.response = value,
                    _ => return Err("只有效果元素有响度响应".into()),
                }
            }
            StageNumber::EffectTicks { layer, element } => {
                let ticks = value.max(0.0).round() as u32;
                match element_mut(scene, layer, element)? {
                    Element::Effect(effect) => effect.ticks = ticks,
                    _ => return Err("只有效果元素有刻度".into()),
                }
            }
            StageNumber::EffectTickLength { layer, element } => {
                match element_mut(scene, layer, element)? {
                    Element::Effect(effect) => effect.tick_length = value,
                    _ => return Err("只有效果元素有刻度长度".into()),
                }
            }
            StageNumber::EffectSpin { layer, element } => {
                match element_mut(scene, layer, element)? {
                    Element::Effect(effect) => effect.spin = value,
                    _ => return Err("只有效果元素有自转".into()),
                }
            }
            StageNumber::EffectPulse { layer, element } => {
                match element_mut(scene, layer, element)? {
                    Element::Effect(effect) => effect.pulse = value,
                    _ => return Err("只有效果元素有呼吸".into()),
                }
            }
            StageNumber::EffectPulseHz { layer, element } => {
                match element_mut(scene, layer, element)? {
                    Element::Effect(effect) => effect.pulse_hz = value,
                    _ => return Err("只有效果元素有呼吸频率".into()),
                }
            }
            StageNumber::EffectGlow { layer, element } => {
                match element_mut(scene, layer, element)? {
                    Element::Effect(effect) => effect.glow = value,
                    _ => return Err("只有效果元素有光晕".into()),
                }
            }
            StageNumber::EffectPhase { layer, element } => {
                match element_mut(scene, layer, element)? {
                    Element::Effect(effect) => effect.phase = value,
                    _ => return Err("只有效果元素有相位".into()),
                }
            }
            StageNumber::Motion {
                layer,
                element,
                slot,
                field,
            } => {
                let motion = match element_mut(scene, layer, element)? {
                    Element::Text(text) => match slot {
                        MotionSlot::Enter => &mut text.enter,
                        MotionSlot::Exit => &mut text.exit,
                        MotionSlot::Rise => return Err("文字元素没有抬升动画".into()),
                    },
                    Element::Tokens(tokens) => match slot {
                        MotionSlot::Enter => &mut tokens.enter,
                        MotionSlot::Exit => &mut tokens.exit,
                        MotionSlot::Rise => &mut tokens.rise,
                    },
                    _ => return Err("这个元素没有动画".into()),
                };
                match (motion, field) {
                    (Motion::Spring { stiffness, .. }, MotionField::Stiffness) => {
                        *stiffness = value;
                    }
                    (Motion::Spring { damping, .. }, MotionField::Damping) => {
                        *damping = value;
                    }
                    (Motion::Spring { mass, .. }, MotionField::Mass) => {
                        *mass = value;
                    }
                    (Motion::Spring { from, .. }, MotionField::FromDy) => {
                        from.dy = value;
                    }
                    (Motion::Spring { from, .. }, MotionField::FromOpacity) => {
                        from.opacity = value;
                    }
                    (Motion::Tween { ms, .. }, MotionField::Ms) => {
                        *ms = value.max(0.0).round() as u32;
                    }
                    (Motion::Tween { to, .. }, MotionField::ToDy) => {
                        to.dy = value;
                    }
                    (Motion::Tween { to, .. }, MotionField::ToOpacity) => {
                        to.opacity = value;
                    }
                    _ => return Err("当前动画类型没有这个参数".into()),
                }
            }
        }
        Ok(())
    })
}

/// One dropdown edit of an element. Numeric fields are left to the file; these
/// are the enums a picker can offer without inventing a value.
#[derive(Debug, Clone, PartialEq)]
pub enum ElementEdit {
    Horizontal(Horizontal),
    Vertical(Vertical),
    /// The effect's colour, or the text/tokens font colour.
    Color(ColorSpec),
    Preset(EffectPreset),
    Wrap(bool),
}

/// Sets one layer's parallax in the scene file. Loading the typed scene first
/// also materializes the old implicit `background_parallax`, so editing layer
/// 0 does not move the backdrop.
pub fn set_parallax(scene_path: &Path, layer: usize, parallax: f32) -> Result<(), String> {
    edit_scene(scene_path, |scene| {
        let layer = scene
            .layers
            .get_mut(layer)
            .ok_or_else(|| "找不到这一层".to_string())?;
        layer.parallax = parallax;
        Ok(())
    })
}

/// Sets the backdrop's parallax. It is a top-level field because the backdrop
/// is not one of the element layers; `layers[0]` was the old location and is
/// still read when the field is absent.
pub fn set_background_parallax(scene_path: &Path, parallax: f32) -> Result<(), String> {
    edit_scene(scene_path, |scene| {
        scene.background_parallax = parallax;
        Ok(())
    })
}

/// The background variants the panel can switch between.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BackgroundKind {
    Frost,
    Cover,
    Color,
    Shader,
}

impl BackgroundKind {
    pub const ALL: [Self; 4] = [Self::Frost, Self::Cover, Self::Color, Self::Shader];

    pub fn of(background: &Background) -> Self {
        match background {
            Background::Frost { .. } => Self::Frost,
            Background::Cover { .. } => Self::Cover,
            Background::Color { .. } => Self::Color,
            Background::Shader { .. } => Self::Shader,
        }
    }
}

impl std::fmt::Display for BackgroundKind {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Frost => "模糊封面",
            Self::Cover => "封面",
            Self::Color => "纯色",
            Self::Shader => "着色器",
        })
    }
}

/// Switches the background variant. Frost and cover keep the current dim;
/// cover also keeps its zoom when it was already a cover. Shader needs a
/// source path, creates it from the image template when it is missing, and
/// starts with no channels, buffers or Common.
pub fn set_background_kind(
    scene_path: &Path,
    kind: BackgroundKind,
    source: Option<&str>,
) -> Result<(), String> {
    edit_scene(scene_path, |scene| {
        if BackgroundKind::of(&scene.background) == kind {
            return Ok(());
        }
        let dim = match &scene.background {
            Background::Frost { dim } | Background::Cover { dim, .. } => *dim,
            _ => Background::default().dim(),
        };
        let zoom = match &scene.background {
            Background::Cover { zoom, .. } => *zoom,
            _ => 1.0,
        };
        scene.background = match kind {
            BackgroundKind::Frost => Background::Frost { dim },
            BackgroundKind::Cover => Background::Cover { dim, zoom },
            BackgroundKind::Color => Background::Color {
                rgba: [0.0, 0.0, 0.0, 1.0],
            },
            BackgroundKind::Shader => {
                let source = source.unwrap_or_default().trim();
                if source.is_empty() {
                    return Err("着色器背景需要一个文件路径".into());
                }
                // The scene must never point at a file that is not there: the
                // stage would fail to load and the editor could not open it.
                ensure_shader_file(&Scene::resolve_path(Path::new(source)), IMAGE_TEMPLATE)?;
                Background::Shader {
                    source: source.to_owned(),
                    channels: Vec::new(),
                    buffers: Default::default(),
                    common: None,
                }
            }
        };
        Ok(())
    })
}

/// Sets the dim of a frost or cover background.
pub fn set_background_dim(scene_path: &Path, dim: f32) -> Result<(), String> {
    edit_scene(scene_path, |scene| match &mut scene.background {
        Background::Frost { dim: value } | Background::Cover { dim: value, .. } => {
            *value = dim;
            Ok(())
        }
        _ => Err("当前背景没有压暗参数".into()),
    })
}

/// Sets both cover parameters. One write keeps dim and zoom from landing in
/// two separate scene rewrites.
pub fn set_background_cover(scene_path: &Path, dim: f32, zoom: f32) -> Result<(), String> {
    edit_scene(scene_path, |scene| match &mut scene.background {
        Background::Cover {
            dim: value,
            zoom: scale,
        } => {
            *value = dim;
            *scale = zoom;
            Ok(())
        }
        _ => Err("当前背景不是封面".into()),
    })
}

/// Sets the fill of a colour background.
pub fn set_background_color(scene_path: &Path, rgba: [f32; 4]) -> Result<(), String> {
    edit_scene(scene_path, |scene| match &mut scene.background {
        Background::Color { rgba: value } => {
            *value = rgba;
            Ok(())
        }
        _ => Err("当前背景不是纯色".into()),
    })
}

/// Applies one dropdown edit to `layers[layer].elements[element]`.
pub fn edit_element(
    scene_path: &Path,
    layer: usize,
    element: usize,
    edit: &ElementEdit,
) -> Result<(), String> {
    edit_scene(scene_path, |scene| {
        let element = scene
            .layers
            .get_mut(layer)
            .and_then(|layer| layer.elements.get_mut(element))
            .ok_or_else(|| "找不到这个元素".to_string())?;

        match edit {
            ElementEdit::Horizontal(value) => anchor_mut(element).h = *value,
            ElementEdit::Vertical(value) => anchor_mut(element).v = *value,
            ElementEdit::Color(value) => match element {
                Element::Text(text) => text.font.color = value.clone(),
                Element::Tokens(tokens) => tokens.font.color = value.clone(),
                Element::Effect(effect) => effect.color = value.clone(),
                Element::Image(_) => return Err("图片元素没有颜色".into()),
            },
            ElementEdit::Preset(value) => match element {
                Element::Effect(effect) => effect.preset = *value,
                _ => return Err("只有效果元素有预设".into()),
            },
            ElementEdit::Wrap(value) => match element {
                Element::Tokens(tokens) => tokens.layout.wrap = *value,
                _ => return Err("只有词行元素可以换行".into()),
            },
        }
        Ok(())
    })
}

/// Removes one element from a layer.
pub fn remove_element(scene_path: &Path, layer: usize, element: usize) -> Result<(), String> {
    edit_scene(scene_path, |scene| {
        let layer = scene
            .layers
            .get_mut(layer)
            .ok_or_else(|| "找不到这一层".to_string())?;
        if element >= layer.elements.len() {
            return Err("找不到这个元素".into());
        }
        layer.elements.remove(element);
        Ok(())
    })
}

/// What one `iChannelN` of a pass samples, as the workbench offers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelSource {
    Undeclared,
    Cover,
    Noise,
    /// Buffer A–D, as 0–3. Only offered for buffers the scene defines.
    Buffer(usize),
    /// A plain image file. Shown for an existing binding; there is no file
    /// dialog, so it is never written by the picker.
    File(String),
}

/// Sets `iChannel{index}` of a pass: the image when `buffer` is `None`, else
/// buffer `buffer` (0 = A). A bare buffer path is upgraded to a pass so it can
/// hold channels.
pub fn set_channel(
    scene_path: &Path,
    buffer: Option<usize>,
    index: usize,
    source: &ChannelSource,
) -> Result<(), String> {
    let builtin = match source {
        ChannelSource::Undeclared => None,
        ChannelSource::Cover => Some(ChannelBuiltin::Cover),
        ChannelSource::Noise => Some(ChannelBuiltin::Noise),
        ChannelSource::Buffer(slot) => Some(buffer_builtin(*slot)?),
        ChannelSource::File(_) => {
            return Err("文件通道不能在这里改，请直接编辑场景文件".into());
        }
    };

    edit_scene(scene_path, |scene| {
        let Background::Shader {
            channels, buffers, ..
        } = &mut scene.background
        else {
            return Err("场景没有 shader 背景".into());
        };
        let channels = match buffer {
            None => channels,
            Some(slot) => {
                let name = buffer_name(slot)?.to_uppercase();
                let pass = buffers
                    .slot_mut(slot)
                    .and_then(Option::as_mut)
                    .ok_or_else(|| format!("场景里没有 Buffer {name}"))?;
                &mut pass.pass_mut().channels
            }
        };

        // An empty list means channel 0 is the cover. Writing it out first keeps
        // that binding when a later channel is set.
        if channels.is_empty() {
            channels.push(ShaderChannel {
                builtin: Some(ChannelBuiltin::Cover),
                ..ShaderChannel::default()
            });
        }
        while channels.len() <= index {
            channels.push(ShaderChannel::default());
        }
        let channel = &mut channels[index];
        channel.builtin = builtin;
        channel.source = None;
        Ok(())
    })
}

/// The first scene file in `scenes` that still uses `shader`, if any.
///
/// A scene that cannot be read might use the shader too, so that is an error
/// rather than a clear: the caller keeps the file.
pub fn shader_user(shader: &Path, scenes: &[PathBuf]) -> Result<Option<PathBuf>, String> {
    let shader = Scene::resolve_path(shader);
    for scene in scenes {
        let loaded = Scene::load(scene)?;
        let uses = shader_sources(&loaded)
            .iter()
            .any(|source| Scene::resolve_path(Path::new(source)) == shader);
        if uses {
            return Ok(Some(scene.clone()));
        }
    }
    Ok(None)
}

/// Writes a default scene as `scenes/<name>.json` under the data directory
/// and returns its path. The name is a file stem: a trailing `.json` is
/// dropped, and separators are refused so the file cannot land elsewhere.
pub fn create_scene(name: &str) -> Result<PathBuf, String> {
    create_scene_in(&v1vid_core::paths::data_dir().join("scenes"), name)
}

/// `create_scene` against a given `scenes/` directory, so tests never write to
/// the user's data.
fn create_scene_in(directory: &Path, name: &str) -> Result<PathBuf, String> {
    let stem = name.trim();
    let stem = stem
        .strip_suffix(".json")
        .or_else(|| stem.strip_suffix(".JSON"))
        .unwrap_or(stem)
        .trim();
    if stem.is_empty() {
        return Err("先给场景起个名字".into());
    }
    let has_separator = stem.contains(['/', '\\']) || stem == "." || stem == "..";
    if has_separator {
        return Err("场景名不能包含路径分隔符".into());
    }

    let path = directory.join(format!("{stem}.json"));
    if path.exists() {
        return Err(format!("{} 已存在", path.display()));
    }

    std::fs::create_dir_all(directory)
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    write_scene(&path, &Scene::default())?;
    Ok(path)
}

/// Scene files under the data directory, sorted by name so the picker does
/// not reshuffle between opens.
pub fn scene_files() -> Vec<PathBuf> {
    scene_files_in(&v1vid_core::paths::data_dir().join("scenes"))
}

fn scene_files_in(directory: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Vec::new();
    };

    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("json"))
        })
        .collect();
    files.sort();

    files
}

/// Every shader file a scene names: the image, Common, and each buffer.
fn shader_sources(scene: &Scene) -> Vec<String> {
    let Background::Shader {
        source,
        common,
        buffers,
        ..
    } = &scene.background
    else {
        return Vec::new();
    };

    let mut sources = vec![source.clone()];
    sources.extend(common.iter().cloned());
    sources.extend(
        buffers
            .iter()
            .into_iter()
            .flatten()
            .map(|buffer| buffer.source().to_owned()),
    );
    sources
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage::scene::{
        Background, ChannelBuiltin, ColorSpec, Element, Horizontal, Vertical,
    };
    use serde_json::Value;

    fn temp_dir(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("v1vid-scene-edit-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    const SCENE: &str = r#"{
  "background": {
    "kind": "shader",
    "source": "shaders/image.glsl",
    "channels": [{ "builtin": "buffer_b" }],
    "buffers": {
      "a": { "source": "shaders/a.glsl", "channels": [{ "builtin": "buffer_b" }] },
      "b": { "source": "shaders/b.glsl", "channels": [{ "builtin": "noise" }] },
      "c": null,
      "d": null
    }
  }
}"#;

    #[test]
    fn removing_a_buffer_clears_the_channels_that_sampled_it() {
        let directory = temp_dir("remove");
        let path = directory.join("scene.json");
        std::fs::write(&path, SCENE).unwrap();

        remove_buffer(&path, 1).unwrap();

        let document: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let background = &document["background"];
        assert!(background["buffers"]["b"].is_null());
        assert!(background["channels"][0]["builtin"].is_null());
        // Buffer A's channel on buffer B is cleared; its other channels stay.
        assert!(background["buffers"]["a"]["channels"][0]["builtin"].is_null());
        assert_eq!(background["buffers"]["a"]["source"], "shaders/a.glsl");

        let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(scene.validate().is_ok());
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn setting_channel_one_keeps_the_implicit_cover_on_channel_zero() {
        let directory = temp_dir("channel-implicit");
        let path = directory.join("scene.json");
        std::fs::write(
            &path,
            r#"{"background":{"kind":"shader","source":"shaders/image.glsl"}}"#,
        )
        .unwrap();

        set_channel(&path, None, 1, &ChannelSource::Noise).unwrap();

        let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let Background::Shader { channels, .. } = scene.background else {
            panic!("the scene is a shader");
        };
        assert_eq!(channels[0].builtin, Some(ChannelBuiltin::Cover));
        assert_eq!(channels[1].builtin, Some(ChannelBuiltin::Noise));
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn a_bare_buffer_path_gains_channels_when_bound() {
        let directory = temp_dir("channel-buffer");
        let path = directory.join("scene.json");
        std::fs::write(
            &path,
            r#"{"background":{"kind":"shader","source":"shaders/image.glsl",
                "channels":[{"builtin":"buffer_a"}],
                "buffers":{"a":"shaders/a.glsl"}}}"#,
        )
        .unwrap();

        set_channel(&path, Some(0), 0, &ChannelSource::Noise).unwrap();

        let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let Background::Shader { buffers, .. } = scene.background else {
            panic!("the scene is a shader");
        };
        let pass = buffers.a.expect("buffer A stays defined").pass();
        assert_eq!(pass.source, "shaders/a.glsl");
        assert_eq!(pass.channels[0].builtin, Some(ChannelBuiltin::Noise));
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn a_file_channel_is_not_written_from_the_picker() {
        let directory = temp_dir("channel-file");
        let path = directory.join("scene.json");
        std::fs::write(&path, SCENE).unwrap();

        let result = set_channel(&path, None, 0, &ChannelSource::File("x.png".into()));

        assert!(result.is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), SCENE);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn adding_a_buffer_writes_a_template_into_the_scene_workspace() {
        let directory = temp_dir("add");
        let data = directory.join("data");
        std::fs::create_dir_all(data.join("scenes")).unwrap();
        let scene = data.join("scenes").join("night.json");
        std::fs::write(
            &scene,
            r#"{"background":{"kind":"shader","source":"shaders/image.glsl"}}"#,
        )
        .unwrap();

        assert_eq!(add_buffer(&scene, &data).unwrap().0, 0);
        assert_eq!(add_buffer(&scene, &data).unwrap().0, 1);

        let template =
            std::fs::read_to_string(data.join("shaders").join("night").join("buffer_a.glsl"))
                .unwrap();
        assert_eq!(template, BUFFER_TEMPLATE);
        let loaded: Scene =
            serde_json::from_str(&std::fs::read_to_string(&scene).unwrap()).unwrap();
        let Background::Shader { buffers, .. } = loaded.background else {
            panic!("the scene is a shader");
        };
        assert_eq!(
            buffers.a.expect("buffer A is defined").source(),
            "shaders/night/buffer_a.glsl"
        );
        assert_eq!(
            buffers.b.expect("buffer B is defined").source(),
            "shaders/night/buffer_b.glsl"
        );
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn adding_common_sets_the_key_once() {
        let directory = temp_dir("add-common");
        let data = directory.join("data");
        std::fs::create_dir_all(data.join("scenes")).unwrap();
        let scene = data.join("scenes").join("night.json");
        std::fs::write(
            &scene,
            r#"{"background":{"kind":"shader","source":"shaders/image.glsl"}}"#,
        )
        .unwrap();

        add_common(&scene, &data).unwrap();
        assert!(add_common(&scene, &data).is_err());

        assert_eq!(
            std::fs::read_to_string(data.join("shaders").join("night").join("common.glsl"))
                .unwrap(),
            COMMON_TEMPLATE
        );
        let loaded: Scene =
            serde_json::from_str(&std::fs::read_to_string(&scene).unwrap()).unwrap();
        let Background::Shader { common, .. } = loaded.background else {
            panic!("the scene is a shader");
        };
        assert_eq!(common.as_deref(), Some("shaders/night/common.glsl"));
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn removing_common_clears_the_key() {
        let directory = temp_dir("remove-common");
        let path = directory.join("scene.json");
        std::fs::write(
            &path,
            r#"{"background":{"kind":"shader","source":"shaders/image.glsl","common":"shaders/c.glsl"}}"#,
        )
        .unwrap();

        remove_common(&path).unwrap();

        let loaded: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let Background::Shader { common, .. } = loaded.background else {
            panic!("the scene is a shader");
        };
        assert_eq!(common, None);
        assert!(remove_common(&path).is_err());
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn a_shader_used_as_common_by_another_scene_is_reported() {
        let directory = temp_dir("common-users");
        let shared = directory.join("shaders").join("shared.glsl");
        let user = directory.join("user.json");
        std::fs::write(
            &user,
            format!(
                r#"{{"background":{{"kind":"shader","source":"shaders/image.glsl","common":"{}"}}}}"#,
                shared.to_string_lossy()
            ),
        )
        .unwrap();

        assert_eq!(
            shader_user(&shared, std::slice::from_ref(&user)).unwrap(),
            Some(user)
        );
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn adding_never_overwrites_an_existing_file() {
        let directory = temp_dir("add-existing");
        let data = directory.join("data");
        std::fs::create_dir_all(data.join("scenes")).unwrap();
        std::fs::create_dir_all(data.join("shaders").join("night")).unwrap();
        std::fs::write(
            data.join("shaders").join("night").join("buffer_a.glsl"),
            "keep me",
        )
        .unwrap();
        let scene = data.join("scenes").join("night.json");
        let before = r#"{"background":{"kind":"shader","source":"shaders/image.glsl"}}"#;
        std::fs::write(&scene, before).unwrap();

        assert!(add_buffer(&scene, &data).is_err());
        assert_eq!(
            std::fs::read_to_string(data.join("shaders").join("night").join("buffer_a.glsl"))
                .unwrap(),
            "keep me"
        );
        assert_eq!(std::fs::read_to_string(&scene).unwrap(), before);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn adding_stops_when_every_buffer_is_defined() {
        let directory = temp_dir("add-full");
        let data = directory.join("data");
        std::fs::create_dir_all(data.join("scenes")).unwrap();
        let scene = data.join("scenes").join("full.json");
        std::fs::write(
            &scene,
            r#"{"background":{"kind":"shader","source":"shaders/image.glsl",
                "buffers":{"a":"a.glsl","b":"b.glsl","c":"c.glsl","d":"d.glsl"}}}"#,
        )
        .unwrap();

        assert!(add_buffer(&scene, &data).is_err());
        assert!(!data.join("shaders").exists());
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn removing_an_absent_buffer_writes_nothing() {
        let directory = temp_dir("absent");
        let path = directory.join("scene.json");
        std::fs::write(&path, SCENE).unwrap();

        assert!(remove_buffer(&path, 2).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), SCENE);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn a_shader_used_by_another_scene_is_reported() {
        let directory = temp_dir("users");
        let shader = directory.join("shaders").join("shared.glsl");
        let user = directory.join("user.json");
        let other = directory.join("other.json");
        let shared = SCENE.replace("shaders/a.glsl", &shader.to_string_lossy());
        std::fs::write(&user, &shared).unwrap();
        std::fs::write(&other, SCENE).unwrap();

        assert_eq!(
            shader_user(&shader, std::slice::from_ref(&other)).unwrap(),
            None
        );
        assert_eq!(
            shader_user(&shader, &[other, user.clone()]).unwrap(),
            Some(user)
        );
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn an_unreadable_scene_blocks_the_shader_delete() {
        let directory = temp_dir("broken");
        let broken = directory.join("broken.json");
        std::fs::write(&broken, "{ not json").unwrap();

        let result = shader_user(&directory.join("shaders").join("x.glsl"), &[broken]);

        assert!(result.is_err());
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn a_new_scene_is_a_loadable_default() {
        let directory = temp_dir("create");
        let path = create_scene_in(&directory, " Night Sky.json ").unwrap();

        assert_eq!(path.file_name().unwrap(), "Night Sky.json");
        let scene = Scene::load(&path).unwrap();
        assert_eq!(scene, Scene::default());
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn a_separator_or_an_existing_name_is_refused() {
        let directory = temp_dir("create-refused");
        std::fs::write(directory.join("taken.json"), "{}").unwrap();

        assert!(create_scene_in(&directory, "../escape").is_err());
        assert!(create_scene_in(&directory, "a/b").is_err());
        assert!(create_scene_in(&directory, "  ").is_err());
        assert!(create_scene_in(&directory, "taken").is_err());
        assert_eq!(
            std::fs::read_to_string(directory.join("taken.json")).unwrap(),
            "{}"
        );
        std::fs::remove_dir_all(&directory).unwrap();
    }

    const OVERLAY: &str = r#"{
      "layers": [
        {
          "parallax": 0.35,
          "elements": [
            { "kind": "effect", "color": "muted", "radius": 200.0 },
            { "kind": "text", "font": { "color": "text", "size": 40.0 } }
          ]
        }
      ]
    }"#;

    #[test]
    fn dropdown_edits_touch_only_their_field() {
        let directory = temp_dir("overlay-edit");
        let path = directory.join("scene.json");
        std::fs::write(&path, OVERLAY).unwrap();

        edit_element(&path, 0, 0, &ElementEdit::Color(ColorSpec::Accent)).unwrap();
        edit_element(&path, 0, 0, &ElementEdit::Horizontal(Horizontal::Right)).unwrap();
        edit_element(&path, 0, 0, &ElementEdit::Vertical(Vertical::Bottom)).unwrap();
        edit_element(&path, 0, 1, &ElementEdit::Color(ColorSpec::Muted)).unwrap();

        let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let Element::Effect(effect) = &scene.layers[0].elements[0] else {
            panic!("the first element is an effect");
        };
        assert_eq!(effect.color, ColorSpec::Accent);
        assert_eq!(effect.anchor.h, Horizontal::Right);
        assert_eq!(effect.anchor.v, Vertical::Bottom);
        // A numeric field the picker does not own is untouched.
        assert_eq!(effect.radius, 200.0);

        let Element::Text(text) = &scene.layers[0].elements[1] else {
            panic!("the second element is text");
        };
        assert_eq!(text.font.color, ColorSpec::Muted);
        assert_eq!(text.font.size, 40.0);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn parallax_and_element_removal_are_file_edits() {
        let directory = temp_dir("overlay-layer");
        let path = directory.join("scene.json");
        std::fs::write(&path, OVERLAY).unwrap();

        set_parallax(&path, 0, 1.0).unwrap();
        remove_element(&path, 0, 0).unwrap();

        let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(scene.layers[0].parallax, 1.0);
        assert_eq!(scene.layers[0].elements.len(), 1);
        assert!(matches!(scene.layers[0].elements[0], Element::Text(_)));
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn editing_the_first_layer_freezes_the_old_background_parallax() {
        let directory = temp_dir("background-migration");
        let path = directory.join("scene.json");
        std::fs::write(&path, r#"{"layers":[{"parallax":0.12}]}"#).unwrap();

        set_parallax(&path, 0, 1.0).unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        let scene: Scene = serde_json::from_str(&text).unwrap();
        assert_eq!(scene.layers[0].parallax, 1.0);
        assert!((scene.background_parallax - 0.12).abs() < 1e-6, "{text}");
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn the_background_parallax_is_a_top_level_edit() {
        let directory = temp_dir("background-parallax");
        let path = directory.join("scene.json");
        std::fs::write(&path, OVERLAY).unwrap();

        set_background_parallax(&path, 0.35).unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        let scene: Scene = serde_json::from_str(&text).unwrap();
        assert!((scene.background_parallax - 0.35).abs() < 1e-6);
        assert!(text.contains("\"background_parallax\": 0.35"), "{text}");
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn a_parallax_edit_keeps_the_short_decimal_form() {
        let directory = temp_dir("parallax-number");
        let path = directory.join("scene.json");
        std::fs::write(&path, OVERLAY).unwrap();

        set_parallax(&path, 0, 0.12).unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"parallax\": 0.12"), "{text}");
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn elements_and_layers_are_added_with_their_defaults() {
        let directory = temp_dir("add-elements");
        let path = directory.join("scene.json");
        std::fs::write(&path, r#"{"layers":[{"parallax":0.35,"elements":[]}]}"#).unwrap();

        add_element(&path, 0, ElementKind::Text, None).unwrap();
        add_element(&path, 0, ElementKind::Tokens, None).unwrap();
        add_element(&path, 0, ElementKind::Effect, None).unwrap();
        add_element(&path, 0, ElementKind::Image, Some("scenes/x.png")).unwrap();
        assert_eq!(add_layer(&path).unwrap(), 1);

        let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(scene.layers.len(), 2);
        assert_eq!(scene.layers[1].parallax, 0.0);
        let elements = &scene.layers[0].elements;
        assert_eq!(elements.len(), 4);
        assert!(matches!(elements[0], Element::Text(_)));
        assert!(matches!(elements[1], Element::Tokens(_)));
        assert!(matches!(elements[2], Element::Effect(_)));
        let Element::Image(image) = &elements[3] else {
            panic!("the fourth element is an image");
        };
        assert_eq!(image.source, "scenes/x.png");

        let before = std::fs::read_to_string(&path).unwrap();
        assert!(add_element(&path, 1, ElementKind::Image, Some("  ")).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn numeric_edits_write_and_sanitize_the_selected_field() {
        let directory = temp_dir("numeric-edits");
        let path = directory.join("scene.json");
        std::fs::write(
            &path,
            r#"{
                "line_advance": 120.0,
                "layers": [{
                    "parallax": 1.0,
                    "elements": [
                        { "kind": "text", "bind": "line" },
                        { "kind": "image", "source": "scenes/x.png", "opacity": 1.0 },
                        { "kind": "effect", "radius": 220.0, "opacity": 0.8 }
                    ]
                }]
            }"#,
        )
        .unwrap();

        set_number(&path, StageNumber::LineAdvance, 9999.0).unwrap();
        set_number(
            &path,
            StageNumber::Offset {
                layer: 0,
                element: 0,
                axis: OffsetAxis::X,
            },
            -30.0,
        )
        .unwrap();
        set_number(
            &path,
            StageNumber::FontSize {
                layer: 0,
                element: 0,
            },
            999.0,
        )
        .unwrap();
        set_number(
            &path,
            StageNumber::Opacity {
                layer: 0,
                element: 1,
            },
            2.0,
        )
        .unwrap();
        set_number(
            &path,
            StageNumber::Radius {
                layer: 0,
                element: 2,
            },
            1.0,
        )
        .unwrap();

        let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(scene.line_advance, 400.0);
        let Element::Text(text) = &scene.layers[0].elements[0] else {
            panic!("the first element is text");
        };
        assert_eq!(text.anchor.dx, -30.0);
        assert_eq!(text.font.size, 200.0);
        let Element::Image(image) = &scene.layers[0].elements[1] else {
            panic!("the second element is an image");
        };
        assert_eq!(image.opacity, 1.0);
        let Element::Effect(effect) = &scene.layers[0].elements[2] else {
            panic!("the third element is an effect");
        };
        assert_eq!(effect.radius, 8.0);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn layers_and_elements_can_be_reordered() {
        let directory = temp_dir("reorder");
        let path = directory.join("scene.json");
        std::fs::write(
            &path,
            r#"{"layers":[
                {"parallax":0.35,"elements":[
                    {"kind":"text","bind":"line"},
                    {"kind":"effect"}
                ]},
                {"parallax":0.0,"elements":[]}
            ]}"#,
        )
        .unwrap();

        move_element(&path, 0, 0, 1).unwrap();
        let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(matches!(scene.layers[0].elements[0], Element::Effect(_)));
        assert!(matches!(scene.layers[0].elements[1], Element::Text(_)));

        move_layer(&path, 0, 1).unwrap();
        let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(scene.layers[0].elements.is_empty());
        assert_eq!(scene.layers[1].elements.len(), 2);

        let before = std::fs::read_to_string(&path).unwrap();
        assert!(move_layer(&path, 0, 9).is_err());
        assert!(move_element(&path, 0, 0, 9).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn the_wrap_toggle_only_applies_to_tokens() {
        let directory = temp_dir("wrap");
        let path = directory.join("scene.json");
        std::fs::write(
            &path,
            r#"{"layers":[{"elements":[
                {"kind":"tokens"},
                {"kind":"text","bind":"line"}
            ]}]}"#,
        )
        .unwrap();

        edit_element(&path, 0, 0, &ElementEdit::Wrap(false)).unwrap();
        let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let Element::Tokens(tokens) = &scene.layers[0].elements[0] else {
            panic!("the first element is tokens");
        };
        assert!(!tokens.layout.wrap);
        assert!(edit_element(&path, 0, 1, &ElementEdit::Wrap(false)).is_err());
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn the_remaining_numeric_fields_are_written() {
        let directory = temp_dir("numeric-rest");
        let path = directory.join("scene.json");
        std::fs::write(
            &path,
            r#"{
                "background_parallax": 0.15,
                "layers": [{
                    "parallax": 0.35,
                    "elements": [
                        {
                            "kind": "text",
                            "bind": "line",
                            "font": { "weight": 500 },
                            "enter": { "kind": "spring", "stiffness": 160,
                                       "damping": 24, "mass": 1,
                                       "from": { "dy": 18, "opacity": 0 } },
                            "exit": { "kind": "tween", "ms": 240,
                                      "to": { "dy": 0, "opacity": 1 } }
                        },
                        {
                            "kind": "tokens",
                            "layout": { "space": 0.28, "max_width": 0.78 },
                            "style": { "past": 1, "active": 1, "future": 0.35 },
                            "rise": { "kind": "spring", "stiffness": 420,
                                      "damping": 26, "mass": 1,
                                      "from": { "dy": 6, "opacity": 1 } }
                        },
                        { "kind": "effect" }
                    ]
                }]
            }"#,
        )
        .unwrap();

        let set = |number, value| set_number(&path, number, value).unwrap();
        set(StageNumber::BackgroundParallax, 0.4);
        set(StageNumber::LayerParallax { layer: 0 }, 0.55);
        set(
            StageNumber::FontWeight {
                layer: 0,
                element: 0,
            },
            700.0,
        );
        set(
            StageNumber::FontWeight {
                layer: 0,
                element: 1,
            },
            600.0,
        );
        set(
            StageNumber::TokenSpace {
                layer: 0,
                element: 1,
            },
            0.3,
        );
        set(
            StageNumber::TokenMaxWidth {
                layer: 0,
                element: 1,
            },
            0.9,
        );
        for (number, value) in [
            (
                StageNumber::TokenPast {
                    layer: 0,
                    element: 1,
                },
                0.9,
            ),
            (
                StageNumber::TokenActive {
                    layer: 0,
                    element: 1,
                },
                0.8,
            ),
            (
                StageNumber::TokenFuture {
                    layer: 0,
                    element: 1,
                },
                0.2,
            ),
        ] {
            set(number, value);
        }
        set(
            StageNumber::EffectTicks {
                layer: 0,
                element: 2,
            },
            12.0,
        );
        set(
            StageNumber::EffectSpin {
                layer: 0,
                element: 2,
            },
            0.5,
        );
        set(
            StageNumber::Motion {
                layer: 0,
                element: 0,
                slot: MotionSlot::Enter,
                field: MotionField::Stiffness,
            },
            300.0,
        );
        set(
            StageNumber::Motion {
                layer: 0,
                element: 0,
                slot: MotionSlot::Exit,
                field: MotionField::Ms,
            },
            500.0,
        );
        set(
            StageNumber::Motion {
                layer: 0,
                element: 1,
                slot: MotionSlot::Rise,
                field: MotionField::Damping,
            },
            30.0,
        );

        let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(scene.background_parallax, 0.4);
        assert_eq!(scene.layers[0].parallax, 0.55);
        let Element::Text(text) = &scene.layers[0].elements[0] else {
            panic!("text first");
        };
        assert_eq!(text.font.weight, 700);
        let Motion::Spring {
            stiffness, from, ..
        } = &text.enter
        else {
            panic!("text enters with a spring");
        };
        assert_eq!(*stiffness, 300.0);
        assert_eq!(from.dy, 18.0);
        let Motion::Tween { ms, .. } = &text.exit else {
            panic!("text exits with a tween");
        };
        assert_eq!(*ms, 500);
        let Element::Tokens(tokens) = &scene.layers[0].elements[1] else {
            panic!("tokens second");
        };
        assert_eq!(tokens.font.weight, 600);
        assert_eq!(tokens.layout.space, 0.3);
        assert_eq!(tokens.layout.max_width, 0.9);
        assert_eq!(tokens.style.past, 0.9);
        assert_eq!(tokens.style.active, 0.8);
        assert_eq!(tokens.style.future, 0.2);
        let Motion::Spring { damping, .. } = &tokens.rise else {
            panic!("tokens rise with a spring");
        };
        assert_eq!(*damping, 30.0);
        let Element::Effect(effect) = &scene.layers[0].elements[2] else {
            panic!("effect third");
        };
        assert_eq!(effect.ticks, 12);
        assert_eq!(effect.spin, 0.5);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn the_background_kind_can_be_switched() {
        let directory = temp_dir("background-kind");
        let path = directory.join("scene.json");
        std::fs::write(
            &path,
            r#"{"background":{"kind":"cover","dim":0.6,"zoom":1.4},"layers":[]}"#,
        )
        .unwrap();

        set_background_kind(&path, BackgroundKind::Frost, None).unwrap();
        let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(scene.background, Background::Frost { dim: 0.6 });

        set_background_kind(&path, BackgroundKind::Cover, None).unwrap();
        let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            scene.background,
            Background::Cover {
                dim: 0.6,
                zoom: 1.0
            }
        );

        set_background_kind(&path, BackgroundKind::Color, None).unwrap();
        let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            scene.background,
            Background::Color {
                rgba: [0.0, 0.0, 0.0, 1.0]
            }
        );

        let before = std::fs::read_to_string(&path).unwrap();
        assert!(set_background_kind(&path, BackgroundKind::Shader, Some("  ")).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);

        let shader_file = directory.join("shaders").join("a.glsl");
        let shader_source = shader_file.display().to_string();
        set_background_kind(&path, BackgroundKind::Shader, Some(&shader_source)).unwrap();
        assert_eq!(
            std::fs::read_to_string(&shader_file).unwrap(),
            IMAGE_TEMPLATE,
            "a missing shader file is created from the template"
        );
        let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let Background::Shader {
            source,
            channels,
            common,
            ..
        } = scene.background
        else {
            panic!("the background is a shader");
        };
        assert_eq!(source, shader_source);
        assert!(channels.is_empty());
        assert!(common.is_none());

        // Frost and back again: the saved shader is reused, not reset.
        set_background_kind(&path, BackgroundKind::Frost, None).unwrap();
        std::fs::write(&shader_file, "// kept\n").unwrap();
        set_background_kind(&path, BackgroundKind::Shader, Some(&shader_source)).unwrap();
        assert_eq!(std::fs::read_to_string(&shader_file).unwrap(), "// kept\n");
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn background_kinds_are_labelled() {
        assert_eq!(
            BackgroundKind::of(&Background::Frost { dim: 0.4 }).to_string(),
            "模糊封面"
        );
        assert_eq!(
            BackgroundKind::of(&Background::Cover {
                dim: 0.4,
                zoom: 1.0
            })
            .to_string(),
            "封面"
        );
        assert_eq!(
            BackgroundKind::of(&Background::Color { rgba: [0.0; 4] }).to_string(),
            "纯色"
        );
        assert_eq!(
            BackgroundKind::of(&Background::Shader {
                source: "x.glsl".into(),
                channels: Vec::new(),
                buffers: Default::default(),
                common: None,
            })
            .to_string(),
            "着色器"
        );
    }

    #[test]
    fn background_parameters_are_written_through_the_typed_scene() {
        let directory = temp_dir("background-params");
        let path = directory.join("scene.json");
        std::fs::write(
            &path,
            r#"{"background":{"kind":"frost","dim":0.3},"layers":[]}"#,
        )
        .unwrap();

        set_background_dim(&path, 0.7).unwrap();
        let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(scene.background.dim(), 0.7);

        std::fs::write(
            &path,
            r#"{"background":{"kind":"cover","dim":0.2,"zoom":1.5},"layers":[]}"#,
        )
        .unwrap();
        set_background_cover(&path, 0.6, 2.0).unwrap();
        let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let Background::Cover { dim, zoom } = scene.background else {
            panic!("the background is a cover");
        };
        assert_eq!(dim, 0.6);
        assert_eq!(zoom, 2.0);

        std::fs::write(
            &path,
            r#"{"background":{"kind":"color","rgba":[0,0,0,1]},"layers":[]}"#,
        )
        .unwrap();
        set_background_color(&path, [0.2, 0.4, 0.6, 0.8]).unwrap();
        let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let Background::Color { rgba } = scene.background else {
            panic!("the background is a colour");
        };
        assert_eq!(rgba, [0.2, 0.4, 0.6, 0.8]);

        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn an_invalid_scene_is_not_rewritten() {
        let directory = temp_dir("invalid-rewrite");
        let path = directory.join("scene.json");
        let broken = r#"{"layers":[{"elements":[{"kind":"text","bind":"translation"}]}]}"#;
        std::fs::write(&path, broken).unwrap();

        assert!(set_background_parallax(&path, 0.5).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn an_edit_writes_sanitized_values() {
        let directory = temp_dir("sanitized-write");
        let path = directory.join("scene.json");
        std::fs::write(&path, r#"{"line_advance":9000,"layers":[]}"#).unwrap();

        set_background_parallax(&path, 0.5).unwrap();

        let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(scene.line_advance, 400.0);
        assert!((scene.background_parallax - 0.5).abs() < 1e-6);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn the_parallax_labels_explain_the_ends() {
        assert_eq!(Parallax(0.0).to_string(), "0.00× 静止");
        assert_eq!(Parallax(1.0).to_string(), "1.00× 同速");
        assert_eq!(Parallax(-0.5).to_string(), "-0.50× 反向");
        assert_eq!(Parallax(0.35).to_string(), "0.35×");
    }

    #[test]
    fn the_parallax_options_keep_an_unlisted_value() {
        let options = parallax_options(0.42);

        assert!(
            options
                .iter()
                .any(|option| (option.0 - 0.35).abs() < f32::EPSILON)
        );
        assert!(
            options
                .iter()
                .any(|option| (option.0 - 0.42).abs() < f32::EPSILON)
        );
    }

    #[test]
    fn the_picker_lists_json_files_sorted() {
        let directory = temp_dir("picker");
        for name in ["night.json", "Aurora.JSON", "notes.txt", "broken.json"] {
            std::fs::write(directory.join(name), "{}").unwrap();
        }
        std::fs::create_dir_all(directory.join("nested.json")).unwrap();

        let names: Vec<String> = scene_files_in(&directory)
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();

        assert_eq!(names, ["Aurora.JSON", "broken.json", "night.json"]);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn a_missing_directory_is_an_empty_list() {
        let missing = std::env::temp_dir().join("v1vid-no-such-scenes");
        assert!(scene_files_in(&missing).is_empty());
    }
}
