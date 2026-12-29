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

use v1vid_core::api::{
    self, LibrarySnapshot, LibrarySync, LyricsReply, PlaylistSnapshot, PlaylistSummary,
};
use v1vid_core::model::{LoopMode, PlayerState};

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
    Library(Result<LibrarySync, String>),
    Queue(Result<Arc<LibrarySnapshot>, String>),
    Playlists(Result<Vec<PlaylistSummary>, String>),
    PlaylistLoaded {
        id: i64,
        entries: Result<Arc<PlaylistSnapshot>, String>,
    },
    PlaylistCreated(i64),
    Lyrics {
        path: String,
        reply: LyricsReply,
    },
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
    Jump(usize),
    Previous,
    Next,
    PauseResume { pause: bool },
    Stop,
    Loop(LoopMode),
    Seek(u64),
    VolumePreview(f32),
    VolumeCommit(f32),
    LoadQueue,
    LoadPlaylists,
    LoadPlaylist(i64),
    PlaylistPlay { id: i64, index: usize },
    PlaylistAddCurrent { id: i64, path: String },
    PlaylistRemoveCurrent { id: i64, path: String },
    CreatePlaylist { name: String },
    SaveQueueAsPlaylist { name: String },
    LoadLyrics(String),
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
    // Populate the main window immediately, then poll or process commands. A
    // cold start can already have the daemon booting (the lite window spawns it
    // before opening), so a failed initial read must be retried once the
    // daemon answers instead of leaving the library empty until Refresh.
    let mut player_online = send_player(&events);
    let mut library_revision = 0u64;
    let mut library_ok = send_library(&events, &mut library_revision);

    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }

        let command = match commands.recv_timeout(POLL_INTERVAL) {
            Ok(command) => command,
            Err(RecvTimeoutError::Timeout) => {
                player_online = poll_player(
                    &events,
                    &mut library_ok,
                    &mut library_revision,
                    player_online,
                );
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };

        let poll_after = apply_command(&events, command, &mut library_ok, &mut library_revision);
        if poll_after {
            player_online = poll_player(
                &events,
                &mut library_ok,
                &mut library_revision,
                player_online,
            );
        }
    }
}

/// Fetches the player snapshot and, on a reconnect that follows a failed cold
/// start, retries the library list too.
fn poll_player(
    events: &taut::Sender<Event>,
    library_ok: &mut bool,
    library_revision: &mut u64,
    was_online: bool,
) -> bool {
    let online = send_player(events);
    if online && !was_online && !*library_ok {
        *library_ok = send_library(events, library_revision);
    }
    online
}

fn send_player(events: &taut::Sender<Event>) -> bool {
    let result = api::player_state().map_err(|error| error.to_string());
    let online = result.is_ok();
    events.send(Event::Player(result));
    online
}

fn send_library(events: &taut::Sender<Event>, revision: &mut u64) -> bool {
    let result = api::library_sync(*revision).map_err(|error| error.to_string());
    if let Ok(sync) = &result {
        *revision = sync.revision;
    }
    let ok = result.is_ok();
    events.send(Event::Library(result));
    ok
}

fn send_queue(events: &taut::Sender<Event>) {
    events.send(Event::Queue(
        api::player_queue()
            .map(Arc::new)
            .map_err(|error| error.to_string()),
    ));
}

fn send_playlists(events: &taut::Sender<Event>) {
    events.send(Event::Playlists(
        api::playlist_list().map_err(|error| error.to_string()),
    ));
}

fn send_playlist(events: &taut::Sender<Event>, id: i64) {
    events.send(Event::PlaylistLoaded {
        id,
        entries: api::playlist_get(id)
            .map(Arc::new)
            .map_err(|error| error.to_string()),
    });
}

/// Runs one command on the IPC worker. Returns whether the player snapshot
/// should be fetched immediately afterwards; slider previews and list reads
/// avoid that extra round trip because they will be followed by a commit or
/// the next timer poll.
fn apply_command(
    events: &taut::Sender<Event>,
    command: IpcCommand,
    library_ok: &mut bool,
    library_revision: &mut u64,
) -> bool {
    let poll_after = !matches!(
        command,
        IpcCommand::VolumePreview(_)
            | IpcCommand::RefreshLibrary
            | IpcCommand::LoadQueue
            | IpcCommand::LoadPlaylists
            | IpcCommand::LoadPlaylist(_)
            | IpcCommand::PlaylistAddCurrent { .. }
            | IpcCommand::PlaylistRemoveCurrent { .. }
            | IpcCommand::CreatePlaylist { .. }
            | IpcCommand::SaveQueueAsPlaylist { .. }
            | IpcCommand::LoadLyrics(_)
    );

    let result = match command {
        IpcCommand::RefreshLibrary => {
            *library_ok = send_library(events, library_revision);
            Ok(())
        }
        IpcCommand::PlayQueue { paths, index } => api::player_play_queue(&paths, index),
        IpcCommand::Jump(index) => api::player_jump(index),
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
        IpcCommand::LoadQueue => {
            send_queue(events);
            Ok(())
        }
        IpcCommand::LoadPlaylists => {
            send_playlists(events);
            Ok(())
        }
        IpcCommand::LoadPlaylist(id) => {
            send_playlist(events, id);
            Ok(())
        }
        IpcCommand::PlaylistPlay { id, index } => api::playlist_play(id, index),
        IpcCommand::PlaylistAddCurrent { id, path } => {
            let result = api::playlist_add_item(id, &path);
            if result.is_ok() {
                send_playlists(events);
                send_playlist(events, id);
            }
            result
        }
        IpcCommand::PlaylistRemoveCurrent { id, path } => {
            let result = api::playlist_remove_item(id, &path);
            if result.is_ok() {
                send_playlists(events);
                send_playlist(events, id);
            }
            result
        }
        IpcCommand::CreatePlaylist { name } => match api::playlist_create(&name) {
            Ok(created) => {
                events.send(Event::PlaylistCreated(created.id));
                send_playlists(events);
                send_playlist(events, created.id);
                Ok(())
            }
            Err(error) => Err(error),
        },
        IpcCommand::SaveQueueAsPlaylist { name } => {
            let result = api::playlist_save_queue(&name);
            if result.is_ok() {
                send_playlists(events);
            }
            result
        }
        IpcCommand::LoadLyrics(path) => {
            let reply = api::lyrics_lookup(&path).unwrap_or_else(|_| LyricsReply::pending());
            events.send(Event::Lyrics { path, reply });
            Ok(())
        }
    };

    if let Err(error) = result {
        events.send(Event::CommandFailed(error.to_string()));
    }

    poll_after
}
