//! FIR impulse-response and HRTF loading actions.

use iced::Task;

use v1vid_core::spatial::{HrtfConfig, HrtfProfile, SpatialState};

use crate::app::ipc_queue::SpatialCommand;
use crate::app::{App, Message};

impl App {
    pub(crate) fn spatial_import_ir(&mut self) -> Task<Message> {
        if !self.spatial_ready() || self.spatial_editor.ir_loading {
            return Task::none();
        }
        let path = self.spatial_editor.ir_path_input.trim().to_string();
        if path.is_empty() {
            self.spatial_editor.ir_error = Some("请输入 IR 文件路径".into());
            return Task::none();
        }
        self.commit_spatial_if_pending();
        self.spatial_editor.ir_loading = true;
        self.spatial_editor.ir_error = None;
        self.spatial_editor.notice = None;
        self.enqueue_spatial(SpatialCommand::IrLoad(path));
        Task::none()
    }

    pub(crate) fn apply_spatial_ir_loaded(&mut self, result: Result<SpatialState, String>) {
        self.spatial_editor.ir_loading = false;
        match result {
            Ok(state) => {
                self.apply_spatial_state(state, false);
                self.spatial_editor.notice = Some("已加载 IR".into());
            }
            Err(error) => {
                // A failed import must not discard the last working IR: only
                // show the error until the next successful import.
                self.spatial_editor.ir_error = Some(error);
            }
        }
    }

    pub(crate) fn clear_spatial_ir(&mut self) -> Task<Message> {
        if !self.spatial_ready() {
            return Task::none();
        }
        let snapshot = self.spatial_editor.draft.clone();
        if let Some(convolution) = self.spatial_editor.draft.convolution.as_mut() {
            convolution.enabled = false;
            convolution.ir_path.clear();
        }
        if snapshot != self.spatial_editor.draft {
            self.spatial_editor.push_undo(snapshot);
            self.spatial_editor.settle();
            self.send_spatial(true);
        }
        self.spatial_editor.ir_path_input.clear();
        self.spatial_editor.ir_error = None;
        self.spatial_editor.ir_touch();
        self.open_spatial()
    }

    pub(crate) fn spatial_set_ir_path(&mut self, path: String) {
        self.spatial_editor.ir_path_input = path;
        self.spatial_editor.ir_error = None;
    }

    pub(crate) fn spatial_set_hrtf_path(&mut self, path: String) {
        self.spatial_editor.hrtf_path_input = path;
        self.spatial_editor.hrtf_error = None;
    }

    /// Starts loading a built-in or custom HRTF on a worker. The candidate is
    /// built from the current draft, validated locally, and only installed by
    /// the daemon if parsing/resampling succeeds; failures keep the old config.
    fn spatial_load_hrtf(&mut self, edit: impl FnOnce(&mut HrtfConfig)) -> Task<Message> {
        if !self.spatial_ready() || self.spatial_editor.hrtf_loading {
            return Task::none();
        }
        self.commit_spatial_if_pending();
        let mut hrtf = self.spatial_editor.draft.hrtf.clone().unwrap_or_default();
        edit(&mut hrtf);
        hrtf.enabled = true;
        if let Err(error) = hrtf.validate() {
            self.spatial_editor.hrtf_error = Some(format!("HRTF 配置无效：{error}"));
            return Task::none();
        }
        self.spatial_editor.hrtf_loading = true;
        self.spatial_editor.hrtf_error = None;
        self.spatial_editor.notice = None;
        self.enqueue_spatial(SpatialCommand::HrtfLoad(hrtf));
        Task::none()
    }

    pub(crate) fn spatial_import_hrtf(&mut self) -> Task<Message> {
        if !self.spatial_ready() || self.spatial_editor.hrtf_loading {
            return Task::none();
        }
        let path = self.spatial_editor.hrtf_path_input.trim().to_string();
        if path.is_empty() {
            self.spatial_editor.hrtf_error = Some("请输入 SOFA 文件路径".into());
            return Task::none();
        }
        self.spatial_load_hrtf(move |hrtf| {
            hrtf.profile = HrtfProfile::Custom;
            hrtf.sofa_path = path;
        })
    }

    pub(crate) fn apply_spatial_hrtf_loaded(&mut self, result: Result<SpatialState, String>) {
        self.spatial_editor.hrtf_loading = false;
        match result {
            Ok(state) => {
                self.apply_spatial_state(state, false);
                self.spatial_editor.notice = Some("已加载 HRTF".into());
            }
            Err(error) => {
                // Keep the previous working HRTF/config; the candidate was
                // never persisted by the daemon.
                self.spatial_editor.hrtf_error = Some(error);
            }
        }
    }

    pub(super) fn spatial_select_hrtf_profile(&mut self, profile: HrtfProfile) -> Task<Message> {
        if !self.spatial_ready() || self.spatial_editor.hrtf_loading {
            return Task::none();
        }
        let enabled = self
            .spatial_editor
            .draft
            .hrtf
            .as_ref()
            .is_some_and(|hrtf| hrtf.enabled);
        if profile == HrtfProfile::Custom || !enabled {
            self.change_spatial(|preset| {
                preset.hrtf.get_or_insert_with(Default::default).profile = profile;
            });
            if profile == HrtfProfile::Custom {
                // The old template belongs to another source key; wait for an
                // explicit SOFA import before claiming it is loaded.
                self.spatial_editor.status.hrtf_loaded = false;
                self.spatial_editor.status.hrtf_info = None;
                self.spatial_editor.status.hrtf_error = None;
                self.spatial_editor.hrtf_touch();
            }
            return Task::none();
        }
        self.spatial_load_hrtf(move |hrtf| hrtf.profile = profile)
    }

    pub(super) fn spatial_toggle_hrtf(&mut self, enabled: bool) -> Task<Message> {
        if !self.spatial_ready() || self.spatial_editor.hrtf_loading {
            return Task::none();
        }
        if enabled {
            return self.spatial_load_hrtf(|_| {});
        }
        self.change_spatial(|preset| {
            if let Some(hrtf) = preset.hrtf.as_mut() {
                hrtf.enabled = false;
            }
        });
        self.spatial_editor.status.hrtf_loaded = false;
        self.spatial_editor.status.hrtf_info = None;
        self.spatial_editor.status.hrtf_error = None;
        self.spatial_editor.hrtf_touch();
        self.spatial_editor.touch();
        Task::none()
    }
}
