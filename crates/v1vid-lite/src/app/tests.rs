use super::view::{format_ms, row_meta_for};
use super::*;
use std::sync::mpsc;
use taut::Role;
use taut::testing::Trial;
use v1vid_core::api::LibrarySync;
use v1vid_core::lyrics::LyricLine;
use v1vid_core::model::{LoopMode, PlaybackStatus, Track};

fn track(path: &str, title: &str, artist: &str, album: &str, cover: Option<&str>) -> Track {
    Track {
        path: path.into(),
        title: title.into(),
        artist: artist.into(),
        album: album.into(),
        cover_path: cover.map(str::to_owned),
        codec: Some("Flac".into()),
        sample_rate: Some(44_100),
        duration_ms: 125_000,
        ..Track::default()
    }
}

fn app_with(tracks: Vec<Track>, player: PlayerState) -> LiteApp {
    let mut app = LiteApp::default();
    app.apply_library(LibrarySync::full(1, LibrarySnapshot::from_tracks(tracks)));
    app.apply_player(player);
    app
}

fn library_tracks() -> Vec<Track> {
    vec![
        track(
            "/music/one.flac",
            "当前曲目",
            "周杰伦",
            "范特西",
            Some("/covers/one.jpg"),
        ),
        track(
            "/music/two.flac",
            "列表歌曲",
            "歌手乙",
            "专辑二",
            Some("/covers/two.jpg"),
        ),
    ]
}

fn playing_state(path: &str, cover: Option<&str>) -> PlayerState {
    let mut track = track(path, "当前曲目", "周杰伦", "范特西", cover);
    track.codec = Some("Flac".into());
    PlayerState {
        status: PlaybackStatus::Playing,
        track: Some(Arc::new(track)),
        position_ms: 12_000,
        duration_ms: 125_000,
        volume: 0.7,
        queue_len: 2,
        queue_index: 0,
        ..PlayerState::default()
    }
}

fn trial(app: LiteApp) -> Trial<LiteApp> {
    let mut trial = Trial::new(app, |app, ui| {
        app.sync_cover(ui);
        app.view(ui);
    });
    trial.resize(1040.0, 700.0, 1.0);
    trial
}

#[test]
fn the_main_window_shows_now_playing_and_the_library() {
    let app = app_with(
        library_tracks(),
        playing_state("/music/one.flac", Some("/covers/one.jpg")),
    );
    let trial = trial(app);

    assert!(trial.has(Role::Text, "当前曲目"));
    assert!(trial.has(Role::Text, "周杰伦 · 范特西"));
    assert!(trial.has(Role::Row, "当前曲目 · 周杰伦"));
    assert!(trial.has(Role::Row, "列表歌曲 · 歌手乙"));
    assert!(trial.has(Role::Button, "暂停"));
    assert_eq!(trial.app.visible, vec![0, 1]);
}

#[test]
fn incremental_library_delta_merges_and_rebuilds_visible_rows() {
    let mut app = app_with(library_tracks(), PlayerState::default());
    let updated = track("/music/two.flac", "更新歌曲", "歌手乙", "专辑二", None);
    let added = track("/music/three.flac", "新增歌曲", "歌手丙", "专辑三", None);
    app.apply_library(LibrarySync {
        revision: 2,
        full: false,
        snapshot: Some(LibrarySnapshot::from_tracks(vec![updated, added])),
        removed: vec!["/music/one.flac".into()],
    });
    assert_eq!(app.tracks.len(), 2);
    let paths: Vec<&str> = app.tracks.rows().map(|row| row.path()).collect();
    assert_eq!(paths, ["/music/two.flac", "/music/three.flac"]);
    assert_eq!(app.visible, vec![0, 1]);
    assert_eq!(app.row_meta.len(), 2);

    let mut trial = trial(app);
    assert!(trial.has(Role::Row, "更新歌曲 · 歌手乙"));
    assert!(trial.has(Role::Row, "新增歌曲 · 歌手丙"));
    assert!(!trial.has(Role::Row, "当前曲目 · 周杰伦"));

    trial.app.query = "新增".into();
    trial.app.rebuild_visible();
    assert_eq!(trial.app.visible, vec![1]);

    let mut app = trial.app;
    app.query.clear();
    app.apply_library(LibrarySync {
        revision: 3,
        full: false,
        snapshot: None,
        removed: vec!["/music/two.flac".into(), "/music/three.flac".into()],
    });
    assert!(app.tracks.is_empty());
    assert!(app.visible.is_empty());
    assert!(app.row_meta.is_empty());

    app.apply_library(LibrarySync {
        revision: 4,
        full: false,
        snapshot: None,
        removed: Vec::new(),
    });
    assert!(app.tracks.is_empty());
}

#[test]
fn transport_buttons_emit_serialized_commands_and_update_immediately() {
    let mut app = app_with(
        library_tracks(),
        playing_state("/music/one.flac", Some("/covers/one.jpg")),
    );
    let (tx, rx) = mpsc::channel();
    app.ipc_commands = Some(tx);
    let mut trial = trial(app);

    trial.press(Role::Button, "暂停");
    assert!(matches!(
        rx.try_recv(),
        Ok(IpcCommand::PauseResume { pause: true })
    ));
    assert_eq!(trial.app.player.status, PlaybackStatus::Paused);
    assert!(trial.has(Role::Button, "播放"));

    trial.press(Role::Button, "下一首");
    assert!(matches!(rx.try_recv(), Ok(IpcCommand::Next)));

    trial.press(Role::Button, "循环: 关");
    assert!(matches!(rx.try_recv(), Ok(IpcCommand::Loop(LoopMode::All))));
    assert!(trial.has(Role::Button, "循环: 列表"));
}

#[test]
fn clicking_a_library_row_plays_that_queue_index() {
    let mut app = app_with(
        library_tracks(),
        playing_state("/music/one.flac", Some("/covers/one.jpg")),
    );
    let (tx, rx) = mpsc::channel();
    app.ipc_commands = Some(tx);
    let mut trial = trial(app);

    trial.press(Role::Row, "列表歌曲 · 歌手乙");
    match rx.try_recv() {
        Ok(IpcCommand::PlayQueue { paths, index }) => {
            assert_eq!(index, 1);
            assert_eq!(paths.len(), 2);
            assert_eq!(paths[1], "/music/two.flac");
        }
        other => panic!("expected PlayQueue, got {other:?}"),
    }
}

#[test]
fn search_filters_without_changing_the_library() {
    let app = app_with(
        library_tracks(),
        playing_state("/music/one.flac", Some("/covers/one.jpg")),
    );
    let mut trial = trial(app);

    trial.fill("搜索曲目 / 艺术家 / 专辑", "列表");
    assert_eq!(trial.app.visible, vec![1]);
    assert!(trial.has(Role::Row, "列表歌曲 · 歌手乙"));
    assert!(!trial.has(Role::Row, "当前曲目 · 周杰伦"));
    assert_eq!(trial.app.tracks.len(), 2);
}

#[test]
fn a_player_poll_does_not_request_the_same_cover_again() {
    let mut app = app_with(
        library_tracks(),
        playing_state("/music/one.flac", Some("/covers/one.jpg")),
    );
    let (tx, rx) = mpsc::channel();
    app.cover_commands = Some(tx);

    let mut trial = trial(app);
    assert!(matches!(rx.try_recv(), Ok(CoverCommand { .. })));

    // Same track and cover: another poll must not queue another decode.
    let next = playing_state("/music/one.flac", Some("/covers/one.jpg"));
    trial
        .app
        .handle_event(Event::Player(Ok(next)), &mut trial.ui);
    trial.run();
    assert!(rx.try_recv().is_err());

    // A new cover path is requested once.
    let next = playing_state("/music/two.flac", Some("/covers/two.jpg"));
    trial
        .app
        .handle_event(Event::Player(Ok(next)), &mut trial.ui);
    trial.run();
    assert!(matches!(
        rx.try_recv(),
        Ok(CoverCommand { key, path }) if key == "/covers/two.jpg" && path == "/covers/two.jpg"
    ));
}

#[test]
fn queue_tab_loads_and_jumps_to_a_row() {
    let mut app = app_with(
        library_tracks(),
        playing_state("/music/one.flac", Some("/covers/one.jpg")),
    );
    let (tx, rx) = mpsc::channel();
    app.ipc_commands = Some(tx);
    let mut trial = trial(app);

    trial.press(Role::Tab, "队列");
    assert!(matches!(rx.try_recv(), Ok(IpcCommand::LoadQueue)));

    let queue = Arc::new(LibrarySnapshot::from_tracks(vec![
        track("/music/one.flac", "当前曲目", "周杰伦", "范特西", None),
        track("/music/two.flac", "队列歌曲", "歌手乙", "专辑二", None),
    ]));
    trial
        .app
        .handle_event(Event::Queue(Ok(queue)), &mut trial.ui);
    trial.run();
    assert!(trial.has(Role::Row, "队列歌曲 · 歌手乙"));

    trial.press(Role::Row, "队列歌曲 · 歌手乙");
    assert!(matches!(rx.try_recv(), Ok(IpcCommand::Jump(1))));
    assert_eq!(trial.app.player.queue_index, 1);
}

#[test]
fn playlist_tab_plays_entries_and_manages_the_current_track() {
    let mut app = app_with(
        library_tracks(),
        playing_state("/music/one.flac", Some("/covers/one.jpg")),
    );
    let (tx, rx) = mpsc::channel();
    app.ipc_commands = Some(tx);
    app.playlists = vec![PlaylistSummary {
        id: 7,
        name: "通勤".into(),
        count: 1,
    }];
    app.playlists_loaded = true;
    app.selected_playlist = Some(7);
    let entry_track = track("/music/two.flac", "列表歌曲", "歌手乙", "专辑二", None);
    app.playlist_meta = vec![Some(row_meta_for(&entry_track))];
    app.playlist_entries = Arc::new(PlaylistSnapshot::from_items(vec![(
        "/music/two.flac".into(),
        Some(entry_track),
    )]));
    app.tab = TAB_PLAYLISTS;
    let mut trial = trial(app);

    assert!(trial.has(Role::Row, "通勤 (1)"));
    assert!(trial.has(Role::Row, "列表歌曲 · 歌手乙"));

    trial.press(Role::Row, "列表歌曲 · 歌手乙");
    assert!(matches!(
        rx.try_recv(),
        Ok(IpcCommand::PlaylistPlay { id: 7, index: 0 })
    ));

    trial.press(Role::Button, "加入当前");
    assert!(matches!(
        rx.try_recv(),
        Ok(IpcCommand::PlaylistAddCurrent { id: 7, path }) if path == "/music/one.flac"
    ));
    trial.press(Role::Button, "移除当前");
    assert!(matches!(
        rx.try_recv(),
        Ok(IpcCommand::PlaylistRemoveCurrent { id: 7, path }) if path == "/music/one.flac"
    ));

    trial.fill("新歌单名称", "夜跑");
    trial.press(Role::Button, "新建");
    assert!(matches!(
        rx.try_recv(),
        Ok(IpcCommand::CreatePlaylist { name }) if name == "夜跑"
    ));
}

#[test]
fn loading_playlists_selects_the_first_and_loads_its_entries() {
    let mut app = app_with(
        library_tracks(),
        playing_state("/music/one.flac", Some("/covers/one.jpg")),
    );
    let (tx, rx) = mpsc::channel();
    app.ipc_commands = Some(tx);
    app.tab = TAB_PLAYLISTS;
    let mut trial = trial(app);

    trial.app.handle_event(
        Event::Playlists(Ok(vec![PlaylistSummary {
            id: 3,
            name: "夜间".into(),
            count: 1,
        }])),
        &mut trial.ui,
    );
    assert_eq!(trial.app.selected_playlist, Some(3));
    assert!(matches!(rx.try_recv(), Ok(IpcCommand::LoadPlaylist(3))));

    let entry_track = track("/music/two.flac", "列表歌曲", "歌手乙", "专辑二", None);
    trial.app.handle_event(
        Event::PlaylistLoaded {
            id: 3,
            entries: Ok(Arc::new(PlaylistSnapshot::from_items(vec![(
                "/music/two.flac".into(),
                Some(entry_track.clone()),
            )]))),
        },
        &mut trial.ui,
    );
    trial.run();
    assert!(!trial.app.playlist_loading);
    assert_eq!(trial.app.playlist_entries.len(), 1);
    assert!(trial.has(Role::Row, "列表歌曲 · 歌手乙"));
}

#[test]
fn lyrics_tab_loads_syncs_and_seeks() {
    let mut app = app_with(
        library_tracks(),
        playing_state("/music/one.flac", Some("/covers/one.jpg")),
    );
    let (tx, rx) = mpsc::channel();
    app.ipc_commands = Some(tx);
    let mut trial = trial(app);

    trial.press(Role::Tab, "歌词");
    assert!(matches!(
        rx.try_recv(),
        Ok(IpcCommand::LoadLyrics(path)) if path == "/music/one.flac"
    ));

    let doc = LyricDoc {
        source: "test".into(),
        format: "lrc".into(),
        offset_ms: 0,
        lines: vec![
            LyricLine {
                start_ms: 0,
                text: "第一句".into(),
                ..Default::default()
            },
            LyricLine {
                start_ms: 10_000,
                text: "第二句".into(),
                translation: Some("second".into()),
                ..Default::default()
            },
        ],
    };
    trial.app.handle_event(
        Event::Lyrics {
            path: "/music/one.flac".into(),
            reply: v1vid_core::api::LyricsReply::found(doc),
        },
        &mut trial.ui,
    );
    trial.run();

    assert!(trial.has(Role::Row, "第一句"));
    assert!(trial.has(Role::Row, "第二句"));
    trial.press(Role::Row, "第一句");
    assert!(matches!(rx.try_recv(), Ok(IpcCommand::Seek(0))));
}

#[test]
fn terminal_lyrics_reply_stops_tab_retries() {
    let mut app = app_with(
        library_tracks(),
        playing_state("/music/one.flac", Some("/covers/one.jpg")),
    );
    let (tx, rx) = mpsc::channel();
    app.ipc_commands = Some(tx);
    let mut trial = trial(app);

    trial.press(Role::Tab, "歌词");
    assert!(matches!(
        rx.try_recv(),
        Ok(IpcCommand::LoadLyrics(path)) if path == "/music/one.flac"
    ));
    let _ = rx.try_recv();

    trial.app.handle_event(
        Event::Lyrics {
            path: "/music/one.flac".into(),
            reply: v1vid_core::api::LyricsReply::state(v1vid_core::api::LyricsState::Instrumental),
        },
        &mut trial.ui,
    );
    trial.run();
    trial.app.lyrics_retry_at = None;
    trial.app.ensure_lyrics();
    trial
        .app
        .apply_player(playing_state("/music/one.flac", Some("/covers/one.jpg")));
    trial.run();

    assert!(trial.app.lyrics_settled);
    assert!(rx.try_recv().is_err(), "settled lyrics must not re-request");
}

#[test]
fn duration_formatting_handles_minutes_and_hours() {
    assert_eq!(format_ms(0), "00:00");
    assert_eq!(format_ms(125_000), "02:05");
    assert_eq!(format_ms(3_725_000), "62:05");
}
