use serde::Deserialize;

use crate::model::Track;

#[derive(Debug, Clone, Deserialize)]
pub struct PlaylistSummary {
    pub id: i64,
    pub name: String,
    pub count: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreatedPlaylist {
    pub id: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PlaylistEntry {
    pub path: String,
    pub track: Option<Track>,
}
