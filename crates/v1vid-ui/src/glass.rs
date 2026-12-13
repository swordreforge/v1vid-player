//! Glass button styling.
//!
//! The buttons sit on top of the frosted cover backdrop, so a translucent fill
//! with a hairline border reads as glass: the softened artwork shows through the
//! button instead of being covered by an opaque chip.
//!
//! The accent is threaded through every state. An idle button is a near-clear
//! pane with an accent-tinted edge; hovering and pressing deepen it into the
//! cover's own colour, so the controls belong to the artwork rather than
//! floating on it as grey chips.

use iced::widget::{button, container};
use iced::{Background, Border, Color, Shadow, Theme, Vector};

/// Fill of an idle glass button. Low enough that the backdrop keeps showing.
const REST_ALPHA: f32 = 0.06;
/// Fill while the pointer is over the button: the accent takes over here.
const HOVER_ALPHA: f32 = 0.22;
/// Fill while the button is held down.
const PRESSED_ALPHA: f32 = 0.34;
/// Fill of a selected button (the active tab, the chosen option), which keeps
/// the accent instead of white so the state reads at a glance.
const SELECTED_ALPHA: f32 = 0.30;
fn fill(color: Color, alpha: f32) -> Background {
    Background::Color(Color { a: alpha, ..color })
}

fn border(color: Color, radius: f32, alpha: f32) -> Border {
    Border {
        radius: radius.into(),
        color: Color { a: alpha, ..color },
        width: 1.0,
    }
}

/// A hairline highlight along the top edge, which is what makes the surface
/// read as a pane of glass rather than a flat translucent rectangle.
fn sheen(alpha: f32) -> Shadow {
    Shadow {
        color: Color {
            a: alpha,
            r: 1.0,
            g: 1.0,
            b: 1.0,
        },
        offset: Vector::new(0.0, -1.0),
        blur_radius: 0.0,
    }
}

/// Fill, border colour and sheen strength of an unselected glass button.
///
/// The rest state is white so the pane stays neutral, but both the fill and the
/// edge pick up the accent as soon as the pointer arrives.
fn unselected(accent: Color, status: button::Status) -> (Background, Color, f32) {
    match status {
        button::Status::Hovered => (fill(accent, HOVER_ALPHA), Color { a: 0.45, ..accent }, 0.12),
        button::Status::Pressed => (
            fill(accent, PRESSED_ALPHA),
            Color { a: 0.60, ..accent },
            0.16,
        ),
        button::Status::Disabled => (
            fill(Color::WHITE, REST_ALPHA * 0.5),
            Color {
                a: 0.06,
                ..Color::WHITE
            },
            0.04,
        ),
        button::Status::Active => (
            fill(Color::WHITE, REST_ALPHA),
            Color { a: 0.22, ..accent },
            0.06,
        ),
    }
}

fn edge(color: Color, radius: f32) -> Border {
    Border {
        radius: radius.into(),
        color,
        width: 1.0,
    }
}

/// Neutral glass button, tinted with the cover accent on interaction.
pub fn glass(
    accent: Color,
    text: Color,
    radius: f32,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let (background, edge_color, sheen_alpha) = unselected(accent, status);

        button::Style {
            background: Some(background),
            text_color: match status {
                button::Status::Disabled => Color { a: 0.55, ..text },
                _ => text,
            },
            border: edge(edge_color, radius),
            shadow: sheen(sheen_alpha),
            ..button::Style::default()
        }
    }
}

/// Selected variant: carries the accent tint, used for tabs and choices.
pub fn glass_selected(
    accent: Color,
    text: Color,
    radius: f32,
    selected: bool,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| {
        if selected {
            button::Style {
                background: Some(fill(accent, SELECTED_ALPHA)),
                text_color: Color::WHITE,
                border: border(accent, radius, 0.65),
                shadow: sheen(0.10),
                ..button::Style::default()
            }
        } else {
            let (background, edge_color, sheen_alpha) = unselected(accent, status);

            button::Style {
                background: Some(background),
                text_color: text,
                border: edge(edge_color, radius),
                shadow: sheen(sheen_alpha),
                ..button::Style::default()
            }
        }
    }
}

/// Faint accent wash for a list row that matched the current search. Softer
/// than [`glass_selected`] so several matches in one album still read as a
/// list rather than a block of selected tabs.
pub fn glass_match(accent: Color, radius: f32) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| button::Style {
        background: Some(fill(
            accent,
            match status {
                button::Status::Hovered => 0.20,
                button::Status::Pressed => 0.32,
                _ => 0.10,
            },
        )),
        border: border(accent, radius, 0.25),
        ..button::Style::default()
    }
}

/// Fully transparent until hovered, for icon-only buttons such as the row
/// delete action.
pub fn glass_plain(accent: Color, radius: f32) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| button::Style {
        background: match status {
            button::Status::Hovered => Some(fill(accent, 0.16)),
            button::Status::Pressed => Some(fill(accent, 0.28)),
            _ => None,
        },
        text_color: accent,
        border: Border {
            radius: radius.into(),
            ..Border::default()
        },
        ..button::Style::default()
    }
}

/// Glass surface for a large panel: a translucent pane in the theme's own
/// colour, with the same accent edge and top sheen as the buttons, so the
/// drawer belongs to the artwork instead of sitting on it as an opaque slab.
///
/// `alpha` is passed in because the panel has to be denser in window mode,
/// where nothing sits behind it, than in wallpaper mode, where the wallpaper
/// does.
pub fn glass_panel(
    base: Color,
    accent: Color,
    radius: f32,
    alpha: f32,
) -> impl Fn(&Theme) -> container::Style {
    move |_theme| container::Style {
        background: Some(fill(base, alpha)),
        border: border(accent, radius, 0.35),
        shadow: sheen(0.10),
        ..container::Style::default()
    }
}

/// Glass style for a queue row: accented while it is the playing entry.
pub fn glass_row(
    accent: Color,
    text: Color,
    current: bool,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| button::Style {
        background: if current {
            Some(fill(accent, 0.24))
        } else {
            match status {
                button::Status::Hovered => Some(fill(accent, 0.10)),
                _ => None,
            }
        },
        text_color: if current { accent } else { text },
        border: Border {
            radius: 6.0.into(),
            ..Border::default()
        },
        ..button::Style::default()
    }
}
