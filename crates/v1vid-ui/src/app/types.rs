//! Small UI enums shared by messages, views and services.

use v1vid_core::api::SinkInfo;
use v1vid_core::dac::DacStatus;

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
    /// Disguise page: only the toolbar is drawn, so the wallpaper below shows
    /// through. Wallpaper mode only; selecting another page leaves it.
    Wallpaper,
    Settings,
}

impl View {
    pub(crate) fn label(self) -> &'static str {
        match self {
            View::Player => "播放",
            View::Library => "曲库",
            View::Stage => "演出",
            View::Eq => "均衡",
            View::Device => "设备",
            View::Wallpaper => "壁纸",
            View::Settings => "设置",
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

/// What a device request changed. `None` leaves that part of the page alone.
#[derive(Debug, Clone, Default)]
pub struct DeviceUpdate {
    pub dac: Option<DacStatus>,
    pub sinks: Option<Vec<SinkInfo>>,
    pub status: Option<String>,
}
