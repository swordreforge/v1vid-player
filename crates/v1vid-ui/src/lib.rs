pub mod app;
pub mod ipc;
pub mod lyrics;
mod palette;

pub fn run_ui() -> iced::Result {
    app::run()
}

pub fn run_lyrics() -> iced_exwlshell::Result {
    lyrics::run()
}
