//! Album grouping and cover-wall ordering.
//!
//! These are presentation concerns: the library itself is a flat track list,
//! and the wall/album views derive their groups here.

use v1vid_core::model::Track;

pub(crate) struct AlbumGroup {
    pub(crate) key: String,
    pub(crate) album: String,
    pub(crate) artist: String,
    pub(crate) indices: Vec<usize>,
    /// Lowercase album name, so sorting and filtering never allocate per
    /// comparison. Computed once when the library changes.
    pub(crate) album_lower: String,
    /// Lowercase artist, paired with `album_lower` so search never allocates
    /// per comparison.
    pub(crate) artist_lower: String,
}

pub(crate) fn album_groups(tracks: &[Track]) -> Vec<AlbumGroup> {
    let mut groups: Vec<AlbumGroup> = Vec::new();
    let mut positions: std::collections::HashMap<String, usize> = std::collections::HashMap::new();

    for (index, track) in tracks.iter().enumerate() {
        let album = if track.album.trim().is_empty() {
            "未知专辑".to_string()
        } else {
            track.album.clone()
        };

        let key = album.clone();

        if let Some(position) = positions.get(&key) {
            groups[*position].indices.push(index);
            continue;
        }

        positions.insert(key.clone(), groups.len());
        let album_lower = album.to_lowercase();
        groups.push(AlbumGroup {
            key,
            album,
            artist: String::new(),
            indices: vec![index],
            album_lower,
            artist_lower: String::new(),
        });
    }

    for group in &mut groups {
        let mut artists: Vec<String> = group
            .indices
            .iter()
            .filter_map(|index| tracks.get(*index))
            .map(track_artist)
            .filter(|artist| !artist.trim().is_empty())
            .collect();

        artists.sort();
        artists.dedup();

        group.artist = match artists.len() {
            0 => String::new(),
            1 => artists.remove(0),
            _ => "群星".to_string(),
        };
        group.artist_lower = group.artist.to_lowercase();
    }

    // 保留“未知专辑”在末尾，其余按专辑名排序
    groups.sort_by(|left, right| {
        let left_unknown = left.album == "未知专辑";
        let right_unknown = right.album == "未知专辑";
        left_unknown
            .cmp(&right_unknown)
            .then_with(|| left.album_lower.cmp(&right.album_lower))
    });

    groups
}

pub(crate) fn track_artist(track: &Track) -> String {
    track
        .album_artist
        .clone()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| track.artist.clone())
}

/// Albums in wall order: biggest first so large tiles anchor the top.
pub(crate) fn wall_groups(tracks: &[Track]) -> Vec<AlbumGroup> {
    let mut groups = album_groups(tracks);
    groups.sort_by(|left, right| {
        right
            .indices
            .len()
            .cmp(&left.indices.len())
            .then_with(|| left.album_lower.cmp(&right.album_lower))
    });
    groups
}

/// Wraps a pan offset into `0..period`.
pub(crate) fn wrap(value: f32, period: f32) -> f32 {
    let wrapped = value % period;
    if wrapped < 0.0 {
        wrapped + period
    } else {
        wrapped
    }
}
