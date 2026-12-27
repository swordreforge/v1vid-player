//! Library message routing.

use iced::Task;

use super::*;
use crate::app::Message;

pub(super) fn route(state: &mut App, message: Message) -> Task<Message> {
    match message {
        Message::OpenAlbum(key) => {
            // The query stays active, so the album can mark the tracks it was
            // found by and jump to the first one once the page is on screen.
            state.album_scroll_to = state.album_match_index(&key);
            state.reference_remove_armed = None;
            state.wall_album = Some(key);
            state.search_open = false;
            state.wall_info = None;
        }
        Message::CloseAlbum => {
            state.wall_album = None;
            state.album_scroll_to = None;
            state.reference_remove_armed = None;
            state.wall_info = None;
            state.wall_warm_dirty = true;
        }
        Message::AlbumScroll => return state.album_scroll_task(),
        Message::CycleWallFacet => return state.cycle_wall_facet(),
        Message::LocatePlayingAlbum => return state.locate_playing_album(),
        Message::CycleVocalFilter => {
            state.vocal_filter = state.vocal_filter.next();
            state.refresh_wall_view();
        }
        Message::OpenLibraryVocalFilter => {
            state.view = View::Library;
            state.wall_album = None;
            state.album_scroll_to = None;
            if state.vocal_filter == crate::library::VocalFilter::All {
                state.vocal_filter = crate::library::VocalFilter::Vocal;
            }
            state.refresh_wall_view();
            save_view(View::Library);
            state.wall_tracks_seen = usize::MAX;
            state.bar_hover = None;
            return state.request_thumbs();
        }
        Message::WallHover(x, y, width, height) => state.wall_hover_at(x, y, width, height),
        Message::WallLeave => {
            // The pointer left the wall (or a floating bar took it); the wall
            // is dimmed by default again, so no focus remains.
            if !state.wall_dragging {
                state.wall_hover = None;
            }
            state.wall_info = None;
        }
        Message::WallPress => {
            state.wall_info = None;
            state.wall_dragging = true;
            state.wall_moved = 0.0;
            state.wall_press = state.wall_hover;
        }
        Message::WallRelease => state.wall_released(),
        Message::WallWheel(dx, dy) => {
            state.wall_info = None;
            let sign = state.scroll_sign();
            state.wall_offset[0] += dx * sign;
            state.wall_offset[1] += dy * sign;
            state.wall_warm_dirty = true;
        }
        Message::WallInfoPress => state.wall_info_pressed(),
        Message::BarsEnter(side) => {
            state.bar_hover = Some(side);
            state.wall_info = None;
            return state.sync_wallpaper_input();
        }
        Message::ToggleSearch => {
            state.wall_info = None;
            state.search_open = !state.search_open;
            state.bar_hover = Some(BarSide::Top);
        }
        Message::CloseSearch => {
            state.wall_info = None;
            state.search_open = false;
        }
        Message::BarsExit(side) => {
            if state.bar_hover == Some(side) {
                state.bar_hover = None;
            }
            return state.sync_wallpaper_input();
        }
        Message::ArtReady(result) => return state.apply_art(result),
        Message::ArtAllocated { key, layer, result } => {
            state.apply_art_allocation(key, layer, result)
        }
        Message::AlbumArtAllocated {
            key,
            handle,
            result,
        } => state.apply_album_art_allocation(key, handle, result),
        Message::ThumbReady(key, art) => {
            // The worker deals in paths; the handles are built once here so the
            // wall can clone them on every frame instead of rebuilding them.
            let art = art.map(|(thumb, tone, accent)| {
                WallArt::new(
                    iced::widget::image::Handle::from_path(thumb),
                    tone.map(iced::widget::image::Handle::from_path),
                    accent,
                )
            });
            state.wall_thumbs.insert(key, art);
            state.wall_warm_dirty = true;
        }
        Message::PlayAlbum(key, start) => return state.play_album(&key, start),
        Message::PlayAlbumAt(start) => return state.play_open_album(start),
        Message::SelectVariant(index) => state.select_variant_index(index),
        Message::RemoveReference(path) => return state.request_remove_reference(path),
        Message::ReferenceRemoved { path, result } => {
            return state.apply_reference_removed(path, result);
        }
        Message::ToggleAlbum(key) => {
            if !state.expanded_albums.remove(&key) {
                state.expanded_albums.insert(key);
            }
        }
        Message::Resized(width, height) => {
            state.window_width = width;
            state.window_height = height;
            if width.is_finite() && height.is_finite() {
                state.wall_size = [width, height];
            }
            state.update_wall_width(width);
            state.wall_warm_dirty = true;
        }
        Message::SetWallEffect(effect) => return state.set_wall_effect(effect),
        Message::Scan => return state.scan(),
        Message::SearchChanged(query) => {
            state.query = query;
            state.refresh_wall_view();
        }
        Message::Search => {
            // Jump to the wall with the filter applied, but keep the panel open:
            // the point of the jump is to refine the query against the results.
            state.view = View::Library;
            state.wall_album = None;
            state.album_scroll_to = None;
            state.wall_info = None;
            save_view(View::Library);
            state.wall_tracks_seen = usize::MAX;
            return state.request_thumbs();
        }
        Message::ClearSearch => {
            state.query.clear();
            state.album_scroll_to = None;
            state.refresh_wall_view();
        }
        Message::ScanStarted(result) => state.apply_scan_started(result),
        Message::ScanPolled(result) => return state.apply_scan_polled(result),
        Message::WallArtAllocated { key, tone, result } => {
            state.apply_wall_allocation(key, tone, result)
        }
        _ => {}
    }
    Task::none()
}
