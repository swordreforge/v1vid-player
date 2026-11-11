use std::time::Duration;

use iced::widget::{column, container, text};
use iced::{Alignment, Background, Border, Color, Element, Length, Subscription, Task, Theme};
use iced_exwlshell::layershell::application;
use iced_exwlshell::reexport::{Anchor, KeyboardInteractivity, Layer};
use iced_exwlshell::settings::{ExWlSettings, LayerShellSettings, LayerSize, Margin, StartMode};
use iced_exwlshell::to_exwlshell_message;
use serde_json::json;

use v1vid_core::lyrics::LyricDoc;
use v1vid_core::model::PlayerState;

use crate::ipc;

pub fn run() -> iced_exwlshell::Result {
    application(Lyrics::default, namespace, update, view)
        .style(style)
        .subscription(subscription)
        .wl_settings(ExWlSettings {
            layer_settings: LayerShellSettings {
                anchor: Anchor::Bottom | Anchor::Left | Anchor::Right,
                layer: Layer::Overlay,
                exclusive_zone: 0,
                size: LayerSize::fill_width(220),
                margin: Margin {
                    bottom: 96,
                    ..Default::default()
                },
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
        let Ok(player) = ipc::get::<PlayerState>("player.state", json!({})) else {
            return;
        };

        self.player = player;

        let path = self.player.track.as_ref().map(|track| track.path.clone());

        if path != self.lyrics_for {
            self.lyrics = match path.as_deref() {
                Some(path) => ipc::get::<Option<LyricDoc>>("lyrics.get", json!({ "path": path }))
                    .ok()
                    .flatten(),
                None => None,
            };
            self.lyrics_for = path;
        }
    }
}

fn view(state: &Lyrics) -> Element<'_, Message> {
    let position = state.player.position_ms as i64;

    let current = state
        .lyrics
        .as_ref()
        .and_then(|doc| doc.line_at(position))
        .map(|(_, line)| line.text.clone())
        .unwrap_or_default();

    let next = state
        .lyrics
        .as_ref()
        .and_then(|doc| {
            let (index, _) = doc.line_at(position)?;
            doc.lines.get(index + 1).map(|line| line.text.clone())
        })
        .unwrap_or_default();

    if current.is_empty() {
        return container(text("")).into();
    }

    let content = column![
        text(current).size(34).color(Color::WHITE),
        text(next)
            .size(20)
            .color(Color::from_rgba(1.0, 1.0, 1.0, 0.55)),
    ]
    .spacing(6)
    .align_x(Alignment::Center)
    .width(Length::Fill);

    let panel = container(content)
        .padding(18)
        .style(|_theme| container::Style {
            background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.28))),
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
