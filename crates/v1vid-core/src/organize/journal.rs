//! Organizer journal persistence, integrity, pruning and crash recovery.

use super::*;

pub(super) fn journal_file(source: &Path, target: &Path, kind: &str, copy: bool) -> JournalFile {
    let (source_size, source_mtime) = path_stamp(source);
    let content_hash = copy.then(|| file_content_hash(source).ok()).flatten();
    JournalFile {
        source: source.to_string_lossy().into_owned(),
        target: target.to_string_lossy().into_owned(),
        kind: kind.to_string(),
        copy,
        state: "planned".into(),
        source_size,
        source_mtime,
        content_hash,
    }
}

pub(super) fn journal_path(directory: &Path, id: &str) -> PathBuf {
    directory.join(format!("{id}.json"))
}

pub(super) fn journal_checksum(journal: &OrganizeJournal) -> Result<String> {
    let mut copy = journal.clone();
    if copy.format.is_empty() {
        copy.format = JOURNAL_FORMAT.into();
    }
    if copy.version == 0 {
        copy.version = JOURNAL_VERSION;
    }
    copy.checksum.clear();
    let bytes = serde_json::to_vec(&copy)?;
    let mut hash = 0xcbf29ce484222325u64;
    hash_file_bytes(&bytes, &mut hash);
    Ok(format!("{hash:016x}"))
}

pub(super) fn write_journal(directory: &Path, journal: &OrganizeJournal) -> Result<()> {
    fs::create_dir_all(directory)?;
    let target = journal_path(directory, &journal.id);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let temporary = target.with_extension(format!("json.tmp-{}-{nanos}", std::process::id()));
    let mut normalized = journal.clone();
    normalized.format = JOURNAL_FORMAT.into();
    normalized.version = JOURNAL_VERSION;
    normalized.checksum = journal_checksum(&normalized)?;
    let bytes = serde_json::to_vec_pretty(&normalized)?;
    let write_result = (|| -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()
    })();
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temporary);
        return Err(error.into());
    }
    if let Err(error) = fs::rename(&temporary, &target) {
        let _ = fs::remove_file(&temporary);
        return Err(error.into());
    }
    sync_parent_dir(&target);
    Ok(())
}

pub(super) fn load_journal(path: &Path) -> Result<OrganizeJournal> {
    let bytes = fs::read(path)?;
    let journal: OrganizeJournal = serde_json::from_slice(&bytes)?;
    if journal.format.is_empty() && journal.version <= 1 {
        // Legacy journals predate the integrity envelope and stay readable so
        // their history and manual rollback remain available.
        return Ok(journal);
    }
    if journal.format != JOURNAL_FORMAT {
        return Err(Error::Other(format!(
            "organize journal {}: 格式标识无效",
            path.display()
        )));
    }
    if !(LEGACY_INTEGRITY_JOURNAL_VERSION..=JOURNAL_VERSION).contains(&journal.version) {
        return Err(Error::Other(format!(
            "organize journal {}: 不支持的版本 {}",
            path.display(),
            journal.version
        )));
    }
    if journal.checksum.is_empty() {
        return Err(Error::Other(format!(
            "organize journal {}: 缺少校验和",
            path.display()
        )));
    }
    let expected = journal_checksum(&journal)?;
    if expected != journal.checksum {
        return Err(Error::Other(format!(
            "organize journal {}: 校验和不匹配",
            path.display()
        )));
    }
    Ok(journal)
}

pub(super) fn scan_journals(directory: &Path) -> Vec<(PathBuf, OrganizeJournal)> {
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut journals = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() || !extension_is(&path, "json") {
            continue;
        }
        match load_journal(&path) {
            Ok(journal) => journals.push((path, journal)),
            Err(error) => tracing::warn!("organize journal {}: {error}", path.display()),
        }
    }
    journals.sort_by(|left, right| {
        (left.1.created_at, left.1.id.as_str()).cmp(&(right.1.created_at, right.1.id.as_str()))
    });
    journals
}

pub(super) fn journal_summaries(
    directory: &Path,
) -> (
    Option<OrganizeJournalSummary>,
    Option<OrganizeJournalSummary>,
) {
    let journals = scan_journals(directory);
    let last = journals.last().map(|(_, journal)| journal.summary());
    let rollback = journals
        .iter()
        .rev()
        .find(|(_, journal)| {
            matches!(
                journal.state.as_str(),
                "applied" | "applying" | "rolling_back"
            )
        })
        .map(|(_, journal)| journal.summary());
    (last, rollback)
}

pub(super) fn prune_journals(directory: &Path) {
    let journals = scan_journals(directory);
    let mut units: Vec<Vec<(PathBuf, OrganizeJournal)>> = Vec::new();
    let mut operation_positions: HashMap<String, usize> = HashMap::new();
    for (path, journal) in journals {
        if journal.operation_id.is_empty() {
            units.push(vec![(path, journal)]);
            continue;
        }
        if let Some(&position) = operation_positions.get(&journal.operation_id) {
            units[position].push((path, journal));
            continue;
        }
        let position = units.len();
        operation_positions.insert(journal.operation_id.clone(), position);
        units.push(vec![(path, journal)]);
    }
    if units.len() <= JOURNAL_KEEP {
        return;
    }
    let mut remove = units.len() - JOURNAL_KEEP;
    for unit in units {
        if remove == 0 {
            break;
        }
        // Never prune an operation that is still mid-flight or awaiting
        // recovery; only settled operation groups are eligible.
        if unit
            .iter()
            .any(|(_, journal)| matches!(journal.state.as_str(), "applying" | "rolling_back"))
        {
            continue;
        }
        for (path, _) in unit {
            let _ = fs::remove_file(path);
        }
        remove -= 1;
    }
}

pub(super) fn new_journal_id(directory: &Path) -> String {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let base = format!("{stamp}-{}", std::process::id());
    let mut id = base.clone();
    let mut suffix = 1usize;
    while journal_path(directory, &id).exists() {
        id = format!("{base}-{suffix}");
        suffix += 1;
    }
    id
}

pub(super) fn journal_paths(journal: &OrganizeJournal) -> Vec<String> {
    let mut paths = Vec::new();
    for file in &journal.files {
        if !file.source.is_empty() {
            paths.push(file.source.clone());
        }
        if !file.target.is_empty() {
            paths.push(file.target.clone());
        }
    }
    for track in &journal.tracks {
        for path in [
            Some(&track.old_path),
            Some(&track.new_path),
            track.old_media.as_ref(),
            track.new_media.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            if !path.is_empty() {
                paths.push(path.clone());
            }
        }
    }
    paths
}

pub(super) fn path_lineage(path: &str, lineage: &mut HashSet<PathBuf>) {
    let path = PathBuf::from(path);
    let mut current = Some(path.as_path());
    while let Some(part) = current {
        if part.as_os_str().is_empty() {
            break;
        }
        lineage.insert(part.to_path_buf());
        current = part.parent();
    }
}

pub(super) fn journal_overlaps(lineage: &HashSet<PathBuf>, other: &OrganizeJournal) -> bool {
    journal_paths(other).iter().any(|path| {
        let mut current = Some(Path::new(path));
        while let Some(part) = current {
            if part.as_os_str().is_empty() {
                break;
            }
            if lineage.contains(part) {
                return true;
            }
            current = part.parent();
        }
        false
    })
}

/// A newer non-rolled-back journal touching any path of `selected` means the
/// old absolute paths are no longer trustworthy until that newer operation is
/// rolled back first.
pub(super) fn newer_overlapping_journal(
    directory: &Path,
    selected: &OrganizeJournal,
) -> Option<(String, String)> {
    let mut lineage = HashSet::new();
    for path in journal_paths(selected) {
        path_lineage(&path, &mut lineage);
    }
    if lineage.is_empty() {
        return None;
    }
    let selected_key = (selected.created_at, selected.id.as_str());
    scan_journals(directory)
        .into_iter()
        .filter_map(|(_, journal)| {
            if journal.id == selected.id
                || journal.state == "rolled_back"
                || (!selected.operation_id.is_empty()
                    && journal.operation_id == selected.operation_id)
            {
                return None;
            }
            let key = (journal.created_at, journal.id.as_str());
            if key <= selected_key {
                return None;
            }
            journal_overlaps(&lineage, &journal).then_some((journal.id, journal.state))
        })
        .next()
}

pub(super) fn is_recoverable_journal(journal: &OrganizeJournal) -> bool {
    (LEGACY_INTEGRITY_JOURNAL_VERSION..=JOURNAL_VERSION).contains(&journal.version)
        && matches!(journal.state.as_str(), "applying" | "rolling_back")
}

pub(super) fn cleanup_journal_temps(journal: &OrganizeJournal) {
    for file in &journal.files {
        let temp = temp_sibling(Path::new(&file.target));
        let _ = clear_temp(&temp);
    }
    for (index, tag) in journal.tags.iter().enumerate() {
        let temp = tag_temp_path(Path::new(&tag.path), &journal.id, index);
        let _ = fs::remove_file(temp);
    }
}

pub(super) fn recover_journal_entry(
    path: &Path,
    mut journal: OrganizeJournal,
    db: &Db,
    player: Option<&Player>,
    journal_dir: &Path,
    job: Option<&OrganizeJob>,
    errors: &mut Vec<(String, String)>,
) {
    cleanup_journal_temps(&journal);
    journal.state = "rolling_back".into();
    journal.updated_at = now_secs();
    journal.error = None;
    if let Err(error) = write_journal(journal_dir, &journal) {
        errors.push((journal.id.clone(), error.to_string()));
        return;
    }
    match run_rollback(db, player, path, &journal, job) {
        Ok(()) => tracing::info!("organize recovered interrupted journal {}", journal.id),
        Err(error) => {
            tracing::warn!("organize recover {}: {error}", journal.id);
            errors.push((journal.id.clone(), error.to_string()));
        }
    }
}

pub(super) fn recover_interrupted_journals(
    db: &Db,
    player: Option<&Player>,
    journal_dir: &Path,
    job: Option<&OrganizeJob>,
) -> Vec<(String, String)> {
    let journals = scan_journals(journal_dir);
    let mut errors = Vec::new();
    let mut handled_ops: HashSet<String> = HashSet::new();
    for (path, journal) in journals.iter().rev() {
        if !journal.operation_id.is_empty() {
            if !handled_ops.insert(journal.operation_id.clone()) {
                continue;
            }
            let mut members: Vec<(PathBuf, OrganizeJournal)> = journals
                .iter()
                .filter(|(_, member)| {
                    member.operation_id == journal.operation_id && member.state != "rolled_back"
                })
                .cloned()
                .collect();
            if !members
                .iter()
                .any(|(_, member)| is_recoverable_journal(member))
            {
                continue;
            }
            members.sort_by(|(_, left), (_, right)| {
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
            for (member_path, member) in members {
                recover_journal_entry(
                    &member_path,
                    member,
                    db,
                    player,
                    journal_dir,
                    job,
                    &mut errors,
                );
            }
        } else if is_recoverable_journal(journal) {
            recover_journal_entry(
                path,
                journal.clone(),
                db,
                player,
                journal_dir,
                job,
                &mut errors,
            );
        }
    }
    errors
}

#[cfg(test)]
pub(super) struct JournalParts {
    pub(super) files: Vec<JournalFile>,
    pub(super) tracks: Vec<TrackPathMove>,
    pub(super) albums: Vec<AlbumKeyMove>,
    pub(super) album_deletes: Vec<AlbumKeyDelete>,
    pub(super) tags: Vec<PlannedTagWrite>,
    pub(super) bytes: u64,
    pub(super) cleanup_dirs: Vec<String>,
    pub(super) rollback_cleanup_dirs: Vec<String>,
}

#[derive(Default)]
pub(super) struct JournalBatchBuilder {
    pub(super) files: Vec<JournalFile>,
    pub(super) tracks: Vec<TrackPathMove>,
    pub(super) albums: Vec<AlbumKeyMove>,
    pub(super) tags: Vec<PlannedTagWrite>,
    pub(super) bytes: u64,
    pub(super) units: usize,
}

impl JournalBatchBuilder {
    pub(super) fn is_empty(&self) -> bool {
        self.files.is_empty()
            && self.tracks.is_empty()
            && self.albums.is_empty()
            && self.tags.is_empty()
    }

    pub(super) fn push_move(&mut self, planned: PlannedMove) {
        self.units += planned.files.len() + planned.tracks.len() + planned.tags.len();
        for file in &planned.files {
            self.bytes = self.bytes.saturating_add(file_size(&file.source));
            self.files.push(journal_file(
                &file.source,
                &file.target,
                file.kind,
                file.copy,
            ));
        }
        self.tracks.extend(planned.tracks);
        self.tags.extend(planned.tags);
    }

    pub(super) fn push_album_move(&mut self, planned: PlannedAlbumMove) {
        self.units += 1 + planned.tracks.len() + planned.tags.len();
        self.bytes = self.bytes.saturating_add(planned.bytes);
        self.files.push(journal_file(
            &planned.source_dir,
            &planned.target_dir,
            "album",
            false,
        ));
        self.tracks.extend(planned.tracks);
        self.tags.extend(planned.tags);
        self.albums.push(planned.album);
    }
}

#[cfg(test)]
pub(super) fn built_journal_parts(built: &BuiltPlan) -> JournalParts {
    if built.mode == OrganizeMode::File {
        debug_assert!(built.album_moves.is_empty());
    }
    let mut files = Vec::new();
    let mut tracks = Vec::new();
    let mut albums = Vec::new();
    let mut tags = Vec::new();
    let album_deletes = built.album_deletes.clone();
    for planned in &built.moves {
        for file in &planned.files {
            files.push(journal_file(
                &file.source,
                &file.target,
                file.kind,
                file.copy,
            ));
        }
        tracks.extend(planned.tracks.iter().cloned());
        tags.extend(planned.tags.iter().cloned());
    }
    for planned in &built.album_moves {
        files.push(journal_file(
            &planned.source_dir,
            &planned.target_dir,
            "album",
            false,
        ));
        tracks.extend(planned.tracks.iter().cloned());
        tags.extend(planned.tags.iter().cloned());
        albums.push(planned.album.clone());
    }
    let bytes = built
        .public
        .entries
        .iter()
        .filter(|entry| entry.action == OrganizeAction::Move)
        .map(|entry| entry.bytes)
        .fold(0u64, u64::saturating_add);
    JournalParts {
        files,
        tracks,
        albums,
        album_deletes,
        tags,
        bytes,
        cleanup_dirs: built.cleanup_dirs.clone(),
        rollback_cleanup_dirs: built.rollback_cleanup_dirs.clone(),
    }
}
