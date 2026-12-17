//! The lyric canvas: token layout, sweep colour and the scrim.
//!
//! One canvas per layer. This one draws the token layer only; the frost image
//! is a widget behind it, which is what lets the text sit above the cover on
//! every backend.

use iced::advanced::text::{self, Paragraph as _};
use iced::widget::canvas;
use iced::{Color, Font, Point, Rectangle, Size};

use v1vid_core::lyrics::LyricToken;

use crate::stage::scene::{
    Anchor, Background, ColorSpec, EffectElement, Horizontal, TextBind, TextElement, TokenStyle,
    TokensElement, Vertical,
};
use crate::stage::spring::Property;
use crate::stage::timeline::{Cursor, LineTimeline};

/// Space between the text block and the stage edge for anchored layouts.
const MARGIN: f32 = 48.0;

/// Every stage text uses advanced shaping. `Basic` does no font fallback, so a
/// CJK glyph missing from the chosen family draws as a tofu box, while the
/// other pages (default shaping) fall back to a system font.
const SHAPING: text::Shaping = text::Shaping::Advanced;

/// Extra space the text gets for descenders when a row is positioned by its
/// top edge.
const LINE_HEIGHT_FACTOR: f32 = 1.45;

pub struct StageProgram<'a> {
    /// The element this canvas draws. One canvas per element keeps each
    /// element's layout cache to itself.
    pub element: &'a TokensElement,
    pub line: Option<&'a LineTimeline>,
    pub cursor: Option<Cursor>,
    /// How far this element follows the camera.
    pub parallax: f32,
    pub font: Font,
    pub accent: Color,
    pub muted: Color,
    /// The palette text colour, for `ColorSpec::Text`.
    pub text: Color,
    pub scale: f32,
    /// Camera offset in pixels.
    pub camera: f32,
    /// The line's own entrance value.
    pub line_motion: Property,
    /// Lift of the token that just started.
    pub token_lift: f32,
}

/// Stage-level messages: the load notice and the empty-lyric hints. Separate
/// from the token canvas so a scene with several token elements does not draw
/// them once per element.
pub struct HintProgram<'a> {
    pub notice: Option<&'a str>,
    pub line: Option<&'a LineTimeline>,
    pub font: Font,
    pub muted: Color,
    pub scale: f32,
}

#[derive(Default)]
pub struct StageCanvasState {
    key: Option<LayoutKey>,
    widths: Vec<f32>,
    rows: Vec<Vec<usize>>,
    row_widths: Vec<f32>,
}

/// What the measured layout depends on. Floats are compared by bits so a
/// value that did not change cannot look changed after a round trip.
#[derive(Clone, Copy, PartialEq, Eq)]
struct LayoutKey {
    start: i64,
    end: i64,
    count: usize,
    text_hash: u64,
    font: Font,
    size: u32,
    width: u32,
    max_width: u32,
    space: u32,
}

/// Cached width for a plain text element. A text element can show the whole
/// line or one token; both are borrowed from the timeline now, and only the
/// shaping measurement is cached here.
#[derive(Default)]
pub struct TextLayoutCache {
    text: String,
    font: Option<Font>,
    size: u32,
    width: f32,
}

impl<Message> canvas::Program<Message> for StageProgram<'_> {
    type State = std::cell::RefCell<StageCanvasState>;

    fn draw(
        &self,
        state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut state = state.borrow_mut();
        let state = &mut *state;
        let mut frame = canvas::Frame::new(renderer, bounds.size());

        let Some(line) = self.line else {
            return vec![frame.into_geometry()];
        };
        if line.tokens.is_empty() {
            return vec![frame.into_geometry()];
        }

        let element = self.element;

        let size = element.font.size * self.scale;
        let font = Font {
            weight: weight(element.font.weight),
            ..self.font
        };
        let space = size * element.layout.space;
        let max_width = (element.layout.max_width * bounds.width).max(1.0);

        let key = LayoutKey {
            start: line.start_ms,
            end: line.end_ms,
            count: line.tokens.len(),
            text_hash: line.layout_hash(),
            font,
            size: size.to_bits(),
            width: bounds.width.to_bits(),
            max_width: max_width.to_bits(),
            space: space.to_bits(),
        };

        if state.key != Some(key) {
            state.widths = line
                .tokens
                .iter()
                .map(|token| measure(&token.text, size, font))
                .collect();
            let spaced: Vec<bool> = line.tokens.iter().map(|token| token.space_before).collect();
            state.rows = if element.layout.wrap {
                wrap(&state.widths, &spaced, space, max_width)
            } else {
                vec![(0..line.tokens.len()).collect()]
            };
            state.row_widths = state
                .rows
                .iter()
                .map(|row| {
                    row.iter()
                        .enumerate()
                        .map(|(position, index)| {
                            state.widths[*index]
                                + leading_space(&line.tokens[*index], position == 0, space)
                        })
                        .sum()
                })
                .collect();
            state.key = Some(key);
        }

        let line_height = size * LINE_HEIGHT_FACTOR;
        let block_width = state.row_widths.iter().copied().fold(0.0, f32::max);
        let block_height = state.rows.len() as f32 * line_height;

        let (block_x, block_y) = block_origin(bounds, element.anchor, block_width, block_height);
        let block_y = block_y + self.camera * self.parallax + self.line_motion.dy;

        for (row_index, (row, row_width)) in state.rows.iter().zip(&state.row_widths).enumerate() {
            let x = match element.anchor.h {
                Horizontal::Left => block_x,
                Horizontal::Center => block_x + (block_width - row_width) / 2.0,
                Horizontal::Right => block_x + block_width - row_width,
            };
            let mut x = x;
            let y = block_y + row_index as f32 * line_height;

            for (position, index) in row.iter().enumerate() {
                let token = &line.tokens[*index];
                x += leading_space(token, position == 0, space);
                let color = token_color(
                    *index,
                    self.cursor,
                    &element.style,
                    base_color(element, self.cursor.map(|cursor| cursor.line_index)),
                    self.accent,
                    self.muted,
                    self.text,
                );
                let color = Color {
                    a: color.a * self.line_motion.opacity,
                    ..color
                };
                let lift = if self.cursor.map(|cursor| cursor.token_index) == Some(*index) {
                    self.token_lift
                } else {
                    0.0
                };

                frame.fill_text(canvas::Text {
                    content: token.text.as_str().into(),
                    position: Point::new(x, y + lift),
                    max_width: bounds.width,
                    color,
                    size: size.into(),
                    line_height: text::LineHeight::default(),
                    font,
                    align_x: text::Alignment::Left,
                    align_y: iced::alignment::Vertical::Top,
                    shaping: SHAPING,
                });

                x += state.widths[*index];
            }
        }

        vec![frame.into_geometry()]
    }
}

impl<Message> canvas::Program<Message> for HintProgram<'_> {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());

        if let Some(notice) = self.notice {
            frame.fill_text(canvas::Text {
                content: notice.into(),
                position: Point::new(bounds.width / 2.0, MARGIN / 2.0),
                max_width: bounds.width - MARGIN * 2.0,
                color: Color {
                    a: 0.55,
                    ..self.muted
                },
                size: (12.0 * self.scale).into(),
                line_height: text::LineHeight::default(),
                font: self.font,
                align_x: text::Alignment::Center,
                align_y: iced::alignment::Vertical::Center,
                shaping: SHAPING,
            });
        }

        let hint = match self.line {
            None => Some("暂无歌词"),
            Some(line) if line.tokens.is_empty() => Some("· · ·"),
            Some(_) => None,
        };
        if let Some(hint) = hint {
            draw_hint(&mut frame, bounds, hint, self.muted, self.font, self.scale);
        }

        vec![frame.into_geometry()]
    }
}

/// A plain text element: the current line, or one of its tokens.
pub struct TextProgram<'a> {
    pub element: &'a TextElement,
    pub line: Option<&'a LineTimeline>,
    pub parallax: f32,
    pub camera: f32,
    pub font: Font,
    pub accent: Color,
    pub muted: Color,
    pub text: Color,
    pub scale: f32,
    /// The element's entrance value.
    pub motion: Property,
}

impl<Message> canvas::Program<Message> for TextProgram<'_> {
    type State = std::cell::RefCell<TextLayoutCache>;

    fn draw(
        &self,
        state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());

        let Some(line) = self.line else {
            return vec![frame.into_geometry()];
        };
        let Some(content) = text_content(&self.element.bind, line) else {
            return vec![frame.into_geometry()];
        };
        if content.is_empty() {
            return vec![frame.into_geometry()];
        }

        let size = self.element.font.size * self.scale;
        let font = Font {
            weight: weight(self.element.font.weight),
            ..self.font
        };
        let size_bits = size.to_bits();
        let mut cache = state.borrow_mut();
        let width = if cache.font == Some(font) && cache.size == size_bits && cache.text == content
        {
            cache.width
        } else {
            let width = measure(content, size, font);
            cache.text.clear();
            cache.text.push_str(content);
            cache.font = Some(font);
            cache.size = size_bits;
            cache.width = width;
            width
        };
        let (x, y) = block_origin(
            bounds,
            self.element.anchor,
            width,
            size * LINE_HEIGHT_FACTOR,
        );
        let color = resolve(&self.element.font.color, self.accent, self.muted, self.text);
        let color = Color {
            a: color.a * self.motion.opacity,
            ..color
        };

        frame.fill_text(canvas::Text {
            content: content.into(),
            position: Point::new(x, y + self.camera * self.parallax + self.motion.dy),
            max_width: (bounds.width - MARGIN * 2.0).max(1.0),
            color,
            size: size.into(),
            line_height: text::LineHeight::default(),
            font,
            align_x: text::Alignment::Left,
            align_y: iced::alignment::Vertical::Top,
            shaping: SHAPING,
        });

        vec![frame.into_geometry()]
    }
}

/// A scene image, placed at its intrinsic size.
pub struct ImageProgram<'a> {
    pub handle: &'a iced::widget::image::Handle,
    pub size: Size,
    pub anchor: Anchor,
    pub opacity: f32,
    pub parallax: f32,
    pub camera: f32,
}

impl<Message> canvas::Program<Message> for ImageProgram<'_> {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let (x, y) = block_origin(bounds, self.anchor, self.size.width, self.size.height);
        let image_bounds = Rectangle {
            x,
            y: y + self.camera * self.parallax,
            width: self.size.width,
            height: self.size.height,
        };
        frame.draw_image(
            image_bounds,
            canvas::Image::new(self.handle.clone()).opacity(self.opacity),
        );

        vec![frame.into_geometry()]
    }
}

/// A generated `effect` element. v1 draws the `orb` preset: a petalled
/// silhouette, a layered outline that reads as a glow, an inner disc and a
/// tick ring, all rotated and pulsed by the playback clock. Pure vector
/// drawing, so it needs no shader and no asset.
pub struct EffectProgram<'a> {
    pub element: &'a EffectElement,
    /// Playback seconds; paused stages hold it.
    pub clock: f32,
    /// Smoothed output peak, 0..1.
    pub level: f32,
    pub parallax: f32,
    pub camera: f32,
    pub accent: Color,
    pub muted: Color,
    pub text: Color,
}

impl<Message> canvas::Program<Message> for EffectProgram<'_> {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let element = self.element;
        let radius = element.radius;
        let size = radius * 2.0;
        let (x, y) = block_origin(bounds, element.anchor, size, size);
        let color = resolve(&element.color, self.accent, self.muted, self.text);
        let opacity = element.opacity;

        let turn = std::f32::consts::TAU;
        let angle = self.clock * turn * element.spin + element.phase;
        let pulse = 1.0 + element.pulse * (self.clock * turn * element.pulse_hz).sin();

        frame.with_save(|frame| {
            frame.translate(iced::Vector::new(
                x + radius,
                y + radius + self.camera * self.parallax,
            ));
            frame.rotate(angle);
            frame.scale(pulse);

            // The hard circle is exact; only the halo around it wobbles.
            let circle = canvas::Path::circle(Point::ORIGIN, radius);
            frame.fill(
                &circle,
                Color {
                    a: 0.10 * opacity,
                    ..color
                },
            );
            frame.stroke(
                &circle,
                canvas::Stroke::default()
                    .with_color(Color {
                        a: 0.45 * opacity,
                        ..color
                    })
                    .with_width(2.0),
            );

            if element.ticks > 0 {
                let inner = radius * 0.66;
                let outer = radius * 0.82 + element.tick_length * 0.1;
                let step = std::f32::consts::TAU / element.ticks as f32;
                let ticks = canvas::Path::new(|builder| {
                    for index in 0..element.ticks {
                        let (sin, cos) = (index as f32 * step).sin_cos();
                        builder.move_to(Point::new(inner * cos, inner * sin));
                        builder.line_to(Point::new(outer * cos, outer * sin));
                    }
                });
                frame.stroke(
                    &ticks,
                    canvas::Stroke::default()
                        .with_color(Color {
                            a: 0.55 * opacity,
                            ..color
                        })
                        .with_width(1.5),
                );
            }

            // The halo leans on the loudness: louder opens it and brightens
            // the layered outline.
            let level = self.level.clamp(0.0, 1.0);
            let halo_radius =
                radius * (1.05 + element.wobble * 0.5 + element.response * level * 0.35);
            let halo = halo_path(halo_radius, element.wobble, self.clock, level);
            frame.fill(
                &halo,
                Color {
                    a: (0.04 + 0.08 * level) * opacity,
                    ..color
                },
            );

            let glow = element.glow * (0.35 + 0.65 * level);
            let layers = 6;
            for layer in 0..layers {
                let t = layer as f32 / (layers - 1) as f32;
                let width = 2.0 + 24.0 * (1.0 - t);
                let alpha = opacity * glow * 0.10 * (1.0 - t * 0.7);
                frame.stroke(
                    &halo,
                    canvas::Stroke::default()
                        .with_color(Color { a: alpha, ..color })
                        .with_width(width),
                );
            }
        });

        vec![frame.into_geometry()]
    }
}

/// The soft halo: a circle whose edge drifts with a few slow harmonics. It is
/// where the loudness response shows; the inner circle stays exact.
fn halo_path(radius: f32, wobble: f32, clock: f32, level: f32) -> canvas::Path {
    canvas::Path::new(|builder| {
        const STEPS: usize = 240;
        let drift = clock * 0.5;
        let amplitude = wobble * (0.6 + 0.4 * level);
        for index in 0..STEPS {
            let angle = index as f32 / STEPS as f32 * std::f32::consts::TAU;
            let lobes = 0.6 * (3.0 * angle + drift).sin()
                + 0.3 * (5.0 * angle - drift * 0.8 + 1.3).sin()
                + 0.1 * (7.0 * angle + 2.1).sin();
            let r = radius * (1.0 + amplitude * lobes);
            let point = Point::new(r * angle.cos(), r * angle.sin());
            if index == 0 {
                builder.move_to(point);
            } else {
                builder.line_to(point);
            }
        }
        builder.close();
    })
}

/// The text a `Text` element shows. Loading rejects every other binding.
fn text_content<'a>(bind: &TextBind, line: &'a LineTimeline) -> Option<&'a str> {
    match bind {
        TextBind::Line => Some(line.text()),
        TextBind::Token { index } => line.tokens.get(*index).map(|token| token.text.as_str()),
    }
}

/// The base colour for the current line: `line_colors` cycled by line index,
/// otherwise the element's `font.color`.
fn base_color(element: &TokensElement, line: Option<usize>) -> &ColorSpec {
    match line {
        Some(index) if !element.line_colors.is_empty() => {
            &element.line_colors[index % element.line_colors.len()]
        }
        _ => &element.font.color,
    }
}

fn block_origin(bounds: Rectangle, anchor: Anchor, width: f32, height: f32) -> (f32, f32) {
    let x = match anchor.h {
        Horizontal::Left => MARGIN,
        Horizontal::Center => (bounds.width - width) / 2.0,
        Horizontal::Right => bounds.width - MARGIN - width,
    };
    let y = match anchor.v {
        Vertical::Top => MARGIN,
        Vertical::Center => (bounds.height - height) / 2.0,
        Vertical::Bottom => bounds.height - MARGIN - height,
    };

    (x + anchor.dx, y + anchor.dy)
}

/// The space drawn before a token. A row's first token never has one, and
/// a token the source did not space stays flush with the one before it.
fn leading_space(token: &LyricToken, first_in_row: bool, space: f32) -> f32 {
    if first_in_row || !token.space_before {
        0.0
    } else {
        space
    }
}

/// Wraps token indices into rows no wider than `max_width`.
fn wrap(widths: &[f32], spaced: &[bool], space: f32, max_width: f32) -> Vec<Vec<usize>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut used = 0.0;

    for (index, width) in widths.iter().enumerate() {
        let lead = if spaced[index] { space } else { 0.0 };
        let next = if row.is_empty() {
            *width
        } else {
            used + lead + width
        };

        if !row.is_empty() && next > max_width {
            rows.push(std::mem::take(&mut row));
            used = *width;
        } else {
            used = next;
        }
        row.push(index);
    }

    if !row.is_empty() {
        rows.push(row);
    }
    rows
}

fn token_color(
    index: usize,
    cursor: Option<Cursor>,
    style: &TokenStyle,
    base: &ColorSpec,
    accent: Color,
    muted: Color,
    text: Color,
) -> Color {
    let future = style.future_color.as_ref().map_or_else(
        || resolve(base, accent, muted, text),
        |spec| resolve(spec, accent, muted, text),
    );
    let past = style
        .past_color
        .as_ref()
        .map_or(accent, |spec| resolve(spec, accent, muted, text));
    let active = style
        .active_color
        .as_ref()
        .map_or(accent, |spec| resolve(spec, accent, muted, text));

    let Some(cursor) = cursor else {
        return Color {
            a: style.future,
            ..future
        };
    };

    if index < cursor.token_index {
        Color {
            a: style.past,
            ..past
        }
    } else if index > cursor.token_index {
        Color {
            a: style.future,
            ..future
        }
    } else {
        Color {
            a: style.active,
            ..mix(future, active, cursor.token_progress)
        }
    }
}

/// A palette or literal colour from the scene.
fn resolve(spec: &ColorSpec, accent: Color, muted: Color, text: Color) -> Color {
    match spec {
        ColorSpec::Accent => accent,
        ColorSpec::Text => text,
        ColorSpec::Muted => muted,
        ColorSpec::Rgba(rgba) => Color {
            r: rgba[0],
            g: rgba[1],
            b: rgba[2],
            a: rgba[3],
        },
    }
}

fn mix(from: Color, to: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    Color {
        r: from.r + (to.r - from.r) * t,
        g: from.g + (to.g - from.g) * t,
        b: from.b + (to.b - from.b) * t,
        a: from.a + (to.a - from.a) * t,
    }
}

fn draw_hint(
    frame: &mut canvas::Frame,
    bounds: Rectangle,
    content: &str,
    muted: Color,
    font: Font,
    scale: f32,
) {
    frame.fill_text(canvas::Text {
        content: content.into(),
        position: Point::new(bounds.width / 2.0, bounds.height / 2.0),
        max_width: bounds.width,
        color: Color { a: 0.45, ..muted },
        size: (18.0 * scale).into(),
        line_height: text::LineHeight::default(),
        font,
        align_x: text::Alignment::Center,
        align_y: iced::alignment::Vertical::Center,
        shaping: SHAPING,
    });
}

/// Width of `content` at `size`.
///
/// `canvas::Text` has no measuring method, so this builds the same paragraph
/// the renderer would and asks for its minimum width. Results are cached per
/// line in [`StageCanvasState`]; this must not run per token per frame.
fn measure(content: &str, size: f32, font: Font) -> f32 {
    let paragraph = <iced::Renderer as text::Renderer>::Paragraph::with_text(text::Text {
        content,
        bounds: Size::new(f32::INFINITY, f32::INFINITY),
        size: size.into(),
        line_height: text::LineHeight::default(),
        font,
        align_x: text::Alignment::Left,
        align_y: iced::alignment::Vertical::Top,
        shaping: SHAPING,
        wrapping: text::Wrapping::None,
    });

    paragraph.min_width()
}

/// CSS font weight to the closest iced weight.
fn weight(css: u16) -> iced::font::Weight {
    use iced::font::Weight;

    match css {
        0..=149 => Weight::Thin,
        150..=249 => Weight::ExtraLight,
        250..=349 => Weight::Light,
        350..=449 => Weight::Normal,
        450..=549 => Weight::Medium,
        550..=649 => Weight::Semibold,
        650..=749 => Weight::Bold,
        750..=849 => Weight::ExtraBold,
        _ => Weight::Black,
    }
}

/// What the backdrop layer paints under the lyrics.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BackdropPaint {
    /// A scene colour that replaces the window tint. `None` leaves the window
    /// background alone: the window already paints `scrim` at its own opacity,
    /// so painting it again here would double the veil and hide the wallpaper.
    pub fill: Option<Color>,
    /// Colour laid over the cover, at `dim` opacity.
    pub scrim: Color,
    /// Dim laid over the cover; zero when the scene has none.
    pub dim: f32,
    /// Scale of the cover, centred. `1.0` is a plain backdrop.
    pub zoom: f32,
    /// Whether the scene shows the cover at all.
    pub cover: bool,
}

/// What the backdrop paints for a scene. Only a scene colour fills the canvas;
/// a cover is drawn over the window background and dimmed with `scrim`, so a
/// page without a cover is exactly as translucent as the other pages.
pub fn backdrop_paint(background: &Background, tint: Color) -> BackdropPaint {
    match background {
        Background::Color { rgba } => BackdropPaint {
            fill: Some(Color {
                r: rgba[0],
                g: rgba[1],
                b: rgba[2],
                a: rgba[3],
            }),
            scrim: tint,
            dim: 0.0,
            zoom: 1.0,
            cover: false,
        },
        Background::Frost { dim } => BackdropPaint {
            fill: None,
            scrim: tint,
            dim: *dim,
            zoom: 1.0,
            cover: true,
        },
        Background::Cover { dim, zoom } => BackdropPaint {
            fill: None,
            scrim: tint,
            dim: *dim,
            zoom: *zoom,
            cover: true,
        },
        Background::Shader { .. } => BackdropPaint {
            fill: None,
            scrim: tint,
            dim: 0.0,
            zoom: 1.0,
            cover: false,
        },
    }
}

/// The blurred cover behind the lyrics, moved by its layer's parallax.
pub struct BackdropProgram {
    pub handle: Option<iced::widget::image::Handle>,
    pub offset: f32,
    pub paint: BackdropPaint,
}

impl<Message> canvas::Program<Message> for BackdropProgram {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());

        if let Some(fill) = self.paint.fill {
            frame.fill_rectangle(Point::ORIGIN, bounds.size(), fill);
        }

        if let Some(handle) = &self.handle {
            // The image slides with the camera and is scaled around the
            // centre by the scene's zoom; the scrim keeps the lyrics readable.
            let zoom = self.paint.zoom.max(0.01);
            let width = bounds.width * zoom;
            let height = bounds.height * zoom;
            let image_bounds = Rectangle {
                x: (bounds.width - width) / 2.0,
                y: (bounds.height - height) / 2.0 + self.offset,
                width,
                height,
            };
            frame.draw_image(
                image_bounds,
                canvas::Image::new(handle.clone()).opacity(0.5_f32),
            );

            frame.fill_rectangle(
                Point::ORIGIN,
                bounds.size(),
                Color {
                    a: self.paint.dim,
                    ..self.paint.scrim
                },
            );
        }

        vec![frame.into_geometry()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_never_exceed_the_maximum_width() {
        let widths = [50.0, 50.0, 50.0, 120.0];
        let spaced = [true; 4];
        let rows = wrap(&widths, &spaced, 2.0, 110.0);

        assert_eq!(rows, vec![vec![0, 1], vec![2], vec![3]]);

        for row in &rows {
            let width: f32 = row
                .iter()
                .enumerate()
                .map(|(position, index)| widths[*index] + if position == 0 { 0.0 } else { 2.0 })
                .sum();
            // A single token wider than the row still gets its own row.
            assert!(row.len() == 1 || width <= 110.0, "{width}");
        }
    }

    #[test]
    fn unspaced_tokens_pack_without_a_space_between_them() {
        let widths = [50.0, 50.0, 50.0];
        let spaced = [false; 3];

        assert_eq!(
            wrap(&widths, &spaced, 20.0, 110.0),
            vec![vec![0, 1], vec![2]]
        );
    }

    #[test]
    fn a_single_wide_token_still_gets_a_row() {
        let rows = wrap(&[500.0], &[true], 2.0, 100.0);

        assert_eq!(rows, vec![vec![0]]);
    }

    #[test]
    fn a_cover_scene_leaves_the_window_background_alone() {
        let tint = Color {
            a: 0.72,
            ..Color::from_rgb(0.1, 0.08, 0.07)
        };

        let paint = backdrop_paint(&Background::Frost { dim: 0.45 }, tint);

        // The window already paints this colour; filling again would double
        // the veil and hide the wallpaper.
        assert_eq!(paint.fill, None);
        assert_eq!(paint.scrim, tint);
        assert_eq!(paint.dim, 0.45);
        assert!(paint.cover);
    }

    #[test]
    fn a_scene_colour_replaces_the_tint_and_drops_the_cover() {
        let tint = Color::from_rgb(0.1, 0.08, 0.07);

        let paint = backdrop_paint(
            &Background::Color {
                rgba: [0.2, 0.3, 0.4, 1.0],
            },
            tint,
        );

        assert_eq!(
            paint.fill,
            Some(Color {
                r: 0.2,
                g: 0.3,
                b: 0.4,
                a: 1.0
            })
        );
        assert_eq!(paint.dim, 0.0);
        assert!(!paint.cover);
    }

    #[test]
    fn empty_input_has_no_rows() {
        assert!(wrap(&[], &[], 2.0, 100.0).is_empty());
    }

    #[test]
    fn a_row_never_starts_with_a_space() {
        let spaced = LyricToken {
            start_ms: 0,
            end_ms: 0,
            text: String::new(),
            space_before: true,
        };

        assert_eq!(leading_space(&spaced, true, 9.0), 0.0);
        assert_eq!(leading_space(&spaced, false, 9.0), 9.0);
    }

    fn cursor() -> Cursor {
        Cursor {
            line_index: 0,
            token_index: 1,
            line_progress: 0.5,
            token_progress: 0.5,
        }
    }

    #[test]
    fn the_sweep_moves_from_muted_to_accent() {
        let accent = Color::from_rgb(1.0, 0.0, 0.0);
        let muted = Color::from_rgb(0.0, 0.0, 1.0);
        let text = Color::from_rgb(0.9, 0.9, 0.9);
        let style = TokenStyle::default();
        let base = ColorSpec::Muted;

        let past = token_color(0, Some(cursor()), &style, &base, accent, muted, text);
        let active = token_color(1, Some(cursor()), &style, &base, accent, muted, text);
        let future = token_color(2, Some(cursor()), &style, &base, accent, muted, text);

        assert_eq!(past, accent);
        assert_eq!(active.r, 0.5);
        assert_eq!(active.b, 0.5);
        assert_eq!(future.a, style.future);
        assert_eq!(future.b, 1.0);
    }

    #[test]
    fn the_base_colour_sets_the_future_tokens() {
        let accent = Color::from_rgb(1.0, 0.0, 0.0);
        let muted = Color::from_rgb(0.0, 0.0, 1.0);
        let text = Color::from_rgb(0.9, 0.9, 0.9);
        let style = TokenStyle::default();

        let future = token_color(
            2,
            Some(cursor()),
            &style,
            &ColorSpec::Text,
            accent,
            muted,
            text,
        );

        assert_eq!(future.r, text.r);
        assert_eq!(future.a, style.future);
    }

    #[test]
    fn the_style_can_recolour_each_state() {
        let style = TokenStyle {
            past_color: Some(ColorSpec::Rgba([0.0, 1.0, 0.0, 1.0])),
            active_color: Some(ColorSpec::Rgba([0.0, 0.0, 1.0, 1.0])),
            future_color: Some(ColorSpec::Rgba([1.0, 0.0, 0.0, 1.0])),
            ..TokenStyle::default()
        };
        let accent = Color::from_rgb(1.0, 1.0, 0.0);
        let muted = Color::from_rgb(0.5, 0.5, 0.5);
        let text = Color::from_rgb(0.9, 0.9, 0.9);

        let past = token_color(
            0,
            Some(cursor()),
            &style,
            &ColorSpec::Muted,
            accent,
            muted,
            text,
        );
        let active = token_color(
            1,
            Some(cursor()),
            &style,
            &ColorSpec::Muted,
            accent,
            muted,
            text,
        );
        let future = token_color(
            2,
            Some(cursor()),
            &style,
            &ColorSpec::Muted,
            accent,
            muted,
            text,
        );

        assert_eq!((past.r, past.g, past.b), (0.0, 1.0, 0.0));
        // Halfway through the sweep the active token is half future, half
        // active, so the blue channel proves `active_color` is in use.
        assert_eq!((active.r, active.g, active.b), (0.5, 0.0, 0.5));
        assert_eq!((future.r, future.g, future.b), (1.0, 0.0, 0.0));
    }

    #[test]
    fn a_cover_scene_carries_its_zoom() {
        let tint = Color::from_rgb(0.1, 0.1, 0.1);

        let paint = backdrop_paint(
            &Background::Cover {
                zoom: 1.6,
                dim: 0.4,
            },
            tint,
        );

        assert_eq!(paint.zoom, 1.6);
        assert!(paint.cover);
    }

    #[test]
    fn line_colors_cycle_by_line_index() {
        let element = TokensElement {
            line_colors: vec![ColorSpec::Accent, ColorSpec::Muted],
            ..TokensElement::default()
        };

        assert_eq!(base_color(&element, Some(0)), &ColorSpec::Accent);
        assert_eq!(base_color(&element, Some(1)), &ColorSpec::Muted);
        assert_eq!(base_color(&element, Some(2)), &ColorSpec::Accent);
        assert_eq!(base_color(&element, None), &element.font.color);
    }

    #[test]
    fn text_elements_read_the_line_or_one_token() {
        let doc = v1vid_core::lyrics::parse_lrc("[00:01.00]Hello world\n", "test");
        let timeline = crate::stage::timeline::Timeline::new(&doc);
        let line = timeline.line(0).unwrap();

        assert_eq!(text_content(&TextBind::Line, line), Some("Hello world"));
        assert_eq!(
            text_content(&TextBind::Token { index: 1 }, line),
            Some("world")
        );
    }

    #[test]
    fn weights_map_to_the_nearest_step() {
        assert_eq!(weight(400), iced::font::Weight::Normal);
        assert_eq!(weight(600), iced::font::Weight::Semibold);
        assert_eq!(weight(900), iced::font::Weight::Black);
    }
}
