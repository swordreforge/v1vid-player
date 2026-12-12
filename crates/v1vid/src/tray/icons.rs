//! Tray pixmaps.
//!
//! The StatusNotifierItem carries ARGB32 pixels, so the tray shows the same
//! artwork the launcher entry installs, without depending on the icon theme
//! being populated: a `cargo run` from the tree has no theme entry, and an
//! `icon_name` alone would leave the tray blank there.
//!
//! The bytes are the committed hicolor PNGs from `assets/icon/` (written by
//! `scripts/icons.sh`), decoded once and cached.

use std::sync::OnceLock;

use image::GenericImageView;

/// The sizes a host actually asks for: 16 px for swaync/waybar, 24 px for
/// GNOME's app indicators, 48 px for KDE.
const PNGS: [&[u8]; 4] = [
    include_bytes!("../../../../assets/icon/v1vid-16.png"),
    include_bytes!("../../../../assets/icon/v1vid-24.png"),
    include_bytes!("../../../../assets/icon/v1vid-32.png"),
    include_bytes!("../../../../assets/icon/v1vid-48.png"),
];

/// `image` hands out RGBA, ksni wants ARGB32 in network byte order.
fn decode(png: &[u8]) -> Option<ksni::Icon> {
    let image = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?;
    let (width, height) = image.dimensions();
    let mut data = image.into_rgba8().into_vec();
    for pixel in data.as_chunks_mut::<4>().0 {
        pixel.rotate_right(1);
    }

    Some(ksni::Icon {
        width: width as i32,
        height: height as i32,
        data,
    })
}

pub(crate) fn pixmaps() -> &'static [ksni::Icon] {
    static PIXMAPS: OnceLock<Vec<ksni::Icon>> = OnceLock::new();

    PIXMAPS.get_or_init(|| {
        PNGS.iter()
            .filter_map(|png| {
                let icon = decode(png);
                if icon.is_none() {
                    tracing::warn!("tray icon: embedded png does not decode");
                }
                icon
            })
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_embedded_png_becomes_argb() {
        let pixmaps = pixmaps();
        assert_eq!(
            pixmaps.len(),
            PNGS.len(),
            "an embedded png stopped decoding"
        );

        let mut previous = 0;
        for icon in pixmaps {
            assert!(icon.width > previous, "sizes ascend");
            previous = icon.width;
            assert_eq!(icon.height, icon.width, "the icon is square");
            assert_eq!(
                icon.data.len(),
                (icon.width * icon.height * 4) as usize,
                "4 bytes per pixel"
            );
            // 32 of 512 px of margin stay transparent, so the corner is empty
            // in every size: a host blending the pixmap needs that alpha.
            assert_eq!(icon.data[0], 0, "corner is transparent");
        }

        // The centre pixel is the white play triangle in every size.
        let icon = pixmaps.last().unwrap();
        let centre = ((icon.height / 2) * icon.width + icon.width / 2) as usize * 4;
        assert_eq!(
            &icon.data[centre..centre + 4],
            &[255, 255, 255, 255],
            "centre is the glyph"
        );
    }
}
