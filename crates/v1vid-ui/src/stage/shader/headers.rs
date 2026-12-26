//! Shadertoy GLSL/WGSL wrapper headers and constants.

/// Bytes of the uniform block below; std140 layout.
pub(super) const GLOBALS_BYTES: usize = 160;

/// Header prepended to a Shadertoy source, up to the channel declarations.
pub(super) const HEADER_TOP: &str = r#"#version 450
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
pub(super) const HEADER_HELPERS: &str = r#"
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
pub(super) const HEADER_GATHER: &str = r#"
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
pub(super) fn header_prefix(depths: &[u32; 4]) -> String {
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

pub(super) const FOOTER: &str = r#"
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
pub(super) const VERTEX_WGSL: &str = r#"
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
