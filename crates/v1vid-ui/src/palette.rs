use iced::Color;
use image::RgbImage;
use image::imageops::FilterType;

pub const FALLBACK_ACCENT: Color = Color::from_rgb(0.43, 0.55, 0.95);

#[derive(Debug, Clone, Copy)]
pub struct CoverPalette {
    pub background: Color,
    pub text: Color,
    pub muted: Color,
    pub accent: Color,
}

/// Palette used while nothing is playing, or when the current cover has no
/// usable colour.
///
/// The window background comes from here rather than `iced`'s built-in dark
/// palette, so the app never flashes its neutral grey and every surface keeps
/// the same deep tint.
pub fn fallback() -> CoverPalette {
    CoverPalette {
        background: window_tint(hsl_to_color(0.62, 0.30, 0.075)),
        text: hsl_to_color(0.62, 0.10, 0.94),
        muted: hsl_to_color(0.62, 0.16, 0.62),
        accent: FALLBACK_ACCENT,
    }
}

/// Opacity of the window background.
///
/// The window is translucent so the compositor's blurred backdrop shows
/// through; a fully opaque colour would hide it and the frosted look would be
/// lost.
pub(crate) const WINDOW_OPACITY: f32 = 0.72;

pub(crate) fn window_tint(color: Color) -> Color {
    Color {
        a: WINDOW_OPACITY,
        ..color
    }
}

/// Base of a large glass panel, derived from the cover accent.
///
/// Same hue as the accent so the panel belongs to the artwork. A panel covers a
/// lot of the cover, so its lightness decides the whole look: at the window
/// background's near-black the panel reads as a hole punched in the artwork,
/// and at mid lightness it reads as an opaque slab. Low but not black, then,
/// with most of the weight carried by the alpha it is drawn at.
pub(crate) fn panel_base(accent: Color) -> Color {
    let (hue, _, _) = rgb_to_hsl([accent.r, accent.g, accent.b]);

    hsl_to_color(hue, 0.20, 0.14)
}

/// Palette built around a single known accent.
///
/// Used when only an accent is available, such as when the desktop theme is
/// read from a file that carries nothing else. The background, text and muted
/// tones follow the accent's hue so the result stays coherent instead of
/// pairing a warm accent with the built-in blue tint.
pub fn from_accent(accent: Color) -> CoverPalette {
    let (hue, _, _) = rgb_to_hsl([accent.r, accent.g, accent.b]);

    CoverPalette {
        background: window_tint(hsl_to_color(hue, 0.20, 0.09)),
        text: hsl_to_color(hue, 0.08, 0.94),
        muted: hsl_to_color(hue, 0.16, 0.62),
        accent,
    }
}

pub fn extract(path: &str) -> Option<CoverPalette> {
    let image = image::open(path).ok()?.to_rgb8();
    from_image(&image)
}

/// Palette of an already decoded image, so the thumbnail worker does not have
/// to decode the cover twice.
pub fn from_image(image: &RgbImage) -> Option<CoverPalette> {
    let small = image::imageops::resize(image, 32, 32, FilterType::Triangle);

    let mut average = [0.0f32; 3];
    let mut count = 0.0f32;
    let mut weights = [0.0f32; 24];
    let mut sums = [[0.0f32; 3]; 24];

    for pixel in small.pixels() {
        let [red, green, blue] = pixel.0;
        let rgb = [
            red as f32 / 255.0,
            green as f32 / 255.0,
            blue as f32 / 255.0,
        ];

        average[0] += rgb[0];
        average[1] += rgb[1];
        average[2] += rgb[2];
        count += 1.0;

        let (hue, saturation, lightness) = rgb_to_hsl(rgb);
        if saturation <= 0.12 || lightness <= 0.08 || lightness >= 0.94 {
            continue;
        }

        let bucket = ((hue * 24.0) as usize).min(23);
        let weight = saturation * (1.0 - (lightness - 0.55).abs() * 1.1).max(0.05);

        weights[bucket] += weight;
        sums[bucket][0] += rgb[0] * weight;
        sums[bucket][1] += rgb[1] * weight;
        sums[bucket][2] += rgb[2] * weight;
    }

    if count == 0.0 {
        return None;
    }

    average[0] /= count;
    average[1] /= count;
    average[2] /= count;

    let (average_hue, average_saturation, _) = rgb_to_hsl(average);
    let best = weights
        .iter()
        .enumerate()
        .max_by(|left, right| left.1.total_cmp(right.1))
        .filter(|(_, weight)| **weight > 0.1)
        .map(|(index, weight)| {
            let color = [
                sums[index][0] / weight,
                sums[index][1] / weight,
                sums[index][2] / weight,
            ];
            rgb_to_hsl(color)
        });

    let (hue, saturation) = best
        .map(|(hue, saturation, _)| (hue, saturation))
        .unwrap_or((average_hue, average_saturation));

    let accent = if saturation < 0.08 {
        FALLBACK_ACCENT
    } else {
        hsl_to_color(hue, saturation.clamp(0.55, 0.85), 0.58)
    };

    Some(CoverPalette {
        background: window_tint(hsl_to_color(hue, 0.20, 0.09)),
        text: hsl_to_color(hue, 0.08, 0.94),
        muted: hsl_to_color(hue, 0.16, 0.62),
        accent,
    })
}

/// Parses `#rrggbb` or `#rrggbbaa`, with or without surrounding quotes.
pub(crate) fn from_hex(value: &str) -> Option<Color> {
    let value = value.trim().trim_start_matches('"');
    let hex = value.strip_prefix('#')?;
    let digits = hex.chars().take_while(|c| c.is_ascii_hexdigit()).count();

    let channel = |start: usize| -> Option<f32> {
        u8::from_str_radix(hex.get(start..start + 2)?, 16)
            .ok()
            .map(|raw| raw as f32 / 255.0)
    };

    match digits {
        6 | 8 => Some(Color {
            r: channel(0)?,
            g: channel(2)?,
            b: channel(4)?,
            a: if digits == 8 { channel(6)? } else { 1.0 },
        }),
        _ => None,
    }
}

/// `#rrggbbaa`, for storing a palette in `ui.json`.
pub(crate) fn to_hex(color: Color) -> String {
    let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;

    format!(
        "#{:02x}{:02x}{:02x}{:02x}",
        channel(color.r),
        channel(color.g),
        channel(color.b),
        channel(color.a)
    )
}

fn rgb_to_hsl(rgb: [f32; 3]) -> (f32, f32, f32) {
    let [red, green, blue] = rgb;
    let maximum = red.max(green).max(blue);
    let minimum = red.min(green).min(blue);
    let delta = maximum - minimum;
    let lightness = (maximum + minimum) / 2.0;

    if delta.abs() < f32::EPSILON {
        return (0.0, 0.0, lightness);
    }

    let saturation = delta / (1.0 - (2.0 * lightness - 1.0).abs());

    let hue = if maximum == red {
        ((green - blue) / delta).rem_euclid(6.0)
    } else if maximum == green {
        (blue - red) / delta + 2.0
    } else {
        (red - green) / delta + 4.0
    } / 6.0;

    (hue.rem_euclid(1.0), saturation.clamp(0.0, 1.0), lightness)
}

fn hsl_to_color(hue: f32, saturation: f32, lightness: f32) -> Color {
    let hue = hue.rem_euclid(1.0);
    let chroma = (1.0 - (2.0 * lightness - 1.0).abs()) * saturation;
    let segment = hue * 6.0;
    let x = chroma * (1.0 - (segment.rem_euclid(2.0) - 1.0).abs());
    let offset = lightness - chroma / 2.0;

    let (red, green, blue) = match segment as u32 {
        0 => (chroma, x, 0.0),
        1 => (x, chroma, 0.0),
        2 => (0.0, chroma, x),
        3 => (0.0, x, chroma),
        4 => (x, 0.0, chroma),
        _ => (chroma, 0.0, x),
    };

    Color::from_rgb(red + offset, green + offset, blue + offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_warm_accent_from_solid_cover() {
        let directory = std::env::temp_dir().join(format!("v1vid-palette-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("cover.png");

        let image = image::RgbImage::from_fn(16, 16, |_, _| image::Rgb([220, 40, 40]));
        image.save(&path).unwrap();

        let palette = extract(path.to_str().unwrap()).expect("palette");
        assert!(palette.accent.r > palette.accent.g);
        assert!(palette.accent.r > palette.accent.b);
        assert!(palette.background.r < 0.25);
        assert!(palette.background.g < 0.15);

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn panel_base_keeps_the_accent_hue_between_black_and_white() {
        let accent = Color::from_rgb(0.98, 0.36, 0.24);
        let panel = panel_base(accent);

        // Same hue: a red accent gives a panel that is still reddish.
        assert!(panel.r > panel.g && panel.r > panel.b);

        // Dark enough to stay a tint rather than a slab, light enough not to be
        // the window background.
        let lightness = panel.r.max(panel.g).max(panel.b);
        assert!(lightness > 0.09 && lightness < 0.28);
    }

    #[test]
    fn fallback_is_deep_and_not_neutral_grey() {
        let palette = fallback();

        // Deep enough to read as a background rather than a panel.
        assert!(palette.background.r < 0.15);
        assert!(palette.background.g < 0.15);
        assert!(palette.background.b < 0.20);

        // Tinted, not the flat grey of a default theme.
        assert!(palette.background.b > palette.background.r);

        // Translucent, so the compositor's blur is visible through the window.
        assert!(palette.background.a > 0.4 && palette.background.a < 1.0);
        assert!(palette.text.r > 0.8 && palette.text.g > 0.8 && palette.text.b > 0.8);
    }

    #[test]
    fn hex_roundtrip_preserves_channels() {
        // Hex stores whole bytes, so the round trip is exact only for values
        // that came from a byte in the first place.
        let color = from_hex("#ffb49c").expect("colour");
        assert_eq!(from_hex(&to_hex(color)), Some(color));

        assert_eq!(from_hex("#ffb59c").map(|c| c.a), Some(1.0));
        assert_eq!(from_hex("#fff"), None);
    }

    #[test]
    fn hsl_roundtrip_preserves_primary_hue() {
        let color = hsl_to_color(0.33, 0.7, 0.5);
        let (hue, saturation, lightness) = rgb_to_hsl([color.r, color.g, color.b]);
        assert!((hue - 0.33).abs() < 0.01);
        assert!((saturation - 0.7).abs() < 0.02);
        assert!((lightness - 0.5).abs() < 0.02);
    }
}
