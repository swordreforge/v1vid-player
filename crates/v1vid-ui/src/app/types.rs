//! Small UI enums shared by messages, views and services.

use std::path::PathBuf;

use iced::Color;
use iced::widget::image::Handle as ImageHandle;
use v1vid_core::api::SinkInfo;
use v1vid_core::dac::DacStatus;
use v1vid_core::model::NoticeLevel;

use crate::stage::scene::Background;
use crate::stage::scene_edit::StageNumber;
use crate::stage::shader::Channels;

/// Resolved shader channel bindings for one scene revision and cover. Kept
/// on the app so a stage frame does not rebuild `PathBuf`s and compare every
/// pass's channels.
pub(crate) struct StageChannelsCache {
    pub(crate) revision: u64,
    pub(crate) cover: Option<PathBuf>,
    pub(crate) image: Channels,
    pub(crate) buffers: [Option<Channels>; 4],
}

/// One album's info card opened by a right-click on the cover wall.
#[derive(Debug, Clone)]
pub(crate) struct WallInfo {
    pub(crate) key: String,
    /// Pointer position in wall-canvas coordinates when the card was opened.
    pub(crate) anchor: [f32; 2],
}

/// One tile's artwork: the cached thumbnail, its optional duotone variant and
/// the accent extracted from the cover while the thumbnail was built.
///
/// The `Allocation` handles keep prewarmed textures alive in iced's image
/// cache, so a tile entering the viewport or switching from the duotone ramp
/// to the real cover draws immediately instead of waiting for an async upload.
#[derive(Debug, Clone)]
pub(crate) struct WallArt {
    pub(crate) thumb: ImageHandle,
    pub(crate) thumb_allocation: Option<iced_runtime::image::Allocation>,
    pub(crate) thumb_loading: bool,
    pub(crate) tone: Option<ImageHandle>,
    pub(crate) tone_allocation: Option<iced_runtime::image::Allocation>,
    pub(crate) tone_loading: bool,
    pub(crate) accent: Color,
}

impl WallArt {
    pub(crate) fn new(thumb: ImageHandle, tone: Option<ImageHandle>, accent: Color) -> Self {
        Self {
            thumb,
            thumb_allocation: None,
            thumb_loading: false,
            tone,
            tone_allocation: None,
            tone_loading: false,
            accent,
        }
    }

    /// Drops the texture pins while keeping the handles, so iced can trim the
    /// images after they leave the warm window.
    pub(crate) fn release_allocations(&mut self) {
        self.thumb_allocation = None;
        self.tone_allocation = None;
    }
}

/// Which in-page section of `View::Eq` is showing. Persisted as
/// `ui.json.eq_section`; missing values default to the equalizer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EqSection {
    #[default]
    Equalizer,
    Spatial,
}

impl EqSection {
    pub(crate) fn key(self) -> &'static str {
        match self {
            EqSection::Equalizer => "eq",
            EqSection::Spatial => "spatial",
        }
    }

    pub(crate) fn from_key(key: &str) -> Option<Self> {
        match key {
            "eq" | "equalizer" => Some(EqSection::Equalizer),
            "spatial" => Some(EqSection::Spatial),
            _ => None,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            EqSection::Equalizer => "参数均衡",
            EqSection::Spatial => "空间",
        }
    }
}

/// In-page sections of `View::Tools`. Session-only; Tools always opens on the
/// overview so classification runs and file moves remain explicit actions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ToolsTab {
    #[default]
    Overview,
    Manual,
    Metadata,
    Slim,
    AudioTest,
}

impl ToolsTab {
    pub(crate) fn label(self) -> &'static str {
        match self {
            ToolsTab::Overview => "分类与整理",
            ToolsTab::Manual => "人工分类",
            ToolsTab::Metadata => "元数据补全",
            ToolsTab::Slim => "曲库瘦身",
            ToolsTab::AudioTest => "音频测试",
        }
    }
}

/// Inline selection mode inside the audio-test tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioTestPickerMode {
    Files,
    Albums,
}

impl AudioTestPickerMode {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Files => "多路径选择",
            Self::Albums => "专辑范围选择",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum View {
    #[default]
    Player,
    Library,
    /// Lyrics performance stage: a scene, not a form.
    Stage,
    /// Equalizer editor: preset, response curve and band list.
    Eq,
    Device,
    /// User-initiated local tools (vocal classification and later movers).
    Tools,
    /// Disguise page: only the toolbar is drawn, so the wallpaper below shows
    /// through. Wallpaper mode only; selecting another page leaves it.
    Wallpaper,
    Settings,
    /// What this build is and which third-party crates it is made of.
    About,
}

impl View {
    pub(crate) fn label(self) -> &'static str {
        match self {
            View::Player => "播放",
            View::Library => "曲库",
            View::Stage => "演出",
            View::Eq => "均衡",
            View::Device => "设备",
            View::Tools => "工具",
            View::Wallpaper => "壁纸",
            View::Settings => "设置",
            View::About => "关于",
        }
    }
}

/// How the main window is presented.
///
/// `Window` is a normal toplevel (the default); `Wallpaper` renders the same
/// window into a layer-shell background surface, below all normal windows.
/// Only the main window is affected; the lyric overlay keeps its own setting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WindowMode {
    #[default]
    Window,
    Wallpaper,
}

impl WindowMode {
    pub(crate) fn key(self) -> &'static str {
        match self {
            WindowMode::Window => "window",
            WindowMode::Wallpaper => "wallpaper",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            WindowMode::Window => "窗口",
            WindowMode::Wallpaper => "壁纸层",
        }
    }
}

pub(crate) fn window_mode_from_key(key: &str) -> Option<WindowMode> {
    match key {
        "window" => Some(WindowMode::Window),
        "wallpaper" => Some(WindowMode::Wallpaper),
        _ => None,
    }
}

/// Which floating bar the pointer is resting on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarSide {
    Top,
    Bottom,
}

#[derive(Debug, Clone, Copy)]
pub enum DacField {
    Filter,
    Output,
    DacClass,
    Hvc,
    Led,
}

impl DacField {
    pub(crate) fn key(self) -> &'static str {
        match self {
            DacField::Filter => "filter",
            DacField::Output => "output",
            DacField::DacClass => "dac_class",
            DacField::Hvc => "hvc",
            DacField::Led => "led",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            DacField::Filter => "数字滤波",
            DacField::Output => "输出",
            DacField::DacClass => "DAC class",
            DacField::Hvc => "HVC",
            DacField::Led => "LED",
        }
    }
}

/// Which tab of the queue drawer is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawerTab {
    Queue,
    Playlists,
}

/// Values read from the daemon when the settings page opens. Each read is
/// independent, so an unavailable daemon leaves the other fields usable.
#[derive(Debug, Clone, Default)]
pub struct SettingsSnapshot {
    pub(crate) meting_url: String,
    pub(crate) roots: Option<Vec<String>>,
    pub(crate) strict_covers: Option<bool>,
}

/// What a device request changed. `None` leaves that part of the page alone.
#[derive(Debug, Clone, Default)]
pub struct DeviceUpdate {
    pub dac: Option<DacStatus>,
    pub sinks: Option<Vec<SinkInfo>>,
    pub status: Option<String>,
    /// Set on the error arms so a failed write reaches the bar as an alert;
    /// `None` means the status is a routine confirmation.
    pub status_level: Option<NoticeLevel>,
}

/// A background edit being previewed while a slider moves. `None` on the App
/// means "use the scene's values". Only the field the current kind reads is
/// meaningful; the others are placeholders so the sliders can share one draft.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BackgroundDraft {
    pub dim: f32,
    pub zoom: f32,
    pub rgba: [f32; 4],
}

impl BackgroundDraft {
    pub(crate) fn from_background(background: &Background) -> Self {
        match background {
            Background::Frost { dim } => Self {
                dim: *dim,
                zoom: 1.0,
                rgba: [0.0, 0.0, 0.0, 1.0],
            },
            Background::Cover { dim, zoom } => Self {
                dim: *dim,
                zoom: *zoom,
                rgba: [0.0, 0.0, 0.0, 1.0],
            },
            Background::Color { rgba } => Self {
                dim: 0.0,
                zoom: 1.0,
                rgba: *rgba,
            },
            Background::Shader { .. } => Self {
                dim: 0.0,
                zoom: 1.0,
                rgba: [0.0, 0.0, 0.0, 1.0],
            },
        }
    }

    /// Whether writing this draft would change `background`. A slider release
    /// without a move would otherwise rewrite the whole scene file.
    pub(crate) fn differs_from(self, background: &Background) -> bool {
        match background {
            Background::Frost { dim } => (self.dim - *dim).abs() > f32::EPSILON,
            Background::Cover { dim, zoom } => {
                (self.dim - *dim).abs() > f32::EPSILON || (self.zoom - *zoom).abs() > f32::EPSILON
            }
            Background::Color { rgba } => self.rgba != *rgba,
            Background::Shader { .. } => false,
        }
    }
}

/// Text typed into one numeric field, kept until Enter so a write does not
/// happen per keystroke.
#[derive(Debug, Clone, PartialEq)]
pub struct StageNumberDraft {
    pub number: StageNumber,
    pub text: String,
}

/// The image-source field opened by a layer's 图片 button.
#[derive(Debug, Clone, PartialEq)]
pub struct StageImageDraft {
    pub(crate) layer: usize,
    pub(crate) text: String,
}

/// One undoable edit: the scene it belongs to, plus every file it touched.
/// A file's `None` means it did not exist on that side (a created/removed
/// shader), so undo and redo can recreate or delete it.
#[derive(Debug, Clone)]
pub(crate) struct StageUndo {
    pub(crate) scene: PathBuf,
    pub(crate) edits: Vec<StageFileEdit>,
}

#[derive(Debug, Clone)]
pub(crate) struct StageFileEdit {
    pub(crate) path: PathBuf,
    pub(crate) before: Option<String>,
    pub(crate) after: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draft_takes_the_current_background() {
        let background = Background::Cover {
            dim: 0.3,
            zoom: 1.5,
        };
        let draft = BackgroundDraft::from_background(&background);

        assert_eq!(draft.dim, 0.3);
        assert_eq!(draft.zoom, 1.5);
        assert!(!draft.differs_from(&background));
        assert!(draft.differs_from(&Background::Cover {
            dim: 0.4,
            zoom: 1.5
        }));
    }

    #[test]
    fn a_colour_draft_compares_the_rgba() {
        let draft = BackgroundDraft::from_background(&Background::Color {
            rgba: [0.1, 0.2, 0.3, 1.0],
        });

        assert!(draft.differs_from(&Background::Color {
            rgba: [0.1, 0.2, 0.4, 1.0]
        }));
    }
}
