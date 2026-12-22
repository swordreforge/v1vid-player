//! Minimal CPU-only UI for old machines.
//!
//! This is an intentionally small, main-window-first companion to the full
//! iced UI: it has no stage renderer, wallpaper layer or lyrics overlay. All
//! blocking IPC and cover decoding run on persistent background threads and
//! reach the window through a `taut::channel`, so the UI thread only lays out
//! and paints the current snapshot.

mod app;
mod cover;
mod startup;
mod worker;

use std::time::Duration;

fn main() {
    if let Err(error) = v1vid_core::paths::ensure_dirs() {
        eprintln!("v1vid-lite: cannot create data directories: {error}");
    }
    if let Err(error) = startup::ensure_daemon_running() {
        eprintln!("v1vid-lite: cannot start daemon: {error}");
    }
    v1vid_core::api::set_request_timeout(Duration::from_secs(2));

    let mut app = app::LiteApp::default();
    let window = taut::Window {
        title: "v1vid lite",
        width: 1040.0,
        height: 700.0,
        min_width: 760.0,
        min_height: 520.0,
        ..Default::default()
    };
    taut::run(window, move |ui| app.describe(ui));
}
