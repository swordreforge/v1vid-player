//! Local cover/context/field change proposals.

use super::*;

pub(super) fn local_cover_candidate(dir: &Path) -> Option<(PathBuf, &'static str)> {
    use std::io::Read;

    for name in [
        "cover.jpg",
        "cover.jpeg",
        "cover.png",
        "folder.jpg",
        "folder.png",
        "front.jpg",
    ] {
        let path = dir.join(name);
        let Ok(mut file) = std::fs::File::open(&path) else {
            continue;
        };
        let Ok(metadata) = file.metadata() else {
            continue;
        };
        if !metadata.is_file() || metadata.len() == 0 {
            continue;
        }
        let mut header = [0u8; 8];
        let Ok(read) = file.read(&mut header) else {
            continue;
        };
        let Some(mime) = image_mime(&header[..read]) else {
            continue;
        };
        return Some((path, mime));
    }
    None
}

pub(super) fn read_local_cover(path: &Path, mime: &str) -> Option<(Vec<u8>, String, String)> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.is_empty() {
        return None;
    }
    Some((bytes, mime.to_string(), path.to_string_lossy().into_owned()))
}

pub(crate) fn image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xFF, 0xD8]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else {
        None
    }
}

pub(super) fn local_changes(
    file: &ProbedFile,
    parsed: &(Option<u32>, Option<u32>, String),
    context_album: &str,
    context_artist: &str,
    year_hint: Option<String>,
    options: &MetadataPlanOptions,
) -> Vec<MetadataFieldChange> {
    let mut changes = Vec::new();
    let overwrite = |field: MetadataField| options.overwrite.contains(&field);
    let mut propose = |field: MetadataField, new: String, force_fill: bool| {
        let value = new.trim();
        if value.is_empty() {
            return;
        }
        let old = file
            .tags
            .field(field)
            .map(str::to_string)
            .filter(|v| !v.trim().is_empty());
        if old.is_some() && !overwrite(field) {
            return;
        }
        if old.as_deref() == Some(value) {
            return;
        }
        if old.is_none() || force_fill || overwrite(field) {
            changes.push(MetadataFieldChange {
                field,
                old: old.clone(),
                old_total: file.tags.field_total(field).map(str::to_string),
                new: value.to_string(),
                overwrite: old.is_some(),
            });
        }
    };
    let stem = Path::new(&file.path)
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("");
    if file.missing(MetadataField::Title) || overwrite(MetadataField::Title) {
        let (_, _, parsed_title) = parse_and_clean(stem);
        let title = if parsed_title.is_empty() {
            clean_title(stem)
        } else {
            parsed_title
        };
        propose(MetadataField::Title, title, true);
    }
    if file.missing(MetadataField::Artist) || overwrite(MetadataField::Artist) {
        propose(MetadataField::Artist, context_artist.to_string(), true);
    }
    if (file.missing(MetadataField::TrackNo) || overwrite(MetadataField::TrackNo))
        && let Some(track) = parsed.1
    {
        propose(MetadataField::TrackNo, track.to_string(), true);
    }
    if (file.missing(MetadataField::DiscNo) || overwrite(MetadataField::DiscNo))
        && let Some(disc) = parsed.0
    {
        propose(MetadataField::DiscNo, disc.to_string(), true);
    }
    if file.missing(MetadataField::Album) || overwrite(MetadataField::Album) {
        propose(MetadataField::Album, context_album.to_string(), true);
    }
    if (file.missing(MetadataField::Year) || overwrite(MetadataField::Year))
        && let Some(year) = year_hint.as_ref()
    {
        propose(MetadataField::Year, year.clone(), true);
    }
    if file.missing(MetadataField::AlbumArtist)
        && !context_artist.trim().is_empty()
        && file
            .tags
            .artist
            .as_deref()
            .map(|artist| sim(artist, context_artist) > 0.6)
            .unwrap_or(true)
    {
        propose(
            MetadataField::AlbumArtist,
            context_artist.to_string(),
            false,
        );
    }
    changes
}

pub(super) fn year_hint(dir: &Path, roots: &[PathBuf]) -> Option<String> {
    let root = root_for(dir, roots);
    let mut current = Some(dir);
    while let Some(path) = current {
        if root.as_ref().is_some_and(|root| path == root.as_path()) {
            break;
        }
        if let Some(name) = path.file_name().and_then(|value| value.to_str()) {
            let trimmed = name.trim_start();
            if trimmed.len() >= 4
                && trimmed.as_bytes()[..4].iter().all(u8::is_ascii_digit)
                && trimmed.as_bytes()[4..].starts_with(b"-")
            {
                return Some(trimmed[..4].to_string());
            }
        }
        current = path.parent();
    }
    None
}

pub(super) fn local_context(probed: &[ProbedFile], roots: &[PathBuf]) -> (String, String) {
    let root = probed
        .first()
        .and_then(|file| root_for(Path::new(&file.path), roots));
    let inputs: Vec<ContextFile<'_>> = probed
        .iter()
        .map(|file| ContextFile {
            path: Path::new(&file.path),
            title: file.tags.title.as_deref(),
            artist: file.tags.artist.as_deref(),
            album: file.tags.album.as_deref(),
            album_artist: file.tags.album_artist.as_deref(),
        })
        .collect();
    album_context(&inputs, root.as_deref())
}
