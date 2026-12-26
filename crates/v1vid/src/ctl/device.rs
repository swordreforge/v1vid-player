//! DAC balance/set, output routing and quit commands.

use super::args::show;
use super::*;

pub(super) fn dac_balance(args: &[String]) -> anyhow::Result<()> {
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
    Ok(())
}

pub(super) fn dac_set(args: &[String]) -> anyhow::Result<()> {
    let field = args
        .get(2)
        .ok_or_else(|| anyhow::anyhow!("usage: v1vid ctl dac set <field> <value>"))?;
    let value = args
        .get(3)
        .and_then(|value| value.parse::<u8>().ok())
        .ok_or_else(|| anyhow::anyhow!("usage: v1vid ctl dac set <field> <value>"))?;
    let status = api::dac_set(field, value).map_err(ctl_err)?;
    show!(status);
    Ok(())
}

pub(super) fn output(second: Option<&str>, args: &[String]) -> anyhow::Result<()> {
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
    Ok(())
}

pub(super) fn quit() -> anyhow::Result<()> {
    api::app_quit().map_err(ctl_err)?;
    show!(json!({ "ok": true }));
    Ok(())
}
