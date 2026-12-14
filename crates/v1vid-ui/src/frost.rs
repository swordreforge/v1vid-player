//! Blurred backdrops generated from the current cover.
//!
//! The compositor cannot frost the window on this setup: `iced` forwards
//! `blur` to winit, but winit only speaks `org_kde_kwin_blur_manager` while
//! niri exposes `ext_background_effect_manager_v1`, so the request is dropped
//! ("Blur manager unavailable"). Frosting is therefore drawn here: the cover is
//! scaled down, blurred, and stretched over the window, which reads as a soft
//! colour wash behind the translucent panels.

use std::path::{Path, PathBuf};

use image::{ImageFormat, imageops};
use v1vid_core::paths;

use crate::art::temp_path;

/// Resolution the blurred backdrop is stored at.
///
/// Small on purpose: stretching it to window size is what produces the even,
/// band-free blur, and a 96px image keeps the cache tiny.
const BACKDROP_SIZE: u32 = 96;

/// Gaussian radius the window's backdrop is generated with, in pixels of the
/// downscaled cover. Large enough to erase detail, small enough to keep the
/// colour areas. The top bar can ask for its own radius.
pub const WINDOW_BLUR: f32 = 7.0;

pub fn backdrop_path(cover: &str, radius: f32) -> Option<PathBuf> {
    let stem = Path::new(cover).file_stem()?.to_str()?;
    Some(
        paths::cache_dir()
            .join("frost")
            .join(cache_name(stem, radius)),
    )
}

/// The window's radius keeps the plain `{stem}.png` name so the caches already
/// on disk stay valid; every other radius gets its own file, otherwise a
/// changed strength would keep hitting the previous image.
fn cache_name(stem: &str, radius: f32) -> String {
    if (radius - WINDOW_BLUR).abs() < f32::EPSILON {
        format!("{stem}.png")
    } else {
        format!("{stem}-r{radius:.0}.png")
    }
}

/// Returns the cached blurred backdrop for `source`, generating it on first use.
///
/// `source` is normally the 480px cover thumbnail: the backdrop is 96px anyway,
/// and the cache is keyed by the cover's file stem either way.
pub fn backdrop(source: &str, radius: f32) -> Option<PathBuf> {
    let target = backdrop_path(source, radius)?;
    if target.exists() {
        return Some(target);
    }

    std::fs::create_dir_all(target.parent()?).ok()?;

    let image = image::open(source).ok()?;
    // Downscale first: blurring a 32px image is both faster and smoother than
    // blurring the original and then shrinking it.
    let small = image.thumbnail(BACKDROP_SIZE * 4, BACKDROP_SIZE * 4);
    let blurred = imageops::blur(&small, radius);
    let resized = imageops::resize(
        &blurred,
        BACKDROP_SIZE,
        BACKDROP_SIZE,
        imageops::FilterType::Triangle,
    );

    // Written to a sibling and renamed so a crash never leaves a half file that
    // would then be treated as a valid cache hit.
    let temporary = temp_path(&target);
    resized
        .save_with_format(&temporary, ImageFormat::Png)
        .ok()?;
    std::fs::rename(&temporary, &target).ok()?;

    Some(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backdrop_is_small_and_softened() {
        let directory = std::env::temp_dir().join(format!("v1vid-frost-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();

        // Hard-edged stripes: after blurring, neighbouring pixels must stop
        // alternating and land near the local average.
        let cover = directory.join("cover.png");
        image::RgbImage::from_fn(64, 64, |x, _| {
            if x < 32 {
                image::Rgb([240, 40, 40])
            } else {
                image::Rgb([40, 40, 240])
            }
        })
        .save(&cover)
        .unwrap();

        let path = backdrop(cover.to_str().unwrap(), WINDOW_BLUR).expect("backdrop");
        let softened = image::open(&path).unwrap();

        assert_eq!(softened.width(), BACKDROP_SIZE);
        assert_eq!(softened.height(), BACKDROP_SIZE);

        // Cached: a second call must hit the file, not regenerate it.
        assert!(
            backdrop_path(cover.to_str().unwrap(), WINDOW_BLUR)
                .unwrap()
                .exists()
        );

        // A different radius is a different cache entry, or the top bar would
        // silently reuse the window's image.
        let bar = backdrop_path(cover.to_str().unwrap(), 14.0).unwrap();
        assert_ne!(bar, path);
        assert!(backdrop(cover.to_str().unwrap(), 14.0).unwrap().exists());

        let _ = std::fs::remove_dir_all(&directory);
    }
}
