//! Pure path-remapping helpers for cascading album-reference updates.
//!
//! The real slim/organize planners supply exact old->new path mappings; these
//! helpers turn those mappings into rewritten manifest fields relative to the
//! manifest's (possibly moved) album directory. They do not touch the DB or
//! filesystem.

// R2/R3 wire these pure cascade helpers into slim/organize planners; until
// then the unit tests exercise the staged API.
#![allow(dead_code)]

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

use crate::error::{Error, Result};

use super::manifest::AlbumReferenceManifest;
use super::resolve::{validate_keeper_path_syntax, validate_virtual_path};

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => result.push(prefix.as_os_str()),
            Component::RootDir => result.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                let can_pop = result
                    .file_name()
                    .is_some_and(|name| name != std::ffi::OsStr::new(".."));
                if !can_pop {
                    if !path.is_absolute() {
                        result.push("..");
                    }
                } else {
                    result.pop();
                }
            }
            Component::Normal(part) => result.push(part),
        }
    }
    result
}

fn normalized_map(moves: &HashMap<PathBuf, PathBuf>) -> HashMap<PathBuf, PathBuf> {
    moves
        .iter()
        .map(|(old, new)| (normalize_lexical(old), normalize_lexical(new)))
        .collect()
}

fn components_for_diff(path: &Path) -> Vec<OsString> {
    normalize_lexical(path)
        .components()
        .map(|component| component.as_os_str().to_os_string())
        .collect()
}

/// Computes a `/`-separated relative path from `from_dir` to `target`.
pub(crate) fn relative_path(from_dir: &Path, target: &Path) -> Result<String> {
    let from = components_for_diff(from_dir);
    let to = components_for_diff(target);
    let common = from
        .iter()
        .zip(&to)
        .take_while(|(left, right)| left == right)
        .count();
    if common == 0 {
        return Err(Error::Other(format!(
            "cannot express reference path across unrelated roots: {} -> {}",
            from_dir.display(),
            target.display()
        )));
    }
    let mut parts: Vec<String> = Vec::new();
    for component in &from[common..] {
        // Remaining components of the source directory must be normal
        // directory names; root/prefix differences were caught above.
        let text = component
            .to_str()
            .ok_or_else(|| Error::Other("non-UTF-8 reference path component".into()))?;
        if text == ".." {
            return Err(Error::Other(format!(
                "invalid reference source directory: {}",
                from_dir.display()
            )));
        }
        parts.push("..".into());
    }
    for component in &to[common..] {
        let text = component
            .to_str()
            .ok_or_else(|| Error::Other("non-UTF-8 reference path component".into()))?;
        if matches!(text, "." | "..") || text.is_empty() {
            return Err(Error::Other(format!(
                "invalid reference target path: {}",
                target.display()
            )));
        }
        parts.push(text.to_owned());
    }
    if parts.is_empty() {
        return Err(Error::Other(format!(
            "reference path resolves to its own album directory: {}",
            target.display()
        )));
    }
    Ok(parts.join("/"))
}

/// Rewrites keeper relative paths after files/directories are moved.
/// `manifest_file` stays at its current location.
pub(crate) fn rewrite_keeper_moves(
    manifest_file: &Path,
    manifest: &mut AlbumReferenceManifest,
    moves: &HashMap<PathBuf, PathBuf>,
) -> Result<usize> {
    let album_dir = manifest_file.parent().unwrap_or_else(|| Path::new("."));
    let moves = normalized_map(moves);
    let mut changed = 0usize;
    for entry in &mut manifest.entries {
        let old_abs = normalize_lexical(&album_dir.join(&entry.keeper));
        let Some(new_abs) = moves.get(&old_abs) else {
            continue;
        };
        let relative = relative_path(album_dir, new_abs)?;
        validate_keeper_path_syntax(&relative)?;
        if relative != entry.keeper {
            entry.keeper = relative;
            changed += 1;
        }
    }
    Ok(changed)
}

/// Rewrites keeper relative paths when the manifest itself moves to a new
/// album directory; keeper paths may also be remapped by the same operation.
pub(crate) fn rewrite_manifest_move(
    old_manifest_file: &Path,
    new_manifest_file: &Path,
    manifest: &mut AlbumReferenceManifest,
    moves: &HashMap<PathBuf, PathBuf>,
) -> Result<usize> {
    let old_dir = old_manifest_file.parent().unwrap_or_else(|| Path::new("."));
    let new_dir = new_manifest_file.parent().unwrap_or_else(|| Path::new("."));
    let moves = normalized_map(moves);
    let mut changed = 0usize;
    for entry in &mut manifest.entries {
        let old_abs = normalize_lexical(&old_dir.join(&entry.keeper));
        let new_abs = moves.get(&old_abs).cloned().unwrap_or(old_abs);
        let relative = relative_path(new_dir, &new_abs)?;
        validate_keeper_path_syntax(&relative)?;
        if relative != entry.keeper {
            entry.keeper = relative;
            changed += 1;
        }
    }
    Ok(changed)
}

/// Rewrites virtual paths when an album directory/file is relocated/renamed.
pub(crate) fn rewrite_virtual_paths(
    manifest: &mut AlbumReferenceManifest,
    mapping: &HashMap<String, String>,
) -> Result<usize> {
    let mut changed = 0usize;
    for entry in &mut manifest.entries {
        if let Some(new_path) = mapping.get(&entry.path) {
            validate_virtual_path(new_path)?;
            if *new_path != entry.path {
                entry.path = new_path.clone();
                changed += 1;
            }
        }
    }
    Ok(changed)
}
