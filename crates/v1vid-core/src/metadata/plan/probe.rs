//! Media directory grouping and parallel tag probing.

use super::*;

#[derive(Debug, Clone)]
pub(super) struct Group {
    pub(super) key: String,
    pub(super) dir: PathBuf,
    pub(super) media: Vec<String>,
    pub(super) tracks: Vec<Track>,
    pub(super) cue: bool,
}

pub(super) fn collect_groups(db: &Db, only: Option<&str>) -> Result<Vec<Group>> {
    let tracks = db.list_tracks()?;
    let mut map: BTreeMap<String, Group> = BTreeMap::new();
    for track in tracks {
        // Album-reference virtual rows inherit classification from their
        // keeper; never create a second vocal verdict for the virtual path.
        if track.is_reference() {
            continue;
        }
        let media = track.media().to_string();
        if media.trim().is_empty() {
            continue;
        }
        let media_path = Path::new(&media);
        let dir = album_dir_for_media(media_path);
        let key = dir.to_string_lossy().into_owned();
        if let Some(only) = only
            && !only.trim().is_empty()
            && !key.contains(only)
            && !media.contains(only)
        {
            continue;
        }
        let group = map.entry(key.clone()).or_insert_with(|| Group {
            key,
            dir: dir.clone(),
            media: Vec::new(),
            tracks: Vec::new(),
            cue: false,
        });
        let is_cue =
            track.cue_span().is_some() || track.media_path.is_some() || track.path.contains("#cue");
        group.cue |= is_cue;
        if !group.media.contains(&media) {
            group.media.push(media);
        }
        group.tracks.push(track);
    }
    Ok(map.into_values().collect())
}

pub(super) fn root_for(path: &Path, roots: &[PathBuf]) -> Option<PathBuf> {
    roots
        .iter()
        .filter(|root| path.starts_with(root))
        .max_by_key(|root| root.components().count())
        .cloned()
}

#[derive(Default)]
pub(super) struct GroupProbe {
    pub(super) probed: Vec<ProbedFile>,
    pub(super) skipped: Vec<String>,
}

pub(super) enum ProbeOutcome {
    Probed(Box<ProbedFile>),
    Skipped(String),
}

/// Probes every group's media in parallel, then redistributes results in group
/// and media order so callers keep deterministic planning. The callback runs
/// on the coordinator thread as `(done_groups, total_groups, done_files,
/// total_files)`.
pub(super) fn probe_all_groups(
    groups: &[Group],
    progress: &mut dyn FnMut(usize, usize, usize, usize),
) -> Vec<GroupProbe> {
    let mut results: Vec<GroupProbe> = groups.iter().map(|_| GroupProbe::default()).collect();
    let mut tasks: Vec<(usize, String)> = Vec::new();
    for (group_index, group) in groups.iter().enumerate() {
        for media in &group.media {
            tasks.push((group_index, media.clone()));
        }
    }
    let total_files = tasks.len();
    if total_files == 0 {
        progress(0, groups.len(), 0, 0);
        return results;
    }
    let mut remaining: Vec<usize> = groups.iter().map(|group| group.media.len()).collect();
    let mut done_groups = 0usize;
    let mut done_files = 0usize;
    progress(0, groups.len(), 0, total_files);
    let outcomes = parallel_map_progress(
        &tasks,
        METADATA_PROBE_WORKERS,
        |(_, media)| match probe_file(Path::new(media)) {
            Ok(file) => ProbeOutcome::Probed(Box::new(file)),
            Err(error) => ProbeOutcome::Skipped(format!("{media}: {error}")),
        },
        |index| {
            done_files += 1;
            let group_index = tasks[index].0;
            remaining[group_index] = remaining[group_index].saturating_sub(1);
            if remaining[group_index] == 0 {
                done_groups += 1;
            }
            progress(done_groups, groups.len(), done_files, total_files);
        },
    );
    for ((group_index, media), outcome) in tasks.into_iter().zip(outcomes) {
        let group_result = &mut results[group_index];
        match outcome {
            ProbeOutcome::Probed(file) if file.readable => group_result.probed.push(*file),
            ProbeOutcome::Probed(_) => group_result.skipped.push(format!("{media}: unreadable")),
            ProbeOutcome::Skipped(message) => group_result.skipped.push(message),
        }
    }
    results
}

pub(super) fn group_label(group: &Group) -> String {
    group
        .dir
        .file_name()
        .and_then(|value| value.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| group.key.clone())
}
