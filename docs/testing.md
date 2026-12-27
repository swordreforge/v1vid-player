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
| Builtin matrix | `cargo test -p v1vid-ui --test shader_builtins` | which GLSL functions a shader may call: **89 supported, 0 known gaps** |
| Headless render | `cargo test -p v1vid-ui --test stage_headless` | real wgpu output: channel orientation, buffers, scales, volumes; asserts pixels, not baselines |
| Wall hover perf | `cargo test -p v1vid-ui --release wall_hover_frame -- --ignored --nocapture` | update + view/layout cost of pointer moves over a synthetic 320-album wall; prints mean/p95/max, plus one headless draw |
| Watermark snapshot | `cargo test -p v1vid-ui --lib watermark_snapshot -- --ignored --nocapture` | renders the player page with a grouped text mark; a visual check of tiling/rotation/opacity/alternation, not a pixel gate |
| Real Mili reference acceptance | `V1VID_REAL_MILI_SAMPLE=/path/to/real.flac cargo test -p v1vid-core real_mili_sample_acceptance -- --ignored --nocapture` | copies one real Mili FLAC into a temp two-album fixture and checks preserve apply/rollback, invalid/restore, unique repoint, quarantine purge, explicit reference removal and unchanged source hash; never mutates the real library |
| Core | `cargo test -p v1vid-core` | audio, library, queue, EQ DSP |
| MSRV | `ci.yml`'s `msrv` job | `cargo check --workspace --all-targets --locked` with Rust 1.95 |
| Cross target | `ci.yml`'s `check-riscv64` | cfg and pointer-width assumptions on riscv64; C deps compile for the target, bindings are host-target and nothing links |
| Windows compile | `ci.yml`'s `check-windows` | Linux-only modules are stubbed or target-gated; the workspace type-checks for `x86_64-pc-windows-msvc`, nothing links |
| Windows link and test | `ci.yml`'s `test-windows` | the core suite runs on `windows-latest` and both binaries link for MSVC; exclusive WASAPI, DoP and the wallpaper host still need real hardware |
| Fuzz | `./scripts/fuzz.sh [s]` | panics/OOM/hangs in container/serializer parsers (including SOFA HRTF) and the scene JSON |
| Real-shader scan | `cargo run -p v1vid-ui --example shadertoy_scan -- --summary --oracle <dir>` | support rate and failure inventory over local Shadertoy exports |

The builtin matrix is the function-coverage number: one case per builtin, with
a `supported` flag. There are no known gaps; `interpolateAtCentroid` is not a
missing function but a missing varying model, and a compiler test pins its
message.

### Known gaps

The supported and missing GLSL surface - language constructs, builtins, globals,
stages, and the declarations rejected at compile time - lives in
`docs/shader-support.md`. Every row there is pinned by a corpus case or the
builtin matrix.

### Scanning real shaders

Shadertoy exports are too large, too licence-encumbered and too dependent on
specific textures to commit, so they are a **discovery** input, not a fixture:
the scanner reports the support rate and the most common failures, and each
distinct failure becomes a minimal case in `tests/shaders/`. The originals stay
on disk, outside the repository.

`--oracle` runs `glslangValidator` on a wrapper with combined sampler uniforms
and `#version 320 es`, so a failure is marked `gap` (glslang accepts, we reject)
or `shader` (both reject). A deliberate rejection of a declaration the
pipeline cannot satisfy (a binding it does not create, or a shadow sampler) is
marked `policy` instead of `gap`. Two caveats: legacy
`texture2D` calls are defined by our prelude but not by any ES 3.x profile, so
they can look like `shader` errors; and a `// channels: 3d` header is passed to
the oracle as `sampler3D`.

Two habits keep the set honest:

- **A bug gets a deterministic test.** The fuzz loop already requires it for
  crashes; the same applies to a bug found by hand, so `cargo test` alone
  keeps covering it.
- **An unsupported construct gets an `expect: fail` corpus entry.** When it
  starts working the corpus test fails, which is the reminder to flip the
  expectation.

### Wall hover benchmark

`app::perf::wall_hover_frame` boots the real `App` in an
[`iced_test::Emulator`](https://docs.rs/iced_test) with 320 synthetic albums,
fills the wall thumbnails with a real image and sweeps 96 pointer positions
through `Instruction::Mouse(Move)`; each run goes through `update`, the view,
layout and the widget tree exactly like the window, without a compositor. It is
`#[ignore]` because it is a measurement, not a gate:

```bash
cargo test -p v1vid-ui --release wall_hover_frame -- --ignored --nocapture
```

Baseline (2026-12-14, release, 1920×1080): **mean 0.25 ms, p95 0.30 ms, max
0.38 ms per move** for update + view/layout. That is the CPU side only; a
pointer at 1000 Hz would spend roughly a quarter of one core, so hover
throttling is not needed for this wall size.

The harness also prints one headless draw (about 75 ms on this machine). Treat
that number as a smoke check, not a frame budget: it includes first-draw
pipeline/texture setup and runs on the headless renderer, not the niri/wgpu
swapchain. For real draw/compositor timings, profile the UI process with
`perf record -p <v1vid-ui-pid> --call-graph dwarf` while moving the mouse, with
`CARGO_PROFILE_RELEASE_STRIP=false` if symbols are wanted.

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
| 237 | `app/update/` | only the `Stage` arms are driven by the panel-flow test |
| 236 | `app/services/stage/` | remaining scene actions (elements, numbers, image drafts) |

Reading it: the stage engine (`stage/*`) is 87–98%, so the uncovered lines are
mostly **view code and message arms**. The cheapest next wins are building the
widget tree in tests (`App::view` is not public yet, `App::update` is) and
sending the settings/device/EQ messages the same way `stage_app_flow.rs` sends
stage ones.

## Mutation testing

```bash
cargo install cargo-mutants          # once, slow to build
cargo mutants -f crates/v1vid-ui/src/app/services/stage/mod.rs \
    --jobs 4 --timeout 90 --output target/mutants
```

Mutants answer a different question than coverage: coverage says a line ran,
mutants say **whether a test would notice if it changed**. A `MISSED` mutant is
either an untested branch or an equivalent mutation; triage it as one of the
two and write the test or a note.

Baseline (2026-12-05, `app/services/stage/mod.rs`): **114 mutants, 91 caught, 19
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

### Album reference acceptance and diagnostics

The deterministic core/UI suites cover manifest encoding, scan projection, invalid states,
unique repoint, organizer cascade, explicit removal, read-only verify, shared identity caching
and the bounded candidate window/cap (including a 160-entry large-manifest regression with
identity-computation counters; no release benchmark is run). The ignored real-sample test is the
only test that reads an external path; point `V1VID_REAL_MILI_SAMPLE` at a real Mili duplicate
file (e.g. a copied FLAC from the local library) and run it explicitly:

```bash
V1VID_REAL_MILI_SAMPLE="/path/to/real-mili.flac" \
  cargo test -p v1vid-core real_mili_sample_acceptance -- --ignored --nocapture
```

It copies the sample into a temporary `Real Album A` / `Real Album B` root and exercises
apply/rollback, missing keeper invalid → restore, external move unique repoint, quarantine
purge preserving the reference, and explicit removal preserving keeper/playlist path; the source
file hash is asserted unchanged. Real-library non-read-only operations wait for explicit user
confirmation. Operator diagnostics live in `docs/library-slim-album-references-impl-plan.md`
§12 and CLI examples in `docs/cli.md`.
