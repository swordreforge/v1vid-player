//! Main-window messages.

use std::path::PathBuf;

use super::{BarSide, DacField, DrawerTab, TextScale, View};

#[derive(Debug, Clone)]
#[allow(dead_code)] // Some messages are kept for controls that are not wired yet.
pub enum Message {
    Tick,
    Refresh,
    Scan,
    SearchChanged(String),
    Search,
    Select(usize),
    PlaySelected,
    TogglePause,
    Stop,
    Next,
    Previous,
    CycleLoop,
    CycleCrossfade,
    CycleDsd,
    CycleEq,
    CycleReplayGain,
    CycleCrossfeed,
    SeekChanged(f32),
    SeekCommit,
    Volume(f32),
    HardwareVolume(f32),
    SelectView(View),
    SetDefaultView(Option<View>),
    SetNaturalScroll(bool),
    FontQueryChanged(String),
    SelectFont(Option<String>),
    SelectTextScale(TextScale),
    RestartUi,
    SetWindowMode(crate::app::WindowMode),
    RefreshDevice,
    OutputSelect(String),
    DacSet(DacField, u8),
    BalanceChanged(f32),
    BalanceCommit,
    ToggleAlbum(String),
    Resized(f32),
    LyricsWheel(iced::mouse::ScrollDelta),
    OpenAlbum(String),
    CloseAlbum,
    PlayAlbum(String, usize),
    WallHover(f32, f32, f32, f32),
    WallPress,
    WallRelease,
    WallWheel(f32, f32),
    BarsEnter(BarSide),
    BarsExit(BarSide),
    ToggleSearch,
    CloseSearch,
    ToggleDrawer,
    CloseDrawer,
    DrawerFrame,
    DrawerTabSelected(DrawerTab),
    JumpQueue(usize),
    OpenPlaylist(i64),
    ClosePlaylist,
    PlayPlaylist(i64, usize),
    PlaylistNameChanged(String),
    SaveQueueAsPlaylist,
    DeletePlaylist(i64),
    RemovePlaylistItem(i64, String),
    OpenAddPicker,
    CloseAddPicker,
    AddCurrentTo(i64),
    NewListNameChanged(String),
    CreateListAndAddCurrent,
    OpenDrawerNewList,
    DrawerNewNameChanged(String),
    ConfirmDrawerNewList,
    CancelDrawerNewList,
    ClearSearch,
    ThumbReady(String, Option<PathBuf>),
}

// The main window normally runs under `iced::application`, which never asks for
// a layer-shell action. Wallpaper mode reuses this same message enum; every
// message is a plain application message, so none of them convert into a
// custom shell action.
impl TryFrom<Message> for iced_exwlshell::actions::ExWlShellCustomActionWithId {
    type Error = Message;

    fn try_from(message: Message) -> Result<Self, Self::Error> {
        Err(message)
    }
}
