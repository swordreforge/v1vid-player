//! Message routing for the main window.

use std::time::{Duration, Instant};

use iced::Task;

use v1vid_core::api;

use super::eq::{freq_from_log, q_from_log};
use super::{App, BarSide, DrawerTab, Message, View, save_view};

/// How long a wheel-browsed lyric position is held before following playback.
const LYRICS_BROWSE_HOLD: Duration = Duration::from_secs(3);

pub(super) fn update(state: &mut App, message: Message) -> Task<Message> {
    let task = route(state, message);

    // Artwork is checked after every message, so a track change from any source
    // (poll, keyboard, playlist) picks up its cover without each caller knowing.
    Task::batch([task, state.ensure_palette()])
}

fn route(state: &mut App, message: Message) -> Task<Message> {
    match message {
        Message::Tick => {
            if !state.loaded {
                state.loaded = true;
                state.poll();
                // The layer surface only exists once the first tick runs, so the
                // wallpaper input region is applied here rather than at boot.
                return Task::batch([
                    iced::window::latest()
                        .and_then(iced::window::size)
                        .map(|size| Message::Resized(size.width)),
                    state.wallpaper_input_task(),
                    state.refresh_library(),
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
            state.poll();
            let scan = state.poll_scan();
            if state.drawer.value() {
                state.refresh_queue();
            }
            let thumbs = if state.view == View::Library {
                state.request_thumbs()
            } else {
                Task::none()
            };
            let eq = if state.view == View::Eq && !state.eq_editor.loaded {
                state.open_eq()
            } else {
                Task::none()
            };
            let spectrum = if state.view == View::Eq {
                state.request_spectrum()
            } else {
                Task::none()
            };
            return Task::batch([device, scan, thumbs, eq, spectrum]);
        }
        Message::Refresh => return state.refresh_library(),
        Message::LibraryLoaded(result) => state.apply_library(result),
        Message::SetDefaultView(view) => state.set_default_view(view),
        Message::SetNaturalScroll(enabled) => state.set_natural_scroll(enabled),
        Message::SetFrost(enabled) => state.set_frost(enabled),
        Message::SetSafeInset(inset) => return state.set_safe_inset(inset),
        Message::SetBarHint(enabled) => state.set_bar_hint(enabled),
        Message::SetWindowMode(mode) => state.set_window_mode(mode),
        Message::SetAudioMode(mode) => return state.set_audio_mode(mode),
        Message::EqLoaded(result) => state.apply_eq_loaded(result),
        Message::EqEnable(enabled) => state.set_eq_enabled(enabled),
        Message::EqSelectBand(index) => state.select_eq_band(index),
        Message::EqPresetLoad(name) => state.load_eq_preset(name),
        Message::EqFlat => state.eq_flat(),
        Message::EqRefresh => {
            state.commit_eq_if_pending();
            state.eq_editor.loaded = false;
            state.restart_spectrum();
            return state.open_eq();
        }
        Message::EqView(x, y) => state.eq_set_view((x, y)),
        Message::EqResetView => state.eq_reset_view(),
        Message::EqBandGain(value) => {
            state.edit_selected_band(|band| band.gain_db = value.clamp(-24.0, 24.0));
        }
        Message::EqBandFreq(log) => {
            state.edit_selected_band(|band| band.freq = freq_from_log(log));
        }
        Message::EqBandQ(log) => {
            state.edit_selected_band(|band| band.q = q_from_log(log));
        }
        Message::EqCurvePress(hit, freq, gain) => state.curve_press(hit, freq, gain),
        Message::EqCurveDrag(freq, gain) => state.move_selected_band(freq, gain),
        Message::EqWheelQ(index, steps) => state.nudge_eq_q(index, steps),
        Message::EqWheelGain(index, steps) => state.nudge_eq_gain(index, steps),
        Message::ShiftHeld(held) => state.shift_held = held,
        Message::EqNudgeKey(key) => {
            if state.view == View::Eq && !state.eq_editor.text_focused {
                state.nudge_selected_eq(key);
            }
        }
        Message::EqNudgeRelease => state.end_nudge(),
        Message::EqPointerPressed => {
            if state.view == View::Eq {
                use super::eq::{IMPORT_PATH_INPUT, PRESET_NAME_INPUT};
                return iced::widget::operation::is_focused(PRESET_NAME_INPUT).then(|name| {
                    iced::widget::operation::is_focused(IMPORT_PATH_INPUT)
                        .map(move |import| Message::EqFocusChecked(name, import))
                });
            }
        }
        Message::EqFocusChecked(name, import) => state.eq_editor.text_focused = name || import,
        Message::EqCancelPress => state.cancel_curve_press(),
        Message::EqBandCommit => state.commit_eq(),
        Message::EqToggleBand(index) => state.toggle_eq_band(index),
        Message::EqKind(kind) => state.set_eq_kind(kind),
        Message::EqToggleDynamic => state.toggle_eq_dynamic(),
        Message::EqDynamicMode(mode) => state.set_eq_dynamic_mode(mode),
        Message::EqDynamicThreshold(value) => {
            state.edit_selected_dynamic(|dynamic| {
                dynamic.threshold_db = value.clamp(-60.0, 0.0);
            });
        }
        Message::EqDynamicRatio(value) => {
            state.edit_selected_dynamic(|dynamic| {
                dynamic.ratio = value.clamp(1.0, 20.0);
            });
        }
        Message::EqDynamicAttack(value) => {
            state.edit_selected_dynamic(|dynamic| {
                dynamic.attack_ms = value.clamp(0.5, 200.0);
            });
        }
        Message::EqDynamicRelease(value) => {
            state.edit_selected_dynamic(|dynamic| {
                dynamic.release_ms = value.clamp(5.0, 2_000.0);
            });
        }
        Message::EqDynamicRange(value) => {
            state.edit_selected_dynamic(|dynamic| {
                dynamic.range_db = value.clamp(0.0, 24.0);
            });
        }
        Message::EqDynamicDetectAuto(auto) => state.set_eq_dynamic_detect_auto(auto),
        Message::EqDynamicDetectQ(value) => {
            state.edit_selected_dynamic(|dynamic| {
                dynamic.detect_q = Some(value.clamp(0.5, 4.0));
            });
        }
        Message::EqSolo(index) => state.toggle_eq_solo(index),
        Message::EqAddBand => state.add_eq_band(),
        Message::EqRemoveBand => state.remove_eq_band(),
        Message::EqPresetNameChanged(name) => state.set_eq_preset_name(name),
        Message::EqSavePreset => state.save_eq_preset(false),
        Message::EqRenamePreset => state.save_eq_preset(true),
        Message::EqDeletePreset => state.delete_eq_preset(),
        Message::EqImportPathChanged(path) => state.set_eq_import_path(path),
        Message::EqImport => state.import_eq(),
        Message::EqCopyToB => state.copy_eq_to_b(),
        Message::EqToggleAB => state.toggle_eq_ab(),
        Message::EqUndo => state.eq_undo(),
        Message::EqRedo => state.eq_redo(),
        Message::EqPreviewTick => state.preview_eq(),
        Message::EqToggleSpectrum => state.toggle_spectrum(),
        Message::EqSpectrumLoaded(result) => state.apply_spectrum(result),
        // Routed to the layer shell by `TryFrom`; it never reaches `update`.
        Message::ShellAction(_) => {}
        Message::FontQueryChanged(query) => state.font_query = query,
        Message::SelectFont(family) => state.set_font(family),
        Message::SelectTextScale(scale) => state.set_text_scale(scale),
        Message::RestartUi => state.restart_ui(),
        Message::SelectView(view) => {
            if state.view == View::Eq && view != View::Eq {
                state.commit_eq_if_pending();
                state.leave_eq();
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
                state.open_eq()
            } else {
                Task::none()
            };
            let fonts = if view == View::Settings {
                // Reading the stored endpoint on entry keeps the field honest
                // even if `ctl` changed it while the page was closed.
                state.load_meting_url();
                state.ensure_fonts()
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
                return Task::batch([input, fonts, device, eq, state.request_thumbs()]);
            }
            return Task::batch([input, fonts, device, eq]);
        }
        Message::OpenAlbum(key) => {
            state.wall_album = Some(key);
            state.search_open = false;
        }
        Message::CloseAlbum => state.wall_album = None,
        Message::WallHover(x, y, width, height) => state.wall_hover_at(x, y, width, height),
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
                state.refresh_queue();
                state.refresh_playlists();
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
                state.refresh_playlists();
            }
        }
        Message::JumpQueue(index) => state.jump_queue(index),
        Message::OpenPlaylist(id) => state.open_playlist_summary(id),
        Message::ClosePlaylist => state.close_playlist(),
        Message::PlayPlaylist(id, index) => state.play_playlist(id, index),
        Message::PlaylistNameChanged(name) => state.playlist_name = name,
        Message::SaveQueueAsPlaylist => state.save_queue_as_playlist(),
        Message::DeletePlaylist(id) => state.delete_playlist(id),
        Message::RemovePlaylistItem(id, path) => match api::playlist_remove_item(id, &path) {
            Ok(_) => {
                state.open_playlist_summary(id);
                state.refresh_playlists();
            }
            Err(error) => state.status = format!("remove item: {error}"),
        },
        Message::OpenAddPicker => {
            state.add_picker_open = true;
            state.refresh_playlists();
        }
        Message::CloseAddPicker => state.add_picker_open = false,
        Message::AddCurrentTo(id) => state.add_current_to(id),
        Message::NewListNameChanged(name) => state.new_list_name = name,
        Message::OpenDrawerNewList => {
            state.drawer_new_open = true;
            state.drawer_new_name.clear();
        }
        Message::DrawerNewNameChanged(name) => state.drawer_new_name = name,
        Message::ConfirmDrawerNewList => {
            let name = state.drawer_new_name.trim().to_string();
            if name.is_empty() {
                state.status = "输入歌单名称".into();
            } else {
                match api::playlist_create(&name) {
                    Ok(_) => {
                        state.drawer_new_open = false;
                        state.drawer_new_name.clear();
                        state.refresh_playlists();
                    }
                    Err(error) => state.status = format!("create playlist: {error}"),
                }
            }
        }
        Message::CancelDrawerNewList => {
            state.drawer_new_open = false;
            state.drawer_new_name.clear();
        }
        Message::CreateListAndAddCurrent => state.create_list_and_add_current(),
        Message::BarsExit(side) => {
            if state.bar_hover == Some(side) {
                state.bar_hover = None;
            }
            return state.sync_wallpaper_input();
        }
        Message::ArtReady(result) => state.apply_art(result),
        Message::FontsReady(families) => {
            state.font_families = families;
            state.fonts_loaded = true;
        }
        Message::ThumbReady(key, thumb) => {
            // The worker deals in paths; the handle is built once here so the
            // wall can clone it on every frame instead of rebuilding it.
            let thumb = thumb.map(iced::widget::image::Handle::from_path);
            state.wall_thumbs.insert(key, thumb);
        }
        Message::PlayAlbum(key, start) => state.play_album(&key, start),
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
        Message::Resized(width) => state.window_width = width,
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
        Message::LyricSeek(index) => state.seek_to_lyric(index),
        Message::LyricHover(index) => state.lyric_hover = index,
        Message::Scan => state.scan(),
        Message::SearchChanged(query) => state.query = query,
        Message::Search => {
            // Jump to the wall with the filter applied, but keep the panel open:
            // the point of the jump is to refine the query against the results.
            state.view = View::Library;
            state.wall_album = None;
            save_view(View::Library);
            state.wall_tracks_seen = usize::MAX;
            return state.request_thumbs();
        }
        Message::ClearSearch => state.query.clear(),
        Message::Select(index) => state.select(index),
        Message::PlaySelected => state.play_selected(),
        Message::TogglePause => state.toggle_pause(),
        Message::Next => state.next(),
        Message::Previous => state.previous(),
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
        Message::SeekChanged(position) => {
            state.seeking = true;
            state.seek_position = position;
        }
        Message::SeekCommit => state.commit_seek(),
        Message::Stop => {
            if let Err(error) = api::player_stop() {
                state.status = format!("stop: {error}");
            }
            state.seeking = false;
            state.poll()
        }
        Message::Volume(volume) => {
            if let Err(error) = api::player_volume(volume) {
                state.status = format!("volume: {error}");
            }
            state.player.volume = volume;
        }
        Message::HardwareVolume(volume) => {
            if let Err(error) = api::player_hardware_volume(volume) {
                state.status = format!("hardware volume: {error}");
            }
            state.player.hardware_volume = Some(volume);
        }
    }

    Task::none()
}
