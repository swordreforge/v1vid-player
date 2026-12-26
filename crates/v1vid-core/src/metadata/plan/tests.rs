use super::*;
use crate::model::Track;
use std::fs;

fn temp_base(name: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!(
        "v1vid-metadata-plan-{}-{}-{}",
        std::process::id(),
        name,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&base).unwrap();
    base
}

fn write_wav(path: &Path) {
    // Minimal valid PCM WAV with one second of silence. Enough for lofty
    // to parse a WAV container and for scanner/rescan tests.
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let sample_rate = 8000u32;
    let channels = 1u16;
    let bits = 16u16;
    let samples = sample_rate;
    let data_len = samples * u32::from(channels) * u32::from(bits) / 8;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(
        &(sample_rate * u32::from(channels) * u32::from(bits) / 8).to_le_bytes(),
    );
    bytes.extend_from_slice(&(channels * bits / 8).to_le_bytes());
    bytes.extend_from_slice(&bits.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    bytes.resize(bytes.len() + data_len as usize, 0);
    fs::write(path, bytes).unwrap();
}

#[test]
fn inventory_reports_raw_missing_fields_and_local_plan_fills_blanks() {
    let base = temp_base("local");
    let root = base.join("music");
    let album = root.join("Artist").join("Album");
    let first = album.join("01 - First Song.wav");
    let second = album.join("02 - Second Song.wav");
    write_wav(&first);
    write_wav(&second);
    let db = Db::open(&base.join("library.db")).unwrap();
    for song in [&first, &second] {
        let track = crate::scan::read_track(song, Default::default()).unwrap();
        db.upsert_track(&track).unwrap();
    }
    let inventory = inventory(&db, std::slice::from_ref(&root), None).unwrap();
    assert_eq!(inventory.files, 2);
    assert_eq!(inventory.missing.title, 2);
    assert_eq!(inventory.missing.album, 2);
    assert_eq!(inventory.missing.track_no, 2);

    let plan = build_plan(
        &db,
        std::slice::from_ref(&root),
        &MetadataPlanOptions::default(),
        None,
    )
    .unwrap();
    assert_eq!(plan.public.entries.len(), 1);
    assert_eq!(plan.public.entries[0].action, MetadataAction::Apply);
    let changes = &plan.folders[0].files[0].changes;
    assert!(
        changes
            .iter()
            .any(|c| c.field == MetadataField::Title && c.new == "First Song")
    );
    assert!(
        changes
            .iter()
            .any(|c| c.field == MetadataField::Album && c.new == "Album")
    );
    assert!(
        changes
            .iter()
            .any(|c| c.field == MetadataField::TrackNo && c.new == "1")
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn cue_album_is_skipped_not_planned() {
    let base = temp_base("cue");
    let root = base.join("music");
    let album = root.join("Album");
    let media = album.join("album.wav");
    write_wav(&media);
    let db = Db::open(&base.join("library.db")).unwrap();
    db.upsert_track(&Track {
        path: format!("{}#cue1", media.to_string_lossy()),
        media_path: Some(media.to_string_lossy().into_owned()),
        title: "Span".into(),
        album: "Album".into(),
        cue_start_ms: Some(0),
        cue_end_ms: Some(1000),
        ..Track::default()
    })
    .unwrap();
    let plan = build_plan(
        &db,
        std::slice::from_ref(&root),
        &MetadataPlanOptions::default(),
        None,
    )
    .unwrap();
    assert_eq!(
        plan.public.entries[0].reason_code.as_deref(),
        Some("cue_span_unsupported")
    );
    assert!(plan.folders.is_empty());
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn online_field_changes_only_overwrite_when_whitelisted() {
    let file = ProbedFile {
        path: "/music/Artist/Album/01 - Track.wav".into(),
        format: "wav".into(),
        writable: true,
        readable: true,
        size: 1,
        mtime: 1,
        duration_ms: Some(1000),
        tags: crate::metadata::probe::RawTags {
            title: Some("Original".into()),
            ..Default::default()
        },
        has_cover: false,
    };
    let candidate = AlbumCandidate {
        source: MetadataSource::Deezer,
        id: "1".into(),
        album: "Album".into(),
        artist: "Artist".into(),
        track_count: 1,
        cover: None,
        date: "2020".into(),
    };
    let track = CandidateTrack {
        title: "Track".into(),
        artist: "Artist".into(),
        duration_s: 1.0,
        track: 1,
        disc: 1,
    };
    let keep = propose_online_changes(
        &file,
        Some(&track),
        &candidate,
        Vec::new(),
        &MetadataPlanOptions::default(),
    );
    assert!(
        !keep
            .iter()
            .any(|change| change.field == MetadataField::Title)
    );
    assert!(
        keep.iter()
            .any(|change| change.field == MetadataField::Album)
    );

    let overwrite = MetadataPlanOptions {
        overwrite: vec![MetadataField::Title],
        ..MetadataPlanOptions::default()
    };
    let replaced = propose_online_changes(&file, Some(&track), &candidate, Vec::new(), &overwrite);
    let title = replaced
        .iter()
        .find(|change| change.field == MetadataField::Title)
        .unwrap();
    assert_eq!(title.old.as_deref(), Some("Original"));
    assert_eq!(title.new, "Track");
    assert!(title.overwrite);
}

#[test]
fn plan_token_changes_when_planned_file_changes() {
    let base = temp_base("token");
    let root = base.join("music");
    let album = root.join("Artist").join("Album");
    let song = album.join("01 - Song.wav");
    write_wav(&song);
    let db = Db::open(&base.join("library.db")).unwrap();
    let track = crate::scan::read_track(&song, Default::default()).unwrap();
    db.upsert_track(&track).unwrap();
    let first = build_plan(
        &db,
        std::slice::from_ref(&root),
        &MetadataPlanOptions::default(),
        None,
    )
    .unwrap();
    // Rewrite bytes while keeping the file a valid WAV and making the
    // planned hash/size observably different.
    let file = fs::OpenOptions::new().write(true).open(&song).unwrap();
    file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000))
        .unwrap();
    drop(file);
    let second = build_plan(
        &db,
        std::slice::from_ref(&root),
        &MetadataPlanOptions::default(),
        None,
    )
    .unwrap();
    assert_ne!(first.public.token, second.public.token);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn parallel_plan_prerequisites_hash_all_planned_files_deterministically() {
    let base = temp_base("parallel-hash");
    let root = base.join("music");
    let album = root.join("Artist").join("Album");
    let first = album.join("01 - First.wav");
    let second = album.join("02 - Second.wav");
    write_wav(&first);
    write_wav(&second);
    let db = Db::open(&base.join("library.db")).unwrap();
    for song in [&first, &second] {
        let track = crate::scan::read_track(song, Default::default()).unwrap();
        db.upsert_track(&track).unwrap();
    }
    let options = MetadataPlanOptions::default();
    let first_plan = build_plan(&db, std::slice::from_ref(&root), &options, None).unwrap();
    let planned: Vec<_> = first_plan
        .folders
        .iter()
        .flat_map(|folder| folder.files.iter())
        .collect();
    assert_eq!(planned.len(), 2);
    for file in &planned {
        assert_eq!(file.before_hash, hash_file(Path::new(&file.path)).unwrap());
        assert!(!file.before_hash.is_empty());
    }
    let second_plan = build_plan(&db, std::slice::from_ref(&root), &options, None).unwrap();
    assert_eq!(first_plan.public.token, second_plan.public.token);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn inventory_and_plan_report_progress_until_completion() {
    let base = temp_base("progress");
    let root = base.join("music");
    let song = root.join("Artist").join("Album").join("01 - Song.wav");
    write_wav(&song);
    let db = Db::open(&base.join("library.db")).unwrap();
    let track = crate::scan::read_track(&song, Default::default()).unwrap();
    db.upsert_track(&track).unwrap();

    let mut inventory_updates = Vec::new();
    inventory_with_progress(&db, std::slice::from_ref(&root), None, &mut |update| {
        inventory_updates.push((update.done, update.total, update.current));
    })
    .unwrap();
    assert!(!inventory_updates.is_empty());
    assert!(
        inventory_updates
            .windows(2)
            .all(|pair| pair[0].0 <= pair[1].0)
    );
    let last = inventory_updates.last().unwrap();
    assert_eq!(last.0, last.1);
    assert_eq!(last.1, 1);
    assert!(last.2.contains("盘点完成"));

    let mut plan_updates = Vec::new();
    build_plan_with_progress(
        &db,
        std::slice::from_ref(&root),
        &MetadataPlanOptions::default(),
        None,
        &mut |update| {
            plan_updates.push((update.done, update.total, update.current));
        },
    )
    .unwrap();
    assert!(!plan_updates.is_empty());
    assert!(plan_updates.windows(2).all(|pair| pair[0].0 <= pair[1].0));
    let last = plan_updates.last().unwrap();
    assert_eq!(last.0, last.1);
    assert_eq!(last.1, 1);
    assert!(
        plan_updates
            .iter()
            .any(|(_, _, label)| label.contains("读取标签"))
    );
    assert!(
        plan_updates
            .iter()
            .any(|(_, _, label)| label.contains("整理补全变更"))
    );
    let _ = fs::remove_dir_all(&base);
}

fn tag_file_complete(path: &Path) {
    use lofty::config::WriteOptions;
    use lofty::file::TaggedFileExt;
    use lofty::picture::{MimeType, Picture, PictureType};
    use lofty::tag::{ItemKey, Tag, TagExt};
    let tagged = lofty::read_from_path(path).unwrap();
    let tag_type = tagged.primary_tag_type();
    let mut tag = tagged
        .primary_tag()
        .cloned()
        .unwrap_or_else(|| Tag::new(tag_type));
    for (key, value) in [
        (ItemKey::TrackTitle, "Complete Song"),
        (ItemKey::TrackArtist, "Complete Artist"),
        (ItemKey::AlbumTitle, "Complete Album"),
        (ItemKey::AlbumArtist, "Complete Artist"),
        (ItemKey::TrackNumber, "1"),
        (ItemKey::TrackTotal, "1"),
        (ItemKey::DiscNumber, "1"),
        (ItemKey::DiscTotal, "1"),
        (ItemKey::RecordingDate, "2020-01-02"),
        (ItemKey::Genre, "Test"),
    ] {
        tag.insert_text(key, value.to_string());
    }
    let png = include_bytes!("../../../../../assets/icon/v1vid-16.png");
    tag.push_picture(
        Picture::unchecked(png.to_vec())
            .pic_type(PictureType::CoverFront)
            .mime_type(MimeType::Png)
            .description("Front Cover")
            .build(),
    );
    tag.save_to_path(path, WriteOptions::default()).unwrap();
}

#[test]
fn complete_directory_skips_online_queries_even_when_online_enabled() {
    let base = temp_base("skip-online");
    let root = base.join("music");
    let album = root.join("Complete Artist").join("Complete Album");
    let song = album.join("01 - Complete Song.wav");
    write_wav(&song);
    tag_file_complete(&song);
    let db = Db::open(&base.join("library.db")).unwrap();
    let track = crate::scan::read_track(&song, Default::default()).unwrap();
    db.upsert_track(&track).unwrap();
    let client = OnlineClient::new(base.join("cache"));
    let options = MetadataPlanOptions {
        sources: vec![
            MetadataSource::Deezer,
            MetadataSource::Itunes,
            MetadataSource::Qq,
        ],
        ..MetadataPlanOptions::default()
    };
    let started = std::time::Instant::now();
    let plan = build_plan_with_progress(
        &db,
        std::slice::from_ref(&root),
        &options,
        Some(&client),
        &mut |_| {},
    )
    .unwrap();
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "complete directory should not wait on providers"
    );
    let entry = &plan.public.entries[0];
    assert_eq!(entry.action, MetadataAction::Skip);
    assert_eq!(entry.reason_code.as_deref(), Some("no_changes"));
    assert!(entry.source.is_none());
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn malformed_sibling_is_skipped_with_warning_without_blocking_valid_file() {
    let base = temp_base("bad-sibling");
    let root = base.join("music");
    let album = root.join("Artist").join("Album");
    let good = album.join("01 - Good Song.wav");
    let bad = album.join("02 - Broken.flac");
    write_wav(&good);
    fs::write(&bad, b"not a flac file").unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();
    let track = crate::scan::read_track(&good, Default::default()).unwrap();
    db.upsert_track(&track).unwrap();
    db.upsert_track(&Track {
        path: bad.to_string_lossy().into_owned(),
        ..Track::default()
    })
    .unwrap();
    let inventory = inventory(&db, std::slice::from_ref(&root), None).unwrap();
    assert_eq!(inventory.files, 1);
    assert!(
        inventory
            .skipped
            .iter()
            .any(|item| item.contains("unreadable"))
    );
    let plan = build_plan_with_progress(
        &db,
        std::slice::from_ref(&root),
        &MetadataPlanOptions::default(),
        None,
        &mut |_| {},
    )
    .unwrap();
    let entry = &plan.public.entries[0];
    assert_eq!(entry.action, MetadataAction::Apply);
    assert!(
        entry
            .warnings
            .iter()
            .any(|warning| warning.contains("unreadable")),
        "{:?}",
        entry.warnings
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn unicode_and_emoji_names_plan_without_panicking() {
    let base = temp_base("unicode");
    let root = base.join("music");
    let album = root.join("音乐人🎵").join("专辑（测试）");
    let song = album.join("01 - 晴天 🌧.wav");
    write_wav(&song);
    let db = Db::open(&base.join("library.db")).unwrap();
    let track = crate::scan::read_track(&song, Default::default()).unwrap();
    db.upsert_track(&track).unwrap();
    let plan = build_plan_with_progress(
        &db,
        std::slice::from_ref(&root),
        &MetadataPlanOptions::default(),
        None,
        &mut |_| {},
    )
    .unwrap();
    let entry = &plan.public.entries[0];
    assert_eq!(entry.action, MetadataAction::Apply);
    let file = &entry.files[0];
    assert!(
        file.changes.iter().any(|change| {
            change.field == MetadataField::Title && change.new.contains("晴天")
        })
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn only_filter_and_compilation_directory_skip_work() {
    let base = temp_base("only-compilation");
    let root = base.join("music");
    let keep = root.join("Artist").join("Keep Album");
    let skip = root.join("Artist").join("单曲及未收录发行");
    let keep_song = keep.join("01 - Keep.wav");
    write_wav(&keep_song);
    let db = Db::open(&base.join("library.db")).unwrap();
    let track = crate::scan::read_track(&keep_song, Default::default()).unwrap();
    db.upsert_track(&track).unwrap();
    let options = MetadataPlanOptions {
        only: Some("Keep Album".into()),
        ..MetadataPlanOptions::default()
    };
    let plan = build_plan_with_progress(
        &db,
        std::slice::from_ref(&root),
        &options,
        None,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(plan.public.entries.len(), 1);
    assert!(plan.public.entries[0].folder.contains("Keep Album"));

    for index in 1..=4 {
        write_wav(&skip.join(format!("{index:02} - Track.wav")));
    }
    for entry in std::fs::read_dir(&skip).unwrap().flatten() {
        let track = crate::scan::read_track(&entry.path(), Default::default()).unwrap();
        db.upsert_track(&track).unwrap();
    }
    let plan = build_plan_with_progress(
        &db,
        std::slice::from_ref(&root),
        &MetadataPlanOptions::default(),
        None,
        &mut |_| {},
    )
    .unwrap();
    let compilation = plan
        .public
        .entries
        .iter()
        .find(|entry| entry.folder.contains("单曲"))
        .unwrap();
    assert_eq!(compilation.action, MetadataAction::Skip);
    assert_eq!(compilation.reason_code.as_deref(), Some("compilation_skip"));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn local_overwrite_whitelist_only_replaces_existing_title_when_requested() {
    use lofty::config::WriteOptions;
    use lofty::file::TaggedFileExt;
    use lofty::tag::{ItemKey, Tag, TagExt};

    let base = temp_base("local-overwrite");
    let root = base.join("music");
    let album = root.join("Artist").join("Album");
    let song = album.join("01 - Filename Title.wav");
    write_wav(&song);
    {
        let tagged = lofty::read_from_path(&song).unwrap();
        let tag_type = tagged.primary_tag_type();
        let mut tag = tagged
            .primary_tag()
            .cloned()
            .unwrap_or_else(|| Tag::new(tag_type));
        tag.insert_text(ItemKey::TrackTitle, "Existing Title".into());
        tag.save_to_path(&song, WriteOptions::default()).unwrap();
    }
    let db = Db::open(&base.join("library.db")).unwrap();
    let track = crate::scan::read_track(&song, Default::default()).unwrap();
    db.upsert_track(&track).unwrap();
    let default = build_plan_with_progress(
        &db,
        std::slice::from_ref(&root),
        &MetadataPlanOptions::default(),
        None,
        &mut |_| {},
    )
    .unwrap();
    let file = &default.public.entries[0].files[0];
    assert!(
        !file
            .changes
            .iter()
            .any(|change| change.field == MetadataField::Title),
        "{:?}",
        file.changes
    );
    let overwrite = MetadataPlanOptions {
        overwrite: vec![MetadataField::Title],
        ..MetadataPlanOptions::default()
    };
    let replaced = build_plan_with_progress(
        &db,
        std::slice::from_ref(&root),
        &overwrite,
        None,
        &mut |_| {},
    )
    .unwrap();
    let title = replaced.public.entries[0].files[0]
        .changes
        .iter()
        .find(|change| change.field == MetadataField::Title)
        .unwrap();
    assert_eq!(title.old.as_deref(), Some("Existing Title"));
    assert_eq!(title.new, "Filename Title");
    assert!(title.overwrite);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn missing_indexed_file_is_reported_without_blocking_other_albums() {
    let base = temp_base("missing-indexed");
    let root = base.join("music");
    let good_album = root.join("Artist").join("Good");
    let good = good_album.join("01 - Good.wav");
    write_wav(&good);
    let db = Db::open(&base.join("library.db")).unwrap();
    let track = crate::scan::read_track(&good, Default::default()).unwrap();
    db.upsert_track(&track).unwrap();
    let missing = root.join("Artist").join("Gone").join("01 - Gone.wav");
    db.upsert_track(&Track {
        path: missing.to_string_lossy().into_owned(),
        ..Track::default()
    })
    .unwrap();
    let inventory = inventory(&db, std::slice::from_ref(&root), None).unwrap();
    assert_eq!(inventory.files, 1);
    assert!(inventory.skipped.iter().any(|item| item.contains("Gone")));
    let plan = build_plan_with_progress(
        &db,
        std::slice::from_ref(&root),
        &MetadataPlanOptions::default(),
        None,
        &mut |_| {},
    )
    .unwrap();
    let gone = plan
        .public
        .entries
        .iter()
        .find(|entry| entry.folder.contains("Gone"))
        .unwrap();
    assert_eq!(gone.action, MetadataAction::Skip);
    assert_eq!(gone.reason_code.as_deref(), Some("no_readable_audio"));
    assert!(
        plan.public
            .entries
            .iter()
            .any(|entry| entry.folder.contains("Good") && entry.action == MetadataAction::Apply)
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
#[ignore = "manual local-plan smoke test on a copied library DB"]
fn live_local_plan_from_database_smoke() {
    let db_path = std::env::var("V1VID_SMOKE_DB").expect("V1VID_SMOKE_DB");
    let root =
        std::path::PathBuf::from(std::env::var("V1VID_SMOKE_ROOT").expect("V1VID_SMOKE_ROOT"));
    let db = Db::open(std::path::Path::new(&db_path)).unwrap();
    let started = std::time::Instant::now();
    let mut updates = 0usize;
    let mut last_bucket = 0usize;
    let plan = build_plan_with_progress(
        &db,
        &[root],
        &MetadataPlanOptions::default(),
        None,
        &mut |update| {
            updates += 1;
            let bucket = (update.done * 10).checked_div(update.total).unwrap_or(0);
            if bucket > last_bucket || updates == 1 {
                last_bucket = bucket;
                println!(
                    "目录 {}/{} · 阶段 {}/{} · {}",
                    update.done,
                    update.total,
                    update.stage_done,
                    update.stage_total,
                    update.current
                );
            }
        },
    )
    .unwrap();
    println!(
        "local plan: {} entries, changed files {}, changes {}, covers {}, skipped {}, elapsed {:?}, updates {}",
        plan.public.entries.len(),
        plan.public.summary.changed_files,
        plan.public.summary.field_changes,
        plan.public.summary.covers,
        plan.public.summary.skipped,
        started.elapsed(),
        updates
    );
    assert!(!plan.public.entries.is_empty());
}

#[test]
#[ignore = "manual smoke test; set V1VID_SMOKE_ALBUM_DIR to a read-only album folder"]
fn live_online_plan_smoke() {
    let dir = std::env::var("V1VID_SMOKE_ALBUM_DIR").expect("V1VID_SMOKE_ALBUM_DIR");
    let dir = PathBuf::from(dir);
    let root = std::env::var("V1VID_SMOKE_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| dir.parent().unwrap_or(&dir).to_path_buf());
    let base = temp_base("live-smoke");
    let db = Db::open(&base.join("library.db")).unwrap();
    for entry in fs::read_dir(&dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_file()
            && crate::scan::is_audio(&path)
            && let Some(track) = crate::scan::read_track(&path, Default::default())
        {
            db.upsert_track(&track).unwrap();
        }
    }
    let cache = base.join("cache");
    let client = OnlineClient::new(cache);
    let options = MetadataPlanOptions {
        sources: vec![
            MetadataSource::Deezer,
            MetadataSource::Itunes,
            MetadataSource::Qq,
        ],
        overwrite: vec![MetadataField::Title],
        ..MetadataPlanOptions::default()
    };
    let plan = build_plan(&db, &[root], &options, Some(&client)).unwrap();
    println!("{}", serde_json::to_string_pretty(&plan.public).unwrap());
    assert_eq!(plan.public.entries.len(), 1);
    assert_ne!(plan.public.entries[0].source, Some(MetadataSource::Local));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn inventory_skips_unreadable_and_does_not_write_files() {
    let base = temp_base("readonly");
    let root = base.join("music");
    let album = root.join("Artist").join("Album");
    fs::create_dir_all(&album).unwrap();
    let bad = album.join("01 - bad.wav");
    fs::write(&bad, b"broken").unwrap();
    let before = fs::read(&bad).unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();
    db.upsert_track(&Track {
        path: bad.to_string_lossy().into_owned(),
        ..Track::default()
    })
    .unwrap();
    let inv = inventory(&db, std::slice::from_ref(&root), None).unwrap();
    assert_eq!(inv.files, 0);
    assert!(inv.skipped.iter().any(|item| item.contains("unreadable")));
    assert_eq!(fs::read(&bad).unwrap(), before);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn unsupported_format_shows_missing_fields_read_only() {
    let base = temp_base("unsupported-display");
    let root = base.join("music");
    let album = root.join("Artist").join("Album");
    std::fs::create_dir_all(&album).unwrap();
    // WavPack (APEv2) is readable but not writable by metadata completion.
    let media = album.join("01 - Song.wv");
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/corpus/wavpack/tone.wv");
    std::fs::copy(&corpus, &media).unwrap();
    let before = std::fs::read(&media).unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();
    let track = crate::scan::read_track(&media, Default::default()).unwrap();
    db.upsert_track(&track).unwrap();
    let plan = build_plan(
        &db,
        std::slice::from_ref(&root),
        &MetadataPlanOptions::default(),
        None,
    )
    .unwrap();
    assert!(
        plan.folders.is_empty(),
        "unsupported format must not be writable"
    );
    let entry = &plan.public.entries[0];
    assert_eq!(entry.reason_code.as_deref(), Some("unsupported_format"));
    let file = &entry.files[0];
    assert!(!file.writable);
    assert!(
        !file.changes.is_empty(),
        "missing fields should still be displayed for unsupported formats"
    );
    assert!(
        file.changes
            .iter()
            .any(|change| change.field == MetadataField::Title),
        "{:?}",
        file.changes
    );
    assert!(
        file.warnings
            .iter()
            .any(|warning| warning.contains("仅预览"))
    );
    assert_eq!(std::fs::read(&media).unwrap(), before);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn unsupported_format_album_can_still_plan_cover_sidecar_only() {
    let base = temp_base("unsupported-sidecar");
    let root = base.join("music");
    let album = root.join("Artist").join("Album");
    std::fs::create_dir_all(&album).unwrap();
    let media = album.join("01 - Song.wv");
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/corpus/wavpack/tone.wv");
    std::fs::copy(&corpus, &media).unwrap();
    let before = std::fs::read(&media).unwrap();
    // Existing folder.jpg is used as local cover source; with sidecar on,
    // cover.jpg can be added without touching the audio file.
    let mut cover_bytes = vec![0xFF, 0xD8];
    cover_bytes.extend_from_slice(&[0xAB; 128]);
    std::fs::write(album.join("folder.jpg"), &cover_bytes).unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();
    let track = crate::scan::read_track(&media, Default::default()).unwrap();
    db.upsert_track(&track).unwrap();
    let options = MetadataPlanOptions {
        sidecar: true,
        ..MetadataPlanOptions::default()
    };
    let plan = build_plan(&db, std::slice::from_ref(&root), &options, None).unwrap();
    let entry = &plan.public.entries[0];
    assert_eq!(entry.action, MetadataAction::Apply, "{entry:?}");
    assert_eq!(plan.public.summary.changed_files, 0);
    assert_eq!(plan.public.summary.covers, 1);
    assert!(plan.folders[0].files.is_empty());
    let sidecar = plan.folders[0].sidecar.as_ref().unwrap();
    assert!(sidecar.path.ends_with("cover.jpg"));
    assert_eq!(sidecar.bytes, cover_bytes);
    assert_eq!(
        entry.files[0]
            .cover
            .as_ref()
            .map(|cover| cover.action.as_str()),
        Some("sidecar")
    );
    assert!(
        entry.files[0]
            .changes
            .iter()
            .any(|change| change.field == MetadataField::Title)
    );
    let journal = crate::metadata::job::apply_plan_blocking(
        &db,
        &plan,
        &base.join("metadata"),
        Default::default(),
    )
    .unwrap();
    assert_eq!(journal.state, "applied");
    assert_eq!(std::fs::read(album.join("cover.jpg")).unwrap(), cover_bytes);
    assert_eq!(std::fs::read(&media).unwrap(), before);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn cue_inventory_and_plan_show_read_only_and_sidecar_special() {
    let base = temp_base("cue-display");
    let root = base.join("music");
    let album = root.join("Album");
    std::fs::create_dir_all(&album).unwrap();
    let media = album.join("album.wav");
    write_wav(&media);
    let mut cover_bytes = vec![0xFF, 0xD8];
    cover_bytes.extend_from_slice(&[0xCD; 64]);
    std::fs::write(album.join("folder.jpg"), &cover_bytes).unwrap();
    let original = std::fs::read(&media).unwrap();
    let db = Db::open(&base.join("library.db")).unwrap();
    db.upsert_track(&Track {
        path: format!("{}#cue1", media.to_string_lossy()),
        media_path: Some(media.to_string_lossy().into_owned()),
        title: "Span".into(),
        album: "Album".into(),
        cue_start_ms: Some(0),
        cue_end_ms: Some(1000),
        ..Track::default()
    })
    .unwrap();
    let inv = inventory(&db, std::slice::from_ref(&root), None).unwrap();
    let folder = &inv.folders_detail[0];
    assert!(!folder.writable);
    assert_eq!(
        folder.skip_reason_code.as_deref(),
        Some("cue_span_unsupported")
    );
    assert!(folder.missing.title > 0, "{folder:?}");
    let plan = build_plan(
        &db,
        std::slice::from_ref(&root),
        &MetadataPlanOptions::default(),
        None,
    )
    .unwrap();
    assert_eq!(
        plan.public.entries[0].reason_code.as_deref(),
        Some("cue_span_unsupported")
    );
    assert!(!plan.public.entries[0].files[0].writable);
    assert!(plan.folders.is_empty());

    let options = MetadataPlanOptions {
        sidecar: true,
        ..MetadataPlanOptions::default()
    };
    let plan = build_plan(&db, std::slice::from_ref(&root), &options, None).unwrap();
    assert_eq!(plan.public.entries[0].action, MetadataAction::Apply);
    assert!(plan.folders[0].files.is_empty());
    assert!(plan.folders[0].sidecar.is_some());
    let journal = crate::metadata::job::apply_plan_blocking(
        &db,
        &plan,
        &base.join("metadata"),
        Default::default(),
    )
    .unwrap();
    assert_eq!(journal.state, "applied");
    assert!(album.join("cover.jpg").exists());
    assert_eq!(std::fs::read(&media).unwrap(), original);
    let _ = std::fs::remove_dir_all(&base);
}
