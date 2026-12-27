use super::*;
use crate::api::dto::VocalClass;
use crate::model::Track;
#[cfg(unix)]
use crate::references::INVALID_MANIFEST_UNWRITABLE;
use crate::references::{
    AlbumReferenceEntry, AlbumReferenceManifest, INVALID_AMBIGUOUS, INVALID_CHAIN,
    INVALID_KEEPER_CHANGED, INVALID_KEEPER_MISSING, INVALID_KEEPER_OUTSIDE_ROOT,
    INVALID_VIRTUAL_COLLISION, ReferenceMetadata, ReferenceState, TrackReference, manifest_path,
    read_manifest, write_manifest,
};
use crate::scan::{ScanOptions, read_track, scan_roots};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

const FIXTURE_44K: &[u8] = include_bytes!("../../../tests/fixtures/slim/song_44k.flac");
const FIXTURE_OTHER: &[u8] = include_bytes!("../../../tests/fixtures/slim/other_44k.flac");

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let index = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "v1vid-scan-refs-{name}-{}-{index}",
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

fn write_audio(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, bytes).unwrap();
}

fn audio_identity(path: &Path) -> ReferenceIdentity {
    let track = read_track(path, ScanOptions::default()).expect("fixture reads");
    crate::slim::identity::fingerprint_identity(path, track.duration_ms, &|| false)
        .unwrap()
        .expect("fingerprint")
}

fn canonical_text(path: &Path) -> String {
    fs::canonicalize(path)
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

fn entry(
    id: u8,
    path: &str,
    keeper: &str,
    identity: ReferenceIdentity,
    title: &str,
) -> AlbumReferenceEntry {
    AlbumReferenceEntry {
        id: [id; 16],
        path: path.into(),
        keeper: keeper.into(),
        identity,
        metadata: ReferenceMetadata {
            title: title.into(),
            artist: "Artist".into(),
            album: "Album A".into(),
            track_no: Some(1),
            ..Default::default()
        },
        created_at: 1,
        source_journal: Some("test".into()),
    }
}

fn write_manifest_entries(album_dir: &Path, entries: Vec<AlbumReferenceEntry>) {
    fs::create_dir_all(album_dir).unwrap();
    let manifest = AlbumReferenceManifest {
        updated_at: 1,
        entries,
    };
    write_manifest(&manifest_path(album_dir), &manifest).unwrap();
}

fn scan(db: &Db, root: &Path) {
    scan_roots(
        std::slice::from_ref(&root.to_path_buf()),
        db,
        ScanOptions::default(),
        &mut |_| {},
    )
    .unwrap();
}

#[test]
fn scan_projects_manifests_protects_virtual_rows_and_rebuilds() {
    let temp = TempDir::new("project");
    let root = temp.path().join("music");
    let album_a = root.join("Album A");
    let album_b = root.join("Album B");
    let keeper = album_b.join("01.flac");
    let virtual_path = album_a.join("02.flac");
    write_audio(&keeper, FIXTURE_44K);
    let identity = audio_identity(&keeper);
    write_manifest_entries(
        &album_a,
        vec![entry(1, "02.flac", "../Album B/01.flac", identity, "Song")],
    );
    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    scan(&db, &root);

    let projected = db
        .get_track_by_path(&virtual_path.to_string_lossy())
        .unwrap()
        .expect("virtual row");
    assert!(projected.is_reference_active());
    assert_eq!(projected.title, "Song");
    assert_eq!(projected.album, "Album A");
    assert_eq!(projected.size, 0);
    assert_eq!(
        Path::new(projected.media()),
        fs::canonicalize(&keeper).unwrap()
    );
    let reference = db
        .track_reference_by_virtual_path(&virtual_path.to_string_lossy())
        .unwrap()
        .unwrap();
    assert_eq!(reference.state, ReferenceState::Active);
    assert_eq!(
        reference.album_manifest,
        manifest_path(&album_a).to_string_lossy()
    );
    assert_eq!(reference.identity, identity);

    // Snapshot carries reference state/keeper and media resolves keeper.
    let snapshot = db.library_snapshot().unwrap();
    let row = snapshot
        .rows()
        .find(|row| row.path() == virtual_path.to_string_lossy())
        .expect("virtual snapshot row");
    assert_eq!(row.reference_state(), Some("active"));
    assert!(row.reference_keeper().is_some());
    assert_eq!(Path::new(row.media()), fs::canonicalize(&keeper).unwrap());

    // A second scan must not prune the virtual row.
    scan(&db, &root);
    assert!(
        db.get_track_by_path(&virtual_path.to_string_lossy())
            .unwrap()
            .is_some_and(|track| track.is_reference_active())
    );

    // Removing the durable manifest retires the virtual projection (but never
    // touches any physical file).
    fs::remove_file(manifest_path(&album_a)).unwrap();
    scan(&db, &root);
    assert!(
        db.get_track_by_path(&virtual_path.to_string_lossy())
            .unwrap()
            .is_none()
    );
    assert!(
        db.track_reference_by_virtual_path(&virtual_path.to_string_lossy())
            .unwrap()
            .is_none()
    );
    assert!(keeper.is_file());

    // DB deletion + rescan rebuilds the virtual row and track_refs from the
    // manifest declaration.
    write_manifest_entries(
        &album_a,
        vec![entry(1, "02.flac", "../Album B/01.flac", identity, "Song")],
    );
    db.remove_tracks_by_paths(&[
        keeper.to_string_lossy().into_owned(),
        virtual_path.to_string_lossy().into_owned(),
    ])
    .unwrap();
    scan(&db, &root);
    assert!(
        db.get_track_by_path(&virtual_path.to_string_lossy())
            .unwrap()
            .is_some_and(|track| track.is_reference_active())
    );
    assert!(
        db.get_track_by_path(&keeper.to_string_lossy())
            .unwrap()
            .is_some_and(|track| !track.is_reference() && track.path == keeper.to_string_lossy())
    );
}

#[test]
fn scan_marks_invalid_references_and_keeps_virtual_rows() {
    let temp = TempDir::new("invalid");
    let root = temp.path().join("music");
    let album_a = root.join("Album A");
    let album_b = root.join("Album B");
    let keeper = album_b.join("01.flac");
    let virtual_path = album_a.join("02.flac");
    write_audio(&keeper, FIXTURE_44K);
    let identity = audio_identity(&keeper);
    write_manifest_entries(
        &album_a,
        vec![entry(1, "02.flac", "../Album B/01.flac", identity, "Song")],
    );
    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    scan(&db, &root);
    let raw_before = fs::read(manifest_path(&album_a)).unwrap();

    // Missing keeper -> invalid but the virtual row and manifest survive scans.
    fs::remove_file(&keeper).unwrap();
    scan(&db, &root);
    let reference = db
        .track_reference_by_virtual_path(&virtual_path.to_string_lossy())
        .unwrap()
        .unwrap();
    assert_eq!(reference.state, ReferenceState::Invalid);
    assert_eq!(
        reference.invalid_code.as_deref(),
        Some(INVALID_KEEPER_MISSING)
    );
    let track = db
        .get_track_by_path(&virtual_path.to_string_lossy())
        .unwrap()
        .expect("invalid virtual row kept");
    assert!(track.is_reference());
    assert!(track.invalid_reference_error().is_some());
    assert_eq!(fs::read(manifest_path(&album_a)).unwrap(), raw_before);
    scan(&db, &root);
    assert!(
        db.get_track_by_path(&virtual_path.to_string_lossy())
            .unwrap()
            .is_some()
    );

    // A different file at the keeper path with no identity match -> changed.
    write_audio(&keeper, FIXTURE_OTHER);
    scan(&db, &root);
    let reference = db
        .track_reference_by_virtual_path(&virtual_path.to_string_lossy())
        .unwrap()
        .unwrap();
    assert_eq!(reference.state, ReferenceState::Invalid);
    assert_eq!(
        reference.invalid_code.as_deref(),
        Some(INVALID_KEEPER_CHANGED)
    );
    assert_eq!(fs::read(manifest_path(&album_a)).unwrap(), raw_before);

    // Two identical candidates -> ambiguous, no manifest rewrite.
    fs::remove_file(&keeper).unwrap();
    write_audio(&album_b.join("candidate-1.flac"), FIXTURE_44K);
    write_audio(&album_b.join("candidate-2.flac"), FIXTURE_44K);
    scan(&db, &root);
    let reference = db
        .track_reference_by_virtual_path(&virtual_path.to_string_lossy())
        .unwrap()
        .unwrap();
    assert_eq!(reference.state, ReferenceState::Invalid);
    assert_eq!(reference.invalid_code.as_deref(), Some(INVALID_AMBIGUOUS));
    assert_eq!(fs::read(manifest_path(&album_a)).unwrap(), raw_before);

    // Keep only one candidate -> unique identity repoint rewrites manifest +
    // track_refs and becomes active again.
    fs::remove_file(album_b.join("candidate-2.flac")).unwrap();
    scan(&db, &root);
    let reference = db
        .track_reference_by_virtual_path(&virtual_path.to_string_lossy())
        .unwrap()
        .unwrap();
    assert_eq!(reference.state, ReferenceState::Active);
    assert_eq!(
        reference.keeper_path,
        fs::canonicalize(album_b.join("candidate-1.flac"))
            .unwrap()
            .to_string_lossy()
    );
    let manifest = read_manifest(&manifest_path(&album_a)).unwrap();
    assert_eq!(manifest.entries[0].keeper, "../Album B/candidate-1.flac");
    let track = db
        .get_track_by_path(&virtual_path.to_string_lossy())
        .unwrap()
        .unwrap();
    assert!(track.is_reference_active());
}

#[test]
fn scan_virtual_collision_wins_real_file_and_chain_is_rejected() {
    let temp = TempDir::new("collision-chain");
    let root = temp.path().join("music");
    let album_a = root.join("Album A");
    let album_b = root.join("Album B");
    let keeper = album_b.join("01.flac");
    let virtual_path = album_a.join("02.flac");
    write_audio(&keeper, FIXTURE_44K);
    let identity = audio_identity(&keeper);
    write_manifest_entries(
        &album_a,
        vec![entry(1, "02.flac", "../Album B/01.flac", identity, "Song")],
    );
    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    scan(&db, &root);
    assert!(
        db.get_track_by_path(&virtual_path.to_string_lossy())
            .unwrap()
            .is_some_and(|track| track.is_reference_active())
    );

    // Real audio file placed at the virtual path is indexed as a physical
    // track; the reference row becomes invalid collision without overwriting.
    write_audio(&virtual_path, FIXTURE_OTHER);
    let raw_manifest = fs::read(manifest_path(&album_a)).unwrap();
    scan(&db, &root);
    let grabbed = db
        .get_track_by_path(&virtual_path.to_string_lossy())
        .unwrap()
        .unwrap();
    assert!(!grabbed.is_reference());
    assert_eq!(grabbed.size, FIXTURE_OTHER.len() as u64);
    let reference = db
        .track_reference_by_virtual_path(&virtual_path.to_string_lossy())
        .unwrap()
        .unwrap();
    assert_eq!(reference.state, ReferenceState::Invalid);
    assert_eq!(
        reference.invalid_code.as_deref(),
        Some(INVALID_VIRTUAL_COLLISION)
    );
    assert_eq!(fs::read(manifest_path(&album_a)).unwrap(), raw_manifest);
    let snapshot = db.library_snapshot().unwrap();
    let row = snapshot
        .rows()
        .find(|row| row.path() == virtual_path.to_string_lossy())
        .unwrap();
    assert_eq!(row.reference_state(), None);

    // Chain: Album A refers to Album B's virtual path, which is itself a
    // reference to Album C's physical file.
    let temp_chain = TempDir::new("chain");
    let root = temp_chain.path().join("music");
    let a = root.join("A");
    let b = root.join("B");
    let c = root.join("C");
    let physical = c.join("03.flac");
    write_audio(&physical, FIXTURE_44K);
    let identity = audio_identity(&physical);
    write_manifest_entries(&b, vec![entry(2, "b.flac", "../C/03.flac", identity, "B")]);
    write_manifest_entries(&a, vec![entry(1, "a.flac", "../B/b.flac", identity, "A")]);
    let db = Db::open(&temp_chain.path().join("db.sqlite")).unwrap();
    scan(&db, &root);
    let a_ref = db.track_reference_by_id(&"01".repeat(16)).unwrap().unwrap();
    assert_eq!(a_ref.state, ReferenceState::Invalid);
    assert_eq!(a_ref.invalid_code.as_deref(), Some(INVALID_CHAIN));
    let b_ref = db.track_reference_by_id(&"02".repeat(16)).unwrap().unwrap();
    assert_eq!(b_ref.state, ReferenceState::Active);
}

#[test]
fn scan_ignores_corrupt_manifest_and_marks_outside_root() {
    let temp = TempDir::new("corrupt-outside");
    let root = temp.path().join("music");
    let album_a = root.join("Album A");
    let album_b = root.join("Album B");
    let keeper = album_b.join("01.flac");
    write_audio(&keeper, FIXTURE_44K);
    fs::create_dir_all(&album_a).unwrap();
    fs::write(manifest_path(&album_a), b"corrupt manifest bytes").unwrap();
    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    scan(&db, &root);
    assert_eq!(
        fs::read(manifest_path(&album_a)).unwrap(),
        b"corrupt manifest bytes"
    );
    assert!(
        db.list_track_references()
            .unwrap()
            .iter()
            .all(|reference| reference.album_manifest != manifest_path(&album_a).to_string_lossy())
    );

    // Keeper outside configured roots is invalid, never resolved.
    let outside_dir = temp.path().join("outside");
    let outside = outside_dir.join("01.flac");
    write_audio(&outside, FIXTURE_44K);
    let identity = audio_identity(&outside);
    let manifest_file = manifest_path(&album_a);
    fs::remove_file(&manifest_file).unwrap();
    write_manifest_entries(
        &album_a,
        vec![entry(
            1,
            "02.flac",
            "../../outside/01.flac",
            identity,
            "Song",
        )],
    );
    scan(&db, &root);
    let reference = db.track_reference_by_id(&"01".repeat(16)).unwrap().unwrap();
    assert_eq!(reference.state, ReferenceState::Invalid);
    assert_eq!(
        reference.invalid_code.as_deref(),
        Some(INVALID_KEEPER_OUTSIDE_ROOT)
    );
    assert!(outside.is_file());
}

#[cfg(unix)]
#[test]
fn scan_repoint_does_not_overwrite_unwritable_manifest() {
    let temp = TempDir::new("unwritable");
    let root = temp.path().join("music");
    let album_a = root.join("Album A");
    let album_b = root.join("Album B");
    let keeper = album_b.join("old.flac");
    let moved = album_b.join("moved.flac");
    write_audio(&keeper, FIXTURE_44K);
    let identity = audio_identity(&keeper);
    write_manifest_entries(
        &album_a,
        vec![entry(1, "02.flac", "../Album B/old.flac", identity, "Song")],
    );
    fs::rename(&keeper, &moved).unwrap();
    let raw_before = fs::read(manifest_path(&album_a)).unwrap();
    // Make the album directory unwritable so the repoint atomic write fails.
    let mut permissions = fs::metadata(&album_a).unwrap().permissions();
    use std::os::unix::fs::PermissionsExt;
    permissions.set_mode(0o555);
    fs::set_permissions(&album_a, permissions).unwrap();
    let can_write_probe = album_a.join(".probe");
    let readonly_enforced = fs::write(&can_write_probe, b"x").is_err();
    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    if readonly_enforced {
        scan(&db, &root);
        let reference = db.track_reference_by_id(&"01".repeat(16)).unwrap().unwrap();
        assert_eq!(reference.state, ReferenceState::Invalid);
        assert_eq!(
            reference.invalid_code.as_deref(),
            Some(INVALID_MANIFEST_UNWRITABLE)
        );
        assert_eq!(fs::read(manifest_path(&album_a)).unwrap(), raw_before);
        assert!(!keeper.exists());
        assert!(moved.is_file());
    }
    let mut permissions = fs::metadata(&album_a).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&album_a, permissions).unwrap();
}

#[test]
fn reference_tracks_are_skipped_by_vocal_and_metadata_inventory() {
    let temp = TempDir::new("filters");
    let root = temp.path().join("music");
    let album_a = root.join("Album A");
    let album_b = root.join("Album B");
    let keeper = album_b.join("01.flac");
    let virtual_path = album_a.join("02.flac");
    write_audio(&keeper, FIXTURE_44K);
    let identity = audio_identity(&keeper);
    write_manifest_entries(
        &album_a,
        vec![entry(1, "02.flac", "../Album B/01.flac", identity, "Song")],
    );
    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    scan(&db, &root);
    assert!(
        db.get_track_by_path(&virtual_path.to_string_lossy())
            .unwrap()
            .is_some_and(|track| track.is_reference_active())
    );

    // Metadata inventory scans only the physical keeper's folder.
    let inventory =
        crate::metadata::plan::inventory(&db, std::slice::from_ref(&root), None).unwrap();
    assert!(
        inventory
            .folders_detail
            .iter()
            .all(|folder| folder.folder != album_a.to_string_lossy())
    );
    assert!(
        inventory
            .folders_detail
            .iter()
            .any(|folder| folder.folder == album_b.to_string_lossy())
    );

    // Manual vocal correction on a reference redirects to the keeper and
    // vocal_snapshot exposes an inherited entry without a duplicate row.
    db.set_vocal_manual(&virtual_path.to_string_lossy(), VocalClass::Instrumental)
        .unwrap();
    let snapshot = db.vocal_snapshot().unwrap();
    let keeper_row = snapshot
        .entries
        .iter()
        .find(|item| item.path == canonical_text(&keeper))
        .expect("keeper vocal row");
    assert_eq!(keeper_row.class, VocalClass::Instrumental);
    assert_eq!(
        snapshot
            .entries
            .iter()
            .filter(|item| item.path == virtual_path.to_string_lossy())
            .count(),
        1
    );
    assert!(
        snapshot
            .entries
            .iter()
            .any(|item| item.path == virtual_path.to_string_lossy()
                && item.class == VocalClass::Instrumental)
    );
    let raw_virtual_rows: usize = db
        .slim_vocal_snapshot(&virtual_path.to_string_lossy())
        .unwrap()
        .map(|_| 1)
        .unwrap_or(0);
    assert_eq!(raw_virtual_rows, 0);
}

#[test]
fn active_reference_resolves_and_invalid_reference_is_rejected() {
    let temp = TempDir::new("playback");
    let root = temp.path().join("music");
    let album_a = root.join("Album A");
    let album_b = root.join("Album B");
    let keeper = album_b.join("01.flac");
    let virtual_path = album_a.join("02.flac");
    write_audio(&keeper, FIXTURE_44K);
    let identity = audio_identity(&keeper);
    write_manifest_entries(
        &album_a,
        vec![entry(1, "02.flac", "../Album B/01.flac", identity, "Song")],
    );
    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    scan(&db, &root);
    let track = db
        .get_track_by_path(&virtual_path.to_string_lossy())
        .unwrap()
        .unwrap();
    assert!(track.invalid_reference_error().is_none());
    assert_eq!(Path::new(track.media()), fs::canonicalize(&keeper).unwrap());
    // Spectrum/reference compile: active track can be keyed/analyzed, invalid
    // track fails before opening the missing virtual file.
    assert!(!crate::spectrum::track_key(&track).is_empty());
    let invalid = Track {
        reference: Some(TrackReference {
            id: "bad".into(),
            state: ReferenceState::Invalid,
            keeper_path: None,
            invalid_code: Some("keeper_missing".into()),
            invalid_detail: Some("missing".into()),
        }),
        ..track.clone()
    };
    assert!(invalid.invalid_reference_error().is_some());
    assert!(crate::spectrum::analyze_track(&invalid).is_err());
    assert!(track.invalid_reference_error().is_none());
    let _ = virtual_path;
}

#[test]
fn metadata_tag_rewrite_of_keeper_keeps_reference_active() {
    let temp = TempDir::new("metadata-rewrite");
    let root = temp.path().join("music");
    let album_a = root.join("Album A");
    let album_b = root.join("Album B");
    let keeper = album_b.join("01.flac");
    let virtual_path = album_a.join("02.flac");
    write_audio(&keeper, FIXTURE_44K);
    let identity = audio_identity(&keeper);
    write_manifest_entries(
        &album_a,
        vec![entry(1, "02.flac", "../Album B/01.flac", identity, "Song")],
    );
    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    scan(&db, &root);
    let manifest_before = fs::read(manifest_path(&album_a)).unwrap();

    let temp_file = crate::metadata::util::temp_sibling(&keeper, "ref-test");
    crate::metadata::write::rewrite_album_tag(&keeper, &temp_file, "flac", Some("Rewritten Album"))
        .unwrap();
    crate::metadata::util::replace_file(&temp_file, &keeper).unwrap();
    crate::scan::rescan_paths(&db, std::slice::from_ref(&keeper), ScanOptions::default()).unwrap();

    let reference = db.track_reference_by_id(&"01".repeat(16)).unwrap().unwrap();
    assert_eq!(reference.state, ReferenceState::Active);
    assert_eq!(
        reference.keeper_path,
        fs::canonicalize(&keeper).unwrap().to_string_lossy()
    );
    // Rescanning a virtual path is a no-op and never deletes or replaces the
    // declared reference row.
    crate::scan::rescan_paths(
        &db,
        std::slice::from_ref(&virtual_path),
        ScanOptions::default(),
    )
    .unwrap();
    let reference = db.track_reference_by_id(&"01".repeat(16)).unwrap().unwrap();
    assert_eq!(reference.state, ReferenceState::Active);

    // A subsequent full scan keeps it active as audio identity survives tag
    // rewrites; the manifest is not rewritten and no metadata field is lost.
    scan(&db, &root);
    assert_eq!(fs::read(manifest_path(&album_a)).unwrap(), manifest_before);
    let track = db
        .get_track_by_path(&virtual_path.to_string_lossy())
        .unwrap()
        .unwrap();
    assert!(track.is_reference_active());
    assert_eq!(track.album, "Album A");
    assert_eq!(track.title, "Song");
}

#[test]
fn explicit_remove_reference_cleans_manifest_and_projection_but_never_keeper() {
    let temp = TempDir::new("remove-manifest");
    let root = temp.path().join("music");
    let album_a = root.join("Album A");
    let album_b = root.join("Album B");
    let keeper = album_b.join("01.flac");
    let virtual_path = album_a.join("02.flac");
    write_audio(&keeper, FIXTURE_44K);
    let identity = audio_identity(&keeper);
    write_manifest_entries(
        &album_a,
        vec![entry(1, "02.flac", "../Album B/01.flac", identity, "Song")],
    );
    let manifest_file = manifest_path(&album_a);
    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    scan(&db, &root);
    let keeper_bytes = fs::read(&keeper).unwrap();
    let virtual_text = virtual_path.to_string_lossy().into_owned();
    let playlist = db.create_playlist("List").unwrap();
    db.set_playlist_items(playlist, std::slice::from_ref(&virtual_text))
        .unwrap();
    let revision_before = db.library_revision();

    let list = crate::references::manage::reference_list(&db).unwrap();
    assert_eq!(list.references.len(), 1);
    assert_eq!(list.references[0].path, virtual_text);
    assert_eq!(list.references[0].state, "active");

    let result = crate::references::manage::remove_reference(
        &db,
        &crate::references::manage::ReferenceSelector::Path(virtual_text.clone()),
        123,
    )
    .unwrap();
    assert_eq!(result.id, "01".repeat(16));
    assert_eq!(result.path, virtual_text);
    assert!(result.manifest_deleted);
    assert!(!result.manifest_updated);
    assert!(result.revision > revision_before);
    assert!(!manifest_file.exists());
    assert_eq!(fs::read(&keeper).unwrap(), keeper_bytes);
    assert!(keeper.is_file());
    assert!(
        db.track_reference_by_id(&"01".repeat(16))
            .unwrap()
            .is_none()
    );
    assert!(db.get_track_by_path(&virtual_text).unwrap().is_none());
    assert!(
        db.get_track_by_path(&keeper.to_string_lossy())
            .unwrap()
            .is_some_and(|track| !track.is_reference())
    );
    let sync = db.library_sync(revision_before).unwrap();
    assert!(sync.removed.contains(&virtual_text));
    let playlist_items = db.playlist_items(playlist).unwrap();
    assert!(playlist_items.iter().any(|(path, _)| path == &virtual_text));
    assert!(
        crate::references::manage::reference_list(&db)
            .unwrap()
            .references
            .is_empty()
    );
}

#[test]
fn explicit_remove_keeps_other_entries_and_collision_physical_track() {
    let temp = TempDir::new("remove-collision");
    let root = temp.path().join("music");
    let album_a = root.join("Album A");
    let album_b = root.join("Album B");
    let keeper = album_b.join("01.flac");
    let first = album_a.join("02.flac");
    let second = album_a.join("03.flac");
    write_audio(&keeper, FIXTURE_44K);
    let identity = audio_identity(&keeper);
    write_manifest_entries(
        &album_a,
        vec![
            entry(1, "02.flac", "../Album B/01.flac", identity, "One"),
            entry(2, "03.flac", "../Album B/01.flac", identity, "Two"),
        ],
    );
    let manifest_file = manifest_path(&album_a);
    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    scan(&db, &root);
    let keeper_bytes = fs::read(&keeper).unwrap();

    // Removing one entry rewrites the manifest and keeps the sibling alive.
    let result = crate::references::manage::remove_reference(
        &db,
        &crate::references::manage::ReferenceSelector::Id("01".repeat(16)),
        456,
    )
    .unwrap();
    assert!(result.manifest_updated);
    assert!(!result.manifest_deleted);
    assert!(!fs::read(&manifest_file).unwrap().is_empty());
    let manifest = crate::references::read_manifest(&manifest_file).unwrap();
    assert_eq!(manifest.entries.len(), 1);
    assert_eq!(manifest.entries[0].id_hex(), "02".repeat(16));
    assert!(
        db.get_track_by_path(&first.to_string_lossy())
            .unwrap()
            .is_none()
    );
    assert!(
        db.get_track_by_path(&second.to_string_lossy())
            .unwrap()
            .is_some_and(|track| track.is_reference_active())
    );
    assert_eq!(fs::read(&keeper).unwrap(), keeper_bytes);

    // Put a real physical file at the remaining virtual path: physical wins,
    // the reference becomes invalid collision, and explicit removal deletes
    // only the reference row + manifest entry, keeping the real file/track.
    write_audio(&second, FIXTURE_OTHER);
    scan(&db, &root);
    let physical_before = fs::read(&second).unwrap();
    let reference = db.track_reference_by_id(&"02".repeat(16)).unwrap().unwrap();
    assert_eq!(reference.state, ReferenceState::Invalid);
    assert_eq!(
        reference.invalid_code.as_deref(),
        Some(INVALID_VIRTUAL_COLLISION)
    );
    let result = crate::references::manage::remove_reference(
        &db,
        &crate::references::manage::ReferenceSelector::Path(second.to_string_lossy().into_owned()),
        789,
    )
    .unwrap();
    assert!(result.manifest_deleted);
    assert!(!manifest_file.exists());
    assert_eq!(fs::read(&second).unwrap(), physical_before);
    let physical = db
        .get_track_by_path(&second.to_string_lossy())
        .unwrap()
        .expect("physical collision track survives");
    assert!(!physical.is_reference());
    assert!(
        db.track_reference_by_id(&"02".repeat(16))
            .unwrap()
            .is_none()
    );
    assert_eq!(fs::read(&keeper).unwrap(), keeper_bytes);
}

#[test]
fn explicit_remove_refuses_corrupt_manifest_without_touching_db() {
    let temp = TempDir::new("remove-corrupt");
    let root = temp.path().join("music");
    let album_a = root.join("Album A");
    let album_b = root.join("Album B");
    let keeper = album_b.join("01.flac");
    let virtual_path = album_a.join("02.flac");
    write_audio(&keeper, FIXTURE_44K);
    let identity = audio_identity(&keeper);
    write_manifest_entries(
        &album_a,
        vec![entry(1, "02.flac", "../Album B/01.flac", identity, "Song")],
    );
    let manifest_file = manifest_path(&album_a);
    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    scan(&db, &root);
    fs::write(&manifest_file, b"corrupt manifest bytes").unwrap();
    let error = crate::references::manage::remove_reference(
        &db,
        &crate::references::manage::ReferenceSelector::Id("01".repeat(16)),
        10,
    )
    .unwrap_err();
    assert!(error.to_string().contains("清单损坏"), "{error}");
    assert_eq!(fs::read(&manifest_file).unwrap(), b"corrupt manifest bytes");
    assert!(
        db.track_reference_by_id(&"01".repeat(16))
            .unwrap()
            .is_some()
    );
    assert!(
        db.get_track_by_path(&virtual_path.to_string_lossy())
            .unwrap()
            .is_some()
    );
    assert!(keeper.is_file());
}

#[test]
fn verify_references_reports_invalid_missing_and_mismatched_rows_read_only() {
    let temp = TempDir::new("verify");
    let root = temp.path().join("music");
    let album_a = root.join("Album A");
    let album_b = root.join("Album B");
    let album_c = root.join("Album C");
    let keeper = album_b.join("01.flac");
    write_audio(&keeper, FIXTURE_44K);
    let identity = audio_identity(&keeper);
    write_manifest_entries(
        &album_a,
        vec![entry(
            1,
            "02.flac",
            "../Album B/01.flac",
            identity,
            "Active",
        )],
    );
    write_manifest_entries(
        &album_c,
        vec![entry(
            2,
            "03.flac",
            "../Album B/missing.flac",
            crate::references::ReferenceIdentity::fingerprint([7u8; 32], identity.duration_ms),
            "Missing",
        )],
    );
    let manifest_a = manifest_path(&album_a);
    let manifest_c = manifest_path(&album_c);
    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();
    scan(&db, &root);
    let bytes_a = fs::read(&manifest_a).unwrap();
    let bytes_c = fs::read(&manifest_c).unwrap();

    let report = verify_references(&db, std::slice::from_ref(&root)).unwrap();
    assert_eq!(report.manifests.len(), 2);
    assert!(report.manifests.iter().all(|manifest| manifest.valid));
    assert_eq!(report.entries.len(), 2);
    assert_eq!(report.active, 1);
    assert_eq!(report.invalid, 1);
    assert_eq!(report.missing_from_db, 0);
    assert_eq!(report.db_mismatches, 0);
    assert!(report.db_only.is_empty());
    assert_eq!(report.problems, 1);
    let missing_entry = report
        .entries
        .iter()
        .find(|entry| entry.id == "02".repeat(16))
        .unwrap();
    assert_eq!(
        missing_entry.invalid_code.as_deref(),
        Some(INVALID_KEEPER_MISSING)
    );

    // DB state drift is reported as a mismatch, without rewriting anything.
    db.set_track_reference_state(
        &"01".repeat(16),
        ReferenceState::Invalid,
        Some("keeper_missing"),
        None,
        2,
        2,
    )
    .unwrap();
    let report = verify_references(&db, std::slice::from_ref(&root)).unwrap();
    assert_eq!(report.db_mismatches, 1);
    assert_eq!(fs::read(&manifest_a).unwrap(), bytes_a);
    assert_eq!(fs::read(&manifest_c).unwrap(), bytes_c);

    // Removing a manifest externally leaves a DB-only (stale) reference;
    // verify reports it read-only and does not delete rows or write files.
    fs::remove_file(&manifest_c).unwrap();
    let refs_before = db.list_track_references().unwrap().len();
    let report = verify_references(&db, std::slice::from_ref(&root)).unwrap();
    assert_eq!(report.db_only.len(), 1);
    assert_eq!(report.db_only[0].id, "02".repeat(16));
    assert_eq!(db.list_track_references().unwrap().len(), refs_before);
    assert_eq!(fs::read(&manifest_a).unwrap(), bytes_a);

    // A corrupt manifest is reported as invalid and never overwritten.
    fs::write(&manifest_a, b"broken manifest").unwrap();
    let report = verify_references(&db, std::slice::from_ref(&root)).unwrap();
    assert!(report.manifests.iter().any(|manifest| !manifest.valid));
    assert!(report.problems >= 2);
    assert_eq!(fs::read(&manifest_a).unwrap(), b"broken manifest");
    assert_eq!(db.list_track_references().unwrap().len(), refs_before);
}

#[test]
fn scan_caches_identity_uses_quick_path_and_bounds_repoint_candidates() {
    let temp = TempDir::new("perf-cache");
    let root = temp.path().join("music");
    let album_a = root.join("Album A");
    let album_b = root.join("Album B");
    let keeper = album_b.join("01.flac");
    let moved = album_b.join("moved.flac");
    write_audio(&keeper, FIXTURE_44K);
    let identity = audio_identity(&keeper);
    let mut entries = Vec::new();
    for index in 0..160usize {
        let mut item = entry(
            0,
            &format!("track-{index:03}.flac"),
            "../Album B/01.flac",
            identity,
            "Song",
        );
        item.id = [0u8; 16];
        item.id[0] = (index % 250 + 1) as u8;
        item.id[1] = (index / 250) as u8;
        entries.push(item);
    }
    write_manifest_entries(&album_a, entries);
    let manifest_file = manifest_path(&album_a);
    let db = Db::open(&temp.path().join("db.sqlite")).unwrap();

    reset_identity_computations();
    scan(&db, &root);
    let first_computes = identity_computations();
    assert_eq!(first_computes, 1, "shared keeper decodes once per scan");
    let refs = db.list_track_references().unwrap();
    assert_eq!(refs.len(), 160);
    assert!(
        refs.iter()
            .all(|reference| reference.state == ReferenceState::Active)
    );
    let manifest_after_first = fs::read(&manifest_file).unwrap();

    reset_identity_computations();
    scan(&db, &root);
    assert_eq!(
        identity_computations(),
        0,
        "unchanged keeper uses quick path"
    );
    assert_eq!(fs::read(&manifest_file).unwrap(), manifest_after_first);
    assert!(
        db.list_track_references()
            .unwrap()
            .iter()
            .all(|reference| reference.state == ReferenceState::Active)
    );

    // External keeper move: one candidate identity decode is shared by all
    // 160 entries and the manifest is rewritten atomically once.
    fs::rename(&keeper, &moved).unwrap();
    reset_identity_computations();
    scan(&db, &root);
    assert_eq!(identity_computations(), 1);
    let manifest = crate::references::read_manifest(&manifest_file).unwrap();
    assert_eq!(manifest.entries.len(), 160);
    assert!(
        manifest
            .entries
            .iter()
            .all(|item| item.keeper == "../Album B/moved.flac")
    );
    let moved_canonical = fs::canonicalize(&moved).unwrap();
    assert!(db.list_track_references().unwrap().iter().all(|reference| {
        reference.state == ReferenceState::Active
            && Path::new(&reference.keeper_path) == moved_canonical
    }));

    // Candidate scan bound stops without decoding when too many duration-window
    // candidates exist, conservatively reporting ambiguity instead of guessing.
    let mut many = Vec::new();
    for index in 0..=MAX_REPOINT_CANDIDATES {
        many.push(CandidateTrack {
            canonical: temp.path().join(format!("candidate-{index}.flac")),
            duration_ms: 123_000,
        });
    }
    let probe_entry = entry(
        9,
        "probe.flac",
        "../Album B/none.flac",
        crate::references::ReferenceIdentity::fingerprint([9u8; 32], 123_000),
        "Probe",
    );
    let mut identity_cache = IdentityCache::new();
    reset_identity_computations();
    let lookup = unique_repoint_candidate(
        &probe_entry,
        &many,
        std::slice::from_ref(&root),
        Path::new(&album_a.join("probe.flac")),
        &mut identity_cache,
    );
    assert!(matches!(lookup, RepointLookup::TooMany(_)));
    assert_eq!(identity_computations(), 0);
}
