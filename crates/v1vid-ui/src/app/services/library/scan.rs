//! Library scan start and background status polling.

use std::time::{Duration, Instant};

use iced::Task;

use v1vid_core::api;
use v1vid_core::scan::ScanStatus;

use crate::app::{App, Message};
use crate::background;

/// How often the UI asks the daemon about a running scan.
pub(super) const SCAN_POLL: Duration = Duration::from_secs(2);
/// How often to look for a scan started elsewhere while none is known to run.
/// A scan triggered from this window is reported by its command immediately;
/// this slower poll only catches `ctl scan` or another client.
pub(super) const SCAN_IDLE_POLL: Duration = Duration::from_secs(30);

/// A scan has finished since the last look: the generation moved on and nothing
/// is running any more.
pub(super) fn scan_finished(seen: Option<u64>, status: &ScanStatus) -> bool {
    !status.running && seen.is_some_and(|seen| status.generation > seen)
}

impl App {
    /// Starts a scan on a worker, then reports the result as `ScanStarted`.
    /// The progress and reload are followed by `poll_scan`.
    pub(crate) fn scan(&mut self) -> Task<Message> {
        background::task(
            || api::library_scan().map_err(|error| error.to_string()),
            Message::ScanStarted,
        )
    }

    pub(crate) fn apply_scan_started(&mut self, result: Result<ScanStatus, String>) {
        match result {
            Ok(status) => {
                if let Some(error) = &status.last_error {
                    self.note_error("scan failed", error);
                } else {
                    self.set_status("扫描中…".into());
                }
                // A scan already running comes back as `running = true`, so the
                // button reflects the daemon's answer rather than the click.
                self.scan_running = status.running;
                self.scan_polled_at = None;
            }
            Err(error) => self.note_error("scan failed", error),
        }
    }

    /// Follows the library scan on a worker: shows progress and reloads the
    /// tracks once it has finished. Asked every few seconds, not on every tick.
    pub(crate) fn poll_scan(&mut self) -> Task<Message> {
        if self.scan_poll_in_flight {
            return Task::none();
        }
        let interval = if self.scan_running {
            SCAN_POLL
        } else {
            SCAN_IDLE_POLL
        };
        let due = self
            .scan_polled_at
            .is_none_or(|at| at.elapsed() >= interval);
        if !due {
            return Task::none();
        }
        self.scan_polled_at = Some(Instant::now());
        self.scan_poll_in_flight = true;

        background::task(
            || api::library_scan_status().map_err(|error| error.to_string()),
            Message::ScanPolled,
        )
    }

    /// Applies one background scan-status answer.
    pub(crate) fn apply_scan_polled(
        &mut self,
        result: Result<ScanStatus, String>,
    ) -> Task<Message> {
        self.scan_poll_in_flight = false;
        let Ok(status) = result else {
            // The daemon stopped answering; leaving the flag set would strand
            // the button on "扫描中" until the next successful start.
            self.scan_running = false;
            return Task::none();
        };

        let finished = scan_finished(self.scan_generation, &status);
        self.scan_generation = Some(status.generation);
        self.scan_running = status.running;

        if finished {
            match (&status.last_error, &status.last) {
                (Some(error), _) => self.set_status_level(
                    v1vid_core::model::NoticeLevel::Error,
                    format!("扫描失败：{error}"),
                ),
                (None, Some(report)) => self.set_status(format!("扫描完成：{report}")),
                (None, None) => self.set_status("扫描完成".into()),
            }
            return self.refresh_library();
        }

        if status.running {
            self.set_status(format!(
                "扫描中：已读取 {} 个文件，入库 {} 首",
                status.current.scanned, status.current.indexed
            ));
        }
        Task::none()
    }
}
