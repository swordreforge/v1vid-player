//! Named preset save/rename/delete, AutoEQ import and the A/B pair.

use iced::Task;
use v1vid_core::spatial::SpatialState;

use crate::app::ipc_queue::{EqCommand, SpatialCommand};
use crate::app::{App, Message};

impl App {
    pub(crate) fn set_eq_preset_name(&mut self, name: String) {
        self.eq_editor.preset_name = name;
    }

    pub(crate) fn set_eq_import_path(&mut self, path: String) {
        self.eq_editor.import_path = path;
    }

    /// Sets or clears the spatial preset bound to the current EQ draft. The
    /// active config is persisted immediately like any other EQ edit; the
    /// named preset list picks the binding up when the user clicks Save.
    pub(crate) fn set_eq_spatial_binding(&mut self, binding: Option<String>) {
        if !self.eq_ready() {
            return;
        }
        let binding = binding
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty());
        if self.eq_editor.draft.spatial_preset == binding {
            return;
        }
        let snapshot = self.eq_editor.draft.clone();
        self.eq_editor.draft.spatial_preset = binding.clone();
        self.eq_editor.push_undo(snapshot);
        self.eq_editor.settle();
        self.send_eq(true);
        self.eq_editor.notice = Some(match binding {
            Some(name) => format!("已绑定空间预设「{name}」；点击「保存」写入命名 EQ 预设"),
            None => "已清除空间绑定；点击「保存」写入命名 EQ 预设".into(),
        });
    }

    /// Starts loading the spatial preset referenced by a loaded EQ preset.
    pub(crate) fn load_eq_bound_spatial(&mut self, name: String) -> Task<Message> {
        self.spatial_editor.preset_busy = true;
        self.enqueue_spatial(SpatialCommand::BoundPresetLoad(name));
        Task::none()
    }

    /// Applies a bound spatial preset result asynchronously. A stale binding
    /// must not break the EQ load: keep the current spatial state and surface
    /// the reason in the EQ page's warning line.
    pub(crate) fn apply_eq_bound_spatial_loaded(
        &mut self,
        name: String,
        result: Result<SpatialState, String>,
    ) {
        self.spatial_editor.preset_busy = false;
        match result {
            Ok(state) => {
                self.apply_spatial_state(state, false);
                self.eq_editor.notice = Some(format!("已加载预设，并应用空间绑定「{name}」"));
            }
            Err(error) => {
                self.eq_editor.status = Some(format!(
                    "空间绑定「{name}」未应用：{error}（已保留当前空间配置）"
                ));
            }
        }
    }

    /// Upsert the draft under the name field. `rename` also removes the old
    /// name after the new one is stored, which is what a rename means for the
    /// saved list.
    pub(crate) fn save_eq_preset(&mut self, rename: bool) {
        if !self.eq_ready() {
            return;
        }
        let new_name = self.eq_editor.preset_name.trim().to_string();
        if new_name.is_empty() {
            self.eq_editor.status = Some("均衡: 预设名称不能为空".into());
            return;
        }
        let old_name = self.eq_editor.draft.name.trim().to_string();
        let old_was_saved = self
            .eq_editor
            .config
            .as_ref()
            .is_some_and(|config| config.saved.iter().any(|preset| preset.name == old_name));

        let mut preset = self.eq_editor.draft.clone();
        preset.name = new_name.clone();
        self.enqueue_eq(EqCommand::PresetSave {
            preset,
            new_name,
            rename,
            old_name,
            old_was_saved,
        });
    }

    pub(crate) fn delete_eq_preset(&mut self) {
        if !self.eq_ready() {
            return;
        }
        let name = self.eq_editor.draft.name.trim().to_string();
        let saved = self
            .eq_editor
            .config
            .as_ref()
            .is_some_and(|config| config.saved.iter().any(|preset| preset.name == name));
        if name.is_empty() || !saved {
            self.eq_editor.status = Some("均衡: 当前预设不是已保存的命名预设".into());
            return;
        }

        self.enqueue_eq(EqCommand::PresetDelete { name });
    }

    /// Imports an AutoEQ/APO file. The daemon stores it as the active preset,
    /// so reload the config instead of guessing the result here.
    pub(crate) fn import_eq(&mut self) {
        if !self.eq_ready() {
            return;
        }
        let path = self.eq_editor.import_path.trim().to_string();
        if path.is_empty() {
            self.eq_editor.status = Some("均衡: 请填写导入文件路径".into());
            return;
        }

        self.enqueue_eq(EqCommand::Import(path));
    }

    pub(crate) fn copy_eq_to_b(&mut self) {
        self.eq_editor.slot_b = Some(self.eq_editor.draft.clone());
        self.eq_editor.notice = Some("已复制到 B".into());
    }

    /// A/B switches drafts in memory and previews the target without writing
    /// config.json. Edits after switching still use the normal commit path.
    pub(crate) fn toggle_eq_ab(&mut self) {
        self.commit_eq_if_pending();
        if self.eq_editor.swap_ab() {
            self.send_eq(false);
        }
    }
}
