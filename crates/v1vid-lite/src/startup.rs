//! Start the background daemon when the lite window is opened cold.
//!
//! The full desktop entry runs `v1vid open`, which starts the daemon and lets
//! its supervisor spawn the iced UI. Lite owns its own window, so before
//! starting the daemon it suppresses the supervised iced UI in `state.json`;
//! otherwise opening `v1vid-lite` would also launch the heavy full UI in the
//! background. The saved surface preference (`ui_mode`) and lyrics preference
//! stay untouched, so switching back to the full UI later still works.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use v1vid_core::paths;
use v1vid_core::supervisor::{self, DesiredState};

const PROBE_TIMEOUT: Duration = Duration::from_millis(500);
const UI_REQUEST_TIMEOUT: Duration = Duration::from_secs(2);

#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Ensures a daemon answers the control socket, starting one detached when the
/// probe fails. Any spawn error is returned for the caller to log; the lite
/// window still opens and keeps showing the offline state.
pub fn ensure_daemon_running() -> Result<(), String> {
    // A dead socket refuses the connect immediately. A short timeout keeps a
    // wedged daemon from delaying the lite window for the full UI timeout.
    v1vid_core::api::set_request_timeout(PROBE_TIMEOUT);
    let running = v1vid_core::api::app_version().is_ok();
    v1vid_core::api::set_request_timeout(UI_REQUEST_TIMEOUT);

    if running {
        return Ok(());
    }

    let state_path = paths::state_path();
    let previous = prepare_state_at(&state_path)?;
    match spawn_daemon() {
        Ok(()) => Ok(()),
        Err(error) => {
            // Do not leave the user's full-UI preference switched off when the
            // spawn itself fails.
            if let Some(previous) = previous {
                let _ = supervisor::save_state(&state_path, &previous);
            }
            Err(error)
        }
    }
}

/// Writes `state.json` with the supervised UI disabled before the daemon
/// starts. Returns the previous state when a write was needed so a failed
/// spawn can restore it.
fn prepare_state_at(path: &Path) -> Result<Option<DesiredState>, String> {
    let state = supervisor::load_state(path);
    if !state.ui && state.ui_surface.is_none() && state.ui_request.is_none() {
        return Ok(None);
    }

    let previous = state.clone();
    let mut updated = state;
    updated.ui = false;
    updated.ui_surface = None;
    updated.ui_request = None;
    supervisor::save_state(path, &updated).map_err(|error| error.to_string())?;
    Ok(Some(previous))
}

/// The `v1vid` binary that becomes the daemon. A sibling next to the lite
/// executable wins (cargo target dir and installed `/usr/bin`), otherwise the
/// command name lets PATH resolve it. `V1VID_DAEMON` overrides both for tests
/// and custom installations.
fn daemon_program() -> PathBuf {
    if let Some(path) = std::env::var_os("V1VID_DAEMON").filter(|value| !value.is_empty()) {
        return PathBuf::from(path);
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| sibling_daemon_path(&exe))
        .unwrap_or_else(|| PathBuf::from(daemon_file_name()))
}

fn daemon_file_name() -> &'static str {
    #[cfg(windows)]
    {
        "v1vid.exe"
    }
    #[cfg(not(windows))]
    {
        "v1vid"
    }
}

fn sibling_daemon_path(exe: &Path) -> Option<PathBuf> {
    let sibling = exe.with_file_name(daemon_file_name());
    sibling.is_file().then_some(sibling)
}

fn spawn_daemon() -> Result<(), String> {
    let program = daemon_program();
    let mut command = Command::new(&program);
    command
        .arg("daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    // Detach from the window process' terminal/group so closing lite does not
    // take the background daemon with it.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }

    // Dropping the Child leaves it running; only spawn errors matter here.
    command
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("spawn {} daemon: {error}", program.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let unique = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "v1vid-lite-startup-{name}-{}-{unique}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn preparing_state_disables_the_supervised_ui_and_preserves_preferences() {
        let dir = temp_dir("state");
        let path = dir.join("state.json");
        let previous = DesiredState {
            ui: true,
            lyrics: true,
            ui_generation: 7,
            ui_request: Some(supervisor::UiSurface::Window),
            ui_surface: Some(supervisor::UiSurface::Wallpaper),
            ui_mode: Some(supervisor::UiSurface::Wallpaper),
            ..DesiredState::default()
        };
        supervisor::save_state(&path, &previous).unwrap();

        let returned = prepare_state_at(&path).unwrap().expect("state was changed");
        assert!(returned.ui);
        assert_eq!(returned.ui_request, Some(supervisor::UiSurface::Window));

        let saved = supervisor::load_state(&path);
        assert!(!saved.ui);
        assert_eq!(saved.ui_request, None);
        assert_eq!(saved.ui_surface, None);
        assert_eq!(saved.ui_mode, Some(supervisor::UiSurface::Wallpaper));
        assert!(saved.lyrics, "the lyrics preference is not ours to clear");
        assert_eq!(saved.ui_generation, 7);

        // A second start with lite does not rewrite an already-prepared file.
        assert!(prepare_state_at(&path).unwrap().is_none());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_daemon_beside_the_lite_binary_is_preferred() {
        let dir = temp_dir("sibling");
        let lite = dir.join("v1vid-lite");
        let daemon = dir.join(daemon_file_name());
        std::fs::write(&lite, b"").unwrap();
        assert_eq!(sibling_daemon_path(&lite), None);

        std::fs::write(&daemon, b"").unwrap();
        assert_eq!(sibling_daemon_path(&lite), Some(daemon));

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
