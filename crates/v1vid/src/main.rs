mod tray;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use signal_hook::consts::{SIGINT, SIGTERM};
use tracing_subscriber::EnvFilter;

use v1vid_core::engine::Engine;
use v1vid_core::supervisor::{self, Supervisor};
use v1vid_core::{ipc, paths};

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

fn ctl() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(2).collect();
    let command = args.first().map(String::as_str).unwrap_or("");
    let second = args.get(1).map(String::as_str);

    if command == "queue" {
        let index = args
            .get(1)
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(0);
        let paths = &args[2..];

        if paths.is_empty() {
            eprintln!("usage: v1vid ctl queue <index> <path> [path...]");
            std::process::exit(2);
        }

        let result = ipc::request(
            "player.play_queue",
            json!({ "paths": paths, "index": index }),
        )
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        println!("{}", serde_json::to_string_pretty(&result)?);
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
        let result = ipc::request("dac.balance", json!({ "left": left, "right": right }))
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        println!("{}", serde_json::to_string_pretty(&result)?);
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
        let result = ipc::request("dac.set", json!({ "field": field, "value": value }))
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }

    if command == "lyric" {
        let state = ipc::request("player.state", json!({}))
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        let path = state
            .pointer("/track/path")
            .and_then(|value| value.as_str())
            .ok_or_else(|| anyhow::anyhow!("no track is loaded"))?;
        let result = ipc::request("lyrics.get", json!({ "path": path }))
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }

    if command == "eq" {
        let result = match second {
            Some("on") => ipc::request("player.eq", json!({ "enabled": true })),
            Some("off") => ipc::request("player.eq", json!({ "enabled": false })),
            Some("import") => {
                let path = args
                    .get(2)
                    .ok_or_else(|| anyhow::anyhow!("usage: v1vid ctl eq import <file>"))?;
                ipc::request("player.eq.import", json!({ "path": path }))
            }
            _ => ipc::request("player.state", json!({})),
        }
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }

    if command == "lyrics" && matches!(second, Some("overlay") | Some("background")) {
        let layer = second.unwrap_or("overlay");
        let result = ipc::request("lyrics.layer", json!({ "layer": layer }))
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        println!("{}", serde_json::to_string_pretty(&result)?);

        ipc::request("frontend.set", json!({ "restart_lyrics": true }))
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;

        return Ok(());
    }

    if command == "crossfeed" {
        let mode = second.unwrap_or("off");
        let result = ipc::request("player.crossfeed", json!({ "mode": mode }))
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }

    if command == "replaygain" || command == "rg" {
        if second == Some("target") {
            let lufs = args
                .get(2)
                .and_then(|value| value.parse::<f32>().ok())
                .ok_or_else(|| anyhow::anyhow!("usage: v1vid ctl replaygain target <lufs>"))?;
            let result = ipc::request("player.replaygain.target", json!({ "lufs": lufs }))
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
            println!("{}", serde_json::to_string_pretty(&result)?);
            return Ok(());
        }

        let mode = second.unwrap_or("off");
        let result = ipc::request("player.replaygain", json!({ "mode": mode }))
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }

    if command == "analyze" || command == "loudness" {
        if second == Some("status") {
            let status = ipc::request("library.analyze.status", json!({}))
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
            println!("{}", serde_json::to_string_pretty(&status)?);
            return Ok(());
        }

        let force = second == Some("force");
        ipc::request("library.analyze", json!({ "force": force }))
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        let mut last_done = 0usize;

        loop {
            let status = ipc::request("library.analyze.status", json!({}))
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
            let done = status
                .get("done")
                .and_then(|value| value.as_u64())
                .unwrap_or(0) as usize;
            let total = status
                .get("total")
                .and_then(|value| value.as_u64())
                .unwrap_or(0) as usize;
            let running = status
                .get("running")
                .and_then(|value| value.as_bool())
                .unwrap_or(false);

            if done != last_done {
                eprintln!("analyze {done}/{total}");
                last_done = done;
            }

            if !running {
                println!("{}", serde_json::to_string_pretty(&status)?);
                break;
            }

            std::thread::sleep(Duration::from_millis(250));
        }

        return Ok(());
    }

    if command == "quit" {
        let result = ipc::request("app.quit", json!({}))
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }

    let (method, params) = match (command, second) {
        ("status", _) => ("player.state", json!({})),
        ("dac", _) => ("dac.status", json!({})),
        ("list", _) => ("library.list", json!({})),
        ("scan", _) => ("library.scan", json!({})),
        ("roots", _) => ("library.roots", json!({})),
        ("pause", _) => ("player.pause", json!({})),
        ("resume", _) => ("player.resume", json!({})),
        ("stop", _) => ("player.stop", json!({})),
        ("next", _) => ("player.next", json!({})),
        ("prev", _) => ("player.previous", json!({})),
        ("seek", Some(position_ms)) => (
            "player.seek",
            json!({ "position_ms": position_ms.parse::<u64>().unwrap_or(0) }),
        ),
        ("loop", Some(mode)) => ("player.loop", json!({ "mode": mode })),
        ("crossfade", Some(crossfade_ms)) => (
            "player.crossfade",
            json!({ "crossfade_ms": crossfade_ms.parse::<u64>().unwrap_or(0) }),
        ),
        ("dsd", Some(mode)) => ("player.dsd", json!({ "mode": mode })),
        ("ui", Some(action)) => ("frontend.set", json!({ "ui": action == "on" })),
        ("lyrics", Some("on")) => ("frontend.set", json!({ "lyrics": true })),
        ("lyrics", Some("off")) => ("frontend.set", json!({ "lyrics": false })),
        ("play", Some(path)) => ("player.play", json!({ "path": path })),
        ("volume", Some(value)) => (
            "player.volume",
            json!({ "volume": value.parse::<f32>().unwrap_or(0.7) }),
        ),
        ("hwvolume", Some(value)) => (
            "player.hardware_volume",
            json!({ "volume": value.parse::<f32>().unwrap_or(0.0) }),
        ),
        _ => {
            eprintln!(
                "usage: v1vid ctl status|dac [set <field> <value>|balance <left> <right>]|list|scan|analyze [force|status]|roots|lyric|quit|queue <index> <path>...|ui on|off|lyrics on|off|overlay|background|play <path>|pause|resume|stop|next|prev|seek <ms>|loop off|all|one|crossfade <ms>|crossfeed off|weak|strong|dsd auto|pcm|native|eq on|off|import <file>|replaygain off|track|album|target <lufs>|volume <0..1>|hwvolume <0..1>"
            );
            std::process::exit(2);
        }
    };

    let result =
        ipc::request(method, params).map_err(|error| anyhow::anyhow!(error.to_string()))?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
