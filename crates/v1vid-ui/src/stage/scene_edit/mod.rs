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
mod tests;
