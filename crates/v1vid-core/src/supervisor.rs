use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::paths;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Role {
    Ui,
    Lyrics,
}

impl Role {
    pub fn arg(self) -> &'static str {
        match self {
            Role::Ui => "ui",
            Role::Lyrics => "lyrics",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Role::Ui => "ui",
            Role::Lyrics => "lyrics",
        }
    }
}

/// Which surface the UI process should create. The window mode is not enough:
/// the supervisor starts the same binary either way, so the choice has to be
/// passed to the child.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiSurface {
    Window,
    Wallpaper,
}

impl UiSurface {
    pub fn key(self) -> &'static str {
        match self {
            Self::Window => "window",
            Self::Wallpaper => "wallpaper",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "window" => Some(Self::Window),
            "wallpaper" => Some(Self::Wallpaper),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DesiredState {
    #[serde(default = "default_ui")]
    pub ui: bool,
    #[serde(default)]
    pub lyrics: bool,
    /// Bumped whenever the lyric surface must be recreated (for example when the
    /// layer-shell layer changes). The supervisor restarts the child on change.
    #[serde(default)]
    pub lyrics_generation: u64,
    /// Bumped when the UI must be recreated, e.g. after changing the UI font:
    /// iced only takes a default font when the window is created.
    #[serde(default)]
    pub ui_generation: u64,
    /// One-shot surface for the next UI start, consumed by the supervisor. A
    /// request is what makes the tray's "main window" work in wallpaper mode:
    /// without it the child would read the saved mode and open another layer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_request: Option<UiSurface>,
    /// Surface the running UI was started as, reported by the child so the tray
    /// shows what is actually on screen instead of a desired latch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_surface: Option<UiSurface>,
    /// Last surface the user asked for. Persisted so the tray's layer choice
    /// survives a stop, and used when a start carries no explicit request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_mode: Option<UiSurface>,
}

fn default_ui() -> bool {
    true
}

impl Default for DesiredState {
    fn default() -> Self {
        Self {
            ui: true,
            lyrics: false,
            lyrics_generation: 0,
            ui_generation: 0,
            ui_request: None,
            ui_surface: None,
            ui_mode: None,
        }
    }
}

pub fn load_state(path: &Path) -> DesiredState {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn save_state(path: &Path, state: &DesiredState) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(state)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Toggles the main window the way both trays' "main window" entry does.
///
/// An open window is closed; a closed one is requested again with a new
/// generation so the supervisor restarts the child and the surface reaches it.
pub fn toggle_main_window(state: &mut DesiredState) {
    if state.ui_surface == Some(UiSurface::Window) {
        state.ui = false;
        state.ui_surface = None;
        state.ui_request = None;
    } else {
        state.ui = true;
        state.ui_request = Some(UiSurface::Window);
        state.ui_generation = state.ui_generation.wrapping_add(1);
    }
}

pub struct Supervisor {
    exe: PathBuf,
    /// `v1vid-ui.exe` next to the daemon on Windows; `None` falls back to
    /// `v1vid.exe ui`. The separate binary has no console subsystem.
    ui_exe: Option<PathBuf>,
    state_path: PathBuf,
    desired: Arc<Mutex<DesiredState>>,
    children: HashMap<Role, Child>,
    shutdown: Arc<AtomicBool>,
    lyrics_generation: u64,
    ui_generation: u64,
}

impl Supervisor {
    pub fn new(desired: Arc<Mutex<DesiredState>>, shutdown: Arc<AtomicBool>) -> Result<Self> {
        let exe = std::env::current_exe()?;
        let ui_exe = {
            #[cfg(windows)]
            {
                let candidate = exe.with_file_name("v1vid-ui.exe");
                candidate.is_file().then_some(candidate)
            }
            #[cfg(not(windows))]
            {
                None
            }
        };

        Ok(Self {
            exe,
            ui_exe,
            state_path: paths::state_path(),
            desired,
            children: HashMap::new(),
            shutdown,
            lyrics_generation: 0,
            ui_generation: 0,
        })
    }

    pub fn tick(&mut self) {
        if self.shutdown.load(Ordering::Relaxed) {
            self.kill_all();
            return;
        }

        let desired = self
            .desired
            .lock()
            .map(|state| state.clone())
            .unwrap_or_default();

        if desired.lyrics_generation != self.lyrics_generation {
            self.lyrics_generation = desired.lyrics_generation;

            if let Some(mut child) = self.children.remove(&Role::Lyrics) {
                let _ = child.kill();
                let _ = child.wait();
                tracing::info!("restarting lyrics for a new surface");
            }
        }

        if desired.ui_generation != self.ui_generation {
            self.ui_generation = desired.ui_generation;

            if let Some(mut child) = self.children.remove(&Role::Ui) {
                let _ = child.kill();
                let _ = child.wait();
                tracing::info!("restarting ui for a new font");
            }
        }

        for (role, want) in [(Role::Ui, desired.ui), (Role::Lyrics, desired.lyrics)] {
            let mut exited = false;
            let mut exit_message = String::new();

            if let Some(child) = self.children.get_mut(&role) {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        exited = true;
                        exit_message = status.to_string();
                    }
                    Ok(None) => {}
                    Err(error) => {
                        exited = true;
                        exit_message = error.to_string();
                        tracing::warn!("wait {}: {error}", role.label());
                    }
                }
            }

            if exited {
                self.children.remove(&role);
                tracing::info!("{} exited: {exit_message}", role.label());

                if let Ok(mut state) = self.desired.lock() {
                    match role {
                        Role::Ui => {
                            state.ui = false;
                            state.ui_surface = None;
                        }
                        Role::Lyrics => state.lyrics = false,
                    }
                    let _ = save_state(&self.state_path, &state);
                }
                continue;
            }

            if want && !self.children.contains_key(&role) {
                // The surface request is one-shot: take it, record what the
                // child was started as, and clear it. A failed spawn puts it
                // back so the next tick retries the same request.
                let request = if role == Role::Ui {
                    self.desired.lock().ok().and_then(|mut state| {
                        let surface = state.ui_request.take().or(state.ui_mode);
                        if let Some(surface) = surface {
                            state.ui_surface = Some(surface);
                            let _ = save_state(&self.state_path, &state);
                        }
                        surface
                    })
                } else {
                    None
                };

                let mut command = if role == Role::Ui
                    && let Some(ui_exe) = &self.ui_exe
                {
                    Command::new(ui_exe)
                } else {
                    let mut command = Command::new(&self.exe);
                    command.arg(role.arg());
                    command
                };
                command
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::inherit());
                if let Some(surface) = request {
                    command.env("V1VID_SURFACE", surface.key());
                }

                match command.spawn() {
                    Ok(child) => {
                        tracing::info!("spawned {} pid {}", role.label(), child.id());
                        self.children.insert(role, child);
                    }
                    Err(error) => {
                        tracing::error!("spawn {}: {error}", role.label());
                        if let Some(surface) = request
                            && let Ok(mut state) = self.desired.lock()
                        {
                            state.ui_request = Some(surface);
                            state.ui_surface = None;
                            let _ = save_state(&self.state_path, &state);
                        }
                    }
                }
            } else if !want && let Some(mut child) = self.children.remove(&role) {
                let _ = child.kill();
                let _ = child.wait();
                tracing::info!("stopped {}", role.label());
                if role == Role::Ui
                    && let Ok(mut state) = self.desired.lock()
                {
                    state.ui_surface = None;
                    state.ui_request = None;
                    let _ = save_state(&self.state_path, &state);
                }
            }
        }
    }

    pub fn kill_all(&mut self) {
        for (_, mut child) in self.children.drain() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    pub fn run(&mut self) {
        loop {
            if self.shutdown.load(Ordering::Relaxed) {
                break;
            }
            self.tick();
            std::thread::sleep(Duration::from_millis(500));
        }
        self.kill_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_state_from_before_the_surface_fields_still_loads() {
        let state: DesiredState =
            serde_json::from_str(r#"{"ui":true,"lyrics":false,"ui_generation":3}"#).unwrap();

        assert!(state.ui);
        assert_eq!(state.ui_generation, 3);
        assert_eq!(state.ui_request, None);
        assert_eq!(state.ui_surface, None);
    }

    #[test]
    fn a_request_and_the_running_surface_round_trip() {
        let state = DesiredState {
            ui: true,
            ui_request: Some(UiSurface::Window),
            ui_surface: Some(UiSurface::Wallpaper),
            ui_mode: Some(UiSurface::Window),
            ..DesiredState::default()
        };

        let text = serde_json::to_string(&state).unwrap();
        let back: DesiredState = serde_json::from_str(&text).unwrap();

        assert_eq!(back.ui_request, Some(UiSurface::Window));
        assert_eq!(back.ui_surface, Some(UiSurface::Wallpaper));
        assert_eq!(back.ui_mode, Some(UiSurface::Window));
        assert_eq!(UiSurface::parse("wallpaper"), Some(UiSurface::Wallpaper));
        assert_eq!(UiSurface::parse("floating"), None);
        assert_eq!(UiSurface::Window.key(), "window");
    }

    #[test]
    fn the_main_window_toggle_opens_and_closes_the_window() {
        let mut state = DesiredState::default();

        toggle_main_window(&mut state);
        assert!(state.ui);
        assert_eq!(state.ui_request, Some(UiSurface::Window));
        assert_eq!(state.ui_generation, 1);

        // The child reports the surface; the next toggle closes it.
        state.ui_surface = Some(UiSurface::Window);
        toggle_main_window(&mut state);
        assert!(!state.ui);
        assert_eq!(state.ui_surface, None);
        assert_eq!(state.ui_request, None);

        // A wallpaper surface is not "the main window", so it opens one.
        state.ui = true;
        state.ui_surface = Some(UiSurface::Wallpaper);
        toggle_main_window(&mut state);
        assert!(state.ui);
        assert_eq!(state.ui_request, Some(UiSurface::Window));
        assert_eq!(state.ui_generation, 2);
    }
}
