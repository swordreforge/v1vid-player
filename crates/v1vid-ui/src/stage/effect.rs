//! Instanced SDF rendering for `effect` elements.
//!
//! The `orb` preset used to be tessellated into many canvas paths every
//! frame (circle, ticks, a 240-point halo and six halo strokes). Here the
//! same shape is one instanced quad per element, evaluated analytically with
//! smooth signed-distance edges.
//!
//! Static per-effect fields live in a persistent instance buffer keyed by the
//! scene revision; only one small uniform block per batch changes each frame
//! (clock, level, camera, bounds, palette, viewport scale). The GPU computes
//! anchor placement, rotation, breathing, halo radius and resolved colours in
//! the vertex shader, so the CPU neither rebuilds nor re-uploads instances on
//! every frame.

use std::sync::Arc;

use iced::wgpu;
use iced::widget::shader::{self, Pipeline, Primitive};
use iced::{Color, Rectangle};

use crate::stage::scene::{
    ColorSpec, EffectElement, Element as SceneElement, Horizontal, Scene, Vertical,
};

/// Bytes per static instance: five tightly packed `vec4<f32>` blocks.
const INSTANCE_BYTES: u64 = 80;
/// Smallest GPU allocation for an effect batch; avoids a resize for a lone
/// effect and keeps slots reusable across scenes.
const MIN_BATCH_BYTES: u64 = 1024;
/// `EffectGlobals` as twenty `f32`s: clock, level, camera, parallax, bounds,
/// inverse scale, padding, accent, muted, text.
const GLOBALS_BYTES: u64 = 80;

/// Identifies one cached static batch: the scene revision plus run index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectBatchKey {
    pub generation: u64,
    pub index: u32,
}

/// Static instance data for one contiguous run of `effect` elements.
#[derive(Debug, Clone)]
pub struct EffectBatch {
    pub key: EffectBatchKey,
    pub parallax: f32,
    instances: Arc<[EffectInstance]>,
}

impl EffectBatch {
    /// Groups each layer's contiguous effect runs. The order matches the
    /// scene's element walk in the view, so batch N belongs to run N.
    pub fn for_scene(scene: &Scene, generation: u64) -> Vec<Self> {
        let mut batches = Vec::new();
        let mut index = 0u32;
        for layer in &scene.layers {
            let mut current: Option<Vec<EffectInstance>> = None;
            for element in &layer.elements {
                match element {
                    SceneElement::Effect(effect) => {
                        let list = current.get_or_insert_with(Vec::new);
                        if effect.opacity > 0.0 && effect.radius > 0.0 {
                            list.push(EffectInstance::from_element(effect));
                        }
                    }
                    _ => {
                        if let Some(list) = current.take() {
                            batches.push(Self::from_list(generation, index, layer.parallax, list));
                            index = index.wrapping_add(1);
                        }
                    }
                }
            }
            if let Some(list) = current.take() {
                batches.push(Self::from_list(generation, index, layer.parallax, list));
                index = index.wrapping_add(1);
            }
        }
        batches
    }

    /// One-effect batch for tests and direct widget construction.
    pub fn single(effect: &EffectElement, parallax: f32) -> Self {
        let list = if effect.opacity > 0.0 && effect.radius > 0.0 {
            vec![EffectInstance::from_element(effect)]
        } else {
            Vec::new()
        };
        Self::from_list(0, 0, parallax, list)
    }

    fn from_list(
        generation: u64,
        index: u32,
        parallax: f32,
        instances: Vec<EffectInstance>,
    ) -> Self {
        Self {
            key: EffectBatchKey { generation, index },
            parallax,
            instances: Arc::from(instances),
        }
    }

    pub fn len(&self) -> usize {
        self.instances.len()
    }

    pub fn is_empty(&self) -> bool {
        self.instances.is_empty()
    }
}

/// One effect's static fields, uploaded once per scene revision.
#[derive(Debug, Clone, Copy)]
struct EffectInstance {
    /// anchor-h code, anchor-v code, dx, dy.
    anchor_offset: [f32; 4],
    /// radius, opacity, wobble, response.
    shape: [f32; 4],
    /// spin, pulse-amplitude, pulse-hz, phase.
    motion: [f32; 4],
    /// ticks, tick-length, glow, colour-spec kind.
    ring: [f32; 4],
    /// literal rgb (used when colour kind == 3), then padding.
    color: [f32; 4],
}

impl EffectInstance {
    fn from_element(effect: &EffectElement) -> Self {
        let h = match effect.anchor.h {
            Horizontal::Left => 0.0,
            Horizontal::Center => 1.0,
            Horizontal::Right => 2.0,
        };
        let v = match effect.anchor.v {
            Vertical::Top => 0.0,
            Vertical::Center => 1.0,
            Vertical::Bottom => 2.0,
        };
        let (kind, rgb) = match effect.color {
            ColorSpec::Accent => (0.0, [0.0, 0.0, 0.0]),
            ColorSpec::Text => (1.0, [0.0, 0.0, 0.0]),
            ColorSpec::Muted => (2.0, [0.0, 0.0, 0.0]),
            ColorSpec::Rgba(rgba) => (3.0, [rgba[0], rgba[1], rgba[2]]),
        };
        Self {
            anchor_offset: [h, v, effect.anchor.dx, effect.anchor.dy],
            shape: [
                effect.radius,
                effect.opacity,
                effect.wobble,
                effect.response,
            ],
            motion: [effect.spin, effect.pulse, effect.pulse_hz, effect.phase],
            ring: [effect.ticks as f32, effect.tick_length, effect.glow, kind],
            color: [rgb[0], rgb[1], rgb[2], 0.0],
        }
    }

    fn write(&self, out: &mut Vec<u8>) {
        for block in [
            self.anchor_offset,
            self.shape,
            self.motion,
            self.ring,
            self.color,
        ] {
            for value in block {
                out.extend_from_slice(&value.to_le_bytes());
            }
        }
    }
}

/// One batch of effect elements to draw with one instanced draw call.
pub struct EffectProgram<'a> {
    pub batch: &'a EffectBatch,
    /// Unique slot in the shared `EffectPipeline` for this frame. The view
    /// assigns contiguous slots to batches; prepare writes the slot and draw
    /// reads that same slot later in the frame.
    pub slot: usize,
    pub clock: f32,
    pub level: f32,
    pub camera: f32,
    pub accent: Color,
    pub muted: Color,
    pub text: Color,
}

impl<Message> shader::Program<Message> for EffectProgram<'_> {
    type State = ();
    type Primitive = EffectPrimitive;

    fn draw(
        &self,
        _state: &Self::State,
        _cursor: iced::mouse::Cursor,
        _bounds: Rectangle,
    ) -> Self::Primitive {
        EffectPrimitive {
            slot: self.slot,
            batch: self.batch.clone(),
            clock: self.clock,
            level: self.level,
            camera: self.camera,
            accent: self.accent,
            muted: self.muted,
            text: self.text,
        }
    }
}

/// One recorded instanced effect batch.
#[derive(Debug)]
pub struct EffectPrimitive {
    slot: usize,
    batch: EffectBatch,
    clock: f32,
    level: f32,
    camera: f32,
    accent: Color,
    muted: Color,
    text: Color,
}

impl Primitive for EffectPrimitive {
    type Pipeline = EffectPipeline;

    fn prepare(
        &self,
        pipeline: &mut Self::Pipeline,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        bounds: &Rectangle,
        viewport: &shader::Viewport,
    ) {
        let slot = pipeline.slot(device, self.slot);
        let count = self.batch.instances.len() as u32;
        if slot.uploaded != Some(self.batch.key) || slot.count != count {
            let mut bytes =
                Vec::with_capacity(self.batch.instances.len() * INSTANCE_BYTES as usize);
            for instance in self.batch.instances.iter() {
                instance.write(&mut bytes);
            }
            let needed = bytes.len() as u64;
            if slot.capacity < needed {
                let capacity = needed.max(MIN_BATCH_BYTES);
                slot.instances = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("v1vid stage effect instances"),
                    size: capacity,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                slot.capacity = capacity;
            }
            if !bytes.is_empty() {
                queue.write_buffer(&slot.instances, 0, &bytes);
            }
            slot.count = count;
            slot.uploaded = Some(self.batch.key);
        }

        let globals = EffectGlobals {
            clock: self.clock,
            level: self.level.clamp(0.0, 1.0),
            camera: self.camera,
            parallax: self.batch.parallax,
            bounds: [bounds.width.max(1.0), bounds.height.max(1.0)],
            inv_scale: 1.0 / viewport.scale_factor().max(0.001),
            accent: color_array(self.accent),
            muted: color_array(self.muted),
            text: color_array(self.text),
        };
        queue.write_buffer(&slot.uniform, 0, &globals.bytes());
    }

    fn draw(&self, pipeline: &Self::Pipeline, render_pass: &mut wgpu::RenderPass<'_>) -> bool {
        let Some(Some(slot)) = pipeline.slots.get(self.slot) else {
            return true;
        };
        if slot.count == 0 {
            return true;
        }
        render_pass.set_pipeline(&pipeline.pipeline);
        render_pass.set_bind_group(0, &slot.bind_group, &[]);
        render_pass.set_vertex_buffer(0, slot.instances.slice(..));
        render_pass.draw(0..6, 0..slot.count);
        true
    }
}

fn color_array(color: Color) -> [f32; 4] {
    [color.r, color.g, color.b, color.a]
}

struct EffectGlobals {
    clock: f32,
    level: f32,
    camera: f32,
    parallax: f32,
    bounds: [f32; 2],
    inv_scale: f32,
    accent: [f32; 4],
    muted: [f32; 4],
    text: [f32; 4],
}

impl EffectGlobals {
    fn bytes(&self) -> [u8; GLOBALS_BYTES as usize] {
        let mut values = [0.0f32; GLOBALS_BYTES as usize / 4];
        values[0] = self.clock;
        values[1] = self.level;
        values[2] = self.camera;
        values[3] = self.parallax;
        values[4] = self.bounds[0];
        values[5] = self.bounds[1];
        values[6] = self.inv_scale;
        values[8..12].copy_from_slice(&self.accent);
        values[12..16].copy_from_slice(&self.muted);
        values[16..20].copy_from_slice(&self.text);
        let mut bytes = [0u8; GLOBALS_BYTES as usize];
        for (index, value) in values.iter().enumerate() {
            bytes[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }
}

struct EffectSlot {
    instances: wgpu::Buffer,
    capacity: u64,
    count: u32,
    uploaded: Option<EffectBatchKey>,
    uniform: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

/// Shared per-renderer effect pipeline and reusable per-batch buffers.
pub struct EffectPipeline {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    slots: Vec<Option<EffectSlot>>,
}

impl EffectPipeline {
    fn slot(&mut self, device: &wgpu::Device, index: usize) -> &mut EffectSlot {
        if self.slots.len() <= index {
            self.slots.resize_with(index + 1, || None);
        }
        if self.slots[index].is_none() {
            let uniform = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("v1vid stage effect globals"),
                size: GLOBALS_BYTES,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("v1vid stage effect globals group"),
                layout: &self.layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                }],
            });
            let instances = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("v1vid stage effect instances"),
                size: MIN_BATCH_BYTES,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.slots[index] = Some(EffectSlot {
                instances,
                capacity: MIN_BATCH_BYTES,
                count: 0,
                uploaded: None,
                uniform,
                bind_group,
            });
        }
        self.slots[index].as_mut().expect("initialized above")
    }
}

impl Pipeline for EffectPipeline {
    fn new(device: &wgpu::Device, _queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("v1vid stage effect shader"),
            source: wgpu::ShaderSource::Wgsl(EFFECT_WGSL.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("v1vid stage effect globals layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("v1vid stage effect layout"),
            bind_group_layouts: &[&layout],
            push_constant_ranges: &[],
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("v1vid stage effect pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                buffers: &[wgpu::VertexBufferLayout {
                    array_stride: INSTANCE_BYTES,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![
                        0 => Float32x4,
                        1 => Float32x4,
                        2 => Float32x4,
                        3 => Float32x4,
                        4 => Float32x4
                    ],
                }],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..wgpu::PrimitiveState::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });
        Self {
            pipeline,
            layout,
            slots: Vec::new(),
        }
    }
}

const EFFECT_WGSL: &str = r#"
struct Globals {
    clock: f32,
    level: f32,
    camera: f32,
    parallax: f32,
    bounds: vec2<f32>,
    inv_scale: f32,
    padding: f32,
    accent: vec4<f32>,
    muted: vec4<f32>,
    text: vec4<f32>,
};

@group(0) @binding(0) var<uniform> globals: Globals;

struct Instance {
    @location(0) anchor_offset: vec4<f32>,
    @location(1) shape: vec4<f32>,
    @location(2) motion: vec4<f32>,
    @location(3) ring: vec4<f32>,
    @location(4) color: vec4<f32>,
};

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) shape: vec4<f32>,
    @location(2) style: vec4<f32>,
    @location(3) glow: vec4<f32>,
    @location(4) aa: f32,
};

@vertex
fn vs(@builtin(vertex_index) index: u32, instance: Instance) -> VsOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(-1.0, 1.0),
        vec2<f32>(-1.0, 1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
    );
    let corner = corners[index];

    let radius = instance.shape.x;
    let opacity = instance.shape.y;
    let wobble = instance.shape.z;
    let response = instance.shape.w;
    let spin = instance.motion.x;
    let pulse_amount = instance.motion.y;
    let pulse_hz = instance.motion.z;
    let phase = instance.motion.w;
    let ticks = instance.ring.x;
    let tick_length = instance.ring.y;
    let glow = instance.ring.z;
    let color_kind = instance.ring.w;

    let clock = globals.clock;
    let level = globals.level;
    let bounds = globals.bounds;

    var center_x = bounds.x * 0.5;
    if instance.anchor_offset.x < 0.5 {
        center_x = 48.0 + radius;
    } else if instance.anchor_offset.x > 1.5 {
        center_x = bounds.x - 48.0 - radius;
    }
    var center_y = bounds.y * 0.5;
    if instance.anchor_offset.y < 0.5 {
        center_y = 48.0 + radius;
    } else if instance.anchor_offset.y > 1.5 {
        center_y = bounds.y - 48.0 - radius;
    }
    let center = vec2<f32>(
        center_x + instance.anchor_offset.z,
        center_y + instance.anchor_offset.w + globals.camera * globals.parallax,
    );

    let angle = clock * 6.283185307179586 * spin + phase;
    let pulse = 1.0 + pulse_amount * sin(clock * 6.283185307179586 * pulse_hz);
    let halo_base = radius * (1.05 + wobble * 0.5 + response * level * 0.35);
    let halo_amp = wobble * (0.6 + 0.4 * level);
    let drift = clock * 0.5;
    let halo_extent = halo_base * (1.0 + halo_amp) + 13.0;
    let tick_extent = radius * 0.82 + tick_length * 0.1 + 0.75;
    let extent_local = max(max(radius, halo_extent), tick_extent) + 2.0;
    // `local` stays in pre-pulse coordinates, matching the fragment shader's
    // radius/tick widths; the quad bounds cover the effect after rotation and
    // pulse scaling.
    let local = corner * extent_local;
    let cs = cos(angle);
    let sn = sin(angle);
    let rotated = vec2<f32>(
        local.x * cs - local.y * sn,
        local.x * sn + local.y * cs,
    );
    let world = center + rotated * pulse;
    let ndc = vec2<f32>(
        world.x / bounds.x * 2.0 - 1.0,
        1.0 - world.y / bounds.y * 2.0,
    );

    var color = globals.accent.rgb;
    if color_kind > 0.5 && color_kind < 1.5 {
        color = globals.text.rgb;
    } else if color_kind >= 1.5 && color_kind < 2.5 {
        color = globals.muted.rgb;
    } else if color_kind >= 2.5 {
        color = instance.color.rgb;
    }

    var out: VsOut;
    out.position = vec4<f32>(ndc, 0.0, 1.0);
    out.local = local;
    out.shape = vec4<f32>(radius, halo_base, halo_amp, drift);
    out.style = vec4<f32>(color, opacity);
    out.glow = vec4<f32>(glow, level, ticks, tick_length);
    out.aa = globals.inv_scale;
    return out;
}

@fragment
fn fs(input: VsOut) -> @location(0) vec4<f32> {
    let p = input.local;
    let radius = input.shape.x;
    let halo_base = input.shape.y;
    let halo_amp = input.shape.z;
    let drift = input.shape.w;
    let color = input.style.rgb;
    let opacity = input.style.w;
    let glow = input.glow.x;
    let level = input.glow.y;
    let ticks = input.glow.z;
    let tick_length = input.glow.w;
    let aa = max(input.aa, 0.0001);
    let r = length(p);
    let theta = atan2(p.y, p.x);

    var alpha = 0.0;

    // Hard circle fill.
    let circle_cov = clamp(0.5 - (r - radius) / aa, 0.0, 1.0);
    let a_circle = 0.10 * opacity * circle_cov;
    alpha = a_circle + alpha * (1.0 - a_circle);

    // Hard circle stroke: width 2 logical pixels, centred on the radius.
    let stroke_cov = clamp(0.5 - (abs(r - radius) - 1.0) / aa, 0.0, 1.0);
    let a_stroke = 0.45 * opacity * stroke_cov;
    alpha = a_stroke + alpha * (1.0 - a_stroke);

    // Tick ring: radial line segments from 0.66r to 0.82r + 0.1 * tick_length.
    if ticks >= 1.0 && r > 0.0001 {
        let sector = 6.283185307179586 / ticks;
        let nearest = round(theta / sector) * sector;
        let delta = theta - nearest;
        let along = r * cos(delta);
        let across = abs(r * sin(delta));
        let inner = radius * 0.66;
        let outer = radius * 0.82 + tick_length * 0.1;
        var tick_dist = 0.0;
        if along < inner {
            let d = along - inner;
            tick_dist = sqrt(d * d + across * across);
        } else if along > outer {
            let d = along - outer;
            tick_dist = sqrt(d * d + across * across);
        } else {
            tick_dist = across;
        }
        let tick_cov = clamp(0.5 - (tick_dist - 0.75) / aa, 0.0, 1.0);
        let a_tick = 0.55 * opacity * tick_cov;
        alpha = a_tick + alpha * (1.0 - a_tick);
    }

    // Wavy halo contour and its translucent fill.
    let lobes = 0.6 * sin(3.0 * theta + drift)
        + 0.3 * sin(5.0 * theta - drift * 0.8 + 1.3)
        + 0.1 * sin(7.0 * theta + 2.1);
    let halo_radius = halo_base * (1.0 + halo_amp * lobes);
    let halo_cov = clamp(0.5 - (r - halo_radius) / aa, 0.0, 1.0);
    let a_halo = (0.04 + 0.08 * level) * opacity * halo_cov;
    alpha = a_halo + alpha * (1.0 - a_halo);

    // Six widening strokes approximate the soft glow.
    var layer: i32 = 0;
    loop {
        if layer >= 6 {
            break;
        }
        let t = f32(layer) / 5.0;
        let width = 2.0 + 24.0 * (1.0 - t);
        let glow_cov = clamp(0.5 - (abs(r - halo_radius) - width * 0.5) / aa, 0.0, 1.0);
        let a_layer = opacity * glow * 0.10 * (1.0 - t * 0.7) * glow_cov;
        alpha = a_layer + alpha * (1.0 - a_layer);
        layer = layer + 1;
    }

    return vec4<f32>(color, alpha);
}
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage::scene::{Element, Layer};

    #[test]
    fn scene_batches_follow_contiguous_runs_and_generation() {
        let effect = EffectElement::default();
        let text = crate::stage::scene::TextElement::default();
        let scene = Scene {
            layers: vec![Layer {
                parallax: 0.25,
                elements: vec![
                    Element::Effect(effect.clone()),
                    Element::Effect(EffectElement {
                        opacity: 0.0,
                        ..EffectElement::default()
                    }),
                    Element::Text(text),
                    Element::Effect(effect.clone()),
                ],
            }],
            ..Scene::default()
        };
        let batches = EffectBatch::for_scene(&scene, 7);
        assert_eq!(batches.len(), 2);
        assert_eq!(
            batches[0].key,
            EffectBatchKey {
                generation: 7,
                index: 0
            }
        );
        assert_eq!(
            batches[1].key,
            EffectBatchKey {
                generation: 7,
                index: 1
            }
        );
        assert_eq!(batches[0].len(), 1);
        assert_eq!(batches[1].len(), 1);
        assert_eq!(batches[0].parallax, 0.25);
        assert_eq!(batches[0].instances[0].shape[0], effect.radius);
    }

    #[test]
    fn globals_bytes_have_the_wgsl_uniform_layout() {
        let globals = EffectGlobals {
            clock: 1.5,
            level: 0.5,
            camera: 12.0,
            parallax: 0.25,
            bounds: [800.0, 600.0],
            inv_scale: 0.5,
            accent: [1.0, 0.2, 0.3, 1.0],
            muted: [0.8, 0.8, 0.8, 1.0],
            text: [0.9, 0.9, 0.9, 1.0],
        };
        let bytes = globals.bytes();
        assert_eq!(bytes.len(), 80);
        let read =
            |index: usize| f32::from_le_bytes(bytes[index * 4..index * 4 + 4].try_into().unwrap());
        assert_eq!([read(0), read(1), read(2), read(3)], [1.5, 0.5, 12.0, 0.25]);
        assert_eq!([read(4), read(5), read(6)], [800.0, 600.0, 0.5]);
        assert_eq!([read(8), read(9), read(10)], [1.0, 0.2, 0.3]);
        assert_eq!([read(16), read(17), read(18)], [0.9, 0.9, 0.9]);
    }

    #[test]
    fn one_batch_collects_visible_effects_with_static_parameters() {
        let visible = EffectElement {
            anchor: crate::stage::scene::Anchor {
                h: Horizontal::Right,
                v: Vertical::Bottom,
                dx: 12.0,
                dy: -4.0,
            },
            opacity: 0.6,
            ..EffectElement::default()
        };
        let batch = EffectBatch::single(&visible, 0.5);
        assert_eq!(batch.len(), 1);
        let instance = batch.instances[0];
        assert_eq!(instance.anchor_offset, [2.0, 2.0, 12.0, -4.0]);
        assert_eq!(instance.shape[0], visible.radius);
        assert_eq!(instance.shape[1], 0.6);
        assert_eq!(batch.parallax, 0.5);
    }

    #[test]
    fn an_invisible_effect_produces_no_instance() {
        let invisible = EffectElement {
            opacity: 0.0,
            ..EffectElement::default()
        };
        assert!(EffectBatch::single(&invisible, 0.0).is_empty());
    }

    #[test]
    fn effect_program_borrows_the_cached_batch() {
        let effect = EffectElement::default();
        let batch = EffectBatch::single(&effect, 0.4);
        let program = EffectProgram {
            batch: &batch,
            slot: 3,
            clock: 2.0,
            level: 0.3,
            camera: 8.0,
            accent: Color::from_rgb(1.0, 0.25, 0.15),
            muted: Color::from_rgb(0.8, 0.8, 0.8),
            text: Color::from_rgb(0.9, 0.9, 0.9),
        };
        let primitive = <EffectProgram as shader::Program<()>>::draw(
            &program,
            &(),
            iced::mouse::Cursor::Unavailable,
            Rectangle::new(iced::Point::ORIGIN, iced::Size::new(800.0, 600.0)),
        );
        assert_eq!(primitive.slot, 3);
        assert_eq!(primitive.batch.key, batch.key);
        assert_eq!(primitive.batch.len(), 1);
        assert_eq!(primitive.clock, 2.0);
    }
}
