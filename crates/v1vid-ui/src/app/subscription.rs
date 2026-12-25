//! Iced subscriptions: periodic refresh, window resize and drag/wall events.

use std::time::{Duration, Instant};

use iced::Subscription;
use iced::futures::Stream;
use iced::futures::channel::mpsc;

use v1vid_core::model::PlaybackStatus;

use crate::app::{App, EqMessage, Message, StageMessage, View};

/// Samples the daemon's output peak on its own thread and ends when the
/// subscription is dropped (leaving the stage or pausing playback). Owning the
/// socket call here keeps it off both the UI thread and the async executor; the
/// old 40 ms timer called `player_level` synchronously inside `update`.
fn level_worker() -> impl Stream<Item = Message> {
    let (sender, receiver) = mpsc::unbounded();
    let _ = std::thread::Builder::new()
        .name("v1vid-stage-level".into())
        .spawn(move || {
            loop {
                let sample = v1vid_core::api::player_level().ok();
                if sender
                    .unbounded_send(Message::Stage(StageMessage::LevelSample(sample)))
                    .is_err()
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(40));
            }
        });
    receiver
}

pub(super) fn subscription(state: &App) -> Subscription<Message> {
    // While paused or stopped there is no position to advance: polling at 1 s
    // still notices a `ctl play` or another client starting playback, without
    // rebuilding the whole window twice a second. Playback keeps the half-second
    // cadence the progress labels need.
    let metadata_progress = state.metadata_planning || state.metadata_inventory_in_flight;
    let tick_interval = if metadata_progress {
        Duration::from_millis(250)
    } else if state.player.status == PlaybackStatus::Playing {
        Duration::from_millis(500)
    } else {
        Duration::from_secs(1)
    };
    let mut subscriptions = vec![
        iced::time::every(tick_interval).map(|_| Message::Tick),
        iced::window::resize_events().map(|(_id, size)| Message::Resized(size.width, size.height)),
    ];

    // The sweep moves with the position, so playback needs a frame per redraw.
    // Pausing stops the subscription; a seek is a message of its own.
    let stage_playing = state.view == View::Stage && state.player.status == PlaybackStatus::Playing;

    if state.view == View::Stage
        && (state.player.status == PlaybackStatus::Playing || !state.stage.has_position())
    {
        subscriptions.push(iced::window::frames().map(|_| Message::Stage(StageMessage::Frame)));
    }

    // A level sample every 40 ms is enough for the orb and cheap on the
    // socket; it stops when the stage is not playing. The worker owns its own
    // thread so the daemon call never blocks `update`.
    if stage_playing {
        subscriptions.push(Subscription::run(level_worker));
    }

    // The drawer slide only needs frame ticks while it is moving, so the
    // window is not redrawn at display rate the rest of the time.
    if state.drawer.is_animating(Instant::now()) {
        subscriptions.push(iced::window::frames().map(|_| Message::DrawerFrame));
    }

    // Trailing debounce for slider previews: at most one IPC write per
    // 60 ms while the draft is dirty. The tick clears the flag, so the
    // subscription stops as soon as the drag pauses.
    if state.eq_editor.preview_pending || state.spatial_editor.preview_pending {
        subscriptions.push(
            iced::time::every(Duration::from_millis(60))
                .map(|_| Message::Eq(EqMessage::PreviewTick)),
        );
    }

    // Modifier changes and keys are not part of canvas events, so the curve
    // learns about Shift, arrows and Esc from the window instead. Keys only
    // count when no widget captured them, so a focused text field keeps its
    // arrows. The update router forwards these to the spatial editor while
    // its section is active.
    //
    // Only the EQ page consumes these messages; keeping the listener attached
    // everywhere would turn every modifier press or click on another page into
    // a full update + view rebuild.
    if state.view == View::Eq {
        subscriptions.push(iced::event::listen_with(
            |event, status, _window| match event {
                iced::Event::Keyboard(iced::keyboard::Event::ModifiersChanged(modifiers)) => {
                    Some(Message::ShiftHeld(modifiers.shift()))
                }
                iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
                    key: iced::keyboard::Key::Named(named),
                    ..
                }) if status == iced::event::Status::Ignored => match named {
                    iced::keyboard::key::Named::Escape => Some(Message::Eq(EqMessage::CancelPress)),
                    iced::keyboard::key::Named::ArrowLeft
                    | iced::keyboard::key::Named::ArrowRight
                    | iced::keyboard::key::Named::ArrowUp
                    | iced::keyboard::key::Named::ArrowDown => {
                        Some(Message::Eq(EqMessage::NudgeKey(named)))
                    }
                    _ => None,
                },
                iced::Event::Keyboard(iced::keyboard::Event::KeyReleased {
                    key:
                        iced::keyboard::Key::Named(
                            iced::keyboard::key::Named::ArrowLeft
                            | iced::keyboard::key::Named::ArrowRight
                            | iced::keyboard::key::Named::ArrowUp
                            | iced::keyboard::key::Named::ArrowDown,
                        ),
                    ..
                }) => Some(Message::Eq(EqMessage::NudgeRelease)),
                iced::Event::Mouse(iced::mouse::Event::ButtonPressed(
                    iced::mouse::Button::Left,
                )) => Some(Message::Eq(EqMessage::PointerPressed)),
                _ => None,
            },
        ));
    }

    // `OpenAlbum` remembers the row to jump to, but the scroll operation only
    // reaches the tree the previous view built. One short interval later the
    // album page has replaced the wall; `AlbumScroll` takes the row, which
    // drops this subscription again.
    if state.album_scroll_to.is_some() {
        subscriptions
            .push(iced::time::every(Duration::from_millis(30)).map(|_| Message::AlbumScroll));
    }

    // A drag has to follow window-level events until the button is released,
    // otherwise the divider and the wall stop tracking once the cursor leaves
    // their own bounds.
    if state.wall_dragging {
        subscriptions.push(iced::event::listen_with(
            |event, _status, _window| match event {
                iced::Event::Mouse(iced::mouse::Event::CursorMoved { position }) => Some(
                    Message::WallHover(position.x, position.y, f32::NAN, f32::NAN),
                ),
                iced::Event::Mouse(iced::mouse::Event::ButtonReleased(
                    iced::mouse::Button::Left,
                )) => Some(Message::WallRelease),
                _ => None,
            },
        ));
    }

    Subscription::batch(subscriptions)
}
