//! Spatial page actions: load, enable, preview/commit, undo/redo, per-channel
//! EQ edits, crossfeed/matrix controls and asynchronous FIR import.

use iced::Task;
use v1vid_core::api;
use v1vid_core::eq::{FilterKind, MAX_BANDS};
use v1vid_core::spatial::{
    ChannelMode, CrossfeedConfig, CrossfeedPreset, HrtfConfig, HrtfProfile, MatrixConfig,
    SpatialEqBand, SpatialPreset, SpatialState,
};

use crate::app::eq::{freq_from_log, q_from_log};
use crate::app::spatial::{
    MatrixPreset, SPATIAL_HRTF_PATH_INPUT, SPATIAL_IR_PATH_INPUT, SPATIAL_PRESET_NAME_INPUT,
    SpatialChannel, SpatialCurvePress,
};
use crate::app::{App, EqSection, Message, SpatialMessage, View};
use crate::background;

const GAIN_NOTCH: f32 = 0.5;
const Q_NOTCH: f32 = 1.1;
const KEY_OCTAVES: f32 = 1.0 / 12.0;
const Q_MIN: f32 = 0.1;
const Q_MAX: f32 = 10.0;

impl App {
    pub(crate) fn open_spatial(&mut self) -> Task<Message> {
        if self.spatial_editor.loading {
            return Task::none();
        }
        self.spatial_editor.loading = true;
        background::task(
            || api::player_spatial_get().map_err(|error| error.to_string()),
            |result| Message::Spatial(SpatialMessage::Loaded(result)),
        )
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
        match api::player_spatial(enabled) {
            Ok(()) => {
                self.player.spatial_enabled = enabled;
                self.spatial_editor.enabled = enabled;
                self.spatial_editor.ui_error = None;
            }
            Err(error) => {
                self.spatial_editor.ui_error = Some(format!("空间处理: {error}"));
            }
        }
    }

    pub(crate) fn send_spatial(&mut self, persist: bool) {
        if let Err(error) = self.spatial_editor.draft.validate() {
            self.spatial_editor.ui_error = Some(format!("空间处理: {error}"));
            return;
        }
        let enabled = self.spatial_editor.enabled;
        match api::player_spatial_set(&self.spatial_editor.draft, enabled, persist) {
            Ok(()) => {
                self.spatial_editor.ui_error = None;
                self.player.spatial_enabled = enabled;
                if persist && let Some(config) = self.spatial_editor.config.as_mut() {
                    config.enabled = enabled;
                    config.preset = self.spatial_editor.draft.clone();
                }
            }
            Err(error) => {
                self.spatial_editor.ui_error = Some(format!("空间处理: {error}"));
            }
        }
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
    fn edit_spatial_slider(&mut self, edit: impl FnOnce(&mut SpatialPreset)) {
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
    fn change_spatial(&mut self, edit: impl FnOnce(&mut SpatialPreset)) {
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
        if let Ok(state) = api::player_spatial_get() {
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
        let slot = if self.spatial_editor.on_b { "B" } else { "A" };
        self.spatial_editor.notice =
            Some(format!("A/B 已切到 {slot}（仅试听，不写入 config.json）"));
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
        let request = path;
        background::task(
            move || api::player_spatial_ir_load(&request, true).map_err(|error| error.to_string()),
            |result| Message::Spatial(SpatialMessage::IrLoaded(result)),
        )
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
        background::task(
            move || api::player_spatial_hrtf_load(&hrtf, true).map_err(|error| error.to_string()),
            |result| Message::Spatial(SpatialMessage::HrtfLoaded(result)),
        )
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

    fn spatial_select_hrtf_profile(&mut self, profile: HrtfProfile) -> Task<Message> {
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

    fn spatial_toggle_hrtf(&mut self, enabled: bool) -> Task<Message> {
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
        let request = name.clone();
        background::task(
            move || {
                let result = api::player_spatial_preset_load(&request)
                    .map_err(|error| format!("加载空间预设「{request}」失败：{error}"));
                (request, result)
            },
            |(name, result)| Message::Spatial(SpatialMessage::PresetLoaded(name, result)),
        )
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
        let request_name = new_name.clone();
        background::task(
            move || {
                let result = (|| -> Result<(SpatialState, Option<String>), String> {
                    let mut state = api::player_spatial_preset_save(&preset)
                        .map_err(|error| error.to_string())?;
                    let mut warning = None;
                    if let Some(old_name) = delete_old {
                        match api::player_spatial_preset_delete(&old_name) {
                            Ok(updated) => state = updated,
                            Err(error) => {
                                warning = Some(format!("旧名称「{old_name}」删除失败：{error}"));
                            }
                        }
                    }
                    Ok((state, warning))
                })();
                (request_name, rename, result)
            },
            |(name, renamed, result)| {
                Message::Spatial(SpatialMessage::PresetSaved(name, renamed, result))
            },
        )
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
        let request = name.clone();
        background::task(
            move || {
                let result =
                    api::player_spatial_preset_delete(&request).map_err(|error| error.to_string());
                (request, result)
            },
            |(name, result)| Message::Spatial(SpatialMessage::PresetDeleted(name, result)),
        )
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

    pub(crate) fn spatial_edit_band(&mut self, edit: impl FnOnce(&mut SpatialEqBand)) {
        if !self.spatial_ready() {
            return;
        }
        let Some(index) = self.spatial_editor.selected_band else {
            return;
        };
        if self.spatial_editor.channel_bands().get(index).is_none() {
            return;
        }
        if self.spatial_editor.gesture.is_none() {
            self.spatial_editor.gesture = Some(self.spatial_editor.draft.clone());
        }
        if let Some(bands) = self.spatial_editor.channel_bands_mut()
            && let Some(band) = bands.get_mut(index)
        {
            edit(band);
        }
        self.spatial_editor.dirty = true;
        self.spatial_editor.preview_pending = true;
        self.spatial_editor.touch();
    }

    pub(crate) fn spatial_curve_press(&mut self, hit: Option<usize>, freq: f32, gain: f32) {
        if !self.spatial_ready() || self.spatial_editor.draft.channel_mode == ChannelMode::Matrix {
            return;
        }
        self.spatial_editor.gesture = Some(self.spatial_editor.draft.clone());
        let channel = self.spatial_editor.channel;
        self.spatial_editor.curve_press = Some(SpatialCurvePress {
            selected: self.spatial_editor.selected_band,
            channel,
        });
        if let Some(index) = hit {
            self.select_spatial_band(index);
            self.spatial_move_selected_band(freq, gain);
            return;
        }
        let count = self.spatial_editor.channel_bands().len();
        if count >= MAX_BANDS {
            self.spatial_replace_nearest_band(freq, gain);
        } else {
            self.spatial_insert_band(freq, gain);
        }
        self.spatial_editor.preview_pending = true;
        self.spatial_editor.touch();
    }

    pub(crate) fn spatial_cancel_curve_press(&mut self) {
        let Some(press) = self.spatial_editor.curve_press.take() else {
            return;
        };
        let Some(origin) = self.spatial_editor.gesture.take() else {
            return;
        };
        self.spatial_editor.draft = origin;
        self.spatial_editor.channel = press.channel;
        self.spatial_editor.selected_band = press.selected;
        self.spatial_editor.clamp_selection();
        self.spatial_editor.dirty = false;
        self.spatial_editor.preview_pending = false;
        self.spatial_editor.touch();
        self.send_spatial(true);
    }

    pub(crate) fn spatial_move_selected_band(&mut self, freq: f32, gain: f32) {
        if !self.spatial_ready() {
            return;
        }
        let Some(press) = self.spatial_editor.curve_press else {
            return;
        };
        if press.channel != self.spatial_editor.channel {
            return;
        }
        let Some(previous) = self
            .spatial_editor
            .selected_band
            .and_then(|index| self.spatial_editor.channel_bands().get(index))
            .map(|band| band.freq)
        else {
            return;
        };
        self.spatial_edit_band(|band| {
            band.freq = freq.clamp(crate::app::eq::MIN_FREQ, crate::app::eq::MAX_FREQ);
            band.gain_db = gain.clamp(-24.0, 24.0);
        });
        self.spatial_editor.settle_selected(previous);
    }

    fn spatial_new_band(&self, freq: f32, gain: f32) -> SpatialEqBand {
        match self
            .spatial_editor
            .selected_band
            .and_then(|index| self.spatial_editor.channel_bands().get(index))
        {
            Some(template) => SpatialEqBand {
                kind: template.kind,
                freq,
                gain_db: gain,
                q: template.q,
                enabled: true,
            },
            None => SpatialEqBand::peaking(freq, gain, 1.4),
        }
    }

    pub(crate) fn spatial_insert_band(&mut self, freq: f32, gain: f32) {
        let band = self.spatial_new_band(freq, gain);
        let appended = self.spatial_editor.channel_bands().len();
        if self.spatial_editor.insert_band(appended, band).is_none() {
            return;
        }
        self.spatial_editor.settle_selected(f32::INFINITY);
    }

    fn spatial_replace_nearest_band(&mut self, freq: f32, gain: f32) {
        let Some(index) = self.spatial_editor.nearest_band_index(freq) else {
            return;
        };
        let Some(previous) = self
            .spatial_editor
            .channel_bands()
            .get(index)
            .map(|band| band.freq)
        else {
            return;
        };
        let band = SpatialEqBand {
            kind: self
                .spatial_editor
                .channel_bands()
                .get(index)
                .map(|template| template.kind)
                .unwrap_or(FilterKind::Peaking),
            freq,
            gain_db: gain,
            q: self
                .spatial_editor
                .channel_bands()
                .get(index)
                .map(|template| template.q)
                .unwrap_or(1.4),
            enabled: true,
        };
        if let Some(bands) = self.spatial_editor.channel_bands_mut()
            && let Some(slot) = bands.get_mut(index)
        {
            *slot = band;
        }
        self.spatial_editor.selected_band = Some(index);
        self.spatial_editor.settle_selected(previous);
        self.spatial_editor.notice = Some(format!("已替换第 {} 段", index + 1));
    }

    pub(crate) fn spatial_add_band(&mut self) {
        if !self.spatial_ready() || self.spatial_editor.channel_bands().len() >= MAX_BANDS {
            return;
        }
        let snapshot = self.spatial_editor.draft.clone();
        self.spatial_insert_band(1_000.0, 0.0);
        self.spatial_editor.push_undo(snapshot);
        self.spatial_editor.settle();
        self.send_spatial(true);
    }

    pub(crate) fn spatial_remove_band(&mut self) {
        if !self.spatial_ready() {
            return;
        }
        let count = self.spatial_editor.channel_bands().len();
        if count == 0 {
            return;
        }
        let Some(index) = self.spatial_editor.selected_band else {
            return;
        };
        let snapshot = self.spatial_editor.draft.clone();
        if !self.spatial_editor.remove_band(index) {
            return;
        }
        self.spatial_editor.push_undo(snapshot);
        self.spatial_editor.settle();
        self.send_spatial(true);
    }

    pub(crate) fn spatial_step_band(
        &mut self,
        index: usize,
        change: impl FnOnce(&mut SpatialEqBand),
    ) {
        if !self.spatial_ready() || index >= self.spatial_editor.channel_bands().len() {
            return;
        }
        self.spatial_editor.selected_band = Some(index);
        let snapshot = self.spatial_editor.draft.clone();
        let previous = self.spatial_editor.channel_bands()[index].freq;
        if let Some(bands) = self.spatial_editor.channel_bands_mut()
            && let Some(band) = bands.get_mut(index)
        {
            change(band);
        }
        if self.spatial_editor.draft == snapshot {
            return;
        }
        self.spatial_editor.push_undo(snapshot);
        self.spatial_editor.settle_selected(previous);
        self.spatial_editor.settle();
        self.send_spatial(true);
    }

    pub(crate) fn spatial_nudge_key(&mut self, key: iced::keyboard::key::Named) {
        if self.spatial_editor.text_focused || !self.spatial_ready() {
            return;
        }
        let Some(previous) = self
            .spatial_editor
            .selected_band
            .and_then(|index| self.spatial_editor.channel_bands().get(index))
            .map(|band| band.freq)
        else {
            return;
        };
        let (octaves, gain_steps) = match key {
            iced::keyboard::key::Named::ArrowLeft => (-KEY_OCTAVES, 0.0),
            iced::keyboard::key::Named::ArrowRight => (KEY_OCTAVES, 0.0),
            iced::keyboard::key::Named::ArrowUp => (0.0, 1.0),
            iced::keyboard::key::Named::ArrowDown => (0.0, -1.0),
            _ => return,
        };
        self.spatial_edit_band(|band| {
            band.freq = (band.freq * 2f32.powf(octaves))
                .clamp(crate::app::eq::MIN_FREQ, crate::app::eq::MAX_FREQ);
            band.gain_db = (band.gain_db + GAIN_NOTCH * gain_steps).clamp(-24.0, 24.0);
        });
        self.spatial_editor.settle_selected(previous);
    }

    pub(crate) fn spatial_end_nudge(&mut self) {
        if self.spatial_editor.curve_press.is_none() {
            self.commit_spatial_if_pending();
        }
    }

    pub(crate) fn select_spatial_band(&mut self, index: usize) {
        if index >= self.spatial_editor.channel_bands().len() {
            return;
        }
        self.spatial_editor.selected_band = Some(index);
        self.spatial_editor.touch();
    }

    pub(crate) fn update_spatial(&mut self, message: SpatialMessage) -> Task<Message> {
        match message {
            SpatialMessage::Loaded(result) => self.apply_spatial_loaded(result),
            SpatialMessage::Enable(enabled) => self.set_spatial_enabled(enabled),
            SpatialMessage::ToggleAdvanced => {
                self.spatial_editor.advanced = !self.spatial_editor.advanced;
                self.spatial_editor.touch();
            }
            SpatialMessage::Refresh => {
                self.commit_spatial_if_pending();
                return self.open_spatial();
            }
            SpatialMessage::Reset => self.reset_spatial(),
            SpatialMessage::CopyToB => self.spatial_copy_to_b(),
            SpatialMessage::ToggleAB => self.spatial_toggle_ab(),
            SpatialMessage::Undo => self.spatial_undo(),
            SpatialMessage::Redo => self.spatial_redo(),
            SpatialMessage::Commit => self.commit_spatial(),
            SpatialMessage::PreviewTick => self.preview_spatial(),
            SpatialMessage::ToggleEnhance(enabled) => {
                self.change_spatial(|preset| preset.enhance_enabled = enabled);
            }
            SpatialMessage::Width(value) => {
                self.edit_spatial_slider(|preset| preset.width = value.clamp(0.0, 2.0));
            }
            SpatialMessage::Balance(value) => {
                self.edit_spatial_slider(|preset| preset.balance = value.clamp(-1.0, 1.0));
            }
            SpatialMessage::BassEnabled(enabled) => {
                self.change_spatial(|preset| preset.bass_mono.enabled = enabled);
            }
            SpatialMessage::BassFreq(value) => {
                self.edit_spatial_slider(|preset| {
                    preset.bass_mono.freq_hz = value.clamp(20.0, 500.0);
                });
            }
            SpatialMessage::CrossfeedPreset(preset) => {
                if self.spatial_editor.draft.crossfeed.preset != preset {
                    self.change_spatial(|spatial| {
                        spatial.crossfeed = CrossfeedConfig::with_preset(preset);
                    });
                }
            }
            SpatialMessage::CrossfeedCutoff(value) => {
                self.edit_spatial_slider(|spatial| {
                    spatial.crossfeed.preset = CrossfeedPreset::Custom;
                    spatial.crossfeed.cutoff_hz = value.clamp(100.0, 3_000.0);
                });
            }
            SpatialMessage::CrossfeedDelay(value) => {
                self.edit_spatial_slider(|spatial| {
                    spatial.crossfeed.preset = CrossfeedPreset::Custom;
                    spatial.crossfeed.delay_ms = value.clamp(0.05, 2.0);
                });
            }
            SpatialMessage::CrossfeedGain(value) => {
                self.edit_spatial_slider(|spatial| {
                    spatial.crossfeed.preset = CrossfeedPreset::Custom;
                    spatial.crossfeed.cross_gain = value.clamp(0.0, 0.8);
                });
            }
            SpatialMessage::CrossfeedDirectGain(value) => {
                self.edit_spatial_slider(|spatial| {
                    spatial.crossfeed.preset = CrossfeedPreset::Custom;
                    spatial.crossfeed.direct_gain_comp = value.clamp(0.0, 1.5);
                });
            }
            SpatialMessage::ConvolutionEnabled(enabled) => {
                let current = self
                    .spatial_editor
                    .convolution()
                    .is_some_and(|convolution| convolution.enabled);
                if current != enabled {
                    self.change_spatial(|preset| {
                        preset
                            .convolution
                            .get_or_insert_with(Default::default)
                            .enabled = enabled;
                    });
                }
            }
            SpatialMessage::ConvolutionMix(value) => {
                self.edit_spatial_slider(|preset| {
                    preset.convolution.get_or_insert_with(Default::default).mix =
                        value.clamp(0.0, 1.0);
                });
            }
            SpatialMessage::ConvolutionPreamp(value) => {
                self.edit_spatial_slider(|preset| {
                    preset
                        .convolution
                        .get_or_insert_with(Default::default)
                        .preamp_db = value.clamp(-60.0, 24.0);
                });
            }
            SpatialMessage::ConvolutionPreDelay(value) => {
                self.edit_spatial_slider(|preset| {
                    preset
                        .convolution
                        .get_or_insert_with(Default::default)
                        .pre_delay_ms = value.clamp(0.0, 100.0);
                });
            }
            SpatialMessage::ConvolutionNormalize(enabled) => {
                self.change_spatial(|preset| {
                    preset
                        .convolution
                        .get_or_insert_with(Default::default)
                        .normalize = enabled;
                });
            }
            SpatialMessage::ConvolutionChannelMode(mode) => {
                self.change_spatial(|preset| {
                    preset
                        .convolution
                        .get_or_insert_with(Default::default)
                        .channel_mode = mode;
                });
            }
            SpatialMessage::IrPathChanged(path) => self.spatial_set_ir_path(path),
            SpatialMessage::ImportIr => return self.spatial_import_ir(),
            SpatialMessage::IrLoaded(result) => self.apply_spatial_ir_loaded(result),
            SpatialMessage::ClearIr => return self.clear_spatial_ir(),
            SpatialMessage::HrtfEnabled(enabled) => return self.spatial_toggle_hrtf(enabled),
            SpatialMessage::HrtfProfile(profile) => {
                return self.spatial_select_hrtf_profile(profile);
            }
            SpatialMessage::HrtfPathChanged(path) => self.spatial_set_hrtf_path(path),
            SpatialMessage::ImportHrtf => return self.spatial_import_hrtf(),
            SpatialMessage::HrtfLoaded(result) => self.apply_spatial_hrtf_loaded(result),
            SpatialMessage::HrtfMix(value) => {
                self.edit_spatial_slider(|preset| {
                    preset.hrtf.get_or_insert_with(Default::default).mix = value.clamp(0.0, 1.0);
                });
            }
            SpatialMessage::HrtfPreamp(value) => {
                self.edit_spatial_slider(|preset| {
                    preset.hrtf.get_or_insert_with(Default::default).preamp_db =
                        value.clamp(-24.0, 24.0);
                });
            }
            SpatialMessage::HrtfAngle(value) => {
                self.edit_spatial_slider(|preset| {
                    preset
                        .hrtf
                        .get_or_insert_with(Default::default)
                        .speaker_angle_deg = value.clamp(0.0, 90.0);
                });
            }
            SpatialMessage::HrtfElevation(value) => {
                self.edit_spatial_slider(|preset| {
                    preset
                        .hrtf
                        .get_or_insert_with(Default::default)
                        .elevation_deg = value.clamp(-40.0, 40.0);
                });
            }
            SpatialMessage::PresetNameChanged(name) => self.spatial_set_preset_name(name),
            SpatialMessage::LoadPreset(name) => return self.spatial_load_preset(name),
            SpatialMessage::PresetLoaded(name, result) => {
                self.apply_spatial_preset_loaded(name, result);
            }
            SpatialMessage::SavePreset => return self.spatial_save_preset(false),
            SpatialMessage::RenamePreset => return self.spatial_save_preset(true),
            SpatialMessage::PresetSaved(name, renamed, result) => {
                self.apply_spatial_preset_saved(name, renamed, result);
            }
            SpatialMessage::DeletePreset => return self.spatial_delete_preset(),
            SpatialMessage::PresetDeleted(name, result) => {
                self.apply_spatial_preset_deleted(name, result);
            }
            SpatialMessage::ChannelMode(mode) => {
                self.change_spatial(|preset| preset.channel_mode = mode);
                self.spatial_editor.sync_channel_mode();
                self.spatial_editor.touch();
            }
            SpatialMessage::MatrixPreset(matrix) => {
                let values = match matrix {
                    MatrixPreset::Identity => MatrixConfig::default(),
                    MatrixPreset::Swap => MatrixConfig {
                        ll: 0.0,
                        lr: 1.0,
                        rl: 1.0,
                        rr: 0.0,
                    },
                    MatrixPreset::Mono => MatrixConfig {
                        ll: 0.5,
                        lr: 0.5,
                        rl: 0.5,
                        rr: 0.5,
                    },
                };
                self.change_spatial(|preset| {
                    preset.channel_mode = ChannelMode::Matrix;
                    preset.matrix = values;
                });
                self.spatial_editor.sync_channel_mode();
            }
            SpatialMessage::MatrixLl(value) => {
                self.edit_spatial_slider(|preset| {
                    preset.channel_mode = ChannelMode::Matrix;
                    preset.matrix.ll = value.clamp(-2.0, 2.0);
                });
            }
            SpatialMessage::MatrixLr(value) => {
                self.edit_spatial_slider(|preset| {
                    preset.channel_mode = ChannelMode::Matrix;
                    preset.matrix.lr = value.clamp(-2.0, 2.0);
                });
            }
            SpatialMessage::MatrixRl(value) => {
                self.edit_spatial_slider(|preset| {
                    preset.channel_mode = ChannelMode::Matrix;
                    preset.matrix.rl = value.clamp(-2.0, 2.0);
                });
            }
            SpatialMessage::MatrixRr(value) => {
                self.edit_spatial_slider(|preset| {
                    preset.channel_mode = ChannelMode::Matrix;
                    preset.matrix.rr = value.clamp(-2.0, 2.0);
                });
            }
            SpatialMessage::SelectChannel(channel) => {
                self.spatial_editor.select_channel(channel);
            }
            SpatialMessage::SelectBand(index) => self.select_spatial_band(index),
            SpatialMessage::ToggleBand(index) => {
                if !self.spatial_ready() {
                    return Task::none();
                }
                let Some(enabled) = self
                    .spatial_editor
                    .channel_bands()
                    .get(index)
                    .map(|band| band.enabled)
                else {
                    return Task::none();
                };
                let snapshot = self.spatial_editor.draft.clone();
                if let Some(bands) = self.spatial_editor.channel_bands_mut()
                    && let Some(band) = bands.get_mut(index)
                {
                    band.enabled = !enabled;
                }
                self.spatial_editor.selected_band = Some(index);
                self.spatial_editor.push_undo(snapshot);
                self.spatial_editor.settle();
                self.send_spatial(true);
            }
            SpatialMessage::AddBand => self.spatial_add_band(),
            SpatialMessage::RemoveBand => self.spatial_remove_band(),
            SpatialMessage::BandKind(kind) => {
                let Some(index) = self.spatial_editor.selected_band else {
                    return Task::none();
                };
                if self
                    .spatial_editor
                    .channel_bands()
                    .get(index)
                    .is_none_or(|band| band.kind == kind)
                {
                    return Task::none();
                }
                let snapshot = self.spatial_editor.draft.clone();
                if let Some(bands) = self.spatial_editor.channel_bands_mut()
                    && let Some(band) = bands.get_mut(index)
                {
                    band.kind = kind;
                }
                self.spatial_editor.push_undo(snapshot);
                self.spatial_editor.settle();
                self.send_spatial(true);
            }
            SpatialMessage::BandGain(value) => {
                self.spatial_edit_band(|band| band.gain_db = value.clamp(-24.0, 24.0));
            }
            SpatialMessage::BandFreq(log) => {
                let freq = freq_from_log(log);
                let previous = self
                    .spatial_editor
                    .selected_band
                    .and_then(|index| self.spatial_editor.channel_bands().get(index))
                    .map(|band| band.freq);
                self.spatial_edit_band(|band| band.freq = freq);
                if let Some(previous) = previous {
                    self.spatial_editor.settle_selected(previous);
                }
            }
            SpatialMessage::BandQ(log) => {
                let q = q_from_log(log);
                self.spatial_edit_band(|band| band.q = q);
            }
            SpatialMessage::CurvePress(hit, freq, gain) => {
                self.spatial_curve_press(hit, freq, gain);
            }
            SpatialMessage::CurveDrag(freq, gain) => {
                self.spatial_move_selected_band(freq, gain);
            }
            SpatialMessage::WheelQ(index, steps) => {
                if steps != 0.0 {
                    self.spatial_step_band(index, |band| {
                        band.q = (band.q * Q_NOTCH.powf(steps)).clamp(Q_MIN, Q_MAX);
                    });
                }
            }
            SpatialMessage::WheelGain(index, steps) => {
                if steps != 0.0 {
                    self.spatial_step_band(index, |band| {
                        band.gain_db = (band.gain_db + GAIN_NOTCH * steps).clamp(-24.0, 24.0);
                    });
                }
            }
            SpatialMessage::View(x, y) => self.spatial_editor.set_view((x, y)),
            SpatialMessage::ResetView => self.spatial_editor.reset_view(),
            SpatialMessage::NudgeKey(key) => {
                if self.view == View::Eq && self.eq_section == EqSection::Spatial {
                    self.spatial_nudge_key(key);
                }
            }
            SpatialMessage::NudgeRelease => self.spatial_end_nudge(),
            SpatialMessage::PointerPressed => {
                if self.view == View::Eq && self.eq_section == EqSection::Spatial {
                    return iced::widget::operation::is_focused(SPATIAL_PRESET_NAME_INPUT).then(
                        |name_focused| {
                            iced::widget::operation::is_focused(SPATIAL_IR_PATH_INPUT).then(
                                move |ir_focused| {
                                    iced::widget::operation::is_focused(SPATIAL_HRTF_PATH_INPUT)
                                        .map(move |hrtf_focused| {
                                            Message::Spatial(SpatialMessage::FocusChecked(
                                                name_focused || ir_focused || hrtf_focused,
                                            ))
                                        })
                                },
                            )
                        },
                    );
                }
            }
            SpatialMessage::FocusChecked(focused) => {
                self.spatial_editor.text_focused = focused;
            }
            SpatialMessage::CancelPress => self.spatial_cancel_curve_press(),
        }
        Task::none()
    }
}
