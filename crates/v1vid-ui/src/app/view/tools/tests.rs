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
