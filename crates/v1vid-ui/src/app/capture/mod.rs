//! Headless capture role (`v1vid capture`).
//!
//! Drives the real `App` through `iced_wgpu`'s headless offscreen renderer.
//! By default it snapshots the local v1vid data directory (database, config,
//! stage scene/shaders) read-only into a temporary tree and renders that real
//! library. `--synthetic` switches to the deterministic generated fixture, and
//! `--data-dir` picks another data directory. Either way capture never needs
//! Wayland, a display server or an audio device.

use std::env;
use std::error::Error;
use std::fs;
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use iced::advanced::renderer::Headless;
use iced::{Settings, Size};
use iced_runtime::user_interface;

mod args;
mod art;
mod fixture;
mod program;
mod render;
mod snapshot;
#[cfg(test)]
mod tests;

use args::*;
use fixture::*;
use program::*;
use render::{capture_theme, render_headless};
use snapshot::snapshot_real_data;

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
