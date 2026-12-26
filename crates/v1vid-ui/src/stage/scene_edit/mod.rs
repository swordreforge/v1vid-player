//! Scene edits on disk.
//!
//! Every edit loads the typed `Scene`, changes it and writes the whole file.
//! The picker and the file therefore cannot disagree about a key name, and a
//! scene that fails to load is never rewritten. `Scene::load` sanitizes on the
//! way in and `write_scene` sanitizes again, so a written file is always one
//! the stage can load.

use std::path::{Path, PathBuf};

use crate::stage::scene::{Anchor, ChannelBuiltin, Element, Scene, ShaderChannel};

const BUFFER_NAMES: [&str; 4] = ["a", "b", "c", "d"];

/// The source a new buffer starts with: a flat colour that compiles on its own.
const BUFFER_TEMPLATE: &str =
    "void mainImage(out vec4 fragColor, in vec2 fragCoord) {\n    fragColor = vec4(0.0);\n}\n";

/// Shown in a new Common file: helpers go here, `mainImage` belongs in the passes.
const COMMON_TEMPLATE: &str =
    "// Shared helpers for every pass. mainImage belongs in the passes.\n";

/// The image pass of a new shader background. It draws a gradient that moves
/// with time, so a fresh scene visibly shows a shader rather than a flat fill.
const IMAGE_TEMPLATE: &str = "void mainImage(out vec4 fragColor, in vec2 fragCoord) {\n    vec2 uv = fragCoord / iResolution.xy;\n    fragColor = vec4(uv, 0.5 + 0.5 * sin(iTime), 1.0);\n}\n";

/// Loads, edits and writes a scene. A failing closure leaves the file alone.
fn edit_scene<T>(
    scene_path: &Path,
    edit: impl FnOnce(&mut Scene) -> Result<T, String>,
) -> Result<T, String> {
    let path = Scene::resolve_path(scene_path);
    let mut scene = Scene::load(&path)?;
    let result = edit(&mut scene)?;
    write_scene(&path, &scene)?;
    Ok(result)
}

/// Sanitizes and validates before serializing, so an editor bug cannot leave a
/// file the stage would refuse to load.
fn write_scene(path: &Path, scene: &Scene) -> Result<(), String> {
    let scene = scene.clone().sanitized();
    scene
        .validate()
        .map_err(|error| format!("{}: {error}", path.display()))?;
    let mut text =
        serde_json::to_string_pretty(&scene).map_err(|error| format!("序列化场景失败：{error}"))?;
    text.push('\n');
    std::fs::write(path, text).map_err(|error| format!("{}: {error}", path.display()))
}

fn buffer_name(slot: usize) -> Result<&'static str, String> {
    BUFFER_NAMES
        .get(slot)
        .copied()
        .ok_or_else(|| "Buffer 编号无效".to_string())
}

fn buffer_builtin(slot: usize) -> Result<ChannelBuiltin, String> {
    Ok(match slot {
        0 => ChannelBuiltin::BufferA,
        1 => ChannelBuiltin::BufferB,
        2 => ChannelBuiltin::BufferC,
        3 => ChannelBuiltin::BufferD,
        _ => return Err("Buffer 编号无效".into()),
    })
}

fn clear_channels(channels: &mut [ShaderChannel], builtin: ChannelBuiltin) {
    for channel in channels {
        if channel.builtin == Some(builtin) {
            channel.builtin = None;
        }
    }
}

fn anchor_mut(element: &mut Element) -> &mut Anchor {
    match element {
        Element::Text(text) => &mut text.anchor,
        Element::Tokens(tokens) => &mut tokens.anchor,
        Element::Image(image) => &mut image.anchor,
        Element::Effect(effect) => &mut effect.anchor,
    }
}

/// Writes `template` to `path` when nothing is there yet. An existing file is
/// left alone: switching back to a shader background must not reset the work
/// that was saved in it.
fn ensure_shader_file(path: &Path, template: &str) -> Result<(), String> {
    if path.exists() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    std::fs::write(path, template).map_err(|error| format!("{}: {error}", path.display()))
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

mod background;
mod buffers;
mod elements;
mod files;
mod options;

pub use background::*;
pub use buffers::*;
pub use elements::*;
pub use files::{create_scene, scene_files, shader_user};
pub use options::*;

#[cfg(test)]
use files::{create_scene_in, scene_files_in};

#[cfg(test)]
mod tests;
