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

    // DirectComposition is the only DX12 presentation path that can give the
    // window per-pixel alpha. The vendored iced_wgpu reads this variable when
    // it creates the wgpu instance; an explicit override still wins.
    #[cfg(windows)]
    unsafe {
        if std::env::var_os("WGPU_DX12_PRESENTATION_SYSTEM").is_none() {
            std::env::set_var("WGPU_DX12_PRESENTATION_SYSTEM", "Visual");
        }
        if std::env::var_os("WGPU_BACKEND").is_none() {
            std::env::set_var("WGPU_BACKEND", "dx12");
        }
    }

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
