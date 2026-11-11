use std::time::{Duration, UNIX_EPOCH};

use iced::theme::Palette;
use iced::widget::{button, column, container, image, row, scrollable, slider, text, text_input};
use iced::{Alignment, Background, Color, ContentFit, Element, Length, Subscription, Task, Theme};
use serde_json::json;

use v1vid_core::lyrics::LyricDoc;
use v1vid_core::model::{
    CrossfeedMode, DsdMode, LoopMode, PlaybackStatus, PlayerState, ReplayGainMode, Track,
};

use crate::ipc;
use crate::palette::{self, CoverPalette};

pub fn run() -> iced::Result {
    iced::application(App::default, update, view)
        .title("v1vid")
        .theme(|state: &App| state.theme())
        .subscription(subscription)
        .window_size((1100.0, 720.0))
        .antialiasing(true)
        .run()
}

fn subscription(_state: &App) -> Subscription<Message> {
    iced::time::every(Duration::from_millis(500)).map(|_| Message::Tick)
}

#[derive(Default)]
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
    theme: Option<Theme>,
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
}

fn update(state: &mut App, message: Message) -> Task<Message> {
    match message {
        Message::Tick => {
            if !state.loaded {
                state.loaded = true;
                state.refresh();
            }
            state.poll();
        }
        Message::Refresh => state.refresh(),
        Message::Scan => state.scan(),
        Message::SearchChanged(query) => state.query = query,
        Message::Search => state.search(),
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
            state.poll();
        }
        Message::Volume(volume) => {
            if let Err(error) = ipc::request("player.volume", json!({ "volume": volume })) {
                state.status = format!("volume: {error}");
            }
            state.player.volume = volume;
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

    fn scan(&mut self) {
        match ipc::request("library.scan", json!({})) {
            Ok(report) => {
                self.status = format!("scan: {report}");
                self.refresh();
            }
            Err(error) => self.status = format!("scan failed: {error}"),
        }
    }

    fn search(&mut self) {
        match ipc::get::<Vec<Track>>("library.search", json!({ "query": self.query })) {
            Ok(tracks) => {
                self.tracks = tracks;
                self.selected = if self.tracks.is_empty() {
                    None
                } else {
                    Some(0)
                };
                self.status = format!("{} results", self.tracks.len());
            }
            Err(error) => self.status = format!("search: {error}"),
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
                self.poll();
            }
            Err(error) => self.status = format!("play: {error}"),
        }
    }

    fn next(&mut self) {
        if let Err(error) = ipc::request("player.next", json!({})) {
            self.status = format!("next: {error}");
        }
        self.poll();
    }

    fn previous(&mut self) {
        if let Err(error) = ipc::request("player.previous", json!({})) {
            self.status = format!("previous: {error}");
        }
        self.poll();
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
        self.poll();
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
        self.poll();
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

        self.palette = cover.as_deref().and_then(palette::extract);
        self.palette_for = key;

        self.theme = self.palette.map(|cover| {
            let mut theme = Palette::DARK;
            theme.background = cover.background;
            theme.text = cover.text;
            theme.primary = cover.accent;
            Theme::custom("cover", theme)
        });
    }

    fn accent(&self) -> Color {
        self.palette
            .map(|palette| palette.accent)
            .unwrap_or(palette::FALLBACK_ACCENT)
    }

    fn muted(&self) -> Color {
        self.palette
            .map(|palette| palette.muted)
            .unwrap_or(Color::from_rgb(0.60, 0.65, 0.78))
    }

    fn text_color(&self) -> Color {
        self.palette
            .map(|palette| palette.text)
            .unwrap_or(Color::from_rgb(0.92, 0.94, 1.0))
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

        let current_line = self
            .lyrics
            .as_ref()
            .and_then(|doc| doc.line_at(position_ms))
            .map(|(_, line)| line.text.clone())
            .unwrap_or_default();

        let next_line = self
            .lyrics
            .as_ref()
            .and_then(|doc| {
                let (index, _) = doc.line_at(position_ms)?;
                doc.lines.get(index + 1).map(|line| line.text.clone())
            })
            .unwrap_or_default();

        let cover = self
            .player
            .track
            .as_ref()
            .and_then(|track| track.cover_path.as_ref())
            .map(|path| {
                image(image::Handle::from_path(path.clone()))
                    .width(Length::Fixed(190.0))
                    .height(Length::Fixed(190.0))
                    .content_fit(ContentFit::Cover)
            });

        let mut content = column![
            text(title).size(22).color(accent),
            text(format!("{artist}  ·  {album}")).size(13).color(muted),
            text(current_line).size(26).color(text_color),
            text(next_line).size(16).color(muted),
        ]
        .spacing(10);

        if let Some(cover) = cover {
            content = column![cover, content].spacing(12);
        }

        content.into()
    }
}

fn view(state: &App) -> Element<'_, Message> {
    let accent = state.accent();
    let header = row![
        text("v1vid").size(28).color(accent),
        text(&state.status).size(12).color(state.muted()),
    ]
    .spacing(12)
    .align_y(Alignment::Center);

    let search = row![
        text_input("搜索标题 / 艺术家 / 专辑", &state.query)
            .on_input(Message::SearchChanged)
            .on_submit(Message::Search)
            .padding(8)
            .width(Length::Fill),
        button("搜索").on_press(Message::Search),
        button("刷新").on_press(Message::Refresh),
        button("扫描").on_press(Message::Scan),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let children: Vec<Element<'_, Message>> = state
        .tracks
        .iter()
        .enumerate()
        .map(|(index, track)| {
            let selected = state.selected == Some(index);
            let label = format!(
                "{}{} — {}",
                if selected { "▶ " } else { "" },
                track.artist,
                track.title
            );

            button(text(label).size(14))
                .on_press(Message::Select(index))
                .width(Length::Fill)
                .into()
        })
        .collect();

    let list = scrollable(column(children)).height(Length::Fill);
    let now = state.now_playing();

    let body = row![
        container(list)
            .padding(8)
            .width(Length::FillPortion(3))
            .height(Length::Fill)
            .style(move |_| container::Style {
                background: state.palette.map(|palette| Background::from(palette.panel)),
                ..container::Style::default()
            }),
        container(now)
            .padding(16)
            .width(Length::FillPortion(2))
            .height(Length::Fill)
            .style(move |_| container::Style {
                background: state.palette.map(|palette| Background::from(palette.panel)),
                ..container::Style::default()
            }),
    ]
    .spacing(12);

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
        text(queue_text).size(13).color(state.muted()),
        text("音量").size(13),
        slider(0.0..=1.0, state.player.volume, Message::Volume)
            .step(0.01_f32)
            .width(160),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    container(
        column![header, search, body, progress, controls]
            .spacing(12)
            .padding(16),
    )
    .width(Length::Fill)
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
