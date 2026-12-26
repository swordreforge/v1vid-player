//! Organizer category names and path naming rules.

use super::*;

pub(super) fn class_category(class: Option<VocalClass>) -> &'static str {
    match class {
        Some(VocalClass::Vocal) => CATEGORY_VOCAL,
        Some(VocalClass::Instrumental) => CATEGORY_INSTRUMENTAL,
        _ => CATEGORY_UNKNOWN,
    }
}

pub(super) fn class_label(class: Option<VocalClass>) -> &'static str {
    match class {
        Some(VocalClass::Vocal) => "人声",
        Some(VocalClass::Instrumental) => "纯音乐",
        _ => "未判定",
    }
}

pub(super) const INSTRUMENTAL_SUFFIX: &str = "(Instrumental)";

/// Album names already indicating an instrumental release keep their name
/// instead of accumulating suffixes.
pub(super) fn name_marks_instrumental(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.contains("instrumental")
        || lower.contains("伴奏")
        || lower.contains("纯音乐")
        || lower.contains("off vocal")
}

pub(super) fn instrumental_name(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return INSTRUMENTAL_SUFFIX.to_string();
    }
    if name_marks_instrumental(trimmed) {
        trimmed.to_string()
    } else {
        format!("{trimmed} {INSTRUMENTAL_SUFFIX}")
    }
}

pub(super) fn instrumental_relative(relative: &Path) -> PathBuf {
    let name = relative
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    let renamed = instrumental_name(name);
    match relative.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(renamed),
        _ => PathBuf::from(renamed),
    }
}

pub(super) fn vocal_relative(relative: &Path) -> PathBuf {
    let Some(name) = relative.file_name().and_then(|value| value.to_str()) else {
        return relative.to_path_buf();
    };
    let trimmed = name.trim_end();
    let lower = trimmed.to_ascii_lowercase();
    if !lower.ends_with("(instrumental)") || trimmed.len() <= INSTRUMENTAL_SUFFIX.len() {
        return relative.to_path_buf();
    }
    let stripped = trimmed[..trimmed.len() - INSTRUMENTAL_SUFFIX.len()].trim_end();
    if stripped.is_empty() {
        return relative.to_path_buf();
    }
    match relative.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(stripped),
        _ => PathBuf::from(stripped),
    }
}

pub(super) fn instrumental_album_title(album: &str, album_dir: &Path) -> String {
    let trimmed = album.trim();
    let base = if trimmed.is_empty() {
        album_dir
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
    } else {
        trimmed
    };
    instrumental_name(base)
}

pub(super) fn strip_category_prefix(relative: &Path) -> PathBuf {
    let mut components = relative.components();
    if let Some(first) = components.next()
        && let Some(name) = first.as_os_str().to_str()
        && matches!(
            name,
            CATEGORY_VOCAL | CATEGORY_INSTRUMENTAL | CATEGORY_UNKNOWN
        )
    {
        return components.as_path().to_path_buf();
    }
    relative.to_path_buf()
}
