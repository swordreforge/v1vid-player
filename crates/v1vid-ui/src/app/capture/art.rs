//! Deterministic cover art generation, cached cover loading and palette helpers.

use std::error::Error;
use std::fs;
use std::path::Path;

use iced::Color;
use iced::widget::image::Handle as ImageHandle;

use crate::palette::{self, CoverPalette};

#[derive(Debug, Clone)]
pub(super) struct CoverAsset {
    pub(super) thumb: ImageHandle,
    pub(super) tone: Option<ImageHandle>,
    pub(super) accent: Color,
    pub(super) palette: CoverPalette,
    pub(super) frost: Option<ImageHandle>,
}

pub(super) fn make_cover(
    path: &Path,
    index: usize,
) -> Result<(CoverPalette, ImageHandle, ImageHandle), Box<dyn Error>> {
    const SIZE: u32 = 360;
    let hue = (0.56 + index as f32 * 0.173).fract();
    let hue2 = (hue + 0.12 + (index % 3) as f32 * 0.06).fract();
    let hue3 = (hue + 0.48).fract();
    let base_a = hsl(hue, 0.58, 0.26 + (index % 4) as f32 * 0.035);
    let base_b = hsl(hue2, 0.66, 0.48 + (index % 3) as f32 * 0.05);
    let glow = hsl(hue3, 0.72, 0.65);
    let accent_glow = hsl((hue + 0.82).fract(), 0.76, 0.62);
    let cx1 = 0.24 + ((index * 37) % 55) as f32 / 100.0;
    let cy1 = 0.22 + ((index * 53) % 56) as f32 / 100.0;
    let cx2 = 0.80 - ((index * 29) % 46) as f32 / 100.0;
    let cy2 = 0.78 - ((index * 41) % 48) as f32 / 100.0;
    let ring_count = 3.2 + (index % 5) as f32 * 0.9;
    let stripe_phase = (index as f32 * 0.37) % 1.0;

    let image = image::RgbImage::from_fn(SIZE, SIZE, |px, py| {
        let u = px as f32 / (SIZE - 1) as f32;
        let v = py as f32 / (SIZE - 1) as f32;
        let t = clamp01(0.15 + 0.7 * (u * 0.55 + v * 0.85));
        let mut color = mix(base_a, base_b, t);

        let d1 = ((u - cx1) * 1.45).powi(2) + (v - cy1).powi(2);
        let bloom1 = (-d1 * 7.5).exp() * 0.72;
        color = add(color, scale(glow, bloom1));
        let d2 = ((u - cx2) * 1.25).powi(2) + (v - cy2).powi(2);
        let bloom2 = (-d2 * 9.5).exp() * 0.46;
        color = add(color, scale(accent_glow, bloom2));

        let dx = u - 0.5;
        let dy = v - 0.5;
        let d = (dx * dx + dy * dy).sqrt();
        let ring = (d * ring_count * 40.0).sin() * 0.5 + 0.5;
        color = add(color, scale(glow, ring * 0.035 * (1.0 - d)));

        let diagonal = (u + v * 0.72 + stripe_phase).fract();
        if diagonal < 0.032 {
            color = add(color, [1.0, 1.0, 1.0].map(|channel| channel * 0.12));
        }
        let ray = ((u * 0.8 - v * 0.65 + (index as f32 * 0.13)).sin() * 0.5 + 0.5).powi(8);
        color = add(color, scale(accent_glow, ray * 0.08));

        let hash = px.wrapping_mul(374761393)
            ^ py.wrapping_mul(668265263)
            ^ (index as u32 + 1).wrapping_mul(2246822519);
        let grain = ((hash ^ (hash >> 13) ^ (hash >> 27)) & 0xff) as f32 / 255.0 - 0.5;
        color = color.map(|channel| channel + grain * 0.022);
        image::Rgb(color.map(|channel| (clamp01(channel) * 255.0).round() as u8))
    });
    image.save_with_format(path, image::ImageFormat::Png)?;
    let mut palette = palette::from_image(&image).unwrap_or_else(palette::fallback);
    palette.background = Color {
        a: 1.0,
        ..palette.background
    };
    // Decoded RGBA handles bypass the renderer's asynchronous path loader, so
    // every cover is allocated synchronously during the first headless draw.
    let thumb_rgba = image::DynamicImage::ImageRgb8(image.clone()).to_rgba8();
    let thumb = ImageHandle::from_rgba(SIZE, SIZE, thumb_rgba.into_raw());
    let small = image::imageops::resize(&image, 96, 96, image::imageops::FilterType::Triangle);
    let blurred = image::imageops::blur(&small, 7.0);
    let frost_rgba = image::DynamicImage::ImageRgb8(blurred).to_rgba8();
    let frost = ImageHandle::from_rgba(96, 96, frost_rgba.into_raw());
    Ok((palette, thumb, frost))
}

fn hsl(hue: f32, saturation: f32, lightness: f32) -> [f32; 3] {
    let hue = hue.rem_euclid(1.0);
    let chroma = (1.0 - (2.0 * lightness - 1.0).abs()) * saturation;
    let segment = hue * 6.0;
    let x = chroma * (1.0 - (segment % 2.0 - 1.0).abs());
    let (r, g, b) = match segment.floor() as i32 {
        0 => (chroma, x, 0.0),
        1 => (x, chroma, 0.0),
        2 => (0.0, chroma, x),
        3 => (0.0, x, chroma),
        4 => (x, 0.0, chroma),
        _ => (chroma, 0.0, x),
    };
    let m = lightness - chroma / 2.0;
    [r + m, g + m, b + m]
}

fn clamp01(value: f32) -> f32 {
    value.clamp(0.0, 1.0)
}

fn mix(left: [f32; 3], right: [f32; 3], t: f32) -> [f32; 3] {
    [
        left[0] + (right[0] - left[0]) * t,
        left[1] + (right[1] - left[1]) * t,
        left[2] + (right[2] - left[2]) * t,
    ]
}

fn add(left: [f32; 3], right: [f32; 3]) -> [f32; 3] {
    [left[0] + right[0], left[1] + right[1], left[2] + right[2]]
}

fn scale(color: [f32; 3], amount: f32) -> [f32; 3] {
    [color[0] * amount, color[1] * amount, color[2] * amount]
}

pub(super) fn load_cover_asset(cover: &str, cache_dir: &Path, full: bool) -> Option<CoverAsset> {
    let stem = Path::new(cover).file_stem()?.to_str()?;
    let thumbs = cache_dir.join("thumbs-v2");
    let cached = thumbs.join(format!("{stem}.jpg"));
    let rgb = if cached.is_file() {
        image::open(&cached).ok()?.to_rgb8()
    } else {
        image::open(cover).ok()?.thumbnail(480, 480).to_rgb8()
    };
    let (width, height) = (rgb.width(), rgb.height());
    let mut palette = palette::from_image(&rgb).unwrap_or_else(palette::fallback);
    palette.background = Color {
        a: 1.0,
        ..palette.background
    };
    let cached_accent = fs::read_to_string(thumbs.join(format!("{stem}.accent")))
        .ok()
        .and_then(|text| palette::from_hex(text.trim()));
    let accent = cached_accent.unwrap_or(palette.accent);
    let thumb_rgba = image::DynamicImage::ImageRgb8(rgb.clone()).to_rgba8();
    let thumb = ImageHandle::from_rgba(width, height, thumb_rgba.into_raw());
    let frost = full.then(|| {
        let small = image::imageops::resize(&rgb, 96, 96, image::imageops::FilterType::Triangle);
        let blurred = image::imageops::blur(&small, 7.0);
        let rgba = image::DynamicImage::ImageRgb8(blurred).to_rgba8();
        ImageHandle::from_rgba(96, 96, rgba.into_raw())
    });
    Some(CoverAsset {
        thumb,
        tone: None,
        accent,
        palette,
        frost,
    })
}
