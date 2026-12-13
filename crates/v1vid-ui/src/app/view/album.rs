//! Library entry point and the album detail page.

use iced::widget::{button, column, container, image, row, scrollable, text};
use iced::{Alignment, ContentFit, Element, Length};

use super::super::{ALBUM_ROW_GAP, ALBUM_ROW_HEIGHT, ALBUM_SCROLL_ID, App, Message, format_ms};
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
            .and_then(|art| art.as_ref().map(|art| art.thumb.clone()))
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
        let matched = tracks
            .iter()
            .filter(|track| self.track_matches_query(track))
            .count();

        // An album can be in the wall results because its own name or artist
        // matched; only the tracks that match on their own get a row highlight.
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
        ]
        .spacing(10);

        if matched > 0 {
            head = head.push(
                text(format!("搜索「{}」匹配 {matched} 首", self.query.trim()))
                    .font(typography::ui_font())
                    .size(self.px(typography::LABEL))
                    .color(accent),
            );
        }

        head = head.push(
            button(
                text("播放全部")
                    .font(typography::ui_font())
                    .size(self.px(typography::SUBTITLE)),
            )
            .on_press(Message::PlayAlbum(key.to_string(), 0))
            .padding([6, 14]),
        );

        if let Some(cover) = cover {
            head = column![cover, head].spacing(14);
        }

        let row_height = self.px(ALBUM_ROW_HEIGHT);
        let mut rows: Vec<Element<'_, Message>> = Vec::new();
        for (position, track) in tracks.iter().enumerate() {
            let is_playing = playing_path == Some(track.path.as_str());
            let matched = self.track_matches_query(track);
            let color = if is_playing || matched {
                accent
            } else {
                text_color
            };

            let row_button = button(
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
            .height(Length::Fixed(row_height))
            .clip(true);

            rows.push(if matched {
                row_button
                    .style(crate::glass::glass_match(accent, 6.0))
                    .into()
            } else {
                row_button
                    .style(crate::glass::glass_plain(accent, 6.0))
                    .into()
            });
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
            scrollable(column(rows).spacing(ALBUM_ROW_GAP).padding([0, 12]))
                .id(iced::widget::Id::new(ALBUM_SCROLL_ID))
                .width(Length::Fill)
                .height(Length::Fill),
        ]
        .spacing(16)
        .into()
    }
}
