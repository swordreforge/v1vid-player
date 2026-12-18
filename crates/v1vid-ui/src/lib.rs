#![recursion_limit = "256"]
pub mod app;
mod art;
mod background;
mod build_info;
mod canvas;
mod dependencies;
mod frost;
mod glass;
mod icons;
mod library;
mod license_texts;
#[cfg(target_os = "linux")]
pub mod lyrics;
mod palette;
pub mod stage;
mod system_theme;
mod typography;
mod ui_theme;
mod wall;
#[cfg(windows)]
mod wallpaper;
mod watermark;
mod window_icon;

/// How long an interactive process waits for the daemon. The CLI keeps the
/// longer default: a scripted `ctl` command may legitimately wait on a scan.
const UI_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// Whether the only Direct3D 12 adapter is a software device.
///
/// A composition swap chain (`CreateSwapChainForComposition`) is not supported
/// on the Microsoft Basic Render Driver, so the DirectComposition path fails
/// with `DXGI_ERROR_INVALID_CALL` there. The wallpaper layer then uses the
/// ordinary HWND surface and paints the desktop wallpaper itself.
#[cfg(windows)]
static SOFTWARE_ADAPTER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(windows)]
pub(crate) fn software_adapter() -> bool {
    SOFTWARE_ADAPTER.load(std::sync::atomic::Ordering::Relaxed)
}

/// Enumerates the DX12 adapters without creating a device.
#[cfg(windows)]
fn software_only_dx12() -> bool {
    let instance = iced::wgpu::Instance::new(&iced::wgpu::InstanceDescriptor {
        backends: iced::wgpu::Backends::DX12,
        ..Default::default()
    });
    let adapters = instance.enumerate_adapters(iced::wgpu::Backends::DX12);
    let software = !adapters
        .iter()
        .any(|adapter| adapter.get_info().device_type != iced::wgpu::DeviceType::Cpu);
    let names: Vec<_> = adapters
        .iter()
        .map(|adapter| adapter.get_info().name)
        .collect();
    eprintln!("v1vid: dx12 adapters: {names:?} (software={software})");
    software
}

/// Headless capture role for showcase stills/video frames.
///
/// Runs the real `App` through the iced `UserInterface` loop and the
/// iced_wgpu offscreen headless renderer against a snapshot of the local
/// v1vid data directory (or the synthetic fixture with `--synthetic`). See
/// `cargo run -p v1vid -- capture --help`.
pub fn run_capture(
    args: impl IntoIterator<Item = String>,
) -> Result<(), Box<dyn std::error::Error>> {
    app::capture::run(args)
}

pub fn run_ui() -> Result<(), Box<dyn std::error::Error>> {
    v1vid_core::api::set_request_timeout(UI_REQUEST_TIMEOUT);

    // DirectComposition is the only DX12 presentation path that can give the
    // window per-pixel alpha. The vendored iced_wgpu reads this variable when
    // it creates the wgpu instance; an explicit override still wins.
    //
    // Software adapters cannot create composition swap chains at all, so they
    // fall back to the HWND path; the wallpaper layer then draws the desktop
    // wallpaper itself (see `wallpaper::background_image`).
    #[cfg(windows)]
    unsafe {
        let software = software_only_dx12();
        SOFTWARE_ADAPTER.store(software, std::sync::atomic::Ordering::Relaxed);
        if std::env::var_os("WGPU_DX12_PRESENTATION_SYSTEM").is_none() {
            std::env::set_var(
                "WGPU_DX12_PRESENTATION_SYSTEM",
                if software { "Hwnd" } else { "Visual" },
            );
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
