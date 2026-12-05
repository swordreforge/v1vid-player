# Shader support

What a background shader may contain, what it may not, and where each limit is
pinned by a test. If you are looking for the scene fields (`depth`, `channels`,
`buffers`) see `docs/scene-fields.md`; this page is about the GLSL surface
inside a pass.

## Stages

v1vid compiles **Shadertoy-style fragment GLSL**, one file per pass. The vertex
stage is a fixed full-screen triangle (`stage/shader.rs`, `VERTEX_WGSL`): there
are no attributes, no varyings and no geometry, so a custom vertex shader, a
compute shader, geometry or tessellation are all out of scope.

- Entry point: `void mainImage(out vec4 fragColor, in vec2 fragCoord)`. The
  wrapper appends its own `void main()`, so a file that also defines `main`
  fails with `Function already defined`.
- `#version` and `precision` lines are removed before compiling.
- The same source shape is used by Buffer A–D; each buffer renders once per
  slice when it declares `depth`.
- Coordinates: `fragCoord` is bottom-left on the image pass and top-left in
  buffers (buffers are read back at the rows they were written with). File
  channels have `v = 0` at the bottom row; a volume channel's `w = 0` is the
  first slice.

## Globals

Provided by the header:

| Name | Meaning |
|---|---|
| `vec3 iResolution` | pass size in pixels; a buffer's own size, not the window's |
| `float iTime` | playback seconds, frozen while paused |
| `float iTimeDelta` | seconds since the previous redraw; 0 on the first frame or when the clock is frozen |
| `float iFrameRate` | `1 / iTimeDelta`, or 0 when nothing elapsed |
| `int iFrame` | `iTime * 60`; an `int`, as on Shadertoy |
| `vec4 iDate` | UTC year, zero-based month, day of month, seconds of day |
| `float iSampleRate` | 44100; no channel carries audio samples yet |
| `float iChannelTime[4]` | playback seconds for each channel; all `iTime` without audio channels |
| `float iLevel` | output loudness 0–1 (v1vid extension) |
| `float iSlice` | slice a volume buffer is writing (v1vid extension) |
| `vec4 iMouse` | always 0 for now |
| `vec4 iChannelResolution[4]` | each channel's size; `z` is the slice count |
| `sampler2D`/`sampler3D` `iChannel0..3` | bound from the scene's `channels` |

`iChannelTime` is not a uniform field: WGSL's uniform layout cannot express a
4-byte-stride `float[4]` (it requires 16-byte array stride). The values arrive
packed in a `vec4` and the wrapper unpacks them into a private global before
`mainImage` runs, so the Shadertoy spelling still works.

## Language

Supported and exercised by the corpus:

- `struct` declarations, arrays of structs, struct returns and constructors;
- local arrays, `const` arrays, `array.length()`;
- `for`, `while`, `do-while`, `break`, `continue`, `switch`/`case`/`default`;
- bitwise `& | ^ << >>`, integer `%`, integer literals (`1u`);
- rectangular matrices (`mat2x3`, …), matrix/vector products;
- `out` and `inout` parameters, function overloading;
- object-like and function-like macros, `#if`/`#ifdef`/`#else`/`#endif`,
  `#extension`;
- `discard`, `gl_FragDepth`.

Not supported, with the error a user sees:

| Construct | Error | Pinned by |
|---|---|---|
| `sampler2DShadow` and cube/array shadow samplers | `shadow samplers need a depth texture and a comparison sampler; …` | `40_shadow_sampler.glsl` |
| `imageLoad` / `imageStore` | `Unknown function 'imageLoad'` | `41_image_store.glsl` |
| cube samplers/data | `cube samplers need six faces; a channel is one 2D image, …` | `35_cube.glsl` |
| `interpolateAtCentroid` | `Unknown function 'interpolateAtCentroid' (needs an interpolated fragment input; this pipeline has no varyings)` | `stage/shader.rs` test |
| `void main()` as the entry | `Function already defined` | - |
| any global `out` variable | `only one fragment output is supported; …` | `42_user_output.glsl` |
| a user `uniform`/`buffer` block | `user-declared uniforms are not supported; …` (or the `layout(binding = N)` wording) | `43_user_uniform.glsl` |
| a custom vertex stage | not compiled at all | - |

Two of these are not gaps at all: recursion is forbidden by GLSL itself, and
`#include` is not GLSL — the scene's `common` file is the equivalent.

## Builtins

`tests/shader_builtins.rs` lists one case per function: **89 compile, 0 known
gaps**. The prelude (`HEADER_HELPERS` in `stage/shader.rs`) adds shims for what
naga lacks but Shadertoy uses: `modf`, `frexp`, `matrixCompMult`,
`outerProduct`, `isnan`, `isinf`, `mix` with a bool selector,
`imulExtended`/`umulExtended`, and `texture2D` as an alias of `texture`.

`interpolateAtCentroid` is not in the matrix: it takes an interpolated fragment
input, and this pipeline supplies no varyings. It is rejected with a dedicated
message rather than counted as a missing function.

`imulExtended` and `umulExtended` return the high and low words of the full
32x32-bit product. The prelude splits each operand into 16-bit halves; the
signed high word subtracts the magnitude of each negative operand, then the
result is converted back without an out-of-range int/uint conversion.

`textureGather` and `textureGatherOffset` are emulated for 2D channels: the
shim samples the four texels of the 2x2 footprint at their centers with
`textureLod(..., 0)`. Channel textures have no mip chain, so LOD 0 is the level
a gather would use, and `textureLod` keeps the sampler's wrap mode. Component
order is GLSL's `(i0,j0), (i1,j0), (i0,j1), (i1,j1)`. `textureGatherOffsets`,
gather on cube/array samplers and shadow gathers are not supported; an
unsupported sampler type fails with the shim's argument mismatch. A new shim belongs there, with a semantic case in
`tests/shaders/` that checks the value, not just that it compiles.

## Channels

A channel is one sampled texture:

- a 2D image file, the built-in noise, the album cover, or a buffer target;
- a volume when the channel declares `depth` (or its buffer does): the header
  becomes `texture3D`, `texture(iChannelN, vec3)` samples across slices, and
  `iChannelResolution.z` is the count.

Not available: cube maps, shadow/comparison samplers, integer or unsigned
sampler types, storage images. A channel binds exactly one sampled texture; see
`docs/scene-fields.md` for how to stack slices into a volume. A shadow sampler
would need a depth texture and a comparison sampler, so `sampler2DShadow` is
rejected at load time; read the depth channel and compare it manually. A cube
sampler needs six faces, so `samplerCube` is rejected too; an equirectangular
channel can be converted in the shader.

## Rejected at compile time

Compilation knows which bindings the pipeline creates, so a declaration the
runtime cannot satisfy fails at load time instead of at the first draw:

- any global `out` variable, with or without `layout(location = …)`: the
  pipeline has one colour target and `mainImage` writes it;
- a user `uniform` or `buffer` block, with or without `layout(binding = …)`:
  the runtime builds bindings 0–8 only;
- a shadow sampler type (`sampler2DShadow`, `samplerCubeShadow`, …): a channel
  is a colour texture, so there is no depth texture or comparison sampler to
  bind;
- a cube sampler type (`samplerCube`, `samplerCubeArray`, …): a cube needs six
  faces and a channel is one 2D image.

An extra output at `location = 1` and a uniform at `binding = 9` both produce
naga modules that validate and would only fail when the pipeline is built. The
check runs on the source before parsing, so it also covers the forms naga
rejects with its own wording, and it names the file line. `42_user_output.glsl`
and `43_user_uniform.glsl` pin the messages. Use the provided globals and
`iChannel0..3` instead of declaring your own bindings.

## Keeping this page true

Every row above is a test:

- `tests/shaders/*.glsl` states `// expect: pass|fail` (and optionally
  `// channels: 3d,2d`); a gap that starts working fails the corpus test, which
  is the reminder to flip the expectation and update this page.
- `tests/shader_builtins.rs` is the function inventory.
- `examples/shadertoy_scan.rs --summary --oracle <dir>` reports the support rate
  and failure kinds over a local directory of real exports. A declaration this
  page lists as rejected at compile time is reported as `policy`, not as a naga
  gap. Those files stay out of the repository (most are not MIT); each distinct
  failure becomes a minimal case here, and this page gains a row.
