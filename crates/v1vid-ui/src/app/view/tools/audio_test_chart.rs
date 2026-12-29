//! Read-only spectrum curve canvas for the audio-test tab.

use iced::widget::canvas::{self, Frame, Path, Stroke};
use iced::widget::text;
use iced::{Color, Point, Rectangle, Size};

use v1vid_core::audio_test::ChannelEvidence;

use crate::app::Message;

pub(super) const CHART_MIN_DB: f32 = -140.0;
pub(super) const CHART_MAX_DB: f32 = 0.0;
pub(super) const SECONDARY_COLOR: Color = Color::from_rgb(0.55, 0.72, 0.95);
const CLIFF_COLOR: Color = Color::from_rgb(0.95, 0.55, 0.45);
const TONE_COLOR: Color = Color::from_rgb(0.95, 0.75, 0.40);

#[derive(Clone)]
struct ChartSeries {
    levels: Vec<f32>,
    cliffs_hz: Vec<f32>,
    tones_hz: Vec<f32>,
    color: Color,
}

pub(super) struct SpectrumChartProgram {
    series: Vec<ChartSeries>,
    sample_rate: u32,
    selected_label: String,
    muted: Color,
    text_color: Color,
    label_size: f32,
    font: iced::Font,
}

pub(super) struct ChartStyle {
    pub(super) accent: Color,
    pub(super) muted: Color,
    pub(super) text_color: Color,
    pub(super) label_size: f32,
    pub(super) font: iced::Font,
}

fn channel_name(index: usize, count: usize) -> String {
    if count == 2 {
        match index {
            0 => "左声道".into(),
            1 => "右声道".into(),
            _ => format!("声道 {}", index + 1),
        }
    } else {
        format!("声道 {}", index + 1)
    }
}

fn series_from_channel(channel: &ChannelEvidence, color: Color) -> ChartSeries {
    ChartSeries {
        levels: channel.spectrum_curve_dbfs.clone(),
        cliffs_hz: channel
            .band_limit_cliffs
            .iter()
            .map(|cliff| cliff.frequency_hz as f32)
            .collect(),
        tones_hz: channel
            .fixed_conversion_tones
            .tones
            .iter()
            .filter(|tone| tone.present)
            .map(|tone| tone.frequency_hz as f32)
            .collect(),
        color,
    }
}

pub(super) fn chart_program(
    channels: &[ChannelEvidence],
    sample_rate: u32,
    selected: Option<usize>,
    style: ChartStyle,
) -> Option<SpectrumChartProgram> {
    let mut series = Vec::new();
    let selected_label = match selected {
        Some(index) => {
            let channel = channels.get(index)?;
            if channel.spectrum_curve_dbfs.len() < 2 {
                return None;
            }
            let color = if channels.len() > 1 && index > 0 {
                SECONDARY_COLOR
            } else {
                style.accent
            };
            series.push(series_from_channel(channel, color));
            channel_name(index, channels.len())
        }
        None if channels.len() > 1 => {
            for (index, channel) in channels.iter().take(2).enumerate() {
                if channel.spectrum_curve_dbfs.len() >= 2 {
                    let color = if index == 0 {
                        style.accent
                    } else {
                        SECONDARY_COLOR
                    };
                    series.push(series_from_channel(channel, color));
                }
            }
            if series.is_empty() {
                return None;
            }
            if channels.len() == 2 {
                "叠加".into()
            } else {
                "前两声道叠加".into()
            }
        }
        None => {
            let channel = channels.first()?;
            if channel.spectrum_curve_dbfs.len() < 2 {
                return None;
            }
            series.push(series_from_channel(channel, style.accent));
            channel_name(0, channels.len())
        }
    };
    Some(SpectrumChartProgram {
        series,
        sample_rate,
        selected_label,
        muted: style.muted,
        text_color: style.text_color,
        label_size: style.label_size,
        font: style.font,
    })
}

impl canvas::Program<Message> for SpectrumChartProgram {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        self.draw_static(&mut frame, bounds);
        vec![frame.into_geometry()]
    }
}

impl SpectrumChartProgram {
    fn draw_static(&self, frame: &mut Frame, bounds: Rectangle) {
        let plot = plot_rect(bounds);
        if plot.width <= 1.0 || plot.height <= 1.0 {
            return;
        }
        for db in [-140.0f32, -120.0, -100.0, -80.0, -60.0, -40.0, -20.0, 0.0] {
            let y = self.y_of(plot, db);
            frame.stroke(
                &Path::line(Point::new(plot.x, y), Point::new(plot.x + plot.width, y)),
                Stroke::default()
                    .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.09))
                    .with_width(0.6),
            );
            frame.fill_text(canvas::Text {
                content: format!("{db:.0}"),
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
        let nyquist = self.sample_rate as f32 / 2.0;
        for fraction in [0.0f32, 0.25, 0.5, 0.75, 1.0] {
            let x = plot.x + fraction * plot.width;
            frame.stroke(
                &Path::line(Point::new(x, plot.y), Point::new(x, plot.y + plot.height)),
                Stroke::default()
                    .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.08))
                    .with_width(0.6),
            );
            frame.fill_text(canvas::Text {
                content: frequency_label(nyquist * fraction),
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
        if nyquist > 0.0 {
            for series in &self.series {
                if series.levels.len() >= 2 {
                    let points = curve_points(plot, &series.levels);
                    frame.stroke(
                        &polyline(&points),
                        Stroke::default().with_color(series.color).with_width(1.8),
                    );
                }
                for &frequency in &series.cliffs_hz {
                    if frequency <= 0.0 || frequency > nyquist {
                        continue;
                    }
                    let x = plot.x + frequency / nyquist * plot.width;
                    frame.stroke(
                        &Path::line(Point::new(x, plot.y), Point::new(x, plot.y + plot.height)),
                        Stroke::default()
                            .with_color(Color {
                                a: 0.75,
                                ..CLIFF_COLOR
                            })
                            .with_width(1.0),
                    );
                }
                for &frequency in &series.tones_hz {
                    if frequency <= 0.0 || frequency > nyquist {
                        continue;
                    }
                    let x = plot.x + frequency / nyquist * plot.width;
                    frame.stroke(
                        &Path::line(Point::new(x, plot.y), Point::new(x, plot.y + plot.height)),
                        Stroke::default()
                            .with_color(Color {
                                a: 0.7,
                                ..TONE_COLOR
                            })
                            .with_width(0.9),
                    );
                }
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
        frame.fill_text(canvas::Text {
            content: self.selected_label.clone(),
            position: Point::new(plot.x + plot.width - 4.0, plot.y + 3.0),
            max_width: f32::INFINITY,
            color: self.text_color,
            size: self.label_size.into(),
            line_height: text::LineHeight::default(),
            font: self.font,
            align_x: text::Alignment::Right,
            align_y: iced::alignment::Vertical::Top,
            shaping: text::Shaping::Advanced,
        });
    }

    fn y_of(&self, plot: Rectangle, db: f32) -> f32 {
        let db = db.clamp(CHART_MIN_DB, CHART_MAX_DB);
        let fraction = (CHART_MAX_DB - db) / (CHART_MAX_DB - CHART_MIN_DB);
        plot.y + fraction * plot.height
    }
}

fn frequency_label(frequency_hz: f32) -> String {
    if frequency_hz <= 0.0 {
        return "0".into();
    }
    let khz = frequency_hz / 1000.0;
    if (khz - khz.round()).abs() < 0.05 {
        format!("{khz:.0}k")
    } else {
        format!("{khz:.1}k")
    }
}

fn curve_points(plot: Rectangle, levels: &[f32]) -> Vec<Point> {
    let last = levels.len().saturating_sub(1).max(1) as f32;
    levels
        .iter()
        .enumerate()
        .map(|(index, &level)| {
            let fraction = index as f32 / last;
            let x = plot.x + fraction * plot.width;
            let clamped = level.clamp(CHART_MIN_DB, CHART_MAX_DB);
            let y_fraction = (CHART_MAX_DB - clamped) / (CHART_MAX_DB - CHART_MIN_DB);
            let y = plot.y + y_fraction * plot.height;
            Point::new(x.min(plot.x + plot.width), y)
        })
        .collect()
}

fn plot_rect(bounds: Rectangle) -> Rectangle {
    Rectangle {
        x: 48.0,
        y: 14.0,
        width: (bounds.width - 64.0).max(1.0),
        height: (bounds.height - 40.0).max(1.0),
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
