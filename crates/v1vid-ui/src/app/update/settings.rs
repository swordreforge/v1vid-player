//! Settings message routing.

use iced::Task;

use super::*;
use crate::app::Message;

pub(super) fn route(state: &mut App, message: Message) -> Task<Message> {
    match message {
        Message::SetAudioMode(mode) => return state.set_audio_mode(mode),
        Message::SetDsdMode(mode) => return state.set_dsd_mode(mode),
        Message::SetDsdMax(max) => return state.set_dsd_max(max),
        Message::SetDsdConvert(enabled) => return state.set_dsd_convert(enabled),
        Message::ShiftHeld(held) => state.shift_held = held,
        // Routed to the layer shell by `TryFrom`; it never reaches `update`.
        Message::FontQueryChanged(query) => state.font_query = query,
        Message::AboutQuery(query) => {
            state.about_groups = crate::app::view::about::groups_for_query(&query);
            state.about_query = query;
        }
        Message::AboutToggle(key) => {
            // One entry per open group: the page reads this as "is this
            // declaration expanded", and every group starts collapsed.
            match state.about_expanded.iter().position(|open| *open == key) {
                Some(position) => {
                    state.about_expanded.remove(position);
                }
                None => state.about_expanded.push(key),
            }
        }
        Message::SelectFont(family) => state.set_font(family),
        Message::SelectUiTheme(name) => state.set_ui_theme(name),
        Message::ReloadUiThemes => state.reload_ui_themes(),
        Message::Watermark(action) => state.update_watermark(action),
        Message::SelectTextScale(scale) => state.set_text_scale(scale),
        Message::RestartUi => state.restart_ui(),
        Message::FontsReady(families) => {
            state.font_families = families;
            state.fonts_loaded = true;
        }
        Message::MetingUrlChanged(url) => state.meting_url = url,
        Message::MetingUrlCommit => state.commit_meting_url(),
        Message::RootDraftChanged(path) => state.root_draft = path,
        Message::RootAdd => state.add_root(),
        Message::RootRemove(path) => state.remove_root(&path),
        Message::SetStrictCovers(enabled) => state.set_strict_covers(enabled),
        Message::SettingsLoaded(snapshot) => state.apply_settings_loaded(snapshot),
        _ => {}
    }
    Task::none()
}
