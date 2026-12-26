//! Stage scene file reads, undo/redo verification and shader switch edits.

use std::path::Path;

use crate::app::types::{StageFileEdit, StageUndo};
use crate::stage::scene_edit::{self, BackgroundKind};

pub(super) fn read_optional(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// Whether every file in the entry is still in the state the edit left it.
/// A shader edit and a scene edit are checked the same way.
pub(super) fn stage_entry_matches(entry: &StageUndo) -> bool {
    entry.edits.iter().all(|edit| {
        read_optional(&edit.path).is_ok_and(|current| current.as_ref() == edit.after.as_ref())
    })
}

fn restore_stage_entry(entry: &StageUndo, redo: bool) -> Result<(), String> {
    // Verify every file before touching any of them, so a conflicting file
    // cannot leave a half-restored edit.
    for edit in &entry.edits {
        let expected = if redo { &edit.before } else { &edit.after };
        let current = read_optional(&edit.path)?;
        if current.as_ref() != expected.as_ref() {
            return Err(if redo {
                "文件在撤销后又被修改，未重做；先按「重新加载」".into()
            } else {
                "文件在编辑后又被修改，未撤销；先按「重新加载」".into()
            });
        }
    }

    for edit in &entry.edits {
        let target = if redo { &edit.after } else { &edit.before };
        match target {
            Some(text) => std::fs::write(&edit.path, text)
                .map_err(|error| format!("{}: {error}", edit.path.display()))?,
            None => match std::fs::remove_file(&edit.path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(format!("{}: {error}", edit.path.display())),
            },
        }
    }
    Ok(())
}

/// Restores the `before` side of an entry.
pub(crate) fn restore_stage_undo(entry: &StageUndo) -> Result<(), String> {
    restore_stage_entry(entry, false)
}

/// Restores the `after` side of an entry.
pub(crate) fn restore_stage_redo(entry: &StageUndo) -> Result<(), String> {
    restore_stage_entry(entry, true)
}

/// Switches a scene to a shader background. `image` is `source` already
/// resolved, because the scene stores a path relative to the data directory
/// and the switch has to create that file.
///
/// The template is reported as an edit even though only the scene changed:
/// `before` is `None` when the file did not exist, so undoing the switch
/// deletes it instead of leaving an orphan pass behind.
pub(super) fn switch_to_shader(
    scene_path: &Path,
    source: &str,
    image: &Path,
) -> Result<Vec<StageFileEdit>, String> {
    let before = read_optional(image).ok().flatten();
    scene_edit::set_background_kind(scene_path, BackgroundKind::Shader, Some(source))?;
    let after = read_optional(image).ok().flatten();
    Ok(vec![StageFileEdit {
        path: image.to_path_buf(),
        before,
        after,
    }])
}
