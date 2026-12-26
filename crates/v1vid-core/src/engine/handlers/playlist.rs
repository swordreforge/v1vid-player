use serde_json::{Value, json};

use crate::api::dto::{PlaylistEntry, PlaylistSnapshot};
use crate::engine::handlers::{str_param, u64_param};
use crate::error::{Error, Result};
use crate::ipc::Reply;
use crate::ipc::protocol::{BINARY_FORMAT_PLAYLIST_RKYV, BINARY_SCHEMA_PLAYLIST};
use crate::model::Track;

use crate::engine::Engine;

/// One `playlist.*` IPC method.
type PlaylistRoute = fn(&Engine, Value) -> Result<Value>;

/// The `playlist.*` surface. Same shape as `PLAYER_ROUTES`: a table of small
/// methods instead of a 100-line match, so each method can be read alone and
/// the list of methods has one home.
const PLAYLIST_ROUTES: &[(&str, PlaylistRoute)] = &[
    ("playlist.list", Engine::playlist_list),
    ("playlist.create", Engine::playlist_create),
    ("playlist.rename", Engine::playlist_rename),
    ("playlist.delete", Engine::playlist_delete),
    ("playlist.save_queue", Engine::playlist_save_queue),
    ("playlist.add_item", Engine::playlist_add_item),
    ("playlist.remove_item", Engine::playlist_remove_item),
    ("playlist.set_items", Engine::playlist_set_items),
    ("playlist.play", Engine::playlist_play),
];

impl Engine {
    pub(crate) fn handle_playlist(&self, method: &str, params: Value) -> Result<Reply> {
        if method == "playlist.get" {
            return self.playlist_get_reply(params);
        }
        let route = PLAYLIST_ROUTES
            .iter()
            .find_map(|(name, route)| (*name == method).then_some(*route))
            .ok_or_else(|| Error::Ipc(format!("unknown method: {method}")))?;

        route(self, params).map(Reply::from)
    }

    fn playlist_list(&self, _params: Value) -> Result<Value> {
        let playlists: Vec<Value> = self
            .db
            .list_playlists()?
            .into_iter()
            .map(|(id, name, count)| json!({ "id": id, "name": name, "count": count }))
            .collect();
        Ok(Value::Array(playlists))
    }

    fn playlist_create(&self, params: Value) -> Result<Value> {
        let name = playlist_name(&params)?;
        let id = self.db.create_playlist(name)?;
        Ok(json!({ "ok": true, "id": id }))
    }

    fn playlist_rename(&self, params: Value) -> Result<Value> {
        let id = playlist_id(&params)?;
        let name = playlist_name(&params)?;
        if !self.db.rename_playlist(id, name)? {
            return Err(Error::Other(format!("playlist {id} not found")));
        }
        Ok(json!({ "ok": true }))
    }

    fn playlist_delete(&self, params: Value) -> Result<Value> {
        let id = playlist_id(&params)?;
        if !self.db.delete_playlist(id)? {
            return Err(Error::Other(format!("playlist {id} not found")));
        }
        Ok(json!({ "ok": true }))
    }

    fn playlist_get_reply(&self, params: Value) -> Result<Reply> {
        let id = playlist_id(&params)?;
        let items = self.db.playlist_items(id)?;
        if params.get("format").and_then(Value::as_str) == Some("rkyv") {
            let snapshot = PlaylistSnapshot::from_items(items);
            let payload = snapshot.to_rkyv()?;
            return Ok(Reply::binary(
                BINARY_FORMAT_PLAYLIST_RKYV,
                BINARY_SCHEMA_PLAYLIST,
                payload,
            ));
        }
        let entries: Vec<PlaylistEntry> = items
            .into_iter()
            .map(|(path, track)| PlaylistEntry { path, track })
            .collect();
        Reply::typed(&entries)
    }

    fn playlist_save_queue(&self, params: Value) -> Result<Value> {
        let name = playlist_name(&params)?;
        let paths = self.player.queue_paths();
        if paths.is_empty() {
            return Err(Error::Other("queue is empty".into()));
        }
        let id = self.db.create_playlist(name)?;
        self.db.set_playlist_items(id, &paths)?;
        Ok(json!({ "ok": true, "id": id, "count": paths.len() }))
    }

    fn playlist_add_item(&self, params: Value) -> Result<Value> {
        let id = playlist_id(&params)?;
        let raw_path = track_path(&params)?;
        // Resolve the file so a different quality variant of a song already in
        // the playlist replaces that entry instead of adding a second one.
        let path = match self.resolve_track_path(raw_path) {
            Ok(track) => track.path,
            Err(_) => raw_path.to_string(),
        };
        let added = self.db.append_playlist_item(id, &path)?;
        Ok(json!({ "ok": true, "id": id, "added": added }))
    }

    fn playlist_remove_item(&self, params: Value) -> Result<Value> {
        let id = playlist_id(&params)?;
        let path = track_path(&params)?;
        let removed = self.db.remove_playlist_item(id, path)?;
        Ok(json!({ "ok": true, "removed": removed }))
    }

    fn playlist_set_items(&self, params: Value) -> Result<Value> {
        let id = playlist_id(&params)?;
        let paths = string_array(&params, "paths");
        self.db.set_playlist_items(id, &paths)?;
        Ok(json!({ "ok": true, "count": paths.len() }))
    }

    fn playlist_play(&self, params: Value) -> Result<Value> {
        self.reject_playback_while_files_busy()?;
        let id = playlist_id(&params)?;
        let index = u64_param(&params, "index").unwrap_or(0) as usize;
        // `index` is a stored position, as the UI shows it. Missing files are
        // skipped; playback starts at the first playable entry at or after
        // `index`, or at the first playable entry if there is none.
        let (tracks, start) = playable_from(self.db.playlist_items(id)?, index);
        if tracks.is_empty() {
            return Err(Error::Other(format!(
                "playlist {id} has no playable tracks"
            )));
        }
        self.player.play_queue(tracks, start)?;
        Ok(json!({ "ok": true, "index": start }))
    }
}

fn playlist_id(params: &Value) -> Result<i64> {
    params
        .get("id")
        .and_then(Value::as_i64)
        .ok_or_else(|| Error::Other("missing playlist id".into()))
}

fn playlist_name(params: &Value) -> Result<&str> {
    str_param(params, "name")
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| Error::Other("missing playlist name".into()))
}

fn track_path(params: &Value) -> Result<&str> {
    str_param(params, "path").ok_or_else(|| Error::Other("missing track path".into()))
}

/// Keeps the playable entries of a playlist and maps the stored `index` onto
/// them. Returns the tracks and the queue position to start at.
fn playable_from(items: Vec<(String, Option<Track>)>, index: usize) -> (Vec<Track>, usize) {
    let mut tracks = Vec::new();
    let mut start = None;

    for (position, (_, track)) in items.into_iter().enumerate() {
        let Some(track) = track else { continue };
        if start.is_none() && position >= index {
            start = Some(tracks.len());
        }
        tracks.push(track);
    }

    (tracks, start.unwrap_or(0))
}

fn string_array(params: &Value, key: &str) -> Vec<String> {
    params
        .get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::handlers::playlist::PLAYLIST_ROUTES;

    fn item(path: &str, playable: bool) -> (String, Option<Track>) {
        let track = playable.then(|| Track {
            path: path.into(),
            ..Track::default()
        });
        (path.into(), track)
    }

    #[test]
    fn start_index_skips_missing_entries_before_it() {
        let items = vec![
            item("/a", true),
            item("/b", false),
            item("/c", true),
            item("/d", true),
        ];

        let (tracks, start) = playable_from(items, 2);

        let paths: Vec<&str> = tracks.iter().map(|track| track.path.as_str()).collect();
        assert_eq!(paths, ["/a", "/c", "/d"]);
        assert_eq!(start, 1);
    }

    #[test]
    fn start_on_missing_entry_moves_to_next_playable() {
        let items = vec![item("/a", true), item("/b", false), item("/c", true)];

        let (tracks, start) = playable_from(items, 1);

        assert_eq!(tracks[start].path, "/c");
    }

    #[test]
    fn start_past_the_end_falls_back_to_first_playable() {
        let items = vec![item("/a", true), item("/b", true)];

        let (tracks, start) = playable_from(items, 9);

        assert_eq!(tracks.len(), 2);
        assert_eq!(start, 0);
    }

    #[test]
    fn playlist_routes_are_unique_and_namespaced() {
        let mut names: Vec<&str> = PLAYLIST_ROUTES.iter().map(|(name, _)| *name).collect();
        names.sort_unstable();
        assert!(
            names.windows(2).all(|pair| pair[0] != pair[1]),
            "duplicate playlist route in {names:?}"
        );
        assert!(
            names.iter().all(|name| name.starts_with("playlist.")),
            "playlist route outside the playlist namespace: {names:?}"
        );
    }
}
