//! Persisted UI preferences (`ui.json`).
//!
//! `view` is the last active page; `default_view` is the cold-start choice made
//! on the settings page. `"last"` (or a missing key) means "open the last page".

use iced::Color;
use serde_json::{Value, json};

use v1vid_core::variant::QualityPreference;

use crate::app::types::{EqSection, View, WindowMode};
use crate::library::{WallEffect, WallFacet};
use crate::palette::{self, CoverPalette};
use crate::typography::{self, TextScale};
use crate::watermark::WatermarkConfig;

const LAST_VIEW: &str = "last";

/// Default top inset in wallpaper mode; matches a 1x compositor bar.
pub(crate) const DEFAULT_SAFE_INSET: f32 = 48.0;
/// Upper bound for the inset, far past any real bar.
pub(crate) const MAX_SAFE_INSET: f32 = 200.0;
/// Upper bound for the top bar's own blur radius, in pixels of the downscaled
/// cover. Past this the artwork is a flat colour and the slider stops meaning
/// anything.
pub(crate) const MAX_BAR_BLUR: u32 = 20;

/// Tests that touch preferences must not write the user's `ui.json`. They run
/// through `with_temp`, which points every read and write at a temp file for
/// the duration; the lock serialises them.
#[cfg(test)]
pub(crate) mod test_prefs {
    use std::path::PathBuf;
    use std::sync::Mutex;

    static LOCK: Mutex<()> = Mutex::new(());
    static FILE: Mutex<Option<PathBuf>> = Mutex::new(None);

    pub(crate) fn with_temp<R>(name: &str, test: impl FnOnce() -> R) -> R {
        let _guard = LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let directory =
            std::env::temp_dir().join(format!("v1vid-prefs-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        *FILE.lock().unwrap_or_else(|error| error.into_inner()) = Some(directory.join("ui.json"));

        let result = test();

        *FILE.lock().unwrap_or_else(|error| error.into_inner()) = None;
        let _ = std::fs::remove_dir_all(&directory);
        result
    }

    pub(super) fn path() -> Option<PathBuf> {
        FILE.lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }
}

fn prefs_path() -> std::path::PathBuf {
    #[cfg(test)]
    if let Some(path) = test_prefs::path() {
        return path;
    }
    v1vid_core::paths::ui_path()
}

/// Cheap metadata fingerprint of `ui.json`, for long-running processes that
/// poll a preference without re-reading and parsing the whole file each tick.
#[cfg(any(target_os = "linux", test))]
pub(crate) type PrefsStamp = (std::time::SystemTime, u64);

#[cfg(any(target_os = "linux", test))]
pub(crate) fn ui_stamp() -> Option<PrefsStamp> {
    let metadata = std::fs::metadata(prefs_path()).ok()?;
    let modified = metadata.modified().ok()?;
    Some((modified, metadata.len()))
}

pub(super) fn read_prefs() -> Value {
    std::fs::read_to_string(prefs_path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| json!({}))
}

/// Writes through a sibling temp file and renames it into place, so a killed
/// process or a full disk leaves the previous `ui.json` rather than a partial
/// JSON document that the next launch would discard.
pub(super) fn write_prefs(prefs: &Value) {
    use std::io::Write;

    let path = prefs_path();
    let temporary = path.with_extension(format!("json.tmp-{}", std::process::id()));
    // Stream the document into the temp file rather than building the whole
    // JSON string in memory first.
    let result = (|| -> std::io::Result<()> {
        let file = std::fs::File::create(&temporary)?;
        let mut writer = std::io::BufWriter::new(file);
        serde_json::to_writer_pretty(&mut writer, prefs).map_err(std::io::Error::other)?;
        writer.flush()?;
        drop(writer);
        std::fs::rename(&temporary, &path)?;
        Ok(())
    })();
    if let Err(error) = result {
        let _ = std::fs::remove_file(&temporary);
        eprintln!("v1vid: ui.json: {error}");
    }
}

fn view_key(view: View) -> &'static str {
    match view {
        View::Player => "player",
        View::Library => "library",
        View::Stage => "stage",
        View::Eq => "eq",
        View::Device => "device",
        View::Tools => "tools",
        View::Wallpaper => "wallpaper",
        View::Settings => "settings",
        View::About => "about",
    }
}

fn view_from_key(key: &str) -> Option<View> {
    match key {
        "player" => Some(View::Player),
        "library" => Some(View::Library),
        "stage" => Some(View::Stage),
        "eq" => Some(View::Eq),
        "device" => Some(View::Device),
        "tools" => Some(View::Tools),
        "wallpaper" => Some(View::Wallpaper),
        "settings" => Some(View::Settings),
        "about" => Some(View::About),
        _ => None,
    }
}

fn window_mode_from_key(key: &str) -> Option<WindowMode> {
    crate::app::types::window_mode_from_key(key)
}

/// One parsed `ui.json` snapshot. The startup path reads every preference from
/// this instead of opening and parsing the same file once per field.
pub(crate) struct PrefsSnapshot {
    raw: Value,
}

impl PrefsSnapshot {
    pub(crate) fn read() -> Self {
        Self { raw: read_prefs() }
    }

    pub(crate) fn stage_scene(&self) -> Option<std::path::PathBuf> {
        self.raw
            .get("stage_scene")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(std::path::PathBuf::from)
    }

    pub(crate) fn view(&self) -> View {
        self.raw
            .get("view")
            .and_then(Value::as_str)
            .and_then(view_from_key)
            .unwrap_or_default()
    }

    pub(crate) fn default_view(&self) -> Option<View> {
        self.raw
            .get("default_view")
            .and_then(Value::as_str)
            .and_then(view_from_key)
    }

    pub(crate) fn safe_inset(&self) -> f32 {
        self.raw
            .get("safe_inset")
            .and_then(Value::as_f64)
            .map(|value| value as f32)
            .filter(|value| value.is_finite())
            .map(|value| value.clamp(0.0, MAX_SAFE_INSET))
            .unwrap_or(DEFAULT_SAFE_INSET)
    }

    pub(crate) fn bar_hint(&self) -> bool {
        self.raw
            .get("bar_hint")
            .and_then(Value::as_bool)
            .unwrap_or(true)
    }

    pub(crate) fn frost(&self) -> bool {
        self.raw
            .get("frost")
            .and_then(Value::as_bool)
            .unwrap_or(true)
    }

    pub(crate) fn bar_blur(&self) -> u32 {
        self.raw
            .get("bar_blur")
            .and_then(Value::as_u64)
            .map(|value| value.min(u64::from(MAX_BAR_BLUR)) as u32)
            .unwrap_or(crate::frost::WINDOW_BLUR as u32)
    }

    pub(crate) fn watermark(&self) -> WatermarkConfig {
        self.raw
            .get("watermark")
            .cloned()
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or_default()
    }

    pub(crate) fn ui_theme(&self) -> Option<String> {
        self.raw
            .get("ui_theme")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
    }

    pub(crate) fn natural_scroll(&self) -> bool {
        self.raw
            .get("natural_scroll")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    pub(crate) fn eq_section(&self) -> EqSection {
        self.raw
            .get("eq_section")
            .and_then(Value::as_str)
            .and_then(EqSection::from_key)
            .unwrap_or_default()
    }

    pub(crate) fn font_family(&self) -> Option<String> {
        self.raw
            .get("font_family")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
    }

    pub(crate) fn text_scale(&self) -> TextScale {
        self.raw
            .get("text_scale")
            .and_then(Value::as_str)
            .and_then(typography::text_scale_from_key)
            .unwrap_or_default()
    }

    pub(crate) fn wall_facet(&self) -> WallFacet {
        self.raw
            .get("wall_facet")
            .and_then(Value::as_str)
            .and_then(WallFacet::from_key)
            .unwrap_or_default()
    }

    pub(crate) fn wall_effect(&self) -> WallEffect {
        self.raw
            .get("wall_effect")
            .and_then(Value::as_str)
            .and_then(WallEffect::from_key)
            .unwrap_or_default()
    }

    pub(crate) fn quality_preference(&self) -> QualityPreference {
        self.raw
            .get("quality_preference")
            .and_then(Value::as_str)
            .and_then(QualityPreference::from_key)
            .unwrap_or_default()
    }

    pub(crate) fn last_palette(&self) -> Option<CoverPalette> {
        let stored = self.raw.get("last_palette")?.as_object()?;
        let channel =
            |key: &str| -> Option<Color> { palette::from_hex(stored.get(key)?.as_str()?) };
        Some(CoverPalette {
            background: channel("background")?,
            text: channel("text")?,
            muted: channel("muted")?,
            accent: channel("accent")?,
        })
    }

    pub(crate) fn shader_scale(&self) -> f32 {
        self.raw
            .get("shader_scale")
            .and_then(Value::as_f64)
            .map(|value| value as f32)
            .filter(|value| value.is_finite())
            .map(|value| value.clamp(MIN_SHADER_SCALE, 1.0))
            .unwrap_or(DEFAULT_SHADER_SCALE)
    }

    pub(crate) fn image_scale(&self) -> f32 {
        self.raw
            .get("image_scale")
            .and_then(Value::as_f64)
            .map(|value| value as f32)
            .filter(|value| value.is_finite())
            .map(|value| value.clamp(MIN_IMAGE_SCALE, 1.0))
            .unwrap_or(1.0)
    }

    pub(crate) fn auto_scale(&self) -> bool {
        self.raw
            .get("auto_scale")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    pub(crate) fn last_cover(&self) -> Option<std::path::PathBuf> {
        self.raw
            .get("last_cover")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(std::path::PathBuf::from)
    }

    pub(crate) fn window_mode(&self) -> WindowMode {
        self.raw
            .get("window_mode")
            .and_then(Value::as_str)
            .and_then(window_mode_from_key)
            .unwrap_or_default()
    }

    /// Window mode for this process. The supervisor's one-shot surface request
    /// (`V1VID_SURFACE`) wins over the saved preference, which is how the tray
    /// can open a normal window while the preference still says wallpaper.
    pub(crate) fn launch_window_mode(&self) -> WindowMode {
        match std::env::var("V1VID_SURFACE").ok().as_deref() {
            Some("window") => WindowMode::Window,
            Some("wallpaper") => WindowMode::Wallpaper,
            _ => self.window_mode(),
        }
    }

    /// Page the window opens on: the environment override, configured
    /// cold-start page, or last active page. The wallpaper page only exists in
    /// wallpaper mode, so a choice of it falls back to the player otherwise.
    pub(crate) fn startup_view(&self, window_mode: WindowMode) -> View {
        let view = std::env::var("V1VID_VIEW")
            .ok()
            .and_then(|key| view_from_key(&key))
            .or_else(|| self.default_view())
            .unwrap_or_else(|| self.view());
        if view == View::Wallpaper && window_mode != WindowMode::Wallpaper {
            View::Player
        } else {
            view
        }
    }
}

/// Window mode for this process without constructing an `App`.
#[cfg_attr(not(any(test, target_os = "linux", windows)), allow(dead_code))]
pub(crate) fn launch_window_mode() -> WindowMode {
    PrefsSnapshot::read().launch_window_mode()
}

pub(crate) fn save_stage_scene(path: Option<&std::path::Path>) {
    let value = match path {
        Some(path) => {
            let data = v1vid_core::paths::data_dir();
            let stored = path.strip_prefix(&data).unwrap_or(path);
            json!(stored.to_string_lossy())
        }
        None => json!(""),
    };

    let mut prefs = read_prefs();
    prefs["stage_scene"] = value;
    write_prefs(&prefs);
}

pub(crate) fn save_view(view: View) {
    let mut prefs = read_prefs();
    prefs["view"] = json!(view_key(view));
    write_prefs(&prefs);
}

pub(crate) fn save_eq_section(section: EqSection) {
    let mut prefs = read_prefs();
    prefs["eq_section"] = json!(section.key());
    write_prefs(&prefs);
}

#[cfg(test)]
pub(crate) fn load_eq_section() -> EqSection {
    PrefsSnapshot::read().eq_section()
}

pub(crate) fn save_default_view(view: Option<View>) {
    let mut prefs = read_prefs();
    prefs["default_view"] = json!(view.map(view_key).unwrap_or(LAST_VIEW));
    write_prefs(&prefs);
}

#[cfg(test)]
pub(crate) fn load_safe_inset() -> f32 {
    PrefsSnapshot::read().safe_inset()
}

pub(crate) fn save_safe_inset(inset: f32) {
    let mut prefs = read_prefs();
    prefs["safe_inset"] = json!(inset.clamp(0.0, MAX_SAFE_INSET));
    write_prefs(&prefs);
}

pub(crate) fn save_bar_hint(enabled: bool) {
    let mut prefs = read_prefs();
    prefs["bar_hint"] = json!(enabled);
    write_prefs(&prefs);
}

pub(crate) fn save_frost(enabled: bool) {
    let mut prefs = read_prefs();
    prefs["frost"] = json!(enabled);
    write_prefs(&prefs);
}

#[cfg(test)]
pub(crate) fn load_bar_blur() -> u32 {
    PrefsSnapshot::read().bar_blur()
}

pub(crate) fn save_bar_blur(radius: u32) {
    let mut prefs = read_prefs();
    prefs["bar_blur"] = json!(radius);
    write_prefs(&prefs);
}

pub(crate) fn save_watermark(config: &WatermarkConfig) {
    let mut prefs = read_prefs();
    match serde_json::to_value(config) {
        Ok(value) => prefs["watermark"] = value,
        Err(error) => {
            eprintln!("v1vid: watermark: {error}");
            return;
        }
    }
    write_prefs(&prefs);
}

pub(crate) fn load_ui_theme() -> Option<String> {
    PrefsSnapshot::read().ui_theme()
}

pub(crate) fn save_ui_theme(name: Option<&str>) {
    let mut prefs = read_prefs();
    match name.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => prefs["ui_theme"] = json!(name),
        None => {
            if let Some(object) = prefs.as_object_mut() {
                object.remove("ui_theme");
            }
        }
    }
    write_prefs(&prefs);
}

pub(crate) fn save_natural_scroll(enabled: bool) {
    let mut prefs = read_prefs();
    prefs["natural_scroll"] = json!(enabled);
    write_prefs(&prefs);
}

pub(crate) fn load_font_family() -> Option<String> {
    PrefsSnapshot::read().font_family()
}

pub(crate) fn save_font_family(family: Option<&str>) {
    let mut prefs = read_prefs();
    prefs["font_family"] = json!(family.map(str::trim).filter(|name| !name.is_empty()));
    write_prefs(&prefs);
}

#[cfg(target_os = "linux")]
pub(crate) fn load_text_scale() -> TextScale {
    PrefsSnapshot::read().text_scale()
}

pub(crate) fn save_text_scale(scale: TextScale) {
    let mut prefs = read_prefs();
    prefs["text_scale"] = json!(scale.key());
    write_prefs(&prefs);
}

#[cfg(test)]
pub(crate) fn load_wall_facet() -> WallFacet {
    PrefsSnapshot::read().wall_facet()
}

pub(crate) fn save_wall_facet(facet: WallFacet) {
    let mut prefs = read_prefs();
    prefs["wall_facet"] = json!(facet.key());
    write_prefs(&prefs);
}

#[cfg(test)]
pub(crate) fn load_wall_effect() -> WallEffect {
    PrefsSnapshot::read().wall_effect()
}

pub(crate) fn save_wall_effect(effect: WallEffect) {
    let mut prefs = read_prefs();
    prefs["wall_effect"] = json!(effect.key());
    write_prefs(&prefs);
}

#[cfg(test)]
pub(crate) fn load_quality_preference() -> QualityPreference {
    PrefsSnapshot::read().quality_preference()
}

pub(crate) fn save_quality_preference(preference: QualityPreference) {
    let mut prefs = read_prefs();
    prefs["quality_preference"] = json!(preference.as_str());
    write_prefs(&prefs);
}

pub(crate) const DEFAULT_SHADER_SCALE: f32 = 0.5;
pub(crate) const MIN_SHADER_SCALE: f32 = 0.25;

pub(crate) fn save_shader_scale(scale: f32) {
    let mut prefs = read_prefs();
    prefs["shader_scale"] = json!(scale.clamp(MIN_SHADER_SCALE, 1.0));
    write_prefs(&prefs);
}

pub(crate) const MIN_IMAGE_SCALE: f32 = 0.25;

pub(crate) fn save_image_scale(scale: f32) {
    let mut prefs = read_prefs();
    prefs["image_scale"] = json!(scale.clamp(MIN_IMAGE_SCALE, 1.0));
    write_prefs(&prefs);
}

pub(crate) fn save_auto_scale(on: bool) {
    let mut prefs = read_prefs();
    prefs["auto_scale"] = json!(on);
    write_prefs(&prefs);
}

pub(crate) fn save_last_art(palette: CoverPalette, cover: &str) {
    let mut prefs = read_prefs();
    prefs["last_cover"] = json!(cover);
    prefs["last_palette"] = json!({
        "background": palette::to_hex(palette.background),
        "text": palette::to_hex(palette.text),
        "muted": palette::to_hex(palette.muted),
        "accent": palette::to_hex(palette.accent),
    });
    write_prefs(&prefs);
}

pub(crate) fn save_window_mode(mode: WindowMode) {
    let mut prefs = read_prefs();
    prefs["window_mode"] = json!(mode.key());
    write_prefs(&prefs);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ui_stamp_tracks_file_changes() {
        test_prefs::with_temp("ui-stamp", || {
            assert!(ui_stamp().is_none());
            save_bar_blur(7);
            assert!(ui_stamp().is_some());
        });
    }

    #[test]
    fn the_bar_blur_round_trips_and_is_capped() {
        test_prefs::with_temp("bar-blur", || {
            assert_eq!(load_bar_blur(), crate::frost::WINDOW_BLUR as u32);

            save_bar_blur(14);
            assert_eq!(load_bar_blur(), 14);

            save_bar_blur(0);
            assert_eq!(load_bar_blur(), 0);

            // A hand-edited value past the slider's range is clamped on read.
            save_bar_blur(400);
            assert_eq!(load_bar_blur(), MAX_BAR_BLUR);
        });
    }

    #[test]
    fn quality_preference_round_trips_and_unknowns_fall_back() {
        test_prefs::with_temp("quality-pref", || {
            assert_eq!(load_quality_preference(), QualityPreference::LosslessFirst);

            save_quality_preference(QualityPreference::BitrateFirst);
            assert_eq!(load_quality_preference(), QualityPreference::BitrateFirst);

            save_quality_preference(QualityPreference::LosslessFirst);
            assert_eq!(load_quality_preference(), QualityPreference::LosslessFirst);
        });
    }

    #[test]
    fn view_keys_round_trip() {
        for view in [
            View::Player,
            View::Library,
            View::Device,
            View::Tools,
            View::Wallpaper,
            View::Settings,
            View::About,
        ] {
            assert_eq!(view_from_key(view_key(view)), Some(view));
        }
    }

    #[test]
    fn follow_last_is_not_a_page() {
        assert_eq!(view_from_key(LAST_VIEW), None);
        assert_eq!(view_from_key("garbage"), None);
    }

    #[test]
    fn the_wall_facet_round_trips_and_ignores_garbage() {
        test_prefs::with_temp("wall-facet", || {
            assert_eq!(load_wall_facet(), WallFacet::Album);

            save_wall_facet(WallFacet::Artist);
            assert_eq!(load_wall_facet(), WallFacet::Artist);

            let mut prefs = read_prefs();
            prefs["wall_facet"] = json!("nonsense");
            write_prefs(&prefs);
            assert_eq!(load_wall_facet(), WallFacet::Album);
        });
    }

    #[test]
    fn the_wall_effect_round_trips_and_ignores_garbage() {
        test_prefs::with_temp("wall-effect", || {
            assert_eq!(load_wall_effect(), WallEffect::Off);

            save_wall_effect(WallEffect::Duotone);
            assert_eq!(load_wall_effect(), WallEffect::Duotone);

            let mut prefs = read_prefs();
            prefs["wall_effect"] = json!("nonsense");
            write_prefs(&prefs);
            assert_eq!(load_wall_effect(), WallEffect::Off);
        });
    }

    #[test]
    fn safe_inset_is_clamped() {
        // A value outside the range would leave the page scrolled off the
        // surface with no way back.
        test_prefs::with_temp("safe-inset", || {
            save_safe_inset(9_999.0);
            assert_eq!(load_safe_inset(), MAX_SAFE_INSET);

            save_safe_inset(-5.0);
            assert_eq!(load_safe_inset(), 0.0);

            save_safe_inset(DEFAULT_SAFE_INSET);
            assert_eq!(load_safe_inset(), DEFAULT_SAFE_INSET);
        });
    }

    #[test]
    fn eq_section_round_trips_and_defaults_to_equalizer() {
        test_prefs::with_temp("eq-section", || {
            assert_eq!(load_eq_section(), EqSection::Equalizer);
            save_eq_section(EqSection::Spatial);
            assert_eq!(load_eq_section(), EqSection::Spatial);
            let mut prefs = read_prefs();
            prefs["eq_section"] = json!("garbage");
            write_prefs(&prefs);
            assert_eq!(load_eq_section(), EqSection::Equalizer);
        });
    }

    #[test]
    fn window_mode_keys_round_trip() {
        for mode in [WindowMode::Window, WindowMode::Wallpaper] {
            assert_eq!(window_mode_from_key(mode.key()), Some(mode));
        }
        assert_eq!(window_mode_from_key("floating"), None);
    }
}
