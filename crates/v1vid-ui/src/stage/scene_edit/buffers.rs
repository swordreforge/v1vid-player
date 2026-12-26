//! Shader buffer and Common workspace files.

use std::path::Path;

use super::*;
use crate::stage::scene::{Background, Scene, ShaderBuffer};

/// Removes buffer `slot` (0 = A) from a scene file. Every channel that sampled
/// it is cleared as well, because validation rejects a channel that points at
/// an undefined buffer.
pub fn remove_buffer(scene_path: &Path, slot: usize) -> Result<(), String> {
    let name = buffer_name(slot)?;
    let builtin = buffer_builtin(slot)?;

    edit_scene(scene_path, |scene| {
        let Background::Shader {
            channels, buffers, ..
        } = &mut scene.background
        else {
            return Err("场景没有 shader 背景".into());
        };
        if buffers.slot_mut(slot).is_none_or(|entry| entry.is_none()) {
            return Err(format!("场景里没有 Buffer {}", name.to_uppercase()));
        }

        clear_channels(channels, builtin);
        for buffer in buffers.iter_mut().into_iter().flatten() {
            if let ShaderBuffer::Pass(pass) = buffer {
                clear_channels(&mut pass.channels, builtin);
            }
        }
        if let Some(entry) = buffers.slot_mut(slot) {
            *entry = None;
        }
        Ok(())
    })
}

/// Adds the first undefined buffer. Writes a minimal pass to
/// `shaders/<scene name>/buffer_<x>.glsl` under `data_dir`, points the slot at
/// it and returns the slot.
pub fn add_buffer(scene_path: &Path, data_dir: &Path) -> Result<(usize, PathBuf), String> {
    let path = Scene::resolve_path(scene_path);
    let mut scene = Scene::load(&path)?;

    let Background::Shader { buffers, .. } = &mut scene.background else {
        return Err("场景没有 shader 背景".into());
    };
    let slot = (0..BUFFER_NAMES.len())
        .find(|&slot| buffers.slot_mut(slot).is_none_or(|entry| entry.is_none()))
        .ok_or_else(|| "四个 Buffer 都已定义".to_string())?;
    let name = BUFFER_NAMES[slot];

    let (file, relative) = create_workspace_file(
        &path,
        data_dir,
        &format!("buffer_{name}.glsl"),
        BUFFER_TEMPLATE,
    )?;
    if let Some(entry) = buffers.slot_mut(slot) {
        *entry = Some(ShaderBuffer::Source(relative));
    }

    if let Err(error) = write_scene(&path, &scene) {
        let _ = std::fs::remove_file(&file);
        return Err(error);
    }
    Ok((slot, file))
}

/// Adds the Common source as `shaders/<scene name>/common.glsl`. A scene has
/// at most one.
pub fn add_common(scene_path: &Path, data_dir: &Path) -> Result<PathBuf, String> {
    let path = Scene::resolve_path(scene_path);
    let mut scene = Scene::load(&path)?;

    let Background::Shader { common, .. } = &mut scene.background else {
        return Err("场景没有 shader 背景".into());
    };
    if common.is_some() {
        return Err("场景已经有 Common".into());
    }

    let (file, relative) = create_workspace_file(&path, data_dir, "common.glsl", COMMON_TEMPLATE)?;
    *common = Some(relative);

    if let Err(error) = write_scene(&path, &scene) {
        let _ = std::fs::remove_file(&file);
        return Err(error);
    }
    Ok(file)
}

/// Removes the Common source from the scene. Its file is the caller's to
/// delete, once nothing else names it.
pub fn remove_common(scene_path: &Path) -> Result<(), String> {
    edit_scene(scene_path, |scene| {
        let Background::Shader { common, .. } = &mut scene.background else {
            return Err("场景没有 shader 背景".into());
        };
        if common.is_none() {
            return Err("场景里没有 Common".into());
        }
        *common = None;
        Ok(())
    })
}

/// The source a new shader background uses when the scene does not name one:
/// `shaders/<scene name>/image.glsl`, relative to the data directory.
pub fn default_shader_source(scene_path: &Path) -> Result<String, String> {
    let scene_name = scene_path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .ok_or_else(|| format!("{}: 场景名无效", scene_path.display()))?;
    Ok(format!("shaders/{scene_name}/image.glsl"))
}
