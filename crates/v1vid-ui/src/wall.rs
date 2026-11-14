use std::path::{Path, PathBuf};

use iced::futures::channel::mpsc;
use image::{ImageFormat, imageops::FilterType};
use v1vid_core::paths;

const THUMB_SIZE: u32 = 480;
const THUMB_WORKERS: usize = 4;
const MAX_CANDIDATES: usize = 3;

pub const GAP: f32 = 8.0;
const MIN_TILE: f32 = 190.0;

pub struct Placement {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

pub fn thumb_path(cover: &str) -> Option<PathBuf> {
    let stem = Path::new(cover).file_stem()?.to_str()?;
    Some(
        paths::cache_dir()
            .join("thumbs")
            .join(format!("{stem}.jpg")),
    )
}

fn make_thumb(cover: &str) -> Option<PathBuf> {
    let target = thumb_path(cover)?;
    if target.exists() {
        return Some(target);
    }

    std::fs::create_dir_all(target.parent()?).ok()?;

    let thumb = image::open(cover)
        .ok()?
        .thumbnail(THUMB_SIZE, THUMB_SIZE)
        .resize(THUMB_SIZE, THUMB_SIZE, FilterType::Triangle)
        .to_rgb8();

    let temporary = target.with_extension("part");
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

fn shape(count: usize, columns: usize) -> (usize, f32) {
    match count {
        12.. => (columns.min(3), 1.5),
        6.. => (columns.min(2), 2.0),
        3.. => (1, 1.5),
        _ => (1, 1.0),
    }
}

/// Packs albums into a skyline layout and returns every tile's position and
/// the total height.
///
/// The result depends only on the order and sizes of the albums, so the wall
/// stays put between frames and rescans.
pub fn pack(counts: &[usize], width: f32) -> (Vec<Placement>, f32) {
    let columns = (((width + GAP) / (MIN_TILE + GAP)).floor() as usize).clamp(2, 10);
    let unit = (width - GAP * (columns as f32 - 1.0)) / columns as f32;

    let mut heights = vec![0.0_f32; columns];
    let mut placements = Vec::with_capacity(counts.len());

    for &count in counts {
        let (span, rows) = shape(count, columns);
        let tile_width = span as f32 * unit + (span as f32 - 1.0) * GAP;
        let tile_height = rows * unit + (rows - 1.0) * GAP;

        let mut best = (0_usize, f32::MAX, f32::MAX);
        for start in 0..=columns - span {
            let slice = &heights[start..start + span];
            let top = slice.iter().copied().fold(0.0_f32, f32::max);
            let waste: f32 = slice.iter().map(|height| top - height).sum();

            if top < best.1 - 0.5 || ((top - best.1).abs() <= 0.5 && waste < best.2) {
                best = (start, top, waste);
            }
        }

        let (start, top, _) = best;
        placements.push(Placement {
            x: start as f32 * (unit + GAP),
            y: top,
            width: tile_width,
            height: tile_height,
        });

        for height in &mut heights[start..start + span] {
            *height = top + tile_height + GAP;
        }
    }

    let total = heights.iter().copied().fold(0.0_f32, f32::max) - GAP;
    (placements, total.max(0.0))
}
