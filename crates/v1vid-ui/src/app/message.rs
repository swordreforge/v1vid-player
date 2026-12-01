//! Main-window messages.

use std::path::PathBuf;

use iced_exwlshell::actions::ExWlShellCustomActionWithId;

use v1vid_core::eq::{DynamicMode, EqConfig, FilterKind};
use v1vid_core::model::Track;

use crate::art::ArtResult;

use super::{BarSide, DacField, DeviceUpdate, DrawerTab, FontEntry, TextScale, View};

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
    SetLoudness(bool),
    LoudnessAmount(f32),
    LoudnessAmountCommit,
    CycleReplayGain,
    CycleCrossfeed,
    SeekChanged(f32),
    SeekCommit,
    Volume(f32),
    HardwareVolume(f32),
    SelectView(View),
    SetDefaultView(Option<View>),
    SetNaturalScroll(bool),
    SetFrost(bool),
    SetSafeInset(f32),
    SetBarHint(bool),
    FontQueryChanged(String),
    SelectFont(Option<String>),
    SelectTextScale(TextScale),
    RestartUi,
    SetWindowMode(crate::app::WindowMode),
    SetAudioMode(v1vid_core::model::AudioMode),
    EqLoaded(Result<EqConfig, String>),
    EqEnable(bool),
    EqSelectBand(usize),
    EqPresetLoad(String),
    EqFlat,
    EqRefresh,
    EqView(f32, f32),
    EqResetView,
    EqBandGain(f32),
    EqBandFreq(f32),
    EqBandQ(f32),
    /// Left press on the curve: the band under the pointer (if any), then the
    /// frequency and gain under the pointer.
    EqCurvePress(Option<usize>, f32, f32),
    /// Pointer position while the left button is held after a press.
    EqCurveDrag(f32, f32),
    /// Wheel over a band dot: band index and signed notch count.
    EqWheelQ(usize, f32),
    /// Shift+wheel over a band dot: band index and signed notch count.
    EqWheelGain(usize, f32),
    ShiftHeld(bool),
    /// Arrow key pressed; repeats of a held key arrive as more of these.
    EqNudgeKey(iced::keyboard::key::Named),
    /// Arrow key released: ends the key gesture, which is one undo step.
    EqNudgeRelease,
    /// Any left click; the page then asks whether a text field took focus.
    EqPointerPressed,
    /// Result of the focus check: (preset name, import path).
    EqFocusChecked(bool, bool),
    /// Esc: cancels a curve press that is still held.
    EqCancelPress,
    EqBandCommit,
    EqToggleBand(usize),
    EqUndo,
    EqRedo,
    EqPreviewTick,
    /// M3-5 advanced editing.
    EqKind(FilterKind),
    EqToggleDynamic,
    EqDynamicMode(DynamicMode),
    EqDynamicThreshold(f32),
    EqDynamicRatio(f32),
    EqDynamicAttack(f32),
    EqDynamicRelease(f32),
    EqDynamicRange(f32),
    EqDynamicDetectAuto(bool),
    EqDynamicDetectQ(f32),
    EqSolo(usize),
    EqAddBand,
    EqRemoveBand,
    EqPresetNameChanged(String),
    EqSavePreset,
    EqRenamePreset,
    EqDeletePreset,
    EqImportPathChanged(String),
    EqImport,
    EqCopyToB,
    EqToggleAB,
    /// Grey static average spectrum: show/hide or a fresh daemon answer.
    EqToggleSpectrum,
    EqSpectrumLoaded(Result<v1vid_core::spectrum::SpectrumResponse, String>),
    /// Layer-shell request, such as the wallpaper input region. Produced only by
    /// `App::wallpaper_input_task`; `update` never sees it.
    ShellAction(ExWlShellCustomActionWithId),
    RefreshDevice,
    DeviceRefreshed(DeviceUpdate),
    DeviceChanged(DeviceUpdate),
    OutputSelect(String),
    DacSet(DacField, u8),
    BalanceChanged(f32),
    BalanceCommit,
    ToggleAlbum(String),
    Resized(f32),
    LyricsWheel(iced::mouse::ScrollDelta),
    MetingUrlChanged(String),
    MetingUrlCommit,
    LyricSeek(usize),
    LyricHover(Option<usize>),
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
    ArtReady(ArtResult),
    FontsReady(Vec<FontEntry>),
    LibraryLoaded(Result<Vec<Track>, String>),
}

// Wallpaper mode reuses this message enum. Only `ShellAction` is routed to the
// layer shell; every other message is an application message.
impl TryFrom<Message> for ExWlShellCustomActionWithId {
    type Error = Message;

    fn try_from(message: Message) -> Result<Self, Self::Error> {
        match message {
            Message::ShellAction(action) => Ok(action),
            other => Err(other),
        }
    }
}
