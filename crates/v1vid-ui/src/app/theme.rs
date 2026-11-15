//! Cover-derived palette, window tint and the frosted backdrop layer.

use std::path::Path;
use std::time::UNIX_EPOCH;

use iced::theme::Palette;
use iced::widget::{container, stack};
use iced::{Background, Color, Element, Length, Task, Theme};

use super::{App, Message};
use crate::art::{self, ArtResult};
use crate::palette::{self, CoverPalette};

impl App {
    pub(super) fn theme(&self) -> Theme {
        self.theme.clone().unwrap_or(Theme::Dark)
    }

    /// Starts preparing the current cover when it is not the one on screen.
    ///
    /// Decoding happens on a worker; the result comes back as `Message::ArtReady`
    /// and is applied by `apply_art`. Only the newest request is kept, so a cover
    /// that finishes after the track changed is dropped.
    pub(super) fn ensure_palette(&mut self) -> Task<Message> {
        let Some(cover) = self
            .player
            .track
            .as_ref()
            .and_then(|track| track.cover_path.clone())
        else {
            self.art_requested = None;
            if self.palette_for.is_some() {
                self.palette = Some(palette::fallback());
                self.palette_for = None;
                self.frost = None;
                self.now_art = None;
                self.theme = self.palette.map(theme_for);
            }
            return Task::none();
        };

        let key = (cover.clone(), cover_stamp(&cover));
        if Some(&key) == self.palette_for.as_ref() || Some(&key) == self.art_requested.as_ref() {
            return Task::none();
        }

        self.art_requested = Some(key.clone());
        Task::run(art::spawn(cover, key), Message::ArtReady)
    }

    /// Applies a finished cover if it is still the newest request.
    pub(super) fn apply_art(&mut self, result: ArtResult) {
        if self.art_requested.as_ref() != Some(&result.key) {
            return;
        }

        self.palette = Some(result.palette);
        self.palette_for = Some(result.key);
        self.frost = result.frost;
        self.now_art = result.thumb;
        self.theme = Some(theme_for(result.palette));
    }

    /// The active palette, falling back to the app's own deep tint so surfaces
    /// never disagree with the window background.
    fn palette(&self) -> CoverPalette {
        self.palette.unwrap_or_else(palette::fallback)
    }

    /// The softened current cover, stretched over the window.
    ///
    /// Returns `None` while nothing plays, in which case the page keeps the
    /// plain tinted background.
    pub(super) fn frost_layer(&self) -> Option<Element<'_, Message>> {
        let path = self.frost.clone()?;

        // The artwork has to read as texture, not as a picture: a cover that is
        // too present makes the lyric text unreadable, so it sits under a scrim
        // of the theme background.
        Some(
            stack([
                iced::widget::image(iced::widget::image::Handle::from_path(path))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .content_fit(iced::ContentFit::Cover)
                    .opacity(0.5_f32)
                    .into(),
                container("")
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .style(move |_| container::Style {
                        background: Some(Background::Color(Color {
                            a: 0.55,
                            ..self.background()
                        })),
                        ..container::Style::default()
                    })
                    .into(),
            ])
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
        )
    }

    pub(super) fn accent(&self) -> Color {
        self.palette().accent
    }

    pub(super) fn background(&self) -> Color {
        self.palette().background
    }

    pub(super) fn muted(&self) -> Color {
        self.palette().muted
    }

    pub(super) fn text_color(&self) -> Color {
        self.palette().text
    }
}

/// Always a custom theme: `Theme::Dark` would paint the window in iced's neutral
/// grey and make the app look unrelated to the cover tint.
fn theme_for(cover: CoverPalette) -> Theme {
    let mut theme = Palette::DARK;
    theme.background = cover.background;
    theme.text = cover.text;
    theme.primary = cover.accent;
    Theme::custom("v1vid", theme)
}

/// Modification time of the cover, so an edited file is prepared again.
fn cover_stamp(cover: &str) -> u64 {
    std::fs::metadata(Path::new(cover))
        .ok()
        .and_then(|metadata| metadata.modified().ok())
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use v1vid_core::model::Track;

    use super::*;

    fn playing(cover: &str) -> App {
        let mut app = App::default();
        app.player.track = Some(Track {
            cover_path: Some(cover.to_string()),
            ..Track::default()
        });
        app
    }

    #[test]
    fn only_the_newest_cover_is_applied() {
        let mut app = playing("/nonexistent/v1vid-art/current.jpg");
        let _ = app.ensure_palette();
        let requested = app.art_requested.clone().expect("cover requested");

        let stale = ArtResult {
            key: ("/nonexistent/v1vid-art/previous.jpg".to_string(), 0),
            palette: palette::fallback(),
            frost: None,
            thumb: None,
        };
        app.apply_art(stale);
        assert!(app.palette_for.is_none());

        let fresh = ArtResult {
            key: requested.clone(),
            palette: palette::fallback(),
            frost: None,
            thumb: Some(PathBuf::from("/nonexistent/v1vid-art/thumb.jpg")),
        };
        app.apply_art(fresh);
        assert_eq!(app.palette_for, Some(requested));
        assert!(app.now_art.is_some());
    }
}
