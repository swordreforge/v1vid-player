//! Small UI enums shared by messages, views and services.

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum View {
    #[default]
    Player,
    Library,
    Device,
    Settings,
}

impl View {
    pub(crate) fn label(self) -> &'static str {
        match self {
            View::Player => "播放",
            View::Library => "曲库",
            View::Device => "设备",
            View::Settings => "设置",
        }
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
