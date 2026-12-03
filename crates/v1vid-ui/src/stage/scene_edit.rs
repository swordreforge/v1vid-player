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
    use crate::stage::scene::{Background, ChannelBuiltin};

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
