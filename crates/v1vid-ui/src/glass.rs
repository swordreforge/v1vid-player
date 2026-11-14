//! Glass button styling.
//!
//! The buttons sit on top of the frosted cover backdrop, so a translucent fill
//! with a hairline border reads as glass: the softened artwork shows through the
//! button instead of being covered by an opaque chip.

use iced::widget::button;
use iced::{Background, Border, Color, Shadow, Theme, Vector};

/// Fill of an idle glass button. Low enough that the backdrop keeps showing.
const REST_ALPHA: f32 = 0.07;
/// Fill while the pointer is over the button.
const HOVER_ALPHA: f32 = 0.16;
/// Fill while the button is held down.
const PRESSED_ALPHA: f32 = 0.24;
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

fn alpha_for(status: button::Status) -> f32 {
    match status {
        button::Status::Active => REST_ALPHA,
        button::Status::Hovered => HOVER_ALPHA,
        button::Status::Pressed => PRESSED_ALPHA,
        button::Status::Disabled => REST_ALPHA * 0.5,
    }
}

/// Neutral glass button: translucent white over whatever is behind it.
pub fn glass(
    _accent: Color,
    text: Color,
    radius: f32,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| button::Style {
        background: Some(fill(Color::WHITE, alpha_for(status))),
        text_color: match status {
            button::Status::Disabled => Color { a: 0.55, ..text },
            _ => text,
        },
        border: border(Color::WHITE, radius, 0.12),
        shadow: sheen(0.06),
        ..button::Style::default()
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
            button::Style {
                background: Some(fill(Color::WHITE, alpha_for(status))),
                text_color: text,
                border: border(Color::WHITE, radius, 0.12),
                shadow: sheen(0.06),
                ..button::Style::default()
            }
        }
    }
}

/// Fully transparent until hovered, for icon-only buttons such as the row
/// delete action.
pub fn glass_plain(accent: Color, radius: f32) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| button::Style {
        background: match status {
            button::Status::Hovered => Some(fill(Color::WHITE, 0.10)),
            button::Status::Pressed => Some(fill(accent, 0.18)),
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

/// Glass style for a queue row: accented while it is the playing entry.
pub fn glass_row(
    accent: Color,
    text: Color,
    current: bool,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| button::Style {
        background: if current {
            Some(fill(accent, 0.20))
        } else {
            match status {
                button::Status::Hovered => Some(fill(Color::WHITE, 0.08)),
                _ => None,
            }
        },
        text_color: text,
        border: Border {
            radius: 6.0.into(),
            ..Border::default()
        },
        ..button::Style::default()
    }
}
