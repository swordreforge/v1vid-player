//! Main-window state and immediate-mode view for `v1vid-lite`.
//!
//! The view is deliberately flat and opaque: no backdrop blur, no live
//! animations, and only the visible rows of the library are described. All
//! side effects are either local UI state updates or messages to the worker
//! threads; the UI thread never performs IPC or image decoding.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::Instant;

use taut::Picture;
use v1vid_core::api::{LibrarySnapshot, PlaylistSnapshot, PlaylistSummary};
use v1vid_core::lyrics::LyricDoc;
use v1vid_core::model::PlayerState;

use crate::cover::CoverCommand;
use crate::worker::{Event, IpcCommand};

const TRACK_ROW_HEIGHT: f32 = 34.0;
const LYRIC_ROW_HEIGHT: f32 = 58.0;
const TAB_LIBRARY: usize = 0;
const TAB_QUEUE: usize = 1;
const TAB_PLAYLISTS: usize = 2;
const TAB_LYRICS: usize = 3;

struct RowMeta {
    quality: String,
    duration: String,
}

pub struct LiteApp {
    events: Option<taut::Channel<Event>>,
    ipc_commands: Option<Sender<IpcCommand>>,
    cover_commands: Option<Sender<CoverCommand>>,
    stop_workers: Option<Arc<AtomicBool>>,

    daemon_online: bool,
    polled: bool,
    status: String,

    player: PlayerState,
    volume: f32,
    volume_dragging: bool,
    seek_value: f32,
    seek_dragging: bool,

    tab: usize,
    tracks: Arc<LibrarySnapshot>,
    row_meta: Vec<RowMeta>,
    visible: Vec<usize>,
    query: String,
    queue: Arc<LibrarySnapshot>,
    queue_meta: Vec<RowMeta>,
    playlists: Vec<PlaylistSummary>,
    playlists_loaded: bool,
    selected_playlist: Option<i64>,
    playlist_entries: Arc<PlaylistSnapshot>,
    playlist_meta: Vec<Option<RowMeta>>,
    playlist_loading: bool,
    playlist_name_input: String,
    lyrics: Option<LyricDoc>,
    lyrics_for: Option<String>,
    lyrics_pending: Option<String>,
    lyrics_retry_at: Option<Instant>,
    /// Terminal lookup answer for the current track; stops IPC retries.
    lyrics_settled: bool,
    lyrics_scrolled: Option<(String, usize)>,

    cover_key: Option<String>,
    cover_loading: bool,
    cover_failed: bool,
    cover_picture: Option<Picture>,
}

impl Default for LiteApp {
    fn default() -> Self {
        Self {
            events: None,
            ipc_commands: None,
            cover_commands: None,
            stop_workers: None,
            daemon_online: false,
            polled: false,
            status: String::new(),
            player: PlayerState::default(),
            volume: 0.0,
            volume_dragging: false,
            seek_value: 0.0,
            seek_dragging: false,
            tab: TAB_LIBRARY,
            tracks: Arc::new(LibrarySnapshot::default()),
            row_meta: Vec::new(),
            visible: Vec::new(),
            query: String::new(),
            queue: Arc::new(LibrarySnapshot::default()),
            queue_meta: Vec::new(),
            playlists: Vec::new(),
            playlists_loaded: false,
            selected_playlist: None,
            playlist_entries: Arc::new(PlaylistSnapshot::default()),
            playlist_meta: Vec::new(),
            playlist_loading: false,
            playlist_name_input: String::new(),
            lyrics: None,
            lyrics_for: None,
            lyrics_pending: None,
            lyrics_retry_at: None,
            lyrics_settled: false,
            lyrics_scrolled: None,
            cover_key: None,
            cover_loading: false,
            cover_failed: false,
            cover_picture: None,
        }
    }
}

impl Drop for LiteApp {
    fn drop(&mut self) {
        if let Some(stop) = &self.stop_workers {
            stop.store(true, Ordering::Relaxed);
        }
    }
}

mod events;
mod library;
mod lyrics;
mod playlists;
mod queue;
mod state;
#[cfg(test)]
mod tests;
mod view;
