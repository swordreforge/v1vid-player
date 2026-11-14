//! Cover-derived palette, window tint and the frosted backdrop layer.

use std::time::UNIX_EPOCH;

use iced::theme::Palette;
use iced::widget::{container, stack};
use iced::{Background, Color, Element, Length, Theme};

use super::{App, Message};
use crate::palette::{self, CoverPalette};

impl App {
    pub(super) fn theme(&self) -> Theme {
        self.theme.clone().unwrap_or(Theme::Dark)
    }

    pub(super) fn ensure_palette(&mut self) {
        let cover = self
            .player
            .track
            .as_ref()
            .and_then(|track| track.cover_path.clone());

        let modified = cover
            .as_deref()
            .and_then(|path| std::fs::metadata(path).ok())
            .and_then(|metadata| metadata.modified().ok())
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_nanos() as u64)
            .unwrap_or(0);

        let key = cover.clone().map(|path| (path, modified));

        if key == self.palette_for {
            return;
        }

        self.palette = Some(
            cover
                .as_deref()
                .and_then(palette::extract)
                .unwrap_or_else(palette::fallback),
        );
        self.palette_for = key;

        // The softened cover is generated once per cover and cached, exactly
        // like the palette, so it never costs a decode while drawing.
        self.frost = cover.as_deref().and_then(crate::frost::backdrop);

        // Always a custom theme: `Theme::Dark` would paint the window in iced's
        // neutral grey and make the app look unrelated to the cover tint.
        self.theme = self.palette.map(|cover| {
            let mut theme = Palette::DARK;
            theme.background = cover.background;
            theme.text = cover.text;
            theme.primary = cover.accent;
            Theme::custom("v1vid", theme)
        });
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
