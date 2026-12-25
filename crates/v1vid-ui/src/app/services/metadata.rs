//! Metadata-completion state for the tools page child tab.
//!
//! The daemon owns network providers, file writes, rescan and rollback. The UI
//! only requests inventory/preview on workers, starts a confirmed apply or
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
        let interval = if self.metadata_running {
            METADATA_POLL
        } else if self.metadata_error.is_some() && self.metadata_supported != Some(false) {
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
            Ok(status) => self.install_metadata_status(status),
            Err(error) => {
                if unsupported_method(&error) {
                    self.metadata_supported = Some(false);
                    self.metadata_error = None;
                    self.metadata_running = false;
                } else {
                    self.metadata_error = Some(error);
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
        self.metadata_error = None;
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
        }
        if !finished {
            return Task::none();
        }
        self.metadata_plan = None;
        self.metadata_inventory = None;
        self.metadata_action_in_flight = false;
        if let Some(error) = self.metadata_status.last_error.clone() {
            self.note_error("元数据补全失败", error);
        } else if rolled_back {
            self.set_status("元数据写入已回滚".into());
        } else {
            self.set_status("元数据补全完成；分类可能已过期".into());
        }
        Task::batch([self.refresh_library(), self.refresh_vocal()])
    }

    pub(crate) fn request_metadata_inventory(&mut self) -> Task<Message> {
        if self.metadata_inventory_in_flight
            || self.metadata_planning
            || self.metadata_running
            || self.metadata_action_in_flight
        {
            return Task::none();
        }
        self.metadata_inventory_in_flight = true;
        self.metadata_error = None;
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
        match result {
            Ok(inventory) => {
                self.metadata_supported = Some(true);
                self.metadata_error = None;
                self.metadata_inventory = Some(inventory);
            }
            Err(error) => {
                if unsupported_method(&error) {
                    self.metadata_supported = Some(false);
                    self.metadata_error = None;
                } else {
                    self.metadata_error = Some(error);
                }
            }
        }
        Task::none()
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
            || self.metadata_running
            || self.metadata_action_in_flight
            || self.metadata_supported == Some(false)
        {
            return Task::none();
        }
        let options = self.metadata_plan_options();
        self.metadata_planning = true;
        self.metadata_error = None;
        background::task(
            move || api::library_metadata_plan(&options).map_err(|error| error.to_string()),
            Message::MetadataPlanned,
        )
    }

    pub(crate) fn apply_metadata_plan(
        &mut self,
        result: Result<MetadataPlan, String>,
    ) -> Task<Message> {
        self.metadata_planning = false;
        match result {
            Ok(plan) => {
                self.metadata_supported = Some(true);
                self.metadata_error = None;
                self.metadata_plan = Some(plan);
                self.metadata_rollback_armed = false;
            }
            Err(error) => {
                if unsupported_method(&error) {
                    self.metadata_supported = Some(false);
                    self.metadata_error = None;
                } else {
                    self.metadata_error = Some(error);
                }
            }
        }
        Task::none()
    }

    pub(crate) fn start_metadata_apply(&mut self) -> Task<Message> {
        if self.metadata_running || self.metadata_planning || self.metadata_action_in_flight {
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
        if self.metadata_running || self.metadata_planning || self.metadata_action_in_flight {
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
