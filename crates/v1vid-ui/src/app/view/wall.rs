//! Cover wall: wrapped tile layout, panning and tile rendering.

use iced::widget::{column, container, image, stack, text};
use iced::{Alignment, Background, Border, Color, ContentFit, Element, Length, Point, Size};

use super::super::{App, Message, WallArt};
use crate::canvas::{Canvas, Placed};
use crate::library::{AlbumGroup, WallEffect, wrap};
use crate::typography;
use crate::wall;

/// Spacing between wall tiles; the wall is meant to read as one solid mosaic.
const WALL_GAP: f32 = 0.0;
/// Movement in pixels below which a release still counts as a click.
const WALL_DRAG_THRESHOLD: f32 = 6.0;
/// How much a tile that the pointer is not on is darkened. Flat scrim, no
/// blur: this is the first (always-on) step of the hover treatment; the
/// optional per-cover colour wash is a later step.
const WALL_DIM_ALPHA: f32 = 0.36;
/// How strongly the optional tint layer colours a non-focused cover.
const WALL_TINT_ALPHA: f32 = 0.18;

impl App {
    pub(crate) fn wall_page(&self) -> Element<'_, Message> {
        // `responsive` hands over the exact space the wall gets after padding,
        // so the pan offset and the wrapped tiles agree on one canvas size.
        iced::widget::responsive(move |size| self.wall_canvas(size.width, size.height)).into()
    }

    fn wall_canvas(&self, width: f32, height: f32) -> Element<'_, Message> {
        let accent = self.accent();
        let muted = self.muted();
        let playing = self.playing_album();

        let groups = self.visible_groups();
        let counts: Vec<(&str, usize)> = groups
            .iter()
            .map(|group| (group.key.as_str(), group.indices.len()))
            .collect();
        let (placements, total) = wall::pack(&counts, width);

        // The tile under the pointer stays lit and the rest dims. A drag, a
        // floating bar or the search panel takes the pointer away from the
        // wall, so there is no focus then and the mosaic stays neutral.
        let focus = if self.wall_dragging || self.bar_hover.is_some() || self.search_open {
            None
        } else {
            self.wall_hover.and_then(|[x, y]| self.wall_tile_at(x, y))
        };

        // Each axis repeats with a period, so panning never reaches an edge.
        // Vertical wrapping only makes sense once the library is taller than
        // the pane; otherwise a second copy would just show duplicates.
        let period_x = width.max(1.0);
        let period_y = total + WALL_GAP;
        let wraps_y = period_y > height;

        let origin_x = wrap(self.wall_offset[0], period_x);
        let origin_y = if wraps_y {
            wrap(self.wall_offset[1], period_y)
        } else {
            0.0
        };

        // Copies on both sides of the visible area are required: with the origin
        // wrapped into the period, half the pane is filled by the copy before it.
        let copies: [i32; 3] = if wraps_y { [-1, 0, 1] } else { [0, 0, 0] };

        let mut tiles: Vec<Placed<'_, Message>> = Vec::new();

        for copy_y in copies {
            for copy_x in -1_i32..=1 {
                for (group, placement) in groups.iter().zip(&placements) {
                    let x = placement.x + origin_x + copy_x as f32 * period_x;
                    let y = placement.y + origin_y + copy_y as f32 * period_y;

                    if x > width
                        || y > height
                        || x + placement.width < 0.0
                        || y + placement.height < 0.0
                    {
                        continue;
                    }

                    let is_playing = playing.as_deref() == Some(group.key.as_str());
                    let art = self
                        .wall_thumbs
                        .get(&group.key)
                        .and_then(|art| art.as_ref());
                    let dimmed = focus.as_deref().is_some_and(|focused| focused != group.key);
                    let treatment = dimmed.then_some(self.wall_effect);
                    let tile = self.tile(group, placement, art, is_playing, accent, treatment);

                    tiles.push(Placed {
                        element: tile,
                        position: Point::new(x, y),
                        size: Size::new(placement.width, placement.height),
                    });
                }
            }
        }

        let hint = if self.wall_dragging {
            "松开以停止拖动"
        } else {
            "拖动可无限环绕，滚轮也可移动"
        };

        let overlay = container(
            container(
                text(hint)
                    .font(typography::ui_font())
                    .size(self.px(typography::CAPTION))
                    .color(muted),
            )
            .padding([3, 8]),
        )
        .width(Length::Fixed(width))
        .height(Length::Fixed(height))
        .align_y(Alignment::End)
        .align_x(Alignment::End)
        .padding(6);

        let canvas = stack([
            Canvas::new(
                tiles,
                Length::Fixed(width),
                Length::Fixed(height),
                Size::new(width, height),
            )
            .into(),
            overlay.into(),
        ])
        .width(Length::Fixed(width))
        .height(Length::Fixed(height));

        iced::widget::mouse_area(canvas)
            .on_press(Message::WallPress)
            .on_release(Message::WallRelease)
            .on_move(move |point| Message::WallHover(point.x, point.y, width, height))
            .on_exit(Message::WallLeave)
            .on_scroll(|delta| {
                let (x, y) = match delta {
                    iced::mouse::ScrollDelta::Lines { x, y } => (x * 40.0, y * 40.0),
                    iced::mouse::ScrollDelta::Pixels { x, y } => (x, y),
                };
                Message::WallWheel(-x, -y)
            })
            .interaction(if self.wall_dragging {
                iced::mouse::Interaction::Grabbing
            } else {
                iced::mouse::Interaction::Grab
            })
            .into()
    }

    pub(crate) fn wall_hover_at(&mut self, x: f32, y: f32, width: f32, height: f32) {
        if self.wall_dragging {
            let [previous_x, previous_y] = self.wall_hover.unwrap_or([x, y]);
            let delta = [x - previous_x, y - previous_y];

            self.wall_offset[0] += delta[0];
            self.wall_offset[1] += delta[1];
            self.wall_moved += delta[0].abs() + delta[1].abs();
        }

        self.wall_hover = Some([x, y]);

        if width.is_finite() && height.is_finite() {
            self.wall_size = [width, height];
        }
    }

    pub(crate) fn wall_released(&mut self) {
        let was_drag = self.wall_moved > WALL_DRAG_THRESHOLD;
        self.wall_dragging = false;
        self.wall_moved = 0.0;

        if was_drag {
            return;
        }

        if let Some([x, y]) = self.wall_hover
            && let Some(key) = self.wall_tile_at(x, y)
        {
            self.wall_album = Some(key);
        }
    }

    /// Finds the album under a canvas position, using the same wrapped layout
    /// the tiles were built from.
    fn wall_tile_at(&self, x: f32, y: f32) -> Option<String> {
        let (width, height) = (self.wall_size[0], self.wall_size[1]);
        let groups = self.visible_groups();
        let counts: Vec<(&str, usize)> = groups
            .iter()
            .map(|group| (group.key.as_str(), group.indices.len()))
            .collect();
        let (placements, total) = wall::pack(&counts, width);

        let period_x = width.max(1.0);
        let period_y = total + WALL_GAP;
        let wraps_y = period_y > height;

        let origin_x = wrap(self.wall_offset[0], period_x);
        let origin_y = if wraps_y {
            wrap(self.wall_offset[1], period_y)
        } else {
            0.0
        };

        let copies_y: &[i32] = if wraps_y { &[-1, 0, 1] } else { &[0] };

        for &copy_y in copies_y {
            for copy_x in -1_i32..=1 {
                let found = groups.iter().zip(&placements).find(|(_, placement)| {
                    let left = placement.x + origin_x + copy_x as f32 * period_x;
                    let top = placement.y + origin_y + copy_y as f32 * period_y;

                    x >= left
                        && x <= left + placement.width
                        && y >= top
                        && y <= top + placement.height
                });

                if let Some((group, _)) = found {
                    return Some(group.key.clone());
                }
            }
        }

        None
    }

    fn tile(
        &self,
        group: &AlbumGroup,
        placement: &wall::Placement,
        art: Option<&WallArt>,
        is_playing: bool,
        accent: Color,
        treatment: Option<WallEffect>,
    ) -> Element<'_, Message> {
        let size = Size::new(placement.width, placement.height);
        let title = group.title(self.wall_facet);
        let subtitle = group.subtitle(self.wall_facet);
        let tall = placement.height >= placement.width * 1.2 || placement.width > 420.0;
        let title_size = if placement.width >= 360.0 {
            typography::SUBHEADING
        } else if tall {
            19.0
        } else {
            typography::TITLE
        };

        // A non-focused tile in duotone mode uses the pre-generated ramp; the
        // focused tile and the other modes keep the real cover.
        let tone = (treatment == Some(WallEffect::Duotone))
            .then(|| art.and_then(|art| art.tone.clone()))
            .flatten();
        let handle = tone.or_else(|| art.map(|art| art.thumb.clone()));

        let backdrop: Element<'_, Message> = match handle {
            Some(handle) => image(handle)
                .width(Length::Fixed(size.width))
                .height(Length::Fixed(size.height))
                .content_fit(ContentFit::Cover)
                .into(),
            None => container(
                text(title.chars().next().map(String::from).unwrap_or_default())
                    .font(typography::ui_font())
                    .size(self.px(typography::HERO))
                    .color(Color { a: 0.5, ..accent }),
            )
            .width(Length::Fixed(size.width))
            .height(Length::Fixed(size.height))
            .center_x(Length::Fixed(size.width))
            .center_y(Length::Fixed(size.height))
            .style(move |_| container::Style {
                background: Some(Background::Color(Color { a: 0.18, ..accent })),
                ..container::Style::default()
            })
            .into(),
        };

        let scrim = container("")
            .width(Length::Fixed(size.width))
            .height(Length::Fixed(size.height))
            .style(move |_| container::Style {
                background: Some(Background::Gradient(
                    iced::gradient::Linear::new(std::f32::consts::PI)
                        .add_stop(0.0, Color::TRANSPARENT)
                        .add_stop(0.45, Color::TRANSPARENT)
                        .add_stop(1.0, Color::from_rgba(0.0, 0.0, 0.0, 0.78))
                        .into(),
                )),
                border: Border {
                    color: if is_playing {
                        accent
                    } else {
                        Color::TRANSPARENT
                    },
                    width: if is_playing { 3.0 } else { 0.0 },
                    ..Border::default()
                },
                ..container::Style::default()
            });

        let caption = container(
            column![
                text(title.to_string())
                    .font(typography::ui_font())
                    .size(self.px(title_size))
                    .color(Color::WHITE),
                text(subtitle.to_string())
                    .font(typography::ui_font())
                    .size(self.px(typography::LABEL))
                    .color(Color::from_rgba(1.0, 1.0, 1.0, 0.7)),
            ]
            .spacing(2),
        )
        .padding(10)
        .width(Length::Fixed(size.width))
        .height(Length::Fixed(size.height))
        .align_y(Alignment::End);

        let mut layers: Vec<Element<'_, Message>> = vec![backdrop, scrim.into(), caption.into()];
        if treatment.is_some() {
            layers.push(
                container("")
                    .width(Length::Fixed(size.width))
                    .height(Length::Fixed(size.height))
                    .style(|_| container::Style {
                        background: Some(Background::Color(Color::from_rgba(
                            0.0,
                            0.0,
                            0.0,
                            WALL_DIM_ALPHA,
                        ))),
                        ..container::Style::default()
                    })
                    .into(),
            );
        }

        if treatment == Some(WallEffect::Tint) {
            let tint = art.map(|art| art.accent).unwrap_or(accent);
            layers.push(
                container("")
                    .width(Length::Fixed(size.width))
                    .height(Length::Fixed(size.height))
                    .style(move |_| container::Style {
                        background: Some(Background::Color(Color {
                            a: WALL_TINT_ALPHA,
                            ..tint
                        })),
                        ..container::Style::default()
                    })
                    .into(),
            );
        }

        iced::widget::mouse_area(stack(layers))
            .on_press(Message::OpenAlbum(group.key.clone()))
            .on_double_click(Message::PlayAlbum(group.key.clone(), 0))
            .interaction(iced::mouse::Interaction::Pointer)
            .into()
    }
}
