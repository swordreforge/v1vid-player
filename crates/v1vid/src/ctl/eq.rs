//! Equalizer commands and band editing.

use super::args::show;
use super::*;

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

pub(super) fn run(
    second: Option<&str>,
    third: Option<&str>,
    args: &[String],
) -> anyhow::Result<()> {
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
                let name = args
                    .get(3)
                    .ok_or_else(|| anyhow::anyhow!("usage: v1vid ctl eq preset delete <name>"))?;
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
    Ok(())
}
