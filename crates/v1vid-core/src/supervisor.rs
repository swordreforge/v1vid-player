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

pub struct Supervisor {
    exe: PathBuf,
    state_path: PathBuf,
    desired: Arc<Mutex<DesiredState>>,
    children: HashMap<Role, Child>,
    shutdown: Arc<AtomicBool>,
    lyrics_generation: u64,
    ui_generation: u64,
}

impl Supervisor {
    pub fn new(desired: Arc<Mutex<DesiredState>>, shutdown: Arc<AtomicBool>) -> Result<Self> {
        Ok(Self {
            exe: std::env::current_exe()?,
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
                        Role::Ui => state.ui = false,
                        Role::Lyrics => state.lyrics = false,
                    }
                    let _ = save_state(&self.state_path, &state);
                }
                continue;
            }

            if want && !self.children.contains_key(&role) {
                match Command::new(&self.exe)
                    .arg(role.arg())
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::inherit())
                    .spawn()
                {
                    Ok(child) => {
                        tracing::info!("spawned {} pid {}", role.label(), child.id());
                        self.children.insert(role, child);
                    }
                    Err(error) => {
                        tracing::error!("spawn {}: {error}", role.label());
                    }
                }
            } else if !want && let Some(mut child) = self.children.remove(&role) {
                let _ = child.kill();
                let _ = child.wait();
                tracing::info!("stopped {}", role.label());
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
