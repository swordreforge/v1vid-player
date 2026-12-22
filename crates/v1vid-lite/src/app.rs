//! Main-window state and immediate-mode view for `v1vid-lite`.
//!
//! The view is deliberately flat and opaque: no backdrop blur, no live
//! animations, and only the visible rows of the library are described. All
//! side effects are either local UI state updates or messages to the worker
//! threads; the UI thread never performs IPC or image decoding.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

use taut::{Align, Button, Color, Font, Length, Picture, Role, Ui};
use v1vid_core::model::{LoopMode, PlaybackStatus, PlayerState, Track};
use v1vid_core::variant::quality_label;

use crate::cover::CoverCommand;
use crate::worker::{self, Event, IpcCommand};

const LIBRARY_ROW_HEIGHT: f32 = 34.0;

struct RowMeta {
    quality: String,
    duration: String,
}

pub struct LiteApp {
    events: Option<taut::Channel<Event>>,
    ipc_commands: Option<Sender<IpcCommand>>,
    cover_commands: Option<Sender<CoverCommand>>,
    stop_workers: Option<Arc<AtomicBool>>,

    daemon_online: bool,
    polled: bool,
    status: String,

    player: PlayerState,
    volume: f32,
    volume_dragging: bool,
    seek_value: f32,
    seek_dragging: bool,

    tracks: Vec<Track>,
    row_meta: Vec<RowMeta>,
    visible: Vec<usize>,
    query: String,

    cover_key: Option<String>,
    cover_loading: bool,
    cover_failed: bool,
    cover_picture: Option<Picture>,
}

impl Default for LiteApp {
    fn default() -> Self {
        Self {
            events: None,
            ipc_commands: None,
            cover_commands: None,
            stop_workers: None,
            daemon_online: false,
            polled: false,
            status: String::new(),
            player: PlayerState::default(),
            volume: 0.0,
            volume_dragging: false,
            seek_value: 0.0,
            seek_dragging: false,
            tracks: Vec::new(),
            row_meta: Vec::new(),
            visible: Vec::new(),
            query: String::new(),
            cover_key: None,
            cover_loading: false,
            cover_failed: false,
            cover_picture: None,
        }
    }
}

impl Drop for LiteApp {
    fn drop(&mut self) {
        if let Some(stop) = &self.stop_workers {
            stop.store(true, Ordering::Relaxed);
        }
    }
}

impl LiteApp {
    /// Real-window entry point: starts the workers and drains their messages
    /// before describing the interface.
    pub fn describe(&mut self, ui: &mut Ui) {
        if self.events.is_none() {
            self.start_workers(ui);
        }

        let pending = self
            .events
            .as_ref()
            .map(taut::Channel::drain)
            .unwrap_or_default();
        for event in pending {
            self.handle_event(event, ui);
        }

        self.sync_cover(ui);
        self.view(ui);
    }

    fn start_workers(&mut self, ui: &mut Ui) {
        let (events_tx, events_rx) = ui.channel();
        let (ipc_tx, ipc_rx) = std::sync::mpsc::channel();
        let (cover_tx, cover_rx) = std::sync::mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));

        worker::spawn(events_tx, ipc_rx, cover_rx, Arc::clone(&stop));

        self.events = Some(events_rx);
        self.ipc_commands = Some(ipc_tx);
        self.cover_commands = Some(cover_tx);
        self.stop_workers = Some(stop);
    }

    fn handle_event(&mut self, event: Event, ui: &mut Ui) {
        match event {
            Event::Player(result) => {
                self.polled = true;
                match result {
                    Ok(player) => {
                        self.daemon_online = true;
                        self.status.clear();
                        self.apply_player(player);
                    }
                    Err(error) => {
                        self.daemon_online = false;
                        self.status = format!("daemon 离线：{error}");
                    }
                }
            }
            Event::Library(result) => match result {
                Ok(tracks) => self.apply_library(tracks),
                Err(error) => {
                    self.status = format!("曲库读取失败：{error}");
                }
            },
            Event::Cover { key, picture } => {
                if self.cover_key.as_deref() != Some(key.as_str()) {
                    return;
                }
                self.cover_loading = false;
                if let Some((width, pixels)) = picture {
                    if let Some(old) = self.cover_picture.take() {
                        ui.drop_picture(old);
                    }
                    self.cover_picture = Some(ui.add_picture(width, pixels));
                    self.cover_failed = false;
                } else {
                    self.cover_failed = true;
                }
            }
            Event::CommandFailed(error) => {
                self.status = error;
            }
        }
    }

    fn apply_library(&mut self, tracks: Vec<Track>) {
        self.row_meta = tracks
            .iter()
            .map(|track| RowMeta {
                quality: quality_label(track),
                duration: format_ms(track.duration_ms),
            })
            .collect();
        self.tracks = tracks;
        self.rebuild_visible();
    }

    fn apply_player(&mut self, player: PlayerState) {
        if !self.seek_dragging {
            self.seek_value = player.position_ms as f32;
        }
        if !self.volume_dragging {
            self.volume = player.volume;
        }
        self.player = player;
    }

    fn rebuild_visible(&mut self) {
        self.visible.clear();
        let query = self.query.trim().to_lowercase();
        if query.is_empty() {
            self.visible.extend(0..self.tracks.len());
            return;
        }
        for (index, track) in self.tracks.iter().enumerate() {
            let matches = contains_ci(&track.title, &query)
                || contains_ci(&track.artist, &query)
                || contains_ci(&track.album, &query)
                || contains_ci(&track.path, &query);
            if matches {
                self.visible.push(index);
            }
        }
    }

    /// Ensures the cover worker is asked once per distinct cover path, not on
    /// every player poll, and releases the old picture when the track changes.
    fn sync_cover(&mut self, ui: &mut Ui) {
        let desired = self
            .player
            .track
            .as_ref()
            .and_then(|track| track.cover_path.as_deref())
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(str::to_owned);

        if desired == self.cover_key {
            return;
        }

        if let Some(old) = self.cover_picture.take() {
            ui.drop_picture(old);
        }
        self.cover_key = desired.clone();
        self.cover_failed = false;

        if let Some(path) = desired {
            if let Some(commands) = &self.cover_commands {
                self.cover_loading = true;
                let _ = commands.send(CoverCommand {
                    key: path.clone(),
                    path,
                });
            } else {
                self.cover_loading = false;
            }
        } else {
            self.cover_loading = false;
        }
    }

    fn send_ipc(&self, command: IpcCommand) {
        if let Some(commands) = &self.ipc_commands {
            let _ = commands.send(command);
        }
    }

    fn play_index(&mut self, index: usize) {
        if self.tracks.get(index).is_none() {
            return;
        }
        let paths: Vec<String> = self.tracks.iter().map(|track| track.path.clone()).collect();
        self.send_ipc(IpcCommand::PlayQueue { paths, index });
    }

    /// The view itself is kept separate from worker startup so headless tests
    /// can drive the real UI without touching a daemon or socket.
    pub(crate) fn view(&mut self, ui: &mut Ui) {
        let t = ui.theme;
        ui.column().grow().pad((16.0, 12.0)).gap(12.0).open();
        self.header(ui, t);
        if !self.status.is_empty() {
            ui.el()
                .w(Length::Grow(1.0))
                .text(&self.status, t.small_font, t.red)
                .wrap()
                .show();
        }
        self.now_playing(ui, t);
        ui.separator();
        self.library(ui, t);
        ui.close();
    }

    fn header(&mut self, ui: &mut Ui, t: taut::Theme) {
        let (connection, color) = if self.daemon_online {
            ("已连接", t.green)
        } else if !self.polled {
            ("连接中…", t.text_faint)
        } else {
            ("未连接", t.red)
        };

        ui.row()
            .w(Length::Grow(1.0))
            .gap(12.0)
            .align(Align::Start, Align::Center)
            .open();
        ui.text("v1vid lite", Font::new(20.0).bold(), t.text);
        ui.note(&format!("{} 首曲目", self.tracks.len()));
        ui.spacer();
        ui.text(connection, t.small_font, color);
        if ui.button("刷新曲库").clicked {
            self.send_ipc(IpcCommand::RefreshLibrary);
        }
        ui.close();
    }

    fn now_playing(&mut self, ui: &mut Ui, t: taut::Theme) {
        let (title, artist, album) = match self.player.track.as_ref() {
            Some(track) => (
                text_or(&track.title, "未知标题"),
                text_or(&track.artist, "未知艺术家"),
                text_or(&track.album, "未知专辑"),
            ),
            None => ("未播放", "", ""),
        };

        ui.row()
            .w(Length::Grow(1.0))
            .gap(18.0)
            .align(Align::Start, Align::Start)
            .open();

        match self.cover_picture {
            Some(picture) => {
                ui.el()
                    .picture(picture)
                    .size(168.0, 168.0)
                    .keep_aspect()
                    .radius(8.0)
                    .show();
            }
            None => {
                let placeholder = if self.cover_loading {
                    "加载封面…"
                } else if self.cover_failed {
                    "封面读取失败"
                } else {
                    "无封面"
                };
                ui.el()
                    .size(168.0, 168.0)
                    .fill(t.raised)
                    .border(t.line, 1.0)
                    .radius(8.0)
                    .align(Align::Center, Align::Center)
                    .text(placeholder, t.small_font, t.text_faint)
                    .text_align(Align::Center)
                    .show();
            }
        }

        ui.column().grow().gap(10.0).open();
        ui.el()
            .w(Length::Grow(1.0))
            .text(title, Font::new(24.0).bold(), t.text)
            .wrap()
            .show();
        if artist.is_empty() {
            ui.note("从曲库选择一首曲目开始播放");
        } else if album.is_empty() {
            ui.text(artist, t.font, t.text_dim);
        } else {
            ui.text(&format!("{artist} · {album}"), t.font, t.text_dim);
        }

        // Progress: dragging updates a draft, release sends one seek command.
        let duration = self.player.duration_ms.max(1) as f32;
        ui.row()
            .w(Length::Grow(1.0))
            .gap(8.0)
            .align(Align::Start, Align::Center)
            .open();
        ui.text(
            &format_ms(self.seek_value.max(0.0) as u64),
            t.small_font,
            t.text_dim,
        );
        let seek = ui.slider(&mut self.seek_value, 0.0..=duration);
        ui.text(
            &format_ms(self.player.duration_ms),
            t.small_font,
            t.text_dim,
        );
        ui.close();
        if seek.changed {
            self.seek_dragging = true;
        }
        if self.seek_dragging && !ui.button_down(Button::Left) {
            self.seek_dragging = false;
            let position = self.seek_value.clamp(0.0, duration) as u64;
            self.player.position_ms = position;
            self.send_ipc(IpcCommand::Seek(position));
        }

        // Transport controls.
        ui.row()
            .w(Length::Grow(1.0))
            .gap(8.0)
            .align(Align::Start, Align::Center)
            .open();
        if ui.button("上一首").clicked {
            self.send_ipc(IpcCommand::Previous);
        }
        let playing = self.player.status == PlaybackStatus::Playing;
        let toggle_label = if playing { "暂停" } else { "播放" };
        if ui.primary_button(toggle_label).clicked {
            let pause = playing;
            self.player.status = if pause {
                PlaybackStatus::Paused
            } else {
                PlaybackStatus::Playing
            };
            self.send_ipc(IpcCommand::PauseResume { pause });
        }
        if ui.button("停止").clicked {
            self.player.status = PlaybackStatus::Stopped;
            self.send_ipc(IpcCommand::Stop);
        }
        if ui.button("下一首").clicked {
            self.send_ipc(IpcCommand::Next);
        }
        let loop_label = loop_label(self.player.loop_mode);
        if ui.button(loop_label).clicked {
            let next = match self.player.loop_mode {
                LoopMode::Off => LoopMode::All,
                LoopMode::All => LoopMode::One,
                LoopMode::One => LoopMode::Off,
            };
            self.player.loop_mode = next;
            self.send_ipc(IpcCommand::Loop(next));
        }
        ui.close();

        // Volume and queue summary.
        ui.row()
            .w(Length::Grow(1.0))
            .gap(10.0)
            .align(Align::Start, Align::Center)
            .open();
        ui.text(
            &format!("音量 {:>3.0}%", self.volume.clamp(0.0, 1.0) * 100.0),
            t.small_font,
            t.text_dim,
        );
        let volume = ui.slider(&mut self.volume, 0.0..=1.0);
        if volume.changed {
            self.volume_dragging = true;
            self.send_ipc(IpcCommand::VolumePreview(self.volume));
        }
        if self.volume_dragging && !ui.button_down(Button::Left) {
            self.volume_dragging = false;
            self.send_ipc(IpcCommand::VolumeCommit(self.volume));
        }
        if self.player.queue_len > 0 {
            ui.note(&format!(
                "队列 {}/{}",
                self.player.queue_index.saturating_add(1),
                self.player.queue_len
            ));
        }
        ui.close();

        if let Some(notice) = self.player.output_notice.as_deref() {
            ui.el()
                .w(Length::Grow(1.0))
                .text(notice, t.small_font, t.amber)
                .wrap()
                .show();
        }

        ui.close();
        ui.close();
    }

    fn library(&mut self, ui: &mut Ui, t: taut::Theme) {
        let search = {
            ui.row()
                .w(Length::Grow(1.0))
                .gap(10.0)
                .align(Align::Start, Align::Center)
                .open();
            ui.text("曲库", Font::new(16.0).bold(), t.text);
            let search = ui.search(&mut self.query, "搜索曲目 / 艺术家 / 专辑");
            ui.close();
            search
        };
        if search.changed {
            self.rebuild_visible();
        }

        if self.tracks.is_empty() {
            ui.column()
                .grow()
                .align(Align::Center, Align::Center)
                .gap(6.0)
                .open();
            ui.text("曲库为空", t.font, t.text_dim);
            ui.note("确认 daemon 正在运行，然后点击“刷新曲库”");
            ui.close();
            return;
        }
        if self.visible.is_empty() {
            ui.column()
                .grow()
                .align(Align::Center, Align::Center)
                .gap(6.0)
                .open();
            ui.text("没有匹配的曲目", t.font, t.text_dim);
            ui.close();
            return;
        }

        ui.note(&format!(
            "显示 {} / {} 首",
            self.visible.len(),
            self.tracks.len()
        ));

        let playing_path = self.player.track.as_ref().map(|track| track.path.as_str());
        let mut play_request = None;

        let range = ui.list(self.visible.len(), LIBRARY_ROW_HEIGHT);
        for position in range {
            let track_index = self.visible[position];
            let Some(track) = self.tracks.get(track_index) else {
                continue;
            };
            let selected = playing_path == Some(track.path.as_str());
            let fill = if selected { t.selected } else { Color::NONE };
            let row = ui
                .row()
                .key(track.path.as_str())
                .w(Length::Grow(1.0))
                .h(Length::Px(LIBRARY_ROW_HEIGHT))
                .pad((8.0, 0.0))
                .gap(10.0)
                .fill(fill)
                .radius(4.0)
                .align(Align::Start, Align::Center)
                .sense()
                .open();

            ui.el()
                .w(Length::Px(34.0))
                .text(&format!("{}", position + 1), t.small_font, t.text_faint)
                .show();
            ui.el()
                .w(Length::Grow(1.0))
                .text(text_or(&track.title, "未知标题"), t.font, t.text)
                .clip()
                .show();
            ui.el()
                .w(Length::Px(170.0))
                .text(
                    text_or(&track.artist, "未知艺术家"),
                    t.small_font,
                    t.text_dim,
                )
                .clip()
                .show();
            ui.el()
                .w(Length::Px(180.0))
                .text(text_or(&track.album, "未知专辑"), t.small_font, t.text_dim)
                .clip()
                .show();
            if let Some(meta) = self.row_meta.get(track_index) {
                ui.el()
                    .w(Length::Px(110.0))
                    .text(&meta.quality, t.small_font, t.text_faint)
                    .clip()
                    .show();
                ui.el()
                    .w(Length::Px(48.0))
                    .text(&meta.duration, t.small_font, t.text_dim)
                    .text_align(Align::End)
                    .show();
            }
            let row_name = format!(
                "{} · {}",
                text_or(&track.title, ""),
                text_or(&track.artist, "")
            );
            ui.close();
            ui.tell(&row, Role::Row, Some(selected), &row_name);

            if row.clicked {
                play_request = Some(track_index);
            }
        }
        ui.close();

        if let Some(index) = play_request {
            self.play_index(index);
        }
    }
}

fn text_or<'a>(text: &'a str, fallback: &'a str) -> &'a str {
    if text.trim().is_empty() {
        fallback
    } else {
        text
    }
}

fn contains_ci(text: &str, lower_query: &str) -> bool {
    if text.is_ascii() && lower_query.is_ascii() {
        // Avoid allocating a lowercase copy for ordinary Latin metadata.
        text.to_ascii_lowercase().contains(lower_query)
    } else {
        text.to_lowercase().contains(lower_query)
    }
}

fn loop_label(mode: LoopMode) -> &'static str {
    match mode {
        LoopMode::Off => "循环: 关",
        LoopMode::All => "循环: 列表",
        LoopMode::One => "循环: 单曲",
    }
}

fn format_ms(ms: u64) -> String {
    let seconds = ms / 1000;
    format!("{:02}:{:02}", seconds / 60, seconds % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use taut::testing::Trial;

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
        app.apply_library(tracks);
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
    fn duration_formatting_handles_minutes_and_hours() {
        assert_eq!(format_ms(0), "00:00");
        assert_eq!(format_ms(125_000), "02:05");
        assert_eq!(format_ms(3_725_000), "62:05");
    }
}
