//! Watermark layer: a repeated or single text/image mark drawn on the window
//! background.
//!
//! The mark is a `canvas` layer inside the page, above the window material and
//! below the page content. It is deliberately not part of the scene shader and
//! not part of the wallpaper surface: wallpaper mode keeps its transparent
//! surface and its input region, so a watermark there would either cover the
//! wallpaper or need its own hit-testing.
//!
//! Geometry is cached in `App::watermark_cache`; the settings page clears it
//! when a value is committed, not on every slider step.

use iced::widget::canvas;
use iced::widget::image::Handle;
use iced::widget::text;
use iced::{Color, Font, Point, Radians, Rectangle, Size, Vector};
use serde::{Deserialize, Serialize};

/// Painter used by the layer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatermarkKind {
    #[default]
    Text,
    Image,
}

impl WatermarkKind {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Text => "文字",
            Self::Image => "图像",
        }
    }
}

/// Everything the settings page edits and `ui.json` stores.
///
/// Values are saved as entered and clamped by [`sanitized`](Self::sanitized)
/// when drawn, so a hand-edited file cannot make the canvas allocate a
/// pathological number of tiles.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct WatermarkConfig {
    pub(crate) enabled: bool,
    pub(crate) kind: WatermarkKind,
    /// Text of a text mark.
    pub(crate) text: String,
    /// Family name; `None` follows the window font.
    pub(crate) font: Option<String>,
    /// Font size in pixels.
    pub(crate) size: f32,
    /// Alpha of the mark; kept low by default so it reads as a watermark.
    pub(crate) opacity: f32,
    /// Rotation in degrees, clockwise.
    pub(crate) angle: f32,
    /// Horizontal and vertical distance between repeats, in pixels.
    pub(crate) spacing: [f32; 2],
    /// Whole-window tiling. Off draws one mark at `position`.
    pub(crate) repeat: bool,
    /// Anchor in window fractions (0..1). With `repeat` it is the phase.
    pub(crate) position: [f32; 2],
    /// Image path, absolute or relative to the process directory.
    pub(crate) image: Option<String>,
    /// Image width as a fraction of the window width.
    pub(crate) image_scale: f32,
    /// Optional `#rrggbb` override; `None` uses the theme text colour.
    pub(crate) color: Option<String>,
}

impl Default for WatermarkConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            kind: WatermarkKind::Text,
            text: "v1vid".to_string(),
            font: None,
            size: 48.0,
            opacity: 0.08,
            angle: -24.0,
            spacing: [320.0, 240.0],
            repeat: true,
            position: [0.5, 0.5],
            image: None,
            image_scale: 0.22,
            color: None,
        }
    }
}

impl WatermarkConfig {
    /// Clamped copy used by the painter and by the settings labels.
    pub(crate) fn sanitized(&self) -> Self {
        let mut config = self.clone();
        config.size = config.size.clamp(8.0, 240.0);
        config.opacity = config.opacity.clamp(0.0, 0.8);
        config.angle = config.angle.clamp(-180.0, 180.0);
        config.spacing = [
            config.spacing[0].clamp(24.0, 1600.0),
            config.spacing[1].clamp(24.0, 1600.0),
        ];
        config.position = [
            config.position[0].clamp(0.0, 1.0),
            config.position[1].clamp(0.0, 1.0),
        ];
        config.image_scale = config.image_scale.clamp(0.02, 1.0);
        config
    }

    /// Whether the mark can actually draw something.
    pub(crate) fn draws(&self) -> bool {
        if !self.enabled || self.opacity <= 0.0 {
            return false;
        }

        match self.kind {
            WatermarkKind::Text => !self.text.trim().is_empty(),
            WatermarkKind::Image => self.image.as_deref().is_some_and(|path| !path.is_empty()),
        }
    }
}

/// Raster handle plus its pixel size, resolved when the path is committed.
pub(crate) struct WatermarkImage {
    pub(crate) handle: Handle,
    pub(crate) size: Size,
}

/// Resolves the configured image once per commit, not per frame. Reading the
/// header is enough: the painter needs the aspect ratio, and the renderer loads
/// the pixels through the handle.
pub(crate) fn load_image(config: &WatermarkConfig) -> Result<Option<WatermarkImage>, String> {
    if config.kind != WatermarkKind::Image {
        return Ok(None);
    }

    let Some(path) = config
        .image
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty())
    else {
        return Ok(None);
    };

    let (width, height) =
        image::image_dimensions(path).map_err(|error| format!("读取水印图像失败：{error}"))?;
    if width == 0 || height == 0 {
        return Err("水印图像的尺寸为 0".to_string());
    }

    Ok(Some(WatermarkImage {
        handle: Handle::from_path(path),
        size: Size::new(width as f32, height as f32),
    }))
}

pub(crate) struct WatermarkProgram<'a> {
    pub(crate) config: &'a WatermarkConfig,
    pub(crate) color: Color,
    pub(crate) font: Font,
    pub(crate) image: Option<&'a WatermarkImage>,
    pub(crate) cache: &'a canvas::Cache,
}

impl canvas::Program<crate::app::Message> for WatermarkProgram<'_> {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let config = self.config.sanitized();
        let geometry = self
            .cache
            .draw(renderer, bounds.size(), |frame| match config.kind {
                WatermarkKind::Text => self.paint_text(frame, bounds.size(), &config),
                WatermarkKind::Image => self.paint_image(frame, bounds.size(), &config),
            });

        vec![geometry]
    }
}

impl WatermarkProgram<'_> {
    fn paint_text(&self, frame: &mut canvas::Frame, bounds: Size, config: &WatermarkConfig) {
        let content = config.text.trim();
        if content.is_empty() {
            return;
        }

        let color = Color {
            a: config.opacity,
            ..self.color
        };
        let points = tile_points(config, bounds, true);
        let angle = Radians::from(config.angle.to_radians());
        let center = Point::new(bounds.width / 2.0, bounds.height / 2.0);

        // Rotation happens around the window centre, so the tiling pattern
        // turns as one sheet instead of each word spinning in place.
        frame.with_save(|frame| {
            frame.translate(Vector::new(center.x, center.y));
            frame.rotate(angle);
            frame.translate(Vector::new(-center.x, -center.y));

            for point in points {
                frame.fill_text(canvas::Text {
                    content: content.to_string(),
                    position: point,
                    max_width: f32::INFINITY,
                    color,
                    size: config.size.into(),
                    line_height: text::LineHeight::default(),
                    font: self.font,
                    align_x: text::Alignment::Center,
                    align_y: iced::alignment::Vertical::Center,
                    shaping: text::Shaping::Advanced,
                });
            }
        });
    }

    fn paint_image(&self, frame: &mut canvas::Frame, bounds: Size, config: &WatermarkConfig) {
        let Some(image) = self.image else {
            return;
        };
        let width = (bounds.width * config.image_scale).max(8.0);
        let height = if image.size.width > 0.0 {
            width * image.size.height / image.size.width
        } else {
            width
        };
        let points = tile_points(config, bounds, false);
        let rotation = Radians::from(config.angle.to_radians());

        for point in points {
            let rect = Rectangle {
                x: point.x - width / 2.0,
                y: point.y - height / 2.0,
                width,
                height,
            };
            frame.draw_image(
                rect,
                canvas::Image::new(image.handle.clone())
                    .opacity(config.opacity)
                    .rotation(rotation),
            );
        }
    }
}

/// Centres of the mark copies, in canvas-local coordinates.
///
/// A rotated grid only needs tiles inside the circle that encloses the window,
/// so the loop covers `half-diagonal + one spacing` on each axis. `text`
/// widens the margin a little for the glyphs themselves. The hard cap is a
/// guard against a tiny spacing, not a design limit.
fn tile_points(config: &WatermarkConfig, bounds: Size, text: bool) -> Vec<Point> {
    if !config.repeat {
        return vec![Point::new(
            bounds.width * config.position[0],
            bounds.height * config.position[1],
        )];
    }

    let step_x = config.spacing[0].max(24.0);
    let step_y = config.spacing[1].max(24.0);
    let phase_x = bounds.width * config.position[0];
    let phase_y = bounds.height * config.position[1];
    let radius = 0.5 * (bounds.width * bounds.width + bounds.height * bounds.height).sqrt();
    let margin = if text {
        config.size
    } else {
        step_y.min(step_x)
    };
    let reach = radius + margin + step_x.max(step_y);

    let center = Point::new(bounds.width / 2.0, bounds.height / 2.0);
    let mut points = Vec::new();

    let mut y = center.y - reach;
    // Start on the grid that contains the phase, then walk by one spacing.
    y += (phase_y - center.y + reach).rem_euclid(step_y);
    let mut x = center.x - reach;
    x += (phase_x - center.x + reach).rem_euclid(step_x);

    let mut row = y;
    while row <= center.y + reach {
        let mut column = x;
        while column <= center.x + reach {
            points.push(Point::new(column, row));
            if points.len() >= 4096 {
                return points;
            }
            column += step_x;
        }
        row += step_y;
    }

    points
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_single_mark_uses_the_anchor() {
        let config = WatermarkConfig {
            repeat: false,
            position: [0.25, 0.75],
            ..WatermarkConfig::default()
        };
        let points = tile_points(&config, Size::new(800.0, 400.0), true);

        assert_eq!(points, vec![Point::new(200.0, 300.0)]);
    }

    #[test]
    fn a_repeated_mark_covers_the_window_and_keeps_the_phase() {
        let config = WatermarkConfig {
            repeat: true,
            spacing: [200.0, 200.0],
            position: [0.0, 0.0],
            ..WatermarkConfig::default()
        };
        let points = tile_points(&config, Size::new(800.0, 600.0), true);

        assert!(points.len() > 4);

        // Every point lies on `phase + k * spacing`, which is what keeps the
        // pattern stable while the window is resized.
        let on_grid = |value: f32| {
            let phase = value.rem_euclid(200.0);
            phase < 1e-3 || phase > 200.0 - 1e-3
        };
        assert!(points.iter().all(|p| on_grid(p.x) && on_grid(p.y)));

        let config = WatermarkConfig {
            position: [0.5, 0.5],
            ..config
        };
        let shifted = tile_points(&config, Size::new(800.0, 600.0), true);
        assert!(!shifted.is_empty());
        assert_ne!(points, shifted);
    }

    #[test]
    fn a_tiny_spacing_is_capped() {
        let config = WatermarkConfig {
            spacing: [0.0, 0.0],
            repeat: true,
            ..WatermarkConfig::default()
        };
        let points = tile_points(&config, Size::new(1920.0, 1080.0), false);

        assert!(points.len() <= 4096);
        assert!(!points.is_empty());
    }

    #[test]
    fn sanitized_clamps_and_keeps_meaningful_values() {
        let config = WatermarkConfig {
            size: 900.0,
            opacity: -2.0,
            angle: 400.0,
            spacing: [1.0, 9000.0],
            image_scale: 0.0,
            ..WatermarkConfig::default()
        }
        .sanitized();

        assert_eq!(config.size, 240.0);
        assert_eq!(config.opacity, 0.0);
        assert_eq!(config.angle, 180.0);
        assert_eq!(config.spacing, [24.0, 1600.0]);
        assert_eq!(config.image_scale, 0.02);
    }

    #[test]
    fn config_round_trips_through_json() {
        let config = WatermarkConfig {
            enabled: true,
            kind: WatermarkKind::Image,
            image: Some("/tmp/mark.png".into()),
            ..WatermarkConfig::default()
        };
        let text = serde_json::to_string(&config).expect("serialize");
        let parsed: WatermarkConfig = serde_json::from_str(&text).expect("parse");

        assert_eq!(parsed, config);
    }

    #[test]
    fn only_a_drawable_config_asks_for_a_layer() {
        assert!(!WatermarkConfig::default().draws());

        assert!(
            WatermarkConfig {
                enabled: true,
                ..WatermarkConfig::default()
            }
            .draws()
        );

        assert!(
            !WatermarkConfig {
                enabled: true,
                text: "  ".into(),
                ..WatermarkConfig::default()
            }
            .draws()
        );
    }
}
