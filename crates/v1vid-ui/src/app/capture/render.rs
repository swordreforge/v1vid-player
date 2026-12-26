//! Headless renderer invocation and capture theme selection.

use std::error::Error;

use iced::advanced::clipboard;
use iced::advanced::renderer::{Headless, Style};
use iced::theme::Base as _;
use iced::theme::Palette;
use iced::{Color, Size, Theme};
use iced_runtime::user_interface::{self, UserInterface};

use crate::app::App;
use crate::palette::CoverPalette;

pub(super) fn capture_theme(palette: CoverPalette) -> Theme {
    let mut base = Palette::DARK;
    base.background = Color {
        a: 1.0,
        ..palette.background
    };
    base.text = palette.text;
    base.primary = palette.accent;
    Theme::custom("v1vid-capture", base)
}

pub(super) fn render_headless(
    app: &App,
    renderer: &mut iced::Renderer,
    cache: &mut user_interface::Cache,
    theme: &Theme,
    size: Size,
    scale: f32,
) -> Result<Vec<u8>, Box<dyn Error>> {
    let cache_in = std::mem::replace(cache, user_interface::Cache::new());
    let mut ui = UserInterface::build(crate::app::view::view(app), size, cache_in, renderer);
    let mut clipboard = clipboard::Null;
    let mut messages = Vec::new();
    let _ = ui.update(
        &[iced::Event::Window(iced::window::Event::RedrawRequested(
            iced::time::Instant::now(),
        ))],
        iced::mouse::Cursor::Unavailable,
        renderer,
        &mut clipboard,
        &mut messages,
    );
    let base = theme.base();
    let style = Style {
        text_color: base.text_color,
    };
    ui.draw(renderer, theme, &style, iced::mouse::Cursor::Unavailable);
    *cache = ui.into_cache();
    let physical = Size::new(
        (size.width * scale).round() as u32,
        (size.height * scale).round() as u32,
    );
    Ok(renderer.screenshot(physical, scale, base.background_color))
}
