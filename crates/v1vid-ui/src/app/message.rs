//! Main-window messages.

use std::path::PathBuf;
use std::sync::Arc;

#[cfg(target_os = "linux")]
use iced_exwlshell::actions::ExWlShellCustomActionWithId;

use v1vid_core::api::{
    AudioTestCategory, AudioTestDeclaredQuality, AudioTestReportPage, AudioTestScope,
    AudioTestSort, AudioTestStatus, LibrarySnapshot, MetadataInventory, MetadataPlan,
    MetadataStatus, OrganizePlan, OrganizeStatus, PlaylistSnapshot, SlimKind, SlimPlan,
    SlimPurgePlan, SlimQuarantineList, SlimResult, SlimStatus, VocalClass,
};
use v1vid_core::eq::{DynamicMode, EqConfig, FilterKind};
use v1vid_core::lyrics::LyricDoc;
use v1vid_core::model::PlayerState;
use v1vid_core::scan::ScanStatus;
use v1vid_core::spatial::{
    ChannelMode, ConvolutionChannelMode, CrossfeedPreset, HrtfProfile, SpatialState,
};
use v1vid_core::vocal::VocalStatus;

use crate::art::{ArtLayer, ArtResult, Key as ArtKey};
use crate::library::WallEffect;
use crate::watermark::WatermarkKind;

use crate::app::ipc_queue::{ControlOutcome, EqOutcome, SpatialOutcome};
use crate::app::services::{LibraryPrepared, VocalPrepared};
use crate::app::spatial::{MatrixPreset, SpatialChannel};
use crate::app::{
    BarSide, DacField, DeviceUpdate, DrawerTab, EqSection, FontEntry, PlaylistSummary,
    SettingsSnapshot, TextScale, ToolsTab, View,
};

/// Everything the watermark form sends. Sliders edit a draft and commit on
/// release; text and paths commit on Enter.
#[derive(Debug, Clone)]
pub enum WatermarkMessage {
    Enabled(bool),
    Kind(WatermarkKind),
    Text(String),
    Font(String),
    Image(String),
    Size(f32),
    Color(String),
    Opacity(f32),
    Angle(f32),
    SpacingX(f32),
    SpacingY(f32),
    PositionX(f32),
    PositionY(f32),
    Scale(f32),
    Repeat(bool),
    /// Treat the text/image value as a `;`-separated list.
    Group(bool),
    Commit,
}

/// Everything the EQ page sends. Grouped so `Message` keeps one variant per
/// feature area and `update` has a single EQ arm.
#[derive(Debug, Clone)]
#[allow(dead_code)] // Some messages are kept for controls that are not wired yet.
pub enum EqMessage {
    Loaded(Result<EqConfig, String>),
    Enable(bool),
    SelectBand(usize),
    PresetLoad(String),
    Flat,
    Refresh,
    View(f32, f32),
    ResetView,
    BandGain(f32),
    BandFreq(f32),
    BandQ(f32),
    /// Left press on the curve: the band under the pointer (if any), then the
    /// frequency and gain under the pointer.
    CurvePress(Option<usize>, f32, f32),
    /// Pointer position while the left button is held after a press.
    CurveDrag(f32, f32),
    /// Wheel over a band dot: band index and signed notch count.
    WheelQ(usize, f32),
    /// Shift+wheel over a band dot: band index and signed notch count.
    WheelGain(usize, f32),
    /// Arrow key pressed; repeats of a held key arrive as more of these.
    NudgeKey(iced::keyboard::key::Named),
    /// Arrow key released: ends the key gesture, which is one undo step.
    NudgeRelease,
    /// Any left click; the page then asks whether a text field took focus.
    PointerPressed,
    /// Result of the focus check: (preset name, import path).
    FocusChecked(bool, bool),
    /// Esc: cancels a curve press that is still held.
    CancelPress,
    BandCommit,
    ToggleBand(usize),
    Undo,
    Redo,
    PreviewTick,
    /// M3-5 advanced editing.
    Kind(FilterKind),
    ToggleDynamic,
    DynamicMode(DynamicMode),
    DynamicThreshold(f32),
    DynamicRatio(f32),
    DynamicAttack(f32),
    DynamicRelease(f32),
    DynamicRange(f32),
    DynamicDetectAuto(bool),
    DynamicDetectQ(f32),
    Solo(usize),
    AddBand,
    RemoveBand,
    PresetNameChanged(String),
    SavePreset,
    RenamePreset,
    DeletePreset,
    /// Select or clear the spatial preset applied when this EQ preset loads.
    SpatialBindingChanged(Option<String>),
    /// Background result of applying the spatial preset bound to a loaded EQ preset.
    BoundSpatialLoaded(String, Box<Result<SpatialState, String>>),
    ImportPathChanged(String),
    Import,
    CopyToB,
    ToggleAB,
    /// Grey static average spectrum: show/hide or a fresh daemon answer.
    ToggleSpectrum,
    SpectrumLoaded(Result<v1vid_core::spectrum::SpectrumResponse, String>),
}

/// Everything the spatial section of the EQ page sends.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum SpatialMessage {
    Loaded(Result<SpatialState, String>),
    Enable(bool),
    ToggleAdvanced,
    Refresh,
    Reset,
    CopyToB,
    ToggleAB,
    Undo,
    Redo,
    Commit,
    PreviewTick,
    ToggleEnhance(bool),
    Width(f32),
    Balance(f32),
    BassEnabled(bool),
    BassFreq(f32),
    CrossfeedPreset(CrossfeedPreset),
    CrossfeedCutoff(f32),
    CrossfeedDelay(f32),
    CrossfeedGain(f32),
    CrossfeedDirectGain(f32),
    ConvolutionEnabled(bool),
    ConvolutionMix(f32),
    ConvolutionPreamp(f32),
    ConvolutionPreDelay(f32),
    ConvolutionNormalize(bool),
    ConvolutionChannelMode(ConvolutionChannelMode),
    IrPathChanged(String),
    ImportIr,
    IrLoaded(Result<SpatialState, String>),
    ClearIr,
    HrtfEnabled(bool),
    HrtfProfile(HrtfProfile),
    HrtfPathChanged(String),
    ImportHrtf,
    HrtfLoaded(Result<SpatialState, String>),
    HrtfMix(f32),
    HrtfPreamp(f32),
    HrtfAngle(f32),
    HrtfElevation(f32),
    PresetNameChanged(String),
    LoadPreset(String),
    PresetLoaded(String, Result<SpatialState, String>),
    SavePreset,
    RenamePreset,
    PresetSaved(String, bool, Result<(SpatialState, Option<String>), String>),
    DeletePreset,
    PresetDeleted(String, Result<SpatialState, String>),
    ChannelMode(ChannelMode),
    MatrixPreset(MatrixPreset),
    MatrixLl(f32),
    MatrixLr(f32),
    MatrixRl(f32),
    MatrixRr(f32),
    SelectChannel(SpatialChannel),
    SelectBand(usize),
    ToggleBand(usize),
    AddBand,
    RemoveBand,
    BandKind(FilterKind),
    BandGain(f32),
    BandFreq(f32),
    BandQ(f32),
    CurvePress(Option<usize>, f32, f32),
    CurveDrag(f32, f32),
    WheelQ(usize, f32),
    WheelGain(usize, f32),
    View(f32, f32),
    ResetView,
    NudgeKey(iced::keyboard::key::Named),
    NudgeRelease,
    PointerPressed,
    FocusChecked(bool),
    CancelPress,
}

/// Everything the shader workbench sends.
#[derive(Debug, Clone)]
pub enum ShaderEditMessage {
    /// Open the workbench on the current scene.
    Open,
    /// Typing, selection and scrolling inside the code editor.
    Action(iced::widget::text_editor::Action),
    /// Switch to another pass; drafts of the other tabs are kept.
    SelectPass(crate::app::ShaderPass),
    /// Compile the active tab without writing it.
    Compile,
    /// Compile, write the file and reload the scene.
    Apply,
    /// Re-read the active file, discarding the draft.
    Revert,
    /// Buffer resolution as a fraction of the window.
    SetScale(f32),
    /// Image pass resolution as a fraction of the window.
    SetImageScale(f32),
    /// Whether the buffer scale follows the frame time.
    ToggleAutoScale,
    /// Delete a buffer pass, from the tab's `×` or the action row. The first
    /// press arms, the second deletes the pass and its file when nothing else
    /// uses it.
    DeletePass(crate::app::ShaderPass),
    /// Add the first undefined buffer as a new pass in the scene's workspace.
    AddPass,
    /// Bind `iChannel{index}` of the active pass. Writes the scene file and
    /// reloads it.
    Channel {
        index: usize,
        choice: crate::stage::scene_edit::ChannelSource,
    },
    /// Vertical offset and visible height of the code scroller.
    Scrolled(f32, f32),
    Close,
}

#[derive(Debug, Clone)]
pub enum StageMessage {
    /// One display frame while the stage is visible.
    Frame,
    /// A loudness sample, polled on a background thread.
    LevelSample(Option<f32>),
    /// Show or hide the scene picker.
    ToggleEditor,
    /// Switch to a scene file; a broken file leaves the current stage up.
    SceneSelected(PathBuf),
    /// Re-read the scene that is already loaded, after editing it on disk.
    SceneReload,
    /// Re-read `scenes/` for the picker.
    ScenesRefresh,
    /// Delete a scene file. The first press arms the row, the second deletes.
    SceneDelete(PathBuf),
    /// Name typed into the new-scene field.
    NewSceneName(String),
    /// Create the scene named in the field and switch to it.
    SceneCreate,
    /// Set a layer's parallax.
    LayerParallax { layer: usize, parallax: f32 },
    /// Move a layer in the bottom-to-top stack.
    LayerMove { from: usize, to: usize },
    /// Switch the backdrop variant.
    BackgroundKind(crate::stage::scene_edit::BackgroundKind),
    /// Set the backdrop's parallax.
    BackgroundParallax(f32),
    /// Preview a background dim/zoom/colour while a slider moves.
    BackgroundPreview(crate::app::types::BackgroundDraft),
    /// Write the previewed background and reload the scene.
    BackgroundCommit,
    /// Text typed into one numeric field; committed on Enter.
    NumberInput(crate::app::types::StageNumberDraft),
    /// Write the numeric field named here.
    NumberCommit(crate::stage::scene_edit::StageNumber),
    /// Append an element of `kind` to a layer.
    ElementAdd {
        layer: usize,
        kind: crate::stage::scene_edit::ElementKind,
    },
    /// Text typed into the image-source field.
    ImageDraft { layer: usize, text: String },
    /// Add the image element from the draft.
    ImageAdd { layer: usize },
    /// Close the image-source field.
    ImageDraftCancel,
    /// Append a layer at the top of the stack.
    LayerAdd,
    /// Restore the files from before the last edit.
    Undo,
    /// Reapply the last undone edit.
    Redo,
    /// Change one dropdown field of an element.
    ElementEdit {
        layer: usize,
        element: usize,
        edit: crate::stage::scene_edit::ElementEdit,
    },
    /// Move an element within its layer's draw order.
    ElementMove {
        layer: usize,
        from: usize,
        to: usize,
    },
    /// Remove an element. The first press arms the row, the second deletes.
    ElementDelete { layer: usize, element: usize },
    /// Check the scene file on disk and compile every shader pass: missing
    /// files, motions the runtime does not draw, and pass errors.
    CheckScene,
}

#[derive(Debug, Clone)]
#[allow(dead_code)] // Some messages are kept for controls that are not wired yet.
pub enum Message {
    Tick,
    /// Copy a path (or other copyable value) to the system clipboard.
    CopyPath(String),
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
    /// Persisted default quality preference (settings page choice).
    SetQualityPreference(v1vid_core::variant::QualityPreference),
    /// Toolbar shortcut: toggle lossless-first / bitrate-first.
    CycleQualityPreference,
    SeekChanged(f32),
    SeekCommit,
    Volume(f32),
    VolumeCommit,
    SelectView(View),
    Stage(StageMessage),
    ShaderEdit(ShaderEditMessage),
    SetDefaultView(Option<View>),
    SetNaturalScroll(bool),
    SetFrost(bool),
    /// Top bar blur radius while the slider moves; the image is rebuilt on
    /// release.
    BarBlur(f32),
    BarBlurCommit,
    SetSafeInset(f32),
    SetBarHint(bool),
    FontQueryChanged(String),
    SelectFont(Option<String>),
    /// `themes/<name>.json`, or `None` for the built-in cover palette.
    SelectUiTheme(Option<String>),
    ReloadUiThemes,
    Watermark(WatermarkMessage),
    /// Filter over the third-party table on the 「关于」 page.
    AboutQuery(String),
    /// Expand or collapse one license text, keyed by its declaration.
    AboutToggle(String),
    SelectTextScale(TextScale),
    RestartUi,
    SetWindowMode(crate::app::WindowMode),
    SetAudioMode(v1vid_core::model::AudioMode),
    SetDsdMode(v1vid_core::model::DsdMode),
    /// Ceiling for the native DSD path, in multiples of 44.1 kHz.
    SetDsdMax(u32),
    /// Down-convert over-limit DSD files instead of playing them as PCM.
    SetDsdConvert(bool),
    Eq(EqMessage),
    Spatial(SpatialMessage),
    /// Switch the EQ page between the equalizer and spatial sections.
    OpenEqSection(EqSection),
    /// Shift is held down; canvas wheel events carry no modifiers.
    ShiftHeld(bool),
    /// Layer-shell request, such as the wallpaper input region. Produced only by
    /// `App::wallpaper_input_task`; `update` never sees it.
    #[cfg(target_os = "linux")]
    ShellAction(ExWlShellCustomActionWithId),
    RefreshDevice,
    DeviceRefreshed(DeviceUpdate),
    DeviceChanged(DeviceUpdate),
    OutputSelect(String),
    DacSet(DacField, u8),
    BalanceChanged(f32),
    BalanceCommit,
    ToggleAlbum(String),
    Resized(f32, f32),
    /// Raw window id (HWND) for the wallpaper host, requested once.
    #[cfg(windows)]
    WallpaperWindow(u64),
    LyricsWheel(iced::mouse::ScrollDelta),
    MetingUrlChanged(String),
    MetingUrlCommit,
    RootDraftChanged(String),
    RootAdd,
    RootRemove(String),
    SetStrictCovers(bool),
    SetWallEffect(WallEffect),
    LyricSeek(usize),
    LyricHover(Option<usize>),
    OpenAlbum(String),
    CloseAlbum,
    /// Switches the cover wall between album and artist emphasis.
    CycleWallFacet,
    /// Pan the wall so the album of the current playing track is centered.
    LocatePlayingAlbum,
    /// Cycle the session-only library vocal filter: all → vocal → instrumental → unclassified.
    CycleVocalFilter,
    /// Jump from the tools page to the library with the vocal filter applied.
    OpenLibraryVocalFilter,
    /// Switch the tools page between its overview cards and the manual review list.
    ToolsTabSelected(ToolsTab),
    /// Start/pause the pending-song audition queue at this track.
    AuditionTrack(String),
    /// Open the restrained current-track detail/correction overlay.
    OpenCorrection,
    /// Close the correction overlay.
    CloseCorrection,
    /// Correct one song's classification (the only verdict object).
    TrackVocalJudge {
        path: String,
        class: VocalClass,
    },
    /// Manual review verdict that also moves the album side immediately.
    TrackVocalJudgeAndMove {
        path: String,
        class: VocalClass,
    },
    /// Result of writing a verdict and its optional immediate move.
    VocalJudgeMoveDone {
        path: String,
        class: VocalClass,
        set_result: Result<(), String>,
        move_result: Result<Option<OrganizeStatus>, String>,
    },
    /// Start or re-run the user-initiated vocal classification job.
    VocalAnalyze(bool),
    /// Ask the running vocal job to stop before the next track.
    VocalCancel,
    /// Cycle one album row's manual class and write `library.vocal.set`.
    CycleVocalMark(String),
    /// Result of writing a manual override.
    VocalSetDone {
        path: String,
        class: VocalClass,
        result: Result<(), String>,
    },
    /// One frame after an album opens: now the track list exists, so the
    /// deferred search jump can scroll it.
    AlbumScroll,
    PlayAlbum(String, usize),
    /// Play the album detail page currently open at a row index.
    PlayAlbumAt(usize),
    /// Pick one quality variant of a logical song by library track index.
    SelectVariant(usize),
    /// Arm (first click) then confirm (second click) explicit reference removal.
    RemoveReference(String),
    /// Result of explicit `library.refs.remove` for one virtual row.
    ReferenceRemoved {
        path: String,
        result: Result<v1vid_core::api::ReferenceRemoveResult, String>,
    },
    WallHover(f32, f32, f32, f32),
    WallLeave,
    WallPress,
    WallRelease,
    WallWheel(f32, f32),
    /// Right-click on the wall: show the album info card under the pointer,
    /// or close the card when the click lands outside every tile.
    WallInfoPress,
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
    /// A wall tile arrived: album key, thumbnail path, optional duotone path,
    /// accent.
    ThumbReady(Arc<str>, Option<(PathBuf, Option<PathBuf>, iced::Color)>),
    ArtReady(ArtResult),
    /// A player-page cover layer finished allocating in the renderer.
    ArtAllocated {
        key: ArtKey,
        layer: ArtLayer,
        result: Result<iced_runtime::image::Allocation, iced_runtime::image::Error>,
    },
    /// The open album detail page's cover finished allocating.
    AlbumArtAllocated {
        key: String,
        handle: iced::widget::image::Handle,
        result: Result<iced_runtime::image::Allocation, iced_runtime::image::Error>,
    },
    FontsReady(Vec<FontEntry>),
    LibraryLoaded(Result<LibraryPrepared, String>),
    /// Background vocal snapshot + derived counts.
    VocalLoaded(Result<VocalPrepared, String>),
    /// One status read when entering tools or after starting.
    VocalStatusLoaded(Result<VocalStatus, String>),
    /// Status poll while a classification job is running.
    VocalPolled(Result<VocalStatus, String>),
    /// Result of starting a classification job plus its first status.
    VocalStarted(Result<VocalStatus, String>),
    /// Result of requesting cancellation.
    VocalCancelled(Result<VocalStatus, String>),
    /// Generate a read-only classification-based file move plan (dry run).
    OrganizePreview,
    /// Re-read the last move/rollback journal and status.
    OrganizeRefresh,
    /// Confirm and start moving files from the previewed plan token.
    OrganizeApply,
    /// Arm, then confirm, rollback of the latest applied move journal.
    OrganizeRollback,
    OrganizeArchive,
    OrganizePlanned(Result<OrganizePlan, String>),
    OrganizeStarted(Result<OrganizeStatus, String>),
    OrganizeRollbackStarted(Result<OrganizeStatus, String>),
    OrganizeArchived(Result<v1vid_core::api::JournalArchiveResult, String>),
    OrganizeStatusLoaded(Result<OrganizeStatus, String>),
    OrganizePolled(Result<OrganizeStatus, String>),
    /// Toggle the optional online providers for the next metadata preview.
    MetadataToggleOnline,
    MetadataToggleSidecar,
    MetadataInventoryRequested,
    MetadataInventoryLoaded(Result<MetadataInventory, String>),
    MetadataPreview,
    MetadataRefresh,
    MetadataApply,
    MetadataRollback,
    MetadataArchive,
    MetadataPlanned(Result<MetadataPlan, String>),
    MetadataStarted(Result<MetadataStatus, String>),
    MetadataRollbackStarted(Result<MetadataStatus, String>),
    MetadataArchived(Result<v1vid_core::api::JournalArchiveResult, String>),
    MetadataStatusLoaded(Result<MetadataStatus, String>),
    MetadataPolled(Result<MetadataStatus, String>),
    /// Read-only audio-test actions and background results.
    AudioTestStart(AudioTestScope),
    AudioTestStartPaths(Vec<String>),
    AudioTestCancel,
    AudioTestRefresh,
    AudioTestPage(usize),
    AudioTestSearchDraft(String),
    AudioTestSearchApply,
    AudioTestSetCategory(AudioTestCategory),
    AudioTestSetDeclaredQuality(AudioTestDeclaredQuality),
    AudioTestSetSort(AudioTestSort),
    AudioTestClearFilter,
    AudioTestChartEntry(String),
    AudioTestChartChannel(Option<usize>),
    AudioTestToggleMode,
    AudioTestPickerOpen(Option<crate::app::AudioTestPickerMode>),
    AudioTestPickerQuery(String),
    AudioTestPickerToggleHighRateOnly,
    AudioTestSelectPath {
        path: String,
        selected: bool,
    },
    AudioTestSelectAlbum {
        album_key: String,
        selected: bool,
    },
    AudioTestPickerClear,
    AudioTestStatusLoaded(Result<AudioTestStatus, String>),
    AudioTestPolled(Result<AudioTestStatus, String>),
    AudioTestStarted(Result<AudioTestStatus, String>),
    AudioTestCancelled(Result<AudioTestStatus, String>),
    AudioTestPageLoaded(Result<AudioTestReportPage, String>),
    /// Toggle the read-only slimming analysis options for the next run.
    SlimToggleFingerprint,
    SlimToggleQuality,
    /// Opt in to preserving cross-album removed entries as album references.
    SlimTogglePreserveAlbumEntry,
    /// Start the read-only slimming analysis, cancel the running job, or
    /// reload the status/journal summaries.
    SlimAnalyze,
    SlimCancel,
    SlimRefresh,
    /// Explicit remove/keeper selection changes within one analyzed group.
    SlimToggleCategory(SlimKind),
    /// Select or clear every currently selectable item in one result category.
    SlimSelectKind(SlimKind),
    SlimToggleRemove {
        group_id: String,
        path: String,
    },
    SlimSelectGroup {
        group_id: String,
    },
    SlimChooseKeeper {
        group_id: String,
        path: String,
    },
    SlimClearSelection,
    /// Build the dry-run plan/token, then apply or roll back on confirmation.
    SlimPlan,
    SlimApply,
    SlimRollback,
    SlimStarted(Result<SlimStatus, String>),
    SlimCancelled(Result<SlimStatus, String>),
    SlimStatusLoaded(Result<SlimStatus, String>),
    SlimPolled(Result<SlimStatus, String>),
    SlimResultLoaded(Result<SlimResult, String>),
    SlimPlanned(Result<SlimPlan, String>),
    SlimApplyStarted(Result<SlimStatus, String>),
    SlimRollbackStarted(Result<SlimStatus, String>),
    /// Quarantine cleanup preview and permanent purge flow.
    SlimQuarantineRefresh,
    SlimQuarantineLoaded(Result<SlimQuarantineList, String>),
    SlimPurgeAll,
    SlimPurgeOperation(String),
    SlimPurgeClearPlan,
    SlimPurgeApply,
    SlimPurgePlanned(Result<SlimPurgePlan, String>),
    SlimPurgeStarted(Result<SlimStatus, String>),
    /// Background `player.state` snapshot.
    PlayerPolled(Result<PlayerState, String>),
    /// Background `lyrics.get` answer for the track path in flight.
    LyricsLoaded(String, Option<LyricDoc>),
    /// Background `library.scan` click result.
    ScanStarted(Result<ScanStatus, String>),
    /// Background `library.scan_status` answer.
    ScanPolled(Result<ScanStatus, String>),
    /// Background `player.queue` snapshot for the drawer.
    QueueLoaded(Result<Arc<LibrarySnapshot>, String>),
    /// Background `playlist.list` snapshot.
    PlaylistsLoaded(Result<Vec<PlaylistSummary>, String>),
    /// Background `playlist.get` entries for the open playlist id.
    PlaylistEntriesLoaded(i64, Result<Arc<PlaylistSnapshot>, String>),
    /// Background reads made when the settings page opens.
    SettingsLoaded(SettingsSnapshot),
    ControlDone(ControlOutcome),
    EqDone(EqOutcome),
    SpatialDone(SpatialOutcome),
    /// A prewarmed wall texture finished allocating in the renderer.
    WallArtAllocated {
        key: Arc<str>,
        tone: bool,
        result: Result<iced_runtime::image::Allocation, iced_runtime::image::Error>,
    },
}

// Wallpaper mode reuses this message enum. Only `ShellAction` is routed to the
// layer shell; every other message is an application message.
#[cfg(target_os = "linux")]
impl TryFrom<Message> for ExWlShellCustomActionWithId {
    type Error = Message;

    fn try_from(message: Message) -> Result<Self, Self::Error> {
        match message {
            Message::ShellAction(action) => Ok(action),
            other => Err(other),
        }
    }
}
