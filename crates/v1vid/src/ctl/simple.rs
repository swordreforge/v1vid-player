//! Remaining small commands dispatched by command/second matching.

use super::args::show;
use super::*;

pub(super) fn run(command: &str, second: Option<&str>, third: Option<&str>) -> anyhow::Result<()> {
    match (command, second) {
        ("status", _) => {
            let state = api::player_state().map_err(ctl_err)?;
            show!(state);
        }
        ("version", _) => {
            let version = api::app_version().map_err(ctl_err)?;
            show!(json!({ "version": version }));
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
        ("roots", Some("add")) => {
            let path = third.ok_or_else(|| anyhow::anyhow!("usage: v1vid ctl roots add <path>"))?;
            let roots = api::library_roots_add(path).map_err(ctl_err)?;
            show!(roots);
        }
        ("roots", Some("remove")) => {
            let path =
                third.ok_or_else(|| anyhow::anyhow!("usage: v1vid ctl roots remove <path>"))?;
            let roots = api::library_roots_remove(path).map_err(ctl_err)?;
            show!(roots);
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
        ("dsd", Some("convert")) => {
            let enabled = third.is_some_and(|value| value == "on");
            api::player_dsd_convert(enabled).map_err(ctl_err)?;
            show!(json!({ "ok": true, "convert": enabled }));
        }
        ("dsd", Some("max")) => {
            let max = match third {
                Some(value) => value.parse::<u32>().ok(),
                None => None,
            };
            let max = api::player_dsd_max(max).map_err(ctl_err)?;
            show!(json!({ "ok": true, "dsd_max": max }));
        }
        ("dsd", Some(mode)) => {
            let mode = match mode {
                "pcm" => DsdMode::Pcm,
                "native" => DsdMode::Native,
                "dop" => DsdMode::Dop,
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
                "usage: v1vid ctl status|version|dac [set <field> <value>|balance <left> <right>]|output [set <sink>|preferred [off]]|list|scan|analyze [force|status]|vocal [snapshot|analyze [force]|status|cancel|set <path> vocal|instrumental|unknown]|organize [plan [album|file]|status|apply [album|file] [token]|rollback [id]]|roots [add|remove <path>]|lyric|quit|queue <index> <path>...|ui on|off|lyrics on|off|overlay|background|meting [url|off]|play <path>|pause|resume|stop|next|prev|seek <ms>|loop off|all|one|crossfade <ms>|crossfeed off|weak|strong|spatial on|off|get|set <file>|ir <file>|hrtf [kemar_normal|kemar_large|custom <file.sofa>]|preset list|save <name>|load <name>|delete <name>|dsd auto|pcm|native|dop|convert on|off|max <64|128|256|512|1024>|quality fixed48|follow|bitperfect|loudness [on|off|amount <0..1>]|eq on|off|get|set <file>|band <n> <type> <freq> <gain> <q>|dyn <n> <threshold> <ratio> <attack> <release> <range> [cut|boost]|preset list|save <name>|load <name>|delete <name>|bind <eq> <spatial|none>|flat|import <file>|replaygain off|track|album|target <lufs>|volume <0..1>|hwvolume <0..1>"
            );
            std::process::exit(2);
        }
    }
    Ok(())
}
