//! Deleting parts of a scene on disk: a buffer pass, the shader file behind
//! it, and whole scene files.
//!
//! Edits go through `serde_json::Value` rather than the typed `Scene`, so only
//! the keys being removed change and the rest of the file keeps its layout.
//! Nothing is written until the whole edit has been checked.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::scene::Scene;

const BUFFER_NAMES: [&str; 4] = ["a", "b", "c", "d"];

/// Removes buffer `slot` (0 = A) from a scene file. Every channel that sampled
/// it is cleared as well, because validation rejects a channel that points at
/// an undefined buffer.
pub fn remove_buffer(scene_path: &Path, slot: usize) -> Result<(), String> {
    let path = Scene::resolve_path(scene_path);
    let name = BUFFER_NAMES[slot];
    let reference = format!("buffer_{name}");
    let mut document = read_document(&path)?;

    let background = document
        .get_mut("background")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| format!("{}: 场景没有 background", path.display()))?;
    clear_channels(background.get_mut("channels"), &reference);

    let buffers = background
        .get_mut("buffers")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| format!("场景里没有 Buffer {}", name.to_uppercase()))?;
    if buffers.get(name).is_none_or(Value::is_null) {
        return Err(format!("场景里没有 Buffer {}", name.to_uppercase()));
    }
    buffers.insert(name.to_owned(), Value::Null);
    for buffer in buffers.values_mut() {
        clear_channels(buffer.get_mut("channels"), &reference);
    }

    write_document(&path, &document)
}

/// The first scene file in `scenes` that still uses `shader`, if any.
///
/// A scene that cannot be read might use the shader too, so that is an error
/// rather than a clear: the caller keeps the file.
pub fn shader_user(shader: &Path, scenes: &[PathBuf]) -> Result<Option<PathBuf>, String> {
    let shader = Scene::resolve_path(shader);
    for scene in scenes {
        let document = read_document(scene)?;
        let uses = shader_sources(&document)
            .iter()
            .any(|source| Scene::resolve_path(Path::new(source)) == shader);
        if uses {
            return Ok(Some(scene.clone()));
        }
    }
    Ok(None)
}

/// Scene files under the data directory, sorted by name so the picker does
/// not reshuffle between opens.
pub fn scene_files() -> Vec<PathBuf> {
    scene_files_in(&v1vid_core::paths::data_dir().join("scenes"))
}

fn scene_files_in(directory: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Vec::new();
    };

    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("json"))
        })
        .collect();
    files.sort();

    files
}

/// Every shader file a scene document names: the image and each buffer.
fn shader_sources(document: &Value) -> Vec<String> {
    let Some(background) = document.get("background") else {
        return Vec::new();
    };

    let mut sources: Vec<String> = background
        .get("source")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .into_iter()
        .collect();

    if let Some(buffers) = background.get("buffers").and_then(Value::as_object) {
        for buffer in buffers.values() {
            let source = match buffer {
                Value::String(source) => Some(source.as_str()),
                Value::Object(_) => buffer.get("source").and_then(Value::as_str),
                _ => None,
            };
            sources.extend(source.map(str::to_owned));
        }
    }

    sources
}

fn clear_channels(channels: Option<&mut Value>, reference: &str) {
    let Some(channels) = channels.and_then(Value::as_array_mut) else {
        return;
    };

    for channel in channels {
        if channel.get("builtin").and_then(Value::as_str) == Some(reference) {
            channel["builtin"] = Value::Null;
        }
    }
}

fn read_document(path: &Path) -> Result<Value, String> {
    let text =
        std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))
}

fn write_document(path: &Path, document: &Value) -> Result<(), String> {
    let mut text = serde_json::to_string_pretty(document).map_err(|error| error.to_string())?;
    text.push('\n');
    std::fs::write(path, text).map_err(|error| format!("{}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("v1vid-scene-edit-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    const SCENE: &str = r#"{
  "background": {
    "kind": "shader",
    "source": "shaders/image.glsl",
    "channels": [{ "builtin": "buffer_b" }],
    "buffers": {
      "a": { "source": "shaders/a.glsl", "channels": [{ "builtin": "buffer_b" }] },
      "b": { "source": "shaders/b.glsl", "channels": [{ "builtin": "noise" }] },
      "c": null,
      "d": null
    }
  }
}"#;

    #[test]
    fn removing_a_buffer_clears_the_channels_that_sampled_it() {
        let directory = temp_dir("remove");
        let path = directory.join("scene.json");
        std::fs::write(&path, SCENE).unwrap();

        remove_buffer(&path, 1).unwrap();

        let document: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let background = &document["background"];
        assert!(background["buffers"]["b"].is_null());
        assert!(background["channels"][0]["builtin"].is_null());
        // Buffer A's channel on buffer B is cleared; its other channels stay.
        assert!(background["buffers"]["a"]["channels"][0]["builtin"].is_null());
        assert_eq!(background["buffers"]["a"]["source"], "shaders/a.glsl");

        let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(scene.validate().is_ok());
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn removing_an_absent_buffer_writes_nothing() {
        let directory = temp_dir("absent");
        let path = directory.join("scene.json");
        std::fs::write(&path, SCENE).unwrap();

        assert!(remove_buffer(&path, 2).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), SCENE);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn a_shader_used_by_another_scene_is_reported() {
        let directory = temp_dir("users");
        let shader = directory.join("shaders").join("shared.glsl");
        let user = directory.join("user.json");
        let other = directory.join("other.json");
        let shared = SCENE.replace("shaders/a.glsl", &shader.to_string_lossy());
        std::fs::write(&user, &shared).unwrap();
        std::fs::write(&other, SCENE).unwrap();

        assert_eq!(
            shader_user(&shader, std::slice::from_ref(&other)).unwrap(),
            None
        );
        assert_eq!(
            shader_user(&shader, &[other, user.clone()]).unwrap(),
            Some(user)
        );
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn an_unreadable_scene_blocks_the_shader_delete() {
        let directory = temp_dir("broken");
        let broken = directory.join("broken.json");
        std::fs::write(&broken, "{ not json").unwrap();

        let result = shader_user(&directory.join("shaders/x.glsl"), &[broken]);

        assert!(result.is_err());
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn the_picker_lists_json_files_sorted() {
        let directory = temp_dir("picker");
        for name in ["night.json", "Aurora.JSON", "notes.txt", "broken.json"] {
            std::fs::write(directory.join(name), "{}").unwrap();
        }
        std::fs::create_dir_all(directory.join("nested.json")).unwrap();

        let names: Vec<String> = scene_files_in(&directory)
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();

        assert_eq!(names, ["Aurora.JSON", "broken.json", "night.json"]);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn a_missing_directory_is_an_empty_list() {
        let missing = std::env::temp_dir().join("v1vid-no-such-scenes");
        assert!(scene_files_in(&missing).is_empty());
    }
}
