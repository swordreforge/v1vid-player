//! Layout-aware multichannel downmix helpers.
//!
//! Symphonia stores positioned channels in canonical ascending `Position`
//! bit order, which differs from the Vorbis/Opus channel order used by
//! [`crate::decode::downmix_vorbis_surround`] (for example FLAC/WAV 5.1 is
//! `FL, FR, FC, LFE, RL, RR`, not `FL, FC, FR, RL, RR, LFE`). Downmix from a
//! channel mask by speaker position instead of assuming an index layout.

use symphonia::core::audio::{Channels, Position};

const SURROUND: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// Builds a positioned channel layout from a Microsoft `WAVEFORMATEXTENSIBLE`
/// speaker mask (the layout carried by WavPack's `0x0D` multichannel-info
/// sub-block). WavPack and Symphonia both order the first 18 channels by
/// ascending mask bit, so the mask maps directly onto `Position`.
///
/// Rejects masks outside the standard 18 WAVE positions, masks whose popcount
/// disagrees with the stream's channel count, and layouts without a front
/// left/right pair because the downmixer cannot place those channels.
pub(crate) fn channels_from_wave_mask(
    channel_count: usize,
    mask: u32,
) -> Result<Channels, &'static str> {
    let positions = Position::from_wave_channel_mask(mask)
        .ok_or("multichannel speaker mask uses positions outside the standard WAVE layout")?;
    if positions.bits().count_ones() as usize != channel_count {
        return Err("multichannel speaker mask count does not match the channel count");
    }
    if !positions.contains(Position::FRONT_LEFT) || !positions.contains(Position::FRONT_RIGHT) {
        return Err("multichannel layout has no front left/right pair");
    }
    Ok(Channels::Positioned(positions))
}

/// Downmixes an interleaved multichannel buffer whose speaker layout is given
/// as a Microsoft WAVE channel mask (used by WavPack multichannel sets).
pub(crate) fn downmix_wave_mask_to_stereo(
    samples: &[f32],
    channel_count: usize,
    mask: u32,
) -> Result<Vec<f32>, &'static str> {
    let channels = channels_from_wave_mask(channel_count, mask)?;
    downmix_positioned_to_stereo(samples, &channels)
}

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
    let ordered: Vec<Position> = positions.iter().collect();
    if ordered.len() != channel_count {
        return Err("channel layout count mismatch");
    }
    downmix_positions_to_stereo(samples, &ordered)
}

/// Downmixes a multichannel buffer whose channel order is an explicit list of
/// speaker positions (DSF channel types and DSDIFF `CHNL` identifiers carry
/// their order directly rather than a bit mask).
pub(crate) fn downmix_positions_to_stereo(
    samples: &[f32],
    positions: &[Position],
) -> Result<Vec<f32>, &'static str> {
    let channel_count = positions.len();
    if channel_count <= 2 {
        return Err("downmix requires more than two channels");
    }
    if !positions.contains(&Position::FRONT_LEFT) || !positions.contains(&Position::FRONT_RIGHT) {
        return Err("multichannel layout has no front left/right pair");
    }
    let mut seen = Position::empty();
    for position in positions {
        if *position == Position::empty() || seen.contains(*position) {
            return Err("multichannel layout has duplicate speaker positions");
        }
        seen |= *position;
    }
    if !samples.len().is_multiple_of(channel_count) {
        return Err("sample count is not aligned to the channel layout");
    }
    let frames = samples.len() / channel_count;
    let mut output = Vec::with_capacity(frames * 2);
    for frame in samples.chunks_exact(channel_count) {
        let mut left = 0.0f32;
        let mut right = 0.0f32;
        for (sample, position) in frame.iter().zip(positions) {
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
    fn wave_mask_51_and_71_map_by_speaker_position() {
        // 5.1 mask 0x3F: FL, FR, FC, LFE, BL, BR.
        let stereo = downmix_wave_mask_to_stereo(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0], 6, 0x3F).unwrap();
        assert!((stereo[0] - (1.0 + 3.0 * SURROUND + 5.0 * SURROUND)).abs() < 1e-6);
        assert!((stereo[1] - (2.0 + 3.0 * SURROUND + 6.0 * SURROUND)).abs() < 1e-6);

        // 7.1 mask 0x63F adds side left/right (bits 9/10, channels 7/8).
        let mut frame = vec![0.0f32; 8];
        frame[0] = 1.0;
        frame[6] = 1.0;
        frame[7] = 2.0;
        let stereo = downmix_wave_mask_to_stereo(&frame, 8, 0x63F).unwrap();
        assert!((stereo[0] - (1.0 + SURROUND)).abs() < 1e-6);
        assert!((stereo[1] - (2.0 * SURROUND)).abs() < 1e-6);

        assert_eq!(
            channels_from_wave_mask(6, 0),
            Err("multichannel speaker mask count does not match the channel count")
        );
        assert_eq!(
            channels_from_wave_mask(6, 0xFC),
            Err("multichannel layout has no front left/right pair")
        );
        assert_eq!(
            channels_from_wave_mask(2, 1 << 19),
            Err("multichannel speaker mask uses positions outside the standard WAVE layout")
        );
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

    #[test]
    fn explicit_position_order_downmixes_and_rejects_bad_layouts() {
        // A DSD-style ordered list whose CHNL order is not the canonical
        // sorted order: rear right, center, front right, LFE, front left.
        let ordered = [
            Position::REAR_RIGHT,
            Position::FRONT_CENTER,
            Position::FRONT_RIGHT,
            Position::LFE1,
            Position::FRONT_LEFT,
        ];
        let stereo = downmix_positions_to_stereo(&[1.0, 2.0, 3.0, 4.0, 5.0], &ordered).unwrap();
        assert!((stereo[0] - (5.0 + 2.0 * SURROUND)).abs() < 1e-6);
        assert!((stereo[1] - (3.0 + 2.0 * SURROUND + 1.0 * SURROUND)).abs() < 1e-6);
        assert_eq!(
            downmix_positions_to_stereo(
                &[1.0; 6],
                &[
                    Position::FRONT_LEFT,
                    Position::FRONT_RIGHT,
                    Position::FRONT_LEFT,
                    Position::FRONT_LEFT,
                    Position::FRONT_LEFT,
                    Position::FRONT_LEFT,
                ]
            ),
            Err("multichannel layout has duplicate speaker positions")
        );
        assert_eq!(
            downmix_positions_to_stereo(
                &[1.0; 3],
                &[
                    Position::FRONT_LEFT,
                    Position::REAR_LEFT,
                    Position::REAR_RIGHT
                ]
            ),
            Err("multichannel layout has no front left/right pair")
        );
    }
}
