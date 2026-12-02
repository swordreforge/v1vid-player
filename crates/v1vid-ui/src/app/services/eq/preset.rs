//! Named preset save/rename/delete, AutoEQ import and the A/B pair.

use v1vid_core::api;

use super::super::super::App;

impl App {
    pub(crate) fn set_eq_preset_name(&mut self, name: String) {
        self.eq_editor.preset_name = name;
    }

    pub(crate) fn set_eq_import_path(&mut self, path: String) {
        self.eq_editor.import_path = path;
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
        let config = match api::player_eq_preset_save(&preset) {
            Ok(config) => config,
            Err(error) => {
                self.eq_editor.status = Some(format!("均衡: {error}"));
                return;
            }
        };
        self.merge_saved(config);

        if rename && old_name != new_name && old_was_saved {
            match api::player_eq_preset_delete(&old_name) {
                Ok(config) => self.merge_saved(config),
                Err(error) => {
                    self.eq_editor.status = Some(format!("均衡: 旧名称删除失败: {error}"));
                }
            }
        }

        self.eq_editor.draft.name = new_name.clone();
        self.eq_editor.preset_name = new_name;
        self.eq_editor.settle();
        self.send_eq(true);
        self.eq_editor.notice = Some(if rename {
            "已重命名".into()
        } else {
            "已保存预设".into()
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

        match api::player_eq_preset_delete(&name) {
            Ok(config) => {
                self.merge_saved(config);
                self.eq_editor.notice = Some(format!("已删除预设「{name}」"));
            }
            Err(error) => self.eq_editor.status = Some(format!("均衡: {error}")),
        }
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

        match api::player_eq_import(&path) {
            Ok(()) => match api::player_eq_get() {
                Ok(config) => {
                    self.apply_eq_loaded(Ok(config));
                    self.eq_editor.notice = Some("已导入预设".into());
                }
                Err(error) => self.eq_editor.status = Some(format!("均衡: {error}")),
            },
            Err(error) => self.eq_editor.status = Some(format!("均衡: {error}")),
        }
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
