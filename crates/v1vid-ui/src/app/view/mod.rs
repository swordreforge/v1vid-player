pub(crate) mod about;
mod album;
mod correction;
mod device;
mod drawer;
mod eq;
mod form_cache;
mod player;
mod settings;
mod shader_edit;
mod shell;
mod spatial;
mod stage;
mod tools;
mod wall;
mod watermark;

use iced::{Element, Length};

use crate::app::{App, Message};

pub(crate) fn view(state: &App) -> Element<'_, Message> {
    let page = shell::view(state);
    let base = if let Some(background) = state.wallpaper_layer() {
        iced::widget::stack([background, page])
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    } else {
        page
    };

    if state.correction_open {
        let overlay = iced::widget::container(correction::overlay(state))
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .style(|_| iced::widget::container::Style {
                background: Some(iced::Background::Color(iced::Color::from_rgba(
                    0.0, 0.0, 0.0, 0.45,
                ))),
                ..iced::widget::container::Style::default()
            });
        return iced::widget::stack([base, overlay.into()])
            .width(Length::Fill)
            .height(Length::Fill)
            .into();
    }
    base
}
