//! Frame stepping for the lyrics stage.

use std::time::Instant;

use v1vid_core::model::PlaybackStatus;

use super::super::App;

impl App {
    pub(crate) fn stage_frame(&mut self) {
        self.stage.advance(
            Instant::now(),
            self.display_position() as i64,
            self.player.status == PlaybackStatus::Playing,
        );
    }
}
