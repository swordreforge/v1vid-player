//! Headless capture role (`v1vid capture`).
//!
//! Drives the real `App` through `iced_wgpu`'s headless offscreen renderer.
//! By default it snapshots the local v1vid data directory (database, config,
//! stage scene/shaders) read-only into a temporary tree and renders that real
//! library. `--synthetic` switches to the deterministic generated fixture, and
//! `--data-dir` picks another data directory. Either way capture never needs
//! Wayland, a display server or an audio device.

use std::collections::HashMap;
use std::env;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use iced::advanced::clipboard;
use iced::advanced::renderer::Headless;
use iced::advanced::renderer::Style;
use iced::theme::Base as _;
use iced::theme::Palette;
use iced::widget::image::Handle as ImageHandle;
use iced::{Color, Settings, Size, Theme};
use iced_runtime::user_interface::{self, UserInterface};

use v1vid_core::analysis;
use v1vid_core::api::{LibrarySnapshot, LibrarySync};
use v1vid_core::config::Config;
use v1vid_core::db::Db;
use v1vid_core::eq::{EqConfig, EqPreset};
use v1vid_core::lyrics::{self, LyricDoc};
use v1vid_core::model::{PlaybackStatus, ReplayGainMode, Track};
use v1vid_core::spectrum::{self, Spectrum, SpectrumStatus};

use super::{App, BarSide, Message, View, WallArt, WindowMode};
use crate::app::services::prepare_library;
use crate::art::ArtResult;
use crate::library::{WallEffect, WallFacet};
use crate::palette::{self, CoverPalette};
use crate::stage::StageState;
use crate::stage::scene::{Background, EffectElement, Element as SceneElement, Layer, Scene};

const USAGE: &str = "\
v1vid capture — headless iced_wgpu showcase frames

Usage:
  v1vid capture --scene <wall|player|stage|eq> [OPTIONS]

Options:
  --scene <NAME>   wall (cover wall), player (lyrics), stage (performance), eq
  --out <DIR>      output directory for frame-0000.png, frame-0001.png, …
  --width <PX>     logical width (default 1280)
  --height <PX>    logical height (default 800)
  --fps <N>        animation frames per second (default 30)
  --frames <N>     number of frames to render (default 1)
  --seconds <S>    alternative to --frames: ceil(seconds * fps) frames
  --scale <F>      pixel scale factor (default 1.0)
  --data-dir <DIR> snapshot an existing v1vid data directory (library.db, config,
                   scenes/shaders); the default uses the local data directory
                   when it contains a library, otherwise a generated fixture
  --synthetic      force the deterministic generated fixture library
  --help           show this help
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaptureScene {
    Wall,
    Player,
    Stage,
    Eq,
}

impl CaptureScene {
    fn parse(value: &str) -> Result<Self, String> {
        match value.to_ascii_lowercase().as_str() {
            "wall" | "library" => Ok(Self::Wall),
            "player" | "lyrics" => Ok(Self::Player),
            "stage" | "performance" => Ok(Self::Stage),
            "eq" | "equalizer" => Ok(Self::Eq),
            other => Err(format!(
                "unknown scene {other:?}; expected wall, player, stage or eq"
            )),
        }
    }

    fn view(self) -> View {
        match self {
            Self::Wall => View::Library,
            Self::Player => View::Player,
            Self::Stage => View::Stage,
            Self::Eq => View::Eq,
        }
    }
}

#[derive(Debug, Clone)]
enum CaptureSource {
    Auto,
    Synthetic,
    DataDir(PathBuf),
}

#[derive(Debug, Clone)]
struct Options {
    scene: CaptureScene,
    out: PathBuf,
    width: f32,
    height: f32,
    fps: f32,
    frames: u32,
    scale: f32,
    source: CaptureSource,
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Option<Options>, String> {
    let args: Vec<String> = args.into_iter().collect();
    let mut scene = CaptureScene::Wall;
    let mut out = PathBuf::from("capture-out");
    let mut width = 1280.0_f32;
    let mut height = 800.0_f32;
    let mut fps = 30.0_f32;
    let mut frames: Option<u32> = None;
    let mut seconds: Option<f32> = None;
    let mut scale = 1.0_f32;
    let mut data_dir: Option<PathBuf> = None;
    let mut synthetic = false;

    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        if arg == "--help" || arg == "-h" {
            print!("{USAGE}");
            return Ok(None);
        }
        if arg == "--synthetic" {
            synthetic = true;
            index += 1;
            continue;
        }
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) => (flag, Some(value.to_string())),
            None => (arg, None),
        };
        let mut value = |name: &str| -> Result<String, String> {
            if let Some(value) = inline.clone() {
                if value.is_empty() {
                    return Err(format!("{name} needs a value"));
                }
                return Ok(value);
            }
            index += 1;
            args.get(index)
                .cloned()
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match flag {
            "--scene" => scene = CaptureScene::parse(&value("--scene")?)?,
            "--out" => out = PathBuf::from(value("--out")?),
            "--width" => {
                width = value("--width")?.parse().map_err(|_| "invalid --width")?;
            }
            "--height" => {
                height = value("--height")?.parse().map_err(|_| "invalid --height")?;
            }
            "--fps" => {
                fps = value("--fps")?.parse().map_err(|_| "invalid --fps")?;
            }
            "--frames" => {
                frames = Some(value("--frames")?.parse().map_err(|_| "invalid --frames")?);
            }
            "--seconds" => {
                seconds = Some(
                    value("--seconds")?
                        .parse()
                        .map_err(|_| "invalid --seconds")?,
                );
            }
            "--scale" => {
                scale = value("--scale")?.parse().map_err(|_| "invalid --scale")?;
            }
            "--data-dir" => {
                data_dir = Some(PathBuf::from(value("--data-dir")?));
            }
            other => return Err(format!("unknown argument {other:?} (try --help)")),
        }
        index += 1;
    }

    if synthetic && data_dir.is_some() {
        return Err("use either --synthetic or --data-dir".into());
    }
    let source = match (synthetic, data_dir) {
        (true, _) => CaptureSource::Synthetic,
        (false, Some(dir)) => CaptureSource::DataDir(dir),
        (false, None) => CaptureSource::Auto,
    };

    if !(160.0..=4096.0).contains(&width) || !(160.0..=4096.0).contains(&height) {
        return Err("width and height must be between 160 and 4096".into());
    }
    if !(1.0..=120.0).contains(&fps) {
        return Err("fps must be between 1 and 120".into());
    }
    if !(0.25..=4.0).contains(&scale) {
        return Err("scale must be between 0.25 and 4".into());
    }
    let frames = match (frames, seconds) {
        (Some(_), Some(_)) => return Err("use either --frames or --seconds".into()),
        (Some(frames), None) => frames,
        (None, Some(seconds)) => {
            if !(seconds > 0.0 && seconds <= 120.0) {
                return Err("seconds must be between 0 and 120".into());
            }
            (seconds * fps).ceil() as u32
        }
        (None, None) => 1,
    };
    if frames == 0 || frames > 10_000 {
        return Err("frames must be between 1 and 10000".into());
    }

    Ok(Some(Options {
        scene,
        out,
        width,
        height,
        fps,
        frames,
        scale,
        source,
    }))
}

fn unique_suffix() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

struct Cleanup(PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn run(args: impl IntoIterator<Item = String>) -> Result<(), Box<dyn Error>> {
    let Some(options) = parse_args(args).map_err(|message| -> Box<dyn Error> { message.into() })?
    else {
        return Ok(());
    };

    fs::create_dir_all(&options.out)?;

    let default_data_dir = v1vid_core::paths::data_dir();
    let default_cache_dir = v1vid_core::paths::cache_dir();

    let temp_root = env::temp_dir().join(format!(
        "v1vid-capture-{}-{}",
        std::process::id(),
        unique_suffix()
    ));
    let dest_data = temp_root.join("data/v1vid");
    fs::create_dir_all(temp_root.join("fixture/covers"))?;
    fs::create_dir_all(&dest_data)?;
    fs::create_dir_all(temp_root.join("cache"))?;
    let _cleanup = Cleanup(temp_root.clone());

    // App::default and the frost/thumbnail workers resolve XDG paths per call;
    // point them at the temporary tree before the fixture boots.
    // SAFETY: capture starts on the main thread before any worker or renderer
    // thread exists.
    unsafe {
        env::set_var("XDG_DATA_HOME", temp_root.join("data"));
        env::set_var("XDG_CACHE_HOME", temp_root.join("cache"));
    }

    let real_data_dir = match &options.source {
        CaptureSource::Synthetic => None,
        CaptureSource::DataDir(dir) => {
            if !dir.join("library.db").is_file() {
                return Err(
                    format!("capture: --data-dir {} has no library.db", dir.display()).into(),
                );
            }
            Some(dir.clone())
        }
        CaptureSource::Auto => default_data_dir
            .join("library.db")
            .is_file()
            .then_some(default_data_dir.clone()),
    };

    let fixture = match &real_data_dir {
        Some(source_dir) => {
            snapshot_real_data(source_dir, &dest_data)?;
            Fixture::load_real(source_dir, &dest_data, &default_cache_dir)?
        }
        None => Fixture::generate(&temp_root.join("fixture/covers"))?,
    };
    let program = CaptureProgram {
        scene: options.scene,
        width: options.width,
        height: options.height,
        start: Instant::now(),
        fixture,
    };

    let settings = Settings::default();
    let mut renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
        crate::typography::ui_font(),
        settings.default_text_size,
        Some("wgpu"),
    ))
    .ok_or("headless iced_wgpu renderer is unavailable (no compatible wgpu adapter)")?;
    let renderer_name = renderer.name();
    let theme = capture_theme(program.fixture.featured_palette);
    let size = Size::new(options.width, options.height);
    let mut cache = user_interface::Cache::new();
    let mut app = program.build_state();

    println!(
        "v1vid capture: scene={:?} source={} renderer={} {}x{} @{}x, {} frame(s), out={}",
        options.scene,
        program.fixture.source_label,
        renderer_name,
        options.width,
        options.height,
        options.scale,
        options.frames,
        options.out.display()
    );

    for index in 0..options.frames {
        let time_ms = (f64::from(index) * 1000.0 / f64::from(options.fps)).round() as u64;
        program.apply_frame(&mut app, time_ms);
        let rgba = render_headless(&app, &mut renderer, &mut cache, &theme, size, options.scale)?;
        let width = (options.width * options.scale).round() as u32;
        let height = (options.height * options.scale).round() as u32;
        let image = image::RgbaImage::from_raw(width, height, rgba)
            .ok_or("headless renderer returned an unexpected RGBA size")?;
        let path = options.out.join(format!("frame-{index:04}.png"));
        image.save(&path)?;
        if index == 0 || (index + 1) % 30 == 0 || index + 1 == options.frames {
            eprintln!(
                "capture: frame {}/{} -> {}",
                index + 1,
                options.frames,
                path.display()
            );
        }
    }

    Ok(())
}

/// Draws one real `App` view through the headless wgpu renderer and returns
/// RGBA pixels. The widget cache is restored after each draw, so the same
/// renderer can produce a full frame sequence.
fn render_headless(
    app: &App,
    renderer: &mut iced::Renderer,
    cache: &mut user_interface::Cache,
    theme: &Theme,
    size: Size,
    scale: f32,
) -> Result<Vec<u8>, Box<dyn Error>> {
    let cache_in = std::mem::replace(cache, user_interface::Cache::new());
    let mut ui = UserInterface::build(crate::app::view::view(app), size, cache_in, renderer);
    let mut clipboard = clipboard::Null;
    let mut messages = Vec::new();
    let _ = ui.update(
        &[iced::Event::Window(iced::window::Event::RedrawRequested(
            iced::time::Instant::now(),
        ))],
        iced::mouse::Cursor::Unavailable,
        renderer,
        &mut clipboard,
        &mut messages,
    );
    let base = theme.base();
    let style = Style {
        text_color: base.text_color,
    };
    ui.draw(renderer, theme, &style, iced::mouse::Cursor::Unavailable);
    *cache = ui.into_cache();
    let physical = Size::new(
        (size.width * scale).round() as u32,
        (size.height * scale).round() as u32,
    );
    Ok(renderer.screenshot(physical, scale, base.background_color))
}

#[derive(Debug, Clone)]
struct CoverAsset {
    thumb: ImageHandle,
    tone: Option<ImageHandle>,
    accent: Color,
    palette: CoverPalette,
    frost: Option<ImageHandle>,
}

#[derive(Debug, Clone)]
struct Fixture {
    tracks: Vec<Track>,
    covers: HashMap<String, CoverAsset>,
    featured_index: usize,
    featured_cover: String,
    featured_palette: CoverPalette,
    lyrics: Option<LyricDoc>,
    stage_scene: Scene,
    real_stage: Option<Scene>,
    spectrum: Option<Spectrum>,
    eq_config: EqConfig,
    volume: f32,
    loudness_enabled: bool,
    loudness_amount: f32,
    replaygain_mode: ReplayGainMode,
    start_ms: u64,
    loudness_levels: Vec<f32>,
    source_label: String,
}

const ALBUM_DATA: &[(&str, &str, &str, [&str; 4])] = &[
    (
        "夜航",
        "林间电台",
        "2025",
        ["潮汐线", "末班渡轮", "雨后的霓虹", "慢速公路"],
    ),
    (
        "Tidal Glass",
        "Lumen",
        "2024",
        ["Low Tide", "Glass Harbour", "Blue Hour", "Undertow"],
    ),
    (
        "Corridor",
        "Kite Season",
        "2023",
        ["North Hall", "Passenger", "Thin Light", "Return"],
    ),
    (
        "琥珀时刻",
        "温差",
        "2024",
        ["慢半拍", "琥珀时刻", "余温", "夜班电台"],
    ),
    (
        "Afterglow",
        "Mira Vale",
        "2022",
        ["Afterglow", "Pale Fire", "Sunday Static", "Horizon"],
    ),
    (
        "低空飞行",
        "南方合成器",
        "2025",
        ["低空飞行", "云层以下", "玻璃跑道", "降落练习"],
    ),
    (
        "Static Bloom",
        "Peach Static",
        "2023",
        ["Static Bloom", "Soft Machine", "Candy Wire", "Daydream"],
    ),
    (
        "雨停以后",
        "木星旅馆",
        "2021",
        ["雨停以后", "屋檐", "潮湿的街", "慢车"],
    ),
    (
        "Analog Hearts",
        "VHS Garden",
        "2024",
        ["Analog Hearts", "Tracking", "Rewind", "Magnetic"],
    ),
    (
        "蓝色房间",
        "海雾",
        "2020",
        ["蓝色房间", "窗边", "潮气", "安静的海"],
    ),
    (
        "Slow Orbit",
        "Polaroid Club",
        "2023",
        ["Slow Orbit", "Gravity", "Satellite", "Drift"],
    ),
    (
        "纸月",
        "白昼梦",
        "2022",
        ["纸月", "折光", "透明街道", "午后"],
    ),
    (
        "Neon Lawns",
        "Sunday Tape",
        "2024",
        ["Neon Lawns", "Backyard", "Long Way Home", "Cassette"],
    ),
    (
        "回声走廊",
        "远山",
        "2021",
        ["回声走廊", "山谷", "雾中信号", "归途"],
    ),
    (
        "Velvet Signal",
        "Mono Lake",
        "2025",
        ["Velvet Signal", "Receiver", "Quiet Channel", "Static"],
    ),
    (
        "夏日残留",
        "汽水海岸",
        "2023",
        ["夏日残留", "橘子汽水", "海风", "傍晚"],
    ),
    (
        "Parallel Lines",
        "Kite Season",
        "2025",
        ["Parallel Lines", "Intersection", "Two Trains", "Far Side"],
    ),
    (
        "潮汐信箱",
        "林间电台",
        "2024",
        ["潮汐信箱", "寄语", "海边的邮局", "晚风"],
    ),
];

const LYRICS_LRC: &str = "\
[00:00.40]<00:00.40>城市的灯火<00:00.95>从窗外缓缓退后
[00:02.60]<00:02.60>我们把夜色<00:03.15>折成安静的蓝
[00:04.80]<00:04.80>在低频里<00:05.35>等一场潮汐
[00:07.00]<00:07.00>让时间从耳机里经过
";

fn make_cover(
    path: &Path,
    index: usize,
) -> Result<(CoverPalette, ImageHandle, ImageHandle), Box<dyn Error>> {
    const SIZE: u32 = 360;
    let hue = (0.56 + index as f32 * 0.173).fract();
    let hue2 = (hue + 0.12 + (index % 3) as f32 * 0.06).fract();
    let hue3 = (hue + 0.48).fract();
    let base_a = hsl(hue, 0.58, 0.26 + (index % 4) as f32 * 0.035);
    let base_b = hsl(hue2, 0.66, 0.48 + (index % 3) as f32 * 0.05);
    let glow = hsl(hue3, 0.72, 0.65);
    let accent_glow = hsl((hue + 0.82).fract(), 0.76, 0.62);
    let cx1 = 0.24 + ((index * 37) % 55) as f32 / 100.0;
    let cy1 = 0.22 + ((index * 53) % 56) as f32 / 100.0;
    let cx2 = 0.80 - ((index * 29) % 46) as f32 / 100.0;
    let cy2 = 0.78 - ((index * 41) % 48) as f32 / 100.0;
    let ring_count = 3.2 + (index % 5) as f32 * 0.9;
    let stripe_phase = (index as f32 * 0.37) % 1.0;

    let image = image::RgbImage::from_fn(SIZE, SIZE, |px, py| {
        let u = px as f32 / (SIZE - 1) as f32;
        let v = py as f32 / (SIZE - 1) as f32;
        let t = clamp01(0.15 + 0.7 * (u * 0.55 + v * 0.85));
        let mut color = mix(base_a, base_b, t);

        let d1 = ((u - cx1) * 1.45).powi(2) + (v - cy1).powi(2);
        let bloom1 = (-d1 * 7.5).exp() * 0.72;
        color = add(color, scale(glow, bloom1));
        let d2 = ((u - cx2) * 1.25).powi(2) + (v - cy2).powi(2);
        let bloom2 = (-d2 * 9.5).exp() * 0.46;
        color = add(color, scale(accent_glow, bloom2));

        let dx = u - 0.5;
        let dy = v - 0.5;
        let d = (dx * dx + dy * dy).sqrt();
        let ring = (d * ring_count * 40.0).sin() * 0.5 + 0.5;
        color = add(color, scale(glow, ring * 0.035 * (1.0 - d)));

        let diagonal = (u + v * 0.72 + stripe_phase).fract();
        if diagonal < 0.032 {
            color = add(color, [1.0, 1.0, 1.0].map(|channel| channel * 0.12));
        }
        let ray = ((u * 0.8 - v * 0.65 + (index as f32 * 0.13)).sin() * 0.5 + 0.5).powi(8);
        color = add(color, scale(accent_glow, ray * 0.08));

        let hash = px.wrapping_mul(374761393)
            ^ py.wrapping_mul(668265263)
            ^ (index as u32 + 1).wrapping_mul(2246822519);
        let grain = ((hash ^ (hash >> 13) ^ (hash >> 27)) & 0xff) as f32 / 255.0 - 0.5;
        color = color.map(|channel| channel + grain * 0.022);
        image::Rgb(color.map(|channel| (clamp01(channel) * 255.0).round() as u8))
    });
    image.save_with_format(path, image::ImageFormat::Png)?;
    let mut palette = palette::from_image(&image).unwrap_or_else(palette::fallback);
    palette.background = Color {
        a: 1.0,
        ..palette.background
    };
    // Decoded RGBA handles bypass the renderer's asynchronous path loader, so
    // every cover is allocated synchronously during the first headless draw.
    let thumb_rgba = image::DynamicImage::ImageRgb8(image.clone()).to_rgba8();
    let thumb = ImageHandle::from_rgba(SIZE, SIZE, thumb_rgba.into_raw());
    let small = image::imageops::resize(&image, 96, 96, image::imageops::FilterType::Triangle);
    let blurred = image::imageops::blur(&small, 7.0);
    let frost_rgba = image::DynamicImage::ImageRgb8(blurred).to_rgba8();
    let frost = ImageHandle::from_rgba(96, 96, frost_rgba.into_raw());
    Ok((palette, thumb, frost))
}

fn hsl(hue: f32, saturation: f32, lightness: f32) -> [f32; 3] {
    let hue = hue.rem_euclid(1.0);
    let chroma = (1.0 - (2.0 * lightness - 1.0).abs()) * saturation;
    let segment = hue * 6.0;
    let x = chroma * (1.0 - (segment % 2.0 - 1.0).abs());
    let (r, g, b) = match segment.floor() as i32 {
        0 => (chroma, x, 0.0),
        1 => (x, chroma, 0.0),
        2 => (0.0, chroma, x),
        3 => (0.0, x, chroma),
        4 => (x, 0.0, chroma),
        _ => (chroma, 0.0, x),
    };
    let m = lightness - chroma / 2.0;
    [r + m, g + m, b + m]
}

fn clamp01(value: f32) -> f32 {
    value.clamp(0.0, 1.0)
}

fn mix(left: [f32; 3], right: [f32; 3], t: f32) -> [f32; 3] {
    [
        left[0] + (right[0] - left[0]) * t,
        left[1] + (right[1] - left[1]) * t,
        left[2] + (right[2] - left[2]) * t,
    ]
}

fn add(left: [f32; 3], right: [f32; 3]) -> [f32; 3] {
    [left[0] + right[0], left[1] + right[1], left[2] + right[2]]
}

fn scale(color: [f32; 3], amount: f32) -> [f32; 3] {
    [color[0] * amount, color[1] * amount, color[2] * amount]
}

fn copy_dir_all(source: &Path, destination: &Path) -> std::io::Result<()> {
    fs::create_dir_all(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let target = destination.join(entry.file_name());
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            copy_dir_all(&entry.path(), &target)?;
        } else if file_type.is_file() {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Copies the small, read-only parts of an existing v1vid data directory into
/// the temporary capture tree: the database (with its WAL), config and the
/// stage scenes/shaders. The user's own files are never written to.
fn snapshot_real_data(source: &Path, destination: &Path) -> Result<(), Box<dyn Error>> {
    for name in [
        "library.db",
        "library.db-wal",
        "library.db-shm",
        "config.json",
    ] {
        let path = source.join(name);
        if path.is_file() {
            fs::copy(&path, destination.join(name))?;
        }
    }
    for name in ["scenes", "shaders"] {
        let path = source.join(name);
        if path.is_dir() {
            copy_dir_all(&path, &destination.join(name))?;
        }
    }
    Ok(())
}

fn load_cover_asset(cover: &str, cache_dir: &Path, full: bool) -> Option<CoverAsset> {
    let stem = Path::new(cover).file_stem()?.to_str()?;
    let thumbs = cache_dir.join("thumbs-v2");
    let cached = thumbs.join(format!("{stem}.jpg"));
    let rgb = if cached.is_file() {
        image::open(&cached).ok()?.to_rgb8()
    } else {
        image::open(cover).ok()?.thumbnail(480, 480).to_rgb8()
    };
    let (width, height) = (rgb.width(), rgb.height());
    let mut palette = palette::from_image(&rgb).unwrap_or_else(palette::fallback);
    palette.background = Color {
        a: 1.0,
        ..palette.background
    };
    let cached_accent = fs::read_to_string(thumbs.join(format!("{stem}.accent")))
        .ok()
        .and_then(|text| palette::from_hex(text.trim()));
    let accent = cached_accent.unwrap_or(palette.accent);
    let thumb_rgba = image::DynamicImage::ImageRgb8(rgb.clone()).to_rgba8();
    let thumb = ImageHandle::from_rgba(width, height, thumb_rgba.into_raw());
    let frost = full.then(|| {
        let small = image::imageops::resize(&rgb, 96, 96, image::imageops::FilterType::Triangle);
        let blurred = image::imageops::blur(&small, 7.0);
        let rgba = image::DynamicImage::ImageRgb8(blurred).to_rgba8();
        ImageHandle::from_rgba(96, 96, rgba.into_raw())
    });
    Some(CoverAsset {
        thumb,
        tone: None,
        accent,
        palette,
        frost,
    })
}

/// Finds the densest six-second lyric window so a short clip starts where
/// real lines actually advance instead of on a long intro.
fn lyric_start_ms(doc: &LyricDoc) -> u64 {
    if doc.lines.is_empty() {
        return 0;
    }
    let mut best_start = doc.lines[0].start_ms.max(0) as u64;
    let mut best_count = 0usize;
    for line in &doc.lines {
        let start = line.start_ms.max(0) as u64;
        let end = start + 6_500;
        let count = doc
            .lines
            .iter()
            .filter(|candidate| {
                let stamp = candidate.start_ms;
                stamp >= start as i64 && stamp < end as i64
            })
            .count();
        if count > best_count {
            best_count = count;
            best_start = start;
        }
    }
    best_start
}

fn orb_scene() -> Scene {
    let mut scene = Scene {
        background: Background::Frost { dim: 0.58 },
        ..Default::default()
    };
    scene.layers.insert(
        0,
        Layer {
            parallax: 0.28,
            elements: vec![SceneElement::Effect(EffectElement {
                radius: 190.0,
                opacity: 0.52,
                color: crate::stage::scene::ColorSpec::Accent,
                wobble: 0.16,
                response: 0.7,
                ticks: 56,
                tick_length: 24.0,
                spin: 0.16,
                pulse: 0.05,
                pulse_hz: 0.19,
                glow: 0.85,
                ..EffectElement::default()
            })],
        },
    );
    scene.line_advance = 104.0;
    scene
}

fn synthetic_spectrum() -> Spectrum {
    let bands = (0..v1vid_core::spectrum::BAND_COUNT)
        .map(|index| {
            let x = index as f32 / 239.0;
            let slope = (1.0 - x).powf(1.65) * 0.62;
            let pulse = (x * 19.0 + 1.1).sin().abs() * 0.16;
            (slope + pulse + 0.13).clamp(0.0, 1.0)
        })
        .collect();
    Spectrum {
        bands,
        coverage_ms: 12_000,
    }
}

/// Loads the user's configured stage scene from the copied scenes/shaders.
/// The scene is still validated/compiled by the caller; a broken scene falls
/// back to the generated orb.
fn real_stage_scene(source_data: &Path) -> Option<Scene> {
    let text = fs::read_to_string(source_data.join("ui.json")).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let scene_ref = value.get("stage_scene")?.as_str()?;
    let relative = Path::new(scene_ref);
    if relative.is_absolute() {
        return None;
    }
    let copied = v1vid_core::paths::data_dir().join(relative);
    if !copied.is_file() {
        return None;
    }
    match Scene::load(relative) {
        Ok(scene) => Some(scene),
        Err(error) => {
            eprintln!("v1vid capture: stage scene {}: {error}", relative.display());
            None
        }
    }
}

impl Fixture {
    fn generate(cover_dir: &Path) -> Result<Self, Box<dyn Error>> {
        fs::create_dir_all(cover_dir)?;
        let mut covers = HashMap::new();
        let mut tracks = Vec::with_capacity(ALBUM_DATA.len() * 4);
        let mut first_cover = String::new();

        for (album_index, (album, artist, year, titles)) in ALBUM_DATA.iter().enumerate() {
            let cover = cover_dir.join(format!("cover-{album_index:02}.png"));
            let (palette, thumb, frost) = make_cover(&cover, album_index)?;
            let accent = palette.accent;
            let cover_string = cover.to_string_lossy().into_owned();
            if album_index == 0 {
                first_cover = cover_string.clone();
            }
            covers.insert(
                cover_string.clone(),
                CoverAsset {
                    thumb,
                    tone: None,
                    accent,
                    palette,
                    frost: Some(frost),
                },
            );

            for (track_index, title) in titles.iter().enumerate() {
                let disc = if track_index < 2 { 1 } else { 2 };
                let number = (track_index % 2 + 1) as u32;
                tracks.push(Track {
                    id: (album_index * 4 + track_index) as i64 + 1,
                    path: format!("/music/{artist}/{album}/{disc:02}-{number:02} - {title}.flac"),
                    title: (*title).to_string(),
                    artist: (*artist).to_string(),
                    album: (*album).to_string(),
                    album_artist: Some((*artist).to_string()),
                    track_no: Some(number),
                    disc_no: Some(disc as u32),
                    year: Some(year.parse().unwrap_or(2024)),
                    genre: Some("Electronic".to_string()),
                    duration_ms: 186_000
                        + (album_index as u64 * 13_000 + track_index as u64 * 21_000) % 78_000,
                    bitrate: Some(920),
                    sample_rate: Some(96_000),
                    channels: Some(2),
                    codec: Some("FLAC".to_string()),
                    cover_path: Some(cover_string.clone()),
                    size: 38_000_000 + album_index as u64 * 1_700_000,
                    mtime: 1_700_000_000 + album_index as i64 * 86_400,
                    replaygain_track_gain: Some(-6.2),
                    replaygain_track_peak: Some(0.94),
                    lufs: Some(-13.4),
                    lufs_peak: Some(-0.4),
                    ..Track::default()
                });
            }
        }

        let featured_cover = first_cover;
        let featured_palette = covers
            .get(&featured_cover)
            .map(|asset| asset.palette)
            .unwrap_or_else(palette::fallback);
        let mut lyrics = lyrics::parse_lrc(LYRICS_LRC, "capture fixture");
        for (line, translation) in lyrics.lines.iter_mut().zip([
            "City lights drift past the window",
            "We fold the night into a quiet blue",
            "Wait for the tide inside the low end",
            "Let the hours pass through the headphones",
        ]) {
            line.translation = Some(translation.to_string());
        }
        let start_ms = lyric_start_ms(&lyrics);

        Ok(Self {
            tracks,
            covers,
            featured_index: 0,
            featured_cover,
            featured_palette,
            lyrics: Some(lyrics),
            stage_scene: orb_scene(),
            real_stage: None,
            spectrum: Some(synthetic_spectrum()),
            eq_config: EqConfig {
                enabled: true,
                preset: EqPreset::leteciel_mira(),
                saved: vec![EqPreset::flat(), EqPreset::leteciel_mira()],
                version: 1,
            },
            volume: 0.72,
            loudness_enabled: true,
            loudness_amount: 0.65,
            replaygain_mode: ReplayGainMode::Track,
            start_ms,
            loudness_levels: Vec::new(),
            source_label: "generated fixture".into(),
        })
    }

    fn load_real(
        source_data: &Path,
        dest_data: &Path,
        cache_dir: &Path,
    ) -> Result<Self, Box<dyn Error>> {
        let db = Db::open(&dest_data.join("library.db"))?;
        let tracks = db.list_tracks()?;
        drop(db);
        if tracks.is_empty() {
            return Err("capture: the snapshot library has no tracks".into());
        }

        let config = Config::load();
        let snapshot = LibrarySnapshot::from_tracks(tracks.clone());
        let groups = crate::library::wall_groups(&snapshot, WallFacet::Album);
        let mut featured_index = 0usize;
        let mut featured_lyrics = None;
        let mut best_lines = 0usize;
        for (index, track) in tracks.iter().enumerate() {
            let Some(cover) = track.cover_path.as_deref() else {
                continue;
            };
            if !Path::new(cover).is_file() {
                continue;
            }
            let sidecar = Path::new(track.media()).with_extension("lrc");
            if !sidecar.is_file() {
                continue;
            }
            let Ok(doc) = lyrics::load_lrc(&sidecar) else {
                continue;
            };
            if doc.lines.len() > best_lines {
                best_lines = doc.lines.len();
                featured_index = index;
                featured_lyrics = Some(doc);
            }
        }
        if featured_lyrics.is_none() {
            if let Some(index) = tracks.iter().position(|track| {
                track
                    .cover_path
                    .as_deref()
                    .is_some_and(|cover| Path::new(cover).is_file())
            }) {
                featured_index = index;
            }
            let track = &tracks[featured_index];
            featured_lyrics = lyrics::load_for_track(Path::new(track.media()));
        }

        let featured = &tracks[featured_index];
        let featured_cover = featured
            .cover_path
            .clone()
            .ok_or_else(|| "capture: the featured library track has no cover path".to_string())?;
        let start_ms = featured_lyrics.as_ref().map(lyric_start_ms).unwrap_or(0);

        let mut covers = HashMap::new();
        for group in &groups {
            let Some(cover) = group
                .indices
                .iter()
                .filter_map(|&index| tracks.get(index))
                .filter_map(|track| track.cover_path.as_deref())
                .find(|cover| Path::new(cover).is_file())
            else {
                continue;
            };
            if covers.contains_key(cover) {
                continue;
            }
            let full = cover == featured_cover;
            if let Some(asset) = load_cover_asset(cover, cache_dir, full) {
                covers.insert(cover.to_string(), asset);
            }
        }
        if !covers.contains_key(&featured_cover)
            && let Some(asset) = load_cover_asset(&featured_cover, cache_dir, true)
        {
            covers.insert(featured_cover.clone(), asset);
        }
        let featured_palette = covers
            .get(&featured_cover)
            .map(|asset| asset.palette)
            .ok_or_else(|| format!("capture: cannot load cover {featured_cover}"))?;

        let spectrum = match spectrum::analyze(featured) {
            Ok(spectrum) => spectrum,
            Err(error) => {
                eprintln!("v1vid capture: spectrum: {error}");
                None
            }
        };
        let loudness_levels = match analysis::analyze_loudness_blocks(Path::new(featured.media())) {
            Ok(analysis) if !analysis.blocks.is_empty() => {
                let max = analysis
                    .blocks
                    .iter()
                    .cloned()
                    .fold(0.0_f64, f64::max)
                    .max(1e-12);
                analysis
                    .blocks
                    .iter()
                    .map(|energy| {
                        let db = 10.0 * (energy / max).max(1e-12).log10();
                        ((db + 32.0) / 32.0).clamp(0.0, 1.0) as f32
                    })
                    .collect()
            }
            Ok(_) => Vec::new(),
            Err(error) => {
                eprintln!("v1vid capture: loudness: {error}");
                Vec::new()
            }
        };
        let real_stage = real_stage_scene(source_data);
        let source_label = format!(
            "local library snapshot ({} tracks / {} albums)",
            tracks.len(),
            groups.len()
        );

        Ok(Self {
            tracks,
            covers,
            featured_index,
            featured_cover,
            featured_palette,
            lyrics: featured_lyrics,
            stage_scene: orb_scene(),
            real_stage,
            spectrum,
            eq_config: config.eq,
            volume: config.volume,
            loudness_enabled: config.equal_loudness.enabled,
            loudness_amount: config.equal_loudness.amount,
            replaygain_mode: config.replaygain_mode,
            start_ms,
            loudness_levels,
            source_label,
        })
    }

    fn loudness_at(&self, position_ms: u64, seconds: f32) -> f32 {
        if self.loudness_levels.is_empty() {
            // Synthetic fallback has no decoded audio to measure; keep the
            // visual envelope deterministic.
            return (0.34 + 0.24 * (seconds * 1.7).sin().abs()).clamp(0.0, 1.0);
        }
        let index = (position_ms / 100) as usize;
        self.loudness_levels
            .get(index)
            .or_else(|| self.loudness_levels.last())
            .copied()
            .unwrap_or(0.0)
            .clamp(0.0, 1.0)
    }
}

fn capture_theme(palette: CoverPalette) -> Theme {
    let mut base = Palette::DARK;
    base.background = Color {
        a: 1.0,
        ..palette.background
    };
    base.text = palette.text;
    base.primary = palette.accent;
    Theme::custom("v1vid-capture", base)
}

struct CaptureProgram {
    scene: CaptureScene,
    width: f32,
    height: f32,
    start: Instant,
    fixture: Fixture,
}

impl CaptureProgram {
    fn build_state(&self) -> App {
        let mut app = App {
            window_mode: WindowMode::Window,
            window_width: self.width,
            loaded: true,
            view: self.scene.view(),
            wall_facet: WallFacet::Album,
            wall_effect: WallEffect::Off,
            bar_hint: true,
            frost_enabled: true,
            ..Default::default()
        };
        let prepared = prepare_library(
            LibrarySync::full(0, LibrarySnapshot::from_tracks(self.fixture.tracks.clone())),
            &LibrarySnapshot::default(),
            WallFacet::Album,
        );
        let _ = app.apply_library(Ok(prepared));

        app.wall_thumbs.clear();
        app.wall_requested.clear();
        let wall_art: Vec<(Arc<str>, Option<WallArt>)> = app
            .wall_groups
            .iter()
            .map(|group| {
                let cover = group
                    .indices
                    .iter()
                    .filter_map(|&index| app.tracks.row(index))
                    .filter_map(|track| track.cover_path())
                    .find(|cover| self.fixture.covers.contains_key(*cover));
                let art = cover
                    .and_then(|cover| self.fixture.covers.get(cover))
                    .map(|asset| {
                        WallArt::new(asset.thumb.clone(), asset.tone.clone(), asset.accent)
                    });
                (Arc::from(group.key.as_str()), art)
            })
            .collect();
        for (key, art) in wall_art {
            app.wall_requested.insert(key.clone());
            app.wall_thumbs.insert(key, art);
        }
        app.wall_tracks_seen = app.tracks.len();
        app.selected = Some(self.fixture.featured_index);

        let featured = &self.fixture.tracks[self.fixture.featured_index];
        app.player.track = Some(Arc::new(featured.clone()));
        app.player.status = PlaybackStatus::Playing;
        app.player.position_ms = self.fixture.start_ms;
        app.player.duration_ms = featured.duration_ms;
        app.player.volume = self.fixture.volume;
        app.player.queue_len = self.fixture.tracks.len();
        app.player.queue_index = self.fixture.featured_index;
        app.player.output_rate = 48_000;
        app.player.eq_enabled = self.fixture.eq_config.enabled;
        app.player.eq_preset = self.fixture.eq_config.preset.name.clone();
        app.player.loudness_enabled = self.fixture.loudness_enabled;
        app.player.loudness_amount = self.fixture.loudness_amount;
        app.player.replaygain_mode = self.fixture.replaygain_mode;

        let asset = self
            .fixture
            .covers
            .get(&self.fixture.featured_cover)
            .cloned()
            .expect("fixture cover asset");
        let key = (self.fixture.featured_cover.clone(), 0, app.bar_blur);
        app.art_requested = Some(key.clone());
        let _ = app.apply_art(ArtResult {
            key,
            palette: asset.palette,
            frost: asset.frost.clone(),
            bar_frost: None,
            thumb: Some(asset.thumb),
        });
        app.theme = Some(capture_theme(asset.palette));

        app.lyrics = self.fixture.lyrics.clone();
        app.lyrics_for = Some(featured.path.clone());
        app.lyrics_browse = 0.0;
        app.lyric_hover = None;

        app.stage = StageState::with_scene(self.fixture.stage_scene.clone());
        app.shader = None;
        if let Some(real) = &self.fixture.real_stage {
            match crate::stage::compile_background(real) {
                Ok(shader) => {
                    app.stage = StageState::with_scene(real.clone());
                    app.shader = shader;
                }
                Err(error) => eprintln!("v1vid capture: stage shader fallback: {error}"),
            }
        }
        app.stage.sync(self.fixture.lyrics.as_ref());
        app.stage_notice = None;
        app.stage_editor = false;

        app.eq_editor.apply_config(self.fixture.eq_config.clone());
        let band_count = app.eq_editor.draft.bands.len();
        app.eq_editor.selected = (band_count > 0).then_some(4.min(band_count - 1));
        app.eq_editor.show_spectrum = true;
        app.eq_editor.spectrum = self.fixture.spectrum.clone();
        app.eq_editor.spectrum_status = if self.fixture.spectrum.is_some() {
            SpectrumStatus::Ready
        } else {
            SpectrumStatus::Unavailable
        };
        app.eq_editor.spectrum_key = Some(spectrum::track_key(featured));

        match self.scene {
            CaptureScene::Wall => {
                app.bar_hover = None;
                app.wall_hover = None;
                app.wall_offset = [0.0, 0.0];
                app.wall_size = [self.width, self.height];
            }
            CaptureScene::Player => {
                app.bar_hover = Some(BarSide::Bottom);
            }
            CaptureScene::Stage => {
                app.bar_hover = Some(BarSide::Bottom);
                app.loudness = self.fixture.loudness_at(self.fixture.start_ms, 0.0);
                // Pre-roll the lyric entrance springs so frame 0 already shows
                // the first line instead of a blank stage.
                let start_position = self.fixture.start_ms as i64;
                for step in 0..=72 {
                    let now = self.start - Duration::from_millis(((72 - step) * 16) as u64);
                    app.stage.advance(now, start_position, true);
                }
            }
            CaptureScene::Eq => {
                app.bar_hover = Some(BarSide::Top);
            }
        }

        app.sync_transport_labels();
        app.refresh_stage_channels();
        app
    }

    fn apply_frame(&self, state: &mut App, time_ms: u64) {
        let seconds = time_ms as f32 / 1000.0;
        match self.scene {
            CaptureScene::Wall => {
                let width = self.width;
                let height = self.height;
                let mut points: Vec<(f32, f32)> = Vec::new();
                for (group_index, placement) in
                    state.visible_indices.iter().zip(&state.wall_placements)
                {
                    let cx = placement.x + placement.width * 0.5;
                    let cy = placement.y + placement.height * 0.5;
                    if cx <= 50.0 || cx >= width - 50.0 || cy <= 50.0 || cy >= height - 50.0 {
                        continue;
                    }
                    if state.wall_groups.get(*group_index).is_none() {
                        continue;
                    }
                    if points
                        .iter()
                        .any(|(px, py)| (px - cx).abs() < 220.0 && (py - cy).abs() < 130.0)
                    {
                        continue;
                    }
                    points.push((cx, cy));
                    if points.len() == 4 {
                        break;
                    }
                }
                if points.is_empty() {
                    points.push((width * 0.5, height * 0.5));
                }
                // A real pointer sequence driven through App::update: hover
                // tiles, press and drag the wall, release, hover again. The
                // drag goes through the app's own WallHover/WallPress logic.
                let phase = (seconds % 6.0) / 6.0;
                let eased = |value: f32| value * value * (3.0 - 2.0 * value);
                let lerp = |a: (f32, f32), b: (f32, f32), t: f32| {
                    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
                };
                let p0 = points[0];
                let p1 = points.get(1).copied().unwrap_or(points[0]);
                let p2 = points.get(2).copied().unwrap_or(p0);
                let p3 = points.get(3).copied().unwrap_or(p1);
                let dragging = (0.18..0.58).contains(&phase);
                if dragging && !state.wall_dragging {
                    let _ = state.update(Message::WallPress);
                } else if !dragging && state.wall_dragging {
                    let _ = state.update(Message::WallRelease);
                }
                let (x, y) = if phase < 0.18 {
                    lerp(p0, p1, eased(phase / 0.18))
                } else if phase < 0.58 {
                    let t = eased((phase - 0.18) / 0.40);
                    (p1.0 - 360.0 * t, p1.1 - 210.0 * t)
                } else {
                    let t = eased((phase - 0.58) / 0.42);
                    lerp(p2, p3, t)
                };
                let _ = state.update(Message::WallHover(x, y, width, height));
                state.player.position_ms = self.fixture.start_ms + time_ms;
                state.sync_transport_labels();
            }
            CaptureScene::Player => {
                let position = self.fixture.start_ms + time_ms;
                state.player.position_ms = position;
                state.lyrics_browse = 0.0;
                state.sync_transport_labels();
                let target = if let Some(doc) = &state.lyrics {
                    if (1.2..4.8).contains(&seconds) {
                        doc.line_at(position as i64)
                            .map(|(index, _)| (index + 1).min(doc.lines.len().saturating_sub(1)))
                    } else {
                        None
                    }
                } else {
                    None
                };
                if state.lyric_hover != target {
                    let _ = state.update(Message::LyricHover(target));
                }
            }
            CaptureScene::Stage => {
                let position = self.fixture.start_ms + time_ms;
                state.player.position_ms = position;
                state.loudness = self.fixture.loudness_at(position, seconds);
                state.sync_transport_labels();
                let now = self.start + Duration::from_millis(time_ms);
                state.stage.advance(now, position as i64, true);
            }
            CaptureScene::Eq => {
                state.player.position_ms = self.fixture.start_ms + time_ms;
                state.sync_transport_labels();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    #[test]
    fn parses_capture_options_and_seconds() {
        let options = parse_args(args(&[
            "--scene",
            "player",
            "--out",
            "frames",
            "--width",
            "1100",
            "--height",
            "720",
            "--fps",
            "24",
            "--seconds",
            "2",
            "--scale",
            "0.5",
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(options.scene, CaptureScene::Player);
        assert_eq!(options.out, PathBuf::from("frames"));
        assert_eq!(options.width, 1100.0);
        assert_eq!(options.height, 720.0);
        assert_eq!(options.frames, 48);
        assert!((options.scale - 0.5).abs() < 1e-6);
    }

    #[test]
    fn parses_capture_data_source_flags() {
        let default = parse_args(args(&["--scene", "wall"])).unwrap().unwrap();
        assert!(matches!(default.source, CaptureSource::Auto));
        let synthetic = parse_args(args(&["--scene", "wall", "--synthetic"]))
            .unwrap()
            .unwrap();
        assert!(matches!(synthetic.source, CaptureSource::Synthetic));
        let data_dir = std::env::temp_dir().join("v1vid");
        let data_arg = data_dir.to_string_lossy().into_owned();
        let data = parse_args(args(&["--scene", "wall", "--data-dir", &data_arg]))
            .unwrap()
            .unwrap();
        assert!(matches!(data.source, CaptureSource::DataDir(path) if path == data_dir));
    }

    #[test]
    fn rejects_bad_capture_arguments() {
        let data_arg = std::env::temp_dir()
            .join("v1vid")
            .to_string_lossy()
            .into_owned();
        assert!(parse_args(args(&["--scene", "nope"])).is_err());
        assert!(parse_args(args(&["--frames", "0"])).is_err());
        assert!(parse_args(args(&["--frames", "2", "--seconds", "1"])).is_err());
        assert!(parse_args(args(&["--unknown"])).is_err());
        assert!(parse_args(args(&["--synthetic", "--data-dir", &data_arg])).is_err());
    }
}
