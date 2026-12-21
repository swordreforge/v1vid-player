//! Spatial response curve (two channel curves, editing the selected channel)
//! and the small read-only IR frequency-response preview.

use iced::widget::canvas;
use iced::widget::canvas::{Frame, Path, Stroke};
use iced::widget::text;
use iced::{Color, Event, Point, Rectangle, Size};

use v1vid_core::spatial::{ChannelMode, IrResponsePoint, SpatialEqBand};

use crate::app::eq::{MAX_FREQ, MIN_FREQ, ZOOM_STEP, frequency_at, pan_view, zoom_view};
use crate::app::view::eq::WARNING_COLOR;
use crate::app::view::eq::format::{format_axis_freq, format_freq, grid_frequencies};
use crate::app::view::eq::{
    HANDLE_HIT_RADIUS, MAX_DB, MIN_DB, PLOT_BOTTOM, PLOT_LEFT, PLOT_RIGHT, PLOT_TOP,
};
use crate::app::view::spatial::format::{band_response, response_for_bands};
use crate::app::{Message, SpatialMessage};

pub(super) const SECONDARY_COLOR: Color = Color::from_rgb(0.55, 0.72, 0.95);

#[derive(Debug, Clone, Copy)]
pub(super) struct SpatialCurveStyle {
    pub(super) accent: Color,
    pub(super) secondary: Color,
    pub(super) muted: Color,
    pub(super) text_color: Color,
    pub(super) label_size: f32,
    pub(super) font: iced::Font,
}

pub(super) struct SpatialCurveProgram<'a> {
    pub(super) cache: &'a canvas::Cache,
    pub(super) mode: ChannelMode,
    pub(super) primary: &'a [SpatialEqBand],
    pub(super) secondary_bands: &'a [SpatialEqBand],
    pub(super) active_primary: bool,
    pub(super) sample_rate: f32,
    pub(super) view: (f32, f32),
    pub(super) selected: Option<usize>,
    pub(super) shift: bool,
    pub(super) style: SpatialCurveStyle,
}

#[derive(Default)]
pub(super) struct SpatialCurveState {
    drag: Option<Drag>,
    /// Whether the last pointer move was inside the plot (so the readout is
    /// visible). Moves elsewhere need no redraw unless this changes.
    readout_visible: bool,
}

enum Drag {
    Pan { start_x: f32, view: (f32, f32) },
    Point,
}

impl canvas::Program<Message> for SpatialCurveProgram<'_> {
    type State = SpatialCurveState;

    fn update(
        &self,
        state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: iced::mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        match event {
            Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Left)) => {
                let position = cursor.position_in(bounds)?;
                let plot = plot_rect(bounds);
                if !plot_contains(plot, position) {
                    return None;
                }
                let (freq, gain) = value_at(self.view, plot, position);
                state.drag = Some(Drag::Point);
                Some(
                    canvas::Action::publish(Message::Spatial(SpatialMessage::CurvePress(
                        self.handle_at(bounds, position),
                        freq,
                        gain,
                    )))
                    .and_capture(),
                )
            }
            Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Middle)) => {
                let position = cursor.position_in(bounds)?;
                state.drag = Some(Drag::Pan {
                    start_x: position.x,
                    view: self.view,
                });
                Some(canvas::Action::capture())
            }
            Event::Mouse(iced::mouse::Event::CursorMoved { position }) => {
                let local = Point::new(position.x - bounds.x, position.y - bounds.y);
                let plot = plot_rect(bounds);
                let readout_visible =
                    plot.width > 1.0 && plot.height > 1.0 && plot_contains(plot, local);
                let Some(drag) = state.drag.as_ref() else {
                    if readout_visible == state.readout_visible {
                        return None;
                    }
                    state.readout_visible = readout_visible;
                    return Some(canvas::Action::request_redraw());
                };
                state.readout_visible = readout_visible;
                match drag {
                    Drag::Pan { start_x, view } => {
                        let view = pan_view(*view, local.x - start_x, bounds.width);
                        Some(
                            canvas::Action::publish(Message::Spatial(SpatialMessage::View(
                                view.0, view.1,
                            )))
                            .and_capture(),
                        )
                    }
                    Drag::Point => {
                        let plot = plot_rect(bounds);
                        if plot.width <= 1.0 || plot.height <= 1.0 {
                            return Some(canvas::Action::capture());
                        }
                        let (freq, gain) = value_at(self.view, plot, local);
                        Some(
                            canvas::Action::publish(Message::Spatial(SpatialMessage::CurveDrag(
                                freq, gain,
                            )))
                            .and_capture(),
                        )
                    }
                }
            }
            Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)) => {
                if !matches!(state.drag, Some(Drag::Point)) {
                    return None;
                }
                state.drag = None;
                Some(
                    canvas::Action::publish(Message::Spatial(SpatialMessage::Commit)).and_capture(),
                )
            }
            Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Middle)) => {
                if !matches!(state.drag, Some(Drag::Pan { .. })) {
                    return None;
                }
                state.drag = None;
                Some(canvas::Action::capture())
            }
            Event::Mouse(iced::mouse::Event::WheelScrolled { delta }) => {
                let position = cursor.position_in(bounds)?;
                let (scroll_x, scroll_y) = match delta {
                    iced::mouse::ScrollDelta::Lines { x, y } => (*x, *y),
                    iced::mouse::ScrollDelta::Pixels { x, y } => (*x, *y),
                };
                if let Some(index) = self.handle_at(bounds, position) {
                    let amount = if self.shift && scroll_x.abs() > scroll_y.abs() {
                        scroll_x
                    } else {
                        scroll_y
                    };
                    if amount == 0.0 {
                        return None;
                    }
                    let steps = amount.signum();
                    let message = if self.shift {
                        SpatialMessage::WheelGain(index, steps)
                    } else {
                        SpatialMessage::WheelQ(index, steps)
                    };
                    return Some(canvas::Action::publish(Message::Spatial(message)).and_capture());
                }
                let factor = if scroll_y > 0.0 {
                    1.0 / ZOOM_STEP
                } else if scroll_y < 0.0 {
                    ZOOM_STEP
                } else {
                    return None;
                };
                let plot = plot_rect(bounds);
                let fraction = ((position.x - plot.x) / plot.width.max(1.0)).clamp(0.0, 1.0);
                let at = frequency_at(self.view, fraction);
                let view = zoom_view(self.view, at, factor);
                Some(
                    canvas::Action::publish(Message::Spatial(SpatialMessage::View(view.0, view.1)))
                        .and_capture(),
                )
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        cursor: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let cached = self.cache.draw(renderer, bounds.size(), |frame| {
            self.draw_static(frame, bounds);
        });
        let mut live = Frame::new(renderer, bounds.size());
        self.draw_readout(&mut live, bounds, cursor);
        vec![cached, live.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        state: &Self::State,
        bounds: Rectangle,
        cursor: iced::mouse::Cursor,
    ) -> iced::mouse::Interaction {
        match state.drag {
            Some(Drag::Point) => return iced::mouse::Interaction::Crosshair,
            Some(Drag::Pan { .. }) => return iced::mouse::Interaction::Grabbing,
            None => {}
        }
        let Some(position) = cursor.position_in(bounds) else {
            return iced::mouse::Interaction::default();
        };
        if self.handle_at(bounds, position).is_some() {
            iced::mouse::Interaction::Pointer
        } else if plot_contains(plot_rect(bounds), position) {
            iced::mouse::Interaction::Crosshair
        } else {
            iced::mouse::Interaction::default()
        }
    }
}

impl SpatialCurveProgram<'_> {
    fn active_bands(&self) -> &[SpatialEqBand] {
        if self.active_primary {
            self.primary
        } else {
            self.secondary_bands
        }
    }

    fn handle_at(&self, bounds: Rectangle, position: Point) -> Option<usize> {
        let plot = plot_rect(bounds);
        let mut best: Option<(usize, f32)> = None;
        for (index, band) in self.active_bands().iter().enumerate() {
            if !band.freq.is_finite() || band.freq < self.view.0 || band.freq > self.view.1 {
                continue;
            }
            let point = Point::new(self.x_of(plot, band.freq), self.y_of(plot, band.gain_db));
            let dx = point.x - position.x;
            let dy = point.y - position.y;
            let distance = (dx * dx + dy * dy).sqrt();
            if distance <= HANDLE_HIT_RADIUS
                && best.is_none_or(|(_, best_distance)| distance < best_distance)
            {
                best = Some((index, distance));
            }
        }
        best.map(|(index, _)| index)
    }

    fn x_of(&self, plot: Rectangle, freq: f32) -> f32 {
        let log_min = self.view.0.log2();
        let log_max = self.view.1.log2();
        let span = (log_max - log_min).max(1e-6);
        let fraction = ((freq.log2() - log_min) / span).clamp(0.0, 1.0);
        plot.x + fraction * plot.width
    }

    fn y_of(&self, plot: Rectangle, db: f32) -> f32 {
        let db = db.clamp(MIN_DB, MAX_DB);
        let fraction = (MAX_DB - db) / (MAX_DB - MIN_DB);
        plot.y + fraction * plot.height
    }

    fn sample(&self, plot: Rectangle, response: impl Fn(f32) -> f32) -> Vec<Point> {
        let count = (plot.width / 2.0).clamp(120.0, 600.0) as usize;
        let log_min = self.view.0.log2();
        let log_max = self.view.1.log2();
        (0..=count)
            .map(|index| {
                let fraction = index as f32 / count as f32;
                let freq = 2f32.powf(log_min + (log_max - log_min) * fraction);
                Point::new(
                    plot.x + fraction * plot.width,
                    self.y_of(plot, response(freq)),
                )
            })
            .collect()
    }

    fn draw_static(&self, frame: &mut Frame, bounds: Rectangle) {
        let plot = plot_rect(bounds);
        if plot.width <= 1.0 || plot.height <= 1.0 {
            return;
        }
        for db in [-24.0, -18.0, -12.0, -6.0, 0.0, 6.0, 12.0, 18.0, 24.0] {
            let y = self.y_of(plot, db);
            frame.stroke(
                &Path::line(Point::new(plot.x, y), Point::new(plot.x + plot.width, y)),
                Stroke::default()
                    .with_color(if db == 0.0 {
                        Color::from_rgba(1.0, 1.0, 1.0, 0.28)
                    } else {
                        Color::from_rgba(1.0, 1.0, 1.0, 0.09)
                    })
                    .with_width(if db == 0.0 { 1.1 } else { 0.6 }),
            );
        }
        for db in [-24.0, -12.0, 0.0, 12.0, 24.0] {
            frame.fill_text(canvas::Text {
                content: format!("{db:+.0}"),
                position: Point::new(plot.x - 6.0, self.y_of(plot, db)),
                max_width: f32::INFINITY,
                color: self.style.muted,
                size: self.style.label_size.into(),
                line_height: text::LineHeight::default(),
                font: self.style.font,
                align_x: text::Alignment::Right,
                align_y: iced::alignment::Vertical::Center,
                shaping: text::Shaping::Advanced,
            });
        }
        let mut labels = grid_frequencies(self.view);
        if labels.len() < 2 {
            labels = vec![
                frequency_at(self.view, 0.02),
                frequency_at(self.view, 0.5),
                frequency_at(self.view, 0.98),
            ];
        }
        for freq in labels {
            let x = self.x_of(plot, freq);
            frame.stroke(
                &Path::line(Point::new(x, plot.y), Point::new(x, plot.y + plot.height)),
                Stroke::default()
                    .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.09))
                    .with_width(0.6),
            );
            frame.fill_text(canvas::Text {
                content: format_axis_freq(freq),
                position: Point::new(x, plot.y + plot.height + 4.0),
                max_width: f32::INFINITY,
                color: self.style.muted,
                size: self.style.label_size.into(),
                line_height: text::LineHeight::default(),
                font: self.style.font,
                align_x: text::Alignment::Center,
                align_y: iced::alignment::Vertical::Top,
                shaping: text::Shaping::Advanced,
            });
        }

        if let Some(index) = self.selected
            && let Some(band) = self.active_bands().get(index)
        {
            let single = band_response(band, self.sample_rate);
            let points = self.sample(plot, |freq| single.response_db(freq));
            let color = if band.enabled {
                Color::from_rgba(
                    self.style.text_color.r,
                    self.style.text_color.g,
                    self.style.text_color.b,
                    0.45,
                )
            } else {
                Color::from_rgba(
                    self.style.muted.r,
                    self.style.muted.g,
                    self.style.muted.b,
                    0.35,
                )
            };
            frame.stroke(
                &polyline(&points),
                Stroke::default().with_color(color).with_width(1.2),
            );
        }

        if self.mode != ChannelMode::Matrix {
            let primary = response_for_bands(self.primary, self.sample_rate);
            let primary_points = self.sample(plot, |freq| primary.response_db(freq));
            frame.stroke(
                &polyline(&primary_points),
                Stroke::default()
                    .with_color(self.style.accent)
                    .with_width(2.2),
            );
            let secondary = response_for_bands(self.secondary_bands, self.sample_rate);
            let secondary_points = self.sample(plot, |freq| secondary.response_db(freq));
            let dash = [7.0, 5.0];
            let mut stroke = Stroke::default()
                .with_color(self.style.secondary)
                .with_width(1.8);
            stroke.line_dash = canvas::LineDash {
                segments: &dash,
                offset: 0,
            };
            frame.stroke(&polyline(&secondary_points), stroke);
        }

        for (index, band) in self.active_bands().iter().enumerate() {
            if !band.freq.is_finite() || band.freq < self.view.0 || band.freq > self.view.1 {
                continue;
            }
            let point = Point::new(self.x_of(plot, band.freq), self.y_of(plot, band.gain_db));
            let selected = self.selected == Some(index);
            let radius = if selected { 4.5 } else { 3.0 };
            let base = if self.active_primary {
                self.style.accent
            } else {
                self.style.secondary
            };
            let color = if !band.enabled {
                self.style.muted
            } else if band.freq > self.sample_rate * 0.49 {
                WARNING_COLOR
            } else if selected {
                base
            } else {
                Color { a: 0.65, ..base }
            };
            if band.enabled {
                frame.fill(&Path::circle(point, radius), color);
            } else {
                frame.stroke(
                    &Path::circle(point, radius),
                    Stroke::default().with_color(color).with_width(1.2),
                );
            }
            if selected {
                frame.stroke(
                    &Path::circle(point, radius + 2.5),
                    Stroke::default().with_color(color).with_width(1.0),
                );
            }
        }

        frame.stroke(
            &Path::rectangle(
                Point::new(plot.x, plot.y),
                Size::new(plot.width, plot.height),
            ),
            Stroke::default()
                .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.14))
                .with_width(0.8),
        );
    }

    fn draw_readout(&self, frame: &mut Frame, bounds: Rectangle, cursor: iced::mouse::Cursor) {
        let plot = plot_rect(bounds);
        let Some(position) = cursor.position_in(bounds) else {
            return;
        };
        if plot.width <= 1.0 || plot.height <= 1.0 || !plot_contains(plot, position) {
            return;
        }
        let (freq, gain) = value_at(self.view, plot, position);
        frame.fill_text(canvas::Text {
            content: format!("{}  {gain:+.1} dB", format_freq(freq)),
            position: Point::new(plot.x + 6.0, plot.y + 4.0),
            max_width: f32::INFINITY,
            color: self.style.text_color,
            size: self.style.label_size.into(),
            line_height: text::LineHeight::default(),
            font: self.style.font,
            align_x: text::Alignment::Left,
            align_y: iced::alignment::Vertical::Top,
            shaping: text::Shaping::Advanced,
        });
    }
}

/// Small read-only, normalized frequency-response preview for the loaded IR.
pub(super) struct IrPreviewProgram<'a> {
    pub(super) cache: &'a canvas::Cache,
    pub(super) points: &'a [IrResponsePoint],
    pub(super) muted: Color,
    pub(super) label_size: f32,
    pub(super) font: iced::Font,
    pub(super) empty_text: &'a str,
}

impl canvas::Program<Message> for IrPreviewProgram<'_> {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let cached = self.cache.draw(renderer, bounds.size(), |frame| {
            self.draw_static(frame, bounds);
        });
        vec![cached]
    }
}

impl IrPreviewProgram<'_> {
    fn draw_static(&self, frame: &mut Frame, bounds: Rectangle) {
        let plot = Rectangle {
            x: 36.0,
            y: 6.0,
            width: (bounds.width - 46.0).max(1.0),
            height: (bounds.height - 22.0).max(1.0),
        };
        for (db, label) in [(0.0f32, "0"), (-30.0, "-30"), (-60.0, "-60")] {
            let fraction = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
            let y = plot.y + (1.0 - fraction) * plot.height;
            frame.stroke(
                &Path::line(Point::new(plot.x, y), Point::new(plot.x + plot.width, y)),
                Stroke::default()
                    .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.09))
                    .with_width(0.6),
            );
            frame.fill_text(canvas::Text {
                content: label.into(),
                position: Point::new(plot.x - 5.0, y),
                max_width: f32::INFINITY,
                color: self.muted,
                size: self.label_size.into(),
                line_height: text::LineHeight::default(),
                font: self.font,
                align_x: text::Alignment::Right,
                align_y: iced::alignment::Vertical::Center,
                shaping: text::Shaping::Advanced,
            });
        }
        for freq in [20.0f32, 100.0, 1_000.0, 10_000.0, 20_000.0] {
            let fraction =
                ((freq.log2() - 20f32.log2()) / (20_000f32.log2() - 20f32.log2())).clamp(0.0, 1.0);
            let x = plot.x + fraction * plot.width;
            frame.stroke(
                &Path::line(Point::new(x, plot.y), Point::new(x, plot.y + plot.height)),
                Stroke::default()
                    .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.07))
                    .with_width(0.6),
            );
            frame.fill_text(canvas::Text {
                content: format_axis_freq(freq),
                position: Point::new(x, plot.y + plot.height + 3.0),
                max_width: f32::INFINITY,
                color: self.muted,
                size: (self.label_size * 0.9).into(),
                line_height: text::LineHeight::default(),
                font: self.font,
                align_x: text::Alignment::Center,
                align_y: iced::alignment::Vertical::Top,
                shaping: text::Shaping::Advanced,
            });
        }
        if self.points.len() < 2 {
            frame.fill_text(canvas::Text {
                content: self.empty_text.into(),
                position: Point::new(plot.x + plot.width * 0.5, plot.y + plot.height * 0.5),
                max_width: f32::INFINITY,
                color: self.muted,
                size: self.label_size.into(),
                line_height: text::LineHeight::default(),
                font: self.font,
                align_x: text::Alignment::Center,
                align_y: iced::alignment::Vertical::Center,
                shaping: text::Shaping::Advanced,
            });
            return;
        }
        let points: Vec<Point> = self
            .points
            .iter()
            .map(|point| {
                let fx = ((point.freq_hz.max(20.0).log2() - 20f32.log2())
                    / (20_000f32.log2() - 20f32.log2()))
                .clamp(0.0, 1.0);
                let fy = ((point.gain_db.clamp(-60.0, 0.0) + 60.0) / 60.0).clamp(0.0, 1.0);
                Point::new(plot.x + fx * plot.width, plot.y + (1.0 - fy) * plot.height)
            })
            .collect();
        frame.stroke(
            &polyline(&points),
            Stroke::default()
                .with_color(crate::app::view::eq::SPECTRUM_COLOR)
                .with_width(1.8),
        );
        frame.fill_text(canvas::Text {
            content: "归一化 · 独立刻度".into(),
            position: Point::new(plot.x + plot.width - 4.0, plot.y + 3.0),
            max_width: f32::INFINITY,
            color: self.muted,
            size: (self.label_size * 0.9).into(),
            line_height: text::LineHeight::default(),
            font: self.font,
            align_x: text::Alignment::Right,
            align_y: iced::alignment::Vertical::Top,
            shaping: text::Shaping::Advanced,
        });
    }
}

fn plot_contains(plot: Rectangle, position: Point) -> bool {
    position.x >= plot.x
        && position.x <= plot.x + plot.width
        && position.y >= plot.y
        && position.y <= plot.y + plot.height
}

fn value_at(view: (f32, f32), plot: Rectangle, position: Point) -> (f32, f32) {
    let fraction_x = ((position.x - plot.x) / plot.width.max(1.0)).clamp(0.0, 1.0);
    let fraction_y = ((position.y - plot.y) / plot.height.max(1.0)).clamp(0.0, 1.0);
    let freq = frequency_at(view, fraction_x).clamp(MIN_FREQ, MAX_FREQ);
    let gain = (MAX_DB - fraction_y * (MAX_DB - MIN_DB)).clamp(MIN_DB, MAX_DB);
    (freq, gain)
}

fn plot_rect(bounds: Rectangle) -> Rectangle {
    Rectangle {
        x: PLOT_LEFT,
        y: PLOT_TOP,
        width: (bounds.width - PLOT_LEFT - PLOT_RIGHT).max(1.0),
        height: (bounds.height - PLOT_TOP - PLOT_BOTTOM).max(1.0),
    }
}

fn polyline(points: &[Point]) -> Path {
    Path::new(|builder| {
        if let Some((first, rest)) = points.split_first() {
            builder.move_to(*first);
            for point in rest {
                builder.line_to(*point);
            }
        }
    })
}
