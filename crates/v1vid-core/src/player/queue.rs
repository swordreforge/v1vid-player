//! Playback queue state.
//!
//! Kept free of audio and IO so the progression rules (manual next/previous,
//! end-of-track advance and loop modes) can be exercised on their own.

use std::sync::Arc;

use crate::model::{LoopMode, Track};

pub(super) struct QueueState {
    /// Shared queue entries: moving to the next track and mirroring the queue
    /// to the player state only bumps reference counts instead of cloning
    /// every `Track` (and its strings) for every transition.
    pub(super) tracks: Arc<[Arc<Track>]>,
    index: usize,
}

impl Default for QueueState {
    fn default() -> Self {
        Self {
            tracks: Arc::from([]),
            index: 0,
        }
    }
}

impl QueueState {
    pub(super) fn set(&mut self, tracks: Vec<Arc<Track>>, index: usize) {
        self.tracks = tracks.into();
        self.index = if self.tracks.is_empty() {
            0
        } else {
            index.min(self.tracks.len() - 1)
        };
    }

    pub(super) fn set_single(&mut self, track: Arc<Track>) {
        self.tracks = vec![track].into();
        self.index = 0;
    }

    /// Replaces an idle queue while keeping its current index when possible.
    pub(super) fn replace(&mut self, tracks: Arc<[Arc<Track>]>, index: usize) {
        self.tracks = tracks;
        self.index = if self.tracks.is_empty() {
            0
        } else {
            index.min(self.tracks.len() - 1)
        };
    }

    pub(super) fn jump(&mut self, index: usize) -> Option<Arc<Track>> {
        if index >= self.tracks.len() {
            return None;
        }
        self.index = index;
        self.current().cloned()
    }

    pub(super) fn current(&self) -> Option<&Arc<Track>> {
        self.tracks.get(self.index)
    }

    pub(super) fn info(&self) -> (usize, usize) {
        (self.tracks.len(), self.index)
    }

    pub(super) fn next(&mut self, mode: LoopMode) -> Option<Arc<Track>> {
        if self.tracks.is_empty() {
            return None;
        }

        if self.index + 1 < self.tracks.len() {
            self.index += 1;
            self.current().cloned()
        } else if matches!(mode, LoopMode::All | LoopMode::One) {
            self.index = 0;
            self.current().cloned()
        } else {
            None
        }
    }

    pub(super) fn previous(&mut self, mode: LoopMode) -> Option<Arc<Track>> {
        if self.tracks.is_empty() {
            return None;
        }

        if self.index > 0 {
            self.index -= 1;
        } else if matches!(mode, LoopMode::All | LoopMode::One) {
            self.index = self.tracks.len() - 1;
        }

        self.current().cloned()
    }

    pub(super) fn advance_on_eof(&mut self, mode: LoopMode) -> Option<Arc<Track>> {
        if self.tracks.is_empty() {
            return None;
        }

        match mode {
            LoopMode::One => self.current().cloned(),
            LoopMode::All => {
                self.index = (self.index + 1) % self.tracks.len();
                self.current().cloned()
            }
            // `Off` means "play this track once and stop". Manual next /
            // previous still walks the queue; only automatic end-of-track
            // advance is suppressed.
            LoopMode::Off => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(name: &str) -> Arc<Track> {
        Arc::new(Track {
            path: name.into(),
            title: name.into(),
            ..Default::default()
        })
    }

    #[test]
    fn advancing_reuses_track_allocations() {
        let mut queue = QueueState::default();
        queue.set(vec![track("a"), track("b")], 0);
        let first = Arc::as_ptr(queue.current().unwrap());
        let second = queue.next(LoopMode::Off).unwrap();
        assert_eq!(second.title, "b");
        let second_stored = queue.current().unwrap();
        assert!(Arc::ptr_eq(&second, second_stored));
        assert_ne!(first, Arc::as_ptr(second_stored));
    }

    #[test]
    fn queue_advances_and_wraps() {
        let mut queue = QueueState::default();
        queue.set(vec![track("a"), track("b")], 0);

        assert_eq!(queue.next(LoopMode::Off).unwrap().title, "b");
        assert!(queue.next(LoopMode::Off).is_none());

        queue.set(vec![track("a"), track("b")], 1);
        assert_eq!(queue.next(LoopMode::All).unwrap().title, "a");
        assert_eq!(queue.advance_on_eof(LoopMode::One).unwrap().title, "a");
    }

    #[test]
    fn loop_off_stops_at_the_end_of_the_current_track() {
        let mut queue = QueueState::default();
        queue.set(vec![track("a"), track("b")], 0);

        // This is the CUE-span regression: a multi-track single file must not
        // silently walk into the next span when loop is off.
        assert!(queue.advance_on_eof(LoopMode::Off).is_none());
        assert_eq!(queue.info(), (2, 0));
    }

    #[test]
    fn loop_all_wraps_at_the_end() {
        let mut queue = QueueState::default();
        queue.set(vec![track("a"), track("b")], 1);

        assert_eq!(queue.advance_on_eof(LoopMode::All).unwrap().title, "a");
        assert_eq!(queue.info(), (2, 0));
    }

    #[test]
    fn queue_jump_moves_index_and_rejects_out_of_range() {
        let mut queue = QueueState::default();
        queue.set(vec![track("a"), track("b"), track("c")], 0);

        assert_eq!(queue.jump(2).unwrap().title, "c");
        assert_eq!(queue.info(), (3, 2));
        assert!(queue.jump(3).is_none());
        assert_eq!(queue.info(), (3, 2));
    }
}
