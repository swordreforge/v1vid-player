//! Top-level page assembly, floating bars and the mini-search overlay.
//!
//! The header, search panel, progress/transport controls and chrome live in
//! sibling modules; this file only composes them into the page branches.

mod chrome;
mod controls;
mod header;

use iced::widget::{button, column, container, row, stack, text};
use iced::{Alignment, Color, Element, Length, Padding};

use v1vid_core::model::PlaybackStatus;

use crate::app::view::drawer::{add_picker, with_drawer};
use crate::app::{App, BarSide, Message, View};
use crate::typography;
use chrome::{floating_bar, top_bar};

/// Top inset on the form pages so their first row clears the floating top bar.
const FORM_TOP_INSET: f32 = 68.0;

pub(crate) fn view(state: &App) -> Element<'_, Message> {
    let accent = state.accent();
    let muted = state.muted();
    let header = header::header(state, accent, muted);

    if state.view == View::Wallpaper {
        // Only the toolbar survives: nothing else is drawn, so the layer stays
        // transparent and the wallpaper below shows through.
        let top = top_bar(state, header, accent);

        return container(top)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::Start)
            .padding(Padding {
                top: state.safe_top_inset(),
                ..Padding::default()
            })
            .into();
    }

    let search = header::search_overlay(state, accent, muted);
    let progress = controls::progress_bar(state);
    let controls = controls::transport_controls(state, accent);

    if state.view == View::Library && state.wall_album.is_some() {
        // An album page is ordinary content: it keeps the usual padding so the
        // back button and the track list never sit against the window edge or
        // underneath the floating chrome.
        let mut content = column![header, state.library_page()];
        content = content.push(progress).push(controls);

        // The search panel is a layer, not part of the page, so it has to be
        // stacked here too: otherwise the header's button flips `search_open`
        // and changes its own label while nothing is drawn. Searching from an
        // album jumps back to the wall with the filter applied (`Message::Search`),
        // same as from the other pages.
        let mut layers: Vec<Element<'_, Message>> = Vec::new();
        if let Some(watermark) = state.watermark_layer() {
            layers.push(watermark);
        }
        layers.push(
            container(content.spacing(12).padding(Padding {
                top: 16.0 + state.safe_top_inset(),
                right: 16.0,
                bottom: 16.0,
                left: 16.0,
            }))
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
        );
        layers.push(search);

        let page = stack(layers)
            .width(Length::Fill)
            .height(Length::Fill)
            .into();
        return with_drawer(state, page);
    }

    if state.view == View::Library {
        // The wall fills the window and the chrome floats above it, revealed
        // only while the pointer rests on the top or bottom edge.
        let footer = column![progress, controls].spacing(8).padding(16);

        let top = top_bar(state, header, accent);

        let bottom = floating_bar(
            footer,
            state.bar_hover == Some(BarSide::Bottom),
            BarSide::Bottom,
            false,
            Color::from_rgba(0.0, 0.0, 0.0, 0.42),
            None,
            accent,
            state.bar_hint,
        );

        // `stack` centers its children, so each bar sits in a full-height
        // column that pins it to its own edge while leaving the middle free.
        let top_slot = container(top)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::Start)
            .padding(Padding {
                top: state.safe_top_inset(),
                ..Padding::default()
            });
        let bottom_slot = container(bottom)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::End);

        let page = stack([
            container(state.library_page())
                .width(Length::Fill)
                .height(Length::Fill)
                .into(),
            top_slot.into(),
            bottom_slot.into(),
            search,
        ])
        .width(Length::Fill)
        .height(Length::Fill)
        .into();
        return with_drawer(state, page);
    }

    if state.view == View::Stage {
        // A full-bleed performance page: the stage canvas over the same frost
        // the player uses, with only the bars floating on top.
        let top = top_bar(state, header, accent);
        let transport = row![
            button(
                text(if state.player.status == PlaybackStatus::Playing {
                    "暂停"
                } else {
                    "播放"
                })
                .font(typography::ui_font())
                .size(state.px(typography::TITLE)),
            )
            .on_press(Message::TogglePause)
            .style(crate::glass::glass(accent, state.text_color(), 6.0)),
            button(
                text("下一首")
                    .font(typography::ui_font())
                    .size(state.px(typography::TITLE))
            )
            .on_press(Message::Next)
            .style(crate::glass::glass(accent, state.text_color(), 6.0)),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let bottom = floating_bar(
            container(column![progress, transport].spacing(8).padding(16)),
            state.bar_hover == Some(BarSide::Bottom),
            BarSide::Bottom,
            false,
            Color::from_rgba(0.0, 0.0, 0.0, 0.42),
            None,
            accent,
            state.bar_hint,
        );

        let top_slot = container(top)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::Start)
            .padding(Padding {
                top: state.safe_top_inset(),
                ..Padding::default()
            });
        let bottom_slot = container(bottom)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::End);

        let page = stack([
            state.stage_page(),
            top_slot.into(),
            bottom_slot.into(),
            search,
        ])
        .width(Length::Fill)
        .height(Length::Fill)
        .into();

        return with_drawer(state, page);
    }

    if state.view == View::Player {
        // The lyric panel fills the window; the chrome floats over it exactly
        // like the wall's, so both tabs read the same way.
        let footer = column![progress, controls].spacing(8).padding(16);

        let top = top_bar(state, header, accent);
        let bottom = floating_bar(
            footer,
            state.bar_hover == Some(BarSide::Bottom),
            BarSide::Bottom,
            false,
            Color::from_rgba(0.0, 0.0, 0.0, 0.42),
            None,
            accent,
            state.bar_hint,
        );

        let top_slot = container(top)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::Start)
            .padding(Padding {
                top: state.safe_top_inset(),
                ..Padding::default()
            });
        let bottom_slot = container(bottom)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::End);

        let picker: Element<'_, Message> = if state.add_picker_open {
            add_picker(state, state.accent(), state.muted())
        } else {
            iced::widget::space::horizontal()
                .width(Length::Fixed(0.0))
                .into()
        };

        let mut layers: Vec<Element<'_, Message>> = Vec::new();

        if let Some(frost) = state.frost_layer() {
            layers.push(frost);
        }
        if let Some(watermark) = state.watermark_layer() {
            layers.push(watermark);
        }
        layers.push(
            container(state.now_playing())
                .width(Length::Fill)
                .height(Length::Fill)
                .into(),
        );

        layers.push(top_slot.into());
        layers.push(bottom_slot.into());
        layers.push(search);
        layers.push(picker);

        let page = stack(layers)
            .width(Length::Fill)
            .height(Length::Fill)
            .into();
        return with_drawer(state, page);
    }

    if matches!(
        state.view,
        View::Device | View::Settings | View::Eq | View::About | View::Tools
    ) {
        // These pages are forms rather than full-bleed artwork, so only the top
        // bar floats. The body keeps a top inset equal to the expanded bar,
        // otherwise the labels would slide underneath it on hover.
        let body = match state.view {
            View::Device => {
                iced::widget::lazy(state.form_revision, move |_| state.device_page_owned()).into()
            }
            View::Eq => state.eq_page(),
            View::Settings => {
                iced::widget::lazy(state.form_revision, move |_| state.settings_page_owned()).into()
            }
            View::About => {
                iced::widget::lazy(state.form_revision, move |_| state.about_page_owned()).into()
            }
            View::Tools => {
                iced::widget::lazy(state.form_revision, move |_| state.tools_page_owned()).into()
            }
            _ => unreachable!(),
        };

        let top = top_bar(state, header, accent);

        let top_slot = container(top)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::Start)
            .padding(Padding {
                top: state.safe_top_inset(),
                ..Padding::default()
            });

        let mut layers: Vec<Element<'_, Message>> = Vec::new();
        if let Some(frost) = state.frost_layer() {
            layers.push(frost);
        }
        if let Some(watermark) = state.watermark_layer() {
            layers.push(watermark);
        }
        layers.push(
            container(body)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(Padding {
                    top: FORM_TOP_INSET + state.safe_top_inset(),
                    right: 16.0,
                    bottom: 0.0,
                    left: 16.0,
                })
                .into(),
        );
        layers.push(top_slot.into());
        layers.push(search);

        let page = stack(layers)
            .width(Length::Fill)
            .height(Length::Fill)
            .into();

        return with_drawer(state, page);
    }

    unreachable!("every view returns above")
}
