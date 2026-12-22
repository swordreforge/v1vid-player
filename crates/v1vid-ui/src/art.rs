//! Cover art prepared off the UI thread.
//!
//! Decoding a full-size cover takes long enough to hitch a frame, so the display
//! thumbnail, the palette and the blurred backdrop are all made on a worker
//! thread, starting from the same 480px thumbnail. The result is applied when it
//! arrives.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use iced::futures::channel::mpsc;
use iced::widget::image::Handle as ImageHandle;

use crate::background;
use crate::frost;
use crate::palette::{self, CoverPalette};
use crate::wall;

/// Cover path, its modification time (so an edited cover is prepared again)
/// and the top bar's blur radius. The radius is part of the key because a
/// result prepared for the old radius must not be applied to the new one.
pub type Key = (String, u64, u32);

/// One of the images produced for a prepared cover.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtLayer {
    /// The now-playing thumbnail.
    Thumb,
    /// The window-wide blurred backdrop.
    Frost,
    /// The top bar's own blurred backdrop.
    BarFrost,
}

#[derive(Debug, Clone)]
pub struct ArtResult {
    pub key: Key,
    pub palette: CoverPalette,
    pub frost: Option<ImageHandle>,
    /// The top bar's own backdrop, when it asks for a radius of its own.
    pub bar_frost: Option<ImageHandle>,
    pub thumb: Option<ImageHandle>,
}

/// Prepares `cover` on a worker thread; the single result is delivered on the
/// returned receiver, which then ends.
pub fn spawn(cover: String, key: Key) -> mpsc::UnboundedReceiver<ArtResult> {
    background::receiver(move || prepare(&cover, key))
}

fn prepare(cover: &str, key: Key) -> ArtResult {
    let thumb = wall::make_thumb(cover, false).map(|thumb| thumb.thumb);
    let source = thumb.as_ref().and_then(|path| path.to_str());

    // Radius 0 switches the bar backdrop off, and the window's own radius
    // needs no second image: it is already behind the bar.
    let bar_frost = match (key.2, source) {
        (0, _) | (_, None) => None,
        (radius, _) if radius == frost::WINDOW_BLUR as u32 => None,
        (radius, Some(source)) => {
            frost::backdrop(source, radius as f32).map(ImageHandle::from_path)
        }
    };

    ArtResult {
        key,
        palette: source
            .and_then(palette::extract)
            .unwrap_or_else(palette::fallback),
        frost: source
            .and_then(|source| frost::backdrop(source, frost::WINDOW_BLUR))
            .map(ImageHandle::from_path),
        bar_frost,
        thumb: thumb.map(ImageHandle::from_path),
    }
}

/// A temporary sibling for writing `target` before it is renamed into place.
///
/// Unique per call, so two threads building the same cache entry cannot
/// truncate each other's half-written file.
pub fn temp_path(target: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);

    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    target.with_extension(format!("{}.{id}.part", std::process::id()))
}
