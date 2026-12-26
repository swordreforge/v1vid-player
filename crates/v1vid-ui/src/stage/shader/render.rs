//! wgpu/iced shader pipeline, render targets and channel textures.

use super::*;

/// One recorded draw of the background shader.
#[derive(Debug, Clone)]
pub struct BackgroundPrimitive {
    pub(super) spec: Arc<ShaderSpec>,
    pub(super) globals: Globals,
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
        let size = (
            (bounds.width * scale).round().max(1.0) as u32,
            (bounds.height * scale).round().max(1.0) as u32,
        );

        // A scene or scale change makes a new key; entries for the old one
        // hold full-size textures and would otherwise live for the whole
        // session.
        pipeline.entries.retain(|key, _| *key == self.spec.key);

        let format = pipeline.format;
        let BackgroundPipeline {
            entries,
            blit,
            channel_cache,
            ..
        } = pipeline;
        let entry = entries
            .entry(self.spec.key)
            .or_insert_with(|| Entry::new(device, format, &self.spec, blit));

        let buffer_size = buffer_extent(size, self.spec.buffer_scale);
        let image_size = image_extent(size, self.spec.image_scale);
        if entry.size != size || entry.buffer_size != buffer_size || entry.image_size != image_size
        {
            entry.resize(
                device,
                size,
                self.spec.buffer_scale,
                self.spec.image_scale,
                blit,
            );
        }

        let mut globals = self.globals;
        entry.prepare_passes(device, queue, &self.spec, &mut globals, channel_cache);
        channel_cache.prune();
    }

    fn draw(&self, _pipeline: &Self::Pipeline, _render_pass: &mut wgpu::RenderPass<'_>) -> bool {
        // The passes need their own render passes, so iced calls `render`.
        false
    }

    fn render(
        &self,
        pipeline: &Self::Pipeline,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        clip_bounds: &Rectangle<u32>,
    ) {
        let Some(entry) = pipeline.entries.get(&self.spec.key) else {
            return;
        };

        // Each persistent target that `prepare_passes` marked dirty is drawn
        // again; passes whose inputs did not change keep their previous
        // pixels and are skipped.
        for slot in 0..4 {
            if !entry.run_buffers[slot] {
                continue;
            }
            let (Some(pass), Some(target)) = (&entry.buffers[slot], &entry.targets[slot]) else {
                continue;
            };

            // Feedback: keep the previous frame in the scratch texture so the
            // pass can sample it while overwriting the target. Rendering with
            // `Load` lets alpha blending accumulate into trails.
            let feedback = if let Some((scratch, _)) = &target.scratch {
                encoder.copy_texture_to_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &target.texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyTextureInfo {
                        texture: scratch,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::Extent3d {
                        width: entry.buffer_size.0,
                        height: entry.buffer_size.1,
                        depth_or_array_layers: target.depth,
                    },
                );
                true
            } else {
                false
            };

            let load = if feedback {
                wgpu::LoadOp::Load
            } else {
                wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
            };

            // A volume target renders one slice per pass: the attachment
            // names the slice, and the uniform offset carries `iSlice`.
            for slice in 0..target.depth {
                let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("v1vid stage shader buffer"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &target.view,
                        resolve_target: None,
                        depth_slice: (target.depth > 1).then_some(slice),
                        ops: wgpu::Operations {
                            load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                render_pass.set_pipeline(&pass.pipeline);
                let offset = (u64::from(slice) * pass.slice_stride) as u32;
                render_pass.set_bind_group(0, &pass.bind_group, &[offset]);
                render_pass.draw(0..3, 0..1);
            }
        }

        // Below 1.0 the image pass draws into an offscreen texture and a linear
        // blit puts it on the surface. The offscreen is cleared first, so the
        // pass blends onto transparent and the blit's premultiplied blend lands
        // the same pixels the direct path would have written.
        let offscreen = entry.image_target.is_some();
        let (image_view, image_x, image_y, image_w, image_h) = match &entry.image_target {
            Some((_, view)) => (view, 0, 0, entry.image_size.0, entry.image_size.1),
            None => (
                target,
                clip_bounds.x,
                clip_bounds.y,
                clip_bounds.width,
                clip_bounds.height,
            ),
        };
        if entry.run_image {
            let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("v1vid stage shader image"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: image_view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: if offscreen {
                            wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
                        } else {
                            wgpu::LoadOp::Load
                        },
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            render_pass.set_viewport(
                image_x as f32,
                image_y as f32,
                image_w as f32,
                image_h as f32,
                0.0,
                1.0,
            );
            render_pass.set_scissor_rect(image_x, image_y, image_w, image_h);
            render_pass.set_pipeline(&entry.image.pipeline);
            render_pass.set_bind_group(0, &entry.image.bind_group, &[0]);
            render_pass.draw(0..3, 0..1);
        }

        if let Some(bind) = &entry.image_bind {
            let mut blit_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("v1vid stage image upscale"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            blit_pass.set_viewport(
                clip_bounds.x as f32,
                clip_bounds.y as f32,
                clip_bounds.width as f32,
                clip_bounds.height as f32,
                0.0,
                1.0,
            );
            blit_pass.set_scissor_rect(
                clip_bounds.x,
                clip_bounds.y,
                clip_bounds.width,
                clip_bounds.height,
            );
            blit_pass.set_pipeline(&pipeline.blit.pipeline);
            blit_pass.set_bind_group(0, bind, &[]);
            blit_pass.draw(0..3, 0..1);
        }
    }
}

/// Shared per-renderer state, keyed by the whole shader.
pub struct BackgroundPipeline {
    pub(super) format: wgpu::TextureFormat,
    pub(super) entries: HashMap<u64, Entry>,
    pub(super) blit: Blit,
    /// Shared channel textures keyed by their full sampling spec. All passes
    /// and any newly recompiled scene referencing the same image/noise reuse
    /// one decoded upload until no pass holds it.
    pub(super) channel_cache: ChannelCache,
}

#[derive(Default)]
pub(super) struct ChannelCache {
    pub(super) textures: HashMap<ChannelSpec, Arc<ChannelTexture>>,
}

impl ChannelCache {
    pub(super) fn resolve(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        spec: &ChannelSpec,
    ) -> Arc<ChannelTexture> {
        self.textures
            .entry(spec.clone())
            .or_insert_with(|| Arc::new(ChannelTexture::from_spec(device, Some(queue), spec)))
            .clone()
    }

    /// Drops textures no pass runtime still references.
    pub(super) fn prune(&mut self) {
        self.textures
            .retain(|_, texture| Arc::strong_count(texture) > 1);
    }
}

/// Upscales the offscreen image pass onto the surface with linear filtering.
pub(super) struct Blit {
    pub(super) layout: wgpu::BindGroupLayout,
    pub(super) pipeline: wgpu::RenderPipeline,
    pub(super) sampler: wgpu::Sampler,
}

const BLIT_WGSL: &str = r#"
struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) index: u32) -> VsOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0),
    );
    var uvs = array<vec2<f32>, 3>(
        vec2<f32>(0.0, 1.0), vec2<f32>(2.0, 1.0), vec2<f32>(0.0, -1.0),
    );
    var out: VsOut;
    out.position = vec4<f32>(positions[index], 0.0, 1.0);
    out.uv = uvs[index];
    return out;
}

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var source_sampler: sampler;

@fragment
fn fs(input: VsOut) -> @location(0) vec4<f32> {
    return textureSample(source, source_sampler, input.uv);
}
"#;

impl Blit {
    pub(super) fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("v1vid stage blit bindings"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("v1vid stage blit"),
            source: wgpu::ShaderSource::Wgsl(BLIT_WGSL.into()),
        });
        // The offscreen holds premultiplied colour: the image pass blends onto
        // transparent with `SrcAlpha`, so compositing it with `One` lands the
        // same pixels on the surface as the direct path.
        let blend = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
        };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("v1vid stage blit pipeline"),
            layout: Some(
                &device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("v1vid stage blit layout"),
                    bind_group_layouts: &[&layout],
                    push_constant_ranges: &[],
                }),
            ),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(blend),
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
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("v1vid stage blit sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..wgpu::SamplerDescriptor::default()
        });

        Self {
            layout,
            pipeline,
            sampler,
        }
    }
}

impl Pipeline for BackgroundPipeline {
    fn new(device: &wgpu::Device, _queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        Self {
            format,
            entries: HashMap::new(),
            blit: Blit::new(device, format),
            channel_cache: ChannelCache::default(),
        }
    }
}

pub(super) struct ChannelTexture {
    pub(super) spec: ChannelSpec,
    /// Kept alive next to the view; wgpu views hold the texture too.
    pub(super) _texture: wgpu::Texture,
    pub(super) view: wgpu::TextureView,
    pub(super) sampler: wgpu::Sampler,
    pub(super) size: [f32; 4],
    /// False when the texture was built without a queue and still has its
    /// pixels to write. `prepare` uploads it on the next frame.
    pub(super) uploaded: bool,
}

pub(super) struct PassRuntime {
    pub(super) pipeline: wgpu::RenderPipeline,
    /// Built from this pass's channel dimensions; a volume binds as a 3D view.
    pub(super) layout: wgpu::BindGroupLayout,
    pub(super) uniform: wgpu::Buffer,
    /// Slices this pass writes; 1 for the image pass and 2D buffers.
    pub(super) depth: u32,
    /// Byte offset between two slices' globals, from the device's alignment.
    pub(super) slice_stride: u64,
    pub(super) channels: Vec<Arc<ChannelTexture>>,
    pub(super) bind_group: wgpu::BindGroup,
    /// Target generation the cached bind group was built against.
    pub(super) bind_group_targets: Option<u64>,
    /// Buffer slot this pass renders to, if it is a buffer.
    pub(super) slot: Option<usize>,
}

/// A buffer's render target, plus a scratch copy when it samples itself.
///
/// A volume target is a 3D texture. Its slices are rendered one at a time by
/// attaching the 3D view with `depth_slice`, since a 3D texture cannot have a
/// 2D view of a single layer.
pub(super) struct BufferTarget {
    pub(super) texture: wgpu::Texture,
    pub(super) view: wgpu::TextureView,
    pub(super) depth: u32,
    pub(super) scratch: Option<(wgpu::Texture, wgpu::TextureView)>,
}

pub(super) struct Entry {
    pub(super) format: wgpu::TextureFormat,
    /// Window size in physical pixels.
    pub(super) size: (u32, u32),
    /// Offscreen size after `buffer_scale`.
    pub(super) buffer_size: (u32, u32),
    pub(super) buffer_scale: f32,
    /// Image pass size after `image_scale`; the window size at 1.0.
    pub(super) image_size: (u32, u32),
    pub(super) image_scale: f32,
    /// Offscreen image target and its upscale bind group. Created below 1.0
    /// for upscaling, or at 1.0 too when a static image can be cached and
    /// blitted instead of re-running its shader every frame.
    pub(super) image_target: Option<(wgpu::Texture, wgpu::TextureView)>,
    pub(super) image_bind: Option<wgpu::BindGroup>,
    pub(super) buffers: [Option<PassRuntime>; 4],
    /// Slices each buffer renders into, from the spec.
    pub(super) buffer_depths: [u32; 4],
    pub(super) image: PassRuntime,
    pub(super) targets: [Option<BufferTarget>; 4],
    /// A buffer that samples itself keeps the previous frame and blends.
    pub(super) feedback: [bool; 4],
    /// Effective inputs of each buffer pass, including buffers it samples.
    pub(super) buffer_deps: [PassDeps; 4],
    /// Effective inputs of the image pass, including its sampled buffers.
    pub(super) image_deps: PassDeps,
    /// A clock/level-independent image can be kept in its offscreen target
    /// and blitted on later frames without re-running the fragment shader.
    pub(super) cache_image: bool,
    /// Bumped whenever the persistent targets are recreated, invalidating
    /// cached bind groups.
    pub(super) targets_version: u64,
    /// Whether each persistent target currently holds a rendered frame.
    pub(super) valid_buffers: [bool; 4],
    pub(super) image_valid: bool,
    /// `(iTime, iLevel)` the previous prepare saw. Within one entry the
    /// channels and the size are fixed until a resize, so equal values mean a
    /// pass that reads them would produce the same pixels again.
    pub(super) last_inputs: Option<(f32, f32)>,
    /// Previous `iTime`, for `iTimeDelta` and `iFrameRate`.
    pub(super) last_clock: Option<f32>,
    /// Set by `prepare_passes` and read by `render`: which passes need to
    /// draw this frame and which targets already hold the current pixels.
    pub(super) run_buffers: [bool; 4],
    pub(super) run_image: bool,
}

/// Offscreen size for a window size and scale, never zero.
pub(super) fn buffer_extent((width, height): (u32, u32), scale: f32) -> (u32, u32) {
    let scale = scale.clamp(0.25, 1.0);
    (
        ((width as f32 * scale).round() as u32).max(1),
        ((height as f32 * scale).round() as u32).max(1),
    )
}

/// Render size of the image pass for a window size and scale.
pub(super) fn image_extent((width, height): (u32, u32), scale: f32) -> (u32, u32) {
    let scale = scale.clamp(MIN_IMAGE_SCALE, 1.0);
    (
        ((width as f32 * scale).round() as u32).max(1),
        ((height as f32 * scale).round() as u32).max(1),
    )
}

impl Entry {
    pub(super) fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        spec: &ShaderSpec,
        blit: &Blit,
    ) -> Self {
        let mut buffers: [Option<PassRuntime>; 4] = [None, None, None, None];
        let mut feedback = [false; 4];
        for (slot, pass) in spec.buffers.iter().enumerate() {
            if let Some(pass) = pass {
                feedback[slot] = pass.channels.iter().any(
                    |channel| matches!(channel.key, ChannelKey::Buffer(sampled) if sampled == slot),
                );
                buffers[slot] = Some(PassRuntime::new(
                    device,
                    format,
                    pass,
                    Some(slot),
                    spec.buffer_depths[slot],
                ));
            }
        }
        let image = PassRuntime::new(device, format, &spec.image, None, 1);
        let (buffer_deps, image_deps) = effective_deps(spec);
        let cache_image = !image_deps.clock && !image_deps.level;

        let mut entry = Self {
            format,
            size: (0, 0),
            buffer_size: (0, 0),
            buffer_scale: spec.buffer_scale,
            image_size: (0, 0),
            image_scale: spec.image_scale,
            image_target: None,
            image_bind: None,
            buffers,
            buffer_depths: spec.buffer_depths,
            image,
            targets: [None, None, None, None],
            feedback,
            buffer_deps,
            image_deps,
            cache_image,
            targets_version: 0,
            valid_buffers: [false; 4],
            image_valid: false,
            last_inputs: None,
            last_clock: None,
            run_buffers: [false; 4],
            run_image: true,
        };
        entry.resize(device, (1, 1), spec.buffer_scale, spec.image_scale, blit);
        entry
    }

    /// Recreates the offscreen textures; bind groups are rebuilt in
    /// `prepare_passes`.
    pub(super) fn resize(
        &mut self,
        device: &wgpu::Device,
        size: (u32, u32),
        scale: f32,
        image_scale: f32,
        blit: &Blit,
    ) {
        let buffer_size = buffer_extent(size, scale);
        let image_size = image_extent(size, image_scale);
        if self.size == size && self.buffer_size == buffer_size && self.image_size == image_size {
            // Two scales can round to the same extent; remember the new one
            // so `prepare` does not ask for this resize on every frame.
            self.buffer_scale = scale;
            self.image_scale = image_scale;
            return;
        }

        self.size = size;
        self.buffer_size = buffer_size;
        self.buffer_scale = scale;
        self.image_size = image_size;
        self.image_scale = image_scale;
        self.targets_version = self.targets_version.wrapping_add(1);

        for slot in 0..4 {
            if self.buffers[slot].is_none() {
                continue;
            }
            let depth = self.buffer_depths[slot].max(1);
            let texture = buffer_texture(
                device,
                self.format,
                buffer_size,
                depth,
                wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
            );
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let scratch = self.feedback[slot].then(|| {
                let texture = buffer_texture(
                    device,
                    self.format,
                    buffer_size,
                    depth,
                    wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                );
                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                (texture, view)
            });
            self.targets[slot] = Some(BufferTarget {
                texture,
                view,
                depth,
                scratch,
            });
        }

        if image_scale < 1.0 || self.cache_image {
            let texture = buffer_texture(
                device,
                self.format,
                image_size,
                1,
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            );
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("v1vid stage image upscale"),
                layout: &blit.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&blit.sampler),
                    },
                ],
            });
            self.image_target = Some((texture, view));
            self.image_bind = Some(bind);
        } else {
            self.image_target = None;
            self.image_bind = None;
        }
        self.valid_buffers = [false; 4];
        self.image_valid = false;

        // Fresh textures are empty, so the chain has to run once more even if
        // the clock has not moved.
        self.last_inputs = None;
    }

    pub(super) fn prepare_passes(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        spec: &ShaderSpec,
        globals: &mut Globals,
        channel_cache: &mut ChannelCache,
    ) {
        globals.resolution = [self.size.0 as f32, self.size.1 as f32];
        globals.frame = (globals.time * 60.0) as i32;

        let (delta, rate) = clock_delta(self.last_clock, globals.time);
        self.last_clock = Some(globals.time);
        globals.time_delta = delta;
        globals.frame_rate = rate;
        globals.channel_time = [globals.time; 4];

        // Buffers see their own size in `iResolution` and in the channel
        // resolution of the passes that sample them; the image pass keeps the
        // window size.
        let buffer_resolution = [self.buffer_size.0 as f32, self.buffer_size.1 as f32];
        let buffer_size = [buffer_resolution[0], buffer_resolution[1], 1.0, 0.0];

        let inputs = (globals.time, globals.level);
        let time_changed = self.last_inputs.is_none_or(|(time, _)| time != inputs.0);
        let level_changed = self.last_inputs.is_none_or(|(_, level)| level != inputs.1);
        self.last_inputs = Some(inputs);

        // A changed file/cover channel can change any pass (or a buffer
        // feeding another pass) while the clock and level stay identical.
        // Force one full chain run so cached/static targets cannot keep the
        // previous texture's pixels.
        let force_channels = self.image.channels_dirty(&spec.image)
            || self
                .buffers
                .iter()
                .zip(&spec.buffers)
                .any(|(runtime, pass)| match (runtime, pass) {
                    (Some(runtime), Some(pass)) => runtime.channels_dirty(pass),
                    _ => false,
                });

        for slot in 0..4 {
            if self.buffers[slot].is_none() {
                self.run_buffers[slot] = false;
                continue;
            }
            let Some(pass) = spec.buffers[slot].as_ref() else {
                self.run_buffers[slot] = false;
                continue;
            };
            let needs = force_channels
                || pass_runs(
                    self.valid_buffers[slot],
                    self.buffer_deps[slot],
                    time_changed,
                    level_changed,
                );
            self.run_buffers[slot] = needs;
            if !needs {
                continue;
            }

            let runtime = self.buffers[slot].as_mut().expect("checked above");
            let mut pass_globals = *globals;
            pass_globals.resolution = buffer_resolution;
            runtime.prepare(
                device,
                queue,
                pass,
                &mut pass_globals,
                &self.targets,
                buffer_size,
                &self.buffer_depths,
                self.targets_version,
                channel_cache,
            );
            self.valid_buffers[slot] = true;
        }

        let needs_image = force_channels
            || self.image_target.is_none()
            || pass_runs(
                self.image_valid,
                self.image_deps,
                time_changed,
                level_changed,
            );
        self.run_image = needs_image;
        if needs_image {
            let mut image_globals = *globals;
            image_globals.flip = 1.0;
            if spec.image_scale < 1.0 {
                image_globals.resolution = [self.image_size.0 as f32, self.image_size.1 as f32];
            }
            self.image.prepare(
                device,
                queue,
                &spec.image,
                &mut image_globals,
                &self.targets,
                buffer_size,
                &self.buffer_depths,
                self.targets_version,
                channel_cache,
            );
            self.image_valid = true;
        }
    }
}

impl PassRuntime {
    pub(super) fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        pass: &PassSpec,
        slot: Option<usize>,
        depth: u32,
    ) -> Self {
        let depth = depth.max(1);
        // Each slice needs its own `iSlice`, and a dynamic offset has to be a
        // multiple of the device's uniform alignment.
        let slice_stride = u64::from(
            device
                .limits()
                .min_uniform_buffer_offset_alignment
                .max(GLOBALS_BYTES as u32),
        );
        let depths = channel_depths(&pass.channels);
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("v1vid stage shader bindings"),
            entries: &bind_group_entries(&depths),
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("v1vid stage shader pass"),
            source: wgpu::ShaderSource::Wgsl(pass.wgsl.as_str().into()),
        });

        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("v1vid stage shader uniforms"),
            size: u64::from(depth) * slice_stride,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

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

        let channels = pass
            .channels
            .iter()
            .map(|spec| Arc::new(ChannelTexture::from_spec(device, None, spec)))
            .collect::<Vec<_>>();
        let bind_group = make_bind_group(
            device,
            &layout,
            &uniform,
            &channels,
            &[None, None, None, None],
            slot,
        );

        Self {
            pipeline,
            layout,
            uniform,
            depth,
            slice_stride,
            channels,
            bind_group,
            bind_group_targets: None,
            slot,
        }
    }

    pub(super) fn channels_dirty(&self, pass: &PassSpec) -> bool {
        pass.channels.iter().enumerate().any(|(index, spec)| {
            self.channels
                .get(index)
                .is_none_or(|channel| channel.spec != *spec || !channel.uploaded)
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pass: &PassSpec,
        globals: &mut Globals,
        targets: &[Option<BufferTarget>; 4],
        buffer_size: [f32; 4],
        buffer_depths: &[u32; 4],
        targets_version: u64,
        channel_cache: &mut ChannelCache,
    ) {
        let mut channels_changed = false;
        for (index, spec) in pass.channels.iter().enumerate() {
            let channel = &self.channels[index];
            if channel.spec != *spec || !channel.uploaded {
                self.channels[index] = channel_cache.resolve(device, queue, spec);
                channels_changed = true;
            }
        }

        for (index, spec) in pass.channels.iter().enumerate() {
            globals.channels[index] = match spec.key {
                ChannelKey::Buffer(slot) => [
                    buffer_size[0],
                    buffer_size[1],
                    buffer_depths[slot].max(1) as f32,
                    0.0,
                ],
                _ => self.channels[index].size,
            };
        }
        // One globals block per slice, so the render loop can hand each slice
        // its own `iSlice` through a dynamic offset.
        for slice in 0..self.depth {
            let mut per_slice = *globals;
            per_slice.slice = slice as f32;
            queue.write_buffer(
                &self.uniform,
                u64::from(slice) * self.slice_stride,
                &per_slice.bytes(),
            );
        }

        // The bind group only changes with a channel texture or a resized
        // target; keep it across frames instead of recreating it every time.
        if channels_changed || self.bind_group_targets != Some(targets_version) {
            self.bind_group = make_bind_group(
                device,
                &self.layout,
                &self.uniform,
                &self.channels,
                targets,
                self.slot,
            );
            self.bind_group_targets = Some(targets_version);
        }
    }
}

pub(super) fn make_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniform: &wgpu::Buffer,
    channels: &[Arc<ChannelTexture>],
    targets: &[Option<BufferTarget>; 4],
    pass_slot: Option<usize>,
) -> wgpu::BindGroup {
    let mut entries = vec![wgpu::BindGroupEntry {
        binding: 0,
        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
            buffer: uniform,
            offset: 0,
            size: wgpu::BufferSize::new(GLOBALS_BYTES as u64),
        }),
    }];

    for (index, channel) in channels.iter().enumerate() {
        let base = 1 + index as u32 * 2;
        let view = match channel.spec.key {
            ChannelKey::Buffer(slot) => match targets[slot].as_ref() {
                // A pass reading itself sees the previous frame, which lives
                // in the scratch copy; the target is being overwritten.
                Some(target) if pass_slot == Some(slot) => target
                    .scratch
                    .as_ref()
                    .map_or(&target.view, |(_, view)| view),
                Some(target) => &target.view,
                None => &channel.view,
            },
            _ => &channel.view,
        };
        entries.push(wgpu::BindGroupEntry {
            binding: base,
            resource: wgpu::BindingResource::TextureView(view),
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

impl ChannelTexture {
    pub(super) fn from_spec(
        device: &wgpu::Device,
        queue: Option<&wgpu::Queue>,
        spec: &ChannelSpec,
    ) -> Self {
        let texels = match &spec.key {
            // A volume is one image holding its slices stacked top to bottom,
            // so the scene only needs a depth next to an ordinary file.
            ChannelKey::File(path) if spec.depth > 1 => read_volume(path, spec.depth),
            ChannelKey::File(path) => read_image(path),
            ChannelKey::Noise => {
                let (size, data) = noise_texture();
                Some(Texels {
                    width: size.width,
                    height: size.height,
                    depth: 1,
                    data: data.clone(),
                })
            }
            // Buffer channels bind the buffer target; the placeholder keeps
            // the slot's texture valid if the target is missing.
            ChannelKey::None | ChannelKey::Buffer(_) => None,
        };

        let (width, height, depth) = texels.as_ref().map_or((1, 1, spec.depth.max(1)), |texels| {
            (texels.width, texels.height, texels.depth)
        });
        let texture = texture_of(device, width, height, depth);

        // Without a queue the texture stays a placeholder; `prepare` sees the
        // flag and rebuilds the channel with one.
        let uploaded = texels.is_none() || queue.is_some();
        if let (Some(queue), Some(texels)) = (queue, texels) {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &texels.data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4 * texels.width),
                    // One slice, not the whole atlas: the upload walks the
                    // buffer slice by slice.
                    rows_per_image: Some(texels.height),
                },
                wgpu::Extent3d {
                    width: texels.width,
                    height: texels.height,
                    depth_or_array_layers: texels.depth,
                },
            );
        }

        let size = texture.size();
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("v1vid stage shader sampler"),
            address_mode_u: address_mode(spec.repeat),
            address_mode_v: address_mode(spec.repeat),
            address_mode_w: address_mode(spec.repeat),
            mag_filter: filter(spec.linear),
            min_filter: filter(spec.linear),
            ..wgpu::SamplerDescriptor::default()
        });

        Self {
            spec: spec.clone(),
            _texture: texture,
            view,
            sampler,
            size: [
                size.width as f32,
                size.height as f32,
                size.depth_or_array_layers as f32,
                0.0,
            ],
            uploaded,
        }
    }
}

/// Decoded texels for one channel: `depth` slices of `width x height`.
pub(super) struct Texels {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) depth: u32,
    pub(super) data: Vec<u8>,
}

pub(super) fn address_mode(repeat: bool) -> wgpu::AddressMode {
    if repeat {
        wgpu::AddressMode::Repeat
    } else {
        wgpu::AddressMode::ClampToEdge
    }
}

pub(super) fn filter(linear: bool) -> wgpu::FilterMode {
    if linear {
        wgpu::FilterMode::Linear
    } else {
        wgpu::FilterMode::Nearest
    }
}

/// Slices per channel, which is what decides 2D or 3D for both the header and
/// the bind group layout.
pub(super) fn channel_depths(channels: &Channels) -> [u32; 4] {
    let mut depths = [1; 4];
    for (index, channel) in channels.iter().enumerate() {
        depths[index] = channel.depth.max(1);
    }
    depths
}

/// One layout per pass: a volume channel is bound as a 3D view, and the
/// layout has to say so or the pipeline is rejected.
pub(super) fn bind_group_entries(depths: &[u32; 4]) -> Vec<wgpu::BindGroupLayoutEntry> {
    let mut entries = vec![wgpu::BindGroupLayoutEntry {
        binding: 0,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            // A volume pass renders one slice at a time, and each slice needs
            // its own `iSlice`. The offsets let one buffer hold them all.
            has_dynamic_offset: true,
            min_binding_size: wgpu::BufferSize::new(GLOBALS_BYTES as u64),
        },
        count: None,
    }];

    for (channel, depth) in depths.iter().enumerate() {
        let channel = channel as u32;
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 1 + channel * 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: if *depth > 1 {
                    wgpu::TextureViewDimension::D3
                } else {
                    wgpu::TextureViewDimension::D2
                },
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

pub(super) fn buffer_texture(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    size: (u32, u32),
    depth: u32,
    usage: wgpu::TextureUsages,
) -> wgpu::Texture {
    let depth = depth.max(1);
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("v1vid stage shader buffer target"),
        size: wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: depth,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: if depth > 1 {
            wgpu::TextureDimension::D3
        } else {
            wgpu::TextureDimension::D2
        },
        format,
        usage,
        view_formats: &[],
    })
}

pub(super) fn texture_of(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    depth: u32,
) -> wgpu::Texture {
    let depth = depth.max(1);
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("v1vid stage shader channel"),
        size: wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: depth,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: if depth > 1 {
            wgpu::TextureDimension::D3
        } else {
            wgpu::TextureDimension::D2
        },
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

/// Decodes a volume: one image whose rows are `depth` slices stacked top to
/// bottom, each `height / depth` rows tall. Rows are reversed inside each
/// slice, so `v = 0` is the bottom of a slice as in 2D; slices keep the file's
/// order, so `w = 0` is the first one.
pub(super) fn read_volume(path: &Path, depth: u32) -> Option<Texels> {
    let image = image::open(path).ok()?.to_rgba8();
    let (width, height) = image.dimensions();
    let depth = depth.max(2);
    if height % depth != 0 {
        return None;
    }
    let slice = height / depth;
    let row_bytes = 4 * width as usize;
    let raw = image.as_raw();
    let mut data = Vec::with_capacity(raw.len());
    for index in 0..depth as usize {
        let first = index * slice as usize * row_bytes;
        let rows = raw.get(first..first + slice as usize * row_bytes)?;
        data.extend(rows.chunks_exact(row_bytes).rev().flatten());
    }
    Some(Texels {
        width,
        height: slice,
        depth,
        data,
    })
}

/// Decodes an image channel with its rows reversed. Shadertoy samples a
/// texture with `v = 0` at the bottom row, and the first row of an upload is
/// the top, so an unflipped file reads upside down.
pub(super) fn read_image(path: &Path) -> Option<Texels> {
    let image = image::open(path).ok()?.to_rgba8();
    let (width, height) = image.dimensions();
    let row_bytes = 4 * width as usize;
    let data = image
        .as_raw()
        .chunks_exact(row_bytes.max(1))
        .rev()
        .flatten()
        .copied()
        .collect();
    Some(Texels {
        width,
        height,
        depth: 1,
        data,
    })
}

pub(super) fn noise_texture() -> &'static (Size<u32>, Vec<u8>) {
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

pub(super) fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x1000_0000_01b3);
    }
    hash
}
