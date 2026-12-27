use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ring::digest::{Context, SHA256};

use crate::api::dto::LibrarySnapshot;
use crate::model::Track;
use crate::references::cascade::{
    relative_path, rewrite_keeper_moves, rewrite_manifest_move, rewrite_virtual_paths,
};
use crate::references::identity::ReferenceIdentity;
use crate::references::journal::ManifestCheckpoint;
use crate::references::manifest::{
    ALBUM_REFS_FILE_NAME, ALBUM_REFS_HEADER_LEN, ALBUM_REFS_MAGIC, ALBUM_REFS_VERSION,
    AlbumReferenceEntry, AlbumReferenceManifest, MAX_MANIFEST_BYTES, REFERENCE_RECORD_SIZE,
    ReferenceMetadata, manifest_path, read_manifest, read_manifest_raw, remove_manifest_file,
    write_manifest,
};
#[cfg(unix)]
use crate::references::resolve::INVALID_KEEPER_NOT_REGULAR;
use crate::references::resolve::{
    INVALID_KEEPER_CHANGED, INVALID_KEEPER_MISSING, INVALID_KEEPER_OUTSIDE_ROOT,
    INVALID_VIRTUAL_COLLISION, RepointChoice, choose_unique_candidate, resolve_entry,
    validate_keeper_path_syntax, validate_virtual_path,
};
use crate::references::{ReferenceState, TrackReference};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let index = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "v1vid-album-refs-{name}-{}-{index}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn metadata(album: &str, track_no: u32) -> ReferenceMetadata {
    ReferenceMetadata {
        title: "Song".into(),
        artist: "Artist".into(),
        album: album.into(),
        album_artist: Some("Album Artist".into()),
        track_no: Some(track_no),
        disc_no: Some(1),
        year: Some(2020),
        genre: Some("Pop".into()),
        codec: Some("Flac".into()),
        cover_path: Some("cover.jpg".into()),
    }
}

fn entry(id: u8, path: &str, keeper: &str, album: &str, track_no: u32) -> AlbumReferenceEntry {
    AlbumReferenceEntry {
        id: [id; 16],
        path: path.into(),
        keeper: keeper.into(),
        identity: ReferenceIdentity::fingerprint([id.wrapping_add(0x30); 32], 123_000),
        metadata: metadata(album, track_no),
        created_at: 1_790_000_000,
        source_journal: Some("slim-test".into()),
    }
}

fn manifest(entries: Vec<AlbumReferenceEntry>) -> AlbumReferenceManifest {
    AlbumReferenceManifest {
        updated_at: 1_790_000_001,
        entries,
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut context = Context::new(&SHA256);
    context.update(bytes);
    let digest = context.finish();
    let mut out = String::with_capacity(64);
    for byte in digest.as_ref() {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn resign(bytes: &mut [u8]) {
    bytes[40..72].fill(0);
    let mut context = Context::new(&SHA256);
    context.update(&bytes[..40]);
    context.update(&[0u8; 32]);
    context.update(&bytes[72..]);
    let digest = context.finish();
    bytes[40..72].copy_from_slice(digest.as_ref());
}

#[cfg(windows)]
#[test]
fn manifest_file_is_marked_hidden_on_windows() {
    use std::os::windows::fs::MetadataExt as _;
    let temp = TempDir::new("windows-hidden");
    let dir = temp.path().join("Album");
    fs::create_dir_all(&dir).unwrap();
    let path = manifest_path(&dir);
    write_manifest(
        &path,
        &manifest(vec![entry(1, "01.flac", "../Other/one.flac", "A", 1)]),
    )
    .unwrap();
    let metadata = fs::metadata(&path).unwrap();
    assert_ne!(metadata.file_attributes() & 0x2, 0);
}

#[test]
fn fuzz_seed_manifest_decodes() {
    let bytes = include_bytes!("../../../../fuzz/corpus/album_refs/seed");
    let manifest = AlbumReferenceManifest::from_bytes(bytes).unwrap();
    assert_eq!(manifest.entries.len(), 1);
    assert_eq!(manifest.entries[0].path, "01.flac");
    assert_eq!(manifest.entries[0].keeper, "../Other/one.flac");
    assert_eq!(manifest.to_bytes().unwrap(), bytes);
}

#[test]
fn manifest_round_trips_is_deterministic_and_has_golden_bytes() {
    let input = manifest(vec![
        entry(2, "02.flac", "../Other/two.flac", "Album B", 2),
        entry(1, "01.flac", "../Other/one.flac", "Album A", 1),
    ]);
    let bytes = input.to_bytes().unwrap();
    assert_eq!(&bytes[0..4], &ALBUM_REFS_MAGIC);
    assert_eq!(u16::from_le_bytes([bytes[4], bytes[5]]), ALBUM_REFS_VERSION);
    assert_eq!(
        u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize,
        ALBUM_REFS_HEADER_LEN
    );
    assert_eq!(
        u32::from_le_bytes([bytes[28], bytes[29], bytes[30], bytes[31]]) as usize,
        REFERENCE_RECORD_SIZE
    );
    assert!(bytes[72..80].iter().all(|byte| *byte == 0));

    let decoded = AlbumReferenceManifest::from_bytes(&bytes).unwrap();
    assert_eq!(decoded.updated_at, input.updated_at);
    assert_eq!(decoded.entries.len(), 2);
    assert_eq!(decoded.entries[0].path, "01.flac");
    assert_eq!(decoded.entries[0].id_hex(), "01".repeat(16));
    assert_eq!(decoded.entries[0].metadata.track_no, Some(1));
    assert_eq!(decoded.entries[1].path, "02.flac");
    assert_eq!(decoded, manifest(decoded.entries.clone()));
    assert_eq!(decoded.to_bytes().unwrap(), bytes);
    let debug = decoded.debug_json().unwrap();
    assert!(debug.contains("\"version\": 1"));
    assert!(debug.contains("01.flac"));
    assert!(debug.contains("../Other/one.flac"));
    // Golden digest verifies deterministic canonical bytes; update only with
    // an explicit format version bump and test refresh.
    assert_eq!(
        sha256_hex(&bytes),
        "13420ac524850c5bacc6ef8819a87a42eb1ecd1c43ba85961917102ca6eede19"
    );
}

#[test]
fn manifest_rejects_truncation_corruption_and_unsafe_fields() {
    let valid = manifest(vec![entry(1, "01.flac", "../Other/one.flac", "Album A", 1)])
        .to_bytes()
        .unwrap();
    for length in [
        0,
        1,
        4,
        ALBUM_REFS_HEADER_LEN - 1,
        ALBUM_REFS_HEADER_LEN,
        valid.len() - 1,
    ] {
        assert!(AlbumReferenceManifest::from_bytes(&valid[..length]).is_err());
    }
    let mut bad = valid.clone();
    bad[0] ^= 0xff;
    assert!(AlbumReferenceManifest::from_bytes(&bad).is_err());
    let mut bad = valid.clone();
    bad[4] = 2;
    resign(&mut bad);
    assert!(AlbumReferenceManifest::from_bytes(&bad).is_err());
    let mut bad = valid.clone();
    bad[6] = 1;
    resign(&mut bad);
    assert!(AlbumReferenceManifest::from_bytes(&bad).is_err());
    let mut bad = valid.clone();
    bad[8] = 79;
    resign(&mut bad);
    assert!(AlbumReferenceManifest::from_bytes(&bad).is_err());
    let mut bad = valid.clone();
    bad[72] = 1;
    resign(&mut bad);
    assert!(AlbumReferenceManifest::from_bytes(&bad).is_err());
    let mut bad = valid.clone();
    bad[40] ^= 1;
    assert!(AlbumReferenceManifest::from_bytes(&bad).is_err());
    let mut bad = valid.clone();
    let payload_len = valid.len() - ALBUM_REFS_HEADER_LEN;
    bad[12..16].copy_from_slice(&((payload_len - 1) as u32).to_le_bytes());
    resign(&mut bad);
    assert!(AlbumReferenceManifest::from_bytes(&bad).is_err());
    let mut bad = valid.clone();
    bad[28..32].copy_from_slice(&(REFERENCE_RECORD_SIZE as u32 + 1).to_le_bytes());
    resign(&mut bad);
    assert!(AlbumReferenceManifest::from_bytes(&bad).is_err());
    let mut bad = valid.clone();
    bad[6..8].copy_from_slice(&1u16.to_le_bytes());
    resign(&mut bad);
    assert!(AlbumReferenceManifest::from_bytes(&bad).is_err());

    // Non-UTF-8 string bytes: locate the first string table offset/length.
    let table_start = ALBUM_REFS_HEADER_LEN;
    let blob_start = ALBUM_REFS_HEADER_LEN
        + u32::from_le_bytes(valid[20..24].try_into().unwrap()) as usize * 8
        + u32::from_le_bytes(valid[16..20].try_into().unwrap()) as usize * REFERENCE_RECORD_SIZE;
    let offset =
        u32::from_le_bytes(valid[table_start..table_start + 4].try_into().unwrap()) as usize;
    let mut bad = valid.clone();
    bad[blob_start + offset] = 0xff;
    resign(&mut bad);
    assert!(AlbumReferenceManifest::from_bytes(&bad).is_err());

    // Invalid path syntax and duplicate ids/paths fail validation before encode.
    for bad_path in ["../x.flac", "/abs.flac", "C:evil.flac", "sub/x.flac"] {
        let bad = manifest(vec![entry(1, bad_path, "../Other/one.flac", "Album", 1)]);
        assert!(bad.to_bytes().is_err(), "{bad_path}");
    }
    for bad_keeper in ["/abs.flac", "C:evil.flac", "a\\b.flac", "a//b.flac", "."] {
        let bad = manifest(vec![entry(1, "01.flac", bad_keeper, "Album", 1)]);
        assert!(bad.to_bytes().is_err(), "{bad_keeper}");
    }
    let mut duplicate = manifest(vec![
        entry(1, "01.flac", "../Other/one.flac", "A", 1),
        entry(1, "02.flac", "../Other/two.flac", "A", 2),
    ]);
    assert!(duplicate.validate().is_err());
    duplicate.entries[1].id = [2; 16];
    duplicate.entries[1].path = "01.flac".into();
    assert!(duplicate.validate().is_err());
    let mut too_many = manifest(Vec::new());
    for index in 0..=1024usize {
        too_many.entries.push(entry(
            (index % 255) as u8 + 1,
            &format!("{index}.flac"),
            "../Other/one.flac",
            "A",
            index as u32,
        ));
    }
    assert!(too_many.validate().is_err());

    // Oversized input is rejected before allocating/decoding payload.
    assert!(AlbumReferenceManifest::from_bytes(&vec![0u8; MAX_MANIFEST_BYTES + 1]).is_err());
}

#[test]
fn manifest_upsert_remove_and_atomic_file_round_trip() {
    let temp = TempDir::new("manifest-files");
    let dir = temp.path().join("Album");
    fs::create_dir_all(&dir).unwrap();
    let path = manifest_path(&dir);
    assert_eq!(path.file_name().unwrap(), ALBUM_REFS_FILE_NAME);
    assert_eq!(path, dir.join(".v1vid-album-refs.bin"));
    let mut value = manifest(Vec::new());
    value
        .upsert_entry(entry(1, "01.flac", "../Other/one.flac", "A", 1))
        .unwrap();
    value
        .upsert_entry(entry(2, "02.flac", "../Other/two.flac", "A", 2))
        .unwrap();
    value.updated_at += 1;
    value
        .upsert_entry(entry(1, "01.flac", "../Other/new.flac", "A", 1))
        .unwrap();
    assert_eq!(value.entries.len(), 2);
    assert_eq!(
        value
            .entries
            .iter()
            .find(|item| item.id == [1; 16])
            .unwrap()
            .keeper,
        "../Other/new.flac"
    );
    write_manifest(&path, &value).unwrap();
    let loaded = read_manifest(&path).unwrap();
    assert_eq!(loaded.entries.len(), 2);
    assert!(read_manifest_raw(&path).unwrap().is_some());
    let removed = loaded.clone().remove_id(&[1; 16]).expect("removed by id");
    assert_eq!(removed.path, "01.flac");
    let mut updated = loaded;
    updated.remove_path("02.flac").unwrap();
    write_manifest(&path, &updated).unwrap();
    let remaining = read_manifest(&path).unwrap().entries;
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].path, "01.flac");

    // A symlink/manifest-collision is rejected and never followed.
    #[cfg(unix)]
    {
        let symlink_path = dir.join("symlink-manifest.bin");
        let target = dir.join("target.bin");
        fs::write(&target, b"target").unwrap();
        std::os::unix::fs::symlink(&target, &symlink_path).unwrap();
        assert!(read_manifest_raw(&symlink_path).is_err());
        assert!(write_manifest(&symlink_path, &manifest(Vec::new())).is_err());
    }
    remove_manifest_file(&path).unwrap();
    assert!(!path.exists());
    assert!(read_manifest_raw(&path).unwrap().is_none());
    remove_manifest_file(&path).unwrap();
}

#[test]
fn resolve_entry_handles_active_invalid_and_repoint_states() {
    let temp = TempDir::new("resolve");
    let root = temp.path().join("music");
    let album = root.join("Album");
    let other = root.join("Other");
    fs::create_dir_all(&album).unwrap();
    fs::create_dir_all(&other).unwrap();
    let keeper = other.join("track.flac");
    fs::write(&keeper, b"audio").unwrap();
    let manifest_file = manifest_path(&album);
    let mut item = entry(1, "02.flac", "../Other/track.flac", "Album", 2);
    let active = resolve_entry(
        &manifest_file,
        &item,
        std::slice::from_ref(&root),
        |path, _| {
            assert_eq!(path, fs::canonicalize(&keeper).unwrap());
            true
        },
    );
    assert_eq!(active.state, ReferenceState::Active);
    assert_eq!(
        active.keeper_path.as_deref(),
        Some(
            fs::canonicalize(&keeper)
                .unwrap()
                .to_string_lossy()
                .as_ref()
        )
    );
    let track_reference = active.track_reference("01010101010101010101010101010101".into());
    assert!(track_reference.is_active());

    let changed = resolve_entry(
        &manifest_file,
        &item,
        std::slice::from_ref(&root),
        |_, _| false,
    );
    assert_eq!(changed.state, ReferenceState::Invalid);
    assert_eq!(
        changed.invalid_code.as_deref(),
        Some(INVALID_KEEPER_CHANGED)
    );

    let collision = album.join("02.flac");
    fs::write(&collision, b"real").unwrap();
    let collided = resolve_entry(
        &manifest_file,
        &item,
        std::slice::from_ref(&root),
        |_, _| true,
    );
    assert_eq!(
        collided.invalid_code.as_deref(),
        Some(INVALID_VIRTUAL_COLLISION)
    );
    fs::remove_file(&collision).unwrap();

    fs::remove_file(&keeper).unwrap();
    let missing = resolve_entry(
        &manifest_file,
        &item,
        std::slice::from_ref(&root),
        |_, _| true,
    );
    assert_eq!(
        missing.invalid_code.as_deref(),
        Some(INVALID_KEEPER_MISSING)
    );
    fs::write(&keeper, b"audio").unwrap();

    let outside = temp.path().join("outside.flac");
    fs::write(&outside, b"outside").unwrap();
    item.keeper = "../../outside.flac".into();
    let outside_result = resolve_entry(
        &manifest_file,
        &item,
        std::slice::from_ref(&root),
        |_, _| true,
    );
    assert_eq!(
        outside_result.invalid_code.as_deref(),
        Some(INVALID_KEEPER_OUTSIDE_ROOT)
    );

    #[cfg(unix)]
    {
        let symlink = other.join("link.flac");
        std::os::unix::fs::symlink(&keeper, &symlink).unwrap();
        item.keeper = "../Other/link.flac".into();
        let linked = resolve_entry(
            &manifest_file,
            &item,
            std::slice::from_ref(&root),
            |_, _| true,
        );
        assert_eq!(
            linked.invalid_code.as_deref(),
            Some(INVALID_KEEPER_NOT_REGULAR)
        );
    }

    assert!(validate_virtual_path("02.flac").is_ok());
    assert!(validate_virtual_path("dir/02.flac").is_err());
    assert!(validate_virtual_path("..").is_err());
    assert!(validate_keeper_path_syntax("../Other/track.flac").is_ok());
    assert!(validate_keeper_path_syntax("C:/music/track.flac").is_err());
    assert!(validate_keeper_path_syntax("/music/track.flac").is_err());
    assert_eq!(
        choose_unique_candidate(Vec::<String>::new()),
        RepointChoice::Missing
    );
    assert_eq!(
        choose_unique_candidate(vec!["/a".into()]),
        RepointChoice::Unique("/a".into())
    );
    assert_eq!(
        choose_unique_candidate(vec!["/a".into(), "/b".into()]),
        RepointChoice::Ambiguous
    );
    assert_eq!(
        choose_unique_candidate(vec!["/a".into(), "/a".into()]),
        RepointChoice::Unique("/a".into())
    );
}

#[test]
fn cascade_rewrites_keeper_and_virtual_paths() {
    let temp = TempDir::new("cascade");
    let root = temp.path().join("music");
    let album = root.join("Album");
    let other = root.join("Other");
    fs::create_dir_all(&album).unwrap();
    fs::create_dir_all(&other).unwrap();
    let mut value = manifest(vec![entry(1, "02.flac", "../Other/track.flac", "Album", 2)]);
    let manifest_file = manifest_path(&album);
    let old_keeper = other.join("track.flac");
    let new_keeper = root.join("New").join("track.flac");
    let mut moves = std::collections::HashMap::new();
    moves.insert(old_keeper, new_keeper);
    assert_eq!(
        rewrite_keeper_moves(&manifest_file, &mut value, &moves).unwrap(),
        1
    );
    assert_eq!(value.entries[0].keeper, "../New/track.flac");
    assert_eq!(
        rewrite_keeper_moves(&manifest_file, &mut value, &moves).unwrap(),
        0
    );

    // Moving the manifest directory changes relative keeper paths even when
    // the keeper itself did not move.
    let mut value = manifest(vec![entry(1, "02.flac", "../Other/track.flac", "Album", 2)]);
    let moved_album = root.join("Moved").join("Album");
    fs::create_dir_all(&moved_album).unwrap();
    let moved_manifest = manifest_path(&moved_album);
    assert_eq!(
        rewrite_manifest_move(
            &manifest_file,
            &moved_manifest,
            &mut value,
            &std::collections::HashMap::new()
        )
        .unwrap(),
        1
    );
    assert_eq!(value.entries[0].keeper, "../../Other/track.flac");

    let mut mapping = std::collections::HashMap::new();
    mapping.insert("02.flac".to_string(), "03.flac".to_string());
    assert_eq!(rewrite_virtual_paths(&mut value, &mapping).unwrap(), 1);
    assert_eq!(value.entries[0].path, "03.flac");
    mapping.insert("03.flac".to_string(), "../escape.flac".to_string());
    assert!(rewrite_virtual_paths(&mut value, &mapping).is_err());

    assert_eq!(
        relative_path(&root.join("Album"), &root.join("Other/track.flac")).unwrap(),
        "../Other/track.flac"
    );
    assert!(relative_path(Path::new("/a"), Path::new("relative")).is_err());
}

#[test]
fn manifest_checkpoint_restores_absent_and_existing_bytes() {
    let temp = TempDir::new("checkpoint");
    let dir = temp.path().join("Album");
    fs::create_dir_all(&dir).unwrap();
    let path = manifest_path(&dir);
    let mut checkpoint = ManifestCheckpoint::capture(&path).unwrap();
    assert!(checkpoint.before.is_none());
    let value = manifest(vec![entry(1, "01.flac", "../Other/one.flac", "A", 1)]);
    write_manifest(&path, &value).unwrap();
    checkpoint.record_after().unwrap();
    assert!(checkpoint.current_matches_after().unwrap());
    checkpoint.restore().unwrap();
    assert!(!path.exists());

    write_manifest(&path, &value).unwrap();
    let original_bytes = fs::read(&path).unwrap();
    let checkpoint = ManifestCheckpoint::capture(&path).unwrap();
    assert_eq!(
        checkpoint.before.as_deref(),
        Some(original_bytes.as_slice())
    );
    let mut changed = value;
    changed.updated_at += 1;
    write_manifest(&path, &changed).unwrap();
    checkpoint.restore().unwrap();
    assert_eq!(fs::read(&path).unwrap(), original_bytes);
    assert!(checkpoint.current_matches_before().unwrap());
}

#[test]
fn track_and_snapshot_preserve_reference_state_and_media_resolution() {
    let active = Track {
        path: "/music/Album/02.flac".into(),
        title: "Song".into(),
        reference: Some(TrackReference {
            id: "0102030405060708090a0b0c0d0e0f10".into(),
            state: ReferenceState::Active,
            keeper_path: Some("/music/Other/track.flac".into()),
            invalid_code: None,
            invalid_detail: None,
        }),
        ..Track::default()
    };
    assert_eq!(active.media(), "/music/Other/track.flac");
    assert!(active.is_reference());
    assert!(active.is_reference_active());
    let invalid = Track {
        path: "/music/Album/03.flac".into(),
        reference: Some(TrackReference {
            id: "0102030405060708090a0b0c0d0e0f11".into(),
            state: ReferenceState::Invalid,
            keeper_path: None,
            invalid_code: Some("keeper_missing".into()),
            invalid_detail: Some("missing".into()),
        }),
        ..active.clone()
    };
    assert_eq!(invalid.media(), invalid.path);
    assert!(!invalid.is_reference_active());

    let snapshot = LibrarySnapshot::from_tracks(vec![active, invalid]);
    let row = snapshot.row(0).unwrap();
    assert_eq!(row.reference_state(), Some("active"));
    assert_eq!(row.reference_keeper(), Some("/music/Other/track.flac"));
    assert_eq!(row.media(), "/music/Other/track.flac");
    assert!(row.is_reference_active());
    let row = snapshot.row(1).unwrap();
    assert_eq!(row.reference_state(), Some("invalid"));
    assert_eq!(row.reference_invalid_code(), Some("keeper_missing"));
    assert_eq!(row.media(), "/music/Album/03.flac");

    let bytes = snapshot.to_rkyv().unwrap();
    let decoded = LibrarySnapshot::from_rkyv(&bytes).unwrap();
    assert_eq!(decoded.row(0).unwrap().reference_state(), Some("active"));
    assert_eq!(decoded.row(0).unwrap().media(), "/music/Other/track.flac");
    assert_eq!(
        decoded.row(1).unwrap().reference_invalid_code(),
        Some("keeper_missing")
    );
    let json = serde_json::to_string(&snapshot).unwrap();
    let from_json: LibrarySnapshot = serde_json::from_str(&json).unwrap();
    assert_eq!(from_json.row(0).unwrap().reference_state(), Some("active"));

    // Incremental merge remaps the reference keeper string-table index.
    let mut merged = snapshot.clone();
    let replacement = Track {
        path: "/music/Album/02.flac".into(),
        reference: Some(TrackReference {
            id: "0102030405060708090a0b0c0d0e0f10".into(),
            state: ReferenceState::Active,
            keeper_path: Some("/music/New/keeper.flac".into()),
            invalid_code: None,
            invalid_detail: None,
        }),
        ..Track::default()
    };
    let update = LibrarySnapshot::from_tracks(vec![replacement]);
    merged.merge_delta(update, &[]);
    let row = merged
        .rows()
        .find(|row| row.path() == "/music/Album/02.flac")
        .unwrap();
    assert_eq!(row.reference_keeper(), Some("/music/New/keeper.flac"));
    assert_eq!(row.media(), "/music/New/keeper.flac");
}
