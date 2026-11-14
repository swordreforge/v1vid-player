mod tray;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use signal_hook::consts::{SIGINT, SIGTERM};
use tracing_subscriber::EnvFilter;

use v1vid_core::engine::Engine;
use v1vid_core::model::{CrossfeedMode, DsdMode, LoopMode, ReplayGainMode};
use v1vid_core::supervisor::{self, Supervisor};
use v1vid_core::{api, ipc, paths};

fn main() -> anyhow::Result<()> {
    init_tracing();
    paths::ensure_dirs().map_err(|error| anyhow::anyhow!(error.to_string()))?;

    let role = std::env::args().nth(1).unwrap_or_else(|| "daemon".into());

    match role.as_str() {
        "daemon" | "all" => daemon(),
        "ui" => v1vid_ui::run_ui().map_err(|error| anyhow::anyhow!("ui: {error}")),
        "lyrics" => v1vid_ui::run_lyrics().map_err(|error| anyhow::anyhow!("lyrics: {error}")),
        "ctl" => ctl(),
        other => {
            eprintln!("usage: v1vid [daemon|ui|lyrics|ctl|all] (got {other})");
            std::process::exit(2);
        }
    }
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
}

fn daemon() -> anyhow::Result<()> {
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

                        supervisor::save_state(&paths::state_path(), &state)?;
                        return Ok(json!({
                            "ui": state.ui,
                            "lyrics": state.lyrics,
                            "lyrics_generation": state.lyrics_generation,
                        }));
                    }

                    engine.dispatch(method, params)
                };

                if let Err(error) = ipc::serve(handler) {
                    tracing::error!("ipc server: {error}");
                }
            })?;
    }

    let tray_handle = tray::spawn(desired.clone(), shutdown.clone());

    let scan_engine = engine.clone();
    std::thread::Builder::new()
        .name("v1vid-initial-scan".into())
        .spawn(
            move || match scan_engine.dispatch("library.scan", json!({})) {
                Ok(report) => tracing::info!("initial scan: {report}"),
                Err(error) => tracing::warn!("initial scan: {error}"),
            },
        )?;

    let mut supervisor = Supervisor::new(desired, shutdown.clone())?;
    supervisor.run();

    drop(tray_handle);
    let _ = shutdown.swap(true, Ordering::Relaxed);
    Ok(())
}

macro_rules! show {
    ($value:expr) => {
        println!("{}", serde_json::to_string_pretty(&$value)?);
    };
}

fn ctl_err(error: v1vid_core::Error) -> anyhow::Error {
    anyhow::anyhow!(error.to_string())
}

fn ctl() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(2).collect();
    let command = args.first().map(String::as_str).unwrap_or("");
    let second = args.get(1).map(String::as_str);

    if command == "queue" {
        let index = args
            .get(1)
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(0);
        let paths: Vec<String> = args[2..].to_vec();

        if paths.is_empty() {
            eprintln!("usage: v1vid ctl queue <index> <path> [path...]");
            std::process::exit(2);
        }

        api::player_play_queue(&paths, index).map_err(ctl_err)?;
        show!(json!({ "ok": true, "index": index }));
        return Ok(());
    }

    if command == "dac" && second == Some("balance") {
        let left = args
            .get(2)
            .and_then(|value| value.parse::<u8>().ok())
            .ok_or_else(|| anyhow::anyhow!("usage: v1vid ctl dac balance <left> <right>"))?;
        let right = args
            .get(3)
            .and_then(|value| value.parse::<u8>().ok())
            .ok_or_else(|| anyhow::anyhow!("usage: v1vid ctl dac balance <left> <right>"))?;
        let status = api::dac_balance(left, right).map_err(ctl_err)?;
        show!(status);
        return Ok(());
    }

    if command == "dac" && second == Some("set") {
        let field = args
            .get(2)
            .ok_or_else(|| anyhow::anyhow!("usage: v1vid ctl dac set <field> <value>"))?;
        let value = args
            .get(3)
            .and_then(|value| value.parse::<u8>().ok())
            .ok_or_else(|| anyhow::anyhow!("usage: v1vid ctl dac set <field> <value>"))?;
        let status = api::dac_set(field, value).map_err(ctl_err)?;
        show!(status);
        return Ok(());
    }

    if command == "lyric" {
        let state = api::player_state().map_err(ctl_err)?;
        let path = state
            .track
            .as_ref()
            .map(|track| track.path.clone())
            .ok_or_else(|| anyhow::anyhow!("no track is loaded"))?;
        let lyrics = api::lyrics_get(&path).map_err(ctl_err)?;
        show!(lyrics);
        return Ok(());
    }

    if command == "eq" {
        match second {
            Some("on") => {
                api::player_eq(true).map_err(ctl_err)?;
                show!(json!({ "ok": true, "enabled": true }));
            }
            Some("off") => {
                api::player_eq(false).map_err(ctl_err)?;
                show!(json!({ "ok": true, "enabled": false }));
            }
            Some("import") => {
                let path = args
                    .get(2)
                    .ok_or_else(|| anyhow::anyhow!("usage: v1vid ctl eq import <file>"))?;
                api::player_eq_import(path).map_err(ctl_err)?;
                show!(json!({ "ok": true, "enabled": true }));
            }
            _ => {
                let state = api::player_state().map_err(ctl_err)?;
                show!(state);
            }
        }
        return Ok(());
    }

    if command == "lyrics" && matches!(second, Some("overlay") | Some("background")) {
        let layer = second.unwrap_or("overlay");
        api::lyrics_layer(layer).map_err(ctl_err)?;
        api::frontend_set(None, None, true).map_err(ctl_err)?;
        show!(json!({ "ok": true, "layer": layer }));
        return Ok(());
    }

    if command == "crossfeed" {
        let mode = match second.unwrap_or("off") {
            "weak" => CrossfeedMode::Weak,
            "strong" => CrossfeedMode::Strong,
            _ => CrossfeedMode::Off,
        };
        api::player_crossfeed(mode).map_err(ctl_err)?;
        show!(json!({ "ok": true, "mode": mode }));
        return Ok(());
    }

    if command == "replaygain" || command == "rg" {
        if second == Some("target") {
            let lufs = args
                .get(2)
                .and_then(|value| value.parse::<f32>().ok())
                .ok_or_else(|| anyhow::anyhow!("usage: v1vid ctl replaygain target <lufs>"))?;
            api::player_replaygain_target(lufs).map_err(ctl_err)?;
            show!(json!({ "ok": true, "lufs": lufs }));
            return Ok(());
        }

        let mode = match second.unwrap_or("off") {
            "track" => ReplayGainMode::Track,
            "album" => ReplayGainMode::Album,
            _ => ReplayGainMode::Off,
        };
        api::player_replaygain(mode).map_err(ctl_err)?;
        show!(json!({ "ok": true, "mode": mode }));
        return Ok(());
    }

    if command == "analyze" || command == "loudness" {
        if second == Some("status") {
            let status = api::library_analyze_status().map_err(ctl_err)?;
            show!(status);
            return Ok(());
        }

        let force = second == Some("force");
        api::library_analyze(force).map_err(ctl_err)?;
        let mut last_done = 0usize;

        loop {
            let status = api::library_analyze_status().map_err(ctl_err)?;

            if status.done != last_done {
                eprintln!("analyze {}/{}", status.done, status.total);
                last_done = status.done;
            }

            if !status.running {
                show!(status);
                break;
            }

            std::thread::sleep(Duration::from_millis(250));
        }

        return Ok(());
    }

    if command == "quit" {
        api::app_quit().map_err(ctl_err)?;
        show!(json!({ "ok": true }));
        return Ok(());
    }

    match (command, second) {
        ("status", _) => {
            let state = api::player_state().map_err(ctl_err)?;
            show!(state);
        }
        ("dac", _) => {
            let status = api::dac_status().map_err(ctl_err)?;
            show!(status);
        }
        ("list", _) => {
            let tracks = api::library_list().map_err(ctl_err)?;
            show!(tracks);
        }
        ("scan", _) => {
            let report = api::library_scan().map_err(ctl_err)?;
            show!(report);
        }
        ("roots", _) => {
            let roots = api::library_roots().map_err(ctl_err)?;
            show!(roots);
        }
        ("pause", _) => {
            api::player_pause().map_err(ctl_err)?;
            show!(json!({ "ok": true }));
        }
        ("resume", _) => {
            api::player_resume().map_err(ctl_err)?;
            show!(json!({ "ok": true }));
        }
        ("stop", _) => {
            api::player_stop().map_err(ctl_err)?;
            show!(json!({ "ok": true }));
        }
        ("next", _) => {
            api::player_next().map_err(ctl_err)?;
            show!(json!({ "ok": true }));
        }
        ("prev", _) => {
            api::player_previous().map_err(ctl_err)?;
            show!(json!({ "ok": true }));
        }
        ("seek", Some(position_ms)) => {
            let position_ms = position_ms.parse::<u64>().unwrap_or(0);
            api::player_seek(position_ms).map_err(ctl_err)?;
            show!(json!({ "ok": true, "position_ms": position_ms }));
        }
        ("loop", Some(mode)) => {
            let mode = match mode {
                "all" => LoopMode::All,
                "one" => LoopMode::One,
                _ => LoopMode::Off,
            };
            api::player_loop(mode).map_err(ctl_err)?;
            show!(json!({ "ok": true, "mode": mode }));
        }
        ("crossfade", Some(crossfade_ms)) => {
            let crossfade_ms = crossfade_ms.parse::<u64>().unwrap_or(0);
            api::player_crossfade(crossfade_ms).map_err(ctl_err)?;
            show!(json!({ "ok": true, "crossfade_ms": crossfade_ms }));
        }
        ("dsd", Some(mode)) => {
            let mode = match mode {
                "pcm" => DsdMode::Pcm,
                "native" => DsdMode::Native,
                _ => DsdMode::Auto,
            };
            api::player_dsd(mode).map_err(ctl_err)?;
            show!(json!({ "ok": true, "mode": mode }));
        }
        ("ui", Some(action)) => {
            let enabled = action == "on";
            api::frontend_set(Some(enabled), None, false).map_err(ctl_err)?;
            show!(json!({ "ok": true, "ui": enabled }));
        }
        ("lyrics", Some(action @ ("on" | "off"))) => {
            let enabled = action == "on";
            api::frontend_set(None, Some(enabled), false).map_err(ctl_err)?;
            show!(json!({ "ok": true, "lyrics": enabled }));
        }
        ("play", Some(path)) => {
            api::player_play(path).map_err(ctl_err)?;
            show!(json!({ "ok": true, "path": path }));
        }
        ("volume", Some(value)) => {
            let volume = value.parse::<f32>().unwrap_or(0.7);
            api::player_volume(volume).map_err(ctl_err)?;
            show!(json!({ "ok": true, "volume": volume }));
        }
        ("hwvolume", Some(value)) => {
            let volume = value.parse::<f32>().unwrap_or(0.0);
            api::player_hardware_volume(volume).map_err(ctl_err)?;
            show!(json!({ "ok": true, "volume": volume }));
        }
        _ => {
            eprintln!(
                "usage: v1vid ctl status|dac [set <field> <value>|balance <left> <right>]|list|scan|analyze [force|status]|roots|lyric|quit|queue <index> <path>...|ui on|off|lyrics on|off|overlay|background|play <path>|pause|resume|stop|next|prev|seek <ms>|loop off|all|one|crossfade <ms>|crossfeed off|weak|strong|dsd auto|pcm|native|eq on|off|import <file>|replaygain off|track|album|target <lufs>|volume <0..1>|hwvolume <0..1>"
            );
            std::process::exit(2);
        }
    }

    Ok(())
}
