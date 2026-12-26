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
        Message::OrganizePlanned(result) => return state.apply_organize_plan(result),
        Message::OrganizeStarted(result) => return state.apply_organize_started(result),
        Message::OrganizeRollbackStarted(result) => {
            return state.apply_organize_rollback_started(result);
        }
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
        Message::MetadataPlanned(result) => return state.apply_metadata_plan(result),
        Message::MetadataStarted(result) => return state.apply_metadata_started(result),
        Message::MetadataRollbackStarted(result) => {
            return state.apply_metadata_rollback_started(result);
        }
        Message::MetadataStatusLoaded(result) => {
            return state.apply_metadata_status(result, false);
        }
        Message::MetadataPolled(result) => return state.apply_metadata_status(result, true),
        Message::CycleVocalMark(path) => return state.cycle_vocal_mark(path),
        Message::ToolsTabSelected(tab) => {
            state.tools_tab = tab;
            if tab == crate::app::ToolsTab::Manual {
                return state.refresh_vocal();
            }
            if tab == crate::app::ToolsTab::Metadata {
                return state.request_metadata_status();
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
