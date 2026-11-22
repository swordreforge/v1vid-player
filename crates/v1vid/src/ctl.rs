//! CLI role: typed calls to the running daemon.

use std::time::Duration;

use serde_json::json;

use v1vid_core::api;
use v1vid_core::model::{AudioMode, CrossfeedMode, DsdMode, LoopMode, ReplayGainMode};

macro_rules! show {
    ($value:expr) => {
        println!("{}", serde_json::to_string_pretty(&$value)?);
    };
}

fn ctl_err(error: v1vid_core::Error) -> anyhow::Error {
    anyhow::anyhow!(error.to_string())
}

pub fn run() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(2).collect();
    let command = args.first().map(String::as_str).unwrap_or("");
    let second = args.get(1).map(String::as_str);
    let third = args.get(2).map(String::as_str);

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

    if command == "lyrics" && second == Some("meting") {
        match third {
            // No argument reads the stored endpoint back, so it doubles as
            // "how is the fallback currently configured".
            None => {
                let url = api::lyrics_meting().map_err(ctl_err)?;
                show!(json!({ "url": url }));
            }
            Some("off") => {
                api::lyrics_meting_set("").map_err(ctl_err)?;
                show!(json!({ "ok": true, "url": "" }));
            }
            Some(url) => {
                api::lyrics_meting_set(url).map_err(ctl_err)?;
                show!(json!({ "ok": true, "url": url }));
            }
        }
        return Ok(());
    }

    if command == "lyrics" && matches!(second, Some("overlay") | Some("background")) {
        let layer = second.unwrap_or("overlay");
        api::lyrics_layer(layer).map_err(ctl_err)?;
        api::frontend_set(None, None, true, false).map_err(ctl_err)?;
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

    if command == "output" {
        match second {
            Some("set") => {
                let node_name = args
                    .get(2)
                    .ok_or_else(|| anyhow::anyhow!("usage: v1vid ctl output set <sink>"))?;
                api::output_select(node_name).map_err(ctl_err)?;
                show!(json!({ "ok": true, "preferred": node_name }));
            }
            Some("preferred") => {
                if args.get(2).map(String::as_str) == Some("off") {
                    api::output_preferred_clear().map_err(ctl_err)?;
                    show!(json!({ "ok": true, "preferred": null }));
                } else {
                    let status = api::output_preferred().map_err(ctl_err)?;
                    show!(status);
                }
            }
            _ => {
                let sinks = api::output_sinks().map_err(ctl_err)?;
                show!(sinks);
            }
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
            let status = api::library_scan_wait().map_err(ctl_err)?;
            show!(status);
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
        ("quality", None) => {
            let state = api::player_state().map_err(ctl_err)?;
            show!(
                json!({ "audio_mode": state.audio_mode.as_str(), "output_rate": state.output_rate })
            );
        }
        ("quality", Some(mode)) => {
            let mode = AudioMode::parse(mode).ok_or_else(|| {
                anyhow::anyhow!("usage: v1vid ctl quality fixed48|follow|bitperfect")
            })?;
            api::player_audio_mode(mode).map_err(ctl_err)?;
            show!(json!({ "ok": true, "audio_mode": mode.as_str() }));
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
            api::frontend_set(Some(enabled), None, false, false).map_err(ctl_err)?;
            show!(json!({ "ok": true, "ui": enabled }));
        }
        ("lyrics", Some(action @ ("on" | "off"))) => {
            let enabled = action == "on";
            api::frontend_set(None, Some(enabled), false, false).map_err(ctl_err)?;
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
                "usage: v1vid ctl status|dac [set <field> <value>|balance <left> <right>]|output [set <sink>|preferred [off]]|list|scan|analyze [force|status]|roots|lyric|quit|queue <index> <path>...|ui on|off|lyrics on|off|overlay|background|meting [url|off]|play <path>|pause|resume|stop|next|prev|seek <ms>|loop off|all|one|crossfade <ms>|crossfeed off|weak|strong|dsd auto|pcm|native|quality fixed48|follow|bitperfect|eq on|off|import <file>|replaygain off|track|album|target <lufs>|volume <0..1>|hwvolume <0..1>"
            );
            std::process::exit(2);
        }
    }

    Ok(())
}
