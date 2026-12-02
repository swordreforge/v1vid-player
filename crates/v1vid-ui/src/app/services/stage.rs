//! Frame stepping and loudness sampling for the lyrics stage.

use std::time::Instant;

use v1vid_core::api;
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

    /// Samples the output peak. Fast attack, slower release, so the orb
    /// follows hits instead of hovering at an average.
    pub(crate) fn stage_level(&mut self) {
        if self.player.status != PlaybackStatus::Playing {
            self.loudness = 0.0;
            return;
        }

        let target = api::player_level().unwrap_or(0.0).clamp(0.0, 1.0);
        let rate = if target > self.loudness { 0.55 } else { 0.12 };
        self.loudness += (target - self.loudness) * rate;
    }
}
