//! Playlists tab rendering for `v1vid-lite`.

use taut::{Align, Length, Ui};

use crate::worker::IpcCommand;

use super::view::{TrackLine, text_or, track_row};
use super::*;

impl LiteApp {
    pub(super) fn playlists_panel(&mut self, ui: &mut Ui, t: taut::Theme) {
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
