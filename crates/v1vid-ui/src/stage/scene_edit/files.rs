//! Scene discovery, creation and shader ownership checks.

use std::path::{Path, PathBuf};

use super::*;
use crate::stage::scene::{Background, Scene};

/// The first scene file in `scenes` that still uses `shader`, if any.
///
/// A scene that cannot be read might use the shader too, so that is an error
/// rather than a clear: the caller keeps the file.
pub fn shader_user(shader: &Path, scenes: &[PathBuf]) -> Result<Option<PathBuf>, String> {
    let shader = Scene::resolve_path(shader);
    for scene in scenes {
        let loaded = Scene::load(scene)?;
        let uses = shader_sources(&loaded)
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
pub(super) fn create_scene_in(directory: &Path, name: &str) -> Result<PathBuf, String> {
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
    write_scene(&path, &Scene::default())?;
    Ok(path)
}

/// Scene files under the data directory, sorted by name so the picker does
/// not reshuffle between opens.
pub fn scene_files() -> Vec<PathBuf> {
    scene_files_in(&v1vid_core::paths::data_dir().join("scenes"))
}

pub(super) fn scene_files_in(directory: &Path) -> Vec<PathBuf> {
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

/// Every shader file a scene names: the image, Common, and each buffer.
pub(super) fn shader_sources(scene: &Scene) -> Vec<String> {
    let Background::Shader {
        source,
        common,
        buffers,
        ..
    } = &scene.background
    else {
        return Vec::new();
    };

    let mut sources = vec![source.clone()];
    sources.extend(common.iter().cloned());
    sources.extend(
        buffers
            .iter()
            .into_iter()
            .flatten()
            .map(|buffer| buffer.source().to_owned()),
    );
    sources
}
