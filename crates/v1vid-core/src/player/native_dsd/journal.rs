//! Device restore journal written around native DSD switches.

use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::device::{set_card_profile, set_default_sink, set_port_config};

/// What the native path changed on the shared card.
///
/// Written to disk *before* the change, so a daemon that is killed mid-switch
/// can put the device back on its next start. The card profile and the sink's
/// `PortConfig` are graph-wide settings: a leftover `pro-audio` profile with a
/// `passthrough` node makes every application on that card silent, and it
/// outlives both the daemon and the session.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct DeviceJournal {
    /// `pactl` card name.
    pub(super) card: Option<String>,
    /// Profile to restore. `None` only when the card profile could not be read.
    pub(super) profile: Option<String>,
    pub(super) default_sink: Option<String>,
    pub(super) sink_node: u64,
}

const JOURNAL_FILE: &str = "native-dsd-restore.json";

fn journal_path() -> Option<PathBuf> {
    let dir = crate::paths::data_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return None;
    }
    Some(dir.join(JOURNAL_FILE))
}

pub(super) fn write_journal(journal: &DeviceJournal) -> Option<PathBuf> {
    let path = journal_path()?;
    let text = serde_json::to_vec(journal).ok()?;
    match std::fs::write(&path, text) {
        Ok(()) => Some(path),
        Err(error) => {
            tracing::warn!("native DSD journal: {error}");
            None
        }
    }
}

/// Puts back the profile and the node mode recorded in `journal`.
///
/// Both steps are ordinary `pactl`/`pw-cli` calls on purpose: they must work
/// while this process is tearing down a PipeWire graph that may itself be
/// stuck, and while a *previous* process is gone.
pub(super) fn undo_device_change(journal: &DeviceJournal) {
    // Re-applying the profile recreates the card's nodes, which is also the
    // only reliable way to drop a `PortConfig=passthrough` the node kept: a
    // plain `set-param` to `dsp` fails with EIO on a node the ALSA device
    // refuses to reconfigure. The node id is only needed when the profile could
    // not be read at all.
    if let (Some(card), Some(profile)) = (&journal.card, &journal.profile) {
        if let Err(error) = set_card_profile(card, profile) {
            tracing::warn!("restore DSD card profile: {error}");
        }
        thread::sleep(Duration::from_millis(150));
    } else if journal.sink_node != 0
        && let Err(error) = set_port_config(journal.sink_node, "Input", "dsp", true)
    {
        tracing::warn!("restore DSD sink PortConfig: {error}");
    }

    if let Some(sink) = &journal.default_sink
        && let Err(error) = set_default_sink(sink)
    {
        tracing::warn!("restore default sink: {error}");
    }
}

/// Repairs a device switch a previous process did not finish.
///
/// Called once at player startup: nothing else in the session records that the
/// card is in the DSD profile, so without this a daemon killed during native
/// playback leaves the whole card silent until it is re-plugged.
pub fn recover_leftover() {
    let Some(path) = journal_path() else {
        return;
    };
    let Ok(text) = std::fs::read(&path) else {
        return;
    };
    let journal: DeviceJournal = match serde_json::from_slice(&text) {
        Ok(journal) => journal,
        Err(error) => {
            tracing::warn!("native DSD journal unreadable: {error}");
            let _ = std::fs::remove_file(&path);
            return;
        }
    };

    tracing::warn!(
        "native DSD left the output switched (card {:?}, profile {:?}); restoring",
        journal.card,
        journal.profile
    );
    undo_device_change(&journal);
    let _ = std::fs::remove_file(&path);
}
