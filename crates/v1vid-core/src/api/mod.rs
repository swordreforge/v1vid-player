//! Typed IPC boundary used by the UI, lyrics overlay and `ctl`.
//!
//! The daemon side still routes method names through `Engine::dispatch`; this
//! module keeps those strings in one place and gives callers typed results.

pub mod client;
pub mod dto;

pub use crate::sink::{OutputPreference, SinkInfo};
pub use client::*;
pub use dto::{
    AlbumVocalEntry, AlbumVocalSnapshot, AudioTestAnalyzeRequest, AudioTestCategory,
    AudioTestDeclaredQuality, AudioTestEntry, AudioTestEntryStatus, AudioTestMode, AudioTestQuery,
    AudioTestReportPage, AudioTestReportSummary, AudioTestScope, AudioTestSort, AudioTestSpan,
    AudioTestStatus, CreatedPlaylist, JournalArchiveResult, LibraryRow, LibrarySnapshot,
    LibrarySync, LibraryTrack, LyricsReply, LyricsState, MetadataAction, MetadataCandidate,
    MetadataCoverPlan, MetadataFailure, MetadataField, MetadataFieldChange, MetadataFilePlan,
    MetadataInventory, MetadataInventoryFieldCounts, MetadataInventoryFolder,
    MetadataJournalSummary, MetadataPlan, MetadataPlanEntry, MetadataPlanOptions, MetadataSource,
    MetadataStatus, MetadataSummary, OrganizeAction, OrganizeJournalSummary, OrganizeMode,
    OrganizePlan, OrganizePlanEntry, OrganizePlanFile, OrganizeStatus, OrganizeSummary,
    OutputPreferenceStatus, PlaylistEntry, PlaylistRow, PlaylistSnapshot, PlaylistSummary,
    ReferenceInfo, ReferenceList, ReferenceManifestVerify, ReferenceRemoveResult,
    ReferenceVerifyEntry, ReferenceVerifyReport, SlimAnalyzeOptions, SlimConfidence, SlimEntry,
    SlimGroup, SlimJournalSummary, SlimKind, SlimNote, SlimPlan, SlimPlanConflict, SlimPlanEntry,
    SlimPlanRequest, SlimPlanSummary, SlimPurgePlan, SlimPurgePlanEntry, SlimPurgePlanSummary,
    SlimPurgeRequest, SlimQuarantineEntry, SlimQuarantineList, SlimQuarantineOperation,
    SlimRemoval, SlimResult, SlimStatus, SlimSummary, VocalClass, VocalEntry, VocalSnapshot,
    VocalSource,
};
