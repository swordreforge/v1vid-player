//! Theme selection and the watermark form.
//!
//! Both are preferences: a failed load must leave the window on the previous
//! appearance and report why, rather than falling back to a silent default.

use crate::app::prefs;
use crate::app::{App, WatermarkMessage};
use crate::library::WallEffect;
use crate::typography;
use crate::ui_theme;
use crate::watermark;

impl App {
    /// Switches the theme file. `None` returns to the built-in cover palette.
    pub(crate) fn set_ui_theme(&mut self, name: Option<String>) {
        let loaded = match name.as_deref() {
            Some(name) => match ui_theme::load(name) {
                Ok(theme) => Some(theme),
                Err(error) => {
                    self.ui_theme_error = Some(error.clone());
                    self.note_error("主题", error);
                    return;
                }
            },
            None => None,
        };

        let label = loaded
            .as_ref()
            .map(|theme| theme.name.clone())
            .unwrap_or_else(|| "默认（封面取色）".to_string());
        self.ui_theme = loaded;
        self.ui_theme_error = None;
        prefs::save_ui_theme(name.as_deref());
        self.invalidate_colors();

        self.set_status(format!("主题：{label}"));
    }

    /// Re-reads the themes directory and the selected file, so a hand-edited
    /// theme can be applied without restarting the window.
    pub(crate) fn reload_ui_themes(&mut self) {
        self.ui_theme_files = ui_theme::list();

        if let Some(name) = prefs::load_ui_theme() {
            self.set_ui_theme(Some(name));
        } else {
            self.set_status("主题列表已刷新".to_string());
        }
    }

    /// Rebuilds everything that cached the old accent. The wall's duotone
    /// ramp is keyed by the cover path, so a new accent must drop the cache or
    /// the old ramp keeps drawing.
    fn invalidate_colors(&mut self) {
        self.theme = None;
        self.eq_editor.cache.clear();

        if self.wall_effect == WallEffect::Duotone {
            self.wall_thumbs.clear();
            self.wall_requested.clear();
            self.wall_warm.clear();
            self.wall_warm_dirty = true;
        }
    }

    pub(crate) fn update_watermark(&mut self, action: WatermarkMessage) {
        match action {
            WatermarkMessage::Enabled(enabled) => {
                self.watermark_draft.enabled = enabled;
                self.commit_watermark();
            }
            WatermarkMessage::Kind(kind) => {
                self.watermark_draft.kind = kind;
                self.commit_watermark();
            }
            WatermarkMessage::Repeat(repeat) => {
                self.watermark_draft.repeat = repeat;
                self.commit_watermark();
            }
            WatermarkMessage::Group(group) => {
                self.watermark_draft.group = group;
                self.commit_watermark();
            }
            WatermarkMessage::Text(text) => self.watermark_draft.text = text,
            WatermarkMessage::Font(font) => {
                self.watermark_draft.font = Some(font)
                    .map(|font| font.trim().to_string())
                    .filter(|font| !font.is_empty());
            }
            WatermarkMessage::Image(path) => {
                self.watermark_draft.image = Some(path)
                    .map(|path| path.trim().to_string())
                    .filter(|path| !path.is_empty());
            }
            WatermarkMessage::Size(size) => self.watermark_draft.size = size,
            WatermarkMessage::Color(color) => {
                self.watermark_draft.color = Some(color)
                    .map(|color| color.trim().to_string())
                    .filter(|color| !color.is_empty());
            }
            WatermarkMessage::Opacity(opacity) => self.watermark_draft.opacity = opacity,
            WatermarkMessage::Angle(angle) => self.watermark_draft.angle = angle,
            WatermarkMessage::SpacingX(spacing) => self.watermark_draft.spacing[0] = spacing,
            WatermarkMessage::SpacingY(spacing) => self.watermark_draft.spacing[1] = spacing,
            WatermarkMessage::PositionX(position) => self.watermark_draft.position[0] = position,
            WatermarkMessage::PositionY(position) => self.watermark_draft.position[1] = position,
            WatermarkMessage::Scale(scale) => self.watermark_draft.image_scale = scale,
            WatermarkMessage::Commit => self.commit_watermark(),
        }
    }

    /// Applies the draft, reloads the image and rebuilds the cached geometry.
    fn commit_watermark(&mut self) {
        let mut config = self.watermark_draft.sanitized();

        // The canvas falls back to the theme text colour on a bad value; say
        // so, and drop the value so the next save is clean.
        let mut notice = config
            .color
            .as_deref()
            .filter(|color| ui_theme::parse_color(color).is_none())
            .map(|color| format!("水印颜色格式应为 #rrggbb：{color}"));
        if notice.is_some() {
            config.color = None;
        }

        let (images, image_notice) = watermark::load_images(&config);
        let notice = notice.take().or(image_notice);

        if config.font != self.watermark.font {
            self.watermark_font = typography::watermark_font(config.font.as_deref());
        }

        self.watermark_images = images;
        self.watermark_notice = notice;
        self.watermark = config.clone();
        self.watermark_draft = config.clone();
        prefs::save_watermark(&config);
        self.watermark_cache.clear();

        if let Some(error) = self.watermark_notice.clone() {
            self.note_error("水印", error);
            return;
        }

        self.set_status(if !config.enabled {
            "水印：关".to_string()
        } else {
            format!("水印：{}", config.kind.label())
        });
    }
}
