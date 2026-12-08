//! Daemon role: engine, IPC server, tray and supervisor.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::json;
use signal_hook::consts::{SIGINT, SIGTERM};

use v1vid_core::engine::Engine;
use v1vid_core::supervisor::{self, Supervisor};
use v1vid_core::{ipc, paths};

#[cfg(any(target_os = "linux", windows))]
use crate::tray;

pub fn run() -> anyhow::Result<()> {
    // The pipe namespace has no bind-exclusive step: a second daemon would just
    // serve another pipe instance and answer the same requests. The mutex is
    // the actual single-instance guard on Windows.
    #[cfg(windows)]
    let _instance = match v1vid_core::platform::windows::identity::claim_daemon()? {
        Some(guard) => guard,
        None => anyhow::bail!("another v1vid daemon is already running"),
    };

    let engine = Arc::new(Engine::new().map_err(|error| anyhow::anyhow!(error.to_string()))?);
    let desired = Arc::new(Mutex::new(supervisor::load_state(&paths::state_path())));
    let shutdown = Arc::new(AtomicBool::new(false));

    let _ = signal_hook::flag::register(SIGINT, shutdown.clone());
    let _ = signal_hook::flag::register(SIGTERM, shutdown.clone());

    {
        let engine = engine.clone();
        let desired = desired.clone();
        let shutdown = shutdown.clone();

        std::thread::Builder::new()
            .name("v1vid-ipc".into())
            .spawn(move || {
                let handler = move |method: &str,
                                    params: serde_json::Value|
                      -> v1vid_core::Result<serde_json::Value> {
                    if method == "app.quit" {
                        shutdown.store(true, Ordering::Relaxed);
                        return Ok(json!({ "ok": true }));
                    }

                    if method == "frontend.set" {
                        let mut state = desired
                            .lock()
                            .map_err(|_| v1vid_core::Error::Other("state lock poisoned".into()))?;

                        if let Some(ui) = params.get("ui").and_then(|value| value.as_bool()) {
                            state.ui = ui;
                            if !ui {
                                state.ui_request = None;
                            }
                        }
                        if let Some(lyrics) = params.get("lyrics").and_then(|value| value.as_bool())
                        {
                            state.lyrics = lyrics;
                        }
                        if params
                            .get("restart_lyrics")
                            .and_then(|value| value.as_bool())
                            .unwrap_or(false)
                        {
                            state.lyrics_generation = state.lyrics_generation.wrapping_add(1);
                        }
                        if params
                            .get("restart_ui")
                            .and_then(|value| value.as_bool())
                            .unwrap_or(false)
                        {
                            state.ui_generation = state.ui_generation.wrapping_add(1);
                        }
                        if let Some(request) = params
                            .get("ui_request")
                            .and_then(|value| value.as_str())
                            .and_then(supervisor::UiSurface::parse)
                        {
                            state.ui_request = Some(request);
                            state.ui_mode = Some(request);
                        }
                        if let Some(surface) = params
                            .get("ui_surface")
                            .and_then(|value| value.as_str())
                            .and_then(supervisor::UiSurface::parse)
                        {
                            state.ui_surface = Some(surface);
                            state.ui_mode = Some(surface);
                        }

                        supervisor::save_state(&paths::state_path(), &state)?;
                        return Ok(json!({
                            "ui": state.ui,
                            "lyrics": state.lyrics,
                            "lyrics_generation": state.lyrics_generation,
                            "ui_generation": state.ui_generation,
                            "ui_request": state.ui_request.map(supervisor::UiSurface::key),
                            "ui_surface": state.ui_surface.map(supervisor::UiSurface::key),
                            "ui_mode": state.ui_mode.map(supervisor::UiSurface::key),
                        }));
                    }

                    engine.dispatch(method, params)
                };

                if let Err(error) = ipc::serve(handler) {
                    tracing::error!("ipc server: {error}");
                }
            })?;
    }

    #[cfg(target_os = "linux")]
    let tray_handle = tray::spawn(desired.clone(), shutdown.clone());
    #[cfg(windows)]
    let tray_handle = tray::spawn(desired.clone(), shutdown.clone(), engine.clone());

    let scan_engine = engine.clone();
    std::thread::Builder::new()
        .name("v1vid-initial-scan".into())
        .spawn(
            move || match scan_engine.dispatch("library.scan", json!({})) {
                Ok(_) => tracing::info!("initial scan started"),
                Err(error) => tracing::warn!("initial scan: {error}"),
            },
        )?;

    let mut supervisor = Supervisor::new(desired, shutdown.clone())?;
    supervisor.run();

    #[cfg(any(target_os = "linux", windows))]
    drop(tray_handle);
    let _ = shutdown.swap(true, Ordering::Relaxed);
    Ok(())
}
