//! Cover-derived palette, window tint and the frosted backdrop layer.

use std::path::Path;
use std::time::{Duration, Instant, UNIX_EPOCH};

use iced::theme::Palette;
use iced::widget::image::Handle as ImageHandle;
use iced::widget::{container, stack};
use iced::{Background, Color, Element, Length, Task, Theme};

use crate::app::{App, Message, WindowMode};
use crate::art::{self, ArtLayer, ArtResult, Key as ArtKey};
use crate::palette::{self, CoverPalette};
use crate::system_theme;

impl App {
    pub(super) fn theme(&self) -> Theme {
        // `theme` is empty only until the first cover is prepared. The idle
        // palette is resolved once at startup, so this never falls back to
        // iced's neutral grey.
        self.theme
            .clone()
            .unwrap_or_else(|| theme_for(self.palette()))
    }

    /// Palette used while nothing plays.
    ///
    /// Resolved once, when the app starts: this is read on every frame through
    /// `accent`/`muted`, and the desktop palette involves reading files.
    fn idle_palette(&self) -> CoverPalette {
        self.idle.unwrap_or_else(palette::fallback)
    }

    /// Where the idle colours came from, for the settings page.
    pub(super) fn idle_palette_source(&self) -> String {
        if self.palette.is_some() {
            return "当前封面".to_string();
        }

        self.idle_source.to_string()
    }

    /// Starts preparing the current cover when it is not the one on screen.
    ///
    /// Decoding happens on a worker; the result comes back as `Message::ArtReady`
    /// and is applied by `apply_art`. Only the newest request is kept, so a cover
    /// that finishes after the track changed is dropped.
    pub(super) fn ensure_palette(&mut self) -> Task<Message> {
        self.ensure_palette_at(Instant::now())
    }

    /// `ensure_palette` with an explicit clock, so tests can advance past the
    /// cover-stamp check interval without sleeping.
    fn ensure_palette_at(&mut self, now: Instant) -> Task<Message> {
        let Some(cover) = self
            .player
            .track
            .as_ref()
            .and_then(|track| track.cover_path.as_deref())
        else {
            self.art_requested = None;
            self.art_checked_at = None;
            self.now_art_allocation = None;
            self.frost_allocation = None;
            self.bar_frost_allocation = None;
            if self.palette_for.is_some() {
                self.palette = Some(self.idle_palette());
                self.palette_for = None;
                self.frost = None;
                self.bar_frost = None;
                self.now_art = None;
                self.theme = Some(theme_for(self.palette()));
            }
            return Task::none();
        };

        // The cover path and blur are cheap, in-memory checks. Only when both
        // match an existing key do we need to stat the file, and that check is
        // throttled so pointer moves and stage frames do not hit the disk.
        let known = [&self.palette_for, &self.art_requested]
            .into_iter()
            .flatten()
            .any(|key| key.0 == cover && key.2 == self.bar_blur);
        if known
            && self
                .art_checked_at
                .is_some_and(|checked| now.duration_since(checked) < COVER_CHECK_INTERVAL)
        {
            return Task::none();
        }

        let stamp = cover_stamp(cover);
        let key = (cover.to_string(), stamp, self.bar_blur);
        self.art_checked_at = Some(now);
        if Some(&key) == self.palette_for.as_ref() || Some(&key) == self.art_requested.as_ref() {
            return Task::none();
        }

        let cover = key.0.clone();
        self.art_requested = Some(key.clone());
        Task::run(art::spawn(cover, key), Message::ArtReady)
    }

    /// Applies a finished cover if it is still the newest request and starts
    /// prewarming its player-page textures.
    ///
    /// Holding the returned allocations keeps the thumbnail and both blurred
    /// backdrops resident in iced's image cache, so switching pages or tracks
    /// does not show a blank first frame while the texture uploads again.
    pub(super) fn apply_art(&mut self, result: ArtResult) -> Task<Message> {
        if self.art_requested.as_ref() != Some(&result.key) {
            return Task::none();
        }

        let cover = result.key.0.clone();
        let key = result.key;

        self.palette = Some(result.palette);
        self.palette_for = Some(key.clone());
        self.frost = result.frost;
        self.bar_frost = result.bar_frost;
        self.now_art = result.thumb;
        // Drop the previous track's pins before requesting this cover's, so
        // only one fixed set of player art textures is held at a time.
        self.now_art_allocation = None;
        self.frost_allocation = None;
        self.bar_frost_allocation = None;
        self.theme = Some(theme_for(self.palette()));
        self.last_cover = Some(std::path::PathBuf::from(&cover));
        crate::app::prefs::save_last_art(result.palette, &cover);

        let mut tasks = Vec::new();
        let layers = [
            (ArtLayer::Thumb, self.now_art.as_ref()),
            (ArtLayer::Frost, self.frost.as_ref()),
            (ArtLayer::BarFrost, self.bar_frost.as_ref()),
        ];
        for (layer, handle) in layers {
            let Some(handle) = handle else {
                continue;
            };
            let handle = handle.clone();
            let msg_key = key.clone();
            tasks.push(iced_runtime::image::allocate(handle).map(move |result| {
                Message::ArtAllocated {
                    key: msg_key.clone(),
                    layer,
                    result,
                }
            }));
        }
        Task::batch(tasks)
    }

    /// Stores a player-page texture pin if it still belongs to the cover on
    /// screen; results for a track that has since changed are dropped.
    pub(super) fn apply_art_allocation(
        &mut self,
        key: ArtKey,
        layer: ArtLayer,
        result: Result<iced_runtime::image::Allocation, iced_runtime::image::Error>,
    ) {
        if self.palette_for.as_ref() != Some(&key) {
            return;
        }
        let Ok(allocation) = result else {
            return;
        };

        let matches = match layer {
            ArtLayer::Thumb => self
                .now_art
                .as_ref()
                .is_some_and(|handle| handle.id() == allocation.handle().id()),
            ArtLayer::Frost => self
                .frost
                .as_ref()
                .is_some_and(|handle| handle.id() == allocation.handle().id()),
            ArtLayer::BarFrost => self
                .bar_frost
                .as_ref()
                .is_some_and(|handle| handle.id() == allocation.handle().id()),
        };
        if !matches {
            return;
        }

        match layer {
            ArtLayer::Thumb => self.now_art_allocation = Some(allocation),
            ArtLayer::Frost => self.frost_allocation = Some(allocation),
            ArtLayer::BarFrost => self.bar_frost_allocation = Some(allocation),
        }
    }

    /// Artwork for the stage's `cover` channels: the current track's cover, or
    /// the last one that was prepared when nothing is loaded.
    ///
    /// The idle palette already keeps the colour of the last track, so keeping
    /// its artwork is the same idea: a window with no track should not turn a
    /// cover channel into a 1x1 black texture.
    pub(super) fn stage_cover_ref(&self) -> Option<&Path> {
        self.player
            .track
            .as_ref()
            .and_then(|track| track.cover_path.as_deref())
            .map(Path::new)
            .or(self.last_cover.as_deref())
    }

    pub(super) fn stage_cover(&self) -> Option<std::path::PathBuf> {
        self.stage_cover_ref().map(Path::to_path_buf)
    }

    /// The active palette, falling back to the app's own deep tint so surfaces
    /// never disagree with the window background.
    fn palette(&self) -> CoverPalette {
        // A theme owns the colours it declares. `cover` in the file is the
        // explicit opt-out, so a new track keeps tinting the window the way it
        // did before themes existed.
        if let Some(theme) = &self.ui_theme
            && let Some(colors) = theme.palette
        {
            return colors.cover();
        }

        self.palette.unwrap_or_else(|| self.idle_palette())
    }

    /// Surface alphas and scrims from the selected theme, or the built-in set.
    pub(crate) fn material(&self) -> crate::ui_theme::MaterialTokens {
        self.ui_theme
            .as_ref()
            .map(|theme| theme.material)
            .unwrap_or_default()
    }

    /// Names of the installed themes, for the settings page.
    pub(crate) fn ui_theme_files(&self) -> &[String] {
        &self.ui_theme_files
    }

    pub(crate) fn ui_theme_error(&self) -> Option<&str> {
        self.ui_theme_error.as_deref()
    }

    pub(crate) fn ui_theme_name(&self) -> Option<&str> {
        self.ui_theme.as_ref().map(|theme| theme.name.as_str())
    }

    pub(crate) fn ui_theme_file(&self) -> Option<&str> {
        self.ui_theme.as_ref().map(|theme| theme.file.as_str())
    }

    pub(crate) fn ui_theme_source(&self) -> Option<&'static str> {
        self.ui_theme.as_ref().map(|theme| match theme.source {
            crate::ui_theme::PaletteSource::Cover => "封面取色",
            crate::ui_theme::PaletteSource::Theme => "主题取色",
            crate::ui_theme::PaletteSource::Desktop => "桌面取色",
        })
    }

    /// The frost image every page draws, or `None` when the frost is off.
    ///
    /// Every page reads the cover through here, so the settings toggle cannot
    /// disagree with what is on screen.
    pub(super) fn frost_handle(&self) -> Option<ImageHandle> {
        if self.frost_enabled {
            self.frost.clone()
        } else {
            None
        }
    }

    /// The top bar's own backdrop, or `None` when its radius is 0.
    ///
    /// Independent of `frost_enabled`: that switch is about the player page
    /// behind the lyrics, while the bar sits over the wallpaper in wallpaper
    /// mode and needs its own material there.
    pub(super) fn bar_frost_handle(&self) -> Option<ImageHandle> {
        // 0 is "off", and at the window's radius the same image is already
        // behind the bar; stacking it again would only double the wash.
        if self.bar_blur == 0 || self.bar_blur == crate::frost::WINDOW_BLUR as u32 {
            return None;
        }

        self.bar_frost.clone()
    }

    /// The softened current cover, stretched over the window.
    ///
    /// Returns `None` while nothing plays or when the frost is switched off, in
    /// which case the page keeps the plain tinted background and the wallpaper
    /// shows through it.
    pub(super) fn frost_layer(&self) -> Option<Element<'_, Message>> {
        let handle = self.frost_handle()?;

        // The artwork has to read as texture, not as a picture: a cover that is
        // too present makes the lyric text unreadable, so it sits under a scrim
        // of the theme background.
        let material = self.material();
        Some(
            stack([
                iced::widget::image(handle)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .content_fit(iced::ContentFit::Cover)
                    .opacity(material.frost_cover)
                    .into(),
                container("")
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .style(move |_| container::Style {
                        background: Some(Background::Color(Color {
                            a: material.frost_scrim,
                            ..self.background()
                        })),
                        ..container::Style::default()
                    })
                    .into(),
            ])
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
        )
    }

    /// Desktop wallpaper painted by the UI.
    ///
    /// Only set when a software DX12 adapter cannot composite the WorkerW
    /// child with per-pixel alpha. Drawing the wallpaper here keeps the
    /// "transparent" layer looking like the real desktop instead of black.
    pub(super) fn wallpaper_layer(&self) -> Option<Element<'_, Message>> {
        let handle = self.wallpaper_background.clone()?;

        Some(
            iced::widget::image(handle)
                .width(Length::Fill)
                .height(Length::Fill)
                .content_fit(iced::ContentFit::Cover)
                .into(),
        )
    }

    pub(super) fn accent(&self) -> Color {
        self.palette().accent
    }

    pub(super) fn background(&self) -> Color {
        self.palette().background
    }

    pub(super) fn muted(&self) -> Color {
        self.palette().muted
    }

    pub(super) fn text_color(&self) -> Color {
        self.palette().text
    }

    /// Fill of a large floating panel (the queue drawer, the search overlay).
    ///
    /// Window mode paints the whole window in the theme background, so a panel
    /// in the same colour reads as part of it. Wallpaper mode leaves the
    /// window clear, so the theme background shows the wallpaper through as a
    /// near-black hole and white shows as fog; the cover-tinted base sits
    /// between the two and reads as glass over the artwork.
    pub(super) fn panel_fill(&self) -> (Color, f32) {
        let material = self.material();

        if self.window_mode == WindowMode::Wallpaper {
            let base = self
                .ui_theme
                .as_ref()
                .and_then(|theme| theme.palette)
                .map(|colors| colors.surface)
                .unwrap_or_else(|| crate::palette::panel_base(self.accent()));
            (base, material.panel_wallpaper)
        } else {
            let base = self
                .ui_theme
                .as_ref()
                .and_then(|theme| theme.palette)
                .map(|colors| colors.surface)
                .unwrap_or_else(|| self.background());
            (base, material.panel_window)
        }
    }
}

/// Resolves the palette for a window with nothing playing.
///
/// Three sources, most specific first: the last cover that was played, the
/// desktop's own theme, and the built-in tint. The first two keep the window
/// looking like part of the session; the last one only appears on a desktop
/// that publishes no palette at all.
pub(super) fn resolve_idle_palette(last: Option<CoverPalette>) -> (CoverPalette, &'static str) {
    if let Some(last) = last {
        return (last, "上次播放的封面");
    }

    if let Some(palette) = system_theme::detect() {
        return (palette, "桌面主题色板");
    }

    (palette::fallback(), "内置深色（未找到桌面色板）")
}

/// Always a custom theme: `Theme::Dark` would paint the window in iced's neutral
/// grey and make the app look unrelated to the cover tint.
fn theme_for(cover: CoverPalette) -> Theme {
    let mut theme = Palette::DARK;
    theme.background = cover.background;
    theme.text = cover.text;
    theme.primary = cover.accent;
    Theme::custom("v1vid", theme)
}

/// Minimum interval between cover-file modification checks. Track changes and
/// blur changes still check immediately because their path/blur key differs.
const COVER_CHECK_INTERVAL: Duration = Duration::from_secs(1);

/// Modification time of the cover, so an edited file is prepared again.
fn cover_stamp(cover: &str) -> u64 {
    std::fs::metadata(Path::new(cover))
        .ok()
        .and_then(|metadata| metadata.modified().ok())
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use v1vid_core::model::Track;

    use super::*;

    fn playing(cover: &str) -> App {
        let mut app = App::default();
        app.player.track = Some(std::sync::Arc::new(Track {
            cover_path: Some(cover.to_string()),
            ..Track::default()
        }));
        app
    }

    #[test]
    fn the_stage_cover_prefers_the_track_and_falls_back_to_the_last_one() {
        let mut app = App::default();
        app.player.track = None;
        app.last_cover = Some(std::path::PathBuf::from("/last/cover.jpg"));
        assert_eq!(
            app.stage_cover(),
            Some(std::path::PathBuf::from("/last/cover.jpg"))
        );

        app.player.track = Some(std::sync::Arc::new(Track {
            cover_path: Some("/current/cover.jpg".into()),
            ..Track::default()
        }));
        assert_eq!(
            app.stage_cover(),
            Some(std::path::PathBuf::from("/current/cover.jpg"))
        );
    }

    #[test]
    fn the_bar_radius_is_part_of_the_art_key() {
        let mut app = playing("/nonexistent/v1vid-art/current.jpg");
        // `ui.json` may set any bar radius; pin it so the key check does not
        // depend on the developer's preferences.
        app.bar_blur = crate::frost::WINDOW_BLUR as u32;
        let _ = app.ensure_palette();
        let window = app.art_requested.clone().expect("cover requested");
        assert_eq!(window.2, crate::frost::WINDOW_BLUR as u32);

        // A new radius must re-request instead of reusing the window's image.
        app.bar_blur = 14;
        app.palette_for = None;
        let _ = app.ensure_palette();
        let bar = app.art_requested.clone().expect("re-requested");
        assert_eq!(bar.2, 14);
        assert_ne!(window, bar);
    }

    #[test]
    fn the_window_radius_draws_no_extra_bar_layer() {
        let mut app = playing("/nonexistent/v1vid-art/current.jpg");
        app.bar_frost = Some(ImageHandle::from_path(
            "/nonexistent/v1vid-art/bar-frost.png",
        ));

        app.bar_blur = 14;
        assert!(app.bar_frost_handle().is_some());

        // The page frost is already behind the bar at the window's radius.
        app.bar_blur = crate::frost::WINDOW_BLUR as u32;
        assert!(app.bar_frost_handle().is_none());

        app.bar_blur = 0;
        assert!(app.bar_frost_handle().is_none());
    }

    #[test]
    fn a_theme_source_wins_over_the_cover_colours() {
        use crate::ui_theme::{MaterialTokens, PaletteSource, ResolvedTheme, ThemeColors};

        let mut app = App::default();
        let theme_accent = Color::from_rgb(0.2, 0.9, 0.4);
        app.ui_theme = Some(ResolvedTheme {
            file: "test".into(),
            name: "test".into(),
            source: PaletteSource::Theme,
            palette: Some(ThemeColors {
                background: Color::from_rgba(0.02, 0.03, 0.04, 0.7),
                surface: Color::from_rgb(0.05, 0.06, 0.08),
                text: Color::WHITE,
                muted: Color::from_rgb(0.6, 0.6, 0.6),
                accent: theme_accent,
            }),
            material: MaterialTokens {
                panel_window: 0.5,
                ..MaterialTokens::default()
            },
        });
        // A cover palette is still cached from the artwork; the theme owns the
        // window, so it must not tint the controls.
        app.palette = Some(CoverPalette {
            background: Color::BLACK,
            text: Color::WHITE,
            muted: Color::from_rgb(0.5, 0.5, 0.5),
            accent: Color::from_rgb(0.9, 0.1, 0.1),
        });
        app.window_mode = WindowMode::Window;

        assert_eq!(app.accent(), theme_accent);
        assert_eq!(app.panel_fill(), (Color::from_rgb(0.05, 0.06, 0.08), 0.5));
    }

    #[test]
    fn a_cover_source_still_follows_the_artwork() {
        use crate::ui_theme::{PaletteSource, ResolvedTheme};

        let mut app = App::default();
        let cover_accent = Color::from_rgb(0.9, 0.1, 0.1);
        app.ui_theme = Some(ResolvedTheme {
            file: "test".into(),
            name: "test".into(),
            source: PaletteSource::Cover,
            palette: None,
            material: Default::default(),
        });
        app.palette = Some(CoverPalette {
            background: Color::BLACK,
            text: Color::WHITE,
            muted: Color::from_rgb(0.5, 0.5, 0.5),
            accent: cover_accent,
        });

        assert_eq!(app.accent(), cover_accent);
    }

    #[test]
    fn the_cover_stamp_check_is_throttled_between_changes() {
        let directory =
            std::env::temp_dir().join(format!("v1vid-cover-stamp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let cover = directory.join("cover.jpg");
        std::fs::write(&cover, b"art").unwrap();

        let mut app = playing(&cover.to_string_lossy());
        let start = std::time::Instant::now();
        let _ = app.ensure_palette_at(start);
        let first = app.art_requested.clone().expect("initial request");

        // Removing the file is an observable metadata change, but the next
        // message inside the interval must not pay for another stat.
        std::fs::remove_file(&cover).unwrap();
        let _ = app.ensure_palette_at(start + Duration::from_millis(100));
        assert_eq!(app.art_requested.as_ref(), Some(&first));

        // Once the interval passes, the changed stamp is noticed.
        let _ = app.ensure_palette_at(start + COVER_CHECK_INTERVAL + Duration::from_millis(1));
        assert_ne!(app.art_requested.as_ref(), Some(&first));
        assert_eq!(app.art_requested.as_ref().map(|key| key.1), Some(0));

        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn only_the_newest_cover_is_applied() {
        let mut app = playing("/nonexistent/v1vid-art/current.jpg");
        let _ = app.ensure_palette();
        let requested = app.art_requested.clone().expect("cover requested");

        let stale = ArtResult {
            key: ("/nonexistent/v1vid-art/previous.jpg".to_string(), 0, 0),
            palette: palette::fallback(),
            frost: None,
            bar_frost: None,
            thumb: None,
        };
        let _ = app.apply_art(stale);
        assert!(app.palette_for.is_none());

        let fresh = ArtResult {
            key: requested.clone(),
            palette: palette::fallback(),
            frost: None,
            bar_frost: None,
            thumb: Some(iced::widget::image::Handle::from_path(
                "/nonexistent/v1vid-art/thumb.jpg",
            )),
        };
        let _ = app.apply_art(fresh);
        assert_eq!(app.palette_for, Some(requested));
        assert!(app.now_art.is_some());
    }

    /// A fake `Allocation` used only to check ownership and key guards in
    /// tests; it is never drawn or freed through a renderer.
    fn fake_allocation(handle: &iced::widget::image::Handle) -> iced_runtime::image::Allocation {
        // SAFETY: the allocation is only compared by handle id and dropped in
        // the test; no renderer ever reads its size or texture.
        unsafe { iced::advanced::image::allocate(handle, iced::Size::new(1, 1)) }
    }

    #[test]
    fn player_art_allocations_follow_the_current_cover() {
        let mut app = playing("/nonexistent/v1vid-art/current.jpg");
        let _ = app.ensure_palette();
        let key = app.art_requested.clone().expect("cover requested");
        let thumb =
            iced::widget::image::Handle::from_path("/nonexistent/v1vid-art/current-thumb.jpg");
        let _ = app.apply_art(ArtResult {
            key: key.clone(),
            palette: palette::fallback(),
            frost: None,
            bar_frost: None,
            thumb: Some(thumb.clone()),
        });

        app.apply_art_allocation(key.clone(), ArtLayer::Thumb, Ok(fake_allocation(&thumb)));
        assert!(app.now_art_allocation.is_some());

        // A stale key from an earlier track must not overwrite anything.
        app.apply_art_allocation(
            ("/nonexistent/v1vid-art/old.jpg".into(), 0, 0),
            ArtLayer::Thumb,
            Ok(fake_allocation(&thumb)),
        );
        assert!(app.now_art_allocation.is_some());

        // Replacing the cover releases the previous track's pin.
        let next_key = ("/nonexistent/v1vid-art/next.jpg".into(), 0, 0);
        app.art_requested = Some(next_key.clone());
        let _ = app.apply_art(ArtResult {
            key: next_key,
            palette: palette::fallback(),
            frost: None,
            bar_frost: None,
            thumb: None,
        });
        assert!(app.now_art_allocation.is_none());
        assert!(app.frost_allocation.is_none());
        assert!(app.bar_frost_allocation.is_none());
        assert!(app.now_art.is_none());
    }
}

#[cfg(test)]
mod handle_identity {
    use iced::widget::image::Handle;

    #[test]
    fn cloned_handle_keeps_its_cache_id() {
        let path = "/home/x/.cache/v1vid/cover.jpg";

        // Two independent builds of the same path already agree, which is why
        // the renderer cache works at all.
        assert_eq!(Handle::from_path(path).id(), Handle::from_path(path).id());

        // And a clone keeps that id, so the per-frame clone can never miss.
        let cached = Handle::from_path(path);
        assert_eq!(cached.clone().id(), cached.id());

        // Different paths stay distinct.
        assert_ne!(
            Handle::from_path("/a.jpg").id(),
            Handle::from_path("/b.jpg").id()
        );
    }
}
