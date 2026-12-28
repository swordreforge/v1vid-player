//! Read-only resolution of a `Track` into a strict physical input source.

use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::model::Track;

use super::error::{AudioTestError, ErrorCode, Result};
use super::identity::{OpenFile, is_symlink_or_reparse};
use super::strict::{DEFAULT_CHUNK_FRAMES, FlacSpanMode, StrictReader};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceProvenance {
    Physical,
    AlbumReference {
        id: String,
        virtual_path: String,
        keeper_path: String,
    },
}

#[derive(Debug)]
pub struct ResolvedSource {
    pub track_path: String,
    pub media_path: PathBuf,
    pub provenance: SourceProvenance,
    pub span_ms: Option<(u64, u64)>,
    pub file: OpenFile,
}

impl ResolvedSource {
    pub fn open_strict(self) -> Result<StrictReader> {
        self.open_strict_with_chunk_frames(DEFAULT_CHUNK_FRAMES)
    }

    pub fn open_strict_with_chunk_frames(self, chunk_frames: usize) -> Result<StrictReader> {
        self.open_strict_with_chunk_frames_and_flac_span_mode(chunk_frames, FlacSpanMode::FullFile)
    }

    /// Opens the resolved source with a bounded chunk size and explicit FLAC
    /// span verification policy.
    pub fn open_strict_with_chunk_frames_and_flac_span_mode(
        self,
        chunk_frames: usize,
        flac_span_mode: FlacSpanMode,
    ) -> Result<StrictReader> {
        let span_ms = self.span_ms;
        StrictReader::open_file_with_flac_span_mode(
            self.file,
            span_ms,
            chunk_frames,
            flac_span_mode,
        )
    }
}

pub fn resolve_track(track: &Track, roots: &[PathBuf]) -> Result<ResolvedSource> {
    if let Some(error) = track.invalid_reference_error() {
        return Err(AudioTestError::new(ErrorCode::ReferenceInvalid, error));
    }
    if roots.is_empty() {
        return Err(AudioTestError::new(
            ErrorCode::OutsideRoot,
            "no music roots configured",
        ));
    }
    if track.media().is_empty() {
        return Err(AudioTestError::new(
            ErrorCode::InvalidPath,
            "track has an empty media path",
        ));
    }
    let media_path = PathBuf::from(track.media());
    if !media_path.is_absolute() {
        return Err(AudioTestError::new(
            ErrorCode::InvalidPath,
            format!("track media path is not absolute: {}", media_path.display()),
        ));
    }
    let provenance = if let Some(reference) = &track.reference {
        if reference.state != crate::references::ReferenceState::Active {
            return Err(AudioTestError::new(
                ErrorCode::ReferenceInvalid,
                format!("reference is not active: {}", track.path),
            ));
        }
        SourceProvenance::AlbumReference {
            id: reference.id.clone(),
            virtual_path: track.path.clone(),
            keeper_path: track.media().to_string(),
        }
    } else {
        SourceProvenance::Physical
    };

    let span_ms = match (track.cue_start_ms, track.cue_end_ms) {
        (None, None) => None,
        (Some(start), Some(end)) if end > start => Some((start, end)),
        (Some(start), Some(end)) => {
            return Err(AudioTestError::new(
                ErrorCode::CueSpanInvalid,
                format!("invalid CUE span [{start}, {end})"),
            ));
        }
        _ => {
            return Err(AudioTestError::new(
                ErrorCode::CueSpanInvalid,
                "CUE span has only one endpoint",
            ));
        }
    };

    validate_media_path(&media_path, roots)?;
    let file = OpenFile::open_read_only(&media_path)?;
    // The path must still resolve to the same file that was opened.
    file.verify_path_unchanged()?;
    Ok(ResolvedSource {
        track_path: track.path.clone(),
        media_path: media_path.clone(),
        provenance,
        span_ms,
        file,
    })
}

fn validate_media_path(path: &Path, roots: &[PathBuf]) -> Result<()> {
    let normalized = normalize_lexical(path);
    let initial_metadata = fs::symlink_metadata(&normalized)?;
    if is_symlink_or_reparse(&initial_metadata) {
        return Err(AudioTestError::new(
            ErrorCode::SymlinkOrReparse,
            format!("path is a symlink/reparse point: {}", path.display()),
        ));
    }
    if !initial_metadata.is_file() {
        return Err(AudioTestError::new(
            ErrorCode::NotRegularFile,
            format!("path is not a regular file: {}", path.display()),
        ));
    }
    let canonical_file = fs::canonicalize(&normalized)?;

    let mut matched_root = None;
    for root in roots {
        let Ok(canonical_root) = fs::canonicalize(root) else {
            continue;
        };
        if canonical_file.starts_with(&canonical_root) && canonical_file != canonical_root {
            matched_root = Some((root, canonical_root));
            break;
        }
    }
    let Some((root, canonical_root)) = matched_root else {
        return Err(AudioTestError::new(
            ErrorCode::OutsideRoot,
            format!("path is outside configured music roots: {}", path.display()),
        ));
    };

    let normalized_root = normalize_lexical(root);
    let (walk_root, walk_path) = if normalized.strip_prefix(&normalized_root).is_ok() {
        (normalized_root, normalized)
    } else if let Ok(relative) = canonical_file.strip_prefix(&canonical_root) {
        let walk_path = canonical_root.join(relative);
        (canonical_root, walk_path)
    } else {
        return Err(AudioTestError::new(
            ErrorCode::OutsideRoot,
            format!(
                "path relation to root is not representable: {}",
                path.display()
            ),
        ));
    };
    let relative = walk_path.strip_prefix(&walk_root).map_err(|_| {
        AudioTestError::new(
            ErrorCode::OutsideRoot,
            format!(
                "path relation to root is not representable: {}",
                path.display()
            ),
        )
    })?;
    if relative.as_os_str().is_empty() {
        return Err(AudioTestError::new(
            ErrorCode::InvalidPath,
            format!("path is the root directory itself: {}", path.display()),
        ));
    }
    let mut current = walk_root;
    let components: Vec<_> = relative.components().collect();
    for (index, component) in components.iter().enumerate() {
        let Component::Normal(part) = component else {
            return Err(AudioTestError::new(
                ErrorCode::InvalidPath,
                format!("path contains a non-normal component: {}", path.display()),
            ));
        };
        current.push(part);
        let metadata = fs::symlink_metadata(&current)?;
        if is_symlink_or_reparse(&metadata) {
            return Err(AudioTestError::new(
                ErrorCode::SymlinkOrReparse,
                format!(
                    "path contains a symlink/reparse component: {}",
                    current.display()
                ),
            ));
        }
        let is_last = index + 1 == components.len();
        if is_last {
            if !metadata.is_file() {
                return Err(AudioTestError::new(
                    ErrorCode::NotRegularFile,
                    format!("path is not a regular file: {}", current.display()),
                ));
            }
        } else if !metadata.is_dir() {
            return Err(AudioTestError::new(
                ErrorCode::NotRegularFile,
                format!("path component is not a directory: {}", current.display()),
            ));
        }
    }
    Ok(())
}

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
