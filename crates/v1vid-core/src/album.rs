//! Album identity and classification aggregation shared by the vocal layer
//! and the album-level organizer.
//!
//! An album is the directory that holds its media files (multi-disc `Disc N`
//! subdirectories collapse into their parent). That directory is also the
//! movement unit, so the album key is the directory path itself; a move
//! changes the key and the journal records both sides.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use crate::api::dto::{VocalClass, VocalEntry, VocalSource};
use crate::model::Track;

/// One current album directory and its indexed members.
pub(crate) struct AlbumGroup<'a> {
    pub key: String,
    pub dir: PathBuf,
    pub tracks: Vec<&'a Track>,
}

fn looks_like_disc_dir(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    let rest = ["disc", "disk", "cd"]
        .into_iter()
        .find_map(|prefix| lower.strip_prefix(prefix));
    let Some(rest) = rest else {
        return false;
    };
    let rest = rest.trim_start_matches([' ', '.', '_', '-']);
    !rest.is_empty() && rest.chars().all(|ch| ch.is_ascii_digit())
}

/// Directory that represents the album for a media file. `Disc 1`/`CD2` style
/// child directories keep their parent so multi-disc albums move as one unit.
pub fn album_dir_for_media(media: &Path) -> PathBuf {
    let parent = media.parent().unwrap_or(media);
    if parent
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(looks_like_disc_dir)
        && let Some(grandparent) = parent.parent()
    {
        return grandparent.to_path_buf();
    }
    parent.to_path_buf()
}

/// String identity of an album directory, matching `AlbumVocalEntry::album_key`.
pub fn album_key(dir: &Path) -> String {
    dir.to_string_lossy().into_owned()
}

/// Groups indexed tracks by album directory, sorted by key for deterministic
/// plans.
pub(crate) fn album_groups(tracks: &[Track]) -> Vec<AlbumGroup<'_>> {
    let mut map: BTreeMap<String, (PathBuf, Vec<&Track>)> = BTreeMap::new();
    for track in tracks {
        let media = if track.is_reference() {
            track.path.as_str()
        } else {
            track.media()
        };
        if media.is_empty() {
            continue;
        }
        let dir = album_dir_for_media(Path::new(media));
        let key = album_key(&dir);
        map.entry(key)
            .or_insert_with(|| (dir, Vec::new()))
            .1
            .push(track);
    }
    map.into_iter()
        .map(|(key, (dir, tracks))| AlbumGroup { key, dir, tracks })
        .collect()
}

fn mix_bytes(hash: &mut u64, bytes: &[u8]) {
    for byte in bytes {
        *hash ^= u64::from(*byte);
        *hash = hash.wrapping_mul(0x100000001b3);
    }
    *hash ^= 0xff;
    *hash = hash.wrapping_mul(0x100000001b3);
}

fn mix_u64(hash: &mut u64, value: u64) {
    mix_bytes(hash, &value.to_le_bytes());
}

/// Fingerprint of membership, file stamps and album metadata. Paths are
/// relative to the album directory, so moving the whole directory keeps the
/// fingerprint unchanged.
pub(crate) fn group_fingerprint(group: &AlbumGroup<'_>) -> String {
    let mut entries: Vec<(&Track, String)> = group
        .tracks
        .iter()
        .map(|track| {
            let relative = Path::new(&track.path)
                .strip_prefix(&group.dir)
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_else(|_| track.path.clone());
            (*track, relative)
        })
        .collect();
    entries.sort_by(|left, right| left.1.cmp(&right.1));

    let mut hash = 0xcbf29ce484222325u64;
    for (track, relative) in entries {
        mix_bytes(&mut hash, relative.as_bytes());
        mix_u64(&mut hash, track.mtime as u64);
        mix_u64(&mut hash, track.size);
        mix_bytes(&mut hash, track.title.as_bytes());
        mix_bytes(&mut hash, track.artist.as_bytes());
        mix_bytes(&mut hash, track.album.as_bytes());
        mix_bytes(
            &mut hash,
            track.album_artist.as_deref().unwrap_or("").as_bytes(),
        );
        mix_u64(&mut hash, u64::from(track.track_no.unwrap_or(0)));
        mix_u64(&mut hash, u64::from(track.disc_no.unwrap_or(0)));
        mix_u64(&mut hash, track.duration_ms);
        mix_bytes(
            &mut hash,
            track.media_path.as_deref().unwrap_or("").as_bytes(),
        );
        mix_u64(&mut hash, track.cue_start_ms.unwrap_or(0));
        mix_u64(&mut hash, track.cue_end_ms.unwrap_or(0));
    }
    format!("{hash:016x}")
}

/// True when any member is a CUE span or shares its media file with another
/// span. Ordinary multi-track albums have distinct media paths.
pub(crate) fn group_is_cue(group: &AlbumGroup<'_>) -> bool {
    if group
        .tracks
        .iter()
        .any(|track| track.media_path.is_some() || track.cue_span().is_some())
    {
        return true;
    }
    let media: std::collections::HashSet<&str> = group
        .tracks
        .iter()
        .filter(|track| !track.is_reference())
        .map(|track| track.media())
        .collect();
    let physical = group
        .tracks
        .iter()
        .filter(|track| !track.is_reference())
        .count();
    media.len() < physical
}

/// Model-side aggregate over current per-track classification rows.
#[derive(Debug, Clone)]
pub(crate) struct AlbumAggregate {
    pub class: VocalClass,
    pub score: Option<f32>,
    pub vocal_count: usize,
    pub instrumental_count: usize,
    pub unknown_count: usize,
    pub needs_review: bool,
}

/// Conservative aggregation: only a complete, uniform album is a high
/// confidence pure class. Unknown/low evidence or disagreement becomes
/// `Unknown` + `needs_review`; CUE albums stay in the manual gate.
pub(crate) fn aggregate_model(
    members: &[&Track],
    vocal_map: &HashMap<&str, &VocalEntry>,
    is_cue: bool,
) -> AlbumAggregate {
    let mut vocal_count = 0usize;
    let mut instrumental_count = 0usize;
    let mut unknown_count = 0usize;
    let mut score_sum = 0f64;
    let mut score_count = 0usize;

    for track in members {
        match vocal_map.get(track.path.as_str()) {
            Some(entry) => {
                match entry.class {
                    VocalClass::Vocal => vocal_count += 1,
                    VocalClass::Instrumental => instrumental_count += 1,
                    VocalClass::Unknown => unknown_count += 1,
                }
                if let Some(score) = entry.score
                    && matches!(entry.class, VocalClass::Vocal | VocalClass::Instrumental)
                {
                    score_sum += f64::from(score);
                    score_count += 1;
                }
            }
            None => unknown_count += 1,
        }
    }

    let uniform_vocal = vocal_count > 0 && instrumental_count == 0 && unknown_count == 0;
    let uniform_instrumental = instrumental_count > 0 && vocal_count == 0 && unknown_count == 0;
    let class = if uniform_vocal {
        VocalClass::Vocal
    } else if uniform_instrumental {
        VocalClass::Instrumental
    } else {
        VocalClass::Unknown
    };
    let score = (score_count > 0).then_some((score_sum / score_count as f64) as f32);
    let needs_review = is_cue || matches!(class, VocalClass::Unknown) || members.is_empty();

    AlbumAggregate {
        class,
        score,
        vocal_count,
        instrumental_count,
        unknown_count,
        needs_review,
    }
}

/// A manual per-track override that contradicts a concrete album manual class
/// forces the album back to review instead of silently splitting the folder.
pub(crate) fn group_manual_conflict(
    members: &[&Track],
    vocal_map: &HashMap<&str, &VocalEntry>,
    album_class: VocalClass,
    album_source: VocalSource,
) -> bool {
    if album_source != VocalSource::Manual || matches!(album_class, VocalClass::Unknown) {
        return false;
    }
    members.iter().any(|track| {
        matches!(
            vocal_map.get(track.path.as_str()),
            Some(entry)
                if entry.source == VocalSource::Manual && entry.class != album_class
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disc_directories_collapse_to_the_album_directory() {
        let path = |parts: &[&str]| {
            let mut path = PathBuf::new();
            for part in parts {
                path.push(part);
            }
            path
        };
        let album = album_dir_for_media(&path(&["music", "Album", "Disc 1", "01.flac"]));
        assert_eq!(album, path(&["music", "Album"]));
        let cd = album_dir_for_media(&path(&["music", "Album", "CD2", "01.flac"]));
        assert_eq!(cd, path(&["music", "Album"]));
        let plain = album_dir_for_media(&path(&["music", "Album", "01.flac"]));
        assert_eq!(plain, path(&["music", "Album"]));
        // A disc-looking artist folder without a parent album stays itself.
        let single = album_dir_for_media(&path(&["music", "CD1", "01.flac"]));
        assert_eq!(single, path(&["music"]));
    }

    #[test]
    fn fingerprint_ignores_the_album_parent_path() {
        let track = |path: &str| Track {
            path: path.into(),
            title: "Song".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            mtime: 10,
            size: 100,
            ..Track::default()
        };
        let path = |parts: &[&str]| {
            let mut path = PathBuf::new();
            for part in parts {
                path.push(part);
            }
            path.to_string_lossy().into_owned()
        };
        let old = track(&path(&["music", "Album", "01.flac"]));
        let old_ref = album_groups(std::slice::from_ref(&old));
        let new = track(&path(&["music", "人声", "Album", "01.flac"]));
        let new_ref = album_groups(std::slice::from_ref(&new));
        assert_eq!(
            group_fingerprint(&old_ref[0]),
            group_fingerprint(&new_ref[0])
        );
        let mut changed = old.clone();
        changed.mtime = 11;
        let changed_ref = album_groups(std::slice::from_ref(&changed));
        assert_ne!(
            group_fingerprint(&old_ref[0]),
            group_fingerprint(&changed_ref[0])
        );
    }
}
