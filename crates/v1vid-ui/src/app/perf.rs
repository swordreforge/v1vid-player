//! Headless wall performance harness.
//!
//! `iced_test` runs the real `App` against a headless renderer, so a hover
//! sweep measures the same update → view → layout → draw path as the window
//! without a compositor. It is ignored by default: it is a measurement, not a
//! correctness gate.
//!
//! Run it with:
//!
//! ```text
//! cargo test -p v1vid-ui --release wall_hover_frame -- --ignored --nocapture
//! ```

use std::sync::Arc;
use std::time::Instant;

use iced::widget::image::Handle;
use iced::{Element, Point, Subscription, Task, Theme};
use iced_test::instruction::{Interaction, Mouse, Target};

use v1vid_core::api::LibrarySnapshot;
use v1vid_core::model::Track;

use crate::app::{App, Message, View, WallArt};
use crate::library::{WallEffect, WallFacet, wall_groups};

const ALBUMS: usize = 320;
const TRACKS_PER_ALBUM: usize = 8;
const WIDTH: f32 = 1920.0;
const HEIGHT: f32 = 1080.0;

/// The real application, booted into the album wall with a synthetic library.
struct WallProgram {
    tracks: Vec<Track>,
    view: View,
    watermark: bool,
}

impl iced_test::program::Program for WallProgram {
    type State = App;
    type Message = Message;
    type Theme = Theme;
    type Renderer = iced::Renderer;
    type Executor = iced::executor::Default;

    fn name() -> &'static str {
        "v1vid_wall_perf"
    }

    fn settings(&self) -> iced::Settings {
        iced::Settings::default()
    }

    fn window(&self) -> Option<iced::window::Settings> {
        None
    }

    fn boot(&self) -> (App, Task<Message>) {
        let mut app = App::default();
        app.tracks = Arc::new(LibrarySnapshot::from_tracks(self.tracks.clone()));
        app.wall_groups = wall_groups(&app.tracks, WallFacet::Album);
        app.wall_facet = WallFacet::Album;
        app.wall_effect = WallEffect::Off;
        app.view = self.view;
        app.loaded = true;
        app.wall_album = None;
        app.search_open = false;
        app.bar_hover = None;
        app.wall_hover = None;
        app.wall_size = [WIDTH, HEIGHT];
        app.window_width = WIDTH;
        app.refresh_wall_view();
        app.status = format!("{} tracks", app.tracks.len());
        app.window_mode = crate::app::WindowMode::Window;

        if self.watermark {
            app.watermark = crate::watermark::WatermarkConfig {
                enabled: true,
                text: "v1vid; local; since 2024".to_string(),
                group: true,
                size: 64.0,
                opacity: 0.16,
                ..Default::default()
            };
            app.watermark_draft = app.watermark.clone();
            app.watermark_font = crate::typography::font(None);
            app.watermark_cache.clear();
        }

        // Real textures, all from one file: image upload is part of the frame
        // cost, but decoding the same file once is shared by the renderer.
        let cover = Handle::from_path(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/icon/v1vid-256.png"
        ));
        for group in &app.wall_groups {
            app.wall_thumbs.insert(
                std::sync::Arc::from(group.key.as_str()),
                Some(WallArt::new(
                    cover.clone(),
                    None,
                    iced::Color::from_rgb(0.55, 0.35, 0.6),
                )),
            );
        }

        (app, Task::none())
    }

    fn update(&self, state: &mut App, message: Message) -> Task<Message> {
        state.update(message)
    }

    fn view<'a>(
        &self,
        state: &'a App,
        _window: iced::window::Id,
    ) -> Element<'a, Message, Theme, iced::Renderer> {
        crate::app::view::view(state)
    }

    fn subscription(&self, _state: &App) -> Subscription<Message> {
        Subscription::none()
    }
}

fn synthetic_library() -> Vec<Track> {
    let mut tracks = Vec::with_capacity(ALBUMS * TRACKS_PER_ALBUM);
    for album in 0..ALBUMS {
        for track in 0..TRACKS_PER_ALBUM {
            tracks.push(Track {
                path: format!("/music/album-{album}/track-{track}.flac"),
                title: format!("Track {track}"),
                artist: format!("Artist {}", album % 40),
                album: format!("Album {album}"),
                track_no: Some(track as u32 + 1),
                duration_ms: 240_000,
                ..Track::default()
            });
        }
    }
    tracks
}

fn hover(x: f32, y: f32) -> iced_test::Instruction {
    iced_test::Instruction::Interact(Interaction::Mouse(Mouse::Move(Target::Point(Point::new(
        x, y,
    )))))
}

/// A sweep of hover positions over the wall, measured through the real
/// update/view/render path. Not a gate; run it manually when tuning.
#[test]
#[ignore = "headless wall benchmark; run with --release --ignored --nocapture"]
fn wall_hover_frame() {
    let program = WallProgram {
        tracks: synthetic_library(),
        view: View::Library,
        watermark: false,
    };
    let (sender, _events) = iced_test::runtime::futures::futures::channel::mpsc::channel(4096);
    let mut emulator = iced_test::Emulator::new(
        sender,
        &program,
        iced_test::emulator::Mode::Immediate,
        iced::Size::new(WIDTH, HEIGHT),
    );
    let theme = Theme::Dark;

    // Warm up the first layout; it also builds the image cache.
    emulator.run(&program, hover(10.0, 10.0));

    let mut samples = Vec::new();
    for row in 0..8 {
        for column in 0..12 {
            let x = WIDTH * (column as f32 + 0.5) / 12.0;
            let y = HEIGHT * (row as f32 + 0.5) / 8.0;

            let started = Instant::now();
            emulator.run(&program, hover(x, y));
            samples.push(started.elapsed());
        }
    }

    // One draw at the end, kept out of the pointer-move samples: the headless
    // renderer is useful as a smoke check, but its software/hardware backend
    // is not the niri/wgpu path.
    let draw = Instant::now();
    let _ = emulator.screenshot(&program, &theme, 1.0);
    let draw = draw.elapsed().as_secs_f64() * 1000.0;

    samples.sort();
    let mean = samples
        .iter()
        .map(|sample| sample.as_secs_f64() * 1000.0)
        .sum::<f64>()
        / samples.len() as f64;
    let p95 = samples[(samples.len() * 95 / 100).min(samples.len() - 1)].as_secs_f64() * 1000.0;
    let max = samples.last().expect("samples").as_secs_f64() * 1000.0;

    println!(
        "wall hover: {} albums, {} moves; mean {mean:.2} ms, p95 {p95:.2} ms, max {max:.2} ms (update + view/layout, no draw)",
        ALBUMS,
        samples.len()
    );
    println!("one headless draw: {draw:.2} ms");
}

/// Renders the player page with the watermark on, for a manual look at the
/// tiling, rotation and opacity. Not a gate: the headless renderer is not the
/// wgpu path the window uses.
#[test]
#[ignore = "writes /tmp/opencode/watermark.png; run with --ignored --nocapture"]
fn watermark_snapshot() {
    let program = WallProgram {
        tracks: synthetic_library(),
        view: View::Player,
        watermark: true,
    };
    let (sender, _events) = iced_test::runtime::futures::futures::channel::mpsc::channel(4096);
    let mut emulator = iced_test::Emulator::new(
        sender,
        &program,
        iced_test::emulator::Mode::Immediate,
        iced::Size::new(1100.0, 720.0),
    );
    emulator.update(&program, Message::Resized(1100.0, 720.0));

    let screenshot = emulator.screenshot(&program, &Theme::Dark, 1.0);
    let image = image::RgbaImage::from_raw(
        screenshot.size.width,
        screenshot.size.height,
        screenshot.rgba.to_vec(),
    )
    .expect("rgba");
    let path = "/tmp/opencode/watermark.png";
    image.save(path).expect("save");
    println!("wrote {path}");
}
