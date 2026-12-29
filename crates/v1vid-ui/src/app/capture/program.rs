//! Builds an `App` for a capture scene and advances its deterministic frame state.

use std::sync::Arc;
use std::time::{Duration, Instant};

use v1vid_core::api::{LibrarySnapshot, LibrarySync};
use v1vid_core::model::PlaybackStatus;
use v1vid_core::spectrum::{self, SpectrumStatus};

use crate::app::services::prepare_library;
use crate::app::{App, BarSide, Message, WallArt, WindowMode};
use crate::art::ArtResult;
use crate::library::{WallEffect, WallFacet};
use crate::stage::StageState;

use super::args::CaptureScene;
use super::fixture::Fixture;
use super::render::capture_theme;

pub(super) struct CaptureProgram {
    pub(super) scene: CaptureScene,
    pub(super) width: f32,
    pub(super) height: f32,
    pub(super) start: Instant,
    pub(super) fixture: Fixture,
}

impl CaptureProgram {
    pub(super) fn build_state(&self) -> App {
        let mut app = App {
            window_mode: WindowMode::Window,
            window_width: self.width,
            loaded: true,
            view: self.scene.view(),
            wall_facet: WallFacet::Album,
            wall_effect: WallEffect::Off,
            bar_hint: true,
            frost_enabled: true,
            ..Default::default()
        };
        let prepared = prepare_library(
            LibrarySync::full(0, LibrarySnapshot::from_tracks(self.fixture.tracks.clone())),
            &LibrarySnapshot::default(),
            WallFacet::Album,
        );
        let _ = app.apply_library(Ok(prepared));

        app.wall_thumbs.clear();
        app.wall_requested.clear();
        let wall_art: Vec<(Arc<str>, Option<WallArt>)> = app
            .wall_groups
            .iter()
            .map(|group| {
                let cover = group
                    .indices
                    .iter()
                    .filter_map(|&index| app.tracks.row(index))
                    .filter_map(|track| track.cover_path())
                    .find(|cover| self.fixture.covers.contains_key(*cover));
                let art = cover
                    .and_then(|cover| self.fixture.covers.get(cover))
                    .map(|asset| {
                        WallArt::new(asset.thumb.clone(), asset.tone.clone(), asset.accent)
                    });
                (Arc::from(group.key.as_str()), art)
            })
            .collect();
        for (key, art) in wall_art {
            app.wall_requested.insert(key.clone());
            app.wall_thumbs.insert(key, art);
        }
        app.wall_tracks_seen = app.tracks.len();
        app.selected = Some(self.fixture.featured_index);

        let featured = &self.fixture.tracks[self.fixture.featured_index];
        app.player.track = Some(Arc::new(featured.clone()));
        app.player.status = PlaybackStatus::Playing;
        app.player.position_ms = self.fixture.start_ms;
        app.player.duration_ms = featured.duration_ms;
        app.player.volume = self.fixture.volume;
        app.player.queue_len = self.fixture.tracks.len();
        app.player.queue_index = self.fixture.featured_index;
        app.player.output_rate = 48_000;
        app.player.eq_enabled = self.fixture.eq_config.enabled;
        app.player.eq_preset = self.fixture.eq_config.preset.name.clone();
        app.player.loudness_enabled = self.fixture.loudness_enabled;
        app.player.loudness_amount = self.fixture.loudness_amount;
        app.player.replaygain_mode = self.fixture.replaygain_mode;

        let asset = self
            .fixture
            .covers
            .get(&self.fixture.featured_cover)
            .cloned()
            .expect("fixture cover asset");
        let key = (self.fixture.featured_cover.clone(), 0, app.bar_blur);
        app.art_requested = Some(key.clone());
        let _ = app.apply_art(ArtResult {
            key,
            palette: asset.palette,
            frost: asset.frost.clone(),
            bar_frost: None,
            thumb: Some(asset.thumb),
        });
        app.theme = Some(capture_theme(asset.palette));

        app.lyrics = self.fixture.lyrics.clone();
        app.lyrics_for = Some(featured.path.clone());
        app.lyrics_settled = true;
        app.lyrics_browse = 0.0;
        app.lyric_hover = None;

        app.stage = StageState::with_scene(self.fixture.stage_scene.clone());
        app.shader = None;
        if let Some(real) = &self.fixture.real_stage {
            match crate::stage::compile_background(real) {
                Ok(shader) => {
                    app.stage = StageState::with_scene(real.clone());
                    app.shader = shader;
                }
                Err(error) => eprintln!("v1vid capture: stage shader fallback: {error}"),
            }
        }
        app.stage.sync(self.fixture.lyrics.as_ref());
        app.stage_notice = None;
        app.stage_editor = false;

        app.eq_editor.apply_config(self.fixture.eq_config.clone());
        let band_count = app.eq_editor.draft.bands.len();
        app.eq_editor.selected = (band_count > 0).then_some(4.min(band_count - 1));
        app.eq_editor.show_spectrum = true;
        app.eq_editor.spectrum = self.fixture.spectrum.clone();
        app.eq_editor.spectrum_status = if self.fixture.spectrum.is_some() {
            SpectrumStatus::Ready
        } else {
            SpectrumStatus::Unavailable
        };
        app.eq_editor.spectrum_key = Some(spectrum::track_key(featured));

        match self.scene {
            CaptureScene::Wall => {
                app.bar_hover = None;
                app.wall_hover = None;
                app.wall_offset = [0.0, 0.0];
                app.wall_size = [self.width, self.height];
            }
            CaptureScene::Player => {
                app.bar_hover = Some(BarSide::Bottom);
            }
            CaptureScene::Stage => {
                app.bar_hover = Some(BarSide::Bottom);
                app.loudness = self.fixture.loudness_at(self.fixture.start_ms, 0.0);
                // Pre-roll the lyric entrance springs so frame 0 already shows
                // the first line instead of a blank stage.
                let start_position = self.fixture.start_ms as i64;
                for step in 0..=72 {
                    let now = self.start - Duration::from_millis(((72 - step) * 16) as u64);
                    app.stage.advance(now, start_position, true);
                }
            }
            CaptureScene::Eq => {
                app.bar_hover = Some(BarSide::Top);
            }
        }

        app.sync_transport_labels();
        app.refresh_stage_channels();
        app
    }

    pub(super) fn apply_frame(&self, state: &mut App, time_ms: u64) {
        let seconds = time_ms as f32 / 1000.0;
        match self.scene {
            CaptureScene::Wall => {
                let width = self.width;
                let height = self.height;
                let mut points: Vec<(f32, f32)> = Vec::new();
                for (group_index, placement) in
                    state.visible_indices.iter().zip(&state.wall_placements)
                {
                    let cx = placement.x + placement.width * 0.5;
                    let cy = placement.y + placement.height * 0.5;
                    if cx <= 50.0 || cx >= width - 50.0 || cy <= 50.0 || cy >= height - 50.0 {
                        continue;
                    }
                    if state.wall_groups.get(*group_index).is_none() {
                        continue;
                    }
                    if points
                        .iter()
                        .any(|(px, py)| (px - cx).abs() < 220.0 && (py - cy).abs() < 130.0)
                    {
                        continue;
                    }
                    points.push((cx, cy));
                    if points.len() == 4 {
                        break;
                    }
                }
                if points.is_empty() {
                    points.push((width * 0.5, height * 0.5));
                }
                // A real pointer sequence driven through App::update: hover
                // tiles, press and drag the wall, release, hover again. The
                // drag goes through the app's own WallHover/WallPress logic.
                let phase = (seconds % 6.0) / 6.0;
                let eased = |value: f32| value * value * (3.0 - 2.0 * value);
                let lerp = |a: (f32, f32), b: (f32, f32), t: f32| {
                    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
                };
                let p0 = points[0];
                let p1 = points.get(1).copied().unwrap_or(points[0]);
                let p2 = points.get(2).copied().unwrap_or(p0);
                let p3 = points.get(3).copied().unwrap_or(p1);
                let dragging = (0.18..0.58).contains(&phase);
                if dragging && !state.wall_dragging {
                    let _ = state.update(Message::WallPress);
                } else if !dragging && state.wall_dragging {
                    let _ = state.update(Message::WallRelease);
                }
                let (x, y) = if phase < 0.18 {
                    lerp(p0, p1, eased(phase / 0.18))
                } else if phase < 0.58 {
                    let t = eased((phase - 0.18) / 0.40);
                    (p1.0 - 360.0 * t, p1.1 - 210.0 * t)
                } else {
                    let t = eased((phase - 0.58) / 0.42);
                    lerp(p2, p3, t)
                };
                let _ = state.update(Message::WallHover(x, y, width, height));
                state.player.position_ms = self.fixture.start_ms + time_ms;
                state.sync_transport_labels();
            }
            CaptureScene::Player => {
                let position = self.fixture.start_ms + time_ms;
                state.player.position_ms = position;
                state.lyrics_browse = 0.0;
                state.sync_transport_labels();
                let target = if let Some(doc) = &state.lyrics {
                    if (1.2..4.8).contains(&seconds) {
                        doc.line_at(position as i64)
                            .map(|(index, _)| (index + 1).min(doc.lines.len().saturating_sub(1)))
                    } else {
                        None
                    }
                } else {
                    None
                };
                if state.lyric_hover != target {
                    let _ = state.update(Message::LyricHover(target));
                }
            }
            CaptureScene::Stage => {
                let position = self.fixture.start_ms + time_ms;
                state.player.position_ms = position;
                state.loudness = self.fixture.loudness_at(position, seconds);
                state.sync_transport_labels();
                let now = self.start + Duration::from_millis(time_ms);
                state.stage.advance(now, position as i64, true);
            }
            CaptureScene::Eq => {
                state.player.position_ms = self.fixture.start_ms + time_ms;
                state.sync_transport_labels();
            }
        }
    }
}
