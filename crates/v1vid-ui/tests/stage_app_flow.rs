//! The scene panel driven through the real message loop.
//!
//! `services/stage.rs` decides what a click does - create the shader file,
//! record the undo entry, refuse to delete the active scene - and none of that
//! was covered, because it needs an `App` and writes to the data directory.
//! This binary points `XDG_DATA_HOME` at a temporary directory (its only test,
//! so the process-wide change cannot race) and sends the same messages the
//! widgets send, asserting the files that come out.
//!
//! Assertions are on disk, not on `App` fields: the files are what the rest of
//! the program and the user see, and `ui.json` records the active scene.

use std::path::{Path, PathBuf};

use v1vid_ui::app::{App, BackgroundDraft, Message, StageMessage, StageNumberDraft};
use v1vid_ui::stage::scene::{Background, Scene};
use v1vid_ui::stage::scene_edit::{BackgroundKind, ElementKind, StageNumber};

fn data_dir() -> PathBuf {
    v1vid_core::paths::data_dir()
}

fn scene_file(name: &str) -> PathBuf {
    data_dir().join("scenes").join(name)
}

fn load(path: &Path) -> Scene {
    Scene::load(path).expect("the scene the panel wrote loads")
}

fn kind(path: &Path) -> BackgroundKind {
    BackgroundKind::of(&load(path).background)
}

fn send(app: &mut App, message: StageMessage) {
    // The returned task belongs to the iced runtime; a test drives none of it.
    let _ = app.update(Message::Stage(message));
}

/// The whole panel flow in one test, because the data directory is
/// process-wide.
#[test]
fn the_scene_panel_writes_files_like_a_click_would() {
    let root = std::env::temp_dir().join(format!("v1vid-app-flow-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    // SAFETY: this binary has one test and no other thread reads the
    // environment.
    unsafe { std::env::set_var("XDG_DATA_HOME", &root) };

    let mut app = App::default();

    // A name with a path separator is refused; nothing is created.
    send(&mut app, StageMessage::NewSceneName("a/b".into()));
    send(&mut app, StageMessage::SceneCreate);
    assert!(
        !root.join("v1vid").join("scenes").join("a").exists(),
        "a separator is refused"
    );

    // 新建: the file appears, the picker points at it, and it is a frost scene.
    send(&mut app, StageMessage::NewSceneName("demo".into()));
    send(&mut app, StageMessage::SceneCreate);
    let demo = scene_file("demo.json");
    assert!(demo.exists(), "the panel creates the scene file");
    let ui = std::fs::read_to_string(data_dir().join("ui.json")).expect("ui.json is written");
    assert!(
        ui.contains("scenes/demo.json"),
        "the active scene is saved: {ui}"
    );
    assert_eq!(kind(&demo), BackgroundKind::Frost);

    // A slider drag previews, and the release commits the value to the file.
    send(
        &mut app,
        StageMessage::BackgroundPreview(BackgroundDraft {
            dim: 0.7,
            zoom: 1.0,
            rgba: [0.0, 0.0, 0.0, 1.0],
        }),
    );
    send(&mut app, StageMessage::BackgroundCommit);
    match load(&demo).background {
        Background::Frost { dim } => assert!((dim - 0.7).abs() < 1e-6, "dim is {dim}"),
        other => panic!("the background changed kind: {other:?}"),
    }
    send(&mut app, StageMessage::Undo);
    match load(&demo).background {
        Background::Frost { dim } => assert!(dim < 0.7, "undo restores the old dim: {dim}"),
        other => panic!("the background changed kind: {other:?}"),
    }

    // 类型 → 着色器: the image pass is created and the scene compiles.
    send(
        &mut app,
        StageMessage::BackgroundKind(BackgroundKind::Shader),
    );
    let image = data_dir().join("shaders").join("demo").join("image.glsl");
    let template = std::fs::read_to_string(&image).expect("the image pass is created");
    assert!(template.contains("mainImage"), "{template}");
    assert_eq!(kind(&demo), BackgroundKind::Shader);
    assert!(
        v1vid_ui::stage::compile_background(&load(&demo))
            .expect("the new shader compiles")
            .is_some(),
        "switching to shader leaves a working background"
    );

    // 撤销: the background goes back and the template it created is removed.
    send(&mut app, StageMessage::Undo);
    assert_eq!(kind(&demo), BackgroundKind::Frost);
    assert!(!image.exists(), "undo removes the template it created");

    // 重做 puts both back.
    send(&mut app, StageMessage::Redo);
    assert_eq!(kind(&demo), BackgroundKind::Shader);
    assert!(image.exists());

    // A colour background is undoable on its own.
    send(
        &mut app,
        StageMessage::BackgroundKind(BackgroundKind::Color),
    );
    assert_eq!(kind(&demo), BackgroundKind::Color);
    send(&mut app, StageMessage::Undo);
    assert_eq!(kind(&demo), BackgroundKind::Shader);

    // The active scene cannot be deleted, even with the second press.
    send(&mut app, StageMessage::SceneDelete(demo.clone()));
    send(&mut app, StageMessage::SceneDelete(demo.clone()));
    assert!(demo.exists(), "the active scene stays");

    // Another scene can: the first press arms it, the second deletes the file.
    send(&mut app, StageMessage::NewSceneName("other".into()));
    send(&mut app, StageMessage::SceneCreate);
    let other = scene_file("other.json");
    assert!(other.exists());
    send(&mut app, StageMessage::SceneSelected(demo.clone()));
    send(&mut app, StageMessage::SceneDelete(other.clone()));
    assert!(other.exists(), "one press only arms the delete");
    send(&mut app, StageMessage::SceneDelete(other.clone()));
    assert!(!other.exists(), "the second press deletes the scene");

    // The stage still holds the scene that was selected, not the deleted one.
    let ui = std::fs::read_to_string(data_dir().join("ui.json")).unwrap();
    assert!(ui.contains("scenes/demo.json"), "{ui}");

    // A file edited underneath the panel is not overwritten: the edit waits for
    // a reload, which is the panel's guard against clobbering another editor.
    let foreign = Scene {
        line_advance: 140.0,
        ..Scene::default()
    };
    std::fs::write(&demo, serde_json::to_string_pretty(&foreign).unwrap()).unwrap();
    send(
        &mut app,
        StageMessage::BackgroundKind(BackgroundKind::Color),
    );
    assert_eq!(load(&demo).line_advance, 140.0, "the external edit is kept");
    assert_eq!(kind(&demo), BackgroundKind::Frost, "the edit was refused");

    send(&mut app, StageMessage::SceneReload);
    send(
        &mut app,
        StageMessage::BackgroundKind(BackgroundKind::Color),
    );
    assert_eq!(
        kind(&demo),
        BackgroundKind::Color,
        "after a reload it applies"
    );

    // Adding an element goes through the same undo stack as the background.
    let before = load(&demo).layers[0].elements.len();
    send(
        &mut app,
        StageMessage::ElementAdd {
            layer: 0,
            kind: ElementKind::Text,
        },
    );
    assert_eq!(load(&demo).layers[0].elements.len(), before + 1);
    send(&mut app, StageMessage::Undo);
    assert_eq!(load(&demo).layers[0].elements.len(), before);

    // A numeric field commits on Enter, and the commit is undoable.
    send(
        &mut app,
        StageMessage::NumberInput(StageNumberDraft {
            number: StageNumber::LineAdvance,
            text: "160".into(),
        }),
    );
    send(
        &mut app,
        StageMessage::NumberCommit(StageNumber::LineAdvance),
    );
    assert!((load(&demo).line_advance - 160.0).abs() < 1e-6);
    send(&mut app, StageMessage::Undo);
    assert!(
        (load(&demo).line_advance - 140.0).abs() < 1e-6,
        "undo restores the value from before the commit"
    );

    // Removing an element is the two-press delete, like the scene rows.
    send(
        &mut app,
        StageMessage::ElementAdd {
            layer: 0,
            kind: ElementKind::Text,
        },
    );
    let with_element = load(&demo).layers[0].elements.len();
    send(
        &mut app,
        StageMessage::ElementDelete {
            layer: 0,
            element: 0,
        },
    );
    assert_eq!(
        load(&demo).layers[0].elements.len(),
        with_element,
        "one press only arms the delete"
    );
    send(
        &mut app,
        StageMessage::ElementDelete {
            layer: 0,
            element: 0,
        },
    );
    assert_eq!(load(&demo).layers[0].elements.len(), with_element - 1);
    send(&mut app, StageMessage::Undo);
    assert_eq!(load(&demo).layers[0].elements.len(), with_element);

    // An image element goes in from its draft path, and back out with undo.
    let current = load(&demo).layers[0].elements.len();
    send(
        &mut app,
        StageMessage::ImageDraft {
            layer: 0,
            text: "missing.png".into(),
        },
    );
    send(&mut app, StageMessage::ImageAdd { layer: 0 });
    assert_eq!(load(&demo).layers[0].elements.len(), current + 1);
    send(&mut app, StageMessage::Undo);
    assert_eq!(load(&demo).layers[0].elements.len(), current);

    // A scene that does not parse does not replace what the stage is drawing.
    let broken = scene_file("broken.json");
    std::fs::write(&broken, r#"{"version":1,"background":{"kind":"nope"}}"#).unwrap();
    send(&mut app, StageMessage::SceneSelected(broken));
    let ui = std::fs::read_to_string(data_dir().join("ui.json")).unwrap();
    assert!(
        ui.contains("scenes/demo.json"),
        "a broken scene is refused, not applied: {ui}"
    );

    std::fs::remove_dir_all(&root).unwrap();
}
