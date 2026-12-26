//! Main window layout, transport controls and shared row rendering.

use taut::{Align, Button, Color, Font, Length, Role, Ui};
use v1vid_core::api::LibraryRow;
use v1vid_core::model::{LoopMode, PlaybackStatus};
use v1vid_core::variant::{TrackInfo, quality_label};

use crate::worker::IpcCommand;

use super::*;

impl LiteApp {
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
}

#[derive(Clone, Copy)]
pub(super) struct TrackLine<'a> {
    title: &'a str,
    artist: &'a str,
    album: &'a str,
}

impl<'a> TrackLine<'a> {
    pub(super) fn from_row(track: LibraryRow<'a>) -> Self {
        Self {
            title: track.title(),
            artist: track.artist(),
            album: track.album(),
        }
    }
}

/// One track row shared by the library, queue and playlist panels. Returns
/// whether the row was clicked.
pub(super) fn track_row(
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

pub(super) fn build_row_meta(tracks: &LibrarySnapshot) -> Vec<RowMeta> {
    tracks.rows().map(|track| row_meta_for(&track)).collect()
}

pub(super) fn row_meta_for<T: TrackInfo + ?Sized>(track: &T) -> RowMeta {
    RowMeta {
        quality: quality_label(track),
        duration: format_ms(track.duration_ms()),
    }
}

pub(super) fn text_or<'a>(text: &'a str, fallback: &'a str) -> &'a str {
    if text.trim().is_empty() {
        fallback
    } else {
        text
    }
}

pub(super) fn contains_ci(text: &str, lower_query: &str) -> bool {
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

pub(super) fn format_ms(ms: u64) -> String {
    let seconds = ms / 1000;
    format!("{:02}:{:02}", seconds / 60, seconds % 60)
}
