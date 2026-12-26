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
    let error =
        compile("#version 300 es\nvoid mainImage(out vec4 o, vec2 F) {\n    o = vec4(nope);\n}\n")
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
    let error =
        compile("void mainImage(out vec4 o, vec2 F) { o = vec4(interpolateAtCentroid(0.5)); }\n")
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
    let read = |offset: usize| f32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());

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
    let static_wgsl =
        compile("void mainImage(out vec4 o, vec2 F) { o = vec4(F / iResolution.xy, 0.0, 1.0); }")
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

    let level_wgsl = compile("void mainImage(out vec4 o, vec2 F) { o = vec4(iLevel); }").unwrap();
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
        compile("void mainImage(out vec4 o, vec2 F) { o = vec4(1.0, 0.0, 0.0, 1.0); }").unwrap();
    let clock_buffer = compile("void mainImage(out vec4 o, vec2 F) { o = vec4(iTime); }").unwrap();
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
    let feedback_shader = BackgroundShader::new(
        compile(
            "void mainImage(out vec4 o, vec2 F) { o = texture(iChannel0, F / iResolution.xy); }",
        )
        .unwrap(),
    )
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
    .with_pass_channels(feedback_image, [Some(feedback_channels), None, None, None]);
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
