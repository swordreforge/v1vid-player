//! Organizer plan entry points, deterministic token and preview compaction.

use super::*;

pub(super) fn token_mix(hash: &mut u64, bytes: &[u8]) {
    for byte in bytes {
        *hash ^= u64::from(*byte);
        *hash = hash.wrapping_mul(0x100000001b3);
    }
    *hash ^= 0xff;
    *hash = hash.wrapping_mul(0x100000001b3);
}

pub(super) fn token_mix_option(hash: &mut u64, value: Option<&str>) {
    match value {
        Some(value) => token_mix(hash, value.as_bytes()),
        None => token_mix(hash, b"none"),
    }
}

pub(super) fn token_mix_file(hash: &mut u64, file: &PlannedFile) {
    token_mix(hash, file.source.to_string_lossy().as_bytes());
    token_mix(hash, file.target.to_string_lossy().as_bytes());
    token_mix(hash, file.kind.as_bytes());
    token_mix(hash, &[u8::from(file.copy)]);
    let (size, mtime) = path_stamp(&file.source);
    token_mix(hash, &size.unwrap_or(u64::MAX).to_le_bytes());
    token_mix(hash, &mtime.unwrap_or(i64::MIN).to_le_bytes());
}

pub(super) fn token_mix_track_move(hash: &mut u64, track_move: &TrackPathMove) {
    token_mix(hash, track_move.old_path.as_bytes());
    token_mix(hash, track_move.new_path.as_bytes());
    token_mix_option(hash, track_move.old_media.as_deref());
    token_mix_option(hash, track_move.new_media.as_deref());
    token_mix_option(hash, track_move.old_album.as_deref());
    token_mix_option(hash, track_move.new_album.as_deref());
    token_mix_option(hash, track_move.old_cover.as_deref());
    token_mix_option(hash, track_move.new_cover.as_deref());
    token_mix(hash, &[u8::from(track_move.reset_album_aggregates)]);
}

pub(super) fn token_mix_tag_write(hash: &mut u64, tag: &PlannedTagWrite) {
    token_mix(hash, tag.path.as_bytes());
    token_mix(hash, tag.source_path.as_bytes());
    token_mix(hash, tag.format.as_bytes());
    token_mix_option(hash, tag.old_album.as_deref());
    token_mix(hash, tag.new_album.as_bytes());
    token_mix(hash, tag.before_hash.as_bytes());
    let (size, mtime) = path_stamp(Path::new(&tag.source_path));
    token_mix(hash, &size.unwrap_or(u64::MAX).to_le_bytes());
    token_mix(hash, &mtime.unwrap_or(i64::MIN).to_le_bytes());
}

pub(super) fn plan_token(
    mode: OrganizeMode,
    entries: &[OrganizePlanEntry],
    moves: &[PlannedMove],
    album_moves: &[PlannedAlbumMove],
    album_deletes: &[AlbumKeyDelete],
    manifests: &[OrganizeManifestCheckpoint],
    relocates: &[ReferenceRelocate],
) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    token_mix(&mut hash, mode.as_str().as_bytes());
    for entry in entries {
        token_mix(&mut hash, entry.source.as_bytes());
        token_mix(&mut hash, entry.target.as_bytes());
        token_mix(
            &mut hash,
            match entry.action {
                OrganizeAction::Move => b"move",
                OrganizeAction::Skip => b"skip",
                OrganizeAction::Conflict => b"conflict",
            },
        );
        token_mix(&mut hash, entry.category.as_bytes());
        if let Some(class) = entry.class {
            token_mix(&mut hash, class.as_str().as_bytes());
        } else {
            token_mix(&mut hash, b"none");
        }
        token_mix(&mut hash, &(entry.tracks as u64).to_le_bytes());
        token_mix(&mut hash, &entry.bytes.to_le_bytes());
        if let Some(reason) = &entry.reason {
            token_mix(&mut hash, reason.as_bytes());
        }
        if let Some(code) = &entry.reason_code {
            token_mix(&mut hash, code.as_bytes());
        }
        for companion in &entry.companions {
            token_mix(&mut hash, companion.kind.as_bytes());
            token_mix(&mut hash, companion.source.as_bytes());
            token_mix(&mut hash, companion.target.as_bytes());
        }
    }
    for planned in moves {
        token_mix(&mut hash, planned.root.to_string_lossy().as_bytes());
        for file in &planned.files {
            token_mix_file(&mut hash, file);
        }
        for track_move in &planned.tracks {
            token_mix_track_move(&mut hash, track_move);
        }
        for tag in &planned.tags {
            token_mix_tag_write(&mut hash, tag);
        }
    }
    for planned in album_moves {
        token_mix(&mut hash, planned.root.to_string_lossy().as_bytes());
        token_mix(&mut hash, planned.source_dir.to_string_lossy().as_bytes());
        token_mix(&mut hash, planned.target_dir.to_string_lossy().as_bytes());
        token_mix(&mut hash, &planned.bytes.to_le_bytes());
        token_mix(&mut hash, &(planned.file_count as u64).to_le_bytes());
        let (size, mtime) = path_stamp(&planned.source_dir);
        token_mix(&mut hash, &size.unwrap_or(u64::MAX).to_le_bytes());
        token_mix(&mut hash, &mtime.unwrap_or(i64::MIN).to_le_bytes());
        for track_move in &planned.tracks {
            token_mix_track_move(&mut hash, track_move);
        }
        for tag in &planned.tags {
            token_mix_tag_write(&mut hash, tag);
        }
    }
    for delete in album_deletes {
        token_mix(&mut hash, delete.album_key.as_bytes());
        if let Some(row) = &delete.old_row {
            token_mix(&mut hash, row.fingerprint.as_bytes());
            token_mix(&mut hash, &row.vocal_count.to_le_bytes());
            token_mix(&mut hash, &row.instrumental_count.to_le_bytes());
            token_mix(&mut hash, &row.unknown_count.to_le_bytes());
        }
    }
    for manifest in manifests {
        token_mix(&mut hash, manifest.old_path.as_bytes());
        token_mix(&mut hash, manifest.new_path.as_bytes());
        if let Some(bytes) = &manifest.before {
            token_mix(&mut hash, &(bytes.len() as u64).to_le_bytes());
            token_mix(&mut hash, bytes);
        } else {
            token_mix(&mut hash, b"absent");
        }
        if let Some(bytes) = &manifest.after {
            token_mix(&mut hash, &(bytes.len() as u64).to_le_bytes());
            token_mix(&mut hash, bytes);
        } else {
            token_mix(&mut hash, b"absent");
        }
    }
    for relocate in relocates {
        token_mix(&mut hash, relocate.id.as_bytes());
        token_mix(&mut hash, relocate.old_virtual_path.as_bytes());
        token_mix(&mut hash, relocate.new_virtual_path.as_bytes());
        token_mix(&mut hash, relocate.old_manifest.as_bytes());
        token_mix(&mut hash, relocate.new_manifest.as_bytes());
        token_mix(&mut hash, relocate.old_album_dir.as_bytes());
        token_mix(&mut hash, relocate.new_album_dir.as_bytes());
        token_mix(&mut hash, relocate.old_keeper.as_bytes());
        token_mix(&mut hash, relocate.new_keeper.as_bytes());
    }
    format!("{hash:016x}")
}

/// Build a complete dry-run plan from the current database and filesystem.
#[cfg(test)]
pub(crate) fn build_plan(
    db: &Db,
    roots: &[PathBuf],
    playback_status: PlaybackStatus,
    current_track: Option<&Track>,
) -> Result<BuiltPlan> {
    build_plan_mode(
        db,
        roots,
        playback_status,
        current_track,
        OrganizeMode::File,
    )
}

/// Build either the legacy per-file plan or the album-directory plan.
pub(crate) fn build_plan_mode(
    db: &Db,
    roots: &[PathBuf],
    playback_status: PlaybackStatus,
    current_track: Option<&Track>,
    mode: OrganizeMode,
) -> Result<BuiltPlan> {
    match mode {
        OrganizeMode::File => build_file_plan(db, roots, playback_status, current_track),
        OrganizeMode::Album => build_album_plan(db, roots, playback_status, current_track),
    }
}

pub(super) const PLAN_PREVIEW_LIMIT: usize = 64;
pub(super) const PLAN_CONFLICT_PREVIEW_LIMIT: usize = 32;

/// Compacts an oversized plan for IPC/UI while preserving the apply token and
/// summary counts. Conflicts are retained first (up to a bound), then the
/// remaining preview slots are filled in original entry order.
pub(crate) fn compact_plan(mut plan: OrganizePlan) -> OrganizePlan {
    let total = plan.entries.len();
    plan.entries_total = total;
    if total <= PLAN_PREVIEW_LIMIT {
        plan.entries_truncated = false;
        return plan;
    }
    let entries = std::mem::take(&mut plan.entries);
    let mut keep = vec![false; entries.len()];
    let mut selected = 0usize;
    for (index, entry) in entries.iter().enumerate() {
        if entry.action == OrganizeAction::Conflict && selected < PLAN_CONFLICT_PREVIEW_LIMIT {
            keep[index] = true;
            selected += 1;
        }
    }
    for (index, _) in entries.iter().enumerate() {
        if selected >= PLAN_PREVIEW_LIMIT {
            break;
        }
        if !keep[index] {
            keep[index] = true;
            selected += 1;
        }
    }
    plan.entries = entries
        .into_iter()
        .enumerate()
        .filter_map(|(index, entry)| keep[index].then_some(entry))
        .collect();
    plan.entries_truncated = true;
    plan
}
