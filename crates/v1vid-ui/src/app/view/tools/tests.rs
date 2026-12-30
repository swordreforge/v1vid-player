use super::*;
use crate::app::View;
use v1vid_core::vocal::VocalStatus;

#[test]
fn tools_page_builds_in_loading_running_and_old_daemon_states() {
    let mut app = App {
        view: View::Tools,
        ..App::default()
    };
    let _ = app.tools_page_owned();

    app.vocal_supported = Some(true);
    app.vocal_status = VocalStatus {
        running: true,
        total: 4,
        done: 1,
        analyzed: 1,
        current: Some("Song".into()),
        errors: 1,
        last_error: Some("decode failed".into()),
        ..VocalStatus::default()
    };
    app.vocal_running = true;
    let _ = app.tools_page_owned();

    app.vocal_supported = Some(false);
    let _ = app.tools_page_owned();

    app.vocal_supported = Some(true);
    app.organize_supported = Some(true);
    app.organize_status = v1vid_core::api::OrganizeStatus {
        running: true,
        operation: Some("apply".into()),
        total: 2,
        done: 1,
        moved: 1,
        current: Some("/music/a.flac".into()),
        last_journal: Some(v1vid_core::api::OrganizeJournalSummary {
            id: "j1".into(),
            created_at: 1,
            updated_at: 1,
            state: "applying".into(),
            files: 2,
            tracks: 1,
            bytes: 10,
            error: None,
        }),
        ..Default::default()
    };
    app.organize_running = true;
    let _ = app.tools_page_owned();

    app.organize_running = false;
    app.organize_supported = Some(false);
    let _ = app.tools_page_owned();

    // The manual classification tab is a compact song list and builds for
    // pending songs and an empty queue without any extra side effect.
    app.tools_tab = ToolsTab::Manual;
    app.vocal_supported = Some(false);
    let _ = app.tools_page_owned();
    app.vocal_supported = Some(true);
    app.tracks = std::sync::Arc::new(v1vid_core::api::LibrarySnapshot::from_tracks(vec![
        v1vid_core::model::Track {
            path: "/music/Album/01.flac".into(),
            title: "Unknown Song".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            ..Default::default()
        },
    ]));
    app.vocal_derived =
        crate::app::services::derive_vocal(&v1vid_core::api::VocalSnapshot::default(), &app.tracks);
    let _ = app.tools_page_owned();

    // Metadata completion is its own child tab, not a card in Overview.
    app.tools_tab = ToolsTab::Metadata;
    app.metadata_supported = None;
    let _ = app.tools_page_owned();
    app.metadata_supported = Some(false);
    let _ = app.tools_page_owned();
    app.metadata_supported = Some(true);
    app.metadata_inventory = Some(v1vid_core::api::MetadataInventory {
        files: 3,
        folders: 1,
        missing: v1vid_core::api::MetadataInventoryFieldCounts {
            title: 1,
            cover: 2,
            ..Default::default()
        },
        folders_detail: Vec::new(),
        skipped: vec!["x: unreadable".into()],
    });
    app.metadata_plan = Some(v1vid_core::api::MetadataPlan {
        token: "tok".into(),
        options: Default::default(),
        summary: v1vid_core::api::MetadataSummary {
            albums: 2,
            proposed_albums: 1,
            files: 3,
            changed_files: 2,
            field_changes: 4,
            covers: 1,
            skipped: 1,
            ambiguous: 0,
            unsupported: 0,
        },
        entries: vec![
            v1vid_core::api::MetadataPlanEntry {
                folder: "/music/Album".into(),
                action: MetadataAction::Apply,
                source: Some(MetadataSource::Local),
                score: Some(1.0),
                candidate: None,
                files: Vec::new(),
                reason: None,
                reason_code: None,
                warnings: Vec::new(),
            },
            v1vid_core::api::MetadataPlanEntry {
                folder: "/music/Skip".into(),
                action: MetadataAction::Skip,
                source: None,
                score: None,
                candidate: None,
                files: Vec::new(),
                reason: Some("分数不足".into()),
                reason_code: Some("score_too_low".into()),
                warnings: Vec::new(),
            },
        ],
    });
    app.metadata_status = v1vid_core::api::MetadataStatus {
        running: true,
        operation: Some("apply".into()),
        total: 2,
        done: 1,
        changed: 1,
        current: Some("/music/Album/01.flac".into()),
        last_error: Some("warn".into()),
        last_journal: Some(MetadataJournalSummary {
            id: "mj1".into(),
            created_at: 1,
            updated_at: 1,
            state: "applying".into(),
            files: 1,
            fields: 1,
            covers: 0,
            failed: 1,
            failures: vec![v1vid_core::api::MetadataFailure {
                path: "/music/Album/02.flac".into(),
                error: "写入校验失败（/music/Album/02.flac，字段 title）：当前 None，期望 Some(\"Title\")".into(),
            }],
            error: Some("1 个文件失败，1 个文件已成功写入".into()),
        }),
        rollback_journal: Some(MetadataJournalSummary {
            id: "mj0".into(),
            created_at: 1,
            updated_at: 1,
            state: "applied".into(),
            files: 1,
            fields: 1,
            covers: 1,
            failed: 0,
            failures: Vec::new(),
            error: None,
        }),
        ..Default::default()
    };
    app.metadata_running = true;
    let _ = app.tools_page_owned();
    app.metadata_running = false;
    app.metadata_rollback_armed = true;
    let _ = app.tools_page_owned();

    // Async plan with overall + stage progress, then a status-read error
    // that must not hide the operation error, then plan ready/disabled
    // explanations.
    app.metadata_rollback_armed = false;
    app.metadata_planning = true;
    app.metadata_status.planning = true;
    app.metadata_status.operation = Some("plan".into());
    app.metadata_status.total = 419;
    app.metadata_status.done = 120;
    app.metadata_status.stage_done = 3;
    app.metadata_status.stage_total = 18;
    app.metadata_status.current = Some("联网检索 3/18：iTunes".into());
    let _ = app.tools_page_owned();
    app.metadata_planning = false;
    app.metadata_status.planning = false;
    app.metadata_status_error = Some("状态读取超时".into());
    app.metadata_error = Some("provider timeout".into());
    let _ = app.tools_page_owned();
    app.metadata_status_error = None;
    app.metadata_error = None;
    app.metadata_plan = Some(v1vid_core::api::MetadataPlan {
        token: "tok2".into(),
        options: Default::default(),
        summary: v1vid_core::api::MetadataSummary {
            changed_files: 0,
            covers: 0,
            skipped: 4,
            ..Default::default()
        },
        entries: Vec::new(),
    });
    let _ = app.tools_page_owned();
    assert_eq!(ToolsTab::Metadata.label(), "元数据补全");
}

#[test]
fn metadata_journal_summary_explains_partial_failures() {
    let summary = MetadataJournalSummary {
        id: "j1".into(),
        created_at: 1,
        updated_at: 1,
        state: "applied".into(),
        files: 2,
        fields: 2,
        covers: 0,
        failed: 1,
        failures: vec![v1vid_core::api::MetadataFailure {
            path: "/music/Album/02.flac".into(),
            error: "替换原文件失败（/music/Album/02.flac）：Permission denied (os error 13)".into(),
        }],
        error: Some("1 个文件失败，1 个文件已成功写入".into()),
    };
    assert!(metadata_journal_state_label(&summary).contains("部分失败"));
    let lines = metadata_failure_lines(&summary);
    assert_eq!(lines.len(), 1);
    assert!(lines[0].contains("02.flac"));
    assert!(lines[0].contains("Permission denied"));
    assert!(lines[0].contains("替换原文件失败"));
}

#[test]
fn slim_tab_builds_in_loading_running_result_plan_and_old_daemon_states() {
    use crate::app::ToolsTab;
    use v1vid_core::api::{
        SlimAnalyzeOptions, SlimConfidence, SlimEntry, SlimGroup, SlimJournalSummary, SlimKind,
        SlimNote, SlimPlan, SlimPlanConflict, SlimPlanEntry, SlimPlanSummary, SlimResult,
        SlimStatus, SlimSummary,
    };

    let mut app = App {
        view: View::Tools,
        tools_tab: ToolsTab::Slim,
        ..App::default()
    };
    assert_eq!(ToolsTab::Slim.label(), "曲库瘦身");

    // Loading and old daemon states build before any analysis exists.
    let _ = app.tools_page_owned();
    app.slim_supported = Some(false);
    let _ = app.tools_page_owned();
    app.slim_supported = Some(true);

    let entry = |path: &str, keeper: bool, hint: Option<&str>| SlimEntry {
        path: path.into(),
        title: "Song".into(),
        artist: "Artist".into(),
        album: "Album".into(),
        quality_label: "FLAC 16bit/44.1kHz".into(),
        duration_ms: 123_000,
        size: 4096,
        codec: Some("flac".into()),
        bitrate: Some(900),
        sample_rate: Some(44_100),
        channels: Some(2),
        track_no: Some(1),
        disc_no: Some(1),
        has_cover: true,
        vocal_class: None,
        vocal_source: None,
        spectral_ceiling_khz: Some(16.0),
        quality_hint: hint.map(str::to_string),
        keeper,
    };
    let group = |id: &str, kind: SlimKind, keeper: Option<&str>, paths: &[&str]| SlimGroup {
        id: id.into(),
        kind,
        confidence: SlimConfidence::Strong,
        keeper: keeper.map(str::to_string),
        entries: paths
            .iter()
            .map(|path| entry(path, keeper == Some(*path), None))
            .collect(),
        reasons: vec![SlimNote::new("fingerprint_match", "音频指纹相似度 0.931")],
        conflicts: Vec::new(),
        bytes_reclaimable: 4096,
    };
    let mut exact = group(
        "exact_file-001",
        SlimKind::ExactFile,
        Some("/music/exact/a.flac"),
        &["/music/exact/a.flac", "/music/exact/b.flac"],
    );
    exact.reasons = vec![SlimNote::new("exact_sha256", "文件内容 SHA-256 完全一致")];
    let mut audio = group(
        "audio_identical-001",
        SlimKind::AudioIdentical,
        Some("/music/pcm/a.wav"),
        &["/music/pcm/a.wav", "/music/pcm/b.flac"],
    );
    audio.entries[1].quality_hint =
        Some("高频在约 16 kHz 前明显截止，可能为有损转码/升频（仅提示）".into());
    let variant = group(
        "same_song_variant-001",
        SlimKind::SameSongVariant,
        Some("/music/variant/a.flac"),
        &["/music/variant/a.flac", "/music/variant/b.mp3"],
    );
    let cross = group(
        "cross_album-001",
        SlimKind::CrossAlbum,
        None,
        &["/music/cross/a.flac", "/music/cross/b.flac"],
    );
    let mut review = group(
        "review-001",
        SlimKind::Review,
        None,
        &["/music/review/a.flac", "/music/review/b.flac"],
    );
    review.reasons = vec![SlimNote::new(
        "fingerprint_partial_match",
        "只有部分片段匹配",
    )];
    review.conflicts = vec![SlimNote::new("vocal_conflict", "人工分类判决相反")];
    review.bytes_reclaimable = 0;
    let hardlink = group(
        "hardlink-001",
        SlimKind::Hardlink,
        None,
        &["/music/link/a.flac", "/music/link/b.flac"],
    );
    app.library_revision = 7;
    app.slim_result = Some(SlimResult {
        read_only: true,
        revision: 7,
        options: SlimAnalyzeOptions::default(),
        summary: SlimSummary {
            tracks_scanned: 12,
            groups: 6,
            exact_files: 1,
            audio_identical: 1,
            same_song_variants: 1,
            cross_album: 1,
            hardlinks: 1,
            review: 1,
            bytes_reclaimable: 20_480,
            fingerprints_computed: 4,
            fingerprints_cached: 2,
            skipped_cue: 1,
            ..Default::default()
        },
        groups: vec![exact, audio, variant, cross, review, hardlink],
        warnings: vec!["一个文件无法解码".into()],
    });
    app.slim_status = SlimStatus {
        running: false,
        result_ready: true,
        last_journal: Some(SlimJournalSummary {
            id: "slim-1".into(),
            state: "applied".into(),
            phase: Some("applied".into()),
            created_at: 1,
            updated_at: 1,
            files: 2,
            moved: 2,
            bytes: 8192,
            error: Some("告警".into()),
        }),
        rollback_journal: Some(SlimJournalSummary {
            id: "slim-1".into(),
            state: "applied".into(),
            phase: Some("applied".into()),
            created_at: 1,
            updated_at: 1,
            files: 2,
            moved: 2,
            bytes: 8192,
            error: None,
        }),
        ..Default::default()
    };
    // Default: all categories collapsed, nothing selected, E4 has no keeper
    // yet. Clicking a category expands its groups; switching categories keeps
    // only one expanded at a time.
    let _ = app.tools_page_owned();
    app.toggle_slim_category(SlimKind::ExactFile);
    assert_eq!(app.slim_open_category, Some(SlimKind::ExactFile));
    let _ = app.tools_page_owned();
    app.toggle_slim_category(SlimKind::CrossAlbum);
    assert_eq!(app.slim_open_category, Some(SlimKind::CrossAlbum));
    let _ = app.tools_page_owned();

    // Running analysis and apply progress/cancel states.
    app.slim_running = true;
    app.slim_active_operation = Some("analyze".into());
    app.slim_status.running = true;
    app.slim_status.operation = Some("analyze".into());
    app.slim_status.stage = Some("fingerprint".into());
    app.slim_status.total = 10;
    app.slim_status.done = 4;
    app.slim_status.current = Some("当前曲目".into());
    let _ = app.tools_page_owned();

    app.slim_active_operation = Some("apply".into());
    app.slim_status.operation = Some("apply".into());
    app.slim_status.stage = Some("apply".into());
    app.slim_status.total = 2;
    app.slim_status.done = 1;
    app.slim_status.moved = 1;
    app.slim_status.bytes = 8192;
    app.slim_status.cancelled = true;
    let _ = app.tools_page_owned();
    app.slim_running = false;
    app.slim_status.running = false;
    app.slim_status.cancelled = false;
    app.slim_status.operation = None;
    app.slim_status.stage = None;
    app.slim_status.current = None;

    // Explicit selection on E1 and manual keeper + selection on E4.
    app.slim_selected.insert("/music/exact/b.flac".into());
    app.slim_selected.insert("/music/cross/b.flac".into());
    let _ = app.tools_page_owned();
    app.slim_group_keepers
        .insert("cross_album-001".into(), "/music/cross/a.flac".into());
    let _ = app.tools_page_owned();
    for kind in [
        SlimKind::ExactFile,
        SlimKind::AudioIdentical,
        SlimKind::SameSongVariant,
        SlimKind::CrossAlbum,
        SlimKind::Review,
        SlimKind::Hardlink,
    ] {
        app.slim_open_category = Some(kind);
        let _ = app.tools_page_owned();
    }

    // Plan conflicts and ready plan both render.
    app.slim_plan = Some(SlimPlan {
        revision: 7,
        token: String::new(),
        entries: Vec::new(),
        conflicts: vec![SlimPlanConflict {
            path: "/music/exact/b.flac".into(),
            code: "organize_journal".into(),
            message: "路径被未回滚日志引用".into(),
        }],
        summary: SlimPlanSummary {
            conflicts: 1,
            ..Default::default()
        },
        quarantine_root: "/data/quarantine/slimming".into(),
    });
    let _ = app.tools_page_owned();
    app.slim_plan = Some(SlimPlan {
        revision: 7,
        token: "plan-token".into(),
        entries: vec![SlimPlanEntry {
            remove: "/music/exact/b.flac".into(),
            keeper: "/music/exact/a.flac".into(),
            group_id: "exact_file-001".into(),
            kind: SlimKind::ExactFile,
            size: 4096,
            keeper_size: 4096,
            hash: "abc".into(),
            keeper_hash: "abc".into(),
            quarantine_path: "/data/quarantine/slimming/slim-1/b.flac".into(),
            playlist_items: 1,
            preserve_album_entry: false,
            album_manifest: None,
            reference_id: None,
            manifest_exists: false,
        }],
        conflicts: Vec::new(),
        summary: SlimPlanSummary {
            files: 1,
            bytes: 4096,
            conflicts: 0,
            playlist_items: 1,
            ..Default::default()
        },
        quarantine_root: "/data/quarantine/slimming".into(),
    });
    app.slim_rollback_armed = true;
    app.slim_error = Some("测试错误".into());
    app.slim_status_error = Some("状态读取失败".into());
    let _ = app.tools_page_owned();

    // Stale revision and planning/action-in-flight states.
    app.library_revision = 99;
    app.slim_planning = true;
    app.slim_action_in_flight = true;
    let _ = app.tools_page_owned();
    app.slim_planning = false;
    app.slim_action_in_flight = false;
    app.slim_supported = Some(true);
    app.slim_error = None;
    app.slim_status_error = None;
    app.library_revision = 7;
    app.slim_result = None;
    app.slim_result_in_flight = true;
    let _ = app.tools_page_owned();

    assert_eq!(slim_kind_label(SlimKind::ExactFile), "完全相同");
    assert_eq!(slim_kind_label(SlimKind::SameSongVariant), "同曲不同音质");
    assert_eq!(slim_kind_label(SlimKind::CrossAlbum), "跨专辑重复");
    assert_eq!(slim_kind_label(SlimKind::Review), "需人工复核");
    assert!(
        slim_journal_state_label(&app.slim_status.last_journal.clone().unwrap()).contains("隔离")
    );
    assert_eq!(
        slim_stage_label(&SlimStatus {
            operation: Some("analyze".into()),
            stage: Some("fingerprint".into()),
            ..Default::default()
        }),
        "音频指纹"
    );
    assert_eq!(
        slim_entry_quality(&entry("/music/a.flac", false, None)),
        "FLAC 16bit/44.1kHz · 频谱上限约 16.0 kHz"
    );
}

#[test]
fn slim_quarantine_cleanup_states_build() {
    use crate::app::ToolsTab;
    use v1vid_core::api::{
        SlimJournalSummary, SlimPlanConflict, SlimPurgePlan, SlimPurgePlanEntry,
        SlimPurgePlanSummary, SlimQuarantineEntry, SlimQuarantineList, SlimQuarantineOperation,
        SlimStatus,
    };

    let mut app = App {
        view: View::Tools,
        tools_tab: ToolsTab::Slim,
        slim_supported: Some(true),
        ..App::default()
    };
    let _ = app.tools_page_owned();

    app.slim_quarantine_supported = Some(false);
    let _ = app.tools_page_owned();
    app.slim_quarantine_supported = Some(true);
    app.slim_quarantine_in_flight = true;
    let _ = app.tools_page_owned();
    app.slim_quarantine_in_flight = false;
    app.slim_quarantine_error = Some("list timeout".into());
    let _ = app.tools_page_owned();
    app.slim_quarantine_error = None;

    let entry = |status: &str, detail: Option<&str>| SlimQuarantineEntry {
        journal_id: "slim-applied".into(),
        remove_path: "/music/b.flac".into(),
        quarantine_path: "/data/quarantine/slimming/slim-applied/b.flac".into(),
        size: 4096,
        hash: "abc".into(),
        state: "db_done".into(),
        status: status.into(),
        detail: detail.map(str::to_string),
    };
    app.slim_quarantine = Some(SlimQuarantineList {
        operations: vec![
            SlimQuarantineOperation {
                id: "slim-applied".into(),
                state: "applied".into(),
                phase: Some("applied".into()),
                created_at: 1,
                updated_at: 1,
                files: 1,
                moved: 1,
                bytes: 4096,
                quarantined_files: 1,
                quarantined_bytes: 4096,
                purgeable: true,
                error: None,
                entries: vec![entry("present", None)],
            },
            SlimQuarantineOperation {
                id: "slim-missing".into(),
                state: "applied".into(),
                phase: Some("applied".into()),
                created_at: 2,
                updated_at: 2,
                files: 1,
                moved: 1,
                bytes: 100,
                quarantined_files: 0,
                quarantined_bytes: 0,
                purgeable: false,
                error: None,
                entries: vec![entry("missing", Some("隔离文件缺失"))],
            },
            SlimQuarantineOperation {
                id: "slim-purging".into(),
                state: "purging".into(),
                phase: Some("purge_error".into()),
                created_at: 3,
                updated_at: 3,
                files: 1,
                moved: 1,
                bytes: 100,
                quarantined_files: 1,
                quarantined_bytes: 100,
                purgeable: false,
                error: Some("权限不足".into()),
                entries: vec![entry("present", None)],
            },
            SlimQuarantineOperation {
                id: "slim-purged".into(),
                state: "purged".into(),
                phase: Some("purged".into()),
                created_at: 4,
                updated_at: 4,
                files: 1,
                moved: 0,
                bytes: 100,
                quarantined_files: 0,
                quarantined_bytes: 0,
                purgeable: false,
                error: None,
                entries: vec![entry("purged", None)],
            },
        ],
        total_files: 2,
        total_bytes: 4196,
        purgeable_files: 1,
        purgeable_bytes: 4096,
    });
    let _ = app.tools_page_owned();

    app.slim_purge_planning = true;
    let _ = app.tools_page_owned();
    app.slim_purge_planning = false;

    app.slim_purge_plan = Some(SlimPurgePlan {
        quarantine_root: "/data/quarantine/slimming".into(),
        token: String::new(),
        ids: vec!["slim-missing".into()],
        entries: Vec::new(),
        conflicts: vec![SlimPlanConflict {
            path: "/data/quarantine/slimming/slim-missing/b.flac".into(),
            code: "quarantine_missing".into(),
            message: "隔离文件缺失".into(),
        }],
        summary: SlimPurgePlanSummary {
            operations: 1,
            conflicts: 1,
            ..Default::default()
        },
    });
    let _ = app.tools_page_owned();

    app.slim_purge_plan = Some(SlimPurgePlan {
        quarantine_root: "/data/quarantine/slimming".into(),
        token: "purge-token".into(),
        ids: vec!["slim-applied".into()],
        entries: vec![SlimPurgePlanEntry {
            journal_id: "slim-applied".into(),
            remove_path: "/music/b.flac".into(),
            quarantine_path: "/data/quarantine/slimming/slim-applied/b.flac".into(),
            size: 4096,
            hash: "abc".into(),
        }],
        conflicts: Vec::new(),
        summary: SlimPurgePlanSummary {
            operations: 1,
            files: 1,
            bytes: 4096,
            conflicts: 0,
        },
    });
    app.slim_purge_armed = true;
    app.player.status = v1vid_core::model::PlaybackStatus::Playing;
    let _ = app.tools_page_owned();
    app.player.status = v1vid_core::model::PlaybackStatus::Stopped;

    // Purge in progress status renders with the permanent-delete wording.
    app.slim_running = true;
    app.slim_active_operation = Some("purge".into());
    app.slim_status = SlimStatus {
        running: true,
        operation: Some("purge".into()),
        stage: Some("purge".into()),
        total: 1,
        done: 0,
        moved: 0,
        bytes: 4096,
        current: Some("/data/quarantine/slimming/slim-applied/b.flac".into()),
        last_journal: Some(SlimJournalSummary {
            id: "slim-applied".into(),
            state: "applied".into(),
            phase: Some("applied".into()),
            created_at: 1,
            updated_at: 1,
            files: 1,
            moved: 1,
            bytes: 4096,
            error: None,
        }),
        ..Default::default()
    };
    let _ = app.tools_page_owned();

    let operations = &app.slim_quarantine.as_ref().unwrap().operations;
    assert_eq!(
        slim_quarantine_state_label(&operations[0]),
        "隔离中（可回滚/可清空）"
    );
    assert_eq!(
        slim_quarantine_state_label(&operations[2]),
        "清空中（待恢复/重试）"
    );
    assert_eq!(
        slim_quarantine_state_label(&operations[3]),
        "已永久清空（不可回滚）"
    );
    assert_eq!(slim_quarantine_entry_status_label("missing"), "缺失");
    assert_eq!(
        slim_stage_label(&SlimStatus {
            operation: Some("purge".into()),
            stage: Some("purge".into()),
            ..Default::default()
        }),
        "永久删除隔离文件"
    );
}

#[test]
fn read_only_inventory_and_plan_are_visible_with_reasons() {
    use v1vid_core::api::{
        MetadataInventoryFieldCounts, MetadataInventoryFolder, MetadataPlanEntry, MetadataSummary,
    };
    let inventory = MetadataInventory {
        files: 2,
        folders: 1,
        missing: MetadataInventoryFieldCounts {
            title: 1,
            cover: 1,
            ..Default::default()
        },
        folders_detail: vec![MetadataInventoryFolder {
            folder: "/music/CueAlbum".into(),
            files: 1,
            missing: MetadataInventoryFieldCounts {
                title: 1,
                cover: 1,
                ..Default::default()
            },
            writable: false,
            skip_reason_code: Some("cue_span_unsupported".into()),
            skip_reason: Some("CUE 虚拟曲目共享媒体文件：仅只读盘点显示，不写音频标签".into()),
        }],
        skipped: vec!["cue_span_unsupported".into()],
    };
    let lines = metadata_inventory_readonly_lines(&inventory);
    assert_eq!(lines.len(), 1);
    assert!(lines[0].contains("CueAlbum"));
    assert!(lines[0].contains("只读预览"));
    assert!(lines[0].contains("缺标题 1"));
    assert!(lines[0].contains("CUE"));

    let plan = MetadataPlan {
        token: "tok".into(),
        options: Default::default(),
        summary: MetadataSummary::default(),
        entries: vec![MetadataPlanEntry {
            folder: "/music/CueAlbum".into(),
            action: MetadataAction::Skip,
            source: Some(MetadataSource::Local),
            score: None,
            candidate: None,
            files: vec![MetadataFilePlan {
                path: "/music/CueAlbum/album.wav".into(),
                format: "wav".into(),
                writable: false,
                changes: vec![v1vid_core::api::MetadataFieldChange {
                    field: v1vid_core::api::MetadataField::Title,
                    old: None,
                    old_total: None,
                    new: "Album".into(),
                    overwrite: false,
                }],
                cover: None,
                warnings: vec!["仅预览，不写入音频标签（CUE 虚拟曲目共享媒体文件）".into()],
            }],
            reason: Some("CUE 虚拟曲目仅只读显示".into()),
            reason_code: Some("cue_span_unsupported".into()),
            warnings: Vec::new(),
        }],
    };
    let lines = metadata_readonly_plan_lines(&plan);
    assert_eq!(lines.len(), 1);
    assert!(lines[0].contains("album.wav"));
    assert!(lines[0].contains("缺 title"));
    assert!(lines[0].contains("仅预览，不写入音频标签"));
}

#[test]
fn audio_test_tab_builds_loading_running_report_and_old_daemon_states() {
    use crate::app::ToolsTab;
    use v1vid_core::api::{
        AudioTestEntry, AudioTestEntryStatus, AudioTestMode, AudioTestReportPage,
        AudioTestReportSummary, AudioTestScope, AudioTestSpan, AudioTestStatus,
    };
    use v1vid_core::audio_test::{
        BandLimitCliff, ChannelEvidence, ContainerKind, DsdCompression, DsdObservation,
        EvidenceReport, FixedConversionTone, FixedConversionTones, InsufficientReason, MirrorImage,
        SampledCoverage, SampledRange, UltrasonicContent,
    };

    let mut app = App {
        view: View::Tools,
        tools_tab: ToolsTab::AudioTest,
        ..App::default()
    };
    assert_eq!(ToolsTab::AudioTest.label(), "音频测试");
    let _ = app.tools_page_owned();

    app.audio_test_supported = Some(false);
    let _ = app.tools_page_owned();

    app.audio_test_supported = Some(true);
    app.audio_test_running = true;
    app.audio_test_starting = false;
    app.audio_test_status = AudioTestStatus {
        running: true,
        cancelled: false,
        job_id: Some("job-1".into()),
        report_id: None,
        report_ready: false,
        stage: Some("analyze".into()),
        total: 2,
        done: 1,
        analyzed: 1,
        skipped: 0,
        errors: 0,
        current: Some("/music/Album/01.flac".into()),
        last_error: None,
    };
    let _ = app.tools_page_owned();

    app.audio_test_cancelling = true;
    app.audio_test_status.cancelled = true;
    let _ = app.tools_page_owned();
    app.audio_test_cancelling = false;
    app.audio_test_running = false;
    app.audio_test_status.running = false;
    app.audio_test_status.stage = Some("done".into());
    app.audio_test_status.report_ready = true;
    app.audio_test_status.report_id = Some("report-1".into());
    app.audio_test_page_in_flight = true;
    let _ = app.tools_page_owned();
    app.audio_test_page_in_flight = false;

    let mut curve = vec![-70.0f32; 256];
    curve[128] = -20.0;
    let left_channel = ChannelEvidence {
        channel: 0,
        max_rms_db: -20.0,
        active_seconds: 1.5,
        active_windows: 10,
        excitation_fraction: 0.92,
        insufficient: true,
        insufficient_reasons: vec![InsufficientReason::ActiveDuration],
        band_limit_cliffs: vec![BandLimitCliff {
            frequency_hz: 21_650.0,
            drop_db: 58.7,
            slope_db_per_octave: 133.6,
            transition_window_hz: 1500.0,
            source_rate_candidates: vec![44_100, 48_000],
            non_standard: false,
        }],
        mirror_images: vec![MirrorImage {
            source_rate_hz: 48_000,
            correlation: 0.95,
            attenuation_db: 12.0,
        }],
        fixed_conversion_tones: FixedConversionTones {
            present: true,
            tones: vec![
                FixedConversionTone {
                    frequency_hz: 48_000.0,
                    prominence_db: 12.0,
                    present: true,
                },
                FixedConversionTone {
                    frequency_hz: 72_000.0,
                    prominence_db: 11.0,
                    present: true,
                },
            ],
        },
        ultrasonic_content: UltrasonicContent {
            above_24khz_rms_dbfs: -52.0,
            above_24khz_relative_db: -18.0,
            above_24khz_flatness: Some(0.65),
        },
        spectrum_curve_dbfs: curve.clone(),
    };
    let right_channel = ChannelEvidence {
        channel: 1,
        spectrum_curve_dbfs: curve.into_iter().map(|value| value - 6.0).collect(),
        ..left_channel.clone()
    };
    let evidence = EvidenceReport {
        analyzer: "cliff-v2-a1".into(),
        container: ContainerKind::Flac,
        sample_format: v1vid_core::audio_test::SampleFormat::Integer,
        lossy: false,
        sample_rate: 96_000,
        bits_per_sample: 24,
        source_frames: 192_000,
        downmixed_from_channels: None,
        channels: vec![left_channel, right_channel],
        insufficient: true,
        coverage: None,
        dsd: None,
    };
    let ok_entry = AudioTestEntry {
        entry_id: "000001".into(),
        path: "/music/Album/01.flac".into(),
        title: Some("测试曲目".into()),
        media_path: Some("/music/Album/01.flac".into()),
        reference_id: Some("ref-1".into()),
        span_ms: Some(AudioTestSpan {
            start_ms: 1000,
            end_ms: 2000,
        }),
        declared_sample_rate: Some(192_000),
        declared_channels: Some(2),
        status: AudioTestEntryStatus::Ok,
        error_code: None,
        error: None,
        evidence: Some(evidence),
    };
    let err_entry = AudioTestEntry {
        entry_id: "000002".into(),
        path: "/music/Album/02.mp3".into(),
        title: None,
        media_path: None,
        reference_id: None,
        span_ms: None,
        declared_sample_rate: Some(44_100),
        declared_channels: Some(2),
        status: AudioTestEntryStatus::Skipped,
        error_code: Some("unsupported_container".into()),
        error: Some("input is neither native FLAC nor RIFF/WAVE PCM".into()),
        evidence: None,
    };
    app.audio_test_page = Some(AudioTestReportPage {
        report: AudioTestReportSummary {
            report_id: "report-1".into(),
            library_revision: 7,
            algorithm_version: "cliff-v2-a1".into(),
            mode: AudioTestMode::Full,
            read_only: true,
            calibrated: false,
            complete: true,
            created_at: 10,
            total: 51,
            analyzed: 50,
            skipped: 1,
            errors: 0,
        },
        cursor: 0,
        entries: vec![ok_entry.clone(), err_entry.clone()],
        next_cursor: Some(50),
        matched: 51,
        query: v1vid_core::api::AudioTestQuery::default(),
    });
    app.library_revision = 7;
    let _ = app.tools_page_owned();
    app.audio_test_chart_entry = Some("000001".into());
    app.audio_test_chart_channel = Some(0);
    let _ = app.tools_page_owned();
    app.audio_test_chart_channel = Some(1);
    let _ = app.tools_page_owned();
    app.audio_test_chart_channel = None;
    let _ = app.tools_page_owned();

    app.library_revision = 8;
    app.audio_test_error = Some("状态读取失败样例".into());
    app.audio_test_status_error = Some("状态读取超时".into());
    let _ = app.tools_page_owned();
    app.library_revision = 7;
    app.audio_test_error = None;
    app.audio_test_status_error = None;

    let lines = super::audio_test::audio_test_entry_evidence_lines(&ok_entry);
    assert!(
        lines
            .iter()
            .any(|line| line.contains("断崖") && line.contains("源率候选 44.1 kHz / 48 kHz"))
    );
    assert!(lines.iter().any(|line| line.contains("镜像 48 kHz")));
    assert!(
        lines
            .iter()
            .any(|line| line.contains("固定转换尖峰") && line.contains("48 kHz"))
    );
    assert!(
        lines
            .iter()
            .any(|line| line.contains("证据不足：活跃时长不足"))
    );
    let mut lossy_entry = ok_entry.clone();
    if let Some(evidence) = &mut lossy_entry.evidence {
        evidence.lossy = true;
        evidence.container = ContainerKind::Mp3;
        evidence.bits_per_sample = 32;
    }
    let lossy_spec = super::audio_test::audio_test_entry_spec_line(&lossy_entry);
    assert!(lossy_spec.contains("有损解码浮点"));
    assert!(!lossy_spec.contains("32 bit"));
    let lossy_lines = super::audio_test::audio_test_entry_evidence_lines(&lossy_entry);
    assert!(lossy_lines[0].contains("有损格式只读对照"));
    let mut downmix_entry = lossy_entry.clone();
    if let Some(evidence) = &mut downmix_entry.evidence {
        evidence.downmixed_from_channels = Some(4);
    }
    let downmix_spec = super::audio_test::audio_test_entry_spec_line(&downmix_entry);
    assert!(downmix_spec.contains("2 声道（由 4 声道 downmix）"));
    let downmix_lines = super::audio_test::audio_test_entry_evidence_lines(&downmix_entry);
    assert!(downmix_lines[1].contains("多声道 downmix"));
    assert!(downmix_lines[1].contains("4 声道 → 2 声道"));

    let mut alac_entry = ok_entry.clone();
    if let Some(evidence) = &mut alac_entry.evidence {
        evidence.container = ContainerKind::Alac;
        evidence.sample_format = v1vid_core::audio_test::SampleFormat::Integer;
        evidence.lossy = false;
        evidence.bits_per_sample = 24;
    }
    let alac_spec = super::audio_test::audio_test_entry_spec_line(&alac_entry);
    assert!(alac_spec.contains("24 bit 整数"));
    assert!(alac_spec.contains("alac"));
    let mut w64_entry = alac_entry.clone();
    if let Some(evidence) = &mut w64_entry.evidence {
        evidence.container = ContainerKind::Wave64;
    }
    let w64_spec = super::audio_test::audio_test_entry_spec_line(&w64_entry);
    assert!(w64_spec.contains("wave64"));
    let mut caf_lossy_entry = alac_entry.clone();
    if let Some(evidence) = &mut caf_lossy_entry.evidence {
        evidence.container = ContainerKind::Caf;
        evidence.lossy = true;
        evidence.sample_format = v1vid_core::audio_test::SampleFormat::Float;
    }
    let caf_lossy_spec = super::audio_test::audio_test_entry_spec_line(&caf_lossy_entry);
    assert!(caf_lossy_spec.contains("有损解码浮点"));
    assert!(caf_lossy_spec.contains("caf"));
    let mut caf_entry = alac_entry.clone();
    if let Some(evidence) = &mut caf_entry.evidence {
        evidence.container = ContainerKind::Caf;
    }
    let caf_spec = super::audio_test::audio_test_entry_spec_line(&caf_entry);
    assert!(caf_spec.contains("caf"));

    let mut tta_entry = alac_entry.clone();
    if let Some(evidence) = &mut tta_entry.evidence {
        evidence.container = ContainerKind::Tta;
        evidence.sample_format = v1vid_core::audio_test::SampleFormat::Integer;
        evidence.lossy = false;
        evidence.sample_rate = 48_000;
        evidence.bits_per_sample = 24;
        evidence.source_frames = 4_800;
    }
    let tta_spec = super::audio_test::audio_test_entry_spec_line(&tta_entry);
    assert!(tta_spec.contains("24 bit 整数"));
    assert!(tta_spec.contains("tta"));
    let mut shn_entry = tta_entry.clone();
    if let Some(evidence) = &mut shn_entry.evidence {
        evidence.container = ContainerKind::Shn;
        evidence.sample_format = v1vid_core::audio_test::SampleFormat::Integer;
        evidence.lossy = false;
        evidence.sample_rate = 44_100;
        evidence.bits_per_sample = 16;
        evidence.source_frames = 12_345;
    }
    let shn_spec = super::audio_test::audio_test_entry_spec_line(&shn_entry);
    assert!(shn_spec.contains("16 bit 整数"));
    assert!(shn_spec.contains("shn"));

    let mut tta_multichannel_entry = tta_entry.clone();
    if let Some(evidence) = &mut tta_multichannel_entry.evidence {
        evidence.bits_per_sample = 16;
        let template = evidence.channels[0].clone();
        evidence.channels = (0..6)
            .map(|index| {
                let mut channel = template.clone();
                channel.channel = index;
                channel
            })
            .collect();
    }
    let tta_multichannel_lines =
        super::audio_test::audio_test_entry_evidence_lines(&tta_multichannel_entry);
    assert!(tta_multichannel_lines.iter().any(|line| {
        line.contains("多声道逐声道分析：保留 6 个源声道")
            && line.contains("TTA 头部不含声道布局，播放端仅支持单/双声道")
    }));

    let mut multichannel_entry = ok_entry.clone();
    if let Some(evidence) = &mut multichannel_entry.evidence {
        evidence.container = ContainerKind::Wav;
        evidence.sample_format = v1vid_core::audio_test::SampleFormat::Integer;
        evidence.lossy = false;
        evidence.sample_rate = 48_000;
        evidence.bits_per_sample = 24;
        evidence.source_frames = 4_800;
        evidence.downmixed_from_channels = None;
        let template = evidence.channels[0].clone();
        evidence.channels = (0..6)
            .map(|index| {
                let mut channel = template.clone();
                channel.channel = index;
                channel
            })
            .collect();
    }
    let multichannel_spec = super::audio_test::audio_test_entry_spec_line(&multichannel_entry);
    assert!(multichannel_spec.contains("6 声道"));
    let multichannel_lines =
        super::audio_test::audio_test_entry_evidence_lines(&multichannel_entry);
    assert!(
        multichannel_lines
            .iter()
            .any(|line| line.contains("多声道逐声道分析：保留 6 个源声道"))
    );
    assert!(
        multichannel_lines
            .iter()
            .any(|line| line.contains("声道 6："))
    );
    let saved_page = app.audio_test_page.clone();
    if let Some(page) = &mut app.audio_test_page {
        let mut multichannel_page = page.clone();
        multichannel_page.entries = vec![multichannel_entry.clone(), err_entry.clone()];
        app.audio_test_page = Some(multichannel_page);
    }
    app.audio_test_chart_entry = Some("000001".into());
    app.audio_test_chart_channel = Some(5);
    let _ = app.tools_page_owned();
    app.audio_test_chart_channel = None;
    let _ = app.tools_page_owned();
    app.audio_test_page = saved_page;

    let mut dsd_entry = ok_entry.clone();
    if let Some(evidence) = &mut dsd_entry.evidence {
        evidence.container = ContainerKind::Dsf;
        evidence.sample_format = v1vid_core::audio_test::SampleFormat::Dsd;
        evidence.lossy = false;
        evidence.sample_rate = 2_822_400;
        evidence.bits_per_sample = 1;
        evidence.source_frames = 56_448;
        evidence.channels.clear();
        evidence.insufficient = false;
        evidence.coverage = None;
        evidence.dsd = Some(DsdObservation {
            dsd_multiple: 64,
            channels: 2,
            compression: DsdCompression::Raw,
            spectral_analysis: false,
        });
    }
    let dsd_spec = super::audio_test::audio_test_entry_spec_line(&dsd_entry);
    assert!(dsd_spec.contains("观测 DSD64 原始 1-bit"));
    assert!(dsd_spec.contains("2 声道"));
    assert!(dsd_spec.contains("2.8224 MHz 1-bit"));
    assert!(dsd_spec.contains("dsf"));
    assert!(dsd_spec.contains("56448 位/声道"));
    let dsd_lines = super::audio_test::audio_test_entry_evidence_lines(&dsd_entry);
    assert!(dsd_lines.iter().any(|line| line.contains("DSD 只读位流")));
    assert!(
        dsd_lines
            .iter()
            .any(|line| line.contains("DSD 频谱证据未启用"))
    );
    assert!(dsd_lines.iter().any(|line| line.contains("无容器校验和")));
    assert!(dsd_lines.iter().all(|line| !line.contains("活跃")));
    assert_eq!(super::audio_test::audio_test_dsd_rate_label(64), "DSD64");
    let mut dsd_wavpack_entry = dsd_entry.clone();
    if let Some(evidence) = &mut dsd_wavpack_entry.evidence {
        evidence.container = ContainerKind::WavPack;
        if let Some(dsd) = &mut evidence.dsd {
            dsd.compression = DsdCompression::WavPack;
        }
    }
    let dsd_wavpack_spec = super::audio_test::audio_test_entry_spec_line(&dsd_wavpack_entry);
    assert!(dsd_wavpack_spec.contains("观测 DSD64 WavPack 无损压缩"));
    let dsd_wavpack_lines = super::audio_test::audio_test_entry_evidence_lines(&dsd_wavpack_entry);
    assert!(
        dsd_wavpack_lines
            .iter()
            .any(|line| line.contains("逐块 CRC 校验"))
    );
    assert!(dsd_wavpack_lines.iter().all(|line| !line.contains("活跃")));
    if let Some(evidence) = &mut dsd_entry.evidence {
        evidence.coverage = Some(SampledCoverage {
            source_ms: 20,
            sampled_ms: 20,
            analyzed_frames: 56_448,
            coverage_fraction: 1.0,
            sampled_segments: 1,
            effective_seconds: 0.0,
            silence_fraction: 0.0,
            ranges: vec![SampledRange {
                start_ms: 0,
                end_ms: 20,
            }],
        });
    }
    let dsd_quick_lines = super::audio_test::audio_test_entry_evidence_lines(&dsd_entry);
    assert!(
        dsd_quick_lines
            .iter()
            .any(|line| line.contains("DSD 快速抽检覆盖") && line.contains("位/声道"))
    );
    assert!(
        dsd_quick_lines
            .iter()
            .all(|line| !line.contains("有效 0.0 s"))
    );
    if let Some(page) = &app.audio_test_page {
        let mut dsd_page = page.clone();
        dsd_page.entries = vec![dsd_entry, err_entry.clone()];
        let counts = super::audio_test::audio_test_evidence_counts(&dsd_page);
        assert!(counts.contains("DSD 只读 1 项"));
        assert!(counts.contains("证据不足 0 项"));
    }

    assert_eq!(
        super::audio_test::audio_test_stage_label(Some("analyze")),
        "分析"
    );
    assert_eq!(
        super::audio_test::audio_test_mode_label(AudioTestMode::Full),
        "全曲复核"
    );
    assert_eq!(
        super::audio_test::audio_test_scope_label(AudioTestScope::HighRate),
        "高采样率 (>48 kHz)"
    );
    assert_eq!(super::audio_test::audio_test_rate_label(96_000), "96 kHz");
    assert_eq!(super::audio_test::audio_test_rate_label(44_100), "44.1 kHz");
    assert_eq!(
        super::audio_test::audio_test_rate_label(352_800),
        "352.8 kHz"
    );
    assert_eq!(super::audio_test::audio_test_rate_label(768_000), "768 kHz");

    // Multi-path and album-range picker states build and resolve album tracks.
    app.tracks = std::sync::Arc::new(v1vid_core::api::LibrarySnapshot::from_tracks(vec![
        v1vid_core::model::Track {
            path: "/music/Artist/Album A/01.flac".into(),
            title: "First".into(),
            artist: "Artist".into(),
            album: "Album A".into(),
            sample_rate: Some(96_000),
            channels: Some(2),
            codec: Some("flac".into()),
            ..Default::default()
        },
        v1vid_core::model::Track {
            path: "/music/Artist/Album A/02.flac".into(),
            title: "Second".into(),
            artist: "Artist".into(),
            album: "Album A".into(),
            sample_rate: Some(44_100),
            channels: Some(2),
            codec: Some("flac".into()),
            ..Default::default()
        },
        v1vid_core::model::Track {
            path: "/music/Artist/Album B/01.flac".into(),
            title: "Other".into(),
            artist: "Other Artist".into(),
            album: "Album B".into(),
            sample_rate: Some(192_000),
            channels: Some(2),
            codec: Some("flac".into()),
            ..Default::default()
        },
    ]));
    app.wall_groups = crate::library::album_groups(&app.tracks);
    app.audio_test_picker = Some(crate::app::AudioTestPickerMode::Files);
    app.audio_test_picker_high_rate_only = true;
    app.audio_test_picker_query = String::new();
    let _ = app.tools_page_owned();
    app.audio_test_picker_high_rate_only = false;
    app.audio_test_selected_paths
        .insert("/music/Artist/Album A/02.flac".into());
    let _ = app.tools_page_owned();
    app.audio_test_picker = Some(crate::app::AudioTestPickerMode::Albums);
    app.audio_test_selected_albums.insert("Album A".into());
    app.audio_test_picker_query = "album a".into();
    let _ = app.tools_page_owned();
    assert_eq!(
        app.audio_test_selected_album_paths(),
        vec![
            "/music/Artist/Album A/01.flac".to_string(),
            "/music/Artist/Album A/02.flac".to_string(),
        ]
    );
    app.audio_test_picker_query = "no-such-album".into();
    let _ = app.tools_page_owned();
    assert_eq!(crate::app::AudioTestPickerMode::Files.label(), "多路径选择");

    // Quick mode shows mode/coverage warnings without target controls.
    app.audio_test_mode = AudioTestMode::Quick;
    let mut quick_entry = ok_entry.clone();
    if let Some(evidence) = quick_entry.evidence.as_mut() {
        evidence.coverage = Some(SampledCoverage {
            source_ms: 60_000,
            sampled_ms: 48_000,
            analyzed_frames: 1_100_000,
            coverage_fraction: 0.8,
            sampled_segments: 12,
            effective_seconds: 44.0,
            silence_fraction: 0.1,
            ranges: vec![
                SampledRange {
                    start_ms: 0,
                    end_ms: 4_000,
                },
                SampledRange {
                    start_ms: 56_000,
                    end_ms: 60_000,
                },
            ],
        });
    }
    let quick_lines = super::audio_test::audio_test_entry_evidence_lines(&quick_entry);
    assert!(
        quick_lines
            .iter()
            .any(|line| line.contains("快速抽检覆盖") && line.contains("12 段"))
    );
    app.audio_test_page = Some(AudioTestReportPage {
        report: AudioTestReportSummary {
            report_id: "report-quick".into(),
            library_revision: 7,
            algorithm_version: "cliff-v2-a1".into(),
            mode: AudioTestMode::Quick,
            read_only: true,
            calibrated: false,
            complete: false,
            created_at: 11,
            total: 1,
            analyzed: 1,
            skipped: 0,
            errors: 0,
        },
        cursor: 0,
        entries: vec![quick_entry],
        next_cursor: None,
        matched: 1,
        query: v1vid_core::api::AudioTestQuery::default(),
    });
    let _ = app.tools_page_owned();
    assert_eq!(
        super::audio_test::audio_test_mode_label(AudioTestMode::Quick),
        "快速抽检"
    );
    app.audio_test_mode = AudioTestMode::Full;

    // Second page (cursor 50) has a previous-page control.
    app.audio_test_page = Some(AudioTestReportPage {
        report: AudioTestReportSummary {
            report_id: "report-1".into(),
            library_revision: 7,
            algorithm_version: "cliff-v2-a1".into(),
            mode: AudioTestMode::Full,
            read_only: true,
            calibrated: false,
            complete: true,
            created_at: 10,
            total: 51,
            analyzed: 50,
            skipped: 0,
            errors: 1,
        },
        cursor: 50,
        entries: vec![AudioTestEntry {
            entry_id: "000051".into(),
            path: "/music/Album/51.flac".into(),
            title: None,
            media_path: None,
            reference_id: None,
            span_ms: None,
            declared_sample_rate: None,
            declared_channels: None,
            status: AudioTestEntryStatus::Error,
            error_code: Some("not_found".into()),
            error: Some("曲库中不存在该路径".into()),
            evidence: None,
        }],
        next_cursor: None,
        matched: 51,
        query: v1vid_core::api::AudioTestQuery::default(),
    });
    let _ = app.tools_page_owned();

    // Filter/sort controls and filtered page states build in the read-only panel.
    app.audio_test_query = v1vid_core::api::AudioTestQuery {
        category: v1vid_core::api::AudioTestCategory::Cliff,
        declared_quality: v1vid_core::api::AudioTestDeclaredQuality::HighRate,
        sort: v1vid_core::api::AudioTestSort::MaxCliff,
        search: "album".into(),
    };
    app.audio_test_search_draft = "album".into();
    if let Some(page) = &mut app.audio_test_page {
        page.query = app.audio_test_query.clone();
        page.matched = 1;
        page.next_cursor = None;
    }
    let _ = app.tools_page_owned();
    let _ = app.apply_audio_test_search();
    let _ = app.set_audio_test_category(v1vid_core::api::AudioTestCategory::Dsd);
    let _ =
        app.set_audio_test_declared_quality(v1vid_core::api::AudioTestDeclaredQuality::Mismatch);
    let _ = app.set_audio_test_sort(v1vid_core::api::AudioTestSort::DeclaredRate);
    let _ = app.clear_audio_test_filter();
    assert_eq!(
        super::audio_test::audio_test_category_label(v1vid_core::api::AudioTestCategory::Cliff),
        "有断崖"
    );
    assert_eq!(
        super::audio_test::audio_test_declared_quality_label(
            v1vid_core::api::AudioTestDeclaredQuality::HighRate
        ),
        "高采样率 >48k"
    );
    assert_eq!(
        super::audio_test::audio_test_sort_label(v1vid_core::api::AudioTestSort::MaxCliff),
        "最大断崖"
    );
}
