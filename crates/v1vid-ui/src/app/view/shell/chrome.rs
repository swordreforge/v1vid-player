//! Floating bar and shared panel styling.

use iced::widget::container;
use iced::widget::image::Handle as ImageHandle;
use iced::{Background, Border, Color, Element, Length};

use crate::app::{App, BarSide, Message};

/// The floating top bar, shared by every page.
///
/// The top bar used to be built five times with different wrappers: the wall
/// and the form pages padded it by 16, the player and stage pages did not, and
/// the wall added a 2 px spacer. Switching pages therefore moved the wordmark
/// 16 px sideways and changed the bar's height. Keeping the wrapper here makes
/// the anchors identical: the wordmark at the left inset and the counts at the
/// right edge.
pub(super) fn top_bar<'a>(
    state: &App,
    header: impl Into<Element<'a, Message>>,
    accent: Color,
) -> Element<'a, Message> {
    floating_bar(
        container(header).padding(16),
        state.bar_hover == Some(BarSide::Top),
        BarSide::Top,
        true,
        Color::from_rgba(0.0, 0.0, 0.0, 0.42),
        state.bar_frost_handle(),
        accent,
        state.bar_hint,
    )
}

/// Wraps a bar so it floats over the wall and only appears while hovered.
///
/// The hidden bar keeps a thin strip of colour at the edge, which both hints
/// that something is there and gives the pointer a target to enter.
#[allow(clippy::too_many_arguments)]
pub(super) fn floating_bar<'a>(
    content: impl Into<Element<'a, Message>>,
    shown: bool,
    side: BarSide,
    top: bool,
    panel: Color,
    backdrop: Option<ImageHandle>,
    accent: Color,
    hint: bool,
) -> Element<'a, Message> {
    let angle = if top { 0.0 } else { std::f32::consts::PI };

    let body: Element<'a, Message> = if shown {
        let panel: Element<'a, Message> = container(content.into())
            .width(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Gradient(
                    iced::gradient::Linear::new(angle)
                        .add_stop(0.0, Color::TRANSPARENT)
                        .add_stop(0.35, panel)
                        .add_stop(1.0, panel)
                        .into(),
                )),
                ..container::Style::default()
            })
            .into();

        // The bar's own blur sits under the panel gradient. `push_under` keeps
        // the panel as the stack's base layer, so the image is laid out to the
        // bar's height instead of the page's.
        match backdrop {
            Some(handle) => iced::widget::Stack::new()
                .push(panel)
                .push_under(
                    iced::widget::image(handle)
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .content_fit(iced::ContentFit::Fill)
                        .opacity(0.55_f32),
                )
                .width(Length::Fill)
                .into(),
            None => panel,
        }
    } else {
        // A hairline at the very edge: visible enough to invite a hover, thin
        // enough not to cover the mosaic. It can be switched off, but the strip
        // itself stays because it is the pointer's target for revealing the bar.
        let hint = hint.then_some(Color { a: 0.45, ..accent });

        container("")
            .width(Length::Fill)
            .height(Length::Fixed(3.0))
            .style(move |_| container::Style {
                background: hint.map(Background::Color),
                ..container::Style::default()
            })
            .into()
    };

    iced::widget::mouse_area(
        container(body)
            .width(Length::Fill)
            .height(Length::Shrink)
            .padding([0, 12]),
    )
    .on_enter(Message::BarsEnter(side))
    .on_exit(Message::BarsExit(side))
    .into()
}

/// Style of the mini-search panel, sharing the queue drawer's fill so the two
/// floating panels read as the same material.
pub(super) fn search_panel_style(
    state: &App,
    accent: Color,
) -> impl Fn(&iced::Theme) -> iced::widget::container::Style + '_ {
    let (base, alpha) = state.panel_fill();

    move |_| iced::widget::container::Style {
        background: Some(Background::Color(Color { a: alpha, ..base })),
        border: Border {
            radius: 12.0.into(),
            color: Color { a: 0.4, ..accent },
            width: 1.0,
        },
        ..iced::widget::container::Style::default()
    }
}
