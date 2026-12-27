//! Cover wall: wrapped tile layout, panning and tile rendering.

use iced::widget::{column, container, image, stack, text};
use iced::{
    Alignment, Background, Border, Color, ContentFit, Element, Length, Point, Shadow, Size, Vector,
};

use crate::app::Message;
use crate::app::{App, WallArt, WallInfo, format_ms};
use crate::canvas::{Canvas, Placed};
use crate::library::{AlbumGroup, WallEffect, wrap};
use crate::typography;
use crate::wall;

use crate::wall::WALL_GAP;

/// Movement in pixels below which a release still counts as a click.
const WALL_DRAG_THRESHOLD: f32 = 6.0;
const WALL_INFO_WIDTH: f32 = 328.0;
const WALL_INFO_HEIGHT: f32 = 176.0;
const WALL_INFO_GAP: f32 = 12.0;
const WALL_INFO_MAX_QUALITY_LINES: usize = 4;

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

        let total = self.wall_total_height;

        // The tile under the pointer is the only one kept at full brightness.
        // With no tile under it (bar, search panel, outside the wall) the whole
        // wall stays dimmed instead of flashing back to full brightness.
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
                for (&group_index, placement) in
                    self.visible_indices.iter().zip(&self.wall_placements)
                {
                    let Some(group) = self.wall_groups.get(group_index) else {
                        continue;
                    };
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
                        .get(group.key.as_str())
                        .and_then(|art| art.as_ref());
                    let dimmed = focus.as_deref().is_none_or(|focused| focused != group.key);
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

        let info = self.wall_info_layer(width, height);
        let mut layers: Vec<Element<'_, Message>> = vec![
            Canvas::new(
                tiles,
                Length::Fixed(width),
                Length::Fixed(height),
                Size::new(width, height),
            )
            .into(),
            overlay.into(),
        ];
        if let Some(info) = info {
            layers.push(info);
        }
        let canvas = stack(layers)
            .width(Length::Fixed(width))
            .height(Length::Fixed(height));

        iced::widget::mouse_area(canvas)
            .on_press(Message::WallPress)
            .on_release(Message::WallRelease)
            .on_right_press(Message::WallInfoPress)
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
        let mut moved = false;
        if self.wall_dragging {
            // Dragging pans the wall, so a card anchored in canvas coordinates
            // no longer sits beside the tile it described.
            self.wall_info = None;
            let [previous_x, previous_y] = self.wall_hover.unwrap_or([x, y]);
            let delta = [x - previous_x, y - previous_y];

            if delta[0] != 0.0 || delta[1] != 0.0 {
                moved = true;
            }
            self.wall_offset[0] += delta[0];
            self.wall_offset[1] += delta[1];
            self.wall_moved += delta[0].abs() + delta[1].abs();
        }

        self.wall_hover = Some([x, y]);

        if width.is_finite() && height.is_finite() {
            if self.wall_size != [width, height] {
                self.wall_size = [width, height];
                moved = true;
            }
            self.update_wall_width(width);
        }
        if moved {
            self.wall_warm_dirty = true;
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
            self.wall_info = None;
        }
    }

    /// Opens the album info card for the tile under the pointer, or closes it
    /// when a right-click lands on empty wall.
    pub(crate) fn wall_info_pressed(&mut self) {
        if self.wall_dragging {
            return;
        }
        let info = self.wall_hover.and_then(|[x, y]| {
            self.wall_tile_at(x, y).map(|key| WallInfo {
                key,
                anchor: [x, y],
            })
        });
        self.wall_info = info;
    }

    /// Draws the album info card as an overlay above the tiles, anchored in
    /// wall coordinates with its pointer so scrolling cannot drag it along.
    fn wall_info_layer(&self, width: f32, height: f32) -> Option<Element<'_, Message>> {
        let info = self.wall_info.as_ref()?;
        let group = self.album_group(&info.key)?;
        let accent = self.accent();
        let muted = self.muted();
        let text_color = self.text_color();

        let vocal_counts = self.album_vocal_counts(group);
        let quality_counts = self.album_quality_counts(group);
        let quality_summary = quality_counts
            .iter()
            .take(WALL_INFO_MAX_QUALITY_LINES)
            .map(|(label, count)| format!("{label} × {count}"))
            .collect::<Vec<_>>()
            .join(" · ");
        let quality_overflow = quality_counts
            .len()
            .saturating_sub(WALL_INFO_MAX_QUALITY_LINES);
        let artist = if group.artist.trim().is_empty() {
            "未知艺术家"
        } else {
            group.artist.as_str()
        };
        let total_duration = format_ms(self.album_duration_ms(group));
        let [active_references, invalid_references] = self.album_reference_counts(group);

        let mut content = column![
            text(group.album.as_str())
                .font(typography::ui_font())
                .size(self.px(typography::CALLOUT))
                .color(text_color)
                .width(Length::Fill)
                .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
            text(artist)
                .font(typography::ui_font())
                .size(self.px(typography::LABEL))
                .color(muted)
                .width(Length::Fill)
                .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
            text(format!(
                "{} 首歌曲 · {} 个文件 · {total_duration}",
                group.songs.len(),
                group.indices.len(),
            ))
            .font(typography::ui_font())
            .size(self.px(typography::LABEL))
            .color(muted)
            .width(Length::Fill)
            .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
            text("歌曲分类")
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(accent),
            text(format!(
                "人声 {} · 纯音乐 {} · 未判定 {} · 未分类 {}",
                vocal_counts.vocal,
                vocal_counts.instrumental,
                vocal_counts.unknown,
                vocal_counts.unclassified,
            ))
            .font(typography::ui_font())
            .size(self.px(typography::LABEL))
            .color(muted)
            .width(Length::Fill)
            .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
            text(format!("文件规格（{} 个文件）", group.indices.len()))
                .font(typography::ui_font())
                .size(self.px(typography::CAPTION))
                .color(accent),
        ];

        if quality_counts.is_empty() {
            content = content.push(
                text("暂无规格信息")
                    .font(typography::ui_font())
                    .size(self.px(typography::LABEL))
                    .color(muted),
            );
        } else {
            content = content.push(
                text(quality_summary)
                    .font(typography::ui_font())
                    .size(self.px(typography::LABEL))
                    .color(muted),
            );
            if quality_overflow > 0 {
                content = content.push(
                    text(format!("还有 {quality_overflow} 种规格"))
                        .font(typography::ui_font())
                        .size(self.px(typography::LABEL))
                        .color(muted),
                );
            }
        }

        if active_references > 0 || invalid_references > 0 {
            let reference_text = match (active_references, invalid_references) {
                (active, 0) => format!("含 {active} 首专辑引用"),
                (0, invalid) => format!("含 {invalid} 首失效专辑引用"),
                (active, invalid) => {
                    format!("专辑引用 {active} 首，失效 {invalid} 首")
                }
            };
            content = content.push(
                text(reference_text)
                    .font(typography::ui_font())
                    .size(self.px(typography::LABEL))
                    .color(if invalid_references > 0 {
                        Color::from_rgb(1.0, 0.62, 0.35)
                    } else {
                        muted
                    })
                    .width(Length::Fill)
                    .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
            );
        }

        let content = content.spacing(4).width(Length::Fill);

        let (base, alpha) = self.panel_fill();
        let card = container(content.width(Length::Fill).height(Length::Fill))
            .width(Length::Fixed(WALL_INFO_WIDTH))
            .height(Length::Fixed(WALL_INFO_HEIGHT))
            .padding(12)
            .clip(true)
            .style(move |_| container::Style {
                background: Some(Background::Color(Color { a: alpha, ..base })),
                border: Border {
                    radius: 10.0.into(),
                    color: Color { a: 0.45, ..accent },
                    width: 1.0,
                },
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.28),
                    offset: Vector::new(0.0, 4.0),
                    blur_radius: 12.0,
                },
                ..container::Style::default()
            });

        let origin = Self::wall_info_origin(info.anchor, [width, height]);
        Some(
            Canvas::new(
                vec![Placed {
                    element: card.into(),
                    position: origin,
                    size: Size::new(WALL_INFO_WIDTH, WALL_INFO_HEIGHT),
                }],
                Length::Fixed(width),
                Length::Fixed(height),
                Size::new(width, height),
            )
            .into(),
        )
    }

    /// Places the info card beside the pointer, flipping left/up near the
    /// right/bottom edge and clamping to the viewport.
    pub(crate) fn wall_info_origin(anchor: [f32; 2], viewport: [f32; 2]) -> Point {
        let max_x = (viewport[0] - WALL_INFO_WIDTH).max(0.0);
        let max_y = (viewport[1] - WALL_INFO_HEIGHT).max(0.0);
        let mut x = anchor[0] + WALL_INFO_GAP;
        let mut y = anchor[1] + WALL_INFO_GAP;
        if x > max_x {
            x = anchor[0] - WALL_INFO_WIDTH - WALL_INFO_GAP;
        }
        if y > max_y {
            y = anchor[1] - WALL_INFO_HEIGHT - WALL_INFO_GAP;
        }
        Point::new(x.clamp(0.0, max_x), y.clamp(0.0, max_y))
    }

    /// Finds the album under a canvas position, using the same wrapped layout
    /// the tiles were built from.
    fn wall_tile_at(&self, x: f32, y: f32) -> Option<String> {
        let (width, height) = (self.wall_size[0], self.wall_size[1]);
        let total = self.wall_total_height;
        let placements = &self.wall_placements;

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
                for (group_index, placement) in self.visible_indices.iter().zip(placements) {
                    let left = placement.x + origin_x + copy_x as f32 * period_x;
                    let top = placement.y + origin_y + copy_y as f32 * period_y;

                    if x >= left
                        && x <= left + placement.width
                        && y >= top
                        && y <= top + placement.height
                    {
                        return self
                            .wall_groups
                            .get(*group_index)
                            .map(|group| group.key.clone());
                    }
                }
            }
        }

        None
    }

    fn tile<'a>(
        &'a self,
        group: &'a AlbumGroup,
        placement: &wall::Placement,
        art: Option<&WallArt>,
        is_playing: bool,
        accent: Color,
        treatment: Option<WallEffect>,
    ) -> Element<'a, Message> {
        let material = self.material();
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

        // A dimmed tile in duotone mode uses the pre-generated ramp; the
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
                text(title)
                    .font(typography::ui_font())
                    .size(self.px(title_size))
                    .color(Color::WHITE),
                text(subtitle)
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
                    .style(move |_| container::Style {
                        background: Some(Background::Color(Color::from_rgba(
                            0.0,
                            0.0,
                            0.0,
                            material.wall_dim,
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
                            a: material.wall_tint,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_card_sits_beside_the_pointer_and_flips_near_edges() {
        assert_eq!(
            App::wall_info_origin([100.0, 100.0], [800.0, 600.0]),
            Point::new(112.0, 112.0)
        );
        assert_eq!(
            App::wall_info_origin([780.0, 590.0], [800.0, 600.0]),
            Point::new(440.0, 402.0)
        );
        // A viewport smaller than the card clamps it to the origin.
        assert_eq!(
            App::wall_info_origin([10.0, 10.0], [200.0, 80.0]),
            Point::new(0.0, 0.0)
        );
    }
}
