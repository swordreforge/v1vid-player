//! Headless render of the lyrics stage.
//!
//! `iced_test` runs the widget tree against a headless renderer, so the canvas
//! program is exercised without a compositor. Snapshots are written to a
//! temporary directory for inspection; assertions stay coarse because font
//! shaping differs between machines.

use std::path::PathBuf;

use iced::widget::canvas;
use iced::{Color, Element, Length};
use iced_test::simulator;

use v1vid_core::lyrics::parse_lrc;
use v1vid_ui::stage::effect::{EffectBatch, EffectProgram};
use v1vid_ui::stage::render::{BackdropProgram, StageProgram, TextProgram, backdrop_paint};
use v1vid_ui::stage::scene::{
    Background, Element as SceneElement, Layer, Scene, TextBind, TextElement,
};
use v1vid_ui::stage::spring::Property;
use v1vid_ui::stage::timeline::Timeline;

const ACCENT: Color = Color {
    r: 1.0,
    g: 0.25,
    b: 0.15,
    a: 1.0,
};
const BACKGROUND: Color = Color {
    r: 0.02,
    g: 0.02,
    b: 0.03,
    a: 1.0,
};

fn stage_element<'a>(
    scene: &'a Scene,
    batches: &'a [EffectBatch],
    timeline: &'a Timeline,
    position_ms: i64,
    level: f32,
) -> Element<'a, ()> {
    let cursor = timeline.at(position_ms);
    let line = cursor.and_then(|cursor| timeline.line(cursor.line_index));

    let backdrop = canvas(BackdropProgram {
        handle: None,
        offset: 0.0,
        paint: backdrop_paint(&Background::Frost { dim: 0.4 }, BACKGROUND),
    })
    .width(Length::Fill)
    .height(Length::Fill);

    let mut layers: Vec<Element<'a, ()>> = vec![backdrop.into()];
    let mut effect_batch_index = 0usize;
    let mut effect_slot = 0usize;
    for layer in &scene.layers {
        let mut in_effects = false;
        for element in &layer.elements {
            if let SceneElement::Effect(_) = element {
                if !in_effects {
                    in_effects = true;
                    if let Some(batch) = batches.get(effect_batch_index) {
                        layers.push(
                            iced::widget::shader::Shader::new(EffectProgram {
                                batch,
                                slot: effect_slot,
                                // Playback seconds, like the running stage uses.
                                clock: position_ms as f32 / 1_000.0,
                                level,
                                camera: 0.0,
                                accent: ACCENT,
                                muted: Color::from_rgb(0.8, 0.8, 0.8),
                                text: Color::from_rgb(0.9, 0.9, 0.9),
                            })
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .into(),
                        );
                    }
                    effect_batch_index += 1;
                    effect_slot += 1;
                }
                continue;
            }
            in_effects = false;
            match element {
                SceneElement::Tokens(tokens) => layers.push(
                    canvas(StageProgram {
                        element: tokens,
                        line,
                        cursor,
                        parallax: layer.parallax,
                        font: iced::Font::DEFAULT,
                        accent: ACCENT,
                        muted: Color::from_rgb(0.8, 0.8, 0.8),
                        text: Color::from_rgb(0.9, 0.9, 0.9),
                        scale: 1.0,
                        camera: 0.0,
                        line_motion: Property::REST,
                        token_lift: 0.0,
                    })
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into(),
                ),
                SceneElement::Text(text) => layers.push(
                    canvas(TextProgram {
                        element: text,
                        line,
                        parallax: layer.parallax,
                        camera: 0.0,
                        font: iced::Font::DEFAULT,
                        accent: ACCENT,
                        muted: Color::from_rgb(0.8, 0.8, 0.8),
                        text: Color::from_rgb(0.9, 0.9, 0.9),
                        scale: 1.0,
                        motion: Property::REST,
                    })
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into(),
                ),
                SceneElement::Effect(_) => {}
                SceneElement::Image(_) => {}
            }
        }
    }

    iced::widget::stack(layers)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

fn snapshot_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("v1vid-stage-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Writes the snapshot through `matches_image` (which creates the file when it
/// is missing) and returns the decoded pixels.
fn render(scene: &Scene, timeline: &Timeline, position_ms: i64, name: &str) -> image::RgbaImage {
    render_at(scene, timeline, position_ms, 0.0, name)
}

fn render_at(
    scene: &Scene,
    timeline: &Timeline,
    position_ms: i64,
    level: f32,
    name: &str,
) -> image::RgbaImage {
    let batches = EffectBatch::for_scene(scene, 0);
    let mut ui = simulator(stage_element(scene, &batches, timeline, position_ms, level));
    let snapshot = ui.snapshot(&iced::Theme::Dark).unwrap();

    let dir = snapshot_dir();
    for entry in std::fs::read_dir(&dir).unwrap().flatten() {
        let path = entry.path();
        if path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .is_some_and(|stem| stem.starts_with(name))
        {
            let _ = std::fs::remove_file(path);
        }
    }

    let target = dir.join(format!("{name}.png"));
    assert!(snapshot.matches_image(&target).unwrap());

    let written = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .is_some_and(|stem| stem.starts_with(name))
        })
        .expect("iced_test writes the snapshot");

    println!("stage snapshot: {}", written.display());
    image::open(written).unwrap().to_rgba8()
}

/// A solid fill, standing in for the wallpaper and for the window background.
fn solid(color: Color) -> Element<'static, ()> {
    iced::widget::container("")
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| iced::widget::container::Style {
            background: Some(iced::Background::Color(color)),
            ..iced::widget::container::Style::default()
        })
        .into()
}

/// Pixels that differ from another render, which is how the tests detect a
/// drawn element without depending on the simulator's own background colour.
fn different_pixels(left: &image::RgbaImage, right: &image::RgbaImage) -> usize {
    left.pixels()
        .zip(right.pixels())
        .filter(|(a, b)| a.0.iter().zip(b.0.iter()).any(|(x, y)| x.abs_diff(*y) > 8))
        .count()
}

fn accent_pixels(image: &image::RgbaImage) -> usize {
    image
        .pixels()
        .filter(|pixel| {
            let [r, g, b, _] = pixel.0;
            r > 120 && i32::from(r) > i32::from(g) + 40 && i32::from(r) > i32::from(b) + 40
        })
        .count()
}

#[test]
fn an_effect_element_draws_and_turns_with_the_clock() {
    use v1vid_ui::stage::scene::EffectElement;

    let doc = parse_lrc("[00:01.00]Hello\n[00:09.00]Next\n", "test");
    let timeline = Timeline::new(&doc);
    let scene = Scene {
        layers: vec![Layer {
            parallax: 0.0,
            elements: vec![SceneElement::Effect(EffectElement {
                spin: 0.5,
                ..EffectElement::default()
            })],
        }],
        ..Scene::default()
    };

    let empty = Scene {
        layers: vec![Layer {
            parallax: 0.0,
            elements: Vec::new(),
        }],
        ..Scene::default()
    };
    let none = render(&empty, &timeline, 1_000, "effect-none");
    let start = render(&scene, &timeline, 1_000, "effect-start");
    let later = render(&scene, &timeline, 2_500, "effect-later");

    assert!(
        different_pixels(&none, &start) > 1_000,
        "the orb should cover pixels: {}",
        different_pixels(&none, &start)
    );
    assert_ne!(
        start.as_raw(),
        later.as_raw(),
        "the orb turns with playback time"
    );
}

#[test]
fn an_instanced_effect_batch_draws_every_instance() {
    use v1vid_ui::stage::scene::{Anchor, EffectElement, Horizontal, Vertical};

    let left = EffectElement {
        anchor: Anchor {
            h: Horizontal::Left,
            v: Vertical::Center,
            dx: 0.0,
            dy: 0.0,
        },
        radius: 80.0,
        ticks: 0,
        opacity: 1.0,
        ..EffectElement::default()
    };
    let right = EffectElement {
        anchor: Anchor {
            h: Horizontal::Right,
            v: Vertical::Center,
            dx: 0.0,
            dy: 0.0,
        },
        radius: 80.0,
        ticks: 0,
        opacity: 1.0,
        ..EffectElement::default()
    };
    let scene = Scene {
        layers: vec![Layer {
            parallax: 0.0,
            elements: vec![SceneElement::Effect(left), SceneElement::Effect(right)],
        }],
        ..Scene::default()
    };
    let batches = EffectBatch::for_scene(&scene, 0);
    let program = EffectProgram {
        batch: &batches[0],
        slot: 0,
        clock: 0.0,
        level: 0.0,
        camera: 0.0,
        accent: ACCENT,
        muted: Color::from_rgb(0.8, 0.8, 0.8),
        text: Color::from_rgb(0.9, 0.9, 0.9),
    };
    let element: Element<'_, ()> = iced::widget::shader::Shader::new(program)
        .width(Length::Fill)
        .height(Length::Fill)
        .into();
    let mut ui = simulator(element);
    let snapshot = ui.snapshot(&iced::Theme::Dark).unwrap();
    let second = ui.snapshot(&iced::Theme::Dark).unwrap();
    let target = snapshot_dir().join("effect-instanced-batch.png");
    let _ = std::fs::remove_file(&target);
    assert!(snapshot.matches_image(&target).unwrap());
    assert!(
        second.matches_image(&target).unwrap(),
        "the second frame must reuse the persistent instance buffer"
    );
    let written = std::fs::read_dir(target.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .is_some_and(|stem| stem.starts_with("effect-instanced-batch"))
        })
        .expect("iced_test writes the snapshot");
    let image = image::open(written).unwrap().to_rgba8();
    let width = image.width() as usize;
    let mid = width / 2;
    let mut left_half = 0;
    let mut right_half = 0;
    for (index, pixel) in image.pixels().enumerate() {
        let accent = pixel.0[0] > 120 && pixel.0[0] > pixel.0[1] + 40;
        if accent {
            if index % width < mid {
                left_half += 1;
            } else {
                right_half += 1;
            }
        }
    }
    assert!(
        left_half > 400 && right_half > 400,
        "both instances should draw: left {left_half}, right {right_half}"
    );
}

#[test]
fn the_orb_opens_up_with_loudness() {
    use v1vid_ui::stage::scene::EffectElement;

    let doc = parse_lrc("[00:01.00]Hello\n[00:09.00]Next\n", "test");
    let timeline = Timeline::new(&doc);
    let scene = Scene {
        layers: vec![Layer {
            parallax: 0.0,
            elements: vec![SceneElement::Effect(EffectElement {
                spin: 0.0,
                ..EffectElement::default()
            })],
        }],
        ..Scene::default()
    };

    let quiet = render_at(&scene, &timeline, 1_000, 0.0, "orb-quiet");
    let loud = render_at(&scene, &timeline, 1_000, 1.0, "orb-loud");

    assert!(
        different_pixels(&quiet, &loud) > 500,
        "the halo should react: {}",
        different_pixels(&quiet, &loud)
    );
}

#[test]
fn a_text_element_draws_the_current_line() {
    let doc = parse_lrc(
        "[00:01.00]Hello wonderful world\n[00:04.00]Next line\n",
        "test",
    );
    let timeline = Timeline::new(&doc);

    let empty = Scene {
        layers: vec![Layer {
            parallax: 1.0,
            elements: Vec::new(),
        }],
        ..Scene::default()
    };
    let with_text = Scene {
        layers: vec![Layer {
            parallax: 1.0,
            elements: vec![SceneElement::Text(TextElement {
                bind: TextBind::Line,
                ..TextElement::default()
            })],
        }],
        ..Scene::default()
    };

    let without = render(&empty, &timeline, 2_000, "text-none");
    let drawn = render(&with_text, &timeline, 2_000, "text-line");

    assert!(
        different_pixels(&without, &drawn) > 100,
        "the line should cover pixels: {}",
        different_pixels(&without, &drawn)
    );
}

#[test]
fn a_background_shader_draws_on_wgpu() {
    let wgsl = v1vid_ui::stage::shader::compile(
        r#"
void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    fragColor = vec4(1.0, 0.0, 0.0, 1.0);
}
"#,
    )
    .expect("the shader compiles");
    let program = v1vid_ui::stage::shader::BackgroundShader::new(wgsl);
    let element: Element<'_, ()> = iced::widget::shader::Shader::new(program)
        .width(Length::Fill)
        .height(Length::Fill)
        .into();

    let mut ui = simulator(element);
    let snapshot = ui.snapshot(&iced::Theme::Dark).unwrap();
    let target = snapshot_dir().join("shader-solid.png");
    let _ = std::fs::remove_file(&target);
    assert!(snapshot.matches_image(&target).unwrap());

    let written = std::fs::read_dir(target.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .is_some_and(|stem| stem.starts_with("shader-solid"))
        })
        .expect("iced_test writes the snapshot");
    let image = image::open(written).unwrap().to_rgba8();
    let centre = image.get_pixel(image.width() / 2, image.height() / 2);

    assert!(
        centre.0[0] > 200 && centre.0[1] < 60,
        "the shader should fill red, got {centre:?}"
    );
}

#[test]
fn a_static_shader_reuses_its_cached_image_on_the_next_frame() {
    // The first frame renders into the persistent image target; the second
    // has unchanged clock/level and must skip the image pass and blit the
    // cached target instead.
    let wgsl = v1vid_ui::stage::shader::compile(
        "void mainImage(out vec4 o, vec2 F) { o = vec4(0.0, 1.0, 0.0, 1.0); }",
    )
    .expect("static shader compiles");
    let program = v1vid_ui::stage::shader::BackgroundShader::new(wgsl);
    let element: Element<'_, ()> = iced::widget::shader::Shader::new(program)
        .width(Length::Fill)
        .height(Length::Fill)
        .into();

    let mut ui = simulator(element);
    let first = ui.snapshot(&iced::Theme::Dark).unwrap();
    let second = ui.snapshot(&iced::Theme::Dark).unwrap();

    let target = snapshot_dir().join("shader-static-cache.png");
    let _ = std::fs::remove_file(&target);
    assert!(first.matches_image(&target).unwrap());
    assert!(second.matches_image(&target).unwrap());
}

#[test]
fn the_shadertoy_clock_globals_reach_the_shader() {
    // The first frame has no previous clock, so iTimeDelta and iFrameRate are
    // zero; iDate is UTC, iSampleRate is the Shadertoy constant, and every
    // channel's time is iTime because no channel carries audio. A wrong std140
    // offset or a missed footer unpack turns the centre red.
    let wgsl = v1vid_ui::stage::shader::compile(
        r#"
void mainImage(out vec4 o, vec2 F) {
    bool date_ok = iDate.x >= 2024.0
        && iDate.y >= 0.0 && iDate.y < 12.0
        && iDate.z >= 1.0 && iDate.z <= 31.0
        && iDate.w >= 0.0 && iDate.w < 86400.0;
    bool channel_ok = iChannelTime[0] == iTime
        && iChannelTime[1] == iTime
        && iChannelTime[2] == iTime
        && iChannelTime[3] == iTime;
    bool rate_ok = iSampleRate == 44100.0
        && iTimeDelta == 0.0
        && iFrameRate == 0.0;
    // `with_clock(12.5)` makes iFrame 12.5 * 60; the field is an int.
    bool frame_ok = iFrame == 750;
    o = date_ok && channel_ok && rate_ok && frame_ok
        ? vec4(0.0, 1.0, 0.0, 1.0)
        : vec4(1.0, 0.0, 0.0, 1.0);
}
"#,
    )
    .expect("the shader compiles");

    let image = render_shader(
        v1vid_ui::stage::shader::BackgroundShader::new(wgsl).with_clock(12.5, 0.0),
        "shader-clock-globals.png",
    );
    assert_green(
        &image,
        "the Shadertoy clock globals should reach the shader",
    );
}

#[test]
fn the_bool_mix_shim_selects_components() {
    // The shim mixes with a bool vector; a swapped x/y or a wrong
    // true/false direction turns the centre red.
    let wgsl = v1vid_ui::stage::shader::compile(
        r#"
void mainImage(out vec4 o, vec2 F) {
    float s = mix(0.0, 1.0, true);
    vec2 a = mix(vec2(0.0), vec2(1.0), bvec2(true, false));
    vec3 b = mix(vec3(0.0), vec3(1.0), bvec3(false, true, false));
    vec4 c = mix(vec4(0.0), vec4(1.0), bvec4(true, false, true, false));
    bool ok = s == 1.0
        && all(equal(a, vec2(1.0, 0.0)))
        && all(equal(b, vec3(0.0, 1.0, 0.0)))
        && all(equal(c, vec4(1.0, 0.0, 1.0, 0.0)));
    o = ok ? vec4(0.0, 1.0, 0.0, 1.0) : vec4(1.0, 0.0, 0.0, 1.0);
}
"#,
    )
    .expect("the shader compiles");

    let image = render_shader(
        v1vid_ui::stage::shader::BackgroundShader::new(wgsl),
        "shader-mix-bvec.png",
    );
    assert_green(&image, "mix with a bool selector should pick y where true");
}

#[test]
fn texture_gather_matches_the_four_texels() {
    use v1vid_ui::stage::shader::{BackgroundShader, ChannelKey, ChannelSpec, empty_channels};

    // Compare the shim with the texels it claims to gather. The coordinate is
    // fixed inside the texture so the footprint does not wrap; a wrong base,
    // order or component shows up as red.
    let wgsl = v1vid_ui::stage::shader::compile(
        r#"
void mainImage(out vec4 o, vec2 F) {
    vec2 uv = vec2(0.5);
    ivec2 size = textureSize(iChannel0, 0);
    ivec2 base = ivec2(floor(uv * vec2(size) - 0.5));
    vec4 g = textureGather(iChannel0, uv, 1);
    vec4 r = vec4(
        texelFetch(iChannel0, base, 0).y,
        texelFetch(iChannel0, base + ivec2(1, 0), 0).y,
        texelFetch(iChannel0, base + ivec2(0, 1), 0).y,
        texelFetch(iChannel0, base + ivec2(1, 1), 0).y);
    o = all(equal(g, r)) ? vec4(0.0, 1.0, 0.0, 1.0) : vec4(1.0, 0.0, 0.0, 1.0);
}
"#,
    )
    .expect("the shader compiles");

    let mut channels = empty_channels();
    channels[0] = ChannelSpec {
        key: ChannelKey::Noise,
        repeat: true,
        linear: false,
        depth: 1,
    };
    let image = render_shader(
        BackgroundShader::new(wgsl).with_channels(channels),
        "shader-texture-gather.png",
    );
    assert_green(&image, "textureGather should match its four texels");
}

#[test]
fn the_extended_multiply_returns_both_halves() {
    // The high and low words of the full 64-bit product, including values
    // whose high bit is set (where a plain int/uint conversion would be
    // out of range) and the vector overloads.
    let wgsl = v1vid_ui::stage::shader::compile(
        r#"
void mainImage(out vec4 o, vec2 F) {
    uint uhi;
    uint ulo;
    umulExtended(0xFFFFFFFFu, 0xFFFFFFFFu, uhi, ulo);
    bool ok = uhi == 0xFFFFFFFEu && ulo == 1u;

    int ihi;
    int ilo;
    imulExtended(-1, -1, ihi, ilo);
    ok = ok && ihi == 0 && ilo == 1;
    imulExtended(-1, 1, ihi, ilo);
    ok = ok && ihi == -1 && ilo == -1;
    imulExtended(0x40000000, 4, ihi, ilo);
    ok = ok && ihi == 1 && ilo == 0;

    uvec2 vhi;
    uvec2 vlo;
    umulExtended(uvec2(0x10000u, 0xFFFFFFFFu), uvec2(0x10000u, 0xFFFFFFFFu), vhi, vlo);
    ok = ok && vhi.x == 1u && vhi.y == 0xFFFFFFFEu && vlo.x == 0u && vlo.y == 1u;

    ivec3 shi;
    ivec3 slo;
    imulExtended(ivec3(-1, 0x40000000, 7), ivec3(1, 4, -3), shi, slo);
    ok = ok && shi.x == -1 && shi.y == 1 && shi.z == -1
        && slo.x == -1 && slo.y == 0 && slo.z == -21;

    o = ok ? vec4(0.0, 1.0, 0.0, 1.0) : vec4(1.0, 0.0, 0.0, 1.0);
}
"#,
    )
    .expect("the shader compiles");

    let image = render_shader(
        v1vid_ui::stage::shader::BackgroundShader::new(wgsl),
        "shader-extended-mul.png",
    );
    assert_green(
        &image,
        "imulExtended/umulExtended should return both halves",
    );
}

#[test]
fn a_shader_channel_binds_a_texture() {
    use v1vid_ui::stage::shader::{ChannelKey, ChannelSpec, empty_channels};

    let wgsl = v1vid_ui::stage::shader::compile(
        r#"
void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    fragColor = vec4(texture(iChannel1, fragCoord / 256.0).rgb, 1.0);
}
"#,
    )
    .expect("the shader compiles");
    let mut channels = empty_channels();
    channels[1] = ChannelSpec {
        key: ChannelKey::Noise,
        repeat: true,
        linear: false,
        depth: 1,
    };
    let program = v1vid_ui::stage::shader::BackgroundShader::new(wgsl).with_channels(channels);
    let element: Element<'_, ()> = iced::widget::shader::Shader::new(program)
        .width(Length::Fill)
        .height(Length::Fill)
        .into();

    let mut ui = simulator(element);
    let snapshot = ui.snapshot(&iced::Theme::Dark).unwrap();
    let target = snapshot_dir().join("shader-noise.png");
    let _ = std::fs::remove_file(&target);
    assert!(snapshot.matches_image(&target).unwrap());

    let written = std::fs::read_dir(target.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .is_some_and(|stem| stem.starts_with("shader-noise"))
        })
        .expect("iced_test writes the snapshot");
    let image = image::open(written).unwrap().to_rgba8();
    let total: u64 = image
        .pixels()
        .map(|pixel| u64::from(pixel.0[0]) + u64::from(pixel.0[1]) + u64::from(pixel.0[2]))
        .sum();
    let mean = total / (image.width() as u64 * image.height() as u64 * 3);

    // The output is opaque, so an empty channel reads as black. Over the theme
    // background an empty texture would still pass a low threshold.
    assert!(
        mean > 60,
        "the noise channel should be sampled, mean {mean}"
    );
}

#[test]
fn texture_lod_through_a_sampler_parameter_samples() {
    use v1vid_ui::stage::shader::{BackgroundShader, ChannelKey, ChannelSpec, empty_channels};

    // The shape Shadertoy code uses: a helper takes the channel as a
    // sampler2D and samples it at an explicit level. That goes through the
    // sampler-parameter specialisation before naga sees it.
    let wgsl = v1vid_ui::stage::shader::compile(
        r#"
vec4 fetch(sampler2D tex, vec2 uv, float lod) {
    return textureLod(tex, uv, lod);
}
void mainImage(out vec4 o, vec2 F) {
    o = fetch(iChannel1, F / 256.0, 0.0);
}
"#,
    )
    .expect("the shader compiles");

    let mut channels = empty_channels();
    channels[1] = ChannelSpec {
        key: ChannelKey::Noise,
        repeat: true,
        linear: false,
        depth: 1,
    };
    let program = BackgroundShader::new(wgsl).with_channels(channels);
    let element: Element<'_, ()> = iced::widget::shader::Shader::new(program)
        .width(Length::Fill)
        .height(Length::Fill)
        .into();

    let mut ui = simulator(element);
    let snapshot = ui.snapshot(&iced::Theme::Dark).unwrap();
    let target = snapshot_dir().join("shader-texture-lod.png");
    let _ = std::fs::remove_file(&target);
    assert!(snapshot.matches_image(&target).unwrap());

    let written = std::fs::read_dir(target.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .is_some_and(|stem| stem.starts_with("shader-texture-lod"))
        })
        .expect("iced_test writes the snapshot");
    let image = image::open(written).unwrap().to_rgba8();
    let total: u64 = image
        .pixels()
        .map(|pixel| u64::from(pixel.0[0]) + u64::from(pixel.0[1]) + u64::from(pixel.0[2]))
        .sum();
    let mean = total / (image.width() as u64 * image.height() as u64 * 3);

    assert!(
        mean > 40,
        "textureLod should sample the noise channel, mean {mean}"
    );
}

/// Renders a shader program on its own and returns the decoded pixels.
fn render_shader(
    program: v1vid_ui::stage::shader::BackgroundShader,
    name: &str,
) -> image::RgbaImage {
    let element: Element<'_, ()> = iced::widget::shader::Shader::new(program)
        .width(Length::Fill)
        .height(Length::Fill)
        .into();

    let mut ui = simulator(element);
    let snapshot = ui.snapshot(&iced::Theme::Dark).unwrap();
    let target = snapshot_dir().join(name);
    let _ = std::fs::remove_file(&target);
    assert!(snapshot.matches_image(&target).unwrap());

    let written = std::fs::read_dir(target.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            let stem = path.file_stem().and_then(|stem| stem.to_str());
            let wanted = target.file_stem().and_then(|stem| stem.to_str());
            match (stem, wanted) {
                (Some(stem), Some(wanted)) => stem.starts_with(wanted),
                _ => false,
            }
        })
        .expect("iced_test writes the snapshot");

    image::open(written).unwrap().to_rgba8()
}

/// The test shaders paint green when their assertions hold and red when not.
fn assert_green(image: &image::RgbaImage, what: &str) {
    let pixel = image.get_pixel(image.width() / 2, image.height() / 2);
    assert!(
        pixel.0[1] > 180 && pixel.0[0] < 80,
        "{what}: centre pixel {pixel:?}"
    );
}

#[test]
fn the_image_pass_upscales_from_a_lower_scale() {
    // An asymmetric gradient: a flipped or shifted blit would show up as a
    // different colour at the corners.
    let wgsl = v1vid_ui::stage::shader::compile(
        "void mainImage(out vec4 o, vec2 F) {\n    vec2 uv = F / iResolution.xy;\n    o = vec4(uv.x, uv.y, 0.25, 1.0);\n}\n",
    )
    .expect("the shader compiles");

    let direct = render_shader(
        v1vid_ui::stage::shader::BackgroundShader::new(wgsl.clone()),
        "image-scale-100.png",
    );
    let half = render_shader(
        v1vid_ui::stage::shader::BackgroundShader::new(wgsl).with_image_scale(0.5),
        "image-scale-50.png",
    );

    assert_eq!(direct.dimensions(), half.dimensions());
    let (width, height) = direct.dimensions();
    for (x, y) in [
        (width / 5, height / 5),
        (width * 4 / 5, height / 5),
        (width / 5, height * 4 / 5),
        (width * 4 / 5, height * 4 / 5),
    ] {
        let expected = direct.get_pixel(x, y).0;
        let actual = half.get_pixel(x, y).0;
        for channel in 0..3 {
            let difference = i32::from(expected[channel]) - i32::from(actual[channel]);
            assert!(
                difference.abs() < 24,
                "({x},{y}) channel {channel}: direct {:?} vs 50% {:?}",
                expected,
                actual
            );
        }
    }
}

#[test]
fn a_helper_from_common_is_visible_to_the_pass() {
    let wgsl = v1vid_ui::stage::shader::compile_with_common(
        Some("vec3 green() { return vec3(0.0, 1.0, 0.0); }\n"),
        "void mainImage(out vec4 fragColor, in vec2 fragCoord) {\n    fragColor = vec4(green(), 1.0);\n}\n",
    )
    .expect("the pass compiles with Common in front of it");

    let image = render_shader(
        v1vid_ui::stage::shader::BackgroundShader::new(wgsl),
        "common-helper.png",
    );
    assert_green(&image, "a helper from Common");
}

#[test]
fn mat2_from_a_vector_is_column_major() {
    let wgsl = v1vid_ui::stage::shader::compile(
        r#"
void mainImage(out vec4 o, vec2 F) {
    mat2 m = mat2(vec4(1.0, 2.0, 3.0, 4.0));
    vec2 v = m * vec2(10.0, 100.0);
    bool ok = abs(v.x - 310.0) < 0.5 && abs(v.y - 420.0) < 0.5;
    o = ok ? vec4(0.0, 1.0, 0.0, 1.0) : vec4(1.0, 0.0, 0.0, 1.0);
}
"#,
    )
    .expect("the shader compiles");

    let image = render_shader(
        v1vid_ui::stage::shader::BackgroundShader::new(wgsl),
        "shader-mat2.png",
    );
    assert_green(&image, "mat2(vec4) column order");
}

#[test]
fn the_prelude_helpers_compute_the_right_values() {
    let wgsl = v1vid_ui::stage::shader::compile(
        r#"
void mainImage(out vec4 o, vec2 F) {
    float integral;
    float fraction = modf(3.75, integral);

    int exponent;
    float mantissa = frexp(8.0, exponent);

    mat2 product = matrixCompMult(mat2(1.0, 2.0, 3.0, 4.0), mat2(5.0, 6.0, 7.0, 8.0));
    mat2 outer = outerProduct(vec2(1.0, 2.0), vec2(3.0, 4.0));

    bool ok = abs(fraction - 0.75) < 1e-3 && abs(integral - 3.0) < 1e-3
           && abs(mantissa - 0.5) < 1e-3 && exponent == 4
           && abs(product[0].x - 5.0) < 1e-3 && abs(product[0].y - 12.0) < 1e-3
           && abs(product[1].x - 21.0) < 1e-3 && abs(product[1].y - 32.0) < 1e-3
           && abs(outer[0].x - 3.0) < 1e-3 && abs(outer[0].y - 4.0) < 1e-3
           && abs(outer[1].x - 6.0) < 1e-3 && abs(outer[1].y - 8.0) < 1e-3;

    o = ok ? vec4(0.0, 1.0, 0.0, 1.0) : vec4(1.0, 0.0, 0.0, 1.0);
}
"#,
    )
    .expect("the shader compiles");

    let image = render_shader(
        v1vid_ui::stage::shader::BackgroundShader::new(wgsl),
        "shader-prelude.png",
    );
    assert_green(&image, "prelude helpers");
}

#[test]
fn a_buffer_pass_feeds_the_image() {
    use v1vid_ui::stage::shader::{BackgroundShader, BufferPass, ChannelSpec, empty_channels};

    let buffer = v1vid_ui::stage::shader::compile(
        r#"
void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    fragColor = vec4(1.0, 0.0, 0.0, 1.0);
}
"#,
    )
    .expect("the buffer compiles");
    let image = v1vid_ui::stage::shader::compile(
        r#"
void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    fragColor = texture(iChannel0, fragCoord / iResolution.xy);
}
"#,
    )
    .expect("the image compiles");

    let mut image_channels = empty_channels();
    image_channels[0] = ChannelSpec::buffer(0);

    let program = BackgroundShader::new(image)
        .with_buffers([
            Some(BufferPass {
                wgsl: buffer,
                channels: empty_channels(),
                depth: 1,
            }),
            None,
            None,
            None,
        ])
        .with_pass_channels(image_channels, [None, None, None, None]);

    let element: Element<'_, ()> = iced::widget::shader::Shader::new(program)
        .width(Length::Fill)
        .height(Length::Fill)
        .into();

    let mut ui = simulator(element);
    let snapshot = ui.snapshot(&iced::Theme::Dark).unwrap();
    let target = snapshot_dir().join("shader-buffer.png");
    let _ = std::fs::remove_file(&target);
    assert!(snapshot.matches_image(&target).unwrap());

    let written = std::fs::read_dir(target.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .is_some_and(|stem| stem.starts_with("shader-buffer"))
        })
        .expect("iced_test writes the snapshot");
    let image = image::open(written).unwrap().to_rgba8();
    let centre = image.get_pixel(image.width() / 2, image.height() / 2);

    assert!(
        centre.0[0] > 200 && centre.0[1] < 60,
        "the image should sample the red buffer, got {centre:?}"
    );
}

/// sRGB-encoded 8-bit value of a linear intensity, which is how the atlas is
/// painted: the channel texture is `Rgba8UnormSrgb`, so sampling decodes it
/// back to the linear value the shader writes.
fn srgb8(value: f32) -> f32 {
    let encoded = if value <= 0.003_130_8 {
        12.92 * value
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    };
    encoded * 255.0
}

/// The surface is a plain 8-bit target, so a linear intensity lands on this
/// byte.
fn linear8(value: f32) -> f32 {
    value * 255.0
}

/// How far an 8-bit channel may be from its expected value: the 8-bit
/// intermediate, filtering and the offscreen blit all round a little.
const VOLUME_TOLERANCE: f32 = 12.0;

/// A volume atlas whose slice `k` is grey `k / (depth - 1)`, so a shader can
/// tell not just how many slices there are but their order.
fn volume_atlas(path: &std::path::Path, depth: u32) {
    let slice_height = 8u32;
    image::RgbaImage::from_fn(8, slice_height * depth, |_, y| {
        let slice = y / slice_height;
        let value = if depth > 1 {
            slice as f32 / (depth - 1) as f32
        } else {
            0.0
        };
        let byte = srgb8(value).round() as u8;
        image::Rgba([byte, byte, byte, 255])
    })
    .save(path)
    .unwrap();
}

/// Every slice of a volume is reachable, in order, whatever the depth and the
/// image scale. The shader reads the first, middle and last slice into R, G and
/// B, so a wrong slice count, a flipped order or a 2D upload changes the
/// pixels.
#[test]
fn a_volume_samples_its_first_middle_and_last_slice() {
    use v1vid_ui::stage::shader::{BackgroundShader, ChannelKey, ChannelSpec, empty_channels};

    for scale in [1.0, 0.5] {
        for depth in [2, 3, 17] {
            // No dot in the name: `matches_image` rewrites the extension and a
            // `0.5` would be cut off.
            let percent = (scale * 100.0) as u32;
            let atlas = snapshot_dir().join(format!("volume-atlas-{depth}-{percent}.png"));
            volume_atlas(&atlas, depth);

            let wgsl = v1vid_ui::stage::shader::compile_with_depths(
                "void mainImage(out vec4 o, vec2 f) {\n    float n = iChannelResolution[0].z;\n    vec4 first = texture(iChannel0, vec3(0.5, 0.5, 0.5 / n));\n    vec4 middle = texture(iChannel0, vec3(0.5, 0.5, floor(n * 0.5) / n + 0.5 / n));\n    vec4 last = texture(iChannel0, vec3(0.5, 0.5, 1.0 - 0.5 / n));\n    o = vec4(first.r, middle.r, last.r, 1.0);\n}\n",
                &[2, 1, 1, 1],
            )
            .expect("the volume pass compiles");

            let mut channels = empty_channels();
            channels[0] = ChannelSpec {
                key: ChannelKey::File(atlas.clone()),
                repeat: false,
                linear: false,
                depth,
            };
            let program = BackgroundShader::new(wgsl)
                .with_channels(channels)
                .with_image_scale(scale);
            let image = render_shader(program, &format!("volume-matrix-{depth}-{percent}.png"));

            let centre = image.get_pixel(image.width() / 2, image.height() / 2);
            let middle = (depth / 2) as f32 / (depth - 1) as f32;
            let expected = [linear8(0.0), linear8(middle), linear8(1.0)];
            for (index, want) in expected.iter().enumerate() {
                let got = f32::from(centre.0[index]);
                assert!(
                    (got - want).abs() <= VOLUME_TOLERANCE,
                    "depth {depth} at scale {scale}: channel {index} is {got}, want {want:.0} ({centre:?})"
                );
            }
        }
    }
}

/// `iChannelResolution.z` is the slice count, not 1.
#[test]
fn a_volume_reports_its_slice_count() {
    use v1vid_ui::stage::shader::{BackgroundShader, ChannelKey, ChannelSpec, empty_channels};

    let atlas = snapshot_dir().join("volume-resolution.png");
    volume_atlas(&atlas, 17);
    let wgsl = v1vid_ui::stage::shader::compile_with_depths(
        "void mainImage(out vec4 o, vec2 f) {\n    float v = iChannelResolution[0].z / 32.0;\n    o = vec4(v, v, v, 1.0);\n}\n",
        &[2, 1, 1, 1],
    )
    .expect("the pass compiles");

    let mut channels = empty_channels();
    channels[0] = ChannelSpec {
        key: ChannelKey::File(atlas),
        repeat: false,
        linear: false,
        depth: 17,
    };
    let image = render_shader(
        BackgroundShader::new(wgsl).with_channels(channels),
        "volume-resolution-render.png",
    );

    let centre = image.get_pixel(image.width() / 2, image.height() / 2);
    let want = linear8(17.0 / 32.0);
    let got = f32::from(centre.0[0]);
    assert!(
        (got - want).abs() <= VOLUME_TOLERANCE,
        "iChannelResolution.z is {got}, want {want:.0} (17 slices of 32)"
    );
}

/// A buffer can sample a volume buffer: the 3D view and the per-slice render
/// have to work inside the buffer chain too, not only for the image pass.
#[test]
fn a_buffer_samples_a_volume_buffer() {
    use v1vid_ui::stage::shader::{BackgroundShader, BufferPass, ChannelSpec, empty_channels};

    let volume = v1vid_ui::stage::shader::compile(
        "void mainImage(out vec4 o, vec2 f) {\n    o = vec4(iSlice, 0.0, 0.0, 1.0);\n}\n",
    )
    .expect("the volume pass compiles");
    let reshape = v1vid_ui::stage::shader::compile_with_depths(
        "void mainImage(out vec4 o, vec2 f) {\n    vec4 low = texture(iChannel0, vec3(0.5, 0.5, 0.25));\n    vec4 high = texture(iChannel0, vec3(0.5, 0.5, 0.75));\n    o = vec4(low.r, high.r, 0.0, 1.0);\n}\n",
        &[2, 1, 1, 1],
    )
    .expect("the reshape pass compiles");
    let image = v1vid_ui::stage::shader::compile(
        "void mainImage(out vec4 o, vec2 f) {\n    o = texture(iChannel0, f / iResolution.xy);\n}\n",
    )
    .expect("the image pass compiles");

    let mut reshape_channels = empty_channels();
    reshape_channels[0] = ChannelSpec::buffer(0).with_depth(2);
    let mut image_channels = empty_channels();
    image_channels[0] = ChannelSpec::buffer(1);
    image_channels[0].depth = 1;

    let program = BackgroundShader::new(image)
        .with_buffers([
            Some(BufferPass {
                wgsl: volume,
                channels: empty_channels(),
                depth: 2,
            }),
            Some(BufferPass {
                wgsl: reshape,
                channels: reshape_channels,
                depth: 1,
            }),
            None,
            None,
        ])
        .with_pass_channels(image_channels, [None, None, None, None]);

    let image = render_shader(program, "chain-volume-buffer.png");
    let centre = image.get_pixel(image.width() / 2, image.height() / 2);
    assert!(
        centre.0[0] < 40,
        "buffer B should read black from volume slice 0, got {centre:?}"
    );
    assert!(
        centre.0[1] > 210,
        "buffer B should read white from volume slice 1, got {centre:?}"
    );
}

#[test]
fn a_volume_buffer_renders_every_slice() {
    use v1vid_ui::stage::shader::{BackgroundShader, BufferPass, ChannelSpec, empty_channels};

    // Each slice writes its own index, so slice 0 is black and slice 1 white.
    let buffer = v1vid_ui::stage::shader::compile(
        "void mainImage(out vec4 o, vec2 f) {\n    o = vec4(iSlice, 0.0, 0.0, 1.0);\n}\n",
    )
    .expect("the buffer compiles");
    let image = v1vid_ui::stage::shader::compile_with_depths(
        "void mainImage(out vec4 o, vec2 f) {\n    vec4 low = texture(iChannel0, vec3(0.5, 0.5, 0.25));\n    vec4 high = texture(iChannel0, vec3(0.5, 0.5, 0.75));\n    o = vec4(low.r, high.r, 0.0, 1.0);\n}\n",
        &[2, 1, 1, 1],
    )
    .expect("the image compiles");

    let mut image_channels = empty_channels();
    image_channels[0] = ChannelSpec::buffer(0).with_depth(2);

    let program = BackgroundShader::new(image)
        .with_buffers([
            Some(BufferPass {
                wgsl: buffer,
                channels: empty_channels(),
                depth: 2,
            }),
            None,
            None,
            None,
        ])
        .with_pass_channels(image_channels, [None, None, None, None]);

    let image = render_shader(program, "volume-buffer.png");
    let centre = image.get_pixel(image.width() / 2, image.height() / 2);
    assert!(
        centre.0[0] < 40,
        "slice 0 should be black, got {centre:?} (iSlice was the same for both slices?)"
    );
    assert!(
        centre.0[1] > 210,
        "slice 1 should be white, got {centre:?} (the second slice was not rendered)"
    );
}

#[test]
fn a_volume_channel_is_sampled_across_its_slices() {
    use v1vid_ui::stage::shader::{BackgroundShader, ChannelKey, ChannelSpec, empty_channels};

    // Two 4x4 slices stacked in one file: red on top, blue below. Slice 0 is
    // the top of the atlas, and `w = 0.25` samples inside it.
    let path = snapshot_dir().join("volume-atlas.png");
    image::RgbaImage::from_fn(4, 8, |_, y| {
        if y < 4 {
            image::Rgba([255, 0, 0, 255])
        } else {
            image::Rgba([0, 0, 255, 255])
        }
    })
    .save(&path)
    .unwrap();

    let wgsl = v1vid_ui::stage::shader::compile_with_depths(
        "void mainImage(out vec4 o, vec2 f) {\n    vec4 first = texture(iChannel0, vec3(0.5, 0.5, 0.25));\n    vec4 second = texture(iChannel0, vec3(0.5, 0.5, 0.75));\n    o = vec4(first.r, 0.0, second.b, 1.0);\n}\n",
        &[2, 1, 1, 1],
    )
    .expect("a volume channel compiles");

    let mut channels = empty_channels();
    channels[0] = ChannelSpec {
        key: ChannelKey::File(path),
        repeat: false,
        linear: false,
        depth: 2,
    };
    let image = render_shader(
        BackgroundShader::new(wgsl).with_channels(channels),
        "volume-render.png",
    );

    // Red came from the first slice and blue from the second: a 2D upload, a
    // flipped slice order or a 2D layout would not produce both.
    let centre = image.get_pixel(image.width() / 2, image.height() / 2);
    assert!(
        centre.0[0] > 200 && centre.0[1] < 60 && centre.0[2] > 200,
        "w = 0.25 should read the red slice and w = 0.75 the blue one, got {centre:?}"
    );
}

#[test]
fn a_file_channel_is_sampled_bottom_up_like_shadertoy() {
    use v1vid_ui::stage::shader::{BackgroundShader, ChannelKey, ChannelSpec, empty_channels};

    // Top row red, bottom row blue. Shadertoy's v = 0.25 is the bottom half.
    let path = snapshot_dir().join("orientation-channel.png");
    image::RgbaImage::from_fn(2, 2, |_, y| {
        if y == 0 {
            image::Rgba([255, 0, 0, 255])
        } else {
            image::Rgba([0, 0, 255, 255])
        }
    })
    .save(&path)
    .unwrap();

    let wgsl = v1vid_ui::stage::shader::compile(
        "void mainImage(out vec4 o, vec2 F) {\n    o = texture(iChannel0, vec2(0.5, 0.25));\n}\n",
    )
    .expect("the shader compiles");
    let mut channels = empty_channels();
    channels[0] = ChannelSpec {
        key: ChannelKey::File(path),
        repeat: true,
        linear: false,
        depth: 1,
    };
    let image = render_shader(
        BackgroundShader::new(wgsl).with_channels(channels),
        "orientation-channel.png",
    );

    let centre = image.get_pixel(image.width() / 2, image.height() / 2);
    assert!(
        centre.0[2] > 200 && centre.0[0] < 60,
        "v = 0.25 should read the bottom (blue) row, got {centre:?}"
    );
}

#[test]
fn the_screen_pass_counts_rows_from_the_bottom_like_shadertoy() {
    let wgsl = v1vid_ui::stage::shader::compile(
        "void mainImage(out vec4 o, vec2 F) {\n    o = vec4(F.y / iResolution.y, 0.0, 0.0, 1.0);\n}\n",
    )
    .expect("the shader compiles");
    let image = render_shader(
        v1vid_ui::stage::shader::BackgroundShader::new(wgsl),
        "orientation-screen.png",
    );

    let x = image.width() / 2;
    let top = image.get_pixel(x, image.height() / 100).0[0];
    let bottom = image
        .get_pixel(x, image.height() - 1 - image.height() / 100)
        .0[0];
    assert!(
        top > 200 && bottom < 100,
        "fragCoord.y should grow upwards: top {top}, bottom {bottom}"
    );
}

#[test]
fn a_buffer_is_read_at_the_rows_it_was_written() {
    use v1vid_ui::stage::shader::{BackgroundShader, BufferPass, ChannelSpec, empty_channels};

    // Red only in the numerically upper half. The image reads the lower half
    // at v = 0.25, so it must come back dark; a flipped buffer would be red.
    let buffer = v1vid_ui::stage::shader::compile(
        "void mainImage(out vec4 fragColor, in vec2 fragCoord) {\n    fragColor = vec4(step(0.5, fragCoord.y / iResolution.y), 0.0, 0.0, 1.0);\n}\n",
    )
    .expect("the buffer compiles");
    let image = v1vid_ui::stage::shader::compile(
        "void mainImage(out vec4 fragColor, in vec2 fragCoord) {\n    fragColor = texture(iChannel0, vec2(0.5, 0.25));\n}\n",
    )
    .expect("the image compiles");

    let mut image_channels = empty_channels();
    image_channels[0] = ChannelSpec::buffer(0);
    let program = BackgroundShader::new(image)
        .with_buffers([
            Some(BufferPass {
                wgsl: buffer,
                channels: empty_channels(),
                depth: 1,
            }),
            None,
            None,
            None,
        ])
        .with_pass_channels(image_channels, [None, None, None, None]);

    let image = render_shader(program, "orientation-buffer.png");
    let centre = image.get_pixel(image.width() / 2, image.height() / 2);
    assert!(
        centre.0[0] < 60,
        "v = 0.25 should read the dark lower half of the buffer, got {centre:?}"
    );
}

#[test]
fn a_buffer_still_feeds_the_image_pass_at_a_lower_scale() {
    use v1vid_ui::stage::shader::{BackgroundShader, BufferPass, ChannelSpec, empty_channels};

    let buffer = v1vid_ui::stage::shader::compile(
        "void mainImage(out vec4 o, vec2 F) { o = vec4(1.0, 0.0, 0.0, 1.0); }",
    )
    .expect("the buffer compiles");
    let image = v1vid_ui::stage::shader::compile(
        "void mainImage(out vec4 o, vec2 F) { o = texture(iChannel0, F / iResolution.xy); }",
    )
    .expect("the image compiles");
    let mut image_channels = empty_channels();
    image_channels[0] = ChannelSpec::buffer(0);

    let program = BackgroundShader::new(image)
        .with_buffers([
            Some(BufferPass {
                wgsl: buffer,
                channels: empty_channels(),
                depth: 1,
            }),
            None,
            None,
            None,
        ])
        .with_pass_channels(image_channels, [None, None, None, None])
        .with_image_scale(0.5);

    let rendered = render_shader(program, "buffer-image-50.png");
    let pixel = rendered.get_pixel(rendered.width() / 2, rendered.height() / 2);
    assert!(
        pixel.0[0] > 180 && pixel.0[1] < 80,
        "the buffer should reach the scaled image pass: {pixel:?}"
    );
}

#[test]
fn a_buffer_can_feed_back_into_itself() {
    use v1vid_ui::stage::shader::{BackgroundShader, BufferPass, ChannelSpec, empty_channels};

    // Keeps what it saw and adds a constant, which is the smallest feedback
    // loop: if the scratch copy is wired, the first frame starts from zero.
    let buffer = v1vid_ui::stage::shader::compile(
        r#"
void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    vec2 uv = fragCoord / iResolution.xy;
    vec4 previous = texture(iChannel0, uv);
    fragColor = vec4(previous.rgb + vec3(0.25, 0.0, 0.0), 1.0);
}
"#,
    )
    .expect("the buffer compiles");
    let image = v1vid_ui::stage::shader::compile(
        r#"
void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    fragColor = texture(iChannel0, fragCoord / iResolution.xy);
}
"#,
    )
    .expect("the image compiles");

    let mut buffer_channels = empty_channels();
    buffer_channels[0] = ChannelSpec::buffer(0);
    let mut image_channels = empty_channels();
    image_channels[0] = ChannelSpec::buffer(0);

    let program = BackgroundShader::new(image)
        .with_buffers([
            Some(BufferPass {
                wgsl: buffer,
                channels: buffer_channels.clone(),
                depth: 1,
            }),
            None,
            None,
            None,
        ])
        .with_pass_channels(image_channels, [Some(buffer_channels), None, None, None]);

    let element: Element<'_, ()> = iced::widget::shader::Shader::new(program)
        .width(Length::Fill)
        .height(Length::Fill)
        .into();

    let mut ui = simulator(element);
    let snapshot = ui.snapshot(&iced::Theme::Dark).unwrap();
    let target = snapshot_dir().join("shader-feedback.png");
    let _ = std::fs::remove_file(&target);
    assert!(snapshot.matches_image(&target).unwrap());

    let written = std::fs::read_dir(target.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .is_some_and(|stem| stem.starts_with("shader-feedback"))
        })
        .expect("iced_test writes the snapshot");
    let image = image::open(written).unwrap().to_rgba8();
    let centre = image.get_pixel(image.width() / 2, image.height() / 2);

    assert!(
        centre.0[0] > 40 && centre.0[0] < 120,
        "one frame of feedback should add a quarter, got {centre:?}"
    );
}

#[test]
fn the_wallpaper_shows_through_the_stage_backdrop() {
    // The window paints its own 0.72 tint over the wallpaper. If the backdrop
    // fills with that same tint again the two stack to 0.92 and the wallpaper
    // disappears, which is what the stage used to look like.
    let tint = Color {
        a: 0.72,
        ..Color::from_rgb(0.1, 0.08, 0.07)
    };
    let backdrop = canvas(BackdropProgram {
        handle: None,
        offset: 0.0,
        paint: backdrop_paint(&Background::Frost { dim: 0.45 }, tint),
    })
    .width(Length::Fill)
    .height(Length::Fill);

    let element: Element<'_, ()> =
        iced::widget::stack([solid(Color::WHITE), solid(tint), backdrop.into()])
            .width(Length::Fill)
            .height(Length::Fill)
            .into();

    let mut ui = simulator(element);
    let snapshot = ui.snapshot(&iced::Theme::Dark).unwrap();
    let target = snapshot_dir().join("wallpaper.png");
    let _ = std::fs::remove_file(&target);
    assert!(snapshot.matches_image(&target).unwrap());

    let written = std::fs::read_dir(target.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .is_some_and(|stem| stem.starts_with("wallpaper"))
        })
        .expect("iced_test writes the snapshot");
    let image = image::open(written).unwrap().to_rgba8();
    let centre = image.get_pixel(image.width() / 2, image.height() / 2);
    // One veil over white leaves about a third of it; two veils leave ~17%.
    assert!(
        centre.0[0] > 60,
        "the wallpaper is too dark under the stage: {centre:?}"
    );
}

#[test]
fn the_stage_draws_the_sweep_without_a_display() {
    let doc = parse_lrc(
        "[00:01.00]Hello wonderful world\n[00:04.00]Next line\n",
        "test",
    );
    let timeline = Timeline::new(&doc);
    let scene = Scene::default();

    let before = render(&scene, &timeline, 500, "stage-before");
    let middle = render(&scene, &timeline, 2_000, "stage-mid");

    assert_ne!(before.as_raw(), middle.as_raw(), "the sweep changes pixels");
    assert!(
        accent_pixels(&middle) > accent_pixels(&before) + 50,
        "accent {} vs {}",
        accent_pixels(&middle),
        accent_pixels(&before)
    );
}

#[test]
fn a_frost_scene_compiles_without_a_shader() {
    assert!(
        v1vid_ui::stage::compile_background(&Scene::default())
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_missing_shader_file_is_reported_by_name() {
    let scene = Scene {
        background: Background::Shader {
            source: "shaders/v1vid-does-not-exist.glsl".into(),
            channels: Vec::new(),
            buffers: Default::default(),
            common: None,
        },
        ..Scene::default()
    };

    let error = v1vid_ui::stage::compile_background(&scene).unwrap_err();
    assert!(error.contains("v1vid-does-not-exist.glsl"), "{error}");
}

#[test]
fn a_scene_shader_is_compiled_from_its_file() {
    let path = std::env::temp_dir().join(format!("v1vid-shader-{}.glsl", std::process::id()));
    std::fs::write(
        &path,
        "void mainImage(out vec4 o, vec2 F) { o = vec4(F / iResolution.xy, 0.0, 1.0); }\n",
    )
    .unwrap();

    let scene = Scene {
        background: Background::Shader {
            source: path.to_string_lossy().into_owned(),
            channels: Vec::new(),
            buffers: Default::default(),
            common: None,
        },
        ..Scene::default()
    };

    assert!(
        v1vid_ui::stage::compile_background(&scene)
            .unwrap()
            .is_some()
    );
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn the_shader_check_lists_every_broken_pass() {
    let directory = std::env::temp_dir().join(format!("v1vid-check-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let image = directory.join("image.glsl");
    let buffer = directory.join("buffer.glsl");
    std::fs::write(
        &image,
        "void mainImage(out vec4 o, vec2 F) { o = vec4(F, 0.0, 1.0); }\n",
    )
    .unwrap();
    std::fs::write(
        &buffer,
        "void mainImage(out vec4 o, vec2 F) {\n    o = vec4(nope);\n}\n",
    )
    .unwrap();

    let scene = Scene {
        background: Background::Shader {
            source: image.to_string_lossy().into_owned(),
            channels: Vec::new(),
            buffers: v1vid_ui::stage::scene::ShaderBuffers {
                a: Some(v1vid_ui::stage::scene::ShaderBuffer::Source(
                    buffer.to_string_lossy().into_owned(),
                )),
                b: Some(v1vid_ui::stage::scene::ShaderBuffer::Source(
                    directory
                        .join("missing.glsl")
                        .to_string_lossy()
                        .into_owned(),
                )),
                ..Default::default()
            },
            common: None,
        },
        ..Scene::default()
    };

    let issues = v1vid_ui::stage::check_background(&scene, None);
    assert_eq!(issues.len(), 2, "{issues:?}");
    assert_eq!(issues[0].label, "buffer a");
    assert!(issues[0].message.contains("line 2"), "{:?}", issues[0]);
    assert_eq!(issues[1].label, "buffer b");
    assert_eq!(
        issues[1].path.file_name().unwrap(),
        std::ffi::OsStr::new("missing.glsl")
    );
    assert!(
        issues[1].message.contains("No such file"),
        "{:?}",
        issues[1]
    );

    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn the_shader_check_is_empty_when_every_pass_compiles() {
    let path = std::env::temp_dir().join(format!("v1vid-check-ok-{}.glsl", std::process::id()));
    std::fs::write(
        &path,
        "void mainImage(out vec4 o, vec2 F) { o = vec4(F / iResolution.xy, 0.0, 1.0); }\n",
    )
    .unwrap();

    let scene = Scene {
        background: Background::Shader {
            source: path.to_string_lossy().into_owned(),
            channels: Vec::new(),
            buffers: Default::default(),
            common: None,
        },
        ..Scene::default()
    };

    assert!(v1vid_ui::stage::check_background(&scene, None).is_empty());
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn an_undeclared_channel_is_a_warning_not_an_error() {
    let path = std::env::temp_dir().join(format!("v1vid-chan-{}.glsl", std::process::id()));
    std::fs::write(
        &path,
        "void mainImage(out vec4 o, vec2 F) { o = texture(iChannel1, F / iResolution.xy); }\n",
    )
    .unwrap();

    // No `channels` at all: channel 0 is still the cover, channel 1 is the
    // 1x1 placeholder the shader would silently sample.
    let scene = Scene {
        background: Background::Shader {
            source: path.to_string_lossy().into_owned(),
            channels: Vec::new(),
            buffers: Default::default(),
            common: None,
        },
        ..Scene::default()
    };

    let issues = v1vid_ui::stage::check_background(&scene, None);
    assert_eq!(issues.len(), 1, "{issues:?}");
    assert_eq!(issues[0].level, v1vid_ui::stage::StageIssueLevel::Warning);
    assert_eq!(issues[0].label, "image");
    assert!(issues[0].message.contains("iChannel1"), "{:?}", issues[0]);

    std::fs::remove_file(&path).unwrap();
}

#[test]
fn a_declared_channel_is_not_flagged() {
    let path = std::env::temp_dir().join(format!("v1vid-chan-ok-{}.glsl", std::process::id()));
    std::fs::write(
        &path,
        "void mainImage(out vec4 o, vec2 F) { o = texture(iChannel1, F / iResolution.xy); }\n",
    )
    .unwrap();

    let scene = Scene {
        background: Background::Shader {
            source: path.to_string_lossy().into_owned(),
            channels: vec![
                v1vid_ui::stage::scene::ShaderChannel {
                    builtin: Some(v1vid_ui::stage::scene::ChannelBuiltin::Noise),
                    ..Default::default()
                },
                v1vid_ui::stage::scene::ShaderChannel {
                    source: Some(path.to_string_lossy().into_owned()),
                    ..Default::default()
                },
            ],
            buffers: Default::default(),
            common: None,
        },
        ..Scene::default()
    };

    assert!(v1vid_ui::stage::check_background(&scene, None).is_empty());
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn a_cover_channel_without_art_is_a_warning() {
    let path = std::env::temp_dir().join(format!("v1vid-cover-{}.glsl", std::process::id()));
    std::fs::write(
        &path,
        "void mainImage(out vec4 o, vec2 F) { o = texture(iChannel0, F / iResolution.xy); }\n",
    )
    .unwrap();

    let declared = Scene {
        background: Background::Shader {
            source: path.to_string_lossy().into_owned(),
            channels: vec![v1vid_ui::stage::scene::ShaderChannel {
                builtin: Some(v1vid_ui::stage::scene::ChannelBuiltin::Cover),
                ..Default::default()
            }],
            buffers: Default::default(),
            common: None,
        },
        ..Scene::default()
    };

    // No track has ever had a cover: the channel would bind the placeholder.
    let issues = v1vid_ui::stage::check_background(&declared, None);
    assert_eq!(issues.len(), 1, "{issues:?}");
    assert!(issues[0].message.contains("cover"), "{:?}", issues[0]);

    // With artwork available the same scene is fine.
    let cover = std::env::temp_dir().join("v1vid-cover-available.jpg");
    assert!(v1vid_ui::stage::check_background(&declared, Some(cover.as_path())).is_empty());

    // The implicit channel 0 is a cover too, so it gets the same treatment.
    let implicit = Scene {
        background: Background::Shader {
            source: path.to_string_lossy().into_owned(),
            channels: Vec::new(),
            buffers: Default::default(),
            common: None,
        },
        ..Scene::default()
    };
    let issues = v1vid_ui::stage::check_background(&implicit, None);
    assert_eq!(issues.len(), 1, "{issues:?}");
    assert!(issues[0].message.contains("cover"), "{:?}", issues[0]);

    std::fs::remove_file(&path).unwrap();
}
