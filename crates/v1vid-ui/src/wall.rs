use std::path::{Path, PathBuf};

use iced::futures::channel::mpsc;
use image::{DynamicImage, ImageFormat, RgbImage};
use v1vid_core::paths;

use crate::art::temp_path;

const THUMB_SIZE: u32 = 480;
const THUMB_WORKERS: usize = 4;
const MAX_CANDIDATES: usize = 3;

/// Average tile edge, kept independent of the window size.
const TILE_SIZE: f32 = 250.0;
/// Weight ceiling: a 400-track soundtrack competes like a 36-track album.
const MAX_WEIGHT: f32 = 6.0;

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

/// Cached 480px thumbnail of `cover`, generated on first use.
pub fn make_thumb(cover: &str) -> Option<PathBuf> {
    let target = thumb_path(cover)?;
    if target.exists() {
        return Some(target);
    }

    let thumb = fit(&image::open(cover).ok()?);
    std::fs::create_dir_all(target.parent()?).ok()?;

    let temporary = temp_path(&target);
    thumb.save_with_format(&temporary, ImageFormat::Jpeg).ok()?;
    std::fs::rename(&temporary, &target).ok()?;

    Some(target)
}

/// Builds thumbnails on a few worker threads.
///
/// Each album offers a few candidate covers (its tracks usually embed the same
/// art, but one of them may fail to decode); the first that decodes wins and
/// the result is reported under the album key.
pub fn spawn(
    albums: Vec<(String, Vec<String>)>,
) -> mpsc::UnboundedReceiver<(String, Option<PathBuf>)> {
    let (sender, receiver) = mpsc::unbounded();
    let workers = THUMB_WORKERS.min(albums.len().max(1));

    for worker in 0..workers {
        let sender = sender.clone();
        let share: Vec<(String, Vec<String>)> = albums
            .iter()
            .skip(worker)
            .step_by(workers)
            .cloned()
            .collect();

        std::thread::spawn(move || {
            for (key, candidates) in share {
                let thumb = candidates
                    .iter()
                    .take(MAX_CANDIDATES)
                    .find_map(|cover| make_thumb(cover));

                if sender.unbounded_send((key, thumb)).is_err() {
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
fn divide(
    items: &[(usize, &str, usize)],
    rect: (f32, f32, f32, f32),
    out: &mut Vec<(usize, Placement)>,
) {
    let (x, y, width, height) = rect;

    if items.len() == 1 {
        out.push((
            items[0].0,
            Placement {
                x,
                y,
                width,
                height,
            },
        ));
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
    let mut placed: Vec<(usize, Placement)> = Vec::with_capacity(counts.len());
    divide(&items, (0.0, 0.0, width, height), &mut placed);

    // Placements were produced in split order; restore input order by index.
    let empty = Placement {
        x: 0.0,
        y: 0.0,
        width: 0.0,
        height: 0.0,
    };
    let mut order: Vec<Placement> = vec![empty; counts.len()];
    for (index, placement) in placed {
        order[index] = placement;
    }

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
    fn big_albums_get_more_room_than_singles() {
        let counts = albums(&[40, 1, 1, 1]);
        let (placed, _) = pack(&counts, 1000.0);
        let biggest = placed[0].width * placed[0].height;
        let smallest = placed[1].width * placed[1].height;

        assert!(biggest > smallest * 2.0, "{biggest} vs {smallest}");
    }
}
