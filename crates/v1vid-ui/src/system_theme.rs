//! The desktop's own palette, for the window that shows no cover.
//!
//! With nothing playing there is no cover to derive colours from, and a
//! hard-coded tint makes the window look unrelated to the rest of the desktop.
//! The compositor's theme does carry a matching palette, so it is read from the
//! files the theme renderer writes.
//!
//! Sources are tried in order, most specific first:
//!
//! 1. `$XDG_CACHE_HOME/nyxuri/palette.toml` — the Material You palette Noctalia
//!    renders for downstream tools, so it is the intended interface.
//! 2. `$XDG_CONFIG_HOME/niri/colors.kdl` — the niri rendering of that palette;
//!    only the accent survives here.
//!
//! Both are plain text; parsing the handful of `key = "#rrggbb"` and
//! `active-color "#rrggbb"` lines is enough, and avoids pulling in a TOML or
//! KDL dependency for two files that are generated, not authored.

use iced::Color;

use v1vid_core::paths;

use crate::palette::{self, CoverPalette};

/// Reads the desktop palette, or `None` when no themed source is present.
///
/// Runs once per cover change, never per frame; the files are read and parsed
/// in full each time, which keeps a theme switch from needing a restart.
pub fn detect() -> Option<CoverPalette> {
    material_palette().or_else(niri_palette)
}

fn material_palette() -> Option<CoverPalette> {
    let path = paths::xdg_cache_home().join("nyxuri").join("palette.toml");
    let text = std::fs::read_to_string(path).ok()?;

    let get = |key: &str| lookup(&text, key);

    let background = get("background").or_else(|| get("surface"))?;
    let text_color = get("on_background").or_else(|| get("on_surface"))?;

    Some(CoverPalette {
        // The window stays as translucent as a cover-derived tint.
        background: palette::window_tint(background),
        text: text_color,
        muted: get("on_surface_variant").unwrap_or_else(|| fade(text_color)),
        accent: get("primary")?,
    })
}

fn niri_palette() -> Option<CoverPalette> {
    let path = paths::xdg_config_home().join("niri").join("colors.kdl");
    let text = std::fs::read_to_string(path).ok()?;

    // `active-color "#ffb59c"` is the focus ring, which the theme derives from
    // the same accent as everything else.
    let accent = lookup(&text, "active-color")?;

    Some(palette::from_accent(accent))
}

/// Finds the first `key` whose value is a quoted hex colour.
fn lookup(text: &str, key: &str) -> Option<Color> {
    for line in text.lines() {
        let line = line.trim();

        // `key = "#rrggbb"` (the palette TOML) and `key "#rrggbb"` (KDL).
        let rest = match line.strip_prefix(key) {
            Some(rest) => rest.trim_start(),
            None => continue,
        };

        let rest = rest.strip_prefix('=').unwrap_or(rest).trim_start();
        if let Some(color) = palette::from_hex(rest) {
            return Some(color);
        }
    }

    None
}

/// A dimmer version of `color`, for the muted text tone.
fn fade(color: Color) -> Color {
    Color { a: 0.62, ..color }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_ignores_unrelated_keys() {
        let text = "\
# Nyxuri Material You Dynamic Palette
primary = \"#ffb59c\"
on_primary = \"#55200c\"
background = \"#1a110f\"
on_surface_variant = \"#d8c2bb\"
";

        assert_eq!(lookup(text, "primary").map(|c| c.r), Some(1.0));
        assert_eq!(lookup(text, "background").map(|c| c.b), Some(0.058_823_53));
        assert!(lookup(text, "on_surface_variant").is_some());
        assert!(lookup(text, "tertiary").is_none());
    }

    #[test]
    fn lookup_prefixes_do_not_cross_keys() {
        // `primary` must not match `on_primary`, which appears first here.
        let text = "\
on_primary = \"#55200c\"
primary = \"#ffb59c\"
";

        assert_eq!(lookup(text, "primary").map(|c| c.r), Some(1.0));
    }

    #[test]
    fn reads_kdl_style_colours() {
        let text = "\
    focus-ring {
        active-color \"#ffb59c\"
        inactive-color \"transparent\"
    }
";

        assert!(lookup(text, "active-color").is_some());
        assert!(lookup(text, "inactive-color").is_none());
    }

    #[test]
    fn accent_palette_is_tinted_and_translucent() {
        let palette = palette::from_accent(Color::from_rgb(1.0, 0.71, 0.61));

        // Warm accent: the background leans red rather than blue.
        assert!(palette.background.r > palette.background.b);
        assert!(palette.background.a < 1.0);
        assert!(palette.text.r > 0.8);
    }
}
