mod ctl;
mod daemon;
#[cfg(any(target_os = "linux", windows))]
mod tray;

use tracing_subscriber::EnvFilter;

use v1vid_core::paths;

fn main() -> anyhow::Result<()> {
    init_tracing();
    paths::ensure_dirs().map_err(|error| anyhow::anyhow!(error.to_string()))?;

    let role = std::env::args().nth(1).unwrap_or_else(|| "daemon".into());

    match role.as_str() {
        "daemon" | "all" => daemon::run(),
        "open" => daemon::open(),
        "ui" => v1vid_ui::run_ui().map_err(|error| anyhow::anyhow!("ui: {error}")),
        "lyrics" => v1vid_ui::run_lyrics().map_err(|error| anyhow::anyhow!("lyrics: {error}")),
        "ctl" => ctl::run(),
        other => {
            eprintln!("usage: v1vid [daemon|open|ui|lyrics|ctl|all] (got {other})");
            std::process::exit(2);
        }
    }
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
}
