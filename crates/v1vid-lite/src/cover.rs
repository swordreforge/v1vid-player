//! Cover decoding on a persistent worker.
//!
//! The full UI already caches 480 px JPEG thumbnails under `thumbs-v2`. Reusing
//! that cache first avoids decoding full-size embedded art on old machines;
//! cold covers are decoded with taut's own decoders and downscaled off the UI
//! thread before being handed to `Ui::add_picture`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::thread;

use v1vid_core::paths;

use crate::worker::Event;

/// Matches the cached `thumbs-v2` side and keeps the player cover modest on
/// old GPUs/CPUs while still looking sharp at 2x scale.
const MAX_COVER_SIDE: usize = 480;

#[derive(Debug)]
pub struct CoverCommand {
    pub key: String,
    pub path: String,
}

pub fn spawn_worker(
    events: taut::Sender<Event>,
    commands: Receiver<CoverCommand>,
    stop: Arc<AtomicBool>,
) {
    if let Err(error) = thread::Builder::new()
        .name("v1vid-lite-cover".into())
        .spawn(move || run(events, commands, stop))
    {
        eprintln!("v1vid-lite: cannot start cover worker: {error}");
    }
}

fn run(events: taut::Sender<Event>, commands: Receiver<CoverCommand>, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::Relaxed) {
        let Ok(mut request) = commands.recv() else {
            break;
        };

        // Track skipping can enqueue several requests while one cover is being
        // decoded. Decode only the newest queued request; stale answers are
        // ignored by the UI by key in any case.
        while let Ok(newer) = commands.try_recv() {
            request = newer;
        }

        let picture = decode_cover(&request.path);
        events.send(Event::Cover {
            key: request.key,
            picture,
        });
    }
}

fn decode_cover(path: &str) -> Option<(usize, Vec<u32>)> {
    if path.trim().is_empty() {
        return None;
    }

    let source = cached_thumb(path).unwrap_or_else(|| PathBuf::from(path));
    let bytes = std::fs::read(source).ok()?;
    let (width, pixels) = decode_bytes(&bytes)?;
    if width == 0 || pixels.len() % width != 0 {
        return None;
    }
    Some(fit_cover(width, pixels, MAX_COVER_SIDE))
}

/// The full UI's cached thumbnail, when it already exists. Reading it costs
/// one small JPEG decode instead of opening and resizing a multi-megabyte
/// embedded cover.
fn cached_thumb(cover: &str) -> Option<PathBuf> {
    let stem = Path::new(cover).file_stem()?.to_str()?;
    let thumb = paths::cache_dir()
        .join("thumbs-v2")
        .join(format!("{stem}.jpg"));
    thumb.is_file().then_some(thumb)
}

fn decode_bytes(bytes: &[u8]) -> Option<(usize, Vec<u32>)> {
    if bytes.is_empty() {
        return None;
    }
    if bytes.starts_with(&[0xff, 0xd8]) {
        taut::jpeg::decode(bytes)
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        taut::png::decode(bytes)
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        taut::webp::decode(bytes)
    } else if bytes.starts_with(b"GIF8") {
        taut::gif::decode(bytes)
    } else if bytes.starts_with(b"BM") {
        taut::bmp::decode(bytes)
    } else {
        taut::jpeg::decode(bytes)
            .or_else(|| taut::png::decode(bytes))
            .or_else(|| taut::webp::decode(bytes))
            .or_else(|| taut::gif::decode(bytes))
            .or_else(|| taut::bmp::decode(bytes))
    }
}

/// Box-average downscale used only for oversized covers. The decoder gives
/// `0xAARRGGBB` pixels; averaging each covered source rectangle keeps the
/// cover readable without allocating a second full-size image or pulling in
/// an image-scaling dependency.
fn fit_cover(width: usize, pixels: Vec<u32>, limit: usize) -> (usize, Vec<u32>) {
    let height = pixels.len() / width;
    if width <= limit && height <= limit {
        return (width, pixels);
    }

    let scale = limit as f32 / width.max(height) as f32;
    let new_width = ((width as f32 * scale).round() as usize).max(1);
    let new_height = ((height as f32 * scale).round() as usize).max(1);
    let mut out = vec![0u32; new_width * new_height];

    for oy in 0..new_height {
        let y0 = oy * height / new_height;
        let y1 = (((oy + 1) * height / new_height).max(y0 + 1)).min(height);
        for ox in 0..new_width {
            let x0 = ox * width / new_width;
            let x1 = (((ox + 1) * width / new_width).max(x0 + 1)).min(width);
            let mut sum = [0u64; 4];
            let mut count = 0u64;
            for y in y0..y1 {
                let row = y * width;
                for x in x0..x1 {
                    let pixel = pixels[row + x];
                    sum[0] += u64::from((pixel >> 24) & 0xff);
                    sum[1] += u64::from((pixel >> 16) & 0xff);
                    sum[2] += u64::from((pixel >> 8) & 0xff);
                    sum[3] += u64::from(pixel & 0xff);
                    count += 1;
                }
            }
            let count = count.max(1);
            let channel = |part: u64| (part / count).min(255) as u32;
            out[oy * new_width + ox] = channel(sum[0]) << 24
                | channel(sum[1]) << 16
                | channel(sum[2]) << 8
                | channel(sum[3]);
        }
    }

    (new_width, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_cover_keeps_small_images_and_downsizes_large_ones() {
        assert_eq!(fit_cover(2, vec![0; 4], 4), (2, vec![0; 4]));

        let red = 0xffff_0000u32;
        let resized = fit_cover(4, vec![red; 16], 2);
        assert_eq!(resized, (2, vec![red; 4]));
    }
}
