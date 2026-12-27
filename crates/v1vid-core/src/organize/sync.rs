//! Organizer database and stopped-player path synchronization.

use super::*;

pub(super) fn inverse_moves(db: &Db, journal: &OrganizeJournal) -> Result<Vec<TrackPathMove>> {
    let mut inverse = Vec::new();
    for path_move in &journal.tracks {
        if path_move.old_path == path_move.new_path {
            if !db.has_track_path(&path_move.new_path)? {
                return Err(Error::Other(format!(
                    "回滚失败：找不到曲目路径：{}",
                    path_move.new_path
                )));
            }
            let unchanged = path_move.old_album == path_move.new_album
                && path_move.old_cover == path_move.new_cover;
            if !unchanged {
                inverse.push(TrackPathMove {
                    old_path: path_move.old_path.clone(),
                    new_path: path_move.new_path.clone(),
                    old_media: path_move.new_media.clone(),
                    new_media: path_move.old_media.clone(),
                    old_album: path_move.new_album.clone(),
                    new_album: path_move.old_album.clone(),
                    old_cover: path_move.new_cover.clone(),
                    new_cover: path_move.old_cover.clone(),
                    reset_album_aggregates: path_move.reset_album_aggregates,
                });
            }
            continue;
        }
        let new_exists = db.has_track_path(&path_move.new_path)?;
        let old_exists = db.has_track_path(&path_move.old_path)?;
        match (new_exists, old_exists) {
            (true, false) => inverse.push(TrackPathMove {
                old_path: path_move.new_path.clone(),
                new_path: path_move.old_path.clone(),
                old_media: path_move.new_media.clone(),
                new_media: path_move.old_media.clone(),
                old_album: path_move.new_album.clone(),
                new_album: path_move.old_album.clone(),
                old_cover: path_move.new_cover.clone(),
                new_cover: path_move.old_cover.clone(),
                reset_album_aggregates: path_move.reset_album_aggregates,
            }),
            (false, true) => {}
            (true, true) => {
                return Err(Error::Other(format!(
                    "回滚冲突：新旧曲目路径同时存在：{} / {}",
                    path_move.old_path, path_move.new_path
                )));
            }
            (false, false) => {
                return Err(Error::Other(format!(
                    "回滚失败：找不到曲目路径：{} / {}",
                    path_move.old_path, path_move.new_path
                )));
            }
        }
    }
    Ok(inverse)
}

pub(super) fn rewrite_player_paths(
    player: &Player,
    journal: &OrganizeJournal,
    invert: bool,
) -> Result<usize> {
    let mut path_map = HashMap::new();
    let mut media_map = HashMap::new();
    let mut album_map = HashMap::new();
    let mut cover_map = HashMap::new();
    for path_move in &journal.tracks {
        let (old_path, new_path, album, cover) = if invert {
            (
                path_move.new_path.as_str(),
                path_move.old_path.as_str(),
                path_move.old_album.as_ref(),
                path_move.old_cover.as_ref(),
            )
        } else {
            (
                path_move.old_path.as_str(),
                path_move.new_path.as_str(),
                path_move.new_album.as_ref(),
                path_move.new_cover.as_ref(),
            )
        };
        path_map.insert(old_path.to_string(), new_path.to_string());
        if let Some(album) = album {
            album_map.insert(old_path.to_string(), album.clone());
        }
        if let Some(cover) = cover {
            cover_map.insert(old_path.to_string(), cover.clone());
        }
        if let (Some(old), Some(new)) = (&path_move.old_media, &path_move.new_media) {
            if invert {
                media_map.insert(new.clone(), old.clone());
            } else {
                media_map.insert(old.clone(), new.clone());
            }
        }
    }
    for (old, new) in journal.audio_moves() {
        if invert {
            path_map.entry(new.clone()).or_insert(old.clone());
            media_map.insert(new, old);
        } else {
            path_map.entry(old.clone()).or_insert(new.clone());
            media_map.insert(old, new);
        }
    }
    if path_map.is_empty() {
        Ok(0)
    } else {
        player.relocate_paths(&path_map, &media_map, &album_map, &cover_map)
    }
}

pub(super) fn inverse_audio_moves(journal: &OrganizeJournal) -> Vec<(String, String)> {
    journal
        .audio_moves()
        .into_iter()
        .map(|(old, new)| (new, old))
        .collect()
}

pub(super) fn db_apply_journal(db: &Db, journal: &OrganizeJournal) -> Result<Vec<String>> {
    if journal.albums.is_empty() {
        let (_, warnings) = db.relocate_paths_with_references(
            &journal.tracks,
            &journal.audio_moves(),
            &journal.album_deletes,
            &journal.reference_relocates,
            false,
        )?;
        Ok(warnings)
    } else {
        let (_, warnings) = db.relocate_album_paths_with_references(
            &journal.tracks,
            &journal.albums,
            &journal.album_deletes,
            &journal.reference_relocates,
            false,
        )?;
        Ok(warnings)
    }
}

pub(super) fn db_restore_journal(db: &Db, journal: &OrganizeJournal) -> Result<Vec<String>> {
    let inverse = inverse_moves(db, journal)?;
    if journal.albums.is_empty() {
        if !inverse.is_empty()
            || !journal.album_deletes.is_empty()
            || !journal.reference_relocates.is_empty()
        {
            let (_, warnings) = db.relocate_paths_with_references(
                &inverse,
                &inverse_audio_moves(journal),
                &journal.album_deletes,
                &journal.reference_relocates,
                true,
            )?;
            return Ok(warnings);
        }
        Ok(Vec::new())
    } else {
        let (_, warnings) = db.relocate_album_paths_with_references(
            &inverse,
            &journal.albums,
            &journal.album_deletes,
            &journal.reference_relocates,
            true,
        )?;
        Ok(warnings)
    }
}
