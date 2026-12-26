//! Spatial state loading, apply/send, A/B slots and undo/redo.

use iced::Task;

use v1vid_core::spatial::{SpatialPreset, SpatialState};

use crate::app::ipc_queue::SpatialCommand;
use crate::app::spatial::SpatialChannel;
use crate::app::{App, Message};

impl App {
    pub(crate) fn open_spatial(&mut self) -> Task<Message> {
        if self.spatial_editor.loading {
            return Task::none();
        }
        self.spatial_editor.loading = true;
        self.enqueue_spatial(SpatialCommand::Get);
        Task::none()
    }

    /// The equalizer section reads saved spatial names for its binding picker,
    /// so loading it also fetches the spatial state once when it is missing.
    pub(crate) fn open_spatial_if_needed(&mut self) -> Task<Message> {
        if self.spatial_editor.loaded || self.spatial_editor.loading {
            Task::none()
        } else {
            self.open_spatial()
        }
    }

    /// Applies a daemon `SpatialState` to the editor and the toolbar mirrors.
    pub(crate) fn apply_spatial_state(&mut self, state: SpatialState, preserve_draft: bool) {
        let enabled = state.config.enabled;
        let crossfeed = state.config.preset.crossfeed.preset;
        self.player.spatial_enabled = enabled;
        self.spatial_editor
            .apply_config(state.config, state.status, preserve_draft);
        self.player.spatial_latency_frames = self.spatial_editor.status.latency_frames;
        self.player.spatial_latency_ms = self.spatial_editor.status.latency_ms;
        self.player.crossfeed = crossfeed;
    }

    pub(crate) fn apply_spatial_loaded(&mut self, result: Result<SpatialState, String>) {
        match result {
            Ok(state) => {
                let preserve = self.spatial_editor.loaded;
                self.apply_spatial_state(state, preserve);
            }
            Err(error) => {
                self.spatial_editor.loading = false;
                // Do not make the 500 ms tick retry twice a second; the refresh
                // button explicitly starts a new request.
                self.spatial_editor.loaded = true;
                self.spatial_editor.ui_error = Some(format!("空间处理: {error}"));
            }
        }
    }

    pub(crate) fn spatial_ready(&self) -> bool {
        self.spatial_editor.loaded && !self.spatial_editor.loading
    }

    pub(crate) fn set_spatial_enabled(&mut self, enabled: bool) {
        self.enqueue_spatial(SpatialCommand::SetEnabled(enabled));
    }

    pub(crate) fn send_spatial(&mut self, persist: bool) {
        if let Err(error) = self.spatial_editor.draft.validate() {
            self.spatial_editor.ui_error = Some(format!("空间处理: {error}"));
            return;
        }
        let enabled = self.spatial_editor.enabled;
        self.enqueue_spatial(SpatialCommand::Set {
            preset: self.spatial_editor.draft.clone(),
            enabled,
            persist,
        });
    }

    pub(crate) fn preview_spatial(&mut self) {
        if !self.spatial_editor.preview_pending {
            return;
        }
        self.spatial_editor.preview_pending = false;
        self.send_spatial(false);
    }

    pub(crate) fn commit_spatial(&mut self) {
        if self.spatial_editor.gesture.is_none() && !self.spatial_editor.dirty {
            return;
        }
        if let Some(snapshot) = self.spatial_editor.gesture.take()
            && snapshot != self.spatial_editor.draft
        {
            self.spatial_editor.push_undo(snapshot);
        }
        self.spatial_editor.dirty = false;
        self.spatial_editor.preview_pending = false;
        self.spatial_editor.curve_press = None;
        self.send_spatial(true);
    }

    pub(crate) fn commit_spatial_if_pending(&mut self) {
        if self.spatial_editor.gesture.is_some()
            || self.spatial_editor.dirty
            || self.spatial_editor.preview_pending
        {
            self.commit_spatial();
        }
    }

    /// A slider step: records the pre-gesture draft and schedules the 60 ms
    /// runtime preview. Values are clamped by the closures in the message
    /// handlers below.
    pub(super) fn edit_spatial_slider(&mut self, edit: impl FnOnce(&mut SpatialPreset)) {
        if !self.spatial_ready() {
            return;
        }
        if self.spatial_editor.gesture.is_none() {
            self.spatial_editor.gesture = Some(self.spatial_editor.draft.clone());
        }
        edit(&mut self.spatial_editor.draft);
        self.spatial_editor.dirty = true;
        self.spatial_editor.preview_pending = true;
        self.spatial_editor.touch();
    }

    /// A discrete edit: records undo, settles the gesture and writes through
    /// immediately. No-ops when the edit does not change the draft.
    pub(super) fn change_spatial(&mut self, edit: impl FnOnce(&mut SpatialPreset)) {
        if !self.spatial_ready() {
            return;
        }
        let snapshot = self.spatial_editor.draft.clone();
        edit(&mut self.spatial_editor.draft);
        if snapshot == self.spatial_editor.draft {
            return;
        }
        self.spatial_editor.push_undo(snapshot);
        self.spatial_editor.settle();
        self.send_spatial(true);
    }

    pub(crate) fn spatial_copy_to_b(&mut self) {
        if !self.spatial_ready() {
            return;
        }
        self.spatial_editor.slot_b = Some(self.spatial_editor.draft.clone());
        self.spatial_editor.notice = Some("已复制当前空间草稿到 B 槽（仅本次 UI 会话）".into());
        self.spatial_editor.touch();
    }

    /// A/B switches drafts in memory and previews the target with
    /// `persist = false`; the persisted config is only written by a later
    /// explicit save or commit. The daemon re-resolves the target's IR/HRTF,
    /// so refresh the read-only status without replacing the draft or undo.
    pub(crate) fn spatial_toggle_ab(&mut self) {
        if !self.spatial_ready() {
            return;
        }
        self.commit_spatial_if_pending();
        if !self.spatial_editor.swap_ab() {
            self.spatial_editor.notice =
                Some("B 槽为空：先点击「复制到 B」保存当前草稿快照".into());
            return;
        }
        self.send_spatial(false);
        self.enqueue_spatial(SpatialCommand::AbGet);
        let slot = if self.spatial_editor.on_b { "B" } else { "A" };
        self.spatial_editor.notice =
            Some(format!("A/B 已切到 {slot}（仅试听，不写入 config.json）"));
    }

    pub(crate) fn apply_spatial_ab_loaded(&mut self, result: Result<SpatialState, String>) {
        let Ok(state) = result else {
            return;
        };
        let had_ir = self.spatial_editor.status.ir_info.clone();
        let had_hrtf = self.spatial_editor.status.hrtf_info.clone();
        if let Some(config) = self.spatial_editor.config.as_mut() {
            config.enabled = state.config.enabled;
            config.saved = state.config.saved;
            config.version = state.config.version;
        }
        self.spatial_editor.status = state.status;
        if had_ir != self.spatial_editor.status.ir_info {
            self.spatial_editor.ir_touch();
        }
        if had_hrtf != self.spatial_editor.status.hrtf_info {
            self.spatial_editor.hrtf_touch();
        }
        self.player.spatial_latency_frames = self.spatial_editor.status.latency_frames;
        self.player.spatial_latency_ms = self.spatial_editor.status.latency_ms;
        self.player.crossfeed = self.spatial_editor.draft.crossfeed.preset;
    }

    pub(crate) fn reset_spatial(&mut self) {
        if !self.spatial_ready() {
            return;
        }
        let snapshot = self.spatial_editor.draft.clone();
        self.spatial_editor.draft = SpatialPreset::default();
        self.spatial_editor.preset_name = self.spatial_editor.draft.name.clone();
        self.spatial_editor.enabled = false;
        self.spatial_editor.ir_path_input.clear();
        self.spatial_editor.hrtf_path_input.clear();
        self.spatial_editor.channel = SpatialChannel::Left;
        self.spatial_editor.selected_band = None;
        self.spatial_editor.status = Default::default();
        self.spatial_editor.ir_error = None;
        self.spatial_editor.slot_a = None;
        self.spatial_editor.slot_b = None;
        self.spatial_editor.on_b = false;
        self.spatial_editor.ir_touch();
        self.spatial_editor.hrtf_touch();
        self.spatial_editor.push_undo(snapshot);
        self.spatial_editor.settle();
        self.send_spatial(true);
    }

    pub(crate) fn spatial_undo(&mut self) {
        let Some(previous) = self.spatial_editor.undo.pop() else {
            return;
        };
        let current = std::mem::replace(&mut self.spatial_editor.draft, previous);
        self.spatial_editor.push_redo(current);
        self.spatial_editor.sync_channel_mode();
        self.spatial_editor.preset_name = self.spatial_editor.draft.name.clone();
        self.spatial_editor.ir_path_input = self
            .spatial_editor
            .draft
            .convolution
            .as_ref()
            .map(|convolution| convolution.ir_path.clone())
            .unwrap_or_default();
        self.spatial_editor.hrtf_path_input = self
            .spatial_editor
            .draft
            .hrtf
            .as_ref()
            .map(|hrtf| hrtf.sofa_path.clone())
            .unwrap_or_default();
        self.spatial_editor.settle();
        self.send_spatial(true);
    }

    pub(crate) fn spatial_redo(&mut self) {
        let Some(next) = self.spatial_editor.redo.pop() else {
            return;
        };
        let current = std::mem::replace(&mut self.spatial_editor.draft, next);
        self.spatial_editor.push_undo_history(current);
        self.spatial_editor.sync_channel_mode();
        self.spatial_editor.preset_name = self.spatial_editor.draft.name.clone();
        self.spatial_editor.ir_path_input = self
            .spatial_editor
            .draft
            .convolution
            .as_ref()
            .map(|convolution| convolution.ir_path.clone())
            .unwrap_or_default();
        self.spatial_editor.hrtf_path_input = self
            .spatial_editor
            .draft
            .hrtf
            .as_ref()
            .map(|hrtf| hrtf.sofa_path.clone())
            .unwrap_or_default();
        self.spatial_editor.settle();
        self.send_spatial(true);
    }
}
