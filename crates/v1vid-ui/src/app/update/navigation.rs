//! Navigation message routing.

use iced::Task;

use super::*;
use crate::app::Message;

pub(super) fn route(state: &mut App, message: Message) -> Task<Message> {
    match message {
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
        Message::OpenEqSection(section) => {
            state.wall_info = None;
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
        Message::SelectView(view) => {
            // Navigating is an acknowledgement: a failed action's alert does
            // not follow the user to another page.
            state.status_level = v1vid_core::model::NoticeLevel::Info;
            state.wall_info = None;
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
            let slim = if view == View::Tools && state.tools_tab == crate::app::ToolsTab::Slim {
                Task::batch([state.request_slim_status(), state.request_slim_quarantine()])
            } else {
                Task::none()
            };
            let audio_test =
                if view == View::Tools && state.tools_tab == crate::app::ToolsTab::AudioTest {
                    Task::batch([state.refresh_library(), state.request_audio_test_status()])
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
                    slim,
                    audio_test,
                    state.request_thumbs(),
                ]);
            }
            return Task::batch([
                input, fonts, device, eq, vocal, organize, metadata, slim, audio_test,
            ]);
        }
        _ => {}
    }
    Task::none()
}

#[cfg(windows)]
pub(super) fn wallpaper_window(state: &mut App, hwnd: u64) -> Task<Message> {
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
    Task::none()
}
