//! Playback message routing.

use iced::Task;

use super::*;
use crate::app::Message;

pub(super) fn route(state: &mut App, message: Message) -> Task<Message> {
    match message {
        Message::Eq(message) => return state.update_eq(message),
        Message::Spatial(message) => return state.update_spatial(message),
        Message::Stage(message) => state.update_stage(message),
        Message::ShaderEdit(message) => return state.update_shader_edit(message),
        Message::RefreshDevice => return state.refresh_device(),
        Message::DeviceRefreshed(update) => {
            state.device_refreshing = false;
            state.apply_device(update);
        }
        Message::DeviceChanged(update) => state.apply_device(update),
        Message::OutputSelect(node) => return state.select_output(node),
        Message::DacSet(field, value) => return state.set_dac(field, value),
        Message::BalanceChanged(value) => state.balance_drag = Some(value),
        Message::BalanceCommit => return state.commit_balance(),
        Message::LyricsWheel(delta) => {
            let lines = match delta {
                iced::mouse::ScrollDelta::Lines { y, .. } => y,
                iced::mouse::ScrollDelta::Pixels { y, .. } => y / 40.0,
            };
            state.lyrics_browse -= lines * state.scroll_sign();
            state.lyrics_browse_at = Some(Instant::now());
        }
        Message::LyricSeek(index) => return state.seek_to_lyric(index),
        Message::LyricHover(index) => state.lyric_hover = index,
        Message::Select(index) => return state.select(index),
        Message::PlaySelected => return state.play_selected(),
        Message::TogglePause => return state.toggle_pause(),
        Message::Next => return state.next(),
        Message::Previous => return state.previous(),
        Message::CycleLoop => state.cycle_loop(),
        Message::CycleCrossfade => state.cycle_crossfade(),
        Message::CycleDsd => state.cycle_dsd(),
        Message::CycleEq => state.cycle_eq(),
        Message::SetLoudness(enabled) => state.set_loudness(enabled),
        Message::LoudnessAmount(amount) => {
            state.player.loudness_amount = amount;
            state.loudness_amount_pending = Some(amount);
        }
        Message::LoudnessAmountCommit => state.commit_loudness_amount(),
        Message::CycleReplayGain => state.cycle_replaygain(),
        Message::CycleCrossfeed => state.cycle_crossfeed(),
        Message::SetQualityPreference(preference) => state.set_quality_preference(preference),
        Message::CycleQualityPreference => state.cycle_quality_preference(),
        Message::SeekChanged(position) => {
            state.seeking = true;
            state.seek_position = position;
        }
        Message::SeekCommit => return state.commit_seek(),
        Message::Stop => state.stop_playback(),
        Message::Volume(volume) => state.preview_volume(volume),
        Message::VolumeCommit => state.commit_volume(),
        Message::PlayerPolled(result) => return state.apply_player_poll(result),
        Message::LyricsLoaded(path, doc) => state.apply_lyrics_loaded(path, doc),
        Message::ControlDone(outcome) => state.apply_control_done(outcome),
        Message::EqDone(outcome) => state.apply_eq_done(outcome),
        Message::SpatialDone(outcome) => state.apply_spatial_done(outcome),
        _ => {}
    }
    Task::none()
}
