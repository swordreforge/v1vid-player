//! Lyrics status, Meting endpoint and overlay layer commands.

use super::args::show;
use super::*;

pub(super) fn lyric() -> anyhow::Result<()> {
    let state = api::player_state().map_err(ctl_err)?;
    let path = state
        .track
        .as_ref()
        .map(|track| track.path.as_str())
        .ok_or_else(|| anyhow::anyhow!("no track is loaded"))?;
    let lyrics = api::lyrics_get(path).map_err(ctl_err)?;
    show!(lyrics);
    Ok(())
}

pub(super) fn meting(third: Option<&str>) -> anyhow::Result<()> {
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
    Ok(())
}

pub(super) fn layer(layer: &str) -> anyhow::Result<()> {
    api::lyrics_layer(layer).map_err(ctl_err)?;
    api::frontend_set(None, None, true, false).map_err(ctl_err)?;
    show!(json!({ "ok": true, "layer": layer }));
    Ok(())
}
