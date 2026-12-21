//! The response curve canvas: drawing, hit testing, pointer mapping and the
//! press/drag/wheel gestures that edit bands in place.

use iced::widget::canvas;
use iced::widget::canvas::{Frame, Path, Stroke};
use iced::widget::text;
use iced::{Color, Event, Point, Rectangle, Size};

use v1vid_core::eq::{EqPreset, EqResponse};
use v1vid_core::equal_loudness::{
    EqualLoudnessConfig, LoudnessResponse, iso_contour_difference_db,
};

use crate::app::eq::{MAX_FREQ, MIN_FREQ, ZOOM_STEP, frequency_at, pan_view, zoom_view};
use crate::app::view::eq::format::{
    format_axis_freq, format_freq, grid_frequencies, spectrum_db_at,
};
use crate::app::view::eq::{
    HANDLE_HIT_RADIUS, ISO_COLOR, LOUDNESS_COLOR, MAX_DB, MIN_DB, PLOT_BOTTOM, PLOT_LEFT,
    PLOT_RIGHT, PLOT_TOP, SPECTRUM_COLOR, SPECTRUM_FLOOR_DB, SPECTRUM_TOP_INSET, WARNING_COLOR,
};
use crate::app::{EqMessage, Message};

#[derive(Debug, Clone, Copy)]
pub(super) struct LoudnessCurve {
    pub(super) enabled: bool,
    pub(super) amount: f32,
    pub(super) volume: f32,
}

pub(super) struct CurveProgram<'a> {
    pub(super) cache: &'a canvas::Cache,
    pub(super) preset: &'a EqPreset,
    pub(super) sample_rate: f32,
    pub(super) view: (f32, f32),
    pub(super) selected: Option<usize>,
    pub(super) shift: bool,
    pub(super) loudness: LoudnessCurve,
    /// Normalized 1/24-octave bands, when the grey area is visible and ready.
    pub(super) spectrum: Option<&'a [f32]>,
    pub(super) accent: Color,
    pub(super) muted: Color,
    pub(super) text_color: Color,
    pub(super) label_size: f32,
    pub(super) font: iced::Font,
}

#[derive(Default)]
pub(super) struct CurveState {
    drag: Option<Drag>,
    /// Whether the last pointer move was inside the plot (so the readout is
    /// visible). Moves outside the plot need no redraw unless this changes.
    readout_visible: bool,
}

enum Drag {
    /// Middle-button pan; the left button is reserved for editing the curve.
    Pan { start_x: f32, view: (f32, f32) },
    /// Left button held after a press on the curve: the selected band follows
    /// the pointer.
    Point,
}

impl canvas::Program<Message> for CurveProgram<'_> {
    type State = CurveState;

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
                    canvas::Action::publish(Message::Eq(EqMessage::CurvePress(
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
                // Not a drag: only the hover readout needs to follow the pointer.
                // Request a redraw while inside the plot, or once on the move
                // that leaves it; pointer moves elsewhere on the page do not
                // change anything in this canvas.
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
                // `position` is window-relative while the drag origin came from
                // `position_in`, so convert to canvas-local coordinates.
                state.readout_visible = readout_visible;

                match drag {
                    Drag::Pan { start_x, view } => {
                        let view = pan_view(*view, local.x - start_x, bounds.width);
                        Some(
                            canvas::Action::publish(Message::Eq(EqMessage::View(view.0, view.1)))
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
                            canvas::Action::publish(Message::Eq(EqMessage::CurveDrag(freq, gain)))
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
                Some(canvas::Action::publish(Message::Eq(EqMessage::BandCommit)).and_capture())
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
                    // Some setups send Shift+wheel as a horizontal scroll, so the
                    // dominant axis decides when Shift is held.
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
                        Message::Eq(EqMessage::WheelGain(index, steps))
                    } else {
                        Message::Eq(EqMessage::WheelQ(index, steps))
                    };
                    return Some(canvas::Action::publish(message).and_capture());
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
                    canvas::Action::publish(Message::Eq(EqMessage::View(view.0, view.1)))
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
        self.draw_loudness(&mut live, bounds);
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

impl CurveProgram<'_> {
    /// Nearest band dot within the grab radius, in canvas-local coordinates.
    pub(super) fn handle_at(&self, bounds: Rectangle, position: Point) -> Option<usize> {
        let plot = plot_rect(bounds);
        let mut best: Option<(usize, f32)> = None;

        for (index, band) in self.preset.bands.iter().enumerate() {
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

    pub(super) fn x_of(&self, plot: Rectangle, freq: f32) -> f32 {
        let log_min = self.view.0.log2();
        let log_max = self.view.1.log2();
        let span = (log_max - log_min).max(1e-6);
        let fraction = ((freq.log2() - log_min) / span).clamp(0.0, 1.0);
        plot.x + fraction * plot.width
    }

    pub(super) fn y_of(&self, plot: Rectangle, db: f32) -> f32 {
        let db = db.clamp(MIN_DB, MAX_DB);
        let fraction = (MAX_DB - db) / (MAX_DB - MIN_DB);
        plot.y + fraction * plot.height
    }

    /// Vertical position of a spectrum level. Independent of the EQ gain axis:
    /// 0 dB sits just under the top edge and [`SPECTRUM_FLOOR_DB`] at the
    /// bottom.
    fn spectrum_y(&self, plot: Rectangle, db: f32) -> f32 {
        let fraction = ((db - SPECTRUM_FLOOR_DB) / -SPECTRUM_FLOOR_DB).clamp(0.0, 1.0);
        let top = plot.y + plot.height * SPECTRUM_TOP_INSET;
        let bottom = plot.y + plot.height;
        bottom - fraction * (bottom - top)
    }

    fn spectrum_points(&self, plot: Rectangle, bands: &[f32]) -> Vec<Point> {
        let count = (plot.width / 2.0).clamp(120.0, 600.0) as usize;
        let log_min = self.view.0.log2();
        let log_max = self.view.1.log2();
        (0..=count)
            .map(|index| {
                let fraction = index as f32 / count as f32;
                let freq = 2f32.powf(log_min + (log_max - log_min) * fraction);
                Point::new(
                    plot.x + fraction * plot.width,
                    self.spectrum_y(plot, spectrum_db_at(bands, freq)),
                )
            })
            .collect()
    }

    fn draw_spectrum(&self, frame: &mut Frame, plot: Rectangle, bands: &[f32]) {
        if bands.len() < 2 {
            return;
        }
        let points = self.spectrum_points(plot, bands);
        let bottom = plot.y + plot.height;
        let Some(first) = points.first().copied() else {
            return;
        };
        let Some(last) = points.last().copied() else {
            return;
        };

        let fill = Path::new(|builder| {
            builder.move_to(Point::new(first.x, bottom));
            for point in &points {
                builder.line_to(*point);
            }
            builder.line_to(Point::new(last.x, bottom));
            builder.close();
        });
        frame.fill(
            &fill,
            Color {
                a: 0.20,
                ..SPECTRUM_COLOR
            },
        );
        frame.stroke(
            &polyline(&points),
            Stroke::default()
                .with_color(Color {
                    a: 0.45,
                    ..SPECTRUM_COLOR
                })
                .with_width(1.0),
        );
    }

    fn sample(&self, plot: Rectangle, response: impl Fn(f32) -> f32) -> Vec<Point> {
        let count = (plot.width / 2.0).clamp(120.0, 600.0) as usize;
        self.sample_n(plot, count, response)
    }

    fn sample_n(&self, plot: Rectangle, count: usize, response: impl Fn(f32) -> f32) -> Vec<Point> {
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
                color: self.muted,
                size: self.label_size.into(),
                line_height: text::LineHeight::default(),
                font: self.font,
                align_x: text::Alignment::Right,
                align_y: iced::alignment::Vertical::Center,
                shaping: text::Shaping::Advanced,
            });
        }

        let mut labels = grid_frequencies(self.view);
        if labels.len() < 2 {
            // A very narrow zoom can miss every 1-2-5 value; put three
            // reference labels inside the visible span instead of leaving the
            // axis blank. The range readout above the plot has the exact ends.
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
                color: self.muted,
                size: self.label_size.into(),
                line_height: text::LineHeight::default(),
                font: self.font,
                align_x: text::Alignment::Center,
                align_y: iced::alignment::Vertical::Top,
                shaping: text::Shaping::Advanced,
            });
        }

        // The grey area sits above the grid and below every response line. It
        // uses its own vertical scale, so its height is a relative level, not
        // an EQ gain.
        if let Some(spectrum) = self.spectrum {
            self.draw_spectrum(frame, plot, spectrum);
        }

        // ISO reference: the shape the loudness stage targets, not an EQ
        // target. Dashed so it never reads as the active response.
        let iso_points = self.sample(plot, iso_contour_difference_db);
        let dash = [7.0, 5.0];
        let mut iso_stroke = Stroke::default().with_color(ISO_COLOR).with_width(1.5);
        iso_stroke.line_dash = canvas::LineDash {
            segments: &dash,
            offset: 0,
        };
        frame.stroke(&polyline(&iso_points), iso_stroke);

        if let Some(index) = self.selected
            && let Some(band) = self.preset.bands.get(index)
        {
            // Show the selected band even when it is bypassed, in a muted
            // style: this is the curve the user is editing, while the total
            // response correctly leaves it out.
            let mut shown = band.clone();
            shown.enabled = true;
            let single = EqResponse::band(&shown, self.sample_rate);
            let points = self.sample(plot, |freq| single.response_db(freq));
            let color = if band.enabled {
                Color::from_rgba(
                    self.text_color.r,
                    self.text_color.g,
                    self.text_color.b,
                    0.45,
                )
            } else {
                Color::from_rgba(self.muted.r, self.muted.g, self.muted.b, 0.35)
            };
            frame.stroke(
                &polyline(&points),
                Stroke::default().with_color(color).with_width(1.2),
            );
        }

        let total_response = EqResponse::new(self.preset, self.sample_rate);
        let total = self.sample(plot, |freq| total_response.response_db(freq));
        frame.stroke(
            &polyline(&total),
            Stroke::default().with_color(self.accent).with_width(2.2),
        );

        // All band dots stay visible; the selected one gets a ring. Disabled
        // bands are hollow, so a bypassed band can still be dragged.
        for (index, band) in self.preset.bands.iter().enumerate() {
            if !band.freq.is_finite() || band.freq < self.view.0 || band.freq > self.view.1 {
                continue;
            }
            let point = Point::new(self.x_of(plot, band.freq), self.y_of(plot, band.gain_db));
            let selected = self.selected == Some(index);
            let radius = if selected { 4.5 } else { 3.0 };
            let color = if !band.enabled {
                self.muted
            } else if band.freq > self.sample_rate * 0.49 {
                WARNING_COLOR
            } else if selected {
                self.accent
            } else {
                Color {
                    a: 0.65,
                    ..self.accent
                }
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

    /// Frequency and gain under the pointer, in the plot's top-left corner.
    /// Drawn every frame instead of cached, since it follows the pointer.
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
            color: self.text_color,
            size: self.label_size.into(),
            line_height: text::LineHeight::default(),
            font: self.font,
            align_x: text::Alignment::Left,
            align_y: iced::alignment::Vertical::Top,
            shaping: text::Shaping::Advanced,
        });
    }

    fn draw_loudness(&self, frame: &mut Frame, bounds: Rectangle) {
        if !self.loudness.enabled {
            return;
        }

        let plot = plot_rect(bounds);
        if plot.width <= 1.0 || plot.height <= 1.0 {
            return;
        }

        let config = EqualLoudnessConfig {
            enabled: true,
            amount: self.loudness.amount,
        };
        let curve = LoudnessResponse::new(config, self.loudness.volume, self.sample_rate);
        if curve.is_flat() {
            return;
        }
        let points = self.sample_n(plot, 160, |freq| curve.response_db(freq));
        if points
            .iter()
            .all(|point| (point.y - self.y_of(plot, 0.0)).abs() < 0.5)
        {
            return;
        }

        frame.stroke(
            &polyline(&points),
            Stroke::default().with_color(LOUDNESS_COLOR).with_width(1.8),
        );
    }
}

pub(super) fn plot_contains(plot: Rectangle, position: Point) -> bool {
    position.x >= plot.x
        && position.x <= plot.x + plot.width
        && position.y >= plot.y
        && position.y <= plot.y + plot.height
}

/// Frequency and gain under a canvas-local point. Points outside the plot are
/// clamped to its edge, so a drag that leaves the plot pins the band there.
pub(super) fn value_at(view: (f32, f32), plot: Rectangle, position: Point) -> (f32, f32) {
    let fraction_x = ((position.x - plot.x) / plot.width.max(1.0)).clamp(0.0, 1.0);
    let fraction_y = ((position.y - plot.y) / plot.height.max(1.0)).clamp(0.0, 1.0);
    let freq = frequency_at(view, fraction_x).clamp(MIN_FREQ, MAX_FREQ);
    let gain = (MAX_DB - fraction_y * (MAX_DB - MIN_DB)).clamp(MIN_DB, MAX_DB);
    (freq, gain)
}

pub(super) fn plot_rect(bounds: Rectangle) -> Rectangle {
    // Canvas geometry uses local coordinates (`Frame::new` starts at 0,0);
    // only the size comes from the layout bounds.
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
