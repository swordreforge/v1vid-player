//! Metadata-completion state for the tools page child tab.
//!
//! The daemon owns network providers, file writes, rescan and rollback. The UI
//! only requests inventory/plan on workers, starts a confirmed apply or
//! rollback, and polls progress while a task is running.

use std::time::{Duration, Instant};

use iced::Task;

use v1vid_core::api::{
    self, MetadataInventory, MetadataPlan, MetadataPlanOptions, MetadataSource, MetadataStatus,
};
use v1vid_core::model::{NoticeLevel, PlaybackStatus};

use crate::app::{App, Message};
use crate::background;

const METADATA_POLL: Duration = Duration::from_secs(1);
const METADATA_PROGRESS_POLL: Duration = Duration::from_millis(250);
const METADATA_RETRY: Duration = Duration::from_secs(3);

fn unsupported_method(error: &str) -> bool {
    error.contains("unknown method")
}

impl App {
    pub(crate) fn request_metadata_status(&mut self) -> Task<Message> {
        if self.metadata_status_in_flight {
            return Task::none();
        }
        self.metadata_status_in_flight = true;
        self.metadata_status_polled_at = Some(Instant::now());
        background::task(
            || api::library_metadata_status().map_err(|error| error.to_string()),
            Message::MetadataStatusLoaded,
        )
    }

    pub(crate) fn poll_metadata(&mut self) -> Task<Message> {
        if self.view != crate::app::View::Tools || self.metadata_status_in_flight {
            return Task::none();
        }
        let scanning = self.metadata_planning
            || self.metadata_inventory_in_flight
            || self.metadata_status.planning;
        let interval = if scanning {
            METADATA_PROGRESS_POLL
        } else if self.metadata_running || self.metadata_action_in_flight {
            METADATA_POLL
        } else if (self.metadata_status_error.is_some() || self.metadata_error.is_some())
            && self.metadata_supported != Some(false)
        {
            METADATA_RETRY
        } else {
            return Task::none();
        };
        if self
            .metadata_status_polled_at
            .is_some_and(|at| at.elapsed() < interval)
        {
            return Task::none();
        }
        self.metadata_status_in_flight = true;
        self.metadata_status_polled_at = Some(Instant::now());
        background::task(
            || api::library_metadata_status().map_err(|error| error.to_string()),
            Message::MetadataPolled,
        )
    }

    pub(crate) fn apply_metadata_status(
        &mut self,
        result: Result<MetadataStatus, String>,
        from_poll: bool,
    ) -> Task<Message> {
        self.metadata_status_in_flight = false;
        match result {
            Ok(mut status) => {
                self.metadata_status_error = None;
                if !self.metadata_planning && !self.metadata_inventory_in_flight {
                    // A poll launched while planning can arrive after the
                    // plan/inventory response already cleared the preview.
                    if matches!(status.operation.as_deref(), Some("inventory" | "plan"))
                        || status.planning
                    {
                        status.planning = false;
                        status.operation = None;
                        status.total = 0;
                        status.done = 0;
                        status.stage_done = 0;
                        status.stage_total = 0;
                        status.current = None;
                    }
                }
                self.install_metadata_status(status)
            }
            Err(error) => {
                if unsupported_method(&error) {
                    self.metadata_supported = Some(false);
                    self.metadata_error = None;
                    self.metadata_status_error = None;
                    self.metadata_running = false;
                } else {
                    // A status-read failure must never erase a plan/apply
                    // operation error; show it as its own transient issue.
                    self.metadata_status_error = Some(error);
                    if from_poll {
                        self.metadata_running = false;
                    }
                }
                Task::none()
            }
        }
    }

    fn install_metadata_status(&mut self, status: MetadataStatus) -> Task<Message> {
        self.metadata_supported = Some(true);
        let was_running = self.metadata_running;
        let finished = was_running && !status.running;
        let rolled_back = status
            .last_journal
            .as_ref()
            .is_some_and(|journal| journal.state == "rolled_back");
        self.metadata_running = status.running;
        self.metadata_status = status;
        if !self.metadata_running {
            self.metadata_rollback_armed = false;
            self.metadata_archive_armed = false;
        }
        if !finished {
            return Task::none();
        }
        self.metadata_plan = None;
        self.metadata_inventory = None;
        self.metadata_action_in_flight = false;
        if let Some(error) = self.metadata_status.last_error.clone() {
            let failed_journal = self
                .metadata_status
                .last_journal
                .as_ref()
                .filter(|journal| journal.state == "applied" && journal.failed > 0);
            self.metadata_error = Some(error.clone());
            if let Some(journal) = failed_journal {
                let changed = self.metadata_status.changed;
                self.note_error(
                    "元数据补全部分失败",
                    format!(
                        "已写入 {changed} 个文件，{} 个文件失败（已写入的部分会保留，可稍后回滚）；{error}",
                        journal.failed
                    ),
                );
            } else {
                self.note_error("元数据补全失败", error);
            }
        } else if rolled_back {
            self.metadata_error = None;
            self.set_status("元数据写入已回滚；歌曲分类结果保持不变".into());
        } else {
            self.metadata_error = None;
            self.set_status("元数据补全完成；歌曲分类结果保持不变".into());
        }
        Task::batch([self.refresh_library(), self.refresh_vocal()])
    }

    pub(crate) fn request_metadata_inventory(&mut self) -> Task<Message> {
        if self.metadata_inventory_in_flight
            || self.metadata_planning
            || self.metadata_running
            || self.metadata_action_in_flight
            || self.metadata_status.planning
        {
            return Task::none();
        }
        self.metadata_inventory_in_flight = true;
        self.metadata_error = None;
        self.metadata_status_error = None;
        self.metadata_status_polled_at = None;
        self.metadata_status.planning = false;
        self.metadata_status.operation = Some("inventory".into());
        self.metadata_status.total = 0;
        self.metadata_status.done = 0;
        self.metadata_status.stage_done = 0;
        self.metadata_status.stage_total = 1;
        self.metadata_status.errors = 0;
        self.metadata_status.current = Some("准备盘点…".into());
        self.metadata_status.last_error = None;
        background::task(
            || api::library_metadata_inventory().map_err(|error| error.to_string()),
            Message::MetadataInventoryLoaded,
        )
    }

    pub(crate) fn apply_metadata_inventory(
        &mut self,
        result: Result<MetadataInventory, String>,
    ) -> Task<Message> {
        self.metadata_inventory_in_flight = false;
        self.clear_progress_status();
        match result {
            Ok(inventory) => {
                self.metadata_supported = Some(true);
                self.metadata_error = None;
                let summary = format!(
                    "盘点完成：{} 个文件 / {} 个目录，缺标题 {}、缺艺术家 {}、缺专辑 {}、缺封面 {}",
                    inventory.files,
                    inventory.folders,
                    inventory.missing.title,
                    inventory.missing.artist,
                    inventory.missing.album,
                    inventory.missing.cover
                );
                self.metadata_inventory = Some(inventory);
                self.set_status(summary);
            }
            Err(error) => {
                if unsupported_method(&error) {
                    self.metadata_supported = Some(false);
                    self.metadata_error = None;
                } else {
                    self.metadata_error = Some(error.clone());
                    self.note_error("元数据盘点失败", error);
                }
            }
        }
        Task::none()
    }

    fn clear_progress_status(&mut self) {
        if matches!(
            self.metadata_status.operation.as_deref(),
            Some("inventory" | "plan")
        ) || self.metadata_status.planning
        {
            self.metadata_status.planning = false;
            self.metadata_status.operation = None;
            self.metadata_status.total = 0;
            self.metadata_status.done = 0;
            self.metadata_status.stage_done = 0;
            self.metadata_status.stage_total = 0;
            self.metadata_status.current = None;
        }
    }

    fn metadata_plan_options(&self) -> MetadataPlanOptions {
        let sources = if self.metadata_online {
            vec![
                MetadataSource::Deezer,
                MetadataSource::Itunes,
                MetadataSource::Qq,
            ]
        } else {
            Vec::new()
        };
        MetadataPlanOptions {
            sources,
            sidecar: self.metadata_sidecar,
            ..MetadataPlanOptions::default()
        }
    }

    pub(crate) fn request_metadata_plan(&mut self) -> Task<Message> {
        if self.metadata_planning
            || self.metadata_inventory_in_flight
            || self.metadata_running
            || self.metadata_action_in_flight
            || self.metadata_supported == Some(false)
            || self.metadata_status.planning
        {
            return Task::none();
        }
        let options = self.metadata_plan_options();
        self.metadata_planning = true;
        self.metadata_error = None;
        self.metadata_status_error = None;
        self.metadata_plan = None;
        self.metadata_status_polled_at = None;
        self.metadata_status.planning = true;
        self.metadata_status.operation = Some("plan".into());
        self.metadata_status.total = 0;
        self.metadata_status.done = 0;
        self.metadata_status.stage_done = 0;
        self.metadata_status.stage_total = 1;
        self.metadata_status.errors = 0;
        self.metadata_status.current = Some("准备生成计划…".into());
        self.metadata_status.last_error = None;
        background::task(
            move || -> Result<MetadataPlan, String> {
                api::library_metadata_plan_start(&options).map_err(|error| error.to_string())?;
                loop {
                    let status =
                        api::library_metadata_status().map_err(|error| error.to_string())?;
                    if !status.planning {
                        if let Some(error) = status.last_error {
                            return Err(error);
                        }
                        return api::library_metadata_plan_result()
                            .map_err(|error| error.to_string());
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
            },
            Message::MetadataPlanned,
        )
    }

    pub(crate) fn apply_metadata_plan(
        &mut self,
        result: Result<MetadataPlan, String>,
    ) -> Task<Message> {
        self.metadata_planning = false;
        self.clear_progress_status();
        match result {
            Ok(plan) => {
                self.metadata_supported = Some(true);
                self.metadata_error = None;
                let summary = if plan.summary.changed_files == 0 && plan.summary.covers == 0 {
                    format!(
                        "补全计划已生成，但没有可写入的字段或封面（跳过 {}，歧义 {}，不支持 {}）",
                        plan.summary.skipped, plan.summary.ambiguous, plan.summary.unsupported
                    )
                } else {
                    format!(
                        "补全计划已生成：可写入 {} 个文件（{} 项字段，{} 张封面）；计划已就绪",
                        plan.summary.changed_files, plan.summary.field_changes, plan.summary.covers
                    )
                };
                self.metadata_plan = Some(plan);
                self.metadata_rollback_armed = false;
                self.set_status(summary);
            }
            Err(error) => {
                if unsupported_method(&error) {
                    self.metadata_supported = Some(false);
                    self.metadata_error = None;
                } else {
                    self.metadata_error = Some(error.clone());
                    self.note_error("元数据补全计划生成失败", error);
                }
            }
        }
        Task::none()
    }

    pub(crate) fn start_metadata_apply(&mut self) -> Task<Message> {
        if self.metadata_running
            || self.metadata_planning
            || self.metadata_inventory_in_flight
            || self.metadata_action_in_flight
            || self.metadata_status.planning
        {
            return Task::none();
        }
        let Some(plan) = self.metadata_plan.as_ref() else {
            return Task::none();
        };
        if plan.summary.changed_files == 0 && plan.summary.covers == 0 {
            return Task::none();
        }
        if self.player.status != PlaybackStatus::Stopped {
            self.set_status_level(NoticeLevel::Warn, "先停止播放再写入元数据".into());
            return Task::none();
        }
        let token = plan.token.clone();
        self.metadata_action_in_flight = true;
        self.metadata_error = None;
        self.metadata_status_error = None;
        background::task(
            move || api::library_metadata_apply(&token, true).map_err(|error| error.to_string()),
            Message::MetadataStarted,
        )
    }

    pub(crate) fn apply_metadata_started(
        &mut self,
        result: Result<MetadataStatus, String>,
    ) -> Task<Message> {
        self.metadata_action_in_flight = false;
        match result {
            Ok(status) => {
                self.metadata_status_polled_at = Some(Instant::now());
                if !status.running && status.journal_id.is_some() {
                    self.metadata_running = true;
                }
                let running = status.running;
                let task = self.install_metadata_status(status);
                if running {
                    self.set_status("元数据补全：进行中".into());
                }
                task
            }
            Err(error) => {
                if unsupported_method(&error) {
                    self.metadata_supported = Some(false);
                    self.metadata_error = None;
                } else {
                    self.metadata_error = Some(error.clone());
                }
                self.note_error("元数据补全启动失败", error);
                Task::none()
            }
        }
    }

    pub(crate) fn request_metadata_rollback(&mut self) -> Task<Message> {
        if self.metadata_running
            || self.metadata_planning
            || self.metadata_inventory_in_flight
            || self.metadata_action_in_flight
            || self.metadata_status.planning
        {
            return Task::none();
        }
        if self.metadata_status.rollback_journal.is_none() {
            self.metadata_rollback_armed = false;
            return Task::none();
        }
        if !self.metadata_rollback_armed {
            self.metadata_rollback_armed = true;
            return Task::none();
        }
        if self.player.status != PlaybackStatus::Stopped {
            self.metadata_rollback_armed = false;
            self.set_status_level(NoticeLevel::Warn, "先停止播放再回滚元数据写入".into());
            return Task::none();
        }
        self.metadata_rollback_armed = false;
        self.metadata_action_in_flight = true;
        self.metadata_error = None;
        self.metadata_status_error = None;
        background::task(
            || api::library_metadata_rollback(None).map_err(|error| error.to_string()),
            Message::MetadataRollbackStarted,
        )
    }

    pub(crate) fn apply_metadata_rollback_started(
        &mut self,
        result: Result<MetadataStatus, String>,
    ) -> Task<Message> {
        self.metadata_action_in_flight = false;
        match result {
            Ok(status) => {
                self.metadata_status_polled_at = Some(Instant::now());
                if !status.running && status.journal_id.is_some() {
                    self.metadata_running = true;
                }
                let running = status.running;
                let task = self.install_metadata_status(status);
                if running {
                    self.set_status("元数据回滚：进行中".into());
                }
                task
            }
            Err(error) => {
                if unsupported_method(&error) {
                    self.metadata_supported = Some(false);
                    self.metadata_error = None;
                } else {
                    self.metadata_error = Some(error.clone());
                }
                self.note_error("元数据回滚启动失败", error);
                Task::none()
            }
        }
    }

    pub(crate) fn request_metadata_archive(&mut self) -> Task<Message> {
        let busy = self.metadata_running
            || self.metadata_planning
            || self.metadata_inventory_in_flight
            || self.metadata_action_in_flight
            || self.metadata_archive_in_flight
            || self.metadata_status.planning;
        if busy {
            return Task::none();
        }
        if !self.metadata_archive_armed {
            self.metadata_archive_armed = true;
            return Task::none();
        }
        self.metadata_archive_armed = false;
        self.metadata_archive_in_flight = true;
        self.metadata_error = None;
        background::task(
            || api::library_metadata_archive(None, true).map_err(|error| error.to_string()),
            Message::MetadataArchived,
        )
    }

    pub(crate) fn apply_metadata_archived(
        &mut self,
        result: Result<v1vid_core::api::JournalArchiveResult, String>,
    ) -> Task<Message> {
        self.metadata_archive_in_flight = false;
        self.metadata_archive_armed = false;
        match result {
            Ok(result) => {
                self.metadata_supported = Some(true);
                self.metadata_error = None;
                let count = result.archived.len();
                self.set_status(format!(
                    "已归档 {count} 条旧元数据日志（放弃回滚；归档目录：{}），曲库瘦身不再被这些日志阻塞",
                    result.archive_dir
                ));
                self.request_metadata_status()
            }
            Err(error) => {
                self.metadata_error = Some(error.clone());
                self.note_error("归档旧元数据日志失败", error);
                Task::none()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_successful_status_poll_does_not_clear_failed_plan_error() {
        use crate::app::View;
        let mut app = App {
            view: View::Tools,
            ..App::default()
        };
        let _ = app.apply_metadata_plan(Err("provider down".into()));
        assert_eq!(app.metadata_error.as_deref(), Some("provider down"));
        let late = MetadataStatus {
            running: false,
            planning: true,
            operation: Some("plan".into()),
            total: 404,
            done: 12,
            stage_done: 1,
            stage_total: 6,
            current: Some("联网检索 1/6".into()),
            ..MetadataStatus::default()
        };
        let _ = app.apply_metadata_status(Ok(late), true);
        assert_eq!(app.metadata_error.as_deref(), Some("provider down"));
        assert!(!app.metadata_status.planning);
        assert!(app.metadata_status.operation.is_none());
        assert!(app.metadata_plan.is_none());
    }

    #[test]
    fn empty_plan_reports_that_nothing_is_writable() {
        let mut app = App::default();
        let plan = MetadataPlan {
            token: "t".into(),
            options: Default::default(),
            summary: v1vid_core::api::MetadataSummary {
                albums: 3,
                skipped: 3,
                ambiguous: 1,
                unsupported: 2,
                ..Default::default()
            },
            entries: Vec::new(),
        };
        let _ = app.apply_metadata_plan(Ok(plan));
        assert!(app.metadata_plan.is_some());
        assert!(app.status.contains("没有可写入"));
        assert!(app.status.contains("歧义 1"));
        assert!(app.status.contains("不支持 2"));
    }

    #[test]
    fn status_poll_errors_do_not_clear_operation_errors() {
        let mut app = App::default();
        let _ = app.apply_metadata_plan(Err("provider timeout".into()));
        assert_eq!(app.metadata_error.as_deref(), Some("provider timeout"));

        let _ = app.apply_metadata_status(Err("status read timeout".into()), true);
        assert_eq!(app.metadata_error.as_deref(), Some("provider timeout"));
        assert_eq!(
            app.metadata_status_error.as_deref(),
            Some("status read timeout")
        );

        let _ = app.apply_metadata_status(Ok(MetadataStatus::default()), true);
        assert_eq!(app.metadata_error.as_deref(), Some("provider timeout"));
        assert!(app.metadata_status_error.is_none());
    }

    #[test]
    fn planning_status_keeps_overall_and_stage_progress() {
        use crate::app::View;
        let mut app = App {
            view: View::Tools,
            metadata_planning: true,
            ..App::default()
        };
        let status = MetadataStatus {
            running: false,
            planning: true,
            operation: Some("plan".into()),
            total: 419,
            done: 120,
            stage_done: 3,
            stage_total: 18,
            current: Some("联网检索 3/18：iTunes · query".into()),
            ..MetadataStatus::default()
        };
        let _ = app.apply_metadata_status(Ok(status), true);
        assert!(app.metadata_status.planning);
        assert_eq!(app.metadata_status.done, 120);
        assert_eq!(app.metadata_status.total, 419);
        assert_eq!(app.metadata_status.stage_done, 3);
        assert_eq!(app.metadata_status.stage_total, 18);
    }

    #[test]
    fn old_daemon_without_metadata_methods_is_marked_unsupported() {
        let mut app = App::default();
        let _ = app.apply_metadata_plan(Err("ipc: unknown method: library.metadata.plan".into()));
        assert_eq!(app.metadata_supported, Some(false));
        assert_eq!(app.metadata_error, None);

        let mut app = App::default();
        let _ = app.apply_metadata_inventory(Err("daemon offline".into()));
        assert_eq!(app.metadata_supported, None);
        assert!(app.metadata_error.is_some());
    }

    #[test]
    fn late_progress_poll_does_not_revive_progress_after_plan_response() {
        use crate::app::View;
        let mut app = App {
            view: View::Tools,
            metadata_planning: true,
            ..App::default()
        };
        let active = MetadataStatus {
            running: false,
            operation: Some("plan".into()),
            total: 419,
            done: 120,
            stage_done: 2,
            stage_total: 8,
            current: Some("联网检索 2/8".into()),
            ..MetadataStatus::default()
        };
        let _ = app.apply_metadata_status(Ok(active), true);
        assert_eq!(app.metadata_status.operation.as_deref(), Some("plan"));
        assert_eq!(app.metadata_status.done, 120);
        assert_eq!(app.metadata_status.total, 419);

        let plan = MetadataPlan {
            token: "token".into(),
            options: Default::default(),
            summary: Default::default(),
            entries: Vec::new(),
        };
        let _ = app.apply_metadata_plan(Ok(plan));
        assert!(!app.metadata_planning);
        assert!(app.metadata_status.operation.is_none());

        // A status request started before the response can arrive late.
        let late = MetadataStatus {
            running: false,
            operation: Some("plan".into()),
            total: 419,
            done: 400,
            current: Some("整理补全计划".into()),
            ..MetadataStatus::default()
        };
        let _ = app.apply_metadata_status(Ok(late), true);
        assert!(app.metadata_status.operation.is_none());
        assert_eq!(app.metadata_status.done, 0);
        assert!(app.metadata_plan.is_some());
    }

    #[test]
    fn archiving_old_metadata_journals_needs_second_click_and_resets_state() {
        let mut app = App::default();
        let _ = app.request_metadata_archive();
        assert!(app.metadata_archive_armed);
        assert!(!app.metadata_archive_in_flight);
        let _ = app.apply_metadata_archived(Ok(v1vid_core::api::JournalArchiveResult {
            archived: vec!["m1".into(), "m2".into()],
            archive_dir: "/data/metadata/archive".into(),
        }));
        assert!(!app.metadata_archive_armed);
        assert!(!app.metadata_archive_in_flight);
        assert!(
            app.status.contains("已归档 2 条旧元数据日志"),
            "{}",
            app.status
        );
        assert!(app.metadata_status_in_flight);

        let mut app = App::default();
        let _ = app.apply_metadata_archived(Err("存在损坏的元数据日志".into()));
        assert!(
            app.metadata_error
                .as_deref()
                .is_some_and(|error| error.contains("损坏"))
        );
    }

    #[test]
    fn finished_metadata_job_clears_preview_and_refreshes() {
        let mut app = App {
            metadata_running: true,
            metadata_plan: Some(MetadataPlan {
                token: "t".into(),
                options: Default::default(),
                summary: Default::default(),
                entries: Vec::new(),
            }),
            ..App::default()
        };
        let status = MetadataStatus {
            running: false,
            journal_id: Some("j1".into()),
            ..MetadataStatus::default()
        };
        let task = app.install_metadata_status(status);
        drop(task);
        assert!(app.metadata_plan.is_none());
        assert!(!app.metadata_running);
        assert!(app.status.contains("元数据补全完成"));
    }

    #[test]
    fn partial_metadata_failure_keeps_written_files_and_shows_attribution() {
        let mut app = App {
            metadata_running: true,
            ..App::default()
        };
        let status = MetadataStatus {
            running: false,
            operation: None,
            total: 2,
            done: 2,
            changed: 1,
            errors: 1,
            last_error: Some(
                "1 个文件失败，1 个文件已成功写入；失败原因：生成写入副本失败（/music/B/02.wav）：Permission denied (os error 13)"
                    .into(),
            ),
            last_journal: Some(v1vid_core::api::MetadataJournalSummary {
                id: "j1".into(),
                created_at: 1,
                updated_at: 1,
                state: "applied".into(),
                files: 2,
                fields: 2,
                covers: 0,
                failed: 1,
                failures: vec![v1vid_core::api::MetadataFailure {
                    path: "/music/B/02.wav".into(),
                    error: "生成写入副本失败（/music/B/02.wav）：Permission denied (os error 13)".into(),
                }],
                error: Some("1 个文件失败，1 个文件已成功写入".into()),
            }),
            rollback_journal: Some(v1vid_core::api::MetadataJournalSummary {
                id: "j1".into(),
                created_at: 1,
                updated_at: 1,
                state: "applied".into(),
                files: 2,
                fields: 2,
                covers: 0,
                failed: 1,
                failures: vec![v1vid_core::api::MetadataFailure {
                    path: "/music/B/02.wav".into(),
                    error: "生成写入副本失败（/music/B/02.wav）：Permission denied (os error 13)".into(),
                }],
                error: Some("1 个文件失败，1 个文件已成功写入".into()),
            }),
            journal_id: Some("j1".into()),
            ..MetadataStatus::default()
        };
        let _ = app.install_metadata_status(status);
        assert!(app.status.contains("部分失败"), "{}", app.status);
        assert!(app.status.contains("已写入 1 个文件"), "{}", app.status);
        assert!(app.status.contains("02.wav"), "{}", app.status);
        assert!(
            app.metadata_error
                .as_deref()
                .is_some_and(|error| error.contains("Permission denied")),
            "{:?}",
            app.metadata_error
        );
    }
}
