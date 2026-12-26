//! Spatial preset load, save, rename and delete actions.

use iced::Task;

use v1vid_core::spatial::SpatialState;

use crate::app::ipc_queue::SpatialCommand;
use crate::app::{App, Message};

impl App {
    pub(crate) fn spatial_set_preset_name(&mut self, name: String) {
        self.spatial_editor.preset_name = name;
    }

    /// Loads a saved spatial preset by name. The daemon enables spatial and
    /// tries to load the preset's IR, so a missing IR still returns a state
    /// with the path and an error status instead of losing the preset.
    pub(crate) fn spatial_load_preset(&mut self, name: String) -> Task<Message> {
        if !self.spatial_ready() || self.spatial_editor.preset_busy {
            return Task::none();
        }
        self.commit_spatial_if_pending();
        self.spatial_editor.preset_busy = true;
        self.spatial_editor.ui_error = None;
        self.spatial_editor.notice = None;
        self.enqueue_spatial(SpatialCommand::PresetLoad(name));
        Task::none()
    }

    pub(crate) fn apply_spatial_preset_loaded(
        &mut self,
        name: String,
        result: Result<SpatialState, String>,
    ) {
        self.spatial_editor.preset_busy = false;
        match result {
            Ok(state) => {
                self.apply_spatial_state(state, false);
                self.spatial_editor.notice = Some(format!("已加载空间预设「{name}」"));
            }
            Err(error) => {
                self.spatial_editor.ui_error = Some(format!("空间处理: {error}"));
            }
        }
    }

    /// Saves the active draft under the name field; when `rename` is true the
    /// old saved name is deleted after the new entry succeeds. The worker does
    /// both IPC calls so a slow config write never stalls a frame.
    pub(crate) fn spatial_save_preset(&mut self, rename: bool) -> Task<Message> {
        if !self.spatial_ready() || self.spatial_editor.preset_busy {
            return Task::none();
        }
        let new_name = self.spatial_editor.preset_name.trim().to_string();
        if new_name.is_empty() {
            self.spatial_editor.ui_error = Some("空间处理: 空间预设名称不能为空".into());
            return Task::none();
        }
        self.commit_spatial_if_pending();
        let old_name = self.spatial_editor.draft.name.trim().to_string();
        let old_was_saved = self.spatial_editor.preset_is_saved();
        let mut preset = self.spatial_editor.draft.clone();
        preset.name = new_name.clone();
        if let Err(error) = preset.validate() {
            self.spatial_editor.ui_error = Some(format!("空间处理: {error}"));
            return Task::none();
        }
        let delete_old = (rename && old_name != new_name && old_was_saved).then_some(old_name);
        self.spatial_editor.preset_busy = true;
        self.spatial_editor.ui_error = None;
        self.spatial_editor.notice = None;
        self.enqueue_spatial(SpatialCommand::PresetSave {
            preset,
            new_name,
            rename,
            delete_old,
        });
        Task::none()
    }

    pub(crate) fn apply_spatial_preset_saved(
        &mut self,
        name: String,
        renamed: bool,
        result: Result<(SpatialState, Option<String>), String>,
    ) {
        self.spatial_editor.preset_busy = false;
        match result {
            Ok((state, warning)) => {
                self.spatial_editor
                    .merge_saved(state.config.saved, state.config.version);
                self.spatial_editor.draft.name = name.clone();
                self.spatial_editor.preset_name = name.clone();
                self.spatial_editor.settle();
                self.send_spatial(true);
                let base = if renamed {
                    format!("已重命名空间预设「{name}」")
                } else {
                    format!("已保存空间预设「{name}」")
                };
                self.spatial_editor.notice = Some(match warning {
                    Some(warning) => format!("{base}；{warning}"),
                    None => base,
                });
            }
            Err(error) => {
                self.spatial_editor.ui_error = Some(format!("空间处理: {error}"));
            }
        }
    }

    pub(crate) fn spatial_delete_preset(&mut self) -> Task<Message> {
        if !self.spatial_ready() || self.spatial_editor.preset_busy {
            return Task::none();
        }
        let name = self.spatial_editor.draft.name.trim().to_string();
        let saved = self.spatial_editor.preset_is_saved();
        if name.is_empty() || !saved {
            self.spatial_editor.ui_error =
                Some("空间处理: 当前预设不是已保存的命名空间预设".into());
            return Task::none();
        }
        self.spatial_editor.preset_busy = true;
        self.spatial_editor.ui_error = None;
        self.spatial_editor.notice = None;
        self.enqueue_spatial(SpatialCommand::PresetDelete(name));
        Task::none()
    }

    pub(crate) fn apply_spatial_preset_deleted(
        &mut self,
        name: String,
        result: Result<SpatialState, String>,
    ) {
        self.spatial_editor.preset_busy = false;
        match result {
            Ok(state) => {
                self.spatial_editor
                    .merge_saved(state.config.saved, state.config.version);
                self.spatial_editor.notice = Some(format!(
                    "已删除空间预设「{name}」；已有 EQ 绑定若引用此名称，加载时会保留当前空间配置。"
                ));
            }
            Err(error) => {
                self.spatial_editor.ui_error = Some(format!("空间处理: {error}"));
            }
        }
    }
}
