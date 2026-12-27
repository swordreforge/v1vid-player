//! Library-slimming state for the tools page child tab.
//!
//! The daemon owns the read-only analysis, file hashing, quarantine moves,
//! journals and rollback/recovery. The UI only drives explicit user actions:
//! start/cancel analysis, choose remove/keeper entries, preview a plan token,
//! confirm apply/rollback, and poll while a job is running.

use std::time::{Duration, Instant};

use iced::Task;

use v1vid_core::api::{
    self, SlimAnalyzeOptions, SlimGroup, SlimKind, SlimPlan, SlimPlanRequest, SlimPurgePlan,
    SlimPurgeRequest, SlimQuarantineList, SlimRemoval, SlimResult, SlimStatus,
};
use v1vid_core::model::{NoticeLevel, PlaybackStatus};

use crate::app::{App, Message};
use crate::background;

const SLIM_PROGRESS_POLL: Duration = Duration::from_millis(250);
const SLIM_RETRY: Duration = Duration::from_secs(3);

fn unsupported_method(error: &str) -> bool {
    error.contains("unknown method")
}

fn is_slim_actionable_kind(kind: SlimKind) -> bool {
    matches!(
        kind,
        SlimKind::ExactFile
            | SlimKind::AudioIdentical
            | SlimKind::SameSongVariant
            | SlimKind::CrossAlbum
    )
}

impl App {
    /// True while an analysis/apply/rollback/purge call or plan build is active.
    pub(crate) fn slim_busy(&self) -> bool {
        self.slim_running
            || self.slim_starting
            || self.slim_planning
            || self.slim_purge_planning
            || self.slim_action_in_flight
            || self.slim_result_in_flight
    }

    /// One status read when entering the slim tab (also loads journal
    /// summaries after a daemon restart). Never starts analysis.
    pub(crate) fn request_slim_status(&mut self) -> Task<Message> {
        if self.slim_status_in_flight {
            return Task::none();
        }
        self.slim_status_in_flight = true;
        self.slim_status_polled_at = Some(Instant::now());
        background::task(
            || api::library_slim_status().map_err(|error| error.to_string()),
            Message::SlimStatusLoaded,
        )
    }

    /// Polls while a slim job runs, and retries transient status/result read
    /// errors occasionally while the slim tab stays open.
    pub(crate) fn poll_slim(&mut self) -> Task<Message> {
        if self.view != crate::app::View::Tools
            || self.tools_tab != crate::app::ToolsTab::Slim
            || self.slim_status_in_flight
        {
            return Task::none();
        }
        let waiting_for_result = self.slim_supported != Some(false)
            && self.slim_status.result_ready
            && self.slim_result.is_none()
            && !self.slim_result_in_flight;
        let interval = if self.slim_status_error.is_some() || waiting_for_result {
            SLIM_RETRY
        } else if self.slim_running || self.slim_starting || self.slim_action_in_flight {
            SLIM_PROGRESS_POLL
        } else {
            return Task::none();
        };
        if self
            .slim_status_polled_at
            .is_some_and(|at| at.elapsed() < interval)
        {
            return Task::none();
        }
        self.slim_status_in_flight = true;
        self.slim_status_polled_at = Some(Instant::now());
        background::task(
            || api::library_slim_status().map_err(|error| error.to_string()),
            Message::SlimPolled,
        )
    }

    pub(crate) fn apply_slim_status(
        &mut self,
        result: Result<SlimStatus, String>,
    ) -> Task<Message> {
        self.slim_status_in_flight = false;
        if std::mem::take(&mut self.slim_discard_status_read) {
            // A status read from before a start/cancel reply may carry the old
            // running state; ignore it and let the next tick read fresh data.
            self.slim_status_polled_at = None;
            return Task::none();
        }
        match result {
            Ok(status) => self.install_slim_status(status, true),
            Err(error) => {
                if unsupported_method(&error) {
                    self.slim_supported = Some(false);
                    self.slim_error = None;
                    self.slim_status_error = None;
                    self.slim_running = false;
                    self.slim_starting = false;
                    self.slim_planning = false;
                    self.slim_action_in_flight = false;
                    self.slim_cancel_in_flight = false;
                } else {
                    self.slim_status_error = Some(error);
                }
                Task::none()
            }
        }
    }

    fn discard_in_flight_slim_status_read(&mut self) {
        if self.slim_status_in_flight {
            self.slim_discard_status_read = true;
        }
    }

    fn install_slim_status(&mut self, status: SlimStatus, from_status_read: bool) -> Task<Message> {
        self.slim_supported = Some(true);
        self.slim_status_error = None;
        let was_running = self.slim_running;
        let running = status.running;
        if running && let Some(operation) = status.operation.clone() {
            self.slim_active_operation = Some(operation);
        }
        self.slim_running = running;
        self.slim_status = status;
        if !running {
            self.slim_rollback_armed = false;
            self.slim_cancel_in_flight = false;
        }

        if was_running && !running {
            self.slim_action_in_flight = false;
            self.slim_cancel_in_flight = false;
            let operation = self.slim_active_operation.take();
            let last_error = self.slim_status.last_error.clone();
            let cancelled = self.slim_status.cancelled;
            let mut tasks = Vec::new();
            match operation.as_deref() {
                Some("analyze") => {
                    self.slim_result = None;
                    self.slim_open_category = None;
                    self.slim_plan = None;
                    self.slim_selected.clear();
                    self.slim_group_keepers.clear();
                    if cancelled {
                        self.slim_error = None;
                        self.set_status("曲库瘦身分析已取消".into());
                    } else if let Some(error) = last_error {
                        self.slim_error = Some(error.clone());
                        self.note_error("曲库瘦身分析失败", error);
                    } else if self.slim_status.result_ready {
                        self.slim_error = None;
                        self.set_status("曲库瘦身分析完成，正在读取结果…".into());
                        tasks.push(self.request_slim_result());
                    } else {
                        self.slim_error = None;
                        self.set_status("曲库瘦身分析结束".into());
                    }
                }
                Some("apply") => {
                    self.slim_result = None;
                    self.slim_open_category = None;
                    self.slim_plan = None;
                    self.slim_selected.clear();
                    self.slim_group_keepers.clear();
                    if let Some(error) = last_error {
                        self.slim_error = Some(error.clone());
                        self.note_error("曲库瘦身移出失败", error);
                    } else if cancelled {
                        self.slim_error = None;
                        self.set_status("曲库瘦身移出已取消并回滚".into());
                    } else {
                        self.slim_error = None;
                        self.set_status("曲库瘦身移出完成：文件已移入隔离区，可回滚".into());
                    }
                    tasks.push(self.refresh_library());
                    tasks.push(self.refresh_vocal());
                    tasks.push(self.request_slim_quarantine());
                }
                Some("rollback") => {
                    self.slim_result = None;
                    self.slim_open_category = None;
                    self.slim_plan = None;
                    self.slim_selected.clear();
                    self.slim_group_keepers.clear();
                    if let Some(error) = last_error {
                        self.slim_error = Some(error.clone());
                        self.note_error("曲库瘦身回滚失败", error);
                    } else if cancelled {
                        self.slim_error = None;
                        self.set_status("曲库瘦身回滚已取消".into());
                    } else {
                        self.slim_error = None;
                        self.set_status("曲库瘦身回滚完成".into());
                    }
                    tasks.push(self.refresh_library());
                    tasks.push(self.refresh_vocal());
                    tasks.push(self.request_slim_quarantine());
                }
                Some("purge") => {
                    self.slim_purge_plan = None;
                    self.slim_purge_armed = false;
                    if let Some(error) = last_error {
                        self.slim_error = Some(error.clone());
                        self.note_error("清空隔离区失败", error);
                    } else {
                        self.slim_error = None;
                        self.set_status("隔离区清空完成：隔离文件已永久删除，不可回滚".into());
                    }
                    tasks.push(self.request_slim_quarantine());
                }
                Some("recovery") => {
                    self.slim_result = None;
                    self.slim_open_category = None;
                    self.slim_plan = None;
                    self.slim_selected.clear();
                    self.slim_group_keepers.clear();
                    if let Some(error) = last_error {
                        self.slim_error = Some(error.clone());
                        self.note_error("曲库瘦身启动恢复失败", error);
                    } else {
                        self.slim_error = None;
                        self.set_status("已恢复上次未完成的曲库瘦身操作".into());
                    }
                    tasks.push(self.refresh_library());
                    tasks.push(self.refresh_vocal());
                    tasks.push(self.request_slim_quarantine());
                }
                Some(_) | None => {
                    self.slim_plan = None;
                    self.slim_selected.clear();
                    self.slim_group_keepers.clear();
                    if let Some(error) = last_error {
                        self.slim_error = Some(error.clone());
                        self.note_error("曲库瘦身任务失败", error);
                    } else if self.slim_status.result_ready && self.slim_result.is_none() {
                        tasks.push(self.request_slim_result());
                    }
                }
            }
            return Task::batch(tasks);
        }

        let mut tasks = Vec::new();
        if !running {
            if self.slim_status.result_ready
                && self.slim_result.is_none()
                && !self.slim_result_in_flight
            {
                tasks.push(self.request_slim_result());
            } else if from_status_read
                && self.slim_status.result_ready
                && !self.slim_result_in_flight
            {
                // Another client may have rerun the analysis while this tab
                // was closed; reload so the displayed groups are never stale.
                tasks.push(self.request_slim_result());
            } else if from_status_read
                && !self.slim_status.result_ready
                && !self.slim_result_in_flight
                && self.slim_result.is_some()
            {
                // Daemon restarted or the result was cleared elsewhere.
                self.slim_result = None;
                self.slim_open_category = None;
                self.slim_plan = None;
                self.slim_selected.clear();
                self.slim_group_keepers.clear();
            }
        }
        Task::batch(tasks)
    }

    fn request_slim_result(&mut self) -> Task<Message> {
        if self.slim_result_in_flight || self.slim_running {
            return Task::none();
        }
        self.slim_result_in_flight = true;
        background::task(
            || api::library_slim_result().map_err(|error| error.to_string()),
            Message::SlimResultLoaded,
        )
    }

    pub(crate) fn apply_slim_result(
        &mut self,
        result: Result<SlimResult, String>,
    ) -> Task<Message> {
        self.slim_result_in_flight = false;
        match result {
            Ok(result) => {
                if self.slim_running || self.slim_starting || self.slim_action_in_flight {
                    // A newer analysis/apply/rollback superseded this read.
                    return Task::none();
                }
                self.slim_supported = Some(true);
                self.slim_error = None;
                self.slim_status_error = None;
                let revision = result.revision;
                let groups = result.summary.groups;
                let bytes = result.summary.bytes_reclaimable;
                self.slim_result = Some(result);
                self.slim_open_category = None;
                self.slim_plan = None;
                self.slim_selected.clear();
                self.slim_group_keepers.clear();
                self.set_status(format!(
                    "曲库瘦身分析完成：{} 个分组，可建议移出约 {bytes} 字节（分析版本 {revision}）",
                    groups
                ));
            }
            Err(error) => {
                if unsupported_method(&error) {
                    self.slim_supported = Some(false);
                    self.slim_error = None;
                } else {
                    self.slim_error = Some(error);
                }
            }
        }
        Task::none()
    }

    pub(crate) fn toggle_slim_fingerprint(&mut self) {
        if self.slim_busy() || self.slim_supported == Some(false) {
            return;
        }
        self.slim_fingerprint = !self.slim_fingerprint;
        self.slim_error = None;
    }

    pub(crate) fn toggle_slim_quality(&mut self) {
        if self.slim_busy() || self.slim_supported == Some(false) {
            return;
        }
        self.slim_quality_preference = if self.slim_quality_preference == "lossless" {
            "bitrate".into()
        } else {
            "lossless".into()
        };
        self.slim_error = None;
    }

    pub(crate) fn toggle_slim_preserve_album_entry(&mut self) {
        if self.slim_busy() || self.slim_supported == Some(false) {
            return;
        }
        self.slim_preserve_album_entry = !self.slim_preserve_album_entry;
        self.slim_plan = None;
        self.slim_error = None;
    }

    pub(crate) fn request_slim_analysis(&mut self) -> Task<Message> {
        if self.slim_busy() || self.slim_supported == Some(false) {
            return Task::none();
        }
        let options = SlimAnalyzeOptions {
            fingerprint: self.slim_fingerprint,
            quality_preference: self.slim_quality_preference.clone(),
        };
        self.slim_starting = true;
        self.slim_error = None;
        self.slim_status_error = None;
        self.slim_plan = None;
        self.slim_selected.clear();
        self.slim_group_keepers.clear();
        self.slim_rollback_armed = false;
        background::task(
            move || api::library_slim_analyze(&options).map_err(|error| error.to_string()),
            Message::SlimStarted,
        )
    }

    pub(crate) fn apply_slim_started(
        &mut self,
        result: Result<SlimStatus, String>,
    ) -> Task<Message> {
        self.slim_starting = false;
        match result {
            Ok(status) => {
                self.slim_supported = Some(true);
                self.slim_error = None;
                self.slim_result = None;
                self.slim_open_category = None;
                self.slim_plan = None;
                self.slim_selected.clear();
                self.slim_group_keepers.clear();
                self.slim_active_operation = Some("analyze".into());
                self.discard_in_flight_slim_status_read();
                self.slim_status_polled_at = Some(Instant::now());
                // If the job completed before the start reply arrived, force
                // the completion branch so the result is fetched.
                self.slim_running = true;
                let running = status.running;
                let task = self.install_slim_status(status, false);
                if running {
                    self.set_status("曲库瘦身分析：进行中（只读）".into());
                }
                task
            }
            Err(error) => {
                if unsupported_method(&error) {
                    self.slim_supported = Some(false);
                    self.slim_error = None;
                } else {
                    self.slim_error = Some(error.clone());
                    self.note_error("曲库瘦身分析启动失败", error);
                }
                Task::none()
            }
        }
    }

    pub(crate) fn request_slim_cancel(&mut self) -> Task<Message> {
        let purging = self.slim_running
            && (self.slim_status.operation.as_deref() == Some("purge")
                || self.slim_active_operation.as_deref() == Some("purge"));
        if self.slim_cancel_in_flight || !self.slim_running || purging {
            return Task::none();
        }
        self.slim_cancel_in_flight = true;
        background::task(
            || api::library_slim_cancel().map_err(|error| error.to_string()),
            Message::SlimCancelled,
        )
    }

    pub(crate) fn apply_slim_cancelled(
        &mut self,
        result: Result<SlimStatus, String>,
    ) -> Task<Message> {
        self.slim_cancel_in_flight = false;
        match result {
            Ok(status) => {
                self.discard_in_flight_slim_status_read();
                self.install_slim_status(status, false)
            }
            Err(error) => {
                if unsupported_method(&error) {
                    self.slim_supported = Some(false);
                    self.slim_error = None;
                } else {
                    self.slim_error = Some(error);
                }
                Task::none()
            }
        }
    }

    pub(crate) fn request_slim_quarantine(&mut self) -> Task<Message> {
        if self.slim_quarantine_in_flight
            || self.slim_supported == Some(false)
            || self.slim_quarantine_supported == Some(false)
        {
            return Task::none();
        }
        self.slim_quarantine_in_flight = true;
        background::task(
            || api::library_slim_quarantine_list().map_err(|error| error.to_string()),
            Message::SlimQuarantineLoaded,
        )
    }

    pub(crate) fn request_slim_quarantine_refresh(&mut self) -> Task<Message> {
        if self.slim_busy() || self.slim_quarantine_in_flight {
            return Task::none();
        }
        self.slim_purge_plan = None;
        self.slim_purge_armed = false;
        self.slim_quarantine_error = None;
        self.request_slim_quarantine()
    }

    pub(crate) fn apply_slim_quarantine(
        &mut self,
        result: Result<SlimQuarantineList, String>,
    ) -> Task<Message> {
        self.slim_quarantine_in_flight = false;
        match result {
            Ok(list) => {
                self.slim_quarantine_supported = Some(true);
                self.slim_quarantine_error = None;
                self.slim_quarantine = Some(list);
                // Any open purge preview is bound to the previous snapshot.
                self.slim_purge_plan = None;
                self.slim_purge_armed = false;
            }
            Err(error) => {
                if unsupported_method(&error) {
                    self.slim_quarantine_supported = Some(false);
                    self.slim_quarantine_error = None;
                } else {
                    self.slim_quarantine_error = Some(error);
                }
            }
        }
        Task::none()
    }

    pub(crate) fn request_slim_purge_all(&mut self) -> Task<Message> {
        self.request_slim_purge_plan(SlimPurgeRequest {
            all: true,
            ..Default::default()
        })
    }

    pub(crate) fn request_slim_purge_operation(&mut self, id: String) -> Task<Message> {
        self.request_slim_purge_plan(SlimPurgeRequest {
            ids: vec![id],
            all: false,
        })
    }

    fn request_slim_purge_plan(&mut self, request: SlimPurgeRequest) -> Task<Message> {
        if self.slim_busy()
            || self.slim_quarantine_in_flight
            || self.slim_supported == Some(false)
            || self.slim_quarantine_supported == Some(false)
        {
            return Task::none();
        }
        self.slim_purge_planning = true;
        self.slim_error = None;
        self.slim_quarantine_error = None;
        self.slim_purge_plan = None;
        self.slim_purge_armed = false;
        background::task(
            move || api::library_slim_quarantine_plan(&request).map_err(|error| error.to_string()),
            Message::SlimPurgePlanned,
        )
    }

    pub(crate) fn apply_slim_purge_plan(
        &mut self,
        result: Result<SlimPurgePlan, String>,
    ) -> Task<Message> {
        self.slim_purge_planning = false;
        match result {
            Ok(plan) => {
                self.slim_quarantine_supported = Some(true);
                self.slim_error = None;
                if plan.summary.conflicts > 0 || plan.token.is_empty() {
                    self.set_status_level(
                        NoticeLevel::Warn,
                        format!(
                            "清空隔离区计划存在 {} 个冲突，未生成可应用 token",
                            plan.summary.conflicts
                        ),
                    );
                } else {
                    self.set_status(format!(
                        "清空隔离区计划已生成：{} 个操作 / {} 个隔离文件；确认后永久删除且不可回滚",
                        plan.summary.operations, plan.summary.files
                    ));
                }
                self.slim_purge_armed = false;
                self.slim_purge_plan = Some(plan);
            }
            Err(error) => {
                self.slim_purge_plan = None;
                self.slim_purge_armed = false;
                if unsupported_method(&error) {
                    self.slim_quarantine_supported = Some(false);
                    self.slim_error = None;
                } else {
                    self.slim_error = Some(error.clone());
                    self.note_error("清空隔离区计划生成失败", error);
                }
            }
        }
        Task::none()
    }

    pub(crate) fn clear_slim_purge_preview(&mut self) {
        if self.slim_busy() {
            return;
        }
        self.slim_purge_plan = None;
        self.slim_purge_armed = false;
    }

    pub(crate) fn request_slim_purge_apply(&mut self) -> Task<Message> {
        if self.slim_busy() || self.slim_quarantine_in_flight {
            return Task::none();
        }
        let Some(plan) = self.slim_purge_plan.as_ref() else {
            return Task::none();
        };
        if plan.summary.files == 0 || plan.summary.conflicts > 0 || plan.token.is_empty() {
            return Task::none();
        }
        if self.player.status != PlaybackStatus::Stopped {
            self.slim_purge_armed = false;
            self.set_status_level(NoticeLevel::Warn, "先停止播放再清空隔离区".into());
            return Task::none();
        }
        if !self.slim_purge_armed {
            self.slim_purge_armed = true;
            return Task::none();
        }
        let token = plan.token.clone();
        self.slim_purge_armed = false;
        self.slim_action_in_flight = true;
        self.slim_error = None;
        self.slim_quarantine_error = None;
        background::task(
            move || {
                api::library_slim_quarantine_purge(&token, true).map_err(|error| error.to_string())
            },
            Message::SlimPurgeStarted,
        )
    }

    pub(crate) fn apply_slim_purge_started(
        &mut self,
        result: Result<SlimStatus, String>,
    ) -> Task<Message> {
        self.slim_action_in_flight = false;
        match result {
            Ok(status) => {
                self.slim_quarantine_supported = Some(true);
                self.slim_error = None;
                self.slim_quarantine_error = None;
                self.slim_purge_plan = None;
                self.slim_purge_armed = false;
                self.slim_active_operation = Some("purge".into());
                self.discard_in_flight_slim_status_read();
                self.slim_status_polled_at = Some(Instant::now());
                self.slim_running = true;
                let running = status.running;
                let task = self.install_slim_status(status, false);
                if running {
                    self.set_status("清空隔离区：进行中（永久删除，不可回滚）".into());
                }
                task
            }
            Err(error) => {
                self.slim_purge_plan = None;
                self.slim_purge_armed = false;
                if unsupported_method(&error) {
                    self.slim_quarantine_supported = Some(false);
                    self.slim_error = None;
                } else {
                    self.slim_error = Some(error.clone());
                    self.note_error("清空隔离区启动失败", error);
                }
                Task::none()
            }
        }
    }

    pub(crate) fn toggle_slim_category(&mut self, kind: SlimKind) {
        let has_category = self
            .slim_result
            .as_ref()
            .is_some_and(|result| result.groups.iter().any(|group| group.kind == kind));
        if !has_category {
            return;
        }
        self.slim_open_category = if self.slim_open_category == Some(kind) {
            None
        } else {
            Some(kind)
        };
    }

    pub(crate) fn slim_group_actionable(&self, group: &SlimGroup) -> bool {
        is_slim_actionable_kind(group.kind)
            && group.conflicts.is_empty()
            && group.entries.len() >= 2
    }

    /// Recommended keeper for E1-E3; explicitly chosen keeper for E4.
    pub(crate) fn slim_group_keeper(&self, group: &SlimGroup) -> Option<String> {
        if group.kind == SlimKind::CrossAlbum {
            let chosen = self.slim_group_keepers.get(&group.id)?;
            group
                .entries
                .iter()
                .any(|entry| entry.path == *chosen)
                .then(|| chosen.clone())
        } else {
            group.keeper.clone()
        }
    }

    /// True when `path` is the effective keeper (recommended or manually
    /// chosen) of any actionable group and therefore must stay in the library.
    pub(crate) fn slim_path_is_keeper(&self, path: &str) -> bool {
        self.slim_result.as_ref().is_some_and(|result| {
            result.groups.iter().any(|group| {
                self.slim_group_actionable(group)
                    && self.slim_group_keeper(group).as_deref() == Some(path)
            })
        })
    }

    pub(crate) fn slim_entry_selectable(&self, group: &SlimGroup, path: &str) -> bool {
        if !self.slim_group_actionable(group) {
            return false;
        }
        let Some(keeper) = self.slim_group_keeper(group) else {
            return false;
        };
        if !group.entries.iter().any(|entry| entry.path == keeper) {
            return false;
        }
        if keeper == path || self.slim_path_is_keeper(path) {
            return false;
        }
        group.entries.iter().any(|entry| entry.path == path)
    }

    /// Selects (or clears) every currently selectable non-keeper entry in one
    /// result category. Other categories' selections are left untouched.
    pub(crate) fn select_slim_kind(&mut self, kind: SlimKind) -> Task<Message> {
        if self.slim_busy() {
            return Task::none();
        }
        let paths: Vec<String> = {
            let Some(result) = self.slim_result.as_ref() else {
                return Task::none();
            };
            result
                .groups
                .iter()
                .filter(|group| group.kind == kind)
                .flat_map(|group| {
                    group
                        .entries
                        .iter()
                        .filter(|entry| self.slim_entry_selectable(group, &entry.path))
                        .map(|entry| entry.path.clone())
                })
                .collect()
        };
        if paths.is_empty() {
            return Task::none();
        }
        let all_selected = paths.iter().all(|path| self.slim_selected.contains(path));
        if all_selected {
            for path in paths {
                self.slim_selected.remove(&path);
            }
        } else {
            self.slim_selected.extend(paths);
        }
        self.slim_plan = None;
        self.slim_error = None;
        Task::none()
    }

    pub(crate) fn toggle_slim_remove(&mut self, group_id: &str, path: &str) -> Task<Message> {
        if self.slim_busy() {
            return Task::none();
        }
        let selectable = self
            .slim_result
            .as_ref()
            .and_then(|result| result.groups.iter().find(|group| group.id == group_id))
            .is_some_and(|group| self.slim_entry_selectable(group, path));
        if !selectable {
            return Task::none();
        }
        if !self.slim_selected.remove(path) {
            self.slim_selected.insert(path.to_string());
        }
        self.slim_plan = None;
        self.slim_error = None;
        Task::none()
    }

    pub(crate) fn select_slim_group(&mut self, group_id: &str) -> Task<Message> {
        if self.slim_busy() {
            return Task::none();
        }
        let paths: Vec<String> = {
            let Some(group) = self
                .slim_result
                .as_ref()
                .and_then(|result| result.groups.iter().find(|group| group.id == group_id))
            else {
                return Task::none();
            };
            group
                .entries
                .iter()
                .filter(|entry| self.slim_entry_selectable(group, &entry.path))
                .map(|entry| entry.path.clone())
                .collect()
        };
        if paths.is_empty() {
            return Task::none();
        }
        let all_selected = paths.iter().all(|path| self.slim_selected.contains(path));
        if all_selected {
            for path in paths {
                self.slim_selected.remove(&path);
            }
        } else {
            self.slim_selected.extend(paths);
        }
        self.slim_plan = None;
        self.slim_error = None;
        Task::none()
    }

    pub(crate) fn choose_slim_keeper(&mut self, group_id: &str, path: &str) -> Task<Message> {
        if self.slim_busy() {
            return Task::none();
        }
        let valid = self
            .slim_result
            .as_ref()
            .and_then(|result| result.groups.iter().find(|group| group.id == group_id))
            .is_some_and(|group| {
                group.kind == SlimKind::CrossAlbum
                    && self.slim_group_actionable(group)
                    && group.entries.iter().any(|entry| entry.path == path)
            });
        if !valid {
            return Task::none();
        }
        self.slim_group_keepers
            .insert(group_id.to_string(), path.to_string());
        self.slim_selected.remove(path);
        self.slim_plan = None;
        self.slim_error = None;
        Task::none()
    }

    pub(crate) fn clear_slim_selection(&mut self) -> Task<Message> {
        if self.slim_busy() {
            return Task::none();
        }
        self.slim_selected.clear();
        self.slim_group_keepers.clear();
        self.slim_plan = None;
        Task::none()
    }

    pub(crate) fn slim_plan_request(&self) -> SlimPlanRequest {
        let Some(result) = self.slim_result.as_ref() else {
            return SlimPlanRequest::default();
        };
        let mut removals = Vec::new();
        let mut emitted: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for group in &result.groups {
            if !self.slim_group_actionable(group) {
                continue;
            }
            let Some(keeper) = self.slim_group_keeper(group) else {
                continue;
            };
            if !group.entries.iter().any(|entry| entry.path == keeper) {
                continue;
            }
            for entry in &group.entries {
                if entry.path == keeper
                    || !self.slim_entry_selectable(group, &entry.path)
                    || !self.slim_selected.contains(&entry.path)
                    || !emitted.insert(entry.path.as_str())
                {
                    continue;
                }
                let cross_album = std::path::Path::new(&entry.path).parent()
                    != std::path::Path::new(&keeper).parent();
                removals.push(SlimRemoval {
                    remove: entry.path.clone(),
                    keeper: keeper.clone(),
                    preserve_album_entry: self.slim_preserve_album_entry && cross_album,
                });
            }
        }
        SlimPlanRequest { removals }
    }

    pub(crate) fn slim_selection_bytes(&self, request: &SlimPlanRequest) -> u64 {
        let Some(result) = self.slim_result.as_ref() else {
            return 0;
        };
        let remove_paths: std::collections::BTreeSet<&str> = request
            .removals
            .iter()
            .map(|removal| removal.remove.as_str())
            .collect();
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        let mut total = 0u64;
        for group in &result.groups {
            for entry in &group.entries {
                if remove_paths.contains(entry.path.as_str()) && seen.insert(entry.path.as_str()) {
                    total = total.saturating_add(entry.size);
                }
            }
        }
        total
    }

    pub(crate) fn request_slim_plan(&mut self) -> Task<Message> {
        if self.slim_busy() || self.slim_result.is_none() {
            return Task::none();
        }
        let request = self.slim_plan_request();
        if request.removals.is_empty() {
            self.set_status_level(NoticeLevel::Warn, "请先选择要移出的文件".into());
            return Task::none();
        }
        self.slim_planning = true;
        self.slim_error = None;
        self.slim_status_error = None;
        self.slim_plan = None;
        self.slim_rollback_armed = false;
        background::task(
            move || api::library_slim_plan(&request).map_err(|error| error.to_string()),
            Message::SlimPlanned,
        )
    }

    pub(crate) fn apply_slim_plan(&mut self, result: Result<SlimPlan, String>) -> Task<Message> {
        self.slim_planning = false;
        match result {
            Ok(plan) => {
                self.slim_supported = Some(true);
                self.slim_error = None;
                if plan.summary.conflicts > 0 || plan.token.is_empty() {
                    self.set_status_level(
                        NoticeLevel::Warn,
                        format!(
                            "移出计划存在 {} 个冲突，未生成可应用 token",
                            plan.summary.conflicts
                        ),
                    );
                } else {
                    self.set_status(format!(
                        "移出计划已生成：{} 个文件；确认后移入隔离区",
                        plan.summary.files
                    ));
                }
                self.slim_plan = Some(plan);
            }
            Err(error) => {
                self.slim_plan = None;
                if unsupported_method(&error) {
                    self.slim_supported = Some(false);
                    self.slim_error = None;
                } else {
                    self.slim_error = Some(error.clone());
                    self.note_error("曲库瘦身计划生成失败", error);
                }
            }
        }
        Task::none()
    }

    pub(crate) fn start_slim_apply(&mut self) -> Task<Message> {
        if self.slim_busy() {
            return Task::none();
        }
        let Some(plan) = self.slim_plan.as_ref() else {
            return Task::none();
        };
        if plan.summary.files == 0 || plan.summary.conflicts > 0 || plan.token.is_empty() {
            return Task::none();
        }
        if self.player.status != PlaybackStatus::Stopped {
            self.set_status_level(NoticeLevel::Warn, "先停止播放再移出文件".into());
            return Task::none();
        }
        let token = plan.token.clone();
        self.slim_action_in_flight = true;
        self.slim_error = None;
        self.slim_status_error = None;
        self.slim_rollback_armed = false;
        background::task(
            move || api::library_slim_apply(&token, true).map_err(|error| error.to_string()),
            Message::SlimApplyStarted,
        )
    }

    pub(crate) fn apply_slim_apply_started(
        &mut self,
        result: Result<SlimStatus, String>,
    ) -> Task<Message> {
        self.slim_action_in_flight = false;
        match result {
            Ok(status) => {
                self.slim_supported = Some(true);
                self.slim_error = None;
                self.slim_status_error = None;
                self.slim_plan = None;
                self.slim_result = None;
                self.slim_open_category = None;
                self.slim_selected.clear();
                self.slim_group_keepers.clear();
                self.slim_active_operation = Some("apply".into());
                self.discard_in_flight_slim_status_read();
                self.slim_status_polled_at = Some(Instant::now());
                self.slim_running = true;
                let running = status.running;
                let task = self.install_slim_status(status, false);
                if running {
                    self.set_status("曲库瘦身移出：进行中".into());
                }
                task
            }
            Err(error) => {
                if unsupported_method(&error) {
                    self.slim_supported = Some(false);
                    self.slim_error = None;
                } else {
                    self.slim_error = Some(error.clone());
                    self.slim_plan = None;
                    self.note_error("曲库瘦身移出启动失败", error);
                }
                Task::none()
            }
        }
    }

    pub(crate) fn request_slim_rollback(&mut self) -> Task<Message> {
        if self.slim_busy() {
            return Task::none();
        }
        if self.slim_status.rollback_journal.is_none() {
            self.slim_rollback_armed = false;
            return Task::none();
        }
        if !self.slim_rollback_armed {
            self.slim_rollback_armed = true;
            return Task::none();
        }
        if self.player.status != PlaybackStatus::Stopped {
            self.slim_rollback_armed = false;
            self.set_status_level(NoticeLevel::Warn, "先停止播放再回滚曲库瘦身".into());
            return Task::none();
        }
        self.slim_rollback_armed = false;
        self.slim_action_in_flight = true;
        self.slim_error = None;
        self.slim_status_error = None;
        background::task(
            || api::library_slim_rollback(None).map_err(|error| error.to_string()),
            Message::SlimRollbackStarted,
        )
    }

    pub(crate) fn apply_slim_rollback_started(
        &mut self,
        result: Result<SlimStatus, String>,
    ) -> Task<Message> {
        self.slim_action_in_flight = false;
        match result {
            Ok(status) => {
                self.slim_supported = Some(true);
                self.slim_error = None;
                self.slim_status_error = None;
                self.slim_plan = None;
                self.slim_result = None;
                self.slim_open_category = None;
                self.slim_selected.clear();
                self.slim_group_keepers.clear();
                self.slim_active_operation = Some("rollback".into());
                self.discard_in_flight_slim_status_read();
                self.slim_status_polled_at = Some(Instant::now());
                self.slim_running = true;
                let running = status.running;
                let task = self.install_slim_status(status, false);
                if running {
                    self.set_status("曲库瘦身回滚：进行中".into());
                }
                task
            }
            Err(error) => {
                if unsupported_method(&error) {
                    self.slim_supported = Some(false);
                    self.slim_error = None;
                } else {
                    self.slim_error = Some(error.clone());
                    self.note_error("曲库瘦身回滚启动失败", error);
                }
                Task::none()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use v1vid_core::api::{
        SlimEntry, SlimGroup, SlimKind, SlimPlanSummary, SlimPurgePlan, SlimPurgePlanSummary,
        SlimQuarantineList, SlimSummary,
    };

    fn entry(path: &str, size: u64) -> SlimEntry {
        SlimEntry {
            path: path.into(),
            title: "Song".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            quality_label: "FLAC 16bit/44.1kHz".into(),
            duration_ms: 120_000,
            size,
            codec: None,
            bitrate: None,
            sample_rate: None,
            channels: None,
            track_no: None,
            disc_no: None,
            has_cover: false,
            vocal_class: None,
            vocal_source: None,
            spectral_ceiling_khz: None,
            quality_hint: None,
            keeper: false,
        }
    }

    fn group(id: &str, kind: SlimKind, keeper: Option<&str>, paths: &[&str]) -> SlimGroup {
        let mut entries: Vec<SlimEntry> = paths
            .iter()
            .enumerate()
            .map(|(index, path)| {
                let mut item = entry(path, 100 + index as u64);
                item.keeper = keeper == Some(*path);
                item
            })
            .collect();
        if let Some(keeper) = keeper {
            entries.sort_by_key(|item| item.path != keeper);
        }
        SlimGroup {
            id: id.into(),
            kind,
            confidence: v1vid_core::api::SlimConfidence::Strong,
            keeper: keeper.map(str::to_string),
            entries,
            reasons: Vec::new(),
            conflicts: Vec::new(),
            bytes_reclaimable: 0,
        }
    }

    fn result_with_groups(groups: Vec<SlimGroup>) -> SlimResult {
        SlimResult {
            read_only: true,
            revision: 7,
            options: SlimAnalyzeOptions::default(),
            summary: SlimSummary {
                groups: groups.len(),
                ..Default::default()
            },
            groups,
            warnings: Vec::new(),
        }
    }

    #[test]
    fn old_daemon_without_slim_methods_is_marked_unsupported() {
        let mut app = App::default();
        let _ = app.apply_slim_status(Err("ipc: unknown method: library.slim.status".into()));
        assert_eq!(app.slim_supported, Some(false));
        assert_eq!(app.slim_error, None);
        assert_eq!(app.slim_status_error, None);

        let mut app = App::default();
        let _ = app.apply_slim_status(Err("daemon offline".into()));
        assert_eq!(app.slim_supported, None);
        assert!(app.slim_status_error.is_some());
    }

    #[test]
    fn analysis_options_toggle_only_when_idle() {
        let mut app = App::default();
        assert!(app.slim_fingerprint);
        assert_eq!(app.slim_quality_preference, "lossless");
        app.toggle_slim_fingerprint();
        app.toggle_slim_quality();
        assert!(!app.slim_fingerprint);
        assert_eq!(app.slim_quality_preference, "bitrate");
        app.slim_running = true;
        app.toggle_slim_fingerprint();
        app.toggle_slim_quality();
        assert!(!app.slim_fingerprint);
        assert_eq!(app.slim_quality_preference, "bitrate");
    }

    #[test]
    fn selection_defaults_empty_and_cross_album_requires_manual_keeper() {
        let groups = vec![
            group(
                "exact_file-001",
                SlimKind::ExactFile,
                Some("/music/a.flac"),
                &["/music/a.flac", "/music/b.flac"],
            ),
            group(
                "cross_album-001",
                SlimKind::CrossAlbum,
                None,
                &["/music/c.flac", "/music/d.flac"],
            ),
            group(
                "same_song_variant-001",
                SlimKind::SameSongVariant,
                Some("/music/e.flac"),
                &["/music/e.flac", "/music/f.flac"],
            ),
            group(
                "review-001",
                SlimKind::Review,
                None,
                &["/music/g.flac", "/music/h.flac"],
            ),
            group(
                "hardlink-001",
                SlimKind::Hardlink,
                None,
                &["/music/i.flac", "/music/j.flac"],
            ),
        ];
        let mut app = App {
            slim_result: Some(result_with_groups(groups)),
            ..App::default()
        };
        assert!(app.slim_plan_request().removals.is_empty());

        // E1 recommends a keeper and never preselects the candidate.
        let _ = app.toggle_slim_remove("exact_file-001", "/music/b.flac");
        let _ = app.toggle_slim_remove("exact_file-001", "/music/a.flac");
        let request = app.slim_plan_request();
        assert_eq!(request.removals.len(), 1);
        assert_eq!(request.removals[0].remove, "/music/b.flac");
        assert_eq!(request.removals[0].keeper, "/music/a.flac");
        assert_eq!(app.slim_selection_bytes(&request), 101);

        // Review/hardlink groups and E4 without a keeper are not selectable.
        let _ = app.toggle_slim_remove("review-001", "/music/h.flac");
        let _ = app.toggle_slim_remove("hardlink-001", "/music/j.flac");
        let _ = app.toggle_slim_remove("cross_album-001", "/music/d.flac");
        assert_eq!(app.slim_plan_request().removals.len(), 1);

        let _ = app.choose_slim_keeper("cross_album-001", "/music/c.flac");
        let _ = app.toggle_slim_remove("cross_album-001", "/music/d.flac");
        let request = app.slim_plan_request();
        assert_eq!(request.removals.len(), 2);
        assert_eq!(request.removals[1].remove, "/music/d.flac");
        assert_eq!(request.removals[1].keeper, "/music/c.flac");

        // Switching the E4 keeper clears a selected new keeper.
        let _ = app.choose_slim_keeper("cross_album-001", "/music/d.flac");
        let _ = app.toggle_slim_remove("cross_album-001", "/music/d.flac");
        let _ = app.choose_slim_keeper("cross_album-001", "/music/c.flac");
        let _ = app.choose_slim_keeper("cross_album-001", "/music/d.flac");
        let request = app.slim_plan_request();
        assert_eq!(request.removals.len(), 1);
        assert_eq!(request.removals[0].remove, "/music/b.flac");
    }

    #[test]
    fn preserve_toggle_only_opts_in_cross_album_removals() {
        let groups = vec![
            group(
                "exact_file-001",
                SlimKind::ExactFile,
                Some("/music/Album A/a.flac"),
                &["/music/Album A/a.flac", "/music/Album A/b.flac"],
            ),
            group(
                "cross_album-001",
                SlimKind::CrossAlbum,
                None,
                &["/music/Album B/c.flac", "/music/Album C/d.flac"],
            ),
        ];
        let mut app = App {
            slim_result: Some(result_with_groups(groups)),
            ..App::default()
        };
        assert!(!app.slim_preserve_album_entry);
        let _ = app.choose_slim_keeper("cross_album-001", "/music/Album B/c.flac");
        let _ = app.toggle_slim_remove("cross_album-001", "/music/Album C/d.flac");
        assert!(!app.slim_plan_request().removals[0].preserve_album_entry);
        app.toggle_slim_preserve_album_entry();
        assert!(app.slim_preserve_album_entry);
        assert!(app.slim_plan_request().removals[0].preserve_album_entry);
        // Same-album group stays false even when the cross-album toggle is on.
        let _ = app.toggle_slim_remove("exact_file-001", "/music/Album A/b.flac");
        let request = app.slim_plan_request();
        let same_album = request
            .removals
            .iter()
            .find(|removal| removal.remove == "/music/Album A/b.flac")
            .unwrap();
        assert!(!same_album.preserve_album_entry);
    }

    #[test]
    fn group_bulk_selection_and_clear_work_without_selecting_keepers() {
        let mut app = App {
            slim_result: Some(result_with_groups(vec![group(
                "exact_file-001",
                SlimKind::ExactFile,
                Some("/music/a.flac"),
                &["/music/a.flac", "/music/b.flac", "/music/c.flac"],
            )])),
            ..App::default()
        };
        let _ = app.select_slim_group("exact_file-001");
        let request = app.slim_plan_request();
        assert_eq!(request.removals.len(), 2);
        assert!(
            request
                .removals
                .iter()
                .all(|item| item.keeper == "/music/a.flac")
        );
        let _ = app.select_slim_group("exact_file-001");
        assert!(app.slim_plan_request().removals.is_empty());
        let _ = app.select_slim_group("exact_file-001");
        let _ = app.clear_slim_selection();
        assert!(app.slim_plan_request().removals.is_empty());
        assert!(app.slim_plan.is_none());
    }

    #[test]
    fn category_select_all_toggles_only_that_kinds_selectable_entries() {
        let mut app = App {
            slim_result: Some(result_with_groups(vec![
                group(
                    "exact_file-001",
                    SlimKind::ExactFile,
                    Some("/music/a.flac"),
                    &["/music/a.flac", "/music/b.flac"],
                ),
                group(
                    "exact_file-002",
                    SlimKind::ExactFile,
                    Some("/music/c.flac"),
                    &["/music/c.flac", "/music/d.flac", "/music/e.flac"],
                ),
                group(
                    "audio_identical-001",
                    SlimKind::AudioIdentical,
                    Some("/music/f.flac"),
                    &["/music/f.flac", "/music/g.flac"],
                ),
                group(
                    "cross_album-001",
                    SlimKind::CrossAlbum,
                    None,
                    &["/music/Album A/h.flac", "/music/Album B/i.flac"],
                ),
                group(
                    "review-001",
                    SlimKind::Review,
                    None,
                    &["/music/j.flac", "/music/k.flac"],
                ),
            ])),
            ..App::default()
        };

        // No keeper for cross-album: only E1/E2 groups are category-selectable.
        let _ = app.select_slim_kind(SlimKind::CrossAlbum);
        assert!(app.slim_plan_request().removals.is_empty());
        let _ = app.select_slim_kind(SlimKind::ExactFile);
        let removals = app.slim_plan_request().removals;
        let paths: Vec<&str> = removals.iter().map(|item| item.remove.as_str()).collect();
        assert_eq!(paths, ["/music/b.flac", "/music/d.flac", "/music/e.flac"]);
        assert!(
            removals
                .iter()
                .all(|item| item.keeper == "/music/a.flac" || item.keeper == "/music/c.flac")
        );

        // Selecting another category adds to it without disturbing the first.
        let _ = app.select_slim_kind(SlimKind::AudioIdentical);
        let paths: Vec<String> = app
            .slim_plan_request()
            .removals
            .into_iter()
            .map(|item| item.remove)
            .collect();
        assert_eq!(paths.len(), 4);
        assert!(paths.iter().any(|path| path == "/music/g.flac"));

        // Second click clears only that category's selection.
        let _ = app.select_slim_kind(SlimKind::ExactFile);
        let paths: Vec<String> = app
            .slim_plan_request()
            .removals
            .into_iter()
            .map(|item| item.remove)
            .collect();
        assert_eq!(paths, ["/music/g.flac"]);
        let _ = app.select_slim_kind(SlimKind::AudioIdentical);
        assert!(app.slim_plan_request().removals.is_empty());

        // Review and hardlink categories never select anything.
        let _ = app.select_slim_kind(SlimKind::Review);
        assert!(app.slim_plan_request().removals.is_empty());

        // Busy state ignores category selection changes.
        app.slim_running = true;
        let _ = app.select_slim_kind(SlimKind::ExactFile);
        assert!(app.slim_plan_request().removals.is_empty());
    }

    #[test]
    fn selection_skips_other_group_keepers_and_dedups_overlapping_groups() {
        let mut app = App {
            slim_result: Some(result_with_groups(vec![
                group(
                    "exact_file-001",
                    SlimKind::ExactFile,
                    Some("/music/a.flac"),
                    &["/music/a.flac", "/music/b.flac", "/music/c.flac"],
                ),
                group(
                    "audio_identical-001",
                    SlimKind::AudioIdentical,
                    Some("/music/b.flac"),
                    &["/music/b.flac", "/music/c.flac"],
                ),
                group(
                    "exact_file-002",
                    SlimKind::ExactFile,
                    Some("/music/d.flac"),
                    &["/music/d.flac", "/music/e.flac"],
                ),
            ])),
            ..App::default()
        };
        let groups = app.slim_result.as_ref().unwrap().groups.clone();
        assert!(!app.slim_entry_selectable(&groups[0], "/music/b.flac"));
        assert!(app.slim_entry_selectable(&groups[0], "/music/c.flac"));
        assert!(!app.slim_entry_selectable(&groups[1], "/music/b.flac"));
        assert!(app.slim_entry_selectable(&groups[1], "/music/c.flac"));

        // Category select-all keeps the next group's keeper out and only picks
        // removable paths; choosing the overlapping path in a second category
        // still emits one removal with one keeper.
        let _ = app.select_slim_kind(SlimKind::ExactFile);
        let _ = app.select_slim_group("exact_file-001");
        let _ = app.select_slim_kind(SlimKind::AudioIdentical);
        // A stale selection of a keeper protected by another group is ignored.
        app.slim_selected.insert("/music/b.flac".into());
        let request = app.slim_plan_request();
        let removes: Vec<&str> = request
            .removals
            .iter()
            .map(|item| item.remove.as_str())
            .collect();
        assert_eq!(removes, ["/music/c.flac", "/music/e.flac"]);
        assert_eq!(request.removals[0].keeper, "/music/a.flac");
        assert_eq!(request.removals[1].keeper, "/music/d.flac");
        assert_eq!(app.slim_selection_bytes(&request), 203);
    }

    #[test]
    fn conflict_plan_is_kept_for_display_but_cannot_apply() {
        let mut app = App {
            slim_result: Some(result_with_groups(vec![group(
                "exact_file-001",
                SlimKind::ExactFile,
                Some("/music/a.flac"),
                &["/music/a.flac", "/music/b.flac"],
            )])),
            ..App::default()
        };
        let _ = app.apply_slim_plan(Ok(SlimPlan {
            revision: 7,
            token: String::new(),
            entries: Vec::new(),
            conflicts: vec![v1vid_core::api::SlimPlanConflict {
                path: "/music/b.flac".into(),
                code: "organize_journal".into(),
                message: "路径被未回滚日志引用".into(),
            }],
            summary: SlimPlanSummary {
                conflicts: 1,
                ..Default::default()
            },
            quarantine_root: "/data/quarantine/slimming".into(),
        }));
        assert!(app.slim_plan.is_some());
        assert!(app.status.contains("冲突"));
        let _ = app.start_slim_apply();
        assert!(!app.slim_action_in_flight);
    }

    #[test]
    fn apply_requires_stopped_playback_and_valid_token() {
        let mut app = App {
            slim_plan: Some(SlimPlan {
                revision: 7,
                token: "token".into(),
                entries: Vec::new(),
                conflicts: Vec::new(),
                summary: SlimPlanSummary {
                    files: 1,
                    ..Default::default()
                },
                quarantine_root: "/data/quarantine/slimming".into(),
            }),
            player: v1vid_core::model::PlayerState {
                status: PlaybackStatus::Playing,
                ..Default::default()
            },
            ..App::default()
        };
        let _ = app.start_slim_apply();
        assert!(!app.slim_action_in_flight);
        assert!(app.status.contains("停止播放"));
    }

    #[test]
    fn finished_apply_clears_preview_and_records_completion() {
        let mut app = App {
            slim_running: true,
            slim_active_operation: Some("apply".into()),
            slim_result: Some(result_with_groups(Vec::new())),
            slim_plan: Some(SlimPlan {
                revision: 7,
                token: "token".into(),
                entries: Vec::new(),
                conflicts: Vec::new(),
                summary: SlimPlanSummary::default(),
                quarantine_root: "/data/quarantine/slimming".into(),
            }),
            ..App::default()
        };
        app.slim_selected.insert("/music/b.flac".into());
        let _ = app.install_slim_status(
            SlimStatus {
                running: false,
                last_journal: Some(v1vid_core::api::SlimJournalSummary {
                    id: "slim-1".into(),
                    state: "applied".into(),
                    phase: Some("applied".into()),
                    created_at: 1,
                    updated_at: 1,
                    files: 1,
                    moved: 1,
                    bytes: 100,
                    error: None,
                }),
                ..Default::default()
            },
            false,
        );
        assert!(!app.slim_running);
        assert!(app.slim_result.is_none());
        assert!(app.slim_plan.is_none());
        assert!(app.slim_selected.is_empty());
        assert_eq!(app.status, "曲库瘦身移出完成：文件已移入隔离区，可回滚");
    }

    #[test]
    fn analysis_failure_keeps_visible_error() {
        let mut app = App {
            slim_running: true,
            slim_active_operation: Some("analyze".into()),
            ..App::default()
        };
        let _ = app.install_slim_status(
            SlimStatus {
                running: false,
                last_error: Some("decode failed".into()),
                ..Default::default()
            },
            false,
        );
        assert_eq!(app.slim_error.as_deref(), Some("decode failed"));
        assert!(app.status.contains("decode failed"));
    }

    #[test]
    fn new_job_ignores_a_late_result_read() {
        let mut app = App {
            slim_running: true,
            ..App::default()
        };
        let _ = app.apply_slim_result(Ok(result_with_groups(vec![])));
        assert!(app.slim_result.is_none());
    }

    #[test]
    fn status_refresh_clears_result_lost_by_daemon_restart() {
        let mut app = App {
            slim_result: Some(result_with_groups(vec![group(
                "exact_file-001",
                SlimKind::ExactFile,
                Some("/music/a.flac"),
                &["/music/a.flac", "/music/b.flac"],
            )])),
            ..App::default()
        };
        let _ = app.install_slim_status(SlimStatus::default(), true);
        assert!(app.slim_result.is_none());
        assert!(app.slim_plan.is_none());
        assert!(app.slim_selected.is_empty());
    }

    #[test]
    fn plan_and_result_unknown_methods_mark_tab_unsupported() {
        let mut app = App::default();
        let _ = app.apply_slim_plan(Err("ipc: unknown method: library.slim.plan".into()));
        assert_eq!(app.slim_supported, Some(false));
        assert_eq!(app.slim_error, None);

        let mut app = App::default();
        let _ = app.apply_slim_result(Err("ipc: unknown method: library.slim.result".into()));
        assert_eq!(app.slim_supported, Some(false));
        assert_eq!(app.slim_error, None);
    }

    #[test]
    fn plan_failure_surfaces_error_and_clears_previous_plan() {
        let mut app = App::default();
        let _ = app.apply_slim_plan(Err("曲库在分析后已发生变化".into()));
        assert!(app.slim_plan.is_none());
        assert_eq!(app.slim_error.as_deref(), Some("曲库在分析后已发生变化"));
        assert!(app.status.contains("曲库在分析后已发生变化"));
    }

    #[test]
    fn stale_status_read_before_start_is_discarded() {
        let mut app = App {
            slim_status_in_flight: true,
            ..App::default()
        };
        let _ = app.apply_slim_started(Ok(SlimStatus {
            running: true,
            operation: Some("analyze".into()),
            ..Default::default()
        }));
        assert!(app.slim_running);
        assert!(app.slim_discard_status_read);
        let _ = app.apply_slim_status(Ok(SlimStatus {
            running: false,
            ..Default::default()
        }));
        assert!(app.slim_running);
        assert!(!app.slim_discard_status_read);
        assert!(app.slim_status_polled_at.is_none());
    }

    #[test]
    fn selection_changes_are_ignored_while_busy() {
        let mut app = App {
            slim_running: true,
            slim_result: Some(result_with_groups(vec![group(
                "exact_file-001",
                SlimKind::ExactFile,
                Some("/music/a.flac"),
                &["/music/a.flac", "/music/b.flac"],
            )])),
            ..App::default()
        };
        let _ = app.toggle_slim_remove("exact_file-001", "/music/b.flac");
        let _ = app.select_slim_group("exact_file-001");
        assert!(app.slim_selected.is_empty());
        assert!(app.slim_plan_request().removals.is_empty());
    }

    #[test]
    fn quarantine_list_errors_mark_only_quarantine_support() {
        let mut app = App::default();
        let _ = app.apply_slim_quarantine(Err(
            "ipc: unknown method: library.slim.quarantine.list".into()
        ));
        assert_eq!(app.slim_quarantine_supported, Some(false));
        assert_eq!(app.slim_quarantine_error, None);
        assert_eq!(app.slim_supported, None);

        let mut app = App::default();
        let _ = app.apply_slim_quarantine(Err("daemon offline".into()));
        assert_eq!(app.slim_quarantine_supported, None);
        assert_eq!(app.slim_quarantine_error.as_deref(), Some("daemon offline"));
        let _ = app.apply_slim_quarantine(Ok(SlimQuarantineList::default()));
        assert_eq!(app.slim_quarantine_supported, Some(true));
        assert!(app.slim_quarantine_error.is_none());
        assert!(app.slim_quarantine.is_some());
    }

    #[test]
    fn purge_plan_conflict_and_irreversible_two_click_arm() {
        let mut app = App {
            slim_quarantine: Some(SlimQuarantineList::default()),
            slim_quarantine_supported: Some(true),
            ..App::default()
        };
        let _ = app.apply_slim_purge_plan(Ok(SlimPurgePlan {
            quarantine_root: "/data/quarantine/slimming".into(),
            token: String::new(),
            ids: vec!["slim-1".into()],
            entries: Vec::new(),
            conflicts: vec![v1vid_core::api::SlimPlanConflict {
                path: "/data/quarantine/slimming/slim-1/a.flac".into(),
                code: "quarantine_hash_changed".into(),
                message: "内容变化".into(),
            }],
            summary: SlimPurgePlanSummary {
                operations: 1,
                conflicts: 1,
                ..Default::default()
            },
        }));
        assert!(app.slim_purge_plan.is_some());
        assert!(app.status.contains("冲突"));
        let _ = app.request_slim_purge_apply();
        assert!(!app.slim_purge_armed);

        let valid_plan = SlimPurgePlan {
            quarantine_root: "/data/quarantine/slimming".into(),
            token: "purge-token".into(),
            ids: vec!["slim-1".into()],
            entries: vec![v1vid_core::api::SlimPurgePlanEntry {
                journal_id: "slim-1".into(),
                remove_path: "/music/b.flac".into(),
                quarantine_path: "/data/quarantine/slimming/slim-1/b.flac".into(),
                size: 100,
                hash: "abc".into(),
            }],
            conflicts: Vec::new(),
            summary: SlimPurgePlanSummary {
                operations: 1,
                files: 1,
                bytes: 100,
                conflicts: 0,
            },
        };
        let _ = app.apply_slim_purge_plan(Ok(valid_plan.clone()));
        assert!(!app.slim_purge_armed);
        let _ = app.request_slim_purge_apply();
        assert!(app.slim_purge_armed);
        assert!(!app.slim_action_in_flight);

        app.player.status = PlaybackStatus::Playing;
        let _ = app.request_slim_purge_apply();
        assert!(!app.slim_purge_armed);
        assert!(app.status.contains("停止播放"));

        app.player.status = PlaybackStatus::Stopped;
        let _ = app.apply_slim_purge_plan(Ok(valid_plan));
        app.slim_purge_armed = true;
        app.clear_slim_purge_preview();
        assert!(app.slim_purge_plan.is_none());
        assert!(!app.slim_purge_armed);
    }

    #[test]
    fn purge_plan_failure_and_old_daemon_do_not_arm() {
        let mut app = App {
            slim_purge_armed: true,
            ..App::default()
        };
        let _ = app.apply_slim_purge_plan(Err(
            "ipc: unknown method: library.slim.quarantine.plan".into()
        ));
        assert_eq!(app.slim_quarantine_supported, Some(false));
        assert!(app.slim_purge_plan.is_none());
        assert!(!app.slim_purge_armed);

        let mut app = App::default();
        let _ = app.apply_slim_purge_plan(Err("invalid request".into()));
        assert_eq!(app.slim_error.as_deref(), Some("invalid request"));
        assert!(app.slim_purge_plan.is_none());
    }

    #[test]
    fn finished_purge_sets_permanent_completion_and_clears_preview() {
        let mut app = App {
            slim_running: true,
            slim_active_operation: Some("purge".into()),
            slim_purge_plan: Some(SlimPurgePlan {
                quarantine_root: "/data/quarantine/slimming".into(),
                token: "token".into(),
                ids: vec!["slim-1".into()],
                entries: Vec::new(),
                conflicts: Vec::new(),
                summary: SlimPurgePlanSummary::default(),
            }),
            slim_purge_armed: true,
            ..App::default()
        };
        let task = app.install_slim_status(
            SlimStatus {
                running: false,
                ..Default::default()
            },
            false,
        );
        drop(task);
        assert!(!app.slim_running);
        assert!(app.slim_purge_plan.is_none());
        assert!(!app.slim_purge_armed);
        assert!(app.status.contains("永久删除"));
        assert!(app.slim_quarantine_in_flight);
    }

    #[test]
    fn failed_purge_surfaces_error_and_refreshes_quarantine() {
        let mut app = App {
            slim_running: true,
            slim_active_operation: Some("purge".into()),
            ..App::default()
        };
        let task = app.install_slim_status(
            SlimStatus {
                running: false,
                last_error: Some("权限不足".into()),
                ..Default::default()
            },
            false,
        );
        drop(task);
        assert_eq!(app.slim_error.as_deref(), Some("权限不足"));
        assert!(app.status.contains("权限不足"));
        assert!(app.slim_quarantine_in_flight);
    }

    #[test]
    fn category_accordion_opens_one_category_at_a_time() {
        let mut app = App {
            slim_result: Some(result_with_groups(vec![
                group(
                    "exact_file-001",
                    SlimKind::ExactFile,
                    Some("/music/a.flac"),
                    &["/music/a.flac", "/music/b.flac"],
                ),
                group(
                    "audio_identical-001",
                    SlimKind::AudioIdentical,
                    Some("/music/c.wav"),
                    &["/music/c.wav", "/music/d.flac"],
                ),
            ])),
            ..App::default()
        };
        assert_eq!(app.slim_open_category, None);
        app.toggle_slim_category(SlimKind::ExactFile);
        assert_eq!(app.slim_open_category, Some(SlimKind::ExactFile));
        app.toggle_slim_category(SlimKind::ExactFile);
        assert_eq!(app.slim_open_category, None);
        app.toggle_slim_category(SlimKind::AudioIdentical);
        assert_eq!(app.slim_open_category, Some(SlimKind::AudioIdentical));
        app.toggle_slim_category(SlimKind::Review);
        assert_eq!(app.slim_open_category, Some(SlimKind::AudioIdentical));
    }

    #[test]
    fn purge_started_response_uses_purge_progress_state() {
        let mut app = App {
            slim_action_in_flight: true,
            ..App::default()
        };
        let _ = app.apply_slim_purge_started(Ok(SlimStatus {
            running: true,
            operation: Some("purge".into()),
            stage: Some("purge".into()),
            total: 2,
            bytes: 200,
            ..Default::default()
        }));
        assert!(!app.slim_action_in_flight);
        assert!(app.slim_running);
        assert_eq!(app.slim_active_operation.as_deref(), Some("purge"));
        assert_eq!(app.slim_status.operation.as_deref(), Some("purge"));
        assert!(app.slim_purge_plan.is_none());
        assert!(!app.slim_purge_armed);
    }
}
