use serde::{Deserialize, Serialize};

use crate::model::Track;
use crate::output::OutputPreference;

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

/// Result of `output.preferred`: the configured sink plus the node name it
/// currently resolves to, if the device is plugged in.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputPreferenceStatus {
    #[serde(default)]
    pub preferred: Option<OutputPreference>,
    #[serde(default)]
    pub resolved: Option<String>,
}
