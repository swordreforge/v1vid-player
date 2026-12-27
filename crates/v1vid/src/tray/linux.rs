use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use v1vid_core::config::Config;
use v1vid_core::model::LyricsLayer;
use v1vid_core::paths;
use v1vid_core::supervisor::{self, DesiredState, Role, UiSurface, save_state};

pub struct V1vidTray {
    pub desired: Arc<Mutex<DesiredState>>,
    pub state_path: PathBuf,
    pub shutdown: Arc<AtomicBool>,
}

impl ksni::Tray for V1vidTray {
    fn id(&self) -> String {
        "v1vid".into()
    }

    /// The installed theme entry, for hosts that prefer a name. The pixmap
    /// below is what keeps the tray visible when the theme has no `v1vid`.
    fn icon_name(&self) -> String {
        "v1vid".into()
    }

    /// ARGB32 pixels of the application icon, so the tray and the launcher
    /// cannot drift apart.
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        crate::tray::icons::pixmaps().to_vec()
    }

    fn title(&self) -> String {
        "v1vid".into()
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;

        let (main_window, lyrics, main_surface) = self
            .desired
            .lock()
            .map(|state| {
                (
                    state.ui_surface == Some(UiSurface::Window),
                    state.lyrics,
                    state
                        .ui_mode
                        .or(state.ui_request)
                        .unwrap_or(UiSurface::Window),
                )
            })
            .unwrap_or((false, false, UiSurface::Window));
        let layer = Config::load().lyrics_layer;

        vec![
            CheckmarkItem {
                label: "主界面".into(),
                checked: main_window,
                activate: Box::new(|tray, _| open_main_window(tray)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "主界面层级".into(),
                enabled: false,
                ..Default::default()
            }
            .into(),
            RadioGroup {
                selected: match main_surface {
                    UiSurface::Window => 0,
                    UiSurface::Wallpaper => 1,
                },
                select: Box::new(|tray: &mut Self, index: usize, _| {
                    let surface = if index == 1 {
                        UiSurface::Wallpaper
                    } else {
                        UiSurface::Window
                    };
                    set_main_surface(tray, surface);
                }),
                options: vec![
                    RadioItem {
                        label: "窗口".into(),
                        ..Default::default()
                    },
                    RadioItem {
                        label: "壁纸层".into(),
                        ..Default::default()
                    },
                ],
            }
            .into(),
            CheckmarkItem {
                label: "桌面歌词".into(),
                checked: lyrics,
                activate: Box::new(|tray: &mut Self, _| toggle(tray, Role::Lyrics)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "歌词层级".into(),
                enabled: false,
                ..Default::default()
            }
            .into(),
            RadioGroup {
                selected: match layer {
                    LyricsLayer::Overlay => 0,
                    LyricsLayer::Background => 1,
                },
                select: Box::new(|tray: &mut Self, index: usize, _| {
                    let layer = if index == 1 {
                        LyricsLayer::Background
                    } else {
                        LyricsLayer::Overlay
                    };
                    set_lyrics_layer(tray, layer);
                }),
                options: vec![
                    RadioItem {
                        label: "浮层（Overlay）".into(),
                        ..Default::default()
                    },
                    RadioItem {
                        label: "壁纸层（Background）".into(),
                        ..Default::default()
                    },
                ],
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "退出 v1vid".into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|tray: &mut Self, _| {
                    tray.shutdown
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

/// Opens the main window, or closes it when one is already on screen.
///
/// A wallpaper UI is running but is not a window, so it reads as unchecked.
/// Opening a window then has to restart the UI with an explicit surface: the
/// child would otherwise read `window_mode` from `ui.json` and open another
/// bottom layer, which is invisible behind every window.
fn open_main_window(tray: &mut V1vidTray) {
    if let Ok(mut state) = tray.desired.lock() {
        supervisor::toggle_main_window(&mut state);
        let _ = save_state(&tray.state_path, &state);
    }
}

/// Switches the main UI between a normal window and a wallpaper layer, starting
/// it if it was closed. The surface has to reach the child, so it goes through
/// the same one-shot request as the tray's "main window" entry.
fn set_main_surface(tray: &mut V1vidTray, surface: UiSurface) {
    if let Ok(mut state) = tray.desired.lock() {
        if state.ui_mode == Some(surface) && state.ui_surface == Some(surface) {
            return;
        }

        state.ui = true;
        state.ui_mode = Some(surface);
        state.ui_request = Some(surface);
        state.ui_generation = state.ui_generation.wrapping_add(1);
        let _ = save_state(&tray.state_path, &state);
    }
}

fn toggle(tray: &mut V1vidTray, role: Role) {
    if let Ok(mut state) = tray.desired.lock() {
        match role {
            Role::Ui => state.ui = !state.ui,
            Role::Lyrics => state.lyrics = !state.lyrics,
        }
        let _ = save_state(&tray.state_path, &state);
    }
}

fn set_lyrics_layer(tray: &mut V1vidTray, layer: LyricsLayer) {
    let mut config = Config::load();

    if config.lyrics_layer == layer {
        return;
    }

    config.lyrics_layer = layer;
    if let Err(error) = config.save() {
        tracing::warn!("save lyrics layer: {error}");
        return;
    }

    if let Ok(mut state) = tray.desired.lock() {
        state.lyrics_generation = state.lyrics_generation.wrapping_add(1);
        let _ = save_state(&tray.state_path, &state);
    }

    tracing::info!("lyrics layer set to {layer:?}");
}

pub fn spawn(
    desired: Arc<Mutex<DesiredState>>,
    shutdown: Arc<AtomicBool>,
) -> Option<ksni::blocking::Handle<V1vidTray>> {
    use ksni::blocking::TrayMethods;

    let tray = V1vidTray {
        desired,
        state_path: paths::state_path(),
        shutdown,
    };

    match tray.spawn() {
        Ok(handle) => {
            tracing::info!("tray registered");
            Some(handle)
        }
        Err(error) => {
            tracing::warn!("tray unavailable: {error}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn tray(name: &str) -> (V1vidTray, PathBuf, PathBuf) {
        let directory =
            std::env::temp_dir().join(format!("v1vid-tray-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let state_path = directory.join("state.json");
        (
            V1vidTray {
                desired: Arc::new(Mutex::new(DesiredState {
                    ui: false,
                    ..DesiredState::default()
                })),
                state_path: state_path.clone(),
                shutdown: Arc::new(AtomicBool::new(false)),
            },
            directory,
            state_path,
        )
    }

    #[test]
    fn opening_from_wallpaper_requests_a_window() {
        let (mut tray, directory, state_path) = tray("wallpaper");
        {
            let mut state = tray.desired.lock().unwrap();
            state.ui = true;
            state.ui_surface = Some(UiSurface::Wallpaper);
        }

        open_main_window(&mut tray);

        let state = tray.desired.lock().unwrap();
        assert!(state.ui);
        assert_eq!(state.ui_request, Some(UiSurface::Window));
        assert_eq!(state.ui_generation, 1);
        // The running surface stays wallpaper until the restart lands.
        assert_eq!(state.ui_surface, Some(UiSurface::Wallpaper));
        drop(state);

        let saved = v1vid_core::supervisor::load_state(&state_path);
        assert_eq!(saved.ui_request, Some(UiSurface::Window));
        assert_eq!(saved.ui_generation, 1);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn opening_when_a_window_runs_closes_it() {
        let (mut tray, directory, _) = tray("window");
        {
            let mut state = tray.desired.lock().unwrap();
            state.ui = true;
            state.ui_surface = Some(UiSurface::Window);
        }

        open_main_window(&mut tray);

        let state = tray.desired.lock().unwrap();
        assert!(!state.ui);
        assert_eq!(state.ui_surface, None);
        assert_eq!(state.ui_request, None);
        drop(state);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn the_layer_choice_requests_that_surface() {
        let (mut tray, directory, state_path) = tray("layer");

        set_main_surface(&mut tray, UiSurface::Wallpaper);

        let state = tray.desired.lock().unwrap();
        assert!(state.ui);
        assert_eq!(state.ui_mode, Some(UiSurface::Wallpaper));
        assert_eq!(state.ui_request, Some(UiSurface::Wallpaper));
        assert_eq!(state.ui_generation, 1);
        drop(state);

        let saved = v1vid_core::supervisor::load_state(&state_path);
        assert_eq!(saved.ui_mode, Some(UiSurface::Wallpaper));
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn choosing_the_running_surface_does_not_restart() {
        let (mut tray, directory, _) = tray("layer-same");
        {
            let mut state = tray.desired.lock().unwrap();
            state.ui = true;
            state.ui_mode = Some(UiSurface::Wallpaper);
            state.ui_surface = Some(UiSurface::Wallpaper);
            state.ui_generation = 4;
        }

        set_main_surface(&mut tray, UiSurface::Wallpaper);

        let state = tray.desired.lock().unwrap();
        assert_eq!(state.ui_generation, 4);
        assert_eq!(state.ui_request, None);
        drop(state);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn opening_when_stopped_starts_a_window() {
        let (mut tray, directory, _) = tray("stopped");

        open_main_window(&mut tray);

        let state = tray.desired.lock().unwrap();
        assert!(state.ui);
        assert_eq!(state.ui_request, Some(UiSurface::Window));
        drop(state);
        std::fs::remove_dir_all(&directory).unwrap();
    }
}
