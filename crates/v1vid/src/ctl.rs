//! CLI role: typed calls to the running daemon.

use std::time::Duration;

use serde_json::json;

use v1vid_core::api::{self, VocalClass};
use v1vid_core::eq::{DynamicMode, DynamicParams, EqPreset, FilterKind};
use v1vid_core::model::{AudioMode, DsdMode, LoopMode, ReplayGainMode};
use v1vid_core::spatial::{CrossfeedPreset, HrtfProfile, SpatialPreset};

macro_rules! show {
    ($value:expr) => {
        println!("{}", serde_json::to_string_pretty(&$value)?);
    };
}

fn ctl_err(error: v1vid_core::Error) -> anyhow::Error {
    anyhow::anyhow!(error.to_string())
}

fn parse_usize_arg(value: Option<&String>, name: &str) -> anyhow::Result<usize> {
    value
        .ok_or_else(|| anyhow::anyhow!("missing {name}"))?
        .parse()
        .map_err(|error| anyhow::anyhow!("invalid {name}: {error}"))
}

fn parse_f32_arg(value: Option<&String>, name: &str) -> anyhow::Result<f32> {
    value
        .ok_or_else(|| anyhow::anyhow!("missing {name}"))?
        .parse()
        .map_err(|error| anyhow::anyhow!("invalid {name}: {error}"))
}

fn eq_band_mut(
    preset: &mut EqPreset,
    number: usize,
) -> anyhow::Result<&mut v1vid_core::eq::EqBand> {
    if number == 0 {
        return Err(anyhow::anyhow!("band numbers start at 1"));
    }
    let count = preset.bands.len();
    preset
        .bands
        .get_mut(number - 1)
        .ok_or_else(|| anyhow::anyhow!("band {number} out of range (1..={count})"))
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
            .map(|track| track.path.as_str())
            .ok_or_else(|| anyhow::anyhow!("no track is loaded"))?;
        let lyrics = api::lyrics_get(path).map_err(ctl_err)?;
        show!(lyrics);
        return Ok(());
    }

    if command == "loudness" {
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
            Some("get") => {
                let state = api::player_eq_get().map_err(ctl_err)?;
                show!(state);
            }
            Some("set") => {
                let path = args
                    .get(2)
                    .ok_or_else(|| anyhow::anyhow!("usage: v1vid ctl eq set <file>"))?;
                let text = std::fs::read_to_string(path)?;
                let preset: EqPreset = serde_json::from_str(&text)?;
                api::player_eq_set(&preset, true, true).map_err(ctl_err)?;
                show!(json!({ "ok": true, "preset": preset.name }));
            }
            Some("band") => {
                let number = parse_usize_arg(args.get(2), "band")?;
                let kind = args
                    .get(3)
                    .and_then(|value| FilterKind::parse_name(value))
                    .ok_or_else(|| {
                        anyhow::anyhow!("usage: v1vid ctl eq band <n> <type> <freq> <gain> <q>")
                    })?;
                let freq = parse_f32_arg(args.get(4), "freq")?;
                let gain = parse_f32_arg(args.get(5), "gain dB")?;
                let q = parse_f32_arg(args.get(6), "Q")?;

                let state = api::player_eq_get().map_err(ctl_err)?;
                let enabled = state.enabled;
                let mut preset = state.preset;
                let band = eq_band_mut(&mut preset, number)?;
                band.kind = kind;
                band.freq = freq;
                band.gain_db = gain;
                band.q = q;
                api::player_eq_set(&preset, enabled, true).map_err(ctl_err)?;
                show!(json!({ "ok": true, "band": number, "preset": preset.name }));
            }
            Some("dyn") => {
                let number = parse_usize_arg(args.get(2), "band")?;
                let threshold = parse_f32_arg(args.get(3), "threshold dB")?;
                let ratio = parse_f32_arg(args.get(4), "ratio")?;
                let attack = parse_f32_arg(args.get(5), "attack ms")?;
                let release = parse_f32_arg(args.get(6), "release ms")?;
                let range = parse_f32_arg(args.get(7), "range dB")?;
                let mode = match args.get(8).map(String::as_str) {
                    None | Some("cut") => DynamicMode::Cut,
                    Some("boost") => DynamicMode::Boost,
                    Some(other) => return Err(anyhow::anyhow!("unknown dynamic mode: {other}")),
                };

                let state = api::player_eq_get().map_err(ctl_err)?;
                let enabled = state.enabled;
                let mut preset = state.preset;
                let band = eq_band_mut(&mut preset, number)?;
                let dynamic = band.dynamic.get_or_insert_with(DynamicParams::default);
                dynamic.mode = mode;
                dynamic.threshold_db = threshold;
                dynamic.ratio = ratio;
                dynamic.attack_ms = attack;
                dynamic.release_ms = release;
                dynamic.range_db = range;
                api::player_eq_set(&preset, enabled, true).map_err(ctl_err)?;
                show!(json!({ "ok": true, "band": number, "mode": mode }));
            }
            Some("preset") => match third {
                Some("list") => {
                    let state = api::player_eq_preset_list().map_err(ctl_err)?;
                    show!(state.saved);
                }
                Some("save") => {
                    let name = args
                        .get(3)
                        .ok_or_else(|| anyhow::anyhow!("usage: v1vid ctl eq preset save <name>"))?;
                    let mut preset = api::player_eq_get().map_err(ctl_err)?.preset;
                    preset.name = name.clone();
                    let state = api::player_eq_preset_save(&preset).map_err(ctl_err)?;
                    show!(state.saved);
                }
                Some("load") => {
                    let name = args
                        .get(3)
                        .ok_or_else(|| anyhow::anyhow!("usage: v1vid ctl eq preset load <name>"))?;
                    let state = api::player_eq_preset_load(name).map_err(ctl_err)?;
                    show!(state.preset);
                }
                Some("delete") => {
                    let name = args.get(3).ok_or_else(|| {
                        anyhow::anyhow!("usage: v1vid ctl eq preset delete <name>")
                    })?;
                    let state = api::player_eq_preset_delete(name).map_err(ctl_err)?;
                    show!(state.saved);
                }
                Some("bind") => {
                    let eq_name = args
                        .get(3)
                        .ok_or_else(|| {
                            anyhow::anyhow!("usage: v1vid ctl eq preset bind <eq> <spatial|none>")
                        })?
                        .clone();
                    let spatial = args
                        .get(4)
                        .ok_or_else(|| {
                            anyhow::anyhow!("usage: v1vid ctl eq preset bind <eq> <spatial|none>")
                        })?
                        .clone();
                    let state = api::player_eq_preset_list().map_err(ctl_err)?;
                    let mut preset = state
                        .saved
                        .into_iter()
                        .find(|preset| preset.name == eq_name)
                        .ok_or_else(|| anyhow::anyhow!("unknown EQ preset: {eq_name}"))?;
                    preset.spatial_preset = if spatial == "none" {
                        None
                    } else {
                        Some(spatial)
                    };
                    let state = api::player_eq_preset_save(&preset).map_err(ctl_err)?;
                    show!(state.saved);
                }
                _ => {
                    return Err(anyhow::anyhow!(
                        "usage: v1vid ctl eq preset list|save <name>|load <name>|delete <name>|bind <eq> <spatial|none>"
                    ));
                }
            },
            Some("flat") => {
                api::player_eq_set(&EqPreset::flat(), true, true).map_err(ctl_err)?;
                show!(json!({ "ok": true, "preset": "Flat" }));
            }
            Some("import") => {
                let path = args
                    .get(2)
                    .ok_or_else(|| anyhow::anyhow!("usage: v1vid ctl eq import <file>"))?;
                api::player_eq_import(path).map_err(ctl_err)?;
                show!(json!({ "ok": true, "enabled": true }));
            }
            _ => {
                let state = api::player_eq_get().map_err(ctl_err)?;
                show!(state);
            }
        }
        return Ok(());
    }

    if command == "spatial" {
        match second {
            Some("on") => {
                api::player_spatial(true).map_err(ctl_err)?;
                show!(json!({ "ok": true, "enabled": true }));
            }
            Some("off") => {
                api::player_spatial(false).map_err(ctl_err)?;
                show!(json!({ "ok": true, "enabled": false }));
            }
            Some("get") => {
                let state = api::player_spatial_get().map_err(ctl_err)?;
                show!(state);
            }
            Some("set") => {
                let path = args
                    .get(2)
                    .ok_or_else(|| anyhow::anyhow!("usage: v1vid ctl spatial set <file>"))?;
                let text = std::fs::read_to_string(path)?;
                let preset: SpatialPreset = serde_json::from_str(&text)?;
                api::player_spatial_set(&preset, true, true).map_err(ctl_err)?;
                show!(json!({ "ok": true, "preset": preset.name }));
            }
            Some("ir") => {
                let path = args
                    .get(2)
                    .ok_or_else(|| anyhow::anyhow!("usage: v1vid ctl spatial ir <file>"))?;
                let state = api::player_spatial_ir_load(path, true).map_err(ctl_err)?;
                show!(state);
            }
            Some("hrtf") => {
                let mut hrtf = api::player_spatial_get()
                    .map_err(ctl_err)?
                    .config
                    .preset
                    .hrtf
                    .unwrap_or_default();
                match args.get(2).map(String::as_str) {
                    None => {
                        let state = api::player_spatial_get().map_err(ctl_err)?;
                        show!(state);
                    }
                    Some("kemar_normal") => {
                        hrtf.profile = HrtfProfile::KemarNormal;
                        hrtf.sofa_path.clear();
                        hrtf.enabled = true;
                        let state = api::player_spatial_hrtf_load(&hrtf, true).map_err(ctl_err)?;
                        show!(state);
                    }
                    Some("kemar_large") => {
                        hrtf.profile = HrtfProfile::KemarLarge;
                        hrtf.sofa_path.clear();
                        hrtf.enabled = true;
                        let state = api::player_spatial_hrtf_load(&hrtf, true).map_err(ctl_err)?;
                        show!(state);
                    }
                    Some("meta_ss2_a") | Some("ss2_a") => {
                        hrtf.profile = HrtfProfile::MetaSs2A;
                        hrtf.sofa_path.clear();
                        hrtf.enabled = true;
                        let state = api::player_spatial_hrtf_load(&hrtf, true).map_err(ctl_err)?;
                        show!(state);
                    }
                    Some("meta_ss2_b") | Some("ss2_b") => {
                        hrtf.profile = HrtfProfile::MetaSs2B;
                        hrtf.sofa_path.clear();
                        hrtf.enabled = true;
                        let state = api::player_spatial_hrtf_load(&hrtf, true).map_err(ctl_err)?;
                        show!(state);
                    }
                    Some("custom") => {
                        let path = args.get(3).ok_or_else(|| {
                            anyhow::anyhow!("usage: v1vid ctl spatial hrtf custom <file.sofa>")
                        })?;
                        hrtf.profile = HrtfProfile::Custom;
                        hrtf.sofa_path = path.clone();
                        hrtf.enabled = true;
                        let state = api::player_spatial_hrtf_load(&hrtf, true).map_err(ctl_err)?;
                        show!(state);
                    }
                    Some(_) => {
                        return Err(anyhow::anyhow!(
                            "usage: v1vid ctl spatial hrtf [kemar_normal|kemar_large|meta_ss2_a|meta_ss2_b|custom <file.sofa>]"
                        ));
                    }
                }
            }
            Some("preset") => match third {
                Some("list") => {
                    let state = api::player_spatial_preset_list().map_err(ctl_err)?;
                    show!(state.config.saved);
                }
                Some("save") => {
                    let name = args.get(3).ok_or_else(|| {
                        anyhow::anyhow!("usage: v1vid ctl spatial preset save <name>")
                    })?;
                    let mut preset = api::player_spatial_get().map_err(ctl_err)?.config.preset;
                    preset.name = name.clone();
                    let state = api::player_spatial_preset_save(&preset).map_err(ctl_err)?;
                    show!(state.config.saved);
                }
                Some("load") => {
                    let name = args.get(3).ok_or_else(|| {
                        anyhow::anyhow!("usage: v1vid ctl spatial preset load <name>")
                    })?;
                    let state = api::player_spatial_preset_load(name).map_err(ctl_err)?;
                    show!(state.config.preset);
                }
                Some("delete") => {
                    let name = args.get(3).ok_or_else(|| {
                        anyhow::anyhow!("usage: v1vid ctl spatial preset delete <name>")
                    })?;
                    let state = api::player_spatial_preset_delete(name).map_err(ctl_err)?;
                    show!(state.config.saved);
                }
                _ => {
                    return Err(anyhow::anyhow!(
                        "usage: v1vid ctl spatial preset list|save <name>|load <name>|delete <name>"
                    ));
                }
            },
            _ => {
                let state = api::player_spatial_get().map_err(ctl_err)?;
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
            "weak" => CrossfeedPreset::Weak,
            "strong" => CrossfeedPreset::Strong,
            _ => CrossfeedPreset::Off,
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

    if command == "analyze" {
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

    if command == "organize" {
        fn wait_for_status() -> anyhow::Result<v1vid_core::api::OrganizeStatus> {
            let mut last_done = 0usize;
            loop {
                let status = api::library_organize_status().map_err(ctl_err)?;
                if status.done != last_done {
                    eprintln!("organize {}/{}", status.done, status.total);
                    last_done = status.done;
                }
                if !status.running {
                    return Ok(status);
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }

        fn show_plan(mode: &str) -> anyhow::Result<v1vid_core::api::OrganizePlan> {
            let plan = api::library_organize_plan_mode(mode).map_err(ctl_err)?;
            show!(plan);
            Ok(plan)
        }

        match second {
            None => {
                let _ = show_plan("album")?;
            }
            Some("plan") => {
                let mode = match args.get(2).map(String::as_str) {
                    None | Some("album") => "album",
                    Some("file") => "file",
                    Some(other) => {
                        return Err(anyhow::anyhow!(
                            "unknown organize plan mode: {other} (expected album or file)"
                        ));
                    }
                };
                let _ = show_plan(mode)?;
            }
            Some("status") => {
                let status = api::library_organize_status().map_err(ctl_err)?;
                show!(status);
            }
            Some("apply") => {
                let mode_arg = args.get(2).map(String::as_str);
                let (mode, explicit_token) = match mode_arg {
                    Some("file") => ("file", args.get(3).cloned()),
                    Some("album") => ("album", args.get(3).cloned()),
                    _ => ("album", args.get(2).cloned()),
                };
                let plan = api::library_organize_plan_mode(mode).map_err(ctl_err)?;
                let token = explicit_token.unwrap_or_else(|| plan.token.clone());
                if plan.summary.conflicts > 0 || !plan.space_ok {
                    show!(plan);
                    return Err(anyhow::anyhow!(
                        "移动计划存在冲突或空间不足，未执行；请根据 plan 输出处理后重试"
                    ));
                }
                api::library_organize_apply(&token, true).map_err(ctl_err)?;
                let status = wait_for_status()?;
                show!(status);
                if let Some(error) = status.last_error {
                    return Err(anyhow::anyhow!(error));
                }
            }
            Some("rollback") => {
                let id = args.get(2).map(String::as_str);
                api::library_organize_rollback(id).map_err(ctl_err)?;
                let status = wait_for_status()?;
                show!(status);
                if let Some(error) = status.last_error {
                    return Err(anyhow::anyhow!(error));
                }
            }
            _ => {
                return Err(anyhow::anyhow!(
                    "usage: v1vid ctl organize [plan [album|file]|status|apply [album|file] [token]|rollback [id]]"
                ));
            }
        }
        return Ok(());
    }

    if command == "metadata" {
        fn wait_status() -> anyhow::Result<v1vid_core::api::MetadataStatus> {
            let mut last_done = 0usize;
            loop {
                let status = api::library_metadata_status().map_err(ctl_err)?;
                if status.done != last_done {
                    eprintln!("metadata {}/{}", status.done, status.total);
                    last_done = status.done;
                }
                if !status.running {
                    return Ok(status);
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }

        fn parse_sources(value: &str) -> anyhow::Result<Vec<v1vid_core::api::MetadataSource>> {
            let mut sources = Vec::new();
            for name in value.split(',').map(str::trim).filter(|v| !v.is_empty()) {
                let source = v1vid_core::api::MetadataSource::parse(name)
                    .ok_or_else(|| anyhow::anyhow!("unknown metadata source: {name}"))?;
                if !sources.contains(&source) {
                    sources.push(source);
                }
            }
            Ok(sources)
        }

        fn parse_plan_options(
            flags: &[String],
        ) -> anyhow::Result<v1vid_core::api::MetadataPlanOptions> {
            use v1vid_core::api::{MetadataField, MetadataPlanOptions, MetadataSource};
            let mut options = MetadataPlanOptions::default();
            let mut index = 0usize;
            while index < flags.len() {
                let flag = flags[index].as_str();
                let next_value = |index: usize| -> anyhow::Result<Option<&str>> {
                    Ok(flags
                        .get(index + 1)
                        .map(String::as_str)
                        .filter(|value| !value.starts_with("--")))
                };
                match flag {
                    "--online" => {
                        let value = next_value(index)?;
                        let (sources, consumed_value) = match value {
                            Some(value)
                                if value.contains(',')
                                    || MetadataSource::parse(value).is_some() =>
                            {
                                (parse_sources(value)?, true)
                            }
                            Some(_) => (
                                vec![
                                    MetadataSource::Deezer,
                                    MetadataSource::Itunes,
                                    MetadataSource::Qq,
                                ],
                                false,
                            ),
                            None => (
                                vec![
                                    MetadataSource::Deezer,
                                    MetadataSource::Itunes,
                                    MetadataSource::Qq,
                                ],
                                false,
                            ),
                        };
                        for source in sources {
                            if !options.sources.contains(&source) {
                                options.sources.push(source);
                            }
                        }
                        if consumed_value {
                            index += 1;
                        }
                    }
                    "--sources" => {
                        let value = flags
                            .get(index + 1)
                            .ok_or_else(|| anyhow::anyhow!("--sources needs a comma list"))?;
                        for source in parse_sources(value)? {
                            if !options.sources.contains(&source) {
                                options.sources.push(source);
                            }
                        }
                        index += 1;
                    }
                    "--acoustid" => {
                        if !options.sources.contains(&MetadataSource::Acoustid) {
                            options.sources.push(MetadataSource::Acoustid);
                        }
                    }
                    "--min-score" => {
                        let value = flags
                            .get(index + 1)
                            .ok_or_else(|| anyhow::anyhow!("--min-score needs a number"))?;
                        options.min_score = value
                            .parse::<f32>()
                            .map_err(|error| anyhow::anyhow!("invalid --min-score: {error}"))?;
                        index += 1;
                    }
                    "--overwrite" => {
                        let value = flags
                            .get(index + 1)
                            .ok_or_else(|| anyhow::anyhow!("--overwrite needs a comma list"))?;
                        for name in value.split(',').map(str::trim).filter(|v| !v.is_empty()) {
                            let field = MetadataField::parse(name)
                                .ok_or_else(|| anyhow::anyhow!("unknown metadata field: {name}"))?;
                            if !options.overwrite.contains(&field) {
                                options.overwrite.push(field);
                            }
                        }
                        index += 1;
                    }
                    "--sidecar" => options.sidecar = true,
                    "--no-embed-cover" => options.embed_cover = false,
                    "--only" => {
                        let value = flags
                            .get(index + 1)
                            .ok_or_else(|| anyhow::anyhow!("--only needs a substring"))?;
                        options.only = Some(value.clone());
                        index += 1;
                    }
                    other => return Err(anyhow::anyhow!("unknown metadata option: {other}")),
                }
                index += 1;
            }
            Ok(options)
        }

        fn run_plan(
            options: &v1vid_core::api::MetadataPlanOptions,
        ) -> anyhow::Result<v1vid_core::api::MetadataPlan> {
            let initial = api::library_metadata_plan_start(options).map_err(ctl_err)?;
            let mut last_line = String::new();
            let mut next = Some(initial);
            loop {
                let status = match next.take() {
                    Some(status) => status,
                    None => api::library_metadata_status().map_err(ctl_err)?,
                };
                let line = if status.total > 0 {
                    let pct = (status.done as f32 / status.total as f32 * 100.0).round() as u32;
                    format!(
                        "metadata plan {pct}% · 总进度 {}/{} 个目录 · 阶段 {}/{} · {}",
                        status.done,
                        status.total,
                        status.stage_done,
                        status.stage_total,
                        status.current.as_deref().unwrap_or("—")
                    )
                } else {
                    format!(
                        "metadata plan · 准备中… · {}",
                        status.current.as_deref().unwrap_or("—")
                    )
                };
                if line != last_line {
                    eprintln!("{line}");
                    last_line = line;
                }
                if !status.planning {
                    if let Some(error) = status.last_error {
                        return Err(anyhow::anyhow!(error));
                    }
                    return api::library_metadata_plan_result().map_err(ctl_err);
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        }

        match second {
            None | Some("inventory") => {
                let inventory = api::library_metadata_inventory().map_err(ctl_err)?;
                show!(inventory);
            }
            Some("plan") => {
                let options = parse_plan_options(&args[2..])?;
                let plan = run_plan(&options)?;
                show!(plan);
            }
            Some("status") => {
                let status = api::library_metadata_status().map_err(ctl_err)?;
                show!(status);
            }
            Some("apply") => {
                let explicit_token = args.get(2).cloned();
                let token = if let Some(token) = explicit_token {
                    token
                } else {
                    let plan = run_plan(&Default::default())?;
                    show!(plan);
                    plan.token
                };
                api::library_metadata_apply(&token, true).map_err(ctl_err)?;
                let status = wait_status()?;
                show!(status);
                if let Some(error) = status.last_error {
                    return Err(anyhow::anyhow!(error));
                }
            }
            Some("rollback") => {
                let id = args.get(2).map(String::as_str);
                api::library_metadata_rollback(id).map_err(ctl_err)?;
                let status = wait_status()?;
                show!(status);
                if let Some(error) = status.last_error {
                    return Err(anyhow::anyhow!(error));
                }
            }
            _ => {
                return Err(anyhow::anyhow!(
                    "usage: v1vid ctl metadata [inventory|plan [options]|apply [token]|status|rollback [id]]"
                ));
            }
        }
        return Ok(());
    }

    if command == "vocal" {
        match second {
            None | Some("snapshot") => {
                let snapshot = api::library_vocal_snapshot().map_err(ctl_err)?;
                show!(snapshot);
            }
            Some("status") => {
                let status = api::library_vocal_status().map_err(ctl_err)?;
                show!(status);
            }
            Some("cancel") => {
                let status = api::library_vocal_cancel().map_err(ctl_err)?;
                show!(status);
            }
            Some("cleanup") | Some("clean-stale") => {
                let cleanup = api::library_vocal_cleanup().map_err(ctl_err)?;
                show!(cleanup);
            }
            Some("set") => {
                let path = args.get(2).ok_or_else(|| {
                    anyhow::anyhow!("usage: v1vid ctl vocal set <path> vocal|instrumental|unknown")
                })?;
                let class_value = args.get(3).ok_or_else(|| {
                    anyhow::anyhow!("usage: v1vid ctl vocal set <path> vocal|instrumental|unknown")
                })?;
                let class = VocalClass::parse(class_value).ok_or_else(|| {
                    anyhow::anyhow!(
                        "unknown vocal class: {class_value} (expected vocal, instrumental or unknown)"
                    )
                })?;
                api::library_vocal_set(path, class).map_err(ctl_err)?;
                show!(json!({ "ok": true, "path": path, "class": class.as_str() }));
            }
            Some("analyze") => {
                let force = args.get(2).is_some_and(|value| value == "force");
                api::library_vocal_analyze(force).map_err(ctl_err)?;
                let mut last_done = 0usize;
                loop {
                    let status = api::library_vocal_status().map_err(ctl_err)?;
                    if status.done != last_done {
                        eprintln!("vocal {}/{}", status.done, status.total);
                        last_done = status.done;
                    }
                    if !status.running {
                        show!(status);
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
            }
            _ => {
                return Err(anyhow::anyhow!(
                    "usage: v1vid ctl vocal [snapshot|analyze [force]|status|cancel|set <path> vocal|instrumental|unknown]"
                ));
            }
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
