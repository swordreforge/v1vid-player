//! Now-playing page: cover, track identity and the lyric panel.

use iced::widget::{button, column, container, image, row, text};
use iced::{Alignment, Color, ContentFit, Element, Length, Padding};

use crate::app::view::correction;
use crate::app::{App, Message};
use crate::typography;

/// Vertical padding added above and below each lyric row.
const LYRIC_ROW_PADDING: f32 = 6.0;
/// How many lines stay visible on each side of the active line.
const LYRIC_VISIBLE_ROWS: usize = 6;
/// Page padding, before the layer-shell safe inset is added to the top edge.
const PAGE_PADDING: f32 = 24.0;

/// Page padding. The top edge also clears the safe inset: in wallpaper mode the
/// surface fills the output under the compositor's bar and clock, so a fixed
/// value would leave the track title hidden underneath them.
fn page_padding(safe_top: f32) -> Padding {
    Padding {
        top: PAGE_PADDING + safe_top,
        right: 32.0,
        bottom: PAGE_PADDING,
        left: 32.0,
    }
}

impl App {
    pub(crate) fn now_playing(&self) -> Element<'_, Message> {
        let (title, artist, album) = match &self.player.track {
            Some(track) => (
                track.title.as_str(),
                track.artist.as_str(),
                track.album.as_str(),
            ),
            None => ("未播放", "", ""),
        };

        let position_ms = self.display_position() as i64;
        let accent = self.accent();
        let muted = self.muted();
        let text_color = self.text_color();

        let active = self
            .lyrics
            .as_ref()
            .and_then(|doc| doc.line_at(position_ms))
            .map(|(index, _)| index);

        let cover = self.now_art.as_ref().map(|handle| {
            image(handle.clone())
                .width(Length::Fixed(150.0))
                .height(Length::Fixed(150.0))
                .content_fit(ContentFit::Cover)
        });

        let mut header = column![
            text(title)
                .font(typography::ui_font())
                .size(self.px(typography::SUBHEADING))
                .color(accent)
                .align_x(Alignment::Center),
            row![
                text(artist)
                    .font(typography::ui_font())
                    .size(self.px(typography::BODY))
                    .color(muted),
                text("  ·  ")
                    .font(typography::ui_font())
                    .size(self.px(typography::BODY))
                    .color(muted),
                text(album)
                    .font(typography::ui_font())
                    .size(self.px(typography::BODY))
                    .color(muted),
            ]
            .align_y(Alignment::Center),
        ]
        .spacing(6)
        .width(Length::Fill)
        .align_x(Alignment::Center);

        let add_button = button(
            text("＋ 加入歌单")
                .font(typography::ui_font())
                .size(self.px(typography::BODY)),
        )
        .on_press(Message::OpenAddPicker)
        .padding(6);
        let classification = correction::player_indicator(self, accent, muted);
        header = column![header, classification, add_button]
            .spacing(8)
            .width(Length::Fill)
            .align_x(Alignment::Center);

        if let Some(cover) = cover {
            header = column![
                container(cover).width(Length::Fill).center_x(Length::Fill),
                header,
            ]
            .spacing(14)
            .width(Length::Fill);
        }

        let lyrics_panel: Element<'_, Message> = match (&self.lyrics, active) {
            (Some(doc), Some(active)) if !doc.lines.is_empty() => {
                let last = doc.lines.len() - 1;
                let focus = (active as f32 + self.lyrics_browse)
                    .round()
                    .clamp(0.0, last as f32) as usize;

                let row = |index: usize| -> Element<'_, Message> {
                    let line = &doc.lines[index];
                    let distance = index.abs_diff(focus);
                    let size = lyric_font_size(index, Some(focus));

                    let color = if index == active && focus != active {
                        accent
                    } else if distance == 0 {
                        text_color
                    } else if distance <= 2 {
                        Color {
                            a: 0.62,
                            ..text_color
                        }
                    } else if distance <= 5 {
                        Color {
                            a: 0.38,
                            ..text_color
                        }
                    } else {
                        Color {
                            a: 0.2,
                            ..text_color
                        }
                    };

                    let label = if line.text.trim().is_empty() {
                        "· · ·"
                    } else {
                        line.text.as_str()
                    };

                    let hovered = self.lyric_hover == Some(index);

                    // A faint accent wash on hover is the only affordance a
                    // lyric line needs: it says "this seeks" without turning a
                    // line of lyrics into a button.
                    let row_style = move |_: &iced::Theme| iced::widget::container::Style {
                        background: hovered
                            .then_some(iced::Background::Color(Color { a: 0.10, ..accent })),
                        border: iced::Border {
                            radius: 6.0.into(),
                            ..iced::Border::default()
                        },
                        ..iced::widget::container::Style::default()
                    };

                    // The translation sits under the line it belongs to, dimmer
                    // and smaller so the original stays the one the eye lands
                    // on. `translation_size` keeps it readable at the back of
                    // the list instead of fading to a few pixels.
                    let mut body = column![
                        text(label)
                            .font(typography::ui_font())
                            .size(self.px(size))
                            .color(color)
                            .width(Length::Fill)
                            .align_x(Alignment::Center)
                    ]
                    .spacing(3)
                    .width(Length::Fill)
                    .align_x(Alignment::Center);

                    if let Some(translation) = line
                        .translation
                        .as_deref()
                        .map(str::trim)
                        .filter(|text| !text.is_empty())
                    {
                        body = body.push(
                            text(translation)
                                .font(typography::ui_font())
                                .size(self.px(translation_size(size)))
                                .color(Color {
                                    a: color.a * 0.72,
                                    ..color
                                })
                                .width(Length::Fill)
                                .align_x(Alignment::Center),
                        );
                    }

                    iced::widget::mouse_area(
                        container(body)
                            .width(Length::Fill)
                            .padding([LYRIC_ROW_PADDING, 0.0])
                            .style(row_style),
                    )
                    .on_press(Message::LyricSeek(index))
                    .on_enter(Message::LyricHover(Some(index)))
                    .into()
                };

                let above: Vec<Element<'_, Message>> = (focus.saturating_sub(LYRIC_VISIBLE_ROWS)
                    ..focus)
                    .map(row)
                    .collect();
                let below: Vec<Element<'_, Message>> = (focus + 1
                    ..doc.lines.len().min(focus + 1 + LYRIC_VISIBLE_ROWS))
                    .map(row)
                    .collect();

                // The active line is pinned in the middle by giving both halves
                // an equal share of the panel: the upper half aligns its content
                // to the bottom and clips the overflow, the lower half to the top.
                // Nothing is measured, so wrapping and window resizes cannot
                // shift the active line away from the center.
                iced::widget::mouse_area(
                    column![
                        container(column(above).width(Length::Fill))
                            .width(Length::Fill)
                            .height(Length::FillPortion(1))
                            .align_y(Alignment::End)
                            .clip(true),
                        row(focus),
                        container(column(below).width(Length::Fill))
                            .width(Length::Fill)
                            .height(Length::FillPortion(1))
                            .align_y(Alignment::Start)
                            .clip(true),
                    ]
                    .width(Length::Fill)
                    .height(Length::Fill),
                )
                .on_scroll(Message::LyricsWheel)
                // Clearing the highlight belongs to the whole panel, not to the
                // row: a per-row exit fires alongside the next row's enter, and
                // whichever lands last wins, which flickers while the pointer
                // sweeps down the lines.
                .on_exit(Message::LyricHover(None))
                .into()
            }
            _ => container(
                text("暂无歌词")
                    .font(typography::ui_font())
                    .size(self.px(typography::SUBTITLE))
                    .color(muted),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .into(),
        };

        container(
            column![header, lyrics_panel]
                .spacing(18)
                .width(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(page_padding(self.safe_top_inset()))
        .into()
    }
}

/// Size of a translation line, relative to the line it belongs to.
///
/// A fixed fraction rather than a fixed size, so a translation never ends up
/// larger than its original at the far edges of the list, where the active-line
/// scaling has already shrunk the text to its minimum.
fn translation_size(size: f32) -> f32 {
    (size * 0.62).max(9.0)
}

fn lyric_font_size(index: usize, active: Option<usize>) -> f32 {
    let Some(active) = active else {
        return 19.0;
    };

    match index.abs_diff(active) {
        0 => 30.0,
        1..=2 => 19.0,
        3..=5 => 17.0,
        _ => 15.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_padding_clears_the_layer_shell_safe_area() {
        assert_eq!(page_padding(0.0).top, PAGE_PADDING);
        assert_eq!(page_padding(48.0).top, PAGE_PADDING + 48.0);
        assert_eq!(page_padding(48.0).left, page_padding(0.0).left);
    }

    #[test]
    fn a_translation_is_smaller_than_its_line_but_still_readable() {
        for size in [15.0, 17.0, 19.0, 30.0] {
            let translation = translation_size(size);

            assert!(translation < size, "translation must not outweigh the line");
            assert!(
                translation >= 9.0,
                "translation must stay readable at {size}"
            );
        }
    }
}
