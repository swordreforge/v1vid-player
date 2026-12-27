//! Album grouping and cover-wall ordering.
//!
//! These are presentation concerns: the library itself is a flat track list,
//! and the wall/album views derive their groups here.

use std::collections::HashMap;

use v1vid_core::api::{LibraryRow, LibrarySnapshot, VocalClass};
use v1vid_core::variant::SongKey;

/// Which field the wall groups and emphasises.
///
/// Tiles stay one-per-album in every mode. The facet only changes the tile's
/// two labels and the order (an artist's albums sit next to each other); it
/// never merges albums or changes what a tile opens, so the drill down, the
/// thumbnails and the album keys stay album-based.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum WallFacet {
    #[default]
    Album,
    Artist,
}

impl WallFacet {
    pub(crate) fn key(self) -> &'static str {
        match self {
            WallFacet::Album => "album",
            WallFacet::Artist => "artist",
        }
    }

    pub(crate) fn from_key(key: &str) -> Option<Self> {
        match key {
            "album" => Some(WallFacet::Album),
            "artist" => Some(WallFacet::Artist),
            _ => None,
        }
    }

    pub(crate) fn next(self) -> Self {
        match self {
            WallFacet::Album => WallFacet::Artist,
            WallFacet::Artist => WallFacet::Album,
        }
    }
}

/// Session-only filter over the cover wall and album detail page.
///
/// `Unclassified` includes model `unknown` rows, manual `unknown` rows and
/// tracks with no vocal row at all. Never persisted in `ui.json`: reopening
/// the window should not silently hide part of the library.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum VocalFilter {
    #[default]
    All,
    Vocal,
    Instrumental,
    Unclassified,
}

impl VocalFilter {
    pub(crate) fn next(self) -> Self {
        match self {
            Self::All => Self::Vocal,
            Self::Vocal => Self::Instrumental,
            Self::Instrumental => Self::Unclassified,
            Self::Unclassified => Self::All,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Vocal => "人声",
            Self::Instrumental => "纯音乐",
            Self::Unclassified => "未判定",
        }
    }

    pub(crate) fn matches(self, class: Option<VocalClass>) -> bool {
        match self {
            Self::All => true,
            Self::Vocal => class == Some(VocalClass::Vocal),
            Self::Instrumental => class == Some(VocalClass::Instrumental),
            Self::Unclassified => matches!(class, None | Some(VocalClass::Unknown)),
        }
    }
}

/// Optional treatment for the wall tiles that the pointer is not on.
///
/// `Off` keeps the phase 1 dim only; `Tint` adds a translucent layer of the
/// cover's own accent; `Duotone` swaps the thumbnail for a pre-generated ramp
/// from the accent to white or black.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WallEffect {
    #[default]
    Off,
    Tint,
    Duotone,
}

impl WallEffect {
    pub(crate) fn key(self) -> &'static str {
        match self {
            WallEffect::Off => "off",
            WallEffect::Tint => "tint",
            WallEffect::Duotone => "duotone",
        }
    }

    pub(crate) fn from_key(key: &str) -> Option<Self> {
        match key {
            "off" => Some(WallEffect::Off),
            "tint" => Some(WallEffect::Tint),
            "duotone" => Some(WallEffect::Duotone),
            _ => None,
        }
    }
}

/// One logical song inside an album: quality variants of the same metadata
/// point at the same normalized key, while `indices` stays in disc/track order.
#[derive(Debug, Clone)]
pub(crate) struct AlbumSongGroup {
    pub(crate) key: SongKey,
    pub(crate) indices: Vec<usize>,
    /// Preformatted 1-based row number for the album page.
    pub(crate) number_label: String,
}

#[derive(Debug, Clone)]
pub(crate) struct AlbumGroup {
    pub(crate) key: String,
    pub(crate) album: String,
    pub(crate) artist: String,
    pub(crate) indices: Vec<usize>,
    /// Logical songs grouped once with the library. Album rendering iterates
    /// this instead of rebuilding metadata keys and hash maps on every frame.
    pub(crate) songs: Vec<AlbumSongGroup>,
    /// Lowercase album name, so sorting and filtering never allocate per
    /// comparison. Computed once when the library changes.
    pub(crate) album_lower: String,
    /// Lowercase artist, paired with `album_lower` so search never allocates
    /// per comparison.
    pub(crate) artist_lower: String,
}

impl AlbumGroup {
    /// Big label on the tile: the facet being browsed.
    pub(crate) fn title(&self, facet: WallFacet) -> &str {
        match facet {
            WallFacet::Album => &self.album,
            WallFacet::Artist if self.artist.is_empty() => "未知艺术家",
            WallFacet::Artist => &self.artist,
        }
    }

    /// Second line: the field that is not emphasised.
    pub(crate) fn subtitle(&self, facet: WallFacet) -> &str {
        match facet {
            WallFacet::Album => &self.artist,
            WallFacet::Artist => &self.album,
        }
    }
}

pub(crate) fn album_groups(tracks: &LibrarySnapshot) -> Vec<AlbumGroup> {
    let mut groups: Vec<AlbumGroup> = Vec::new();
    let mut positions: std::collections::HashMap<String, usize> = std::collections::HashMap::new();

    for (index, track) in tracks.rows().enumerate() {
        let album = if track.album().trim().is_empty() {
            "未知专辑".to_string()
        } else {
            track.album().to_string()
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
            songs: Vec::new(),
            album_lower,
            artist_lower: String::new(),
        });
    }

    for group in &mut groups {
        let mut artists: Vec<&str> = group
            .indices
            .iter()
            .filter_map(|index| tracks.row(*index))
            .map(track_artist)
            .filter(|artist| !artist.trim().is_empty())
            .collect();

        artists.sort_unstable();
        artists.dedup();

        group.artist = match artists.as_slice() {
            [] => String::new(),
            [artist] => (*artist).to_string(),
            _ => "群星".to_string(),
        };
        group.artist_lower = group.artist.to_lowercase();
        group.songs = group_album_songs(tracks, &group.indices);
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

/// Groups an album's track indices by logical song once, preserving the
/// disc/track order for the first occurrence of each song.
fn group_album_songs(tracks: &LibrarySnapshot, indices: &[usize]) -> Vec<AlbumSongGroup> {
    let mut ordered: Vec<usize> = indices.to_vec();
    ordered.sort_by_key(|&index| {
        tracks.row(index).map_or((0, 0), |track| {
            (track.disc_no().unwrap_or(0), track.track_no().unwrap_or(0))
        })
    });

    let mut order: Vec<SongKey> = Vec::with_capacity(ordered.len());
    let mut variants: HashMap<SongKey, Vec<usize>> = HashMap::with_capacity(ordered.len());
    for index in ordered {
        let Some(track) = tracks.row(index) else {
            continue;
        };
        let key = SongKey::from_fields(track.title(), track.artist(), track.album());
        if !variants.contains_key(&key) {
            order.push(key.clone());
        }
        variants.entry(key).or_default().push(index);
    }

    let mut songs: Vec<AlbumSongGroup> = order
        .into_iter()
        .filter_map(|key| {
            let indices = variants.remove(&key)?;
            Some(AlbumSongGroup {
                key,
                indices,
                number_label: String::new(),
            })
        })
        .collect();
    for (position, song) in songs.iter_mut().enumerate() {
        song.number_label = format!("{:>2}", position + 1);
    }
    songs
}

pub(crate) fn track_artist<'a>(track: LibraryRow<'a>) -> &'a str {
    track.artist_or_album_artist()
}

/// Albums in wall order.
///
/// Album mode is biggest first so large tiles anchor the top, as before. Artist
/// mode keeps one artist's albums adjacent and orders the artists by their
/// total track count, so the wall still starts with the biggest material
/// without splitting an artist across the mosaic.
pub(crate) fn wall_groups(tracks: &LibrarySnapshot, facet: WallFacet) -> Vec<AlbumGroup> {
    sort_wall_groups(album_groups(tracks), facet)
}

/// Orders already-built album groups for the active facet. Switching the
/// facet uses this instead of regrouping every song from the library.
pub(crate) fn sort_wall_groups(mut groups: Vec<AlbumGroup>, facet: WallFacet) -> Vec<AlbumGroup> {
    match facet {
        WallFacet::Album => groups.sort_by(|left, right| {
            right
                .indices
                .len()
                .cmp(&left.indices.len())
                .then_with(|| left.album_lower.cmp(&right.album_lower))
        }),
        WallFacet::Artist => {
            let mut totals: HashMap<String, usize> = HashMap::new();
            for group in &groups {
                *totals.entry(group.artist_lower.clone()).or_default() += group.indices.len();
            }

            groups.sort_by(|left, right| {
                let left_unknown = left.artist.is_empty();
                let right_unknown = right.artist.is_empty();

                left_unknown
                    .cmp(&right_unknown)
                    .then_with(|| {
                        totals
                            .get(&right.artist_lower)
                            .cmp(&totals.get(&left.artist_lower))
                    })
                    .then_with(|| left.artist_lower.cmp(&right.artist_lower))
                    .then_with(|| left.album_lower.cmp(&right.album_lower))
            });
        }
    }

    groups
}

/// Human-readable label for one invalid album-reference reason code.
pub(crate) fn reference_invalid_label(code: Option<&str>) -> &'static str {
    match code.unwrap_or_default() {
        "keeper_missing" => "保留项缺失",
        "keeper_changed" => "保留项内容已变化",
        "keeper_ambiguous" => "保留项存在多个匹配",
        "keeper_outside_root" => "保留项不在音乐目录内",
        "keeper_unreadable" => "保留项不可读",
        "keeper_not_regular" => "保留项不是普通文件",
        "virtual_collision" => "虚拟路径被真实文件占用",
        "reference_chain" => "引用指向另一个引用",
        "identity_unavailable" => "音频身份无法校验",
        "invalid_manifest_path" => "引用路径无效",
        "virtual_unreadable" => "虚拟路径不可读",
        "manifest_unwritable" => "引用清单不可写",
        _ => "原因未知",
    }
}

/// Whether a library row may start playback. Active references resolve to
/// their keeper; invalid references stay visible but are not playable.
pub(crate) fn reference_playable_row(row: &LibraryRow) -> bool {
    !(row.is_reference() && !row.is_reference_active())
}

/// Compact badge shown on album/queue/playlist rows for an album reference.
pub(crate) fn reference_status_label(
    state: Option<&str>,
    invalid_code: Option<&str>,
) -> Option<String> {
    match state {
        Some("active") => Some("专辑引用".into()),
        Some("invalid") => Some(format!(
            "引用失效：{}",
            reference_invalid_label(invalid_code)
        )),
        _ => None,
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use v1vid_core::model::Track;

    fn track(album: &str, artist: &str, title: &str) -> Track {
        Track {
            album: album.into(),
            artist: artist.into(),
            title: title.into(),
            ..Track::default()
        }
    }

    #[test]
    fn artist_mode_keeps_an_artists_albums_together() {
        let tracks = LibrarySnapshot::from_tracks(vec![
            track("A1", "Alice", "a1"),
            track("A1", "Alice", "a2"),
            track("B1", "Bob", "b1"),
            track("A2", "Alice", "a3"),
            track("B1", "Bob", "b2"),
            track("B1", "Bob", "b3"),
        ]);

        let groups = wall_groups(&tracks, WallFacet::Artist);
        let order: Vec<(&str, &str)> = groups
            .iter()
            .map(|group| (group.artist.as_str(), group.album.as_str()))
            .collect();

        // Both artists have three tracks; the name breaks the tie and each
        // artist's two albums stay adjacent.
        assert_eq!(order, [("Alice", "A1"), ("Alice", "A2"), ("Bob", "B1")]);
    }

    #[test]
    fn artist_mode_emphasises_the_artist() {
        let tracks = LibrarySnapshot::from_tracks(vec![track("Album", "Artist", "Song")]);
        let groups = wall_groups(&tracks, WallFacet::Artist);

        assert_eq!(groups[0].title(WallFacet::Artist), "Artist");
        assert_eq!(groups[0].subtitle(WallFacet::Artist), "Album");
    }

    #[test]
    fn album_mode_keeps_the_biggest_album_first() {
        let tracks = LibrarySnapshot::from_tracks(vec![
            track("Small", "Artist", "one"),
            track("Big", "Artist", "one"),
            track("Big", "Artist", "two"),
        ]);

        let groups = wall_groups(&tracks, WallFacet::Album);
        assert_eq!(groups[0].album, "Big");
        assert_eq!(groups[0].title(WallFacet::Album), "Big");
        assert_eq!(groups[0].subtitle(WallFacet::Album), "Artist");
    }

    #[test]
    fn an_empty_artist_still_has_a_title() {
        let tracks = LibrarySnapshot::from_tracks(vec![track("Album", "", "Song")]);
        let groups = wall_groups(&tracks, WallFacet::Artist);
        assert_eq!(groups[0].title(WallFacet::Artist), "未知艺术家");
    }

    #[test]
    fn vocal_filter_cycles_and_buckets_unknown_and_missing_together() {
        assert_eq!(VocalFilter::All.next(), VocalFilter::Vocal);
        assert_eq!(VocalFilter::Vocal.next(), VocalFilter::Instrumental);
        assert_eq!(VocalFilter::Instrumental.next(), VocalFilter::Unclassified);
        assert_eq!(VocalFilter::Unclassified.next(), VocalFilter::All);

        assert!(VocalFilter::All.matches(None));
        assert!(VocalFilter::Vocal.matches(Some(VocalClass::Vocal)));
        assert!(!VocalFilter::Vocal.matches(Some(VocalClass::Unknown)));
        assert!(VocalFilter::Instrumental.matches(Some(VocalClass::Instrumental)));
        assert!(VocalFilter::Unclassified.matches(None));
        assert!(VocalFilter::Unclassified.matches(Some(VocalClass::Unknown)));
        assert!(!VocalFilter::Unclassified.matches(Some(VocalClass::Vocal)));
    }

    #[test]
    fn the_wall_effect_keys_round_trip() {
        for effect in [WallEffect::Off, WallEffect::Tint, WallEffect::Duotone] {
            assert_eq!(WallEffect::from_key(effect.key()), Some(effect));
        }
        assert_eq!(WallEffect::from_key("garbage"), None);
    }

    #[test]
    fn reference_status_labels_cover_active_invalid_and_unknown() {
        assert_eq!(reference_status_label(None, None), None);
        assert_eq!(
            reference_status_label(Some("active"), None).as_deref(),
            Some("专辑引用")
        );
        assert_eq!(
            reference_status_label(Some("invalid"), Some("keeper_missing")).as_deref(),
            Some("引用失效：保留项缺失")
        );
        assert_eq!(
            reference_status_label(Some("invalid"), Some("virtual_collision")).as_deref(),
            Some("引用失效：虚拟路径被真实文件占用")
        );
        assert_eq!(
            reference_status_label(Some("invalid"), Some("unknown_code")).as_deref(),
            Some("引用失效：原因未知")
        );
    }

    #[test]
    fn reference_playable_row_gates_only_invalid_references() {
        use v1vid_core::references::{ReferenceState, TrackReference};

        let snapshot = LibrarySnapshot::from_tracks(vec![
            Track {
                path: "/music/Album/01.flac".into(),
                ..Track::default()
            },
            Track {
                path: "/music/Album/02.flac".into(),
                reference: Some(TrackReference {
                    id: "01".repeat(16),
                    state: ReferenceState::Active,
                    keeper_path: Some("/music/Other/01.flac".into()),
                    invalid_code: None,
                    invalid_detail: None,
                }),
                ..Track::default()
            },
            Track {
                path: "/music/Album/03.flac".into(),
                reference: Some(TrackReference {
                    id: "02".repeat(16),
                    state: ReferenceState::Invalid,
                    keeper_path: None,
                    invalid_code: Some("keeper_missing".into()),
                    invalid_detail: Some("missing".into()),
                }),
                ..Track::default()
            },
        ]);
        let rows: Vec<_> = snapshot.rows().collect();
        assert!(reference_playable_row(&rows[0]));
        assert!(reference_playable_row(&rows[1]));
        assert!(!reference_playable_row(&rows[2]));
    }

    #[test]
    fn the_switch_cycles_both_ways() {
        assert_eq!(WallFacet::Album.next(), WallFacet::Artist);
        assert_eq!(WallFacet::Artist.next(), WallFacet::Album);
        assert_eq!(
            WallFacet::from_key(WallFacet::Artist.key()),
            Some(WallFacet::Artist)
        );
        assert_eq!(WallFacet::from_key("garbage"), None);
    }
}
