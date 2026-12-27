//! Classification-based file relocation state for the tools page.
//!
//! The daemon owns the filesystem/DB transaction and journal. The UI only
//! requests a read-only preview, starts a confirmed move/rollback on a
//! background worker, and polls progress while a task is running.

use std::time::{Duration, Instant};

use iced::Task;

use v1vid_core::api::{self, OrganizePlan, OrganizeStatus};
use v1vid_core::model::{NoticeLevel, PlaybackStatus};

use crate::app::{App, Message};
use crate::background;

const ORGANIZE_POLL: Duration = Duration::from_secs(1);

fn unsupported_method(error: &str) -> bool {
    error.contains("unknown method")
}

/// How long a failed status read waits before the tools page retries while
/// the daemon may simply have been busy (for example during classification).
const ORGANIZE_RETRY: Duration = Duration::from_secs(3);

impl App {
    /// One status read when entering the tools page (also loads journal
    /// summaries after a daemon restart).
    pub(crate) fn request_organize_status(&mut self) -> Task<Message> {
        if self.organize_status_in_flight {
            return Task::none();
        }
        self.organize_status_in_flight = true;
        self.organize_status_polled_at = Some(Instant::now());
        background::task(
            || api::library_organize_status().map_err(|error| error.to_string()),
            Message::OrganizeStatusLoaded,
        )
    }

    /// Polls while a move/rollback job is running, and retries a transient
    /// read error occasionally while the tools page stays open.
    pub(crate) fn poll_organize(&mut self) -> Task<Message> {
        if self.view != crate::app::View::Tools || self.organize_status_in_flight {
            return Task::none();
        }
        let interval = if self.organize_running {
            ORGANIZE_POLL
        } else if self.organize_error.is_some() && self.organize_supported != Some(false) {
            ORGANIZE_RETRY
        } else {
            return Task::none();
        };
        if self
            .organize_status_polled_at
            .is_some_and(|at| at.elapsed() < interval)
        {
            return Task::none();
        }
        self.organize_status_in_flight = true;
        self.organize_status_polled_at = Some(Instant::now());
        background::task(
            || api::library_organize_status().map_err(|error| error.to_string()),
            Message::OrganizePolled,
        )
    }

    pub(crate) fn apply_organize_status(
        &mut self,
        result: Result<OrganizeStatus, String>,
        from_poll: bool,
    ) -> Task<Message> {
        self.organize_status_in_flight = false;
        match result {
            Ok(status) => self.install_organize_status(status),
            Err(error) => {
                if unsupported_method(&error) {
                    self.organize_supported = Some(false);
                    self.organize_error = None;
                    self.organize_running = false;
                } else {
                    self.organize_error = Some(error);
                    if from_poll {
                        self.organize_running = false;
                    }
                }
                Task::none()
            }
        }
    }

    fn install_organize_status(&mut self, status: OrganizeStatus) -> Task<Message> {
        self.organize_supported = Some(true);
        self.organize_error = None;
        let was_running = self.organize_running;
        let finished = was_running && !status.running;
        let rolled_back = status
            .last_journal
            .as_ref()
            .is_some_and(|journal| journal.state == "rolled_back");
        self.organize_running = status.running;
        self.organize_status = status;
        if !self.organize_running {
            self.organize_rollback_armed = false;
            self.organize_archive_armed = false;
        }
        if !finished {
            return Task::none();
        }

        self.organize_plan = None;
        self.organize_action_in_flight = false;
        if let Some(error) = self.organize_status.last_error.clone() {
            self.note_error("文件整理失败", error);
        } else if rolled_back {
            self.set_status("文件整理已回滚".into());
        } else {
            self.set_status("文件移动完成".into());
        }
        Task::batch([self.refresh_library(), self.refresh_vocal()])
    }

    /// Dry-run: computes the plan on a worker and stores it for preview.
    pub(crate) fn request_organize_plan(&mut self) -> Task<Message> {
        if self.organize_planning || self.organize_running || self.organize_action_in_flight {
            return Task::none();
        }
        self.organize_planning = true;
        self.organize_error = None;
        background::task(
            || api::library_organize_plan().map_err(|error| error.to_string()),
            Message::OrganizePlanned,
        )
    }

    pub(crate) fn apply_organize_plan(
        &mut self,
        result: Result<OrganizePlan, String>,
    ) -> Task<Message> {
        self.organize_planning = false;
        match result {
            Ok(plan) => {
                self.organize_supported = Some(true);
                self.organize_error = None;
                self.organize_plan = Some(plan);
                self.organize_rollback_armed = false;
            }
            Err(error) => {
                if unsupported_method(&error) {
                    self.organize_supported = Some(false);
                    self.organize_error = None;
                } else {
                    self.organize_error = Some(error);
                }
            }
        }
        Task::none()
    }

    pub(crate) fn start_organize_apply(&mut self) -> Task<Message> {
        if self.organize_running || self.organize_planning || self.organize_action_in_flight {
            return Task::none();
        }
        let Some(plan) = self.organize_plan.as_ref() else {
            return Task::none();
        };
        if plan.summary.movable == 0 || plan.summary.conflicts > 0 || !plan.space_ok {
            return Task::none();
        }
        if self.player.status != PlaybackStatus::Stopped {
            self.set_status_level(NoticeLevel::Warn, "先停止播放再移动文件".into());
            return Task::none();
        }
        let token = plan.token.clone();
        self.organize_action_in_flight = true;
        self.organize_error = None;
        background::task(
            move || api::library_organize_apply(&token, true).map_err(|error| error.to_string()),
            Message::OrganizeStarted,
        )
    }

    pub(crate) fn apply_organize_started(
        &mut self,
        result: Result<OrganizeStatus, String>,
    ) -> Task<Message> {
        self.organize_action_in_flight = false;
        match result {
            Ok(status) => {
                self.organize_status_polled_at = Some(Instant::now());
                if !status.running && status.journal_id.is_some() {
                    // A tiny plan can finish before the start reply arrives.
                    self.organize_running = true;
                }
                let running = status.running;
                let verifying = status.operation.as_deref() == Some("verify");
                let task = self.install_organize_status(status);
                if running {
                    self.set_status(
                        if verifying {
                            "文件移动：校验计划中"
                        } else {
                            "文件移动：进行中"
                        }
                        .into(),
                    );
                }
                task
            }
            Err(error) => {
                if unsupported_method(&error) {
                    self.organize_supported = Some(false);
                    self.organize_error = None;
                } else {
                    self.organize_error = Some(error.clone());
                }
                self.note_error("文件移动启动失败", error);
                Task::none()
            }
        }
    }

    pub(crate) fn request_organize_rollback(&mut self) -> Task<Message> {
        if self.organize_running || self.organize_planning || self.organize_action_in_flight {
            return Task::none();
        }
        if self.organize_status.rollback_journal.is_none() {
            self.organize_rollback_armed = false;
            return Task::none();
        }
        if !self.organize_rollback_armed {
            self.organize_rollback_armed = true;
            return Task::none();
        }
        if self.player.status != PlaybackStatus::Stopped {
            self.organize_rollback_armed = false;
            self.set_status_level(NoticeLevel::Warn, "先停止播放再回滚文件移动".into());
            return Task::none();
        }
        self.organize_rollback_armed = false;
        self.organize_action_in_flight = true;
        self.organize_error = None;
        background::task(
            || api::library_organize_rollback(None).map_err(|error| error.to_string()),
            Message::OrganizeRollbackStarted,
        )
    }

    pub(crate) fn apply_organize_rollback_started(
        &mut self,
        result: Result<OrganizeStatus, String>,
    ) -> Task<Message> {
        self.organize_action_in_flight = false;
        match result {
            Ok(status) => {
                self.organize_status_polled_at = Some(Instant::now());
                if !status.running && status.journal_id.is_some() {
                    self.organize_running = true;
                }
                let running = status.running;
                let task = self.install_organize_status(status);
                if running {
                    self.set_status("文件回滚：进行中".into());
                }
                task
            }
            Err(error) => {
                if unsupported_method(&error) {
                    self.organize_supported = Some(false);
                    self.organize_error = None;
                } else {
                    self.organize_error = Some(error.clone());
                }
                self.note_error("文件回滚启动失败", error);
                Task::none()
            }
        }
    }

    pub(crate) fn request_organize_archive(&mut self) -> Task<Message> {
        if self.organize_running
            || self.organize_planning
            || self.organize_action_in_flight
            || self.organize_archive_in_flight
        {
            return Task::none();
        }
        if !self.organize_archive_armed {
            self.organize_archive_armed = true;
            return Task::none();
        }
        self.organize_archive_armed = false;
        self.organize_archive_in_flight = true;
        self.organize_error = None;
        background::task(
            || api::library_organize_archive(None, true).map_err(|error| error.to_string()),
            Message::OrganizeArchived,
        )
    }

    pub(crate) fn apply_organize_archived(
        &mut self,
        result: Result<v1vid_core::api::JournalArchiveResult, String>,
    ) -> Task<Message> {
        self.organize_archive_in_flight = false;
        self.organize_archive_armed = false;
        match result {
            Ok(result) => {
                self.organize_supported = Some(true);
                self.organize_error = None;
                let count = result.archived.len();
                self.set_status(format!(
                    "已归档 {count} 条旧整理日志（放弃回滚；归档目录：{}），曲库瘦身不再被这些日志阻塞",
                    result.archive_dir
                ));
                self.request_organize_status()
            }
            Err(error) => {
                self.organize_error = Some(error.clone());
                self.note_error("归档旧整理日志失败", error);
                Task::none()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archiving_old_organize_journals_needs_second_click_and_resets_state() {
        let mut app = App::default();
        let _ = app.request_organize_archive();
        assert!(app.organize_archive_armed);
        assert!(!app.organize_archive_in_flight);
        let _ = app.apply_organize_archived(Ok(v1vid_core::api::JournalArchiveResult {
            archived: vec!["j1".into()],
            archive_dir: "/data/organize/archive".into(),
        }));
        assert!(!app.organize_archive_armed);
        assert!(!app.organize_archive_in_flight);
        assert!(
            app.status.contains("已归档 1 条旧整理日志"),
            "{}",
            app.status
        );
        assert!(app.organize_status_in_flight);

        let mut app = App::default();
        let _ = app.apply_organize_archived(Err("存在未完成的整理日志".into()));
        assert!(
            app.organize_error
                .as_deref()
                .is_some_and(|error| error.contains("未完成"))
        );
    }

    #[test]
    fn an_old_daemon_without_organize_methods_is_marked_unsupported() {
        let mut app = App::default();
        let _ = app.apply_organize_plan(Err("ipc: unknown method: library.organize.plan".into()));
        assert_eq!(app.organize_supported, Some(false));
        assert_eq!(app.organize_error, None);
        assert_eq!(app.status_level, NoticeLevel::Info);

        let mut app = App::default();
        let _ = app.apply_organize_plan(Err("daemon offline".into()));
        assert_eq!(app.organize_supported, None);
        assert!(app.organize_error.is_some());
    }

    #[test]
    fn finished_job_clears_the_preview_and_refreshes_library() {
        let mut app = App {
            organize_running: true,
            organize_plan: Some(OrganizePlan {
                mode: v1vid_core::api::OrganizeMode::File,
                token: "old".into(),
                entries: Vec::new(),
                entries_total: 0,
                entries_truncated: false,
                summary: Default::default(),
                required_bytes: 0,
                available_bytes: None,
                space_ok: true,
                space_error: None,
            }),
            ..App::default()
        };
        let status = OrganizeStatus {
            running: false,
            journal_id: Some("j1".into()),
            ..OrganizeStatus::default()
        };
        let task = app.install_organize_status(status);
        drop(task);
        assert!(app.organize_plan.is_none());
        assert!(!app.organize_running);
        assert_eq!(app.status, "文件移动完成");
    }
}
