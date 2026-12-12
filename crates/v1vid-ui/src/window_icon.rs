//! Window icon for the platforms that need pixels.
//!
//! Wayland derives the icon from the `application_id`, but winit only sets
//! `_NET_WM_ICON` on X11 and the win32 icon class on Windows when the window
//! settings carry one, and iced has no default. The bytes are the committed
//! 256 px hicolor source, i.e. the same artwork `scripts/icons.sh` installs, so
//! a bare `cargo run` shows the real icon in an X11 taskbar.

use std::sync::OnceLock;

use image::GenericImageView;

/// The window icon, or `None` if the embedded PNG ever stops decoding.
pub(crate) fn window_icon() -> Option<iced::window::Icon> {
    static ICON: OnceLock<Option<iced::window::Icon>> = OnceLock::new();

    ICON.get_or_init(decode).clone()
}

fn decode() -> Option<iced::window::Icon> {
    let png = include_bytes!("../../../assets/icon/v1vid-256.png");
    let image = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?;
    let (width, height) = image.dimensions();

    iced::window::icon::from_rgba(image.into_rgba8().into_vec(), width, height).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_embedded_png_becomes_a_window_icon() {
        let (rgba, size) = window_icon()
            .expect("the committed png must decode")
            .into_raw();

        assert_eq!(size.width, 256, "the source is the 256 px hicolor size");
        assert_eq!(size.height, 256);
        assert_eq!(rgba.len(), 256 * 256 * 4, "RGBA8");
        // 32 of 512 px of margin stay transparent, so the corners are empty:
        // a taskbar that composites the icon must not paint a black corner.
        assert_eq!(rgba[3], 0, "corner alpha");
    }
}
