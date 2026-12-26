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

fn route(state: &mut App, message: Message) -> Task<Message> {
    match message {
        Message::Tick => {
            if !state.loaded {
                state.loaded = true;
                let poll = state.request_poll();
                // The layer surface only exists once the first tick runs, so the
                // wallpaper input region is applied here rather than at boot.
                // Windows also needs the HWND before it can parent the window.
                #[cfg(windows)]
                let wallpaper = state.request_wallpaper_attach();
                #[cfg(not(windows))]
                let wallpaper = Task::none();
                let vocal = state.refresh_vocal();
                let vocal_status = if state.view == View::Tools {
                    state.request_vocal_status()
                } else {
                    Task::none()
                };
                let organize_status = if state.view == View::Tools {
                    state.request_organize_status()
                } else {
                    Task::none()
                };
                let metadata_status = if state.view == View::Tools {
                    state.request_metadata_status()
                } else {
                    Task::none()
                };
                return Task::batch([
                    iced::window::latest()
                        .and_then(iced::window::size)
                        .map(|size| Message::Resized(size.width, size.height)),
                    state.wallpaper_input_task(),
                    state.refresh_library(),
                    poll,
                    wallpaper,
                    vocal,
                    vocal_status,
                    organize_status,
                    metadata_status,
                ]);
            }
            let device = if state.view == View::Device && state.dac.is_none() {
                state.refresh_device()
            } else {
                Task::none()
            };
            if state
                .lyrics_browse_at
                .is_some_and(|at| at.elapsed() >= LYRICS_BROWSE_HOLD)
            {
                state.lyrics_browse = 0.0;
                state.lyrics_browse_at = None;
            }
            let poll = state.request_poll();
            let scan = state.poll_scan();
            let queue = if state.drawer.value()
                && state
                    .queue_polled_at
                    .is_none_or(|at| at.elapsed() >= QUEUE_POLL)
            {
                state.refresh_queue()
            } else {
                Task::none()
            };
            let thumbs = if state.view == View::Library {
                state.request_thumbs()
            } else {
                Task::none()
            };
            let eq = if state.view == View::Eq && state.eq_section == EqSection::Equalizer {
                if !state.eq_editor.loaded {
                    state.open_eq()
                } else {
                    Task::none()
                }
            } else {
                Task::none()
            };
            let spatial = if state.view == View::Eq && state.eq_section == EqSection::Spatial {
                if !state.spatial_editor.loaded {
                    state.open_spatial()
                } else {
                    Task::none()
                }
            } else {
                Task::none()
            };
            let spatial_presets =
                if state.view == View::Eq && state.eq_section == EqSection::Equalizer {
                    state.open_spatial_if_needed()
                } else {
                    Task::none()
                };
            let spectrum = if state.view == View::Eq && state.eq_section == EqSection::Equalizer {
                state.request_spectrum()
            } else {
                Task::none()
            };
            let vocal = state.poll_vocal();
            let organize = state.poll_organize();
            let metadata = state.poll_metadata();
            return Task::batch([
                device,
                poll,
                scan,
                queue,
                thumbs,
                eq,
                spatial,
                spatial_presets,
                spectrum,
                vocal,
                organize,
                metadata,
            ]);
        }
        Message::Refresh => return state.refresh_library(),
        Message::LibraryLoaded(result) => {
            let follow = state.apply_library(result);
            let vocal = state.refresh_vocal();
            if state.view == View::Library {
                return Task::batch([follow, vocal, state.request_thumbs()]);
            }
            return Task::batch([follow, vocal]);
        }
        Message::SetDefaultView(view) => state.set_default_view(view),
        Message::SetNaturalScroll(enabled) => state.set_natural_scroll(enabled),
        Message::SetFrost(enabled) => state.set_frost(enabled),
        Message::BarBlur(radius) => state.set_bar_blur(radius),
        Message::BarBlurCommit => state.commit_bar_blur(),
        Message::SetSafeInset(inset) => return state.set_safe_inset(inset),
        Message::SetBarHint(enabled) => state.set_bar_hint(enabled),
        Message::SetWindowMode(mode) => state.set_window_mode(mode),
        #[cfg(windows)]
        Message::WallpaperWindow(hwnd) => {
            match crate::wallpaper::attach(hwnd, state.safe_top_inset()) {
                Some(host) => state.wallpaper_host = Some(host),
                None => {
                    state.status = "壁纸模式挂载失败，已切换为普通窗口".into();
                    // Persist the fallback through the daemon and restart as a
                    // window; a wallpaper that cannot attach must not leave the
                    // app in a hidden borderless state.
                    state.request_frontend_surface("window", false);
                    crate::wallpaper::show_as_window(hwnd);
                }
            }
        }
        Message::SetAudioMode(mode) => return state.set_audio_mode(mode),
        Message::SetDsdMode(mode) => return state.set_dsd_mode(mode),
        Message::SetDsdMax(max) => return state.set_dsd_max(max),
        Message::SetDsdConvert(enabled) => return state.set_dsd_convert(enabled),
        Message::Eq(message) => return state.update_eq(message),
        Message::Spatial(message) => return state.update_spatial(message),
        Message::OpenEqSection(section) => {
            let same_view = state.view == View::Eq;
            if same_view && state.eq_section == section {
                return Task::none();
            }
            if state.eq_section == EqSection::Equalizer {
                state.commit_eq_if_pending();
                state.leave_eq();
            } else {
                state.commit_spatial_if_pending();
            }
            state.eq_section = section;
            save_eq_section(section);
            let was_disguised = state.wallpaper_disguised();
            state.view = View::Eq;
            save_view(View::Eq);
            let load = match section {
                EqSection::Equalizer => {
                    if !state.eq_editor.loaded {
                        state.open_eq()
                    } else {
                        state.open_spatial_if_needed()
                    }
                }
                EqSection::Spatial => {
                    state.spatial_editor.loaded = false;
                    state.open_spatial()
                }
            };
            let input = if was_disguised != state.wallpaper_disguised() {
                state.wallpaper_input_task()
            } else {
                Task::none()
            };
            return Task::batch([input, load]);
        }
        Message::ShiftHeld(held) => state.shift_held = held,
        // Routed to the layer shell by `TryFrom`; it never reaches `update`.
        #[cfg(target_os = "linux")]
        Message::ShellAction(_) => {}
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
        Message::Stage(message) => state.update_stage(message),
        Message::ShaderEdit(message) => return state.update_shader_edit(message),
        Message::SelectView(view) => {
            // Navigating is an acknowledgement: a failed action's alert does
            // not follow the user to another page.
            state.status_level = v1vid_core::model::NoticeLevel::Info;
            if view == View::Library {
                // The library tab (and the wordmark, which sends the same
                // message) is the wall, not the album that happened to be open
                // last: selecting it leaves the album page.
                state.wall_album = None;
                state.album_scroll_to = None;
            }
            if state.view == View::Eq && view != View::Eq {
                state.commit_eq_if_pending();
                state.leave_eq();
                state.commit_spatial_if_pending();
            }
            let was_disguised = state.wallpaper_disguised();
            state.view = view;
            save_view(view);
            let device = if view == View::Device {
                state.refresh_device()
            } else {
                Task::none()
            };
            let eq = if view == View::Eq {
                // Re-selecting the tab reloads; finish any in-flight slider
                // preview first so the reload cannot lose the latest step.
                state.commit_eq_if_pending();
                state.commit_spatial_if_pending();
                match state.eq_section {
                    EqSection::Equalizer => state.open_eq(),
                    EqSection::Spatial => state.open_spatial(),
                }
            } else {
                Task::none()
            };
            let fonts = if view == View::Settings {
                // Reading the stored state on entry keeps the fields honest
                // even if `ctl` changed them while the page was closed. Both
                // reads run on workers so a slow daemon cannot stall the switch.
                let fonts = state.ensure_fonts();
                let settings = state.request_settings_load();
                Task::batch([fonts, settings])
            } else {
                Task::none()
            };
            let vocal = if view == View::Tools {
                Task::batch([state.refresh_vocal(), state.request_vocal_status()])
            } else if view == View::Library {
                state.refresh_vocal()
            } else {
                Task::none()
            };
            let organize = if view == View::Tools {
                state.request_organize_status()
            } else {
                Task::none()
            };
            let metadata = if view == View::Tools {
                state.request_metadata_status()
            } else {
                Task::none()
            };
            if view == View::Wallpaper {
                state.bar_hover = None;
            }
            // The input region only changes when the disguise state does.
            let input = if was_disguised != state.wallpaper_disguised() {
                state.wallpaper_input_task()
            } else {
                Task::none()
            };
            if view == View::Library {
                state.wall_tracks_seen = usize::MAX;
                state.bar_hover = None;
                return Task::batch([
                    input,
                    fonts,
                    device,
                    eq,
                    vocal,
                    organize,
                    metadata,
                    state.request_thumbs(),
                ]);
            }
            return Task::batch([input, fonts, device, eq, vocal, organize, metadata]);
        }
        Message::OpenAlbum(key) => {
            // The query stays active, so the album can mark the tracks it was
            // found by and jump to the first one once the page is on screen.
            state.album_scroll_to = state.album_match_index(&key);
            state.wall_album = Some(key);
            state.search_open = false;
        }
        Message::CloseAlbum => {
            state.wall_album = None;
            state.album_scroll_to = None;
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
        Message::WallHover(x, y, width, height) => state.wall_hover_at(x, y, width, height),
        Message::WallLeave => {
            // The pointer left the wall (or a floating bar took it); the wall
            // is dimmed by default again, so no focus remains.
            if !state.wall_dragging {
                state.wall_hover = None;
            }
        }
        Message::WallPress => {
            state.wall_dragging = true;
            state.wall_moved = 0.0;
            state.wall_press = state.wall_hover;
        }
        Message::WallRelease => state.wall_released(),
        Message::WallWheel(dx, dy) => {
            let sign = state.scroll_sign();
            state.wall_offset[0] += dx * sign;
            state.wall_offset[1] += dy * sign;
            state.wall_warm_dirty = true;
        }
        Message::BarsEnter(side) => {
            state.bar_hover = Some(side);
            return state.sync_wallpaper_input();
        }
        Message::ToggleSearch => {
            state.search_open = !state.search_open;
            state.bar_hover = Some(BarSide::Top);
        }
        Message::CloseSearch => state.search_open = false,
        Message::ToggleDrawer => {
            let opening = !state.drawer.value();
            state.drawer.go_mut(opening, Instant::now());
            if opening {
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
        Message::FontsReady(families) => {
            state.font_families = families;
            state.fonts_loaded = true;
        }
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
        Message::LyricsWheel(delta) => {
            let lines = match delta {
                iced::mouse::ScrollDelta::Lines { y, .. } => y,
                iced::mouse::ScrollDelta::Pixels { y, .. } => y / 40.0,
            };
            state.lyrics_browse -= lines * state.scroll_sign();
            state.lyrics_browse_at = Some(Instant::now());
        }
        Message::MetingUrlChanged(url) => state.meting_url = url,
        Message::MetingUrlCommit => state.commit_meting_url(),
        Message::RootDraftChanged(path) => state.root_draft = path,
        Message::RootAdd => state.add_root(),
        Message::RootRemove(path) => state.remove_root(&path),
        Message::SetStrictCovers(enabled) => state.set_strict_covers(enabled),
        Message::SetWallEffect(effect) => return state.set_wall_effect(effect),
        Message::LyricSeek(index) => return state.seek_to_lyric(index),
        Message::LyricHover(index) => state.lyric_hover = index,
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
            save_view(View::Library);
            state.wall_tracks_seen = usize::MAX;
            return state.request_thumbs();
        }
        Message::ClearSearch => {
            state.query.clear();
            state.album_scroll_to = None;
            state.refresh_wall_view();
        }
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
        Message::ScanStarted(result) => state.apply_scan_started(result),
        Message::ScanPolled(result) => return state.apply_scan_polled(result),
        Message::QueueLoaded(result) => return state.apply_queue_loaded(result),
        Message::PlaylistsLoaded(result) => return state.apply_playlists_loaded(result),
        Message::PlaylistEntriesLoaded(id, result) => state.apply_playlist_entries(id, result),
        Message::SettingsLoaded(snapshot) => state.apply_settings_loaded(snapshot),
        Message::WallArtAllocated { key, tone, result } => {
            state.apply_wall_allocation(key, tone, result)
        }
        Message::ControlDone(outcome) => state.apply_control_done(outcome),
        Message::EqDone(outcome) => state.apply_eq_done(outcome),
        Message::SpatialDone(outcome) => state.apply_spatial_done(outcome),
    }

    Task::none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::App;

    #[test]
    fn selecting_the_library_tab_leaves_an_open_album() {
        let mut app = App {
            wall_album: Some("album-key".into()),
            ..App::default()
        };

        let _ = update(&mut app, Message::SelectView(View::Library));

        assert!(app.wall_album.is_none());
    }
}
