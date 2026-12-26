//! Layer, element and channel edits.

use std::path::Path;

use super::*;
use crate::stage::scene::{
    Background, ChannelBuiltin, ColorSpec, EffectElement, EffectPreset, Element, Horizontal,
    ImageElement, Layer, Motion, Scene, ShaderChannel, TextElement, TokensElement, Vertical,
};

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
