//! Background shaders: Shadertoy-style GLSL compiled to WGSL at load time.
//!
//! iced's shader widget only draws on the wgpu backend; on the tiny-skia
//! fallback nothing is drawn, which is why the canvas backdrop stays behind
//! it. The shader cannot sample other layers, so it generates its own pixels.
//!
//! A Shadertoy file defines `mainImage(out vec4, in vec2)` and reads
//! `iTime`, `iResolution`, `iFrame`, `iMouse`, `iChannelResolution` and
//! `iChannel0..3`. We prepend those declarations and append the real `main`,
//! then let naga turn the result into WGSL. Naga cannot parse combined
//! `sampler2D` uniforms, so each channel is a macro over a separate texture
//! and sampler; that is transparent to the shader source.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use iced::wgpu;
use iced::widget::shader::{self, Pipeline, Primitive};
use iced::{Rectangle, Size};

/// Bytes of the uniform block below; std140 layout.
const GLOBALS_BYTES: usize = 112;

/// Header prepended to a Shadertoy source. Four channels, all optional.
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
layout(binding = 3) uniform texture2D iChannel1_texture;
layout(binding = 4) uniform sampler iChannel1_sampler;
layout(binding = 5) uniform texture2D iChannel2_texture;
layout(binding = 6) uniform sampler iChannel2_sampler;
layout(binding = 7) uniform texture2D iChannel3_texture;
layout(binding = 8) uniform sampler iChannel3_sampler;
#define iChannel0 sampler2D(iChannel0_texture, iChannel0_sampler)
#define iChannel1 sampler2D(iChannel1_texture, iChannel1_sampler)
#define iChannel2 sampler2D(iChannel2_texture, iChannel2_sampler)
#define iChannel3 sampler2D(iChannel3_texture, iChannel3_sampler)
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
    /// `iChannelResolution[0..4]`, each `(width, height, 1, 0)`.
    pub channels: [[f32; 4]; 4],
}

impl Globals {
    fn bytes(&self) -> [u8; GLOBALS_BYTES] {
        // std140: vec3 at 0, three floats at 12/16/20, vec4 at 32,
        // vec4[4] at 48.
        let mut values = [0.0f32; GLOBALS_BYTES / 4];
        values[0] = self.resolution[0];
        values[1] = self.resolution[1];
        values[2] = 1.0;
        values[3] = self.time;
        values[4] = self.frame;
        values[5] = self.level;
        for (index, channel) in self.channels.iter().enumerate() {
            values[12 + index * 4..16 + index * 4].copy_from_slice(channel);
        }

        let mut bytes = [0u8; GLOBALS_BYTES];
        for (index, value) in values.iter().enumerate() {
            bytes[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }
}

/// What a channel samples.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelKey {
    None,
    /// An image file, decoded when the key changes.
    File(PathBuf),
    /// The built-in deterministic noise texture.
    Noise,
}

/// One channel and how it is sampled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelSpec {
    pub key: ChannelKey,
    pub repeat: bool,
    pub linear: bool,
}

impl ChannelSpec {
    pub fn none() -> Self {
        Self {
            key: ChannelKey::None,
            repeat: true,
            linear: true,
        }
    }

    pub fn file(path: impl Into<PathBuf>) -> Self {
        Self {
            key: ChannelKey::File(path.into()),
            repeat: true,
            linear: true,
        }
    }

    pub fn with_sampling(mut self, repeat: bool, linear: bool) -> Self {
        self.repeat = repeat;
        self.linear = linear;
        self
    }
}

/// The four channels, defaulting to empty.
pub type Channels = [ChannelSpec; 4];

pub fn empty_channels() -> Channels {
    [
        ChannelSpec::none(),
        ChannelSpec::none(),
        ChannelSpec::none(),
        ChannelSpec::none(),
    ]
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
    let source = sanitize_source(source);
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

/// Drops directives that only make sense in a standalone GLSL file. Shadertoy
/// sources have no `#version`, but files copied from elsewhere often do, and a
/// second one cannot follow ours. `precision` lines are GLSL ES only.
fn sanitize_source(source: &str) -> String {
    source
        .lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            !trimmed.starts_with("#version") && !trimmed.starts_with("precision ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A compiled background shader, ready to be used as an iced shader program.
#[derive(Debug, Clone)]
pub struct BackgroundShader {
    wgsl: Arc<String>,
    key: u64,
    channels: Channels,
}

impl BackgroundShader {
    pub fn new(wgsl: String) -> Self {
        let key = fnv1a(wgsl.as_bytes());
        Self {
            wgsl: Arc::new(wgsl),
            key,
            channels: empty_channels(),
        }
    }

    pub fn wgsl(&self) -> &str {
        &self.wgsl
    }

    /// Sets the four channels; unused slots are `ChannelSpec::none()`.
    pub fn with_channels(mut self, channels: Channels) -> Self {
        self.channels = channels;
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
            channels: self.channels.clone(),
        }
    }
}

/// One recorded draw of the background shader.
#[derive(Debug, Clone)]
pub struct BackgroundPrimitive {
    wgsl: Arc<String>,
    key: u64,
    globals: Globals,
    channels: Channels,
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

        entry.set_channels(device, queue, &self.channels);
        globals.channels = entry.channel_resolutions();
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

struct ChannelTexture {
    spec: ChannelSpec,
    /// Kept alive next to the view; wgpu views hold the texture too.
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    sampler: wgpu::Sampler,
    size: [f32; 4],
}

struct Entry {
    pipeline: wgpu::RenderPipeline,
    uniforms: wgpu::Buffer,
    layout: wgpu::BindGroupLayout,
    bind_group: wgpu::BindGroup,
    channels: Vec<ChannelTexture>,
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

        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("v1vid stage shader bindings"),
            entries: &bind_group_entries(),
        });

        let channels: Vec<ChannelTexture> = (0..4)
            .map(|_| ChannelTexture::placeholder(device))
            .collect();
        let bind_group = make_bind_group(device, &layout, &uniforms, &channels);

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("v1vid stage shader layout"),
            bind_group_layouts: &[&layout],
            push_constant_ranges: &[],
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("v1vid stage shader pipeline"),
            layout: Some(&pipeline_layout),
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
            layout,
            bind_group,
            channels,
        }
    }

    /// Uploads any channel whose source or sampling changed.
    fn set_channels(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, specs: &Channels) {
        let mut changed = false;
        for (index, spec) in specs.iter().enumerate() {
            if self.channels[index].spec == *spec {
                continue;
            }
            self.channels[index] = ChannelTexture::from_spec(device, Some(queue), spec);
            changed = true;
        }

        if changed {
            self.bind_group = make_bind_group(device, &self.layout, &self.uniforms, &self.channels);
        }
    }

    fn channel_resolutions(&self) -> [[f32; 4]; 4] {
        let mut sizes = [[0.0; 4]; 4];
        for (index, channel) in self.channels.iter().enumerate() {
            sizes[index] = channel.size;
        }
        sizes
    }
}

impl ChannelTexture {
    fn placeholder(device: &wgpu::Device) -> Self {
        Self::from_spec(device, None, &ChannelSpec::none())
    }

    fn from_spec(device: &wgpu::Device, queue: Option<&wgpu::Queue>, spec: &ChannelSpec) -> Self {
        let (texture, data) = match &spec.key {
            ChannelKey::None => (texture_of(device, 1, 1), None),
            ChannelKey::File(path) => match read_image(path) {
                Some((size, data)) => (
                    texture_of(device, size.width, size.height),
                    Some((size, data)),
                ),
                None => (texture_of(device, 1, 1), None),
            },
            ChannelKey::Noise => {
                let (size, data) = noise_texture();
                (
                    texture_of(device, size.width, size.height),
                    Some((*size, data.clone())),
                )
            }
        };

        if let (Some(queue), Some((size, data))) = (queue, data) {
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
        }

        let size = texture.size();
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("v1vid stage shader sampler"),
            address_mode_u: address_mode(spec.repeat),
            address_mode_v: address_mode(spec.repeat),
            mag_filter: filter(spec.linear),
            min_filter: filter(spec.linear),
            ..wgpu::SamplerDescriptor::default()
        });

        Self {
            spec: spec.clone(),
            _texture: texture,
            view,
            sampler,
            size: [size.width as f32, size.height as f32, 1.0, 0.0],
        }
    }
}

fn address_mode(repeat: bool) -> wgpu::AddressMode {
    if repeat {
        wgpu::AddressMode::Repeat
    } else {
        wgpu::AddressMode::ClampToEdge
    }
}

fn filter(linear: bool) -> wgpu::FilterMode {
    if linear {
        wgpu::FilterMode::Linear
    } else {
        wgpu::FilterMode::Nearest
    }
}

fn bind_group_entries() -> Vec<wgpu::BindGroupLayoutEntry> {
    let mut entries = vec![wgpu::BindGroupLayoutEntry {
        binding: 0,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }];

    for channel in 0..4u32 {
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 1 + channel * 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        });
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 2 + channel * 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        });
    }

    entries
}

fn make_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniforms: &wgpu::Buffer,
    channels: &[ChannelTexture],
) -> wgpu::BindGroup {
    let mut entries = vec![wgpu::BindGroupEntry {
        binding: 0,
        resource: uniforms.as_entire_binding(),
    }];
    for (index, channel) in channels.iter().enumerate() {
        let base = 1 + index as u32 * 2;
        entries.push(wgpu::BindGroupEntry {
            binding: base,
            resource: wgpu::BindingResource::TextureView(&channel.view),
        });
        entries.push(wgpu::BindGroupEntry {
            binding: base + 1,
            resource: wgpu::BindingResource::Sampler(&channel.sampler),
        });
    }

    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("v1vid stage shader group"),
        layout,
        entries: &entries,
    })
}

fn texture_of(device: &wgpu::Device, width: u32, height: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("v1vid stage shader channel"),
        size: wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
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

fn read_image(path: &Path) -> Option<(Size<u32>, Vec<u8>)> {
    let image = image::open(path).ok()?.to_rgba8();
    Some((Size::new(image.width(), image.height()), image.into_raw()))
}

/// Deterministic 256×256 noise, generated once per process. It is white
/// noise, not a byte-identical copy of Shadertoy's texture.
fn noise_texture() -> &'static (Size<u32>, Vec<u8>) {
    static NOISE: OnceLock<(Size<u32>, Vec<u8>)> = OnceLock::new();
    NOISE.get_or_init(|| {
        const SIZE: u32 = 256;
        let mut data = Vec::with_capacity((SIZE * SIZE * 4) as usize);
        for y in 0..SIZE {
            for x in 0..SIZE {
                let mut hash = x
                    .wrapping_mul(0x9E37_79B9)
                    .wrapping_add(y.wrapping_mul(0x85EB_CA6B));
                hash ^= hash >> 15;
                hash = hash.wrapping_mul(0xC2B2_AE35);
                hash ^= hash >> 13;
                data.extend_from_slice(&[
                    (hash & 0xff) as u8,
                    ((hash >> 8) & 0xff) as u8,
                    ((hash >> 16) & 0xff) as u8,
                    ((hash >> 24) & 0xff) as u8,
                ]);
            }
        }
        (Size::new(SIZE, SIZE), data)
    })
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
    fn channels_are_wired() {
        let wgsl = compile(
            r#"
void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    vec2 uv = fragCoord / iResolution.xy;
    fragColor = texture(iChannel0, uv) + texture(iChannel1, uv * 2.0);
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

    #[test]
    fn the_channel_resolutions_are_packed_at_std140_offsets() {
        let mut globals = Globals::default();
        globals.channels[0] = [512.0, 256.0, 1.0, 0.0];
        let bytes = globals.bytes();

        let width = f32::from_le_bytes(bytes[48..52].try_into().unwrap());
        let height = f32::from_le_bytes(bytes[52..56].try_into().unwrap());
        assert_eq!((width, height), (512.0, 256.0));
    }
}
