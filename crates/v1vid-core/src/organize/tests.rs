use super::*;
use crate::api::dto::OrganizeAction;
use crate::db::Db;
use crate::model::Track;

fn temp_root(name: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!(
        "v1vid-organize-{}-{}-{}",
        name,
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).unwrap();
    base
}

fn joined(parts: &[&str]) -> String {
    let mut path = PathBuf::new();
    for part in parts {
        path.push(part);
    }
    path.to_string_lossy().into_owned()
}

fn canonical_text(path: &Path) -> String {
    fs::canonicalize(path)
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

fn write_test_flac(path: &Path) {
    fs::write(path, include_bytes!("../../tests/fixtures/tag_test.flac")).unwrap();
}

fn write_test_flac_with_album(path: &Path, album: &str) {
    write_test_flac(path);
    let temp = crate::metadata::util::temp_sibling(path, "organize-test-tag");
    crate::metadata::write::rewrite_album_tag(path, &temp, "flac", Some(album)).unwrap();
    crate::metadata::util::replace_file(&temp, path).unwrap();
}

fn write_test_wav(path: &Path) {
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

fn add_track(db: &Db, path: &Path, title: &str, media: Option<&Path>) -> Track {
    let meta = fs::metadata(path).unwrap();
    let track = Track {
        path: if let Some(media) = media {
            format!("{}#cue1", media.to_string_lossy())
        } else {
            path.to_string_lossy().into_owned()
        },
        title: title.into(),
        artist: "Artist".into(),
        album: "Album".into(),
        duration_ms: 180_000,
        size: meta.len(),
        mtime: meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs() as i64)
            .unwrap_or(0),
        media_path: media.map(|media| media.to_string_lossy().into_owned()),
        ..Track::default()
    };
    db.upsert_track(&track).unwrap();
    track
}

fn set_model_class(db: &Db, track: &Track, class: VocalClass) {
    db.set_vocal_model(
        &track.path,
        class,
        0.8,
        "musicnn-mtt-v1",
        track.mtime,
        track.size,
    )
    .unwrap();
}

fn journal_from_plan(built: &BuiltPlan, id: &str) -> OrganizeJournal {
    let parts = built_journal_parts(built);
    OrganizeJournal {
        format: JOURNAL_FORMAT.into(),
        version: JOURNAL_VERSION,
        checksum: String::new(),
        id: id.into(),
        operation_id: String::new(),
        batch_index: None,
        batch_total: None,
        created_at: 1,
        updated_at: 1,
        state: "applying".into(),
        phase: Some("prepared".into()),
        files: parts.files,
        tracks: parts.tracks,
        albums: parts.albums,
        album_deletes: parts.album_deletes,
        tags: parts.tags,
        bytes: parts.bytes,
        error: None,
        warnings: Vec::new(),
        cleanup_dirs: parts.cleanup_dirs,
        rollback_cleanup_dirs: parts.rollback_cleanup_dirs,
        manifests: built.reference_manifests.clone(),
        reference_relocates: built.reference_relocates.clone(),
    }
}

fn test_journal(id: &str, files: Vec<JournalFile>, tracks: Vec<TrackPathMove>) -> OrganizeJournal {
    OrganizeJournal {
        format: JOURNAL_FORMAT.into(),
        version: JOURNAL_VERSION,
        checksum: String::new(),
        id: id.into(),
        operation_id: String::new(),
        batch_index: None,
        batch_total: None,
        created_at: 1,
        updated_at: 1,
        state: "applied".into(),
        phase: Some("applied".into()),
        files,
        tracks,
        albums: Vec::new(),
        album_deletes: Vec::new(),
        tags: Vec::new(),
        bytes: 0,
        error: None,
        warnings: Vec::new(),
        cleanup_dirs: Vec::new(),
        rollback_cleanup_dirs: Vec::new(),
        manifests: Vec::new(),
        reference_relocates: Vec::new(),
    }
}

#[test]
fn plan_apply_and_rollback_move_plain_files_and_update_paths() {
    let base = temp_root("plain");
    let root = base.join("music");
    let album = root.join("Album");
    fs::create_dir_all(&album).unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();

    let song = album.join("song.flac");
    fs::write(&song, b"audio-one").unwrap();
    fs::write(album.join("song.lrc"), b"[00:01.00]hi\n").unwrap();
    let inst_dir = root.join("Other");
    fs::create_dir_all(&inst_dir).unwrap();
    let inst = inst_dir.join("inst.flac");
    fs::write(&inst, b"audio-two").unwrap();

    let song_track = Track {
        path: song.to_string_lossy().into_owned(),
        title: "Song".into(),
        artist: "Artist".into(),
        album: "Album".into(),
        size: fs::metadata(&song).unwrap().len(),
        mtime: 1,
        ..Track::default()
    };
    db.upsert_track(&song_track).unwrap();
    set_model_class(&db, &song_track, VocalClass::Vocal);
    let inst_track = Track {
        path: inst.to_string_lossy().into_owned(),
        title: "Inst".into(),
        artist: "Artist".into(),
        album: "Other".into(),
        size: fs::metadata(&inst).unwrap().len(),
        mtime: 1,
        ..Track::default()
    };
    db.upsert_track(&inst_track).unwrap();

    let playlist = db.create_playlist("List").unwrap();
    db.set_playlist_items(
        playlist,
        &[song_track.path.clone(), inst_track.path.clone()],
    )
    .unwrap();

    let built = build_plan(
        &db,
        std::slice::from_ref(&root),
        PlaybackStatus::Stopped,
        None,
    )
    .unwrap();
    assert_eq!(built.public.summary.movable, 2);
    assert_eq!(built.public.summary.conflicts, 0);
    let song_entry = built
        .public
        .entries
        .iter()
        .find(|entry| entry.source == song_track.path)
        .unwrap();
    assert_eq!(song_entry.action, OrganizeAction::Move);
    assert_eq!(song_entry.category, CATEGORY_VOCAL);
    assert_eq!(
        song_entry.target,
        root.join("人声")
            .join("Album")
            .join("song.flac")
            .to_string_lossy()
    );
    assert_eq!(song_entry.companions.len(), 1);
    let inst_entry = built
        .public
        .entries
        .iter()
        .find(|entry| entry.source == inst_track.path)
        .unwrap();
    assert_eq!(inst_entry.category, CATEGORY_UNKNOWN);

    let journal_dir = base.join("journals");
    let journal = journal_from_plan(&built, "apply-1");
    write_journal(&journal_dir, &journal).unwrap();
    run_apply(&db, None, &journal_dir, &journal).unwrap();

    let song_target = root.join("人声").join("Album").join("song.flac");
    assert!(song_target.is_file());
    assert!(!song.exists());
    assert!(root.join("人声").join("Album").join("song.lrc").is_file());
    assert!(!album.join("song.lrc").exists());
    let inst_target = root.join("未判定").join("Other").join("inst.flac");
    assert!(inst_target.is_file());
    assert!(!inst.exists());

    assert!(db.get_track_by_path(&song_track.path).unwrap().is_none());
    let moved = db
        .get_track_by_path(&song_target.to_string_lossy())
        .unwrap()
        .expect("moved track row");
    assert_eq!(moved.title, "Song");
    let vocal = db.vocal_snapshot().unwrap();
    assert!(vocal.entries.iter().any(|entry| {
        entry.path == song_target.to_string_lossy() && entry.class == VocalClass::Vocal
    }));
    let items = db.playlist_items(playlist).unwrap();
    let paths: Vec<&str> = items.iter().map(|(path, _)| path.as_str()).collect();
    assert_eq!(
        paths,
        [
            song_target.to_string_lossy().as_ref(),
            inst_target.to_string_lossy().as_ref()
        ]
    );

    let delta = db.library_sync(1).unwrap();
    assert!(delta.removed.contains(&song_track.path));
    assert!(delta.removed.contains(&inst_track.path));
    let new_paths: Vec<&str> = delta.snapshot.rows().map(|row| row.path()).collect();
    assert!(new_paths.contains(&song_target.to_string_lossy().as_ref()));

    let journal_path = journal_path(&journal_dir, "apply-1");
    let applied = load_journal(&journal_path).unwrap();
    assert_eq!(applied.state, "applied");
    let (last, rollback) = journal_summaries(&journal_dir);
    assert_eq!(
        last.as_ref().map(|summary| summary.state.as_str()),
        Some("applied")
    );
    assert_eq!(
        rollback.as_ref().map(|summary| summary.id.as_str()),
        Some("apply-1")
    );
    run_rollback(&db, None, &journal_path, &applied, None).unwrap();
    assert!(song.is_file());
    assert!(!song_target.exists());
    assert!(album.join("song.lrc").is_file());
    assert!(inst.is_file());
    assert!(!inst_target.exists());
    assert!(db.get_track_by_path(&song_track.path).unwrap().is_some());
    let items = db.playlist_items(playlist).unwrap();
    let paths: Vec<&str> = items.iter().map(|(path, _)| path.as_str()).collect();
    assert_eq!(paths, [song_track.path.as_str(), inst_track.path.as_str()]);
    let rolled = load_journal(&journal_path).unwrap();
    assert_eq!(rolled.state, "rolled_back");
    let (last, rollback) = journal_summaries(&journal_dir);
    assert_eq!(
        last.as_ref().map(|summary| summary.state.as_str()),
        Some("rolled_back")
    );
    assert!(rollback.is_none());

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn cue_media_moves_as_a_group_with_its_sheet_and_spans() {
    let base = temp_root("cue");
    let root = base.join("music");
    fs::create_dir_all(&root).unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();

    let media = root.join("album.wv");
    fs::write(&media, b"wavpack-data").unwrap();
    fs::write(
        root.join("album.cue"),
        "FILE \"album.wv\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"One\"\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    TITLE \"Two\"\n    INDEX 01 01:00:00\n",
    )
    .unwrap();
    fs::write(root.join("album.lrc"), b"[00:01.00]hi\n").unwrap();
    let meta = fs::metadata(&media).unwrap();
    let media_text = media.to_string_lossy().into_owned();
    let mut spans = Vec::new();
    for (index, title) in ["One", "Two"].into_iter().enumerate() {
        let track = Track {
            path: format!("{media_text}#cue{}", index + 1),
            title: title.into(),
            artist: "Artist".into(),
            album: "Album".into(),
            duration_ms: 60_000,
            size: meta.len(),
            mtime: 1,
            media_path: Some(media_text.clone()),
            cue_start_ms: Some(index as u64 * 60_000),
            cue_end_ms: Some((index as u64 + 1) * 60_000),
            ..Track::default()
        };
        db.upsert_track(&track).unwrap();
        set_model_class(&db, &track, VocalClass::Vocal);
        spans.push(track);
    }

    let built = build_plan(
        &db,
        std::slice::from_ref(&root),
        PlaybackStatus::Stopped,
        None,
    )
    .unwrap();
    assert_eq!(built.public.summary.movable, 1);
    let entry = &built.public.entries[0];
    assert_eq!(entry.action, OrganizeAction::Move);
    assert_eq!(entry.tracks, 2);
    assert_eq!(entry.companions.len(), 2);
    assert_eq!(
        entry.target,
        root.join("人声").join("album.wv").to_string_lossy()
    );

    let journal_dir = base.join("journals");
    let journal = journal_from_plan(&built, "cue-1");
    write_journal(&journal_dir, &journal).unwrap();
    run_apply(&db, None, &journal_dir, &journal).unwrap();

    assert!(root.join("人声").join("album.wv").is_file());
    assert!(root.join("人声").join("album.cue").is_file());
    assert!(root.join("人声").join("album.lrc").is_file());
    assert!(!media.exists());
    let new_media = root
        .join("人声")
        .join("album.wv")
        .to_string_lossy()
        .into_owned();
    assert!(db.get_track_by_path(&spans[0].path).unwrap().is_none());
    let new_span = db
        .get_track_by_path(&format!("{new_media}#cue1"))
        .unwrap()
        .expect("moved span row");
    assert_eq!(new_span.media_path.as_deref(), Some(new_media.as_str()));
    assert_eq!(new_span.cue_start_ms, Some(0));

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn metadata_change_does_not_invalidate_classification_and_active_playback_skips() {
    let base = temp_root("skip");
    let root = base.join("music");
    fs::create_dir_all(&root).unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();
    let file = root.join("song.flac");
    fs::write(&file, b"audio").unwrap();
    let track = add_track(&db, &file, "Song", None);
    set_model_class(&db, &track, VocalClass::Vocal);
    // Metadata/tag rewrite changes file size/mtime, not the classification.
    let mut rewritten = track.clone();
    rewritten.mtime = track.mtime + 1;
    rewritten.size = track.size + 128;
    db.upsert_track(&rewritten).unwrap();

    let built = build_plan(
        &db,
        std::slice::from_ref(&root),
        PlaybackStatus::Stopped,
        None,
    )
    .unwrap();
    assert_eq!(built.public.summary.movable, 1);
    assert_eq!(built.public.entries[0].action, OrganizeAction::Move);
    assert_eq!(built.public.entries[0].class, Some(VocalClass::Vocal));

    let active = build_plan(
        &db,
        std::slice::from_ref(&root),
        PlaybackStatus::Playing,
        Some(&track),
    )
    .unwrap();
    assert!(active.public.entries[0].action == OrganizeAction::Skip);

    // Mixed CUE classifications skip the whole media.
    let media = root.join("album.wv");
    fs::write(&media, b"audio").unwrap();
    fs::write(
        root.join("album.cue"),
        "FILE \"album.wv\" WAVE\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    INDEX 01 01:00:00\n",
    )
    .unwrap();
    let media_text = media.to_string_lossy().into_owned();
    let mut cue_tracks = Vec::new();
    for (index, class) in [VocalClass::Vocal, VocalClass::Instrumental]
        .into_iter()
        .enumerate()
    {
        let cue_track = Track {
            path: format!("{media_text}#cue{}", index + 1),
            size: fs::metadata(&media).unwrap().len(),
            mtime: 1,
            media_path: Some(media_text.clone()),
            ..Track::default()
        };
        db.upsert_track(&cue_track).unwrap();
        set_model_class(&db, &cue_track, class);
        cue_tracks.push(cue_track);
    }
    let built = build_plan(
        &db,
        std::slice::from_ref(&root),
        PlaybackStatus::Stopped,
        None,
    )
    .unwrap();
    let cue_entry = built
        .public
        .entries
        .iter()
        .find(|entry| entry.source == media_text)
        .unwrap();
    assert_eq!(cue_entry.action, OrganizeAction::Skip);
    assert!(cue_entry.reason.as_deref().unwrap().contains("不一致"));
    assert!(
        built.moves.iter().all(|planned| planned
            .files
            .iter()
            .all(|file| !file.source.to_string_lossy().contains("album.wv"))),
        "mixed CUE media must not be moved: {:?}",
        built.moves
    );

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn target_conflicts_block_apply_until_plan_is_clean() {
    let base = temp_root("conflict");
    let root = base.join("music");
    let album = root.join("Album");
    fs::create_dir_all(&album).unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();
    let source = album.join("song.flac");
    fs::write(&source, b"audio").unwrap();
    let track = add_track(&db, &source, "Song", None);
    set_model_class(&db, &track, VocalClass::Vocal);
    let target_dir = root.join("人声").join("Album");
    fs::create_dir_all(&target_dir).unwrap();
    fs::write(target_dir.join("song.flac"), b"existing").unwrap();

    let built = build_plan(
        &db,
        std::slice::from_ref(&root),
        PlaybackStatus::Stopped,
        None,
    )
    .unwrap();
    assert_eq!(built.public.summary.conflicts, 1);
    assert_eq!(built.public.entries[0].action, OrganizeAction::Conflict);
    assert!(
        built.public.entries[0]
            .reason
            .as_deref()
            .unwrap()
            .contains("目标已存在")
    );
    assert!(built.moves.is_empty());

    let _ = fs::remove_dir_all(&base);
}

fn build_album_plan_for(db: &Db, root: &Path) -> BuiltPlan {
    build_plan_mode(
        db,
        std::slice::from_ref(&root.to_path_buf()),
        PlaybackStatus::Stopped,
        None,
        OrganizeMode::Album,
    )
    .unwrap()
}

#[test]
fn verified_background_apply_checks_token_and_runs_off_request_thread() {
    let base = temp_root("verify-apply");
    let root = base.join("music");
    let album = root.join("Artist").join("Album");
    fs::create_dir_all(&album).unwrap();
    let song = album.join("01.flac");
    write_test_flac(&song);
    let db = Arc::new(Db::open(&base.join("library.db")).unwrap());
    let track = add_track(&db, &song, "Song", None);
    set_model_class(&db, &track, VocalClass::Vocal);
    let built = build_album_plan_for(&db, &root);
    let token = built.public.token.clone();
    let journal_dir = base.join("journals");
    let make_job = || {
        Arc::new(OrganizeJob {
            running: AtomicBool::new(false),
            planning: AtomicBool::new(false),
            status: Mutex::new(OrganizeStatus::default()),
            plan_result: Mutex::new(None),
            journal_dir: journal_dir.clone(),
        })
    };
    let wait = |job: &Arc<OrganizeJob>| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while job.running() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!job.running());
    };

    let bad_job = make_job();
    assert!(bad_job.start_apply_verified(
        db.clone(),
        None,
        vec![root.clone()],
        PlaybackStatus::Stopped,
        None,
        vec![OrganizeMode::Album],
        "stale-token".into(),
    ));
    wait(&bad_job);
    let status = bad_job.status();
    assert!(
        status
            .last_error
            .as_deref()
            .unwrap_or_default()
            .contains("移动计划已变化")
    );
    assert!(song.is_file());
    assert!(scan_journals(&journal_dir).is_empty());

    let job = make_job();
    assert!(job.start_apply_verified(
        db.clone(),
        None,
        vec![root.clone()],
        PlaybackStatus::Stopped,
        None,
        vec![OrganizeMode::Album],
        token,
    ));
    wait(&job);
    let status = job.status();
    assert!(status.last_error.is_none(), "{:?}", status.last_error);
    let target = root
        .join("人声")
        .join("Artist")
        .join("Album")
        .join("01.flac");
    assert!(target.is_file());
    assert!(!song.exists());
    let journals = scan_journals(&journal_dir);
    assert_eq!(journals.len(), 1);
    assert_eq!(journals[0].1.state, "applied");
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn batched_apply_and_group_rollback_move_and_restore_every_batch() {
    let base = temp_root("batched-apply");
    let root = base.join("music");
    let db = Arc::new(Db::open(&base.join("library.db")).unwrap());
    let mut originals = Vec::new();
    for index in 0..4 {
        let album = root.join("Artist").join(format!("Album {index}"));
        fs::create_dir_all(&album).unwrap();
        let song = album.join("01.flac");
        write_test_flac(&song);
        let track = add_track(&db, &song, "Song", None);
        set_model_class(&db, &track, VocalClass::Vocal);
        originals.push((song, track));
    }
    let built = build_album_plan_for(&db, &root);
    let journal_dir = base.join("journals");
    let job = Arc::new(OrganizeJob {
        running: AtomicBool::new(false),
        planning: AtomicBool::new(false),
        status: Mutex::new(OrganizeStatus::default()),
        plan_result: Mutex::new(None),
        journal_dir: journal_dir.clone(),
    });
    let journals = job
        .prepare_apply_journals_with_limit(built, "op-batch-test", 1)
        .unwrap();
    assert_eq!(journals.len(), 4);
    for (index, journal) in journals.iter().enumerate() {
        assert_eq!(journal.operation_id, "op-batch-test");
        assert_eq!(journal.batch_index, Some(index));
        assert_eq!(journal.batch_total, Some(4));
        assert!(journal.cleanup_dirs.is_empty() || index == 3);
        assert!(journal.rollback_cleanup_dirs.is_empty() || index == 0);
    }
    run_apply_batches(&job, &db, None, &journal_dir, &journals).unwrap();
    let targets: Vec<PathBuf> = originals
        .iter()
        .enumerate()
        .map(|(index, _)| {
            root.join("人声")
                .join("Artist")
                .join(format!("Album {index}"))
                .join("01.flac")
        })
        .collect();
    for target in &targets {
        assert!(target.is_file());
    }
    assert!(
        scan_journals(&journal_dir)
            .iter()
            .all(|(_, journal)| journal.state == "applied")
    );

    assert!(
        job.start_rollback(db.clone(), None, None)
            .expect("start rollback")
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while job.running() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(!job.running());
    assert!(
        job.status().last_error.is_none(),
        "{:?}",
        job.status().last_error
    );
    for ((song, _), target) in originals.iter().zip(&targets) {
        assert!(song.is_file());
        assert!(!target.exists());
    }
    assert!(
        scan_journals(&journal_dir)
            .iter()
            .all(|(_, journal)| journal.state == "rolled_back")
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn batched_apply_failure_rolls_back_earlier_batches_and_marks_all_journals() {
    let base = temp_root("batched-fail");
    let root = base.join("music");
    let db = Arc::new(Db::open(&base.join("library.db")).unwrap());
    let mut songs = Vec::new();
    for (index, class) in [(0, VocalClass::Vocal), (1, VocalClass::Instrumental)] {
        let album = root.join("Artist").join(format!("Album {index}"));
        fs::create_dir_all(&album).unwrap();
        let song = album.join("01.flac");
        write_test_flac(&song);
        let track = add_track(&db, &song, "Song", None);
        set_model_class(&db, &track, class);
        songs.push((song, track));
    }
    let built = build_album_plan_for(&db, &root);
    let journal_dir = base.join("journals");
    let job = Arc::new(OrganizeJob {
        running: AtomicBool::new(false),
        planning: AtomicBool::new(false),
        status: Mutex::new(OrganizeStatus::default()),
        plan_result: Mutex::new(None),
        journal_dir: journal_dir.clone(),
    });
    let journals = job
        .prepare_apply_journals_with_limit(built, "op-fail-test", 1)
        .unwrap();
    assert_eq!(journals.len(), 2);
    // Block only the second batch's target parent after the journals were
    // prepared; the first batch must be rolled back when batch 2 fails.
    fs::write(root.join("纯音乐"), b"not a directory").unwrap();
    let error = run_apply_batches(&job, &db, None, &journal_dir, &journals).unwrap_err();
    assert!(
        error.to_string().contains("创建目录失败") || error.to_string().contains("移动失败"),
        "{error}"
    );
    assert!(songs[0].0.is_file());
    assert!(songs[1].0.is_file());
    assert!(db.get_track_by_path(&songs[0].1.path).unwrap().is_some());
    assert!(
        scan_journals(&journal_dir)
            .iter()
            .all(|(_, journal)| journal.state == "rolled_back")
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn path_limit_check_rejects_overlong_targets() {
    let short = PathBuf::from("music")
        .join("人声")
        .join("Artist")
        .join("Album")
        .join("01.flac");
    assert!(path_within_os_limit(&short));
    let mut long = PathBuf::from("music");
    for _ in 0..3000 {
        long.push("深");
    }
    assert!(!path_within_os_limit(&long));
}

#[test]
fn deep_directory_copy_and_empty_cleanup_use_iterative_walks() {
    let base = temp_root("deep-dir");
    let source = base.join("source");
    let mut deep = source.clone();
    for depth in 0..96 {
        deep = deep.join(format!("d{depth}"));
    }
    fs::create_dir_all(&deep).unwrap();
    fs::write(deep.join("file.txt"), b"deep").unwrap();
    let target = base.join("target");
    copy_dir_tree(&source, &target).unwrap();
    let copied = target.join(
        (0..96)
            .map(|depth| format!("d{depth}"))
            .collect::<PathBuf>(),
    );
    assert_eq!(fs::read(copied.join("file.txt")).unwrap(), b"deep");
    assert!(!remove_empty_dir_tree(&target));
    assert!(target.exists());
    fs::remove_file(copied.join("file.txt")).unwrap();
    assert!(remove_empty_dir_tree(&target));
    assert!(!target.exists());
    fs::remove_file(deep.join("file.txt")).unwrap();
    assert!(remove_empty_dir_tree(&source));
    assert!(!source.exists());
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn interrupted_multi_batch_operation_recovers_all_batches() {
    let base = temp_root("batched-recover");
    let root = base.join("music");
    let db = Db::open(&base.join("library.db")).unwrap();
    let mut songs = Vec::new();
    for (index, class) in [(0, VocalClass::Vocal), (1, VocalClass::Instrumental)] {
        let album = root.join("Artist").join(format!("Album {index}"));
        fs::create_dir_all(&album).unwrap();
        let song = album.join("01.flac");
        write_test_flac(&song);
        let track = add_track(&db, &song, "Song", None);
        set_model_class(&db, &track, class);
        songs.push(song);
    }
    let built = build_album_plan_for(&db, &root);
    let journal_dir = base.join("journals");
    let job = Arc::new(OrganizeJob {
        running: AtomicBool::new(false),
        planning: AtomicBool::new(false),
        status: Mutex::new(OrganizeStatus::default()),
        plan_result: Mutex::new(None),
        journal_dir: journal_dir.clone(),
    });
    let journals = job
        .prepare_apply_journals_with_limit(built, "op-recover-test", 1)
        .unwrap();
    assert_eq!(journals.len(), 2);
    // Simulate a crash after batch 1 was applied and before batch 2 ran:
    // both journals still share the operation and batch 2 is applying.
    run_apply(&db, None, &journal_dir, &journals[0]).unwrap();
    assert!(!songs[0].is_file());
    let errors = recover_interrupted_journals(&db, None, &journal_dir, None);
    assert!(errors.is_empty(), "{errors:?}");
    for song in &songs {
        assert!(song.is_file());
    }
    assert!(
        scan_journals(&journal_dir)
            .iter()
            .all(|(_, journal)| journal.state == "rolled_back")
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn directory_index_matches_recursive_stats_and_cover_collection() {
    let base = temp_root("dir-index");
    let root = base.join("music");
    let album = root.join("Artist").join("Album");
    let nested_album = album.join("Disc1");
    let mut deep = album.join("assets");
    for depth in 0..64 {
        deep = deep.join(format!("d{depth}"));
    }
    fs::create_dir_all(&nested_album).unwrap();
    fs::create_dir_all(&deep).unwrap();
    fs::write(album.join("01.flac"), b"a").unwrap();
    fs::write(album.join("02.flac"), b"bb").unwrap();
    fs::write(album.join("cover.jpg"), b"cover").unwrap();
    fs::write(album.join("page-01.png"), b"generic-root").unwrap();
    fs::write(deep.join("09.flac"), b"deep-audio").unwrap();
    fs::write(deep.join("back.jpg"), b"deep-cover").unwrap();
    fs::write(nested_album.join("nested-cover.jpg"), b"nested").unwrap();
    let tracks = [
        Track {
            path: album.join("01.flac").to_string_lossy().into_owned(),
            cover_path: Some(album.join("cover.jpg").to_string_lossy().into_owned()),
            ..Track::default()
        },
        Track {
            path: deep.join("09.flac").to_string_lossy().into_owned(),
            ..Track::default()
        },
    ];
    let track_refs: Vec<&Track> = tracks.iter().collect();
    let album_dirs: HashSet<PathBuf> = [album.clone(), nested_album.clone()].into_iter().collect();
    let index = DirectoryIndex::build(std::slice::from_ref(&root));
    assert_eq!(index.stats(&album), Some(directory_stats(&album)));
    assert_eq!(
        index.cover_files(&track_refs, &album, &album_dirs),
        Some(collect_album_cover_files(&track_refs, &album, &album_dirs))
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn organize_probe_cache_validates_stamp_and_is_reused() {
    let base = temp_root("probe-cache");
    let root = base.join("music");
    let album = root.join("Artist").join("Album");
    fs::create_dir_all(&album).unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();
    let song = album.join("01.flac");
    write_test_flac(&song);
    let track = add_track(&db, &song, "Song", None);
    set_model_class(&db, &track, VocalClass::Instrumental);
    let meta = fs::metadata(&song).unwrap();
    let size = meta.len();
    let mtime_ns = file_mtime_ns(&meta);
    let song_text = song.to_string_lossy().into_owned();

    db.store_organize_probe_cache(&[OrganizeProbeRow {
        path: song_text.clone(),
        size,
        mtime_ns,
        format: "flac".into(),
        readable: true,
        album: Some("Cached Album".into()),
    }])
    .unwrap();
    let built = build_album_plan_for(&db, &root);
    assert_eq!(
        built.album_moves[0].tags[0].old_album.as_deref(),
        Some("Cached Album")
    );

    // Stale stamp must miss the cache and probe the real file (no Album).
    db.store_organize_probe_cache(&[OrganizeProbeRow {
        path: song_text.clone(),
        size,
        mtime_ns: mtime_ns + 1,
        format: "flac".into(),
        readable: true,
        album: Some("Stale Album".into()),
    }])
    .unwrap();
    let built = build_album_plan_for(&db, &root);
    assert_eq!(built.album_moves[0].tags[0].old_album, None);
    let refreshed = db.organize_probe_cache().unwrap();
    assert_eq!(
        refreshed.get(&song_text).map(|row| row.album.as_deref()),
        Some(None)
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn compact_plan_caps_entries_and_keeps_conflicts_and_summary() {
    let entries: Vec<OrganizePlanEntry> = (0..120)
        .map(|index| OrganizePlanEntry {
            source: format!("source-{index}"),
            target: format!("target-{index}"),
            action: if index % 10 == 0 {
                OrganizeAction::Conflict
            } else if index % 2 == 0 {
                OrganizeAction::Skip
            } else {
                OrganizeAction::Move
            },
            class: Some(VocalClass::Vocal),
            category: CATEGORY_VOCAL.into(),
            tracks: 1,
            bytes: 10,
            companions: Vec::new(),
            reason: (index % 10 == 0).then(|| "conflict".into()),
            reason_code: None,
        })
        .collect();
    let plan = OrganizePlan {
        mode: OrganizeMode::Album,
        token: "tok".into(),
        entries,
        entries_total: 120,
        entries_truncated: false,
        summary: OrganizeSummary {
            movable: 54,
            skipped: 54,
            conflicts: 12,
            files: 54,
            tracks: 120,
            bytes: 1200,
        },
        required_bytes: 1200,
        available_bytes: Some(9999),
        space_ok: true,
        space_error: None,
    };
    let compact = compact_plan(plan);
    assert_eq!(compact.token, "tok");
    assert_eq!(compact.entries_total, 120);
    assert!(compact.entries_truncated);
    assert_eq!(compact.entries.len(), PLAN_PREVIEW_LIMIT);
    let conflicts = compact
        .entries
        .iter()
        .filter(|entry| entry.action == OrganizeAction::Conflict)
        .count();
    assert_eq!(conflicts, 12);
    assert_eq!(compact.summary.movable, 54);
}

#[test]
fn background_plan_job_reports_planning_and_returns_compact_result() {
    let base = temp_root("async-plan");
    let root = base.join("music");
    fs::create_dir_all(root.join("Artist").join("Album")).unwrap();
    let song = root.join("Artist").join("Album").join("01.flac");
    write_test_flac(&song);
    let db = Arc::new(Db::open(&base.join("library.db")).unwrap());
    let track = add_track(&db, &song, "Song", None);
    set_model_class(&db, &track, VocalClass::Vocal);
    let job = Arc::new(OrganizeJob {
        running: AtomicBool::new(false),
        planning: AtomicBool::new(false),
        status: Mutex::new(OrganizeStatus::default()),
        plan_result: Mutex::new(None),
        journal_dir: base.join("journals"),
    });
    assert!(job.start_plan(
        db.clone(),
        vec![root.clone()],
        OrganizeMode::Album,
        PlaybackStatus::Stopped,
        None,
    ));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while job.planning() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(!job.planning());
    let status = job.status();
    assert!(!status.planning);
    assert!(status.last_error.is_none(), "{:?}", status.last_error);
    let plan = job.take_plan_result().expect("plan result");
    assert_eq!(plan.mode, OrganizeMode::Album);
    assert_eq!(plan.summary.movable, 1);
    assert_eq!(plan.entries.len(), 1);
    assert_eq!(plan.entries_total, 1);
    assert!(!plan.entries_truncated);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn album_plan_moves_whole_directory_and_rolls_back() {
    let base = temp_root("album-plain");
    let root = base.join("music");
    let album = root.join("Album");
    fs::create_dir_all(&album).unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();

    let song1 = album.join("01.flac");
    let song2 = album.join("02.flac");
    fs::write(&song1, b"audio-one").unwrap();
    fs::write(&song2, b"audio-two").unwrap();
    fs::write(album.join("cover.jpg"), b"cover").unwrap();
    fs::write(album.join("01.lrc"), b"[00:01.00]hi\n").unwrap();

    let track1 = add_track(&db, &song1, "One", None);
    let track2 = add_track(&db, &song2, "Two", None);
    set_model_class(&db, &track1, VocalClass::Vocal);
    set_model_class(&db, &track2, VocalClass::Vocal);
    db.refresh_album_vocal_model().unwrap();
    let album_key = album.to_string_lossy().into_owned();
    let snapshot = db.album_vocal_snapshot().unwrap();
    assert_eq!(snapshot.entries.len(), 1);
    assert_eq!(snapshot.entries[0].class, VocalClass::Vocal);
    assert!(!snapshot.entries[0].needs_review);
    assert!(!snapshot.entries[0].cue);

    let playlist = db.create_playlist("List").unwrap();
    db.set_playlist_items(playlist, &[track1.path.clone(), track2.path.clone()])
        .unwrap();

    let built = build_album_plan_for(&db, &root);
    assert_eq!(built.mode, OrganizeMode::Album);
    assert_eq!(built.public.summary.movable, 1);
    assert_eq!(built.public.summary.conflicts, 0);
    assert_eq!(built.public.entries.len(), 1);
    let entry = &built.public.entries[0];
    assert_eq!(entry.source, album_key);
    assert_eq!(entry.action, OrganizeAction::Move);
    assert_eq!(entry.category, CATEGORY_VOCAL);
    assert_eq!(
        entry.target,
        root.join("人声").join("Album").to_string_lossy()
    );
    assert_eq!(built.album_moves[0].file_count, 4);

    let journal_dir = base.join("journals");
    let journal = journal_from_plan(&built, "album-apply-1");
    write_journal(&journal_dir, &journal).unwrap();
    run_apply(&db, None, &journal_dir, &journal).unwrap();

    let target = root.join("人声").join("Album");
    assert!(target.join("01.flac").is_file());
    assert!(target.join("02.flac").is_file());
    assert!(target.join("cover.jpg").is_file());
    assert!(target.join("01.lrc").is_file());
    assert!(!album.exists());

    let moved1 = db
        .get_track_by_path(&target.join("01.flac").to_string_lossy())
        .unwrap()
        .expect("moved track one");
    assert_eq!(moved1.title, "One");
    assert!(
        db.get_track_by_path(&song1.to_string_lossy())
            .unwrap()
            .is_none()
    );
    let snap = db.album_vocal_snapshot().unwrap();
    assert_eq!(snap.entries.len(), 1);
    assert_eq!(snap.entries[0].album_key, target.to_string_lossy(),);
    assert_eq!(snap.entries[0].class, VocalClass::Vocal);
    assert!(
        db.album_vocal_row(&album_key).unwrap().is_none(),
        "old album key row removed"
    );
    assert!(
        db.album_vocal_row(&target.to_string_lossy())
            .unwrap()
            .is_some()
    );
    let items = db.playlist_items(playlist).unwrap();
    let paths: Vec<&str> = items.iter().map(|(path, _)| path.as_str()).collect();
    assert_eq!(
        paths,
        [
            target.join("01.flac").to_string_lossy().as_ref(),
            target.join("02.flac").to_string_lossy().as_ref()
        ]
    );

    let journal_path = journal_path(&journal_dir, "album-apply-1");
    let applied = load_journal(&journal_path).unwrap();
    assert_eq!(applied.state, "applied");
    run_rollback(&db, None, &journal_path, &applied, None).unwrap();
    assert!(song1.is_file());
    assert!(song2.is_file());
    assert!(album.join("cover.jpg").is_file());
    assert!(album.join("01.lrc").is_file());
    assert!(!target.exists());
    assert!(
        db.get_track_by_path(&song1.to_string_lossy())
            .unwrap()
            .is_some()
    );
    let snap = db.album_vocal_snapshot().unwrap();
    assert_eq!(snap.entries.len(), 1);
    assert_eq!(snap.entries[0].album_key, album_key);
    assert!(db.album_vocal_row(&album_key).unwrap().is_some());
    let items = db.playlist_items(playlist).unwrap();
    let paths: Vec<&str> = items.iter().map(|(path, _)| path.as_str()).collect();
    assert_eq!(paths, [track1.path.as_str(), track2.path.as_str()]);

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn album_disagreement_and_cue_manual_gate() {
    let base = temp_root("album-gate");
    let root = base.join("music");
    let mixed_album = root.join("Split");
    let cue_album = root.join("CueAlbum");
    fs::create_dir_all(&mixed_album).unwrap();
    fs::create_dir_all(&cue_album).unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();

    let vocal_song = mixed_album.join("vocal.flac");
    let inst_song = mixed_album.join("inst.flac");
    write_test_flac(&vocal_song);
    write_test_flac(&inst_song);
    let vocal_track = add_track(&db, &vocal_song, "Vocal", None);
    let inst_track = add_track(&db, &inst_song, "Inst", None);
    set_model_class(&db, &vocal_track, VocalClass::Vocal);
    set_model_class(&db, &inst_track, VocalClass::Instrumental);

    let media = cue_album.join("album.wav");
    write_test_wav(&media);
    fs::write(
        cue_album.join("album.cue"),
        "FILE \"album.wav\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"One\"\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    TITLE \"Two\"\n    INDEX 01 01:00:00\n",
    )
    .unwrap();
    fs::write(cue_album.join("album.lrc"), b"[00:01.00]hi\n").unwrap();
    let media_text = media.to_string_lossy().into_owned();
    let mut spans = Vec::new();
    for (index, title) in ["One", "Two"].into_iter().enumerate() {
        let span = Track {
            path: format!("{media_text}#cue{}", index + 1),
            title: title.into(),
            artist: "Artist".into(),
            album: "Cue Album".into(),
            duration_ms: 60_000,
            size: fs::metadata(&media).unwrap().len(),
            mtime: 1,
            media_path: Some(media_text.clone()),
            cue_start_ms: Some(index as u64 * 60_000),
            cue_end_ms: Some((index as u64 + 1) * 60_000),
            ..Track::default()
        };
        db.upsert_track(&span).unwrap();
        set_model_class(&db, &span, VocalClass::Vocal);
        spans.push(span);
    }
    let album_key = cue_album.to_string_lossy().into_owned();
    let built = build_album_plan_for(&db, &root);
    assert_eq!(built.public.summary.movable, 2);
    let split_entries: Vec<&OrganizePlanEntry> = built
        .public
        .entries
        .iter()
        .filter(|entry| entry.source == mixed_album.to_string_lossy())
        .collect();
    assert_eq!(split_entries.len(), 2);
    assert!(
        split_entries
            .iter()
            .all(|entry| entry.action == OrganizeAction::Move)
    );
    assert!(
        split_entries
            .iter()
            .any(|entry| entry.target == root.join("人声").join("Split").to_string_lossy())
    );
    assert!(split_entries.iter().any(|entry| {
        entry.target
            == root
                .join("纯音乐")
                .join("Split (Instrumental)")
                .to_string_lossy()
    }));
    let cue_plan_entry = built
        .public
        .entries
        .iter()
        .find(|entry| entry.source == album_key)
        .unwrap();
    assert_eq!(cue_plan_entry.action, OrganizeAction::Skip);
    assert_eq!(
        cue_plan_entry.reason_code.as_deref(),
        Some("cue_needs_manual")
    );
    assert!(built.album_moves.is_empty());

    // Per-song manual verdicts clear the CUE gate only when every span is
    // manually judged; conflicting span verdicts keep the album blocked.
    db.set_vocal_manual(&spans[0].path, VocalClass::Vocal)
        .unwrap();
    db.set_vocal_manual(&spans[1].path, VocalClass::Instrumental)
        .unwrap();
    let blocked = build_album_plan_for(&db, &root);
    let blocked_cue = blocked
        .public
        .entries
        .iter()
        .find(|entry| entry.source == album_key)
        .unwrap();
    assert_eq!(blocked_cue.action, OrganizeAction::Skip);
    assert_eq!(blocked_cue.reason_code.as_deref(), Some("mixed"));

    db.set_vocal_manual(&spans[0].path, VocalClass::Instrumental)
        .unwrap();
    let built = build_album_plan_for(&db, &root);
    assert_eq!(built.public.summary.movable, 3);
    let cue_plan_entry = built
        .public
        .entries
        .iter()
        .find(|entry| entry.source == album_key)
        .unwrap();
    assert_eq!(cue_plan_entry.action, OrganizeAction::Move);
    assert_eq!(cue_plan_entry.category, CATEGORY_INSTRUMENTAL);
    assert_eq!(
        cue_plan_entry.target,
        root.join("纯音乐")
            .join("CueAlbum (Instrumental)")
            .to_string_lossy()
    );

    let journal_dir = base.join("journals");
    let journal = journal_from_plan(&built, "cue-apply-1");
    write_journal(&journal_dir, &journal).unwrap();
    run_apply(&db, None, &journal_dir, &journal).unwrap();
    let target = root.join("纯音乐").join("CueAlbum (Instrumental)");
    assert!(target.join("album.wav").is_file());
    assert!(target.join("album.cue").is_file());
    assert!(target.join("album.lrc").is_file());
    assert!(!cue_album.exists());
    let new_media = target.join("album.wav").to_string_lossy().into_owned();
    let moved_probe = crate::metadata::probe::probe_file(&target.join("album.wav")).unwrap();
    assert_eq!(
        moved_probe.tags.album.as_deref(),
        Some("Cue Album (Instrumental)")
    );
    let new_span = db
        .get_track_by_path(&format!("{new_media}#cue1"))
        .unwrap()
        .expect("moved cue span");
    assert_eq!(new_span.media_path.as_deref(), Some(new_media.as_str()));
    assert_eq!(new_span.album, "Cue Album (Instrumental)");
    let vocal = db.vocal_snapshot().unwrap();
    let moved_vocal = vocal
        .entries
        .iter()
        .find(|entry| entry.path == format!("{new_media}#cue2"))
        .unwrap();
    assert_eq!(moved_vocal.source, VocalSource::Manual);
    assert_eq!(moved_vocal.class, VocalClass::Instrumental);

    let journal_path = journal_path(&journal_dir, "cue-apply-1");
    let applied = load_journal(&journal_path).unwrap();
    run_rollback(&db, None, &journal_path, &applied, None).unwrap();
    assert!(media.is_file());
    assert!(cue_album.join("album.cue").is_file());
    assert!(!target.exists());
    assert!(
        crate::metadata::probe::probe_file(&media)
            .unwrap()
            .tags
            .album
            .is_none()
    );
    let restored = db.vocal_snapshot().unwrap();
    let restored_span = restored
        .entries
        .iter()
        .find(|entry| entry.path == spans[1].path)
        .unwrap();
    assert_eq!(restored_span.source, VocalSource::Manual);
    assert_eq!(restored_span.class, VocalClass::Instrumental);
    let restored_track = db.get_track_by_path(&spans[1].path).unwrap().unwrap();
    assert_eq!(restored_track.album, "Cue Album");

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn mixed_album_splits_into_vocal_and_instrumental_albums_with_shared_cover() {
    let base = temp_root("split-album");
    let root = base.join("music");
    let album = root.join("Artist").join("Album");
    fs::create_dir_all(&album).unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();

    let vocal_song = album.join("01 vocal.flac");
    let inst_song = album.join("02 inst.flac");
    let cover = album.join("cover.jpg");
    write_test_flac(&vocal_song);
    write_test_flac(&inst_song);
    fs::write(&cover, b"shared-cover").unwrap();
    fs::write(album.join("01 vocal.lrc"), b"[00:01.00]la\n").unwrap();
    fs::write(album.join("02 inst.lrc"), b"[00:02.00]la\n").unwrap();
    let cover_text = cover.to_string_lossy().into_owned();
    let mut vocal_track = add_track(&db, &vocal_song, "Vocal", None);
    vocal_track.cover_path = Some(cover_text.clone());
    db.upsert_track(&vocal_track).unwrap();
    set_model_class(&db, &vocal_track, VocalClass::Vocal);
    let mut inst_track = add_track(&db, &inst_song, "Inst", None);
    inst_track.cover_path = Some(cover_text.clone());
    db.upsert_track(&inst_track).unwrap();
    set_model_class(&db, &inst_track, VocalClass::Instrumental);

    let playlist = db.create_playlist("List").unwrap();
    db.set_playlist_items(
        playlist,
        &[vocal_track.path.clone(), inst_track.path.clone()],
    )
    .unwrap();

    let built = build_album_plan_for(&db, &root);
    assert_eq!(built.public.summary.movable, 2);
    assert_eq!(built.public.summary.skipped, 0);
    assert_eq!(built.public.summary.conflicts, 0);
    assert_eq!(built.public.entries.len(), 2);
    assert_eq!(built.moves.len(), 2);
    let vocal_entry = built
        .public
        .entries
        .iter()
        .find(|entry| entry.category == CATEGORY_VOCAL)
        .unwrap();
    assert_eq!(vocal_entry.action, OrganizeAction::Move);
    assert_eq!(
        vocal_entry.target,
        root.join("人声")
            .join("Artist")
            .join("Album")
            .to_string_lossy()
    );
    let inst_entry = built
        .public
        .entries
        .iter()
        .find(|entry| entry.category == CATEGORY_INSTRUMENTAL)
        .unwrap();
    assert_eq!(inst_entry.action, OrganizeAction::Move);
    assert_eq!(
        inst_entry.target,
        root.join("纯音乐")
            .join("Artist")
            .join("Album (Instrumental)")
            .to_string_lossy()
    );

    let journal_dir = base.join("journals");
    let journal = journal_from_plan(&built, "split-apply-1");
    write_journal(&journal_dir, &journal).unwrap();
    run_apply(&db, None, &journal_dir, &journal).unwrap();

    let vocal_target = root.join("人声").join("Artist").join("Album");
    let inst_target = root
        .join("纯音乐")
        .join("Artist")
        .join("Album (Instrumental)");
    assert!(!album.exists());
    assert!(vocal_target.join("01 vocal.flac").is_file());
    assert!(vocal_target.join("01 vocal.lrc").is_file());
    assert_eq!(
        fs::read(vocal_target.join("cover.jpg")).unwrap(),
        b"shared-cover"
    );
    assert!(inst_target.join("02 inst.flac").is_file());
    assert!(inst_target.join("02 inst.lrc").is_file());
    assert_eq!(
        fs::read(inst_target.join("cover.jpg")).unwrap(),
        b"shared-cover"
    );

    let moved_vocal = db
        .get_track_by_path(&vocal_target.join("01 vocal.flac").to_string_lossy())
        .unwrap()
        .expect("vocal track");
    assert_eq!(moved_vocal.album, "Album");
    assert_eq!(
        moved_vocal.cover_path.as_deref(),
        Some(vocal_target.join("cover.jpg").to_string_lossy().as_ref())
    );
    let moved_inst = db
        .get_track_by_path(&inst_target.join("02 inst.flac").to_string_lossy())
        .unwrap()
        .expect("instrumental track");
    assert_eq!(moved_inst.album, "Album (Instrumental)");
    assert_eq!(
        moved_inst.cover_path.as_deref(),
        Some(inst_target.join("cover.jpg").to_string_lossy().as_ref())
    );
    let vocal = db.vocal_snapshot().unwrap();
    assert!(vocal.entries.iter().any(|entry| {
        entry.path == vocal_target.join("01 vocal.flac").to_string_lossy()
            && entry.class == VocalClass::Vocal
    }));
    assert!(vocal.entries.iter().any(|entry| {
        entry.path == inst_target.join("02 inst.flac").to_string_lossy()
            && entry.class == VocalClass::Instrumental
    }));
    let items = db.playlist_items(playlist).unwrap();
    let paths: Vec<&str> = items.iter().map(|(path, _)| path.as_str()).collect();
    assert_eq!(
        paths,
        [
            vocal_target
                .join("01 vocal.flac")
                .to_string_lossy()
                .as_ref(),
            inst_target.join("02 inst.flac").to_string_lossy().as_ref()
        ]
    );

    assert_eq!(
        crate::metadata::probe::probe_file(
            &root
                .join("纯音乐")
                .join("Artist")
                .join("Album (Instrumental)")
                .join("02 inst.flac")
        )
        .unwrap()
        .tags
        .album
        .as_deref(),
        Some("Album (Instrumental)")
    );
    assert_eq!(
        crate::metadata::probe::probe_file(
            &root
                .join("人声")
                .join("Artist")
                .join("Album")
                .join("01 vocal.flac")
        )
        .unwrap()
        .tags
        .album
        .as_deref(),
        None
    );
    let journal_path = journal_path(&journal_dir, "split-apply-1");
    let applied = load_journal(&journal_path).unwrap();
    assert_eq!(applied.state, "applied");
    run_rollback(&db, None, &journal_path, &applied, None).unwrap();
    assert!(album.join("01 vocal.flac").is_file());
    assert!(album.join("02 inst.flac").is_file());
    assert!(album.join("01 vocal.lrc").is_file());
    assert!(album.join("02 inst.lrc").is_file());
    assert_eq!(fs::read(album.join("cover.jpg")).unwrap(), b"shared-cover");
    assert!(!vocal_target.exists());
    assert!(!inst_target.exists());
    let restored_vocal = db
        .get_track_by_path(&vocal_track.path)
        .unwrap()
        .expect("restored vocal");
    assert_eq!(restored_vocal.album, "Album");
    assert_eq!(
        restored_vocal.cover_path.as_deref(),
        Some(cover_text.as_str())
    );
    let restored_inst = db
        .get_track_by_path(&inst_track.path)
        .unwrap()
        .expect("restored instrumental");
    assert_eq!(restored_inst.album, "Album");
    assert_eq!(
        restored_inst.cover_path.as_deref(),
        Some(cover_text.as_str())
    );
    assert!(
        crate::metadata::probe::probe_file(&inst_song)
            .unwrap()
            .tags
            .album
            .is_none()
    );
    let items = db.playlist_items(playlist).unwrap();
    let paths: Vec<&str> = items.iter().map(|(path, _)| path.as_str()).collect();
    assert_eq!(paths, [vocal_track.path.as_str(), inst_track.path.as_str()]);

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn mixed_album_with_unknown_song_leaves_it_in_place_and_shares_cover() {
    let base = temp_root("split-unknown");
    let root = base.join("music");
    let album = root.join("Artist").join("Album");
    fs::create_dir_all(&album).unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();

    let vocal_song = album.join("01 vocal.flac");
    let inst_song = album.join("02 inst.flac");
    let unknown_song = album.join("03 unknown.flac");
    let cover = album.join("cover.jpg");
    write_test_flac(&vocal_song);
    write_test_flac(&inst_song);
    fs::write(&unknown_song, b"unknown").unwrap();
    fs::write(&cover, b"cover").unwrap();
    let cover_text = cover.to_string_lossy().into_owned();
    let mut vocal_track = add_track(&db, &vocal_song, "Vocal", None);
    vocal_track.cover_path = Some(cover_text.clone());
    db.upsert_track(&vocal_track).unwrap();
    set_model_class(&db, &vocal_track, VocalClass::Vocal);
    let mut inst_track = add_track(&db, &inst_song, "Inst", None);
    inst_track.cover_path = Some(cover_text.clone());
    db.upsert_track(&inst_track).unwrap();
    set_model_class(&db, &inst_track, VocalClass::Instrumental);
    let mut unknown_track = add_track(&db, &unknown_song, "Unknown", None);
    unknown_track.cover_path = Some(cover_text.clone());
    db.upsert_track(&unknown_track).unwrap();

    let built = build_album_plan_for(&db, &root);
    assert_eq!(built.public.summary.movable, 2);
    assert_eq!(built.public.summary.skipped, 1);
    let unknown_entry = built
        .public
        .entries
        .iter()
        .find(|entry| entry.action == OrganizeAction::Skip)
        .unwrap();
    assert_eq!(unknown_entry.reason_code.as_deref(), Some("unknown"));
    assert_eq!(unknown_entry.tracks, 1);

    let journal_dir = base.join("journals");
    let journal = journal_from_plan(&built, "split-unknown-apply");
    write_journal(&journal_dir, &journal).unwrap();
    run_apply(&db, None, &journal_dir, &journal).unwrap();

    assert!(album.is_dir());
    assert!(album.join("03 unknown.flac").is_file());
    assert!(album.join("cover.jpg").is_file());
    assert!(!album.join("01 vocal.flac").exists());
    assert!(!album.join("02 inst.flac").exists());
    let vocal_target = root.join("人声").join("Artist").join("Album");
    let inst_target = root
        .join("纯音乐")
        .join("Artist")
        .join("Album (Instrumental)");
    assert!(vocal_target.join("01 vocal.flac").is_file());
    assert!(vocal_target.join("cover.jpg").is_file());
    assert!(inst_target.join("02 inst.flac").is_file());
    assert!(inst_target.join("cover.jpg").is_file());
    let unknown = db
        .get_track_by_path(&unknown_track.path)
        .unwrap()
        .expect("unknown track stays");
    assert_eq!(unknown.album, "Album");
    assert_eq!(unknown.cover_path.as_deref(), Some(cover_text.as_str()));
    let inst = db
        .get_track_by_path(&inst_target.join("02 inst.flac").to_string_lossy())
        .unwrap()
        .expect("moved instrumental");
    assert_eq!(inst.album, "Album (Instrumental)");

    assert_eq!(
        crate::metadata::probe::probe_file(&inst_target.join("02 inst.flac"))
            .unwrap()
            .tags
            .album
            .as_deref(),
        Some("Album (Instrumental)")
    );
    let journal_path = journal_path(&journal_dir, "split-unknown-apply");
    let applied = load_journal(&journal_path).unwrap();
    run_rollback(&db, None, &journal_path, &applied, None).unwrap();
    assert!(album.join("01 vocal.flac").is_file());
    assert!(album.join("02 inst.flac").is_file());
    assert!(album.join("03 unknown.flac").is_file());
    assert!(album.join("cover.jpg").is_file());
    assert!(!vocal_target.exists());
    assert!(!inst_target.exists());
    let restored_inst = db
        .get_track_by_path(&inst_track.path)
        .unwrap()
        .expect("restored instrumental");
    assert_eq!(restored_inst.album, "Album");
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn manual_vocal_merge_moves_leftover_into_existing_album_and_rolls_back() {
    let base = temp_root("manual-merge-vocal");
    let root = base.join("music");
    let album = root.join("Artist").join("Album");
    fs::create_dir_all(&album).unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();

    let vocal_song = album.join("01 vocal.flac");
    let inst_song = album.join("02 inst.flac");
    let unknown_song = album.join("03 unknown.flac");
    let cover = album.join("cover.jpg");
    write_test_flac(&vocal_song);
    write_test_flac(&inst_song);
    write_test_flac(&unknown_song);
    fs::write(&cover, b"cover").unwrap();
    let cover_text = cover.to_string_lossy().into_owned();
    let mut vocal_track = add_track(&db, &vocal_song, "Vocal", None);
    vocal_track.cover_path = Some(cover_text.clone());
    db.upsert_track(&vocal_track).unwrap();
    set_model_class(&db, &vocal_track, VocalClass::Vocal);
    let mut inst_track = add_track(&db, &inst_song, "Inst", None);
    inst_track.cover_path = Some(cover_text.clone());
    db.upsert_track(&inst_track).unwrap();
    set_model_class(&db, &inst_track, VocalClass::Instrumental);
    let mut unknown_track = add_track(&db, &unknown_song, "Unknown", None);
    unknown_track.cover_path = Some(cover_text.clone());
    db.upsert_track(&unknown_track).unwrap();

    let built = build_album_plan_for(&db, &root);
    let journal_dir = base.join("journals");
    let journal = journal_from_plan(&built, "manual-merge-initial");
    write_journal(&journal_dir, &journal).unwrap();
    run_apply(&db, None, &journal_dir, &journal).unwrap();
    let vocal_target = root.join("人声").join("Artist").join("Album");
    assert!(vocal_target.join("01 vocal.flac").is_file());
    assert!(album.join("03 unknown.flac").is_file());

    db.set_vocal_manual(&unknown_track.path, VocalClass::Vocal)
        .unwrap();
    let full = build_album_plan_for(&db, &root);
    assert_eq!(
        full.public.summary.conflicts, 0,
        "{:?}",
        full.public.entries
    );
    assert_eq!(full.public.summary.movable, 1, "{:?}", full.public.entries);
    let built = build_album_plan_for_path(
        &db,
        std::slice::from_ref(&root),
        PlaybackStatus::Stopped,
        None,
        &unknown_track.path,
    )
    .unwrap();
    assert_eq!(
        built.public.summary.conflicts, 0,
        "{:?}",
        built.public.entries
    );
    assert_eq!(
        built.public.summary.movable, 1,
        "{:?}",
        built.public.entries
    );
    assert!(built.album_moves.is_empty());
    assert_eq!(built.moves.len(), 1);

    let journal = journal_from_plan(&built, "manual-merge-vocal");
    write_journal(&journal_dir, &journal).unwrap();
    run_apply(&db, None, &journal_dir, &journal).unwrap();

    let moved = vocal_target.join("03 unknown.flac");
    assert!(moved.is_file());
    assert!(!unknown_song.exists());
    assert!(vocal_target.join("cover.jpg").is_file());
    let moved_track = db
        .get_track_by_path(moved.to_string_lossy().as_ref())
        .unwrap()
        .expect("merged track");
    assert_eq!(moved_track.album, "Album");
    assert_eq!(
        moved_track.cover_path.as_deref(),
        Some(vocal_target.join("cover.jpg").to_string_lossy().as_ref())
    );
    let vocal = db.vocal_snapshot().unwrap();
    assert!(vocal.entries.iter().any(|entry| {
        entry.path == moved.to_string_lossy()
            && entry.class == VocalClass::Vocal
            && entry.source == VocalSource::Manual
    }));

    let journal_path = journal_path(&journal_dir, "manual-merge-vocal");
    let applied = load_journal(&journal_path).unwrap();
    run_rollback(&db, None, &journal_path, &applied, None).unwrap();
    assert!(unknown_song.is_file());
    assert!(!album.join("01 vocal.flac").is_file());
    assert!(!moved.exists());
    let restored = db
        .get_track_by_path(&unknown_track.path)
        .unwrap()
        .expect("restored leftover");
    assert_eq!(restored.album, "Album");
    assert_eq!(restored.cover_path.as_deref(), Some(cover_text.as_str()));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn manual_instrumental_merge_writes_suffix_tag_and_rolls_back() {
    let base = temp_root("manual-merge-inst");
    let root = base.join("music");
    let album = root.join("Artist").join("Album");
    fs::create_dir_all(&album).unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();

    let vocal_song = album.join("01 vocal.flac");
    let inst_song = album.join("02 inst.flac");
    let unknown_song = album.join("03 unknown.flac");
    let cover = album.join("cover.jpg");
    write_test_flac(&vocal_song);
    write_test_flac(&inst_song);
    write_test_flac(&unknown_song);
    fs::write(&cover, b"cover").unwrap();
    let cover_text = cover.to_string_lossy().into_owned();
    let mut vocal_track = add_track(&db, &vocal_song, "Vocal", None);
    vocal_track.cover_path = Some(cover_text.clone());
    db.upsert_track(&vocal_track).unwrap();
    set_model_class(&db, &vocal_track, VocalClass::Vocal);
    let mut inst_track = add_track(&db, &inst_song, "Inst", None);
    inst_track.cover_path = Some(cover_text.clone());
    db.upsert_track(&inst_track).unwrap();
    set_model_class(&db, &inst_track, VocalClass::Instrumental);
    let mut unknown_track = add_track(&db, &unknown_song, "Unknown", None);
    unknown_track.cover_path = Some(cover_text.clone());
    db.upsert_track(&unknown_track).unwrap();

    let built = build_album_plan_for(&db, &root);
    let journal_dir = base.join("journals");
    let journal = journal_from_plan(&built, "manual-inst-initial");
    write_journal(&journal_dir, &journal).unwrap();
    run_apply(&db, None, &journal_dir, &journal).unwrap();
    let inst_target = root
        .join("纯音乐")
        .join("Artist")
        .join("Album (Instrumental)");
    assert!(inst_target.join("02 inst.flac").is_file());
    assert!(album.join("03 unknown.flac").is_file());

    db.set_vocal_manual(&unknown_track.path, VocalClass::Instrumental)
        .unwrap();
    let built = build_album_plan_for_path(
        &db,
        std::slice::from_ref(&root),
        PlaybackStatus::Stopped,
        None,
        &unknown_track.path,
    )
    .unwrap();
    assert_eq!(
        built.public.summary.conflicts, 0,
        "{:?}",
        built.public.entries
    );
    assert_eq!(
        built.public.summary.movable, 1,
        "{:?}",
        built.public.entries
    );
    assert!(built.album_moves.is_empty());
    assert_eq!(built.moves.len(), 1);
    assert_eq!(built.moves[0].tags.len(), 1);

    let journal = journal_from_plan(&built, "manual-merge-inst");
    write_journal(&journal_dir, &journal).unwrap();
    run_apply(&db, None, &journal_dir, &journal).unwrap();

    let moved = inst_target.join("03 unknown.flac");
    assert!(moved.is_file());
    assert!(!unknown_song.exists());
    assert_eq!(
        crate::metadata::probe::probe_file(&moved)
            .unwrap()
            .tags
            .album
            .as_deref(),
        Some("Album (Instrumental)")
    );
    let moved_track = db
        .get_track_by_path(moved.to_string_lossy().as_ref())
        .unwrap()
        .expect("merged instrumental track");
    assert_eq!(moved_track.album, "Album (Instrumental)");
    assert_eq!(
        moved_track.cover_path.as_deref(),
        Some(inst_target.join("cover.jpg").to_string_lossy().as_ref())
    );

    let journal_path = journal_path(&journal_dir, "manual-merge-inst");
    let applied = load_journal(&journal_path).unwrap();
    run_rollback(&db, None, &journal_path, &applied, None).unwrap();
    assert!(unknown_song.is_file());
    assert!(!moved.exists());
    assert_eq!(
        crate::metadata::probe::probe_file(&unknown_song)
            .unwrap()
            .tags
            .album
            .as_deref(),
        None
    );
    let restored = db
        .get_track_by_path(&unknown_track.path)
        .unwrap()
        .expect("restored leftover");
    assert_eq!(restored.album, "Album");
    assert_eq!(restored.cover_path.as_deref(), Some(cover_text.as_str()));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn pure_instrumental_album_renames_to_instrumental_and_rolls_back() {
    let base = temp_root("instrumental-rename");
    let root = base.join("music");
    let album = root.join("Artist").join("Album");
    fs::create_dir_all(&album).unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();

    let song1 = album.join("01.flac");
    let song2 = album.join("02.flac");
    let cover = album.join("cover.jpg");
    write_test_flac(&song1);
    write_test_flac(&song2);
    fs::write(&cover, b"cover").unwrap();
    let mut track1 = add_track(&db, &song1, "One", None);
    track1.cover_path = Some(cover.to_string_lossy().into_owned());
    db.upsert_track(&track1).unwrap();
    set_model_class(&db, &track1, VocalClass::Instrumental);
    let mut track2 = add_track(&db, &song2, "Two", None);
    track2.cover_path = Some(cover.to_string_lossy().into_owned());
    db.upsert_track(&track2).unwrap();
    set_model_class(&db, &track2, VocalClass::Instrumental);

    let built = build_album_plan_for(&db, &root);
    assert_eq!(built.public.summary.movable, 1);
    assert_eq!(built.album_moves.len(), 1);
    let entry = &built.public.entries[0];
    assert_eq!(entry.action, OrganizeAction::Move);
    assert_eq!(entry.category, CATEGORY_INSTRUMENTAL);
    assert_eq!(
        entry.target,
        root.join("纯音乐")
            .join("Artist")
            .join("Album (Instrumental)")
            .to_string_lossy()
    );
    let target = root
        .join("纯音乐")
        .join("Artist")
        .join("Album (Instrumental)");
    let journal_dir = base.join("journals");
    let journal = journal_from_plan(&built, "inst-rename-apply");
    write_journal(&journal_dir, &journal).unwrap();
    run_apply(&db, None, &journal_dir, &journal).unwrap();

    assert!(!album.exists());
    assert!(target.join("01.flac").is_file());
    assert!(target.join("cover.jpg").is_file());
    let moved1 = db
        .get_track_by_path(&target.join("01.flac").to_string_lossy())
        .unwrap()
        .expect("moved instrumental");
    assert_eq!(moved1.album, "Album (Instrumental)");
    assert_eq!(
        moved1.cover_path.as_deref(),
        Some(target.join("cover.jpg").to_string_lossy().as_ref())
    );

    assert_eq!(
        crate::metadata::probe::probe_file(&target.join("01.flac"))
            .unwrap()
            .tags
            .album
            .as_deref(),
        Some("Album (Instrumental)")
    );
    let journal_path = journal_path(&journal_dir, "inst-rename-apply");
    let applied = load_journal(&journal_path).unwrap();
    run_rollback(&db, None, &journal_path, &applied, None).unwrap();
    assert!(album.join("01.flac").is_file());
    assert!(album.join("cover.jpg").is_file());
    assert!(!target.exists());
    let restored = db
        .get_track_by_path(&song1.to_string_lossy())
        .unwrap()
        .expect("restored instrumental");
    assert_eq!(restored.album, "Album");
    assert!(
        crate::metadata::probe::probe_file(&song1)
            .unwrap()
            .tags
            .album
            .is_none()
    );
    assert_eq!(
        restored.cover_path.as_deref(),
        Some(cover.to_string_lossy().as_ref())
    );

    // Already-suffixed instrumentals are left alone.
    let settled = root
        .join("纯音乐")
        .join("Artist")
        .join("Settled (Instrumental)");
    fs::create_dir_all(&settled).unwrap();
    let settled_song = settled.join("01.flac");
    write_test_flac_with_album(&settled_song, "Settled (Instrumental)");
    let mut settled_track = Track {
        album: "Settled (Instrumental)".into(),
        ..add_track(&db, &settled_song, "Settled", None)
    };
    settled_track.album = "Settled (Instrumental)".into();
    db.upsert_track(&settled_track).unwrap();
    set_model_class(&db, &settled_track, VocalClass::Instrumental);
    let built = build_album_plan_for(&db, &root);
    let settled_entry = built
        .public
        .entries
        .iter()
        .find(|entry| entry.source == settled.to_string_lossy())
        .unwrap();
    assert_eq!(settled_entry.action, OrganizeAction::Skip);
    assert_eq!(
        settled_entry.reason_code.as_deref(),
        Some("already_organized")
    );

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn nested_album_cover_files_do_not_collide_with_parent_album_targets() {
    let base = temp_root("nested-cover");
    let root = base.join("music");
    let release = root.join("Artist").join("Release");
    let nested = release.join("MUSIC PARTS").join("FLAC+JPG+LOG");
    fs::create_dir_all(&nested).unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();

    let root_vocal = release.join("01 root vocal.flac");
    let root_inst = release.join("02 root inst.flac");
    let nested_vocal = nested.join("01 nested vocal.flac");
    let nested_inst = nested.join("02 nested inst.flac");
    for song in [&root_vocal, &root_inst, &nested_vocal, &nested_inst] {
        write_test_flac(song);
    }
    fs::write(release.join("cover.jpg"), b"root-cover").unwrap();
    fs::write(nested.join("Cover.jpg"), b"nested-cover").unwrap();
    let root_track = add_track(&db, &root_vocal, "Root Vocal", None);
    let root_inst_track = add_track(&db, &root_inst, "Root Inst", None);
    let nested_track = add_track(&db, &nested_vocal, "Nested Vocal", None);
    let nested_inst_track = add_track(&db, &nested_inst, "Nested Inst", None);
    set_model_class(&db, &root_track, VocalClass::Vocal);
    set_model_class(&db, &root_inst_track, VocalClass::Instrumental);
    set_model_class(&db, &nested_track, VocalClass::Vocal);
    set_model_class(&db, &nested_inst_track, VocalClass::Instrumental);

    let built = build_album_plan_for(&db, &root);
    assert_eq!(
        built.public.summary.conflicts, 0,
        "{:?}",
        built.public.entries
    );
    assert_eq!(built.public.summary.movable, 4);
    let root_entries: Vec<_> = built
        .public
        .entries
        .iter()
        .filter(|entry| entry.source == release.to_string_lossy())
        .collect();
    assert_eq!(root_entries.len(), 2);
    assert!(root_entries.iter().all(|entry| {
        entry
            .companions
            .iter()
            .all(|companion| !companion.source.ends_with("Cover.jpg"))
    }));
    let nested_entries: Vec<_> = built
        .public
        .entries
        .iter()
        .filter(|entry| entry.source == nested.to_string_lossy())
        .collect();
    assert_eq!(nested_entries.len(), 2);
    assert!(nested_entries.iter().any(|entry| {
        entry
            .companions
            .iter()
            .any(|companion| companion.source.ends_with("Cover.jpg"))
    }));
    assert!(nested_entries.iter().all(|entry| {
        entry
            .companions
            .iter()
            .all(|companion| companion.target.contains("FLAC+JPG+LOG"))
    }));

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn same_path_album_rename_keeps_cue_media_path() {
    let base = temp_root("same-path-media");
    let db = Db::open(&base.join("library.db")).unwrap();
    let media = joined(&["music", "album.flac"]);
    let track = Track {
        path: format!("{media}#cue1"),
        media_path: Some(media.clone()),
        album: "Album".into(),
        ..Track::default()
    };
    db.upsert_track(&track).unwrap();
    let path_move = TrackPathMove {
        old_path: track.path.clone(),
        new_path: track.path.clone(),
        old_media: None,
        new_media: None,
        old_album: Some("Album".into()),
        new_album: Some("Album (Instrumental)".into()),
        old_cover: None,
        new_cover: None,
        reset_album_aggregates: false,
    };
    let (_, warnings) = db.relocate_paths(&[path_move], &[], &[], false).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    let moved = db.get_track_by_path(&track.path).unwrap().unwrap();
    assert_eq!(moved.album, "Album (Instrumental)");
    assert_eq!(moved.media_path.as_deref(), Some(media.as_str()));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn metadata_rollback_uses_cas_and_preserves_user_edits() {
    let base = temp_root("meta-cas");
    let db = Db::open(&base.join("library.db")).unwrap();
    let old = joined(&["music", "Album", "song.flac"]);
    let new = joined(&["music", "纯音乐", "Album (Instrumental)", "song.flac"]);
    let old_cover = joined(&["music", "Album", "cover.jpg"]);
    let new_cover = joined(&["music", "纯音乐", "Album (Instrumental)", "cover.jpg"]);
    let user_cover = joined(&["music", "user-cover.jpg"]);
    let track = Track {
        path: old.clone(),
        album: "Album".into(),
        cover_path: Some(old_cover.clone()),
        ..Track::default()
    };
    db.upsert_track(&track).unwrap();
    let applied = TrackPathMove {
        old_path: old.clone(),
        new_path: new.clone(),
        old_media: None,
        new_media: None,
        old_album: Some("Album".into()),
        new_album: Some("Album (Instrumental)".into()),
        old_cover: Some(old_cover.clone()),
        new_cover: Some(new_cover.clone()),
        reset_album_aggregates: false,
    };
    let (_, warnings) = db
        .relocate_paths(std::slice::from_ref(&applied), &[], &[], false)
        .unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");

    let mut edited = db.get_track_by_path(&new).unwrap().unwrap();
    edited.album = "User Album".into();
    edited.cover_path = Some(user_cover.clone());
    db.upsert_track(&edited).unwrap();

    let inverse = TrackPathMove {
        old_path: new.clone(),
        new_path: old.clone(),
        old_media: None,
        new_media: None,
        old_album: Some("Album (Instrumental)".into()),
        new_album: Some("Album".into()),
        old_cover: Some(new_cover),
        new_cover: Some(old_cover),
        reset_album_aggregates: false,
    };
    let (_, warnings) = db.relocate_paths(&[inverse], &[], &[], true).unwrap();
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    assert!(warnings.iter().any(|warning| warning.contains("专辑")));
    assert!(warnings.iter().any(|warning| warning.contains("封面")));
    let restored = db.get_track_by_path(&old).unwrap().unwrap();
    assert_eq!(restored.album, "User Album");
    assert_eq!(restored.cover_path.as_deref(), Some(user_cover.as_str()));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn split_invalidates_album_aggregates_and_retires_legacy_album_row() {
    let base = temp_root("split-aggregates");
    let root = base.join("music");
    let album = root.join("Artist").join("Album");
    fs::create_dir_all(&album).unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();
    let vocal_song = album.join("01 vocal.flac");
    let inst_song = album.join("02 inst.flac");
    write_test_flac(&vocal_song);
    write_test_flac(&inst_song);
    let vocal_track = add_track(&db, &vocal_song, "Vocal", None);
    let inst_track = add_track(&db, &inst_song, "Inst", None);
    set_model_class(&db, &vocal_track, VocalClass::Vocal);
    set_model_class(&db, &inst_track, VocalClass::Instrumental);
    let ids: Vec<i64> = db
        .list_tracks()
        .unwrap()
        .into_iter()
        .map(|track| track.id)
        .collect();
    db.set_album_loudness(&ids, -14.0, 0.9).unwrap();
    db.refresh_album_vocal_model().unwrap();
    let album_key = album.to_string_lossy().into_owned();
    assert!(db.album_vocal_row(&album_key).unwrap().is_some());

    let built = build_album_plan_for(&db, &root);
    let journal_dir = base.join("journals");
    let journal = journal_from_plan(&built, "split-aggregates");
    write_journal(&journal_dir, &journal).unwrap();
    run_apply(&db, None, &journal_dir, &journal).unwrap();
    for track in db.list_tracks().unwrap() {
        assert!(track.album_lufs.is_none(), "{}", track.path);
        assert!(track.album_lufs_peak.is_none(), "{}", track.path);
        assert!(track.replaygain_album_gain.is_none(), "{}", track.path);
        assert!(track.replaygain_album_peak.is_none(), "{}", track.path);
    }
    assert!(db.album_vocal_row(&album_key).unwrap().is_none());

    let journal_path = journal_path(&journal_dir, "split-aggregates");
    let applied = load_journal(&journal_path).unwrap();
    run_rollback(&db, None, &journal_path, &applied, None).unwrap();
    assert!(db.album_vocal_row(&album_key).unwrap().is_some());
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn journal_integrity_rejects_tampering_and_loads_legacy_entries() {
    let base = temp_root("journal-integrity");
    let journal = test_journal("j1", Vec::new(), Vec::new());
    write_journal(&base, &journal).unwrap();
    let path = journal_path(&base, "j1");
    let loaded = load_journal(&path).unwrap();
    assert_eq!(loaded.format, JOURNAL_FORMAT);
    assert_eq!(loaded.version, JOURNAL_VERSION);
    assert!(!loaded.checksum.is_empty());

    let text = fs::read_to_string(&path).unwrap();
    let tampered = text.replacen("\"applied\"", "\"rolled_back\"", 1);
    assert_ne!(text, tampered);
    fs::write(&path, tampered).unwrap();
    assert!(load_journal(&path).is_err());

    let legacy = r#"{"id":"legacy","created_at":1,"updated_at":1,"state":"applied","files":[],"tracks":[],"bytes":0}"#;
    fs::write(&path, legacy).unwrap();
    let loaded = load_journal(&path).unwrap();
    assert_eq!(loaded.id, "legacy");
    assert_eq!(loaded.version, 1);
    assert!(!is_recoverable_journal(&loaded));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn file_moves_and_copies_never_overwrite_existing_targets() {
    let base = temp_root("no-clobber");
    let source = base.join("source.flac");
    let target = base.join("target.flac");
    fs::write(&source, b"new").unwrap();
    fs::write(&target, b"existing").unwrap();

    assert!(move_file(&source, &target).is_err());
    assert_eq!(fs::read(&source).unwrap(), b"new");
    assert_eq!(fs::read(&target).unwrap(), b"existing");

    assert!(copy_file(&source, &target).is_err());
    assert_eq!(fs::read(&source).unwrap(), b"new");
    assert_eq!(fs::read(&target).unwrap(), b"existing");
    assert!(!path_exists(&temp_sibling(&target)));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn restore_resolves_verified_duplicates_and_protects_replaced_copies() {
    let base = temp_root("restore-duplicates");
    let source = base.join("source.flac");
    let target = base.join("target.flac");
    fs::write(&source, b"same").unwrap();
    fs::write(&target, b"same").unwrap();
    let mut journal = test_journal(
        "duplicate",
        vec![journal_file(&source, &target, "audio", false)],
        Vec::new(),
    );
    let (restored, warnings) = restore_files(&journal, None).unwrap();
    assert_eq!(restored, 1);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(source.is_file());
    assert!(!target.exists());

    fs::write(&source, b"left").unwrap();
    fs::write(&target, b"right").unwrap();
    journal.files = vec![journal_file(&source, &target, "audio", false)];
    assert!(restore_files(&journal, None).is_err());
    assert!(source.is_file() && target.is_file());

    let cover_source = base.join("cover-src.jpg");
    let cover_target = base.join("cover-dst.jpg");
    fs::write(&cover_source, b"original-cover").unwrap();
    fs::write(&cover_target, b"user-cover").unwrap();
    journal.files = vec![journal_file(&cover_source, &cover_target, "cover", true)];
    let (restored, warnings) = restore_files(&journal, None).unwrap();
    assert_eq!(restored, 0);
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("已被修改"));
    assert_eq!(fs::read(&cover_target).unwrap(), b"user-cover");
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn interrupted_apply_after_db_commit_is_recovered() {
    let base = temp_root("recover-db-commit");
    let root = base.join("music");
    let album = root.join("Album");
    fs::create_dir_all(&album).unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();
    let song = album.join("song.flac");
    fs::write(&song, b"audio").unwrap();
    let track = add_track(&db, &song, "Song", None);
    set_model_class(&db, &track, VocalClass::Vocal);
    let built = build_plan(
        &db,
        std::slice::from_ref(&root),
        PlaybackStatus::Stopped,
        None,
    )
    .unwrap();
    let journal_dir = base.join("journals");
    let journal = journal_from_plan(&built, "recover-db-commit");
    write_journal(&journal_dir, &journal).unwrap();
    let target = root.join("人声").join("Album").join("song.flac");
    move_file(&song, &target).unwrap();
    db_apply_journal(&db, &journal).unwrap();

    let errors = recover_interrupted_journals(&db, None, &journal_dir, None);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(song.is_file());
    assert!(!target.exists());
    assert!(
        db.get_track_by_path(&song.to_string_lossy())
            .unwrap()
            .is_some()
    );
    assert!(
        db.get_track_by_path(&target.to_string_lossy())
            .unwrap()
            .is_none()
    );
    let loaded = load_journal(&journal_path(&journal_dir, "recover-db-commit")).unwrap();
    assert_eq!(loaded.state, "rolled_back");
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn interrupted_apply_is_recovered_on_startup() {
    let base = temp_root("recover-apply");
    let root = base.join("music");
    let album = root.join("Album");
    fs::create_dir_all(&album).unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();
    let song = album.join("song.flac");
    fs::write(&song, b"audio").unwrap();
    let track = add_track(&db, &song, "Song", None);
    set_model_class(&db, &track, VocalClass::Vocal);
    let built = build_plan(
        &db,
        std::slice::from_ref(&root),
        PlaybackStatus::Stopped,
        None,
    )
    .unwrap();
    let journal_dir = base.join("journals");
    let journal = journal_from_plan(&built, "recover-apply");
    write_journal(&journal_dir, &journal).unwrap();
    let target = root.join("人声").join("Album").join("song.flac");
    move_file(&song, &target).unwrap();

    let errors = recover_interrupted_journals(&db, None, &journal_dir, None);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(song.is_file());
    assert!(!target.exists());
    let loaded = load_journal(&journal_path(&journal_dir, "recover-apply")).unwrap();
    assert_eq!(loaded.state, "rolled_back");
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn newer_overlapping_journal_blocks_older_rollback() {
    let base = temp_root("journal-order");
    let older = test_journal(
        "older",
        vec![JournalFile {
            source: joined(&["music", "old", "Album"]),
            target: joined(&["music", "new", "Album"]),
            kind: "album".into(),
            copy: false,
            state: String::new(),
            source_size: None,
            source_mtime: None,
            content_hash: None,
        }],
        Vec::new(),
    );
    let mut newer = test_journal(
        "newer",
        vec![JournalFile {
            source: joined(&["music", "new", "Album", "01.flac"]),
            target: joined(&["music", "other", "01.flac"]),
            kind: "audio".into(),
            copy: false,
            state: String::new(),
            source_size: None,
            source_mtime: None,
            content_hash: None,
        }],
        Vec::new(),
    );
    newer.created_at = 2;
    write_journal(&base, &older).unwrap();
    write_journal(&base, &newer).unwrap();
    assert_eq!(
        newer_overlapping_journal(&base, &older),
        Some(("newer".into(), "applied".into()))
    );
    newer.state = "rolled_back".into();
    write_journal(&base, &newer).unwrap();
    assert!(newer_overlapping_journal(&base, &older).is_none());
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn plan_token_changes_when_source_file_metadata_changes() {
    let base = temp_root("token-metadata");
    let root = base.join("music");
    fs::create_dir_all(&root).unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();
    let song = root.join("song.flac");
    fs::write(&song, b"audio").unwrap();
    let track = add_track(&db, &song, "Song", None);
    set_model_class(&db, &track, VocalClass::Vocal);
    let first = build_plan(
        &db,
        std::slice::from_ref(&root),
        PlaybackStatus::Stopped,
        None,
    )
    .unwrap();
    let file = fs::OpenOptions::new().write(true).open(&song).unwrap();
    file.set_modified(UNIX_EPOCH + std::time::Duration::from_secs(1_000_000))
        .unwrap();
    drop(file);
    let second = build_plan(
        &db,
        std::slice::from_ref(&root),
        PlaybackStatus::Stopped,
        None,
    )
    .unwrap();
    assert_ne!(first.public.token, second.public.token);
    let _ = fs::remove_dir_all(&base);
}

#[cfg(unix)]
#[test]
fn directory_copy_preserves_symlinks() {
    let base = temp_root("dir-symlink");
    let source = base.join("source");
    let target = base.join("target");
    fs::create_dir_all(&source).unwrap();
    fs::write(source.join("song.flac"), b"audio").unwrap();
    std::os::unix::fs::symlink("song.flac", source.join("link.flac")).unwrap();
    copy_dir_tree(&source, &target).unwrap();
    assert_eq!(fs::read(target.join("song.flac")).unwrap(), b"audio");
    assert_eq!(
        fs::read_link(target.join("link.flac")).unwrap(),
        PathBuf::from("song.flac")
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn unsupported_format_album_conflicts_before_moving() {
    let base = temp_root("unsupported-tag");
    let root = base.join("music");
    let album = root.join("Artist").join("Album");
    fs::create_dir_all(&album).unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/corpus/wavpack/tone.wv");
    let song = album.join("01.wv");
    fs::copy(&corpus, &song).unwrap();
    let track = add_track(&db, &song, "Song", None);
    set_model_class(&db, &track, VocalClass::Instrumental);
    let built = build_album_plan_for(&db, &root);
    assert_eq!(built.public.summary.movable, 0);
    assert_eq!(built.public.summary.conflicts, 1);
    let entry = &built.public.entries[0];
    assert_eq!(entry.action, OrganizeAction::Conflict);
    let reason = entry.reason.as_deref().unwrap_or_default();
    assert!(
        reason.contains("不支持写入") || reason.contains("无法读取"),
        "{reason}"
    );
    assert!(built.moves.is_empty() && built.album_moves.is_empty());
    assert!(song.is_file());
    let _ = fs::remove_dir_all(&base);
}

#[cfg(unix)]
#[test]
fn tag_write_failure_rolls_back_prior_tag_and_moved_files() {
    use std::os::unix::fs::PermissionsExt;
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let base = temp_root("tag-fail");
    let root = base.join("music");
    let album = root.join("Artist").join("Album");
    fs::create_dir_all(&album).unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();
    let first = album.join("01.flac");
    let second = album.join("02.flac");
    write_test_flac(&first);
    write_test_flac(&second);
    let t1 = add_track(&db, &first, "One", None);
    let t2 = add_track(&db, &second, "Two", None);
    set_model_class(&db, &t1, VocalClass::Instrumental);
    set_model_class(&db, &t2, VocalClass::Instrumental);
    // Second file is readable for planning, but its temp copy keeps 0444
    // permissions and fails the read/write tag save during apply.
    fs::set_permissions(&second, fs::Permissions::from_mode(0o444)).unwrap();
    let built = build_album_plan_for(&db, &root);
    assert_eq!(
        built.public.summary.movable, 1,
        "{:?}",
        built.public.entries
    );
    let journal_dir = base.join("journals");
    let journal = journal_from_plan(&built, "tag-fail");
    write_journal(&journal_dir, &journal).unwrap();
    let error = run_apply(&db, None, &journal_dir, &journal).unwrap_err();
    assert!(error.to_string().contains("02.flac"), "{error}");
    let loaded = load_journal(&journal_path(&journal_dir, "tag-fail")).unwrap();
    assert_eq!(loaded.state, "rolled_back", "{:?}", loaded.error);
    assert!(loaded.error.is_some());
    assert!(first.is_file() && second.is_file());
    assert!(
        !root
            .join("纯音乐")
            .join("Artist")
            .join("Album (Instrumental)")
            .exists()
    );
    assert!(
        crate::metadata::probe::probe_file(&first)
            .unwrap()
            .tags
            .album
            .is_none(),
        "prior tag write must be rolled back"
    );
    let stored = db.get_track_by_path(&t1.path).unwrap().unwrap();
    assert_eq!(stored.album, "Album");
    let _ = fs::set_permissions(&second, fs::Permissions::from_mode(0o644));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn rollback_tag_conflict_preserves_external_edit() {
    let base = temp_root("tag-conflict");
    let root = base.join("music");
    let album = root.join("Artist").join("Album");
    fs::create_dir_all(&album).unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();
    let song = album.join("01.flac");
    write_test_flac(&song);
    let track = add_track(&db, &song, "One", None);
    set_model_class(&db, &track, VocalClass::Instrumental);
    let built = build_album_plan_for(&db, &root);
    let journal_dir = base.join("journals");
    let journal = journal_from_plan(&built, "tag-conflict");
    write_journal(&journal_dir, &journal).unwrap();
    run_apply(&db, None, &journal_dir, &journal).unwrap();
    let target = root
        .join("纯音乐")
        .join("Artist")
        .join("Album (Instrumental)")
        .join("01.flac");
    let temp = target.with_file_name(".external-tag.flac");
    crate::metadata::write::rewrite_album_tag(&target, &temp, "flac", Some("User Album")).unwrap();
    crate::metadata::util::replace_file(&temp, &target).unwrap();
    let journal_path = journal_path(&journal_dir, "tag-conflict");
    let applied = load_journal(&journal_path).unwrap();
    let error = run_rollback(&db, None, &journal_path, &applied, None).unwrap_err();
    assert!(error.to_string().contains("冲突"), "{error}");
    assert_eq!(
        crate::metadata::probe::probe_file(&target)
            .unwrap()
            .tags
            .album
            .as_deref(),
        Some("User Album")
    );
    assert!(target.is_file());
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn journal_v2_remains_loadable_and_recoverable() {
    let base = temp_root("journal-v2");
    let mut journal = test_journal("v2", Vec::new(), Vec::new());
    journal.version = 2;
    journal.state = "applying".into();
    journal.checksum = journal_checksum(&journal).unwrap();
    fs::write(
        journal_path(&base, "v2"),
        serde_json::to_vec_pretty(&journal).unwrap(),
    )
    .unwrap();
    let loaded = load_journal(&journal_path(&base, "v2")).unwrap();
    assert_eq!(loaded.version, 2);
    assert!(is_recoverable_journal(&loaded));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn legacy_leftovers_merge_into_same_existing_instrumental_album() {
    let base = temp_root("legacy-merge-existing");
    let root = base.join("music");
    let original = root.join("Artist").join("Album");
    let vocal_dir = root.join("人声").join("Artist").join("Album");
    let target = root
        .join("纯音乐")
        .join("Artist")
        .join("Album (Instrumental)");
    fs::create_dir_all(&original).unwrap();
    fs::create_dir_all(&vocal_dir).unwrap();
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("cover.jpg"), b"existing cover").unwrap();

    let db = Db::open(&base.join("library.db")).unwrap();
    let leftover = original.join("01.flac");
    let vocal = vocal_dir.join("02 vocal.flac");
    let inst_leftover = vocal_dir.join("03 inst.flac");
    write_test_flac(&leftover);
    write_test_flac(&vocal);
    write_test_flac(&inst_leftover);
    let t1 = add_track(&db, &leftover, "Leftover", None);
    let t2 = add_track(&db, &vocal, "Vocal", None);
    let t3 = add_track(&db, &inst_leftover, "Inst", None);
    set_model_class(&db, &t1, VocalClass::Instrumental);
    set_model_class(&db, &t2, VocalClass::Vocal);
    set_model_class(&db, &t3, VocalClass::Instrumental);

    let built = build_album_plan_for(&db, &root);
    assert_eq!(
        built.public.summary.conflicts, 0,
        "{:?}",
        built.public.entries
    );
    assert_eq!(
        built
            .public
            .entries
            .iter()
            .filter(|entry| entry.action == OrganizeAction::Move
                && entry.target == target.to_string_lossy())
            .count(),
        2,
        "{:?}",
        built.public.entries
    );

    let journal_dir = base.join("journals");
    let journal = journal_from_plan(&built, "legacy-merge");
    write_journal(&journal_dir, &journal).unwrap();
    run_apply(&db, None, &journal_dir, &journal).unwrap();
    assert!(target.join("01.flac").is_file());
    assert!(target.join("03 inst.flac").is_file());
    assert!(vocal_dir.join("02 vocal.flac").is_file());
    assert!(target.join("cover.jpg").is_file());
    assert!(!original.exists());

    let journal_path = journal_path(&journal_dir, "legacy-merge");
    let applied = load_journal(&journal_path).unwrap();
    run_rollback(&db, None, &journal_path, &applied, None).unwrap();
    assert!(leftover.is_file());
    assert!(inst_leftover.is_file());
    assert!(!target.join("01.flac").exists());
    assert!(!target.join("03 inst.flac").exists());
    assert!(target.join("cover.jpg").is_file());
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn existing_instrumental_directory_skips_unsupported_tag_format() {
    let base = temp_root("repair-unsupported");
    let root = base.join("music");
    let settled = root
        .join("纯音乐")
        .join("Artist")
        .join("Settled (Instrumental)");
    fs::create_dir_all(&settled).unwrap();
    let song = settled.join("01.flac");
    write_test_flac(&song);
    let unsupported = settled.join("02.wv");
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/corpus/wavpack/tone.wv");
    fs::copy(&corpus, &unsupported).unwrap();

    let db = Db::open(&base.join("library.db")).unwrap();
    let mut track = add_track(&db, &song, "Song", None);
    track.album = "Settled (Instrumental)".into();
    db.upsert_track(&track).unwrap();
    set_model_class(&db, &track, VocalClass::Instrumental);
    let mut wv_track = add_track(&db, &unsupported, "Unsupported", None);
    wv_track.album = "Settled (Instrumental)".into();
    db.upsert_track(&wv_track).unwrap();
    set_model_class(&db, &wv_track, VocalClass::Instrumental);

    let built = build_album_plan_for(&db, &root);
    assert_eq!(
        built.public.summary.conflicts, 0,
        "{:?}",
        built.public.entries
    );
    assert_eq!(built.public.summary.movable, 1);
    assert_eq!(built.moves.len(), 1);
    assert_eq!(built.moves[0].tags.len(), 1);
    assert_eq!(built.moves[0].tags[0].path, song.to_string_lossy().as_ref());

    let journal_dir = base.join("journals");
    let journal = journal_from_plan(&built, "repair-unsupported");
    write_journal(&journal_dir, &journal).unwrap();
    run_apply(&db, None, &journal_dir, &journal).unwrap();
    assert_eq!(
        crate::metadata::probe::probe_file(&song)
            .unwrap()
            .tags
            .album
            .as_deref(),
        Some("Settled (Instrumental)")
    );
    let journal_path = journal_path(&journal_dir, "repair-unsupported");
    let applied = load_journal(&journal_path).unwrap();
    run_rollback(&db, None, &journal_path, &applied, None).unwrap();
    assert!(
        crate::metadata::probe::probe_file(&song)
            .unwrap()
            .tags
            .album
            .is_none()
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn existing_instrumental_directory_repairs_missing_embedded_album_tag() {
    let base = temp_root("repair-tag");
    let root = base.join("music");
    let settled = root
        .join("纯音乐")
        .join("Artist")
        .join("Settled (Instrumental)");
    fs::create_dir_all(&settled).unwrap();
    // Directory and DB already carry the suffix, but the actual audio tag
    // predates the organizer tag-write change.
    let song = settled.join("01.flac");
    write_test_flac(&song);
    let db = Db::open(&base.join("library.db")).unwrap();
    let mut track = add_track(&db, &song, "Song", None);
    track.album = "Settled (Instrumental)".into();
    db.upsert_track(&track).unwrap();
    set_model_class(&db, &track, VocalClass::Instrumental);

    let built = build_album_plan_for(&db, &root);
    assert_eq!(
        built.public.summary.movable, 1,
        "{:?}",
        built.public.entries
    );
    assert!(built.moves.len() == 1);
    assert!(built.moves[0].files.is_empty());
    assert_eq!(built.moves[0].tags.len(), 1);
    assert_eq!(built.moves[0].tags[0].path, song.to_string_lossy().as_ref());
    let journal_dir = base.join("journals");
    let journal = journal_from_plan(&built, "repair-tag");
    write_journal(&journal_dir, &journal).unwrap();
    run_apply(&db, None, &journal_dir, &journal).unwrap();
    assert_eq!(
        crate::metadata::probe::probe_file(&song)
            .unwrap()
            .tags
            .album
            .as_deref(),
        Some("Settled (Instrumental)")
    );
    let journal_path = journal_path(&journal_dir, "repair-tag");
    let applied = load_journal(&journal_path).unwrap();
    run_rollback(&db, None, &journal_path, &applied, None).unwrap();
    assert!(
        crate::metadata::probe::probe_file(&song)
            .unwrap()
            .tags
            .album
            .is_none(),
        "rollback must restore the pre-repair missing album tag"
    );
    let _ = fs::remove_dir_all(&base);
}

fn reference_identity(path: &Path) -> crate::references::ReferenceIdentity {
    let track = crate::scan::read_track(path, crate::scan::ScanOptions::default())
        .expect("fixture track reads");
    crate::slim::identity::fingerprint_identity(path, track.duration_ms, &|| false)
        .unwrap()
        .expect("fingerprint identity")
}

fn write_reference_manifest(
    album_dir: &Path,
    path: &str,
    keeper: &str,
    identity: crate::references::ReferenceIdentity,
) {
    fs::create_dir_all(album_dir).unwrap();
    let manifest = crate::references::AlbumReferenceManifest {
        updated_at: 1,
        entries: vec![crate::references::AlbumReferenceEntry {
            id: [7u8; 16],
            path: path.into(),
            keeper: keeper.into(),
            identity,
            metadata: crate::references::ReferenceMetadata {
                title: "Referenced".into(),
                artist: "Artist".into(),
                album: "Album Ref".into(),
                track_no: Some(2),
                ..Default::default()
            },
            created_at: 1,
            source_journal: Some("organize-test".into()),
        }],
    };
    crate::references::write_manifest(&crate::references::manifest_path(album_dir), &manifest)
        .unwrap();
}

#[test]
fn organizer_keeper_file_move_rewrites_manifest_and_rolls_back() {
    let base = temp_root("ref-keeper-move");
    let root = base.join("music");
    let ref_album = root.join("Album Ref");
    let keeper_album = root.join("Album Keeper");
    let keeper = keeper_album.join("01.flac");
    fs::create_dir_all(&keeper_album).unwrap();
    write_test_flac(&keeper);
    let identity = reference_identity(&keeper);
    write_reference_manifest(&ref_album, "02.flac", "../Album Keeper/01.flac", identity);
    let manifest_file = crate::references::manifest_path(&ref_album);
    let original_manifest_bytes = fs::read(&manifest_file).unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();
    crate::scan::scan_roots(
        std::slice::from_ref(&root),
        &db,
        crate::scan::ScanOptions::default(),
        &mut |_| {},
    )
    .unwrap();
    let virtual_path = ref_album.join("02.flac");
    assert!(
        db.get_track_by_path(&virtual_path.to_string_lossy())
            .unwrap()
            .is_some_and(|track| track.is_reference_active())
    );
    let keeper_track = db
        .get_track_by_path(&keeper.to_string_lossy())
        .unwrap()
        .unwrap();
    set_model_class(&db, &keeper_track, VocalClass::Instrumental);

    let built = build_plan_mode(
        &db,
        std::slice::from_ref(&root),
        PlaybackStatus::Stopped,
        None,
        OrganizeMode::File,
    )
    .unwrap();
    assert_eq!(built.reference_manifests.len(), 1);
    assert_eq!(built.reference_relocates.len(), 1);
    let target = root
        .join(CATEGORY_INSTRUMENTAL)
        .join("Album Keeper")
        .join("01.flac");
    let journal_dir = base.join("journals");
    let journal = journal_from_plan(&built, "ref-keeper-move");
    assert_eq!(journal.manifests.len(), 1);
    assert_eq!(journal.reference_relocates.len(), 1);
    write_journal(&journal_dir, &journal).unwrap();
    run_apply(&db, None, &journal_dir, &journal).unwrap();

    assert!(target.is_file());
    assert!(!keeper.exists());
    let rewritten = crate::references::read_manifest(&manifest_file).unwrap();
    assert_eq!(
        rewritten.entries[0].keeper,
        "../纯音乐/Album Keeper/01.flac"
    );
    let reference = db.track_reference_by_id(&"07".repeat(16)).unwrap().unwrap();
    assert_eq!(reference.keeper_path, canonical_text(&target));
    assert_eq!(reference.state, crate::references::ReferenceState::Active);
    let virtual_track = db
        .get_track_by_path(&virtual_path.to_string_lossy())
        .unwrap()
        .unwrap();
    assert!(virtual_track.is_reference_active());
    assert_eq!(
        Path::new(virtual_track.media()),
        fs::canonicalize(&target).unwrap()
    );

    let journal_path = journal_path(&journal_dir, "ref-keeper-move");
    let applied = load_journal(&journal_path).unwrap();
    assert_eq!(applied.state, "applied");
    assert_eq!(applied.manifests[0].state, "written");
    run_rollback(&db, None, &journal_path, &applied, None).unwrap();
    assert!(keeper.is_file());
    assert!(!target.exists());
    assert_eq!(fs::read(&manifest_file).unwrap(), original_manifest_bytes);
    let reference = db.track_reference_by_id(&"07".repeat(16)).unwrap().unwrap();
    assert_eq!(reference.keeper_path, canonical_text(&keeper));
    assert_eq!(reference.state, crate::references::ReferenceState::Active);
    let virtual_track = db
        .get_track_by_path(&virtual_path.to_string_lossy())
        .unwrap()
        .unwrap();
    assert!(virtual_track.is_reference_active());
    assert_eq!(
        Path::new(virtual_track.media()),
        fs::canonicalize(&keeper).unwrap()
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn organizer_album_directory_move_carries_manifest_and_virtual_paths() {
    let base = temp_root("ref-dir-move");
    let root = base.join("music");
    let ref_album = root.join("Album Ref");
    let keeper_album = root.join("Album Keeper");
    let other = ref_album.join("01.flac");
    let keeper = keeper_album.join("01.flac");
    fs::create_dir_all(&ref_album).unwrap();
    fs::create_dir_all(&keeper_album).unwrap();
    write_test_flac(&other);
    write_test_flac(&keeper);
    let identity = reference_identity(&keeper);
    write_reference_manifest(&ref_album, "02.flac", "../Album Keeper/01.flac", identity);
    let manifest_file = crate::references::manifest_path(&ref_album);
    let original_manifest_bytes = fs::read(&manifest_file).unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();
    crate::scan::scan_roots(
        std::slice::from_ref(&root),
        &db,
        crate::scan::ScanOptions::default(),
        &mut |_| {},
    )
    .unwrap();
    let virtual_path = ref_album.join("02.flac");
    let other_track = db
        .get_track_by_path(&other.to_string_lossy())
        .unwrap()
        .unwrap();
    let keeper_track = db
        .get_track_by_path(&keeper.to_string_lossy())
        .unwrap()
        .unwrap();
    db.set_vocal_manual(&other_track.path, VocalClass::Vocal)
        .unwrap();
    db.set_vocal_manual(&keeper_track.path, VocalClass::Vocal)
        .unwrap();

    let built = build_plan_mode(
        &db,
        std::slice::from_ref(&root),
        PlaybackStatus::Stopped,
        None,
        OrganizeMode::Album,
    )
    .unwrap();
    assert_eq!(
        built.public.summary.conflicts, 0,
        "{:?}",
        built.public.entries
    );
    assert_eq!(built.album_moves.len(), 2);
    assert!(
        !built.reference_relocates.is_empty(),
        "album directory cascade must relocate virtual paths/references"
    );
    let journal_dir = base.join("journals");
    let journal = journal_from_plan(&built, "ref-dir-move");
    assert!(!journal.reference_relocates.is_empty());
    // Hidden manifest files are excluded from directory byte/file forecast.
    let mut manifest_only_dir = base.join("stats");
    fs::create_dir_all(&manifest_only_dir).unwrap();
    fs::write(
        crate::references::manifest_path(&manifest_only_dir),
        b"manifest-bytes",
    )
    .unwrap();
    assert_eq!(directory_stats(&manifest_only_dir), (0, 0));
    let _ = &mut manifest_only_dir;
    write_journal(&journal_dir, &journal).unwrap();
    run_apply(&db, None, &journal_dir, &journal).unwrap();

    let target_ref = root.join(CATEGORY_VOCAL).join("Album Ref");
    let target_keeper = root.join(CATEGORY_VOCAL).join("Album Keeper");
    assert!(target_ref.join("01.flac").is_file());
    assert!(target_keeper.join("01.flac").is_file());
    assert!(!ref_album.exists());
    assert!(!keeper_album.exists());
    let moved_manifest = crate::references::manifest_path(&target_ref);
    assert!(moved_manifest.is_file());
    assert_eq!(
        fs::read(&moved_manifest).unwrap(),
        original_manifest_bytes,
        "relative keeper relation stays identical when both albums move together"
    );
    let new_virtual_path = target_ref.join("02.flac");
    let reference = db.track_reference_by_id(&"07".repeat(16)).unwrap().unwrap();
    assert_eq!(reference.virtual_path, new_virtual_path.to_string_lossy());
    assert_eq!(reference.album_manifest, moved_manifest.to_string_lossy());
    assert_eq!(reference.album_dir, target_ref.to_string_lossy());
    assert_eq!(
        reference.keeper_path,
        canonical_text(&target_keeper.join("01.flac"))
    );
    assert_eq!(reference.state, crate::references::ReferenceState::Active);
    let moved_virtual = db
        .get_track_by_path(&new_virtual_path.to_string_lossy())
        .unwrap()
        .expect("virtual row moved with album directory");
    assert!(moved_virtual.is_reference_active());
    assert!(
        db.get_track_by_path(&virtual_path.to_string_lossy())
            .unwrap()
            .is_none()
    );

    let journal_path = journal_path(&journal_dir, "ref-dir-move");
    let applied = load_journal(&journal_path).unwrap();
    run_rollback(&db, None, &journal_path, &applied, None).unwrap();
    assert!(other.is_file());
    assert!(keeper.is_file());
    assert!(manifest_file.is_file());
    assert_eq!(fs::read(&manifest_file).unwrap(), original_manifest_bytes);
    assert!(!target_ref.exists());
    assert!(!target_keeper.exists());
    let reference = db.track_reference_by_id(&"07".repeat(16)).unwrap().unwrap();
    assert_eq!(reference.virtual_path, virtual_path.to_string_lossy());
    assert_eq!(reference.album_manifest, manifest_file.to_string_lossy());
    assert_eq!(reference.keeper_path, canonical_text(&keeper));
    let virtual_track = db
        .get_track_by_path(&virtual_path.to_string_lossy())
        .unwrap()
        .unwrap();
    assert!(virtual_track.is_reference_active());
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn organizer_reference_manifest_recovery_and_external_modification_conflict() {
    let base = temp_root("ref-manifest-recover");
    let root = base.join("music");
    let ref_album = root.join("Album Ref");
    let keeper_album = root.join("Album Keeper");
    let keeper = keeper_album.join("01.flac");
    fs::create_dir_all(&keeper_album).unwrap();
    write_test_flac(&keeper);
    let identity = reference_identity(&keeper);
    write_reference_manifest(&ref_album, "02.flac", "../Album Keeper/01.flac", identity);
    let manifest_file = crate::references::manifest_path(&ref_album);
    let original_manifest = fs::read(&manifest_file).unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();
    crate::scan::scan_roots(
        std::slice::from_ref(&root),
        &db,
        crate::scan::ScanOptions::default(),
        &mut |_| {},
    )
    .unwrap();
    let keeper_track = db
        .get_track_by_path(&keeper.to_string_lossy())
        .unwrap()
        .unwrap();
    set_model_class(&db, &keeper_track, VocalClass::Instrumental);
    let journal_dir = base.join("journals");

    // Apply then simulate a crash before the journal reached `applied`.
    let built = build_plan_mode(
        &db,
        std::slice::from_ref(&root),
        PlaybackStatus::Stopped,
        None,
        OrganizeMode::File,
    )
    .unwrap();
    let journal = journal_from_plan(&built, "ref-recover");
    write_journal(&journal_dir, &journal).unwrap();
    run_apply(&db, None, &journal_dir, &journal).unwrap();
    let path = journal_path(&journal_dir, "ref-recover");
    let mut interrupted = load_journal(&path).unwrap();
    interrupted.state = "applying".into();
    interrupted.phase = Some("db_applied".into());
    interrupted.error = None;
    write_journal(&journal_dir, &interrupted).unwrap();
    let errors = recover_interrupted_journals(&db, None, &journal_dir, None);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(keeper.is_file());
    assert_eq!(fs::read(&manifest_file).unwrap(), original_manifest);
    let reference = db.track_reference_by_id(&"07".repeat(16)).unwrap().unwrap();
    assert_eq!(reference.keeper_path, canonical_text(&keeper));
    assert_eq!(reference.state, crate::references::ReferenceState::Active);

    // A later apply whose manifest is modified externally must not overwrite
    // the external bytes during rollback.
    let built = build_plan_mode(
        &db,
        std::slice::from_ref(&root),
        PlaybackStatus::Stopped,
        None,
        OrganizeMode::File,
    )
    .unwrap();
    let journal = journal_from_plan(&built, "ref-conflict");
    write_journal(&journal_dir, &journal).unwrap();
    run_apply(&db, None, &journal_dir, &journal).unwrap();
    fs::write(&manifest_file, b"external manifest edit").unwrap();
    let path = journal_path(&journal_dir, "ref-conflict");
    let applied = load_journal(&path).unwrap();
    let error = run_rollback(&db, None, &path, &applied, None).unwrap_err();
    assert!(error.to_string().contains("清单"), "{error}");
    assert_eq!(fs::read(&manifest_file).unwrap(), b"external manifest edit");
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn archive_applied_journals_moves_operation_group_and_refuses_pending_states() {
    let base = temp_root("archive-journals");
    let dir = base.join("organize");
    fs::create_dir_all(&dir).unwrap();
    let mut first = test_journal("applied-1", Vec::new(), Vec::new());
    first.operation_id = "op-1".into();
    first.batch_index = Some(0);
    first.batch_total = Some(2);
    let mut second = test_journal("applied-2", Vec::new(), Vec::new());
    second.operation_id = "op-1".into();
    second.batch_index = Some(1);
    second.batch_total = Some(2);
    let mut rolled = test_journal("rolled-1", Vec::new(), Vec::new());
    rolled.state = "rolled_back".into();
    let mut pending = test_journal("pending-1", Vec::new(), Vec::new());
    pending.state = "rolling_back".into();
    write_journal(&dir, &first).unwrap();
    write_journal(&dir, &second).unwrap();
    write_journal(&dir, &rolled).unwrap();

    // Archiving all applied refuses while an unfinished journal exists.
    write_journal(&dir, &pending).unwrap();
    let error = archive_applied_journals(&dir, None).unwrap_err();
    assert!(error.to_string().contains("未完成"), "{error}");
    fs::remove_file(dir.join("pending-1.json")).unwrap();

    let result = archive_applied_journals(&dir, Some("applied-1")).unwrap();
    assert_eq!(result.archived, ["applied-1", "applied-2"]);
    assert!(result.archive_dir.ends_with("archive"));
    assert!(!dir.join("applied-1.json").exists());
    assert!(!dir.join("applied-2.json").exists());
    assert!(dir.join("rolled-1.json").is_file());
    assert!(dir.join("archive/applied-1.json").is_file());
    assert!(dir.join("archive/applied-2.json").is_file());
    assert!(
        scan_journals(&dir)
            .iter()
            .all(|(_, journal)| journal.id == "rolled-1")
    );

    // Archiving all again is a no-op; a missing id is an explicit error.
    assert!(
        archive_applied_journals(&dir, None)
            .unwrap()
            .archived
            .is_empty()
    );
    assert!(archive_applied_journals(&dir, Some("missing")).is_err());

    // A second archived journal with the same filename gets a suffix rather
    // than overwriting the preserved history file.
    write_journal(&dir, &first).unwrap();
    let second_archive = archive_applied_journals(&dir, None).unwrap();
    assert_eq!(second_archive.archived, ["applied-1"]);
    assert!(dir.join("archive/applied-1-1.json").is_file());
    let _ = fs::remove_dir_all(&base);
}
