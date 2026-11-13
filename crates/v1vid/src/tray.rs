use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use v1vid_core::config::Config;
use v1vid_core::model::LyricsLayer;
use v1vid_core::paths;
use v1vid_core::supervisor::{DesiredState, Role, save_state};

pub struct V1vidTray {
    pub desired: Arc<Mutex<DesiredState>>,
    pub state_path: PathBuf,
    pub shutdown: Arc<AtomicBool>,
}

impl ksni::Tray for V1vidTray {
    fn id(&self) -> String {
        "v1vid".into()
    }

    fn icon_name(&self) -> String {
        "media-playback-start".into()
    }

    fn title(&self) -> String {
        "v1vid".into()
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;

        let (ui, lyrics) = self
            .desired
            .lock()
            .map(|state| (state.ui, state.lyrics))
            .unwrap_or((false, false));
        let layer = Config::load().lyrics_layer;

        vec![
            CheckmarkItem {
                label: "主界面".into(),
                checked: ui,
                activate: Box::new(|tray: &mut Self| toggle(tray, Role::Ui)),
                ..Default::default()
            }
            .into(),
            CheckmarkItem {
                label: "桌面歌词".into(),
                checked: lyrics,
                activate: Box::new(|tray: &mut Self| toggle(tray, Role::Lyrics)),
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
                select: Box::new(|tray: &mut Self, index: usize| {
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
                activate: Box::new(|tray: &mut Self| {
                    tray.shutdown
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                }),
                ..Default::default()
            }
            .into(),
        ]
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
