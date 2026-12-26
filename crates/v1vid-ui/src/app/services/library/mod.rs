//! Library refresh, filtering and album playback actions.

mod albums;
mod prepare;
mod scan;
mod sync;
mod thumbs;

pub(crate) use prepare::{LibraryPrepared, prepare_library};

#[cfg(test)]
use scan::scan_finished;
#[cfg(test)]
use sync::{contains_lower, track_matches};
#[cfg(test)]
use thumbs::{WALL_PREWARM_MARGIN, WALL_WARM_LIMIT};

#[cfg(test)]
mod tests;
