use std::time::{Duration, Instant};

use iced::widget::{column, container, text};
use iced::{Alignment, Background, Border, Color, Element, Length, Subscription, Task, Theme};
use iced_exwlshell::layershell::application;
use iced_exwlshell::reexport::{Anchor, KeyboardInteractivity, Layer};
use iced_exwlshell::settings::{ExWlSettings, LayerShellSettings, LayerSize, Margin, StartMode};
use iced_exwlshell::to_exwlshell_message;

use v1vid_core::api::{self, LyricsReply};
use v1vid_core::lyrics::LyricDoc;
use v1vid_core::model::{LyricsLayer, PlayerState};

use crate::app::{PrefsStamp, load_font_family, load_text_scale, ui_stamp};
use crate::background;
use crate::typography::{self, TextScale};

pub fn run() -> iced_exwlshell::Result {
    let settings = v1vid_core::config::Config::load();
    let background = settings.lyrics_layer == LyricsLayer::Background;

    let (layer, anchor, margin, size) = if background {
        (
            Layer::Background,
            Anchor::all(),
            Margin::default(),
            LayerSize::FILL,
        )
    } else {
        (
            Layer::Overlay,
            Anchor::Bottom | Anchor::Left | Anchor::Right,
            Margin {
                bottom: 96,
                ..Default::default()
            },
            LayerSize::fill_width(220),
        )
    };

    let state = move || {
        let font_family = load_font_family();
        typography::set_ui_font(font_family.as_deref());
        Lyrics {
            background,
            text_scale: load_text_scale(),
            font_family,
            font_stamp: ui_stamp(),
            ..Lyrics::default()
        }
    };

    application(state, namespace, update, view)
        .default_font(typography::font(load_font_family().as_deref()))
        .style(style)
        .subscription(subscription)
        .wl_settings(ExWlSettings {
            layer_settings: LayerShellSettings {
                anchor,
                layer,
                exclusive_zone: 0,
                size,
                margin,
                keyboard_interactivity: KeyboardInteractivity::None,
                events_transparent: true,
                start_mode: StartMode::Active,
                ..Default::default()
            },
            ..Default::default()
        })
        .run()
}

fn namespace() -> String {
    "v1vid-lyrics".into()
}

fn subscription(_state: &Lyrics) -> Subscription<Message> {
    iced::time::every(Duration::from_millis(200)).map(|_| Message::Tick)
}

#[derive(Default)]
struct Lyrics {
    player: PlayerState,
    lyrics: Option<LyricDoc>,
    lyrics_for: Option<String>,
    background: bool,
    text_scale: TextScale,
    /// The family last applied, so a poll only reloads the font when it changed.
    font_family: Option<String>,
    /// Metadata of `ui.json` at the last preference check, and when that check
    /// ran. Polling at 5 Hz must not read and parse the whole file every tick.
    font_stamp: Option<PrefsStamp>,
    font_checked_at: Option<Instant>,
    /// Last time a track without lyrics was retried, so 5 Hz ticks do not hit
    /// the daemon on every frame while waiting for an online result.
    lyrics_retry_at: Option<Instant>,
    /// Terminal lookup answer for the current track; stops IPC retries.
    lyrics_settled: bool,
    /// A background `player.state` poll is in flight. A stalled daemon then
    /// cannot freeze this overlay's frame loop.
    poll_in_flight: bool,
    /// A tick fired while a poll was running; run the next one as soon as the
    /// current result arrives instead of waiting for another tick.
    poll_pending: bool,
    /// Track path whose lyrics lookup is running on a worker.
    lyrics_pending_for: Option<String>,
}

#[to_exwlshell_message]
#[derive(Debug, Clone)]
enum Message {
    Tick,
    PlayerPolled(Result<PlayerState, String>),
    LyricsLoaded(String, LyricsReply),
}

fn update(state: &mut Lyrics, message: Message) -> Task<Message> {
    match message {
        Message::Tick => state.poll(),
        Message::PlayerPolled(result) => state.apply_player_poll(result),
        Message::LyricsLoaded(path, reply) => {
            state.apply_lyrics_loaded(path, reply);
            Task::none()
        }
        _ => Task::none(),
    }
}

impl Lyrics {
    fn poll(&mut self) -> Task<Message> {
        self.check_preferences(Instant::now());
        if self.poll_in_flight {
            self.poll_pending = true;
            return Task::none();
        }
        self.start_poll()
    }

    /// The settings page writes the choice to ui.json; this process is a
    /// separate window, so it picks the change up here. Check the file
    /// fingerprint at most once a second and only parse on an actual change.
    fn check_preferences(&mut self, now: Instant) {
        if self
            .font_checked_at
            .is_none_or(|at| now.duration_since(at) >= Duration::from_secs(1))
        {
            self.font_checked_at = Some(now);
            let stamp = ui_stamp();
            if stamp != self.font_stamp {
                self.font_stamp = stamp;
                let font_family = load_font_family();
                if font_family != self.font_family {
                    typography::set_ui_font(font_family.as_deref());
                    self.font_family = font_family;
                }
                let text_scale = load_text_scale();
                if text_scale != self.text_scale {
                    self.text_scale = text_scale;
                }
            }
        }
    }

    fn start_poll(&mut self) -> Task<Message> {
        self.poll_in_flight = true;
        background::task(
            || api::player_state().map_err(|error| error.to_string()),
            Message::PlayerPolled,
        )
    }

    fn apply_player_poll(&mut self, result: Result<PlayerState, String>) -> Task<Message> {
        self.poll_in_flight = false;
        let mut tasks = Vec::new();
        if std::mem::take(&mut self.poll_pending) {
            tasks.push(self.start_poll());
        }

        let Ok(player) = result else {
            return Task::batch(tasks);
        };
        self.player = player;

        let now = Instant::now();
        let track_path = self.player.track.as_ref().map(|track| track.path.as_str());
        let track_changed = track_path != self.lyrics_for.as_deref();
        // Same as the main window: only a pending background lookup is polled
        // (throttled so the 5 Hz tick does not hit the daemon every frame);
        // terminal answers stop IPC retries until the track changes.
        let lyrics_missing = self.lyrics.is_none() && !self.lyrics_settled && track_path.is_some();
        let retry_due = self
            .lyrics_retry_at
            .is_none_or(|at| now.duration_since(at) >= Duration::from_secs(1));

        let request_path = if track_changed || (lyrics_missing && retry_due) {
            track_path.map(str::to_owned)
        } else {
            None
        };

        if track_changed {
            self.lyrics = None;
            self.lyrics_retry_at = None;
            self.lyrics_settled = false;
            self.lyrics_for = request_path.clone();
            if request_path.is_none() {
                self.lyrics_pending_for = None;
            }
        }

        if let Some(path) = request_path {
            self.request_lyrics(path, &mut tasks);
        }

        Task::batch(tasks)
    }

    fn request_lyrics(&mut self, path: String, tasks: &mut Vec<Task<Message>>) {
        if self.lyrics_pending_for.as_deref() == Some(path.as_str()) {
            return;
        }
        self.lyrics_pending_for = Some(path.clone());
        tasks.push(background::task(
            move || {
                let reply = api::lyrics_lookup(&path).unwrap_or_else(|_| LyricsReply::pending());
                (path, reply)
            },
            |(path, reply)| Message::LyricsLoaded(path, reply),
        ));
    }

    /// Applies a background lyrics lookup, ignoring one that belongs to a
    /// track the player has already left.
    fn apply_lyrics_loaded(&mut self, path: String, reply: LyricsReply) {
        if self.lyrics_for.as_deref() != Some(path.as_str()) {
            return;
        }
        if self.lyrics_pending_for.as_deref() == Some(path.as_str()) {
            self.lyrics_pending_for = None;
        }
        let retry = reply.is_retryable();
        self.lyrics = reply.doc;
        self.lyrics_settled = !retry;
        self.lyrics_retry_at = retry.then(Instant::now);
    }
}

fn view(state: &Lyrics) -> Element<'_, Message> {
    let position = state.player.position_ms as i64;

    let active = state.lyrics.as_ref().and_then(|doc| doc.line_at(position));
    let current = active.map(|(_, line)| line.text.as_str()).unwrap_or("");
    if current.is_empty() {
        return container(text("").font(typography::ui_font())).into();
    }

    let translation = active
        .and_then(|(_, line)| line.translation.as_deref())
        .map(str::trim)
        .filter(|text| !text.is_empty());

    let next = active
        .and_then(|(index, _)| state.lyrics.as_ref()?.lines.get(index + 1))
        .map(|line| line.text.as_str())
        .unwrap_or("");

    let (current_size, next_size, panel_alpha) = if state.background {
        (
            typography::scaled(64.0, state.text_scale),
            typography::scaled(32.0, state.text_scale),
            0.45,
        )
    } else {
        (
            typography::scaled(34.0, state.text_scale),
            typography::scaled(20.0, state.text_scale),
            0.28,
        )
    };

    let mut lines = column![
        text(current)
            .font(typography::ui_font())
            .size(current_size)
            .color(Color::WHITE)
    ]
    .spacing(4)
    .align_x(Alignment::Center)
    .width(Length::Fill);

    // The translation belongs with the line it explains, so it goes directly
    // under the current line and above the upcoming one. It is dimmer than
    // either: at overlay size it is read at a glance, never studied.
    if let Some(translation) = translation {
        lines = lines.push(
            text(translation)
                .font(typography::ui_font())
                .size(current_size * 0.6)
                .color(Color::from_rgba(1.0, 1.0, 1.0, 0.72)),
        );
    }

    let content = column![
        lines,
        text(next)
            .font(typography::ui_font())
            .size(next_size)
            .color(Color::from_rgba(1.0, 1.0, 1.0, 0.55)),
    ]
    .spacing(10)
    .align_x(Alignment::Center)
    .width(Length::Fill);

    let panel = container(content)
        .padding(24)
        .style(move |_theme| container::Style {
            background: Some(Background::Color(Color::from_rgba(
                0.0,
                0.0,
                0.0,
                panel_alpha,
            ))),
            border: Border {
                radius: 18.0.into(),
                ..Default::default()
            },
            ..Default::default()
        });

    container(panel)
        .width(Length::Fill)
        .height(Length::Fill)
        .center_x(Length::Fill)
        .center_y(Length::Fill)
        .into()
}

fn style(_state: &Lyrics, _theme: &Theme) -> iced::theme::Style {
    iced::theme::Style {
        background_color: Color::TRANSPARENT,
        text_color: Color::WHITE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use v1vid_core::api::LyricsState;

    fn overlay() -> Lyrics {
        Lyrics {
            font_checked_at: Some(Instant::now()),
            ..Lyrics::default()
        }
    }

    #[test]
    fn ticks_coalesce_while_a_poll_is_in_flight() {
        let mut state = overlay();
        state.poll_in_flight = true;

        let _ = state.poll();

        assert!(state.poll_in_flight);
        assert!(state.poll_pending);
    }

    #[test]
    fn a_cleared_track_clears_old_lyrics_without_ipc() {
        let mut state = overlay();
        state.lyrics_for = Some("/music/old.flac".into());
        state.lyrics = Some(LyricDoc::default());

        let _ = state.apply_player_poll(Ok(PlayerState::default()));

        assert!(state.lyrics.is_none());
        assert_eq!(state.lyrics_for, None);
        assert_eq!(state.lyrics_pending_for, None);
        assert!(!state.poll_in_flight);
    }

    #[test]
    fn stale_lyrics_are_ignored() {
        let mut state = overlay();
        state.lyrics_for = Some("/music/new.flac".into());
        state.lyrics_pending_for = Some("/music/new.flac".into());
        state.lyrics = Some(LyricDoc::default());

        state.apply_lyrics_loaded(
            "/music/old.flac".into(),
            LyricsReply::state(LyricsState::Missing),
        );

        assert!(state.lyrics.is_some());
        assert_eq!(state.lyrics_pending_for.as_deref(), Some("/music/new.flac"));
    }

    #[test]
    fn current_lyrics_replace_the_previous_document() {
        let mut state = overlay();
        state.lyrics_for = Some("/music/new.flac".into());
        state.lyrics_pending_for = Some("/music/new.flac".into());

        state.apply_lyrics_loaded(
            "/music/new.flac".into(),
            LyricsReply::found(LyricDoc::default()),
        );

        assert!(state.lyrics.is_some());
        assert_eq!(state.lyrics_pending_for, None);
        assert_eq!(state.lyrics_retry_at, None);
        assert!(state.lyrics_settled);
    }

    #[test]
    fn terminal_instrumental_reply_stops_retries() {
        let mut state = overlay();
        state.lyrics_for = Some("/music/new.flac".into());
        state.lyrics_pending_for = Some("/music/new.flac".into());

        state.apply_lyrics_loaded(
            "/music/new.flac".into(),
            LyricsReply::state(LyricsState::Instrumental),
        );

        assert!(state.lyrics.is_none());
        assert_eq!(state.lyrics_pending_for, None);
        assert_eq!(state.lyrics_retry_at, None);
        assert!(state.lyrics_settled);
    }
}
