//! Library entry point and the album detail page.

use std::fmt::Write as _;

use iced::widget::{button, column, container, image, row, scrollable, text};
use iced::{Alignment, ContentFit, Element, Length};

use v1vid_core::api::{VocalClass, VocalEntry, VocalSource};

use crate::app::{ALBUM_ROW_GAP, ALBUM_ROW_HEIGHT, ALBUM_SCROLL_ID, App, Message, format_ms_into};
use crate::library::{VocalFilter, track_artist};
use crate::typography;

impl App {
    pub(crate) fn library_page(&self) -> Element<'_, Message> {
        match &self.wall_album {
            Some(key) => self.album_page(key),
            None => self.wall_page(),
        }
    }

    fn album_page<'a>(&'a self, key: &'a str) -> Element<'a, Message> {
        let accent = self.accent();
        let muted = self.muted();
        let text_color = self.text_color();
        let Some(group) = self.album_group(key) else {
            return text("专辑不存在")
                .font(typography::ui_font())
                .size(self.px(typography::SUBTITLE))
                .color(muted)
                .into();
        };
        let filter_active = self.vocal_filter != VocalFilter::All;
        let visible_songs = self.album_visible_song_positions(group);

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

        let total_ms: u64 = group
            .songs
            .iter()
            .filter_map(|song| self.selected_song_row(song))
            .map(|track| track.duration_ms())
            .sum();
        let artist = group
            .songs
            .iter()
            .find_map(|song| self.selected_song_row(song))
            .map(track_artist)
            .unwrap_or_default();
        let playing_path = self.player.track.as_ref().map(|track| track.path.as_str());
        let has_query = !self.query_lower.is_empty();
        let matched = if has_query {
            visible_songs
                .iter()
                .filter(|&&position| self.song_matches_query(&group.songs[position]))
                .count()
        } else {
            0
        };

        // An album can be in the wall results because its own name or artist
        // matched; only the tracks that match on their own get a row highlight.
        let mut summary = String::with_capacity(artist.len() + 32);
        let _ = write!(summary, "{artist}  ·  {} 首  ·  ", group.songs.len());
        format_ms_into(&mut summary, total_ms);
        let mut head = column![
            text(key)
                .font(typography::ui_font())
                .size(self.px(typography::HEADING_LARGE))
                .color(accent),
            text(summary)
                .font(typography::ui_font())
                .size(self.px(typography::BODY))
                .color(muted),
        ]
        .spacing(10);

        if filter_active {
            head = head.push(
                text(format!(
                    "筛选中：{}（{} 首）",
                    self.vocal_filter.label(),
                    visible_songs.len()
                ))
                .font(typography::ui_font())
                .size(self.px(typography::LABEL))
                .color(accent),
            );
        }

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
            .on_press(Message::PlayAlbumAt(0))
            .padding([6, 14]),
        );

        if let Some(cover) = cover {
            head = column![cover, head].spacing(14);
        }

        let row_height = self.px(ALBUM_ROW_HEIGHT);
        let mut rows: Vec<Element<'_, Message>> = Vec::with_capacity(visible_songs.len());
        for (display_position, position) in visible_songs.into_iter().enumerate() {
            let song = &group.songs[position];
            let Some(selected) = self.selected_song_row(song) else {
                continue;
            };
            let is_playing = playing_path.is_some_and(|playing| {
                song.indices.iter().any(|&index| {
                    self.tracks
                        .row(index)
                        .is_some_and(|track| track.path() == playing)
                })
            });
            let matched = has_query && self.song_matches_query(song);
            let color = if is_playing || matched {
                accent
            } else {
                text_color
            };

            let play_button = button(
                row![
                    text(song.number_label.as_str())
                        .font(typography::ui_font())
                        .size(self.px(typography::BODY))
                        .color(muted)
                        .width(Length::Fixed(28.0)),
                    text(selected.title())
                        .font(typography::ui_font())
                        .size(self.px(typography::CALLOUT))
                        .color(color)
                        .width(Length::Fill)
                        .wrapping(iced::widget::text::Wrapping::None),
                    vocal_mark_button(
                        self,
                        self.vocal_entry(selected.path()),
                        selected.path(),
                        accent,
                        muted,
                        text_color,
                    ),
                    text(self.quality_label(&selected))
                        .font(typography::ui_font())
                        .size(self.px(typography::LABEL))
                        .color(muted),
                    text(self.duration_label(&selected))
                        .font(typography::ui_font())
                        .size(self.px(typography::BODY))
                        .color(muted),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .on_press(Message::PlayAlbumAt(display_position))
            .width(Length::Fill)
            .height(Length::Fixed(row_height))
            .clip(true);

            let play_button: Element<'_, Message> = if matched {
                play_button
                    .style(crate::glass::glass_match(accent, 6.0))
                    .into()
            } else {
                play_button
                    .style(crate::glass::glass_plain(accent, 6.0))
                    .into()
            };

            let mut entry = row![play_button]
                .spacing(6)
                .align_y(Alignment::Center)
                .height(Length::Fixed(row_height));

            if song.indices.len() > 1 {
                let chips: Vec<Element<'_, Message>> = song
                    .indices
                    .iter()
                    .filter_map(|&index| self.tracks.row(index).map(|variant| (index, variant)))
                    .map(|(index, variant)| {
                        let chosen = variant.path() == selected.path();
                        button(
                            text(self.quality_label(&variant))
                                .font(typography::ui_font())
                                .size(self.px(typography::LABEL))
                                .color(if chosen { accent } else { muted }),
                        )
                        .on_press(Message::SelectVariant(index))
                        .padding([4, 6])
                        .style(crate::glass::glass_selected(accent, muted, 5.0, chosen))
                        .into()
                    })
                    .collect();
                entry = entry.push(row(chips).spacing(4).align_y(Alignment::Center));
            }

            rows.push(entry.into());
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

fn vocal_mark_label(entry: Option<&VocalEntry>) -> &'static str {
    match entry {
        None => "未分类",
        Some(entry) => match entry.class {
            VocalClass::Vocal => "人声",
            VocalClass::Instrumental => "纯音乐",
            VocalClass::Unknown => "未定",
        },
    }
}

/// One album row's classification badge. Manual rows use the selected accent
/// glass while model rows stay neutral; clicking cycles the manual override.
fn vocal_mark_button<'a>(
    state: &'a App,
    entry: Option<&VocalEntry>,
    path: &str,
    accent: iced::Color,
    muted: iced::Color,
    text_color: iced::Color,
) -> Element<'a, Message> {
    let manual = entry.is_some_and(|entry| entry.source == VocalSource::Manual);
    let color = if entry.is_some() { text_color } else { muted };
    button(
        text(vocal_mark_label(entry))
            .font(typography::ui_font())
            .size(state.px(typography::LABEL))
            .color(color),
    )
    .on_press(Message::CycleVocalMark(path.to_owned()))
    .padding([2, 6])
    .style(crate::glass::glass_selected(
        accent, text_color, 5.0, manual,
    ))
    .into()
}
