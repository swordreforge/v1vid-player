//! Settings-page actions: persisting UI-only preferences.

use iced::Task;
#[cfg(target_os = "linux")]
use iced_exwlshell::actions::{
    ExWlShellCustomAction, ExWlShellCustomActionWithId, InputRegion, RegionActionCB,
};

use v1vid_core::api;
use v1vid_core::model::{AudioMode, DsdMode, NoticeLevel};
use v1vid_core::variant::QualityPreference;

use crate::app::{
    App, DeviceUpdate, MAX_BAR_BLUR, MAX_SAFE_INSET, Message, TextScale, View, WindowMode,
    save_bar_blur, save_bar_hint, save_default_view, save_font_family, save_frost,
    save_natural_scroll, save_quality_preference, save_safe_inset, save_text_scale,
    save_window_mode,
};
use crate::typography;

/// Height of the toolbar's hidden hairline in `view/shell.rs::floating_bar`.
/// It is the only part of the bar that takes input while the toolbar is hidden.
#[cfg(target_os = "linux")]
const TOOLBAR_HAIRLINE: i32 = 3;

fn audio_mode_label(mode: AudioMode) -> &'static str {
    match mode {
        AudioMode::Fixed48 => "固定 48 kHz",
        AudioMode::Follow => "跟随采样率",
        AudioMode::Bitperfect => "bit-perfect",
    }
}

fn quality_preference_label(preference: QualityPreference) -> &'static str {
    match preference {
        QualityPreference::LosslessFirst => "无损优先",
        QualityPreference::BitrateFirst => "高码率优先",
    }
}

fn dsd_mode_label(mode: DsdMode) -> &'static str {
    match mode {
        DsdMode::Auto => "自动",
        DsdMode::Pcm => "PCM",
        DsdMode::Native => "原生 DSD",
        DsdMode::Dop => "DoP",
    }
}

impl App {
    /// Changes how the output rate is chosen (and whether the DSP path is
    /// bypassed). The daemon owns the setting, so it is persisted there.
    pub(crate) fn set_audio_mode(&mut self, mode: AudioMode) -> Task<Message> {
        self.player.audio_mode = mode;
        self.set_status(format!("输出质量：{}", audio_mode_label(mode)));

        crate::background::task(
            move || match api::player_audio_mode(mode) {
                Ok(()) => DeviceUpdate {
                    status: Some(format!("输出质量：{}", audio_mode_label(mode))),
                    ..DeviceUpdate::default()
                },
                Err(error) => DeviceUpdate {
                    status: Some(format!("输出质量：{error}")),
                    status_level: Some(NoticeLevel::Error),
                    ..DeviceUpdate::default()
                },
            },
            Message::DeviceChanged,
        )
    }

    /// Stores the default quality preference used when a logical song has
    /// several quality variants. Per-song album choices still override it.
    pub(crate) fn set_quality_preference(&mut self, preference: QualityPreference) {
        save_quality_preference(preference);
        self.quality_pref = preference;
        self.set_status(format!(
            "音质优先：{}",
            quality_preference_label(preference)
        ));
    }

    pub(crate) fn cycle_quality_preference(&mut self) {
        self.set_quality_preference(self.quality_pref.next());
    }

    /// Chooses how DSD sources reach the output. The toolbar's DSD button and
    /// this page read the same daemon state, so only one of them needs to write
    /// it; the other picks it up on the next poll.
    pub(crate) fn set_dsd_mode(&mut self, mode: DsdMode) -> Task<Message> {
        self.player.dsd_mode = mode;
        self.set_status(format!("DSD 输出：{}", dsd_mode_label(mode)));

        crate::background::task(
            move || match api::player_dsd(mode) {
                Ok(()) => DeviceUpdate {
                    status: Some(format!("DSD 输出：{}", dsd_mode_label(mode))),
                    ..DeviceUpdate::default()
                },
                Err(error) => DeviceUpdate {
                    status: Some(format!("DSD 输出：{error}")),
                    status_level: Some(NoticeLevel::Error),
                    ..DeviceUpdate::default()
                },
            },
            Message::DeviceChanged,
        )
    }

    /// Sets the ceiling the native DSD path may use.
    ///
    /// The daemon validates the value (only the multiples of 44.1 kHz the
    /// readers accept), so an invalid one is reported instead of clamped.
    pub(crate) fn set_dsd_max(&mut self, max: u32) -> Task<Message> {
        self.player.dsd_max = max;
        self.set_status(format!("native DSD 上限：DSD{max}"));

        crate::background::task(
            move || match api::player_dsd_max(Some(max)) {
                Ok(applied) => DeviceUpdate {
                    status: Some(format!("native DSD 上限：DSD{applied}")),
                    ..DeviceUpdate::default()
                },
                Err(error) => DeviceUpdate {
                    status: Some(format!("native DSD 上限：{error}")),
                    status_level: Some(NoticeLevel::Error),
                    ..DeviceUpdate::default()
                },
            },
            Message::DeviceChanged,
        )
    }

    /// Enables the down-converted passthrough path.
    pub(crate) fn set_dsd_convert(&mut self, enabled: bool) -> Task<Message> {
        self.player.dsd_convert = enabled;
        self.set_status(format!("降率直通：{}", if enabled { "开" } else { "关" }));

        crate::background::task(
            move || match api::player_dsd_convert(enabled) {
                Ok(()) => DeviceUpdate {
                    status: Some(format!("降率直通：{}", if enabled { "开" } else { "关" })),
                    ..DeviceUpdate::default()
                },
                Err(error) => DeviceUpdate {
                    status: Some(format!("降率直通：{error}")),
                    status_level: Some(NoticeLevel::Error),
                    ..DeviceUpdate::default()
                },
            },
            Message::DeviceChanged,
        )
    }

    /// Stores the cold-start page. `None` restores "follow the last page".
    pub(crate) fn set_default_view(&mut self, view: Option<View>) {
        save_default_view(view);
        self.default_view = view;
        self.set_status(match view {
            Some(view) => format!("冷启动页面：{}", view.label()),
            None => "冷启动页面：跟上次一样".into(),
        });
    }

    /// Stores the wheel gesture direction; the wall and lyric handlers read it
    /// through `scroll_sign` on the next wheel event.
    pub(crate) fn set_natural_scroll(&mut self, enabled: bool) {
        save_natural_scroll(enabled);
        self.natural_scroll = enabled;
        self.set_status(if enabled {
            "滚动手势：自然".into()
        } else {
            "滚动手势：传统".into()
        });
    }

    /// Turns the blurred cover behind the player page on or off.
    pub(crate) fn set_frost(&mut self, enabled: bool) {
        save_frost(enabled);
        self.frost_enabled = enabled;
        self.set_status(if enabled {
            "封面模糊：开".into()
        } else {
            "封面模糊：关".into()
        });
    }

    /// Top bar blur radius while the slider is being dragged. Nothing is
    /// written and no image is rebuilt here: the radius is part of the art
    /// key, so applying it live would blur and cache a backdrop per step.
    pub(crate) fn set_bar_blur(&mut self, radius: f32) {
        self.bar_blur_pending = Some(radius.clamp(0.0, MAX_BAR_BLUR as f32).round() as u32);
    }

    /// Commits the bar blur after the slider is released. Clearing the prepared
    /// cover makes the next update rebuild the backdrop at the new radius.
    pub(crate) fn commit_bar_blur(&mut self) {
        let Some(radius) = self.bar_blur_pending.take() else {
            return;
        };
        if radius == self.bar_blur {
            return;
        }

        self.bar_blur = radius;
        save_bar_blur(radius);
        self.palette_for = None;
        self.art_requested = None;
        self.set_status(if radius == 0 {
            "顶栏模糊：关".into()
        } else {
            format!("顶栏模糊：{radius}px")
        });
    }

    /// Sets the height reserved for the compositor bar in wallpaper mode.
    ///
    /// The input region places its hairline at this offset, so it is rebuilt;
    /// otherwise the strip that receives clicks would stay where it was.
    pub(crate) fn set_safe_inset(&mut self, inset: f32) -> Task<Message> {
        let inset = inset.clamp(0.0, MAX_SAFE_INSET);
        save_safe_inset(inset);
        self.safe_inset = inset;
        #[cfg(windows)]
        if let Some(host) = &self.wallpaper_host {
            host.set_safe_inset(inset);
        }
        self.set_status(format!("安全区高度：{inset:.0}px"));
        self.wallpaper_input_task()
    }

    /// Turns the collapsed bar's accent hairline on or off.
    ///
    /// The bar keeps its height either way, since that strip is the pointer's
    /// target for revealing it.
    pub(crate) fn set_bar_hint(&mut self, enabled: bool) {
        save_bar_hint(enabled);
        self.bar_hint = enabled;
        self.set_status(if enabled {
            "顶栏提示线：开".into()
        } else {
            "顶栏提示线：关".into()
        });
    }

    /// Reads the settings fields the daemon owns on a worker when the page
    /// opens, so entering the page cannot block on a slow socket.
    pub(crate) fn request_settings_load(&mut self) -> Task<Message> {
        crate::background::task(
            || crate::app::SettingsSnapshot {
                meting_url: api::lyrics_meting().unwrap_or_default(),
                roots: api::library_roots().ok(),
                strict_covers: api::library_covers().ok(),
            },
            Message::SettingsLoaded,
        )
    }

    pub(crate) fn apply_settings_loaded(&mut self, snapshot: crate::app::SettingsSnapshot) {
        self.meting_url = snapshot.meting_url;
        if let Some(roots) = snapshot.roots {
            self.music_roots = roots;
        }
        if let Some(strict) = snapshot.strict_covers {
            self.strict_covers = strict;
        }
    }

    /// Saves the typed endpoint. The daemon reads it per lookup, so the next
    /// track that misses locally uses the new value without a restart.
    pub(crate) fn commit_meting_url(&mut self) {
        let url = self.meting_url.trim().to_string();

        match api::lyrics_meting_set(&url) {
            Ok(()) => {
                self.meting_url = url.clone();
                self.set_status(if url.is_empty() {
                    "歌词兜底：关".into()
                } else {
                    format!("歌词兜底：{url}")
                });
            }
            Err(error) => self.note_error("歌词兜底保存失败", error),
        }
    }

    /// Adds the typed directory, saves it and starts a scan. The daemon rejects
    /// paths that are not directories, so a typo never enters `config.json`.
    pub(crate) fn add_root(&mut self) {
        let path = self.root_draft.trim().to_string();
        if path.is_empty() {
            self.set_status_level(NoticeLevel::Warn, "曲库目录：请先填写路径".into());
            return;
        }

        match api::library_roots_add(&path) {
            Ok(roots) => {
                self.music_roots = roots;
                self.root_draft.clear();
                self.set_status(format!("曲库目录：已添加 {path}，正在扫描"));
            }
            Err(error) => self.note_error("添加曲库目录失败", error),
        }
    }

    /// Persists the strict cover policy. `cover_path` is written at index
    /// time, so the daemon rescans and existing rows stop showing a borrowed
    /// cover. The status line only promises a rescan when the value changed.
    pub(crate) fn set_strict_covers(&mut self, enabled: bool) {
        let changed = self.strict_covers != enabled;
        match api::library_covers_set(enabled) {
            Ok(strict) => {
                self.strict_covers = strict;
                let label = if strict { "开" } else { "关" };
                self.set_status(if changed {
                    format!("封面严格模式：{label}，正在重新扫描曲库")
                } else {
                    format!("封面严格模式：{label}")
                });
            }
            Err(error) => self.note_error("封面严格模式保存失败", error),
        }
    }

    /// Stops scanning a root. Indexed tracks stay in the library.
    pub(crate) fn remove_root(&mut self, path: &str) {
        match api::library_roots_remove(path) {
            Ok(roots) => {
                self.music_roots = roots;
                self.set_status(format!("曲库目录：已移除 {path}"));
            }
            Err(error) => self.note_error("移除曲库目录失败", error),
        }
    }

    /// Asks the running window for its HWND once, so the Windows wallpaper host
    /// can parent it behind the desktop icons. The first tick is the earliest
    /// point where the window exists.
    #[cfg(windows)]
    pub(crate) fn request_wallpaper_attach(&mut self) -> Task<Message> {
        if self.window_mode != WindowMode::Wallpaper || self.wallpaper_requested {
            return Task::none();
        }
        self.wallpaper_requested = true;
        iced::window::oldest()
            .and_then(iced::window::raw_id::<Message>)
            .map(Message::WallpaperWindow)
    }

    /// `-1.0` when the custom gestures should follow the fingers.
    pub(crate) fn scroll_sign(&self) -> f32 {
        if self.natural_scroll { -1.0 } else { 1.0 }
    }

    /// Stores and applies the UI font. Every text widget reads
    /// `typography::ui_font` when it is built, so the next frame uses it.
    pub(crate) fn set_font(&mut self, family: Option<String>) {
        save_font_family(family.as_deref());
        typography::set_ui_font(family.as_deref());
        self.eq_editor.cache.clear();
        self.font_family = family;

        self.set_status(match self.font_family.as_deref() {
            Some(name) => format!("字体：{name}"),
            None => "字体：跟随系统".into(),
        });
    }

    /// Applies the text scale to the running window as well as to the next one.
    pub(crate) fn set_text_scale(&mut self, scale: TextScale) {
        save_text_scale(scale);
        self.text_scale = scale;
        self.set_status(format!("字号：{}", scale.label()));
    }

    /// Stores the main-window presentation and asks the daemon to respawn the
    /// UI, which is where the mode is applied. The lyric overlay keeps its own
    /// layer setting.
    pub(crate) fn set_window_mode(&mut self, mode: WindowMode) {
        save_window_mode(mode);
        self.window_mode = mode;
        self.set_status(format!("显示模式：{}（正在重启界面…）", mode.label()));

        let surface = match mode {
            WindowMode::Window => "window",
            WindowMode::Wallpaper => "wallpaper",
        };
        if let Err(error) = api::frontend_request_surface(surface) {
            self.note_error("显示模式", error);
        }
    }

    /// Whether the wallpaper surface is showing only the toolbar over the
    /// desktop. Ignored outside wallpaper mode, so a stale page never hides a
    /// normal window.
    pub(crate) fn wallpaper_disguised(&self) -> bool {
        self.window_mode == WindowMode::Wallpaper && self.view == View::Wallpaper
    }

    /// Re-applies the input region when the toolbar's hover state changes,
    /// which only matters while disguised.
    pub(crate) fn sync_wallpaper_input(&self) -> Task<Message> {
        if self.wallpaper_disguised() {
            self.wallpaper_input_task()
        } else {
            Task::none()
        }
    }

    /// Input region of the wallpaper surface. Normally the whole surface takes
    /// input. While disguised, only the toolbar's hairline does, so clicks reach
    /// the desktop; once the toolbar is revealed the whole surface takes input,
    /// because the bar's height comes from layout and a fixed rectangle would
    /// drift out of sync with it.
    pub(crate) fn wallpaper_input_task(&self) -> Task<Message> {
        #[cfg(not(target_os = "linux"))]
        {
            let _ = self;
            Task::none()
        }

        #[cfg(target_os = "linux")]
        {
            if self.window_mode != WindowMode::Wallpaper {
                return Task::none();
            }

            let restricted = self.wallpaper_disguised() && self.bar_hover.is_none();
            let top_inset = self.safe_inset as i32;
            let action = ExWlShellCustomAction::SetInputRegion(RegionActionCB::new(
                move |region: &mut InputRegion| {
                    let (width, height) = region.surface_size();
                    let (width, height) = (width as i32, height as i32);
                    let _ = if restricted {
                        region.add(0, top_inset, width, TOOLBAR_HAIRLINE)
                    } else {
                        region.add(0, 0, width, height)
                    };
                },
            ));

            Task::done(Message::ShellAction(ExWlShellCustomActionWithId::new(
                None, action,
            )))
        }
    }

    /// Asks the daemon to respawn the UI and the lyrics overlay; the supervisor
    /// owns that lifecycle.
    pub(crate) fn restart_ui(&mut self) {
        match api::frontend_set(None, None, true, true) {
            Ok(()) => self.set_status("正在重启界面…".into()),
            Err(error) => self.note_error("重启界面", error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::FontEntry;
    use crate::app::update::update;

    #[test]
    fn startup_does_not_enumerate_fonts() {
        let app = App::default();

        assert!(!app.fonts_requested);
        assert!(app.font_families.is_empty());
    }

    #[test]
    fn font_list_is_applied_when_it_arrives() {
        let mut app = App::default();
        let _ = app.ensure_fonts();
        assert!(app.fonts_requested);
        assert!(!app.fonts_loaded);

        let families = vec![FontEntry {
            name: "Test Sans".to_string(),
            font: iced::Font::DEFAULT,
        }];
        let _ = update(&mut app, Message::FontsReady(families));

        assert!(app.fonts_loaded);
        assert_eq!(app.font_families.len(), 1);
    }
}
