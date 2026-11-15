use serde_json::{Value, json};

use crate::error::{Error, Result};
use crate::model::Track;

use crate::engine::Engine;

impl Engine {
    pub(crate) fn handle_playlist(&self, method: &str, params: Value) -> Result<Value> {
        match method {
            "playlist.list" => {
                let playlists: Vec<Value> = self
                    .db
                    .list_playlists()?
                    .into_iter()
                    .map(|(id, name, count)| json!({ "id": id, "name": name, "count": count }))
                    .collect();
                Ok(Value::Array(playlists))
            }
            "playlist.create" => {
                let name = playlist_name(&params)?;
                let id = self.db.create_playlist(name)?;
                Ok(json!({ "ok": true, "id": id }))
            }
            "playlist.rename" => {
                let id = playlist_id(&params)?;
                let name = playlist_name(&params)?;
                if !self.db.rename_playlist(id, name)? {
                    return Err(Error::Other(format!("playlist {id} not found")));
                }
                Ok(json!({ "ok": true }))
            }
            "playlist.delete" => {
                let id = playlist_id(&params)?;
                if !self.db.delete_playlist(id)? {
                    return Err(Error::Other(format!("playlist {id} not found")));
                }
                Ok(json!({ "ok": true }))
            }
            "playlist.get" => {
                let id = playlist_id(&params)?;
                let items: Vec<Value> = self
                    .db
                    .playlist_items(id)?
                    .into_iter()
                    .map(|(path, track)| json!({ "path": path, "track": track }))
                    .collect();
                Ok(Value::Array(items))
            }
            "playlist.save_queue" => {
                let name = playlist_name(&params)?;
                let paths: Vec<String> = self
                    .player
                    .queue()
                    .into_iter()
                    .map(|track| track.path)
                    .collect();
                if paths.is_empty() {
                    return Err(Error::Other("queue is empty".into()));
                }
                let id = self.db.create_playlist(name)?;
                self.db.set_playlist_items(id, &paths)?;
                Ok(json!({ "ok": true, "id": id, "count": paths.len() }))
            }
            "playlist.add_item" => {
                let id = playlist_id(&params)?;
                let path = params
                    .get("path")
                    .and_then(|value| value.as_str())
                    .ok_or_else(|| Error::Other("missing track path".into()))?;
                let added = self.db.append_playlist_item(id, path)?;
                Ok(json!({ "ok": true, "id": id, "added": added }))
            }
            "playlist.remove_item" => {
                let id = playlist_id(&params)?;
                let path = params
                    .get("path")
                    .and_then(|value| value.as_str())
                    .ok_or_else(|| Error::Other("missing track path".into()))?;
                let removed = self.db.remove_playlist_item(id, path)?;
                Ok(json!({ "ok": true, "removed": removed }))
            }
            "playlist.set_items" => {
                let id = playlist_id(&params)?;
                let paths = string_array(&params, "paths");
                self.db.set_playlist_items(id, &paths)?;
                Ok(json!({ "ok": true, "count": paths.len() }))
            }
            "playlist.play" => {
                let id = playlist_id(&params)?;
                let index = params
                    .get("index")
                    .and_then(|value| value.as_u64())
                    .unwrap_or(0) as usize;
                // `index` is a stored position, as the UI shows it. Missing files
                // are skipped; playback starts at the first playable entry at or
                // after `index`, or at the first playable entry if there is none.
                let (tracks, start) = playable_from(self.db.playlist_items(id)?, index);
                if tracks.is_empty() {
                    return Err(Error::Other(format!(
                        "playlist {id} has no playable tracks"
                    )));
                }
                self.player.play_queue(tracks, start)?;
                Ok(json!({ "ok": true, "index": start }))
            }
            _ => Err(Error::Ipc(format!("unknown method: {method}"))),
        }
    }
}

fn playlist_id(params: &Value) -> Result<i64> {
    params
        .get("id")
        .and_then(|value| value.as_i64())
        .ok_or_else(|| Error::Other("missing playlist id".into()))
}

fn playlist_name(params: &Value) -> Result<&str> {
    params
        .get("name")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| Error::Other("missing playlist name".into()))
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
        .and_then(|value| value.as_array())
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
}
