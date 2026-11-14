use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant, UNIX_EPOCH};

use iced::Animation;
use iced::theme::Palette;
use iced::widget::{
    button, column, container, image, row, scrollable, slider, stack, text, text_input,
};
use iced::{
    Alignment, Background, Border, Color, ContentFit, Element, Length, Point, Size, Subscription,
    Task, Theme,
};
use serde::Deserialize;
use serde_json::json;

use v1vid_core::dac::{BALANCE_MAX, DacStatus};
use v1vid_core::lyrics::LyricDoc;
use v1vid_core::model::{
    CrossfeedMode, DsdMode, LoopMode, PlaybackStatus, PlayerState, ReplayGainMode, Track,
};

use crate::canvas::{Canvas, Placed};
use crate::ipc;
use crate::palette::{self, CoverPalette};
use crate::wall;

pub fn run() -> iced::Result {
    // The window itself is blurred by the compositor behind a translucent
    // theme background, which is what produces the frosted look. On Wayland the
    // blur comes from `org_kde_kwin_blur_manager`, so a compositor that does not
    // implement it simply shows a translucent window instead.
    // Wayland derives the app-id from here; an empty one makes compositor
    // window rules (blur, opacity, floating) impossible to match.
    let platform = iced::window::settings::PlatformSpecific {
        application_id: "v1vid".to_string(),
        ..iced::window::settings::PlatformSpecific::default()
    };

    let window = iced::window::Settings {
        size: iced::Size::new(1100.0, 720.0),
        transparent: true,
        blur: true,
        platform_specific: platform,
        ..iced::window::Settings::default()
    };

    iced::application(App::default, update, view)
        .title("v1vid")
        .theme(|state: &App| state.theme())
        .subscription(subscription)
        .window(window)
        .antialiasing(true)
        .run()
}

fn subscription(state: &App) -> Subscription<Message> {
    let mut subscriptions = vec![
        iced::time::every(Duration::from_millis(500)).map(|_| Message::Tick),
        iced::window::resize_events().map(|(_id, size)| Message::Resized(size.width)),
    ];

    // The drawer slide only needs frame ticks while it is moving, so the
    // window is not redrawn at display rate the rest of the time.
    if state.drawer.is_animating(Instant::now()) {
        subscriptions.push(iced::window::frames().map(|_| Message::DrawerFrame));
    }

    // A drag has to follow window-level events until the button is released,
    // otherwise the divider and the wall stop tracking once the cursor leaves
    // their own bounds.
    if state.wall_dragging {
        subscriptions.push(iced::event::listen_with(
            |event, _status, _window| match event {
                iced::Event::Mouse(iced::mouse::Event::CursorMoved { position }) => Some(
                    Message::WallHover(position.x, position.y, f32::NAN, f32::NAN),
                ),
                iced::Event::Mouse(iced::mouse::Event::ButtonReleased(
                    iced::mouse::Button::Left,
                )) => Some(Message::WallRelease),
                _ => None,
            },
        ));
    }

    Subscription::batch(subscriptions)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum View {
    #[default]
    Player,
    Library,
    Device,
}

/// Which floating bar the pointer is resting on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarSide {
    Top,
    Bottom,
}

#[derive(Debug, Clone, Copy)]
pub enum DacField {
    Filter,
    Output,
    DacClass,
    Hvc,
    Led,
}

impl DacField {
    fn key(self) -> &'static str {
        match self {
            DacField::Filter => "filter",
            DacField::Output => "output",
            DacField::DacClass => "dac_class",
            DacField::Hvc => "hvc",
            DacField::Led => "led",
        }
    }

    fn label(self) -> &'static str {
        match self {
            DacField::Filter => "数字滤波",
            DacField::Output => "输出",
            DacField::DacClass => "DAC class",
            DacField::Hvc => "HVC",
            DacField::Led => "LED",
        }
    }
}

impl Default for App {
    fn default() -> Self {
        Self {
            tracks: Vec::new(),
            selected: None,
            player: PlayerState::default(),
            lyrics: None,
            lyrics_for: None,
            status: String::new(),
            query: String::new(),
            loaded: false,
            seeking: false,
            seek_position: 0.0,
            palette: None,
            palette_for: None,
            frost: None,
            theme: None,
            view: load_view(),
            dac: None,
            balance_drag: None,
            expanded_albums: HashSet::new(),
            window_width: 1100.0,
            lyrics_browse: 0.0,
            lyrics_browse_at: None,
            wall_thumbs: HashMap::new(),
            wall_requested: HashSet::new(),
            wall_tracks_seen: usize::MAX,
            wall_album: None,
            wall_offset: [0.0, 0.0],
            wall_size: [1.0, 1.0],
            wall_hover: None,
            bar_hover: None,
            search_open: false,
            drawer: Animation::new(false).very_quick(),
            drawer_tab: DrawerTab::Queue,
            queue: Vec::new(),
            playlists: Vec::new(),
            open_playlist: None,
            open_playlist_entries: Vec::new(),
            playlist_name: String::new(),
            add_picker_open: false,
            new_list_name: String::new(),
            drawer_new_open: false,
            drawer_new_name: String::new(),
            wall_press: None,
            wall_dragging: false,
            wall_moved: 0.0,
        }
    }
}

pub struct App {
    tracks: Vec<Track>,
    selected: Option<usize>,
    player: PlayerState,
    lyrics: Option<LyricDoc>,
    lyrics_for: Option<String>,
    status: String,
    query: String,
    loaded: bool,
    seeking: bool,
    seek_position: f32,
    palette: Option<CoverPalette>,
    palette_for: Option<(String, u64)>,
    frost: Option<PathBuf>,
    theme: Option<Theme>,
    view: View,
    dac: Option<DacStatus>,
    balance_drag: Option<f32>,
    expanded_albums: HashSet<String>,
    window_width: f32,
    lyrics_browse: f32,
    lyrics_browse_at: Option<Instant>,
    wall_thumbs: HashMap<String, Option<PathBuf>>,
    wall_requested: HashSet<String>,
    wall_tracks_seen: usize,
    wall_album: Option<String>,
    wall_offset: [f32; 2],
    wall_size: [f32; 2],
    wall_hover: Option<[f32; 2]>,
    bar_hover: Option<BarSide>,
    search_open: bool,
    drawer: Animation<bool>,
    drawer_tab: DrawerTab,
    queue: Vec<Track>,
    playlists: Vec<PlaylistSummary>,
    open_playlist: Option<PlaylistSummary>,
    open_playlist_entries: Vec<PlaylistEntry>,
    playlist_name: String,
    add_picker_open: bool,
    new_list_name: String,
    drawer_new_open: bool,
    drawer_new_name: String,
    wall_press: Option<[f32; 2]>,
    wall_dragging: bool,
    wall_moved: f32,
}

/// Which tab of the queue drawer is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawerTab {
    Queue,
    Playlists,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PlaylistSummary {
    pub id: i64,
    pub name: String,
    pub count: usize,
}

#[derive(Debug, Clone, Deserialize)]
struct CreatedPlaylist {
    id: i64,
}

#[derive(Debug, Clone, Deserialize)]
struct PlaylistEntry {
    path: String,
    track: Option<Track>,
}

#[derive(Debug, Clone)]
pub enum Message {
    Tick,
    Refresh,
    Scan,
    SearchChanged(String),
    Search,
    Select(usize),
    PlaySelected,
    TogglePause,
    Stop,
    Next,
    Previous,
    CycleLoop,
    CycleCrossfade,
    CycleDsd,
    CycleEq,
    CycleReplayGain,
    CycleCrossfeed,
    SeekChanged(f32),
    SeekCommit,
    Volume(f32),
    HardwareVolume(f32),
    SelectView(View),
    RefreshDevice,
    DacSet(DacField, u8),
    BalanceChanged(f32),
    BalanceCommit,
    ToggleAlbum(String),
    Resized(f32),
    LyricsWheel(iced::mouse::ScrollDelta),
    OpenAlbum(String),
    CloseAlbum,
    PlayAlbum(String, usize),
    WallHover(f32, f32, f32, f32),
    WallPress,
    WallRelease,
    WallWheel(f32, f32),
    BarsEnter(BarSide),
    BarsExit(BarSide),
    ToggleSearch,
    CloseSearch,
    ToggleDrawer,
    CloseDrawer,
    DrawerFrame,
    DrawerTabSelected(DrawerTab),
    JumpQueue(usize),
    OpenPlaylist(i64),
    ClosePlaylist,
    PlayPlaylist(i64, usize),
    PlaylistNameChanged(String),
    SaveQueueAsPlaylist,
    DeletePlaylist(i64),
    RemovePlaylistItem(i64, String),
    OpenAddPicker,
    CloseAddPicker,
    AddCurrentTo(i64),
    NewListNameChanged(String),
    CreateListAndAddCurrent,
    OpenDrawerNewList,
    DrawerNewNameChanged(String),
    ConfirmDrawerNewList,
    CancelDrawerNewList,
    ClearSearch,
    ThumbReady(String, Option<PathBuf>),
}

fn update(state: &mut App, message: Message) -> Task<Message> {
    match message {
        Message::Tick => {
            if !state.loaded {
                state.loaded = true;
                state.refresh();
                state.poll();
                return iced::window::latest()
                    .and_then(iced::window::size)
                    .map(|size| Message::Resized(size.width));
            }
            if state.view == View::Device && state.dac.is_none() {
                state.refresh_device();
            }
            if state
                .lyrics_browse_at
                .is_some_and(|at| at.elapsed() >= LYRICS_BROWSE_HOLD)
            {
                state.lyrics_browse = 0.0;
                state.lyrics_browse_at = None;
            }
            state.poll();
            if state.drawer.value() {
                state.refresh_queue();
            }
            return if state.view == View::Library {
                state.request_thumbs()
            } else {
                Task::none()
            };
        }
        Message::Refresh => state.refresh(),
        Message::SelectView(view) => {
            state.view = view;
            save_view(view);
            if view == View::Device {
                state.refresh_device();
            }
            if view == View::Library {
                state.wall_tracks_seen = usize::MAX;
                state.bar_hover = None;
                return state.request_thumbs();
            }
        }
        Message::OpenAlbum(key) => {
            state.wall_album = Some(key);
            state.search_open = false;
        }
        Message::CloseAlbum => state.wall_album = None,
        Message::WallHover(x, y, width, height) => state.wall_hover_at(x, y, width, height),
        Message::WallPress => {
            state.wall_dragging = true;
            state.wall_moved = 0.0;
            state.wall_press = state.wall_hover;
        }
        Message::WallRelease => state.wall_released(),
        Message::WallWheel(dx, dy) => {
            state.wall_offset[0] += dx;
            state.wall_offset[1] += dy;
        }
        Message::BarsEnter(side) => state.bar_hover = Some(side),
        Message::ToggleSearch => {
            state.search_open = !state.search_open;
            state.bar_hover = Some(BarSide::Top);
        }
        Message::CloseSearch => state.search_open = false,
        Message::ToggleDrawer => {
            let opening = !state.drawer.value();
            state.drawer.go_mut(opening, Instant::now());
            if opening {
                state.refresh_queue();
                state.refresh_playlists();
            }
        }
        Message::CloseDrawer => {
            state.drawer.go_mut(false, Instant::now());
        }
        // Only exists so the frame subscription makes iced redraw the slide.
        Message::DrawerFrame => {}
        Message::DrawerTabSelected(tab) => {
            state.drawer_tab = tab;
            if tab == DrawerTab::Playlists {
                state.refresh_playlists();
            }
        }
        Message::JumpQueue(index) => state.jump_queue(index),
        Message::OpenPlaylist(id) => state.open_playlist_summary(id),
        Message::ClosePlaylist => state.close_playlist(),
        Message::PlayPlaylist(id, index) => state.play_playlist(id, index),
        Message::PlaylistNameChanged(name) => state.playlist_name = name,
        Message::SaveQueueAsPlaylist => state.save_queue_as_playlist(),
        Message::DeletePlaylist(id) => state.delete_playlist(id),
        Message::RemovePlaylistItem(id, path) => {
            match ipc::request("playlist.remove_item", json!({ "id": id, "path": path })) {
                Ok(_) => {
                    state.open_playlist_summary(id);
                    state.refresh_playlists();
                }
                Err(error) => state.status = format!("remove item: {error}"),
            }
        }
        Message::OpenAddPicker => {
            state.add_picker_open = true;
            state.refresh_playlists();
        }
        Message::CloseAddPicker => state.add_picker_open = false,
        Message::AddCurrentTo(id) => state.add_current_to(id),
        Message::NewListNameChanged(name) => state.new_list_name = name,
        Message::OpenDrawerNewList => {
            state.drawer_new_open = true;
            state.drawer_new_name.clear();
        }
        Message::DrawerNewNameChanged(name) => state.drawer_new_name = name,
        Message::ConfirmDrawerNewList => {
            let name = state.drawer_new_name.trim().to_string();
            if name.is_empty() {
                state.status = "输入歌单名称".into();
            } else {
                match ipc::get::<CreatedPlaylist>("playlist.create", json!({ "name": name })) {
                    Ok(_) => {
                        state.drawer_new_open = false;
                        state.drawer_new_name.clear();
                        state.refresh_playlists();
                    }
                    Err(error) => state.status = format!("create playlist: {error}"),
                }
            }
        }
        Message::CancelDrawerNewList => {
            state.drawer_new_open = false;
            state.drawer_new_name.clear();
        }
        Message::CreateListAndAddCurrent => state.create_list_and_add_current(),
        Message::BarsExit(side) => {
            if state.bar_hover == Some(side) {
                state.bar_hover = None;
            }
        }
        Message::ThumbReady(key, thumb) => {
            state.wall_thumbs.insert(key, thumb);
        }
        Message::PlayAlbum(key, start) => state.play_album(&key, start),
        Message::RefreshDevice => state.refresh_device(),
        Message::DacSet(field, value) => state.set_dac(field, value),
        Message::BalanceChanged(value) => state.balance_drag = Some(value),
        Message::BalanceCommit => state.commit_balance(),
        Message::ToggleAlbum(key) => {
            if !state.expanded_albums.remove(&key) {
                state.expanded_albums.insert(key);
            }
        }
        Message::Resized(width) => state.window_width = width,
        Message::LyricsWheel(delta) => {
            let lines = match delta {
                iced::mouse::ScrollDelta::Lines { y, .. } => y,
                iced::mouse::ScrollDelta::Pixels { y, .. } => y / 40.0,
            };
            state.lyrics_browse -= lines;
            state.lyrics_browse_at = Some(Instant::now());
        }
        Message::Scan => state.scan(),
        Message::SearchChanged(query) => state.query = query,
        Message::Search => {
            // Jump to the wall with the filter applied, but keep the panel open:
            // the point of the jump is to refine the query against the results.
            state.view = View::Library;
            state.wall_album = None;
            save_view(View::Library);
            state.wall_tracks_seen = usize::MAX;
            return state.request_thumbs();
        }
        Message::ClearSearch => state.query.clear(),
        Message::Select(index) => state.select(index),
        Message::PlaySelected => state.play_selected(),
        Message::TogglePause => state.toggle_pause(),
        Message::Next => state.next(),
        Message::Previous => state.previous(),
        Message::CycleLoop => state.cycle_loop(),
        Message::CycleCrossfade => state.cycle_crossfade(),
        Message::CycleDsd => state.cycle_dsd(),
        Message::CycleEq => state.cycle_eq(),
        Message::CycleReplayGain => state.cycle_replaygain(),
        Message::CycleCrossfeed => state.cycle_crossfeed(),
        Message::SeekChanged(position) => {
            state.seeking = true;
            state.seek_position = position;
        }
        Message::SeekCommit => state.commit_seek(),
        Message::Stop => {
            if let Err(error) = ipc::request("player.stop", json!({})) {
                state.status = format!("stop: {error}");
            }
            state.seeking = false;
            state.poll()
        }
        Message::Volume(volume) => {
            if let Err(error) = ipc::request("player.volume", json!({ "volume": volume })) {
                state.status = format!("volume: {error}");
            }
            state.player.volume = volume;
        }
        Message::HardwareVolume(volume) => {
            if let Err(error) = ipc::request("player.hardware_volume", json!({ "volume": volume }))
            {
                state.status = format!("hardware volume: {error}");
            }
            state.player.hardware_volume = Some(volume);
        }
    }

    Task::none()
}

impl App {
    fn refresh(&mut self) {
        match ipc::get::<Vec<Track>>("library.list", json!({})) {
            Ok(tracks) => {
                self.tracks = tracks;
                self.status = format!("{} tracks", self.tracks.len());
                if self.selected.is_none() && !self.tracks.is_empty() {
                    self.selected = Some(0);
                }
            }
            Err(error) => self.status = format!("daemon offline: {error}"),
        }
    }

    fn refresh_device(&mut self) {
        self.balance_drag = None;
        self.dac = Some(match ipc::get::<DacStatus>("dac.status", json!({})) {
            Ok(status) => status,
            Err(error) => DacStatus {
                error: Some(format!("dac.status: {error}")),
                ..DacStatus::default()
            },
        });
    }

    fn set_dac(&mut self, field: DacField, value: u8) {
        if self.player.status != PlaybackStatus::Stopped {
            self.status = "先停止播放再修改 DAC 硬件设置".into();
            return;
        }

        match ipc::get::<DacStatus>("dac.set", json!({ "field": field.key(), "value": value })) {
            Ok(status) => {
                self.dac = Some(status);
                self.status = format!("DAC: {} 已写入并回读", field.label());
            }
            Err(error) => self.status = format!("DAC: {error}"),
        }
    }

    fn commit_balance(&mut self) {
        let Some(value) = self.balance_drag.take() else {
            return;
        };

        if self.player.status != PlaybackStatus::Stopped {
            self.status = "先停止播放再修改 DAC 硬件设置".into();
            return;
        }

        let amount = value.abs().clamp(0.0, BALANCE_MAX as f32).round() as u8;
        let (left, right) = if value < 0.0 {
            (0, amount)
        } else {
            (amount, 0)
        };

        match ipc::get::<DacStatus>("dac.balance", json!({ "left": left, "right": right })) {
            Ok(status) => {
                self.dac = Some(status);
                self.status = "DAC: 平衡已写入并回读".into();
            }
            Err(error) => self.status = format!("DAC: {error}"),
        }
    }

    fn scan(&mut self) {
        match ipc::request("library.scan", json!({})) {
            Ok(report) => {
                self.status = format!("scan: {report}");
                self.refresh();
            }
            Err(error) => self.status = format!("scan failed: {error}"),
        }
    }

    fn select(&mut self, index: usize) {
        self.selected = Some(index);
        self.play_selected();
    }

    fn play_selected(&mut self) {
        let Some(index) = self.selected else {
            self.status = "select a track first".into();
            return;
        };

        if self.tracks.get(index).is_none() {
            return;
        }

        let paths: Vec<&str> = self
            .tracks
            .iter()
            .map(|track| track.path.as_str())
            .collect();

        match ipc::request(
            "player.play_queue",
            json!({ "paths": paths, "index": index }),
        ) {
            Ok(_) => {
                self.seeking = false;
                self.poll()
            }
            Err(error) => self.status = format!("play: {error}"),
        }
    }

    fn next(&mut self) {
        if let Err(error) = ipc::request("player.next", json!({})) {
            self.status = format!("next: {error}");
        }
        self.poll()
    }

    fn previous(&mut self) {
        if let Err(error) = ipc::request("player.previous", json!({})) {
            self.status = format!("previous: {error}");
        }
        self.poll()
    }

    fn cycle_loop(&mut self) {
        let mode = match self.player.loop_mode {
            LoopMode::Off => LoopMode::All,
            LoopMode::All => LoopMode::One,
            LoopMode::One => LoopMode::Off,
        };

        if let Err(error) = ipc::request("player.loop", json!({ "mode": loop_mode_str(mode) })) {
            self.status = format!("loop: {error}");
        }

        self.player.loop_mode = mode;
    }

    fn cycle_crossfade(&mut self) {
        let crossfade_ms = match self.player.crossfade_ms {
            0 => 2000,
            2000 => 5000,
            _ => 0,
        };

        if let Err(error) =
            ipc::request("player.crossfade", json!({ "crossfade_ms": crossfade_ms }))
        {
            self.status = format!("crossfade: {error}");
        }

        self.player.crossfade_ms = crossfade_ms;
    }

    fn cycle_dsd(&mut self) {
        let mode = match self.player.dsd_mode {
            DsdMode::Auto => DsdMode::Native,
            DsdMode::Native => DsdMode::Pcm,
            DsdMode::Pcm => DsdMode::Auto,
        };

        if let Err(error) = ipc::request("player.dsd", json!({ "mode": dsd_mode_str(mode) })) {
            self.status = format!("dsd: {error}");
        }

        self.player.dsd_mode = mode;
    }

    fn cycle_eq(&mut self) {
        let enabled = !self.player.eq_enabled;

        if let Err(error) = ipc::request("player.eq", json!({ "enabled": enabled })) {
            self.status = format!("eq: {error}");
        }

        self.player.eq_enabled = enabled;
    }

    fn cycle_replaygain(&mut self) {
        let mode = match self.player.replaygain_mode {
            ReplayGainMode::Off => ReplayGainMode::Track,
            ReplayGainMode::Track => ReplayGainMode::Album,
            ReplayGainMode::Album => ReplayGainMode::Off,
        };

        if let Err(error) = ipc::request(
            "player.replaygain",
            json!({ "mode": replaygain_mode_str(mode) }),
        ) {
            self.status = format!("replaygain: {error}");
        }

        self.player.replaygain_mode = mode;
    }

    fn cycle_crossfeed(&mut self) {
        let mode = match self.player.crossfeed {
            CrossfeedMode::Off => CrossfeedMode::Weak,
            CrossfeedMode::Weak => CrossfeedMode::Strong,
            CrossfeedMode::Strong => CrossfeedMode::Off,
        };

        if let Err(error) = ipc::request(
            "player.crossfeed",
            json!({ "mode": crossfeed_mode_str(mode) }),
        ) {
            self.status = format!("crossfeed: {error}");
        }

        self.player.crossfeed = mode;
    }

    fn commit_seek(&mut self) {
        if self.player.duration_ms == 0 {
            self.seeking = false;
            return;
        }

        let position_ms = self
            .seek_position
            .clamp(0.0, self.player.duration_ms as f32) as u64;

        if let Err(error) = ipc::request("player.seek", json!({ "position_ms": position_ms })) {
            self.status = format!("seek: {error}");
        }

        self.seeking = false;
        self.poll()
    }

    fn display_position(&self) -> f32 {
        if self.seeking {
            self.seek_position
        } else {
            self.player.position_ms as f32
        }
    }

    fn toggle_pause(&mut self) {
        let method = if self.player.status == PlaybackStatus::Playing {
            "player.pause"
        } else {
            "player.resume"
        };

        if let Err(error) = ipc::request(method, json!({})) {
            self.status = format!("pause: {error}");
        }
        self.poll()
    }

    fn poll(&mut self) {
        match ipc::get::<PlayerState>("player.state", json!({})) {
            Ok(player) => {
                let previous_path = self.player.track.as_ref().map(|track| track.path.clone());
                self.player = player;

                if let Some(track) = self.player.track.as_ref()
                    && let Some(index) = self
                        .tracks
                        .iter()
                        .position(|candidate| candidate.path == track.path)
                {
                    self.selected = Some(index);
                }

                let path = self.player.track.as_ref().map(|track| track.path.clone());

                if path != previous_path {
                    self.seeking = false;
                    self.seek_position = 0.0;
                    self.lyrics_browse = 0.0;
                    self.lyrics_browse_at = None;
                }

                if path != self.lyrics_for {
                    self.lyrics = match path.as_deref() {
                        Some(path) => {
                            ipc::get::<Option<LyricDoc>>("lyrics.get", json!({ "path": path }))
                                .ok()
                                .flatten()
                        }
                        None => None,
                    };
                    self.lyrics_for = path;
                }

                self.ensure_palette();

                self.status = "connected".into();
            }
            Err(error) => {
                self.status = format!("daemon offline: {error}");
            }
        }
    }

    fn request_thumbs(&mut self) -> Task<Message> {
        if self.wall_tracks_seen == self.tracks.len() {
            return Task::none();
        }
        self.wall_tracks_seen = self.tracks.len();

        let mut pending: Vec<(String, Vec<String>)> = Vec::new();

        for group in album_groups(&self.tracks) {
            if self.wall_requested.contains(&group.key) {
                continue;
            }
            self.wall_requested.insert(group.key.clone());

            let mut covers: Vec<String> = Vec::new();
            for index in &group.indices {
                if let Some(cover) = self.tracks.get(*index).and_then(|t| t.cover_path.clone())
                    && !covers.contains(&cover)
                {
                    covers.push(cover);
                }
            }

            if covers.is_empty() {
                self.wall_thumbs.insert(group.key, None);
            } else {
                pending.push((group.key, covers));
            }
        }

        if pending.is_empty() {
            return Task::none();
        }

        Task::run(wall::spawn(pending), |(key, thumb)| {
            Message::ThumbReady(key, thumb)
        })
    }

    /// Keeps only the albums matching the current query.
    ///
    /// Filtering happens here, at the view layer, so the library itself is
    /// never replaced by search results.
    fn filtered_groups(&self, groups: Vec<AlbumGroup>) -> Vec<AlbumGroup> {
        let query = self.query.trim().to_lowercase();
        if query.is_empty() {
            return groups;
        }

        groups
            .into_iter()
            .filter(|group| {
                group.album.to_lowercase().contains(&query)
                    || group.artist.to_lowercase().contains(&query)
                    || group.indices.iter().any(|index| {
                        self.tracks.get(*index).is_some_and(|track| {
                            track.title.to_lowercase().contains(&query)
                                || track.artist.to_lowercase().contains(&query)
                        })
                    })
            })
            .collect()
    }

    fn album_tracks(&self, key: &str) -> Vec<&Track> {
        let mut tracks: Vec<&Track> = album_groups(&self.tracks)
            .into_iter()
            .find(|group| group.key == key)
            .map(|group| {
                group
                    .indices
                    .iter()
                    .filter_map(|index| self.tracks.get(*index))
                    .collect()
            })
            .unwrap_or_default();

        tracks.sort_by_key(|track| (track.disc_no.unwrap_or(0), track.track_no.unwrap_or(0)));
        tracks
    }

    fn refresh_queue(&mut self) {
        match ipc::get::<Vec<Track>>("player.queue", json!({})) {
            Ok(queue) => self.queue = queue,
            Err(error) => self.status = format!("queue: {error}"),
        }
    }

    fn refresh_playlists(&mut self) {
        match ipc::get::<Vec<PlaylistSummary>>("playlist.list", json!({})) {
            Ok(playlists) => self.playlists = playlists,
            Err(error) => self.status = format!("playlists: {error}"),
        }
    }

    fn jump_queue(&mut self, index: usize) {
        match ipc::request("player.jump", json!({ "index": index })) {
            Ok(_) => {
                self.seeking = false;
                self.poll();
                self.refresh_queue();
            }
            Err(error) => self.status = format!("jump: {error}"),
        }
    }

    fn open_playlist_summary(&mut self, id: i64) {
        self.open_playlist = self.playlists.iter().find(|list| list.id == id).cloned();
        match ipc::get::<Vec<PlaylistEntry>>("playlist.get", json!({ "id": id })) {
            Ok(entries) => self.open_playlist_entries = entries,
            Err(error) => {
                self.open_playlist_entries.clear();
                self.status = format!("playlist: {error}");
            }
        }
    }

    fn add_current_to(&mut self, id: i64) {
        let Some(path) = self.player.track.as_ref().map(|track| track.path.clone()) else {
            self.status = "没有正在播放的歌曲".into();
            return;
        };

        match ipc::request("playlist.add_item", json!({ "id": id, "path": path })) {
            Ok(_) => {
                self.add_picker_open = false;
                self.refresh_playlists();
            }
            Err(error) => self.status = format!("add to playlist: {error}"),
        }
    }

    fn create_list_and_add_current(&mut self) {
        let name = self.new_list_name.trim().to_string();
        if name.is_empty() {
            self.status = "输入歌单名称".into();
            return;
        }

        match ipc::get::<CreatedPlaylist>("playlist.create", json!({ "name": name })) {
            Ok(CreatedPlaylist { id }) => {
                self.new_list_name.clear();
                self.add_current_to(id);
            }
            Err(error) => self.status = format!("create playlist: {error}"),
        }
    }

    fn close_playlist(&mut self) {
        self.open_playlist = None;
        self.open_playlist_entries.clear();
    }

    fn play_playlist(&mut self, id: i64, index: usize) {
        match ipc::request("playlist.play", json!({ "id": id, "index": index })) {
            Ok(_) => {
                self.seeking = false;
                self.poll();
                self.refresh_queue();
            }
            Err(error) => self.status = format!("playlist: {error}"),
        }
    }

    fn save_queue_as_playlist(&mut self) {
        let name = self.playlist_name.trim().to_string();
        if name.is_empty() {
            self.status = "输入歌单名称".into();
            return;
        }

        match ipc::request("playlist.save_queue", json!({ "name": name })) {
            Ok(_) => {
                self.playlist_name.clear();
                self.refresh_playlists();
            }
            Err(error) => self.status = format!("save playlist: {error}"),
        }
    }

    fn delete_playlist(&mut self, id: i64) {
        match ipc::request("playlist.delete", json!({ "id": id })) {
            Ok(_) => {
                if self
                    .open_playlist
                    .as_ref()
                    .is_some_and(|list| list.id == id)
                {
                    self.close_playlist();
                }
                self.refresh_playlists();
            }
            Err(error) => self.status = format!("delete playlist: {error}"),
        }
    }

    fn play_album(&mut self, key: &str, start: usize) {
        let paths: Vec<String> = self
            .album_tracks(key)
            .iter()
            .map(|track| track.path.clone())
            .collect();

        if paths.is_empty() {
            return;
        }

        match ipc::request(
            "player.play_queue",
            json!({ "paths": paths, "index": start.min(paths.len() - 1) }),
        ) {
            Ok(_) => {
                self.seeking = false;
                self.poll();
            }
            Err(error) => self.status = format!("play: {error}"),
        }
    }

    fn playing_album(&self) -> Option<String> {
        let track = self.player.track.as_ref()?;

        Some(if track.album.trim().is_empty() {
            "未知专辑".to_string()
        } else {
            track.album.clone()
        })
    }

    fn theme(&self) -> Theme {
        self.theme.clone().unwrap_or(Theme::Dark)
    }

    fn ensure_palette(&mut self) {
        let cover = self
            .player
            .track
            .as_ref()
            .and_then(|track| track.cover_path.clone());

        let modified = cover
            .as_deref()
            .and_then(|path| std::fs::metadata(path).ok())
            .and_then(|metadata| metadata.modified().ok())
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_nanos() as u64)
            .unwrap_or(0);

        let key = cover.clone().map(|path| (path, modified));

        if key == self.palette_for {
            return;
        }

        self.palette = Some(
            cover
                .as_deref()
                .and_then(palette::extract)
                .unwrap_or_else(palette::fallback),
        );
        self.palette_for = key;

        // The softened cover is generated once per cover and cached, exactly
        // like the palette, so it never costs a decode while drawing.
        self.frost = cover.as_deref().and_then(crate::frost::backdrop);

        // Always a custom theme: `Theme::Dark` would paint the window in iced's
        // neutral grey and make the app look unrelated to the cover tint.
        self.theme = self.palette.map(|cover| {
            let mut theme = Palette::DARK;
            theme.background = cover.background;
            theme.text = cover.text;
            theme.primary = cover.accent;
            Theme::custom("v1vid", theme)
        });
    }

    /// The active palette, falling back to the app's own deep tint so surfaces
    /// never disagree with the window background.
    fn palette(&self) -> CoverPalette {
        self.palette.unwrap_or_else(palette::fallback)
    }

    /// The softened current cover, stretched over the window.
    ///
    /// Returns `None` while nothing plays, in which case the page keeps the
    /// plain tinted background.
    fn frost_layer(&self) -> Option<Element<'_, Message>> {
        let path = self.frost.clone()?;

        // The artwork has to read as texture, not as a picture: a cover that is
        // too present makes the lyric text unreadable, so it sits under a scrim
        // of the theme background.
        Some(
            stack([
                iced::widget::image(iced::widget::image::Handle::from_path(path))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .content_fit(iced::ContentFit::Cover)
                    .opacity(0.5_f32)
                    .into(),
                container("")
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .style(move |_| container::Style {
                        background: Some(Background::Color(Color {
                            a: 0.55,
                            ..self.background()
                        })),
                        ..container::Style::default()
                    })
                    .into(),
            ])
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
        )
    }

    fn accent(&self) -> Color {
        self.palette().accent
    }

    fn background(&self) -> Color {
        self.palette().background
    }

    fn muted(&self) -> Color {
        self.palette().muted
    }

    fn text_color(&self) -> Color {
        self.palette().text
    }

    fn now_playing(&self) -> Element<'_, Message> {
        let (title, artist, album) = match &self.player.track {
            Some(track) => (
                track.title.clone(),
                track.artist.clone(),
                track.album.clone(),
            ),
            None => ("未播放".to_string(), String::new(), String::new()),
        };

        let position_ms = self.display_position() as i64;
        let accent = self.accent();
        let muted = self.muted();
        let text_color = self.text_color();

        let active = self
            .lyrics
            .as_ref()
            .and_then(|doc| doc.line_at(position_ms))
            .map(|(index, _)| index);

        let cover = self
            .player
            .track
            .as_ref()
            .and_then(|track| track.cover_path.as_ref())
            .map(|path| {
                image(image::Handle::from_path(path.clone()))
                    .width(Length::Fixed(150.0))
                    .height(Length::Fixed(150.0))
                    .content_fit(ContentFit::Cover)
            });

        let mut header = column![
            text(title)
                .size(22)
                .color(accent)
                .align_x(Alignment::Center),
            text(format!("{artist}  ·  {album}"))
                .size(13)
                .color(muted)
                .align_x(Alignment::Center),
        ]
        .spacing(6)
        .width(Length::Fill)
        .align_x(Alignment::Center);

        let add_button = button(text("＋ 加入歌单").size(13))
            .on_press(Message::OpenAddPicker)
            .padding(6);
        header = column![header, add_button]
            .spacing(8)
            .width(Length::Fill)
            .align_x(Alignment::Center);

        if let Some(cover) = cover {
            header = column![
                container(cover).width(Length::Fill).center_x(Length::Fill),
                header,
            ]
            .spacing(14)
            .width(Length::Fill);
        }

        let lyrics_panel: Element<'_, Message> = match (&self.lyrics, active) {
            (Some(doc), Some(active)) if !doc.lines.is_empty() => {
                let last = doc.lines.len() - 1;
                let focus = (active as f32 + self.lyrics_browse)
                    .round()
                    .clamp(0.0, last as f32) as usize;

                let row = |index: usize| -> Element<'_, Message> {
                    let line = &doc.lines[index];
                    let distance = index.abs_diff(focus);
                    let size = lyric_font_size(index, Some(focus));

                    let color = if index == active && focus != active {
                        accent
                    } else if distance == 0 {
                        text_color
                    } else if distance <= 2 {
                        Color {
                            a: 0.62,
                            ..text_color
                        }
                    } else if distance <= 5 {
                        Color {
                            a: 0.38,
                            ..text_color
                        }
                    } else {
                        Color {
                            a: 0.2,
                            ..text_color
                        }
                    };

                    let label = if line.text.trim().is_empty() {
                        "· · ·".to_string()
                    } else {
                        line.text.clone()
                    };

                    container(
                        text(label)
                            .size(size)
                            .color(color)
                            .width(Length::Fill)
                            .align_x(Alignment::Center),
                    )
                    .width(Length::Fill)
                    .padding([LYRIC_ROW_PADDING, 0.0])
                    .into()
                };

                let above: Vec<Element<'_, Message>> = (focus.saturating_sub(LYRIC_VISIBLE_ROWS)
                    ..focus)
                    .map(row)
                    .collect();
                let below: Vec<Element<'_, Message>> = (focus + 1
                    ..doc.lines.len().min(focus + 1 + LYRIC_VISIBLE_ROWS))
                    .map(row)
                    .collect();

                // The active line is pinned in the middle by giving both halves
                // an equal share of the panel: the upper half aligns its content
                // to the bottom and clips the overflow, the lower half to the top.
                // Nothing is measured, so wrapping and window resizes cannot
                // shift the active line away from the center.
                iced::widget::mouse_area(
                    column![
                        container(column(above).width(Length::Fill))
                            .width(Length::Fill)
                            .height(Length::FillPortion(1))
                            .align_y(Alignment::End)
                            .clip(true),
                        row(focus),
                        container(column(below).width(Length::Fill))
                            .width(Length::Fill)
                            .height(Length::FillPortion(1))
                            .align_y(Alignment::Start)
                            .clip(true),
                    ]
                    .width(Length::Fill)
                    .height(Length::Fill),
                )
                .on_scroll(Message::LyricsWheel)
                .into()
            }
            _ => container(text("暂无歌词").size(14).color(muted))
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill)
                .into(),
        };

        container(
            column![header, lyrics_panel]
                .spacing(18)
                .width(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .padding([24, 32])
        .into()
    }

    fn library_page(&self) -> Element<'_, Message> {
        match &self.wall_album {
            Some(key) => self.album_page(key),
            None => self.wall_page(),
        }
    }

    fn wall_page(&self) -> Element<'_, Message> {
        // `responsive` hands over the exact space the wall gets after padding,
        // so the pan offset and the wrapped tiles agree on one canvas size.
        iced::widget::responsive(move |size| self.wall_canvas(size.width, size.height)).into()
    }

    fn wall_canvas(&self, width: f32, height: f32) -> Element<'_, Message> {
        let accent = self.accent();
        let muted = self.muted();
        let playing = self.playing_album();

        let groups = wall_groups(&self.tracks);
        let groups = self.filtered_groups(groups);
        let counts: Vec<(String, usize)> = groups
            .iter()
            .map(|group| (group.key.clone(), group.indices.len()))
            .collect();
        let (placements, total) = wall::pack(&counts, width);

        // Each axis repeats with a period, so panning never reaches an edge.
        // Vertical wrapping only makes sense once the library is taller than
        // the pane; otherwise a second copy would just show duplicates.
        let period_x = width.max(1.0);
        let period_y = total + WALL_GAP;
        let wraps_y = period_y > height;

        let origin_x = wrap(self.wall_offset[0], period_x);
        let origin_y = if wraps_y {
            wrap(self.wall_offset[1], period_y)
        } else {
            0.0
        };

        // Copies on both sides of the visible area are required: with the origin
        // wrapped into the period, half the pane is filled by the copy before it.
        let copies: [i32; 3] = if wraps_y { [-1, 0, 1] } else { [0, 0, 0] };

        let mut tiles: Vec<Placed<'_, Message>> = Vec::new();

        for copy_y in copies {
            for copy_x in -1_i32..=1 {
                for (group, placement) in groups.iter().zip(&placements) {
                    let x = placement.x + origin_x + copy_x as f32 * period_x;
                    let y = placement.y + origin_y + copy_y as f32 * period_y;

                    if x > width
                        || y > height
                        || x + placement.width < 0.0
                        || y + placement.height < 0.0
                    {
                        continue;
                    }

                    let is_playing = playing.as_deref() == Some(group.key.as_str());
                    let thumb = self.wall_thumbs.get(&group.key).and_then(|t| t.clone());
                    let tile = self.tile(group, placement, thumb, is_playing, accent, muted);

                    tiles.push(Placed {
                        element: tile,
                        position: Point::new(x, y),
                        size: Size::new(placement.width, placement.height),
                    });
                }
            }
        }

        let hint = if self.wall_dragging {
            "松开以停止拖动"
        } else {
            "拖动可无限环绕，滚轮也可移动"
        };

        let overlay = container(container(text(hint).size(11).color(muted)).padding([3, 8]))
            .width(Length::Fixed(width))
            .height(Length::Fixed(height))
            .align_y(Alignment::End)
            .align_x(Alignment::End)
            .padding(6);

        let canvas = stack([
            Canvas::new(
                tiles,
                Length::Fixed(width),
                Length::Fixed(height),
                Size::new(width, height),
            )
            .into(),
            overlay.into(),
        ])
        .width(Length::Fixed(width))
        .height(Length::Fixed(height));

        iced::widget::mouse_area(canvas)
            .on_press(Message::WallPress)
            .on_release(Message::WallRelease)
            .on_move(move |point| Message::WallHover(point.x, point.y, width, height))
            .on_scroll(|delta| {
                let (x, y) = match delta {
                    iced::mouse::ScrollDelta::Lines { x, y } => (x * 40.0, y * 40.0),
                    iced::mouse::ScrollDelta::Pixels { x, y } => (x, y),
                };
                Message::WallWheel(-x, -y)
            })
            .interaction(if self.wall_dragging {
                iced::mouse::Interaction::Grabbing
            } else {
                iced::mouse::Interaction::Grab
            })
            .into()
    }

    fn wall_hover_at(&mut self, x: f32, y: f32, width: f32, height: f32) {
        if self.wall_dragging {
            let [previous_x, previous_y] = self.wall_hover.unwrap_or([x, y]);
            let delta = [x - previous_x, y - previous_y];

            self.wall_offset[0] += delta[0];
            self.wall_offset[1] += delta[1];
            self.wall_moved += delta[0].abs() + delta[1].abs();
        }

        self.wall_hover = Some([x, y]);

        if width.is_finite() && height.is_finite() {
            self.wall_size = [width, height];
        }
    }

    fn wall_released(&mut self) {
        let was_drag = self.wall_moved > WALL_DRAG_THRESHOLD;
        self.wall_dragging = false;
        self.wall_moved = 0.0;

        if was_drag {
            return;
        }

        if let Some([x, y]) = self.wall_hover
            && let Some(key) = self.wall_tile_at(x, y)
        {
            self.wall_album = Some(key);
        }
    }

    /// Finds the album under a canvas position, using the same wrapped layout
    /// the tiles were built from.
    fn wall_tile_at(&self, x: f32, y: f32) -> Option<String> {
        let (width, height) = (self.wall_size[0], self.wall_size[1]);
        let groups = self.filtered_groups(wall_groups(&self.tracks));
        let counts: Vec<(String, usize)> = groups
            .iter()
            .map(|group| (group.key.clone(), group.indices.len()))
            .collect();
        let (placements, total) = wall::pack(&counts, width);

        let period_x = width.max(1.0);
        let period_y = total + WALL_GAP;
        let wraps_y = period_y > height;

        let origin_x = wrap(self.wall_offset[0], period_x);
        let origin_y = if wraps_y {
            wrap(self.wall_offset[1], period_y)
        } else {
            0.0
        };

        let copies_y: &[i32] = if wraps_y { &[-1, 0, 1] } else { &[0] };

        for &copy_y in copies_y {
            for copy_x in -1_i32..=1 {
                let found = groups.iter().zip(&placements).find(|(_, placement)| {
                    let left = placement.x + origin_x + copy_x as f32 * period_x;
                    let top = placement.y + origin_y + copy_y as f32 * period_y;

                    x >= left
                        && x <= left + placement.width
                        && y >= top
                        && y <= top + placement.height
                });

                if let Some((group, _)) = found {
                    return Some(group.key.clone());
                }
            }
        }

        None
    }

    fn tile(
        &self,
        group: &AlbumGroup,
        placement: &wall::Placement,
        thumb: Option<PathBuf>,
        is_playing: bool,
        accent: Color,
        muted: Color,
    ) -> Element<'_, Message> {
        let size = Size::new(placement.width, placement.height);
        let tall = placement.height >= placement.width * 1.2 || placement.width > 420.0;
        let title_size = if placement.width >= 360.0 {
            22
        } else if tall {
            19
        } else {
            16
        };

        let backdrop: Element<'_, Message> = match thumb {
            Some(path) => image(image::Handle::from_path(path))
                .width(Length::Fixed(size.width))
                .height(Length::Fixed(size.height))
                .content_fit(ContentFit::Cover)
                .into(),
            None => container(
                text(
                    group
                        .album
                        .chars()
                        .next()
                        .map(String::from)
                        .unwrap_or_default(),
                )
                .size(48)
                .color(Color { a: 0.5, ..accent }),
            )
            .width(Length::Fixed(size.width))
            .height(Length::Fixed(size.height))
            .center_x(Length::Fixed(size.width))
            .center_y(Length::Fixed(size.height))
            .style(move |_| container::Style {
                background: Some(Background::Color(Color { a: 0.18, ..accent })),
                ..container::Style::default()
            })
            .into(),
        };

        let scrim = container("")
            .width(Length::Fixed(size.width))
            .height(Length::Fixed(size.height))
            .style(move |_| container::Style {
                background: Some(Background::Gradient(
                    iced::gradient::Linear::new(std::f32::consts::PI)
                        .add_stop(0.0, Color::TRANSPARENT)
                        .add_stop(0.45, Color::TRANSPARENT)
                        .add_stop(1.0, Color::from_rgba(0.0, 0.0, 0.0, 0.78))
                        .into(),
                )),
                border: Border {
                    color: if is_playing {
                        accent
                    } else {
                        Color::TRANSPARENT
                    },
                    width: if is_playing { 3.0 } else { 0.0 },
                    ..Border::default()
                },
                ..container::Style::default()
            });

        let artist_line = if group.artist.is_empty() {
            String::new()
        } else {
            group.artist.clone()
        };

        let caption = container(
            column![
                text(group.album.clone())
                    .size(title_size)
                    .color(Color::WHITE),
                text(artist_line)
                    .size(12)
                    .color(Color::from_rgba(1.0, 1.0, 1.0, 0.7)),
            ]
            .spacing(2),
        )
        .padding(10)
        .width(Length::Fixed(size.width))
        .height(Length::Fixed(size.height))
        .align_y(Alignment::End);

        let badge = container(
            text(format!("{}", group.indices.len()))
                .size(12)
                .color(Color::WHITE),
        )
        .padding([2, 7])
        .style(move |_| container::Style {
            background: Some(Background::Color(if is_playing {
                accent
            } else {
                Color::from_rgba(0.0, 0.0, 0.0, 0.55)
            })),
            border: Border {
                radius: 10.0.into(),
                ..Border::default()
            },
            ..container::Style::default()
        });

        let badge_layer = container(badge)
            .padding(8)
            .width(Length::Fixed(size.width))
            .height(Length::Fixed(size.height));

        let _ = muted;

        iced::widget::mouse_area(stack![backdrop, scrim, caption, badge_layer])
            .on_press(Message::OpenAlbum(group.key.clone()))
            .on_double_click(Message::PlayAlbum(group.key.clone(), 0))
            .interaction(iced::mouse::Interaction::Pointer)
            .into()
    }

    fn album_page(&self, key: &str) -> Element<'_, Message> {
        let accent = self.accent();
        let muted = self.muted();
        let text_color = self.text_color();
        let tracks = self.album_tracks(key);

        let cover = tracks
            .iter()
            .find_map(|track| track.cover_path.clone())
            .map(|path| {
                image(image::Handle::from_path(path))
                    .width(Length::Fixed(260.0))
                    .height(Length::Fixed(260.0))
                    .content_fit(ContentFit::Cover)
            });

        let artist = tracks
            .first()
            .map(|track| track_artist(track))
            .unwrap_or_default();
        let total_ms: u64 = tracks.iter().map(|track| track.duration_ms).sum();
        let playing_path = self.player.track.as_ref().map(|track| track.path.as_str());

        let mut head = column![
            text(key.to_string()).size(26).color(accent),
            text(format!(
                "{artist}  ·  {} 首  ·  {}",
                tracks.len(),
                format_ms(total_ms)
            ))
            .size(13)
            .color(muted),
            button(text("播放全部").size(14))
                .on_press(Message::PlayAlbum(key.to_string(), 0))
                .padding([6, 14]),
        ]
        .spacing(10);

        if let Some(cover) = cover {
            head = column![cover, head].spacing(14);
        }

        let mut rows: Vec<Element<'_, Message>> = Vec::new();
        for (position, track) in tracks.iter().enumerate() {
            let is_playing = playing_path == Some(track.path.as_str());
            let color = if is_playing { accent } else { text_color };

            rows.push(
                button(
                    row![
                        text(format!("{:>2}", position + 1))
                            .size(13)
                            .color(muted)
                            .width(Length::Fixed(28.0)),
                        text(track.title.clone())
                            .size(15)
                            .color(color)
                            .width(Length::Fill)
                            .wrapping(iced::widget::text::Wrapping::None),
                        text(format_ms(track.duration_ms)).size(13).color(muted),
                    ]
                    .spacing(10)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::PlayAlbum(key.to_string(), position))
                .width(Length::Fill)
                .clip(true)
                .style(move |_theme, status| button::Style {
                    background: matches!(status, button::Status::Hovered)
                        .then(|| Color { a: 0.12, ..accent }.into()),
                    text_color: color,
                    border: Border {
                        radius: 6.0.into(),
                        ..Border::default()
                    },
                    ..button::Style::default()
                })
                .into(),
            );
        }

        let back = button(text("← 返回曲库").size(14))
            .on_press(Message::CloseAlbum)
            .padding([6, 12]);

        row![
            container(column![back, head].spacing(16))
                .width(Length::Fixed(300.0))
                .padding(8),
            scrollable(column(rows).spacing(2).padding([0, 12]))
                .width(Length::Fill)
                .height(Length::Fill),
        ]
        .spacing(16)
        .into()
    }

    fn device_page(&self) -> Element<'_, Message> {
        let accent = self.accent();
        let muted = self.muted();
        let mut rows: Vec<Element<'_, Message>> = vec![
            row![
                text("小尾巴 / DAC").size(24).color(accent),
                text("状态 / 设置").size(12).color(muted),
                button("刷新").on_press(Message::RefreshDevice),
            ]
            .spacing(12)
            .align_y(Alignment::Center)
            .into(),
        ];

        let Some(status) = self.dac.as_ref() else {
            rows.push(text("正在读取设备信息…").size(14).color(muted).into());
            return scrollable(column(rows).spacing(10))
                .height(Length::Fill)
                .into();
        };

        if !status.detected {
            rows.push(
                text("未检测到支持的 LETECIEL USB DAC（2fc6:f13a/f13b）")
                    .size(14)
                    .color(muted)
                    .into(),
            );
            if let Some(error) = &status.error {
                rows.push(
                    text(error)
                        .size(12)
                        .color(Color::from_rgb(0.95, 0.55, 0.45))
                        .into(),
                );
            }
            return scrollable(column(rows).spacing(10))
                .height(Length::Fill)
                .into();
        }

        if let Some(error) = &status.error {
            rows.push(
                text(format!("厂商状态不可读：{error}"))
                    .size(12)
                    .color(Color::from_rgb(0.95, 0.55, 0.45))
                    .into(),
            );
            if !status.permission {
                rows.push(
                    text("需要 udev 权限才能读取固件、滤波器、输出、DAC class 等厂商状态。")
                        .size(12)
                        .color(muted)
                        .into(),
                );
            }
        }

        let or_dash = |value: &Option<String>| value.clone().unwrap_or_else(|| "—".to_string());
        let usb_id = match (status.vendor_id, status.product_id) {
            (Some(vendor), Some(product)) => format!("{vendor:04x}:{product:04x}"),
            _ => "—".to_string(),
        };

        rows.push(info_row("USB ID", usb_id, muted));
        rows.push(info_row("厂商", or_dash(&status.manufacturer), muted));
        rows.push(info_row("产品", or_dash(&status.product), muted));
        rows.push(info_row("序列号", or_dash(&status.serial), muted));
        rows.push(info_row("设备版本", or_dash(&status.usb_version), muted));
        rows.push(info_row("固件", or_dash(&status.firmware), muted));
        rows.push(info_row("采样率原值", or_dash(&status.sample_rate), muted));
        rows.push(info_row("数字滤波", or_dash(&status.filter), muted));
        rows.push(info_row("输出", or_dash(&status.output), muted));
        rows.push(info_row("DAC class", or_dash(&status.dac_class), muted));
        rows.push(info_row("HVC", or_dash(&status.hvc), muted));
        rows.push(info_row("LED", or_dash(&status.led), muted));
        rows.push(info_row("厂商音量", or_dash(&status.volume), muted));
        rows.push(info_row("平衡", or_dash(&status.balance), muted));
        rows.push(info_row(
            "USB 权限",
            if status.permission {
                "已允许"
            } else {
                "受限"
            }
            .to_string(),
            muted,
        ));

        if status.permission {
            let editable = self.player.status == PlaybackStatus::Stopped;

            rows.push(text("硬件设置").size(16).color(accent).into());
            rows.push(
                text(if editable {
                    "写入后立即改变 DAC 硬件状态并回读。"
                } else {
                    "停止播放后才能修改；当前播放中，设置已锁定。"
                })
                .size(11)
                .color(muted)
                .into(),
            );

            rows.push(choice_row(
                "数字滤波",
                status.filter_code,
                &[
                    ("Fast/LL", 0),
                    ("Fast/PC", 1),
                    ("Slow/LL", 2),
                    ("Slow/PC", 3),
                    ("NOS", 4),
                ],
                DacField::Filter,
                editable,
                accent,
                muted,
            ));
            rows.push(choice_row(
                "输出",
                status.output_code,
                &[("Low", 0), ("High", 1)],
                DacField::Output,
                editable,
                accent,
                muted,
            ));
            rows.push(choice_row(
                "DAC class",
                status.dac_class_code,
                &[("AB", 0), ("H", 1)],
                DacField::DacClass,
                editable,
                accent,
                muted,
            ));
            rows.push(choice_row(
                "HVC",
                status.hvc_code,
                &[("开", 1), ("关", 0)],
                DacField::Hvc,
                editable,
                accent,
                muted,
            ));
            rows.push(choice_row(
                "LED",
                status.led_code,
                &[("开", 0), ("关", 1), ("关·记忆", 2)],
                DacField::Led,
                editable,
                accent,
                muted,
            ));

            let balance = self.balance_drag.unwrap_or_else(|| balance_offset(status));
            let balance_text = format!(
                "{:+}  (L{} R{})",
                balance.round() as i32,
                status.balance_left.unwrap_or(0),
                status.balance_right.unwrap_or(0)
            );

            if editable {
                rows.push(
                    row![
                        text("左右平衡")
                            .size(13)
                            .width(Length::Fixed(150.0))
                            .color(muted),
                        text("L").size(12).color(muted),
                        slider(
                            -(BALANCE_MAX as f32)..=(BALANCE_MAX as f32),
                            balance,
                            Message::BalanceChanged,
                        )
                        .on_release(Message::BalanceCommit)
                        .step(1.0_f32)
                        .width(220),
                        text("R").size(12).color(muted),
                        text(balance_text).size(12).color(muted),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center)
                    .into(),
                );
            } else {
                rows.push(
                    row![
                        text("左右平衡")
                            .size(13)
                            .width(Length::Fixed(150.0))
                            .color(muted),
                        text("停止播放后可调").size(12).color(muted),
                        text(balance_text).size(12).color(muted),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center)
                    .into(),
                );
            }
        }

        scrollable(column(rows).spacing(10))
            .height(Length::Fill)
            .into()
    }
}

fn choice_row(
    label: &'static str,
    current: Option<u8>,
    options: &'static [(&'static str, u8)],
    field: DacField,
    enabled: bool,
    accent: Color,
    muted: Color,
) -> Element<'static, Message> {
    let choices: Vec<Element<'static, Message>> = options
        .iter()
        .map(|(name, value)| {
            let selected = current == Some(*value);
            let mut control =
                button(text(*name).size(12))
                    .padding(6)
                    .style(move |_theme, _status| button::Style {
                        background: selected.then(|| accent.into()),
                        text_color: if selected { Color::WHITE } else { muted },
                        border: Border {
                            radius: 5.0.into(),
                            ..Border::default()
                        },
                        ..button::Style::default()
                    });

            if enabled {
                control = control.on_press(Message::DacSet(field, *value));
            }

            control.into()
        })
        .collect();

    row![
        text(label)
            .size(13)
            .width(Length::Fixed(150.0))
            .color(muted),
        row(choices).spacing(4),
    ]
    .spacing(12)
    .align_y(Alignment::Center)
    .into()
}

struct AlbumGroup {
    key: String,
    album: String,
    artist: String,
    indices: Vec<usize>,
}

fn album_groups(tracks: &[Track]) -> Vec<AlbumGroup> {
    let mut groups: Vec<AlbumGroup> = Vec::new();
    let mut positions: std::collections::HashMap<String, usize> = std::collections::HashMap::new();

    for (index, track) in tracks.iter().enumerate() {
        let album = if track.album.trim().is_empty() {
            "未知专辑".to_string()
        } else {
            track.album.clone()
        };

        let key = album.clone();

        if let Some(position) = positions.get(&key) {
            groups[*position].indices.push(index);
            continue;
        }

        positions.insert(key.clone(), groups.len());
        groups.push(AlbumGroup {
            key,
            album,
            artist: String::new(),
            indices: vec![index],
        });
    }

    for group in &mut groups {
        let mut artists: Vec<String> = group
            .indices
            .iter()
            .filter_map(|index| tracks.get(*index))
            .map(track_artist)
            .filter(|artist| !artist.trim().is_empty())
            .collect();

        artists.sort();
        artists.dedup();

        group.artist = match artists.len() {
            0 => String::new(),
            1 => artists.remove(0),
            _ => "群星".to_string(),
        };
    }

    // 保留“未知专辑”在末尾，其余按专辑名排序
    groups.sort_by(|left, right| {
        let left_unknown = left.album == "未知专辑";
        let right_unknown = right.album == "未知专辑";
        left_unknown
            .cmp(&right_unknown)
            .then_with(|| left.album.to_lowercase().cmp(&right.album.to_lowercase()))
    });

    groups
}

fn track_artist(track: &Track) -> String {
    track
        .album_artist
        .clone()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| track.artist.clone())
}

/// Vertical padding added above and below each lyric row.
const LYRIC_ROW_PADDING: f32 = 6.0;
/// How many lines stay visible on each side of the active line.
const LYRIC_VISIBLE_ROWS: usize = 6;
/// How long a wheel-browsed lyric position is held before following playback.
const LYRICS_BROWSE_HOLD: Duration = Duration::from_secs(3);
/// Spacing between wall tiles; the wall is meant to read as one solid mosaic.
const WALL_GAP: f32 = 0.0;
/// Movement in pixels below which a release still counts as a click.
const WALL_DRAG_THRESHOLD: f32 = 6.0;

/// Wraps a pan offset into `0..period`.
fn wrap(value: f32, period: f32) -> f32 {
    let wrapped = value % period;
    if wrapped < 0.0 {
        wrapped + period
    } else {
        wrapped
    }
}

/// Albums in wall order: biggest first so large tiles anchor the top.
fn wall_groups(tracks: &[Track]) -> Vec<AlbumGroup> {
    let mut groups = album_groups(tracks);
    groups.sort_by(|left, right| {
        right
            .indices
            .len()
            .cmp(&left.indices.len())
            .then_with(|| left.album.to_lowercase().cmp(&right.album.to_lowercase()))
    });
    groups
}

fn read_prefs() -> serde_json::Value {
    std::fs::read_to_string(v1vid_core::paths::ui_path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| json!({}))
}

fn write_prefs(prefs: &serde_json::Value) {
    let _ = std::fs::write(v1vid_core::paths::ui_path(), prefs.to_string());
}

fn load_view() -> View {
    match read_prefs().get("view").and_then(|value| value.as_str()) {
        Some("library") => View::Library,
        Some("device") => View::Device,
        _ => View::Player,
    }
}

fn save_view(view: View) {
    let mut prefs = read_prefs();
    prefs["view"] = json!(match view {
        View::Player => "player",
        View::Library => "library",
        View::Device => "device",
    });
    write_prefs(&prefs);
}

fn lyric_font_size(index: usize, active: Option<usize>) -> f32 {
    let Some(active) = active else {
        return 19.0;
    };

    match index.abs_diff(active) {
        0 => 30.0,
        1..=2 => 19.0,
        3..=5 => 17.0,
        _ => 15.0,
    }
}

fn balance_offset(status: &DacStatus) -> f32 {
    let left = status.balance_left.unwrap_or(0) as f32;
    let right = status.balance_right.unwrap_or(0) as f32;
    (left - right).clamp(-(BALANCE_MAX as f32), BALANCE_MAX as f32)
}

fn info_row(label: &str, value: String, muted: Color) -> Element<'_, Message> {
    row![
        text(label)
            .size(13)
            .width(Length::Fixed(150.0))
            .color(muted),
        text(value).size(14),
    ]
    .spacing(12)
    .align_y(Alignment::Center)
    .into()
}

fn tab<'a>(
    label: &'a str,
    target: View,
    current: View,
    accent: Color,
    muted: Color,
) -> Element<'a, Message> {
    let selected = target == current;

    button(text(label).size(15))
        .on_press(Message::SelectView(target))
        .padding(8)
        .width(Length::Fixed(88.0))
        .style(move |_theme, _status| button::Style {
            background: selected.then(|| accent.into()),
            text_color: if selected { Color::WHITE } else { muted },
            border: Border {
                radius: 6.0.into(),
                ..Border::default()
            },
            ..button::Style::default()
        })
        .into()
}

/// Wraps a bar so it floats over the wall and only appears while hovered.
///
/// The hidden bar keeps a thin strip of colour at the edge, which both hints
/// that something is there and gives the pointer a target to enter.
fn floating_bar<'a>(
    content: impl Into<Element<'a, Message>>,
    shown: bool,
    side: BarSide,
    top: bool,
    panel: Color,
    accent: Color,
) -> Element<'a, Message> {
    let angle = if top { 0.0 } else { std::f32::consts::PI };

    let body: Element<'a, Message> = if shown {
        container(content.into())
            .width(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Gradient(
                    iced::gradient::Linear::new(angle)
                        .add_stop(0.0, Color::TRANSPARENT)
                        .add_stop(0.35, panel)
                        .add_stop(1.0, panel)
                        .into(),
                )),
                ..container::Style::default()
            })
            .into()
    } else {
        // A hairline at the very edge: visible enough to invite a hover, thin
        // enough not to cover the mosaic.
        container("")
            .width(Length::Fill)
            .height(Length::Fixed(3.0))
            .style(move |_| container::Style {
                background: Some(Background::Color(Color { a: 0.45, ..accent })),
                ..container::Style::default()
            })
            .into()
    };

    iced::widget::mouse_area(
        container(body)
            .width(Length::Fill)
            .height(Length::Shrink)
            .padding([0, 12]),
    )
    .on_enter(Message::BarsEnter(side))
    .on_exit(Message::BarsExit(side))
    .into()
}

fn view(state: &App) -> Element<'_, Message> {
    let accent = state.accent();
    let muted = state.muted();
    let filtering = !state.query.trim().is_empty();
    let search_label = if state.search_open {
        "关闭搜索".to_string()
    } else if filtering {
        format!(
            "搜索 ({})",
            state.filtered_groups(wall_groups(&state.tracks)).len()
        )
    } else {
        "搜索".to_string()
    };

    let search_button = button(text(search_label).size(14))
        .on_press(Message::ToggleSearch)
        .padding(8);

    let clear_filter: Option<Element<'_, Message>> = filtering.then(|| {
        button(text("清除筛选").size(13))
            .on_press(Message::ClearSearch)
            .padding(6)
            .into()
    });

    let mut header = row![
        text("v1vid").size(28).color(accent),
        tab("播放", View::Player, state.view, accent, muted),
        tab("曲库", View::Library, state.view, accent, muted),
        tab("设备", View::Device, state.view, accent, muted),
        search_button,
    ]
    .spacing(12)
    .align_y(Alignment::Center);

    if let Some(clear_filter) = clear_filter {
        header = header.push(clear_filter);
    }

    header = header.push(text(&state.status).size(12).color(muted));

    // Mini-search: a centered overlay that filters the wall live and hands the
    // window over to the library on submit, matching how a browser search works.
    let search: Element<'_, Message> = if state.search_open {
        let query = state.query.trim().to_lowercase();
        let matches = state.filtered_groups(wall_groups(&state.tracks)).len();

        let summary = if query.is_empty() {
            format!("{} 个专辑", matches)
        } else {
            format!("{matches} 个匹配专辑")
        };

        let panel = container(
            column![
                text_input("搜索标题 / 艺术家 / 专辑", &state.query)
                    .on_input(Message::SearchChanged)
                    .on_submit(Message::Search)
                    .padding(12),
                row![
                    text(summary).size(12).color(muted),
                    button("在曲库中查看").on_press(Message::Search),
                    button("清除").on_press(Message::ClearSearch),
                    button("关闭").on_press(Message::CloseSearch),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            ]
            .spacing(10)
            .padding(14),
        )
        .width(Length::Fixed(460.0))
        .style(move |_| container::Style {
            background: Some(Background::Color(Color {
                a: 0.96,
                ..state.background()
            })),
            border: Border {
                radius: 12.0.into(),
                color: Color { a: 0.4, ..accent },
                width: 1.0,
            },
            ..container::Style::default()
        });

        // While the library is shown behind the panel the scrim has to stay
        // faint, otherwise it hides the very results the jump is about.
        let scrim = if state.view == View::Library {
            0.12
        } else {
            0.55
        };

        // Docked under the header instead of dead center, so the middle of the
        // wall stays readable.
        iced::widget::stack([
            container("")
                .width(Length::Fill)
                .height(Length::Fill)
                .style(move |_| container::Style {
                    background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, scrim))),
                    ..container::Style::default()
                })
                .into(),
            container(panel)
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .align_y(Alignment::Start)
                .padding([84, 0])
                .into(),
        ])
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    } else {
        iced::widget::space::vertical().height(0).into()
    };

    let duration = state.player.duration_ms.max(1) as f32;
    let position = state.display_position();
    let queue_text = if state.player.queue_len > 0 {
        format!(
            "{}/{}",
            state.player.queue_index + 1,
            state.player.queue_len
        )
    } else {
        "0/0".to_string()
    };

    let progress = row![
        text(format_ms(position as u64)).size(12),
        slider(0.0..=duration, position, Message::SeekChanged)
            .on_release(Message::SeekCommit)
            .step(0.1_f32)
            .width(Length::Fill),
        text(format_ms(state.player.duration_ms)).size(12),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let controls = row![
        button("上一首").on_press(Message::Previous),
        button(if state.player.status == PlaybackStatus::Playing {
            "暂停"
        } else {
            "播放"
        })
        .on_press(Message::TogglePause),
        button("停止").on_press(Message::Stop),
        button("下一首").on_press(Message::Next),
        button(loop_label(state.player.loop_mode)).on_press(Message::CycleLoop),
        button(text(crossfade_label(state.player.crossfade_ms))).on_press(Message::CycleCrossfade),
        button(dsd_label(state.player.dsd_mode)).on_press(Message::CycleDsd),
        button(eq_label(state.player.eq_enabled)).on_press(Message::CycleEq),
        button(replaygain_label(state.player.replaygain_mode)).on_press(Message::CycleReplayGain),
        button(crossfeed_label(state.player.crossfeed)).on_press(Message::CycleCrossfeed),
        button(text(queue_text).size(13)).on_press(Message::ToggleDrawer),
        text("PCM 音量").size(13),
        slider(0.0..=1.0, state.player.volume, Message::Volume)
            .step(0.01_f32)
            .width(160),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let hardware_controls: Option<Element<'_, Message>> = if state.player.native_dsd {
        Some(match state.player.hardware_volume {
            Some(volume) => row![
                text("DSD 硬件音量").size(13),
                slider(0.0..=1.0, volume, Message::HardwareVolume)
                    .step(0.01_f32)
                    .width(160),
                text(format!("{:.0}%", volume * 100.0)).size(12),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
            None => row![
                text("DSD 硬件音量").size(13),
                text("不可用").size(12).color(state.muted()),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        })
    } else {
        None
    };

    if state.view == View::Library && state.wall_album.is_some() {
        // An album page is ordinary content: it keeps the usual padding so the
        // back button and the track list never sit against the window edge or
        // underneath the floating chrome.
        let mut content = column![header, state.library_page()];
        content = content.push(progress).push(controls);
        if let Some(hardware_controls) = hardware_controls {
            content = content.push(hardware_controls);
        }

        let page = container(content.spacing(12).padding(16))
            .width(Length::Fill)
            .height(Length::Fill)
            .into();
        return with_drawer(state, page);
    }

    if state.view == View::Library {
        // The wall fills the window and the chrome floats above it, revealed
        // only while the pointer rests on the top or bottom edge.
        let mut footer = column![progress, controls].spacing(8).padding(16);
        if let Some(hardware_controls) = hardware_controls {
            footer = footer.push(hardware_controls);
        }

        let top = floating_bar(
            container(column![header, iced::widget::space::vertical().height(2)]).padding(16),
            state.bar_hover == Some(BarSide::Top),
            BarSide::Top,
            true,
            Color::from_rgba(0.0, 0.0, 0.0, 0.42),
            accent,
        );

        let bottom = floating_bar(
            footer,
            state.bar_hover == Some(BarSide::Bottom),
            BarSide::Bottom,
            false,
            Color::from_rgba(0.0, 0.0, 0.0, 0.42),
            accent,
        );

        // `stack` centers its children, so each bar sits in a full-height
        // column that pins it to its own edge while leaving the middle free.
        let top_slot = container(top)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::Start);
        let bottom_slot = container(bottom)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::End);

        let page = stack([
            container(state.library_page())
                .width(Length::Fill)
                .height(Length::Fill)
                .into(),
            top_slot.into(),
            bottom_slot.into(),
            search,
        ])
        .width(Length::Fill)
        .height(Length::Fill)
        .into();
        return with_drawer(state, page);
    }

    if state.view == View::Player {
        // The lyric panel fills the window; the chrome floats over it exactly
        // like the wall's, so both tabs read the same way.
        let mut footer = column![progress, controls].spacing(8).padding(16);
        if let Some(hardware_controls) = hardware_controls {
            footer = footer.push(hardware_controls);
        }

        let top = floating_bar(
            header,
            state.bar_hover == Some(BarSide::Top),
            BarSide::Top,
            true,
            Color::from_rgba(0.0, 0.0, 0.0, 0.42),
            accent,
        );
        let bottom = floating_bar(
            footer,
            state.bar_hover == Some(BarSide::Bottom),
            BarSide::Bottom,
            false,
            Color::from_rgba(0.0, 0.0, 0.0, 0.42),
            accent,
        );

        let top_slot = container(top)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::Start);
        let bottom_slot = container(bottom)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::End);

        let picker: Element<'_, Message> = if state.add_picker_open {
            add_picker(state, state.accent(), state.muted())
        } else {
            iced::widget::space::horizontal()
                .width(Length::Fixed(0.0))
                .into()
        };

        let mut layers: Vec<Element<'_, Message>> = vec![
            container(state.now_playing())
                .width(Length::Fill)
                .height(Length::Fill)
                .into(),
        ];

        if let Some(frost) = state.frost_layer() {
            layers.insert(0, frost);
        }

        layers.push(top_slot.into());
        layers.push(bottom_slot.into());
        layers.push(search);
        layers.push(picker);

        let page = stack(layers)
            .width(Length::Fill)
            .height(Length::Fill)
            .into();
        return with_drawer(state, page);
    }

    if state.view == View::Device {
        // The device page is a form rather than full-bleed artwork, so only the
        // top bar floats. The body keeps a top inset equal to the expanded bar,
        // otherwise the labels would slide underneath it on hover.
        let top = floating_bar(
            container(header).padding(16),
            state.bar_hover == Some(BarSide::Top),
            BarSide::Top,
            true,
            Color::from_rgba(0.0, 0.0, 0.0, 0.42),
            accent,
        );

        let top_slot = container(top)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::Start);

        let mut layers: Vec<Element<'_, Message>> = Vec::new();
        if let Some(frost) = state.frost_layer() {
            layers.push(frost);
        }
        layers.push(
            container(state.device_page())
                .width(Length::Fill)
                .height(Length::Fill)
                .padding([DEVICE_TOP_INSET, 16.0])
                .into(),
        );
        layers.push(top_slot.into());
        layers.push(search);

        let page = stack(layers)
            .width(Length::Fill)
            .height(Length::Fill)
            .into();

        return with_drawer(state, page);
    }

    unreachable!("every view returns above")
}

/// Top inset on the device page so its first row clears the floating top bar.
const DEVICE_TOP_INSET: f32 = 68.0;

/// Width of the queue drawer. Fixed so the slide distance does not depend on
/// the window size.
const DRAWER_WIDTH: f32 = 340.0;

/// Centered picker for adding the current song to a playlist. Lists every
/// playlist, and creates a new one from the input at the bottom.
fn add_picker<'a>(state: &'a App, accent: Color, muted: Color) -> Element<'a, Message> {
    let rows = state.playlists.iter().map(|list| {
        button(
            row![
                text(&list.name).size(14).width(Length::Fill),
                text(format!("{} 首", list.count)).size(12).color(muted),
            ]
            .align_y(Alignment::Center),
        )
        .on_press(Message::AddCurrentTo(list.id))
        .width(Length::Fill)
        .padding(8)
        .into()
    });

    let panel = column![
        row![
            text("加入歌单").size(16).color(accent),
            iced::widget::space::horizontal(),
            button(text("关闭").size(13))
                .on_press(Message::CloseAddPicker)
                .padding(6),
        ]
        .align_y(Alignment::Center),
        scrollable(column(rows).spacing(4).width(Length::Fill)).height(Length::Fixed(280.0)),
        row![
            text_input("新建歌单名称", &state.new_list_name)
                .on_input(Message::NewListNameChanged)
                .on_submit(Message::CreateListAndAddCurrent)
                .padding(8),
            button(text("新建并加入").size(13))
                .on_press(Message::CreateListAndAddCurrent)
                .padding(8),
        ]
        .spacing(8),
    ]
    .spacing(12)
    .padding(18)
    .width(Length::Fixed(360.0));

    let card = container(panel).style(move |_| container::Style {
        background: Some(Background::Color(state.background())),
        border: Border {
            radius: 10.0.into(),
            color: Color { a: 0.4, ..accent },
            width: 1.0,
        },
        ..container::Style::default()
    });

    container(card)
        .width(Length::Fill)
        .height(Length::Fill)
        .center_x(Length::Fill)
        .center_y(Length::Fill)
        .into()
}

/// Lays the drawer over a page: a scrim that fades in, plus the panel sliding
/// in from the right edge. Both are driven by the same animation.
fn with_drawer<'a>(state: &'a App, page: Element<'a, Message>) -> Element<'a, Message> {
    let now = Instant::now();
    let progress: f32 = state.drawer.interpolate(0.0, 1.0, now);

    if progress <= 0.0 {
        return page;
    }

    let scrim = container("")
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(Color::from_rgba(
                0.0,
                0.0,
                0.0,
                0.5 * progress,
            ))),
            ..container::Style::default()
        });

    // The panel's left edge starts at the window's right edge and moves left as
    // the animation runs. Anything past the right edge is outside the window.
    let spacer = (state.window_width - DRAWER_WIDTH * progress).max(0.0);
    let panel = row![
        iced::widget::space::horizontal().width(Length::Fixed(spacer)),
        drawer_panel(state, state.accent(), state.muted()),
    ]
    .width(Length::Fill)
    .height(Length::Fill);

    let scrim_click = iced::widget::mouse_area(scrim).on_press(Message::CloseDrawer);

    stack([page, scrim_click.into(), panel.into()])
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

fn drawer_panel<'a>(state: &'a App, accent: Color, muted: Color) -> Element<'a, Message> {
    let tabs = row![
        drawer_tab_button(
            "播放队列",
            DrawerTab::Queue,
            state.drawer_tab,
            accent,
            muted
        ),
        drawer_tab_button(
            "歌单",
            DrawerTab::Playlists,
            state.drawer_tab,
            accent,
            muted
        ),
        iced::widget::space::horizontal(),
        button(text("关闭").size(13))
            .on_press(Message::CloseDrawer)
            .padding(6),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let body: Element<'a, Message> = match state.drawer_tab {
        DrawerTab::Queue => queue_list(state, accent, muted),
        DrawerTab::Playlists => match &state.open_playlist {
            Some(list) => playlist_detail(state, list, accent, muted),
            None => playlist_list(state, muted),
        },
    };

    let panel = column![tabs, body].spacing(12).padding(16);

    container(panel)
        .width(Length::Fixed(DRAWER_WIDTH))
        .height(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(Color {
                a: 0.96,
                ..state.background()
            })),
            border: Border {
                radius: 0.0.into(),
                color: Color { a: 0.4, ..accent },
                width: 1.0,
            },
            ..container::Style::default()
        })
        .into()
}

fn drawer_tab_button<'a>(
    label: &'a str,
    target: DrawerTab,
    current: DrawerTab,
    accent: Color,
    muted: Color,
) -> Element<'a, Message> {
    let selected = target == current;

    button(text(label).size(14))
        .on_press(Message::DrawerTabSelected(target))
        .padding(8)
        .style(move |_theme, _status| button::Style {
            background: selected.then(|| accent.into()),
            text_color: if selected { Color::WHITE } else { muted },
            border: Border {
                radius: 6.0.into(),
                ..Border::default()
            },
            ..button::Style::default()
        })
        .into()
}

fn queue_list<'a>(state: &'a App, accent: Color, muted: Color) -> Element<'a, Message> {
    if state.queue.is_empty() {
        return container(text("队列为空").size(14).color(muted))
            .padding(8)
            .into();
    }

    let current = state.player.queue_index;
    let rows = state.queue.iter().enumerate().map(|(index, track)| {
        let is_current = index == current;
        let label = format!("{:>3}  {}", index + 1, track.title);
        button(
            column![
                text(label).size(14).color(if is_current {
                    accent
                } else {
                    state.text_color()
                }),
                text(track_artist(track)).size(12).color(muted),
            ]
            .spacing(2),
        )
        .on_press(Message::JumpQueue(index))
        .width(Length::Fill)
        .padding(8)
        .style(move |_theme, status| button::Style {
            background: match (is_current, status) {
                (true, _) => Some(Color { a: 0.18, ..accent }.into()),
                (_, button::Status::Hovered) => Some(Color::from_rgba(1.0, 1.0, 1.0, 0.06).into()),
                _ => None,
            },
            text_color: state.text_color(),
            border: Border {
                radius: 6.0.into(),
                ..Border::default()
            },
            ..button::Style::default()
        })
        .into()
    });

    column![
        button(text("保存为歌单").size(13))
            .on_press(Message::SaveQueueAsPlaylist)
            .padding(6),
        scrollable(column(rows).spacing(2).width(Length::Fill)).height(Length::Fill),
    ]
    .spacing(12)
    .height(Length::Fill)
    .into()
}

fn playlist_list<'a>(state: &'a App, muted: Color) -> Element<'a, Message> {
    let rows = state.playlists.iter().map(|list| {
        row![
            button(
                row![
                    text(&list.name).size(14).width(Length::Fill),
                    text(format!("{} 首", list.count)).size(12).color(muted),
                ]
                .align_y(Alignment::Center),
            )
            .on_press(Message::OpenPlaylist(list.id))
            .width(Length::Fill)
            .padding(8),
            button(text("删除").size(12))
                .on_press(Message::DeletePlaylist(list.id))
                .padding(6),
        ]
        .spacing(6)
        .align_y(Alignment::Center)
        .into()
    });

    let list: Element<'a, Message> = if state.playlists.is_empty() {
        text("还没有歌单").size(14).color(muted).into()
    } else {
        scrollable(column(rows).spacing(4).width(Length::Fill))
            .height(Length::Fill)
            .into()
    };

    // Creating a playlist happens in place, at the top of the same list, so the
    // drawer never opens a second dialog for it.
    let creator: Element<'a, Message> = if state.drawer_new_open {
        row![
            text_input("歌单名称", &state.drawer_new_name)
                .on_input(Message::DrawerNewNameChanged)
                .on_submit(Message::ConfirmDrawerNewList)
                .padding(8)
                .size(13)
                .width(Length::Fill),
            button(text("确认").size(12))
                .on_press(Message::ConfirmDrawerNewList)
                .padding(6),
            button(text("取消").size(12))
                .on_press(Message::CancelDrawerNewList)
                .padding(6),
        ]
        .spacing(6)
        .align_y(Alignment::Center)
        .into()
    } else {
        button(text("＋ 新建歌单").size(13))
            .on_press(Message::OpenDrawerNewList)
            .width(Length::Fill)
            .padding(8)
            .into()
    };

    column![creator, list]
        .spacing(8)
        .height(Length::Fill)
        .into()
}

fn playlist_detail<'a>(
    state: &'a App,
    list: &'a PlaylistSummary,
    accent: Color,
    muted: Color,
) -> Element<'a, Message> {
    let rows = state
        .open_playlist_entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let (title, artist) = match &entry.track {
                Some(track) => (track.title.clone(), track_artist(track)),
                None => (entry.path.clone(), "文件缺失".to_string()),
            };
            let playable = entry.track.is_some();
            let mut row_button = button(
                column![text(title).size(14), text(artist).size(12).color(muted),].spacing(2),
            )
            .width(Length::Fill)
            .padding(8)
            .style(move |_theme, status| button::Style {
                background: match status {
                    button::Status::Hovered => Some(Color::from_rgba(1.0, 1.0, 1.0, 0.06).into()),
                    _ => None,
                },
                text_color: if playable { Color::WHITE } else { muted },
                border: Border {
                    radius: 6.0.into(),
                    ..Border::default()
                },
                ..button::Style::default()
            });
            if playable {
                row_button = row_button.on_press(Message::PlayPlaylist(list.id, index));
            }

            let path = entry.path.clone();
            row![
                row_button,
                button(crate::icons::trash(muted, 15.0))
                    .on_press(Message::RemovePlaylistItem(list.id, path))
                    .padding(6)
                    .style(move |_theme, status| button::Style {
                        background: match status {
                            button::Status::Hovered => {
                                Some(Color::from_rgba(1.0, 1.0, 1.0, 0.08).into())
                            }
                            _ => None,
                        },
                        border: Border {
                            radius: 6.0.into(),
                            ..Border::default()
                        },
                        ..button::Style::default()
                    }),
            ]
            .spacing(4)
            .align_y(Alignment::Center)
            .into()
        });

    column![
        row![
            button(text("返回").size(13))
                .on_press(Message::ClosePlaylist)
                .padding(6),
            text(&list.name).size(15).color(accent),
            iced::widget::space::horizontal(),
            button(text("播放").size(13))
                .on_press(Message::PlayPlaylist(list.id, 0))
                .padding(6),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
        scrollable(column(rows).spacing(2).width(Length::Fill)).height(Length::Fill),
    ]
    .spacing(12)
    .height(Length::Fill)
    .into()
}

fn loop_label(mode: LoopMode) -> &'static str {
    match mode {
        LoopMode::Off => "循环: 关",
        LoopMode::All => "循环: 列表",
        LoopMode::One => "循环: 单曲",
    }
}

fn loop_mode_str(mode: LoopMode) -> &'static str {
    match mode {
        LoopMode::Off => "off",
        LoopMode::All => "all",
        LoopMode::One => "one",
    }
}

fn crossfade_label(crossfade_ms: u64) -> String {
    match crossfade_ms {
        0 => "淡化: 关".to_string(),
        2000 => "淡化: 2s".to_string(),
        5000 => "淡化: 5s".to_string(),
        value => format!("淡化: {:.1}s", value as f32 / 1000.0),
    }
}

fn dsd_label(mode: DsdMode) -> &'static str {
    match mode {
        DsdMode::Auto => "DSD: 自动",
        DsdMode::Native => "DSD: 原生",
        DsdMode::Pcm => "DSD: PCM",
    }
}

fn eq_label(enabled: bool) -> &'static str {
    if enabled { "EQ: 开" } else { "EQ: 关" }
}

fn replaygain_label(mode: ReplayGainMode) -> &'static str {
    match mode {
        ReplayGainMode::Off => "RG: 关",
        ReplayGainMode::Track => "RG: 曲目",
        ReplayGainMode::Album => "RG: 专辑",
    }
}

fn crossfeed_label(mode: CrossfeedMode) -> &'static str {
    match mode {
        CrossfeedMode::Off => "CF: 关",
        CrossfeedMode::Weak => "CF: 弱",
        CrossfeedMode::Strong => "CF: 强",
    }
}

fn crossfeed_mode_str(mode: CrossfeedMode) -> &'static str {
    match mode {
        CrossfeedMode::Off => "off",
        CrossfeedMode::Weak => "weak",
        CrossfeedMode::Strong => "strong",
    }
}

fn replaygain_mode_str(mode: ReplayGainMode) -> &'static str {
    match mode {
        ReplayGainMode::Off => "off",
        ReplayGainMode::Track => "track",
        ReplayGainMode::Album => "album",
    }
}

fn dsd_mode_str(mode: DsdMode) -> &'static str {
    match mode {
        DsdMode::Auto => "auto",
        DsdMode::Native => "native",
        DsdMode::Pcm => "pcm",
    }
}

fn format_ms(ms: u64) -> String {
    let total = ms / 1000;
    format!("{:02}:{:02}", total / 60, total % 60)
}
