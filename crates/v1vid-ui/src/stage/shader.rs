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
//!
//! Multi-pass shaders follow Shadertoy's model: buffers A → B → C → D render
//! to offscreen textures first, then the image pass draws to the screen. A
//! pass reads an earlier buffer through a channel. Feedback (a pass sampling
//! itself) is rejected at load time.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use iced::wgpu;
use iced::widget::shader::{self, Pipeline, Primitive};
use iced::{Rectangle, Size};

/// Bytes of the uniform block below; std140 layout.
const GLOBALS_BYTES: usize = 160;

/// Header prepended to a Shadertoy source, up to the channel declarations.
const HEADER_TOP: &str = r#"#version 450
layout(location = 0) out vec4 v1vid_color;
layout(binding = 0, std140) uniform Globals {
    vec3 iResolution;
    float iTime;
    int iFrame;
    float iLevel;
    float v1vid_flip;
    float iSlice;
    vec4 iMouse;
    vec4 iChannelResolution[4];
    vec4 iDate;
    vec4 v1vid_channel_time;
    float iTimeDelta;
    float iFrameRate;
    float iSampleRate;
};

// Shadertoy declares this inside the uniform block, but WGSL uniform layout
// cannot express a 4-byte-stride array. The values arrive in one vec4 and are
// unpacked into this private global before mainImage runs.
float iChannelTime[4];
"#;

/// The helpers after the channels: Shadertoy builtins naga's GLSL front-end
/// does not provide, or cannot lower to WGSL.
const HEADER_HELPERS: &str = r#"
// Shadertoy shaders use a few builtins naga's GLSL front-end does not
// provide, or cannot lower to WGSL. They are implemented here and mapped to
// their GLSL names so an unmodified Shadertoy source compiles. Each helper is
// plain GLSL that naga already understands.

// GLSL 4.5's bool-selector `mix` is unknown to naga's front-end. Route every
// `mix` through `v1vid_mix` and provide both selector forms. The float forms
// delegate to the builtin; their bodies sit before the macro, so the builtin
// name is not rewritten (a user function literally named `mix` would shadow
// the builtin in the emitted WGSL and break the generated `mix` calls).
float v1vid_mix(float x, float y, float a) { return mix(x, y, a); }
vec2 v1vid_mix(vec2 x, vec2 y, float a) { return mix(x, y, a); }
vec3 v1vid_mix(vec3 x, vec3 y, float a) { return mix(x, y, a); }
vec4 v1vid_mix(vec4 x, vec4 y, float a) { return mix(x, y, a); }
float v1vid_mix(float x, float y, bool a) { return a ? y : x; }
vec2 v1vid_mix(vec2 x, vec2 y, bvec2 a) { return mix(x, y, vec2(a)); }
vec3 v1vid_mix(vec3 x, vec3 y, bvec3 a) { return mix(x, y, vec3(a)); }
vec4 v1vid_mix(vec4 x, vec4 y, bvec4 a) { return mix(x, y, vec4(a)); }
#define mix v1vid_mix

// GLSL 4.5's extended multiply is unknown to naga's front-end. Split each
// operand into 16-bit halves: every partial product fits in 32 bits and the
// middle sum carries into the high word. Signed values multiply their two's
// complement bit patterns; `v1vid_int_bits` converts the result back without
// an out-of-range conversion.
uint v1vid_mul_hi(uint x, uint y) {
    uint xl = x & 0xFFFFu;
    uint xh = x >> 16;
    uint yl = y & 0xFFFFu;
    uint yh = y >> 16;
    uint ll = xl * yl;
    uint lh = xl * yh;
    uint hl = xh * yl;
    uint hh = xh * yh;
    uint mid = (ll >> 16) + (lh & 0xFFFFu) + (hl & 0xFFFFu);
    return hh + (lh >> 16) + (hl >> 16) + (mid >> 16);
}
uint v1vid_mul_lo(uint x, uint y) {
    uint xl = x & 0xFFFFu;
    uint yl = y & 0xFFFFu;
    uint ll = xl * yl;
    uint lh = xl * (y >> 16);
    uint hl = (x >> 16) * yl;
    uint mid = (ll >> 16) + (lh & 0xFFFFu) + (hl & 0xFFFFu);
    return (mid << 16) | (ll & 0xFFFFu);
}
int v1vid_int_bits(uint u) {
    return u <= 0x7FFFFFFFu ? int(u) : -int(u ^ 0xFFFFFFFFu) - 1;
}
int v1vid_imul_hi(int x, int y) {
    // The unsigned product of the bit patterns overstates the high word by the
    // magnitude of each negative operand; those terms land in the high half.
    uint hi = v1vid_mul_hi(uint(x), uint(y));
    if (x < 0) hi -= uint(y);
    if (y < 0) hi -= uint(x);
    return v1vid_int_bits(hi);
}
int v1vid_imul_lo(int x, int y) { return v1vid_int_bits(v1vid_mul_lo(uint(x), uint(y))); }

void umulExtended(uint x, uint y, out uint msb, out uint lsb) {
    msb = v1vid_mul_hi(x, y);
    lsb = v1vid_mul_lo(x, y);
}
void umulExtended(uvec2 x, uvec2 y, out uvec2 msb, out uvec2 lsb) {
    msb = uvec2(v1vid_mul_hi(x.x, y.x), v1vid_mul_hi(x.y, y.y));
    lsb = uvec2(v1vid_mul_lo(x.x, y.x), v1vid_mul_lo(x.y, y.y));
}
void umulExtended(uvec3 x, uvec3 y, out uvec3 msb, out uvec3 lsb) {
    msb = uvec3(v1vid_mul_hi(x.x, y.x), v1vid_mul_hi(x.y, y.y), v1vid_mul_hi(x.z, y.z));
    lsb = uvec3(v1vid_mul_lo(x.x, y.x), v1vid_mul_lo(x.y, y.y), v1vid_mul_lo(x.z, y.z));
}
void umulExtended(uvec4 x, uvec4 y, out uvec4 msb, out uvec4 lsb) {
    msb = uvec4(v1vid_mul_hi(x.x, y.x), v1vid_mul_hi(x.y, y.y), v1vid_mul_hi(x.z, y.z), v1vid_mul_hi(x.w, y.w));
    lsb = uvec4(v1vid_mul_lo(x.x, y.x), v1vid_mul_lo(x.y, y.y), v1vid_mul_lo(x.z, y.z), v1vid_mul_lo(x.w, y.w));
}

void imulExtended(int x, int y, out int msb, out int lsb) {
    msb = v1vid_imul_hi(x, y);
    lsb = v1vid_imul_lo(x, y);
}
void imulExtended(ivec2 x, ivec2 y, out ivec2 msb, out ivec2 lsb) {
    msb = ivec2(v1vid_imul_hi(x.x, y.x), v1vid_imul_hi(x.y, y.y));
    lsb = ivec2(v1vid_imul_lo(x.x, y.x), v1vid_imul_lo(x.y, y.y));
}
void imulExtended(ivec3 x, ivec3 y, out ivec3 msb, out ivec3 lsb) {
    msb = ivec3(v1vid_imul_hi(x.x, y.x), v1vid_imul_hi(x.y, y.y), v1vid_imul_hi(x.z, y.z));
    lsb = ivec3(v1vid_imul_lo(x.x, y.x), v1vid_imul_lo(x.y, y.y), v1vid_imul_lo(x.z, y.z));
}
void imulExtended(ivec4 x, ivec4 y, out ivec4 msb, out ivec4 lsb) {
    msb = ivec4(v1vid_imul_hi(x.x, y.x), v1vid_imul_hi(x.y, y.y), v1vid_imul_hi(x.z, y.z), v1vid_imul_hi(x.w, y.w));
    lsb = ivec4(v1vid_imul_lo(x.x, y.x), v1vid_imul_lo(x.y, y.y), v1vid_imul_lo(x.z, y.z), v1vid_imul_lo(x.w, y.w));
}

float v1vid_modf(float x, out float i) { i = trunc(x); return x - i; }
vec2 v1vid_modf(vec2 x, out vec2 i) { i = trunc(x); return x - i; }
vec3 v1vid_modf(vec3 x, out vec3 i) { i = trunc(x); return x - i; }
vec4 v1vid_modf(vec4 x, out vec4 i) { i = trunc(x); return x - i; }
#define modf v1vid_modf

float v1vid_frexp(float x, out int e) {
    if (x == 0.0) { e = 0; return 0.0; }
    e = int(floor(log2(abs(x)))) + 1;
    return x / exp2(float(e));
}
// Vector overloads write components through locals: addressing a component
// of an `out` parameter is not valid WGSL.
vec2 v1vid_frexp(vec2 x, out ivec2 e) {
    float e0;
    float e1;
    float m0 = v1vid_frexp(x.x, e0);
    float m1 = v1vid_frexp(x.y, e1);
    e = ivec2(e0, e1);
    return vec2(m0, m1);
}
vec3 v1vid_frexp(vec3 x, out ivec3 e) {
    float e0;
    float e1;
    float e2;
    float m0 = v1vid_frexp(x.x, e0);
    float m1 = v1vid_frexp(x.y, e1);
    float m2 = v1vid_frexp(x.z, e2);
    e = ivec3(e0, e1, e2);
    return vec3(m0, m1, m2);
}
vec4 v1vid_frexp(vec4 x, out ivec4 e) {
    float e0;
    float e1;
    float e2;
    float e3;
    float m0 = v1vid_frexp(x.x, e0);
    float m1 = v1vid_frexp(x.y, e1);
    float m2 = v1vid_frexp(x.z, e2);
    float m3 = v1vid_frexp(x.w, e3);
    e = ivec4(e0, e1, e2, e3);
    return vec4(m0, m1, m2, m3);
}
#define frexp v1vid_frexp

mat2 v1vid_matrix_comp_mult(mat2 a, mat2 b) { return mat2(a[0] * b[0], a[1] * b[1]); }
mat3 v1vid_matrix_comp_mult(mat3 a, mat3 b) { return mat3(a[0] * b[0], a[1] * b[1], a[2] * b[2]); }
mat4 v1vid_matrix_comp_mult(mat4 a, mat4 b) { return mat4(a[0] * b[0], a[1] * b[1], a[2] * b[2], a[3] * b[3]); }
#define matrixCompMult v1vid_matrix_comp_mult

mat2 v1vid_outer(vec2 c, vec2 r) { return mat2(c.x * r, c.y * r); }
mat3 v1vid_outer(vec3 c, vec3 r) { return mat3(c.x * r, c.y * r, c.z * r); }
mat4 v1vid_outer(vec4 c, vec4 r) { return mat4(c.x * r, c.y * r, c.z * r, c.w * r); }
#define outerProduct v1vid_outer

// Best effort: WGSL has neither builtin, and a driver may fold `0.0 / 0.0`
// to zero or saturate `1.0 / 0.0` instead of producing NaN/inf. These exist so
// the source compiles; detection is not guaranteed by the backend.
bool v1vid_isnan(float x) { return x != x; }
bvec2 v1vid_isnan(vec2 x) { return notEqual(x, x); }
bvec3 v1vid_isnan(vec3 x) { return notEqual(x, x); }
bvec4 v1vid_isnan(vec4 x) { return notEqual(x, x); }
#define isnan v1vid_isnan

bool v1vid_isinf(float x) { return abs(x) > 3.402823466e38; }
bvec2 v1vid_isinf(vec2 x) { return greaterThan(abs(x), vec2(3.402823466e38)); }
bvec3 v1vid_isinf(vec3 x) { return greaterThan(abs(x), vec3(3.402823466e38)); }
bvec4 v1vid_isinf(vec4 x) { return greaterThan(abs(x), vec4(3.402823466e38)); }
#define isinf v1vid_isinf

// GLSL ES 1.0 spelling; Shadertoy accepts it too, and copied shaders use it.
#define texture2D texture
"#;

/// Sampler-parameter shims, appended only when the source mentions gather.
/// naga cannot parse a function with a sampler parameter, so an unused shim
/// would break every other shader.
const HEADER_GATHER: &str = r#"
// naga's GLSL front-end does not know textureGather, and WGSL's gather cannot
// be reached from GLSL. Sample the four texels of the 2x2 footprint at their
// centers instead. Channel textures have no mip chain, so LOD 0 is the level
// a gather would use, and textureLod keeps the sampler's wrap mode. The order
// is GLSL's: (i0,j0), (i1,j0), (i0,j1), (i1,j1) in x, y, z, w. The rewriter
// maps textureGather/textureGatherOffset onto these names and specialises the
// sampler parameter per channel.
vec4 v1vid_gather4(sampler2D t, vec2 p, ivec2 offset, int comp) {
    ivec2 size = textureSize(t, 0);
    vec2 texel = p * vec2(size) - 0.5;
    ivec2 base = ivec2(floor(texel)) + offset;
    vec2 size_f = vec2(size);
    vec4 x0y0 = textureLod(t, (vec2(base) + vec2(0.5, 0.5)) / size_f, 0.0);
    vec4 x1y0 = textureLod(t, (vec2(base) + vec2(1.5, 0.5)) / size_f, 0.0);
    vec4 x0y1 = textureLod(t, (vec2(base) + vec2(0.5, 1.5)) / size_f, 0.0);
    vec4 x1y1 = textureLod(t, (vec2(base) + vec2(1.5, 1.5)) / size_f, 0.0);
    if (comp == 0) return vec4(x0y0.x, x1y0.x, x0y1.x, x1y1.x);
    if (comp == 1) return vec4(x0y0.y, x1y0.y, x0y1.y, x1y1.y);
    if (comp == 2) return vec4(x0y0.z, x1y0.z, x0y1.z, x1y1.z);
    return vec4(x0y0.w, x1y0.w, x0y1.w, x1y1.w);
}
vec4 v1vid_gather3(sampler2D t, vec2 p, int comp) {
    return v1vid_gather4(t, p, ivec2(0), comp);
}
vec4 v1vid_gather2(sampler2D t, vec2 p) {
    return v1vid_gather4(t, p, ivec2(0), 0);
}
vec4 v1vid_gather3o(sampler2D t, vec2 p, ivec2 offset) {
    return v1vid_gather4(t, p, offset, 0);
}

"#;

/// The header for one pass. A channel with `depth > 1` is a volume: it is
/// declared as a 3D texture and its macro builds a `sampler3D`, which is what
/// makes `texture(iChannelN, vec3)` a 3D lookup. `sampler3D` is not a type
/// naga accepts, so the type never appears in the source - only this call.
fn header_prefix(depths: &[u32; 4]) -> String {
    let mut channels = String::new();
    for (index, depth) in depths.iter().enumerate() {
        let texture = if *depth > 1 { "texture3D" } else { "texture2D" };
        channels.push_str(&format!(
            "layout(binding = {}) uniform {texture} iChannel{index}_texture;\n",
            1 + index * 2
        ));
        channels.push_str(&format!(
            "layout(binding = {}) uniform sampler iChannel{index}_sampler;\n",
            2 + index * 2
        ));
    }
    for (index, depth) in depths.iter().enumerate() {
        let sampler = if *depth > 1 { "sampler3D" } else { "sampler2D" };
        channels.push_str(&format!(
            "#define iChannel{index} {sampler}(iChannel{index}_texture, iChannel{index}_sampler)\n"
        ));
    }
    format!("{HEADER_TOP}{channels}")
}

const FOOTER: &str = r#"
void main() {
    vec4 v1vid_result = vec4(0.0);
    iChannelTime[0] = v1vid_channel_time.x;
    iChannelTime[1] = v1vid_channel_time.y;
    iChannelTime[2] = v1vid_channel_time.z;
    iChannelTime[3] = v1vid_channel_time.w;
    // Shadertoy's fragCoord starts at the bottom-left, wgpu's at the top-left.
    // Only the screen pass is flipped: buffers are read back at the coordinates
    // they were written with, so their rows stay in wgpu's order.
    float v1vid_y = v1vid_flip > 0.5 ? iResolution.y - gl_FragCoord.y : gl_FragCoord.y;
    mainImage(v1vid_result, vec2(gl_FragCoord.x, v1vid_y));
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

/// Uniforms handed to one pass each frame.
#[derive(Debug, Clone, Copy)]
pub struct Globals {
    pub resolution: [f32; 2],
    pub time: f32,
    /// `iFrame`, an `int` on Shadertoy: sources use it in integer contexts.
    pub frame: i32,
    pub level: f32,
    /// 1.0 on the screen pass, which flips `fragCoord` to Shadertoy's
    /// bottom-left origin. Buffers leave it at 0.
    pub flip: f32,
    /// Slice a volume buffer pass is writing, as `iSlice`. 0 elsewhere.
    pub slice: f32,
    /// `iChannelResolution[0..4]`, each `(width, height, slices, 0)`.
    pub channels: [[f32; 4]; 4],
    /// Seconds since the previous redraw. 0 on the first frame or when the
    /// clock did not advance (a paused shader still redraws on UI events).
    pub time_delta: f32,
    /// `1 / time_delta`, or 0 when nothing elapsed.
    pub frame_rate: f32,
    /// `iDate`: UTC year, zero-based month, day of month, seconds of day.
    pub date: [f32; 4],
    /// `iChannelTime[0..4]`. There are no audio channels, so each entry is
    /// `iTime`.
    pub channel_time: [f32; 4],
    /// `iSampleRate`. A constant: no channel carries audio samples yet.
    pub sample_rate: f32,
}

impl Default for Globals {
    fn default() -> Self {
        Self {
            resolution: [0.0; 2],
            time: 0.0,
            frame: 0,
            level: 0.0,
            flip: 0.0,
            slice: 0.0,
            channels: [[0.0; 4]; 4],
            time_delta: 0.0,
            frame_rate: 0.0,
            date: utc_date(),
            channel_time: [0.0; 4],
            sample_rate: 44_100.0,
        }
    }
}

impl Globals {
    fn bytes(&self) -> [u8; GLOBALS_BYTES] {
        // std140: vec3 at 0, floats at 12/16/20/24/28, vec4 at 32,
        // vec4[4] at 48, vec4 at 112, vec4 at 128, floats at 144/148/152
        // and four bytes of tail padding.
        let mut values = [0.0f32; GLOBALS_BYTES / 4];
        values[0] = self.resolution[0];
        values[1] = self.resolution[1];
        values[2] = 1.0;
        values[3] = self.time;
        values[5] = self.level;
        values[6] = self.flip;
        values[7] = self.slice;
        for (index, channel) in self.channels.iter().enumerate() {
            values[12 + index * 4..16 + index * 4].copy_from_slice(channel);
        }
        values[28..32].copy_from_slice(&self.date);
        values[32..36].copy_from_slice(&self.channel_time);
        values[36] = self.time_delta;
        values[37] = self.frame_rate;
        values[38] = self.sample_rate;

        let mut bytes = [0u8; GLOBALS_BYTES];
        for (index, value) in values.iter().enumerate() {
            bytes[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        // `iFrame` is an `int`, so its slot cannot go through the f32 array.
        // It sits at offset 16: after `vec3 iResolution` and `float iTime`.
        bytes[16..20].copy_from_slice(&self.frame.to_le_bytes());
        bytes
    }
}

/// Seconds between two shader clock readings, and the rate they imply.
fn clock_delta(previous: Option<f32>, now: f32) -> (f32, f32) {
    let delta = match previous {
        Some(previous) if now > previous => now - previous,
        _ => 0.0,
    };
    (delta, if delta > 0.0 { 1.0 / delta } else { 0.0 })
}

/// `iDate` in UTC: year, zero-based month, day of month, seconds of day.
///
/// Shadertoy fills this from the browser's local date. The UI has no time-zone
/// database, so this is UTC; for a background effect the difference is the
/// hour.
fn utc_date() -> [f32; 4] {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let total = now.as_secs();
    let (year, month, day) = civil_from_days((total / 86_400) as i64);
    [
        year as f32,
        month as f32,
        day as f32,
        (total % 86_400) as f32 + now.subsec_nanos() as f32 / 1_000_000_000.0,
    ]
}

/// Proleptic Gregorian date for a day count since 1970-01-01, month zero-based.
///
/// Howard Hinnant's `civil_from_days`; `chrono` is not a dependency for the one
/// value a shader needs.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let days = days + 719_468;
    let era = if days >= 0 { days } else { days - 146_096 } / 146_097;
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = if month <= 2 { year + 1 } else { year };
    (year, (month - 1) as u32, day as u32)
}

/// What a channel samples.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ChannelKey {
    None,
    /// An image file, decoded when the key changes.
    File(PathBuf),
    /// The built-in deterministic noise texture.
    Noise,
    /// The output of an earlier buffer pass.
    Buffer(usize),
}

/// One channel and how it is sampled.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ChannelSpec {
    pub key: ChannelKey,
    pub repeat: bool,
    pub linear: bool,
    /// Slices in the file. `1` is an ordinary 2D texture; more than one makes
    /// the channel a volume, sampled with `texture(iChannelN, vec3)`.
    pub depth: u32,
}

impl ChannelSpec {
    pub fn none() -> Self {
        Self {
            key: ChannelKey::None,
            repeat: true,
            linear: true,
            depth: 1,
        }
    }

    pub fn file(path: impl Into<PathBuf>) -> Self {
        Self {
            key: ChannelKey::File(path.into()),
            repeat: true,
            linear: true,
            depth: 1,
        }
    }

    pub fn buffer(slot: usize) -> Self {
        Self {
            key: ChannelKey::Buffer(slot),
            repeat: false,
            linear: true,
            depth: 1,
        }
    }

    pub fn with_depth(mut self, depth: u32) -> Self {
        self.depth = depth.max(1);
        self
    }

    pub fn with_sampling(mut self, repeat: bool, linear: bool) -> Self {
        self.repeat = repeat;
        self.linear = linear;
        self
    }
}

/// The most slices a volume pass renders. Each one is a draw call, so this is
/// a guard against a typo turning into thousands of them per frame.
pub const MAX_VOLUME_SLICES: u32 = 128;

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

/// A compiled offscreen pass.
#[derive(Debug, Clone)]
pub struct BufferPass {
    pub wgsl: String,
    pub channels: Channels,
    /// Slices the pass renders into. More than one makes the target a volume
    /// that channels sample with `texture(iChannelN, vec3)`.
    pub depth: u32,
}

impl BufferPass {
    /// A 2D pass, which is what a buffer is unless the scene says otherwise.
    pub fn flat(wgsl: String) -> Self {
        Self {
            wgsl,
            channels: empty_channels(),
            depth: 1,
        }
    }
}

/// Which changing inputs a pass actually reads.
///
/// A pass that never reads `iTime`-family globals or `iLevel` produces the
/// same pixels for the lifetime of an [`Entry`], so the frame loop can skip
/// its render pass instead of recomputing a static background every vsync.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct PassDeps {
    /// Reads `iTime`, `iFrame`, `iTimeDelta`, `iFrameRate`, `iDate` or
    /// `iChannelTime`.
    clock: bool,
    /// Reads `iLevel`.
    level: bool,
}

impl PassDeps {
    fn merge(&mut self, other: Self) {
        self.clock |= other.clock;
        self.level |= other.level;
    }
}

/// One compiled pass: its WGSL, a cache key, its channels and its inputs.
#[derive(Debug, Clone)]
struct PassSpec {
    wgsl: Arc<String>,
    key: u64,
    channels: Channels,
    deps: PassDeps,
}

impl PassSpec {
    fn new(wgsl: String, channels: Channels) -> Self {
        let key = fnv1a(wgsl.as_bytes());
        let deps = pass_deps(&wgsl);
        Self {
            wgsl: Arc::new(wgsl),
            key,
            channels,
            deps,
        }
    }

    fn with_channels(&self, channels: Channels) -> Self {
        Self {
            wgsl: self.wgsl.clone(),
            key: self.key,
            channels,
            deps: self.deps,
        }
    }
}

/// Maps every WGSL function to its body. Naga output has no strings or
/// preprocessor text, so a small brace scanner is enough; comments are
/// skipped so a hand-written test shader cannot spoof a dependency.
fn wgsl_functions(wgsl: &str) -> HashMap<&str, &str> {
    let bytes = wgsl.as_bytes();
    let mut functions = HashMap::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'/') {
            index += 2;
            while index < bytes.len() && bytes[index] != b'\n' {
                index += 1;
            }
            continue;
        }
        if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'*') {
            index += 2;
            while index < bytes.len() {
                if bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/') {
                    index += 2;
                    break;
                }
                index += 1;
            }
            continue;
        }
        if !(bytes[index].is_ascii_alphabetic() || bytes[index] == b'_') {
            index += 1;
            continue;
        }
        let start = index;
        index += 1;
        while index < bytes.len() && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
        {
            index += 1;
        }
        if &wgsl[start..index] != "fn" {
            continue;
        }
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index >= bytes.len() || !(bytes[index].is_ascii_alphabetic() || bytes[index] == b'_') {
            continue;
        }
        let name_start = index;
        index += 1;
        while index < bytes.len() && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
        {
            index += 1;
        }
        let name = &wgsl[name_start..index];
        let Some(open) = wgsl[index..].find('{') else {
            continue;
        };
        let body_start = index + open + 1;
        let mut depth = 1usize;
        let mut cursor = body_start;
        while cursor < bytes.len() && depth > 0 {
            match bytes[cursor] {
                b'{' => depth += 1,
                b'}' => depth -= 1,
                _ => {}
            }
            cursor += 1;
        }
        if depth == 0 {
            functions.insert(name, &wgsl[body_start..cursor - 1]);
            index = cursor;
        }
    }
    functions
}

/// Identifiers in a WGSL body, with whether a call follows (`name(`).
fn wgsl_identifiers(body: &str) -> Vec<(&str, bool)> {
    let bytes = body.as_bytes();
    let mut identifiers = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'/') {
            index += 2;
            while index < bytes.len() && bytes[index] != b'\n' {
                index += 1;
            }
            continue;
        }
        if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'*') {
            index += 2;
            while index < bytes.len() {
                if bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/') {
                    index += 2;
                    break;
                }
                index += 1;
            }
            continue;
        }
        if !(bytes[index].is_ascii_alphabetic() || bytes[index] == b'_') {
            index += 1;
            continue;
        }
        let start = index;
        index += 1;
        while index < bytes.len() && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
        {
            index += 1;
        }
        let mut lookahead = index;
        while lookahead < bytes.len() && bytes[lookahead].is_ascii_whitespace() {
            lookahead += 1;
        }
        identifiers.push((&body[start..index], bytes.get(lookahead) == Some(&b'(')));
    }
    identifiers
}

/// Reads the clock/level dependencies reachable from `mainImage`.
///
/// The generated wrapper calls `mainImage` and always unpacks the clock
/// globals, so starting from `mainImage` (rather than scanning every
/// function) keeps those wrapper-only reads out. A hand-written WGSL test
/// without `mainImage` is treated conservatively as depending on everything.
fn pass_deps(wgsl: &str) -> PassDeps {
    let functions = wgsl_functions(wgsl);
    let Some(root) = functions.get("mainImage").copied() else {
        return PassDeps {
            clock: true,
            level: true,
        };
    };

    let mut deps = PassDeps::default();
    let mut seen = std::collections::HashSet::new();
    let mut stack = vec![root];
    while let Some(body) = stack.pop() {
        for (identifier, is_call) in wgsl_identifiers(body) {
            match identifier {
                "iTime" | "iFrame" | "iTimeDelta" | "iFrameRate" | "iDate" | "iChannelTime"
                | "v1vid_channel_time" => deps.clock = true,
                "iLevel" => deps.level = true,
                _ => {}
            }
            if is_call
                && seen.insert(identifier)
                && let Some(callee) = functions.get(identifier).copied()
            {
                stack.push(callee);
            }
        }
    }
    deps
}

/// Resolves buffer dependencies across passes and marks feedback cycles as
/// frame-driven. Image and buffer passes inherit the inputs of every buffer
/// they sample, so a static image over a clock-driven buffer still redraws.
fn effective_deps(spec: &ShaderSpec) -> ([PassDeps; 4], PassDeps) {
    let mut own = [PassDeps::default(); 4];
    for (slot, pass) in spec.buffers.iter().enumerate() {
        if let Some(pass) = pass {
            own[slot] = pass.deps;
        }
    }

    let mut reaches = [[false; 4]; 4];
    for (slot, pass) in spec.buffers.iter().enumerate() {
        let Some(pass) = pass else { continue };
        for channel in &pass.channels {
            if let ChannelKey::Buffer(sampled) = channel.key
                && sampled < 4
            {
                reaches[slot][sampled] = true;
            }
        }
    }
    let mut image_reaches = [false; 4];
    for channel in &spec.image.channels {
        if let ChannelKey::Buffer(sampled) = channel.key
            && sampled < 4
        {
            image_reaches[sampled] = true;
        }
    }

    for middle in 0..4 {
        for start in 0..4 {
            if !reaches[start][middle] {
                continue;
            }
            for end in 0..4 {
                if reaches[middle][end] {
                    reaches[start][end] = true;
                }
            }
        }
    }
    for middle in 0..4 {
        if !image_reaches[middle] {
            continue;
        }
        for end in 0..4 {
            if reaches[middle][end] {
                image_reaches[end] = true;
            }
        }
    }

    // A pass sampling itself or a cycle of passes evolves frame by frame even
    // when it never reads iTime; keep that feedback trail running exactly as
    // before when the stage clock advances.
    for (slot, row) in reaches.iter().enumerate() {
        if row[slot] {
            own[slot].clock = true;
        }
    }

    let mut resolved = [PassDeps::default(); 4];
    for (slot, deps) in resolved.iter_mut().enumerate() {
        let mut merged = own[slot];
        for (other, other_deps) in own.iter().enumerate() {
            if other == slot || reaches[slot][other] {
                merged.merge(*other_deps);
            }
        }
        *deps = merged;
    }

    let mut image_deps = spec.image.deps;
    for (slot, deps) in own.iter().enumerate() {
        if image_reaches[slot] {
            image_deps.merge(*deps);
        }
    }
    (resolved, image_deps)
}

fn pass_runs(valid: bool, deps: PassDeps, time_changed: bool, level_changed: bool) -> bool {
    !valid || (deps.clock && time_changed) || (deps.level && level_changed)
}

#[derive(Debug, Clone)]
struct ShaderSpec {
    key: u64,
    image: PassSpec,
    /// A → D; `None` skips the pass.
    buffers: [Option<PassSpec>; 4],
    /// Slices each buffer renders into; 1 is a plain 2D target.
    buffer_depths: [u32; 4],
    /// Offscreen passes render at this fraction of the window. They are
    /// sampled back at full size, so a heavy raymarch can run below native
    /// resolution without changing the image pass.
    buffer_scale: f32,
    /// The image pass renders at this fraction and is upscaled with a linear
    /// blit. 1.0 draws straight to the surface, as before.
    image_scale: f32,
}

/// Reads and compiles a Shadertoy-style GLSL file.
pub fn load(source: &Path) -> Result<BackgroundShader, String> {
    let text = std::fs::read_to_string(source)
        .map_err(|error| format!("{}: {error}", source.display()))?;
    let wgsl = compile(&text).map_err(|error| format!("{}: {error}", source.display()))?;
    Ok(BackgroundShader::new(wgsl))
}

/// Drops directives that only make sense in a standalone GLSL file. Shadertoy
/// sources have no `#version`, but files copied from elsewhere often do, and a
/// second one cannot follow ours. `precision` lines are GLSL ES only.
///
/// The lines are emptied rather than removed: naga reports positions against
/// the wrapped source, and keeping the line count is what lets those positions
/// be translated back to the user's file.
fn sanitize_source(source: &str) -> String {
    let mut cleaned = String::with_capacity(source.len());
    for line in source.split_inclusive('\n') {
        let directive = {
            let trimmed = line.trim_start();
            trimmed.starts_with("#version") || trimmed.starts_with("precision ")
        };
        if !directive {
            cleaned.push_str(line);
        } else if line.ends_with('\n') {
            // Preserve CRLF without keeping the directive itself.
            if line.ends_with("\r\n") {
                cleaned.push('\r');
            }
            cleaned.push('\n');
        }
    }
    cleaned
}

/// A declaration the pass pipeline cannot satisfy.
#[derive(Clone, Copy)]
enum UnsupportedDeclaration {
    /// A fragment output other than the wrapper's `v1vid_color`.
    Output,
    /// A uniform or storage block; `binding` says whether it carried a
    /// `layout(binding = N)` qualifier.
    Uniform { binding: bool },
    /// A shadow sampler type, which needs a depth texture and a comparison
    /// sampler. A channel is a colour texture.
    ShadowSampler,
    /// A cube sampler type, which needs six faces. A channel is one 2D image.
    CubeSampler,
}

impl UnsupportedDeclaration {
    fn message(self) -> &'static str {
        match self {
            Self::Output => {
                "only one fragment output is supported; write through mainImage's `fragColor` \
                 parameter instead of declaring `out` variables"
            }
            Self::Uniform { binding: true } => {
                "`layout(binding = N)` is not supported; the runtime binds Globals at 0 and \
                 iChannel0-3 at 1-8"
            }
            Self::Uniform { binding: false } => {
                "user-declared uniforms are not supported; use the globals (iTime, iResolution, \
                 ...) and iChannel0-3"
            }
            Self::ShadowSampler => {
                "shadow samplers need a depth texture and a comparison sampler; a channel is a \
                 colour texture, so sample the depth channel and compare manually"
            }
            Self::CubeSampler => {
                "cube samplers need six faces; a channel is one 2D image, so sample an \
                 equirectangular image or provide the faces explicitly"
            }
        }
    }
}

/// Blanks comments, string literals and preprocessor directives, keeping the
/// source length and its newlines so positions stay valid.
///
/// A macro definition can name a keyword (`#define OUT out`) and a comment can
/// contain anything; scanning the raw text would reject both. The lines that
/// start with `#` are blanked including backslash continuations.
fn mask_non_code(source: &str) -> Vec<u8> {
    let bytes = source.as_bytes();
    let mut masked = bytes.to_vec();
    let mut index = 0;
    let mut line_start = true;

    while index < bytes.len() {
        match bytes[index] {
            b'\n' => {
                line_start = true;
                index += 1;
            }
            b' ' | b'\t' | b'\r' => index += 1,
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    masked[index] = b' ';
                    index += 1;
                }
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                masked[index] = b' ';
                masked[index + 1] = b' ';
                index += 2;
                while index < bytes.len() {
                    if bytes[index] == b'\n' {
                        line_start = true;
                        index += 1;
                        continue;
                    }
                    let closing = bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/');
                    masked[index] = b' ';
                    index += 1;
                    if closing {
                        masked[index] = b' ';
                        index += 1;
                        break;
                    }
                }
            }
            b'"' => {
                masked[index] = b' ';
                index += 1;
                while index < bytes.len() && bytes[index] != b'"' && bytes[index] != b'\n' {
                    masked[index] = b' ';
                    index += 1;
                    if bytes[index - 1] == b'\\' && index < bytes.len() && bytes[index] != b'\n' {
                        masked[index] = b' ';
                        index += 1;
                    }
                }
                if index < bytes.len() && bytes[index] == b'"' {
                    masked[index] = b' ';
                    index += 1;
                }
                line_start = false;
            }
            b'#' if line_start => loop {
                if index >= bytes.len() {
                    break;
                }
                if bytes[index] == b'\n' {
                    // A trailing backslash continues the directive on the
                    // next line; the newline itself has to stay.
                    let mut last = index;
                    while last > 0 && matches!(bytes[last - 1], b' ' | b'\t' | b'\r') {
                        last -= 1;
                    }
                    let continued = last > 0 && bytes[last - 1] == b'\\';
                    index += 1;
                    line_start = true;
                    if !continued {
                        break;
                    }
                    continue;
                }
                masked[index] = b' ';
                index += 1;
            },
            _ => {
                line_start = false;
                index += 1;
            }
        }
    }

    masked
}

/// Finds a sampler type the channel model cannot bind in the masked source.
///
/// A bare `uniform sampler2DShadow` reaches the `uniform` keyword before the
/// type, so this runs first and gives the type its own message.
fn find_sampler_type(masked: &[u8]) -> Option<(u32, u32, UnsupportedDeclaration)> {
    let mut line = 1u32;
    let mut column = 1u32;
    let mut index = 0;

    while index < masked.len() {
        let byte = masked[index];
        if byte == b'\n' {
            line += 1;
            column = 1;
            index += 1;
            continue;
        }
        if byte.is_ascii_whitespace() {
            column += 1;
            index += 1;
            continue;
        }
        if byte.is_ascii_alphabetic() || byte == b'_' {
            let start = index;
            let start_column = column;
            while index < masked.len()
                && (masked[index].is_ascii_alphanumeric() || masked[index] == b'_')
            {
                index += 1;
                column += 1;
            }
            let word = &masked[start..index];
            if word == b"sampler1DShadow"
                || word == b"sampler2DShadow"
                || word == b"samplerCubeShadow"
                || word == b"sampler2DArrayShadow"
                || word == b"samplerCubeArrayShadow"
            {
                return Some((line, start_column, UnsupportedDeclaration::ShadowSampler));
            }
            if word == b"samplerCube"
                || word == b"samplerCubeArray"
                || word == b"textureCube"
                || word == b"textureCubeArray"
            {
                return Some((line, start_column, UnsupportedDeclaration::CubeSampler));
            }
            continue;
        }
        column += 1;
        index += 1;
    }

    None
}

/// Finds the first global `out`, `uniform` or `buffer` declaration, or a
/// shadow sampler.
///
/// Naga accepts both an extra output at `location = 1` and a user uniform at
/// `binding = 9`; the IR even validates, and the failure only appears when the
/// pipeline is built against bindings that do not exist. Compiling is the
/// right place to say so, because that is where the shader's file and line are
/// still known.
fn unsupported_declaration(source: &str) -> Option<(u32, u32, UnsupportedDeclaration)> {
    let masked = mask_non_code(source);
    if let Some((line, column, kind)) = find_sampler_type(&masked) {
        return Some((line, column, kind));
    }
    let mut line = 1u32;
    let mut column = 1u32;
    let mut paren = 0i32;
    let mut brace = 0i32;
    let mut layout_open = false;
    let mut layout_depth = 0i32;
    let mut pending_binding = false;
    let mut index = 0;

    while index < masked.len() {
        let byte = masked[index];
        if byte == b'\n' {
            line += 1;
            column = 1;
            index += 1;
            continue;
        }
        if byte.is_ascii_whitespace() {
            column += 1;
            index += 1;
            continue;
        }
        match byte {
            b'(' => {
                paren += 1;
                if layout_open {
                    layout_depth = paren;
                    layout_open = false;
                }
                column += 1;
                index += 1;
            }
            b')' => {
                if layout_depth != 0 && paren == layout_depth {
                    layout_depth = 0;
                }
                paren -= 1;
                column += 1;
                index += 1;
            }
            b'{' => {
                brace += 1;
                column += 1;
                index += 1;
            }
            b'}' => {
                brace -= 1;
                if paren == 0 && brace == 0 {
                    pending_binding = false;
                }
                column += 1;
                index += 1;
            }
            b';' => {
                if paren == 0 && brace == 0 {
                    pending_binding = false;
                }
                column += 1;
                index += 1;
            }
            byte if byte.is_ascii_alphabetic() || byte == b'_' => {
                let start = index;
                let start_column = column;
                while index < masked.len()
                    && (masked[index].is_ascii_alphanumeric() || masked[index] == b'_')
                {
                    index += 1;
                    column += 1;
                }
                let word = &masked[start..index];
                if word == b"binding" && layout_depth != 0 {
                    pending_binding = true;
                }
                if paren == 0 && brace == 0 {
                    match word {
                        b"out" => {
                            return Some((line, start_column, UnsupportedDeclaration::Output));
                        }
                        b"uniform" | b"buffer" => {
                            return Some((
                                line,
                                start_column,
                                UnsupportedDeclaration::Uniform {
                                    binding: pending_binding,
                                },
                            ));
                        }
                        b"layout" => layout_open = true,
                        _ => {}
                    }
                }
            }
            _ => {
                column += 1;
                index += 1;
            }
        }
    }

    None
}

/// Prefix of the errors produced for declarations the pipeline cannot bind.
const UNSUPPORTED_DECLARATION: &str = "GLSL: unsupported declaration: ";

/// True when `error` is a compile-time rejection of a declaration the pass
/// pipeline cannot provide, rather than a GLSL or naga error.
///
/// The oracle and the corpus scanner use this to keep a deliberate rejection
/// out of the "glslang accepts, we reject" gap count.
pub fn is_unsupported_declaration(error: &str) -> bool {
    error.starts_with(UNSUPPORTED_DECLARATION)
}

/// Rejects the global declarations the pass pipeline cannot bind, before naga
/// is asked to compile them.
fn reject_unsupported_declarations(source: &str) -> Result<(), String> {
    match unsupported_declaration(source) {
        Some((line, column, kind)) => Err(format!(
            "{UNSUPPORTED_DECLARATION}line {line}:{column}: {}",
            kind.message()
        )),
        None => Ok(()),
    }
}

/// Finds the source spans of `mat2(vec4)` constructions.
///
/// naga's GLSL front-end lowers a matrix built from one vector to a matrix
/// compose whose components are that vector (once, or repeated per column).
/// The validator wants one column vector per component, so such a module fails
/// with "Composing 0's component type is not expected" even though the GLSL is
/// legal. The compose carries the span of the original call, which is what
/// makes a precise source rewrite possible.
///
/// `mat2(mat2)` and `mat2(scalar)` take other lowering paths; the resolved type
/// check keeps them out of this list.
fn matrix_from_vector_spans(module: &naga::Module) -> Vec<std::ops::Range<usize>> {
    use naga::{Expression, TypeInner, VectorSize};

    let matrices: Vec<naga::Handle<naga::Type>> = module
        .types
        .iter()
        .filter(|(_, ty)| {
            matches!(
                ty.inner,
                TypeInner::Matrix {
                    columns: VectorSize::Bi,
                    rows: VectorSize::Bi,
                    ..
                }
            )
        })
        .map(|(handle, _)| handle)
        .collect();

    if matrices.is_empty() {
        return Vec::new();
    }

    let mut spans = Vec::new();

    for function in module.functions.iter().map(|(_, function)| function) {
        let context = naga::proc::ResolveContext::with_locals(
            module,
            &function.local_variables,
            &function.arguments,
        );
        let mut typifier = naga::front::Typifier::new();

        for (handle, expression) in function.expressions.iter() {
            let Expression::Compose { ty, components } = expression else {
                continue;
            };
            if !matrices.contains(ty) {
                continue;
            }

            let component = match components.as_slice() {
                [only] => *only,
                [first, second] if first == second => *first,
                _ => continue,
            };
            if typifier
                .grow(component, &function.expressions, &context)
                .is_err()
            {
                continue;
            }
            if !matches!(
                typifier.get(component, &module.types),
                TypeInner::Vector {
                    size: VectorSize::Quad,
                    ..
                }
            ) {
                continue;
            }

            if let Some(range) = function.expressions.get_span(handle).to_range() {
                spans.push(range);
            }
        }
    }

    spans.sort_by_key(|range| range.start);
    spans.dedup();
    spans
}

/// Turns `mat2(expr)` into `mat2((expr).xy, (expr).zw)`.
///
/// The argument is used twice, which is what the IR fix would avoid for a call
/// with side effects. Shadertoy helpers are pure, and this path only runs for
/// the matrix-from-vector shape naga cannot lower itself.
fn split_matrix_call(call: &str) -> Option<String> {
    let open = call.find('(')?;
    let name = call[..open].trim();
    if name != "mat2" && name != "mat2x2" {
        return None;
    }

    let close = call.rfind(')')?;
    if close <= open {
        return None;
    }

    let argument = &call[open + 1..close];
    if has_top_level_comma(argument) {
        return None;
    }

    Some(format!("mat2(({argument}).xy, ({argument}).zw)"))
}

fn has_top_level_comma(text: &str) -> bool {
    let mut depth = 0i32;
    for character in text.chars() {
        match character {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => return true,
            _ => {}
        }
    }
    false
}

fn parse_glsl(wrapped: &str, rewritten: bool, wrapper: Wrapper) -> Result<naga::Module, String> {
    let mut frontend = naga::front::glsl::Frontend::default();
    frontend
        .parse(
            &naga::front::glsl::Options {
                stage: naga::ShaderStage::Fragment,
                defines: Default::default(),
            },
            wrapped,
        )
        .map_err(|errors| {
            format!(
                "GLSL: {}",
                describe_parse_errors(&errors, wrapped, rewritten, wrapper)
            )
        })
}

/// naga reports a builtin called with the wrong argument types as an unknown
/// function, which reads like the function is missing. Say so.
fn builtin_hint(kind: &naga::front::glsl::ErrorKind) -> &'static str {
    const BUILTINS: &[&str] = &[
        "texture",
        "textureLod",
        "textureGrad",
        "textureOffset",
        "textureProj",
        "texelFetch",
        "textureSize",
        "modf",
        "frexp",
        "matrixCompMult",
        "outerProduct",
        "isnan",
        "isinf",
        "clamp",
        "mix",
        "smoothstep",
        "step",
        "dot",
        "cross",
        "normalize",
        "inverse",
        "transpose",
        "determinant",
    ];

    // The front-end has no dedicated variant for this; it formats the name
    // into a semantic error.
    let naga::front::glsl::ErrorKind::SemanticError(message) = kind else {
        return "";
    };
    let Some(name) = message
        .strip_prefix("Unknown function '")
        .and_then(|rest| rest.strip_suffix('\''))
    else {
        return "";
    };

    if name == "interpolateAtCentroid" {
        return " (interpolateAtCentroid needs an interpolated fragment input; this pipeline has no \
                varyings, so use gl_FragCoord or F / iResolution)";
    }

    if name.starts_with("v1vid_") || BUILTINS.contains(&name) {
        " (a builtin called with the wrong argument types is reported this way)"
    } else {
        ""
    }
}

/// Flattens a validation error and its causes.
///
/// `WithSpan` only prints the outermost message — "Function [9] 'mainImage'
/// is invalid" — because naga puts the reason in the `source` chain. Without
/// walking it the report says nothing about what is actually wrong.
fn describe_validation_error(
    error: &naga::WithSpan<naga::valid::ValidationError>,
    module: &naga::Module,
    wrapped: &str,
    positions: bool,
    wrapper: Wrapper,
) -> String {
    let mut message = error.to_string();
    let mut cause = std::error::Error::source(error);
    while let Some(inner) = cause {
        message.push_str(": ");
        message.push_str(&inner.to_string());
        cause = std::error::Error::source(inner);
    }

    if let Some((value, target)) = store_types(error.as_inner(), module) {
        message.push_str(&format!(" (assigning {value} to {target})"));
    }

    let position = positions
        .then(|| validation_position(error, module, wrapped, wrapper))
        .flatten();

    match position {
        Some(position) => format!("line {position}: {message}"),
        None => message,
    }
}

/// The two types of a store mismatch, when the target is a plain variable.
///
/// naga names the expressions by handle; without the types the message says
/// nothing a shader author can act on.
fn store_types(
    error: &naga::valid::ValidationError,
    module: &naga::Module,
) -> Option<(String, String)> {
    use naga::{Expression, valid::FunctionError};

    let naga::valid::ValidationError::Function { handle, source, .. } = error else {
        return None;
    };
    let FunctionError::InvalidStoreTypes { pointer, value } = source else {
        return None;
    };

    let function = &module.functions[*handle];
    let target = match &function.expressions[*pointer] {
        Expression::LocalVariable(variable) => function.local_variables[*variable].ty,
        Expression::GlobalVariable(variable) => module.global_variables[*variable].ty,
        _ => return None,
    };

    let context = naga::proc::ResolveContext::with_locals(
        module,
        &function.local_variables,
        &function.arguments,
    );
    let mut typifier = naga::front::Typifier::new();
    typifier
        .grow(*value, &function.expressions, &context)
        .ok()?;

    Some((
        type_name(typifier.get(*value, &module.types)),
        type_name(&module.types[target].inner),
    ))
}

fn type_name(inner: &naga::TypeInner) -> String {
    use naga::{ScalarKind, TypeInner, VectorSize};

    let scalar = |kind: ScalarKind| match kind {
        ScalarKind::Float => "float",
        ScalarKind::Sint => "int",
        ScalarKind::Uint => "uint",
        ScalarKind::Bool => "bool",
        _ => "scalar",
    };

    match inner {
        TypeInner::Scalar(scalar_kind) => scalar(scalar_kind.kind).to_string(),
        TypeInner::Vector { size, scalar: kind } => {
            let prefix = match (kind.kind, size) {
                (ScalarKind::Float, _) => "vec",
                (ScalarKind::Sint, _) => "ivec",
                (ScalarKind::Uint, _) => "uvec",
                (ScalarKind::Bool, _) => "bvec",
                _ => "vec",
            };
            let width = match size {
                VectorSize::Bi => 2,
                VectorSize::Tri => 3,
                VectorSize::Quad => 4,
            };
            format!("{prefix}{width}")
        }
        _ => "a value".to_string(),
    }
}

/// The position of a validation error.
///
/// `WithSpan` carries spans for some errors, but a store mismatch only names
/// the two expressions, so the fallback reads the span of the pointer
/// expression (the assignment's left-hand side) from the module.
fn validation_position(
    error: &naga::WithSpan<naga::valid::ValidationError>,
    module: &naga::Module,
    wrapped: &str,
    wrapper: Wrapper,
) -> Option<String> {
    // The expression span is more specific than the function span that
    // `WithSpan` may carry, so it wins when both exist.
    inner_span(error.as_inner(), module)
        .and_then(|span| span_position(span, wrapped, wrapper))
        .or_else(|| {
            error
                .spans()
                .find_map(|(span, _context)| span_position(*span, wrapped, wrapper))
        })
}

fn inner_span(error: &naga::valid::ValidationError, module: &naga::Module) -> Option<naga::Span> {
    let naga::valid::ValidationError::Function { handle, source, .. } = error else {
        return None;
    };
    let function = &module.functions[*handle];

    match source {
        naga::valid::FunctionError::InvalidStoreTypes { pointer, .. } => {
            Some(function.expressions.get_span(*pointer))
        }
        _ => None,
    }
}

/// A span translated to a `line:column` in the user's file, if it points
/// inside the source rather than the generated wrapper.
fn span_position(span: naga::Span, wrapped: &str, wrapper: Wrapper) -> Option<String> {
    let source_end = wrapped.len() - FOOTER.len();

    let location = span.location(wrapped);
    (wrapper.start..source_end)
        .contains(&(location.offset as usize))
        .then(|| {
            format!(
                "{}:{}",
                location.line_number - wrapper.lines,
                location.line_position
            )
        })
}

/// Where the user's source starts inside the wrapped text. The header depends
/// on the pass's channel dimensions, so its length is not a constant.
#[derive(Debug, Clone, Copy)]
struct Wrapper {
    start: usize,
    lines: u32,
}

impl Wrapper {
    fn new(header: &str, body_prefix: &str) -> Self {
        Self {
            start: header.len(),
            lines: (header.matches('\n').count() + body_prefix.matches('\n').count()) as u32,
        }
    }
}

/// Turns naga's byte spans into `line:column` positions in the user's file.
///
/// Only spans inside the user's source are translated: a span in the wrapper
/// (a missing `mainImage`, for instance) has no line in the file to point at.
/// After a sampler rewrite the text naga sees is printed from the AST, so its
/// lines have drifted; those errors keep their description but lose the
/// position rather than pointing at the wrong line.
fn describe_parse_errors(
    errors: &naga::front::glsl::ParseErrors,
    wrapped: &str,
    rewritten: bool,
    wrapper: Wrapper,
) -> String {
    let source_start = wrapper.start;
    let source_end = wrapped.len() - FOOTER.len();

    errors
        .errors
        .iter()
        .map(|error| {
            let kind = error.kind.to_string();
            let hint = builtin_hint(&error.kind);
            let location = error.meta.location(wrapped);
            if rewritten || !(source_start..source_end).contains(&(location.offset as usize)) {
                return format!("{kind}{hint}");
            }

            format!(
                "line {}:{}: {kind}{hint}",
                location.line_number - wrapper.lines,
                location.line_position
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Wraps a Shadertoy source and transpiles it to WGSL. Every channel is 2D;
/// a pass that binds a volume uses [`compile_with_depths`].
pub fn compile(source: &str) -> Result<String, String> {
    compile_with_depths(source, &[1; 4])
}

/// `depths[i] > 1` makes channel `i` a volume: the header declares it as a 3D
/// texture so `texture(iChannelN, vec3)` is a 3D lookup.
pub fn compile_with_depths(source: &str, depths: &[u32; 4]) -> Result<String, String> {
    let source = sanitize_source(source);
    // Reject global bindings the runtime does not create before naga accepts
    // them: they validate, and only pipeline creation notices.
    reject_unsupported_declarations(&source)?;
    // The helpers go through the same rewriter as the source: the gather shim
    // takes a `sampler2D` parameter, which naga cannot parse until the
    // rewriter has specialised it per channel. Naga cannot parse sampler2D
    // parameters or locals; rewrite those away first. A source the rewriter
    // does not understand is passed through unchanged, so the error still
    // comes from naga. A rewritten source is printed afresh, so its line
    // numbers no longer match the file and errors from it are reported without
    // a position.
    // A function with a sampler parameter cannot be parsed by naga until it is
    // specialised, so the gather shims are only present when the source
    // actually mentions gather. An unused one would break every other shader.
    let helpers = if source.contains("textureGather") {
        format!("{HEADER_HELPERS}{HEADER_GATHER}")
    } else {
        HEADER_HELPERS.to_owned()
    };
    let body = format!("{helpers}{source}");
    let (body, rewritten) = match crate::stage::glsl_fix::rewrite(&body) {
        Some(rewritten) => (rewritten, true),
        None => (body, false),
    };
    let header = header_prefix(depths);
    let wrapper = Wrapper::new(&header, &helpers);
    let mut wrapped = format!("{header}{body}{FOOTER}");
    // Rewrites keep the line count unless the argument itself spans lines, so
    // later errors keep pointing at the right line as long as this stays
    // false. Columns after an edit may shift on the same line.
    let mut lines_shifted = false;
    let mut module = parse_glsl(&wrapped, rewritten, wrapper)?;

    // `mat2(vec4)` is legal GLSL that naga cannot lower. The module knows
    // which calls those are and where they start, so the source is repaired
    // and parsed again. Four rounds is far more than a real shader needs; the
    // loop stops as soon as a round changes nothing.
    for _ in 0..4 {
        let spans = matrix_from_vector_spans(&module);
        if spans.is_empty() {
            break;
        }

        let mut changed = false;
        for range in spans.into_iter().rev() {
            let Some(call) = wrapped.get(range.clone()).map(str::to_owned) else {
                continue;
            };
            let Some(replacement) = split_matrix_call(&call) else {
                continue;
            };
            if replacement == call {
                continue;
            }
            if call.matches('\n').count() != replacement.matches('\n').count() {
                lines_shifted = true;
            }

            wrapped.replace_range(range, &replacement);
            changed = true;
        }

        if !changed {
            break;
        }

        module = parse_glsl(&wrapped, rewritten || lines_shifted, wrapper)?;
    }

    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .map_err(|error| {
        format!(
            "GLSL: {}",
            describe_validation_error(
                &error,
                &module,
                &wrapped,
                !(rewritten || lines_shifted),
                wrapper,
            )
        )
    })?;

    let fragment =
        naga::back::wgsl::write_string(&module, &info, naga::back::wgsl::WriterFlags::empty())
            .map_err(|error| format!("WGSL: {error:?}"))?;

    Ok(format!("{VERTEX_WGSL}\n{fragment}"))
}

/// Appended after a Common source so it compiles on its own. It sits after
/// Common, so Common's line numbers are the ones the author wrote.
const COMMON_STUB: &str =
    "\nvoid mainImage(out vec4 fragColor, in vec2 fragCoord) {\n    fragColor = vec4(0.0);\n}\n";

/// Compiles a pass with the scene's Common source in front of it, so helpers
/// defined there are visible to every pass. A position inside Common is
/// reported as `Common line L:C`; a position in the pass keeps its own line.
pub fn compile_with_common(common: Option<&str>, source: &str) -> Result<String, String> {
    compile_with_common_depths(common, source, &[1; 4])
}

/// `compile_with_common` for a pass whose channels are not all 2D.
pub fn compile_with_common_depths(
    common: Option<&str>,
    source: &str,
    depths: &[u32; 4],
) -> Result<String, String> {
    let Some(common) = common.filter(|common| !common.trim().is_empty()) else {
        return compile_with_depths(source, depths);
    };

    // Common's lines, then one separator line, come before the pass: the
    // pass's line 1 is line `common_lines + 1` of the combined text.
    let common_lines = common.matches('\n').count() as u32 + 1;
    let combined = format!("{common}\n{source}");
    compile_with_depths(&combined, depths).map_err(|error| relocate_positions(&error, common_lines))
}

/// Compiles a Common source by itself, with a stub `mainImage` after it.
pub fn compile_common(common: &str) -> Result<String, String> {
    compile_common_depths(common, &[1; 4])
}

/// `compile_common` with the channel dimensions the passes use, so a Common
/// that samples a volume is checked against the right header.
pub fn compile_common_depths(common: &str, depths: &[u32; 4]) -> Result<String, String> {
    compile_with_depths(&format!("{common}{COMMON_STUB}"), depths)
}

/// Rewrites the `line L:C` positions of a compile error from the combined text
/// back to the pass, or to Common when the position falls in its lines.
fn relocate_positions(error: &str, common_lines: u32) -> String {
    let mut out = String::new();
    let mut rest = error;
    while let Some(at) = rest.find("line ") {
        out.push_str(&rest[..at]);
        let after = &rest[at + "line ".len()..];
        let line_digits = after.bytes().take_while(u8::is_ascii_digit).count();
        let (line_text, tail) = after.split_at(line_digits);
        let column_digits = tail.strip_prefix(':').map_or(0, |column| {
            column.bytes().take_while(u8::is_ascii_digit).count()
        });
        if line_digits == 0 || column_digits == 0 {
            out.push_str("line ");
            rest = after;
            continue;
        }

        let column = &tail[1..1 + column_digits];
        let line: u32 = line_text.parse().unwrap_or(0);
        if line > common_lines {
            out.push_str(&format!("line {}:{column}", line - common_lines));
        } else {
            out.push_str(&format!("Common line {line}:{column}"));
        }
        rest = &tail[1 + column_digits..];
    }
    out.push_str(rest);
    out
}

/// A compiled background shader, ready to be used as an iced shader program.
#[derive(Debug, Clone)]
pub struct BackgroundShader {
    spec: Arc<ShaderSpec>,
    /// Playback seconds and loudness, frozen while paused.
    time: f32,
    level: f32,
}

impl BackgroundShader {
    pub fn new(wgsl: String) -> Self {
        let image = PassSpec::new(wgsl, empty_channels());
        Self {
            spec: Arc::new(ShaderSpec {
                key: image.key,
                image,
                buffers: [None, None, None, None],
                buffer_depths: [1; 4],
                buffer_scale: 1.0,
                image_scale: 1.0,
            }),
            time: 0.0,
            level: 0.0,
        }
    }

    pub fn wgsl(&self) -> &str {
        &self.spec.image.wgsl
    }

    /// Sets the image pass's channels; unused slots are `ChannelSpec::none()`.
    pub fn with_channels(self, channels: Channels) -> Self {
        let mut spec = (*self.spec).clone();
        spec.image = PassSpec::new(spec.image.wgsl.as_ref().clone(), channels);
        spec.key = combine_key(&spec);
        Self {
            spec: Arc::new(spec),
            ..self
        }
    }

    /// Adds the offscreen passes. `None` skips that slot.
    pub fn with_buffers(self, buffers: [Option<BufferPass>; 4]) -> Self {
        let mut spec = (*self.spec).clone();
        let mut depths = [1; 4];
        for (slot, pass) in buffers.into_iter().enumerate() {
            let Some(pass) = pass else { continue };
            depths[slot] = pass.depth.clamp(1, MAX_VOLUME_SLICES);
            spec.buffers[slot] = Some(PassSpec::new(pass.wgsl, pass.channels));
        }
        spec.buffer_depths = depths;
        spec.key = combine_key(&spec);
        Self {
            spec: Arc::new(spec),
            ..self
        }
    }

    /// Sets how much of the window the offscreen passes render at.
    ///
    /// The image pass stays at window resolution; only A–D shrink. The value
    /// is part of the cache key, so a change rebuilds the targets instead of
    /// reusing textures of the wrong size.
    pub fn with_buffer_scale(self, scale: f32) -> Self {
        let scale = scale.clamp(0.25, 1.0);
        if (self.spec.buffer_scale - scale).abs() < f32::EPSILON {
            return self;
        }

        let mut spec = (*self.spec).clone();
        spec.buffer_scale = scale;
        spec.key = combine_key(&spec);
        Self {
            spec: Arc::new(spec),
            ..self
        }
    }

    /// Sets how much of the window the image pass renders at. Below 1.0 the
    /// pass renders offscreen at that size and is upscaled with a linear blit;
    /// 1.0 keeps the direct path, unless the image has no clock/level
    /// dependencies, in which case it is still cached offscreen and only
    /// blitted on later frames.
    pub fn with_image_scale(self, scale: f32) -> Self {
        let scale = scale.clamp(MIN_IMAGE_SCALE, 1.0);
        if (self.spec.image_scale - scale).abs() < f32::EPSILON {
            return self;
        }

        let mut spec = (*self.spec).clone();
        spec.image_scale = scale;
        spec.key = combine_key(&spec);
        Self {
            spec: Arc::new(spec),
            ..self
        }
    }

    /// Sets the playback time and loudness handed to every pass.
    pub fn with_clock(mut self, time: f32, level: f32) -> Self {
        self.time = time;
        self.level = level;
        self
    }

    /// Replaces the channels of every pass without recompiling. The scene's
    /// channel declarations are fixed, but the cover they may point at changes
    /// with the track.
    pub fn with_pass_channels(self, image: Channels, buffers: [Option<Channels>; 4]) -> Self {
        self.with_pass_channels_ref(&image, &buffers)
    }

    /// Borrowing form used by the stage view every frame. When every pass
    /// already has these channels this returns `self` without cloning the
    /// compiled `ShaderSpec` (and its WGSL strings) or recomputing the key.
    pub fn with_pass_channels_ref(self, image: &Channels, buffers: &[Option<Channels>; 4]) -> Self {
        let image_same = self.spec.image.channels == *image;
        let buffers_same = self
            .spec
            .buffers
            .iter()
            .zip(buffers)
            .all(|(pass, incoming)| match (pass, incoming) {
                (None, None) => true,
                (Some(pass), Some(channels)) => pass.channels == *channels,
                _ => false,
            });
        if image_same && buffers_same {
            return self;
        }

        let mut spec = (*self.spec).clone();
        if !image_same {
            spec.image = spec.image.with_channels(image.clone());
        }
        for (slot, incoming) in buffers.iter().enumerate() {
            let same = matches!(
                (&spec.buffers[slot], incoming),
                (Some(pass), Some(channels)) if pass.channels == *channels
            );
            if !same && let (Some(pass), Some(channels)) = (&mut spec.buffers[slot], incoming) {
                *pass = pass.with_channels(channels.clone());
            }
        }
        spec.key = combine_key(&spec);
        Self {
            spec: Arc::new(spec),
            ..self
        }
    }
}

fn combine_key(spec: &ShaderSpec) -> u64 {
    let mut key = spec.image.key
        ^ u64::from(spec.buffer_scale.to_bits()).rotate_left(7)
        ^ u64::from(spec.image_scale.to_bits()).rotate_left(29);
    for (slot, pass) in spec.buffers.iter().enumerate() {
        key = key.rotate_left(13) ^ u64::from(spec.buffer_depths[slot]).rotate_left(3);
        if let Some(pass) = pass {
            key = key.rotate_left(7) ^ pass.key;
        }
    }
    key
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
            spec: self.spec.clone(),
            globals: Globals {
                time: self.time,
                level: self.level,
                ..Globals::default()
            },
        }
    }
}

/// One recorded draw of the background shader.
#[derive(Debug, Clone)]
pub struct BackgroundPrimitive {
    spec: Arc<ShaderSpec>,
    globals: Globals,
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
    format: wgpu::TextureFormat,
    entries: HashMap<u64, Entry>,
    blit: Blit,
    /// Shared channel textures keyed by their full sampling spec. All passes
    /// and any newly recompiled scene referencing the same image/noise reuse
    /// one decoded upload until no pass holds it.
    channel_cache: ChannelCache,
}

#[derive(Default)]
struct ChannelCache {
    textures: HashMap<ChannelSpec, Arc<ChannelTexture>>,
}

impl ChannelCache {
    fn resolve(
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
    fn prune(&mut self) {
        self.textures
            .retain(|_, texture| Arc::strong_count(texture) > 1);
    }
}

/// Upscales the offscreen image pass onto the surface with linear filtering.
struct Blit {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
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
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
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

struct ChannelTexture {
    spec: ChannelSpec,
    /// Kept alive next to the view; wgpu views hold the texture too.
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    sampler: wgpu::Sampler,
    size: [f32; 4],
    /// False when the texture was built without a queue and still has its
    /// pixels to write. `prepare` uploads it on the next frame.
    uploaded: bool,
}

struct PassRuntime {
    pipeline: wgpu::RenderPipeline,
    /// Built from this pass's channel dimensions; a volume binds as a 3D view.
    layout: wgpu::BindGroupLayout,
    uniform: wgpu::Buffer,
    /// Slices this pass writes; 1 for the image pass and 2D buffers.
    depth: u32,
    /// Byte offset between two slices' globals, from the device's alignment.
    slice_stride: u64,
    channels: Vec<Arc<ChannelTexture>>,
    bind_group: wgpu::BindGroup,
    /// Target generation the cached bind group was built against.
    bind_group_targets: Option<u64>,
    /// Buffer slot this pass renders to, if it is a buffer.
    slot: Option<usize>,
}

/// A buffer's render target, plus a scratch copy when it samples itself.
///
/// A volume target is a 3D texture. Its slices are rendered one at a time by
/// attaching the 3D view with `depth_slice`, since a 3D texture cannot have a
/// 2D view of a single layer.
struct BufferTarget {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    depth: u32,
    scratch: Option<(wgpu::Texture, wgpu::TextureView)>,
}

struct Entry {
    format: wgpu::TextureFormat,
    /// Window size in physical pixels.
    size: (u32, u32),
    /// Offscreen size after `buffer_scale`.
    buffer_size: (u32, u32),
    buffer_scale: f32,
    /// Image pass size after `image_scale`; the window size at 1.0.
    image_size: (u32, u32),
    image_scale: f32,
    /// Offscreen image target and its upscale bind group. Created below 1.0
    /// for upscaling, or at 1.0 too when a static image can be cached and
    /// blitted instead of re-running its shader every frame.
    image_target: Option<(wgpu::Texture, wgpu::TextureView)>,
    image_bind: Option<wgpu::BindGroup>,
    buffers: [Option<PassRuntime>; 4],
    /// Slices each buffer renders into, from the spec.
    buffer_depths: [u32; 4],
    image: PassRuntime,
    targets: [Option<BufferTarget>; 4],
    /// A buffer that samples itself keeps the previous frame and blends.
    feedback: [bool; 4],
    /// Effective inputs of each buffer pass, including buffers it samples.
    buffer_deps: [PassDeps; 4],
    /// Effective inputs of the image pass, including its sampled buffers.
    image_deps: PassDeps,
    /// A clock/level-independent image can be kept in its offscreen target
    /// and blitted on later frames without re-running the fragment shader.
    cache_image: bool,
    /// Bumped whenever the persistent targets are recreated, invalidating
    /// cached bind groups.
    targets_version: u64,
    /// Whether each persistent target currently holds a rendered frame.
    valid_buffers: [bool; 4],
    image_valid: bool,
    /// `(iTime, iLevel)` the previous prepare saw. Within one entry the
    /// channels and the size are fixed until a resize, so equal values mean a
    /// pass that reads them would produce the same pixels again.
    last_inputs: Option<(f32, f32)>,
    /// Previous `iTime`, for `iTimeDelta` and `iFrameRate`.
    last_clock: Option<f32>,
    /// Set by `prepare_passes` and read by `render`: which passes need to
    /// draw this frame and which targets already hold the current pixels.
    run_buffers: [bool; 4],
    run_image: bool,
}

/// Offscreen size for a window size and scale, never zero.
fn buffer_extent((width, height): (u32, u32), scale: f32) -> (u32, u32) {
    let scale = scale.clamp(0.25, 1.0);
    (
        ((width as f32 * scale).round() as u32).max(1),
        ((height as f32 * scale).round() as u32).max(1),
    )
}

/// The smallest image scale the workbench offers.
pub const MIN_IMAGE_SCALE: f32 = 0.25;

/// Render size of the image pass for a window size and scale.
fn image_extent((width, height): (u32, u32), scale: f32) -> (u32, u32) {
    let scale = scale.clamp(MIN_IMAGE_SCALE, 1.0);
    (
        ((width as f32 * scale).round() as u32).max(1),
        ((height as f32 * scale).round() as u32).max(1),
    )
}

impl Entry {
    fn new(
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
    fn resize(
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

    fn prepare_passes(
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
    fn new(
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

    fn channels_dirty(&self, pass: &PassSpec) -> bool {
        pass.channels.iter().enumerate().any(|(index, spec)| {
            self.channels
                .get(index)
                .is_none_or(|channel| channel.spec != *spec || !channel.uploaded)
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare(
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

fn make_bind_group(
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
    fn from_spec(device: &wgpu::Device, queue: Option<&wgpu::Queue>, spec: &ChannelSpec) -> Self {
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
struct Texels {
    width: u32,
    height: u32,
    depth: u32,
    data: Vec<u8>,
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

/// Slices per channel, which is what decides 2D or 3D for both the header and
/// the bind group layout.
fn channel_depths(channels: &Channels) -> [u32; 4] {
    let mut depths = [1; 4];
    for (index, channel) in channels.iter().enumerate() {
        depths[index] = channel.depth.max(1);
    }
    depths
}

/// One layout per pass: a volume channel is bound as a 3D view, and the
/// layout has to say so or the pipeline is rejected.
fn bind_group_entries(depths: &[u32; 4]) -> Vec<wgpu::BindGroupLayoutEntry> {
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

fn buffer_texture(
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

fn texture_of(device: &wgpu::Device, width: u32, height: u32, depth: u32) -> wgpu::Texture {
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
fn read_volume(path: &Path, depth: u32) -> Option<Texels> {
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
fn read_image(path: &Path) -> Option<Texels> {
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
    fn a_parse_error_reports_a_line_in_the_file() {
        let error =
            compile("void mainImage(out vec4 o, vec2 F) {\n    o = vec4(nope);\n}\n").unwrap_err();

        assert!(error.contains("line 2:"), "{error}");
        assert!(error.contains("nope"), "{error}");
    }

    #[test]
    fn a_stripped_version_line_does_not_shift_the_line() {
        // The directive is blanked, not removed, so the error stays on line 3.
        let error = compile(
            "#version 300 es\nvoid mainImage(out vec4 o, vec2 F) {\n    o = vec4(nope);\n}\n",
        )
        .unwrap_err();

        assert!(error.contains("line 3:"), "{error}");
    }

    #[test]
    fn a_span_in_the_wrapper_has_no_line() {
        // `mainImage` is missing, so the error points at the generated footer.
        let error = compile("float unused = 1.0;\n").unwrap_err();

        assert!(!error.contains("line "), "{error}");
    }

    #[test]
    fn an_unused_sampler_helper_is_dropped() {
        // Naga cannot parse a function with a sampler parameter. The rewriter
        // specialises called ones; an uncalled one has to disappear instead of
        // breaking the whole pass.
        let wgsl = compile(
            "vec4 unused(sampler2D t, vec2 uv) { return texture(t, uv); }\n\
             void mainImage(out vec4 o, vec2 F) { o = vec4(1.0); }\n",
        )
        .expect("the unused helper is dropped");

        assert!(wgsl.contains("@fragment"), "{wgsl}");
    }

    #[test]
    fn a_user_output_is_rejected_before_the_pipeline() {
        // Naga accepts this and prints a second colour target; the pipeline
        // has one, so the failure would only show up at draw time.
        let error = compile(
            "layout(location = 1) out vec4 extra;\n\
             void mainImage(out vec4 o, vec2 F) { extra = vec4(1.0); o = vec4(1.0); }\n",
        )
        .unwrap_err();

        assert!(error.contains("line 1:"), "{error}");
        assert!(error.contains("one fragment output"), "{error}");
    }

    #[test]
    fn a_bare_output_is_rejected_too() {
        let error = compile(
            "out vec4 extra;\n\
             void mainImage(out vec4 o, vec2 F) { extra = vec4(1.0); o = vec4(1.0); }\n",
        )
        .unwrap_err();

        assert!(error.contains("line 1:"), "{error}");
        assert!(error.contains("one fragment output"), "{error}");
    }

    #[test]
    fn a_user_uniform_is_rejected_with_its_binding() {
        let error = compile(
            "layout(std140, binding = 9) uniform Extra { vec4 v; };\n\
             void mainImage(out vec4 o, vec2 F) { o = v; }\n",
        )
        .unwrap_err();

        assert!(error.contains("line 1:"), "{error}");
        assert!(error.contains("layout(binding = N)"), "{error}");
    }

    #[test]
    fn a_bare_uniform_gets_the_same_explanation() {
        let error = compile(
            "uniform vec4 tint;\n\
             void mainImage(out vec4 o, vec2 F) { o = tint; }\n",
        )
        .unwrap_err();

        assert!(error.contains("line 1:"), "{error}");
        assert!(error.contains("user-declared uniforms"), "{error}");
    }

    #[test]
    fn comments_macros_and_parameters_are_not_declarations() {
        // Blanking comments and `#` lines keeps their text out of the scan,
        // and the `out` parameters of mainImage are not globals.
        let wgsl = compile(
            "// layout(location = 1) out vec4 nope;\n\
             /* uniform vec4 nope; */\n\
             #define TWICE(x) ((x) * 2.0)\n\
             void mainImage(out vec4 o, vec2 F) { o = vec4(TWICE(F.x), 0.0, 0.0, 1.0); }\n",
        )
        .expect("compiles");

        assert!(wgsl.contains("@fragment"), "{wgsl}");
    }

    #[test]
    fn a_rejected_declaration_in_common_names_common() {
        let error = compile_with_common(
            Some("layout(binding = 9) uniform Extra { vec4 v; };"),
            "void mainImage(out vec4 o, vec2 F) { o = v; }\n",
        )
        .unwrap_err();

        assert!(error.contains("Common line 1:"), "{error}");
    }

    #[test]
    fn a_validation_error_keeps_its_cause_and_line() {
        // naga's outermost message is only "Function [0] 'f' is invalid";
        // the reason is a nested error and has to be walked.
        let error = compile(
            "float f(float x) { if (x > 0.0) return x; }\n\
             void mainImage(out vec4 o, vec2 F) { o = vec4(f(F.x)); }\n",
        )
        .unwrap_err();

        assert!(error.contains("is invalid"), "{error}");
        assert!(error.contains("does not match"), "{error}");
        assert!(error.contains("line 1:"), "{error}");
    }

    #[test]
    fn iframe_is_an_integer_like_shadertoy() {
        // Real exports write `min(iFrame, 0)`; with a float iFrame naga
        // rejects that as a float-to-int assignment.
        let wgsl = compile(
            "void mainImage(out vec4 o, vec2 F) { int i = min(iFrame, 0); o = vec4(float(i)); }\n",
        )
        .expect("iFrame is an int");
        assert!(wgsl.contains("iFrame: i32"), "{wgsl}");
    }

    #[test]
    fn a_store_type_mismatch_reports_the_assignment_line() {
        // A float expression stored into an `int`; naga points at the store.
        let error = compile(
            "void mainImage(out vec4 o, vec2 F) {\n    int i = F.x;\n    o = vec4(float(i));\n}\n",
        )
        .unwrap_err();

        assert!(error.contains("doesn't match"), "{error}");
        assert!(error.contains("assigning float to int"), "{error}");
        assert!(error.contains("line 2:"), "{error}");
    }

    #[test]
    fn buffers_shrink_with_the_scale_and_never_reach_zero() {
        assert_eq!(buffer_extent((2880, 1620), 0.5), (1440, 810));
        assert_eq!(buffer_extent((2880, 1620), 1.0), (2880, 1620));
        assert_eq!(buffer_extent((3, 2), 0.25), (1, 1));
        // Out-of-range values are clamped rather than trusted.
        assert_eq!(buffer_extent((100, 100), 0.0), (25, 25));
    }

    #[test]
    fn a_shadow_sampler_explains_the_missing_depth_binding() {
        // A uniform is reached before the type by a plain scan, so the shadow
        // check has to run first.
        let error = compile(
            "uniform sampler2DShadow shadowMap;\n\
             void mainImage(out vec4 o, vec2 F) { o = vec4(texture(shadowMap, vec3(F, 0.5))); }\n",
        )
        .unwrap_err();

        assert!(error.contains("line 1:"), "{error}");
        assert!(error.contains("depth texture"), "{error}");
        assert!(error.contains("comparison sampler"), "{error}");
    }

    #[test]
    fn a_shadow_sampler_parameter_is_rejected_too() {
        let error = compile(
            "float shadowDepth(sampler2DShadow map, vec3 p) { return texture(map, p); }\n\
             void mainImage(out vec4 o, vec2 F) { o = vec4(1.0); }\n",
        )
        .unwrap_err();

        assert!(error.contains("line 1:"), "{error}");
        assert!(error.contains("depth texture"), "{error}");
    }

    #[test]
    fn a_cube_sampler_explains_the_missing_faces() {
        let error = compile(
            "uniform samplerCube environment;\n\
             void mainImage(out vec4 o, vec2 F) { o = vec4(texture(environment, vec3(F, 1.0))); }\n",
        )
        .unwrap_err();

        assert!(error.contains("line 1:"), "{error}");
        assert!(error.contains("six faces"), "{error}");
    }

    #[test]
    fn a_shadow_sampler_in_a_comment_or_macro_is_not_a_declaration() {
        let wgsl = compile(
            "// sampler2DShadow is not available\n\
             #define SHADOW sampler2DShadow\n\
             void mainImage(out vec4 o, vec2 F) { o = vec4(1.0); }\n",
        )
        .expect("compiles");

        assert!(wgsl.contains("@fragment"), "{wgsl}");
    }

    #[test]
    fn interpolate_at_centroid_explains_the_missing_varyings() {
        // The full-screen vertex stage supplies no interpolated inputs, so
        // there is nothing for centroid sampling to read.
        let error = compile(
            "void mainImage(out vec4 o, vec2 F) { o = vec4(interpolateAtCentroid(0.5)); }\n",
        )
        .unwrap_err();

        assert!(error.contains("interpolateAtCentroid"), "{error}");
        assert!(error.contains("no varyings"), "{error}");
    }

    #[test]
    fn a_builtin_with_wrong_arguments_explains_the_error() {
        // `textureLod` for a sampler2D takes a vec2, not the vec3 here.
        let error = compile(
            "float f(vec3 p) { return textureLod(iChannel1, p, 0.0).r; }\n\
             void mainImage(out vec4 o, vec2 F) { o = vec4(f(vec3(F, 1.0))); }\n",
        )
        .unwrap_err();

        assert!(error.contains("textureLod"), "{error}");
        assert!(error.contains("wrong argument types"), "{error}");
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

    #[test]
    fn the_shadertoy_clock_is_packed_at_std140_offsets() {
        let globals = Globals {
            frame: 90,
            time_delta: 0.25,
            frame_rate: 4.0,
            date: [2026.0, 11.0, 5.0, 3_600.0],
            channel_time: [1.0, 2.0, 3.0, 4.0],
            sample_rate: 44_100.0,
            ..Globals::default()
        };
        let bytes = globals.bytes();
        let read =
            |offset: usize| f32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());

        // `iFrame` is an int and shares the block with floats.
        let frame = i32::from_le_bytes(bytes[16..20].try_into().unwrap());
        assert_eq!(frame, 90);

        assert_eq!(
            [read(112), read(116), read(120), read(124)],
            [2026.0, 11.0, 5.0, 3_600.0]
        );
        assert_eq!(
            [read(128), read(132), read(136), read(140)],
            [1.0, 2.0, 3.0, 4.0]
        );
        assert_eq!(read(144), 0.25);
        assert_eq!(read(148), 4.0);
        assert_eq!(read(152), 44_100.0);
        assert_eq!(GLOBALS_BYTES, 160);
    }

    #[test]
    fn the_time_delta_follows_the_clock() {
        assert_eq!(clock_delta(None, 1.0), (0.0, 0.0));
        assert_eq!(clock_delta(Some(1.0), 1.0), (0.0, 0.0));
        // A seek backwards is not a frame; report no elapsed time.
        assert_eq!(clock_delta(Some(2.0), 1.0), (0.0, 0.0));

        let (delta, rate) = clock_delta(Some(1.0), 1.5);
        assert!((delta - 0.5).abs() < 1e-6, "delta {delta}");
        assert!((rate - 2.0).abs() < 1e-6, "rate {rate}");
    }

    #[test]
    fn the_utc_date_counts_from_the_epoch() {
        assert_eq!(civil_from_days(0), (1970, 0, 1));
        assert_eq!(civil_from_days(19_723), (2024, 0, 1));

        let date = utc_date();
        assert!(date[0] >= 2024.0, "year {}", date[0]);
        assert!((0.0..12.0).contains(&date[1]), "month {}", date[1]);
        assert!((1.0..=31.0).contains(&date[2]), "day {}", date[2]);
        assert!((0.0..86_400.0).contains(&date[3]), "seconds {}", date[3]);
    }

    const MAIN: &str = "void mainImage(out vec4 fragColor, in vec2 fragCoord) {\n    fragColor = vec4(twice(0.5), 0.0, 0.0, 1.0);\n}\n";

    #[test]
    fn a_pass_sees_the_helpers_of_common() {
        let common = "float twice(float x) { return 2.0 * x; }\n";

        assert!(compile_with_common(Some(common), MAIN).is_ok());
        assert!(compile_with_common(None, MAIN).is_err());
        assert!(compile_with_common(Some("  \n"), MAIN).is_err());
    }

    #[test]
    fn an_error_in_a_pass_keeps_the_pass_line() {
        let common = "float twice(float x) { return 2.0 * x; }\n\n";
        let pass = "void mainImage(out vec4 fragColor, in vec2 fragCoord) {\n    fragColor = vec4(missing_name);\n}\n";

        let error = compile_with_common(Some(common), pass).unwrap_err();

        assert!(error.contains("line 2:"), "{error}");
        assert!(!error.contains("Common"), "{error}");
    }

    #[test]
    fn an_error_in_common_is_reported_as_common() {
        let common = "float broken(float x) { return missing_name; }\n";

        let error = compile_with_common(Some(common), MAIN).unwrap_err();

        assert!(error.contains("Common line 1:"), "{error}");
        let alone = compile_common(common).unwrap_err();
        assert!(alone.contains("line 1:"), "{alone}");
    }

    #[test]
    fn positions_are_moved_back_from_the_combined_text() {
        assert_eq!(
            relocate_positions("line 4:9: x; line 1:2: y", 2),
            "line 2:9: x; Common line 1:2: y"
        );
        assert_eq!(
            relocate_positions("no position here", 2),
            "no position here"
        );
        assert_eq!(relocate_positions("line x: not one", 2), "line x: not one");
    }

    #[test]
    fn a_volume_channel_samples_with_three_coordinates() {
        let source = "void mainImage(out vec4 o, vec2 f) {\n    o = texture(iChannel0, vec3(f / iResolution.xy, 0.5));\n}\n";

        assert!(
            compile_with_depths(source, &[2, 1, 1, 1]).is_ok(),
            "a 3D channel takes a vec3 coordinate"
        );
        assert!(
            compile(source).is_err(),
            "the same lookup against a 2D channel is still an error"
        );
    }

    #[test]
    fn a_function_taking_sampler3d_is_specialised() {
        // naga has no `sampler3D` type, so the parameter has to disappear the
        // same way a `sampler2D` one does.
        let source = "vec4 vol(sampler3D s, vec3 p) { return texture(s, p); }\nvoid mainImage(out vec4 o, vec2 f) {\n    o = vol(iChannel0, vec3(f, 0.5));\n}\n";

        match compile_with_depths(source, &[2, 1, 1, 1]) {
            Ok(_) => {}
            Err(error) => panic!("a sampler3D parameter should compile: {error}"),
        }
    }

    #[test]
    fn a_volume_decodes_its_slices_in_order() {
        let directory = std::env::temp_dir().join(format!("v1vid-volume-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("volume.png");
        // Two slices of two rows: the first slice is red over green, the second
        // blue over white.
        let image = image::RgbaImage::from_fn(2, 4, |_, y| match y {
            0 => image::Rgba([255, 0, 0, 255]),
            1 => image::Rgba([0, 255, 0, 255]),
            2 => image::Rgba([0, 0, 255, 255]),
            _ => image::Rgba([255, 255, 255, 255]),
        });
        image.save(&path).unwrap();

        let volume = read_volume(&path, 2).expect("two slices");

        assert_eq!((volume.width, volume.height, volume.depth), (2, 2, 2));
        assert_eq!(volume.data.len(), 2 * 2 * 2 * 4);
        // Each row is two pixels. Rows are reversed inside a slice, so the
        // green row comes first, and the slices keep the file's order.
        let green = [0, 255, 0, 255, 0, 255, 0, 255];
        let red = [255, 0, 0, 255, 255, 0, 0, 255];
        let white = [255, 255, 255, 255, 255, 255, 255, 255];
        let blue = [0, 0, 255, 255, 0, 0, 255, 255];
        assert_eq!(&volume.data[0..8], &green);
        assert_eq!(&volume.data[8..16], &red);
        assert_eq!(&volume.data[16..24], &white);
        assert_eq!(&volume.data[24..32], &blue);

        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn a_common_source_compiles_without_a_main() {
        assert!(compile_common("float twice(float x) { return 2.0 * x; }\n").is_ok());
    }

    #[test]
    fn the_image_scale_sizes_the_offscreen_and_changes_the_key() {
        let a = BackgroundShader::new("// wgsl".into());
        let b = BackgroundShader::new("// wgsl".into()).with_image_scale(0.5);

        assert_ne!(a.spec.key, b.spec.key);
        assert_eq!(image_extent((100, 50), 1.0), (100, 50));
        assert_eq!(image_extent((100, 50), 0.5), (50, 25));
        // Below the floor it clamps rather than collapsing to invisible.
        assert_eq!(image_extent((100, 50), 0.01), (25, 13));
        assert_eq!(b.spec.image_scale, 0.5);
        // The default path is untouched.
        assert_eq!(a.spec.image_scale, 1.0);
    }

    #[test]
    fn unchanged_pass_channels_reuse_the_compiled_spec() {
        let shader = BackgroundShader::new("// wgsl".into());
        let channels = empty_channels();
        let unchanged = shader
            .clone()
            .with_pass_channels_ref(&channels, &[None, None, None, None]);
        assert!(Arc::ptr_eq(&shader.spec, &unchanged.spec));

        let mut changed_channels = empty_channels();
        changed_channels[0] = ChannelSpec::file("/tmp/cover.jpg");
        let changed = shader
            .clone()
            .with_pass_channels_ref(&changed_channels, &[None, None, None, None]);
        assert!(!Arc::ptr_eq(&shader.spec, &changed.spec));
        assert_eq!(changed.spec.image.channels, changed_channels);
    }

    #[test]
    fn pass_dependencies_follow_called_helpers() {
        let static_wgsl = compile(
            "void mainImage(out vec4 o, vec2 F) { o = vec4(F / iResolution.xy, 0.0, 1.0); }",
        )
        .unwrap();
        assert_eq!(
            PassSpec::new(static_wgsl, empty_channels()).deps,
            PassDeps::default()
        );

        let clock_wgsl = compile(
            "float helper() { return iTime; }\n\
             void mainImage(out vec4 o, vec2 F) { o = vec4(helper()); }",
        )
        .unwrap();
        assert_eq!(
            PassSpec::new(clock_wgsl, empty_channels()).deps,
            PassDeps {
                clock: true,
                level: false
            }
        );

        let level_wgsl =
            compile("void mainImage(out vec4 o, vec2 F) { o = vec4(iLevel); }").unwrap();
        assert_eq!(
            PassSpec::new(level_wgsl, empty_channels()).deps,
            PassDeps {
                clock: false,
                level: true
            }
        );

        let channel_time_wgsl =
            compile("void mainImage(out vec4 o, vec2 F) { o = vec4(iChannelTime[0]); }").unwrap();
        assert!(
            PassSpec::new(channel_time_wgsl, empty_channels())
                .deps
                .clock
        );
    }

    #[test]
    fn effective_dependencies_follow_buffer_channels_and_feedback() {
        let static_buffer =
            compile("void mainImage(out vec4 o, vec2 F) { o = vec4(1.0, 0.0, 0.0, 1.0); }")
                .unwrap();
        let clock_buffer =
            compile("void mainImage(out vec4 o, vec2 F) { o = vec4(iTime); }").unwrap();
        let image = compile(
            "void mainImage(out vec4 o, vec2 F) { o = texture(iChannel0, F / iResolution.xy); }",
        )
        .unwrap();

        let mut image_channels = empty_channels();
        image_channels[0] = ChannelSpec::buffer(0);

        let static_shader = BackgroundShader::new(image.clone())
            .with_buffers([Some(BufferPass::flat(static_buffer)), None, None, None])
            .with_channels(image_channels.clone());
        let (buffers, image_deps) = effective_deps(&static_shader.spec);
        assert_eq!(buffers[0], PassDeps::default());
        assert_eq!(image_deps, PassDeps::default());

        let clock_shader = BackgroundShader::new(image)
            .with_buffers([Some(BufferPass::flat(clock_buffer)), None, None, None])
            .with_channels(image_channels);
        let (buffers, image_deps) = effective_deps(&clock_shader.spec);
        assert!(buffers[0].clock);
        assert!(image_deps.clock);

        // A buffer sampling itself evolves every frame even with no iTime.
        let feedback = compile(
            "void mainImage(out vec4 o, vec2 F) { o = texture(iChannel0, F / iResolution.xy) * 0.9; }",
        )
        .unwrap();
        let mut feedback_channels = empty_channels();
        feedback_channels[0] = ChannelSpec::buffer(0);
        let mut feedback_image = empty_channels();
        feedback_image[0] = ChannelSpec::buffer(0);
        let feedback_shader = BackgroundShader::new(compile(
            "void mainImage(out vec4 o, vec2 F) { o = texture(iChannel0, F / iResolution.xy); }",
        )
        .unwrap())
        .with_buffers([
            Some(BufferPass {
                wgsl: feedback,
                channels: feedback_channels.clone(),
                depth: 1,
            }),
            None,
            None,
            None,
        ])
        .with_pass_channels(
            feedback_image,
            [Some(feedback_channels), None, None, None],
        );
        let (buffers, image_deps) = effective_deps(&feedback_shader.spec);
        assert!(buffers[0].clock);
        assert!(image_deps.clock);
    }

    #[test]
    fn pass_runs_skips_static_passes() {
        let static_deps = PassDeps::default();
        assert!(pass_runs(false, static_deps, true, true));
        assert!(!pass_runs(true, static_deps, true, true));

        let clock_deps = PassDeps {
            clock: true,
            level: false,
        };
        assert!(pass_runs(true, clock_deps, true, false));
        assert!(!pass_runs(true, clock_deps, false, true));

        let level_deps = PassDeps {
            clock: false,
            level: true,
        };
        assert!(pass_runs(true, level_deps, false, true));
        assert!(!pass_runs(true, level_deps, true, false));
    }

    #[test]
    fn dump_gather_rewrite() {
        let src = "void mainImage(out vec4 o, vec2 F) { o = textureGather(iChannel0, F / iResolution.xy, 1); }";
        let body = format!("{HEADER_HELPERS}{src}");
        match crate::stage::glsl_fix::rewrite(&body) {
            Some(out) => println!("REWRITTEN:\n{out}"),
            None => println!("NONE"),
        }
    }
}
