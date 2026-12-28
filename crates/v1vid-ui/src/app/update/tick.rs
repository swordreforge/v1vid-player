//! Periodic refresh tick routing.

use iced::Task;

use super::*;

pub(super) fn route(state: &mut App) -> Task<Message> {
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
        let slim_status =
            if state.view == View::Tools && state.tools_tab == crate::app::ToolsTab::Slim {
                Task::batch([state.request_slim_status(), state.request_slim_quarantine()])
            } else {
                Task::none()
            };
        let audio_test_status =
            if state.view == View::Tools && state.tools_tab == crate::app::ToolsTab::AudioTest {
                Task::batch([state.refresh_library(), state.request_audio_test_status()])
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
            slim_status,
            audio_test_status,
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
    let spatial_presets = if state.view == View::Eq && state.eq_section == EqSection::Equalizer {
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
    let slim = state.poll_slim();
    let audio_test = state.poll_audio_test();
    Task::batch([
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
        slim,
        audio_test,
    ])
}
