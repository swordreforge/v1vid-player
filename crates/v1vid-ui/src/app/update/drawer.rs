//! Drawer message routing.

use iced::Task;

use super::*;
use crate::app::Message;

pub(super) fn route(state: &mut App, message: Message) -> Task<Message> {
    match message {
        Message::ToggleDrawer => {
            let opening = !state.drawer.value();
            state.drawer.go_mut(opening, Instant::now());
            if opening {
                state.wall_info = None;
                return Task::batch([state.refresh_queue(), state.refresh_playlists()]);
            }
        }
        Message::CloseDrawer => {
            state.drawer.go_mut(false, Instant::now());
        }
        // Only exists so the frame subscription makes iced redraw the slide.
        Message::DrawerFrame => {}
        Message::DrawerTabSelected(tab) => {
            state.drawer_tab = tab;
            if tab == DrawerTab::Playlists {
                return state.refresh_playlists();
            }
        }
        Message::JumpQueue(index) => return state.jump_queue(index),
        Message::OpenPlaylist(id) => return state.open_playlist_summary(id),
        Message::ClosePlaylist => state.close_playlist(),
        Message::PlayPlaylist(id, index) => return state.play_playlist(id, index),
        Message::PlaylistNameChanged(name) => state.playlist_name = name,
        Message::SaveQueueAsPlaylist => return state.save_queue_as_playlist(),
        Message::DeletePlaylist(id) => return state.delete_playlist(id),
        Message::RemovePlaylistItem(id, path) => state.remove_playlist_item(id, path),
        Message::OpenAddPicker => {
            state.add_picker_open = true;
            return state.refresh_playlists();
        }
        Message::CloseAddPicker => state.add_picker_open = false,
        Message::AddCurrentTo(id) => return state.add_current_to(id),
        Message::NewListNameChanged(name) => state.new_list_name = name,
        Message::OpenDrawerNewList => {
            state.drawer_new_open = true;
            state.drawer_new_name.clear();
        }
        Message::DrawerNewNameChanged(name) => state.drawer_new_name = name,
        Message::ConfirmDrawerNewList => state.confirm_drawer_new_list(),
        Message::CancelDrawerNewList => {
            state.drawer_new_open = false;
            state.drawer_new_name.clear();
        }
        Message::CreateListAndAddCurrent => return state.create_list_and_add_current(),
        Message::QueueLoaded(result) => return state.apply_queue_loaded(result),
        Message::PlaylistsLoaded(result) => return state.apply_playlists_loaded(result),
        Message::PlaylistEntriesLoaded(id, result) => state.apply_playlist_entries(id, result),
        _ => {}
    }
    Task::none()
}
