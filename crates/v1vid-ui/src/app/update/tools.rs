//! Tools message routing.

use iced::Task;

use super::*;
use crate::app::Message;

pub(super) fn route(state: &mut App, message: Message) -> Task<Message> {
    match message {
        Message::VocalAnalyze(force) => return state.start_vocal(force),
        Message::VocalCancel => return state.cancel_vocal(),
        Message::OrganizePreview => return state.request_organize_plan(),
        Message::OrganizeRefresh => return state.request_organize_status(),
        Message::OrganizeApply => return state.start_organize_apply(),
        Message::OrganizeRollback => return state.request_organize_rollback(),
        Message::OrganizeArchive => return state.request_organize_archive(),
        Message::OrganizePlanned(result) => return state.apply_organize_plan(result),
        Message::OrganizeStarted(result) => return state.apply_organize_started(result),
        Message::OrganizeRollbackStarted(result) => {
            return state.apply_organize_rollback_started(result);
        }
        Message::OrganizeArchived(result) => return state.apply_organize_archived(result),
        Message::OrganizeStatusLoaded(result) => {
            return state.apply_organize_status(result, false);
        }
        Message::OrganizePolled(result) => return state.apply_organize_status(result, true),
        Message::MetadataToggleOnline => {
            state.metadata_online = !state.metadata_online;
            state.metadata_plan = None;
        }
        Message::MetadataToggleSidecar => {
            state.metadata_sidecar = !state.metadata_sidecar;
            state.metadata_plan = None;
        }
        Message::MetadataInventoryRequested => return state.request_metadata_inventory(),
        Message::MetadataInventoryLoaded(result) => {
            return state.apply_metadata_inventory(result);
        }
        Message::MetadataPreview => return state.request_metadata_plan(),
        Message::MetadataRefresh => return state.request_metadata_status(),
        Message::MetadataApply => return state.start_metadata_apply(),
        Message::MetadataRollback => return state.request_metadata_rollback(),
        Message::MetadataArchive => return state.request_metadata_archive(),
        Message::MetadataPlanned(result) => return state.apply_metadata_plan(result),
        Message::MetadataStarted(result) => return state.apply_metadata_started(result),
        Message::MetadataRollbackStarted(result) => {
            return state.apply_metadata_rollback_started(result);
        }
        Message::MetadataArchived(result) => return state.apply_metadata_archived(result),
        Message::MetadataStatusLoaded(result) => {
            return state.apply_metadata_status(result, false);
        }
        Message::MetadataPolled(result) => return state.apply_metadata_status(result, true),
        Message::AudioTestStart(scope) => return state.start_audio_test(scope),
        Message::AudioTestStartPaths(paths) => return state.start_audio_test_paths(paths),
        Message::AudioTestPickerOpen(mode) => {
            state.audio_test_picker = match (state.audio_test_picker, mode) {
                (Some(current), Some(next)) if current == next => None,
                (_, next) => next,
            };
            return Task::none();
        }
        Message::AudioTestPickerQuery(query) => {
            state.audio_test_picker_query = query;
            return Task::none();
        }
        Message::AudioTestPickerToggleHighRateOnly => {
            state.audio_test_picker_high_rate_only = !state.audio_test_picker_high_rate_only;
            return Task::none();
        }
        Message::AudioTestSelectPath { path, selected } => {
            if selected {
                state.audio_test_selected_paths.insert(path);
            } else {
                state.audio_test_selected_paths.remove(&path);
            }
            return Task::none();
        }
        Message::AudioTestSelectAlbum {
            album_key,
            selected,
        } => {
            if selected {
                state.audio_test_selected_albums.insert(album_key);
            } else {
                state.audio_test_selected_albums.remove(&album_key);
            }
            return Task::none();
        }
        Message::AudioTestPickerClear => {
            match state.audio_test_picker {
                Some(crate::app::AudioTestPickerMode::Files) => {
                    state.audio_test_selected_paths.clear();
                }
                Some(crate::app::AudioTestPickerMode::Albums) => {
                    state.audio_test_selected_albums.clear();
                }
                None => {
                    state.audio_test_selected_paths.clear();
                    state.audio_test_selected_albums.clear();
                }
            }
            return Task::none();
        }
        Message::AudioTestCancel => return state.cancel_audio_test(),
        Message::AudioTestRefresh => return state.refresh_audio_test(),
        Message::AudioTestPage(cursor) => {
            if let Some(report_id) = state.audio_test_status.report_id.clone()
                && !state.audio_test_running
                && state.audio_test_supported != Some(false)
            {
                return state.request_audio_test_page(report_id, cursor);
            }
            return Task::none();
        }
        Message::AudioTestSearchDraft(query) => {
            state.audio_test_search_draft = query;
            return Task::none();
        }
        Message::AudioTestSearchApply => return state.apply_audio_test_search(),
        Message::AudioTestSetCategory(category) => {
            return state.set_audio_test_category(category);
        }
        Message::AudioTestSetDeclaredQuality(quality) => {
            return state.set_audio_test_declared_quality(quality);
        }
        Message::AudioTestSetSort(sort) => return state.set_audio_test_sort(sort),
        Message::AudioTestClearFilter => return state.clear_audio_test_filter(),
        Message::AudioTestChartEntry(entry_id) => {
            state.audio_test_chart_entry = Some(entry_id);
            state.audio_test_chart_channel = Some(0);
            return Task::none();
        }
        Message::AudioTestChartChannel(channel) => {
            state.audio_test_chart_channel = channel;
            return Task::none();
        }
        Message::AudioTestToggleMode => {
            state.audio_test_mode = match state.audio_test_mode {
                v1vid_core::api::AudioTestMode::Full => v1vid_core::api::AudioTestMode::Quick,
                v1vid_core::api::AudioTestMode::Quick => v1vid_core::api::AudioTestMode::Full,
            };
            return Task::none();
        }
        Message::AudioTestStatusLoaded(result) => {
            return state.apply_audio_test_status(result);
        }
        Message::AudioTestPolled(result) => return state.apply_audio_test_status(result),
        Message::AudioTestStarted(result) => return state.apply_audio_test_started(result),
        Message::AudioTestCancelled(result) => return state.apply_audio_test_cancelled(result),
        Message::AudioTestPageLoaded(result) => return state.apply_audio_test_page(result),
        Message::SlimToggleFingerprint => state.toggle_slim_fingerprint(),
        Message::SlimToggleQuality => state.toggle_slim_quality(),
        Message::SlimTogglePreserveAlbumEntry => state.toggle_slim_preserve_album_entry(),
        Message::SlimAnalyze => return state.request_slim_analysis(),
        Message::SlimCancel => return state.request_slim_cancel(),
        Message::SlimRefresh => return state.request_slim_status(),
        Message::SlimToggleCategory(kind) => state.toggle_slim_category(kind),
        Message::SlimSelectKind(kind) => return state.select_slim_kind(kind),
        Message::SlimToggleRemove { group_id, path } => {
            return state.toggle_slim_remove(&group_id, &path);
        }
        Message::SlimSelectGroup { group_id } => return state.select_slim_group(&group_id),
        Message::SlimChooseKeeper { group_id, path } => {
            return state.choose_slim_keeper(&group_id, &path);
        }
        Message::SlimClearSelection => return state.clear_slim_selection(),
        Message::SlimPlan => return state.request_slim_plan(),
        Message::SlimApply => return state.start_slim_apply(),
        Message::SlimRollback => return state.request_slim_rollback(),
        Message::SlimStarted(result) => return state.apply_slim_started(result),
        Message::SlimCancelled(result) => return state.apply_slim_cancelled(result),
        Message::SlimStatusLoaded(result) => return state.apply_slim_status(result),
        Message::SlimPolled(result) => return state.apply_slim_status(result),
        Message::SlimResultLoaded(result) => return state.apply_slim_result(result),
        Message::SlimPlanned(result) => return state.apply_slim_plan(result),
        Message::SlimApplyStarted(result) => return state.apply_slim_apply_started(result),
        Message::SlimRollbackStarted(result) => return state.apply_slim_rollback_started(result),
        Message::SlimQuarantineRefresh => return state.request_slim_quarantine_refresh(),
        Message::SlimQuarantineLoaded(result) => return state.apply_slim_quarantine(result),
        Message::SlimPurgeAll => return state.request_slim_purge_all(),
        Message::SlimPurgeOperation(id) => return state.request_slim_purge_operation(id),
        Message::SlimPurgeClearPlan => {
            state.clear_slim_purge_preview();
            return Task::none();
        }
        Message::SlimPurgeApply => return state.request_slim_purge_apply(),
        Message::SlimPurgePlanned(result) => return state.apply_slim_purge_plan(result),
        Message::SlimPurgeStarted(result) => return state.apply_slim_purge_started(result),
        Message::CycleVocalMark(path) => return state.cycle_vocal_mark(path),
        Message::ToolsTabSelected(tab) => {
            state.tools_tab = tab;
            if tab == crate::app::ToolsTab::Manual {
                return state.refresh_vocal();
            }
            if tab == crate::app::ToolsTab::Metadata {
                return state.request_metadata_status();
            }
            if tab == crate::app::ToolsTab::Slim {
                return Task::batch([state.request_slim_status(), state.request_slim_quarantine()]);
            }
            if tab == crate::app::ToolsTab::AudioTest {
                return Task::batch([state.refresh_library(), state.request_audio_test_status()]);
            }
        }
        Message::AuditionTrack(path) => return state.audition_track(path),
        Message::OpenCorrection => {
            if state.player.track.is_some() {
                state.correction_open = true;
                return state.refresh_vocal();
            }
        }
        Message::CloseCorrection => state.correction_open = false,
        Message::TrackVocalJudge { path, class } => return state.judge_track(path, class),
        Message::TrackVocalJudgeAndMove { path, class } => {
            return state.judge_track_and_move(path, class);
        }
        Message::VocalJudgeMoveDone {
            path,
            class,
            set_result,
            move_result,
        } => {
            return state.apply_vocal_judge_move_done(path, class, set_result, move_result);
        }
        Message::VocalSetDone {
            path,
            class,
            result,
        } => return state.apply_vocal_set_done(path, class, result),
        Message::VocalLoaded(result) => return state.apply_vocal_loaded(result),
        Message::VocalStatusLoaded(result) => return state.apply_vocal_status(result, false),
        Message::VocalPolled(result) => return state.apply_vocal_status(result, true),
        Message::VocalStarted(result) => return state.apply_vocal_started(result),
        Message::VocalCancelled(result) => return state.apply_vocal_cancelled(result),
        _ => {}
    }
    Task::none()
}
