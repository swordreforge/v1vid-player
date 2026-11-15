//! Persisted UI preferences (`ui.json`).
//!
//! `view` is the last active page; `default_view` is the cold-start choice made
//! on the settings page. `"last"` (or a missing key) means "open the last page".

use serde_json::{Value, json};

use super::types::{View, WindowMode, window_mode_from_key};
use crate::typography::{self, TextScale};

const LAST_VIEW: &str = "last";

pub(super) fn read_prefs() -> Value {
    std::fs::read_to_string(v1vid_core::paths::ui_path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| json!({}))
}

pub(super) fn write_prefs(prefs: &Value) {
    let _ = std::fs::write(v1vid_core::paths::ui_path(), prefs.to_string());
}

fn view_key(view: View) -> &'static str {
    match view {
        View::Player => "player",
        View::Library => "library",
        View::Device => "device",
        View::Settings => "settings",
    }
}

fn view_from_key(key: &str) -> Option<View> {
    match key {
        "player" => Some(View::Player),
        "library" => Some(View::Library),
        "device" => Some(View::Device),
        "settings" => Some(View::Settings),
        _ => None,
    }
}

/// Page the window opens on: the configured cold-start page, otherwise the
/// page that was active when it last closed.
pub(crate) fn startup_view() -> View {
    load_default_view().unwrap_or_else(load_view)
}

pub(crate) fn load_view() -> View {
    read_prefs()
        .get("view")
        .and_then(Value::as_str)
        .and_then(view_from_key)
        .unwrap_or_default()
}

pub(crate) fn save_view(view: View) {
    let mut prefs = read_prefs();
    prefs["view"] = json!(view_key(view));
    write_prefs(&prefs);
}

/// `None` means "follow the last active page".
pub(crate) fn load_default_view() -> Option<View> {
    read_prefs()
        .get("default_view")
        .and_then(Value::as_str)
        .and_then(view_from_key)
}

pub(crate) fn save_default_view(view: Option<View>) {
    let mut prefs = read_prefs();
    prefs["default_view"] = json!(view.map(view_key).unwrap_or(LAST_VIEW));
    write_prefs(&prefs);
}

/// Reverses the custom wheel gestures (wall panning, lyric browsing).
pub(crate) fn load_natural_scroll() -> bool {
    read_prefs()
        .get("natural_scroll")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

pub(crate) fn save_natural_scroll(enabled: bool) {
    let mut prefs = read_prefs();
    prefs["natural_scroll"] = json!(enabled);
    write_prefs(&prefs);
}

/// `None` follows the system default font.
pub(crate) fn load_font_family() -> Option<String> {
    read_prefs()
        .get("font_family")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

pub(crate) fn save_font_family(family: Option<&str>) {
    let mut prefs = read_prefs();
    prefs["font_family"] = json!(family.map(str::trim).filter(|name| !name.is_empty()));
    write_prefs(&prefs);
}

pub(crate) fn load_text_scale() -> TextScale {
    read_prefs()
        .get("text_scale")
        .and_then(Value::as_str)
        .and_then(typography::text_scale_from_key)
        .unwrap_or_default()
}

pub(crate) fn save_text_scale(scale: TextScale) {
    let mut prefs = read_prefs();
    prefs["text_scale"] = json!(scale.key());
    write_prefs(&prefs);
}

pub(crate) fn load_window_mode() -> WindowMode {
    read_prefs()
        .get("window_mode")
        .and_then(Value::as_str)
        .and_then(window_mode_from_key)
        .unwrap_or_default()
}

pub(crate) fn save_window_mode(mode: WindowMode) {
    let mut prefs = read_prefs();
    prefs["window_mode"] = json!(mode.key());
    write_prefs(&prefs);
}

/// Wallpaper-mode only: hides everything but the toolbar. Read through
/// `App::wallpaper_disguised`, which also requires the wallpaper window mode.
pub(crate) fn load_wallpaper_disguise() -> bool {
    read_prefs()
        .get("wallpaper_disguise")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

pub(crate) fn save_wallpaper_disguise(disguised: bool) {
    let mut prefs = read_prefs();
    prefs["wallpaper_disguise"] = json!(disguised);
    write_prefs(&prefs);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_keys_round_trip() {
        for view in [View::Player, View::Library, View::Device, View::Settings] {
            assert_eq!(view_from_key(view_key(view)), Some(view));
        }
    }

    #[test]
    fn follow_last_is_not_a_page() {
        assert_eq!(view_from_key(LAST_VIEW), None);
        assert_eq!(view_from_key("garbage"), None);
    }

    #[test]
    fn window_mode_keys_round_trip() {
        for mode in [WindowMode::Window, WindowMode::Wallpaper] {
            assert_eq!(window_mode_from_key(mode.key()), Some(mode));
        }
        assert_eq!(window_mode_from_key("floating"), None);
    }
}
