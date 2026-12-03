//! Deleting parts of a scene on disk: a buffer pass, the shader file behind
//! it, and whole scene files.
//!
//! Edits go through `serde_json::Value` rather than the typed `Scene`, so only
//! the keys being removed change and the rest of the file keeps its layout.
//! Nothing is written until the whole edit has been checked.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::scene::{ColorSpec, EffectPreset, Horizontal, Scene, Vertical};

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

/// The source a new buffer starts with: a flat colour that compiles on its own.
const BUFFER_TEMPLATE: &str =
    "void mainImage(out vec4 fragColor, in vec2 fragCoord) {\n    fragColor = vec4(0.0);\n}\n";

/// Shown in a new Common file: helpers go here, `mainImage` belongs in the passes.
const COMMON_TEMPLATE: &str =
    "// Shared helpers for every pass. mainImage belongs in the passes.\n";

/// Adds the first undefined buffer. Writes a minimal pass to
/// `shaders/<scene name>/buffer_<x>.glsl` under `data_dir`, points the slot at
/// it and returns the slot.
pub fn add_buffer(scene_path: &Path, data_dir: &Path) -> Result<usize, String> {
    let path = Scene::resolve_path(scene_path);
    let mut document = read_document(&path)?;

    let background = document
        .get_mut("background")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| format!("{}: 场景没有 background", path.display()))?;
    let buffers = background
        .entry("buffers")
        .or_insert_with(|| Value::Object(serde_json::Map::new()))
        .as_object_mut()
        .ok_or_else(|| "buffers 不是对象".to_string())?;
    let slot = (0..BUFFER_NAMES.len())
        .find(|&slot| buffers.get(BUFFER_NAMES[slot]).is_none_or(Value::is_null))
        .ok_or_else(|| "四个 Buffer 都已定义".to_string())?;
    let name = BUFFER_NAMES[slot];

    let (file, relative) = create_workspace_file(
        &path,
        data_dir,
        &format!("buffer_{name}.glsl"),
        BUFFER_TEMPLATE,
    )?;
    buffers.insert(name.to_owned(), Value::from(relative));

    if let Err(error) = write_document(&path, &document) {
        let _ = std::fs::remove_file(&file);
        return Err(error);
    }
    Ok(slot)
}

/// Adds the Common source as `shaders/<scene name>/common.glsl`. A scene has
/// at most one.
pub fn add_common(scene_path: &Path, data_dir: &Path) -> Result<(), String> {
    let path = Scene::resolve_path(scene_path);
    let mut document = read_document(&path)?;

    let background = document
        .get_mut("background")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| format!("{}: 场景没有 background", path.display()))?;
    if background
        .get("common")
        .is_some_and(|value| !value.is_null())
    {
        return Err("场景已经有 Common".into());
    }

    let (file, relative) = create_workspace_file(&path, data_dir, "common.glsl", COMMON_TEMPLATE)?;
    background.insert("common".to_owned(), Value::from(relative));

    if let Err(error) = write_document(&path, &document) {
        let _ = std::fs::remove_file(&file);
        return Err(error);
    }
    Ok(())
}

/// Removes the Common source from the scene. Its file is the caller's to
/// delete, once nothing else names it.
pub fn remove_common(scene_path: &Path) -> Result<(), String> {
    let path = Scene::resolve_path(scene_path);
    let mut document = read_document(&path)?;

    let background = document
        .get_mut("background")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| format!("{}: 场景没有 background", path.display()))?;
    if background.get("common").is_none_or(Value::is_null) {
        return Err("场景里没有 Common".into());
    }
    background.insert("common".to_owned(), Value::Null);

    write_document(&path, &document)
}

/// Creates `shaders/<scene name>/<file_name>` under `data_dir` from a
/// template. Returns the file and the path the scene should store, relative to
/// `data_dir`. An existing file is never overwritten: it may be the user's
/// work.
fn create_workspace_file(
    scene: &Path,
    data_dir: &Path,
    file_name: &str,
    template: &str,
) -> Result<(PathBuf, String), String> {
    let scene_name = scene
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .ok_or_else(|| format!("{}: 场景名无效", scene.display()))?;
    let workspace = data_dir.join("shaders").join(&scene_name);
    let file = workspace.join(file_name);
    if file.exists() {
        return Err(format!("{} 已存在，先删除它或换个名字", file.display()));
    }

    std::fs::create_dir_all(&workspace)
        .map_err(|error| format!("{}: {error}", workspace.display()))?;
    std::fs::write(&file, template).map_err(|error| format!("{}: {error}", file.display()))?;
    let relative = file
        .strip_prefix(data_dir)
        .unwrap_or(file.as_path())
        .to_string_lossy()
        .into_owned();
    Ok((file, relative))
}

/// Layer parallax, as the picker offers it. A value not in the offered list is
/// still shown, so a hand-written number is not silently replaced.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Parallax(pub f32);

impl std::fmt::Display for Parallax {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{:.2}×", self.0)
    }
}

/// The common parallax values, plus `current` when it is not one of them.
pub fn parallax_options(current: f32) -> Vec<Parallax> {
    let mut options: Vec<Parallax> = [0.0, 0.12, 0.15, 0.25, 0.35, 0.5, 1.0]
        .into_iter()
        .map(Parallax)
        .collect();
    if !options
        .iter()
        .any(|option| (option.0 - current).abs() < f32::EPSILON)
    {
        options.push(Parallax(current));
    }
    options
}

impl std::fmt::Display for Horizontal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Left => "左",
            Self::Center => "居中",
            Self::Right => "右",
        })
    }
}

impl std::fmt::Display for Vertical {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Top => "顶",
            Self::Center => "居中",
            Self::Bottom => "底",
        })
    }
}

impl std::fmt::Display for ColorSpec {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Accent => formatter.write_str("强调色"),
            Self::Text => formatter.write_str("文字色"),
            Self::Muted => formatter.write_str("柔和色"),
            Self::Rgba(rgba) => write!(
                formatter,
                "#{:02x}{:02x}{:02x}",
                (rgba[0].clamp(0.0, 1.0) * 255.0) as u8,
                (rgba[1].clamp(0.0, 1.0) * 255.0) as u8,
                (rgba[2].clamp(0.0, 1.0) * 255.0) as u8
            ),
        }
    }
}

impl std::fmt::Display for EffectPreset {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Orb => "球体",
        })
    }
}

/// The named colours, plus `current` when it is a custom RGBA so the picker
/// still shows what the scene has.
pub fn color_options(current: ColorSpec) -> Vec<ColorSpec> {
    let mut options = vec![ColorSpec::Accent, ColorSpec::Text, ColorSpec::Muted];
    if !options.contains(&current) {
        options.push(current);
    }
    options
}

/// One dropdown edit of an element. Numeric fields are left to the file; these
/// are the enums a picker can offer without inventing a value.
#[derive(Debug, Clone, PartialEq)]
pub enum ElementEdit {
    Horizontal(Horizontal),
    Vertical(Vertical),
    /// The effect's colour, or the text/tokens font colour.
    Color(ColorSpec),
    Preset(EffectPreset),
    Wrap(bool),
}

/// Sets one layer's parallax in the scene file.
pub fn set_parallax(scene_path: &Path, layer: usize, parallax: f32) -> Result<(), String> {
    let path = Scene::resolve_path(scene_path);
    let mut document = read_document(&path)?;

    // An old file has no explicit backdrop parallax; the loader takes it from
    // layer 0. Freeze that value before changing layer 0, or editing the first
    // layer would move the backdrop as a side effect.
    let legacy_background = layer == 0
        && document
            .get("background_parallax")
            .is_none_or(Value::is_null);
    if legacy_background {
        let value = implicit_background_parallax(&document);
        document
            .as_object_mut()
            .ok_or_else(|| "场景文件不是对象".to_string())?
            .insert("background_parallax".to_owned(), f32_value(value));
    }

    let layer = layer_value(&mut document, layer)?;
    layer.insert("parallax".to_owned(), f32_value(parallax));
    write_document(&path, &document)
}

/// The backdrop parallax an older file implies: its first layer's, or the
/// built-in 0.15 when the file has no layers.
fn implicit_background_parallax(document: &Value) -> f32 {
    document
        .get("layers")
        .and_then(Value::as_array)
        .and_then(|layers| layers.first())
        .and_then(|layer| layer.get("parallax"))
        .and_then(Value::as_f64)
        .map_or(0.15, |value| value as f32)
}

/// Sets the backdrop's parallax in the scene file. It is a top-level field
/// because the backdrop is not one of the element layers; `layers[0]` was the
/// old location and is still read when the field is absent.
pub fn set_background_parallax(scene_path: &Path, parallax: f32) -> Result<(), String> {
    let path = Scene::resolve_path(scene_path);
    let mut document = read_document(&path)?;
    document
        .as_object_mut()
        .ok_or_else(|| "场景文件不是对象".to_string())?
        .insert("background_parallax".to_owned(), f32_value(parallax));
    write_document(&path, &document)
}

/// Writes an f32 with its shortest decimal form. Going through `f64` turns
/// `0.12` into `0.119999997317791`, which is the same number but makes the
/// scene file look corrupted at the values the picker offers.
fn f32_value(value: f32) -> Value {
    serde_json::from_str::<Value>(&format!("{value}"))
        .unwrap_or_else(|_| Value::from(f64::from(value)))
}

/// Applies one dropdown edit to `layers[layer].elements[element]`.
pub fn edit_element(
    scene_path: &Path,
    layer: usize,
    element: usize,
    edit: &ElementEdit,
) -> Result<(), String> {
    let path = Scene::resolve_path(scene_path);
    let mut document = read_document(&path)?;
    let element = element_value(&mut document, layer, element)?;

    match edit {
        ElementEdit::Horizontal(value) => {
            nested_object(element, "anchor")?.insert("h".into(), value_value(value));
        }
        ElementEdit::Vertical(value) => {
            nested_object(element, "anchor")?.insert("v".into(), value_value(value));
        }
        ElementEdit::Color(value) => {
            let key = if kind(element) == "effect" {
                "color"
            } else {
                "font"
            };
            if key == "color" {
                element.insert("color".into(), value_value(value));
            } else {
                nested_object(element, "font")?.insert("color".into(), value_value(value));
            }
        }
        ElementEdit::Preset(value) => {
            element.insert("preset".into(), value_value(value));
        }
        ElementEdit::Wrap(value) => {
            nested_object(element, "layout")?.insert("wrap".into(), Value::Bool(*value));
        }
    }

    write_document(&path, &document)
}

/// Removes one element from a layer.
pub fn remove_element(scene_path: &Path, layer: usize, element: usize) -> Result<(), String> {
    let path = Scene::resolve_path(scene_path);
    let mut document = read_document(&path)?;
    let elements = document
        .get_mut("layers")
        .and_then(Value::as_array_mut)
        .and_then(|layers| layers.get_mut(layer))
        .and_then(|layer| layer.get_mut("elements"))
        .and_then(Value::as_array_mut)
        .ok_or_else(|| "找不到这一层的元素".to_string())?;
    if element >= elements.len() {
        return Err("找不到这个元素".into());
    }
    elements.remove(element);
    write_document(&path, &document)
}

fn layer_value(
    document: &mut Value,
    layer: usize,
) -> Result<&mut serde_json::Map<String, Value>, String> {
    document
        .get_mut("layers")
        .and_then(Value::as_array_mut)
        .and_then(|layers| layers.get_mut(layer))
        .and_then(Value::as_object_mut)
        .ok_or_else(|| "找不到这一层".to_string())
}

fn element_value(
    document: &mut Value,
    layer: usize,
    element: usize,
) -> Result<&mut serde_json::Map<String, Value>, String> {
    layer_value(document, layer)?
        .get_mut("elements")
        .and_then(Value::as_array_mut)
        .and_then(|elements| elements.get_mut(element))
        .and_then(Value::as_object_mut)
        .ok_or_else(|| "找不到这个元素".to_string())
}

fn nested_object<'a>(
    object: &'a mut serde_json::Map<String, Value>,
    key: &str,
) -> Result<&'a mut serde_json::Map<String, Value>, String> {
    object
        .entry(key)
        .or_insert_with(|| Value::Object(serde_json::Map::new()))
        .as_object_mut()
        .ok_or_else(|| format!("{key} 不是对象"))
}

fn kind(element: &serde_json::Map<String, Value>) -> &str {
    element.get("kind").and_then(Value::as_str).unwrap_or("")
}

fn value_value<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

/// What one `iChannelN` of a pass samples, as the workbench offers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelSource {
    Undeclared,
    Cover,
    Noise,
    /// Buffer A–D, as 0–3. Only offered for buffers the scene defines.
    Buffer(usize),
    /// A plain image file. Shown for an existing binding; there is no file
    /// dialog, so it is never written by the picker.
    File(String),
}

/// Sets `iChannel{index}` of a pass: the image when `buffer` is `None`, else
/// buffer `buffer` (0 = A). The scene file is edited in place, so unrelated
/// keys keep their layout.
pub fn set_channel(
    scene_path: &Path,
    buffer: Option<usize>,
    index: usize,
    source: &ChannelSource,
) -> Result<(), String> {
    let (builtin, source_path) = match source {
        ChannelSource::Undeclared => (Value::Null, Value::Null),
        ChannelSource::Cover => (Value::from("cover"), Value::Null),
        ChannelSource::Noise => (Value::from("noise"), Value::Null),
        ChannelSource::Buffer(slot) => (
            Value::from(format!("buffer_{}", BUFFER_NAMES[*slot])),
            Value::Null,
        ),
        ChannelSource::File(_) => return Err("文件通道不能在这里改，请直接编辑场景文件".into()),
    };

    let path = Scene::resolve_path(scene_path);
    let mut document = read_document(&path)?;
    let background = document
        .get_mut("background")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| format!("{}: 场景没有 background", path.display()))?;
    let channels = pass_channels_value(background, buffer)?;

    // An empty list means channel 0 is the cover. Writing it out first keeps
    // that binding when a later channel is set.
    if channels.is_empty() {
        channels.push(serde_json::json!({ "builtin": "cover" }));
    }
    while channels.len() <= index {
        channels.push(serde_json::json!({}));
    }
    let channel = channels[index]
        .as_object_mut()
        .ok_or_else(|| format!("iChannel{index} 不是对象"))?;
    channel.insert("source".into(), source_path);
    channel.insert("builtin".into(), builtin);

    write_document(&path, &document)
}

/// The `channels` list of the image or of one buffer. A buffer written as a
/// bare path is upgraded to `{ source, channels }` so it can hold channels.
fn pass_channels_value(
    background: &mut serde_json::Map<String, Value>,
    buffer: Option<usize>,
) -> Result<&mut Vec<Value>, String> {
    let Some(slot) = buffer else {
        let channels = background
            .entry("channels")
            .or_insert_with(|| Value::Array(Vec::new()));
        return channels
            .as_array_mut()
            .ok_or_else(|| "channels 不是数组".to_string());
    };

    let name = BUFFER_NAMES[slot];
    let missing = || format!("场景里没有 Buffer {}", name.to_uppercase());
    let buffers = background
        .get_mut("buffers")
        .and_then(Value::as_object_mut)
        .ok_or_else(missing)?;
    let entry = buffers
        .get_mut(name)
        .filter(|value| !value.is_null())
        .ok_or_else(missing)?;

    if let Some(source) = entry.as_str().map(str::to_owned) {
        *entry = serde_json::json!({ "source": source, "channels": [] });
    }
    let pass = entry
        .as_object_mut()
        .ok_or_else(|| format!("Buffer {} 不是对象", name.to_uppercase()))?;
    pass.entry("channels")
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or_else(|| "channels 不是数组".to_string())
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

/// Writes a default scene as `scenes/<name>.json` under the data directory
/// and returns its path. The name is a file stem: a trailing `.json` is
/// dropped, and separators are refused so the file cannot land elsewhere.
pub fn create_scene(name: &str) -> Result<PathBuf, String> {
    create_scene_in(&v1vid_core::paths::data_dir().join("scenes"), name)
}

/// `create_scene` against a given `scenes/` directory, so tests never write to
/// the user's data.
fn create_scene_in(directory: &Path, name: &str) -> Result<PathBuf, String> {
    let stem = name.trim();
    let stem = stem
        .strip_suffix(".json")
        .or_else(|| stem.strip_suffix(".JSON"))
        .unwrap_or(stem)
        .trim();
    if stem.is_empty() {
        return Err("先给场景起个名字".into());
    }
    let has_separator = stem.contains(['/', '\\']) || stem == "." || stem == "..";
    if has_separator {
        return Err("场景名不能包含路径分隔符".into());
    }

    let path = directory.join(format!("{stem}.json"));
    if path.exists() {
        return Err(format!("{} 已存在", path.display()));
    }

    std::fs::create_dir_all(directory)
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    let mut text = serde_json::to_string_pretty(&Scene::default())
        .map_err(|error| format!("序列化场景失败：{error}"))?;
    text.push('\n');
    std::fs::write(&path, text).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(path)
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

/// Every shader file a scene document names: the image, Common, and each
/// buffer.
fn shader_sources(document: &Value) -> Vec<String> {
    let Some(background) = document.get("background") else {
        return Vec::new();
    };

    let mut sources: Vec<String> = background
        .get("source")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .into_iter()
        .chain(
            background
                .get("common")
                .and_then(Value::as_str)
                .map(str::to_owned),
        )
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
    use crate::stage::scene::{
        Background, ChannelBuiltin, ColorSpec, Element, Horizontal, Vertical,
    };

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
    fn setting_channel_one_keeps_the_implicit_cover_on_channel_zero() {
        let directory = temp_dir("channel-implicit");
        let path = directory.join("scene.json");
        std::fs::write(
            &path,
            r#"{"background":{"kind":"shader","source":"shaders/image.glsl"}}"#,
        )
        .unwrap();

        set_channel(&path, None, 1, &ChannelSource::Noise).unwrap();

        let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let Background::Shader { channels, .. } = scene.background else {
            panic!("the scene is a shader");
        };
        assert_eq!(channels[0].builtin, Some(ChannelBuiltin::Cover));
        assert_eq!(channels[1].builtin, Some(ChannelBuiltin::Noise));
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn a_bare_buffer_path_gains_channels_when_bound() {
        let directory = temp_dir("channel-buffer");
        let path = directory.join("scene.json");
        std::fs::write(
            &path,
            r#"{"background":{"kind":"shader","source":"shaders/image.glsl",
                "channels":[{"builtin":"buffer_a"}],
                "buffers":{"a":"shaders/a.glsl"}}}"#,
        )
        .unwrap();

        set_channel(&path, Some(0), 0, &ChannelSource::Noise).unwrap();

        let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let Background::Shader { buffers, .. } = scene.background else {
            panic!("the scene is a shader");
        };
        let pass = buffers.a.expect("buffer A stays defined").pass();
        assert_eq!(pass.source, "shaders/a.glsl");
        assert_eq!(pass.channels[0].builtin, Some(ChannelBuiltin::Noise));
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn a_file_channel_is_not_written_from_the_picker() {
        let directory = temp_dir("channel-file");
        let path = directory.join("scene.json");
        std::fs::write(&path, SCENE).unwrap();

        let result = set_channel(&path, None, 0, &ChannelSource::File("x.png".into()));

        assert!(result.is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), SCENE);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn adding_a_buffer_writes_a_template_into_the_scene_workspace() {
        let directory = temp_dir("add");
        let data = directory.join("data");
        std::fs::create_dir_all(data.join("scenes")).unwrap();
        let scene = data.join("scenes").join("night.json");
        std::fs::write(
            &scene,
            r#"{"background":{"kind":"shader","source":"shaders/image.glsl"}}"#,
        )
        .unwrap();

        assert_eq!(add_buffer(&scene, &data).unwrap(), 0);
        assert_eq!(add_buffer(&scene, &data).unwrap(), 1);

        let template = std::fs::read_to_string(data.join("shaders/night/buffer_a.glsl")).unwrap();
        assert_eq!(template, BUFFER_TEMPLATE);
        let loaded: Scene =
            serde_json::from_str(&std::fs::read_to_string(&scene).unwrap()).unwrap();
        let Background::Shader { buffers, .. } = loaded.background else {
            panic!("the scene is a shader");
        };
        assert_eq!(
            buffers.a.expect("buffer A is defined").source(),
            "shaders/night/buffer_a.glsl"
        );
        assert_eq!(
            buffers.b.expect("buffer B is defined").source(),
            "shaders/night/buffer_b.glsl"
        );
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn adding_common_sets_the_key_once() {
        let directory = temp_dir("add-common");
        let data = directory.join("data");
        std::fs::create_dir_all(data.join("scenes")).unwrap();
        let scene = data.join("scenes").join("night.json");
        std::fs::write(
            &scene,
            r#"{"background":{"kind":"shader","source":"shaders/image.glsl"}}"#,
        )
        .unwrap();

        add_common(&scene, &data).unwrap();
        assert!(add_common(&scene, &data).is_err());

        assert_eq!(
            std::fs::read_to_string(data.join("shaders/night/common.glsl")).unwrap(),
            COMMON_TEMPLATE
        );
        let loaded: Scene =
            serde_json::from_str(&std::fs::read_to_string(&scene).unwrap()).unwrap();
        let Background::Shader { common, .. } = loaded.background else {
            panic!("the scene is a shader");
        };
        assert_eq!(common.as_deref(), Some("shaders/night/common.glsl"));
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn removing_common_clears_the_key() {
        let directory = temp_dir("remove-common");
        let path = directory.join("scene.json");
        std::fs::write(
            &path,
            r#"{"background":{"kind":"shader","source":"shaders/image.glsl","common":"shaders/c.glsl"}}"#,
        )
        .unwrap();

        remove_common(&path).unwrap();

        let loaded: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let Background::Shader { common, .. } = loaded.background else {
            panic!("the scene is a shader");
        };
        assert_eq!(common, None);
        assert!(remove_common(&path).is_err());
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn a_shader_used_as_common_by_another_scene_is_reported() {
        let directory = temp_dir("common-users");
        let shared = directory.join("shaders").join("shared.glsl");
        let user = directory.join("user.json");
        std::fs::write(
            &user,
            format!(
                r#"{{"background":{{"kind":"shader","source":"shaders/image.glsl","common":"{}"}}}}"#,
                shared.to_string_lossy()
            ),
        )
        .unwrap();

        assert_eq!(
            shader_user(&shared, std::slice::from_ref(&user)).unwrap(),
            Some(user)
        );
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn adding_never_overwrites_an_existing_file() {
        let directory = temp_dir("add-existing");
        let data = directory.join("data");
        std::fs::create_dir_all(data.join("scenes")).unwrap();
        std::fs::create_dir_all(data.join("shaders/night")).unwrap();
        std::fs::write(data.join("shaders/night/buffer_a.glsl"), "keep me").unwrap();
        let scene = data.join("scenes").join("night.json");
        let before = r#"{"background":{"kind":"shader","source":"shaders/image.glsl"}}"#;
        std::fs::write(&scene, before).unwrap();

        assert!(add_buffer(&scene, &data).is_err());
        assert_eq!(
            std::fs::read_to_string(data.join("shaders/night/buffer_a.glsl")).unwrap(),
            "keep me"
        );
        assert_eq!(std::fs::read_to_string(&scene).unwrap(), before);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn adding_stops_when_every_buffer_is_defined() {
        let directory = temp_dir("add-full");
        let data = directory.join("data");
        std::fs::create_dir_all(data.join("scenes")).unwrap();
        let scene = data.join("scenes").join("full.json");
        std::fs::write(
            &scene,
            r#"{"background":{"kind":"shader","source":"shaders/image.glsl",
                "buffers":{"a":"a.glsl","b":"b.glsl","c":"c.glsl","d":"d.glsl"}}}"#,
        )
        .unwrap();

        assert!(add_buffer(&scene, &data).is_err());
        assert!(!data.join("shaders").exists());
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
    fn a_new_scene_is_a_loadable_default() {
        let directory = temp_dir("create");
        let path = create_scene_in(&directory, " Night Sky.json ").unwrap();

        assert_eq!(path.file_name().unwrap(), "Night Sky.json");
        let scene = Scene::load(&path).unwrap();
        assert_eq!(scene, Scene::default());
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn a_separator_or_an_existing_name_is_refused() {
        let directory = temp_dir("create-refused");
        std::fs::write(directory.join("taken.json"), "{}").unwrap();

        assert!(create_scene_in(&directory, "../escape").is_err());
        assert!(create_scene_in(&directory, "a/b").is_err());
        assert!(create_scene_in(&directory, "  ").is_err());
        assert!(create_scene_in(&directory, "taken").is_err());
        assert_eq!(
            std::fs::read_to_string(directory.join("taken.json")).unwrap(),
            "{}"
        );
        std::fs::remove_dir_all(&directory).unwrap();
    }

    const OVERLAY: &str = r#"{
      "layers": [
        {
          "parallax": 0.35,
          "elements": [
            { "kind": "effect", "color": "muted", "radius": 200.0 },
            { "kind": "text", "font": { "color": "text", "size": 40.0 } }
          ]
        }
      ]
    }"#;

    #[test]
    fn dropdown_edits_touch_only_their_field() {
        let directory = temp_dir("overlay-edit");
        let path = directory.join("scene.json");
        std::fs::write(&path, OVERLAY).unwrap();

        edit_element(&path, 0, 0, &ElementEdit::Color(ColorSpec::Accent)).unwrap();
        edit_element(&path, 0, 0, &ElementEdit::Horizontal(Horizontal::Right)).unwrap();
        edit_element(&path, 0, 0, &ElementEdit::Vertical(Vertical::Bottom)).unwrap();
        edit_element(&path, 0, 1, &ElementEdit::Color(ColorSpec::Muted)).unwrap();

        let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let Element::Effect(effect) = &scene.layers[0].elements[0] else {
            panic!("the first element is an effect");
        };
        assert_eq!(effect.color, ColorSpec::Accent);
        assert_eq!(effect.anchor.h, Horizontal::Right);
        assert_eq!(effect.anchor.v, Vertical::Bottom);
        // A numeric field the picker does not own is untouched.
        assert_eq!(effect.radius, 200.0);

        let Element::Text(text) = &scene.layers[0].elements[1] else {
            panic!("the second element is text");
        };
        assert_eq!(text.font.color, ColorSpec::Muted);
        assert_eq!(text.font.size, 40.0);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn parallax_and_element_removal_are_file_edits() {
        let directory = temp_dir("overlay-layer");
        let path = directory.join("scene.json");
        std::fs::write(&path, OVERLAY).unwrap();

        set_parallax(&path, 0, 1.0).unwrap();
        remove_element(&path, 0, 0).unwrap();

        let scene: Scene = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(scene.layers[0].parallax, 1.0);
        assert_eq!(scene.layers[0].elements.len(), 1);
        assert!(matches!(scene.layers[0].elements[0], Element::Text(_)));
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn editing_the_first_layer_freezes_the_old_background_parallax() {
        let directory = temp_dir("background-migration");
        let path = directory.join("scene.json");
        std::fs::write(&path, r#"{"layers":[{"parallax":0.12}]}"#).unwrap();

        set_parallax(&path, 0, 1.0).unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        let scene: Scene = serde_json::from_str(&text).unwrap();
        assert_eq!(scene.layers[0].parallax, 1.0);
        assert!((scene.background_parallax - 0.12).abs() < 1e-6, "{text}");
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn the_background_parallax_is_a_top_level_edit() {
        let directory = temp_dir("background-parallax");
        let path = directory.join("scene.json");
        std::fs::write(&path, OVERLAY).unwrap();

        set_background_parallax(&path, 0.35).unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        let scene: Scene = serde_json::from_str(&text).unwrap();
        assert!((scene.background_parallax - 0.35).abs() < 1e-6);
        assert!(text.contains("\"background_parallax\": 0.35"), "{text}");
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn a_parallax_edit_keeps_the_short_decimal_form() {
        let directory = temp_dir("parallax-number");
        let path = directory.join("scene.json");
        std::fs::write(&path, OVERLAY).unwrap();

        set_parallax(&path, 0, 0.12).unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"parallax\": 0.12"), "{text}");
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn the_parallax_options_keep_an_unlisted_value() {
        let options = parallax_options(0.42);

        assert!(
            options
                .iter()
                .any(|option| (option.0 - 0.35).abs() < f32::EPSILON)
        );
        assert!(
            options
                .iter()
                .any(|option| (option.0 - 0.42).abs() < f32::EPSILON)
        );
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
