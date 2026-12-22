//! Main-window state and immediate-mode view for `v1vid-lite`.
//!
//! The view is deliberately flat and opaque: no backdrop blur, no live
//! animations, and only the visible rows of the library are described. All
//! side effects are either local UI state updates or messages to the worker
//! threads; the UI thread never performs IPC or image decoding.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use taut::{Align, Button, Color, Font, Length, Picture, Role, Ui};
use v1vid_core::api::{
    LibraryRow, LibrarySnapshot, LibrarySync, PlaylistSnapshot, PlaylistSummary,
};
use v1vid_core::lyrics::LyricDoc;
use v1vid_core::model::{LoopMode, PlaybackStatus, PlayerState};
use v1vid_core::variant::{TrackInfo, quality_label};

use crate::cover::CoverCommand;
use crate::worker::{self, Event, IpcCommand};

const TRACK_ROW_HEIGHT: f32 = 34.0;
const LYRIC_ROW_HEIGHT: f32 = 58.0;
const TAB_LIBRARY: usize = 0;
const TAB_QUEUE: usize = 1;
const TAB_PLAYLISTS: usize = 2;
const TAB_LYRICS: usize = 3;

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

    tab: usize,
    tracks: Arc<LibrarySnapshot>,
    row_meta: Vec<RowMeta>,
    visible: Vec<usize>,
    query: String,
    queue: Arc<LibrarySnapshot>,
    queue_meta: Vec<RowMeta>,
    playlists: Vec<PlaylistSummary>,
    playlists_loaded: bool,
    selected_playlist: Option<i64>,
    playlist_entries: Arc<PlaylistSnapshot>,
    playlist_meta: Vec<Option<RowMeta>>,
    playlist_loading: bool,
    playlist_name_input: String,
    lyrics: Option<LyricDoc>,
    lyrics_for: Option<String>,
    lyrics_pending: Option<String>,
    lyrics_retry_at: Option<Instant>,
    lyrics_scrolled: Option<(String, usize)>,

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
            tab: TAB_LIBRARY,
            tracks: Arc::new(LibrarySnapshot::default()),
            row_meta: Vec::new(),
            visible: Vec::new(),
            query: String::new(),
            queue: Arc::new(LibrarySnapshot::default()),
            queue_meta: Vec::new(),
            playlists: Vec::new(),
            playlists_loaded: false,
            selected_playlist: None,
            playlist_entries: Arc::new(PlaylistSnapshot::default()),
            playlist_meta: Vec::new(),
            playlist_loading: false,
            playlist_name_input: String::new(),
            lyrics: None,
            lyrics_for: None,
            lyrics_pending: None,
            lyrics_retry_at: None,
            lyrics_scrolled: None,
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
                Ok(sync) => self.apply_library(sync),
                Err(error) => {
                    self.status = format!("曲库读取失败：{error}");
                }
            },
            Event::Queue(result) => match result {
                Ok(tracks) => {
                    self.queue_meta = tracks.rows().map(|track| row_meta_for(&track)).collect();
                    self.queue = tracks;
                }
                Err(error) => {
                    self.status = format!("队列读取失败：{error}");
                }
            },
            Event::Playlists(result) => match result {
                Ok(playlists) => {
                    self.playlists = playlists;
                    self.playlists_loaded = true;
                    let selected_exists = self
                        .selected_playlist
                        .is_some_and(|id| self.playlists.iter().any(|playlist| playlist.id == id));
                    if !selected_exists {
                        if let Some(first) = self.playlists.first().map(|playlist| playlist.id) {
                            self.selected_playlist = Some(first);
                            self.playlist_entries = Arc::new(PlaylistSnapshot::default());
                            self.playlist_meta.clear();
                            self.playlist_loading = true;
                            self.send_ipc(IpcCommand::LoadPlaylist(first));
                        } else {
                            self.selected_playlist = None;
                            self.playlist_entries = Arc::new(PlaylistSnapshot::default());
                            self.playlist_meta.clear();
                            self.playlist_loading = false;
                        }
                    }
                }
                Err(error) => {
                    self.playlists_loaded = false;
                    self.status = format!("歌单读取失败：{error}");
                }
            },
            Event::PlaylistLoaded { id, entries } => {
                if self.selected_playlist != Some(id) {
                    return;
                }
                self.playlist_loading = false;
                match entries {
                    Ok(entries) => {
                        self.playlist_meta = entries
                            .rows()
                            .map(|entry| entry.track().map(|track| row_meta_for(&track)))
                            .collect();
                        self.playlist_entries = entries;
                    }
                    Err(error) => {
                        self.playlist_entries = Arc::new(PlaylistSnapshot::default());
                        self.playlist_meta.clear();
                        self.status = format!("歌单读取失败：{error}");
                    }
                }
            }
            Event::PlaylistCreated(id) => {
                self.selected_playlist = Some(id);
                self.playlist_entries = Arc::new(PlaylistSnapshot::default());
                self.playlist_meta.clear();
                self.playlist_loading = true;
            }
            Event::Lyrics { path, doc } => {
                if self.lyrics_pending.as_deref() == Some(path.as_str()) {
                    self.lyrics_pending = None;
                }
                let current = self.player.track.as_ref().map(|track| track.path.as_str());
                if current != Some(path.as_str()) {
                    return;
                }
                if let Some(doc) = doc {
                    self.lyrics_for = Some(path);
                    self.lyrics = Some(doc);
                    self.lyrics_retry_at = None;
                    self.lyrics_scrolled = None;
                } else {
                    self.lyrics_for = Some(path);
                    self.lyrics = None;
                    self.lyrics_retry_at = Some(Instant::now());
                    self.lyrics_scrolled = None;
                }
            }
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

    fn apply_library(&mut self, sync: LibrarySync) {
        let LibrarySync {
            full,
            snapshot,
            removed,
            ..
        } = sync;
        let changed = full || snapshot.is_some() || !removed.is_empty();
        if full {
            self.tracks = Arc::new(snapshot.unwrap_or_default());
        } else if changed {
            let update = snapshot.unwrap_or_default();
            Arc::make_mut(&mut self.tracks).merge_delta(update, &removed);
        }
        if changed {
            self.row_meta = build_row_meta(&self.tracks);
            self.rebuild_visible();
        }
    }

    fn apply_player(&mut self, player: PlayerState) {
        let track_changed = self.player.track.as_ref().map(|track| track.path.as_str())
            != player.track.as_ref().map(|track| track.path.as_str());
        let queue_changed = self.player.queue_len != player.queue_len
            || self.player.queue_index != player.queue_index
            || track_changed;
        if !self.seek_dragging {
            self.seek_value = player.position_ms as f32;
        }
        if !self.volume_dragging {
            self.volume = player.volume;
        }
        self.player = player;
        if track_changed {
            self.lyrics = None;
            self.lyrics_for = None;
            self.lyrics_pending = None;
            self.lyrics_retry_at = None;
            self.lyrics_scrolled = None;
        }
        if queue_changed && self.tab == TAB_QUEUE {
            self.send_ipc(IpcCommand::LoadQueue);
        }
        if self.tab == TAB_LYRICS {
            self.ensure_lyrics();
        }
    }

    fn ensure_lyrics(&mut self) {
        let Some(path) = self.player.track.as_ref().map(|track| track.path.clone()) else {
            return;
        };
        if self.lyrics_pending.as_deref() == Some(path.as_str()) {
            return;
        }
        if self.lyrics_for.as_deref() == Some(path.as_str()) {
            if self.lyrics.is_some() {
                return;
            }
            if self
                .lyrics_retry_at
                .is_some_and(|at| at.elapsed() < Duration::from_secs(1))
            {
                return;
            }
        }
        self.lyrics_pending = Some(path.clone());
        self.lyrics_retry_at = Some(Instant::now());
        self.send_ipc(IpcCommand::LoadLyrics(path));
    }

    fn select_playlist(&mut self, id: i64) {
        if self.selected_playlist == Some(id) {
            return;
        }
        self.selected_playlist = Some(id);
        self.playlist_entries = Arc::new(PlaylistSnapshot::default());
        self.playlist_meta.clear();
        self.playlist_loading = true;
        self.send_ipc(IpcCommand::LoadPlaylist(id));
    }

    fn on_tab_changed(&mut self) {
        match self.tab {
            TAB_QUEUE => self.send_ipc(IpcCommand::LoadQueue),
            TAB_PLAYLISTS => {
                self.send_ipc(IpcCommand::LoadPlaylists);
                if let Some(id) = self.selected_playlist {
                    self.playlist_loading = true;
                    self.send_ipc(IpcCommand::LoadPlaylist(id));
                }
            }
            TAB_LYRICS => self.ensure_lyrics(),
            _ => {}
        }
    }

    fn rebuild_visible(&mut self) {
        self.visible.clear();
        let query = self.query.trim().to_lowercase();
        if query.is_empty() {
            self.visible.extend(0..self.tracks.len());
            return;
        }
        for (index, track) in self.tracks.rows().enumerate() {
            let matches = contains_ci(track.title(), &query)
                || contains_ci(track.artist(), &query)
                || contains_ci(track.album(), &query)
                || contains_ci(track.path(), &query);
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
        if self.tracks.row(index).is_none() {
            return;
        }
        let paths: Vec<String> = self
            .tracks
            .rows()
            .map(|track| track.path().to_owned())
            .collect();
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
        self.tab_bar(ui, t);
        match self.tab {
            TAB_QUEUE => self.queue_panel(ui, t),
            TAB_PLAYLISTS => self.playlists_panel(ui, t),
            TAB_LYRICS => self.lyrics_panel(ui, t),
            _ => self.library_panel(ui, t),
        }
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
            let label = format!(
                "队列 {}/{}",
                self.player.queue_index.saturating_add(1),
                self.player.queue_len
            );
            if ui.button(&label).clicked {
                self.tab = TAB_QUEUE;
                self.on_tab_changed();
            }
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

    fn tab_bar(&mut self, ui: &mut Ui, _t: taut::Theme) {
        let before = self.tab;
        ui.tabs(&mut self.tab, &["曲库", "队列", "歌单", "歌词"]);
        if self.tab != before {
            self.on_tab_changed();
        }
    }

    fn library_panel(&mut self, ui: &mut Ui, t: taut::Theme) {
        let search = ui.search(&mut self.query, "搜索曲目 / 艺术家 / 专辑");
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

        let range = ui.list(self.visible.len(), TRACK_ROW_HEIGHT);
        for position in range {
            let track_index = self.visible[position];
            let Some(track) = self.tracks.row(track_index) else {
                continue;
            };
            let selected = playing_path == Some(track.path());
            let meta = self.row_meta.get(track_index);
            if track_row(
                ui,
                t,
                ("library", track.path()),
                position + 1,
                TrackLine::from_row(track),
                meta,
                selected,
            ) {
                play_request = Some(track_index);
            }
        }
        ui.close();

        if let Some(index) = play_request {
            self.play_index(index);
        }
    }

    fn queue_panel(&mut self, ui: &mut Ui, t: taut::Theme) {
        let mut reload = false;
        ui.row()
            .w(Length::Grow(1.0))
            .gap(8.0)
            .align(Align::Start, Align::Center)
            .open();
        ui.note("点击曲目跳转到队列中的位置");
        ui.spacer();
        if ui.button("刷新队列").clicked {
            reload = true;
        }
        ui.close();
        if reload {
            self.send_ipc(IpcCommand::LoadQueue);
        }

        if self.queue.is_empty() {
            ui.column()
                .grow()
                .align(Align::Center, Align::Center)
                .gap(6.0)
                .open();
            ui.text("播放队列为空", t.font, t.text_dim);
            ui.note("从曲库选择一首歌开始播放");
            ui.close();
            return;
        }

        let mut jump_request = None;
        let range = ui.list(self.queue.len(), TRACK_ROW_HEIGHT);
        for position in range {
            let Some(track) = self.queue.row(position) else {
                continue;
            };
            let selected = position == self.player.queue_index;
            let meta = self.queue_meta.get(position);
            if track_row(
                ui,
                t,
                ("queue", position, track.path()),
                position + 1,
                TrackLine::from_row(track),
                meta,
                selected,
            ) {
                jump_request = Some(position);
            }
        }
        ui.close();

        if let Some(index) = jump_request {
            self.player.queue_index = index;
            self.send_ipc(IpcCommand::Jump(index));
        }
    }

    fn lyrics_panel(&mut self, ui: &mut Ui, t: taut::Theme) {
        self.ensure_lyrics();
        let Some(path) = self.player.track.as_ref().map(|track| track.path.clone()) else {
            ui.column()
                .grow()
                .align(Align::Center, Align::Center)
                .open();
            ui.text("未播放", t.font, t.text_dim);
            ui.close();
            return;
        };
        let Some(doc) = self.lyrics.as_ref() else {
            let loading = self.lyrics_pending.is_some() || self.lyrics_for.is_none();
            ui.column()
                .grow()
                .align(Align::Center, Align::Center)
                .gap(6.0)
                .open();
            ui.text(
                if loading {
                    "正在加载歌词…"
                } else {
                    "暂无歌词"
                },
                t.font,
                t.text_dim,
            );
            if !loading {
                ui.note("可以稍后切回歌词页重试");
            }
            ui.close();
            return;
        };
        if doc.lines.is_empty() {
            ui.column()
                .grow()
                .align(Align::Center, Align::Center)
                .open();
            ui.text("暂无歌词", t.font, t.text_dim);
            ui.close();
            return;
        }

        let position = self.seek_value.max(0.0) as i64;
        let active = doc.line_at(position).map(|(index, _)| index);
        if let Some(index) = active {
            let already_scrolled = matches!(
                &self.lyrics_scrolled,
                Some((scrolled_path, scrolled_index))
                    if scrolled_path == &path && *scrolled_index == index
            );
            if !already_scrolled {
                ui.scroll_to_row(index);
                self.lyrics_scrolled = Some((path, index));
            }
        }

        let lines = &doc.lines;
        let mut seek_request = None;
        let range = ui.list(lines.len(), LYRIC_ROW_HEIGHT);
        for index in range {
            let line = &lines[index];
            let is_active = active == Some(index);
            let fill = if is_active { t.selected } else { Color::NONE };
            let row = ui
                .row()
                .key(("lyric", index, line.text.as_str()))
                .w(Length::Grow(1.0))
                .h(Length::Px(LYRIC_ROW_HEIGHT))
                .pad((12.0, 4.0))
                .fill(fill)
                .radius(6.0)
                .align(Align::Center, Align::Center)
                .sense()
                .open();
            ui.column()
                .w(Length::Grow(1.0))
                .gap(2.0)
                .align(Align::Center, Align::Center)
                .open();
            let text_color = if is_active { t.accent } else { t.text_dim };
            let font = Font {
                size: t.font.size + if is_active { 1.0 } else { 0.0 },
                ..t.font
            };
            if line.text.trim().is_empty() {
                ui.text("· · ·", t.small_font, text_color);
            } else {
                ui.el()
                    .w(Length::Grow(1.0))
                    .text(&line.text, font, text_color)
                    .wrap()
                    .text_align(Align::Center)
                    .show();
            }
            if let Some(translation) = line
                .translation
                .as_deref()
                .map(str::trim)
                .filter(|text| !text.is_empty())
            {
                ui.el()
                    .w(Length::Grow(1.0))
                    .text(
                        translation,
                        t.small_font,
                        if is_active { t.text_dim } else { t.text_faint },
                    )
                    .wrap()
                    .text_align(Align::Center)
                    .show();
            }
            ui.close();
            ui.close();
            ui.tell(
                &row,
                Role::Row,
                Some(is_active),
                text_or(&line.text, "· · ·"),
            );
            if row.clicked {
                seek_request = Some(line.start_ms);
            }
        }
        ui.close();

        if let Some(start_ms) = seek_request
            && self.player.duration_ms > 0
        {
            let target = (start_ms.max(0) as u64).min(self.player.duration_ms);
            self.seek_value = target as f32;
            self.player.position_ms = target;
            self.send_ipc(IpcCommand::Seek(target));
        }
    }

    fn playlists_panel(&mut self, ui: &mut Ui, t: taut::Theme) {
        let mut refresh = false;
        ui.row()
            .w(Length::Grow(1.0))
            .gap(8.0)
            .align(Align::Start, Align::Center)
            .open();
        ui.note("新建歌单、保存当前队列，或选择歌单管理曲目");
        ui.spacer();
        if ui.button("刷新歌单").clicked {
            refresh = true;
        }
        ui.close();
        if refresh {
            self.send_ipc(IpcCommand::LoadPlaylists);
            if let Some(id) = self.selected_playlist {
                self.playlist_loading = true;
                self.send_ipc(IpcCommand::LoadPlaylist(id));
            }
        }

        ui.row()
            .w(Length::Grow(1.0))
            .gap(8.0)
            .align(Align::Start, Align::Center)
            .open();
        ui.text_box(&mut self.playlist_name_input, "新歌单名称");
        let name = self.playlist_name_input.trim().to_string();
        let can_act = !name.is_empty();
        ui.set_enabled(can_act);
        if ui.button("新建").clicked {
            self.send_ipc(IpcCommand::CreatePlaylist { name: name.clone() });
            self.playlist_name_input.clear();
        }
        if ui.button("保存队列").clicked {
            self.send_ipc(IpcCommand::SaveQueueAsPlaylist { name: name.clone() });
            self.playlist_name_input.clear();
        }
        ui.set_enabled(true);
        ui.close();

        if !self.playlists_loaded {
            ui.column()
                .grow()
                .align(Align::Center, Align::Center)
                .gap(6.0)
                .open();
            ui.text("加载歌单…", t.font, t.text_dim);
            ui.close();
            return;
        }
        if self.playlists.is_empty() {
            ui.column()
                .grow()
                .align(Align::Center, Align::Center)
                .gap(6.0)
                .open();
            ui.text("还没有歌单", t.font, t.text_dim);
            ui.close();
            return;
        }

        ui.row().grow().gap(12.0).open();
        ui.column()
            .w(Length::Px(170.0))
            .grow()
            .gap(4.0)
            .scroll()
            .open();
        let mut select_request = None;
        for playlist in &self.playlists {
            let label = format!("{} ({})", playlist.name, playlist.count);
            if ui
                .selectable(self.selected_playlist == Some(playlist.id), &label)
                .clicked
            {
                select_request = Some(playlist.id);
            }
        }
        ui.close();
        if let Some(id) = select_request {
            self.select_playlist(id);
        }

        ui.column().grow().gap(6.0).open();
        if let Some(id) = self.selected_playlist {
            let current_track = self.player.track.clone();
            let current_label = current_track
                .as_ref()
                .map(|track| format!("当前：{}", text_or(&track.title, "未知标题")));
            let mut add_current = false;
            let mut remove_current = false;
            ui.row()
                .w(Length::Grow(1.0))
                .gap(8.0)
                .align(Align::Start, Align::Center)
                .open();
            match current_label.as_deref() {
                Some(label) => ui.note(label),
                None => ui.note("当前未播放"),
            };
            ui.spacer();
            ui.set_enabled(current_track.is_some());
            if ui.button("加入当前").clicked {
                add_current = true;
            }
            if ui.button("移除当前").clicked {
                remove_current = true;
            }
            ui.set_enabled(true);
            ui.close();

            if add_current && let Some(track) = &current_track {
                self.send_ipc(IpcCommand::PlaylistAddCurrent {
                    id,
                    path: track.path.clone(),
                });
            }
            if remove_current && let Some(track) = &current_track {
                self.send_ipc(IpcCommand::PlaylistRemoveCurrent {
                    id,
                    path: track.path.clone(),
                });
            }

            if self.playlist_loading {
                ui.note("加载中…");
            } else if self.playlist_entries.is_empty() {
                ui.note("歌单为空");
            } else {
                let playing_path = self.player.track.as_ref().map(|track| track.path.as_str());
                let mut play_request = None;
                let range = ui.list(self.playlist_entries.len(), TRACK_ROW_HEIGHT);
                for position in range {
                    let Some(entry) = self.playlist_entries.row(position) else {
                        continue;
                    };
                    let Some(track) = entry.track() else {
                        ui.row()
                            .key(("playlist-missing", id, position, entry.path()))
                            .w(Length::Grow(1.0))
                            .h(Length::Px(TRACK_ROW_HEIGHT))
                            .pad((8.0, 0.0))
                            .gap(10.0)
                            .align(Align::Start, Align::Center)
                            .open();
                        ui.el()
                            .w(Length::Px(34.0))
                            .text(&format!("{}", position + 1), t.small_font, t.text_faint)
                            .show();
                        ui.el()
                            .w(Length::Grow(1.0))
                            .text(entry.path(), t.small_font, t.text_dim)
                            .clip()
                            .show();
                        ui.note("文件缺失");
                        ui.close();
                        continue;
                    };
                    let meta = self
                        .playlist_meta
                        .get(position)
                        .and_then(|meta| meta.as_ref());
                    let selected = playing_path == Some(entry.path());
                    if track_row(
                        ui,
                        t,
                        ("playlist", id, position, entry.path()),
                        position + 1,
                        TrackLine::from_row(track),
                        meta,
                        selected,
                    ) {
                        play_request = Some((id, position));
                    }
                }
                ui.close();
                if let Some((id, index)) = play_request {
                    self.send_ipc(IpcCommand::PlaylistPlay { id, index });
                }
            }
        } else {
            ui.note("选择一个歌单");
        }
        ui.close();
        ui.close();
    }
}

#[derive(Clone, Copy)]
struct TrackLine<'a> {
    title: &'a str,
    artist: &'a str,
    album: &'a str,
}

impl<'a> TrackLine<'a> {
    fn from_row(track: LibraryRow<'a>) -> Self {
        Self {
            title: track.title(),
            artist: track.artist(),
            album: track.album(),
        }
    }
}

/// One track row shared by the library, queue and playlist panels. Returns
/// whether the row was clicked.
fn track_row(
    ui: &mut Ui,
    t: taut::Theme,
    key: impl std::hash::Hash,
    number: usize,
    track: TrackLine<'_>,
    meta: Option<&RowMeta>,
    selected: bool,
) -> bool {
    let wide = ui.available_size().w >= 760.0;
    let fill = if selected { t.selected } else { Color::NONE };
    let row = ui
        .row()
        .key(key)
        .w(Length::Grow(1.0))
        .h(Length::Px(TRACK_ROW_HEIGHT))
        .pad((8.0, 0.0))
        .gap(10.0)
        .fill(fill)
        .radius(4.0)
        .align(Align::Start, Align::Center)
        .sense()
        .open();

    ui.el()
        .w(Length::Px(34.0))
        .text(&format!("{number}"), t.small_font, t.text_faint)
        .show();
    ui.el()
        .w(Length::Grow(1.0))
        .text(text_or(track.title, "未知标题"), t.font, t.text)
        .clip()
        .show();
    ui.el()
        .w(Length::Px(if wide { 170.0 } else { 120.0 }))
        .text(
            text_or(track.artist, "未知艺术家"),
            t.small_font,
            t.text_dim,
        )
        .clip()
        .show();
    if wide {
        ui.el()
            .w(Length::Px(180.0))
            .text(text_or(track.album, "未知专辑"), t.small_font, t.text_dim)
            .clip()
            .show();
    }
    if let Some(meta) = meta {
        if wide {
            ui.el()
                .w(Length::Px(110.0))
                .text(&meta.quality, t.small_font, t.text_faint)
                .clip()
                .show();
        }
        ui.el()
            .w(Length::Px(48.0))
            .text(&meta.duration, t.small_font, t.text_dim)
            .text_align(Align::End)
            .show();
    }
    let row_name = format!(
        "{} · {}",
        text_or(track.title, ""),
        text_or(track.artist, "")
    );
    ui.close();
    ui.tell(&row, Role::Row, Some(selected), &row_name);

    row.clicked
}

fn build_row_meta(tracks: &LibrarySnapshot) -> Vec<RowMeta> {
    tracks.rows().map(|track| row_meta_for(&track)).collect()
}

fn row_meta_for<T: TrackInfo + ?Sized>(track: &T) -> RowMeta {
    RowMeta {
        quality: quality_label(track),
        duration: format_ms(track.duration_ms()),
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
    use v1vid_core::lyrics::LyricLine;
    use v1vid_core::model::Track;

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
                doc: Some(doc),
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
    fn duration_formatting_handles_minutes_and_hours() {
        assert_eq!(format_ms(0), "00:00");
        assert_eq!(format_ms(125_000), "02:05");
        assert_eq!(format_ms(3_725_000), "62:05");
    }
}
