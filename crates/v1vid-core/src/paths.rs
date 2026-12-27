use std::path::PathBuf;

use crate::error::Result;

pub const APP: &str = "v1vid";

pub fn data_dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(APP)
}

pub fn cache_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(APP)
}

/// Adjacent tools keep their generated files under the XDG directories, so
/// their palettes can be read without guessing a home-directory layout.
pub fn xdg_config_home() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(dirs::config_dir)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn xdg_cache_home() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(dirs::cache_dir)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(APP)
}

pub fn db_path() -> PathBuf {
    data_dir().join("library.db")
}

pub fn config_path() -> PathBuf {
    data_dir().join("config.json")
}

pub fn ui_path() -> PathBuf {
    data_dir().join("ui.json")
}

pub fn state_path() -> PathBuf {
    data_dir().join("state.json")
}

pub fn socket_path() -> PathBuf {
    runtime_dir().join("control.sock")
}

pub fn lyrics_cache_dir() -> PathBuf {
    cache_dir().join("lyrics")
}

pub fn cover_cache_dir() -> PathBuf {
    cache_dir().join("covers")
}

/// Persistent move journals and rollback metadata for `library.organize.*`.
pub fn organize_journal_dir() -> PathBuf {
    data_dir().join("organize")
}

/// Persistent tag-write journals and rollback metadata for `library.metadata.*`.
pub fn metadata_journal_dir() -> PathBuf {
    data_dir().join("metadata")
}

/// Cached provider responses and cover bytes for metadata completion.
pub fn metadata_cache_dir() -> PathBuf {
    cache_dir().join("metadata")
}

/// Local audio-fingerprint cache (advisory acceleration only; never identity).
pub fn slim_cache_dir() -> PathBuf {
    cache_dir().join("slim").join("fingerprints")
}

/// Slimming operation journals and rollback state.
pub fn slim_journal_dir() -> PathBuf {
    data_dir().join("slim")
}

/// Quarantined duplicate files (outside configured music roots).
pub fn slim_quarantine_dir() -> PathBuf {
    data_dir().join("quarantine").join("slimming")
}

pub fn ensure_dirs() -> Result<()> {
    for dir in [
        data_dir(),
        cache_dir(),
        runtime_dir(),
        lyrics_cache_dir(),
        cover_cache_dir(),
        data_dir().join("themes"),
        organize_journal_dir(),
        metadata_journal_dir(),
        metadata_cache_dir(),
        slim_cache_dir(),
        slim_journal_dir(),
        slim_quarantine_dir(),
    ] {
        std::fs::create_dir_all(&dir)?;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(runtime_dir(), std::fs::Permissions::from_mode(0o700));
    }

    Ok(())
}
