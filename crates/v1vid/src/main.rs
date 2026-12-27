mod ctl;
mod daemon;
#[cfg(any(target_os = "linux", windows))]
mod tray;

use tracing_subscriber::EnvFilter;

use v1vid_core::paths;

fn main() -> anyhow::Result<()> {
    init_tracing();
    let mut args = std::env::args().skip(1);
    let role = args.next().unwrap_or_else(|| "daemon".into());

    // Headless capture uses a temporary data/cache directory and must not
    // create or touch the user's real runtime directories.
    if role == "capture" {
        return v1vid_ui::run_capture(args).map_err(|error| anyhow::anyhow!("capture: {error}"));
    }

    paths::ensure_dirs().map_err(|error| anyhow::anyhow!(error.to_string()))?;

    match role.as_str() {
        "daemon" | "all" => daemon::run(),
        "open" => daemon::open(),
        "ui" => v1vid_ui::run_ui().map_err(|error| anyhow::anyhow!("ui: {error}")),
        "lyrics" => v1vid_ui::run_lyrics().map_err(|error| anyhow::anyhow!("lyrics: {error}")),
        "ctl" => ctl::run(),
        other => {
            eprintln!("usage: v1vid [daemon|open|ui|lyrics|ctl|capture|all] (got {other})");
            std::process::exit(2);
        }
    }
}

fn init_tracing() {
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,lofty=error"));
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
}
