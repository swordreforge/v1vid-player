//! Library entry point and the album detail page.

use iced::widget::{button, column, container, image, row, scrollable, text};
use iced::{Alignment, ContentFit, Element, Length};

use super::super::{App, Message, format_ms};
use crate::library::track_artist;
use crate::typography;

impl App {
    pub(crate) fn library_page(&self) -> Element<'_, Message> {
        match &self.wall_album {
            Some(key) => self.album_page(key),
            None => self.wall_page(),
        }
    }

    fn album_page(&self, key: &str) -> Element<'_, Message> {
        let accent = self.accent();
        let muted = self.muted();
        let text_color = self.text_color();
        let tracks = self.album_tracks(key);

        let cover = self
            .wall_thumbs
            .get(key)
            .and_then(|handle| handle.clone())
            .map(|handle| {
                image(handle)
                    .width(Length::Fixed(260.0))
                    .height(Length::Fixed(260.0))
                    .content_fit(ContentFit::Cover)
            });

        let artist = tracks
            .first()
            .map(|track| track_artist(track))
            .unwrap_or_default();
        let total_ms: u64 = tracks.iter().map(|track| track.duration_ms).sum();
        let playing_path = self.player.track.as_ref().map(|track| track.path.as_str());

        let mut head = column![
            text(key.to_string())
                .font(typography::ui_font())
                .size(self.px(typography::HEADING_LARGE))
                .color(accent),
            text(format!(
                "{artist}  ·  {} 首  ·  {}",
                tracks.len(),
                format_ms(total_ms)
            ))
            .font(typography::ui_font())
            .size(self.px(typography::BODY))
            .color(muted),
            button(
                text("播放全部")
                    .font(typography::ui_font())
                    .size(self.px(typography::SUBTITLE))
            )
            .on_press(Message::PlayAlbum(key.to_string(), 0))
            .padding([6, 14]),
        ]
        .spacing(10);

        if let Some(cover) = cover {
            head = column![cover, head].spacing(14);
        }

        let mut rows: Vec<Element<'_, Message>> = Vec::new();
        for (position, track) in tracks.iter().enumerate() {
            let is_playing = playing_path == Some(track.path.as_str());
            let color = if is_playing { accent } else { text_color };

            rows.push(
                button(
                    row![
                        text(format!("{:>2}", position + 1))
                            .font(typography::ui_font())
                            .size(self.px(typography::BODY))
                            .color(muted)
                            .width(Length::Fixed(28.0)),
                        text(track.title.clone())
                            .font(typography::ui_font())
                            .size(self.px(typography::CALLOUT))
                            .color(color)
                            .width(Length::Fill)
                            .wrapping(iced::widget::text::Wrapping::None),
                        text(format_ms(track.duration_ms))
                            .font(typography::ui_font())
                            .size(self.px(typography::BODY))
                            .color(muted),
                    ]
                    .spacing(10)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::PlayAlbum(key.to_string(), position))
                .width(Length::Fill)
                .clip(true)
                .style(crate::glass::glass_plain(accent, 6.0))
                .into(),
            );
        }

        let back = button(
            text("← 返回曲库")
                .font(typography::ui_font())
                .size(self.px(typography::SUBTITLE)),
        )
        .on_press(Message::CloseAlbum)
        .padding([6, 12]);

        row![
            container(column![back, head].spacing(16))
                .width(Length::Fixed(300.0))
                .padding(8),
            scrollable(column(rows).spacing(2).padding([0, 12]))
                .width(Length::Fill)
                .height(Length::Fill),
        ]
        .spacing(16)
        .into()
    }
}
