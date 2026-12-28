//! Read-only audio-test state for the fifth tools sub-tab.
//!
//! The daemon owns the single-worker analysis, report retention and stale-id
//! rejection. The UI only starts explicit scopes, polls status while a job is
//! running, pages through the current report and requests cancellation. It
//! never starts a job on entry and never offers target or write actions.

use std::time::{Duration, Instant};

use iced::Task;

use v1vid_core::api::{
    self, AudioTestAnalyzeRequest, AudioTestCategory, AudioTestDeclaredQuality, AudioTestQuery,
    AudioTestReportPage, AudioTestScope, AudioTestSort, AudioTestStatus,
};

use crate::app::{App, Message, ToolsTab, View};
use crate::background;

const AUDIO_TEST_PROGRESS_POLL: Duration = Duration::from_millis(250);
const AUDIO_TEST_RETRY: Duration = Duration::from_secs(3);

fn unsupported_method(error: &str) -> bool {
    error.contains("unknown method")
}

impl App {
    /// True while a read-only job or page load is active.
    pub(crate) fn audio_test_busy(&self) -> bool {
        self.audio_test_running
            || self.audio_test_starting
            || self.audio_test_cancelling
            || self.audio_test_page_in_flight
    }

    fn mark_audio_test_unsupported(&mut self) {
        self.audio_test_supported = Some(false);
        self.audio_test_error = None;
        self.audio_test_status_error = None;
        self.audio_test_starting = false;
        self.audio_test_cancelling = false;
        self.audio_test_running = false;
        self.audio_test_status_in_flight = false;
        self.audio_test_page_in_flight = false;
        self.audio_test_status = AudioTestStatus::default();
        self.audio_test_page = None;
        self.audio_test_cursor = 0;
        self.audio_test_page_in_flight_query = None;
        self.audio_test_page_reload_pending = false;
        self.audio_test_chart_entry = None;
        self.audio_test_chart_channel = Some(0);
    }

    /// One status read when entering the tab or clicking refresh; never
    /// starts analysis.
    pub(crate) fn request_audio_test_status(&mut self) -> Task<Message> {
        if self.audio_test_status_in_flight || self.audio_test_supported == Some(false) {
            return Task::none();
        }
        self.audio_test_status_in_flight = true;
        self.audio_test_status_polled_at = Some(Instant::now());
        background::task(
            || api::library_audio_test_status(None).map_err(|error| error.to_string()),
            Message::AudioTestStatusLoaded,
        )
    }

    /// Polls while a job is running and retries transient status errors slowly.
    pub(crate) fn poll_audio_test(&mut self) -> Task<Message> {
        if self.view != View::Tools
            || self.tools_tab != ToolsTab::AudioTest
            || self.audio_test_status_in_flight
            || self.audio_test_supported == Some(false)
        {
            return Task::none();
        }
        let interval = if self.audio_test_status_error.is_some() {
            AUDIO_TEST_RETRY
        } else if self.audio_test_running || self.audio_test_starting || self.audio_test_cancelling
        {
            AUDIO_TEST_PROGRESS_POLL
        } else {
            return Task::none();
        };
        if self
            .audio_test_status_polled_at
            .is_some_and(|at| at.elapsed() < interval)
        {
            return Task::none();
        }
        self.audio_test_status_in_flight = true;
        self.audio_test_status_polled_at = Some(Instant::now());
        background::task(
            || api::library_audio_test_status(None).map_err(|error| error.to_string()),
            Message::AudioTestPolled,
        )
    }

    pub(crate) fn apply_audio_test_status(
        &mut self,
        result: Result<AudioTestStatus, String>,
    ) -> Task<Message> {
        self.audio_test_status_in_flight = false;
        if std::mem::take(&mut self.audio_test_discard_status_read) {
            self.audio_test_status_polled_at = None;
            return Task::none();
        }
        match result {
            Ok(status) => self.install_audio_test_status(status),
            Err(error) => {
                if unsupported_method(&error) {
                    self.mark_audio_test_unsupported();
                } else {
                    self.audio_test_status_error = Some(error);
                }
                Task::none()
            }
        }
    }

    fn install_audio_test_status(&mut self, status: AudioTestStatus) -> Task<Message> {
        let was_running = self.audio_test_running;
        let running = status.running;
        let cancelled = status.cancelled;
        let report_ready = status.report_ready;
        let report_id = status.report_id.clone();
        let last_error = status.last_error.clone();
        self.audio_test_supported = Some(true);
        self.audio_test_status_error = None;
        self.audio_test_running = running;
        self.audio_test_status = status;
        if running {
            self.audio_test_page = None;
            self.audio_test_cursor = 0;
        } else {
            self.audio_test_cancelling = false;
        }
        let page_matches = self
            .audio_test_page
            .as_ref()
            .is_some_and(|page| report_id.as_deref() == Some(page.report.report_id.as_str()));
        if !page_matches {
            self.audio_test_page = None;
            self.audio_test_cursor = 0;
        }

        let mut tasks = Vec::new();
        if was_running && !running {
            if cancelled {
                self.audio_test_error = None;
                self.set_status("音频测试已取消".into());
            } else if let Some(error) = last_error.clone() {
                self.audio_test_error = Some(error.clone());
                self.note_error("音频测试失败", error);
            } else {
                self.audio_test_error = None;
                self.set_status("音频测试完成".into());
            }
            tasks.push(self.refresh_library());
        } else if !running
            && !cancelled
            && let Some(error) = last_error
            && self.audio_test_error.is_none()
        {
            self.audio_test_error = Some(error);
        }

        if !running
            && report_ready
            && let Some(report_id) = report_id
            && !page_matches
            && !self.audio_test_page_in_flight
        {
            tasks.push(self.request_audio_test_page(report_id, 0));
        }
        Task::batch(tasks)
    }

    pub(crate) fn start_audio_test(&mut self, scope: AudioTestScope) -> Task<Message> {
        if self.audio_test_supported == Some(false) {
            return Task::none();
        }
        let request = match scope {
            AudioTestScope::Paths => {
                let Some(track) = self.player.track.as_ref() else {
                    self.audio_test_error = Some("当前没有可检查的曲目".into());
                    return Task::none();
                };
                AudioTestAnalyzeRequest {
                    scope,
                    mode: self.audio_test_mode,
                    paths: vec![track.path.clone()],
                }
            }
            AudioTestScope::HighRate | AudioTestScope::Library => AudioTestAnalyzeRequest {
                scope,
                mode: self.audio_test_mode,
                paths: Vec::new(),
            },
        };
        self.begin_audio_test(request)
    }

    pub(crate) fn start_audio_test_paths(&mut self, paths: Vec<String>) -> Task<Message> {
        if self.audio_test_supported == Some(false) {
            return Task::none();
        }
        if paths.is_empty() {
            self.audio_test_error = Some("请先选择至少一个曲库文件或专辑".into());
            return Task::none();
        }
        self.begin_audio_test(AudioTestAnalyzeRequest {
            scope: AudioTestScope::Paths,
            mode: self.audio_test_mode,
            paths,
        })
    }

    fn begin_audio_test(&mut self, request: AudioTestAnalyzeRequest) -> Task<Message> {
        self.audio_test_starting = true;
        self.audio_test_cancelling = false;
        self.audio_test_error = None;
        self.audio_test_status_error = None;
        self.audio_test_page = None;
        self.audio_test_cursor = 0;
        self.audio_test_page_reload_pending = false;
        self.audio_test_chart_entry = None;
        self.audio_test_chart_channel = Some(0);
        self.audio_test_picker = None;
        if self.audio_test_status_in_flight {
            self.audio_test_discard_status_read = true;
        }
        background::task(
            move || api::library_audio_test_analyze(&request).map_err(|error| error.to_string()),
            Message::AudioTestStarted,
        )
    }

    pub(crate) fn audio_test_selected_album_paths(&self) -> Vec<String> {
        if self.audio_test_selected_albums.is_empty() {
            return Vec::new();
        }
        let mut paths = std::collections::BTreeSet::new();
        for group in &self.wall_groups {
            if !self.audio_test_selected_albums.contains(&group.key) {
                continue;
            }
            for &index in &group.indices {
                if let Some(row) = self.tracks.row(index) {
                    paths.insert(row.path().to_string());
                }
            }
        }
        paths.into_iter().collect()
    }

    pub(crate) fn apply_audio_test_started(
        &mut self,
        result: Result<AudioTestStatus, String>,
    ) -> Task<Message> {
        self.audio_test_starting = false;
        match result {
            Ok(status) => {
                self.audio_test_error = None;
                self.audio_test_status_error = None;
                self.audio_test_status_polled_at = Some(Instant::now());
                self.install_audio_test_status(status)
            }
            Err(error) => {
                if unsupported_method(&error) {
                    self.mark_audio_test_unsupported();
                } else {
                    self.audio_test_error = Some(error.clone());
                    self.note_error("音频测试启动失败", error);
                }
                Task::none()
            }
        }
    }

    pub(crate) fn cancel_audio_test(&mut self) -> Task<Message> {
        if !self.audio_test_running && !self.audio_test_starting {
            return Task::none();
        }
        let Some(job_id) = self.audio_test_status.job_id.clone() else {
            return Task::none();
        };
        if self.audio_test_cancelling || self.audio_test_status.cancelled {
            return Task::none();
        }
        self.audio_test_cancelling = true;
        if self.audio_test_status_in_flight {
            self.audio_test_discard_status_read = true;
        }
        background::task(
            move || api::library_audio_test_cancel(&job_id).map_err(|error| error.to_string()),
            Message::AudioTestCancelled,
        )
    }

    pub(crate) fn apply_audio_test_cancelled(
        &mut self,
        result: Result<AudioTestStatus, String>,
    ) -> Task<Message> {
        self.audio_test_cancelling = false;
        match result {
            Ok(status) => self.install_audio_test_status(status),
            Err(error) => {
                if unsupported_method(&error) {
                    self.mark_audio_test_unsupported();
                } else {
                    self.audio_test_error = Some(error.clone());
                    self.note_error("音频测试取消失败", error);
                }
                Task::none()
            }
        }
    }

    pub(crate) fn refresh_audio_test(&mut self) -> Task<Message> {
        self.audio_test_error = None;
        self.audio_test_status_error = None;
        let status = self.request_audio_test_status();
        let page = match self.audio_test_status.report_id.clone() {
            Some(report_id)
                if !self.audio_test_running
                    && self.audio_test_status.report_ready
                    && self.audio_test_supported != Some(false) =>
            {
                self.request_audio_test_page(report_id, self.audio_test_cursor)
            }
            _ => Task::none(),
        };
        Task::batch([status, page])
    }

    fn reload_audio_test_report(&mut self) -> Task<Message> {
        self.audio_test_cursor = 0;
        if self.audio_test_running
            || self.audio_test_supported == Some(false)
            || !self.audio_test_status.report_ready
        {
            return Task::none();
        }
        let Some(report_id) = self.audio_test_status.report_id.clone() else {
            return Task::none();
        };
        self.audio_test_page_reload_pending = true;
        self.request_audio_test_page(report_id, 0)
    }

    pub(crate) fn apply_audio_test_search(&mut self) -> Task<Message> {
        let trimmed = self.audio_test_search_draft.trim().to_string();
        self.audio_test_search_draft = trimmed.clone();
        self.audio_test_query.search = trimmed;
        self.reload_audio_test_report()
    }

    pub(crate) fn set_audio_test_category(&mut self, category: AudioTestCategory) -> Task<Message> {
        self.audio_test_query.category = category;
        self.reload_audio_test_report()
    }

    pub(crate) fn set_audio_test_declared_quality(
        &mut self,
        quality: AudioTestDeclaredQuality,
    ) -> Task<Message> {
        self.audio_test_query.declared_quality = quality;
        self.reload_audio_test_report()
    }

    pub(crate) fn set_audio_test_sort(&mut self, sort: AudioTestSort) -> Task<Message> {
        self.audio_test_query.sort = sort;
        self.reload_audio_test_report()
    }

    pub(crate) fn clear_audio_test_filter(&mut self) -> Task<Message> {
        self.audio_test_query = AudioTestQuery::default();
        self.audio_test_search_draft.clear();
        self.reload_audio_test_report()
    }

    pub(crate) fn request_audio_test_page(
        &mut self,
        report_id: String,
        cursor: usize,
    ) -> Task<Message> {
        if self.audio_test_supported == Some(false) {
            return Task::none();
        }
        if self.audio_test_page_in_flight {
            self.audio_test_page_reload_pending = true;
            return Task::none();
        }
        self.audio_test_page_in_flight = true;
        self.audio_test_page_reload_pending = false;
        let query = self.audio_test_query.clone();
        self.audio_test_page_in_flight_query = Some(query.clone());
        background::task(
            move || {
                api::library_audio_test_result_with_query(
                    &report_id,
                    cursor,
                    v1vid_core::audio_test::AUDIO_TEST_DEFAULT_PAGE_LIMIT,
                    &query,
                )
                .map_err(|error| error.to_string())
            },
            Message::AudioTestPageLoaded,
        )
    }

    pub(crate) fn apply_audio_test_page(
        &mut self,
        result: Result<AudioTestReportPage, String>,
    ) -> Task<Message> {
        self.audio_test_page_in_flight = false;
        let requested = self.audio_test_page_in_flight_query.take();
        let pending = std::mem::take(&mut self.audio_test_page_reload_pending);
        let mut reload = false;
        match result {
            Ok(page) => {
                let current = self.audio_test_status.report_id.as_deref()
                    == Some(page.report.report_id.as_str())
                    && !self.audio_test_running;
                if current {
                    let echo_matches = requested
                        .as_ref()
                        .is_none_or(|requested| requested == &page.query);
                    if !echo_matches {
                        if page.query == AudioTestQuery::default() {
                            // Old daemon ignored the query and returned the full
                            // report. Revert to the unfiltered view and explain.
                            self.audio_test_query = AudioTestQuery::default();
                            self.audio_test_search_draft.clear();
                            self.audio_test_cursor = page.cursor;
                            self.audio_test_page = Some(page);
                            self.audio_test_error =
                                Some("当前 daemon 不支持报告筛选，已显示全部条目".into());
                        } else {
                            reload = true;
                        }
                    } else if pending
                        || requested
                            .as_ref()
                            .is_some_and(|requested| requested != &self.audio_test_query)
                    {
                        reload = true;
                    } else {
                        self.audio_test_cursor = page.cursor;
                        self.audio_test_page = Some(page);
                        self.audio_test_error = None;
                    }
                }
            }
            Err(error) => {
                if unsupported_method(&error) {
                    self.mark_audio_test_unsupported();
                } else {
                    self.audio_test_error = Some(format!("读取音频测试结果失败：{error}"));
                }
            }
        }
        if reload && !self.audio_test_running && self.audio_test_supported != Some(false) {
            let Some(report_id) = self.audio_test_status.report_id.clone() else {
                return Task::none();
            };
            return self.request_audio_test_page(report_id, 0);
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use v1vid_core::api::{AudioTestMode, AudioTestReportSummary};

    fn page(report_id: &str) -> AudioTestReportPage {
        AudioTestReportPage {
            report: AudioTestReportSummary {
                report_id: report_id.into(),
                library_revision: 1,
                algorithm_version: "cliff-v2-a1".into(),
                mode: AudioTestMode::Full,
                read_only: true,
                calibrated: false,
                complete: true,
                created_at: 1,
                total: 0,
                analyzed: 0,
                skipped: 0,
                errors: 0,
            },
            cursor: 0,
            entries: Vec::new(),
            next_cursor: None,
            matched: 0,
            query: AudioTestQuery::default(),
        }
    }

    #[test]
    fn empty_explicit_paths_are_rejected_inline() {
        let mut app = App {
            audio_test_supported: Some(true),
            ..App::default()
        };
        let _ = app.start_audio_test_paths(Vec::new());
        assert_eq!(
            app.audio_test_error.as_deref(),
            Some("请先选择至少一个曲库文件或专辑")
        );
        assert!(!app.audio_test_starting);
    }

    #[test]
    fn stale_pages_and_old_daemon_are_rejected() {
        let mut app = App {
            view: View::Tools,
            tools_tab: ToolsTab::AudioTest,
            audio_test_supported: Some(true),
            audio_test_status: AudioTestStatus {
                report_id: Some("report-1".into()),
                report_ready: true,
                ..AudioTestStatus::default()
            },
            ..App::default()
        };

        let _ = app.apply_audio_test_page(Ok(page("report-old")));
        assert!(app.audio_test_page.is_none());
        let _ = app.apply_audio_test_page(Ok(page("report-1")));
        assert_eq!(
            app.audio_test_page
                .as_ref()
                .map(|page| page.report.report_id.as_str()),
            Some("report-1")
        );

        app.audio_test_status_in_flight = true;
        let _ = app
            .apply_audio_test_status(Err("ipc: unknown method: library.audio_test.status".into()));
        assert_eq!(app.audio_test_supported, Some(false));
        assert!(app.audio_test_page.is_none());
        assert_eq!(app.audio_test_status.job_id, None);
    }

    #[test]
    fn report_filter_queries_are_echoed_and_stale_or_old_daemon_pages_handled() {
        let query = AudioTestQuery {
            category: AudioTestCategory::Cliff,
            ..AudioTestQuery::default()
        };
        let mut app = App {
            view: View::Tools,
            tools_tab: ToolsTab::AudioTest,
            audio_test_supported: Some(true),
            audio_test_status: AudioTestStatus {
                report_id: Some("report-1".into()),
                report_ready: true,
                ..AudioTestStatus::default()
            },
            audio_test_query: query.clone(),
            audio_test_page_in_flight: true,
            audio_test_page_in_flight_query: Some(query.clone()),
            ..App::default()
        };
        let mut filtered = page("report-1");
        filtered.query = query.clone();
        filtered.matched = 2;
        let _ = app.apply_audio_test_page(Ok(filtered));
        assert_eq!(
            app.audio_test_page.as_ref().map(|page| page.matched),
            Some(2)
        );
        assert_eq!(app.audio_test_error, None);

        // An old daemon ignores the query and returns the default query echo.
        app.audio_test_query = query.clone();
        app.audio_test_search_draft = "x".into();
        app.audio_test_page_in_flight = true;
        app.audio_test_page_in_flight_query = Some(query.clone());
        let _ = app.apply_audio_test_page(Ok(page("report-1")));
        assert_eq!(app.audio_test_query, AudioTestQuery::default());
        assert_eq!(app.audio_test_search_draft, "");
        assert!(
            app.audio_test_error
                .as_deref()
                .is_some_and(|error| error.contains("不支持报告筛选"))
        );
        assert!(app.audio_test_page.is_some());

        // A stale response for an older query is discarded and reloaded.
        let latest = AudioTestQuery {
            category: AudioTestCategory::Mirror,
            ..AudioTestQuery::default()
        };
        app.audio_test_query = latest.clone();
        app.audio_test_page = None;
        app.audio_test_page_in_flight = true;
        app.audio_test_page_in_flight_query = Some(query.clone());
        app.audio_test_page_reload_pending = false;
        let mut stale = page("report-1");
        stale.query = query;
        let _ = app.apply_audio_test_page(Ok(stale));
        assert!(app.audio_test_page.is_none());
        assert!(app.audio_test_page_in_flight);
        assert_eq!(
            app.audio_test_page_in_flight_query
                .as_ref()
                .map(|query| query.category),
            Some(AudioTestCategory::Mirror)
        );
    }

    #[test]
    fn discarded_status_read_does_not_overwrite_running_job() {
        let mut app = App {
            audio_test_supported: Some(true),
            audio_test_status_in_flight: true,
            audio_test_discard_status_read: true,
            audio_test_running: true,
            audio_test_status: AudioTestStatus {
                running: true,
                job_id: Some("job-new".into()),
                ..AudioTestStatus::default()
            },
            ..App::default()
        };
        let _ = app.apply_audio_test_status(Ok(AudioTestStatus {
            running: false,
            job_id: Some("job-old".into()),
            report_ready: true,
            report_id: Some("report-old".into()),
            ..AudioTestStatus::default()
        }));
        assert!(app.audio_test_running);
        assert_eq!(app.audio_test_status.job_id.as_deref(), Some("job-new"));
        assert!(app.audio_test_page.is_none());
    }
}
