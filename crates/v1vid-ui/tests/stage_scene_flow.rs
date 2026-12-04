//! The scene panel's path from an empty scene to a working multi-pass shader,
//! run through the same functions the panel calls.
//!
//! It lives in its own test binary and points `XDG_DATA_HOME` at a temporary
//! directory, so the data directory is isolated. `data_dir()` is read at call
//! time, which is what lets the relative paths the scene stores resolve inside
//! that directory. It is the only test in this binary, so the process-wide
//! environment change cannot race another test.

use std::path::Path;

use v1vid_ui::stage::scene::Scene;
use v1vid_ui::stage::scene_edit::{self, BackgroundKind, ChannelSource};

fn assert_compiles(scene_path: &Path, step: &str) {
    let scene = Scene::load(scene_path).unwrap();
    if let Err(error) = v1vid_ui::stage::compile_background(&scene) {
        panic!("{step}: the background does not compile: {error}");
    }
}

#[test]
fn an_empty_scene_becomes_a_multi_pass_shader_without_hand_editing() {
    let root = std::env::temp_dir().join(format!("v1vid-flow-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    // SAFETY: this binary has one test and no other thread reads the
    // environment before it runs.
    unsafe { std::env::set_var("XDG_DATA_HOME", &root) };

    let scene = scene_edit::create_scene("demo").unwrap();
    assert!(scene.exists(), "the scene file is created");

    // Choosing 着色器 in the panel: the source is the scene's own folder.
    let source = scene_edit::default_shader_source(&scene).unwrap();
    assert_eq!(source, "shaders/demo/image.glsl");
    scene_edit::set_background_kind(&scene, BackgroundKind::Shader, Some(&source)).unwrap();

    let image = Scene::resolve_path(Path::new(&source));
    let template = std::fs::read_to_string(&image).expect("the image pass is created");
    assert!(template.contains("mainImage"), "{template}");
    assert_compiles(&scene, "after switching to shader");

    // The workbench's 新增 pass: Common first, then a buffer.
    let data = v1vid_core::paths::data_dir();
    scene_edit::add_common(&scene, &data).unwrap();
    assert_compiles(&scene, "after adding Common");

    scene_edit::add_buffer(&scene, &data).unwrap();
    assert_compiles(&scene, "after adding Buffer A");

    // The image samples Buffer A through iChannel1.
    scene_edit::set_channel(&scene, None, 1, &ChannelSource::Buffer(0)).unwrap();
    assert_compiles(&scene, "after binding iChannel1 to Buffer A");

    let issues = v1vid_ui::stage::check_scene_file(&scene, None);
    assert!(issues.is_empty(), "the scene checks clean: {issues:?}");

    std::fs::remove_dir_all(&root).unwrap();
}
