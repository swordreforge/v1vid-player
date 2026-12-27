//! Reference path validation, keeper resolution and pure repoint decisions.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::error::{Error, Result};

use super::identity::ReferenceIdentity;
use super::manifest::AlbumReferenceEntry;
use super::{ReferenceState, TrackReference};

pub const INVALID_INVALID_PATH: &str = "invalid_manifest_path";
pub const INVALID_VIRTUAL_COLLISION: &str = "virtual_collision";
pub const INVALID_VIRTUAL_UNREADABLE: &str = "virtual_unreadable";
pub const INVALID_KEEPER_MISSING: &str = "keeper_missing";
pub const INVALID_KEEPER_UNREADABLE: &str = "keeper_unreadable";
pub const INVALID_KEEPER_NOT_REGULAR: &str = "keeper_not_regular";
pub const INVALID_KEEPER_OUTSIDE_ROOT: &str = "keeper_outside_root";
pub const INVALID_KEEPER_CHANGED: &str = "keeper_changed";
pub const INVALID_AMBIGUOUS: &str = "keeper_ambiguous";
pub const INVALID_CHAIN: &str = "reference_chain";
pub const INVALID_ALGORITHM_UNAVAILABLE: &str = "identity_unavailable";
pub const INVALID_MANIFEST_UNWRITABLE: &str = "manifest_unwritable";

/// Normalizes `.`/`..` lexically without following links or expanding Windows
/// short/verbatim path aliases, so a stored keeper path keeps the same lexical
/// form as the scanner's `tracks.path` on every platform. Filesystem safety is
/// still verified separately through `fs::canonicalize` below.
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
                if can_pop {
                    result.pop();
                } else if !path.is_absolute() {
                    result.push("..");
                }
            }
            Component::Normal(part) => result.push(part),
        }
    }
    result
}

/// A virtual path lives directly in the album directory, so it must be one
/// relative component using `/` separators only.
pub(crate) fn validate_virtual_path(path: &str) -> Result<()> {
    validate_common_path(path, false)?;
    if path.contains('/') {
        return Err(Error::Other(format!(
            "album reference virtual path must stay in the album directory: {path}"
        )));
    }
    Ok(())
}

/// Keeper paths are relative paths from the album directory; `..` is allowed
/// syntactically so a reference can point to another album, while the final
/// canonical target must still be inside a configured music root.
pub(crate) fn validate_keeper_path_syntax(path: &str) -> Result<()> {
    validate_common_path(path, true)
}

fn validate_common_path(path: &str, allow_parent: bool) -> Result<()> {
    if path.is_empty() {
        return Err(Error::Other("album reference path is empty".into()));
    }
    if path.len() > super::manifest::MAX_STRING_BYTES {
        return Err(Error::Other("album reference path is too long".into()));
    }
    if path.contains('\0') || path.contains('\\') || path.chars().any(char::is_control) {
        return Err(Error::Other(format!(
            "album reference path contains forbidden characters: {path:?}"
        )));
    }
    if path.starts_with('/') {
        return Err(Error::Other(format!(
            "album reference path must be relative: {path}"
        )));
    }
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(Error::Other(format!(
            "album reference path must not use a drive prefix: {path}"
        )));
    }
    for component in path.split('/') {
        if component.is_empty() || component == "." {
            return Err(Error::Other(format!(
                "album reference path contains an empty/current component: {path}"
            )));
        }
        if component == ".." && !allow_parent {
            return Err(Error::Other(format!(
                "album reference path must not escape the album directory: {path}"
            )));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReferenceResolution {
    pub state: ReferenceState,
    pub keeper_path: Option<String>,
    pub invalid_code: Option<String>,
    pub invalid_detail: Option<String>,
}

impl ReferenceResolution {
    fn active(path: PathBuf) -> Self {
        Self {
            state: ReferenceState::Active,
            keeper_path: Some(path.to_string_lossy().into_owned()),
            invalid_code: None,
            invalid_detail: None,
        }
    }

    fn invalid(code: &'static str, detail: impl Into<String>) -> Self {
        Self {
            state: ReferenceState::Invalid,
            keeper_path: None,
            invalid_code: Some(code.into()),
            invalid_detail: Some(detail.into()),
        }
    }

    pub fn is_active(&self) -> bool {
        self.state == ReferenceState::Active
    }

    pub fn track_reference(&self, id: String) -> TrackReference {
        TrackReference {
            id,
            state: self.state,
            keeper_path: self.keeper_path.clone(),
            invalid_code: self.invalid_code.clone(),
            invalid_detail: self.invalid_detail.clone(),
        }
    }
}

/// Validate an entry against the filesystem and configured roots.
///
/// `identity_matches` is injected so this layer stays independent from the
/// slim fingerprint/PCM implementation; R3 provides the real verifier. The
/// function never reads or deletes the keeper content itself.
pub fn resolve_entry(
    manifest_file: &Path,
    entry: &AlbumReferenceEntry,
    roots: &[PathBuf],
    identity_matches: impl FnOnce(&Path, &ReferenceIdentity) -> bool,
) -> ReferenceResolution {
    if entry.identity.validate().is_err() {
        return ReferenceResolution::invalid(
            INVALID_ALGORITHM_UNAVAILABLE,
            "album reference contains an invalid identity",
        );
    }
    if let Err(error) = validate_virtual_path(&entry.path) {
        return ReferenceResolution::invalid(INVALID_INVALID_PATH, error.to_string());
    }
    if let Err(error) = validate_keeper_path_syntax(&entry.keeper) {
        return ReferenceResolution::invalid(INVALID_INVALID_PATH, error.to_string());
    }
    let Some(album_dir) = manifest_file.parent() else {
        return ReferenceResolution::invalid(
            INVALID_VIRTUAL_UNREADABLE,
            "manifest path has no album directory",
        );
    };
    if !album_dir.is_dir() {
        return ReferenceResolution::invalid(
            INVALID_VIRTUAL_UNREADABLE,
            format!("album directory is unavailable: {}", album_dir.display()),
        );
    }
    let virtual_path = album_dir.join(&entry.path);
    match fs::symlink_metadata(&virtual_path) {
        Ok(_) => {
            return ReferenceResolution::invalid(
                INVALID_VIRTUAL_COLLISION,
                format!(
                    "a real file already occupies the virtual reference path: {}",
                    virtual_path.display()
                ),
            );
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return ReferenceResolution::invalid(
                INVALID_VIRTUAL_UNREADABLE,
                format!(
                    "cannot inspect virtual reference path {}: {error}",
                    virtual_path.display()
                ),
            );
        }
    }

    let candidate = album_dir.join(&entry.keeper);
    let metadata = match fs::symlink_metadata(&candidate) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return ReferenceResolution::invalid(
                INVALID_KEEPER_MISSING,
                format!("reference keeper is missing: {}", candidate.display()),
            );
        }
        Err(error) => {
            return ReferenceResolution::invalid(
                INVALID_KEEPER_UNREADABLE,
                format!(
                    "cannot inspect reference keeper {}: {error}",
                    candidate.display()
                ),
            );
        }
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return ReferenceResolution::invalid(
            INVALID_KEEPER_NOT_REGULAR,
            format!(
                "reference keeper is not a regular file: {}",
                candidate.display()
            ),
        );
    }
    let canonical = match fs::canonicalize(&candidate) {
        Ok(path) => path,
        Err(error) => {
            return ReferenceResolution::invalid(
                INVALID_KEEPER_UNREADABLE,
                format!(
                    "cannot canonicalize reference keeper {}: {error}",
                    candidate.display()
                ),
            );
        }
    };
    let canonical_roots: Vec<PathBuf> = roots
        .iter()
        .filter_map(|root| fs::canonicalize(root).ok())
        .collect();
    if canonical_roots.is_empty()
        || !canonical_roots
            .iter()
            .any(|root| canonical.starts_with(root) && canonical != *root)
    {
        return ReferenceResolution::invalid(
            INVALID_KEEPER_OUTSIDE_ROOT,
            format!(
                "reference keeper is outside configured music roots: {}",
                canonical.display()
            ),
        );
    }
    if !identity_matches(&canonical, &entry.identity) {
        return ReferenceResolution::invalid(
            INVALID_KEEPER_CHANGED,
            format!(
                "reference keeper content no longer matches the recorded audio identity: {}",
                canonical.display()
            ),
        );
    }
    ReferenceResolution::active(normalize_lexical(&candidate))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepointChoice {
    Unique(String),
    Missing,
    Ambiguous,
}

/// Chooses a repoint target only when exactly one distinct candidate matches.
pub fn choose_unique_candidate<I>(candidates: I) -> RepointChoice
where
    I: IntoIterator<Item = String>,
{
    let unique: BTreeSet<String> = candidates.into_iter().collect();
    let mut iter = unique.into_iter();
    match (iter.next(), iter.next()) {
        (Some(path), None) => RepointChoice::Unique(path),
        (None, _) => RepointChoice::Missing,
        (Some(_), Some(_)) => RepointChoice::Ambiguous,
    }
}
