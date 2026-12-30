use super::*;
use crate::stage::scene::{
    Background, ChannelBuiltin, ColorSpec, Element, Horizontal, Motion, Vertical,
};
use serde_json::Value;

fn temp_dir(name: &str) -> PathBuf {
    let directory =
        std::env::temp_dir().join(format!("v1vid-scene-edit-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    directory
}

const SCENE: &str = r#"{
  "background": {
"kind": "shader",
"source": "shaders/image.glsl",
"channels": [{ "builtin": "buffer_b" }],
"buffers": {
  "a": { "source": "shaders/a.glsl", "channels": [{ "builtin": "buffer_b" }] },
  "b": { "source": "shaders/b.glsl", "channels": [{ "builtin": "noise" }] },
  "c": null,
  "d": null
}
  }
}"#;

#[test]
fn removing_a_buffer_clears_the_channels_that_sampled_it() {
    let directory = temp_dir("remove");
    let path = directory.join("scene.json");
    std::fs::write(&path, SCENE).unwrap();

    remove_buffer(&path, 1).unwrap();

    let document: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let background = &document["background"];
    assert!(background["buffers"]["b"].is_null());
    assert!(background["channels"][0]["builtin"].is_null());
    // Buffer A's channel on buffer B is cleared; its other channels stay.
    assert!(background["buffers"]["a"]["channels"][0]["builtin"].is_null());
    assert_eq!(background["buffers"]["a"]["source"], "shaders/a.glsl");

    let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(scene.validate().is_ok());
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn setting_channel_one_keeps_the_implicit_cover_on_channel_zero() {
    let directory = temp_dir("channel-implicit");
    let path = directory.join("scene.json");
    std::fs::write(
        &path,
        r#"{"background":{"kind":"shader","source":"shaders/image.glsl"}}"#,
    )
    .unwrap();

    set_channel(&path, None, 1, &ChannelSource::Noise).unwrap();

    let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let Background::Shader { channels, .. } = scene.background else {
        panic!("the scene is a shader");
    };
    assert_eq!(channels[0].builtin, Some(ChannelBuiltin::Cover));
    assert_eq!(channels[1].builtin, Some(ChannelBuiltin::Noise));
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn a_bare_buffer_path_gains_channels_when_bound() {
    let directory = temp_dir("channel-buffer");
    let path = directory.join("scene.json");
    std::fs::write(
        &path,
        r#"{"background":{"kind":"shader","source":"shaders/image.glsl",
            "channels":[{"builtin":"buffer_a"}],
            "buffers":{"a":"shaders/a.glsl"}}}"#,
    )
    .unwrap();

    set_channel(&path, Some(0), 0, &ChannelSource::Noise).unwrap();

    let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let Background::Shader { buffers, .. } = scene.background else {
        panic!("the scene is a shader");
    };
    let pass = buffers.a.expect("buffer A stays defined").pass();
    assert_eq!(pass.source, "shaders/a.glsl");
    assert_eq!(pass.channels[0].builtin, Some(ChannelBuiltin::Noise));
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn a_file_channel_is_not_written_from_the_picker() {
    let directory = temp_dir("channel-file");
    let path = directory.join("scene.json");
    std::fs::write(&path, SCENE).unwrap();

    let result = set_channel(&path, None, 0, &ChannelSource::File("x.png".into()));

    assert!(result.is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), SCENE);
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn adding_a_buffer_writes_a_template_into_the_scene_workspace() {
    let directory = temp_dir("add");
    let data = directory.join("data");
    std::fs::create_dir_all(data.join("scenes")).unwrap();
    let scene = data.join("scenes").join("night.json");
    std::fs::write(
        &scene,
        r#"{"background":{"kind":"shader","source":"shaders/image.glsl"}}"#,
    )
    .unwrap();

    assert_eq!(add_buffer(&scene, &data).unwrap().0, 0);
    assert_eq!(add_buffer(&scene, &data).unwrap().0, 1);

    let template =
        std::fs::read_to_string(data.join("shaders").join("night").join("buffer_a.glsl")).unwrap();
    assert_eq!(template, BUFFER_TEMPLATE);
    let loaded: Scene = serde_json::from_str(&std::fs::read_to_string(&scene).unwrap()).unwrap();
    let Background::Shader { buffers, .. } = loaded.background else {
        panic!("the scene is a shader");
    };
    assert_eq!(
        buffers.a.expect("buffer A is defined").source(),
        "shaders/night/buffer_a.glsl"
    );
    assert_eq!(
        buffers.b.expect("buffer B is defined").source(),
        "shaders/night/buffer_b.glsl"
    );
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn adding_common_sets_the_key_once() {
    let directory = temp_dir("add-common");
    let data = directory.join("data");
    std::fs::create_dir_all(data.join("scenes")).unwrap();
    let scene = data.join("scenes").join("night.json");
    std::fs::write(
        &scene,
        r#"{"background":{"kind":"shader","source":"shaders/image.glsl"}}"#,
    )
    .unwrap();

    add_common(&scene, &data).unwrap();
    assert!(add_common(&scene, &data).is_err());

    assert_eq!(
        std::fs::read_to_string(data.join("shaders").join("night").join("common.glsl")).unwrap(),
        COMMON_TEMPLATE
    );
    let loaded: Scene = serde_json::from_str(&std::fs::read_to_string(&scene).unwrap()).unwrap();
    let Background::Shader { common, .. } = loaded.background else {
        panic!("the scene is a shader");
    };
    assert_eq!(common.as_deref(), Some("shaders/night/common.glsl"));
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn removing_common_clears_the_key() {
    let directory = temp_dir("remove-common");
    let path = directory.join("scene.json");
    std::fs::write(
        &path,
        r#"{"background":{"kind":"shader","source":"shaders/image.glsl","common":"shaders/c.glsl"}}"#,
    )
    .unwrap();

    remove_common(&path).unwrap();

    let loaded: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let Background::Shader { common, .. } = loaded.background else {
        panic!("the scene is a shader");
    };
    assert_eq!(common, None);
    assert!(remove_common(&path).is_err());
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn a_shader_used_as_common_by_another_scene_is_reported() {
    let directory = temp_dir("common-users");
    let shared = directory.join("shaders").join("shared.glsl");
    let user = directory.join("user.json");
    std::fs::write(
        &user,
        format!(
            r#"{{"background":{{"kind":"shader","source":"shaders/image.glsl","common":"{}"}}}}"#,
            shared.to_string_lossy()
        ),
    )
    .unwrap();

    assert_eq!(
        shader_user(&shared, std::slice::from_ref(&user)).unwrap(),
        Some(user)
    );
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn adding_never_overwrites_an_existing_file() {
    let directory = temp_dir("add-existing");
    let data = directory.join("data");
    std::fs::create_dir_all(data.join("scenes")).unwrap();
    std::fs::create_dir_all(data.join("shaders").join("night")).unwrap();
    std::fs::write(
        data.join("shaders").join("night").join("buffer_a.glsl"),
        "keep me",
    )
    .unwrap();
    let scene = data.join("scenes").join("night.json");
    let before = r#"{"background":{"kind":"shader","source":"shaders/image.glsl"}}"#;
    std::fs::write(&scene, before).unwrap();

    assert!(add_buffer(&scene, &data).is_err());
    assert_eq!(
        std::fs::read_to_string(data.join("shaders").join("night").join("buffer_a.glsl")).unwrap(),
        "keep me"
    );
    assert_eq!(std::fs::read_to_string(&scene).unwrap(), before);
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn adding_stops_when_every_buffer_is_defined() {
    let directory = temp_dir("add-full");
    let data = directory.join("data");
    std::fs::create_dir_all(data.join("scenes")).unwrap();
    let scene = data.join("scenes").join("full.json");
    std::fs::write(
        &scene,
        r#"{"background":{"kind":"shader","source":"shaders/image.glsl",
            "buffers":{"a":"a.glsl","b":"b.glsl","c":"c.glsl","d":"d.glsl"}}}"#,
    )
    .unwrap();

    assert!(add_buffer(&scene, &data).is_err());
    assert!(!data.join("shaders").exists());
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn removing_an_absent_buffer_writes_nothing() {
    let directory = temp_dir("absent");
    let path = directory.join("scene.json");
    std::fs::write(&path, SCENE).unwrap();

    assert!(remove_buffer(&path, 2).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), SCENE);
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn a_shader_used_by_another_scene_is_reported() {
    let directory = temp_dir("users");
    let shader = directory.join("shaders").join("shared.glsl");
    let user = directory.join("user.json");
    let other = directory.join("other.json");
    let shared = SCENE.replace("shaders/a.glsl", &shader.to_string_lossy());
    std::fs::write(&user, &shared).unwrap();
    std::fs::write(&other, SCENE).unwrap();

    assert_eq!(
        shader_user(&shader, std::slice::from_ref(&other)).unwrap(),
        None
    );
    assert_eq!(
        shader_user(&shader, &[other, user.clone()]).unwrap(),
        Some(user)
    );
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn an_unreadable_scene_blocks_the_shader_delete() {
    let directory = temp_dir("broken");
    let broken = directory.join("broken.json");
    std::fs::write(&broken, "{ not json").unwrap();

    let result = shader_user(&directory.join("shaders").join("x.glsl"), &[broken]);

    assert!(result.is_err());
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn a_new_scene_is_a_loadable_default() {
    let directory = temp_dir("create");
    let path = create_scene_in(&directory, " Night Sky.json ").unwrap();

    assert_eq!(path.file_name().unwrap(), "Night Sky.json");
    let scene = Scene::load(&path).unwrap();
    assert_eq!(scene, Scene::default());
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn a_separator_or_an_existing_name_is_refused() {
    let directory = temp_dir("create-refused");
    std::fs::write(directory.join("taken.json"), "{}").unwrap();

    assert!(create_scene_in(&directory, "../escape").is_err());
    assert!(create_scene_in(&directory, "a/b").is_err());
    assert!(create_scene_in(&directory, "  ").is_err());
    assert!(create_scene_in(&directory, "taken").is_err());
    assert_eq!(
        std::fs::read_to_string(directory.join("taken.json")).unwrap(),
        "{}"
    );
    std::fs::remove_dir_all(&directory).unwrap();
}

const OVERLAY: &str = r#"{
  "layers": [
    {
      "parallax": 0.35,
      "elements": [
        { "kind": "effect", "color": "muted", "radius": 200.0 },
        { "kind": "text", "font": { "color": "text", "size": 40.0 } }
      ]
    }
  ]
}"#;

#[test]
fn dropdown_edits_touch_only_their_field() {
    let directory = temp_dir("overlay-edit");
    let path = directory.join("scene.json");
    std::fs::write(&path, OVERLAY).unwrap();

    edit_element(&path, 0, 0, &ElementEdit::Color(ColorSpec::Accent)).unwrap();
    edit_element(&path, 0, 0, &ElementEdit::Horizontal(Horizontal::Right)).unwrap();
    edit_element(&path, 0, 0, &ElementEdit::Vertical(Vertical::Bottom)).unwrap();
    edit_element(&path, 0, 1, &ElementEdit::Color(ColorSpec::Muted)).unwrap();

    let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let Element::Effect(effect) = &scene.layers[0].elements[0] else {
        panic!("the first element is an effect");
    };
    assert_eq!(effect.color, ColorSpec::Accent);
    assert_eq!(effect.anchor.h, Horizontal::Right);
    assert_eq!(effect.anchor.v, Vertical::Bottom);
    // A numeric field the picker does not own is untouched.
    assert_eq!(effect.radius, 200.0);

    let Element::Text(text) = &scene.layers[0].elements[1] else {
        panic!("the second element is text");
    };
    assert_eq!(text.font.color, ColorSpec::Muted);
    assert_eq!(text.font.size, 40.0);
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn parallax_and_element_removal_are_file_edits() {
    let directory = temp_dir("overlay-layer");
    let path = directory.join("scene.json");
    std::fs::write(&path, OVERLAY).unwrap();

    set_parallax(&path, 0, 1.0).unwrap();
    remove_element(&path, 0, 0).unwrap();

    let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(scene.layers[0].parallax, 1.0);
    assert_eq!(scene.layers[0].elements.len(), 1);
    assert!(matches!(scene.layers[0].elements[0], Element::Text(_)));
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn editing_the_first_layer_freezes_the_old_background_parallax() {
    let directory = temp_dir("background-migration");
    let path = directory.join("scene.json");
    std::fs::write(&path, r#"{"layers":[{"parallax":0.12}]}"#).unwrap();

    set_parallax(&path, 0, 1.0).unwrap();

    let text = std::fs::read_to_string(&path).unwrap();
    let scene: Scene = serde_json::from_str(&text).unwrap();
    assert_eq!(scene.layers[0].parallax, 1.0);
    assert!((scene.background_parallax - 0.12).abs() < 1e-6, "{text}");
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn the_background_parallax_is_a_top_level_edit() {
    let directory = temp_dir("background-parallax");
    let path = directory.join("scene.json");
    std::fs::write(&path, OVERLAY).unwrap();

    set_background_parallax(&path, 0.35).unwrap();

    let text = std::fs::read_to_string(&path).unwrap();
    let scene: Scene = serde_json::from_str(&text).unwrap();
    assert!((scene.background_parallax - 0.35).abs() < 1e-6);
    assert!(text.contains("\"background_parallax\": 0.35"), "{text}");
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn a_parallax_edit_keeps_the_short_decimal_form() {
    let directory = temp_dir("parallax-number");
    let path = directory.join("scene.json");
    std::fs::write(&path, OVERLAY).unwrap();

    set_parallax(&path, 0, 0.12).unwrap();

    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("\"parallax\": 0.12"), "{text}");
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn elements_and_layers_are_added_with_their_defaults() {
    let directory = temp_dir("add-elements");
    let path = directory.join("scene.json");
    std::fs::write(&path, r#"{"layers":[{"parallax":0.35,"elements":[]}]}"#).unwrap();

    add_element(&path, 0, ElementKind::Text, None).unwrap();
    add_element(&path, 0, ElementKind::Tokens, None).unwrap();
    add_element(&path, 0, ElementKind::Effect, None).unwrap();
    add_element(&path, 0, ElementKind::Image, Some("scenes/x.png")).unwrap();
    assert_eq!(add_layer(&path).unwrap(), 1);

    let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(scene.layers.len(), 2);
    assert_eq!(scene.layers[1].parallax, 0.0);
    let elements = &scene.layers[0].elements;
    assert_eq!(elements.len(), 4);
    assert!(matches!(elements[0], Element::Text(_)));
    assert!(matches!(elements[1], Element::Tokens(_)));
    assert!(matches!(elements[2], Element::Effect(_)));
    let Element::Image(image) = &elements[3] else {
        panic!("the fourth element is an image");
    };
    assert_eq!(image.source, "scenes/x.png");

    let before = std::fs::read_to_string(&path).unwrap();
    assert!(add_element(&path, 1, ElementKind::Image, Some("  ")).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn numeric_edits_write_and_sanitize_the_selected_field() {
    let directory = temp_dir("numeric-edits");
    let path = directory.join("scene.json");
    std::fs::write(
        &path,
        r#"{
            "line_advance": 120.0,
            "layers": [{
                "parallax": 1.0,
                "elements": [
                    { "kind": "text", "bind": "line" },
                    { "kind": "image", "source": "scenes/x.png", "opacity": 1.0 },
                    { "kind": "effect", "radius": 220.0, "opacity": 0.8 }
                ]
            }]
        }"#,
    )
    .unwrap();

    set_number(&path, StageNumber::LineAdvance, 9999.0).unwrap();
    set_number(
        &path,
        StageNumber::Offset {
            layer: 0,
            element: 0,
            axis: OffsetAxis::X,
        },
        -30.0,
    )
    .unwrap();
    set_number(
        &path,
        StageNumber::FontSize {
            layer: 0,
            element: 0,
        },
        999.0,
    )
    .unwrap();
    set_number(
        &path,
        StageNumber::Opacity {
            layer: 0,
            element: 1,
        },
        2.0,
    )
    .unwrap();
    set_number(
        &path,
        StageNumber::Radius {
            layer: 0,
            element: 2,
        },
        1.0,
    )
    .unwrap();

    let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(scene.line_advance, 400.0);
    let Element::Text(text) = &scene.layers[0].elements[0] else {
        panic!("the first element is text");
    };
    assert_eq!(text.anchor.dx, -30.0);
    assert_eq!(text.font.size, 200.0);
    let Element::Image(image) = &scene.layers[0].elements[1] else {
        panic!("the second element is an image");
    };
    assert_eq!(image.opacity, 1.0);
    let Element::Effect(effect) = &scene.layers[0].elements[2] else {
        panic!("the third element is an effect");
    };
    assert_eq!(effect.radius, 8.0);
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn layers_and_elements_can_be_reordered() {
    let directory = temp_dir("reorder");
    let path = directory.join("scene.json");
    std::fs::write(
        &path,
        r#"{"layers":[
            {"parallax":0.35,"elements":[
                {"kind":"text","bind":"line"},
                {"kind":"effect"}
            ]},
            {"parallax":0.0,"elements":[]}
        ]}"#,
    )
    .unwrap();

    move_element(&path, 0, 0, 1).unwrap();
    let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(matches!(scene.layers[0].elements[0], Element::Effect(_)));
    assert!(matches!(scene.layers[0].elements[1], Element::Text(_)));

    move_layer(&path, 0, 1).unwrap();
    let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(scene.layers[0].elements.is_empty());
    assert_eq!(scene.layers[1].elements.len(), 2);

    let before = std::fs::read_to_string(&path).unwrap();
    assert!(move_layer(&path, 0, 9).is_err());
    assert!(move_element(&path, 0, 0, 9).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn the_wrap_toggle_only_applies_to_tokens() {
    let directory = temp_dir("wrap");
    let path = directory.join("scene.json");
    std::fs::write(
        &path,
        r#"{"layers":[{"elements":[
            {"kind":"tokens"},
            {"kind":"text","bind":"line"}
        ]}]}"#,
    )
    .unwrap();

    edit_element(&path, 0, 0, &ElementEdit::Wrap(false)).unwrap();
    let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let Element::Tokens(tokens) = &scene.layers[0].elements[0] else {
        panic!("the first element is tokens");
    };
    assert!(!tokens.layout.wrap);
    assert!(edit_element(&path, 0, 1, &ElementEdit::Wrap(false)).is_err());
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn the_remaining_numeric_fields_are_written() {
    let directory = temp_dir("numeric-rest");
    let path = directory.join("scene.json");
    std::fs::write(
        &path,
        r#"{
            "background_parallax": 0.15,
            "layers": [{
                "parallax": 0.35,
                "elements": [
                    {
                        "kind": "text",
                        "bind": "line",
                        "font": { "weight": 500 },
                        "enter": { "kind": "spring", "stiffness": 160,
                                   "damping": 24, "mass": 1,
                                   "from": { "dy": 18, "opacity": 0 } },
                        "exit": { "kind": "tween", "ms": 240,
                                  "to": { "dy": 0, "opacity": 1 } }
                    },
                    {
                        "kind": "tokens",
                        "layout": { "space": 0.28, "max_width": 0.78 },
                        "style": { "past": 1, "active": 1, "future": 0.35 },
                        "rise": { "kind": "spring", "stiffness": 420,
                                  "damping": 26, "mass": 1,
                                  "from": { "dy": 6, "opacity": 1 } }
                    },
                    { "kind": "effect" }
                ]
            }]
        }"#,
    )
    .unwrap();

    let set = |number, value| set_number(&path, number, value).unwrap();
    set(StageNumber::BackgroundParallax, 0.4);
    set(StageNumber::LayerParallax { layer: 0 }, 0.55);
    set(
        StageNumber::FontWeight {
            layer: 0,
            element: 0,
        },
        700.0,
    );
    set(
        StageNumber::FontWeight {
            layer: 0,
            element: 1,
        },
        600.0,
    );
    set(
        StageNumber::TokenSpace {
            layer: 0,
            element: 1,
        },
        0.3,
    );
    set(
        StageNumber::TokenMaxWidth {
            layer: 0,
            element: 1,
        },
        0.9,
    );
    for (number, value) in [
        (
            StageNumber::TokenPast {
                layer: 0,
                element: 1,
            },
            0.9,
        ),
        (
            StageNumber::TokenActive {
                layer: 0,
                element: 1,
            },
            0.8,
        ),
        (
            StageNumber::TokenFuture {
                layer: 0,
                element: 1,
            },
            0.2,
        ),
    ] {
        set(number, value);
    }
    set(
        StageNumber::EffectTicks {
            layer: 0,
            element: 2,
        },
        12.0,
    );
    set(
        StageNumber::EffectSpin {
            layer: 0,
            element: 2,
        },
        0.5,
    );
    set(
        StageNumber::Motion {
            layer: 0,
            element: 0,
            slot: MotionSlot::Enter,
            field: MotionField::Stiffness,
        },
        300.0,
    );
    set(
        StageNumber::Motion {
            layer: 0,
            element: 0,
            slot: MotionSlot::Exit,
            field: MotionField::Ms,
        },
        500.0,
    );
    set(
        StageNumber::Motion {
            layer: 0,
            element: 1,
            slot: MotionSlot::Rise,
            field: MotionField::Damping,
        },
        30.0,
    );

    let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(scene.background_parallax, 0.4);
    assert_eq!(scene.layers[0].parallax, 0.55);
    let Element::Text(text) = &scene.layers[0].elements[0] else {
        panic!("text first");
    };
    assert_eq!(text.font.weight, 700);
    let Motion::Spring {
        stiffness, from, ..
    } = &text.enter
    else {
        panic!("text enters with a spring");
    };
    assert_eq!(*stiffness, 300.0);
    assert_eq!(from.dy, 18.0);
    let Motion::Tween { ms, .. } = &text.exit else {
        panic!("text exits with a tween");
    };
    assert_eq!(*ms, 500);
    let Element::Tokens(tokens) = &scene.layers[0].elements[1] else {
        panic!("tokens second");
    };
    assert_eq!(tokens.font.weight, 600);
    assert_eq!(tokens.layout.space, 0.3);
    assert_eq!(tokens.layout.max_width, 0.9);
    assert_eq!(tokens.style.past, 0.9);
    assert_eq!(tokens.style.active, 0.8);
    assert_eq!(tokens.style.future, 0.2);
    let Motion::Spring { damping, .. } = &tokens.rise else {
        panic!("tokens rise with a spring");
    };
    assert_eq!(*damping, 30.0);
    let Element::Effect(effect) = &scene.layers[0].elements[2] else {
        panic!("effect third");
    };
    assert_eq!(effect.ticks, 12);
    assert_eq!(effect.spin, 0.5);
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn the_background_kind_can_be_switched() {
    let directory = temp_dir("background-kind");
    let path = directory.join("scene.json");
    std::fs::write(
        &path,
        r#"{"background":{"kind":"cover","dim":0.6,"zoom":1.4},"layers":[]}"#,
    )
    .unwrap();

    set_background_kind(&path, BackgroundKind::Frost, None).unwrap();
    let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(scene.background, Background::Frost { dim: 0.6 });

    set_background_kind(&path, BackgroundKind::Cover, None).unwrap();
    let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(
        scene.background,
        Background::Cover {
            dim: 0.6,
            zoom: 1.0
        }
    );

    set_background_kind(&path, BackgroundKind::Color, None).unwrap();
    let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(
        scene.background,
        Background::Color {
            rgba: [0.0, 0.0, 0.0, 1.0]
        }
    );

    let before = std::fs::read_to_string(&path).unwrap();
    assert!(set_background_kind(&path, BackgroundKind::Shader, Some("  ")).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);

    let shader_file = directory.join("shaders").join("a.glsl");
    let shader_source = shader_file.display().to_string();
    set_background_kind(&path, BackgroundKind::Shader, Some(&shader_source)).unwrap();
    assert_eq!(
        std::fs::read_to_string(&shader_file).unwrap(),
        IMAGE_TEMPLATE,
        "a missing shader file is created from the template"
    );
    let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let Background::Shader {
        source,
        channels,
        common,
        ..
    } = scene.background
    else {
        panic!("the background is a shader");
    };
    assert_eq!(source, shader_source);
    assert!(channels.is_empty());
    assert!(common.is_none());

    // Frost and back again: the saved shader is reused, not reset.
    set_background_kind(&path, BackgroundKind::Frost, None).unwrap();
    std::fs::write(&shader_file, "// kept\n").unwrap();
    set_background_kind(&path, BackgroundKind::Shader, Some(&shader_source)).unwrap();
    assert_eq!(std::fs::read_to_string(&shader_file).unwrap(), "// kept\n");
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn background_kinds_are_labelled() {
    assert_eq!(
        BackgroundKind::of(&Background::Frost { dim: 0.4 }).to_string(),
        "模糊封面"
    );
    assert_eq!(
        BackgroundKind::of(&Background::Cover {
            dim: 0.4,
            zoom: 1.0
        })
        .to_string(),
        "封面"
    );
    assert_eq!(
        BackgroundKind::of(&Background::Color { rgba: [0.0; 4] }).to_string(),
        "纯色"
    );
    assert_eq!(
        BackgroundKind::of(&Background::Shader {
            source: "x.glsl".into(),
            channels: Vec::new(),
            buffers: Default::default(),
            common: None,
        })
        .to_string(),
        "着色器"
    );
}

#[test]
fn background_parameters_are_written_through_the_typed_scene() {
    let directory = temp_dir("background-params");
    let path = directory.join("scene.json");
    std::fs::write(
        &path,
        r#"{"background":{"kind":"frost","dim":0.3},"layers":[]}"#,
    )
    .unwrap();

    set_background_dim(&path, 0.7).unwrap();
    let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(scene.background.dim(), 0.7);

    std::fs::write(
        &path,
        r#"{"background":{"kind":"cover","dim":0.2,"zoom":1.5},"layers":[]}"#,
    )
    .unwrap();
    set_background_cover(&path, 0.6, 2.0).unwrap();
    let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let Background::Cover { dim, zoom } = scene.background else {
        panic!("the background is a cover");
    };
    assert_eq!(dim, 0.6);
    assert_eq!(zoom, 2.0);

    std::fs::write(
        &path,
        r#"{"background":{"kind":"color","rgba":[0,0,0,1]},"layers":[]}"#,
    )
    .unwrap();
    set_background_color(&path, [0.2, 0.4, 0.6, 0.8]).unwrap();
    let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let Background::Color { rgba } = scene.background else {
        panic!("the background is a colour");
    };
    assert_eq!(rgba, [0.2, 0.4, 0.6, 0.8]);

    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn an_invalid_scene_is_not_rewritten() {
    let directory = temp_dir("invalid-rewrite");
    let path = directory.join("scene.json");
    let broken = r#"{"layers":[{"elements":[{"kind":"text","bind":"line_progress"}]}]}"#;
    std::fs::write(&path, broken).unwrap();

    assert!(set_background_parallax(&path, 0.5).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn an_edit_writes_sanitized_values() {
    let directory = temp_dir("sanitized-write");
    let path = directory.join("scene.json");
    std::fs::write(&path, r#"{"line_advance":9000,"layers":[]}"#).unwrap();

    set_background_parallax(&path, 0.5).unwrap();

    let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(scene.line_advance, 400.0);
    assert!((scene.background_parallax - 0.5).abs() < 1e-6);
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn the_parallax_labels_explain_the_ends() {
    assert_eq!(Parallax(0.0).to_string(), "0.00× 静止");
    assert_eq!(Parallax(1.0).to_string(), "1.00× 同速");
    assert_eq!(Parallax(-0.5).to_string(), "-0.50× 反向");
    assert_eq!(Parallax(0.35).to_string(), "0.35×");
}

#[test]
fn the_parallax_options_keep_an_unlisted_value() {
    let options = parallax_options(0.42);

    assert!(
        options
            .iter()
            .any(|option| (option.0 - 0.35).abs() < f32::EPSILON)
    );
    assert!(
        options
            .iter()
            .any(|option| (option.0 - 0.42).abs() < f32::EPSILON)
    );
}

#[test]
fn the_picker_lists_json_files_sorted() {
    let directory = temp_dir("picker");
    for name in ["night.json", "Aurora.JSON", "notes.txt", "broken.json"] {
        std::fs::write(directory.join(name), "{}").unwrap();
    }
    std::fs::create_dir_all(directory.join("nested.json")).unwrap();

    let names: Vec<String> = scene_files_in(&directory)
        .iter()
        .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();

    assert_eq!(names, ["Aurora.JSON", "broken.json", "night.json"]);
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn a_missing_directory_is_an_empty_list() {
    let missing = std::env::temp_dir().join("v1vid-no-such-scenes");
    assert!(scene_files_in(&missing).is_empty());
}
