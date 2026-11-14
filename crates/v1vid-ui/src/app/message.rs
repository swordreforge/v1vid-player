//! Main-window messages and the lightweight playlist DTOs they carry.

use std::path::PathBuf;

use serde::Deserialize;

use v1vid_core::model::Track;

use super::{BarSide, DacField, DrawerTab, View};

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct PlaylistSummary {
    pub(crate) id: i64,
    pub(crate) name: String,
    pub(crate) count: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct CreatedPlaylist {
    pub(crate) id: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct PlaylistEntry {
    pub(crate) path: String,
    pub(crate) track: Option<Track>,
}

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
    RefreshDevice,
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
