//! Lyrics stage: scene runtime, layout and rendering.
//!
//! This module is a leaf. It knows about `v1vid_core` lyrics and iced types,
//! not about `App`, so the main window and the `lyrics` process can both host
//! it. See `docs/lyrics-stage.md`.

pub mod render;
pub mod scene;
pub mod spring;
pub mod timeline;

use v1vid_core::lyrics::LyricDoc;

use scene::Scene;
use timeline::{Cursor, LineTimeline, Timeline};

/// Everything the stage keeps between frames: the scene and the tokens of the
/// current document. Rendering reads this; nothing here knows about `App`.
#[derive(Default)]
pub struct StageState {
    scene: Scene,
    timeline: Timeline,
}

impl StageState {
    pub fn scene(&self) -> &Scene {
        &self.scene
    }

    /// Rebuilds the token timeline. Called when the lyric document changes, not
    /// per frame.
    pub fn sync(&mut self, doc: Option<&LyricDoc>) {
        self.timeline = doc.map(Timeline::new).unwrap_or_default();
    }

    pub fn cursor(&self, position_ms: i64) -> Option<Cursor> {
        self.timeline.at(position_ms)
    }

    pub fn line(&self, index: usize) -> Option<&LineTimeline> {
        self.timeline.line(index)
    }

    pub fn is_empty(&self) -> bool {
        self.timeline.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use v1vid_core::lyrics::parse_lrc;

    #[test]
    fn a_new_stage_has_nothing_to_draw() {
        let stage = StageState::default();

        assert!(stage.is_empty());
        assert_eq!(stage.cursor(1_000), None);
        assert!(stage.line(0).is_none());
    }

    #[test]
    fn syncing_a_document_builds_the_timeline() {
        let doc = parse_lrc("[00:01.00]Hello\n[00:03.00]World\n", "test");
        let mut stage = StageState::default();

        stage.sync(Some(&doc));
        let cursor = stage.cursor(1_500).unwrap();
        assert_eq!(cursor.line_index, 0);
        assert!(stage.line(0).is_some());

        stage.sync(None);
        assert!(stage.is_empty());
    }
}
