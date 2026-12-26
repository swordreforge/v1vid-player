//! Spatial presets, IR/HRTF loading and convolution commands.

use super::args::show;
use super::*;

pub(super) fn run(
    second: Option<&str>,
    third: Option<&str>,
    args: &[String],
) -> anyhow::Result<()> {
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
    Ok(())
}
