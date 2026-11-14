use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use iced::Animation;
use iced::{Subscription, Task, Theme};
use serde::Deserialize;
use serde_json::json;

use v1vid_core::dac::{BALANCE_MAX, DacStatus};
use v1vid_core::lyrics::LyricDoc;
use v1vid_core::model::{
    CrossfeedMode, DsdMode, LoopMode, PlaybackStatus, PlayerState, ReplayGainMode, Track,
};

use crate::ipc;
use crate::library::{AlbumGroup, album_groups};
use crate::palette::CoverPalette;
use crate::wall;

mod theme;
mod update;
mod view;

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

    iced::application(App::default, update::update, view::view)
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
}

/// How long a wheel-browsed lyric position is held before following playback.
const LYRICS_BROWSE_HOLD: Duration = Duration::from_secs(3);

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

fn loop_mode_str(mode: LoopMode) -> &'static str {
    match mode {
        LoopMode::Off => "off",
        LoopMode::All => "all",
        LoopMode::One => "one",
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
