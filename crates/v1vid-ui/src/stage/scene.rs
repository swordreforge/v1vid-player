//! The scene file: what the stage draws and how it moves.
//!
//! The Rust types are the schema. Every field has a default so an older file
//! still loads, and `sanitized` clamps the values that would otherwise reach a
//! filter or an integrator unbounded. Rendering never interprets raw numbers.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::stage::spring::{Ease, Property};

/// Bounds and defaults shared by the schema and the sanitizers.
const MAX_LINE_ADVANCE: f32 = 400.0;
const MAX_PARALLAX: f32 = 2.0;
const MIN_FONT_SIZE: f32 = 8.0;
const MAX_FONT_SIZE: f32 = 200.0;
const DEFAULT_FONT_SIZE: f32 = 34.0;
const DEFAULT_FONT_WEIGHT: u16 = 500;
const MIN_ZOOM: f32 = 0.25;
const MAX_ZOOM: f32 = 4.0;
const DEFAULT_ZOOM: f32 = 1.0;
const DEFAULT_LINE_ADVANCE: f32 = 120.0;
const MAX_ANCHOR_OFFSET: f32 = 4_000.0;
/// The only schema version this build understands. A missing field means 1.
const SCENE_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Scene {
    /// Schema version. Missing in older files, where it reads as 1; a newer
    /// version is rejected instead of loaded with fields silently missing.
    pub version: u32,
    pub background: Background,
    /// Pixels the camera advances per line; `camera_dy = -line × this`.
    pub line_advance: f32,
    /// Pixels the backdrop moves per line of camera travel. The built-in
    /// default is `0.15`; an older file without the field takes
    /// `layers[0].parallax`, which is where the value used to live.
    pub background_parallax: f32,
    /// Bottom to top.
    pub layers: Vec<Layer>,
}

/// The on-disk shape of `Scene`. `background_parallax` is optional so a file
/// written before the field existed can fall back to the first layer instead
/// of drifting to the built-in default.
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct SceneFile {
    version: u32,
    background: Background,
    line_advance: f32,
    background_parallax: Option<f32>,
    layers: Vec<Layer>,
}

impl Default for SceneFile {
    fn default() -> Self {
        let scene = Scene::default();
        Self {
            version: scene.version,
            background: scene.background,
            line_advance: scene.line_advance,
            background_parallax: None,
            layers: scene.layers,
        }
    }
}

impl<'de> Deserialize<'de> for Scene {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let file = SceneFile::deserialize(deserializer)?;
        if file.version != SCENE_VERSION {
            return Err(<D::Error as serde::de::Error>::custom(format!(
                "unsupported scene version {} (this build reads {SCENE_VERSION})",
                file.version
            )));
        }
        let background_parallax = file.background_parallax.unwrap_or_else(|| {
            file.layers
                .first()
                .map_or(default_background_parallax(), |layer| layer.parallax)
        });
        Ok(Self {
            version: file.version,
            background: file.background,
            line_advance: file.line_advance,
            background_parallax,
            layers: file.layers,
        })
    }
}

impl Default for Scene {
    fn default() -> Self {
        Self {
            version: SCENE_VERSION,
            background: Background::default(),
            line_advance: DEFAULT_LINE_ADVANCE,
            background_parallax: default_background_parallax(),
            layers: vec![
                Layer {
                    parallax: 0.15,
                    elements: Vec::new(),
                },
                Layer {
                    parallax: 0.35,
                    elements: Vec::new(),
                },
                Layer {
                    parallax: 1.0,
                    elements: vec![Element::Tokens(TokensElement::default())],
                },
                Layer {
                    parallax: 0.0,
                    elements: Vec::new(),
                },
            ],
        }
    }
}

impl Scene {
    /// Loads a scene file and sanitizes it. A relative path is resolved
    /// against the data directory, next to `ui.json`, so a scene can ship
    /// beside the preferences.
    pub fn load(path: &Path) -> Result<Self, String> {
        let path = Self::resolve_path(path);
        let text = std::fs::read_to_string(&path)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        let scene: Self =
            serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?;
        let scene = scene.sanitized();
        scene
            .validate()
            .map_err(|error| format!("{}: {error}", path.display()))?;

        Ok(scene)
    }

    pub fn resolve_path(path: &Path) -> PathBuf {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            v1vid_core::paths::data_dir().join(path)
        }
    }

    /// The first token element, which is what the static page draws.
    pub fn tokens_element(&self) -> Option<&TokensElement> {
        self.layers.iter().find_map(|layer| {
            layer.elements.iter().find_map(|element| match element {
                Element::Tokens(tokens) => Some(tokens),
                _ => None,
            })
        })
    }

    /// Rejects combinations the renderer cannot honour at all. A binding an
    /// element cannot draw is already rejected by serde; `exit` is accepted
    /// but not drawn, so the scene check reports it instead.
    pub fn validate(&self) -> Result<(), String> {
        if self.version != SCENE_VERSION {
            return Err(format!(
                "unsupported scene version {} (this build reads {SCENE_VERSION})",
                self.version
            ));
        }

        if let Background::Shader {
            source,
            channels,
            buffers,
            ..
        } = &self.background
        {
            if source.trim().is_empty() {
                return Err("a shader background needs a source".into());
            }

            let slots = buffers.iter();
            validate_channels("image", channels, buffers)?;

            for (slot, buffer) in slots.iter().enumerate() {
                let Some(buffer) = buffer else { continue };
                let pass = buffer.pass();
                let name = ["buffer a", "buffer b", "buffer c", "buffer d"][slot];
                validate_channels(name, &pass.channels, buffers)?;

                for channel in &pass.channels {
                    let Some(referenced) = buffer_slot(channel.builtin) else {
                        continue;
                    };
                    if slots[referenced].is_none() {
                        return Err(format!("{name} samples a buffer that is not defined"));
                    }
                }
            }

            for channel in channels {
                if let Some(referenced) = buffer_slot(channel.builtin)
                    && slots[referenced].is_none()
                {
                    return Err("the image samples a buffer that is not defined".into());
                }
            }
        }

        for (index, layer) in self.layers.iter().enumerate() {
            for element in &layer.elements {
                if let Element::Image(image) = element
                    && image.source.trim().is_empty()
                {
                    return Err(format!("layer {index}: an image element needs a source"));
                }
            }
        }
        Ok(())
    }

    /// Clamps everything a scene file could get wrong.
    pub fn sanitized(mut self) -> Self {
        self.line_advance = clamp(
            self.line_advance,
            0.0,
            MAX_LINE_ADVANCE,
            DEFAULT_LINE_ADVANCE,
        );
        self.background_parallax = clamp(
            self.background_parallax,
            -MAX_PARALLAX,
            MAX_PARALLAX,
            default_background_parallax(),
        );
        self.background.sanitize();

        let layer_default = Layer::default().parallax;
        for layer in &mut self.layers {
            layer.parallax = clamp(layer.parallax, -MAX_PARALLAX, MAX_PARALLAX, layer_default);

            for element in &mut layer.elements {
                match element {
                    Element::Text(text) => text.sanitize(),
                    Element::Tokens(tokens) => tokens.sanitize(),
                    Element::Image(image) => {
                        image.opacity =
                            clamp(image.opacity, 0.0, 1.0, ImageElement::default().opacity);
                    }
                    Element::Effect(effect) => effect.sanitize(),
                }
            }
        }

        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum Background {
    Frost {
        #[serde(default = "default_dim")]
        dim: f32,
    },
    Cover {
        #[serde(default = "default_zoom")]
        zoom: f32,
        #[serde(default = "default_dim")]
        dim: f32,
    },
    Color {
        #[serde(default = "default_rgba")]
        rgba: [f32; 4],
    },
    /// A Shadertoy-style GLSL file drawn by the wgpu backend. It cannot sample
    /// other layers; the canvas backdrop stays behind it as a fallback.
    Shader {
        source: String,
        /// Optional `iChannel0..3`. Empty keeps the old behaviour: channel 0
        /// is the album cover.
        #[serde(default)]
        channels: Vec<ShaderChannel>,
        /// Optional render passes. Each runs before the image pass, in
        /// A → B → C → D order, and can be sampled as `buffer_a` etc.
        #[serde(default)]
        buffers: ShaderBuffers,
        /// Shared GLSL in front of every pass: helper functions only, no
        /// `mainImage`. Shadertoy's Common tab.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        common: Option<String>,
    },
}

/// The optional offscreen passes of a multi-pass shader.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ShaderBuffers {
    pub a: Option<ShaderBuffer>,
    pub b: Option<ShaderBuffer>,
    pub c: Option<ShaderBuffer>,
    pub d: Option<ShaderBuffer>,
}

impl ShaderBuffers {
    pub fn iter(&self) -> [Option<&ShaderBuffer>; 4] {
        [
            self.a.as_ref(),
            self.b.as_ref(),
            self.c.as_ref(),
            self.d.as_ref(),
        ]
    }

    pub fn iter_mut(&mut self) -> [&mut Option<ShaderBuffer>; 4] {
        [&mut self.a, &mut self.b, &mut self.c, &mut self.d]
    }

    /// The slot at `index`, so a caller that validated the index once does not
    /// repeat the four-way match.
    pub fn slot_mut(&mut self, index: usize) -> Option<&mut Option<ShaderBuffer>> {
        self.iter_mut().into_iter().nth(index)
    }
}

/// A buffer may be written as just its source, or as a pass with channels.
///
/// Deserialized by hand rather than `#[serde(untagged)]`: an untagged enum
/// throws away the inner error, so a bad channel reported as "did not match any
/// variant" with no field name. Here the pass is parsed in place, so its own
/// message (`unknown variant noise3d`) and position come through.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum ShaderBuffer {
    Source(String),
    Pass(ShaderPass),
}

impl<'de> Deserialize<'de> for ShaderBuffer {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BufferVisitor;

        impl<'de> serde::de::Visitor<'de> for BufferVisitor {
            type Value = ShaderBuffer;

            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a shader source path, or a pass with source and channels")
            }

            fn visit_str<E: serde::de::Error>(self, source: &str) -> Result<ShaderBuffer, E> {
                Ok(ShaderBuffer::Source(source.to_owned()))
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                map: A,
            ) -> Result<ShaderBuffer, A::Error> {
                ShaderPass::deserialize(serde::de::value::MapAccessDeserializer::new(map))
                    .map(ShaderBuffer::Pass)
            }
        }

        deserializer.deserialize_any(BufferVisitor)
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ShaderPass {
    pub source: String,
    #[serde(default)]
    pub channels: Vec<ShaderChannel>,
    /// Slices this pass renders into. More than one makes it a volume: the
    /// pass runs once per slice with `iSlice`, and channels sampling it read
    /// it as a 3D texture.
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub depth: u32,
}

/// One `iChannel` of a background shader. `source` is a file relative to the
/// data directory; `builtin` selects a generated texture instead.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ShaderChannel {
    pub source: Option<String>,
    pub builtin: Option<ChannelBuiltin>,
    pub wrap: ChannelWrap,
    pub filter: ChannelFilter,
    /// Slices in the file. `1` is a plain image; more than one makes the
    /// channel a volume whose slices are stacked top to bottom, sampled with
    /// `texture(iChannelN, vec3)`.
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub depth: u32,
}

fn one() -> u32 {
    1
}

fn is_one(value: &u32) -> bool {
    *value <= 1
}

impl ShaderBuffer {
    pub fn source(&self) -> &str {
        match self {
            Self::Source(source) => source,
            Self::Pass(pass) => &pass.source,
        }
    }

    /// The channel declarations of this buffer. A bare source path has none;
    /// the runtime treats that as the legacy cover on channel 0.
    pub fn channels(&self) -> &[ShaderChannel] {
        match self {
            Self::Source(_) => &[],
            Self::Pass(pass) => &pass.channels,
        }
    }

    /// Slice count of this buffer, without cloning a `ShaderPass`.
    pub fn depth(&self) -> u32 {
        match self {
            Self::Source(_) => 1,
            Self::Pass(pass) => pass.depth.clamp(1, 128),
        }
    }

    pub fn pass(&self) -> ShaderPass {
        match self {
            Self::Source(source) => ShaderPass {
                source: source.clone(),
                channels: Vec::new(),
                depth: 1,
            },
            Self::Pass(pass) => pass.clone(),
        }
    }

    /// The pass behind this buffer. A bare source is upgraded to a pass so
    /// channels can be attached without losing the path.
    pub fn pass_mut(&mut self) -> &mut ShaderPass {
        if let Self::Source(source) = self {
            let source = std::mem::take(source);
            *self = Self::Pass(ShaderPass {
                source,
                channels: Vec::new(),
                depth: 1,
            });
        }
        match self {
            Self::Pass(pass) => pass,
            Self::Source(_) => unreachable!(),
        }
    }
}

impl Default for ShaderChannel {
    fn default() -> Self {
        Self {
            source: None,
            builtin: None,
            wrap: ChannelWrap::Repeat,
            filter: ChannelFilter::Linear,
            depth: 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelBuiltin {
    /// Deterministic 256×256 noise; not byte-identical to Shadertoy's.
    Noise,
    /// The current track's cover.
    Cover,
    /// The output of an earlier render pass.
    BufferA,
    BufferB,
    BufferC,
    BufferD,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelWrap {
    #[default]
    Repeat,
    Clamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelFilter {
    #[default]
    Linear,
    Nearest,
}

impl Default for Background {
    fn default() -> Self {
        Self::Frost { dim: default_dim() }
    }
}

impl Background {
    pub fn dim(&self) -> f32 {
        match self {
            Self::Frost { dim } | Self::Cover { dim, .. } => *dim,
            Self::Color { .. } | Self::Shader { .. } => 0.0,
        }
    }

    fn sanitize(&mut self) {
        match self {
            Self::Frost { dim } => *dim = clamp(*dim, 0.0, 1.0, default_dim()),
            Self::Cover { zoom, dim } => {
                *zoom = clamp(*zoom, MIN_ZOOM, MAX_ZOOM, default_zoom());
                *dim = clamp(*dim, 0.0, 1.0, default_dim());
            }
            Self::Color { rgba } => {
                let defaults = default_rgba();
                for (index, channel) in rgba.iter_mut().enumerate() {
                    *channel = clamp(*channel, 0.0, 1.0, defaults[index]);
                }
            }
            Self::Shader {
                channels, buffers, ..
            } => {
                for channel in channels.iter_mut() {
                    channel.depth = channel.depth.clamp(1, MAX_VOLUME_SLICES);
                }
                for buffer in buffers.iter_mut().into_iter().flatten() {
                    if let ShaderBuffer::Pass(pass) = buffer {
                        pass.depth = pass.depth.clamp(1, MAX_VOLUME_SLICES);
                    }
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Layer {
    /// How much of the camera offset this layer follows: 0 static, 1 with the
    /// lyrics, negative opposite.
    pub parallax: f32,
    pub elements: Vec<Element>,
}

impl Default for Layer {
    fn default() -> Self {
        Self {
            parallax: 0.0,
            elements: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Element {
    Text(TextElement),
    Tokens(TokensElement),
    Image(ImageElement),
    Effect(EffectElement),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TextElement {
    pub bind: TextBind,
    pub anchor: Anchor,
    pub font: FontSpec,
    pub enter: Motion,
    pub exit: Motion,
}

impl Default for TextElement {
    fn default() -> Self {
        Self {
            bind: TextBind::Line,
            anchor: Anchor::default(),
            font: FontSpec::default(),
            enter: Motion::None,
            exit: Motion::None,
        }
    }
}

impl TextElement {
    fn sanitize(&mut self) {
        self.anchor.sanitize();
        self.font.sanitize();
        self.enter.sanitize();
        self.exit.sanitize();
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TokensElement {
    pub bind: TokensBind,
    pub anchor: Anchor,
    pub font: FontSpec,
    pub layout: TokenLayout,
    pub style: TokenStyle,
    /// How the line enters; its `away` state is where it starts.
    pub enter: Motion,
    /// How the line leaves, once the outgoing line is drawn.
    pub exit: Motion,
    /// Lift applied to the token that just started.
    pub rise: Motion,
    /// Optional base colour per line, cycled by `line_index % len`. Empty uses
    /// `font.color`.
    pub line_colors: Vec<ColorSpec>,
}

impl Default for TokensElement {
    fn default() -> Self {
        Self {
            bind: TokensBind::LineTokens,
            anchor: Anchor::default(),
            font: FontSpec {
                // The element's base colour: future tokens, and what the sweep
                // blends from. Muted keeps the default look unchanged; the
                // size and weight come from `FontSpec`.
                color: ColorSpec::Muted,
                ..FontSpec::default()
            },
            layout: TokenLayout::default(),
            style: TokenStyle::default(),
            enter: Motion::Spring {
                stiffness: 160.0,
                damping: 24.0,
                mass: 1.0,
                from: Property::new(18.0, 0.0),
            },
            exit: Motion::None,
            rise: Motion::Spring {
                stiffness: 420.0,
                damping: 26.0,
                mass: 1.0,
                from: Property::new(6.0, 1.0),
            },
            line_colors: Vec::new(),
        }
    }
}

impl TokensElement {
    fn sanitize(&mut self) {
        let defaults = Self::default();
        self.anchor.sanitize();
        self.font.sanitize();
        self.style.past = clamp(self.style.past, 0.0, 1.0, defaults.style.past);
        self.style.active = clamp(self.style.active, 0.0, 1.0, defaults.style.active);
        self.style.future = clamp(self.style.future, 0.0, 1.0, defaults.style.future);
        self.layout.space = clamp(self.layout.space, 0.0, 1.0, defaults.layout.space);
        self.layout.max_width = clamp(self.layout.max_width, 0.1, 1.0, defaults.layout.max_width);
        self.enter.sanitize();
        self.exit.sanitize();
        self.rise.sanitize();
    }
}

/// A generated shape drawn by the runtime. v1 has one preset, `orb`: a
/// petalled silhouette with a tick ring that spins and pulses. Everything is
/// vector drawing, so it needs no shader and no image asset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EffectElement {
    pub preset: EffectPreset,
    pub anchor: Anchor,
    /// Base radius in pixels.
    pub radius: f32,
    pub opacity: f32,
    pub color: ColorSpec,
    /// Irregularity of the soft outer halo, 0..0.3. The hard circle is exact.
    pub wobble: f32,
    /// How much the current loudness expands the halo and brightens the glow.
    pub response: f32,
    /// Ticks in the inner ring; zero hides it.
    pub ticks: u32,
    /// Tick length in pixels.
    pub tick_length: f32,
    /// Turns per second; negative spins the other way.
    pub spin: f32,
    /// Pulsing scale, as a fraction of the radius.
    pub pulse: f32,
    /// Pulses per second.
    pub pulse_hz: f32,
    /// Strength of the layered outline used as a glow.
    pub glow: f32,
    /// Initial rotation in radians.
    pub phase: f32,
}

impl Default for EffectElement {
    fn default() -> Self {
        Self {
            preset: EffectPreset::Orb,
            anchor: Anchor::default(),
            radius: 220.0,
            opacity: 0.8,
            color: ColorSpec::Accent,
            wobble: 0.12,
            response: 0.6,
            ticks: 48,
            tick_length: 26.0,
            spin: 0.12,
            pulse: 0.04,
            pulse_hz: 0.25,
            glow: 0.8,
            phase: 0.0,
        }
    }
}

impl EffectElement {
    fn sanitize(&mut self) {
        let defaults = Self::default();
        self.anchor.sanitize();
        self.radius = clamp(self.radius, 8.0, 2_000.0, defaults.radius);
        self.opacity = clamp(self.opacity, 0.0, 1.0, defaults.opacity);
        self.wobble = clamp(self.wobble, 0.0, 0.3, defaults.wobble);
        self.response = clamp(self.response, 0.0, 1.0, defaults.response);
        self.ticks = self.ticks.min(180);
        self.tick_length = clamp(self.tick_length, 0.0, 200.0, defaults.tick_length);
        self.spin = clamp(self.spin, -2.0, 2.0, defaults.spin);
        self.pulse = clamp(self.pulse, 0.0, 0.3, defaults.pulse);
        self.pulse_hz = clamp(self.pulse_hz, 0.0, 2.0, defaults.pulse_hz);
        self.glow = clamp(self.glow, 0.0, 1.0, defaults.glow);
        self.phase = clamp(
            self.phase,
            -std::f32::consts::TAU,
            std::f32::consts::TAU,
            defaults.phase,
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectPreset {
    #[default]
    Orb,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ImageElement {
    pub source: String,
    pub anchor: Anchor,
    pub opacity: f32,
}

impl Default for ImageElement {
    fn default() -> Self {
        Self {
            source: String::new(),
            anchor: Anchor::default(),
            opacity: 1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Anchor {
    pub h: Horizontal,
    pub v: Vertical,
    pub dx: f32,
    pub dy: f32,
}

impl Default for Anchor {
    fn default() -> Self {
        Self {
            h: Horizontal::Center,
            v: Vertical::Center,
            dx: 0.0,
            dy: 0.0,
        }
    }
}

impl Anchor {
    fn sanitize(&mut self) {
        let defaults = Self::default();
        self.dx = clamp(self.dx, -MAX_ANCHOR_OFFSET, MAX_ANCHOR_OFFSET, defaults.dx);
        self.dy = clamp(self.dy, -MAX_ANCHOR_OFFSET, MAX_ANCHOR_OFFSET, defaults.dy);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Horizontal {
    Left,
    #[default]
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Vertical {
    Top,
    #[default]
    Center,
    Bottom,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FontSpec {
    pub size: f32,
    /// CSS-style weight: 100 to 900.
    pub weight: u16,
    pub color: ColorSpec,
}

impl Default for FontSpec {
    fn default() -> Self {
        Self {
            size: DEFAULT_FONT_SIZE,
            weight: DEFAULT_FONT_WEIGHT,
            color: ColorSpec::Text,
        }
    }
}

impl FontSpec {
    fn sanitize(&mut self) {
        self.size = clamp(self.size, MIN_FONT_SIZE, MAX_FONT_SIZE, DEFAULT_FONT_SIZE);
        self.weight = self.weight.clamp(100, 900);
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorSpec {
    Accent,
    #[default]
    Text,
    Muted,
    Rgba([f32; 4]),
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TokenLayout {
    /// Width of a source space, as a fraction of the font size. Tokens that
    /// were not separated by a space in the lyric file sit flush.
    pub space: f32,
    /// Fraction of the stage width a row may use before wrapping.
    pub max_width: f32,
    pub wrap: bool,
}

impl Default for TokenLayout {
    fn default() -> Self {
        Self {
            space: 0.28,
            max_width: 0.78,
            wrap: true,
        }
    }
}

/// Colour and alpha applied to tokens before, during and after the sweep.
///
/// The alphas always apply. The optional colours default to the old
/// behaviour: past and active highlight in the palette accent, future uses the
/// element's `font.color`. A scene can therefore recolour each state, or one
/// line at a time, without touching the sweep maths.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TokenStyle {
    pub past: f32,
    pub active: f32,
    pub future: f32,
    #[serde(default)]
    pub past_color: Option<ColorSpec>,
    #[serde(default)]
    pub active_color: Option<ColorSpec>,
    #[serde(default)]
    pub future_color: Option<ColorSpec>,
}

impl Default for TokenStyle {
    fn default() -> Self {
        Self {
            past: 1.0,
            active: 1.0,
            future: 0.35,
            past_color: None,
            active_color: None,
            future_color: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Motion {
    #[default]
    None,
    Spring {
        #[serde(default = "default_stiffness")]
        stiffness: f32,
        #[serde(default = "default_damping")]
        damping: f32,
        #[serde(default = "default_mass")]
        mass: f32,
        #[serde(default)]
        from: Property,
    },
    Tween {
        #[serde(default)]
        ms: u32,
        #[serde(default)]
        ease: Ease,
        #[serde(default)]
        to: Property,
    },
}

impl Motion {
    pub fn spring_config(&self) -> Option<crate::stage::spring::Spring> {
        match self {
            Self::Spring {
                stiffness,
                damping,
                mass,
                ..
            } => Some(crate::stage::spring::Spring::new(
                *stiffness, *damping, *mass,
            )),
            _ => None,
        }
    }

    pub fn tween_config(&self) -> Option<crate::stage::spring::Tween> {
        match self {
            Self::Tween { ms, ease, .. } => Some(crate::stage::spring::Tween::new(
                std::time::Duration::from_millis(u64::from(*ms)),
                *ease,
            )),
            _ => None,
        }
    }

    fn sanitize(&mut self) {
        match self {
            Self::Spring {
                stiffness,
                damping,
                mass,
                from,
            } => {
                *stiffness = clamp(*stiffness, 0.1, 2_000.0, default_stiffness());
                *damping = clamp(*damping, 0.0, 400.0, default_damping());
                *mass = clamp(*mass, 0.05, 20.0, default_mass());
                from.opacity = clamp(from.opacity, 0.0, 1.0, Property::REST.opacity);
            }
            Self::Tween { ms, to, .. } => {
                *ms = (*ms).min(10_000);
                to.opacity = clamp(to.opacity, 0.0, 1.0, Property::REST.opacity);
            }
            Self::None => {}
        }
    }
}

const fn default_background_parallax() -> f32 {
    0.15
}

const fn default_dim() -> f32 {
    0.45
}

const fn default_zoom() -> f32 {
    DEFAULT_ZOOM
}

const fn default_rgba() -> [f32; 4] {
    [0.0, 0.0, 0.0, 1.0]
}

const fn default_stiffness() -> f32 {
    180.0
}

const fn default_damping() -> f32 {
    18.0
}

const fn default_mass() -> f32 {
    1.0
}

/// What a `text` element shows. Only the bindings the renderer can produce are
/// in the type, so a file naming `line_progress` or `accent` is rejected by
/// serde instead of loading and failing validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextBind {
    #[default]
    Line,
    Token {
        index: usize,
    },
    Translation,
}

/// A `tokens` element only ever draws the current line's tokens. The field is
/// kept as an enum so files written with `"bind": "line_tokens"` still load,
/// while any other value is a serde error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokensBind {
    #[default]
    LineTokens,
}

/// The buffer a channel references, if any.
pub fn buffer_slot(builtin: Option<ChannelBuiltin>) -> Option<usize> {
    match builtin {
        Some(ChannelBuiltin::BufferA) => Some(0),
        Some(ChannelBuiltin::BufferB) => Some(1),
        Some(ChannelBuiltin::BufferC) => Some(2),
        Some(ChannelBuiltin::BufferD) => Some(3),
        _ => None,
    }
}

/// The most slices a volume can have, matching the shader runtime's clamp.
pub const MAX_VOLUME_SLICES: u32 = 128;

/// A channel's slice count, clamped to something a texture can hold.
pub fn channel_depth(channel: &ShaderChannel) -> u32 {
    channel.depth.clamp(1, 256)
}

/// Slices per channel of a pass, for the shader header and bind group.
///
/// A channel that samples a buffer takes the buffer's depth: the target is
/// what decides whether the lookup is 2D or 3D, and repeating it on the
/// channel would only be a second place to get wrong.
pub fn pass_channel_depths(background: &Background, channels: &[ShaderChannel]) -> [u32; 4] {
    let Background::Shader { buffers, .. } = background else {
        return [1; 4];
    };
    let mut depths = [1; 4];
    for (index, channel) in channels.iter().take(4).enumerate() {
        depths[index] = match buffer_slot(channel.builtin) {
            Some(slot) => buffers.iter()[slot].map_or(1, ShaderBuffer::depth),
            None => channel_depth(channel),
        };
    }
    depths
}

/// A channel has exactly one source and at most four channels per pass.
fn validate_channels(
    name: &str,
    channels: &[ShaderChannel],
    buffers: &ShaderBuffers,
) -> Result<(), String> {
    if channels.len() > 4 {
        return Err(format!(
            "{name} has at most 4 channels, got {}",
            channels.len()
        ));
    }
    for (index, channel) in channels.iter().enumerate() {
        if channel.source.is_some() && channel.builtin.is_some() {
            return Err(format!(
                "{name} channel {index} sets both source and builtin"
            ));
        }
        // A channel takes its slices from the file, or from the buffer it
        // samples. Anything else has nothing to stack.
        let buffer_depth = buffer_slot(channel.builtin)
            .and_then(|slot| buffers.iter()[slot])
            .map(ShaderBuffer::depth);
        if let Some(buffer_depth) = buffer_depth {
            let depth = channel_depth(channel);
            if depth > 1 && depth != buffer_depth {
                return Err(format!(
                    "{name} channel {index} sets depth {depth} but its buffer has {buffer_depth} slices"
                ));
            }
        } else if channel_depth(channel) > 1 && channel.source.is_none() {
            return Err(format!(
                "{name} channel {index} sets depth without a source file"
            ));
        }
    }
    Ok(())
}

fn clamp(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str, contents: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("v1vid-stage-{name}-{}.json", std::process::id()));
        std::fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn a_scene_file_is_loaded_and_sanitized() {
        let path = temp_file(
            "valid",
            r#"{"line_advance":9000,"layers":[{"parallax":9}]}"#,
        );

        let scene = Scene::load(&path).unwrap();
        let _ = std::fs::remove_file(&path);

        assert_eq!(scene.line_advance, MAX_LINE_ADVANCE);
        assert_eq!(scene.layers[0].parallax, MAX_PARALLAX);
    }

    #[test]
    fn a_broken_file_reports_the_path_and_falls_back_at_the_caller() {
        let path = temp_file("broken", "{ not json");
        let error = Scene::load(&path).unwrap_err();
        let _ = std::fs::remove_file(&path);

        assert!(error.contains("v1vid-stage-broken"), "{error}");
    }

    #[test]
    fn a_missing_file_is_an_error() {
        let path = std::env::temp_dir().join("v1vid-stage-never-there.json");
        let _ = std::fs::remove_file(&path);

        assert!(Scene::load(&path).is_err());
    }

    #[test]
    fn a_relative_path_resolves_next_to_the_preferences() {
        let resolved = Scene::resolve_path(Path::new("scenes/night.json"));

        assert!(resolved.is_absolute());
        assert!(resolved.ends_with("scenes/night.json"));
    }

    #[test]
    fn the_default_scene_round_trips_through_json() {
        let scene = Scene::default();
        let json = serde_json::to_string(&scene).unwrap();
        let parsed: Scene = serde_json::from_str(&json).unwrap();

        assert_eq!(parsed, scene);
        assert_eq!(parsed.layers.len(), 4);
        assert!(parsed.tokens_element().is_some());
    }

    #[test]
    fn an_empty_object_is_the_default_scene() {
        let parsed: Scene = serde_json::from_str("{}").unwrap();

        assert_eq!(parsed, Scene::default());
        assert_eq!(parsed.version, SCENE_VERSION);
    }

    #[test]
    fn a_future_version_is_rejected_with_a_clear_message() {
        let error = serde_json::from_str::<Scene>(r#"{"version":2}"#).unwrap_err();

        assert!(error.to_string().contains("version 2"), "{error}");
        assert!(error.to_string().contains("reads 1"), "{error}");
    }

    #[test]
    fn a_tokens_element_rejects_every_other_binding() {
        let error = serde_json::from_str::<TokensElement>(r#"{"bind":"line"}"#).unwrap_err();
        assert!(error.to_string().contains("line_tokens"), "{error}");

        let parsed: TokensElement = serde_json::from_str(r#"{"bind":"line_tokens"}"#).unwrap();
        assert_eq!(parsed.bind, TokensBind::LineTokens);
    }

    #[test]
    fn a_text_element_accepts_line_token_and_translation_bindings() {
        for bind in ["line_progress", "token_progress", "accent"] {
            let json = format!(r#"{{"bind":"{bind}"}}"#);
            assert!(
                serde_json::from_str::<TextElement>(&json).is_err(),
                "{bind} should be rejected"
            );
        }

        let line: TextElement = serde_json::from_str(r#"{"bind":"line"}"#).unwrap();
        assert_eq!(line.bind, TextBind::Line);
        let token: TextElement = serde_json::from_str(r#"{"bind":{"token":{"index":2}}}"#).unwrap();
        assert_eq!(token.bind, TextBind::Token { index: 2 });
        let translation: TextElement = serde_json::from_str(r#"{"bind":"translation"}"#).unwrap();
        assert_eq!(translation.bind, TextBind::Translation);
    }

    #[test]
    fn an_old_scene_takes_the_background_parallax_from_the_first_layer() {
        let parsed: Scene = serde_json::from_str(r#"{"layers":[{"parallax":0.12}]}"#).unwrap();
        assert!((parsed.background_parallax - 0.12).abs() < 1e-6);

        let without_layers: Scene = serde_json::from_str(r#"{"layers":[]}"#).unwrap();
        assert!((without_layers.background_parallax - 0.15).abs() < 1e-6);
    }

    #[test]
    fn an_explicit_background_parallax_wins_over_the_first_layer() {
        let parsed: Scene =
            serde_json::from_str(r#"{"background_parallax":0.4,"layers":[{"parallax":1.0}]}"#)
                .unwrap();

        assert!((parsed.background_parallax - 0.4).abs() < 1e-6);
    }

    #[test]
    fn the_background_parallax_is_clamped() {
        let parsed: Scene =
            serde_json::from_str(r#"{"background_parallax":9.0,"layers":[]}"#).unwrap();

        assert_eq!(parsed.sanitized().background_parallax, MAX_PARALLAX);
    }

    #[test]
    fn an_effect_element_has_defaults_and_clamps() {
        let parsed: Scene = serde_json::from_str(
            r#"{"layers":[{"elements":[{"kind":"effect","radius":99999,"wobble":9,"ticks":9999}]}]}"#,
        )
        .unwrap();
        let scene = parsed.sanitized();

        match &scene.layers[0].elements[0] {
            Element::Effect(effect) => {
                assert_eq!(effect.radius, 2_000.0);
                assert_eq!(effect.wobble, 0.3);
                assert_eq!(effect.ticks, 180);
                assert_eq!(effect.preset, EffectPreset::Orb);
            }
            other => panic!("expected an effect, got {other:?}"),
        }
        assert!(scene.validate().is_ok());
    }

    fn volume_scene(buffer_depth: u32, channel_depth: u32) -> Scene {
        Scene {
            background: Background::Shader {
                source: "image.glsl".into(),
                channels: vec![ShaderChannel {
                    builtin: Some(ChannelBuiltin::BufferA),
                    depth: channel_depth,
                    ..ShaderChannel::default()
                }],
                buffers: ShaderBuffers {
                    a: Some(ShaderBuffer::Pass(ShaderPass {
                        source: "a.glsl".into(),
                        channels: Vec::new(),
                        depth: buffer_depth,
                    })),
                    ..ShaderBuffers::default()
                },
                common: None,
            },
            ..Scene::default()
        }
    }

    /// The buffer decides how many slices a channel sees; a different number
    /// on the channel is a scene that cannot mean what it says.
    #[test]
    fn a_channel_depth_has_to_match_its_buffer() {
        assert!(volume_scene(4, 4).validate().is_ok());
        assert!(
            volume_scene(4, 1).validate().is_ok(),
            "1 means 2D, not a mismatch"
        );

        let error = volume_scene(4, 2).validate().expect_err("2 of 4 slices");
        assert!(error.contains("depth"), "{error}");

        let depths = pass_channel_depths(
            &volume_scene(4, 1).background,
            &[ShaderChannel {
                builtin: Some(ChannelBuiltin::BufferA),
                ..ShaderChannel::default()
            }],
        );
        assert_eq!(depths, [4, 1, 1, 1], "the buffer's slices are what counts");
    }

    #[test]
    fn a_buffer_depth_is_written_only_when_it_is_not_one() {
        let flat = ShaderPass {
            source: "a.glsl".into(),
            ..ShaderPass::default()
        };
        assert!(!serde_json::to_string(&flat).unwrap().contains("depth"));

        let volume = ShaderPass {
            source: "a.glsl".into(),
            depth: 32,
            ..ShaderPass::default()
        };
        assert!(
            serde_json::to_string(&volume)
                .unwrap()
                .contains("\"depth\":32")
        );
    }

    #[test]
    fn a_volume_channel_needs_a_file() {
        let scene = Scene {
            background: Background::Shader {
                source: "image.glsl".into(),
                channels: vec![ShaderChannel {
                    depth: 4,
                    ..ShaderChannel::default()
                }],
                buffers: Default::default(),
                common: None,
            },
            ..Scene::default()
        };

        let error = scene.validate().expect_err("a depth needs a source");
        assert!(error.contains("depth"), "{error}");
    }

    #[test]
    fn a_volume_depth_is_written_only_when_it_is_not_one() {
        let plain = ShaderChannel::default();
        assert!(!serde_json::to_string(&plain).unwrap().contains("depth"));

        let volume = ShaderChannel {
            source: Some("volumes/fog.png".into()),
            depth: 4,
            ..ShaderChannel::default()
        };
        assert!(
            serde_json::to_string(&volume)
                .unwrap()
                .contains("\"depth\":4")
        );

        let parsed: ShaderChannel = serde_json::from_str(r#"{"source":"v.png"}"#).unwrap();
        assert_eq!(parsed.depth, 1, "an older scene has no depth field");
        let parsed: ShaderChannel =
            serde_json::from_str(r#"{"source":"v.png","depth":8}"#).unwrap();
        assert_eq!(parsed.depth, 8);
    }

    #[test]
    fn a_shader_background_validates_its_channels() {
        let base = Scene {
            background: Background::Shader {
                source: "s.glsl".into(),
                channels: Vec::new(),
                buffers: ShaderBuffers::default(),
                common: None,
            },
            ..Scene::default()
        };
        assert!(base.validate().is_ok());

        let five = Scene {
            background: Background::Shader {
                source: "s.glsl".into(),
                channels: vec![ShaderChannel::default(); 5],
                buffers: ShaderBuffers::default(),
                common: None,
            },
            ..Scene::default()
        };
        assert!(five.validate().is_err());

        let both = Scene {
            background: Background::Shader {
                source: "s.glsl".into(),
                channels: vec![ShaderChannel {
                    source: Some("a.png".into()),
                    builtin: Some(ChannelBuiltin::Noise),
                    ..ShaderChannel::default()
                }],
                buffers: ShaderBuffers::default(),
                common: None,
            },
            ..Scene::default()
        };
        assert!(both.validate().is_err());
    }

    #[test]
    fn a_buffer_can_sample_itself_for_feedback() {
        let scene = Scene {
            background: Background::Shader {
                source: "image.glsl".into(),
                channels: Vec::new(),
                buffers: ShaderBuffers {
                    a: Some(ShaderBuffer::Pass(ShaderPass {
                        source: "a.glsl".into(),
                        channels: vec![ShaderChannel {
                            builtin: Some(ChannelBuiltin::BufferA),
                            ..ShaderChannel::default()
                        }],
                        depth: 1,
                    })),
                    ..ShaderBuffers::default()
                },
                common: None,
            },
            ..Scene::default()
        };

        assert!(scene.validate().is_ok());
    }

    #[test]
    fn sampling_an_undefined_buffer_is_an_error() {
        let scene = Scene {
            background: Background::Shader {
                source: "image.glsl".into(),
                channels: vec![ShaderChannel {
                    builtin: Some(ChannelBuiltin::BufferB),
                    ..ShaderChannel::default()
                }],
                buffers: ShaderBuffers::default(),
                common: None,
            },
            ..Scene::default()
        };

        assert!(scene.validate().is_err());
    }

    #[test]
    fn an_image_element_needs_a_source() {
        let scene = Scene {
            layers: vec![Layer {
                parallax: 0.0,
                elements: vec![Element::Image(ImageElement::default())],
            }],
            ..Scene::default()
        };

        assert!(scene.validate().is_err());
    }

    #[test]
    fn the_default_scene_is_valid() {
        assert!(Scene::default().validate().is_ok());
    }

    #[test]
    fn cover_zoom_is_clamped() {
        let scene = Scene {
            background: Background::Cover {
                zoom: 9_000.0,
                dim: 9.0,
            },
            ..Scene::default()
        }
        .sanitized();

        match scene.background {
            Background::Cover { zoom, dim } => {
                assert_eq!(zoom, MAX_ZOOM);
                assert_eq!(dim, 1.0);
            }
            other => panic!("expected a cover, got {other:?}"),
        }
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let result = serde_json::from_str::<Scene>(r#"{"line_advance":100,"typo":1}"#);

        assert!(result.is_err());
    }

    #[test]
    fn a_bad_buffer_channel_names_its_own_error() {
        let text = r#"{"background":{"kind":"shader","source":"a.glsl",
            "buffers":{"a":{"source":"b.glsl","channels":[{"builtin":"noise3d"}]}}}}"#;

        let message = serde_json::from_str::<Scene>(text).unwrap_err().to_string();

        assert!(message.contains("noise3d"), "{message}");
        assert!(message.contains(" at line "), "{message}");
    }

    #[test]
    fn a_buffer_is_either_a_path_or_a_pass() {
        let source: ShaderBuffer = serde_json::from_str(r#""buf.glsl""#).unwrap();
        let pass: ShaderBuffer =
            serde_json::from_str(r#"{"source":"buf.glsl","channels":[]}"#).unwrap();
        let null: Option<ShaderBuffer> = serde_json::from_str("null").unwrap();

        assert_eq!(source, ShaderBuffer::Source("buf.glsl".into()));
        assert!(matches!(pass, ShaderBuffer::Pass(_)));
        assert_eq!(null, None);
        assert!(serde_json::from_str::<ShaderBuffer>("5").is_err());
    }

    #[test]
    fn unknown_kinds_are_rejected_instead_of_silently_ignored() {
        let result =
            serde_json::from_str::<Scene>(r#"{"layers":[{"elements":[{"kind":"particles"}]}]}"#);

        assert!(result.is_err());
    }

    #[test]
    fn out_of_range_values_are_clamped() {
        let scene = Scene {
            line_advance: 9_000.0,
            layers: vec![Layer {
                parallax: -9.0,
                elements: vec![Element::Tokens(TokensElement {
                    font: FontSpec {
                        size: 900.0,
                        weight: 4_000,
                        ..FontSpec::default()
                    },
                    style: TokenStyle {
                        future: -1.0,
                        ..TokenStyle::default()
                    },
                    ..TokensElement::default()
                })],
            }],
            ..Scene::default()
        }
        .sanitized();

        assert_eq!(scene.line_advance, MAX_LINE_ADVANCE);
        assert_eq!(scene.layers[0].parallax, -MAX_PARALLAX);

        let Element::Tokens(tokens) = &scene.layers[0].elements[0] else {
            panic!("expected tokens");
        };
        assert_eq!(tokens.font.size, MAX_FONT_SIZE);
        assert_eq!(tokens.font.weight, 900);
        assert_eq!(tokens.style.future, 0.0);
    }

    #[test]
    fn a_non_finite_value_takes_the_default() {
        let scene = Scene {
            line_advance: f32::NAN,
            ..Scene::default()
        }
        .sanitized();

        assert_eq!(scene.line_advance, 120.0);
    }

    #[test]
    fn motion_exposes_its_runtime_configuration() {
        let spring = Motion::Spring {
            stiffness: 200.0,
            damping: 20.0,
            mass: 1.0,
            from: Property::REST,
        };
        assert_eq!(spring.spring_config().unwrap().stiffness, 200.0);

        let tween = Motion::Tween {
            ms: 250,
            ease: Ease::Linear,
            to: Property::REST,
        };
        assert_eq!(
            tween.tween_config().unwrap().duration,
            std::time::Duration::from_millis(250)
        );
    }
}
