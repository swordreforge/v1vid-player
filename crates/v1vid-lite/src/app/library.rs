//! Library tab rendering for `v1vid-lite`.

use taut::{Align, Ui};

use super::view::{TrackLine, track_row};
use super::*;

impl LiteApp {
    pub(super) fn library_panel(&mut self, ui: &mut Ui, t: taut::Theme) {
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
}
