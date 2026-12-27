use super::*;
use crate::api::dto::{MetadataAction, MetadataPlan, MetadataPlanEntry, MetadataSummary};
use crate::metadata::plan::{PlannedFile, PlannedFolder};
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_base(name: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!(
        "v1vid-metadata-job-{}-{}-{}",
        std::process::id(),
        name,
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&base).unwrap();
    base
}

fn write_wav(path: &Path) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let sample_rate = 8000u32;
    let data_len = sample_rate * 2;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    bytes.resize(bytes.len() + data_len as usize, 0);
    fs::write(path, bytes).unwrap();
}

fn sample_plan(path: &Path) -> BuiltMetadataPlan {
    let before_size = fs::metadata(path).unwrap().len();
    let before_mtime = fs::metadata(path)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let before_hash = hash_file(path).unwrap();
    let public = MetadataPlan {
        token: "token".into(),
        options: Default::default(),
        summary: MetadataSummary::default(),
        entries: vec![MetadataPlanEntry {
            folder: path.parent().unwrap().to_string_lossy().into_owned(),
            action: MetadataAction::Apply,
            source: Some(crate::api::dto::MetadataSource::Local),
            score: None,
            candidate: None,
            files: Vec::new(),
            reason: None,
            reason_code: None,
            warnings: Vec::new(),
        }],
    };
    BuiltMetadataPlan {
        public,
        folders: vec![PlannedFolder {
            folder: path.parent().unwrap().to_string_lossy().into_owned(),
            files: vec![PlannedFile {
                path: path.to_string_lossy().into_owned(),
                format: "wav".into(),
                before_size,
                before_mtime,
                before_hash,
                changes: vec![crate::api::dto::MetadataFieldChange {
                    field: crate::api::dto::MetadataField::Title,
                    old: None,
                    old_total: None,
                    new: "Title".into(),
                    overwrite: false,
                }],
                cover: None,
            }],
            sidecar: None,
        }],
    }
}

#[test]
fn apply_writes_tags_rescans_and_rollback_restores() {
    let base = temp_base("apply");
    let song = base.join("Album").join("01.wav");
    write_wav(&song);
    let db = Db::open(&base.join("library.db")).unwrap();
    let track = crate::scan::read_track(&song, Default::default()).unwrap();
    db.upsert_track(&track).unwrap();
    let path_string = song.to_string_lossy().into_owned();
    db.set_loudness(&path_string, -12.5, 0.7).unwrap();
    db.store_organize_probe_cache(&[crate::db::OrganizeProbeRow {
        path: path_string.clone(),
        size: track.size,
        mtime_ns: 0,
        format: "wav".into(),
        readable: true,
        album: None,
    }])
    .unwrap();
    db.set_vocal_model(
        &path_string,
        crate::api::dto::VocalClass::Vocal,
        0.9,
        "test",
        track.mtime,
        track.size,
    )
    .unwrap();
    let plan = sample_plan(&song);
    let journal_dir = base.join("metadata");
    let journal = apply_plan_blocking(&db, &plan, &journal_dir, Default::default()).unwrap();
    assert_eq!(journal.state, "applied");
    let proof = crate::metadata::probe::probe_file(&song).unwrap();
    assert_eq!(proof.tags.title.as_deref(), Some("Title"));
    let stored = db
        .get_track_by_path(&song.to_string_lossy())
        .unwrap()
        .unwrap();
    assert_eq!(stored.title, "Title");
    assert_eq!(stored.lufs, Some(-12.5));
    assert!(
        !db.organize_probe_cache()
            .unwrap()
            .contains_key(&path_string),
        "metadata rewrite must invalidate organizer tag cache"
    );
    // Metadata rewrite is side-effect-free for vocal classification:
    // the existing model row keeps its class/source/score.
    let vocal = db.vocal_snapshot().unwrap();
    let entry = vocal
        .entries
        .iter()
        .find(|entry| entry.path == path_string)
        .unwrap();
    assert_eq!(entry.class, crate::api::dto::VocalClass::Vocal);
    assert_eq!(entry.source, crate::api::dto::VocalSource::Model);
    assert_eq!(entry.score, Some(0.9));

    let mut loaded = load_journal(&journal_path(&journal_dir, &journal.id).unwrap()).unwrap();
    let outcome =
        rollback_journal_blocking(&db, &mut loaded, &journal_dir, Default::default()).unwrap();
    assert_eq!(outcome.conflicts, 0, "{:?}", loaded.warnings);
    assert_eq!(loaded.state, "rolled_back");
    let proof = crate::metadata::probe::probe_file(&song).unwrap();
    assert!(proof.tags.title.is_none());
    let vocal_after = db.vocal_snapshot().unwrap();
    let entry_after = vocal_after
        .entries
        .iter()
        .find(|entry| entry.path == path_string)
        .unwrap();
    assert_eq!(entry_after.class, crate::api::dto::VocalClass::Vocal);
    assert_eq!(entry_after.source, crate::api::dto::VocalSource::Model);
    assert_eq!(entry_after.score, Some(0.9));
    let stored = db
        .get_track_by_path(&song.to_string_lossy())
        .unwrap()
        .unwrap();
    assert_ne!(stored.title, "Title");
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn rollback_preserves_external_edit_and_reports_conflict() {
    let base = temp_base("cas");
    let song = base.join("Album").join("01.wav");
    write_wav(&song);
    let db = Db::open(&base.join("library.db")).unwrap();
    let journal_dir = base.join("metadata");
    let plan = sample_plan(&song);
    let journal = apply_plan_blocking(&db, &plan, &journal_dir, Default::default()).unwrap();
    let stem = song.with_file_name("01.wav");
    // Simulate an external edit after apply.
    let temp = base.join("external.wav");
    crate::metadata::util::copy_to_temp(&stem, &temp).unwrap();
    let edits = vec![crate::metadata::write::TagEdit {
        field: crate::api::dto::MetadataField::Title,
        value: Some("External".into()),
    }];
    let _ =
        crate::metadata::write::prepare_rewrite(&stem, &temp, "wav", &edits, None, false).unwrap();
    crate::metadata::util::replace_file(&temp, &stem).unwrap();

    let mut loaded = load_journal(&journal_path(&journal_dir, &journal.id).unwrap()).unwrap();
    let outcome =
        rollback_journal_blocking(&db, &mut loaded, &journal_dir, Default::default()).unwrap();
    assert_eq!(outcome.conflicts, 1);
    assert_eq!(loaded.state, "rolling_back");
    assert!(loaded.error.is_some());
    let proof = crate::metadata::probe::probe_file(&song).unwrap();
    assert_eq!(proof.tags.title.as_deref(), Some("External"));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn startup_recovery_rolls_back_interrupted_apply() {
    let base = temp_base("recover");
    let song = base.join("Album").join("01.wav");
    write_wav(&song);
    let db = Db::open(&base.join("library.db")).unwrap();
    let track = crate::scan::read_track(&song, Default::default()).unwrap();
    db.upsert_track(&track).unwrap();
    let plan = sample_plan(&song);
    let journal_dir = base.join("metadata");
    let id = new_journal_id(&journal_dir);
    let mut journal = journal_from_plan(&id, &plan);
    write_journal(&journal_dir, &mut journal).unwrap();
    // Simulate a crash after temp preparation and replacement.
    let temp = temp_file_for(&song, &id, 0);
    let prepared = prepare_planned_rewrite(&song, &temp, &plan.folders[0].files[0]).unwrap();
    journal.files[0].state = "prepared".into();
    journal.files[0].after_hash = Some(prepared.hash.clone());
    write_journal(&journal_dir, &mut journal).unwrap();
    replace_file(&temp, &song).unwrap();

    let job = MetadataJob::with_journal_dir(journal_dir.clone());
    job.recover_blocking(&db, Default::default()).unwrap();
    let proof = crate::metadata::probe::probe_file(&song).unwrap();
    assert!(proof.tags.title.is_none());
    let loaded = load_journal(&journal_path(&journal_dir, &id).unwrap()).unwrap();
    assert_eq!(loaded.state, "rolled_back");
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn partial_rollback_still_rescans_restored_audio() {
    let base = temp_base("partial-rollback-rescan");
    let album = base.join("Album");
    let first = album.join("01.wav");
    let second = album.join("02.wav");
    write_wav(&first);
    write_wav(&second);
    let db = Db::open(&base.join("library.db")).unwrap();
    let mut plan = sample_plan(&first);
    let mut second_plan = sample_plan(&second);
    plan.folders[0]
        .files
        .append(&mut second_plan.folders[0].files);
    let journal_dir = base.join("metadata");
    let journal = apply_plan_blocking(&db, &plan, &journal_dir, Default::default()).unwrap();
    assert_eq!(
        db.get_track_by_path(&first.to_string_lossy())
            .unwrap()
            .unwrap()
            .title,
        "Title"
    );
    assert_eq!(
        db.get_track_by_path(&second.to_string_lossy())
            .unwrap()
            .unwrap()
            .title,
        "Title"
    );

    // Edit only the first file after apply: it must conflict, while the
    // second file is restored and the DB is rescanned for both states.
    let external = base.join("external.wav");
    crate::metadata::util::copy_to_temp(&first, &external).unwrap();
    let edits = vec![crate::metadata::write::TagEdit {
        field: crate::api::dto::MetadataField::Title,
        value: Some("External".into()),
    }];
    assert!(
        crate::metadata::write::prepare_rewrite(&first, &external, "wav", &edits, None, false)
            .is_ok()
    );
    crate::metadata::util::replace_file(&external, &first).unwrap();

    let mut loaded = load_journal(&journal_path(&journal_dir, &journal.id).unwrap()).unwrap();
    let outcome =
        rollback_journal_blocking(&db, &mut loaded, &journal_dir, Default::default()).unwrap();
    assert_eq!(outcome.conflicts, 1);
    assert_eq!(outcome.restored, 1);
    assert_eq!(loaded.state, "rolling_back");
    assert_eq!(
        crate::metadata::probe::probe_file(&first)
            .unwrap()
            .tags
            .title
            .as_deref(),
        Some("External")
    );
    assert!(
        crate::metadata::probe::probe_file(&second)
            .unwrap()
            .tags
            .title
            .is_none()
    );
    assert_eq!(
        db.get_track_by_path(&first.to_string_lossy())
            .unwrap()
            .unwrap()
            .title,
        "External"
    );
    assert_ne!(
        db.get_track_by_path(&second.to_string_lossy())
            .unwrap()
            .unwrap()
            .title,
        "Title"
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn recovery_rolls_back_prepared_sidecar_and_cleans_its_temp() {
    let base = temp_base("recover-sidecar");
    let album = base.join("Album");
    fs::create_dir_all(&album).unwrap();
    let cover = album.join("cover.jpg");
    let song = album.join("01.wav");
    write_wav(&song);
    let mut plan = sample_plan(&song);
    plan.folders[0].files.clear();
    plan.folders[0].sidecar = Some(PlannedSidecar {
        path: cover.to_string_lossy().into_owned(),
        bytes: b"new-cover".to_vec(),
        source: "test".into(),
        hash: crate::metadata::util::hash_bytes(b"new-cover"),
    });
    let db = Db::open(&base.join("library.db")).unwrap();
    let journal_dir = base.join("metadata");
    let id = new_journal_id(&journal_dir);
    let mut journal = journal_from_plan(&id, &plan);
    write_journal(&journal_dir, &mut journal).unwrap();
    journal.files[0].state = "prepared".into();
    journal.phase = Some("sidecar_prepared".into());
    write_journal(&journal_dir, &mut journal).unwrap();
    let temp = temp_sibling(&cover, &format!("{}-0", journal.id));
    fs::write(&temp, b"leftover-sidecar-temp").unwrap();
    // Simulate a crash after rename but before the written checkpoint.
    fs::write(&cover, b"new-cover").unwrap();

    let job = MetadataJob::with_journal_dir(journal_dir.clone());
    job.recover_blocking(&db, Default::default()).unwrap();
    assert!(!cover.exists(), "prepared sidecar should be removed");
    assert!(!temp.exists(), "leftover sidecar temp should be removed");
    let loaded = load_journal(&journal_path(&journal_dir, &id).unwrap()).unwrap();
    assert_eq!(loaded.state, "rolled_back");
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn status_cache_tracks_journal_changes_and_corruption() {
    let base = temp_base("status-cache");
    let dir = base.join("metadata");
    let mut journal = MetadataJournal {
        format: String::new(),
        version: 0,
        checksum: String::new(),
        id: "j1".into(),
        created_at: 1,
        updated_at: 1,
        state: "applying".into(),
        phase: None,
        files: Vec::new(),
        error: None,
        warnings: Vec::new(),
    };
    write_journal(&dir, &mut journal).unwrap();

    let job = MetadataJob::with_journal_dir(dir.clone());
    let status = job.status();
    assert_eq!(
        status.last_journal.as_ref().map(|j| j.state.as_str()),
        Some("applying")
    );
    assert!(status.rollback_journal.is_none());
    assert!(status.last_error.is_none());

    journal.state = "applied".into();
    write_journal(&dir, &mut journal).unwrap();
    let status = job.status();
    assert_eq!(
        status.last_journal.as_ref().map(|j| j.state.as_str()),
        Some("applied")
    );
    assert_eq!(
        status.rollback_journal.as_ref().map(|j| j.state.as_str()),
        Some("applied")
    );

    fs::write(journal_path(&dir, "j1").unwrap(), b"not a journal").unwrap();
    let status = job.status();
    assert!(status.last_journal.is_none());
    assert!(status.rollback_journal.is_none());
    assert!(
        status
            .last_error
            .as_deref()
            .is_some_and(|error| error.contains("损坏")),
        "{status:?}"
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn newer_overlapping_journal_blocks_older_rollback() {
    let base = temp_base("order");
    let a = PathBuf::from("music").join("Album").join("01.wav");
    let older = crate::metadata::journal::MetadataJournal {
        format: "v1vid-metadata-journal".into(),
        version: 1,
        checksum: String::new(),
        id: "older".into(),
        created_at: 1,
        updated_at: 1,
        state: "applied".into(),
        phase: None,
        files: vec![MetadataJournalFile {
            path: a.to_string_lossy().into_owned(),
            kind: "audio".into(),
            format: "wav".into(),
            state: "written".into(),
            before_size: None,
            before_mtime: None,
            before_hash: None,
            after_size: None,
            after_mtime: None,
            after_hash: None,
            changes: Vec::new(),
            cover_added: false,
            cover_hash: None,
            error: None,
            warnings: Vec::new(),
        }],
        error: None,
        warnings: Vec::new(),
    };
    let mut newer = older.clone();
    newer.id = "newer".into();
    newer.created_at = 2;
    assert!(newer_overlapping(&[(base.join("older.json"), older.clone())], &older).is_none());
    let mut newer_rolled = newer.clone();
    newer_rolled.state = "rolled_back".into();
    assert!(
        newer_overlapping(
            &[
                (base.join("older.json"), older.clone()),
                (base.join("newer.json"), newer_rolled),
            ],
            &older
        )
        .is_none()
    );
    assert!(
        newer_overlapping(
            &[
                (base.join("older.json"), older.clone()),
                (base.join("newer.json"), newer),
            ],
            &older
        )
        .is_some()
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn sidecar_rollback_protects_replaced_file() {
    let base = temp_base("sidecar");
    let song = base.join("Album").join("01.wav");
    let cover = base.join("Album").join("cover.jpg");
    write_wav(&song);
    fs::write(&cover, b"user-cover").unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();
    let journal_dir = base.join("metadata");
    let id = new_journal_id(&journal_dir);
    let mut journal = MetadataJournal {
        format: "v1vid-metadata-journal".into(),
        version: 1,
        checksum: String::new(),
        id,
        created_at: 1,
        updated_at: 1,
        state: "applied".into(),
        phase: Some("applied".into()),
        files: vec![MetadataJournalFile {
            path: cover.to_string_lossy().into_owned(),
            kind: "sidecar".into(),
            format: "jpg".into(),
            state: "written".into(),
            before_size: None,
            before_mtime: None,
            before_hash: None,
            after_size: None,
            after_mtime: None,
            after_hash: Some(crate::metadata::util::hash_bytes(b"cover-bytes")),
            changes: Vec::new(),
            cover_added: true,
            cover_hash: None,
            error: None,
            warnings: Vec::new(),
        }],
        error: None,
        warnings: Vec::new(),
    };
    write_journal(&journal_dir, &mut journal).unwrap();
    let outcome =
        rollback_journal_blocking(&db, &mut journal, &journal_dir, Default::default()).unwrap();
    assert_eq!(outcome.conflicts, 1);
    assert_eq!(fs::read(&cover).unwrap(), b"user-cover");
    let _ = fs::remove_dir_all(base);
}

#[test]
fn apply_rejects_stale_plan_and_leaves_file_untouched() {
    let base = temp_base("stale");
    let song = base.join("Album").join("01.wav");
    write_wav(&song);
    let db = Db::open(&base.join("library.db")).unwrap();
    let track = crate::scan::read_track(&song, Default::default()).unwrap();
    db.upsert_track(&track).unwrap();
    let plan = sample_plan(&song);
    let journal_dir = base.join("metadata");
    // An external writer changes the file after preview.
    let external = base.join("external.wav");
    crate::metadata::util::copy_to_temp(&song, &external).unwrap();
    let out = base.join("external-out.wav");
    crate::metadata::write::prepare_rewrite(
        &external,
        &out,
        "wav",
        &[crate::metadata::write::TagEdit {
            field: crate::api::dto::MetadataField::Title,
            value: Some("External".into()),
        }],
        None,
        false,
    )
    .unwrap();
    crate::metadata::util::replace_file(&out, &song).unwrap();
    let error = apply_plan_blocking(&db, &plan, &journal_dir, Default::default()).unwrap_err();
    assert!(error.to_string().contains("重新预览"), "{error}");
    let proof = crate::metadata::probe::probe_file(&song).unwrap();
    assert_eq!(proof.tags.title.as_deref(), Some("External"));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn sidecar_apply_and_rollback_restores_directory() {
    let base = temp_base("sidecar-ok");
    let song = base.join("Album").join("01.wav");
    let cover = base.join("Album").join("cover.jpg");
    write_wav(&song);
    let db = Db::open(&base.join("library.db")).unwrap();
    let track = crate::scan::read_track(&song, Default::default()).unwrap();
    db.upsert_track(&track).unwrap();
    let plan = BuiltMetadataPlan {
        public: MetadataPlan {
            token: "token".into(),
            options: Default::default(),
            summary: Default::default(),
            entries: Vec::new(),
        },
        folders: vec![PlannedFolder {
            folder: base.join("Album").to_string_lossy().into_owned(),
            files: Vec::new(),
            sidecar: Some(PlannedSidecar {
                path: cover.to_string_lossy().into_owned(),
                bytes: b"cover-bytes".to_vec(),
                source: "test".into(),
                hash: crate::metadata::util::hash_bytes(b"cover-bytes"),
            }),
        }],
    };
    let journal_dir = base.join("metadata");
    let journal = apply_plan_blocking(&db, &plan, &journal_dir, Default::default()).unwrap();
    assert_eq!(journal.state, "applied");
    assert_eq!(fs::read(&cover).unwrap(), b"cover-bytes");
    let mut loaded = load_journal(&journal_path(&journal_dir, &journal.id).unwrap()).unwrap();
    let outcome =
        rollback_journal_blocking(&db, &mut loaded, &journal_dir, Default::default()).unwrap();
    assert_eq!(outcome.conflicts, 0);
    assert!(!cover.exists());
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn large_cover_sidecar_over_64k_applies_and_rolls_back() {
    let base = temp_base("sidecar-large");
    let album = base.join("Album");
    fs::create_dir_all(&album).unwrap();
    let song = album.join("01.wav");
    let cover = album.join("cover.jpg");
    write_wav(&song);
    // Cross the 64 KiB streaming-hash chunk boundary to catch
    // hash_bytes/hash_file mismatch regressions.
    let mut bytes = vec![0xFF, 0xD8];
    bytes.extend(std::iter::repeat_n(0xABu8, 70 * 1024));
    let hash = crate::metadata::util::hash_bytes(&bytes);
    assert_eq!(
        hash,
        crate::metadata::util::hash_file(&{
            let p = base.join("cover-source.jpg");
            fs::write(&p, &bytes).unwrap();
            p
        })
        .unwrap()
    );
    let db = Db::open(&base.join("library.db")).unwrap();
    let track = crate::scan::read_track(&song, Default::default()).unwrap();
    db.upsert_track(&track).unwrap();
    let plan = BuiltMetadataPlan {
        public: MetadataPlan {
            token: "token".into(),
            options: Default::default(),
            summary: Default::default(),
            entries: Vec::new(),
        },
        folders: vec![PlannedFolder {
            folder: album.to_string_lossy().into_owned(),
            files: Vec::new(),
            sidecar: Some(PlannedSidecar {
                path: cover.to_string_lossy().into_owned(),
                bytes: bytes.clone(),
                source: "test-large".into(),
                hash,
            }),
        }],
    };
    let journal_dir = base.join("metadata");
    let journal = apply_plan_blocking(&db, &plan, &journal_dir, Default::default()).unwrap();
    assert_eq!(journal.state, "applied");
    assert!(journal.error.is_none(), "{:?}", journal.error);
    assert_eq!(fs::read(&cover).unwrap(), bytes);
    let mut loaded = load_journal(&journal_path(&journal_dir, &journal.id).unwrap()).unwrap();
    let outcome =
        rollback_journal_blocking(&db, &mut loaded, &journal_dir, Default::default()).unwrap();
    assert_eq!(outcome.conflicts, 0);
    assert_eq!(outcome.errors, 0);
    assert!(!cover.exists());
    assert_eq!(loaded.state, "rolled_back");
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn progress_state_is_visible_and_cleared_after_inventory() {
    let base = temp_base("progress-state");
    let job = MetadataJob::with_journal_dir(base.join("metadata"));
    job.begin_progress("inventory");
    let status = job.status();
    assert_eq!(status.operation.as_deref(), Some("inventory"));
    assert!(!status.running);
    assert_eq!(status.total, 0);
    assert_eq!(status.done, 0);
    job.update_progress(
        "inventory",
        crate::metadata::plan::ProgressUpdate {
            done: 85,
            total: 200,
            stage_done: 2,
            stage_total: 8,
            current: "盘点标签 2/8".into(),
        },
    );
    let status = job.status();
    assert_eq!(status.operation.as_deref(), Some("inventory"));
    assert_eq!(status.done, 85);
    assert_eq!(status.total, 200);
    assert_eq!(status.stage_done, 2);
    assert_eq!(status.stage_total, 8);
    assert_eq!(status.current.as_deref(), Some("盘点标签 2/8"));
    job.update_progress(
        "other",
        crate::metadata::plan::ProgressUpdate {
            done: 200,
            total: 200,
            stage_done: 1,
            stage_total: 1,
            current: "ignored".into(),
        },
    );
    assert_eq!(job.status().done, 85);
    job.end_progress("inventory");
    let status = job.status();
    assert!(status.operation.is_none());
    assert_eq!(status.total, 0);
    assert_eq!(status.done, 0);
    let _ = fs::remove_dir_all(&base);
}

fn wait_plan(job: &MetadataJob) {
    for _ in 0..500 {
        if !job.planning() && !job.status().planning {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("plan job did not finish");
}

fn wait_running(job: &MetadataJob) {
    for _ in 0..500 {
        if !job.running() && !job.status().running {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("metadata job did not finish");
}

#[test]
fn async_plan_apply_and_rollback_complete_metadata_on_disk() {
    let base = temp_base("e2e");
    let root = base.join("music");
    let album = root.join("Artist").join("Album");
    let first = album.join("01 - First Song.wav");
    let second = album.join("02 - Second Song.wav");
    write_wav(&first);
    write_wav(&second);
    let png = include_bytes!("../../../../../assets/icon/v1vid-16.png");
    fs::write(album.join("cover.png"), png).unwrap();
    let db = Arc::new(Db::open(&base.join("library.db")).unwrap());
    for song in [&first, &second] {
        let track = crate::scan::read_track(song, Default::default()).unwrap();
        db.upsert_track(&track).unwrap();
    }
    let journal_dir = base.join("metadata");
    let job = MetadataJob::with_journal_dir(journal_dir.clone());
    let client = OnlineClient::new(base.join("cache"));
    assert!(job.start_plan(
        db.clone(),
        vec![root.clone()],
        crate::api::dto::MetadataPlanOptions::default(),
        client,
    ));
    wait_plan(&job);
    let plan = job.take_plan_result().expect("plan result");
    assert_eq!(plan.summary.changed_files, 2, "{plan:?}");
    assert_eq!(plan.summary.covers, 2, "{plan:?}");
    let token = plan.token.clone();

    let built = job
        .plan_for_token(&token)
        .expect("built plan kept for token");
    assert!(job.start_apply(db.clone(), built, Default::default()));
    wait_running(&job);
    let status = job.status();
    assert!(status.last_error.is_none(), "{status:?}");
    assert_eq!(status.changed, 2);
    for song in [&first, &second] {
        let proof = crate::metadata::probe::probe_file(song).unwrap();
        assert!(proof.tags.title.is_some(), "{proof:?}");
        assert_eq!(proof.tags.album.as_deref(), Some("Album"));
        assert_eq!(proof.tags.artist.as_deref(), Some("Artist"));
        assert!(proof.has_cover, "cover not embedded in {}", song.display());
        let path = song.to_string_lossy();
        let stored = db.get_track_by_path(&path).unwrap().unwrap();
        assert!(stored.title.contains("Song"), "{stored:?}");
    }

    assert!(
        job.start_rollback(db.clone(), None, Default::default())
            .unwrap()
    );
    wait_running(&job);
    let status = job.status();
    assert!(status.last_error.is_none(), "{status:?}");
    for song in [&first, &second] {
        let proof = crate::metadata::probe::probe_file(song).unwrap();
        assert!(proof.tags.title.is_none(), "{proof:?}");
        assert!(proof.tags.album.is_none(), "{proof:?}");
        assert!(!proof.has_cover, "cover survived rollback");
    }
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn pending_journal_blocks_new_apply() {
    let base = temp_base("pending");
    let song = base.join("Album").join("01.wav");
    write_wav(&song);
    let db = Db::open(&base.join("library.db")).unwrap();
    let plan = sample_plan(&song);
    let journal_dir = base.join("metadata");
    let id = new_journal_id(&journal_dir);
    let mut pending = journal_from_plan(&id, &plan);
    pending.state = "applying".into();
    write_journal(&journal_dir, &mut pending).unwrap();
    let job = MetadataJob::with_journal_dir(journal_dir);
    let started = job.start_apply(Arc::new(db), plan, Default::default());
    assert!(!started);
    let status = job.status();
    assert!(status.last_error.unwrap_or_default().contains("未完成"));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn corrupt_journal_blocks_apply_and_rollback_with_error() {
    let base = temp_base("corrupt-block");
    let song = base.join("Album").join("01.wav");
    write_wav(&song);
    let db = Db::open(&base.join("library.db")).unwrap();
    let plan = sample_plan(&song);
    let journal_dir = base.join("metadata");
    fs::create_dir_all(&journal_dir).unwrap();
    fs::write(journal_dir.join("broken.json"), b"{not json").unwrap();
    let job = MetadataJob::with_journal_dir(journal_dir);
    assert!(!job.start_apply(Arc::new(db), plan, Default::default()));
    let error = job.status().last_error.unwrap_or_default();
    assert!(error.contains("损坏"), "{error}");
    let db = Db::open(&base.join("library.db")).unwrap();
    let error = job
        .start_rollback(Arc::new(db), None, Default::default())
        .unwrap_err();
    assert!(error.to_string().contains("损坏"), "{error}");
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn recovery_cleans_leftover_temp_and_restores_untouched_file() {
    let base = temp_base("recovery-temp");
    let song = base.join("Album").join("01.wav");
    write_wav(&song);
    let db = Db::open(&base.join("library.db")).unwrap();
    let plan = sample_plan(&song);
    let journal_dir = base.join("metadata");
    let id = new_journal_id(&journal_dir);
    let mut journal = journal_from_plan(&id, &plan);
    write_journal(&journal_dir, &mut journal).unwrap();
    let temp = temp_file_for(&song, &id, 0);
    fs::write(&temp, b"leftover temp").unwrap();
    let job = MetadataJob::with_journal_dir(journal_dir.clone());
    job.recover_blocking(&db, Default::default()).unwrap();
    assert!(!temp.exists(), "leftover temp file was not cleaned");
    let proof = crate::metadata::probe::probe_file(&song).unwrap();
    assert!(proof.tags.title.is_none());
    let loaded = load_journal(&journal_path(&journal_dir, &id).unwrap()).unwrap();
    assert_eq!(loaded.state, "rolled_back");
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn existing_sidecar_fails_but_audio_is_still_written_and_rolls_back() {
    let base = temp_base("sidecar-existing");
    let song = base.join("Album").join("01.wav");
    let cover = base.join("Album").join("cover.jpg");
    write_wav(&song);
    fs::write(&cover, b"user-cover").unwrap();
    let db = Arc::new(Db::open(&base.join("library.db")).unwrap());
    let track = crate::scan::read_track(&song, Default::default()).unwrap();
    db.upsert_track(&track).unwrap();
    let mut plan = sample_plan(&song);
    plan.folders[0].sidecar = Some(PlannedSidecar {
        path: cover.to_string_lossy().into_owned(),
        bytes: b"new-cover".to_vec(),
        source: "test".into(),
        hash: crate::metadata::util::hash_bytes(b"new-cover"),
    });
    let journal_dir = base.join("metadata");
    let job = MetadataJob::with_journal_dir(journal_dir);
    assert!(job.start_apply(db.clone(), plan, Default::default()));
    wait_running(&job);
    let status = job.status();
    let error = status.last_error.clone().unwrap_or_default();
    assert!(
        error.contains("写入封面失败")
            && error.contains("cover.jpg")
            && error.contains("目标文件已存在")
            && error.contains("已成功写入"),
        "{status:?}"
    );
    assert_eq!(status.errors, 1, "{status:?}");
    assert_eq!(status.changed, 1, "{status:?}");
    assert_eq!(fs::read(&cover).unwrap(), b"user-cover");
    let proof = crate::metadata::probe::probe_file(&song).unwrap();
    assert_eq!(
        proof.tags.title.as_deref(),
        Some("Title"),
        "audio should still be written when only its sidecar fails"
    );
    let journal = status.last_journal.as_ref().unwrap();
    assert_eq!(journal.state, "applied");
    assert_eq!(journal.failed, 1, "{journal:?}");
    assert_eq!(journal.failures.len(), 1, "{journal:?}");
    assert!(journal.failures[0].path.ends_with("cover.jpg"));
    assert!(journal.failures[0].error.contains("目标文件已存在"));

    assert!(job.start_rollback(db, None, Default::default()).unwrap());
    wait_running(&job);
    let status = job.status();
    assert!(status.last_error.is_none(), "{status:?}");
    let proof = crate::metadata::probe::probe_file(&song).unwrap();
    assert!(proof.tags.title.is_none(), "audio was not rolled back");
    assert_eq!(fs::read(&cover).unwrap(), b"user-cover");
    assert_eq!(
        status
            .last_journal
            .as_ref()
            .map(|journal| journal.state.as_str()),
        Some("rolled_back")
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn flac_with_only_track_total_applies_track_number_and_rolls_back() {
    use lofty::config::WriteOptions;
    use lofty::file::TaggedFileExt;
    use lofty::tag::{ItemKey, Tag, TagExt};

    let base = temp_base("flac-total-e2e");
    let root = base.join("music");
    let album = root.join("Artist").join("Album");
    fs::create_dir_all(&album).unwrap();
    let song = album.join("01 - Track.flac");
    fs::write(
        &song,
        include_bytes!("../../../tests/fixtures/tag_test.flac"),
    )
    .unwrap();
    {
        let tagged = lofty::read_from_path(&song).unwrap();
        let tag_type = tagged.primary_tag_type();
        let mut tag = tagged
            .primary_tag()
            .cloned()
            .unwrap_or_else(|| Tag::new(tag_type));
        tag.remove_key(ItemKey::TrackNumber);
        tag.insert_text(ItemKey::TrackTotal, "12".into());
        tag.save_to_path(&song, WriteOptions::default()).unwrap();
    }
    let before = crate::metadata::probe::probe_file(&song).unwrap();
    assert!(before.tags.track_no.is_none(), "{:?}", before.tags);
    let db = Arc::new(Db::open(&base.join("library.db")).unwrap());
    let track = crate::scan::read_track(&song, Default::default()).unwrap();
    db.upsert_track(&track).unwrap();
    let job = MetadataJob::with_journal_dir(base.join("metadata"));
    let client = OnlineClient::new(base.join("cache"));
    assert!(job.start_plan(
        db.clone(),
        vec![root.clone()],
        crate::api::dto::MetadataPlanOptions::default(),
        client,
    ));
    wait_plan(&job);
    let plan = job.take_plan_result().unwrap();
    let token = plan.token.clone();
    let built = job.plan_for_token(&token).unwrap();
    assert!(job.start_apply(db.clone(), built, Default::default()));
    wait_running(&job);
    let status = job.status();
    assert!(status.last_error.is_none(), "{status:?}");
    assert_eq!(status.changed, 1);
    let proof = crate::metadata::probe::probe_file(&song).unwrap();
    assert_eq!(
        proof.tags.track_no.as_deref(),
        Some("1/12"),
        "{:?}",
        proof.tags
    );
    assert!(job.start_rollback(db, None, Default::default()).unwrap());
    wait_running(&job);
    let status = job.status();
    assert!(status.last_error.is_none(), "{status:?}");
    let proof = crate::metadata::probe::probe_file(&song).unwrap();
    assert!(proof.tags.track_no.is_none(), "{:?}", proof.tags);
    assert_eq!(proof.tags.track_total.as_deref(), Some("12"));
    let _ = fs::remove_dir_all(&base);
}

#[cfg(unix)]
#[test]
fn read_only_file_fails_but_other_files_still_written_and_rollback_restores() {
    use std::os::unix::fs::PermissionsExt;

    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let base = temp_base("readonly");
    let root = base.join("music");
    let album = root.join("Artist").join("Album");
    let first = album.join("01 - First.wav");
    let second = album.join("02 - Second.wav");
    write_wav(&first);
    write_wav(&second);
    let db = Arc::new(Db::open(&base.join("library.db")).unwrap());
    for song in [&first, &second] {
        let track = crate::scan::read_track(song, Default::default()).unwrap();
        db.upsert_track(&track).unwrap();
    }
    fs::set_permissions(&second, fs::Permissions::from_mode(0o444)).unwrap();
    let second_bytes = fs::read(&second).unwrap();
    let job = MetadataJob::with_journal_dir(base.join("metadata"));
    let client = OnlineClient::new(base.join("cache"));
    assert!(job.start_plan(
        db.clone(),
        vec![root],
        crate::api::dto::MetadataPlanOptions::default(),
        client,
    ));
    wait_plan(&job);
    let plan = job.take_plan_result().unwrap();
    let token = plan.token.clone();
    let built = job.plan_for_token(&token).unwrap();
    assert!(job.start_apply(db.clone(), built, Default::default()));
    wait_running(&job);
    let status = job.status();
    let error = status.last_error.clone().unwrap_or_default();
    assert_eq!(status.errors, 1, "{status:?}");
    assert_eq!(status.changed, 1, "{status:?}");
    assert!(
        error.contains("02 - Second.wav")
            && error.contains("生成写入副本失败")
            && (error.contains("Permission denied") || error.contains("权限")),
        "failure must name the file, step and OS error: {error}"
    );
    let journal = status.last_journal.as_ref().unwrap();
    assert_eq!(journal.state, "applied");
    assert_eq!(journal.failed, 1, "{journal:?}");
    assert_eq!(journal.failures.len(), 1, "{journal:?}");
    assert!(journal.failures[0].path.contains("02 - Second.wav"));
    assert!(
        crate::metadata::probe::probe_file(&first)
            .unwrap()
            .tags
            .title
            .is_some(),
        "first file should stay written instead of aborting the whole apply"
    );
    assert!(cancel_none_title(&second));
    assert_eq!(fs::read(&second).unwrap(), second_bytes);

    assert!(job.start_rollback(db, None, Default::default()).unwrap());
    wait_running(&job);
    let status = job.status();
    assert!(status.last_error.is_none(), "{status:?}");
    assert_eq!(
        status
            .last_journal
            .as_ref()
            .map(|journal| journal.state.as_str()),
        Some("rolled_back"),
        "{status:?}"
    );
    assert!(
        cancel_none_title(&first),
        "first file was not restored during explicit rollback"
    );
    assert!(cancel_none_title(&second));
    assert_eq!(fs::read(&second).unwrap(), second_bytes);
    let _ = fs::set_permissions(&second, fs::Permissions::from_mode(0o644));
    let _ = fs::remove_dir_all(&base);
}

#[cfg(unix)]
fn cancel_none_title(path: &Path) -> bool {
    crate::metadata::probe::probe_file(path)
        .ok()
        .is_some_and(|proof| proof.tags.title.is_none())
}

#[test]
fn all_supported_fixture_formats_complete_and_roll_back_through_job() {
    let base = temp_base("all-formats");
    let root = base.join("music");
    let album = root.join("Artist").join("Album");
    fs::create_dir_all(&album).unwrap();
    fs::write(
        album.join("cover.png"),
        include_bytes!("../../../../../assets/icon/v1vid-16.png"),
    )
    .unwrap();
    let formats: &[(&str, &[u8])] = &[
        (
            "flac",
            include_bytes!("../../../tests/fixtures/tag_test.flac"),
        ),
        (
            "mp3",
            include_bytes!("../../../tests/fixtures/tag_test.mp3"),
        ),
        (
            "m4a",
            include_bytes!("../../../tests/fixtures/tag_test.m4a"),
        ),
        (
            "opus",
            include_bytes!("../../../tests/fixtures/opus_quad.opus"),
        ),
    ];
    let mut paths = Vec::new();
    for (index, (format, bytes)) in formats.iter().enumerate() {
        let path = album.join(format!("{:02} - Fixture {format}.{format}", index + 1));
        fs::write(&path, bytes).unwrap();
        paths.push(path);
    }
    let wav = album.join("05 - Fixture wav.wav");
    write_wav(&wav);
    paths.push(wav);
    let db = Arc::new(Db::open(&base.join("library.db")).unwrap());
    for path in &paths {
        let track = crate::scan::read_track(path, Default::default()).unwrap();
        db.upsert_track(&track).unwrap();
    }
    let job = MetadataJob::with_journal_dir(base.join("metadata"));
    let client = OnlineClient::new(base.join("cache"));
    assert!(job.start_plan(
        db.clone(),
        vec![root],
        crate::api::dto::MetadataPlanOptions::default(),
        client,
    ));
    wait_plan(&job);
    let plan = job.take_plan_result().unwrap();
    assert_eq!(plan.summary.changed_files, 5, "{plan:?}");
    let token = plan.token.clone();
    let built = job.plan_for_token(&token).unwrap();
    assert!(job.start_apply(db.clone(), built, Default::default()));
    wait_running(&job);
    let status = job.status();
    assert!(status.last_error.is_none(), "{status:?}");
    assert_eq!(status.changed, 5);
    for path in &paths {
        let proof = crate::metadata::probe::probe_file(path).unwrap();
        assert!(proof.tags.title.is_some(), "{}", path.display());
        assert!(proof.tags.album.is_some(), "{}", path.display());
        assert!(proof.has_cover, "{}", path.display());
    }
    assert!(job.start_rollback(db, None, Default::default()).unwrap());
    wait_running(&job);
    let status = job.status();
    assert!(status.last_error.is_none(), "{status:?}");
    for path in &paths {
        let proof = crate::metadata::probe::probe_file(path).unwrap();
        assert!(proof.tags.title.is_none(), "{}", path.display());
        assert!(proof.tags.album.is_none(), "{}", path.display());
        assert!(!proof.has_cover, "{}", path.display());
    }
    let _ = fs::remove_dir_all(&base);
}
