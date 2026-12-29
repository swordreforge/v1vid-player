use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use iced::widget::canvas;
use iced::widget::image::Handle as ImageHandle;
use iced::{Animation, Task, Theme};

use v1vid_core::api::{
    AudioTestMode, AudioTestQuery, AudioTestReportPage, AudioTestStatus, LibrarySnapshot,
    MetadataInventory, MetadataPlan, MetadataStatus, OrganizePlan, OrganizeStatus,
    PlaylistSnapshot, SinkInfo, SlimKind, SlimPlan, SlimPurgePlan, SlimQuarantineList, SlimResult,
    SlimStatus, VocalSnapshot,
};
use v1vid_core::dac::DacStatus;
use v1vid_core::lyrics::LyricDoc;
use v1vid_core::model::{NoticeLevel, PlayerState};
use v1vid_core::variant::{QualityPreference, SongKey};
use v1vid_core::vocal::VocalStatus;

use crate::app::ipc_queue::{ControlCommand, EqCommand, PendingQueue, SpatialCommand};
use crate::library::{AlbumGroup, VocalFilter, WallEffect, WallFacet};
use crate::palette::CoverPalette;
use crate::stage::StageState;
use crate::typography;
use crate::ui_theme::{self, ResolvedTheme};
use crate::watermark::{self, WatermarkConfig, WatermarkImage};

pub(crate) use crate::typography::{FontEntry, TextScale};

pub(crate) mod capture;
mod eq;
mod format;
mod glsl_highlight;
mod ipc_queue;
mod message;
#[cfg(test)]
mod perf;
mod prefs;
mod services;
mod shader_edit;
mod spatial;
mod subscription;
mod theme;
mod types;
mod update;
mod view;

pub(crate) use eq::EqEditor;
pub(crate) use format::{TransportLabels, format_ms, format_ms_into};
pub use message::{
    EqMessage, Message, ShaderEditMessage, SpatialMessage, StageMessage, WatermarkMessage,
};
pub(crate) use prefs::{
    MAX_BAR_BLUR, MAX_SAFE_INSET, load_font_family, save_bar_blur, save_bar_hint,
    save_default_view, save_eq_section, save_font_family, save_frost, save_natural_scroll,
    save_quality_preference, save_safe_inset, save_text_scale, save_view, save_window_mode,
};
// The desktop lyrics overlay is Linux-only; these helpers are only used there
// (the stamp is also exercised by unit tests on every target).
use crate::app::services::VocalDerived;
#[cfg(target_os = "linux")]
pub(crate) use prefs::{PrefsStamp, load_text_scale, ui_stamp};
pub(crate) use shader_edit::{ShaderEditor, ShaderPass};
pub(crate) use spatial::SpatialEditor;
pub(crate) use types::{
    AudioTestPickerMode, BarSide, DacField, DeviceUpdate, DrawerTab, EqSection, SettingsSnapshot,
    ToolsTab, View, WallArt, WallInfo, WindowMode,
};
pub use types::{BackgroundDraft, StageNumberDraft};
pub(crate) use v1vid_core::api::PlaylistSummary;

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    // Wallpaper mode needs a layer-shell surface on Linux and the WorkerW host
    // on Windows. Other platforms always open a normal window.
    #[cfg(any(target_os = "linux", windows))]
    let mode = prefs::launch_window_mode();
    #[cfg(not(any(target_os = "linux", windows)))]
    let mode = WindowMode::Window;
    // A tray-requested surface becomes the preference too, so a later manual
    // start matches what the user last chose.
    if std::env::var_os("V1VID_SURFACE").is_some() {
        prefs::save_window_mode(mode);
    }
    // Tell the tray what is actually on screen; a failed send just means no
    // daemon is listening, and the window still opens.
    let surface = match mode {
        WindowMode::Window => "window",
        WindowMode::Wallpaper => "wallpaper",
    };
    let _ = v1vid_core::api::frontend_report_surface(surface);

    match mode {
        WindowMode::Window => run_window().map_err(Into::into),
        #[cfg(any(target_os = "linux", windows))]
        WindowMode::Wallpaper => run_wallpaper().map_err(Into::into),
        #[cfg(not(any(target_os = "linux", windows)))]
        WindowMode::Wallpaper => run_window().map_err(Into::into),
    }
}

/// Normal toplevel window: the default mode.
fn run_window() -> iced::Result {
    // The window itself is blurred by the compositor behind a translucent
    // theme background, which is what produces the frosted look. On Wayland the
    // blur comes from `org_kde_kwin_blur_manager`, so a compositor that does not
    // implement it simply shows a translucent window instead.
    // Wayland derives the app-id from here; an empty one makes compositor
    // window rules (blur, opacity, floating) impossible to match.
    #[cfg(target_os = "linux")]
    let platform = iced::window::settings::PlatformSpecific {
        application_id: "v1vid".to_string(),
        ..iced::window::settings::PlatformSpecific::default()
    };
    #[cfg(not(target_os = "linux"))]
    let platform = iced::window::settings::PlatformSpecific::default();

    let window = iced::window::Settings {
        size: iced::Size::new(1100.0, 720.0),
        transparent: true,
        blur: true,
        // Wayland uses the app id, but X11 needs `_NET_WM_ICON` and Windows
        // needs the window class icon; iced has no default for either.
        icon: crate::window_icon::window_icon(),
        platform_specific: platform,
        ..iced::window::Settings::default()
    };

    let default_font = typography::font(load_font_family().as_deref());

    iced::application(App::default, update::update, view::view)
        .title("v1vid")
        .default_font(default_font)
        .theme(|state: &App| state.theme())
        .subscription(subscription::subscription)
        .window(window)
        .antialiasing(true)
        .run()
}

/// Wallpaper mode: the same main window rendered into a layer-shell background
/// surface. It sits below normal windows, receives on-demand keyboard focus and
/// keeps the namespace "v1vid" so niri layer rules can match it.
#[cfg(target_os = "linux")]
fn run_wallpaper() -> iced_exwlshell::Result {
    use iced_exwlshell::reexport::{Anchor, KeyboardInteractivity, Layer};
    use iced_exwlshell::settings::{
        ExWlSettings, LayerShellSettings, LayerSize, Margin, StartMode,
    };

    let default_font = typography::font(load_font_family().as_deref());

    iced_exwlshell::layershell::application(App::default, "v1vid", update::update, view::view)
        .theme(|state: &App| state.theme())
        .style(|state: &App, theme: &Theme| {
            use iced::theme::Base as _;

            // Disguised, the window clears to transparent so the wallpaper
            // below shows through; otherwise it paints the theme background.
            let mut appearance = theme.base();
            if state.wallpaper_disguised() {
                appearance.background_color = iced::Color::TRANSPARENT;
            }
            appearance
        })
        .subscription(subscription::subscription)
        .default_font(default_font)
        .antialiasing(true)
        .wl_settings(ExWlSettings {
            layer_settings: LayerShellSettings {
                anchor: Anchor::all(),
                // Match the reference wallpaper implementation: bottom layer,
                // negative exclusive zone so panels do not shrink the surface.
                layer: Layer::Bottom,
                exclusive_zone: -1,
                size: LayerSize::FILL,
                margin: Margin::default(),
                keyboard_interactivity: KeyboardInteractivity::OnDemand,
                start_mode: StartMode::Active,
                events_transparent: false,
                ..Default::default()
            },
            ..Default::default()
        })
        .run()
}

/// Wallpaper mode on Windows: the same app in a hidden borderless window that
/// `wallpaper::attach` parents behind the desktop icons once the first tick has
/// the HWND. wgpu must stay on DX12; 24H2's Progman has no redirection bitmap
/// for an OpenGL swapchain.
#[cfg(windows)]
fn run_wallpaper() -> iced::Result {
    let default_font = typography::font(load_font_family().as_deref());
    let window = iced::window::Settings {
        size: iced::Size::new(1100.0, 720.0),
        transparent: true,
        decorations: false,
        visible: false,
        ..Default::default()
    };

    iced::application(App::default, update::update, view::view)
        .title("v1vid")
        .default_font(default_font)
        .theme(|state: &App| state.theme())
        .style(|state: &App, theme: &Theme| {
            use iced::theme::Base as _;

            // Disguised, clear to transparent so the desktop wallpaper below
            // the icons shows through. This needs the DirectComposition
            // presentation path; an ordinary HWND surface is opaque.
            let mut appearance = theme.base();
            if state.wallpaper_disguised() {
                appearance.background_color = iced::Color::TRANSPARENT;
            }
            appearance
        })
        .subscription(subscription::subscription)
        .window(window)
        .antialiasing(true)
        .run()
}

impl App {
    /// Scales a base text size by the settings-page choice.
    pub(crate) fn px(&self, size: f32) -> f32 {
        typography::scaled(size, self.text_scale)
    }

    /// Extra top inset for all chrome that touches the top edge.
    /// The layer surface ignores the compositor bar's exclusive zone (so it can
    /// fill the output), which also means the bar's click region covers the top
    /// of the surface. This inset keeps the chrome clear of it.
    pub(crate) fn safe_top_inset(&self) -> f32 {
        if self.window_mode == WindowMode::Wallpaper {
            self.safe_inset
        } else {
            0.0
        }
    }

    /// Starts reading the installed families the first time the settings page
    /// needs them. The result arrives as `Message::FontsReady`.
    pub(crate) fn ensure_fonts(&mut self) -> Task<Message> {
        if self.fonts_requested {
            return Task::none();
        }

        self.fonts_requested = true;
        Task::run(typography::spawn_font_entries(), Message::FontsReady)
    }

    /// Preview font for a family name, falling back to the default font when
    /// the family is no longer installed.
    pub(crate) fn font_for(&self, name: &str) -> iced::Font {
        self.font_families
            .iter()
            .find(|entry| entry.name == name)
            .map(|entry| entry.font)
            .unwrap_or(iced::Font::DEFAULT)
    }
}

impl App {
    /// Routes one message, exactly as the window loop does.
    ///
    /// Public so an integration test can drive the real panel actions - create
    /// a scene, switch the background, undo - without a compositor. The window
    /// itself goes through the same function.
    pub fn update(&mut self, message: Message) -> Task<Message> {
        update::update(self, message)
    }
}

impl Default for App {
    fn default() -> Self {
        // Parse `ui.json` once for all startup fields: the old path opened and
        // parsed the same file once per preference.
        let prefs = prefs::PrefsSnapshot::read();
        let (idle, idle_source) = theme::resolve_idle_palette(prefs.last_palette());
        let font_family = prefs.font_family();
        typography::set_ui_font(font_family.as_deref());
        let last_cover = prefs.last_cover();
        let scene_path = prefs.stage_scene();
        // Resolved once so the editor can compare it with the scene list,
        // which `read_dir` returns as absolute paths.
        let scene_path = scene_path
            .as_deref()
            .map(crate::stage::scene::Scene::resolve_path);
        let stage_loaded_text = scene_path
            .as_deref()
            .and_then(|path| std::fs::read_to_string(path).ok());
        let (stage, mut stage_notice) = crate::stage::load_scene(scene_path.as_deref());
        let shader = match crate::stage::compile_background(stage.scene()) {
            Ok(shader) => shader,
            Err(error) => {
                eprintln!("v1vid: stage shader: {error}");
                stage_notice = Some(format!("着色器加载失败：{error}"));
                None
            }
        };

        // Wallpaper mode needs a layer-shell surface on Linux or the WorkerW
        // host on Windows; elsewhere it is always `Window`, even if a stale
        // `ui.json` says otherwise.
        #[cfg(any(target_os = "linux", windows))]
        let window_mode = prefs.launch_window_mode();
        #[cfg(not(any(target_os = "linux", windows)))]
        let window_mode = WindowMode::Window;

        // A software DX12 adapter cannot create the composition swap chain
        // that gives a WorkerW child per-pixel alpha, so the wallpaper is
        // painted by the UI instead. Hardware adapters keep the live view.
        #[cfg(windows)]
        let wallpaper_background =
            if window_mode == WindowMode::Wallpaper && crate::software_adapter() {
                crate::wallpaper::background_image().map(ImageHandle::from_path)
            } else {
                None
            };
        #[cfg(not(windows))]
        let wallpaper_background = None;

        // A missing or broken theme must not stop the window: the built-in
        // cover palette stays in use and the settings page shows why the file
        // was refused.
        let eq_section = prefs.eq_section();
        let (ui_theme, ui_theme_error) = match prefs.ui_theme() {
            Some(name) => match ui_theme::load(&name) {
                Ok(theme) => (Some(theme), None),
                Err(error) => {
                    eprintln!("v1vid: ui theme: {error}");
                    (None, Some(error))
                }
            },
            None => (None, None),
        };
        let ui_theme_files = ui_theme::list();

        let watermark = prefs.watermark();
        let watermark_draft = watermark.clone();
        let watermark_font = typography::watermark_font(watermark.font.as_deref());
        let (watermark_images, watermark_notice) = watermark::load_images(&watermark);

        let mut app = Self {
            tracks: Arc::new(LibrarySnapshot::default()),
            library_revision: 0,
            quality_labels: HashMap::new(),
            duration_labels: HashMap::new(),
            transport: TransportLabels::default(),
            library_summary: "0 首 · 0 专辑".into(),
            search_summary: "0 个专辑".into(),
            data_dir: v1vid_core::paths::data_dir(),
            selected: None,
            player: PlayerState {
                loudness_amount: 1.0,
                dsd_max: v1vid_core::model::DSD_MAX_DEFAULT,
                ..Default::default()
            },
            lyrics: None,
            lyrics_for: None,
            status: String::new(),
            status_level: NoticeLevel::Info,
            query: String::new(),
            loaded: false,
            seeking: false,
            seek_position: 0.0,
            loudness_amount_pending: None,
            palette: None,
            palette_for: None,
            idle: Some(idle),
            idle_source,
            last_cover,
            art_requested: None,
            art_checked_at: None,
            now_art: None,
            frost: None,
            bar_frost: None,
            now_art_allocation: None,
            frost_allocation: None,
            bar_frost_allocation: None,
            album_art_allocation: None,
            album_art_requested: None,
            bar_blur: prefs.bar_blur(),
            bar_blur_pending: None,
            theme: None,
            ui_theme,
            ui_theme_error,
            ui_theme_files,
            watermark,
            watermark_draft,
            watermark_cache: canvas::Cache::default(),
            watermark_font,
            watermark_images,
            watermark_notice,
            view: prefs.startup_view(window_mode),
            eq_editor: EqEditor::default(),
            eq_section,
            spatial_editor: SpatialEditor::default(),
            stage,
            stage_notice,
            shader,
            stage_channels: None,
            stage_editor: false,
            stage_editor_error: None,
            stage_scene: scene_path,
            stage_loaded_text,
            stage_undo: Vec::new(),
            stage_redo: Vec::new(),
            stage_scenes: Vec::new(),
            stage_scene_delete: None,
            stage_new_scene: String::new(),
            stage_element_delete: None,
            stage_issues: None,
            stage_background_draft: None,
            stage_number: None,
            stage_image_draft: None,
            shader_edit: None,
            shader_scale: prefs.shader_scale(),
            image_scale: prefs.image_scale(),
            auto_scale: prefs.auto_scale(),
            stage_auto_scale: prefs.shader_scale(),
            stage_frame_ema: 0.0,
            stage_last_frame: None,
            stage_scale_changed: None,
            stage_scale_ceiling: prefs.shader_scale(),
            stage_last_raise: None,
            loudness: 0.0,
            default_view: prefs.default_view(),
            natural_scroll: prefs.natural_scroll(),
            frost_enabled: prefs.frost(),
            safe_inset: prefs.safe_inset(),
            bar_hint: prefs.bar_hint(),
            text_scale: prefs.text_scale(),
            font_family,
            font_query: String::new(),
            about_query: String::new(),
            about_groups: crate::app::view::about::groups_for_query(""),
            about_expanded: Vec::new(),
            font_families: Vec::new(),
            fonts_requested: false,
            fonts_loaded: false,
            device_refreshing: false,
            scan_generation: None,
            scan_polled_at: None,
            scan_running: false,
            scan_poll_in_flight: false,
            library_refresh_in_flight: false,
            library_refresh_pending: false,
            player_poll_in_flight: false,
            player_poll_pending: false,
            lyrics_pending_for: None,
            lyrics_retry_at: None,
            lyrics_settled: false,
            queue_polled_at: None,
            queue_poll_in_flight: false,
            queue_poll_pending: false,
            playlists_poll_in_flight: false,
            playlists_poll_pending: false,
            control_queue: PendingQueue::default(),
            eq_queue: PendingQueue::default(),
            spatial_queue: PendingQueue::default(),
            pending_tasks: Vec::new(),
            daemon_online: false,
            window_mode,
            wallpaper_background,
            #[cfg(windows)]
            wallpaper_host: None,
            #[cfg(windows)]
            wallpaper_requested: false,
            dac: None,
            sinks: Vec::new(),
            balance_drag: None,
            expanded_albums: HashSet::new(),
            window_width: 1100.0,
            window_height: 720.0,
            lyrics_browse: 0.0,
            lyrics_browse_at: None,
            lyric_hover: None,
            meting_url: String::new(),
            strict_covers: true,
            music_roots: Vec::new(),
            root_draft: String::new(),
            wall_thumbs: HashMap::new(),
            wall_requested: HashSet::new(),
            wall_warm: HashSet::new(),
            wall_warm_dirty: false,
            wall_tracks_seen: usize::MAX,
            wall_facet: prefs.wall_facet(),
            wall_effect: prefs.wall_effect(),
            quality_pref: prefs.quality_preference(),
            vocal_snapshot: Arc::new(VocalSnapshot::default()),
            vocal_derived: VocalDerived::default(),
            tools_tab: ToolsTab::Overview,
            correction_open: false,
            vocal_filter: VocalFilter::All,
            vocal_supported: None,
            vocal_error: None,
            vocal_status: VocalStatus::default(),
            vocal_running: false,
            vocal_starting: false,
            vocal_cancelling: false,
            vocal_refresh_in_flight: false,
            vocal_refresh_pending: false,
            vocal_status_in_flight: false,
            vocal_status_polled_at: None,
            organize_plan: None,
            organize_status: OrganizeStatus::default(),
            organize_supported: None,
            organize_error: None,
            organize_planning: false,
            organize_action_in_flight: false,
            organize_status_in_flight: false,
            organize_status_polled_at: None,
            organize_running: false,
            organize_rollback_armed: false,
            organize_archive_armed: false,
            organize_archive_in_flight: false,
            metadata_online: false,
            metadata_sidecar: false,
            metadata_inventory: None,
            metadata_inventory_in_flight: false,
            metadata_plan: None,
            metadata_status: MetadataStatus::default(),
            metadata_supported: None,
            metadata_error: None,
            metadata_status_error: None,
            metadata_planning: false,
            metadata_action_in_flight: false,
            metadata_status_in_flight: false,
            metadata_status_polled_at: None,
            metadata_running: false,
            metadata_rollback_armed: false,
            metadata_archive_armed: false,
            metadata_archive_in_flight: false,
            slim_fingerprint: true,
            slim_quality_preference: "lossless".into(),
            slim_preserve_album_entry: false,
            slim_result: None,
            slim_result_in_flight: false,
            slim_open_category: None,
            slim_plan: None,
            slim_status: SlimStatus::default(),
            slim_supported: None,
            slim_error: None,
            slim_status_error: None,
            slim_starting: false,
            slim_planning: false,
            slim_action_in_flight: false,
            slim_status_in_flight: false,
            slim_discard_status_read: false,
            slim_status_polled_at: None,
            slim_running: false,
            slim_cancel_in_flight: false,
            slim_active_operation: None,
            slim_rollback_armed: false,
            slim_selected: BTreeSet::new(),
            slim_group_keepers: BTreeMap::new(),
            slim_quarantine: None,
            slim_quarantine_error: None,
            slim_quarantine_in_flight: false,
            slim_quarantine_supported: None,
            slim_purge_plan: None,
            slim_purge_planning: false,
            slim_purge_armed: false,
            audio_test_status: AudioTestStatus::default(),
            audio_test_page: None,
            audio_test_query: AudioTestQuery::default(),
            audio_test_search_draft: String::new(),
            audio_test_page_in_flight_query: None,
            audio_test_page_reload_pending: false,
            audio_test_supported: None,
            audio_test_error: None,
            audio_test_status_error: None,
            audio_test_starting: false,
            audio_test_cancelling: false,
            audio_test_status_in_flight: false,
            audio_test_page_in_flight: false,
            audio_test_discard_status_read: false,
            audio_test_status_polled_at: None,
            audio_test_running: false,
            audio_test_cursor: 0,
            audio_test_chart_entry: None,
            audio_test_chart_channel: Some(0),
            audio_test_mode: AudioTestMode::Full,
            audio_test_picker: None,
            audio_test_picker_query: String::new(),
            audio_test_picker_high_rate_only: true,
            audio_test_selected_paths: BTreeSet::new(),
            audio_test_selected_albums: BTreeSet::new(),
            wall_groups: Vec::new(),
            query_lower: String::new(),
            visible_indices: Vec::new(),
            wall_placements: Vec::new(),
            wall_total_height: 0.0,
            wall_layout_width: 1100.0,
            variant_choices: HashMap::new(),
            wall_album: None,
            album_scroll_to: None,
            reference_remove_armed: None,
            reference_remove_in_flight: false,
            wall_offset: [0.0, 0.0],
            wall_size: [1.0, 1.0],
            wall_hover: None,
            wall_info: None,
            bar_hover: None,
            search_open: false,
            drawer: Animation::new(false).very_quick(),
            drawer_tab: DrawerTab::Queue,
            queue: Arc::new(LibrarySnapshot::default()),
            playlists: Vec::new(),
            open_playlist: None,
            open_playlist_entries: Arc::new(PlaylistSnapshot::default()),
            playlist_name: String::new(),
            add_picker_open: false,
            new_list_name: String::new(),
            drawer_new_open: false,
            drawer_new_name: String::new(),
            wall_press: None,
            wall_dragging: false,
            wall_moved: 0.0,
            shift_held: false,
            form_revision: 0,
            form_fingerprint: None,
        };
        app.sync_transport_labels();
        app.refresh_wall_view();
        app.refresh_stage_channels();
        app.sync_form_revision();
        app
    }
}

/// One row of the album track list at text scale 1. `view::album` lays the
/// rows out at this height and `services::library` uses the same value to
/// compute where the search jump should land.
const ALBUM_ROW_HEIGHT: f32 = 32.0;
/// Gap between album rows; matches the `spacing` in `view::album`.
const ALBUM_ROW_GAP: f32 = 2.0;
/// `scrollable` id shared by the album view and the search jump.
const ALBUM_SCROLL_ID: &str = "album-tracks";

pub struct App {
    tracks: Arc<LibrarySnapshot>,
    /// Last library revision applied; the next refresh asks for changes after
    /// it and falls back to a full snapshot when an old daemon answers 0.
    library_revision: u64,
    /// Preformatted quality badge per track path, rebuilt with the library so
    /// album/queue/playlist rows do not allocate labels on every frame.
    quality_labels: HashMap<String, String>,
    /// Preformatted durations per track path for the album rows.
    duration_labels: HashMap<String, String>,
    /// Cached labels for the toolbar's play time and queue counter.
    transport: TransportLabels,
    library_summary: String,
    search_summary: String,
    /// Resolved data directory, consulted by the shader workbench on every
    /// redraw instead of resolving the XDG path per pass.
    data_dir: PathBuf,
    selected: Option<usize>,
    player: PlayerState,
    lyrics: Option<LyricDoc>,
    lyrics_for: Option<String>,
    status: String,
    /// Severity of `status`. The top bar shows the line only for `Warn` and
    /// `Error`, so routine confirmations do not push the counts out.
    status_level: NoticeLevel,
    query: String,
    loaded: bool,
    seeking: bool,
    seek_position: f32,
    /// Loudness amount being dragged; the value is committed on release so a
    /// drag does not write `config.json` on every frame.
    loudness_amount_pending: Option<f32>,
    palette: Option<CoverPalette>,
    palette_for: Option<(String, u64, u32)>,
    /// Palette for a window with nothing playing, resolved at startup.
    idle: Option<CoverPalette>,
    /// Cover the idle window last showed; also the fallback for the stage's
    /// `cover` channels when no track is loaded.
    last_cover: Option<std::path::PathBuf>,
    /// Human-readable origin of `idle`, shown on the settings page.
    idle_source: &'static str,
    /// Cover whose art is being prepared; only this request is applied.
    art_requested: Option<(String, u64, u32)>,
    /// When the cover file's modification time was last checked. Artwork is
    /// prepared after every message, so an unthrottled check would stat the
    /// cover file on every hover, frame tick and key press.
    art_checked_at: Option<Instant>,
    /// 480px thumbnail of the current cover, for the player page.
    now_art: Option<ImageHandle>,
    frost: Option<ImageHandle>,
    /// The top bar's own backdrop; `None` when its radius is 0.
    bar_frost: Option<ImageHandle>,
    /// Texture pins for the current track's cover and frost layers. Keeping
    /// the allocations alive stops iced's image cache from dropping them
    /// between frames; they are replaced on the next cover and released when
    /// no track has a cover.
    now_art_allocation: Option<iced_runtime::image::Allocation>,
    frost_allocation: Option<iced_runtime::image::Allocation>,
    bar_frost_allocation: Option<iced_runtime::image::Allocation>,
    /// Texture pin for the open album detail page's cover. Only one album is
    /// open at a time, so this stays a single allocation.
    album_art_allocation: Option<iced_runtime::image::Allocation>,
    /// `(album key, handle)` whose allocation was requested for the open album
    /// (or failed to allocate). Guards against duplicate requests and stale
    /// results; cleared when the album page closes.
    album_art_requested: Option<(String, ImageHandle)>,
    /// Radius the bar backdrop is blurred with, in pixels of the downscaled
    /// cover. Part of the art key, so a change rebuilds the image.
    bar_blur: u32,
    /// Radius being dragged on the settings slider; applied on release, so a
    /// drag does not blur and cache a backdrop per step.
    bar_blur_pending: Option<u32>,
    theme: Option<Theme>,
    /// Selected theme file; `None` keeps the built-in cover palette.
    ui_theme: Option<ResolvedTheme>,
    /// Why the selected theme was refused, shown on the settings page.
    ui_theme_error: Option<String>,
    /// `themes/*.json` names, refreshed when the settings page asks.
    ui_theme_files: Vec<String>,
    /// Committed watermark and the settings-page draft. Sliders edit the draft
    /// and commit on release, so the canvas is not re-tessellated per step.
    watermark: WatermarkConfig,
    watermark_draft: WatermarkConfig,
    watermark_cache: canvas::Cache,
    /// Family resolved once per font change; `Font::with_name` leaks the name.
    watermark_font: iced::Font,
    watermark_images: Vec<WatermarkImage>,
    /// Why the configured image could not be read, shown in the settings page.
    watermark_notice: Option<String>,
    view: View,
    /// Equalizer editor draft, curve cache and frequency viewport.
    eq_editor: EqEditor,
    /// Which section of the EQ page (equalizer or spatial) is active.
    eq_section: EqSection,
    /// Spatial editor draft, IR status and curve caches.
    spatial_editor: SpatialEditor,
    /// Lyrics stage scene and token timeline.
    stage: StageState,
    /// Why the configured scene was not used, shown on the stage page.
    stage_notice: Option<String>,
    /// Compiled background shader, when the scene asks for one.
    shader: Option<crate::stage::shader::BackgroundShader>,
    /// Resolved shader channels for the current scene revision and cover.
    stage_channels: Option<types::StageChannelsCache>,
    /// Whether the scene picker is open on the stage page.
    stage_editor: bool,
    /// Why the last scene switch failed; kept until the next attempt so the
    /// stage itself keeps drawing the scene that was working.
    stage_editor_error: Option<String>,
    /// Scene file in use. Resolved, so it can be compared with the list.
    stage_scene: Option<std::path::PathBuf>,
    /// Scene file text at the last successful load, for external-edit checks.
    stage_loaded_text: Option<String>,
    /// Panel/workbench edits newest last; each entry holds the files before
    /// and after.
    stage_undo: Vec<types::StageUndo>,
    /// Undone edits newest last; any new edit clears it.
    stage_redo: Vec<types::StageUndo>,
    /// `.json` files under `scenes/`, refreshed when the picker opens.
    stage_scenes: Vec<std::path::PathBuf>,
    /// Element armed for deletion, as (layer, element).
    stage_element_delete: Option<(usize, usize)>,
    /// Text of the new-scene field in the picker.
    stage_new_scene: String,
    /// Scene file whose row is armed for deletion; the next press deletes it.
    stage_scene_delete: Option<std::path::PathBuf>,
    /// Result of the last scene check. `None` before the panel has checked
    /// anything, `Some([])` when the check found nothing.
    stage_issues: Option<Vec<crate::stage::StageIssue>>,
    /// Background slider preview; `None` means the scene's own values.
    stage_background_draft: Option<types::BackgroundDraft>,
    /// Numeric field being typed into; committed on Enter.
    stage_number: Option<types::StageNumberDraft>,
    /// Image-source field opened by a layer's 图片 button.
    stage_image_draft: Option<types::StageImageDraft>,
    /// Open shader workbench; `None` while it is closed.
    shader_edit: Option<ShaderEditor>,
    /// Fraction of the window the offscreen shader passes render at.
    shader_scale: f32,
    /// Fraction of the window the image pass renders at.
    image_scale: f32,
    /// Whether `shader_scale` is automatically lowered to hold the frame time.
    auto_scale: bool,
    /// Buffer scale currently in use when `auto_scale` is on.
    stage_auto_scale: f32,
    /// Smoothed frame interval in milliseconds.
    stage_frame_ema: f32,
    stage_last_frame: Option<std::time::Instant>,
    stage_scale_changed: Option<std::time::Instant>,
    /// Highest scale a raise may try. A raise that is followed by a reduction
    /// lowers this, so DRS does not oscillate every few seconds.
    stage_scale_ceiling: f32,
    stage_last_raise: Option<std::time::Instant>,
    /// Smoothed output peak, 0..1, for the stage's effect elements.
    loudness: f32,
    /// Cold-start page chosen on the settings page; `None` follows the last one.
    default_view: Option<View>,
    /// Reverse the wheel gestures handled by the app itself.
    natural_scroll: bool,
    /// Whether the player page draws the blurred cover behind its content.
    frost_enabled: bool,
    /// Height reserved for the compositor bar in wallpaper mode.
    safe_inset: f32,
    /// Whether a collapsed floating bar keeps its accent hairline.
    bar_hint: bool,
    /// Global text scale; applied to every size in `view/`.
    text_scale: TextScale,
    /// Chosen UI font family; `None` follows the system default. The same
    /// choice is in `typography::ui_font`, which every text widget reads.
    font_family: Option<String>,
    font_query: String,
    /// Filter over the third-party table on the 「关于」 page.
    about_query: String,
    /// Cached filtered/grouped table for `about_query`, recomputed only when
    /// the query changes rather than on every redraw.
    about_groups: Vec<crate::app::view::about::AboutGroup>,
    /// License groups whose text is expanded, keyed by the SPDX declaration.
    /// Collapsed by default: some of them are 373 lines.
    about_expanded: Vec<String>,
    font_families: Vec<FontEntry>,
    /// Set once the enumeration has been started; it runs at most once.
    fonts_requested: bool,
    /// Set when the enumeration has finished, even if it found nothing.
    fonts_loaded: bool,
    /// A DAC/output refresh is in flight; the page does not start another.
    device_refreshing: bool,
    /// Scan generation seen by the last poll; `None` before the first one.
    scan_generation: Option<u64>,
    scan_polled_at: Option<Instant>,
    /// A scan is running, as of the last daemon answer. Drives the toolbar
    /// button, so it is cleared when the poll stops hearing back rather than
    /// leaving the button stuck on "扫描中".
    scan_running: bool,
    /// A background `library.scan_status` request is in flight.
    scan_poll_in_flight: bool,
    /// A background `library.snapshot` refresh is in flight, plus a follow-up
    /// queued while it ran so overlapping scans cannot apply out of order.
    library_refresh_in_flight: bool,
    library_refresh_pending: bool,
    /// A background `player.state` request is in flight. Keeping the socket
    /// call off the UI thread means a stalled daemon cannot freeze a frame.
    player_poll_in_flight: bool,
    /// Another player poll was requested while one was in flight; run it as
    /// soon as the current result arrives instead of waiting for the next tick.
    player_poll_pending: bool,
    /// Track path whose lyrics lookup is currently running on a worker.
    lyrics_pending_for: Option<String>,
    /// Last time a missing-lyrics lookup was attempted, to throttle retries.
    lyrics_retry_at: Option<Instant>,
    /// Terminal lookup answer for the current track (no lyrics, pure music or
    /// invalid reference): stop polling IPC until the track or class changes.
    lyrics_settled: bool,
    /// Last time the queue was fetched, so an open drawer polls at 2 s instead
    /// of on every tick.
    queue_polled_at: Option<Instant>,
    /// A background `player.queue` request is in flight, plus a follow-up
    /// request queued while it ran.
    queue_poll_in_flight: bool,
    queue_poll_pending: bool,
    /// Same in-flight bookkeeping for `playlist.list`.
    playlists_poll_in_flight: bool,
    playlists_poll_pending: bool,
    /// Serialized interactive daemon write queues (control, EQ, Spatial).
    control_queue: PendingQueue<ControlCommand>,
    eq_queue: PendingQueue<EqCommand>,
    spatial_queue: PendingQueue<SpatialCommand>,
    /// Tasks created by queue helpers/outcomes during `update`, drained into
    /// the batch returned at the end of the message.
    pending_tasks: Vec<Task<Message>>,
    /// Whether the last daemon call succeeded; the status line only changes on a
    /// transition, so progress messages are not overwritten every tick.
    daemon_online: bool,
    /// Presentation of the main window; changing it restarts the UI.
    window_mode: WindowMode,
    /// Wallpaper painted behind the UI when the adapter cannot composite the
    /// WorkerW child with per-pixel alpha (Windows software adapters).
    wallpaper_background: Option<ImageHandle>,
    /// Windows wallpaper host; `None` outside wallpaper mode or after a
    /// failed attach.
    #[cfg(windows)]
    wallpaper_host: Option<crate::wallpaper::WallpaperHost>,
    /// The one-shot HWND request has already been issued.
    #[cfg(windows)]
    wallpaper_requested: bool,
    dac: Option<DacStatus>,
    sinks: Vec<SinkInfo>,
    balance_drag: Option<f32>,
    expanded_albums: HashSet<String>,
    window_width: f32,
    window_height: f32,
    lyrics_browse: f32,
    lyrics_browse_at: Option<Instant>,
    /// Lyric row under the pointer, so it can show that it is clickable.
    lyric_hover: Option<usize>,
    /// Meting endpoint being edited on the settings page. Applied on submit, so
    /// a half-typed URL is never saved and then used by a background lookup.
    meting_url: String,
    /// When set, a track without an embedded picture borrows no sidecar cover.
    /// The daemon owns the value; this is the last read-back.
    strict_covers: bool,
    /// Scan roots shown on the settings page; loaded on entry from the daemon.
    music_roots: Vec<String>,
    /// Path being typed into the "add root" field.
    root_draft: String,
    wall_thumbs: HashMap<Arc<str>, Option<WallArt>>,
    wall_requested: HashSet<Arc<str>>,
    /// Album keys whose wall textures are currently inside the prewarm window.
    wall_warm: HashSet<String>,
    /// Set when the wall layout, viewport or artwork changed; the next update
    /// reconciles the prewarmed texture set with the visible region.
    wall_warm_dirty: bool,
    wall_tracks_seen: usize,
    /// Which field the cover wall groups by; persisted in `ui.json`.
    wall_facet: WallFacet,
    /// Optional tint/duotone treatment for the non-focused tiles.
    wall_effect: WallEffect,
    /// Default quality preference for logical songs with several files.
    quality_pref: QualityPreference,
    /// Last fetched vocal-classification snapshot, plus its derived lookup and
    /// counters. `None` until the daemon answers; old daemons mark tools
    /// unavailable instead of failing the library.
    vocal_snapshot: Arc<VocalSnapshot>,
    vocal_derived: VocalDerived,
    /// Session-only sub-tab of the tools page.
    tools_tab: ToolsTab,
    /// Session-only overlay opened by the quiet 纠错 affordance on the player page.
    correction_open: bool,
    /// Session-only library filter over vocal class; never persisted.
    vocal_filter: VocalFilter,
    /// `None` while unsupported/loading is unknown, `Some(false)` for an old
    /// daemon without `library.vocal.*`.
    vocal_supported: Option<bool>,
    vocal_error: Option<String>,
    vocal_status: VocalStatus,
    vocal_running: bool,
    vocal_starting: bool,
    vocal_cancelling: bool,
    vocal_refresh_in_flight: bool,
    vocal_refresh_pending: bool,
    vocal_status_in_flight: bool,
    vocal_status_polled_at: Option<Instant>,
    /// Last previewed classification-based move plan; applying requires its
    /// token and a fresh preview after any change.
    organize_plan: Option<OrganizePlan>,
    organize_status: OrganizeStatus,
    organize_supported: Option<bool>,
    organize_error: Option<String>,
    organize_planning: bool,
    organize_action_in_flight: bool,
    organize_status_in_flight: bool,
    organize_status_polled_at: Option<Instant>,
    organize_running: bool,
    /// First click arms rollback; the second click actually starts it.
    organize_rollback_armed: bool,
    /// First click arms archiving settled applied journals; second confirms.
    organize_archive_armed: bool,
    organize_archive_in_flight: bool,
    /// Session-only metadata-completion panel options; network stays off
    /// until the user explicitly enables it for a preview.
    metadata_online: bool,
    metadata_sidecar: bool,
    metadata_inventory: Option<MetadataInventory>,
    metadata_inventory_in_flight: bool,
    metadata_plan: Option<MetadataPlan>,
    metadata_status: MetadataStatus,
    metadata_supported: Option<bool>,
    metadata_error: Option<String>,
    metadata_status_error: Option<String>,
    metadata_planning: bool,
    metadata_action_in_flight: bool,
    metadata_status_in_flight: bool,
    metadata_status_polled_at: Option<Instant>,
    metadata_running: bool,
    metadata_rollback_armed: bool,
    metadata_archive_armed: bool,
    metadata_archive_in_flight: bool,
    /// Library slimming analysis options for the next run.
    slim_fingerprint: bool,
    slim_quality_preference: String,
    /// Opt-in: preserve cross-album removed entries as v1vid album references.
    slim_preserve_album_entry: bool,
    /// Latest read-only analysis result and explicit remove/keeper selections.
    slim_result: Option<SlimResult>,
    slim_result_in_flight: bool,
    /// One result category expanded at a time (session-only accordion).
    slim_open_category: Option<SlimKind>,
    slim_plan: Option<SlimPlan>,
    slim_status: SlimStatus,
    slim_supported: Option<bool>,
    slim_error: Option<String>,
    slim_status_error: Option<String>,
    slim_starting: bool,
    slim_planning: bool,
    slim_action_in_flight: bool,
    slim_status_in_flight: bool,
    /// A status read began before a job start/cancel reply arrived; discard its
    /// possibly stale answer and poll again instead of trusting its `running`.
    slim_discard_status_read: bool,
    slim_status_polled_at: Option<Instant>,
    slim_running: bool,
    slim_cancel_in_flight: bool,
    slim_active_operation: Option<String>,
    slim_rollback_armed: bool,
    slim_selected: BTreeSet<String>,
    /// Manually chosen keeper per cross-album group (`CrossAlbum` has no
    /// default recommendation).
    slim_group_keepers: BTreeMap<String, String>,
    /// Quarantine cleanup preview, purge token preview and irreversible
    /// two-click arm state (never persisted).
    slim_quarantine: Option<SlimQuarantineList>,
    slim_quarantine_error: Option<String>,
    slim_quarantine_in_flight: bool,
    slim_quarantine_supported: Option<bool>,
    slim_purge_plan: Option<SlimPurgePlan>,
    slim_purge_planning: bool,
    slim_purge_armed: bool,
    /// Read-only audio-test tab state (session-only): latest status/report
    /// page, request flags and poll timestamp; no persisted settings.
    audio_test_status: AudioTestStatus,
    audio_test_page: Option<AudioTestReportPage>,
    /// Session-only report filtering/sorting state (sent to the new daemon
    /// pagination query; never persisted or applied to stored evidence).
    audio_test_query: AudioTestQuery,
    audio_test_search_draft: String,
    audio_test_page_in_flight_query: Option<AudioTestQuery>,
    audio_test_page_reload_pending: bool,
    audio_test_supported: Option<bool>,
    audio_test_error: Option<String>,
    audio_test_status_error: Option<String>,
    audio_test_starting: bool,
    audio_test_cancelling: bool,
    audio_test_status_in_flight: bool,
    audio_test_page_in_flight: bool,
    audio_test_discard_status_read: bool,
    audio_test_status_polled_at: Option<Instant>,
    audio_test_running: bool,
    audio_test_cursor: usize,
    audio_test_chart_entry: Option<String>,
    /// `None` overlays multiple channels; `Some(index)` shows one channel.
    audio_test_chart_channel: Option<usize>,
    audio_test_mode: AudioTestMode,
    /// Session-only multi-path / album selection for explicit audio-test scopes.
    audio_test_picker: Option<AudioTestPickerMode>,
    audio_test_picker_query: String,
    audio_test_picker_high_rate_only: bool,
    audio_test_selected_paths: BTreeSet<String>,
    audio_test_selected_albums: BTreeSet<String>,
    /// Albums grouped from `tracks`; rebuilt when the library arrives or the
    /// facet changes, so the wall and album page never regroup on a redraw.
    wall_groups: Vec<AlbumGroup>,
    /// Trimmed lowercase search query, derived when the query or library
    /// changes so filtering never lowercases it per track or per frame.
    query_lower: String,
    /// Indices into `wall_groups` matching the current query. Cached with the
    /// wall layout so pointer moves and search overlays do not refilter.
    visible_indices: Vec<usize>,
    /// Packed tile positions for `visible_indices` at `wall_layout_width`.
    wall_placements: Vec<crate::wall::Placement>,
    wall_total_height: f32,
    wall_layout_width: f32,
    /// Manually chosen quality variant per logical song, keyed by metadata.
    /// Missing entries fall back to the best-ranked file.
    variant_choices: HashMap<SongKey, String>,
    wall_album: Option<String>,
    /// Row to bring into view once the album page has been laid out. The
    /// scroll operation runs against the previous view, so it waits for the
    /// next tick instead of firing while the wall is still on screen.
    album_scroll_to: Option<usize>,
    /// First click on "移除引用" arms this virtual path; the second confirms.
    /// Session-only: no persisted state, only an explicit user action removes.
    reference_remove_armed: Option<String>,
    reference_remove_in_flight: bool,
    wall_offset: [f32; 2],
    wall_size: [f32; 2],
    wall_hover: Option<[f32; 2]>,
    /// Album info card opened by a right-click on the wall. Cleared by wheel,
    /// drag, wheel/drag panning, opening an album and wall/view changes.
    wall_info: Option<WallInfo>,

    bar_hover: Option<BarSide>,
    search_open: bool,
    drawer: Animation<bool>,
    drawer_tab: DrawerTab,
    queue: Arc<LibrarySnapshot>,
    playlists: Vec<PlaylistSummary>,
    open_playlist: Option<PlaylistSummary>,
    open_playlist_entries: Arc<PlaylistSnapshot>,
    playlist_name: String,
    add_picker_open: bool,
    new_list_name: String,
    drawer_new_open: bool,
    drawer_new_name: String,
    wall_press: Option<[f32; 2]>,
    wall_dragging: bool,
    wall_moved: f32,
    /// Canvas wheel events carry no modifiers, so the EQ curve reads Shift from here.
    shift_held: bool,
    /// Monotonic revision passed to `iced::widget::lazy` for the cached form
    /// pages. Bumped whenever their rendered state changes.
    form_revision: u64,
    /// Last form page and its state fingerprint, so the revision only moves
    /// when that page's rendered fields actually changed.
    form_fingerprint: Option<(View, u64)>,
}
