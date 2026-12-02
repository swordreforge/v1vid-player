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
use v1vid_ui::stage::render::{BackdropProgram, StageProgram, backdrop_paint};
use v1vid_ui::stage::scene::{Background, Scene};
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
    timeline: &'a Timeline,
    position_ms: i64,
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

    let lyrics = canvas(StageProgram {
        line,
        cursor,
        scene,
        font: iced::Font::DEFAULT,
        accent: ACCENT,
        muted: Color::from_rgb(0.8, 0.8, 0.8),
        scale: 1.0,
        camera: 0.0,
        line_motion: Property::REST,
        token_lift: 0.0,
        notice: None,
    })
    .width(Length::Fill)
    .height(Length::Fill);

    iced::widget::stack([backdrop.into(), lyrics.into()])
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
    let mut ui = simulator(stage_element(scene, timeline, position_ms));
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
