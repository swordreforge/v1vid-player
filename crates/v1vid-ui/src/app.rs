use std::collections::HashSet;
use std::time::{Duration, UNIX_EPOCH};

use iced::theme::Palette;
use iced::widget::operation;
use iced::widget::scrollable::AbsoluteOffset;
use iced::widget::{button, column, container, image, row, scrollable, slider, text, text_input};
use iced::{
    Alignment, Background, Border, Color, ContentFit, Element, Length, Subscription, Task, Theme,
};
use serde_json::json;

use v1vid_core::dac::{BALANCE_MAX, DacStatus};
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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum View {
    #[default]
    Player,
    Device,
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
    view: View,
    dac: Option<DacStatus>,
    balance_drag: Option<f32>,
    expanded_albums: HashSet<String>,
    active_lyric: Option<usize>,
    scroll_task: Option<Task<Message>>,
    lyrics_viewport_height: f32,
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
    LyricsScrolled(iced::widget::scrollable::Viewport),
}

fn update(state: &mut App, message: Message) -> Task<Message> {
    match message {
        Message::Tick => {
            if !state.loaded {
                state.loaded = true;
                state.refresh();
            }
            if state.view == View::Device && state.dac.is_none() {
                state.refresh_device();
            }
            state.poll()
        }
        Message::Refresh => state.refresh(),
        Message::SelectView(view) => {
            state.view = view;
            if view == View::Device {
                state.refresh_device();
            }
        }
        Message::RefreshDevice => state.refresh_device(),
        Message::DacSet(field, value) => state.set_dac(field, value),
        Message::BalanceChanged(value) => state.balance_drag = Some(value),
        Message::BalanceCommit => state.commit_balance(),
        Message::ToggleAlbum(key) => {
            if !state.expanded_albums.remove(&key) {
                state.expanded_albums.insert(key);
            }
        }
        Message::LyricsScrolled(viewport) => {
            state.lyrics_viewport_height = viewport.bounds().height;
        }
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

    state.scroll_task.take().unwrap_or_else(Task::none)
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
                    self.active_lyric = None;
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
                    self.active_lyric = None;
                }

                self.ensure_palette();

                self.status = "connected".into();

                self.sync_lyrics_scroll();
            }
            Err(error) => {
                self.status = format!("daemon offline: {error}");
            }
        }
    }

    fn sync_lyrics_scroll(&mut self) {
        let position = self.display_position() as i64;
        let Some(doc) = self.lyrics.as_ref() else {
            return;
        };
        let Some((index, _)) = doc.line_at(position) else {
            return;
        };

        if self.active_lyric == Some(index) {
            return;
        }

        self.active_lyric = Some(index);
        self.scroll_task = Some(self.lyrics_scroll_task(index, doc.lines.len()));
    }

    /// Centers the active line in the viewport using absolute pixels.
    fn lyrics_scroll_task(&self, index: usize, total: usize) -> Task<Message> {
        let viewport = self.lyrics_viewport_height.max(0.0);
        let row = LYRIC_ROW_HEIGHT;

        // Keep half a viewport of padding on both ends so the first and last
        // lines can still reach the vertical center.
        let padding = (viewport / 2.0).max(0.0);
        let content = total as f32 * row + padding * 2.0;

        let row_top = padding + index as f32 * row;
        let centered = row_top - viewport / 2.0 + row / 2.0;
        let max_offset = (content - viewport).max(0.0);

        operation::scroll_to(
            lyrics_scroll_id(),
            AbsoluteOffset {
                x: None,
                y: Some(centered.clamp(0.0, max_offset)),
            },
        )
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
            text(title).size(22).color(accent),
            text(format!("{artist}  ·  {album}")).size(13).color(muted),
        ]
        .spacing(6);

        if let Some(cover) = cover {
            header = column![cover, header].spacing(12);
        }

        let lyrics_panel: Element<'_, Message> = match (&self.lyrics, active) {
            (Some(doc), Some(active)) if !doc.lines.is_empty() => {
                let padding = self.lyrics_viewport_height.max(0.0) / 2.0;

                let mut lines: Vec<Element<'_, Message>> = vec![
                    container(text(""))
                        .height(Length::Fixed(padding))
                        .width(Length::Fill)
                        .into(),
                ];

                lines.extend(doc.lines.iter().enumerate().map(|(index, line)| {
                    let distance = index.abs_diff(active);
                    let is_active = distance == 0;

                    let (size, color) = if is_active {
                        (30, text_color)
                    } else if distance <= 2 {
                        (
                            19,
                            Color {
                                a: 0.62,
                                ..text_color
                            },
                        )
                    } else if distance <= 5 {
                        (
                            17,
                            Color {
                                a: 0.38,
                                ..text_color
                            },
                        )
                    } else {
                        (
                            15,
                            Color {
                                a: 0.2,
                                ..text_color
                            },
                        )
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
                    .height(Length::Fixed(LYRIC_ROW_HEIGHT))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .into()
                }));

                lines.push(
                    container(text(""))
                        .height(Length::Fixed(padding))
                        .width(Length::Fill)
                        .into(),
                );

                scrollable(column(lines).width(Length::Fill))
                    .id(lyrics_scroll_id())
                    .height(Length::Fill)
                    .on_scroll(Message::LyricsScrolled)
                    .into()
            }
            _ => container(text("暂无歌词").size(14).color(muted))
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill)
                .into(),
        };

        column![header, lyrics_panel].spacing(16).into()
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

fn lyrics_scroll_id() -> iced::widget::Id {
    iced::widget::Id::new("v1vid-lyrics-panel")
}

/// Fixed row height so the scroll offset can be computed in pixels.
const LYRIC_ROW_HEIGHT: f32 = 44.0;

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

fn view(state: &App) -> Element<'_, Message> {
    let accent = state.accent();
    let muted = state.muted();
    let text_color = state.text_color();
    let header = row![
        text("v1vid").size(28).color(accent),
        tab("播放", View::Player, state.view, accent, muted),
        tab("设备", View::Device, state.view, accent, muted),
        text(&state.status).size(12).color(muted),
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

    let mut children: Vec<Element<'_, Message>> = Vec::new();
    let playing_album = state.playing_album();

    for group in album_groups(&state.tracks) {
        let expanded = state.expanded_albums.contains(&group.key)
            || playing_album.as_deref() == Some(group.key.as_str());

        let marker = if expanded { "▾" } else { "▸" };
        let title = if group.artist.is_empty() {
            format!("{marker} {}  ({})", group.album, group.indices.len())
        } else {
            format!(
                "{marker} {} — {}  ({})",
                group.artist,
                group.album,
                group.indices.len()
            )
        };

        children.push(
            button(text(title).size(14).color(accent))
                .on_press(Message::ToggleAlbum(group.key.clone()))
                .width(Length::Fill)
                .style(move |_theme, _status| button::Style {
                    background: None,
                    text_color: accent,
                    ..button::Style::default()
                })
                .into(),
        );

        if !expanded {
            continue;
        }

        for index in group.indices {
            let Some(track) = state.tracks.get(index) else {
                continue;
            };
            let selected = state.selected == Some(index);
            let label = format!(
                "    {}{} — {}",
                if selected { "▶ " } else { "" },
                track.artist,
                track.title
            );
            let color = if selected { accent } else { text_color };

            children.push(
                button(text(label).size(14).color(color))
                    .on_press(Message::Select(index))
                    .width(Length::Fill)
                    .style(move |_theme, _status| button::Style {
                        background: None,
                        text_color: color,
                        ..button::Style::default()
                    })
                    .into(),
            );
        }
    }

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

    let content = match state.view {
        View::Player => {
            let mut content = column![header, search, body, progress, controls];
            if let Some(hardware_controls) = hardware_controls {
                content = content.push(hardware_controls);
            }
            content
        }
        View::Device => column![header, state.device_page()],
    };

    container(content.spacing(12).padding(16))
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
