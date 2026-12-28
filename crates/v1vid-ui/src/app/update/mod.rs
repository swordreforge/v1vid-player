//! Message routing for the main window.

use std::time::{Duration, Instant};

use iced::Task;

use crate::app::{
    App, BarSide, DrawerTab, EqSection, Message, View, WallArt, save_eq_section, save_view,
};

/// How long a wheel-browsed lyric position is held before following playback.
const LYRICS_BROWSE_HOLD: Duration = Duration::from_secs(3);
/// Background refresh for the open queue drawer. Opening the drawer and queue
/// actions already refresh immediately; this only catches changes made by
/// another client while the drawer stays open.
const QUEUE_POLL: Duration = Duration::from_secs(2);

pub(super) fn update(state: &mut App, message: Message) -> Task<Message> {
    let task = route(state, message);

    // Artwork is checked after every message, so a track change from any source
    // (poll, keyboard, playlist) picks up its cover without each caller knowing.
    let art = state.ensure_palette();

    // Keep cached formatter output and the stage's derived channels in step
    // with state changes before the next view reads them.
    state.sync_transport_labels();
    state.refresh_stage_channels();
    state.sync_form_revision();
    let warm = if state.wall_warm_dirty {
        state.prewarm_wall_textures()
    } else {
        Task::none()
    };
    let album_art = state.prewarm_album_cover();
    let queued = Task::batch(std::mem::take(&mut state.pending_tasks));

    Task::batch([task, art, warm, album_art, queued])
}

mod drawer;
mod library;
mod navigation;
mod playback;
mod settings;
#[cfg(test)]
mod tests;
mod tick;
mod tools;

fn route(state: &mut App, message: Message) -> Task<Message> {
    match message {
        Message::Tick => tick::route(state),
        Message::CopyPath(path) => state.copy_path(path),
        #[cfg(windows)]
        Message::WallpaperWindow(hwnd) => navigation::wallpaper_window(state, hwnd),
        #[cfg(target_os = "linux")]
        Message::ShellAction(_) => Task::none(),
        message @ (Message::Refresh
        | Message::LibraryLoaded(..)
        | Message::SetDefaultView(..)
        | Message::SetNaturalScroll(..)
        | Message::SetFrost(..)
        | Message::BarBlur(..)
        | Message::BarBlurCommit
        | Message::SetSafeInset(..)
        | Message::SetBarHint(..)
        | Message::SetWindowMode(..)
        | Message::OpenEqSection(..)
        | Message::SelectView(..)) => navigation::route(state, message),
        message @ (Message::OpenAlbum(..)
        | Message::CloseAlbum
        | Message::AlbumScroll
        | Message::CycleWallFacet
        | Message::LocatePlayingAlbum
        | Message::CycleVocalFilter
        | Message::OpenLibraryVocalFilter
        | Message::WallHover(..)
        | Message::WallLeave
        | Message::WallPress
        | Message::WallRelease
        | Message::WallWheel(..)
        | Message::WallInfoPress
        | Message::BarsEnter(..)
        | Message::ToggleSearch
        | Message::CloseSearch
        | Message::BarsExit(..)
        | Message::ArtReady(..)
        | Message::ArtAllocated { .. }
        | Message::AlbumArtAllocated { .. }
        | Message::ThumbReady(..)
        | Message::PlayAlbum(..)
        | Message::PlayAlbumAt(..)
        | Message::SelectVariant(..)
        | Message::RemoveReference(..)
        | Message::ReferenceRemoved { .. }
        | Message::ToggleAlbum(..)
        | Message::Resized(..)
        | Message::SetWallEffect(..)
        | Message::Scan
        | Message::SearchChanged(..)
        | Message::Search
        | Message::ClearSearch
        | Message::ScanStarted(..)
        | Message::ScanPolled(..)
        | Message::WallArtAllocated { .. }) => library::route(state, message),
        message @ (Message::ToggleDrawer
        | Message::CloseDrawer
        | Message::DrawerFrame
        | Message::DrawerTabSelected(..)
        | Message::JumpQueue(..)
        | Message::OpenPlaylist(..)
        | Message::ClosePlaylist
        | Message::PlayPlaylist(..)
        | Message::PlaylistNameChanged(..)
        | Message::SaveQueueAsPlaylist
        | Message::DeletePlaylist(..)
        | Message::RemovePlaylistItem(..)
        | Message::OpenAddPicker
        | Message::CloseAddPicker
        | Message::AddCurrentTo(..)
        | Message::NewListNameChanged(..)
        | Message::OpenDrawerNewList
        | Message::DrawerNewNameChanged(..)
        | Message::ConfirmDrawerNewList
        | Message::CancelDrawerNewList
        | Message::CreateListAndAddCurrent
        | Message::QueueLoaded(..)
        | Message::PlaylistsLoaded(..)
        | Message::PlaylistEntriesLoaded(..)) => drawer::route(state, message),
        message @ (Message::VocalAnalyze(..)
        | Message::VocalCancel
        | Message::OrganizePreview
        | Message::OrganizeRefresh
        | Message::OrganizeApply
        | Message::OrganizeRollback
        | Message::OrganizeArchive
        | Message::OrganizePlanned(..)
        | Message::OrganizeStarted(..)
        | Message::OrganizeRollbackStarted(..)
        | Message::OrganizeArchived(..)
        | Message::OrganizeStatusLoaded(..)
        | Message::OrganizePolled(..)
        | Message::MetadataToggleOnline
        | Message::MetadataToggleSidecar
        | Message::MetadataInventoryRequested
        | Message::MetadataInventoryLoaded(..)
        | Message::MetadataPreview
        | Message::MetadataRefresh
        | Message::MetadataApply
        | Message::MetadataRollback
        | Message::MetadataArchive
        | Message::MetadataPlanned(..)
        | Message::MetadataStarted(..)
        | Message::MetadataRollbackStarted(..)
        | Message::MetadataArchived(..)
        | Message::MetadataStatusLoaded(..)
        | Message::MetadataPolled(..)
        | Message::AudioTestStart(..)
        | Message::AudioTestStartPaths(..)
        | Message::AudioTestCancel
        | Message::AudioTestRefresh
        | Message::AudioTestPage(..)
        | Message::AudioTestSearchDraft(..)
        | Message::AudioTestSearchApply
        | Message::AudioTestSetCategory(..)
        | Message::AudioTestSetDeclaredQuality(..)
        | Message::AudioTestSetSort(..)
        | Message::AudioTestClearFilter
        | Message::AudioTestChartEntry(..)
        | Message::AudioTestChartChannel(..)
        | Message::AudioTestToggleMode
        | Message::AudioTestPickerOpen(..)
        | Message::AudioTestPickerQuery(..)
        | Message::AudioTestPickerToggleHighRateOnly
        | Message::AudioTestSelectPath { .. }
        | Message::AudioTestSelectAlbum { .. }
        | Message::AudioTestPickerClear
        | Message::AudioTestStatusLoaded(..)
        | Message::AudioTestPolled(..)
        | Message::AudioTestStarted(..)
        | Message::AudioTestCancelled(..)
        | Message::AudioTestPageLoaded(..)
        | Message::SlimToggleFingerprint
        | Message::SlimToggleQuality
        | Message::SlimTogglePreserveAlbumEntry
        | Message::SlimAnalyze
        | Message::SlimCancel
        | Message::SlimRefresh
        | Message::SlimToggleCategory(..)
        | Message::SlimSelectKind(..)
        | Message::SlimToggleRemove { .. }
        | Message::SlimSelectGroup { .. }
        | Message::SlimChooseKeeper { .. }
        | Message::SlimClearSelection
        | Message::SlimPlan
        | Message::SlimApply
        | Message::SlimRollback
        | Message::SlimStarted(..)
        | Message::SlimCancelled(..)
        | Message::SlimStatusLoaded(..)
        | Message::SlimPolled(..)
        | Message::SlimResultLoaded(..)
        | Message::SlimPlanned(..)
        | Message::SlimApplyStarted(..)
        | Message::SlimRollbackStarted(..)
        | Message::SlimQuarantineRefresh
        | Message::SlimQuarantineLoaded(..)
        | Message::SlimPurgeAll
        | Message::SlimPurgeOperation(..)
        | Message::SlimPurgeClearPlan
        | Message::SlimPurgeApply
        | Message::SlimPurgePlanned(..)
        | Message::SlimPurgeStarted(..)
        | Message::CycleVocalMark(..)
        | Message::ToolsTabSelected(..)
        | Message::AuditionTrack(..)
        | Message::OpenCorrection
        | Message::CloseCorrection
        | Message::TrackVocalJudge { .. }
        | Message::TrackVocalJudgeAndMove { .. }
        | Message::VocalJudgeMoveDone { .. }
        | Message::VocalSetDone { .. }
        | Message::VocalLoaded(..)
        | Message::VocalStatusLoaded(..)
        | Message::VocalPolled(..)
        | Message::VocalStarted(..)
        | Message::VocalCancelled(..)) => tools::route(state, message),
        message @ (Message::SetAudioMode(..)
        | Message::SetDsdMode(..)
        | Message::SetDsdMax(..)
        | Message::SetDsdConvert(..)
        | Message::ShiftHeld(..)
        | Message::FontQueryChanged(..)
        | Message::AboutQuery(..)
        | Message::AboutToggle(..)
        | Message::SelectFont(..)
        | Message::SelectUiTheme(..)
        | Message::ReloadUiThemes
        | Message::Watermark(..)
        | Message::SelectTextScale(..)
        | Message::RestartUi
        | Message::FontsReady(..)
        | Message::MetingUrlChanged(..)
        | Message::MetingUrlCommit
        | Message::RootDraftChanged(..)
        | Message::RootAdd
        | Message::RootRemove(..)
        | Message::SetStrictCovers(..)
        | Message::SettingsLoaded(..)) => settings::route(state, message),
        message @ (Message::Eq(..)
        | Message::Spatial(..)
        | Message::Stage(..)
        | Message::ShaderEdit(..)
        | Message::RefreshDevice
        | Message::DeviceRefreshed(..)
        | Message::DeviceChanged(..)
        | Message::OutputSelect(..)
        | Message::DacSet(..)
        | Message::BalanceChanged(..)
        | Message::BalanceCommit
        | Message::LyricsWheel(..)
        | Message::LyricSeek(..)
        | Message::LyricHover(..)
        | Message::Select(..)
        | Message::PlaySelected
        | Message::TogglePause
        | Message::Next
        | Message::Previous
        | Message::CycleLoop
        | Message::CycleCrossfade
        | Message::CycleDsd
        | Message::CycleEq
        | Message::SetLoudness(..)
        | Message::LoudnessAmount(..)
        | Message::LoudnessAmountCommit
        | Message::CycleReplayGain
        | Message::CycleCrossfeed
        | Message::SetQualityPreference(..)
        | Message::CycleQualityPreference
        | Message::SeekChanged(..)
        | Message::SeekCommit
        | Message::Stop
        | Message::Volume(..)
        | Message::VolumeCommit
        | Message::PlayerPolled(..)
        | Message::LyricsLoaded(..)
        | Message::ControlDone(..)
        | Message::EqDone(..)
        | Message::SpatialDone(..)) => playback::route(state, message),
    }
}
