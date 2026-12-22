//! Background IPC and cover workers.
//!
//! The UI must never block on a socket read or image decode. Both workers are
//! long-lived threads shared by the whole process; one owns the serialized IPC
//! commands and the player poll, the other owns cover decoding and discards
//! stale requests before doing expensive work.

use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::time::Duration;

use v1vid_core::api;
use v1vid_core::model::{LoopMode, PlayerState, Track};

use crate::cover::{self, CoverCommand};

/// How often the player snapshot is refreshed while no command is running.
/// This mirrors the full UI's polling cadence without creating a thread per
/// tick.
pub const POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Results sent from workers back to the UI thread. Delivering a message wakes
/// the taut event loop through the channel's waker.
#[derive(Debug)]
pub enum Event {
    Player(Result<PlayerState, String>),
    Library(Result<Vec<Track>, String>),
    Cover {
        key: String,
        picture: Option<(usize, Vec<u32>)>,
    },
    CommandFailed(String),
}

/// Serialized writes and reads owned by the IPC worker. Slider previews are
/// marked separately so the worker can skip the immediate player-state poll
/// that follows every committed command; the next timer tick still refreshes
/// the snapshot.
#[derive(Debug)]
pub enum IpcCommand {
    RefreshLibrary,
    PlayQueue { paths: Vec<String>, index: usize },
    Previous,
    Next,
    PauseResume { pause: bool },
    Stop,
    Loop(LoopMode),
    Seek(u64),
    VolumePreview(f32),
    VolumeCommit(f32),
}

pub fn spawn(
    events: taut::Sender<Event>,
    ipc_commands: Receiver<IpcCommand>,
    cover_commands: Receiver<CoverCommand>,
    stop: Arc<AtomicBool>,
) {
    let ipc_events = events.clone();
    let ipc_stop = Arc::clone(&stop);
    if let Err(error) = thread::Builder::new()
        .name("v1vid-lite-ipc".into())
        .spawn(move || run_ipc(ipc_events, ipc_commands, ipc_stop))
    {
        eprintln!("v1vid-lite: cannot start IPC worker: {error}");
    }

    cover::spawn_worker(events, cover_commands, stop);
}

fn run_ipc(events: taut::Sender<Event>, commands: Receiver<IpcCommand>, stop: Arc<AtomicBool>) {
    // Populate the main window immediately, then poll or process commands.
    send_player(&events);
    send_library(&events);

    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }

        let command = match commands.recv_timeout(POLL_INTERVAL) {
            Ok(command) => command,
            Err(RecvTimeoutError::Timeout) => {
                send_player(&events);
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };

        let poll_after = apply_command(&events, command);
        if poll_after {
            send_player(&events);
        }
    }
}

fn send_player(events: &taut::Sender<Event>) {
    events.send(Event::Player(
        api::player_state().map_err(|error| error.to_string()),
    ));
}

fn send_library(events: &taut::Sender<Event>) {
    events.send(Event::Library(
        api::library_list().map_err(|error| error.to_string()),
    ));
}

/// Runs one command on the IPC worker. Returns whether the player snapshot
/// should be fetched immediately afterwards; slider previews avoid that extra
/// round trip because they will be followed by a commit or the next poll.
fn apply_command(events: &taut::Sender<Event>, command: IpcCommand) -> bool {
    let poll_after = !matches!(
        command,
        IpcCommand::VolumePreview(_) | IpcCommand::RefreshLibrary
    );

    let result = match command {
        IpcCommand::RefreshLibrary => {
            send_library(events);
            Ok(())
        }
        IpcCommand::PlayQueue { paths, index } => api::player_play_queue(&paths, index),
        IpcCommand::Previous => api::player_previous(),
        IpcCommand::Next => api::player_next(),
        IpcCommand::PauseResume { pause } => {
            if pause {
                api::player_pause()
            } else {
                api::player_resume()
            }
        }
        IpcCommand::Stop => api::player_stop(),
        IpcCommand::Loop(mode) => api::player_loop(mode),
        IpcCommand::Seek(position_ms) => api::player_seek(position_ms),
        IpcCommand::VolumePreview(volume) => api::player_volume_preview(volume),
        IpcCommand::VolumeCommit(volume) => api::player_volume(volume),
    };

    if let Err(error) = result {
        events.send(Event::CommandFailed(error.to_string()));
    }

    poll_after
}
