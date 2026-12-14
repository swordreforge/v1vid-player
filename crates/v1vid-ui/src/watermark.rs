//! Watermark layer: a repeated or single text/image mark drawn on the window
//! background.
//!
//! The mark is a `canvas` layer inside the page, above the window material and
//! below the page content. It is deliberately not part of the scene shader.
//! Wallpaper mode's ordinary pages paint the UI background and keep the mark;
//! the `壁纸` tab is the exception, because that page exists to show the desktop
//! through a clear surface and keeps its input region.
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
    /// Text of a text mark. With [`group`](Self::group), `;` separates
    /// alternatives.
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
    /// Treat `text`/`image` as a `;`-separated list. Off keeps the value
    /// literal, so a semicolon in normal text or a path is never re-read.
    pub(crate) group: bool,
    /// Anchor in window fractions (0..1). With `repeat` it is the phase.
    pub(crate) position: [f32; 2],
    /// Image path(s), absolute or relative to the data directory. With
    /// [`group`](Self::group), `;` separates alternatives.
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
            group: false,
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
            WatermarkKind::Text => !split_group(&self.text, self.group).is_empty(),
            WatermarkKind::Image => {
                !split_group(self.image.as_deref().unwrap_or_default(), self.group).is_empty()
            }
        }
    }
}

/// Raster handle plus its pixel size, resolved when the path is committed.
pub(crate) struct WatermarkImage {
    pub(crate) handle: Handle,
    pub(crate) size: Size,
}

/// Maximum number of alternatives read from one grouped value.
pub(crate) const MAX_GROUP_ITEMS: usize = 64;
/// Images are heavier than text: cap the list so a stray path list cannot
/// decode dozens of files at once.
pub(crate) const MAX_GROUP_IMAGES: usize = 16;

/// Splits a grouped value on ASCII `;`, honouring double quotes.
///
/// Grouping is opt-in. With `group == false` the whole value is one item, so
/// existing text and paths containing `;` are untouched. With grouping on:
///
/// * an item wrapped entirely in `"..."` keeps its semicolons and loses the
///   outer quotes (`""` inside becomes a literal `"`);
/// * only ASCII `;` splits; the full-width `；` used in Chinese prose is an
///   ordinary character;
/// * there is no backslash escape, so Windows paths and UNC prefixes keep
///   every `\`;
/// * empty items are dropped and the list is capped at [`MAX_GROUP_ITEMS`].
pub(crate) fn split_group(raw: &str, group: bool) -> Vec<String> {
    if !group {
        let item = raw.trim();
        return if item.is_empty() {
            Vec::new()
        } else {
            vec![item.to_string()]
        };
    }

    let mut items = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut chars = raw.chars().peekable();

    while let Some(character) = chars.next() {
        match character {
            '"' => {
                current.push('"');
                if quoted && chars.peek() == Some(&'"') {
                    current.push(chars.next().expect("peeked quote"));
                } else {
                    quoted = !quoted;
                }
            }
            ';' if !quoted => {
                push_group_item(&mut items, &current);
                current.clear();
            }
            _ => current.push(character),
        }
    }
    push_group_item(&mut items, &current);
    items.truncate(MAX_GROUP_ITEMS);
    items
}

fn push_group_item(items: &mut Vec<String>, raw: &str) {
    let item = unquote_group_item(raw);
    if !item.is_empty() {
        items.push(item);
    }
}

fn unquote_group_item(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        return trimmed[1..trimmed.len() - 1].replace("\"\"", "\"");
    }

    trimmed.to_string()
}

/// Resolves the configured image list once per commit, not per frame.
///
/// A bad item does not discard the good ones: the notice lists the failures
/// and the painter keeps drawing the images that loaded.
pub(crate) fn load_images(config: &WatermarkConfig) -> (Vec<WatermarkImage>, Option<String>) {
    if !config.enabled || config.kind != WatermarkKind::Image {
        return (Vec::new(), None);
    }

    let items = split_group(config.image.as_deref().unwrap_or_default(), config.group);
    if items.is_empty() {
        return (Vec::new(), None);
    }

    let mut images = Vec::new();
    let mut errors = Vec::new();
    for item in items.iter().take(MAX_GROUP_IMAGES) {
        match load_one_image(item) {
            Ok(image) => images.push(image),
            Err(error) => errors.push(format!("{item}: {error}")),
        }
    }

    let notice = (!errors.is_empty()).then(|| format!("图像 {}", errors.join("；")));
    (images, notice)
}

fn load_one_image(path: &str) -> Result<WatermarkImage, String> {
    // A relative path is relative to the data directory, not to whatever
    // working directory the supervisor happened to give the UI process.
    let path = std::path::Path::new(path);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        v1vid_core::paths::data_dir().join(path)
    };

    let (width, height) =
        image::image_dimensions(&path).map_err(|error| format!("读取失败：{error}"))?;
    if width == 0 || height == 0 {
        return Err("尺寸为 0".to_string());
    }

    Ok(WatermarkImage {
        handle: Handle::from_path(path),
        size: Size::new(width as f32, height as f32),
    })
}

pub(crate) struct WatermarkProgram<'a> {
    pub(crate) config: &'a WatermarkConfig,
    pub(crate) color: Color,
    pub(crate) font: Font,
    pub(crate) images: &'a [WatermarkImage],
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
        let items = split_group(&config.text, config.group);
        if items.is_empty() {
            return;
        }

        let color = Color {
            a: config.opacity,
            ..self.color
        };
        let tiles = tile_points(config, bounds, true);
        let angle = Radians::from(config.angle.to_radians());
        let center = Point::new(bounds.width / 2.0, bounds.height / 2.0);

        // Rotation happens around the window centre, so the tiling pattern
        // turns as one sheet instead of each word spinning in place.
        frame.with_save(|frame| {
            frame.translate(Vector::new(center.x, center.y));
            frame.rotate(angle);
            frame.translate(Vector::new(-center.x, -center.y));

            for tile in tiles {
                let content = &items[tile.slot % items.len()];
                frame.fill_text(canvas::Text {
                    content: content.clone(),
                    position: tile.point,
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
        if self.images.is_empty() {
            return;
        }

        let tiles = tile_points(config, bounds, false);
        let rotation = Radians::from(config.angle.to_radians());

        for tile in tiles {
            let image = &self.images[tile.slot % self.images.len()];
            let width = (bounds.width * config.image_scale).max(8.0);
            let height = if image.size.width > 0.0 {
                width * image.size.height / image.size.width
            } else {
                width
            };
            let rect = Rectangle {
                x: tile.point.x - width / 2.0,
                y: tile.point.y - height / 2.0,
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

/// One mark copy: where it is centred and which alternative it shows.
struct Tile {
    point: Point,
    /// Grid slot used to pick from a group. Deterministic for a given grid,
    /// so a repaint does not reshuffle the words.
    slot: usize,
}

/// Centres of the mark copies, in canvas-local coordinates.
///
/// A rotated grid only needs tiles inside the circle that encloses the window,
/// so the loop covers `half-diagonal + one spacing` on each axis. `text`
/// widens the margin a little for the glyphs themselves. The hard cap is a
/// guard against a tiny spacing, not a design limit.
fn tile_points(config: &WatermarkConfig, bounds: Size, text: bool) -> Vec<Tile> {
    if !config.repeat {
        return vec![Tile {
            point: Point::new(
                bounds.width * config.position[0],
                bounds.height * config.position[1],
            ),
            slot: 0,
        }];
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
    let mut tiles = Vec::new();

    let mut y = center.y - reach;
    // Start on the grid that contains the phase, then walk by one spacing.
    y += (phase_y - center.y + reach).rem_euclid(step_y);
    let mut x = center.x - reach;
    x += (phase_x - center.x + reach).rem_euclid(step_x);

    let mut row = y;
    let mut row_index = 0_usize;
    while row <= center.y + reach {
        let mut column = x;
        let mut column_index = 0_usize;
        while column <= center.x + reach {
            // 7 and 11 are coprime with small group sizes, so adjacent tiles
            // do not repeat the same word/image in a regular vertical or
            // horizontal stripe.
            tiles.push(Tile {
                point: Point::new(column, row),
                slot: row_index * 7 + column_index * 11,
            });
            if tiles.len() >= 4096 {
                return tiles;
            }
            column += step_x;
            column_index += 1;
        }
        row += step_y;
        row_index += 1;
    }

    tiles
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
        let tiles = tile_points(&config, Size::new(800.0, 400.0), true);

        assert_eq!(tiles.len(), 1);
        assert_eq!(tiles[0].point, Point::new(200.0, 300.0));
    }

    #[test]
    fn a_repeated_mark_covers_the_window_and_keeps_the_phase() {
        let config = WatermarkConfig {
            repeat: true,
            spacing: [200.0, 200.0],
            position: [0.0, 0.0],
            ..WatermarkConfig::default()
        };
        let tiles = tile_points(&config, Size::new(800.0, 600.0), true);

        assert!(tiles.len() > 4);

        // Every point lies on `phase + k * spacing`, which is what keeps the
        // pattern stable while the window is resized.
        let on_grid = |value: f32| {
            let phase = value.rem_euclid(200.0);
            phase < 1e-3 || phase > 200.0 - 1e-3
        };
        assert!(
            tiles
                .iter()
                .all(|t| on_grid(t.point.x) && on_grid(t.point.y))
        );

        let config = WatermarkConfig {
            position: [0.5, 0.5],
            ..config
        };
        let shifted = tile_points(&config, Size::new(800.0, 600.0), true);
        assert!(!shifted.is_empty());
        assert_ne!(
            tiles.iter().map(|t| t.point).collect::<Vec<_>>(),
            shifted.iter().map(|t| t.point).collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_tiny_spacing_is_capped() {
        let config = WatermarkConfig {
            spacing: [0.0, 0.0],
            repeat: true,
            ..WatermarkConfig::default()
        };
        let tiles = tile_points(&config, Size::new(1920.0, 1080.0), false);

        assert!(tiles.len() <= 4096);
        assert!(!tiles.is_empty());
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
    fn grouping_is_opt_in_and_splits_only_ascii_semicolons() {
        assert_eq!(split_group("AC;DC", false), vec!["AC;DC"]);
        assert_eq!(split_group("AC;DC", true), vec!["AC", "DC"]);
        assert_eq!(split_group("你好；世界", true), vec!["你好；世界"]);
        assert_eq!(split_group(" a ; b ; ", true), vec!["a", "b"]);
    }

    #[test]
    fn quotes_keep_a_semicolon_and_windows_paths_keep_backslashes() {
        assert_eq!(split_group(r#""AC;DC"; live"#, true), vec!["AC;DC", "live"]);
        assert_eq!(
            split_group(r#"C:\Music\a.png; D:\b.png"#, true),
            vec![r#"C:\Music\a.png"#, r#"D:\b.png"#]
        );
        assert_eq!(split_group(r#""C:\a;b.png""#, true), vec![r#"C:\a;b.png"#]);
        assert_eq!(split_group(r#""a""""b""#, true), vec![r#"a""b"#]);
    }

    #[test]
    fn a_small_group_alternates_across_the_grid() {
        let config = WatermarkConfig {
            repeat: true,
            spacing: [120.0, 120.0],
            ..WatermarkConfig::default()
        };
        let tiles = tile_points(&config, Size::new(800.0, 600.0), true);
        let slots: Vec<usize> = tiles.iter().map(|tile| tile.slot % 2).collect();

        assert!(slots.contains(&0) && slots.contains(&1));
        // The assignment is a function of the grid position, not of iteration
        // order or the clock, so a cache rebuild cannot reshuffle the mark.
        let again = tile_points(&config, Size::new(800.0, 600.0), true);
        assert_eq!(
            tiles
                .iter()
                .map(|tile| (tile.point, tile.slot))
                .collect::<Vec<_>>(),
            again
                .iter()
                .map(|tile| (tile.point, tile.slot))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_group_is_capped() {
        let raw = "a;".repeat(MAX_GROUP_ITEMS + 20);
        assert!(split_group(&raw, true).len() <= MAX_GROUP_ITEMS);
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
