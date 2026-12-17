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
    use std::io::Write;

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Process-unique sibling path: another `v1vid open` can race the daemon
    // during startup, and a fixed temp name would let the two writes clobber
    // each other before the rename.
    let tmp = path.with_extension(format!("json.tmp-{}", std::process::id()));
    // Stream the state directly into the temp file instead of materialising a
    // full pretty-printed Vec<u8> first.
    let result = (|| -> Result<()> {
        let file = std::fs::File::create(&tmp)?;
        let mut writer = std::io::BufWriter::new(file);
        serde_json::to_writer_pretty(&mut writer, state)?;
        writer.flush()?;
        drop(writer);
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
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

        Ok(Self::with_paths(
            exe,
            ui_exe,
            paths::state_path(),
            desired,
            shutdown,
        ))
    }

    /// Everything `new` derives from the running process is passed in instead.
    /// The integration tests use it to point the supervisor at a shell script
    /// that stands in for the `ui`/`lyrics` child.
    fn with_paths(
        exe: PathBuf,
        ui_exe: Option<PathBuf>,
        state_path: PathBuf,
        desired: Arc<Mutex<DesiredState>>,
        shutdown: Arc<AtomicBool>,
    ) -> Self {
        Self {
            exe,
            ui_exe,
            state_path,
            desired,
            children: HashMap::new(),
            shutdown,
            lyrics_generation: 0,
            ui_generation: 0,
        }
    }

    pub fn tick(&mut self) {
        if self.shutdown.load(Ordering::Relaxed) {
            self.kill_all();
            return;
        }

        let desired = self.desired_snapshot();
        self.restart_if_regenerated(Role::Lyrics, desired.lyrics_generation, "for a new surface");
        self.restart_if_regenerated(Role::Ui, desired.ui_generation, "for a new font");

        for (role, want) in [(Role::Ui, desired.ui), (Role::Lyrics, desired.lyrics)] {
            // A child that just exited clears its wish and is not restarted
            // until the next tick, so the wish change is visible to the caller.
            if self.reap(role) {
                continue;
            }

            if want {
                self.ensure_running(role);
            } else {
                self.stop(role);
            }
        }
    }

    fn desired_snapshot(&self) -> DesiredState {
        self.desired
            .lock()
            .map(|state| state.clone())
            .unwrap_or_default()
    }

    /// Kills the child when the caller asked for a new generation, which is how
    /// a font or layer-shell change reaches the process: iced only takes those
    /// at window creation.
    fn restart_if_regenerated(&mut self, role: Role, generation: u64, reason: &str) {
        let current = match role {
            Role::Lyrics => &mut self.lyrics_generation,
            Role::Ui => &mut self.ui_generation,
        };
        if *current == generation {
            return;
        }
        *current = generation;

        if let Some(mut child) = self.children.remove(&role) {
            let _ = child.kill();
            let _ = child.wait();
            tracing::info!("restarting {} {reason}", role.label());
        }
    }

    /// Collects a child that exited on its own. Returns whether it did, so the
    /// caller can skip the wish handling for this tick.
    fn reap(&mut self, role: Role) -> bool {
        let mut exit_message = String::new();

        let exited = match self.children.get_mut(&role) {
            Some(child) => match child.try_wait() {
                Ok(Some(status)) => {
                    exit_message = status.to_string();
                    true
                }
                Ok(None) => false,
                Err(error) => {
                    tracing::warn!("wait {}: {error}", role.label());
                    exit_message = error.to_string();
                    true
                }
            },
            None => false,
        };
        if !exited {
            return false;
        }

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

        true
    }

    fn ensure_running(&mut self, role: Role) {
        if self.children.contains_key(&role) {
            return;
        }

        let surface = if role == Role::Ui {
            self.take_surface_request()
        } else {
            None
        };
        self.spawn_child(role, surface);
    }

    /// Takes the one-shot surface request for the next UI start, records what
    /// the child is being started as, and clears the request.
    fn take_surface_request(&mut self) -> Option<UiSurface> {
        self.desired.lock().ok().and_then(|mut state| {
            let surface = state.ui_request.take().or(state.ui_mode);
            if let Some(surface) = surface {
                state.ui_surface = Some(surface);
                let _ = save_state(&self.state_path, &state);
            }
            surface
        })
    }

    fn spawn_child(&mut self, role: Role, surface: Option<UiSurface>) {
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
        if let Some(surface) = surface {
            command.env("V1VID_SURFACE", surface.key());
        }

        match command.spawn() {
            Ok(child) => {
                tracing::info!("spawned {} pid {}", role.label(), child.id());
                self.children.insert(role, child);
            }
            Err(error) => {
                tracing::error!("spawn {}: {error}", role.label());
                // Put the request back so the next tick retries the same
                // surface instead of silently opening the saved one.
                if let Some(surface) = surface
                    && let Ok(mut state) = self.desired.lock()
                {
                    state.ui_request = Some(surface);
                    state.ui_surface = None;
                    let _ = save_state(&self.state_path, &state);
                }
            }
        }
    }

    fn stop(&mut self, role: Role) {
        let Some(mut child) = self.children.remove(&role) else {
            return;
        };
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

/// Drives `tick` against a shell script standing in for the `ui`/`lyrics`
/// child, so the spawn/reap/stop paths run against a real `Child`.
///
/// Unix-only: the stand-in needs a shebang and `chmod`, and the Windows CI job
/// only type-checks this crate rather than running its tests.
#[cfg(all(test, unix))]
mod child_process_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Instant;

    struct Harness {
        supervisor: Supervisor,
        desired: Arc<Mutex<DesiredState>>,
        shutdown: Arc<AtomicBool>,
        dir: PathBuf,
    }

    impl Harness {
        /// Writes `body` as the fake child's `main` and points the supervisor at
        /// it. The script receives the role as `$1` and ignores it.
        fn start(name: &str, body: &str, desired: DesiredState) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("v1vid-supervisor-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();

            let exe = dir.join("child.sh");
            std::fs::write(&exe, format!("#!/bin/sh\n{body}\n")).unwrap();
            let mut permissions = std::fs::metadata(&exe).unwrap().permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&exe, permissions).unwrap();

            Self::with_exe(dir, exe, desired)
        }

        fn with_exe(dir: PathBuf, exe: PathBuf, desired: DesiredState) -> Self {
            std::fs::create_dir_all(&dir).unwrap();
            let desired = Arc::new(Mutex::new(desired));
            let shutdown = Arc::new(AtomicBool::new(false));
            let supervisor = Supervisor::with_paths(
                exe,
                None,
                dir.join("state.json"),
                desired.clone(),
                shutdown.clone(),
            );

            Self {
                supervisor,
                desired,
                shutdown,
                dir,
            }
        }

        fn state_path(&self) -> PathBuf {
            self.dir.join("state.json")
        }

        fn state(&self) -> DesiredState {
            load_state(&self.state_path())
        }

        fn edit(&self, edit: impl FnOnce(&mut DesiredState)) {
            edit(&mut self.desired.lock().unwrap());
        }

        fn running(&self, role: Role) -> Option<u32> {
            self.supervisor.children.get(&role).map(Child::id)
        }

        fn tick(&mut self) {
            self.supervisor.tick();
        }

        /// Ticks until `done`. A `spawn` can fail transiently when the test
        /// binary runs hundreds of cases in parallel (fork returns EAGAIN), and
        /// the supervisor is built to retry on the next tick, so the tests
        /// retry too instead of asserting on one attempt.
        fn settle(&mut self, done: impl Fn(&Self) -> bool) {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !done(self) {
                assert!(Instant::now() < deadline, "condition was never reached");
                self.tick();
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            self.supervisor.kill_all();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn a_child_that_exits_on_its_own_clears_the_wish() {
        let mut harness = Harness::start(
            "exit",
            "exit 0",
            DesiredState {
                ui: true,
                ..DesiredState::default()
            },
        );
        harness.settle(|harness| !harness.state().ui);

        assert!(harness.running(Role::Ui).is_none());
        let state = harness.state();
        assert!(!state.ui, "an exited child must not be wanted any more");
        assert_eq!(state.ui_surface, None);
    }

    #[test]
    fn stopping_kills_the_child_and_clears_the_surface() {
        let mut harness = Harness::start(
            "stop",
            "exec sleep 5",
            DesiredState {
                ui: true,
                ui_mode: Some(UiSurface::Wallpaper),
                ..DesiredState::default()
            },
        );

        harness.settle(|harness| harness.running(Role::Ui).is_some());
        // With no explicit request the saved mode is what the child was
        // started as, and the tray reads that back.
        assert_eq!(harness.state().ui_surface, Some(UiSurface::Wallpaper));

        harness.edit(|state| state.ui = false);
        harness.tick();

        assert!(harness.running(Role::Ui).is_none());
        let state = harness.state();
        assert_eq!(state.ui_surface, None);
        assert_eq!(state.ui_request, None);
    }

    #[test]
    fn the_surface_request_reaches_the_child_and_is_consumed() {
        let surface_log = std::env::temp_dir()
            .join(format!("v1vid-supervisor-surface-{}", std::process::id()))
            .join("surface.txt");
        let body = format!(
            "printf '%s' \"$V1VID_SURFACE\" > '{}'\nexec sleep 5",
            surface_log.display()
        );
        let mut harness = Harness::start(
            "surface",
            &body,
            DesiredState {
                ui: true,
                ui_request: Some(UiSurface::Window),
                ui_mode: Some(UiSurface::Wallpaper),
                ..DesiredState::default()
            },
        );

        harness.settle(|_| surface_log.is_file());

        assert_eq!(
            std::fs::read_to_string(&surface_log).unwrap(),
            "window",
            "the one-shot request wins over the saved mode"
        );
        let state = harness.state();
        assert_eq!(state.ui_request, None, "the request is one-shot");
        assert_eq!(state.ui_surface, Some(UiSurface::Window));
    }

    #[test]
    fn a_failed_spawn_hands_the_request_back() {
        let dir =
            std::env::temp_dir().join(format!("v1vid-supervisor-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut harness = Harness::with_exe(
            dir.clone(),
            dir.join("does-not-exist.sh"),
            DesiredState {
                ui: true,
                ui_request: Some(UiSurface::Window),
                ..DesiredState::default()
            },
        );

        harness.tick();

        assert!(harness.running(Role::Ui).is_none());
        let state = harness.state();
        assert_eq!(state.ui_request, Some(UiSurface::Window));
        assert_eq!(state.ui_surface, None, "nothing is on screen");
        assert!(state.ui, "the wish survives so the next tick retries");
    }

    #[test]
    fn a_new_ui_generation_restarts_the_child() {
        let mut harness = Harness::start(
            "gen-ui",
            "exec sleep 5",
            DesiredState {
                ui: true,
                ..DesiredState::default()
            },
        );

        harness.settle(|harness| harness.running(Role::Ui).is_some());
        let first = harness.running(Role::Ui).unwrap();

        harness.edit(|state| state.ui_generation += 1);
        harness.settle(|harness| harness.running(Role::Ui) != Some(first));

        assert!(
            harness.running(Role::Ui).is_some(),
            "a new generation must start a new child"
        );
    }

    #[test]
    fn a_new_lyrics_generation_restarts_only_the_lyrics_child() {
        let mut harness = Harness::start(
            "gen-lyrics",
            "exec sleep 5",
            DesiredState {
                ui: true,
                lyrics: true,
                ..DesiredState::default()
            },
        );

        harness.settle(|harness| {
            harness.running(Role::Ui).is_some() && harness.running(Role::Lyrics).is_some()
        });
        let ui = harness.running(Role::Ui).unwrap();
        let lyrics = harness.running(Role::Lyrics).unwrap();

        harness.edit(|state| state.lyrics_generation += 1);
        harness.settle(|harness| harness.running(Role::Lyrics) != Some(lyrics));

        assert_eq!(harness.running(Role::Ui), Some(ui), "ui is untouched");
    }

    #[test]
    fn shutdown_kills_every_child() {
        let mut harness = Harness::start(
            "shutdown",
            "exec sleep 5",
            DesiredState {
                ui: true,
                lyrics: true,
                ..DesiredState::default()
            },
        );

        harness.settle(|harness| {
            harness.running(Role::Ui).is_some() && harness.running(Role::Lyrics).is_some()
        });

        harness.shutdown.store(true, Ordering::Relaxed);
        harness.tick();

        assert!(harness.running(Role::Ui).is_none());
        assert!(harness.running(Role::Lyrics).is_none());
    }
}
