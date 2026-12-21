pub(crate) mod about;
mod album;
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
mod wall;
mod watermark;

use iced::{Element, Length};

use crate::app::{App, Message};

pub(crate) fn view(state: &App) -> Element<'_, Message> {
    let page = shell::view(state);

    if let Some(background) = state.wallpaper_layer() {
        return iced::widget::stack([background, page])
            .width(Length::Fill)
            .height(Length::Fill)
            .into();
    }

    page
}
