//! Picker options and editable scene field identifiers.

use crate::stage::scene::{ColorSpec, EffectPreset, Horizontal, Vertical};

/// Layer parallax, as the picker offers it. A value not in the offered list is
/// still shown, so a hand-written number is not silently replaced.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Parallax(pub f32);

impl std::fmt::Display for Parallax {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0 == 0.0 {
            write!(formatter, "0.00× 静止")
        } else if (self.0 - 1.0).abs() < f32::EPSILON {
            write!(formatter, "1.00× 同速")
        } else if self.0 < 0.0 {
            write!(formatter, "{:.2}× 反向", self.0)
        } else {
            write!(formatter, "{:.2}×", self.0)
        }
    }
}

/// The common parallax values, plus `current` when it is not one of them.
pub fn parallax_options(current: f32) -> Vec<Parallax> {
    let mut options: Vec<Parallax> = [0.0, 0.12, 0.15, 0.25, 0.35, 0.5, 1.0]
        .into_iter()
        .map(Parallax)
        .collect();
    if !options
        .iter()
        .any(|option| (option.0 - current).abs() < f32::EPSILON)
    {
        options.push(Parallax(current));
    }
    options
}

impl std::fmt::Display for Horizontal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Left => "左",
            Self::Center => "居中",
            Self::Right => "右",
        })
    }
}

impl std::fmt::Display for Vertical {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Top => "顶",
            Self::Center => "居中",
            Self::Bottom => "底",
        })
    }
}

impl std::fmt::Display for ColorSpec {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Accent => formatter.write_str("强调色"),
            Self::Text => formatter.write_str("文字色"),
            Self::Muted => formatter.write_str("柔和色"),
            Self::Rgba(rgba) => write!(
                formatter,
                "#{:02x}{:02x}{:02x}",
                (rgba[0].clamp(0.0, 1.0) * 255.0) as u8,
                (rgba[1].clamp(0.0, 1.0) * 255.0) as u8,
                (rgba[2].clamp(0.0, 1.0) * 255.0) as u8
            ),
        }
    }
}

impl std::fmt::Display for EffectPreset {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Orb => "球体",
        })
    }
}

/// The named colours, plus `current` when it is a custom RGBA so the picker
/// still shows what the scene has.
pub fn color_options(current: ColorSpec) -> Vec<ColorSpec> {
    let mut options = vec![ColorSpec::Accent, ColorSpec::Text, ColorSpec::Muted];
    if !options.contains(&current) {
        options.push(current);
    }
    options
}

/// A numeric field the panel can edit directly. Layer and element indices are
/// part of the identity so a finished edit names the exact field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StageNumber {
    /// Pixels the camera advances per line.
    LineAdvance,
    BackgroundParallax,
    LayerParallax {
        layer: usize,
    },
    /// One anchor offset, in pixels.
    Offset {
        layer: usize,
        element: usize,
        axis: OffsetAxis,
    },
    FontSize {
        layer: usize,
        element: usize,
    },
    FontWeight {
        layer: usize,
        element: usize,
    },
    /// Image or effect opacity.
    Opacity {
        layer: usize,
        element: usize,
    },
    /// Effect radius, in pixels.
    Radius {
        layer: usize,
        element: usize,
    },
    TokenSpace {
        layer: usize,
        element: usize,
    },
    TokenMaxWidth {
        layer: usize,
        element: usize,
    },
    TokenPast {
        layer: usize,
        element: usize,
    },
    TokenActive {
        layer: usize,
        element: usize,
    },
    TokenFuture {
        layer: usize,
        element: usize,
    },
    EffectWobble {
        layer: usize,
        element: usize,
    },
    EffectResponse {
        layer: usize,
        element: usize,
    },
    EffectTicks {
        layer: usize,
        element: usize,
    },
    EffectTickLength {
        layer: usize,
        element: usize,
    },
    EffectSpin {
        layer: usize,
        element: usize,
    },
    EffectPulse {
        layer: usize,
        element: usize,
    },
    EffectPulseHz {
        layer: usize,
        element: usize,
    },
    EffectGlow {
        layer: usize,
        element: usize,
    },
    EffectPhase {
        layer: usize,
        element: usize,
    },
    Motion {
        layer: usize,
        element: usize,
        slot: MotionSlot,
        field: MotionField,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MotionSlot {
    Enter,
    Exit,
    Rise,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MotionField {
    Stiffness,
    Damping,
    Mass,
    FromDy,
    FromOpacity,
    Ms,
    ToDy,
    ToOpacity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OffsetAxis {
    X,
    Y,
}

/// The four element kinds the picker can add. The new element takes the
/// type's own defaults, so its values match a hand-written minimal node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElementKind {
    Text,
    Tokens,
    Image,
    Effect,
}
