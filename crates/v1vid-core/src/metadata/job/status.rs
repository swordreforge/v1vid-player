//! Metadata journal status cache and polling summaries.

use super::*;

pub(super) struct CachedJournalSummary {
    len: u64,
    modified_ns: u128,
    summary: MetadataJournalSummary,
    created_at: u64,
    id: String,
    state: String,
}

pub(super) struct CachedJournalError {
    len: u64,
    modified_ns: u128,
    message: String,
}

#[derive(Default)]
pub(super) struct JournalStatusCache {
    entries: HashMap<PathBuf, CachedJournalSummary>,
    errors: HashMap<PathBuf, CachedJournalError>,
}

pub(super) fn file_stamp(path: &Path) -> (u64, u128) {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return (0, 0);
    };
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    (metadata.len(), modified)
}

pub(super) fn cached_journal_status(
    dir: &Path,
    cache: &mut JournalStatusCache,
) -> (
    Option<MetadataJournalSummary>,
    Option<MetadataJournalSummary>,
    Option<String>,
) {
    let files = journal_files(dir);
    let present: HashSet<PathBuf> = files.iter().cloned().collect();
    cache.entries.retain(|path, _| present.contains(path));
    cache.errors.retain(|path, _| present.contains(path));
    for path in files {
        let (len, modified_ns) = file_stamp(&path);
        if cache
            .entries
            .get(&path)
            .is_some_and(|entry| entry.len == len && entry.modified_ns == modified_ns)
            || cache
                .errors
                .get(&path)
                .is_some_and(|entry| entry.len == len && entry.modified_ns == modified_ns)
        {
            continue;
        }
        match load_journal(&path) {
            Ok(journal) => {
                cache.errors.remove(&path);
                cache.entries.insert(
                    path,
                    CachedJournalSummary {
                        len,
                        modified_ns,
                        summary: journal.summary(),
                        created_at: journal.created_at,
                        id: journal.id,
                        state: journal.state,
                    },
                );
            }
            Err(error) => {
                cache.entries.remove(&path);
                cache.errors.insert(
                    path,
                    CachedJournalError {
                        len,
                        modified_ns,
                        message: error.to_string(),
                    },
                );
            }
        }
    }
    let mut last: Option<&CachedJournalSummary> = None;
    let mut rollback: Option<&CachedJournalSummary> = None;
    for entry in cache.entries.values() {
        let key = (entry.created_at, entry.id.as_str());
        if last.is_none_or(|current| key > (current.created_at, current.id.as_str())) {
            last = Some(entry);
        }
        if entry.state == "applied"
            && rollback.is_none_or(|current| key > (current.created_at, current.id.as_str()))
        {
            rollback = Some(entry);
        }
    }
    let first_error = cache
        .errors
        .iter()
        .min_by(|left, right| left.0.cmp(right.0))
        .map(|(path, error)| format!("元数据日志损坏 {}: {}", path.display(), error.message));
    (
        last.map(|entry| entry.summary.clone()),
        rollback.map(|entry| entry.summary.clone()),
        first_error,
    )
}
