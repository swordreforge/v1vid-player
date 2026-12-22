//! Serialized background queues for interactive daemon writes.
//!
//! The UI thread never waits on a write IPC call: commands are queued per
//! subsystem, one runs at a time on a worker, and the result comes back as a
//! message. High-frequency slider previews replace the last queued preview
//! instead of piling up. The queues are separate so a slow Spatial IR/HRTF
//! load cannot block volume or playback commands.

use std::collections::VecDeque;

use iced::Task;

use v1vid_core::api;
use v1vid_core::eq::{EqConfig, EqPreset};
use v1vid_core::model::{DsdMode, LoopMode, NoticeLevel, ReplayGainMode};
use v1vid_core::spatial::{CrossfeedPreset, HrtfConfig, SpatialPreset, SpatialState};

use crate::app::{App, Message};
use crate::background;

pub(crate) struct PendingQueue<T> {
    in_flight: bool,
    pending: VecDeque<T>,
}

impl<T> Default for PendingQueue<T> {
    fn default() -> Self {
        Self {
            in_flight: false,
            pending: VecDeque::new(),
        }
    }
}

impl<T> PendingQueue<T> {
    fn push_back(&mut self, value: T) {
        self.pending.push_back(value);
    }

    fn back_mut(&mut self) -> Option<&mut T> {
        self.pending.back_mut()
    }

    fn take_next(&mut self) -> Option<T> {
        if self.in_flight {
            return None;
        }
        let value = self.pending.pop_front()?;
        self.in_flight = true;
        Some(value)
    }

    fn finish(&mut self) {
        self.in_flight = false;
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.pending.len()
    }
}

pub(crate) enum ControlCommand {
    PlayQueue {
        paths: Vec<String>,
        index: usize,
        clear_status: bool,
    },
    Next,
    Previous,
    Seek(u64),
    PauseResume(bool),
    Stop,
    Loop(LoopMode),
    Crossfade(u64),
    Dsd(DsdMode),
    EqToggle(bool),
    Loudness(bool),
    LoudnessAmount(f32),
    ReplayGain(ReplayGainMode),
    Crossfeed(CrossfeedPreset),
    VolumePreview(f32),
    VolumeCommit(f32),
    JumpQueue(usize),
    PlayPlaylist {
        id: i64,
        index: usize,
    },
    PlaylistAddCurrent {
        id: i64,
        path: String,
    },
    PlaylistCreateAndAdd {
        name: String,
        track_path: Option<String>,
    },
    DrawerPlaylistCreate(String),
    PlaylistRemoveItem {
        id: i64,
        path: String,
    },
    PlaylistSaveQueue(String),
    PlaylistDelete(i64),
    MetingUrlSet(String),
    RootAdd(String),
    RootRemove(String),
    StrictCoversSet {
        enabled: bool,
        changed: bool,
    },
    FrontendSurface {
        surface: &'static str,
        report_error: bool,
    },
    RestartUi,
}

impl ControlCommand {
    fn run(self) -> ControlOutcome {
        use ControlCommand as C;
        use ControlOutcome as O;
        match self {
            C::PlayQueue {
                paths,
                index,
                clear_status,
            } => O::PlayQueue {
                clear_status,
                result: api::player_play_queue(&paths, index).map_err(|error| error.to_string()),
            },
            C::Next => O::Next(api::player_next().map_err(|error| error.to_string())),
            C::Previous => O::Previous(api::player_previous().map_err(|error| error.to_string())),
            C::Seek(target) => O::Seek(api::player_seek(target).map_err(|error| error.to_string())),
            C::PauseResume(pause) => {
                let result = if pause {
                    api::player_pause()
                } else {
                    api::player_resume()
                };
                O::PauseResume(result.map_err(|error| error.to_string()))
            }
            C::Stop => O::Stop(api::player_stop().map_err(|error| error.to_string())),
            C::Loop(mode) => O::Loop {
                mode,
                result: api::player_loop(mode).map_err(|error| error.to_string()),
            },
            C::Crossfade(ms) => O::Crossfade {
                ms,
                result: api::player_crossfade(ms).map_err(|error| error.to_string()),
            },
            C::Dsd(mode) => O::Dsd {
                mode,
                result: api::player_dsd(mode).map_err(|error| error.to_string()),
            },
            C::EqToggle(enabled) => O::EqToggle {
                enabled,
                result: api::player_eq(enabled).map_err(|error| error.to_string()),
            },
            C::Loudness(enabled) => O::Loudness {
                enabled,
                result: api::player_loudness(enabled).map_err(|error| error.to_string()),
            },
            C::LoudnessAmount(amount) => O::LoudnessAmount {
                amount,
                result: api::player_loudness_amount(amount).map_err(|error| error.to_string()),
            },
            C::ReplayGain(mode) => O::ReplayGain {
                mode,
                result: api::player_replaygain(mode).map_err(|error| error.to_string()),
            },
            C::Crossfeed(mode) => O::Crossfeed {
                mode,
                result: api::player_crossfeed(mode).map_err(|error| error.to_string()),
            },
            C::VolumePreview(volume) => O::VolumePreview(
                api::player_volume_preview(volume).map_err(|error| error.to_string()),
            ),
            C::VolumeCommit(volume) => {
                O::VolumeCommit(api::player_volume(volume).map_err(|error| error.to_string()))
            }
            C::JumpQueue(index) => O::JumpQueue(
                api::player_jump(index)
                    .map(|_| ())
                    .map_err(|error| error.to_string()),
            ),
            C::PlayPlaylist { id, index } => {
                O::PlayPlaylist(api::playlist_play(id, index).map_err(|error| error.to_string()))
            }
            C::PlaylistAddCurrent { id, path } => O::PlaylistAddCurrent(
                api::playlist_add_item(id, &path).map_err(|error| error.to_string()),
            ),
            C::PlaylistCreateAndAdd { name, track_path } => O::PlaylistCreatedAndAdd {
                track_path,
                result: api::playlist_create(&name)
                    .map(|created| created.id)
                    .map_err(|error| error.to_string()),
            },
            C::DrawerPlaylistCreate(name) => O::DrawerPlaylistCreated(
                api::playlist_create(&name)
                    .map(|_| ())
                    .map_err(|error| error.to_string()),
            ),
            C::PlaylistRemoveItem { id, path } => O::PlaylistRemoveItem {
                id,
                result: api::playlist_remove_item(id, &path)
                    .map(|_| ())
                    .map_err(|error| error.to_string()),
            },
            C::PlaylistSaveQueue(name) => O::PlaylistSaveQueue(
                api::playlist_save_queue(&name)
                    .map(|_| ())
                    .map_err(|error| error.to_string()),
            ),
            C::PlaylistDelete(id) => O::PlaylistDelete {
                id,
                result: api::playlist_delete(id)
                    .map(|_| ())
                    .map_err(|error| error.to_string()),
            },
            C::MetingUrlSet(url) => O::MetingUrlSet {
                result: api::lyrics_meting_set(&url).map_err(|error| error.to_string()),
                url,
            },
            C::RootAdd(path) => O::RootAdded {
                result: api::library_roots_add(&path).map_err(|error| error.to_string()),
                path,
            },
            C::RootRemove(path) => O::RootRemoved {
                result: api::library_roots_remove(&path).map_err(|error| error.to_string()),
                path,
            },
            C::StrictCoversSet { enabled, changed } => O::StrictCoversSet {
                changed,
                result: api::library_covers_set(enabled).map_err(|error| error.to_string()),
            },
            C::FrontendSurface {
                surface,
                report_error,
            } => O::FrontendSurface {
                report_error,
                result: api::frontend_request_surface(surface).map_err(|error| error.to_string()),
            },
            C::RestartUi => O::RestartUi(
                api::frontend_set(None, None, true, true).map_err(|error| error.to_string()),
            ),
        }
    }
}

#[derive(Debug, Clone)]
pub enum ControlOutcome {
    PlayQueue {
        clear_status: bool,
        result: Result<(), String>,
    },
    Next(Result<(), String>),
    Previous(Result<(), String>),
    Seek(Result<(), String>),
    PauseResume(Result<(), String>),
    Stop(Result<(), String>),
    Loop {
        mode: LoopMode,
        result: Result<(), String>,
    },
    Crossfade {
        ms: u64,
        result: Result<(), String>,
    },
    Dsd {
        mode: DsdMode,
        result: Result<(), String>,
    },
    EqToggle {
        enabled: bool,
        result: Result<(), String>,
    },
    Loudness {
        enabled: bool,
        result: Result<(), String>,
    },
    LoudnessAmount {
        amount: f32,
        result: Result<(), String>,
    },
    ReplayGain {
        mode: ReplayGainMode,
        result: Result<(), String>,
    },
    Crossfeed {
        mode: CrossfeedPreset,
        result: Result<(), String>,
    },
    VolumePreview(Result<(), String>),
    VolumeCommit(Result<(), String>),
    JumpQueue(Result<(), String>),
    PlayPlaylist(Result<(), String>),
    PlaylistAddCurrent(Result<(), String>),
    PlaylistCreatedAndAdd {
        track_path: Option<String>,
        result: Result<i64, String>,
    },
    DrawerPlaylistCreated(Result<(), String>),
    PlaylistRemoveItem {
        id: i64,
        result: Result<(), String>,
    },
    PlaylistSaveQueue(Result<(), String>),
    PlaylistDelete {
        id: i64,
        result: Result<(), String>,
    },
    MetingUrlSet {
        url: String,
        result: Result<(), String>,
    },
    RootAdded {
        path: String,
        result: Result<Vec<String>, String>,
    },
    RootRemoved {
        path: String,
        result: Result<Vec<String>, String>,
    },
    StrictCoversSet {
        changed: bool,
        result: Result<bool, String>,
    },
    FrontendSurface {
        report_error: bool,
        result: Result<(), String>,
    },
    RestartUi(Result<(), String>),
}

pub(crate) enum EqCommand {
    Get,
    SetEnabled(bool),
    Preview {
        preset: EqPreset,
        enabled: bool,
        preset_name: String,
    },
    Commit {
        draft: EqPreset,
        solo: Option<EqPreset>,
        enabled: bool,
    },
    PresetSave {
        preset: EqPreset,
        new_name: String,
        rename: bool,
        old_name: String,
        old_was_saved: bool,
    },
    PresetDelete {
        name: String,
    },
    Import(String),
}

impl EqCommand {
    fn run(self) -> EqOutcome {
        use EqCommand as C;
        use EqOutcome as O;
        match self {
            C::Get => O::Loaded(api::player_eq_get().map_err(|error| error.to_string())),
            C::SetEnabled(enabled) => O::Enabled {
                enabled,
                result: api::player_eq(enabled).map_err(|error| error.to_string()),
            },
            C::Preview {
                preset,
                enabled,
                preset_name,
            } => O::Preview {
                enabled,
                preset_name,
                result: api::player_eq_set(&preset, enabled, false)
                    .map_err(|error| error.to_string()),
            },
            C::Commit {
                draft,
                solo,
                enabled,
            } => {
                let result =
                    api::player_eq_set(&draft, enabled, true).map_err(|error| error.to_string());
                let solo_result = if result.is_ok() {
                    solo.map(|solo| {
                        api::player_eq_set(&solo, enabled, false).map_err(|error| error.to_string())
                    })
                } else {
                    None
                };
                O::Commit {
                    draft,
                    enabled,
                    solo_result,
                    result,
                }
            }
            C::PresetSave {
                preset,
                new_name,
                rename,
                old_name,
                old_was_saved,
            } => {
                let mut old_error = None;
                let result = api::player_eq_preset_save(&preset)
                    .map_err(|error| error.to_string())
                    .map(|config| {
                        if rename && old_name != new_name && old_was_saved {
                            match api::player_eq_preset_delete(&old_name) {
                                Ok(updated) => updated,
                                Err(error) => {
                                    old_error = Some(format!("均衡: 旧名称删除失败: {error}"));
                                    config
                                }
                            }
                        } else {
                            config
                        }
                    });
                O::PresetSaved {
                    new_name,
                    renamed: rename,
                    old_error,
                    result,
                }
            }
            C::PresetDelete { name } => O::PresetDeleted {
                result: api::player_eq_preset_delete(&name).map_err(|error| error.to_string()),
                name,
            },
            C::Import(path) => {
                let result = api::player_eq_import(&path)
                    .map_err(|error| error.to_string())
                    .and_then(|()| api::player_eq_get().map_err(|error| error.to_string()));
                O::Imported(result)
            }
        }
    }
}

#[derive(Debug, Clone)]
pub enum EqOutcome {
    Loaded(Result<EqConfig, String>),
    Enabled {
        enabled: bool,
        result: Result<(), String>,
    },
    Preview {
        enabled: bool,
        preset_name: String,
        result: Result<(), String>,
    },
    Commit {
        draft: EqPreset,
        enabled: bool,
        solo_result: Option<Result<(), String>>,
        result: Result<(), String>,
    },
    PresetSaved {
        new_name: String,
        renamed: bool,
        old_error: Option<String>,
        result: Result<EqConfig, String>,
    },
    PresetDeleted {
        name: String,
        result: Result<EqConfig, String>,
    },
    Imported(Result<EqConfig, String>),
}

pub(crate) enum SpatialCommand {
    Get,
    SetEnabled(bool),
    Set {
        preset: SpatialPreset,
        enabled: bool,
        persist: bool,
    },
    AbGet,
    BoundPresetLoad(String),
    IrLoad(String),
    HrtfLoad(HrtfConfig),
    PresetLoad(String),
    PresetSave {
        preset: SpatialPreset,
        new_name: String,
        rename: bool,
        delete_old: Option<String>,
    },
    PresetDelete(String),
}

impl SpatialCommand {
    fn run(self) -> SpatialOutcome {
        use SpatialCommand as C;
        use SpatialOutcome as O;
        match self {
            C::Get => O::Loaded(api::player_spatial_get().map_err(|error| error.to_string())),
            C::AbGet => O::AbLoaded(api::player_spatial_get().map_err(|error| error.to_string())),
            C::SetEnabled(enabled) => O::Enabled {
                enabled,
                result: api::player_spatial(enabled).map_err(|error| error.to_string()),
            },
            C::Set {
                preset,
                enabled,
                persist,
            } => {
                let result = api::player_spatial_set(&preset, enabled, persist)
                    .map_err(|error| error.to_string());
                O::Set {
                    preset,
                    enabled,
                    persist,
                    result,
                }
            }
            C::BoundPresetLoad(name) => O::BoundPresetLoaded {
                result: api::player_spatial_preset_load(&name).map_err(|error| error.to_string()),
                name,
            },
            C::IrLoad(path) => O::IrLoaded(
                api::player_spatial_ir_load(&path, true).map_err(|error| error.to_string()),
            ),
            C::HrtfLoad(hrtf) => O::HrtfLoaded(
                api::player_spatial_hrtf_load(&hrtf, true).map_err(|error| error.to_string()),
            ),
            C::PresetLoad(name) => {
                let result = api::player_spatial_preset_load(&name)
                    .map_err(|error| format!("加载空间预设「{name}」失败：{error}"));
                O::PresetLoaded { name, result }
            }
            C::PresetSave {
                preset,
                new_name,
                rename,
                delete_old,
            } => {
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
                O::PresetSaved {
                    name: new_name,
                    renamed: rename,
                    result,
                }
            }
            C::PresetDelete(name) => O::PresetDeleted {
                result: api::player_spatial_preset_delete(&name).map_err(|error| error.to_string()),
                name,
            },
        }
    }
}

#[derive(Debug, Clone)]
pub enum SpatialOutcome {
    Loaded(Result<SpatialState, String>),
    Enabled {
        enabled: bool,
        result: Result<(), String>,
    },
    Set {
        preset: SpatialPreset,
        enabled: bool,
        persist: bool,
        result: Result<(), String>,
    },
    AbLoaded(Result<SpatialState, String>),
    BoundPresetLoaded {
        name: String,
        result: Result<SpatialState, String>,
    },
    IrLoaded(Result<SpatialState, String>),
    HrtfLoaded(Result<SpatialState, String>),
    PresetLoaded {
        name: String,
        result: Result<SpatialState, String>,
    },
    PresetSaved {
        name: String,
        renamed: bool,
        result: Result<(SpatialState, Option<String>), String>,
    },
    PresetDeleted {
        name: String,
        result: Result<SpatialState, String>,
    },
}

impl App {
    /// Queues a task to be returned from the current `update` call. Queue
    /// pump/apply code can live in helpers without threading `Task` returns
    /// through every view helper.
    pub(crate) fn defer(&mut self, task: Task<Message>) {
        self.pending_tasks.push(task);
    }

    pub(crate) fn enqueue_control(&mut self, command: ControlCommand) {
        if let ControlCommand::VolumePreview(volume) = &command
            && let Some(ControlCommand::VolumePreview(pending)) = self.control_queue.back_mut()
        {
            *pending = *volume;
            self.pump_control();
            return;
        }
        self.control_queue.push_back(command);
        self.pump_control();
    }

    fn pump_control(&mut self) {
        let Some(command) = self.control_queue.take_next() else {
            return;
        };
        let task = background::task(move || command.run(), Message::ControlDone);
        self.defer(task);
    }

    pub(crate) fn apply_control_done(&mut self, outcome: ControlOutcome) {
        self.control_queue.finish();
        self.apply_control_outcome(outcome);
        self.pump_control();
    }

    fn apply_control_outcome(&mut self, outcome: ControlOutcome) {
        use ControlOutcome as O;
        match outcome {
            O::PlayQueue {
                clear_status,
                result,
            } => match result {
                Ok(()) => {
                    self.seeking = false;
                    if clear_status {
                        self.clear_status();
                    }
                    let task = self.request_poll();
                    self.defer(task);
                }
                Err(error) => self.note_error("play", error),
            },
            O::Next(result) => {
                if let Err(error) = result {
                    self.note_error("next", error);
                }
                let task = self.request_poll();
                self.defer(task);
            }
            O::Previous(result) => {
                if let Err(error) = result {
                    self.note_error("previous", error);
                }
                let task = self.request_poll();
                self.defer(task);
            }
            O::Seek(result) => {
                if let Err(error) = result {
                    self.note_error("seek", error);
                }
                let task = self.request_poll();
                self.defer(task);
            }
            O::PauseResume(result) => {
                if let Err(error) = result {
                    self.note_error("pause", error);
                }
                let task = self.request_poll();
                self.defer(task);
            }
            O::Stop(result) => {
                if let Err(error) = result {
                    self.note_error("stop", error);
                }
                let task = self.request_poll();
                self.defer(task);
            }
            O::Loop { mode, result } => {
                if let Err(error) = result {
                    self.note_error("loop", error);
                }
                self.player.loop_mode = mode;
            }
            O::Crossfade { ms, result } => {
                if let Err(error) = result {
                    self.note_error("crossfade", error);
                }
                self.player.crossfade_ms = ms;
            }
            O::Dsd { mode, result } => {
                if let Err(error) = result {
                    self.note_error("dsd", error);
                }
                self.player.dsd_mode = mode;
            }
            O::EqToggle { enabled, result } => {
                if let Err(error) = result {
                    self.note_error("eq", error);
                }
                self.player.eq_enabled = enabled;
            }
            O::Loudness { enabled, result } => match result {
                Ok(()) => self.player.loudness_enabled = enabled,
                Err(error) => self.note_error("loudness", error),
            },
            O::LoudnessAmount { amount, result } => match result {
                Ok(()) => self.player.loudness_amount = amount,
                Err(error) => self.note_error("loudness amount", error),
            },
            O::ReplayGain { mode, result } => {
                if let Err(error) = result {
                    self.note_error("replaygain", error);
                }
                self.player.replaygain_mode = mode;
            }
            O::Crossfeed { mode, result } => {
                if let Err(error) = result {
                    self.note_error("crossfeed", error);
                } else if self.spatial_editor.loaded
                    && !self.spatial_editor.dirty
                    && self.spatial_editor.gesture.is_none()
                {
                    self.spatial_editor.draft.crossfeed =
                        v1vid_core::spatial::CrossfeedConfig::with_preset(mode);
                    if mode != CrossfeedPreset::Off {
                        self.spatial_editor.enabled = true;
                    }
                    self.spatial_editor.touch();
                }
                if mode != CrossfeedPreset::Off {
                    self.player.spatial_enabled = true;
                }
                self.player.crossfeed = mode;
            }
            O::VolumePreview(result) | O::VolumeCommit(result) => {
                if let Err(error) = result {
                    self.note_error("volume", error);
                }
            }
            O::JumpQueue(result) => match result {
                Ok(()) => {
                    self.seeking = false;
                    let poll = self.request_poll();
                    let queue = self.refresh_queue();
                    self.defer(poll);
                    self.defer(queue);
                }
                Err(error) => self.note_error("jump", error),
            },
            O::PlayPlaylist(result) => match result {
                Ok(()) => {
                    self.seeking = false;
                    let poll = self.request_poll();
                    let queue = self.refresh_queue();
                    self.defer(poll);
                    self.defer(queue);
                }
                Err(error) => self.note_error("playlist", error),
            },
            O::PlaylistAddCurrent(result) => match result {
                Ok(()) => {
                    self.add_picker_open = false;
                    self.clear_status();
                    let task = self.refresh_playlists();
                    self.defer(task);
                }
                Err(error) => self.note_error("add to playlist", error),
            },
            O::PlaylistCreatedAndAdd { track_path, result } => match result {
                Ok(id) => {
                    self.new_list_name.clear();
                    if let Some(path) = track_path {
                        self.enqueue_control(ControlCommand::PlaylistAddCurrent { id, path });
                    } else {
                        self.set_status_level(NoticeLevel::Warn, "没有正在播放的歌曲".into());
                    }
                }
                Err(error) => self.note_error("create playlist", error),
            },
            O::DrawerPlaylistCreated(result) => match result {
                Ok(()) => {
                    self.drawer_new_open = false;
                    self.drawer_new_name.clear();
                    let task = self.refresh_playlists();
                    self.defer(task);
                }
                Err(error) => self.note_error("create playlist", error),
            },
            O::PlaylistRemoveItem { id, result } => match result {
                Ok(()) => {
                    let entries = self.open_playlist_summary(id);
                    let playlists = self.refresh_playlists();
                    self.defer(entries);
                    self.defer(playlists);
                }
                Err(error) => self.note_error("remove item", error),
            },
            O::PlaylistSaveQueue(result) => match result {
                Ok(()) => {
                    self.playlist_name.clear();
                    self.clear_status();
                    let task = self.refresh_playlists();
                    self.defer(task);
                }
                Err(error) => self.note_error("save playlist", error),
            },
            O::PlaylistDelete { id, result } => match result {
                Ok(()) => {
                    if self
                        .open_playlist
                        .as_ref()
                        .is_some_and(|list| list.id == id)
                    {
                        self.close_playlist();
                    }
                    let task = self.refresh_playlists();
                    self.defer(task);
                }
                Err(error) => self.note_error("delete playlist", error),
            },
            O::MetingUrlSet { url, result } => match result {
                Ok(()) => {
                    self.meting_url = url.clone();
                    self.set_status(if url.is_empty() {
                        "歌词兜底：关".into()
                    } else {
                        format!("歌词兜底：{url}")
                    });
                }
                Err(error) => self.note_error("歌词兜底保存失败", error),
            },
            O::RootAdded { path, result } => match result {
                Ok(roots) => {
                    self.music_roots = roots;
                    self.root_draft.clear();
                    self.set_status(format!("曲库目录：已添加 {path}，正在扫描"));
                }
                Err(error) => self.note_error("添加曲库目录失败", error),
            },
            O::RootRemoved { path, result } => match result {
                Ok(roots) => {
                    self.music_roots = roots;
                    self.set_status(format!("曲库目录：已移除 {path}"));
                }
                Err(error) => self.note_error("移除曲库目录失败", error),
            },
            O::StrictCoversSet { changed, result } => match result {
                Ok(strict) => {
                    self.strict_covers = strict;
                    let label = if strict { "开" } else { "关" };
                    self.set_status(if changed {
                        format!("封面严格模式：{label}，正在重新扫描曲库")
                    } else {
                        format!("封面严格模式：{label}")
                    });
                }
                Err(error) => self.note_error("封面严格模式保存失败", error),
            },
            O::FrontendSurface {
                report_error,
                result,
            } => {
                if report_error && let Err(error) = result {
                    self.note_error("显示模式", error);
                }
            }
            O::RestartUi(result) => match result {
                Ok(()) => self.set_status("正在重启界面…".into()),
                Err(error) => self.note_error("重启界面", error),
            },
        }
    }

    pub(crate) fn enqueue_eq(&mut self, command: EqCommand) {
        let replace = matches!(&command, EqCommand::Preview { .. })
            && matches!(self.eq_queue.back_mut(), Some(EqCommand::Preview { .. }));
        if replace {
            if let Some(back) = self.eq_queue.back_mut() {
                *back = command;
            }
            self.pump_eq();
            return;
        }
        self.eq_queue.push_back(command);
        self.pump_eq();
    }

    fn pump_eq(&mut self) {
        let Some(command) = self.eq_queue.take_next() else {
            return;
        };
        let task = background::task(move || command.run(), Message::EqDone);
        self.defer(task);
    }

    pub(crate) fn apply_eq_done(&mut self, outcome: EqOutcome) {
        self.eq_queue.finish();
        self.apply_eq_outcome(outcome);
        self.pump_eq();
    }

    fn apply_eq_outcome(&mut self, outcome: EqOutcome) {
        use EqOutcome as O;
        match outcome {
            O::Loaded(result) => self.apply_eq_loaded(result),
            O::Enabled { enabled, result } => match result {
                Ok(()) => {
                    self.player.eq_enabled = enabled;
                    self.eq_editor.enabled = enabled;
                    self.eq_editor.status = None;
                }
                Err(error) => self.note_eq_error("均衡", error),
            },
            O::Preview {
                enabled,
                preset_name,
                result,
            } => match result {
                Ok(()) => {
                    self.player.eq_enabled = enabled;
                    self.player.eq_preset = preset_name;
                    if let Some(config) = self.eq_editor.config.as_mut() {
                        config.enabled = enabled;
                    }
                }
                Err(error) => self.note_eq_error("均衡", error),
            },
            O::Commit {
                draft,
                enabled,
                solo_result,
                result,
            } => match result {
                Ok(()) => {
                    self.player.eq_enabled = enabled;
                    self.player.eq_preset = draft.name.clone();
                    if let Some(config) = self.eq_editor.config.as_mut() {
                        config.enabled = enabled;
                        config.preset = draft;
                    }
                    self.eq_editor.status = None;
                    if let Some(Err(error)) = solo_result {
                        self.note_eq_error("均衡", error);
                    }
                }
                Err(error) => self.note_eq_error("均衡", error),
            },
            O::PresetSaved {
                new_name,
                renamed,
                old_error,
                result,
            } => match result {
                Ok(config) => {
                    self.merge_saved(config);
                    if let Some(error) = old_error {
                        self.eq_editor.status = Some(error);
                    }
                    self.eq_editor.draft.name = new_name.clone();
                    self.eq_editor.preset_name = new_name;
                    self.eq_editor.settle();
                    self.send_eq(true);
                    self.eq_editor.notice = Some(if renamed {
                        "已重命名".into()
                    } else {
                        "已保存预设".into()
                    });
                }
                Err(error) => self.note_eq_error("均衡", error),
            },
            O::PresetDeleted { name, result } => match result {
                Ok(config) => {
                    self.merge_saved(config);
                    self.eq_editor.notice = Some(format!("已删除预设「{name}」"));
                }
                Err(error) => self.note_eq_error("均衡", error),
            },
            O::Imported(result) => match result {
                Ok(config) => {
                    self.apply_eq_loaded(Ok(config));
                    self.eq_editor.notice = Some("已导入预设".into());
                }
                Err(error) => self.note_eq_error("均衡", error),
            },
        }
    }

    pub(crate) fn enqueue_spatial(&mut self, command: SpatialCommand) {
        let replace = matches!(&command, SpatialCommand::Set { persist: false, .. })
            && matches!(
                self.spatial_queue.back_mut(),
                Some(SpatialCommand::Set { persist: false, .. })
            );
        if replace {
            if let Some(back) = self.spatial_queue.back_mut() {
                *back = command;
            }
            self.pump_spatial();
            return;
        }
        self.spatial_queue.push_back(command);
        self.pump_spatial();
    }

    fn pump_spatial(&mut self) {
        let Some(command) = self.spatial_queue.take_next() else {
            return;
        };
        let task = background::task(move || command.run(), Message::SpatialDone);
        self.defer(task);
    }

    pub(crate) fn apply_spatial_done(&mut self, outcome: SpatialOutcome) {
        self.spatial_queue.finish();
        self.apply_spatial_outcome(outcome);
        self.pump_spatial();
    }

    fn apply_spatial_outcome(&mut self, outcome: SpatialOutcome) {
        use SpatialOutcome as O;
        match outcome {
            O::Loaded(result) => self.apply_spatial_loaded(result),
            O::Enabled { enabled, result } => match result {
                Ok(()) => {
                    self.player.spatial_enabled = enabled;
                    self.spatial_editor.enabled = enabled;
                    self.spatial_editor.ui_error = None;
                }
                Err(error) => {
                    self.spatial_editor.ui_error = Some(format!("空间处理: {error}"));
                }
            },
            O::Set {
                preset,
                enabled,
                persist,
                result,
            } => match result {
                Ok(()) => {
                    self.spatial_editor.ui_error = None;
                    self.player.spatial_enabled = enabled;
                    if persist && let Some(config) = self.spatial_editor.config.as_mut() {
                        config.enabled = enabled;
                        config.preset = preset;
                    }
                }
                Err(error) => {
                    self.spatial_editor.ui_error = Some(format!("空间处理: {error}"));
                }
            },
            O::AbLoaded(result) => self.apply_spatial_ab_loaded(result),
            O::BoundPresetLoaded { name, result } => {
                self.apply_eq_bound_spatial_loaded(name, result);
            }
            O::IrLoaded(result) => self.apply_spatial_ir_loaded(result),
            O::HrtfLoaded(result) => self.apply_spatial_hrtf_loaded(result),
            O::PresetLoaded { name, result } => self.apply_spatial_preset_loaded(name, result),
            O::PresetSaved {
                name,
                renamed,
                result,
            } => self.apply_spatial_preset_saved(name, renamed, result),
            O::PresetDeleted { name, result } => self.apply_spatial_preset_deleted(name, result),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pending_queue_runs_one_command_at_a_time() {
        let mut queue = PendingQueue::default();
        queue.push_back(1_u8);
        queue.push_back(2_u8);

        assert_eq!(queue.take_next(), Some(1));
        assert_eq!(queue.len(), 1);
        assert_eq!(queue.take_next(), None);
        queue.finish();
        assert_eq!(queue.take_next(), Some(2));
        queue.finish();
        assert_eq!(queue.take_next(), None);
    }

    #[test]
    fn volume_previews_replace_the_last_queued_preview() {
        let mut app = App::default();
        app.control_queue.in_flight = true;
        app.enqueue_control(ControlCommand::VolumePreview(0.2));
        app.enqueue_control(ControlCommand::VolumePreview(0.5));
        app.enqueue_control(ControlCommand::VolumePreview(0.8));
        app.enqueue_control(ControlCommand::VolumeCommit(0.8));

        assert_eq!(app.control_queue.len(), 2);
        let pending: Vec<_> = app.control_queue.pending.iter().collect();
        assert!(matches!(
            pending[0],
            ControlCommand::VolumePreview(value) if (*value - 0.8).abs() < 1e-6
        ));
        assert!(matches!(
            pending[1],
            ControlCommand::VolumeCommit(value) if (*value - 0.8).abs() < 1e-6
        ));
    }

    #[test]
    fn eq_previews_coalesce_and_commits_stay_ordered() {
        let mut app = App::default();
        app.eq_queue.in_flight = true;
        let preview = |name: &str| EqCommand::Preview {
            preset: EqPreset::flat(),
            enabled: true,
            preset_name: name.into(),
        };
        app.enqueue_eq(preview("first"));
        app.enqueue_eq(preview("second"));
        app.enqueue_eq(EqCommand::SetEnabled(true));

        assert_eq!(app.eq_queue.len(), 2);
        match app.eq_queue.pending.front() {
            Some(EqCommand::Preview { preset_name, .. }) => assert_eq!(preset_name, "second"),
            _ => panic!("expected coalesced preview"),
        }
        assert!(matches!(
            app.eq_queue.pending.back(),
            Some(EqCommand::SetEnabled(true))
        ));
    }

    #[test]
    fn spatial_previews_coalesce_without_reordering_commits() {
        let mut app = App::default();
        app.spatial_queue.in_flight = true;
        app.enqueue_spatial(SpatialCommand::Set {
            preset: SpatialPreset {
                width: 0.3,
                ..Default::default()
            },
            enabled: true,
            persist: false,
        });
        app.enqueue_spatial(SpatialCommand::Set {
            preset: SpatialPreset {
                width: 1.2,
                ..Default::default()
            },
            enabled: true,
            persist: false,
        });
        app.enqueue_spatial(SpatialCommand::Set {
            preset: SpatialPreset::default(),
            enabled: true,
            persist: true,
        });

        assert_eq!(app.spatial_queue.len(), 2);
        match app.spatial_queue.pending.front() {
            Some(SpatialCommand::Set {
                preset,
                persist: false,
                ..
            }) => assert!((preset.width - 1.2).abs() < 1e-6),
            _ => panic!("expected coalesced preview"),
        }
        assert!(matches!(
            app.spatial_queue.pending.back(),
            Some(SpatialCommand::Set { persist: true, .. })
        ));
    }

    #[test]
    fn update_drains_tasks_created_by_queue_helpers() {
        let mut app = App::default();
        app.control_queue.in_flight = true;
        let task = app.update(Message::Volume(0.25));
        drop(task);

        assert!((app.player.volume - 0.25).abs() < 1e-6);
        assert_eq!(app.control_queue.len(), 1);
        assert!(app.pending_tasks.is_empty());
    }

    #[test]
    fn an_outcome_updates_local_state_without_touching_ipc() {
        let mut app = App {
            player: v1vid_core::model::PlayerState {
                loop_mode: LoopMode::Off,
                ..Default::default()
            },
            ..App::default()
        };
        app.apply_control_done(ControlOutcome::Loop {
            mode: LoopMode::All,
            result: Ok(()),
        });
        assert_eq!(app.player.loop_mode, LoopMode::All);
    }
}
