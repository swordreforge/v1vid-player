#![recursion_limit = "256"]
pub mod app;
mod art;
mod background;
mod canvas;
mod frost;
mod glass;
mod icons;
mod library;
#[cfg(target_os = "linux")]
pub mod lyrics;
mod palette;
pub mod stage;
mod system_theme;
mod typography;
mod wall;
#[cfg(windows)]
mod wallpaper;

/// How long an interactive process waits for the daemon. The CLI keeps the
/// longer default: a scripted `ctl` command may legitimately wait on a scan.
const UI_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

pub fn run_ui() -> Result<(), Box<dyn std::error::Error>> {
    v1vid_core::api::set_request_timeout(UI_REQUEST_TIMEOUT);
    app::run()
}

pub fn run_lyrics() -> Result<(), Box<dyn std::error::Error>> {
    v1vid_core::api::set_request_timeout(UI_REQUEST_TIMEOUT);

    #[cfg(target_os = "linux")]
    {
        lyrics::run().map_err(Into::into)
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err("the desktop lyrics overlay needs a Wayland layer-shell surface".into())
    }
}
