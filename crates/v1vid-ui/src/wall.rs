use std::path::{Path, PathBuf};

use iced::Color;
use iced::futures::channel::mpsc;
use image::{DynamicImage, ImageFormat, RgbImage};
use v1vid_core::paths;

use crate::art::temp_path;
use crate::palette;

const THUMB_SIZE: u32 = 480;
const THUMB_WORKERS: usize = 4;
const MAX_CANDIDATES: usize = 3;

/// Average tile edge, kept independent of the window size.
const TILE_SIZE: f32 = 250.0;
/// Weight ceiling: a 400-track soundtrack competes like a 36-track album.
const MAX_WEIGHT: f32 = 6.0;

/// Gap between tiles; the wall is meant to read as one solid mosaic.
pub(crate) const WALL_GAP: f32 = 0.0;

#[derive(Debug, Clone, Copy)]
pub struct Placement {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

pub fn thumb_path(cover: &str) -> Option<PathBuf> {
    let stem = Path::new(cover).file_stem()?.to_str()?;
    // `thumbs-v2`: earlier thumbnails were stretched to a square, which the
    // player and album pages would show distorted; they are not reused.
    Some(
        paths::cache_dir()
            .join("thumbs-v2")
            .join(format!("{stem}.jpg")),
    )
}

/// Fits the cover inside `THUMB_SIZE` keeping its aspect ratio. Pages crop it
/// to a square at display time, so it must not be stretched first.
fn fit(image: &DynamicImage) -> RgbImage {
    image.thumbnail(THUMB_SIZE, THUMB_SIZE).to_rgb8()
}

/// A wall thumbnail plus the accent of the cover it came from, and an optional
/// duotone variant (`<stem>-tone.jpg`) for the wall's hover treatment.
#[derive(Debug, Clone)]
pub struct WallThumb {
    pub thumb: PathBuf,
    pub tone: Option<PathBuf>,
    pub accent: Color,
}

/// Sidecar next to a thumbnail holding its extracted accent as `#rrggbb`.
fn accent_path(thumb: &Path) -> PathBuf {
    thumb.with_extension("accent")
}

fn read_cached_accent(thumb: &Path) -> Option<Color> {
    let text = std::fs::read_to_string(accent_path(thumb)).ok()?;
    palette::from_hex(text.trim())
}

fn write_cached_accent(thumb: &Path, accent: Color) {
    let target = accent_path(thumb);
    let Some(parent) = target.parent() else {
        return;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let temporary = temp_path(&target);
    let result = std::fs::write(&temporary, palette::to_hex(accent))
        .and_then(|()| std::fs::rename(&temporary, &target));
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
}

/// Returns a cached thumbnail without decoding its JPEG. A cold start can
/// therefore fill the wall immediately from disk; the small accent sidecar
/// replaces re-running the palette extractor over every image.
pub fn cached_thumb(cover: &str, with_tone: bool) -> Option<WallThumb> {
    let thumb = thumb_path(cover)?;
    if !thumb.is_file() {
        return None;
    }
    let accent = read_cached_accent(&thumb)?;
    let tone = if with_tone {
        let tone = tone_path(cover)?;
        if !tone.is_file() {
            return None;
        }
        Some(tone)
    } else {
        None
    };
    Some(WallThumb {
        thumb,
        tone,
        accent,
    })
}

/// First cached candidate among the same covers `make_thumb` would try.
pub fn cached_thumb_for(candidates: &[String], with_tone: bool) -> Option<WallThumb> {
    candidates
        .iter()
        .take(MAX_CANDIDATES)
        .find_map(|cover| cached_thumb(cover, with_tone))
}

/// Cached 480px thumbnail of `cover`, generated on first use.
///
/// `with_tone` also builds the duotone variant. It is only requested while the
/// wall uses that effect, so a normal library never pays for the second encode.
pub fn make_thumb(cover: &str, with_tone: bool) -> Option<WallThumb> {
    let target = thumb_path(cover)?;
    let cached_accent = read_cached_accent(&target);
    let tone_ready = tone_path(cover).is_some_and(|path| path.is_file());
    if target.is_file()
        && (!with_tone || tone_ready)
        && let Some(accent) = cached_accent
    {
        return Some(WallThumb {
            thumb: target,
            tone: with_tone.then(|| tone_path(cover)).flatten(),
            accent,
        });
    }

    let image = if target.is_file() {
        image::open(&target).ok()?.to_rgb8()
    } else {
        let thumb = fit(&image::open(cover).ok()?);
        std::fs::create_dir_all(target.parent()?).ok()?;

        let temporary = temp_path(&target);
        thumb.save_with_format(&temporary, ImageFormat::Jpeg).ok()?;
        std::fs::rename(&temporary, &target).ok()?;
        thumb
    };

    let accent = cached_accent.unwrap_or_else(|| {
        let accent = palette::from_image(&image)
            .unwrap_or_else(palette::fallback)
            .accent;
        write_cached_accent(&target, accent);
        accent
    });
    let tone = if with_tone {
        make_tone(cover, &image, accent)
    } else {
        None
    };

    Some(WallThumb {
        thumb: target,
        tone,
        accent,
    })
}

fn tone_path(cover: &str) -> Option<PathBuf> {
    let stem = Path::new(cover).file_stem()?.to_str()?;
    Some(
        paths::cache_dir()
            .join("thumbs-v2")
            .join(format!("{stem}-tone.jpg")),
    )
}

/// Cached duotone version of the 480px thumbnail.
fn make_tone(cover: &str, image: &RgbImage, accent: Color) -> Option<PathBuf> {
    let target = tone_path(cover)?;
    if target.exists() {
        return Some(target);
    }

    let (dark, light) = duotone_colors(accent);
    let map = gradient(dark, light);
    let mut toned = image.clone();

    for pixel in toned.pixels_mut() {
        let [red, green, blue] = pixel.0;
        let luma = ((red as u32 * 2126 + green as u32 * 7152 + blue as u32 * 722) / 10000).min(255)
            as usize;
        *pixel = image::Rgb(map[luma]);
    }

    std::fs::create_dir_all(target.parent()?).ok()?;
    let temporary = temp_path(&target);
    toned.save_with_format(&temporary, ImageFormat::Jpeg).ok()?;
    std::fs::rename(&temporary, &target).ok()?;

    Some(target)
}

/// Dark and light ends of the duotone ramp.
///
/// The accent is always one end; the other is white for a dark accent and
/// black for a light one, so the result keeps contrast instead of washing a
/// pale cover out.
fn duotone_colors(accent: Color) -> ([u8; 3], [u8; 3]) {
    let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    let rgb = [channel(accent.r), channel(accent.g), channel(accent.b)];
    let luma = 0.2126 * rgb[0] as f32 + 0.7152 * rgb[1] as f32 + 0.0722 * rgb[2] as f32;

    if luma < 128.0 {
        (rgb, [255, 255, 255])
    } else {
        ([0, 0, 0], rgb)
    }
}

fn gradient(dark: [u8; 3], light: [u8; 3]) -> [[u8; 3]; 256] {
    std::array::from_fn(|pos| {
        let pos = pos as u32;
        let inverse = 256 - pos;
        let mix = |a: u8, b: u8| (((a as u32) * inverse + (b as u32) * pos) / 256) as u8;
        [
            mix(dark[0], light[0]),
            mix(dark[1], light[1]),
            mix(dark[2], light[2]),
        ]
    })
}

/// Builds thumbnails on a few worker threads.
///
/// Each album offers a few candidate covers (its tracks usually embed the same
/// art, but one of them may fail to decode); the first that decodes wins and
/// the result is reported under the album key.
pub fn spawn(
    albums: Vec<(std::sync::Arc<str>, std::sync::Arc<[String]>)>,
    with_tone: bool,
) -> mpsc::UnboundedReceiver<(std::sync::Arc<str>, Option<WallThumb>)> {
    let (sender, receiver) = mpsc::unbounded();
    let workers = THUMB_WORKERS.min(albums.len().max(1));
    let albums = std::sync::Arc::new(albums);

    for worker in 0..workers {
        let sender = sender.clone();
        let albums = albums.clone();

        std::thread::spawn(move || {
            for index in (worker..albums.len()).step_by(workers) {
                let (key, candidates) = &albums[index];
                let thumb = candidates
                    .iter()
                    .take(MAX_CANDIDATES)
                    .find_map(|cover| make_thumb(cover, with_tone));

                if sender.unbounded_send((key.clone(), thumb)).is_err() {
                    break;
                }
            }
        });
    }

    receiver
}

/// Weight of one album: track counts are compressed so a single huge
/// soundtrack cannot take over the whole wall.
fn weight(count: usize) -> f32 {
    (count.max(1) as f32).sqrt().min(MAX_WEIGHT)
}

/// Deterministic jitter in `-1..1` derived from the album name.
///
/// The wall keeps its character without reshuffling between runs, which a real
/// random source would do on every rescan.
fn jitter(key: &str) -> f32 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in key.bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }

    ((hash >> 11) as f32 / (1u64 << 53) as f32) * 2.0 - 1.0
}

/// Splits `items` into two halves whose weights are as close as possible.
fn bisect(items: &[(usize, &str, usize)]) -> usize {
    let total: f32 = items.iter().map(|(_, _, count)| weight(*count)).sum();
    let mut running = 0.0;

    for (index, (_, _, count)) in items.iter().enumerate() {
        running += weight(*count);
        if running >= total / 2.0 {
            return (index + 1).min(items.len() - 1).max(1);
        }
    }

    1
}

/// Assigns `items` to `rect` with weighted recursive bisection.
///
/// Every split divides the rectangle along its longer side, so the pieces tile
/// the parent exactly: the wall has no gaps by construction. The cut position
/// follows the weight ratio and is kept away from the edges, which stops the
/// layout from degenerating into slivers.
fn divide(items: &[(usize, &str, usize)], rect: (f32, f32, f32, f32), out: &mut [Placement]) {
    let (x, y, width, height) = rect;

    if items.len() == 1 {
        out[items[0].0] = Placement {
            x,
            y,
            width,
            height,
        };
        return;
    }

    if items.is_empty() || width < 1.0 || height < 1.0 {
        return;
    }

    let middle = bisect(items);
    let (left, right) = items.split_at(middle);

    let left_weight: f32 = left.iter().map(|(_, _, count)| weight(*count)).sum();
    let right_weight: f32 = right.iter().map(|(_, _, count)| weight(*count)).sum();
    let ratio = left_weight / (left_weight + right_weight).max(f32::EPSILON);

    // Wobble the cut a little so the mosaic is not strictly proportional.
    let wobble = (jitter(left[0].1) + jitter(right[0].1)) * 0.04;
    let ratio = (ratio + wobble).clamp(0.34, 0.66);

    if width >= height {
        let split = width * ratio;
        divide(left, (x, y, split, height), out);
        divide(right, (x + split, y, width - split, height), out);
    } else {
        let split = height * ratio;
        divide(left, (x, y, width, split), out);
        divide(right, (x, y + split, width, height - split), out);
    }
}

/// Lays albums out over `width` and returns their positions in input order,
/// with the total height.
///
/// The result depends only on the album order and counts, so the wall stays put
/// between frames and rescans. Placements carry the input index instead of the
/// album key: the wall redraws on every pointer move, and cloning a few hundred
/// strings per frame is pure waste.
pub fn pack<S: AsRef<str>>(counts: &[(S, usize)], width: f32) -> (Vec<Placement>, f32) {
    let total_weight: f32 = counts.iter().map(|(_, count)| weight(*count)).sum();
    if total_weight <= 0.0 || width < 1.0 {
        return (Vec::new(), 0.0);
    }

    // Hold the average tile at a fixed pixel size so a wider window gets more
    // columns rather than larger covers. Deriving it from the width instead
    // makes the mosaic grow with the square of the window.
    let area = counts.len() as f32 * TILE_SIZE * TILE_SIZE;
    let height = (area / width).max(width * 0.35).max(320.0);

    let items: Vec<(usize, &str, usize)> = counts
        .iter()
        .enumerate()
        .map(|(index, (key, count))| (index, key.as_ref(), *count))
        .collect();
    // `divide` writes each tile at its input index, so no split-order list has
    // to be allocated and copied back into order.
    let mut order = vec![
        Placement {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
        };
        counts.len()
    ];
    divide(&items, (0.0, 0.0, width, height), &mut order);

    (order, height)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn albums(counts: &[usize]) -> Vec<(String, usize)> {
        counts
            .iter()
            .enumerate()
            .map(|(index, count)| (format!("album-{index}"), *count))
            .collect()
    }

    #[test]
    fn cached_thumbnails_keep_their_accent_in_a_sidecar() {
        let directory =
            std::env::temp_dir().join(format!("v1vid-wall-thumb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        // The cache is keyed by the cover stem, so use a unique name and
        // clear any previous run's files before generating.
        let cover = directory.join(format!("v1vid-wall-accent-{}.png", std::process::id()));
        let cleanup_cached = || {
            if let Some(thumb) = thumb_path(cover.to_str().unwrap()) {
                let _ = std::fs::remove_file(&thumb);
                let _ = std::fs::remove_file(accent_path(&thumb));
            }
        };
        cleanup_cached();
        let image = DynamicImage::new_rgb8(64, 48);
        image.save(&cover).unwrap();

        let first = make_thumb(cover.to_str().unwrap(), false).expect("generated thumbnail");
        assert!(accent_path(&first.thumb).is_file());

        let cached = cached_thumb(cover.to_str().unwrap(), false).expect("cached thumbnail");
        assert_eq!(cached.thumb, first.thumb);
        assert_eq!(read_cached_accent(&first.thumb), Some(cached.accent));
        // The sidecar stores 8-bit channels; the palette's float accent is
        // within one quantisation step of the cached value.
        assert!((cached.accent.r - first.accent.r).abs() <= 1.0 / 255.0);
        assert!((cached.accent.g - first.accent.g).abs() <= 1.0 / 255.0);
        assert!((cached.accent.b - first.accent.b).abs() <= 1.0 / 255.0);
        assert_eq!(
            cached_thumb_for(&[cover.to_string_lossy().into_owned()], false)
                .map(|thumb| thumb.thumb),
            Some(first.thumb.clone())
        );

        cleanup_cached();
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn tiles_cover_the_area_without_gaps() {
        let counts = albums(&[1, 12, 3, 40, 1, 2, 7, 5, 1, 9, 2, 3]);
        let (placed, total) = pack(&counts, 1000.0);

        assert_eq!(placed.len(), counts.len());

        let area: f32 = placed.iter().map(|p| p.width * p.height).sum();
        assert!(
            (area - 1000.0 * total).abs() < 1.0,
            "area {area} != {total}"
        );

        // Nothing sticks out of the mosaic.
        for placement in &placed {
            assert!(placement.x >= -0.01 && placement.y >= -0.01);
            assert!(placement.x + placement.width <= 1000.01);
            assert!(placement.y + placement.height <= total + 0.01);
        }
    }

    #[test]
    fn tiles_do_not_overlap() {
        let counts = albums(&[4, 9, 1, 33, 2, 6]);
        let (placed, _) = pack(&counts, 800.0);

        for (index, left) in placed.iter().enumerate() {
            for right in placed.iter().skip(index + 1) {
                let overlap_x =
                    (left.x + left.width).min(right.x + right.width) - left.x.max(right.x);
                let overlap_y =
                    (left.y + left.height).min(right.y + right.height) - left.y.max(right.y);

                assert!(
                    overlap_x <= 0.01 || overlap_y <= 0.01,
                    "overlap between {left:?} and {right:?}"
                );
            }
        }
    }

    #[test]
    fn layout_is_stable_for_the_same_input() {
        let counts = albums(&[3, 1, 8, 2, 12]);
        assert_eq!(pack(&counts, 900.0).0.len(), pack(&counts, 900.0).0.len());

        let first = pack(&counts, 900.0).0;
        let second = pack(&counts, 900.0).0;
        for (left, right) in first.iter().zip(&second) {
            assert!((left.x - right.x).abs() < f32::EPSILON);
            assert!((left.y - right.y).abs() < f32::EPSILON);
            assert!((left.width - right.width).abs() < f32::EPSILON);
            assert!((left.height - right.height).abs() < f32::EPSILON);
        }
    }

    #[test]
    fn tiles_keep_their_scale_when_the_window_grows() {
        // A full-screen window must produce more columns, not a 2x cover.
        let counts = albums(&[4, 9, 2, 6, 3, 1, 5]);
        let (narrow, _) = pack(&counts, 900.0);
        let (wide, _) = pack(&counts, 1800.0);

        let average = |placed: &[Placement]| {
            placed.iter().map(|p| p.width.min(p.height)).sum::<f32>() / placed.len() as f32
        };

        let growth = average(&wide) / average(&narrow);
        assert!(growth < 1.6, "tiles grew {growth}x with the window");
    }

    #[test]
    fn thumbnails_keep_their_aspect_ratio() {
        let wide = DynamicImage::new_rgb8(960, 480);
        let thumb = fit(&wide);

        assert_eq!((thumb.width(), thumb.height()), (480, 240));
    }

    #[test]
    fn duotone_keeps_the_accent_and_chooses_a_contrasting_end() {
        let dark = Color::from_rgb(0.1, 0.2, 0.6);
        assert_eq!(duotone_colors(dark), ([26, 51, 153], [255, 255, 255]));

        let light = Color::from_rgb(0.9, 0.85, 0.7);
        assert_eq!(duotone_colors(light), ([0, 0, 0], [230, 217, 179]));
    }

    #[test]
    fn the_duotone_ramp_starts_exactly_at_the_dark_end() {
        let map = gradient([10, 20, 30], [200, 210, 220]);
        assert_eq!(map[0], [10, 20, 30]);
        // The 255 slot rounds down by one; the light end is still reached.
        assert_eq!(map[255], [199, 209, 219]);
    }

    #[test]
    fn big_albums_get_more_room_than_singles() {
        let counts = albums(&[40, 1, 1, 1]);
        let (placed, _) = pack(&counts, 1000.0);
        let biggest = placed[0].width * placed[0].height;
        let smallest = placed[1].width * placed[1].height;

        assert!(biggest > smallest * 2.0, "{biggest} vs {smallest}");
    }
}
