//! Capture CLI argument parsing and validation.

use std::path::PathBuf;

use crate::app::View;

pub(super) const USAGE: &str = "\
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
pub(super) enum CaptureScene {
    Wall,
    Player,
    Stage,
    Eq,
}

impl CaptureScene {
    pub(super) fn parse(value: &str) -> Result<Self, String> {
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

    pub(super) fn view(self) -> View {
        match self {
            Self::Wall => View::Library,
            Self::Player => View::Player,
            Self::Stage => View::Stage,
            Self::Eq => View::Eq,
        }
    }
}

#[derive(Debug, Clone)]
pub(super) enum CaptureSource {
    Auto,
    Synthetic,
    DataDir(PathBuf),
}

#[derive(Debug, Clone)]
pub(super) struct Options {
    pub(super) scene: CaptureScene,
    pub(super) out: PathBuf,
    pub(super) width: f32,
    pub(super) height: f32,
    pub(super) fps: f32,
    pub(super) frames: u32,
    pub(super) scale: f32,
    pub(super) source: CaptureSource,
}

pub(super) fn parse_args(
    args: impl IntoIterator<Item = String>,
) -> Result<Option<Options>, String> {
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
