//! Console-less UI launcher.
//!
//! `v1vid.exe ui` works for development, but on Windows it opens a console
//! window. The supervisor prefers this binary next to the daemon so the UI can
//! be started from a shortcut or the future tray without a console flash.

#![cfg_attr(windows, windows_subsystem = "windows")]

use tracing_subscriber::EnvFilter;

fn main() -> anyhow::Result<()> {
    // There is no console on Windows, but tracing still goes to the inherited
    // stderr when one exists (and the daemon logs the rest).
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,lofty=error"));
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();

    v1vid_core::paths::ensure_dirs().map_err(|error| anyhow::anyhow!(error.to_string()))?;
    v1vid_ui::run_ui().map_err(|error| anyhow::anyhow!("ui: {error}"))
}
