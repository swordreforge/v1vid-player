pub mod app;
mod canvas;
mod frost;
mod glass;
mod icons;
pub mod ipc;
pub mod lyrics;
mod palette;
mod wall;

pub fn run_ui() -> iced::Result {
    app::run()
}

pub fn run_lyrics() -> iced_exwlshell::Result {
    lyrics::run()
}
