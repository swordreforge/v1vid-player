//! Queue tab rendering for `v1vid-lite`.

use taut::{Align, Length, Ui};

use crate::worker::IpcCommand;

use super::view::{TrackLine, track_row};
use super::*;

impl LiteApp {
    pub(super) fn queue_panel(&mut self, ui: &mut Ui, t: taut::Theme) {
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
}
