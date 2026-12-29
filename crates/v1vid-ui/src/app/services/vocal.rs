//! User-initiated vocal/instrumental classification state.
//!
//! The daemon owns the job and `track_vocal` table; this module only fetches
//! the snapshot on workers, derives counts/filters off the UI thread, polls
//! progress while a job is running and writes manual overrides. It never
//! starts classification unless the user presses a button.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use iced::Task;

use v1vid_core::api::{self, LibrarySnapshot, VocalClass, VocalEntry, VocalSnapshot, VocalSource};
use v1vid_core::model::{NoticeLevel, PlaybackStatus};
use v1vid_core::vocal::VocalStatus;

use crate::app::ipc_queue::ControlCommand;
use crate::app::{App, Message, View};
use crate::background;

/// How often the status is polled while the daemon reports a running job.
const VOCAL_POLL: Duration = Duration::from_secs(1);

/// Derived lookup and counters for the tools card and library filter. Built on
/// the worker that fetched the snapshot so the UI thread only swaps the result.
#[derive(Debug, Clone, Default)]
pub(crate) struct VocalDerived {
    entries: HashMap<String, VocalEntry>,
    pub(crate) total: usize,
    pub(crate) vocal: usize,
    pub(crate) instrumental: usize,
    pub(crate) unknown: usize,
    pub(crate) unclassified: usize,
    pub(crate) manual: usize,
    pub(crate) pending: usize,
}

impl VocalDerived {
    pub(crate) fn class_of(&self, path: &str) -> Option<VocalClass> {
        self.entries.get(path).map(|entry| entry.class)
    }

    pub(crate) fn entry(&self, path: &str) -> Option<&VocalEntry> {
        self.entries.get(path)
    }

    pub(crate) fn has_any_data(&self) -> bool {
        !self.entries.is_empty()
    }

    pub(crate) fn classified(&self) -> usize {
        self.total.saturating_sub(self.unclassified)
    }

    /// A track belongs in the manual review list if it has no row or is a
    /// model unknown. Metadata changes never affect this; manual verdicts
    /// (including manual unknown = 暂不) are cleared from the queue.
    pub(crate) fn is_pending(&self, path: &str) -> bool {
        match self.entries.get(path) {
            None => true,
            Some(entry) if entry.source == VocalSource::Manual => false,
            Some(entry) => entry.class == VocalClass::Unknown,
        }
    }

    fn recount(&mut self, tracks: &LibrarySnapshot) {
        self.total = tracks.len();
        self.vocal = 0;
        self.instrumental = 0;
        self.unknown = 0;
        self.unclassified = 0;
        self.manual = 0;
        self.pending = 0;
        for track in tracks.rows() {
            if self.is_pending(track.path()) {
                self.pending += 1;
            }
            match self.entries.get(track.path()) {
                Some(entry) => {
                    match entry.class {
                        VocalClass::Vocal => self.vocal += 1,
                        VocalClass::Instrumental => self.instrumental += 1,
                        VocalClass::Unknown => self.unknown += 1,
                    }
                    if entry.source == VocalSource::Manual {
                        self.manual += 1;
                    }
                }
                None => self.unclassified += 1,
            }
        }
    }

    fn set_manual_local(&mut self, path: &str, class: VocalClass, tracks: &LibrarySnapshot) {
        self.entries.insert(
            path.to_owned(),
            VocalEntry {
                path: path.to_owned(),
                class,
                score: None,
                source: VocalSource::Manual,
                model_id: None,
            },
        );
        self.recount(tracks);
    }
}

/// A fetched snapshot plus its derived lookup/counters, prepared off-thread.
#[derive(Debug, Clone)]
pub struct VocalPrepared {
    pub(crate) snapshot: Arc<VocalSnapshot>,
    pub(crate) derived: VocalDerived,
}

pub(crate) fn derive_vocal(snapshot: &VocalSnapshot, tracks: &LibrarySnapshot) -> VocalDerived {
    let entries = snapshot
        .entries
        .iter()
        .map(|entry| (entry.path.clone(), entry.clone()))
        .collect();
    let mut derived = VocalDerived {
        entries,
        ..VocalDerived::default()
    };
    derived.recount(tracks);
    derived
}

fn unsupported_method(error: &str) -> bool {
    error.contains("unknown method")
}

fn next_manual_class(current: VocalClass) -> VocalClass {
    match current {
        VocalClass::Unknown => VocalClass::Vocal,
        VocalClass::Vocal => VocalClass::Instrumental,
        VocalClass::Instrumental => VocalClass::Unknown,
    }
}

fn class_label(class: VocalClass) -> &'static str {
    match class {
        VocalClass::Vocal => "人声",
        VocalClass::Instrumental => "纯音乐",
        VocalClass::Unknown => "未判定",
    }
}

impl App {
    /// Fetches the vocal snapshot on a worker and derives its counters. The
    /// old-daemon answer ("unknown method") only marks tools unavailable; it
    /// never turns into a global error or affects other pages.
    pub(crate) fn refresh_vocal(&mut self) -> Task<Message> {
        if self.vocal_refresh_in_flight {
            self.vocal_refresh_pending = true;
            return Task::none();
        }
        self.vocal_refresh_in_flight = true;
        let tracks = Arc::clone(&self.tracks);
        background::task(
            move || {
                let snapshot = api::library_vocal_snapshot().map_err(|error| error.to_string())?;
                let snapshot = Arc::new(snapshot);
                let derived = derive_vocal(&snapshot, &tracks);
                Ok(VocalPrepared { snapshot, derived })
            },
            Message::VocalLoaded,
        )
    }

    pub(crate) fn apply_vocal_loaded(
        &mut self,
        result: Result<VocalPrepared, String>,
    ) -> Task<Message> {
        self.vocal_refresh_in_flight = false;
        let current_path = self.player.track.as_ref().map(|track| track.path.clone());
        let previous_class = current_path
            .as_deref()
            .and_then(|path| self.vocal_derived.class_of(path));
        let mut unlock_lyrics = false;
        match result {
            Ok(prepared) => {
                self.vocal_supported = Some(true);
                self.vocal_error = None;
                self.vocal_snapshot = prepared.snapshot;
                self.vocal_derived = prepared.derived;
                if self.view == View::Library {
                    self.refresh_wall_view();
                }
                if let Some(path) = current_path.as_deref() {
                    unlock_lyrics = previous_class == Some(VocalClass::Instrumental)
                        && self.vocal_derived.class_of(path) != Some(VocalClass::Instrumental);
                }
            }
            Err(error) => {
                if unsupported_method(&error) {
                    self.vocal_supported = Some(false);
                    self.vocal_error = None;
                    self.vocal_running = false;
                    self.vocal_status = VocalStatus::default();
                    self.vocal_snapshot = Arc::new(VocalSnapshot::default());
                    self.vocal_derived = VocalDerived::default();
                    if self.view == View::Library {
                        self.refresh_wall_view();
                    }
                } else {
                    self.vocal_error = Some(error);
                }
            }
        }

        let mut tasks = Vec::new();
        if unlock_lyrics && let Some(path) = current_path.as_deref() {
            tasks.push(self.relookup_current_lyrics(path));
        }
        if std::mem::take(&mut self.vocal_refresh_pending) {
            tasks.push(self.refresh_vocal());
        }
        if tasks.is_empty() {
            Task::none()
        } else {
            Task::batch(tasks)
        }
    }

    /// One status read when the tools page opens. Polling continues only if
    /// the daemon says a job is already running.
    pub(crate) fn request_vocal_status(&mut self) -> Task<Message> {
        if self.vocal_status_in_flight {
            return Task::none();
        }
        self.vocal_status_in_flight = true;
        self.vocal_status_polled_at = Some(Instant::now());
        background::task(
            || api::library_vocal_status().map_err(|error| error.to_string()),
            Message::VocalStatusLoaded,
        )
    }

    /// Polls progress only while a job is known to be running.
    pub(crate) fn poll_vocal(&mut self) -> Task<Message> {
        if !self.vocal_running || self.vocal_status_in_flight {
            return Task::none();
        }
        if self
            .vocal_status_polled_at
            .is_some_and(|at| at.elapsed() < VOCAL_POLL)
        {
            return Task::none();
        }
        self.vocal_status_in_flight = true;
        self.vocal_status_polled_at = Some(Instant::now());
        background::task(
            || api::library_vocal_status().map_err(|error| error.to_string()),
            Message::VocalPolled,
        )
    }

    pub(crate) fn apply_vocal_status(
        &mut self,
        result: Result<VocalStatus, String>,
        from_poll: bool,
    ) -> Task<Message> {
        self.vocal_status_in_flight = false;
        match result {
            Ok(status) => self.apply_vocal_status_value(status),
            Err(error) => {
                if unsupported_method(&error) {
                    self.vocal_supported = Some(false);
                    self.vocal_running = false;
                    self.vocal_error = None;
                } else {
                    self.vocal_error = Some(error);
                    if from_poll {
                        // Stop polling an unresponsive daemon instead of
                        // stranding the card in "running" forever.
                        self.vocal_running = false;
                    }
                }
                Task::none()
            }
        }
    }

    /// Applies a status answer and returns to fetching the snapshot once a job
    /// transitions from running to finished.
    fn apply_vocal_status_value(&mut self, status: VocalStatus) -> Task<Message> {
        let was_running = self.vocal_running;
        let finished = was_running && !status.running;
        self.vocal_supported = Some(true);
        self.vocal_status = status;
        self.vocal_running = self.vocal_status.running;
        if !self.vocal_running {
            self.vocal_cancelling = false;
        }

        if finished {
            let status = self.vocal_status.clone();
            let message = if status.cancelled {
                format!(
                    "人声分类已取消：已分析 {} · 跳过 {} · 错误 {}",
                    status.analyzed, status.skipped, status.errors
                )
            } else {
                format!(
                    "人声分类完成：已分析 {} · 跳过 {} · 错误 {}",
                    status.analyzed, status.skipped, status.errors
                )
            };
            if status.errors > 0 || status.last_error.is_some() {
                self.set_status_level(NoticeLevel::Warn, message);
            } else {
                self.set_status(message);
            }
            return self.refresh_vocal();
        }
        Task::none()
    }

    pub(crate) fn start_vocal(&mut self, force: bool) -> Task<Message> {
        if self.vocal_running || self.vocal_starting {
            return Task::none();
        }
        self.vocal_starting = true;
        self.vocal_error = None;
        background::task(
            move || {
                api::library_vocal_analyze(force)
                    .map_err(|error| error.to_string())
                    .and_then(|()| api::library_vocal_status().map_err(|error| error.to_string()))
            },
            Message::VocalStarted,
        )
    }

    pub(crate) fn apply_vocal_started(
        &mut self,
        result: Result<VocalStatus, String>,
    ) -> Task<Message> {
        self.vocal_starting = false;
        match result {
            Ok(status) => {
                self.vocal_supported = Some(true);
                self.vocal_error = None;
                let running = status.running;
                let task = self.apply_vocal_status_value(status);
                if running {
                    self.set_status("人声分类：进行中".into());
                }
                task
            }
            Err(error) => {
                if unsupported_method(&error) {
                    self.vocal_supported = Some(false);
                    self.vocal_error = None;
                } else {
                    self.vocal_error = Some(error.clone());
                }
                self.note_error("人声分类启动失败", error);
                Task::none()
            }
        }
    }

    pub(crate) fn cancel_vocal(&mut self) -> Task<Message> {
        if !self.vocal_running || self.vocal_cancelling {
            return Task::none();
        }
        self.vocal_cancelling = true;
        self.set_status("正在取消人声分类…".into());
        background::task(
            || api::library_vocal_cancel().map_err(|error| error.to_string()),
            Message::VocalCancelled,
        )
    }

    pub(crate) fn apply_vocal_cancelled(
        &mut self,
        result: Result<VocalStatus, String>,
    ) -> Task<Message> {
        match result {
            Ok(status) => self.apply_vocal_status_value(status),
            Err(error) => {
                self.vocal_cancelling = false;
                if unsupported_method(&error) {
                    self.vocal_supported = Some(false);
                    self.vocal_running = false;
                    self.vocal_error = None;
                } else {
                    self.vocal_error = Some(error.clone());
                }
                self.note_error("取消人声分类失败", error);
                Task::none()
            }
        }
    }

    /// Cycles the manual class for one track: unknown → vocal → instrumental →
    /// unknown. Manual rows always win over later model runs.
    pub(crate) fn cycle_vocal_mark(&mut self, path: String) -> Task<Message> {
        let current = self
            .vocal_derived
            .class_of(&path)
            .unwrap_or(VocalClass::Unknown);
        let next = next_manual_class(current);
        background::task(
            {
                let path = path.clone();
                move || {
                    let result =
                        api::library_vocal_set(&path, next).map_err(|error| error.to_string());
                    (path, next, result)
                }
            },
            |(path, class, result)| Message::VocalSetDone {
                path,
                class,
                result,
            },
        )
    }

    pub(crate) fn apply_vocal_set_done(
        &mut self,
        path: String,
        class: VocalClass,
        result: Result<(), String>,
    ) -> Task<Message> {
        match result {
            Ok(()) => {
                self.vocal_supported = Some(true);
                self.vocal_error = None;
                self.vocal_derived
                    .set_manual_local(&path, class, &self.tracks);
                if self.view == View::Library {
                    self.refresh_wall_view();
                }
                self.set_status(format!("分类标记：{}", class_label(class)));
                let vocal = self.refresh_vocal();
                let lyrics = if class != VocalClass::Instrumental {
                    self.relookup_current_lyrics(&path)
                } else {
                    Task::none()
                };
                Task::batch([vocal, lyrics])
            }
            Err(error) => {
                if unsupported_method(&error) {
                    self.vocal_supported = Some(false);
                    self.vocal_error = None;
                } else {
                    self.vocal_error = Some(error.clone());
                }
                self.note_error("分类标记失败", error);
                Task::none()
            }
        }
    }

    /// Writes one explicit manual track verdict (not a hidden cycle). Used by
    /// the playback detail overlay's correction buttons.
    pub(crate) fn judge_track(&mut self, path: String, class: VocalClass) -> Task<Message> {
        background::task(
            {
                let path = path.clone();
                move || {
                    let result =
                        api::library_vocal_set(&path, class).map_err(|error| error.to_string());
                    (path, class, result)
                }
            },
            |(path, class, result)| Message::VocalSetDone {
                path,
                class,
                result,
            },
        )
    }

    /// Manual review verdict: writes the class and, for vocal/instrumental,
    /// immediately moves its album side through the organizer (merging into
    /// an existing target category album directory when needed).
    pub(crate) fn judge_track_and_move(
        &mut self,
        path: String,
        class: VocalClass,
    ) -> Task<Message> {
        background::task(
            {
                let path = path.clone();
                move || {
                    let set_result =
                        api::library_vocal_set(&path, class).map_err(|error| error.to_string());
                    let move_result = if set_result.is_ok() && class != VocalClass::Unknown {
                        api::library_organize_move_path(&path)
                            .map(Some)
                            .map_err(|error| error.to_string())
                    } else {
                        Ok(None)
                    };
                    (path, class, set_result, move_result)
                }
            },
            |(path, class, set_result, move_result)| Message::VocalJudgeMoveDone {
                path,
                class,
                set_result,
                move_result,
            },
        )
    }

    pub(crate) fn apply_vocal_judge_move_done(
        &mut self,
        path: String,
        class: VocalClass,
        set_result: Result<(), String>,
        move_result: Result<Option<v1vid_core::api::OrganizeStatus>, String>,
    ) -> Task<Message> {
        if let Err(error) = set_result {
            return self.apply_vocal_set_done(path, class, Err(error));
        }
        self.vocal_supported = Some(true);
        self.vocal_error = None;
        self.vocal_derived
            .set_manual_local(&path, class, &self.tracks);
        if self.view == View::Library {
            self.refresh_wall_view();
        }
        let vocal = self.refresh_vocal();
        let lyrics = if class != VocalClass::Instrumental {
            self.relookup_current_lyrics(&path)
        } else {
            Task::none()
        };
        match move_result {
            Ok(Some(status)) => {
                self.set_status(format!("分类标记：{}", class_label(class)));
                let organize = self.apply_organize_started(Ok(status));
                Task::batch([vocal, lyrics, organize])
            }
            Ok(None) => {
                self.set_status(format!("分类标记：{}", class_label(class)));
                Task::batch([vocal, lyrics])
            }
            Err(error) => {
                self.set_status_level(
                    NoticeLevel::Warn,
                    format!("分类已保存，但文件移动失败：{error}"),
                );
                Task::batch([vocal, lyrics])
            }
        }
    }

    /// Plays pending songs in library order starting at `path`; clicking the
    /// same row toggles pause/resume. Used by the tools manual review list.
    pub(crate) fn audition_track(&mut self, path: String) -> Task<Message> {
        let paths: Vec<String> = self
            .tracks
            .rows()
            .filter(|row| self.vocal_derived.is_pending(row.path()))
            .map(|row| row.path().to_owned())
            .collect();
        let index = paths.iter().position(|candidate| candidate == &path);
        let (paths, index) = match index {
            Some(index) => (paths, index),
            None => (vec![path.clone()], 0),
        };
        if self
            .player
            .track
            .as_ref()
            .is_some_and(|track| track.path == path)
            && matches!(
                self.player.status,
                PlaybackStatus::Playing | PlaybackStatus::Paused
            )
        {
            return self.toggle_pause();
        }
        self.enqueue_control(ControlCommand::PlayQueue {
            paths,
            index,
            clear_status: false,
        });
        Task::none()
    }

    /// Inline audition button label for one song row.
    pub(crate) fn track_audition_label(&self, path: &str) -> &'static str {
        let Some(track) = self.player.track.as_ref() else {
            return "试听";
        };
        if track.path != path {
            return "试听";
        }
        match self.player.status {
            PlaybackStatus::Playing => "暂停",
            PlaybackStatus::Paused => "继续",
            PlaybackStatus::Stopped => "试听",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use v1vid_core::model::Track;

    fn snapshot(entries: Vec<VocalEntry>) -> VocalSnapshot {
        VocalSnapshot {
            revision: 1,
            entries,
        }
    }

    fn entry(path: &str, class: VocalClass, source: VocalSource) -> VocalEntry {
        VocalEntry {
            path: path.into(),
            class,
            score: None,
            source,
            model_id: None,
        }
    }

    fn tracks(paths: &[&str]) -> LibrarySnapshot {
        LibrarySnapshot::from_tracks(
            paths
                .iter()
                .map(|path| Track {
                    path: (*path).into(),
                    title: (*path).into(),
                    ..Track::default()
                })
                .collect(),
        )
    }

    #[test]
    fn derives_counts_and_class_filter_buckets() {
        let snapshot = snapshot(vec![
            entry("/a", VocalClass::Vocal, VocalSource::Model),
            entry("/b", VocalClass::Instrumental, VocalSource::Manual),
            entry("/c", VocalClass::Unknown, VocalSource::Model),
        ]);
        let derived = derive_vocal(&snapshot, &tracks(&["/a", "/b", "/c", "/d"]));
        assert_eq!(derived.total, 4);
        assert_eq!(derived.classified(), 3);
        assert_eq!(derived.vocal, 1);
        assert_eq!(derived.instrumental, 1);
        assert_eq!(derived.unknown, 1);
        assert_eq!(derived.unclassified, 1);
        assert_eq!(derived.manual, 1);
        assert_eq!(derived.pending, 2);
        assert!(derived.is_pending("/c"));
        assert!(derived.is_pending("/d"));
        assert!(!derived.is_pending("/a"));
        assert!(!derived.is_pending("/b"));
        assert_eq!(derived.class_of("/a"), Some(VocalClass::Vocal));
        assert_eq!(derived.class_of("/d"), None);
    }

    #[test]
    fn manual_local_update_keeps_counts_in_sync() {
        let tracks = tracks(&["/a", "/b"]);
        let mut derived = derive_vocal(&VocalSnapshot::default(), &tracks);
        assert_eq!(derived.unclassified, 2);

        assert_eq!(derived.pending, 2);
        derived.set_manual_local("/a", VocalClass::Vocal, &tracks);
        assert_eq!(derived.unclassified, 1);
        assert_eq!(derived.vocal, 1);
        assert_eq!(derived.manual, 1);
        assert_eq!(derived.pending, 1);
        // A manual unknown also clears the song from the review list.
        derived.set_manual_local("/b", VocalClass::Unknown, &tracks);
        assert_eq!(derived.pending, 0);
        assert_eq!(
            derived.entry("/a").map(|entry| entry.source),
            Some(VocalSource::Manual)
        );
    }

    #[test]
    fn an_old_daemon_error_marks_tools_unavailable_without_a_global_alert() {
        let app = App::default();
        let mut app = app;
        let error = "ipc: unknown method: library.vocal.snapshot".to_string();
        let _ = app.apply_vocal_loaded(Err(error));
        assert_eq!(app.vocal_supported, Some(false));
        assert_eq!(app.vocal_error, None);
        assert_eq!(app.status_level, NoticeLevel::Info);

        let mut app = App::default();
        let _ = app.apply_vocal_loaded(Err("daemon offline".into()));
        assert_eq!(app.vocal_supported, None);
        assert!(app.vocal_error.is_some());
        assert_eq!(app.status_level, NoticeLevel::Info);
    }

    #[test]
    fn manual_cycle_is_unknown_to_vocal_to_instrumental_to_unknown() {
        assert_eq!(next_manual_class(VocalClass::Unknown), VocalClass::Vocal);
        assert_eq!(
            next_manual_class(VocalClass::Vocal),
            VocalClass::Instrumental
        );
        assert_eq!(
            next_manual_class(VocalClass::Instrumental),
            VocalClass::Unknown
        );
    }

    #[test]
    fn finished_poll_reloads_snapshot_only_on_transition() {
        let mut app = App {
            vocal_running: true,
            ..App::default()
        };
        let status = VocalStatus {
            running: false,
            total: 4,
            done: 4,
            analyzed: 3,
            skipped: 1,
            ..VocalStatus::default()
        };
        let task = app.apply_vocal_status_value(status);
        // The refresh task is created but not driven by the test.
        drop(task);
        assert!(!app.vocal_running);
        assert!(app.status.contains("人声分类完成"));
    }
}
