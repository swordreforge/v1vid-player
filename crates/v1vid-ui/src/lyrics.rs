use std::time::Duration;

use iced::widget::{column, container, text};
use iced::{Alignment, Background, Border, Color, Element, Length, Subscription, Task, Theme};
use iced_exwlshell::layershell::application;
use iced_exwlshell::reexport::{Anchor, KeyboardInteractivity, Layer};
use iced_exwlshell::settings::{ExWlSettings, LayerShellSettings, LayerSize, Margin, StartMode};
use iced_exwlshell::to_exwlshell_message;

use v1vid_core::api;
use v1vid_core::lyrics::LyricDoc;
use v1vid_core::model::{LyricsLayer, PlayerState};

use crate::app::{load_font_family, load_text_scale};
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
        // separate window, so it picks the change up here.
        let font_family = load_font_family();
        if font_family != self.font_family {
            typography::set_ui_font(font_family.as_deref());
            self.font_family = font_family;
        }

        let Ok(player) = api::player_state() else {
            return;
        };

        self.player = player;

        let path = self.player.track.as_ref().map(|track| track.path.clone());

        let track_changed = path != self.lyrics_for;
        // Same as the main window: a track without lyrics is asked again each
        // poll, and the daemon answers from memory.
        let lyrics_missing = self.lyrics.is_none();

        if track_changed || lyrics_missing {
            self.lyrics = match path.as_deref() {
                Some(path) => api::lyrics_get(path).ok().flatten(),
                None => None,
            };
            self.lyrics_for = path;
        }
    }
}

fn view(state: &Lyrics) -> Element<'_, Message> {
    let position = state.player.position_ms as i64;

    let active = state.lyrics.as_ref().and_then(|doc| doc.line_at(position));

    let current = active
        .map(|(_, line)| line.text.clone())
        .unwrap_or_default();

    let translation = active
        .and_then(|(_, line)| line.translation.as_deref())
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string);

    let next = state
        .lyrics
        .as_ref()
        .and_then(|doc| {
            let (index, _) = doc.line_at(position)?;
            doc.lines.get(index + 1).map(|line| line.text.clone())
        })
        .unwrap_or_default();

    if current.is_empty() {
        return container(text("").font(typography::ui_font())).into();
    }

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
