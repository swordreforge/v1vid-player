//! Background organizer plan/apply/rollback/recovery worker.

use super::*;

/// Background apply/rollback worker shared by the daemon and status polls.
pub struct OrganizeJob {
    pub(super) running: AtomicBool,
    pub(super) planning: AtomicBool,
    pub(super) status: Mutex<OrganizeStatus>,
    pub(super) plan_result: Mutex<Option<OrganizePlan>>,
    pub(super) journal_dir: PathBuf,
}

impl OrganizeJob {
    pub fn new() -> Arc<Self> {
        let journal_dir = paths::organize_journal_dir();
        let (last_journal, rollback_journal) = journal_summaries(&journal_dir);
        Arc::new(Self {
            running: AtomicBool::new(false),
            planning: AtomicBool::new(false),
            status: Mutex::new(OrganizeStatus {
                last_journal,
                rollback_journal,
                ..OrganizeStatus::default()
            }),
            plan_result: Mutex::new(None),
            journal_dir,
        })
    }

    pub fn running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    pub fn planning(&self) -> bool {
        self.planning.load(Ordering::Acquire)
    }

    pub fn busy(&self) -> bool {
        self.running() || self.planning()
    }

    pub(super) fn clear_plan(&self) {
        if let Ok(mut slot) = self.plan_result.lock() {
            *slot = None;
        }
    }

    pub(crate) fn take_plan_result(&self) -> Option<OrganizePlan> {
        self.plan_result
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
    }

    /// Starts the read-only plan on a background worker so a large library
    /// never keeps an IPC request open; clients poll status and collect the
    /// compacted result with `take_plan_result`.
    pub(crate) fn start_plan(
        self: &Arc<Self>,
        db: Arc<Db>,
        roots: Vec<PathBuf>,
        mode: OrganizeMode,
        playback_status: PlaybackStatus,
        current_track: Option<Track>,
    ) -> bool {
        if self
            .planning
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        if self.running() {
            self.planning.store(false, Ordering::Release);
            self.update_status(|status| {
                status.last_error = Some("文件移动任务正在运行，请先等待完成".into())
            });
            return false;
        }
        self.clear_plan();
        self.update_status(|status| {
            status.planning = true;
            status.operation = Some("plan".into());
            status.total = 0;
            status.done = 0;
            status.moved = 0;
            status.errors = 0;
            status.current = Some("正在生成整理计划…".into());
            status.last_error = None;
            status.journal_id = None;
        });
        let job = self.clone();
        let spawned = std::thread::Builder::new()
            .name("v1vid-organize-plan".into())
            .spawn(move || {
                let result =
                    build_plan_mode(&db, &roots, playback_status, current_track.as_ref(), mode);
                match result {
                    Ok(built) => {
                        let compact = compact_plan(built.public);
                        if let Ok(mut slot) = job.plan_result.lock() {
                            *slot = Some(compact);
                        }
                        job.update_status(|status| {
                            status.planning = false;
                            status.operation = None;
                            status.current = Some("整理计划已生成".into());
                            status.last_error = None;
                        });
                    }
                    Err(error) => {
                        job.update_status(|status| {
                            status.planning = false;
                            status.operation = None;
                            status.current = None;
                            status.errors += 1;
                            status.last_error = Some(error.to_string());
                        });
                    }
                }
                job.planning.store(false, Ordering::Release);
            });
        if spawned.is_err() {
            self.planning.store(false, Ordering::Release);
            self.update_status(|status| {
                status.planning = false;
                status.operation = None;
                status.current = None;
                status.last_error = Some("无法启动整理计划线程".into());
            });
            return false;
        }
        true
    }

    pub fn status(&self) -> OrganizeStatus {
        self.status
            .lock()
            .map(|status| status.clone())
            .unwrap_or_default()
    }

    pub(super) fn update_status(&self, edit: impl FnOnce(&mut OrganizeStatus)) {
        if let Ok(mut status) = self.status.lock() {
            edit(&mut status);
        }
    }

    pub(crate) fn archive_applied(
        &self,
        id: Option<&str>,
    ) -> Result<crate::api::dto::JournalArchiveResult> {
        let result = archive_applied_journals(&self.journal_dir, id)?;
        self.refresh_journals();
        Ok(result)
    }

    pub(super) fn refresh_journals(&self) {
        let (last_journal, rollback_journal) = journal_summaries(&self.journal_dir);
        self.update_status(|status| {
            status.last_journal = last_journal;
            status.rollback_journal = rollback_journal;
        });
    }

    pub(super) fn prepare_apply_journals(
        &self,
        built: BuiltPlan,
        operation_id: &str,
    ) -> Result<Vec<OrganizeJournal>> {
        self.prepare_apply_journals_with_limit(built, operation_id, APPLY_BATCH_MAX_UNITS)
    }

    pub(super) fn prepare_apply_journals_with_limit(
        &self,
        built: BuiltPlan,
        operation_id: &str,
        max_units: usize,
    ) -> Result<Vec<OrganizeJournal>> {
        if let Some((_, pending)) = scan_journals(&self.journal_dir)
            .into_iter()
            .rev()
            .find(|(_, journal)| is_recoverable_journal(journal))
        {
            return Err(Error::Other(format!(
                "存在未完成的整理日志 {}（{}），请先回滚或重新启动恢复",
                pending.id, pending.state
            )));
        }
        let BuiltPlan {
            moves,
            album_moves,
            album_deletes,
            cleanup_dirs,
            rollback_cleanup_dirs,
            reference_manifests,
            reference_relocates,
            ..
        } = built;
        // Reference manifest rewrites and track_refs cascades span batches via
        // shared album manifests; keep them in one journal transaction group.
        let single_batch = !reference_manifests.is_empty() || !reference_relocates.is_empty();
        let max_units = if single_batch {
            usize::MAX
        } else {
            max_units.max(1)
        };
        let mut batches: Vec<JournalBatchBuilder> = Vec::new();
        let mut current = JournalBatchBuilder::default();
        for planned in moves {
            let weight = planned.files.len() + planned.tracks.len() + planned.tags.len();
            if !current.is_empty() && current.units + weight > max_units {
                batches.push(std::mem::take(&mut current));
            }
            current.push_move(planned);
        }
        for planned in album_moves {
            let weight = 1 + planned.tracks.len() + planned.tags.len();
            if !current.is_empty() && current.units + weight > max_units {
                batches.push(std::mem::take(&mut current));
            }
            current.push_album_move(planned);
        }
        if !current.is_empty() || batches.is_empty() {
            batches.push(current);
        }
        let batch_total = batches.len();
        let now = now_secs();
        let mut journals = Vec::with_capacity(batch_total);
        let mut created: Vec<String> = Vec::with_capacity(batch_total);
        for (index, batch) in batches.into_iter().enumerate() {
            let first = index == 0;
            let last = index + 1 == batch_total;
            let id = new_journal_id(&self.journal_dir);
            let journal = OrganizeJournal {
                format: JOURNAL_FORMAT.into(),
                version: JOURNAL_VERSION,
                checksum: String::new(),
                id: id.clone(),
                operation_id: operation_id.to_string(),
                batch_index: Some(index),
                batch_total: Some(batch_total),
                created_at: now,
                updated_at: now,
                state: "applying".into(),
                phase: Some("prepared".into()),
                files: batch.files,
                tracks: batch.tracks,
                albums: batch.albums,
                album_deletes: if first {
                    album_deletes.clone()
                } else {
                    Vec::new()
                },
                tags: batch.tags,
                bytes: batch.bytes,
                error: None,
                warnings: Vec::new(),
                cleanup_dirs: if last {
                    cleanup_dirs.clone()
                } else {
                    Vec::new()
                },
                rollback_cleanup_dirs: if first {
                    rollback_cleanup_dirs.clone()
                } else {
                    Vec::new()
                },
                manifests: if first {
                    reference_manifests.clone()
                } else {
                    Vec::new()
                },
                reference_relocates: if first {
                    reference_relocates.clone()
                } else {
                    Vec::new()
                },
            };
            if let Err(error) = write_journal(&self.journal_dir, &journal) {
                for created_id in &created {
                    let _ = fs::remove_file(journal_path(&self.journal_dir, created_id));
                }
                return Err(error);
            }
            created.push(id);
            journals.push(journal);
        }
        Ok(journals)
    }

    pub(super) fn install_apply_status(&self, journals: &[OrganizeJournal]) {
        let total: usize = journals.iter().map(|journal| journal.files.len()).sum();
        let journal_id = journals.first().map(|journal| journal.id.clone());
        self.update_status(|status| {
            *status = OrganizeStatus {
                running: true,
                planning: false,
                operation: Some("apply".into()),
                total,
                done: 0,
                moved: 0,
                errors: 0,
                current: None,
                last_error: None,
                journal_id,
                last_journal: status.last_journal.clone(),
                rollback_journal: status.rollback_journal.clone(),
            };
        });
    }

    pub(super) fn finish_apply_job(&self, result: Result<()>) {
        self.running.store(false, Ordering::Release);
        match result {
            Ok(()) => self.update_status(|status| {
                status.running = false;
                status.operation = None;
                status.current = None;
            }),
            Err(error) => {
                tracing::warn!("organize apply: {error}");
                self.update_status(|status| {
                    status.running = false;
                    status.operation = None;
                    status.current = None;
                    status.errors += 1;
                    status.last_error = Some(error.to_string());
                });
            }
        }
        self.refresh_journals();
        prune_journals(&self.journal_dir);
    }

    pub(crate) fn start_apply(
        self: &Arc<Self>,
        db: Arc<Db>,
        player: Arc<Player>,
        built: BuiltPlan,
    ) -> bool {
        if self
            .running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        if self.planning() {
            self.running.store(false, Ordering::Release);
            return false;
        }
        let operation_id = format!("op-{}", new_journal_id(&self.journal_dir));
        let journals = match self.prepare_apply_journals(built, &operation_id) {
            Ok(journals) => journals,
            Err(error) => {
                self.running.store(false, Ordering::Release);
                self.update_status(|status| status.last_error = Some(error.to_string()));
                return false;
            }
        };
        self.install_apply_status(&journals);
        let journal_ids: Vec<String> = journals.iter().map(|journal| journal.id.clone()).collect();

        let job = self.clone();
        let journal_dir = self.journal_dir.clone();
        let spawned = std::thread::Builder::new()
            .name("v1vid-organize".into())
            .spawn(move || {
                let result = run_apply_batches(&job, &db, Some(&player), &journal_dir, &journals);
                job.finish_apply_job(result);
            });

        if let Err(error) = spawned {
            for id in &journal_ids {
                let _ = fs::remove_file(journal_path(&self.journal_dir, id));
            }
            self.running.store(false, Ordering::Release);
            self.update_status(|status| {
                status.running = false;
                status.last_error = Some(error.to_string());
            });
            return false;
        }
        true
    }

    /// Confirms a previously previewed plan token entirely on the background
    /// worker: the full plan is rebuilt and checked there, so `apply` never
    /// holds a large library's verification work inside an IPC request.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_apply_verified(
        self: &Arc<Self>,
        db: Arc<Db>,
        player: Option<Arc<Player>>,
        roots: Vec<PathBuf>,
        playback_status: PlaybackStatus,
        current_track: Option<Track>,
        modes: Vec<OrganizeMode>,
        token: String,
    ) -> bool {
        if self
            .running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        if self.planning() {
            self.running.store(false, Ordering::Release);
            return false;
        }
        self.update_status(|status| {
            *status = OrganizeStatus {
                running: true,
                planning: false,
                operation: Some("verify".into()),
                total: 0,
                done: 0,
                moved: 0,
                errors: 0,
                current: Some("正在校验整理计划…".into()),
                last_error: None,
                journal_id: None,
                last_journal: status.last_journal.clone(),
                rollback_journal: status.rollback_journal.clone(),
            };
        });
        let job = self.clone();
        let journal_dir = self.journal_dir.clone();
        let spawned = std::thread::Builder::new()
            .name("v1vid-organize-verify".into())
            .spawn(move || {
                let verified = (|| -> Result<Vec<OrganizeJournal>> {
                    let mut matched = None;
                    for mode in modes {
                        let built = build_plan_mode(
                            &db,
                            &roots,
                            playback_status,
                            current_track.as_ref(),
                            mode,
                        )?;
                        if built.public.token == token {
                            matched = Some(built);
                            break;
                        }
                    }
                    let Some(built) = matched else {
                        return Err(Error::Other("移动计划已变化，请重新预览".into()));
                    };
                    if built.public.summary.conflicts > 0 {
                        let detail = built
                            .public
                            .entries
                            .iter()
                            .find(|entry| entry.action == OrganizeAction::Conflict)
                            .and_then(|entry| entry.reason.as_deref())
                            .unwrap_or("存在冲突");
                        return Err(Error::Other(format!(
                            "计划存在 {} 个冲突，不能移动：{detail}",
                            built.public.summary.conflicts
                        )));
                    }
                    if !built.public.space_ok {
                        return Err(Error::Other(
                            built
                                .public
                                .space_error
                                .clone()
                                .unwrap_or_else(|| "目标空间不足".into()),
                        ));
                    }
                    if built.moves.is_empty() && built.album_moves.is_empty() {
                        return Err(Error::Other("计划中没有可移动的文件".into()));
                    }
                    let operation_id = format!("op-{}", new_journal_id(&job.journal_dir));
                    job.prepare_apply_journals(built, &operation_id)
                })();
                match verified {
                    Ok(journals) => {
                        job.install_apply_status(&journals);
                        let result = run_apply_batches(
                            &job,
                            &db,
                            player.as_deref(),
                            &journal_dir,
                            &journals,
                        );
                        job.finish_apply_job(result);
                    }
                    Err(error) => job.finish_apply_job(Err(error)),
                }
            });
        if spawned.is_err() {
            self.running.store(false, Ordering::Release);
            self.update_status(|status| {
                status.running = false;
                status.operation = None;
                status.current = None;
                status.last_error = Some("无法启动整理验证线程".into());
            });
            return false;
        }
        true
    }

    pub(crate) fn start_recovery(self: &Arc<Self>, db: Arc<Db>, player: Arc<Player>) -> bool {
        if !scan_journals(&self.journal_dir)
            .iter()
            .any(|(_, journal)| is_recoverable_journal(journal))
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
        if self.planning() {
            self.running.store(false, Ordering::Release);
            return false;
        }
        self.update_status(|status| {
            *status = OrganizeStatus {
                running: true,
                planning: false,
                operation: Some("recover".into()),
                last_journal: status.last_journal.clone(),
                rollback_journal: status.rollback_journal.clone(),
                ..OrganizeStatus::default()
            };
        });
        let job = self.clone();
        let spawned = std::thread::Builder::new()
            .name("v1vid-organize-recover".into())
            .spawn(move || {
                let errors =
                    recover_interrupted_journals(&db, Some(&player), &job.journal_dir, Some(&job));
                job.running.store(false, Ordering::Release);
                job.update_status(|status| {
                    status.running = false;
                    status.operation = None;
                    status.current = None;
                    if let Some((id, error)) = errors.first() {
                        status.errors += errors.len();
                        status.last_error = Some(format!("恢复日志 {id} 失败：{error}"));
                    }
                });
                job.refresh_journals();
                prune_journals(&job.journal_dir);
            });
        if let Err(error) = spawned {
            self.running.store(false, Ordering::Release);
            self.update_status(|status| {
                status.running = false;
                status.operation = None;
                status.last_error = Some(error.to_string());
            });
            return false;
        }
        true
    }

    pub(crate) fn start_rollback(
        self: &Arc<Self>,
        db: Arc<Db>,
        player: Option<Arc<Player>>,
        requested_id: Option<String>,
    ) -> Result<bool> {
        if self
            .running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok(false);
        }
        if self.planning() {
            self.running.store(false, Ordering::Release);
            return Ok(false);
        }

        let journals = scan_journals(&self.journal_dir);
        let selected = match requested_id {
            Some(id) => journals
                .iter()
                .find(|(_, journal)| journal.id == id)
                .cloned(),
            None => journals
                .iter()
                .rev()
                .find(|(_, journal)| {
                    matches!(
                        journal.state.as_str(),
                        "applied" | "applying" | "rolling_back"
                    )
                })
                .cloned(),
        };
        let Some((path, journal)) = selected else {
            self.running.store(false, Ordering::Release);
            return Err(Error::Other("没有可回滚的文件移动日志".into()));
        };
        if let Some((blocker, state)) = newer_overlapping_journal(&self.journal_dir, &journal) {
            self.running.store(false, Ordering::Release);
            return Err(Error::Other(format!(
                "存在后续未回滚的文件移动日志 {blocker}（{state}），请先回滚较新的操作"
            )));
        }

        let mut group: Vec<(PathBuf, OrganizeJournal)> = if journal.operation_id.is_empty() {
            vec![(path.clone(), journal.clone())]
        } else {
            journals
                .iter()
                .filter(|(_, member)| {
                    member.operation_id == journal.operation_id && member.state != "rolled_back"
                })
                .cloned()
                .collect()
        };
        if group.is_empty() {
            group.push((path, journal.clone()));
        }
        group.sort_by(|(_, left), (_, right)| {
            let left_key = (
                left.batch_index.unwrap_or(usize::MAX),
                left.created_at,
                left.id.as_str(),
            );
            let right_key = (
                right.batch_index.unwrap_or(usize::MAX),
                right.created_at,
                right.id.as_str(),
            );
            right_key.cmp(&left_key)
        });

        let mut previous: Vec<OrganizeJournal> = Vec::with_capacity(group.len());
        for (_, member) in &mut group {
            let before = member.clone();
            member.state = "rolling_back".into();
            member.updated_at = now_secs();
            member.error = None;
            if let Err(error) = write_journal(&self.journal_dir, member) {
                for saved in &previous {
                    let _ = write_journal(&self.journal_dir, saved);
                }
                self.running.store(false, Ordering::Release);
                return Err(error);
            }
            previous.push(before);
        }

        let total: usize = group.iter().map(|(_, member)| member.files.len()).sum();
        let journal_id = journal.id.clone();
        self.update_status(|status| {
            *status = OrganizeStatus {
                running: true,
                planning: false,
                operation: Some("rollback".into()),
                total,
                done: 0,
                moved: 0,
                errors: 0,
                current: None,
                last_error: None,
                journal_id: Some(journal_id.clone()),
                last_journal: status.last_journal.clone(),
                rollback_journal: status.rollback_journal.clone(),
            };
        });

        let job = self.clone();
        let spawned = std::thread::Builder::new()
            .name("v1vid-organize".into())
            .spawn(move || {
                let mut result = Ok(());
                for (member_path, member) in group {
                    if let Err(error) =
                        run_rollback(&db, player.as_deref(), &member_path, &member, Some(&job))
                    {
                        result = Err(error);
                        break;
                    }
                }
                job.running.store(false, Ordering::Release);
                match result {
                    Ok(()) => job.update_status(|status| {
                        status.running = false;
                        status.operation = None;
                        status.current = None;
                    }),
                    Err(error) => {
                        tracing::warn!("organize rollback: {error}");
                        job.update_status(|status| {
                            status.running = false;
                            status.operation = None;
                            status.current = None;
                            status.errors += 1;
                            status.last_error = Some(error.to_string());
                        });
                    }
                }
                job.refresh_journals();
            });

        if let Err(error) = spawned {
            for saved in &previous {
                let _ = write_journal(&self.journal_dir, saved);
            }
            self.running.store(false, Ordering::Release);
            self.update_status(|status| {
                status.running = false;
                status.last_error = Some(error.to_string());
            });
            return Err(error.into());
        }
        Ok(true)
    }
}

pub(super) fn note_progress(
    job: Option<&OrganizeJob>,
    current: Option<String>,
    done: usize,
    moved: usize,
) {
    if let Some(job) = job {
        job.update_status(|status| {
            status.current = current;
            status.done = done;
            status.moved = moved;
        });
    }
}
