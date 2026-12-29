//! Layout-aware multichannel downmix helpers.
//!
//! Symphonia stores positioned channels in canonical ascending `Position`
//! bit order, which differs from the Vorbis/Opus channel order used by
//! [`crate::decode::downmix_vorbis_surround`] (for example FLAC/WAV 5.1 is
//! `FL, FR, FC, LFE, RL, RR`, not `FL, FC, FR, RL, RR, LFE`). Downmix from a
//! channel mask by speaker position instead of assuming an index layout.

use symphonia::core::audio::{Channels, Position};

const SURROUND: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// Downmixes a positioned multichannel buffer (more than two channels) to
/// interleaved stereo using the standard surround coefficients: front left
/// and right pass through, centre and rear/side channels contribute at
/// `1/sqrt(2)`, and LFE is dropped.
///
/// Layouts without explicit speaker positions (`Discrete`, `Custom`,
/// `Ambisonic`) and layouts missing either front-left or front-right are
/// rejected rather than guessed.
pub(crate) fn downmix_positioned_to_stereo(
    samples: &[f32],
    channels: &Channels,
) -> Result<Vec<f32>, &'static str> {
    let positions = match channels {
        Channels::Positioned(positions) if channels.count() > 2 => *positions,
        Channels::Positioned(_) => return Err("downmix requires more than two channels"),
        _ => return Err("multichannel layout has no standard speaker positions"),
    };
    let channel_count = channels.count();
    if !positions.contains(Position::FRONT_LEFT) || !positions.contains(Position::FRONT_RIGHT) {
        return Err("multichannel layout has no front left/right pair");
    }
    if !samples.len().is_multiple_of(channel_count) {
        return Err("sample count is not aligned to the channel layout");
    }
    let ordered: Vec<Position> = positions.iter().collect();
    if ordered.len() != channel_count {
        return Err("channel layout count mismatch");
    }
    let frames = samples.len() / channel_count;
    let mut output = Vec::with_capacity(frames * 2);
    for frame in samples.chunks_exact(channel_count) {
        let mut left = 0.0f32;
        let mut right = 0.0f32;
        for (sample, position) in frame.iter().zip(&ordered) {
            let sample = *sample;
            if *position == Position::FRONT_LEFT {
                left += sample;
            } else if *position == Position::FRONT_RIGHT {
                right += sample;
            } else if *position == Position::FRONT_CENTER || *position == Position::REAR_CENTER {
                left += sample * SURROUND;
                right += sample * SURROUND;
            } else if *position == Position::REAR_LEFT || *position == Position::SIDE_LEFT {
                left += sample * SURROUND;
            } else if *position == Position::REAR_RIGHT || *position == Position::SIDE_RIGHT {
                right += sample * SURROUND;
            } else if *position == Position::LFE1 || *position == Position::LFE2 {
                // LFE is intentionally dropped, matching the Opus/Vorbis
                // downmix coefficients used elsewhere.
            } else {
                // Height/wide/unknown positions are dropped rather than
                // folded twice; future layouts can add explicit handling.
            }
        }
        output.push(left);
        output.push(right);
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn positions(positions: &[Position]) -> Channels {
        let mut mask = Position::empty();
        for &position in positions {
            mask |= position;
        }
        Channels::Positioned(mask)
    }

    #[test]
    fn positioned_51_uses_wav_order_and_drops_lfe() {
        let channels = positions(&[
            Position::FRONT_LEFT,
            Position::FRONT_RIGHT,
            Position::FRONT_CENTER,
            Position::LFE1,
            Position::REAR_LEFT,
            Position::REAR_RIGHT,
        ]);
        let stereo = downmix_positioned_to_stereo(
            &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, -1.0, -2.0, 0.0, 0.0, 0.0, 0.0],
            &channels,
        )
        .unwrap();
        assert!((stereo[0] - (1.0 + 3.0 * SURROUND + 5.0 * SURROUND)).abs() < 1e-6);
        assert!((stereo[1] - (2.0 + 3.0 * SURROUND + 6.0 * SURROUND)).abs() < 1e-6);
        assert!((stereo[2] - (-1.0)).abs() < 1e-6);
        assert!((stereo[3] - (-2.0)).abs() < 1e-6);
    }

    #[test]
    fn positioned_quad_and_side_layouts_use_positions_not_index_order() {
        let quad = positions(&[
            Position::FRONT_LEFT,
            Position::FRONT_RIGHT,
            Position::REAR_LEFT,
            Position::REAR_RIGHT,
        ]);
        let stereo = downmix_positioned_to_stereo(&[1.0, 2.0, 3.0, 4.0], &quad).unwrap();
        assert!((stereo[0] - (1.0 + 3.0 * SURROUND)).abs() < 1e-6);
        assert!((stereo[1] - (2.0 + 4.0 * SURROUND)).abs() < 1e-6);

        let side = positions(&[
            Position::FRONT_LEFT,
            Position::FRONT_RIGHT,
            Position::FRONT_CENTER,
            Position::LFE1,
            Position::SIDE_LEFT,
            Position::SIDE_RIGHT,
        ]);
        let stereo = downmix_positioned_to_stereo(&[0.0, 0.0, 1.0, 1.0, 1.0, 1.0], &side).unwrap();
        assert!((stereo[0] - 2.0 * SURROUND).abs() < 1e-6);
        assert!((stereo[1] - 2.0 * SURROUND).abs() < 1e-6);
    }

    #[test]
    fn discrete_or_incomplete_layouts_are_rejected() {
        assert_eq!(
            downmix_positioned_to_stereo(&[1.0; 12], &Channels::Discrete(6)),
            Err("multichannel layout has no standard speaker positions")
        );
        let no_front = positions(&[
            Position::FRONT_CENTER,
            Position::REAR_LEFT,
            Position::REAR_RIGHT,
        ]);
        assert_eq!(
            downmix_positioned_to_stereo(&[1.0, 2.0, 3.0], &no_front),
            Err("multichannel layout has no front left/right pair")
        );
        assert_eq!(
            downmix_positioned_to_stereo(&[1.0; 5], &positions(&[Position::FRONT_LEFT])),
            Err("downmix requires more than two channels")
        );
    }
}
