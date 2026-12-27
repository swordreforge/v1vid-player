//! Background analysis/apply/rollback state for library slimming.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::api::dto::{
    SlimAnalyzeOptions, SlimPlan, SlimPlanRequest, SlimPurgePlan, SlimPurgeRequest,
    SlimQuarantineList, SlimResult, SlimStatus,
};
use crate::db::Db;
use crate::error::{Error, Result};
use crate::player::Player;

use super::analysis::analyze_with_progress;
use super::apply::{recover_interrupted, run_apply, run_rollback};
use super::journal::{is_recoverable, is_rollback_recoverable, journal_summaries, scan_journals};
use super::plan::{self, BuiltSlimPlan};
use super::purge::{self, BuiltPurgePlan};
use super::{SlimPaths, SlimProgress};

pub struct SlimJob {
    running: AtomicBool,
    cancel: AtomicBool,
    files_busy: AtomicBool,
    status: Mutex<SlimStatus>,
    result: Mutex<Option<SlimResult>>,
    plan: Mutex<Option<BuiltSlimPlan>>,
    purge_plan: Mutex<Option<BuiltPurgePlan>>,
    paths: SlimPaths,
}

impl SlimJob {
    pub fn new() -> Arc<Self> {
        Self::with_paths(SlimPaths::production())
    }

    pub(crate) fn with_paths(paths: SlimPaths) -> Arc<Self> {
        Arc::new(Self {
            running: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            files_busy: AtomicBool::new(false),
            status: Mutex::new(SlimStatus::default()),
            result: Mutex::new(None),
            plan: Mutex::new(None),
            purge_plan: Mutex::new(None),
            paths,
        })
    }

    pub fn running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    /// True while apply/rollback/recovery mutates files or DB. Read-only
    /// analysis keeps this false so playback remains allowed.
    pub fn files_busy(&self) -> bool {
        self.files_busy.load(Ordering::Acquire)
    }

    pub fn status(&self) -> SlimStatus {
        let mut status = self
            .status
            .lock()
            .map(|value| value.clone())
            .unwrap_or_default();
        status.running = self.running();
        if status.running && self.cancel.load(Ordering::Acquire) {
            status.cancelled = true;
        }
        status.result_ready = self
            .result
            .lock()
            .map(|slot| slot.is_some())
            .unwrap_or(false);
        let (last_journal, rollback_journal) = journal_summaries(&self.paths.journal_dir);
        status.last_journal = last_journal;
        status.rollback_journal = rollback_journal;
        status
    }

    pub fn result(&self) -> Option<SlimResult> {
        self.result.lock().ok().and_then(|slot| slot.clone())
    }

    pub fn request_cancel(&self) -> SlimStatus {
        let purging = self
            .status
            .lock()
            .map(|status| status.operation.as_deref() == Some("purge"))
            .unwrap_or(false);
        if purging && self.running() {
            // Permanent deletion cannot stop halfway inside a journal.
            return self.status();
        }
        self.cancel.store(true, Ordering::Release);
        if let Ok(mut status) = self.status.lock()
            && self.running()
        {
            status.cancelled = true;
        }
        self.status()
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    fn update_progress(&self, update: SlimProgress) {
        if let Ok(mut status) = self.status.lock() {
            status.operation = Some("analyze".into());
            status.stage = Some(update.stage.to_string());
            status.total = update.total;
            status.done = update.done;
            status.current = update.current;
        }
    }

    pub(crate) fn operation_progress(
        &self,
        stage: &str,
        total: usize,
        done: usize,
        moved: usize,
        current: Option<String>,
    ) {
        if let Ok(mut status) = self.status.lock() {
            status.stage = Some(stage.to_string());
            status.total = total;
            status.done = done;
            status.moved = moved;
            status.current = current;
        }
    }

    pub(crate) fn begin_operation(&self, operation: &str, total: usize, bytes: u64) {
        if let Ok(mut status) = self.status.lock() {
            status.running = true;
            status.operation = Some(operation.into());
            status.stage = Some(operation.into());
            status.total = total;
            status.done = 0;
            status.moved = 0;
            status.bytes = bytes;
            status.current = None;
            status.last_error = None;
            status.cancelled = false;
            status.result_ready = false;
        }
    }

    pub(crate) fn clear_analysis_result(&self) {
        if let Ok(mut slot) = self.result.lock() {
            *slot = None;
        }
        if let Ok(mut slot) = self.plan.lock() {
            *slot = None;
        }
        self.clear_purge_plan();
    }

    fn clear_plan(&self) {
        if let Ok(mut slot) = self.plan.lock() {
            *slot = None;
        }
    }

    fn clear_purge_plan(&self) {
        if let Ok(mut slot) = self.purge_plan.lock() {
            *slot = None;
        }
    }

    /// Builds a read-only plan from the latest analysis result. A valid plan
    /// (no conflicts) is retained in memory for one apply token.
    pub(crate) fn plan(
        &self,
        db: &Db,
        roots: &[PathBuf],
        request: &SlimPlanRequest,
    ) -> Result<SlimPlan> {
        if self.running() {
            return Err(Error::Other("曲库瘦身任务正在运行，请先等待完成".into()));
        }
        self.clear_plan();
        let result = self
            .result()
            .ok_or_else(|| Error::Other("没有可用的分析结果，请先运行曲库瘦身分析".into()))?;
        let built = plan::build_plan(
            &result,
            db,
            &self.paths,
            roots,
            request,
            db.library_revision(),
        )?;
        let public = built.public.clone();
        if public.conflicts.is_empty() && !public.token.is_empty() {
            if let Ok(mut slot) = self.plan.lock() {
                *slot = Some(built);
            }
        } else {
            self.clear_plan();
        }
        Ok(public)
    }

    pub(crate) fn take_plan_for_token(&self, token: &str) -> Option<BuiltSlimPlan> {
        let mut slot = self.plan.lock().ok()?;
        if slot.as_ref().is_some_and(|plan| plan.public.token == token) {
            slot.take()
        } else {
            None
        }
    }

    pub fn quarantine_list(&self) -> SlimQuarantineList {
        purge::quarantine_list(&self.paths)
    }

    /// Builds a read-only purge preview/token for permanent quarantine
    /// deletion. A conflict-free plan is retained for one confirmed purge.
    pub(crate) fn purge_plan(&self, request: &SlimPurgeRequest) -> Result<SlimPurgePlan> {
        if self.running() {
            return Err(Error::Other("曲库瘦身任务正在运行，请先等待完成".into()));
        }
        self.clear_purge_plan();
        let built = purge::build_plan(&self.paths, request)?;
        let public = built.public.clone();
        if public.conflicts.is_empty()
            && !public.token.is_empty()
            && let Ok(mut slot) = self.purge_plan.lock()
        {
            *slot = Some(built);
        }
        Ok(public)
    }

    pub(crate) fn take_purge_plan_for_token(&self, token: &str) -> Option<BuiltPurgePlan> {
        let mut slot = self.purge_plan.lock().ok()?;
        if slot.as_ref().is_some_and(|plan| plan.public.token == token) {
            slot.take()
        } else {
            None
        }
    }

    pub(crate) fn start_purge(self: &Arc<Self>, plan: BuiltPurgePlan, token: String) -> bool {
        if self
            .running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        self.cancel.store(false, Ordering::Release);
        self.files_busy.store(true, Ordering::Release);
        self.clear_purge_plan();
        let total = plan.public.summary.files;
        let bytes = plan.public.summary.bytes;
        if let Ok(mut status) = self.status.lock() {
            *status = SlimStatus {
                running: true,
                operation: Some("purge".into()),
                stage: Some("purge".into()),
                total,
                bytes,
                ..Default::default()
            };
        }
        let job = self.clone();
        let spawned = std::thread::Builder::new()
            .name("v1vid-slim-purge".into())
            .spawn(move || {
                let paths = job.paths.clone();
                let result = purge::run_purge(&paths, &plan, &token, &job);
                let last_error = result.err().map(|error| error.to_string());
                if let Ok(mut status) = job.status.lock() {
                    status.running = false;
                    status.operation = None;
                    status.stage = None;
                    status.current = None;
                    status.cancelled = false;
                    status.last_error = last_error;
                }
                job.files_busy.store(false, Ordering::Release);
                job.running.store(false, Ordering::Release);
            });
        if let Err(error) = spawned {
            self.files_busy.store(false, Ordering::Release);
            self.running.store(false, Ordering::Release);
            if let Ok(mut status) = self.status.lock() {
                status.running = false;
                status.last_error = Some(error.to_string());
            }
            return false;
        }
        true
    }

    pub(crate) fn start_apply(
        self: &Arc<Self>,
        db: Arc<Db>,
        player: Arc<Player>,
        roots: Vec<PathBuf>,
        plan: BuiltSlimPlan,
        token: String,
    ) -> bool {
        if self
            .running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        self.cancel.store(false, Ordering::Release);
        self.files_busy.store(true, Ordering::Release);
        self.clear_analysis_result();
        let total = plan.entries.len();
        let bytes = plan.public.summary.bytes;
        if let Ok(mut status) = self.status.lock() {
            *status = SlimStatus {
                running: true,
                operation: Some("apply".into()),
                stage: Some("apply".into()),
                total,
                bytes,
                ..Default::default()
            };
        }
        let job = self.clone();
        let spawned = std::thread::Builder::new()
            .name("v1vid-slim-apply".into())
            .spawn(move || {
                let paths = job.paths.clone();
                let result = run_apply(
                    &paths,
                    &db,
                    Some(player.as_ref()),
                    &roots,
                    plan,
                    &token,
                    &job,
                );
                let cancelled = job.is_cancelled();
                let mut last_error = None;
                match result {
                    Ok(()) => {}
                    Err(error) if cancelled && error.to_string().contains("取消") => {}
                    Err(error) => last_error = Some(error.to_string()),
                }
                if let Ok(mut status) = job.status.lock() {
                    status.running = false;
                    status.operation = None;
                    status.stage = None;
                    status.current = None;
                    status.cancelled = cancelled && last_error.is_none();
                    status.last_error = last_error;
                    if status.cancelled {
                        status.stage = None;
                    }
                }
                job.files_busy.store(false, Ordering::Release);
                job.running.store(false, Ordering::Release);
            });
        if let Err(error) = spawned {
            self.files_busy.store(false, Ordering::Release);
            self.running.store(false, Ordering::Release);
            if let Ok(mut status) = self.status.lock() {
                status.running = false;
                status.last_error = Some(error.to_string());
            }
            return false;
        }
        true
    }

    pub(crate) fn start_rollback(
        self: &Arc<Self>,
        db: Arc<Db>,
        player: Arc<Player>,
        id: Option<String>,
    ) -> Result<bool> {
        let journals = scan_journals(&self.paths.journal_dir);
        let exists = match &id {
            Some(id) => journals.iter().any(|(_, journal)| {
                journal.id == *id
                    && (is_rollback_recoverable(journal) || journal.state == "applied")
            }),
            None => journals.iter().any(|(_, journal)| {
                matches!(
                    journal.state.as_str(),
                    "applied" | "applying" | "rolling_back"
                )
            }),
        };
        if !exists {
            return Err(Error::Other("没有可回滚的曲库瘦身日志".into()));
        }
        if self
            .running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok(false);
        }
        self.cancel.store(false, Ordering::Release);
        self.files_busy.store(true, Ordering::Release);
        self.clear_analysis_result();
        self.begin_operation("rollback", 0, 0);
        let job = self.clone();
        let spawned = std::thread::Builder::new()
            .name("v1vid-slim-rollback".into())
            .spawn(move || {
                let paths = job.paths.clone();
                let result = run_rollback(&paths, &db, Some(player.as_ref()), id, &job);
                let cancelled = job.is_cancelled();
                let mut last_error = None;
                match result {
                    Ok(()) => {}
                    Err(error) if cancelled && error.to_string().contains("取消") => {}
                    Err(error) => last_error = Some(error.to_string()),
                }
                if let Ok(mut status) = job.status.lock() {
                    status.running = false;
                    status.operation = None;
                    status.stage = None;
                    status.current = None;
                    status.cancelled = cancelled && last_error.is_none();
                    status.last_error = last_error;
                }
                job.files_busy.store(false, Ordering::Release);
                job.running.store(false, Ordering::Release);
            });
        if let Err(error) = spawned {
            self.files_busy.store(false, Ordering::Release);
            self.running.store(false, Ordering::Release);
            return Err(Error::Other(format!("无法启动瘦身回滚：{error}")));
        }
        Ok(true)
    }

    /// Starts startup recovery after organize/metadata recovery has settled.
    pub(crate) fn start_recovery(
        self: &Arc<Self>,
        db: Arc<Db>,
        player: Option<Arc<Player>>,
        wait_for_others: impl Fn() -> bool + Send + Sync + 'static,
    ) -> bool {
        if !scan_journals(&self.paths.journal_dir)
            .iter()
            .any(|(_, journal)| is_recoverable(journal))
        {
            return false;
        }
        if self
            .running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        self.cancel.store(false, Ordering::Release);
        self.files_busy.store(true, Ordering::Release);
        if let Ok(mut status) = self.status.lock() {
            *status = SlimStatus {
                running: true,
                operation: Some("recovery".into()),
                ..Default::default()
            };
        }
        let job = self.clone();
        let spawned = std::thread::Builder::new()
            .name("v1vid-slim-recover".into())
            .spawn(move || {
                while wait_for_others() {
                    std::thread::sleep(Duration::from_millis(50));
                }
                let paths = job.paths.clone();
                let errors = recover_interrupted(&paths, &db, player.as_deref(), &job);
                job.clear_analysis_result();
                if let Ok(mut status) = job.status.lock() {
                    status.running = false;
                    if status.operation.as_deref() == Some("recovery") {
                        status.operation = None;
                    }
                    if let Some((id, error)) = errors.first() {
                        status.last_error = Some(format!("恢复瘦身日志 {id} 失败：{error}"));
                    }
                }
                job.files_busy.store(false, Ordering::Release);
                job.running.store(false, Ordering::Release);
            });
        if let Err(error) = spawned {
            self.files_busy.store(false, Ordering::Release);
            self.running.store(false, Ordering::Release);
            if let Ok(mut status) = self.status.lock() {
                status.running = false;
                status.last_error = Some(error.to_string());
            }
            return false;
        }
        true
    }

    /// Starts a read-only analysis pass. Only one pass may run at a time.
    pub fn start(self: &Arc<Self>, db: Arc<Db>, options: SlimAnalyzeOptions) -> bool {
        if self
            .running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            tracing::debug!("slim analysis start rejected: already running");
            return false;
        }
        self.cancel.store(false, Ordering::Release);
        self.files_busy.store(false, Ordering::Release);
        self.clear_analysis_result();
        if let Ok(mut status) = self.status.lock() {
            *status = SlimStatus {
                running: true,
                operation: Some("analyze".into()),
                ..Default::default()
            };
        }

        let job = self.clone();
        let spawned = std::thread::Builder::new()
            .name("v1vid-slim".into())
            .spawn(move || {
                let progress_job = job.clone();
                let cancel_job = job.clone();
                let cancel = || cancel_job.is_cancelled();
                let cache_dir = job.paths.cache_dir.clone();
                let outcome = analyze_with_progress(
                    &db,
                    &options,
                    Some(cache_dir.as_path()),
                    &mut |update| progress_job.update_progress(update),
                    &cancel,
                );
                let cancelled = job.is_cancelled();
                let mut last_error = None;
                let mut stored = false;
                match outcome {
                    Ok(result) if !cancelled => {
                        if let Ok(mut slot) = job.result.lock() {
                            *slot = Some(result);
                            stored = true;
                        }
                    }
                    Ok(_) => {}
                    Err(error) if cancelled => {
                        let _ = error;
                    }
                    Err(error) => last_error = Some(error.to_string()),
                }
                if let Ok(mut status) = job.status.lock() {
                    status.running = false;
                    status.operation = None;
                    status.stage = None;
                    status.current = None;
                    status.cancelled = cancelled;
                    status.result_ready = stored;
                    status.last_error = if cancelled { None } else { last_error };
                }
                job.running.store(false, Ordering::Release);
            });

        if let Err(error) = spawned {
            self.running.store(false, Ordering::Release);
            if let Ok(mut status) = self.status.lock() {
                status.running = false;
                status.last_error = Some(error.to_string());
            }
            return false;
        }
        true
    }
}
