//! Lyrics tab rendering for `v1vid-lite`.

use taut::{Align, Color, Font, Length, Role, Ui};

use crate::worker::IpcCommand;

use super::view::text_or;
use super::*;

impl LiteApp {
    pub(super) fn lyrics_panel(&mut self, ui: &mut Ui, t: taut::Theme) {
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
}
