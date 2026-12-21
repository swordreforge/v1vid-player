use std::time::{Duration, Instant};

use iced::widget::{column, container, text};
use iced::{Alignment, Background, Border, Color, Element, Length, Subscription, Task, Theme};
use iced_exwlshell::layershell::application;
use iced_exwlshell::reexport::{Anchor, KeyboardInteractivity, Layer};
use iced_exwlshell::settings::{ExWlSettings, LayerShellSettings, LayerSize, Margin, StartMode};
use iced_exwlshell::to_exwlshell_message;

use v1vid_core::api;
use v1vid_core::lyrics::LyricDoc;
use v1vid_core::model::{LyricsLayer, PlayerState};

use crate::app::{PrefsStamp, load_font_family, load_text_scale, ui_stamp};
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
}

#[to_exwlshell_message]
#[derive(Debug, Clone)]
enum Message {
    Tick,
}

fn update(state: &mut Lyrics, message: Message) -> Task<Message> {
    if let Message::Tick = message {
        state.poll()
    }

    Task::none()
}

impl Lyrics {
    fn poll(&mut self) {
        // The settings page writes the choice to ui.json; this process is a
        // separate window, so it picks the change up here. Check the file
        // fingerprint at most once a second and only parse on an actual change.
        let now = Instant::now();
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

        let Ok(player) = api::player_state() else {
            return;
        };
        self.player = player;

        let track_path = self.player.track.as_ref().map(|track| track.path.as_str());
        let track_changed = track_path != self.lyrics_for.as_deref();
        // Same as the main window: a track without lyrics is retried while its
        // background lookup may finish, throttled so the 5 Hz tick does not ask
        // the daemon five times a second.
        let lyrics_missing = self.lyrics.is_none() && track_path.is_some();
        let retry_due = self
            .lyrics_retry_at
            .is_none_or(|at| now.duration_since(at) >= Duration::from_secs(1));

        if track_changed || (lyrics_missing && retry_due) {
            self.lyrics = match track_path {
                Some(path) => api::lyrics_get(path).ok().flatten(),
                None => None,
            };
            self.lyrics_retry_at = if self.lyrics.is_none() {
                Some(now)
            } else {
                None
            };
            if track_changed {
                self.lyrics_for = self.player.track.as_ref().map(|track| track.path.clone());
            }
        }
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
