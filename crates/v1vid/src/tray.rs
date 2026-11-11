use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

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
