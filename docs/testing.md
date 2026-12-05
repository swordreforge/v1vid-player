# Testing

The player has no interactive test loop: everything below runs under
`cargo test` or a dedicated script. This page says what each layer can catch,
what it cannot, and where the current gaps are so they can be picked up as
work items.

## Layers

| Layer | Command | Catches |
|---|---|---|
| Unit tests | `cargo test -p v1vid-ui --lib` | pure functions, scene/schema rules, EQ maths, timeline, `glsl_fix` rewrites |
| Scene flow | `cargo test -p v1vid-ui --test stage_scene_flow` | `scene_edit`'s typed writes end to end, in an isolated `XDG_DATA_HOME` |
| Panel flow | `cargo test -p v1vid-ui --test stage_app_flow` | the real message loop: create/switch/undo/delete, external-edit refusal, broken scene |
| Shader corpus | `cargo test -p v1vid-ui --test shadertoy_compat` | which Shadertoy constructs compile; each file states `// expect: pass\|fail` and optional `// channels: 3d,2d` |
| Builtin matrix | `cargo test -p v1vid-ui --test shader_builtins` | which GLSL functions a shader may call: **80 supported, 5 known gaps** |
| Headless render | `cargo test -p v1vid-ui --test stage_headless` | real wgpu output: channel orientation, buffers, scales, volumes; asserts pixels, not baselines |
| Core | `cargo test -p v1vid-core` | audio, library, queue, EQ DSP |
| Fuzz | `./scripts/fuzz.sh [s]` | panics/OOM/hangs in container parsers and the scene JSON |
| Real-shader scan | `cargo run -p v1vid-ui --example shadertoy_scan -- --summary --oracle <dir>` | support rate and failure inventory over local Shadertoy exports |

The builtin matrix is the function-coverage number: one case per builtin, with
a `supported` flag. The five gaps are `textureGather`, `imulExtended`,
`umulExtended`, `mix` with a `bvec` selector and `interpolateAtCentroid`; they
are marked `false` so the boundary is a test, and the case fails if one starts
compiling.

### Known gaps

Supported and covered by the corpus: structs (and arrays of them), local and
const arrays with `.length()`, `for`/`while`/`do-while` with `break`/`continue`,
`switch`, bitwise and `%`, rectangular matrices, `out`/`inout` parameters,
overloads, function-like macros, `#if`, `#extension`, `discard`, `gl_FragDepth`,
struct returns and the comma operator.

Not supported, each one pinned by a corpus case where it compiles to an error:

| Gap | Case | Note |
|---|---|---|
| `iTimeDelta`, `iFrameRate`, `iDate`, `iSampleRate`, `iChannelTime` | `39_itime_delta.glsl` | the header has `iTime`/`iFrame` only |
| `sampler2DShadow` parameters | `40_shadow_sampler.glsl` | naga has no shadow sampler types, and no channel could bind one |
| `imageLoad`/`imageStore` | `41_image_store.glsl` | channels are sampled textures, not storage images |
| cube map data | `35_cube.glsl` | one channel binds one texture; no cube view exists |
| `textureGather`, `imulExtended`, `umulExtended`, `mix`+`bvec`, `interpolateAtCentroid` | builtin matrix | see above |
| a custom vertex stage | - | the vertex shader is a fixed full-screen triangle |
| `void main()` as the entry | - | we append our own `main`; the entry must be `mainImage` |
| recursion | - | GLSL itself forbids it, so this is not a gap |

`#include` is not GLSL either; the scene's `common` file is the equivalent.

Two constructs **compile but cannot run**, because compilation does not know the
pipeline layout: a user-declared UBO with `layout(binding = N)` (the runtime only
builds bindings 0–8) and an extra `layout(location = 1) out` (the pipeline has a
single colour target). Both would fail at pipeline creation. Reject them in the
compiler rather than at draw time.

### Scanning real shaders

Shadertoy exports are too large, too licence-encumbered and too dependent on
specific textures to commit, so they are a **discovery** input, not a fixture:
the scanner reports the support rate and the most common failures, and each
distinct failure becomes a minimal case in `tests/shaders/`. The originals stay
on disk, outside the repository.

`--oracle` runs `glslangValidator` on a wrapper with combined sampler uniforms
and `#version 320 es`, so a failure is marked `gap` (glslang accepts, we reject)
or `shader` (both reject). Two caveats: legacy `texture2D` calls are defined by
our prelude but not by any ES 3.x profile, so they can look like `shader`
errors; and a `// channels: 3d` header is passed to the oracle as `sampler3D`.

Two habits keep the set honest:

- **A bug gets a deterministic test.** The fuzz loop already requires it for
  crashes; the same applies to a bug found by hand, so `cargo test` alone
  keeps covering it.
- **An unsupported construct gets an `expect: fail` corpus entry.** When it
  starts working the corpus test fails, which is the reminder to flip the
  expectation.

## Coverage

```bash
cargo install cargo-llvm-cov          # once
rustup component add llvm-tools-preview
./scripts/coverage.sh                 # v1vid-ui; `core` or `all` for more
```

The script sorts by **uncovered lines**, not by percentage: a small file at
40% matters less than a page nobody ever opened. The full annotated report is
under `target/llvm-cov/`.

Baseline (2026-12-05, `v1vid-ui`, lib + integration tests): **62.9% lines**
(7023 uncovered). The largest gaps:

| Uncovered | File | Why |
|---|---|---|
| 578 | `app/view/stage.rs` | the scene panel and modal are only exercised through their state, not laid out |
| 577 | `app/view/shell.rs` | page shell; no test builds the widget tree |
| 480 | `app/view/settings.rs` | form page |
| 469 | `app/view/eq/curve.rs` | curve canvas program |
| 305 | `app/shader_edit.rs` | workbench drafts and apply loop |
| 298 | `app/services/eq/mod.rs` | EQ messages, only the DSP is tested |
| 271 | `app/view/device.rs` | form page |
| 245 | `app/view/drawer.rs` | queue drawer |
| 242 | `app/view/wall.rs` | cover wall layout |
| 237 | `app/update.rs` | only the `Stage` arms are driven by the panel-flow test |
| 236 | `app/services/stage.rs` | remaining scene actions (elements, numbers, image drafts) |

Reading it: the stage engine (`stage/*`) is 87–98%, so the uncovered lines are
mostly **view code and message arms**. The cheapest next wins are building the
widget tree in tests (`App::view` is not public yet, `App::update` is) and
sending the settings/device/EQ messages the same way `stage_app_flow.rs` sends
stage ones.

## Mutation testing

```bash
cargo install cargo-mutants          # once, slow to build
cargo mutants -f crates/v1vid-ui/src/app/services/stage.rs \
    --jobs 4 --timeout 90 --output target/mutants
```

Mutants answer a different question than coverage: coverage says a line ran,
mutants say **whether a test would notice if it changed**. A `MISSED` mutant is
either an untested branch or an equivalent mutation; triage it as one of the
two and write the test or a note.

Baseline (2026-12-05, `app/services/stage.rs`): **114 mutants, 91 caught, 19
missed, 4 unviable** in 13 minutes. Triage of the 19:

| Kind | Count | Why it is not a gap |
|---|---|---|
| `io::ErrorKind::NotFound` guards in `restore_stage_entry` | 3 | unreachable: the verification loop refuses first when a file changed |
| `adapt_stage_scale` boundary comparisons (22 ms budget, 10 ms raise, ceiling) | 3 | boundary-equivalent; a step one frame earlier or later is not a behaviour |
| `follow_loudness` `>` vs `>=` | 1 | `target == current` changes neither rate: the step is zero |
| `stage_frame` | 1 | per-frame driver; it needs a window clock, not a unit test |
| `toggle_stage_editor`, `check_stage_scene`, `refresh_stage_scenes` | 6 | UI state only (panel open/closed, issue list, scene list); no file or stage effect |
| `commit_stage_number`, `delete_stage_element` | 4 | were untested during that run; both got panel-flow tests afterwards |

Practical note: cargo-mutants copies the whole tree to `TMPDIR`, `target/`
included. Keep `target/` and `fuzz/target/` out of the copy (or point `TMPDIR`
at a disk) or it fills a tmpfs before finishing.

Mutation runs are slow (a build and a test per mutant), so use `-f` to pick one
file and `--in-diff` to mutate only a patch in progress.
