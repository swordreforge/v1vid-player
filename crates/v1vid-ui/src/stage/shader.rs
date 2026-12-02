//! Background shaders: Shadertoy-style GLSL compiled to WGSL at load time.
//!
//! iced's shader widget only draws on the wgpu backend; on the tiny-skia
//! fallback nothing is drawn, which is why the canvas backdrop stays behind
//! it. The shader cannot sample other layers, so it generates its own pixels.
//!
//! A Shadertoy file defines `mainImage(out vec4, in vec2)` and reads
//! `iTime`, `iResolution`, `iFrame`, `iMouse`, `iChannel0`. We prepend those
//! declarations and append the real `main`, then let naga turn the result into
//! WGSL. Naga cannot parse combined `sampler2D` uniforms, so `iChannel0` is a
//! macro over a separate texture and sampler; that is transparent to the
//! shader source.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use iced::wgpu;
use iced::widget::shader::{self, Pipeline, Primitive};
use iced::{Rectangle, Size};

/// Bytes of the uniform block below; std140 layout.
const GLOBALS_BYTES: usize = 112;

/// Header prepended to a Shadertoy source. `iChannel0` is the album cover.
const HEADER: &str = r#"#version 450
layout(location = 0) out vec4 v1vid_color;
layout(binding = 0, std140) uniform Globals {
    vec3 iResolution;
    float iTime;
    float iFrame;
    float iLevel;
    vec4 iMouse;
    vec4 iChannelResolution[4];
};
layout(binding = 1) uniform texture2D iChannel0_texture;
layout(binding = 2) uniform sampler iChannel0_sampler;
#define iChannel0 sampler2D(iChannel0_texture, iChannel0_sampler)
"#;

const FOOTER: &str = r#"
void main() {
    vec4 v1vid_result = vec4(0.0);
    mainImage(v1vid_result, gl_FragCoord.xy);
    v1vid_color = v1vid_result;
}
"#;

/// Vertex stage for a full-screen triangle, prepended to the fragment WGSL.
const VERTEX_WGSL: &str = r#"
struct V1vidVertexOut {
    @builtin(position) position: vec4<f32>,
};

@vertex
fn v1vid_vs(@builtin(vertex_index) index: u32) -> V1vidVertexOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    var out: V1vidVertexOut;
    out.position = vec4<f32>(positions[index], 0.0, 1.0);
    return out;
}
"#;

/// Uniforms handed to the shader each frame.
#[derive(Debug, Clone, Copy, Default)]
pub struct Globals {
    pub resolution: [f32; 2],
    pub time: f32,
    pub frame: f32,
    pub level: f32,
    /// Cover size for `iChannelResolution[0]`.
    pub channel: [f32; 2],
}

impl Globals {
    fn bytes(&self) -> [u8; GLOBALS_BYTES] {
        // std140: vec3 at 0, three floats at 12/16/20, vec4 at 32,
        // vec4[4] at 48. Only channel 0 is filled.
        let mut values = [0.0f32; GLOBALS_BYTES / 4];
        values[0] = self.resolution[0];
        values[1] = self.resolution[1];
        values[2] = 1.0;
        values[3] = self.time;
        values[4] = self.frame;
        values[5] = self.level;
        values[12] = self.channel[0];
        values[13] = self.channel[1];
        values[14] = 1.0;

        let mut bytes = [0u8; GLOBALS_BYTES];
        for (index, value) in values.iter().enumerate() {
            bytes[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }
}

/// Reads and compiles a Shadertoy-style GLSL file.
pub fn load(source: &Path) -> Result<BackgroundShader, String> {
    let text = std::fs::read_to_string(source)
        .map_err(|error| format!("{}: {error}", source.display()))?;
    let wgsl = compile(&text).map_err(|error| format!("{}: {error}", source.display()))?;
    Ok(BackgroundShader::new(wgsl))
}

/// Wraps a Shadertoy source and transpiles it to WGSL.
pub fn compile(source: &str) -> Result<String, String> {
    let wrapped = format!("{HEADER}{source}{FOOTER}");

    let mut frontend = naga::front::glsl::Frontend::default();
    let module = frontend
        .parse(
            &naga::front::glsl::Options {
                stage: naga::ShaderStage::Fragment,
                defines: Default::default(),
            },
            &wrapped,
        )
        .map_err(|error| format!("GLSL: {error:?}"))?;

    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .map_err(|error| format!("GLSL: {error:?}"))?;

    let fragment =
        naga::back::wgsl::write_string(&module, &info, naga::back::wgsl::WriterFlags::empty())
            .map_err(|error| format!("WGSL: {error:?}"))?;

    Ok(format!("{VERTEX_WGSL}\n{fragment}"))
}

/// A compiled background shader, ready to be used as an iced shader program.
#[derive(Debug, Clone)]
pub struct BackgroundShader {
    wgsl: Arc<String>,
    key: u64,
    cover: Option<Cover>,
}

impl BackgroundShader {
    pub fn new(wgsl: String) -> Self {
        let key = fnv1a(wgsl.as_bytes());
        Self {
            wgsl: Arc::new(wgsl),
            key,
            cover: None,
        }
    }

    pub fn wgsl(&self) -> &str {
        &self.wgsl
    }

    /// Sets the image shaders read as `iChannel0`.
    pub fn with_cover(mut self, cover: Option<Cover>) -> Self {
        self.cover = cover;
        self
    }
}

impl<Message> shader::Program<Message> for BackgroundShader {
    type State = ();
    type Primitive = BackgroundPrimitive;

    fn draw(
        &self,
        _state: &Self::State,
        _cursor: iced::mouse::Cursor,
        _bounds: Rectangle,
    ) -> Self::Primitive {
        BackgroundPrimitive {
            wgsl: self.wgsl.clone(),
            key: self.key,
            globals: Globals::default(),
            cover: self.cover.clone(),
        }
    }
}

/// One recorded draw of the background shader.
#[derive(Debug, Clone)]
pub struct BackgroundPrimitive {
    wgsl: Arc<String>,
    key: u64,
    globals: Globals,
    cover: Option<Cover>,
}

impl Primitive for BackgroundPrimitive {
    type Pipeline = BackgroundPipeline;

    fn prepare(
        &self,
        pipeline: &mut Self::Pipeline,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        bounds: &Rectangle,
        viewport: &shader::Viewport,
    ) {
        let scale = viewport.scale_factor();
        let mut globals = self.globals;
        globals.resolution = [bounds.width * scale, bounds.height * scale];

        let entry = pipeline
            .entries
            .entry(self.key)
            .or_insert_with(|| Entry::new(device, pipeline.format, &self.wgsl));

        entry.set_cover(device, queue, self.cover.as_ref());
        queue.write_buffer(&entry.uniforms, 0, &globals.bytes());
    }

    fn draw(&self, pipeline: &Self::Pipeline, render_pass: &mut wgpu::RenderPass<'_>) -> bool {
        let Some(entry) = pipeline.entries.get(&self.key) else {
            return true;
        };

        render_pass.set_pipeline(&entry.pipeline);
        render_pass.set_bind_group(0, &entry.bind_group, &[]);
        render_pass.draw(0..3, 0..1);
        true
    }
}

/// Shared per-renderer state, keyed by the shader source.
pub struct BackgroundPipeline {
    format: wgpu::TextureFormat,
    entries: HashMap<u64, Entry>,
}

impl Pipeline for BackgroundPipeline {
    fn new(_device: &wgpu::Device, _queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        Self {
            format,
            entries: HashMap::new(),
        }
    }
}

struct Entry {
    pipeline: wgpu::RenderPipeline,
    uniforms: wgpu::Buffer,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    bind_group: wgpu::BindGroup,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    cover: Option<Cover>,
}

impl Entry {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat, wgsl: &str) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("v1vid stage shader"),
            source: wgpu::ShaderSource::Wgsl(wgsl.into()),
        });

        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("v1vid stage shader uniforms"),
            size: GLOBALS_BYTES as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("v1vid stage shader sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..wgpu::SamplerDescriptor::default()
        });
        let texture = placeholder_texture(device);
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("v1vid stage shader bindings"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let bind_group = make_bind_group(device, &bind_group_layout, &uniforms, &view, &sampler);

        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("v1vid stage shader layout"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("v1vid stage shader pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("v1vid_vs"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..wgpu::PrimitiveState::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        Self {
            pipeline,
            uniforms,
            layout: bind_group_layout,
            sampler,
            bind_group,
            texture,
            view,
            cover: None,
        }
    }

    /// Uploads the cover when it changed; shaders that do not sample
    /// `iChannel0` keep the 1×1 placeholder.
    fn set_cover(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, cover: Option<&Cover>) {
        if self.cover.as_ref() == cover {
            return;
        }

        let uploaded = cover.and_then(Cover::read);
        let (texture, view) = match uploaded {
            Some((size, data)) => {
                let texture = cover_texture(device, size);
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    &data,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(4 * size.width),
                        rows_per_image: Some(size.height),
                    },
                    wgpu::Extent3d {
                        width: size.width,
                        height: size.height,
                        depth_or_array_layers: 1,
                    },
                );
                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                (texture, view)
            }
            None => {
                let texture = placeholder_texture(device);
                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                (texture, view)
            }
        };

        self.bind_group =
            make_bind_group(device, &self.layout, &self.uniforms, &view, &self.sampler);
        self.texture = texture;
        self.view = view;
        self.cover = cover.cloned();
    }
}

fn make_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniforms: &wgpu::Buffer,
    view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("v1vid stage shader group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: uniforms.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

fn cover_texture(device: &wgpu::Device, size: Size<u32>) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("v1vid stage shader cover"),
        size: wgpu::Extent3d {
            width: size.width.max(1),
            height: size.height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

/// A 1×1 transparent texture for shaders that declare `iChannel0` but do not
/// sample it; binding something is required even then.
fn placeholder_texture(device: &wgpu::Device) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("v1vid stage shader placeholder"),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

/// The cover texture, uploaded when the track changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cover {
    pub path: PathBuf,
}

impl Cover {
    fn read(&self) -> Option<(Size<u32>, Vec<u8>)> {
        let image = image::open(&self.path).ok()?.to_rgba8();
        let size = Size::new(image.width(), image.height());
        Some((size, image.into_raw()))
    }
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x1000_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shadertoy_source_compiles() {
        let wgsl = compile(
            r#"
void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    vec2 uv = fragCoord / iResolution.xy;
    fragColor = vec4(uv, 0.5 + 0.5 * sin(iTime), 1.0);
}
"#,
        )
        .expect("compiles");

        assert!(wgsl.contains("@fragment"), "{wgsl}");
        assert!(wgsl.contains("@vertex"), "{wgsl}");
    }

    #[test]
    fn the_cover_channel_is_wired() {
        let wgsl = compile(
            r#"
void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    fragColor = texture(iChannel0, fragCoord / iResolution.xy);
}
"#,
        )
        .expect("compiles");

        assert!(wgsl.contains("texture_2d"), "{wgsl}");
        assert!(wgsl.contains("sampler"), "{wgsl}");
    }

    #[test]
    fn a_broken_source_reports_an_error() {
        let error = compile("void mainImage(out vec4 c, in vec2 p) { c = ; }").unwrap_err();

        assert!(error.contains("GLSL"), "{error}");
    }
}
