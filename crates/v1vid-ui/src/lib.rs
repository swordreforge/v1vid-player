pub mod app;
mod art;
mod background;
mod canvas;
mod frost;
mod glass;
mod icons;
mod library;
pub mod lyrics;
mod palette;
mod system_theme;
mod typography;
mod wall;

pub fn run_ui() -> Result<(), Box<dyn std::error::Error>> {
    app::run()
}

pub fn run_lyrics() -> iced_exwlshell::Result {
    lyrics::run()
}
