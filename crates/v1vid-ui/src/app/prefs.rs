//! Persisted UI preferences (`ui.json`).

use serde_json::json;

use super::View;

pub(super) fn read_prefs() -> serde_json::Value {
    std::fs::read_to_string(v1vid_core::paths::ui_path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| json!({}))
}

pub(super) fn write_prefs(prefs: &serde_json::Value) {
    let _ = std::fs::write(v1vid_core::paths::ui_path(), prefs.to_string());
}

pub(crate) fn load_view() -> View {
    match read_prefs().get("view").and_then(|value| value.as_str()) {
        Some("library") => View::Library,
        Some("device") => View::Device,
        _ => View::Player,
    }
}

pub(crate) fn save_view(view: View) {
    let mut prefs = read_prefs();
    prefs["view"] = json!(match view {
        View::Player => "player",
        View::Library => "library",
        View::Device => "device",
    });
    write_prefs(&prefs);
}
