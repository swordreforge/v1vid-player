//! Typography: the shared text sizes, the global text scale and font lookup.
//!
//! Every text size in the main window comes from one of the constants below and
//! runs through [`scaled`], so the settings page can grow or shrink all of them
//! at once while the standard scale keeps the original pixel sizes.
//!
//! The family is not iced's default font. iced fixes that when the window is
//! created and widgets only consult it when they have no font of their own, so
//! every text widget asks [`ui_font`] when it is built instead. The settings
//! page updates the value through [`set_ui_font`] and the next frame draws with
//! it.

use std::process::Command;
use std::sync::RwLock;

/// Caption text: hints and secondary metadata.
pub(crate) const CAPTION: f32 = 11.0;
/// Labels: status text, most muted metadata.
pub(crate) const LABEL: f32 = 12.0;
/// Body text: controls and list rows.
pub(crate) const BODY: f32 = 13.0;
/// Subtitle: buttons and list titles.
pub(crate) const SUBTITLE: f32 = 14.0;
/// Slightly larger than body, used by tabs and drawer titles.
pub(crate) const CALLOUT: f32 = 15.0;
/// Section titles inside a page.
pub(crate) const TITLE: f32 = 16.0;
/// Track title on the player page.
pub(crate) const SUBHEADING: f32 = 22.0;
/// Page heading, e.g. "设置" and "小尾巴 / DAC".
pub(crate) const HEADING: f32 = 24.0;
/// Album page heading.
pub(crate) const HEADING_LARGE: f32 = 26.0;
/// The app wordmark.
pub(crate) const DISPLAY: f32 = 28.0;
/// Letter shown on a cover tile without artwork.
pub(crate) const HERO: f32 = 48.0;

/// Global text scale, chosen in the settings page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TextScale {
    Small,
    #[default]
    Standard,
    Large,
}

impl TextScale {
    pub(crate) fn factor(self) -> f32 {
        match self {
            TextScale::Small => 0.9,
            TextScale::Standard => 1.0,
            TextScale::Large => 1.15,
        }
    }

    pub(crate) fn key(self) -> &'static str {
        match self {
            TextScale::Small => "small",
            TextScale::Standard => "standard",
            TextScale::Large => "large",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            TextScale::Small => "小",
            TextScale::Standard => "标准",
            TextScale::Large => "大",
        }
    }
}

pub(crate) fn text_scale_from_key(key: &str) -> Option<TextScale> {
    match key {
        "small" => Some(TextScale::Small),
        "standard" => Some(TextScale::Standard),
        "large" => Some(TextScale::Large),
        _ => None,
    }
}

/// Applies the global text scale to a base size.
pub(crate) fn scaled(size: f32, scale: TextScale) -> f32 {
    size * scale.factor()
}

/// The family every text widget draws with. Written only by [`set_ui_font`].
static UI_FONT: RwLock<iced::Font> = RwLock::new(iced::Font::DEFAULT);

/// The font for a text widget being built now.
pub(crate) fn ui_font() -> iced::Font {
    *UI_FONT
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Switches the family for every widget built from now on, including the
/// stage canvas. Each call leaks one name, which is bounded by the number of
/// selections made in a run.
pub(crate) fn set_ui_font(family: Option<&str>) {
    *UI_FONT
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = font(family);
}

/// Font handle for a family name; `None` is the system default.
///
/// `Family::Name` needs a `'static` string, and the choice lives for the whole
/// process, so leaking the selected name once is the simplest safe option.
pub(crate) fn font(family: Option<&str>) -> iced::Font {
    match family.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => iced::Font::with_name(Box::leak(name.to_string().into_boxed_str())),
        None => iced::Font::DEFAULT,
    }
}

/// Font for the watermark: an explicit family wins, otherwise the family the
/// window text is drawing with.
///
/// [`font`] cannot be used for the `None` case: `Font::DEFAULT` is iced's
/// sans-serif, not the family `ui.json.font_family` selected, so a mark with no
/// font would silently use a different typeface than the UI.
pub(crate) fn watermark_font(family: Option<&str>) -> iced::Font {
    match family.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => font(Some(name)),
        None => ui_font(),
    }
}

/// A family from fontconfig plus the iced font handle used to preview it.
///
/// `Family::Name` needs a `'static` string, so each name is leaked once when the
/// list is built. The list is built at most once per run, so the leak is bounded
/// by the number of installed families.
#[derive(Debug, Clone)]
pub struct FontEntry {
    pub name: String,
    pub font: iced::Font,
}

/// Enumerates the installed families on a worker thread, so `fc-list` never runs
/// on the UI thread. The single result arrives on the returned receiver.
pub(crate) fn spawn_font_entries() -> iced::futures::channel::mpsc::UnboundedReceiver<Vec<FontEntry>>
{
    crate::background::receiver(font_entries)
}

/// Installed font families reported by fontconfig, each with a preview font.
fn font_entries() -> Vec<FontEntry> {
    system_families()
        .into_iter()
        .map(|name| {
            let font = iced::Font::with_name(Box::leak(name.clone().into_boxed_str()));
            FontEntry { name, font }
        })
        .collect()
}

/// Installed font families reported by fontconfig.
///
/// Many entries are weight variants of the same family, which is why the
/// settings page filters them with a search box instead of listing all of them.
pub(crate) fn system_families() -> Vec<String> {
    let Ok(output) = Command::new("fc-list").args([":", "family"]).output() else {
        return Vec::new();
    };

    let text = String::from_utf8_lossy(&output.stdout);
    let mut families: Vec<String> = text
        .lines()
        .flat_map(|line| line.split(','))
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect();

    families.sort_by_key(|name| name.to_lowercase());
    families.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
    families
}

/// Filters the font list for the settings search box.
pub(crate) fn matches<'a>(
    families: &'a [FontEntry],
    query: &str,
    limit: usize,
) -> Vec<&'a FontEntry> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }

    families
        .iter()
        .filter(|entry| entry.name.to_lowercase().contains(&query))
        .take(limit)
        .collect()
}

#[cfg(test)]
mod tests {
    use iced::Font;
    use iced::widget::text;
    use iced_test::simulator;

    use super::*;

    /// Renders one sample line with whatever family `ui_font` holds now.
    fn render_sample() -> iced_test::simulator::Snapshot {
        let element: iced::Element<'_, ()> =
            text("Hello 世界 0123").font(ui_font()).size(48).into();
        simulator(element)
            .snapshot(&iced::Theme::Dark)
            .expect("headless snapshot")
    }

    #[test]
    fn the_ui_font_follows_the_last_choice() {
        set_ui_font(Some("DejaVu Sans"));
        assert_eq!(ui_font(), font(Some("DejaVu Sans")));

        set_ui_font(None);
        assert_eq!(ui_font(), Font::DEFAULT);
    }

    #[test]
    fn a_new_family_changes_the_next_render_without_a_restart() {
        let installed = system_families();
        let candidates: Vec<&str> = ["DejaVu Sans", "DejaVu Serif", "Bitstream Vera Sans Mono"]
            .into_iter()
            .filter(|name| installed.iter().any(|family| family == name))
            .collect();
        let [first, second, ..] = candidates[..] else {
            eprintln!("skipped: fewer than two of the probe families are installed");
            return;
        };

        let dir = std::env::temp_dir().join(format!("v1vid-font-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("sample.png");
        let _ = std::fs::remove_file(&target);

        set_ui_font(Some(first));
        // The first comparison against a missing file writes the reference.
        assert!(render_sample().matches_image(&target).unwrap());

        set_ui_font(Some(second));
        assert!(
            !render_sample().matches_image(&target).unwrap(),
            "{first} and {second} should draw differently"
        );

        set_ui_font(None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scale_keys_round_trip() {
        for scale in [TextScale::Small, TextScale::Standard, TextScale::Large] {
            assert_eq!(text_scale_from_key(scale.key()), Some(scale));
        }
        assert_eq!(text_scale_from_key("huge"), None);
    }

    #[test]
    fn standard_scale_keeps_the_base_size() {
        assert_eq!(scaled(SUBTITLE, TextScale::Standard), SUBTITLE);
        assert!(scaled(SUBTITLE, TextScale::Small) < SUBTITLE);
        assert!(scaled(SUBTITLE, TextScale::Large) > SUBTITLE);
    }

    #[test]
    fn search_matches_ignore_case_and_are_limited() {
        let families: Vec<FontEntry> = ["JetBrains Mono", "Noto Sans CJK SC", "DejaVu Sans"]
            .into_iter()
            .map(|name| FontEntry {
                name: name.to_string(),
                font: Font::DEFAULT,
            })
            .collect();

        let found = matches(&families, "sans", 10);
        assert_eq!(found.len(), 2);
        assert!(matches(&families, "", 10).is_empty());
        assert_eq!(matches(&families, "sans", 1).len(), 1);
    }
}
