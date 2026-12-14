//! User UI themes: the palette and surface parameters a `themes/<name>.json`
//! file can set.
//!
//! This is deliberately about the UI only. Scene shaders keep their own
//! pipeline (`stage/shader.rs`), the wallpaper layer keeps its own transparency
//! and input region (`app/services/settings.rs`), and neither is affected by a
//! theme file.
//!
//! A theme has two parts:
//!
//! * `palette.source` decides *who owns the colours*. `cover` keeps the current
//!   behaviour (the playing artwork tints the window), `theme` fixes them in
//!   the file, and `desktop` reads the compositor's palette once at startup.
//! * `material` only tunes the surfaces the UI already paints: panel alphas,
//!   the frosted backdrop, and the wall scrim. Geometry stays in the widgets.
//!
//! Files are read when selected, never per frame. Unknown keys are rejected so
//! a typo cannot look like "the parameter does nothing"; a newer `version` is
//! refused for the same reason and the caller keeps the previous theme.

use std::path::{Path, PathBuf};

use iced::Color;
use serde::Deserialize;

use v1vid_core::paths;

use crate::palette::{self, CoverPalette};
use crate::system_theme;

/// Highest schema version this build understands.
pub(crate) const VERSION: u32 = 1;
/// Default opacity of a themed window background, matching the built-in tint.
pub(crate) const DEFAULT_WINDOW_OPACITY: f32 = palette::WINDOW_OPACITY;

/// Where the four core colours come from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PaletteSource {
    /// The playing cover (or the last one, or the desktop) wins.
    Cover,
    /// The theme file wins; a new cover only changes the artwork.
    #[default]
    Theme,
    /// The compositor's palette wins; covers never tint the window.
    Desktop,
}

/// Palette carried by a theme when it owns the colours.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ThemeColors {
    pub(crate) background: Color,
    /// Fill of a large floating panel in window mode.
    pub(crate) surface: Color,
    pub(crate) text: Color,
    pub(crate) muted: Color,
    pub(crate) accent: Color,
}

impl ThemeColors {
    pub(crate) fn cover(self) -> CoverPalette {
        CoverPalette {
            background: self.background,
            text: self.text,
            muted: self.muted,
            accent: self.accent,
        }
    }
}

/// Surface alphas a theme may change. Defaults are the values the UI used
/// before themes existed, so an empty theme is a no-op.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct MaterialTokens {
    /// Fill of a floating panel in window mode.
    pub(crate) panel_window: f32,
    /// Same panel over a wallpaper: lower, so the artwork stays visible.
    pub(crate) panel_wallpaper: f32,
    /// Opacity of the blurred cover image on the player/form pages.
    pub(crate) frost_cover: f32,
    /// Scrim drawn over that image, so text keeps its contrast.
    pub(crate) frost_scrim: f32,
    /// Darkening of every wall tile except the focused one.
    pub(crate) wall_dim: f32,
    /// Accent wash of a dimmed wall tile in `tint` mode.
    pub(crate) wall_tint: f32,
}

impl Default for MaterialTokens {
    fn default() -> Self {
        Self {
            panel_window: 0.96,
            panel_wallpaper: 0.42,
            frost_cover: 0.5,
            frost_scrim: 0.55,
            wall_dim: 0.36,
            wall_tint: 0.18,
        }
    }
}

/// A loaded theme, already validated and clamped.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedTheme {
    /// File stem, used to find the selected row.
    pub(crate) file: String,
    /// Display name from the file, or the stem when it has none.
    pub(crate) name: String,
    pub(crate) source: PaletteSource,
    /// `None` means "follow the live cover palette".
    pub(crate) palette: Option<ThemeColors>,
    pub(crate) material: MaterialTokens,
}

impl Default for ResolvedTheme {
    fn default() -> Self {
        Self {
            file: String::new(),
            name: "默认".to_string(),
            source: PaletteSource::Cover,
            palette: None,
            material: MaterialTokens::default(),
        }
    }
}

/// The on-disk schema. Every field except `version` is optional: a theme can
/// change only the wall scrim or only the accent.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ThemeFile {
    version: u32,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    palette: PaletteFile,
    #[serde(default)]
    material: MaterialFile,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PaletteFile {
    #[serde(default)]
    source: PaletteSource,
    #[serde(default)]
    background: Option<String>,
    #[serde(default)]
    surface: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    muted: Option<String>,
    #[serde(default)]
    accent: Option<String>,
    /// Multiplies the background colour's alpha. A themed background is opaque
    /// in the file, so this is what keeps the compositor's blur visible.
    #[serde(default = "default_window_opacity")]
    window_opacity: f32,
}

fn default_window_opacity() -> f32 {
    DEFAULT_WINDOW_OPACITY
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct MaterialFile {
    #[serde(default)]
    panel_window: Option<f32>,
    #[serde(default)]
    panel_wallpaper: Option<f32>,
    #[serde(default)]
    frost_cover: Option<f32>,
    #[serde(default)]
    frost_scrim: Option<f32>,
    #[serde(default)]
    wall_dim: Option<f32>,
    #[serde(default)]
    wall_tint: Option<f32>,
}

/// Loads `themes/<name>.json`.
///
/// The name comes from `ui.json`, so it is treated as a filename, not a path:
/// separators and `..` are refused instead of being joined into the data
/// directory.
pub(crate) fn load(name: &str) -> Result<ResolvedTheme, String> {
    let path = path_for(name).ok_or_else(|| format!("主题名不合法：{name}"))?;
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("读取 {} 失败：{error}", path.display()))?;
    let file: ThemeFile = serde_json::from_str(&text)
        .map_err(|error| format!("解析 {} 失败：{error}", path.display()))?;

    resolve(name, file)
}

/// Names of the installed themes, sorted. A missing directory is empty, not an
/// error: themes are optional.
pub(crate) fn list() -> Vec<String> {
    let directory = paths::data_dir().join("themes");
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Vec::new();
    };

    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                return None;
            }
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .map(str::to_string)
        })
        .collect();

    names.sort_by_key(|name| name.to_lowercase());
    names.dedup();
    names
}

fn path_for(name: &str) -> Option<PathBuf> {
    let trimmed = name.trim();
    let invalid = trimmed.is_empty()
        || trimmed == ".."
        || trimmed.contains(['/', '\\'])
        || Path::new(trimmed).file_name()?.to_str()? != trimmed;
    if invalid {
        return None;
    }

    Some(
        paths::data_dir()
            .join("themes")
            .join(format!("{trimmed}.json")),
    )
}

fn resolve(name: &str, file: ThemeFile) -> Result<ResolvedTheme, String> {
    if file.version > VERSION {
        return Err(format!(
            "主题版本 {} 高于本版本支持的 {VERSION}",
            file.version
        ));
    }

    let fallback = palette::fallback();
    let mut material = MaterialTokens::default();
    material.panel_window = clamp(file.material.panel_window, material.panel_window, 0.0, 1.0);
    material.panel_wallpaper = clamp(
        file.material.panel_wallpaper,
        material.panel_wallpaper,
        0.0,
        1.0,
    );
    material.frost_cover = clamp(file.material.frost_cover, material.frost_cover, 0.0, 1.0);
    material.frost_scrim = clamp(file.material.frost_scrim, material.frost_scrim, 0.0, 1.0);
    material.wall_dim = clamp(file.material.wall_dim, material.wall_dim, 0.0, 1.0);
    material.wall_tint = clamp(file.material.wall_tint, material.wall_tint, 0.0, 1.0);

    let palette = match file.palette.source {
        PaletteSource::Cover => None,
        PaletteSource::Desktop => Some(system_theme::detect().unwrap_or(fallback).color_tokens()),
        PaletteSource::Theme => {
            // The built-in fallback already carries the window opacity. Only a
            // colour from the file is multiplied, or a theme that omits
            // `background` would end up doubly transparent.
            let (background, themed) = match file.palette.background.as_deref() {
                Some(value) => (color(Some(value))?.expect("checked colour"), true),
                None => (fallback.background, false),
            };
            let opacity = file.palette.window_opacity.clamp(0.25, 1.0);
            let background = if themed {
                Color {
                    a: (background.a * opacity).clamp(0.25, 1.0),
                    ..background
                }
            } else {
                background
            };
            let text = color(file.palette.text.as_deref())?.unwrap_or(fallback.text);
            let accent = color(file.palette.accent.as_deref())?.unwrap_or(fallback.accent);
            let muted = color(file.palette.muted.as_deref())?
                .unwrap_or_else(|| mix(text, background, 0.45));
            let surface = color(file.palette.surface.as_deref())?.unwrap_or(background);

            Some(ThemeColors {
                background,
                surface,
                text,
                muted,
                accent,
            })
        }
    };

    Ok(ResolvedTheme {
        file: name.to_string(),
        name: file
            .name
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| name.to_string()),
        source: file.palette.source,
        palette,
        material,
    })
}

fn clamp(value: Option<f32>, fallback: f32, min: f32, max: f32) -> f32 {
    value.unwrap_or(fallback).clamp(min, max)
}

fn color(value: Option<&str>) -> Result<Option<Color>, String> {
    value
        .map(|value| {
            parse_color(value).ok_or_else(|| format!("颜色格式应为 #rrggbb 或 #rrggbbaa：{value}"))
        })
        .transpose()
}

/// Parses `#rrggbb` or `#rrggbbaa`. The leading `#` is required so a bare word
/// cannot be mistaken for a colour.
pub(crate) fn parse_color(value: &str) -> Option<Color> {
    let hex = value.trim().strip_prefix('#')?;
    if !matches!(hex.len(), 6 | 8) || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }

    let channel = |index: usize| u8::from_str_radix(&hex[index..index + 2], 16).ok();
    let red = channel(0)?;
    let green = channel(2)?;
    let blue = channel(4)?;
    let alpha = match hex.len() {
        6 => 1.0,
        8 => channel(6)? as f32 / 255.0,
        _ => return None,
    };

    Some(Color::from_rgba8(red, green, blue, alpha))
}

/// Linear mix, used only to derive a muted tone when a theme omits it.
fn mix(from: Color, to: Color, amount: f32) -> Color {
    let amount = amount.clamp(0.0, 1.0);
    Color {
        r: from.r + (to.r - from.r) * amount,
        g: from.g + (to.g - from.g) * amount,
        b: from.b + (to.b - from.b) * amount,
        a: from.a + (to.a - from.a) * amount,
    }
}

impl CoverPalette {
    fn color_tokens(self) -> ThemeColors {
        ThemeColors {
            background: self.background,
            surface: self.background,
            text: self.text,
            muted: self.muted,
            accent: self.accent,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme(json: &str) -> Result<ResolvedTheme, String> {
        let file: ThemeFile = serde_json::from_str(json).expect("json");
        resolve("test", file)
    }

    #[test]
    fn parses_six_and_eight_digit_colours() {
        let rgb = parse_color("#102030").expect("rgb");
        assert_eq!(
            (rgb.r, rgb.g, rgb.b, rgb.a),
            (
                0x10 as f32 / 255.0,
                0x20 as f32 / 255.0,
                0x30 as f32 / 255.0,
                1.0
            )
        );

        let rgba = parse_color("#10203080").expect("rgba");
        assert!((rgba.a - 0x80 as f32 / 255.0).abs() < 1e-6);
        assert!(parse_color("102030").is_none());
        assert!(parse_color("#10203").is_none());
        assert!(parse_color("#zzzzzz").is_none());
    }

    #[test]
    fn a_theme_source_ownes_the_palette() {
        let resolved = theme(
            r##"{
                "version": 1,
                "palette": {
                    "source": "theme",
                    "background": "#101014",
                    "surface": "#181820",
                    "text": "#f0f0f0",
                    "accent": "#6f8cff"
                }
            }"##,
        )
        .expect("theme");

        let palette = resolved.palette.expect("colours").cover();
        assert_eq!(resolved.source, PaletteSource::Theme);
        assert!((palette.background.a - DEFAULT_WINDOW_OPACITY).abs() < 1e-6);
        assert_eq!(palette.accent, Color::from_rgb8(0x6f, 0x8c, 0xff));
        assert_eq!(resolved.material, MaterialTokens::default());
    }

    #[test]
    fn the_example_theme_sets_every_field() {
        // `assets/themes/midnight.json` is the copy-paste starting point the
        // docs point at. Parsing it here (unknown keys are denied) keeps the
        // example and the schema from drifting apart.
        let text = include_str!("../../../assets/themes/midnight.json");
        let file: ThemeFile = serde_json::from_str(text).expect("example theme parses");
        let resolved = resolve("midnight", file).expect("example theme resolves");

        assert_eq!(resolved.file, "midnight");
        assert_eq!(resolved.name, "Midnight");
        assert_eq!(resolved.source, PaletteSource::Theme);

        let palette = resolved.palette.expect("colours");
        assert_eq!(
            palette.background,
            Color {
                a: 0.78,
                ..Color::from_rgb8(0x12, 0x14, 0x1c)
            }
        );
        assert_eq!(palette.surface, Color::from_rgb8(0x1a, 0x1d, 0x27));
        assert_eq!(palette.text, Color::from_rgb8(0xec, 0xee, 0xf4));
        assert_eq!(palette.muted, Color::from_rgb8(0x9a, 0xa1, 0xb0));
        assert_eq!(palette.accent, Color::from_rgb8(0x7c, 0x8c, 0xff));

        assert_eq!(
            resolved.material,
            MaterialTokens {
                panel_window: 0.9,
                panel_wallpaper: 0.35,
                frost_cover: 0.45,
                frost_scrim: 0.6,
                wall_dim: 0.5,
                wall_tint: 0.22,
            }
        );
    }

    #[test]
    fn a_theme_without_a_background_keeps_the_built_in_opacity() {
        let resolved = theme(r#"{"version": 1, "palette": {"source": "theme"}}"#).expect("theme");
        let palette = resolved.palette.expect("colours").cover();

        assert!((palette.background.a - DEFAULT_WINDOW_OPACITY).abs() < 1e-6);
    }

    #[test]
    fn a_cover_source_leaves_the_palette_to_the_artwork() {
        let resolved = theme(
            r##"{
                "version": 1,
                "palette": { "source": "cover", "accent": "#ff0000" }
            }"##,
        )
        .expect("theme");

        assert_eq!(resolved.source, PaletteSource::Cover);
        assert!(resolved.palette.is_none());
    }

    #[test]
    fn a_newer_version_is_refused() {
        let error = theme(r#"{"version": 2}"#).expect_err("version");
        assert!(error.contains("版本"), "{error}");
    }

    #[test]
    fn unknown_keys_are_refused() {
        let file: Result<ThemeFile, _> =
            serde_json::from_str(r##"{"version": 1, "palette": {"acccent": "#fff"}}"##);
        assert!(file.is_err());
    }

    #[test]
    fn material_values_are_clamped() {
        let resolved = theme(
            r#"{
                "version": 1,
                "material": {
                    "wall_dim": 7.0,
                    "frost_cover": -1.0,
                    "panel_window": 0.8
                }
            }"#,
        )
        .expect("theme");

        assert_eq!(resolved.material.wall_dim, 1.0);
        assert_eq!(resolved.material.frost_cover, 0.0);
        assert_eq!(resolved.material.panel_window, 0.8);
        assert_eq!(
            resolved.material.panel_wallpaper,
            MaterialTokens::default().panel_wallpaper
        );
    }

    #[test]
    fn theme_names_cannot_escape_the_directory() {
        assert!(path_for("../palette").is_none());
        assert!(path_for("a/b").is_none());
        assert!(path_for("").is_none());
        assert!(path_for("night").is_some());
    }
}
