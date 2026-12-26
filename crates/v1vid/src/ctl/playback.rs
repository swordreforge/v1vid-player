//! Queue, loudness, crossfeed and ReplayGain commands.

use super::args::show;
use super::*;

pub(super) fn queue(args: &[String]) -> anyhow::Result<()> {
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
    Ok(())
}

pub(super) fn loudness(second: Option<&str>, args: &[String]) -> anyhow::Result<()> {
    match second {
        Some("on") => {
            api::player_loudness(true).map_err(ctl_err)?;
            show!(json!({ "ok": true, "enabled": true }));
        }
        Some("off") => {
            api::player_loudness(false).map_err(ctl_err)?;
            show!(json!({ "ok": true, "enabled": false }));
        }
        Some("amount") => {
            let amount = parse_f32_arg(args.get(2), "amount")?;
            if !(0.0..=1.0).contains(&amount) {
                return Err(anyhow::anyhow!("amount must be 0..=1"));
            }
            api::player_loudness_amount(amount).map_err(ctl_err)?;
            show!(json!({ "ok": true, "amount": amount }));
        }
        _ => {
            let config = api::player_loudness_get().map_err(ctl_err)?;
            show!(config);
        }
    }
    Ok(())
}

pub(super) fn crossfeed(second: Option<&str>) -> anyhow::Result<()> {
    let mode = match second.unwrap_or("off") {
        "weak" => CrossfeedPreset::Weak,
        "strong" => CrossfeedPreset::Strong,
        _ => CrossfeedPreset::Off,
    };
    api::player_crossfeed(mode).map_err(ctl_err)?;
    show!(json!({ "ok": true, "mode": mode }));
    Ok(())
}

pub(super) fn replaygain(second: Option<&str>, args: &[String]) -> anyhow::Result<()> {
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
    Ok(())
}
