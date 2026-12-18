use super::convolution::{ConvolutionRuntime, LoadedIr};
use super::*;

#[test]
fn default_config_is_off_and_round_trips() {
    let config = SpatialConfig::default();
    assert!(!config.enabled);
    assert_eq!(config.version, SPATIAL_CONFIG_VERSION);
    assert_eq!(config.preset.name, "Default");
    assert!(config.saved.is_empty());
    assert_eq!(config.preset.channel_mode, ChannelMode::Stereo);
    assert!(config.preset.matrix.is_identity());
    assert_eq!(config.preset.width, 1.0);
    assert_eq!(config.preset.balance, 0.0);
    assert!(!config.preset.bass_mono.enabled);
    assert_eq!(config.preset.crossfeed.preset, CrossfeedPreset::Off);
    assert!(config.preset.convolution.is_none());
    config.validate().unwrap();

    let text = serde_json::to_string(&config).unwrap();
    let parsed: SpatialConfig = serde_json::from_str(&text).unwrap();
    assert_eq!(parsed, config);
}

#[test]
fn missing_fields_fall_back_to_defaults() {
    let preset: SpatialPreset = serde_json::from_str("{}").unwrap();
    assert_eq!(preset, SpatialPreset::default());

    let config: SpatialConfig = serde_json::from_str(r#"{"enabled":true}"#).unwrap();
    assert!(config.enabled);
    assert_eq!(config.preset, SpatialPreset::default());

    let matrix: MatrixConfig = serde_json::from_str(r#"{"ll":0.5,"lr":0.25}"#).unwrap();
    assert_eq!(matrix.ll, 0.5);
    assert_eq!(matrix.lr, 0.25);
    assert_eq!(matrix.rl, 0.0);
    assert_eq!(matrix.rr, 1.0);
}

#[test]
fn crossfeed_presets_match_the_legacy_weak_and_strong_values() {
    let weak = CrossfeedConfig::with_preset(CrossfeedPreset::Weak).effective();
    assert!((weak.delay_ms - 14.0 * 1000.0 / 48_000.0).abs() < 1e-6);
    assert!((weak.cross_gain - 0.20).abs() < 1e-6);
    assert!((weak.cutoff_hz - 700.0).abs() < 1e-6);
    assert!((weak.direct_gain_comp - 0.9).abs() < 1e-6);

    let strong = CrossfeedConfig::with_preset(CrossfeedPreset::Strong).effective();
    assert!((strong.delay_ms - 18.0 * 1000.0 / 48_000.0).abs() < 1e-6);
    assert!((strong.cross_gain - 0.35).abs() < 1e-6);
    assert!((strong.cutoff_hz - 900.0).abs() < 1e-6);
    assert!((strong.direct_gain_comp - 0.825).abs() < 1e-6);

    let custom = CrossfeedConfig {
        preset: CrossfeedPreset::Custom,
        cutoff_hz: 1200.0,
        delay_ms: 0.5,
        cross_gain: 0.25,
        direct_gain_comp: 0.8,
    }
    .effective();
    assert_eq!(custom.cutoff_hz, 1200.0);
    assert_eq!(custom.delay_ms, 0.5);
    assert_eq!(custom.cross_gain, 0.25);
    assert_eq!(custom.direct_gain_comp, 0.8);
}

#[test]
fn validation_accepts_defaults_and_rejects_out_of_range_fields() {
    let preset = SpatialPreset {
        width: 2.0,
        balance: -1.0,
        bass_mono: BassMonoConfig {
            enabled: true,
            freq_hz: 80.0,
        },
        left_eq: vec![SpatialEqBand::peaking(1_000.0, 3.0, 1.4); MAX_SPATIAL_BANDS],
        convolution: Some(ConvolutionConfig {
            ir_path: "/tmp/room.wav".into(),
            ..ConvolutionConfig::default()
        }),
        ..SpatialPreset::default()
    };
    preset.validate().unwrap();

    let checks = [
        SpatialPreset {
            name: " ".into(),
            ..SpatialPreset::default()
        },
        SpatialPreset {
            width: f32::NAN,
            ..SpatialPreset::default()
        },
        SpatialPreset {
            balance: 1.5,
            ..SpatialPreset::default()
        },
        SpatialPreset {
            matrix: MatrixConfig {
                ll: 2.1,
                ..MatrixConfig::default()
            },
            ..SpatialPreset::default()
        },
        SpatialPreset {
            bass_mono: BassMonoConfig {
                freq_hz: 10.0,
                ..BassMonoConfig::default()
            },
            ..SpatialPreset::default()
        },
        SpatialPreset {
            crossfeed: CrossfeedConfig {
                cross_gain: 0.9,
                ..CrossfeedConfig::default()
            },
            ..SpatialPreset::default()
        },
        SpatialPreset {
            left_eq: vec![SpatialEqBand::peaking(1_000.0, 25.0, 1.0)],
            ..SpatialPreset::default()
        },
        SpatialPreset {
            right_eq: vec![SpatialEqBand::peaking(1_000.0, 0.0, 1.0); MAX_SPATIAL_BANDS + 1],
            ..SpatialPreset::default()
        },
        SpatialPreset {
            convolution: Some(ConvolutionConfig {
                mix: 1.1,
                ..ConvolutionConfig::default()
            }),
            ..SpatialPreset::default()
        },
        SpatialPreset {
            convolution: Some(ConvolutionConfig {
                pre_delay_ms: 101.0,
                ..ConvolutionConfig::default()
            }),
            ..SpatialPreset::default()
        },
    ];
    for bad in checks {
        assert!(bad.validate().is_err());
    }
}

#[test]
fn config_validation_rejects_newer_versions_and_bad_saved_presets() {
    let config = SpatialConfig {
        version: SPATIAL_CONFIG_VERSION + 1,
        ..SpatialConfig::default()
    };
    assert!(config.validate().is_err());

    let mut config = SpatialConfig::default();
    config.saved.push(SpatialPreset {
        name: "Warm".into(),
        width: 1.2,
        ..SpatialPreset::default()
    });
    config.validate().unwrap();
    config.saved[0].width = 5.0;
    assert!(config.validate().is_err());
}

#[test]
fn channel_mode_parses_cli_names() {
    assert_eq!(ChannelMode::parse("stereo"), Some(ChannelMode::Stereo));
    assert_eq!(ChannelMode::parse("mid_side"), Some(ChannelMode::MidSide));
    assert_eq!(ChannelMode::parse("ms"), Some(ChannelMode::MidSide));
    assert_eq!(ChannelMode::parse("matrix"), Some(ChannelMode::Matrix));
    assert_eq!(ChannelMode::parse("bogus"), None);
    assert_eq!(ChannelMode::Stereo.as_str(), "stereo");
    assert_eq!(ChannelMode::MidSide.as_str(), "mid_side");
    assert_eq!(ChannelMode::Matrix.as_str(), "matrix");
}

#[test]
fn spatial_control_snapshot_reads_the_live_preset() {
    let control = SpatialControl::new(SpatialPreset::default());
    let preset = SpatialPreset {
        name: "live".into(),
        width: 1.5,
        ..SpatialPreset::default()
    };
    control.set(true, Some(preset));

    assert!(control.enabled());
    let snapshot = control.snapshot();
    assert_eq!(snapshot.name, "live");
    assert_eq!(snapshot.width, 1.5);
    assert_eq!(control.preset_name(), "live");
}

#[test]
fn spatial_processor_is_bit_exact_while_the_skeleton_is_passthrough() {
    let mut processor = SpatialProcessor::default();
    processor.set_preset(&SpatialPreset::default(), 96_000.0);
    assert!((processor.sample_rate() - 96_000.0).abs() < 1.0);
    assert_eq!(processor.latency_frames(), 0);

    for (left, right) in [
        (0.0, 0.0),
        (1.0, -1.0),
        (0.123_456, -0.654_321),
        (2.0, -1.5),
    ] {
        assert_eq!(processor.process(left, right), (left, right));
    }
    processor.reset();
}

#[test]
fn spatial_control_rebuilds_on_rate_change() {
    let control = SpatialControl::new(SpatialPreset::default());
    let mut processor = SpatialProcessor::default();
    let mut seen_version = 0;
    let mut seen_rate = 0.0;

    control.apply(&mut processor, &mut seen_version, 48_000.0, &mut seen_rate);
    assert!((processor.sample_rate() - 48_000.0).abs() < 1.0);
    assert_eq!(seen_version, 0);

    // Same preset version, new stream rate: apply must still rebuild.
    control.apply(&mut processor, &mut seen_version, 96_000.0, &mut seen_rate);
    assert!((processor.sample_rate() - 96_000.0).abs() < 1.0);
}

fn sine_gain(
    processor: &mut SpatialProcessor,
    frequency: f32,
    left_amplitude: f32,
    right_amplitude: f32,
    sample_rate: f32,
    seconds: f32,
) -> (f32, f32) {
    let total = (sample_rate * seconds) as usize;
    let window = total / 4;
    let step = std::f32::consts::TAU * frequency / sample_rate;
    let mut phase = 0.0f32;
    let mut left_in = 0.0f64;
    let mut right_in = 0.0f64;
    let mut left_out = 0.0f64;
    let mut right_out = 0.0f64;
    for index in 0..total {
        let left = phase.sin() * left_amplitude;
        let right = phase.sin() * right_amplitude;
        phase += step;
        if phase > std::f32::consts::TAU {
            phase -= std::f32::consts::TAU;
        }
        let (out_left, out_right) = processor.process(left, right);
        if index >= total - window {
            left_in += f64::from(left * left);
            right_in += f64::from(right * right);
            left_out += f64::from(out_left * out_left);
            right_out += f64::from(out_right * out_right);
        }
    }
    let db = |input: f64, output: f64| 10.0 * (output / input.max(1e-30)).log10() as f32;
    (db(left_in, left_out), db(right_in, right_out))
}

#[test]
fn stereo_channel_eq_only_changes_the_selected_channel() {
    let preset = SpatialPreset {
        left_eq: vec![SpatialEqBand::peaking(1_000.0, 6.0, 1.4)],
        ..SpatialPreset::default()
    };
    let mut processor = SpatialProcessor::default();
    processor.set_preset(&preset, 48_000.0);
    let (left_gain, right_gain) = sine_gain(&mut processor, 1_000.0, 0.1, 0.1, 48_000.0, 0.4);
    assert!((left_gain - 6.0).abs() < 0.2, "left gain {left_gain}");
    assert!(right_gain.abs() < 0.05, "right gain {right_gain}");
}

#[test]
fn mid_side_eq_boosts_both_channels_for_centered_content() {
    let preset = SpatialPreset {
        channel_mode: ChannelMode::MidSide,
        mid_eq: vec![SpatialEqBand::peaking(1_000.0, 6.0, 1.4)],
        ..SpatialPreset::default()
    };
    let mut processor = SpatialProcessor::default();
    processor.set_preset(&preset, 48_000.0);
    let (left_gain, right_gain) = sine_gain(&mut processor, 1_000.0, 0.1, 0.1, 48_000.0, 0.4);
    assert!((left_gain - 6.0).abs() < 0.2, "left gain {left_gain}");
    assert!((right_gain - 6.0).abs() < 0.2, "right gain {right_gain}");
}

#[test]
fn matrix_presets_are_exact() {
    let swap = SpatialPreset {
        channel_mode: ChannelMode::Matrix,
        matrix: MatrixConfig {
            ll: 0.0,
            lr: 1.0,
            rl: 1.0,
            rr: 0.0,
        },
        ..SpatialPreset::default()
    };
    let mut processor = SpatialProcessor::default();
    processor.set_preset(&swap, 48_000.0);
    assert_eq!(processor.process(0.25, -0.75), (-0.75, 0.25));

    let mono = SpatialPreset {
        channel_mode: ChannelMode::Matrix,
        matrix: MatrixConfig {
            ll: 0.5,
            lr: 0.5,
            rl: 0.5,
            rr: 0.5,
        },
        ..SpatialPreset::default()
    };
    processor.set_preset(&mono, 48_000.0);
    let (left, right) = processor.process(0.25, -0.75);
    assert!((left + 0.25).abs() < 1e-6 && (right + 0.25).abs() < 1e-6);
}

#[test]
fn width_and_balance_affect_side_and_pan() {
    let mut processor = SpatialProcessor::default();
    processor.set_preset(
        &SpatialPreset {
            width: 0.0,
            ..SpatialPreset::default()
        },
        48_000.0,
    );
    assert_eq!(processor.process(0.25, -0.75), (-0.25, -0.25));

    processor.set_preset(
        &SpatialPreset {
            width: 2.0,
            ..SpatialPreset::default()
        },
        48_000.0,
    );
    assert_eq!(processor.process(0.25, -0.75), (0.75, -1.25));

    processor.set_preset(
        &SpatialPreset {
            balance: 0.5,
            ..SpatialPreset::default()
        },
        48_000.0,
    );
    let (left, right) = processor.process(1.0, 1.0);
    assert!((left - 0.5).abs() < 1e-6);
    assert!((right - 1.0).abs() < 1e-6);

    processor.set_preset(
        &SpatialPreset {
            balance: -0.25,
            ..SpatialPreset::default()
        },
        48_000.0,
    );
    let (left, right) = processor.process(1.0, 1.0);
    assert!((left - 1.0).abs() < 1e-6);
    assert!((right - 0.75).abs() < 1e-6);
}

#[test]
fn bass_mono_removes_low_side_content_but_keeps_high_side() {
    let preset = SpatialPreset {
        bass_mono: BassMonoConfig {
            enabled: true,
            freq_hz: 120.0,
        },
        ..SpatialPreset::default()
    };
    let mut processor = SpatialProcessor::default();
    processor.set_preset(&preset, 48_000.0);
    // Pure side: +amplitude on L, -amplitude on R.
    let (low_left, _) = sine_gain(&mut processor, 40.0, 0.1, -0.1, 48_000.0, 0.6);
    assert!(low_left < -6.0, "low side gain {low_left} dB");

    let mut processor = SpatialProcessor::default();
    processor.set_preset(&preset, 48_000.0);
    let (high_left, _) = sine_gain(&mut processor, 5_000.0, 0.1, -0.1, 48_000.0, 0.4);
    assert!(high_left.abs() < 1.0, "high side gain {high_left} dB");
}

#[test]
fn numeric_edit_ramps_and_structural_edit_fades_without_spikes() {
    let rate = 48_000.0;
    let step = std::f32::consts::TAU * 1_000.0 / rate;
    let amplitude = 0.05f32;

    // Pure side input: changing width from 1 to 0 is a numeric edit and must
    // glide instead of jumping.
    let mut processor = SpatialProcessor::default();
    processor.set_preset(&SpatialPreset::default(), rate);
    let mut phase = 0.0f32;
    for _ in 0..(rate as usize / 100) {
        let input = amplitude * phase.sin();
        phase += step;
        if phase > std::f32::consts::TAU {
            phase -= std::f32::consts::TAU;
        }
        let _ = processor.process(input, -input);
    }
    processor.queue_preset(
        &SpatialPreset {
            width: 0.0,
            ..SpatialPreset::default()
        },
        rate,
    );
    let mut previous = 0.0f32;
    let mut max_delta = 0.0f32;
    for _ in 0..(rate as usize / 10) {
        let input = amplitude * phase.sin();
        phase += step;
        if phase > std::f32::consts::TAU {
            phase -= std::f32::consts::TAU;
        }
        let (left, _) = processor.process(input, -input);
        if previous != 0.0 {
            max_delta = max_delta.max((left - previous).abs());
        }
        previous = left;
    }
    // The input sine itself changes by at most amplitude * step (~0.0065);
    // the 30 ms glide adds only a small fraction of that.
    assert!(max_delta < 2.0 * amplitude * step, "max delta {max_delta}");
    let after = sine_gain(&mut processor, 1_000.0, amplitude, -amplitude, rate, 0.2).0;
    assert!(after < -40.0, "width 0 after ramp gain {after}");

    // Structural edit: switch from stereo to swapped matrix. Fade out/in must
    // not introduce a discontinuity larger than the input derivative.
    let mut processor = SpatialProcessor::default();
    processor.set_preset(&SpatialPreset::default(), rate);
    let mut phase = 0.0f32;
    for _ in 0..(rate as usize / 100) {
        let input = amplitude * phase.sin();
        phase += step;
        if phase > std::f32::consts::TAU {
            phase -= std::f32::consts::TAU;
        }
        let _ = processor.process(input, -input);
    }
    processor.queue_preset(
        &SpatialPreset {
            channel_mode: ChannelMode::Matrix,
            matrix: MatrixConfig {
                ll: 0.0,
                lr: 1.0,
                rl: 1.0,
                rr: 0.0,
            },
            ..SpatialPreset::default()
        },
        rate,
    );
    let mut previous_left = amplitude * phase.sin();
    let mut max_delta = 0.0f32;
    for _ in 0..(rate as usize / 50) {
        let input = amplitude * phase.sin();
        phase += step;
        if phase > std::f32::consts::TAU {
            phase -= std::f32::consts::TAU;
        }
        let (left, _) = processor.process(input, -input);
        max_delta = max_delta.max((left - previous_left).abs());
        previous_left = left;
    }
    assert!(
        max_delta < 2.0 * amplitude * step,
        "structural max delta {max_delta}"
    );
}

#[test]
fn spatial_processor_applies_crossfeed_only_when_the_preset_is_on() {
    let mut processor = SpatialProcessor::default();
    processor.set_preset(&SpatialPreset::default(), 48_000.0);
    let mut right_energy = 0.0f32;
    for frame in 0..400 {
        let left = if frame % 2 == 0 { 0.5 } else { -0.5 };
        let (_, right) = processor.process(left, 0.0);
        right_energy += right.abs();
    }
    assert_eq!(right_energy, 0.0);

    let preset = SpatialPreset {
        crossfeed: CrossfeedConfig::with_preset(CrossfeedPreset::Weak),
        ..SpatialPreset::default()
    };
    let mut processor = SpatialProcessor::default();
    processor.set_preset(&preset, 48_000.0);
    let mut right_energy = 0.0f32;
    for frame in 0..400 {
        let left = if frame % 2 == 0 { 0.5 } else { -0.5 };
        let (_, right) = processor.process(left, 0.0);
        right_energy += right.abs();
    }
    assert!(right_energy > 0.0);
}

fn write_wav(
    path: &std::path::Path,
    format_tag: u16,
    channels: u16,
    rate: u32,
    bits: u16,
    frames: &[f32],
) {
    let bytes_per_sample = (bits / 8) as usize;
    let data_len = frames.len() * bytes_per_sample;
    let block_align = channels * bits / 8;
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&format_tag.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * u32::from(block_align)).to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_len as u32).to_le_bytes());
    for sample in frames {
        match (format_tag, bits) {
            (1, 16) => {
                let value = (sample.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
                out.extend_from_slice(&value.to_le_bytes());
            }
            (1, 24) => {
                let value = (sample.clamp(-1.0, 1.0) * 8_388_607.0).round() as i32;
                let bytes = value.to_le_bytes();
                out.extend_from_slice(&bytes[..3]);
            }
            (1, 32) => {
                let value = (sample.clamp(-1.0, 1.0) * i32::MAX as f32).round() as i32;
                out.extend_from_slice(&value.to_le_bytes());
            }
            (3, 32) => out.extend_from_slice(&sample.to_le_bytes()),
            (3, 64) => out.extend_from_slice(&(*sample as f64).to_le_bytes()),
            _ => unreachable!(),
        }
    }
    std::fs::write(path, out).unwrap();
}

fn scratch_ir_dir(name: &str) -> std::path::PathBuf {
    let directory =
        std::env::temp_dir().join(format!("v1vid-spatial-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    directory
}

#[test]
fn wav_ir_loader_reads_pcm_and_float_formats() {
    let directory = scratch_ir_dir("wav-formats");
    for (format_tag, bits) in [(1u16, 16u16), (1, 24), (1, 32), (3, 32), (3, 64)] {
        let path = directory.join(format!("ir-{format_tag}-{bits}.wav"));
        let frames = vec![0.0, 0.25, 0.5, 0.25, 0.0, 0.25, 0.0, 0.25];
        write_wav(&path, format_tag, 2, 48_000, bits, &frames);
        let loaded = load_ir_wav(&path).unwrap();
        assert_eq!(loaded.channels, 2);
        assert_eq!(loaded.source_rate, 48_000);
        assert_eq!(loaded.frames, 4);
        assert!((loaded.left[1] - 0.5).abs() < 0.01, "{format_tag}/{bits}");
        assert!((loaded.right[0] - 0.25).abs() < 0.01, "{format_tag}/{bits}");
    }
    let _ = std::fs::remove_dir_all(&directory);
}

#[test]
fn wav_ir_loader_duplicates_mono_and_rejects_bad_inputs() {
    let directory = scratch_ir_dir("wav-bad");
    let mono = directory.join("mono.wav");
    write_wav(&mono, 3, 1, 48_000, 32, &[0.25, -0.5, 0.75]);
    let loaded = load_ir_wav(&mono).unwrap();
    assert_eq!(loaded.channels, 1);
    assert_eq!(loaded.left, loaded.right);
    assert!(loaded.preview_note().is_some());

    let surround = directory.join("surround.wav");
    write_wav(&surround, 3, 3, 48_000, 32, &[0.0; 12]);
    let error = load_ir_wav(&surround).unwrap_err();
    assert!(error.contains("multichannel"), "{error}");

    let aiff = directory.join("room.aiff");
    std::fs::write(&aiff, b"FORM\x00\x00\x00\x04AIFF").unwrap();
    let error = load_ir_wav(&aiff).unwrap_err();
    assert!(error.contains("AIFF"), "{error}");

    let broken = directory.join("broken.wav");
    std::fs::write(&broken, b"not a wave file").unwrap();
    assert!(load_ir_wav(&broken).is_err());

    let truncated = directory.join("truncated.wav");
    let mut bytes = std::fs::read(&mono).unwrap();
    bytes.truncate(bytes.len() - 8);
    std::fs::write(&truncated, bytes).unwrap();
    match load_ir_wav(&truncated) {
        Ok(loaded) => assert!(loaded.frames <= 3),
        Err(error) => assert!(!error.is_empty()),
    }

    let _ = std::fs::remove_dir_all(&directory);
}

fn convolution_preset() -> SpatialPreset {
    SpatialPreset {
        convolution: Some(ConvolutionConfig {
            enabled: true,
            ir_path: "test.wav".into(),
            mix: 1.0,
            preamp_db: 0.0,
            pre_delay_ms: 0.0,
            channel_mode: ConvolutionChannelMode::TrueStereo,
            normalize: false,
        }),
        ..SpatialPreset::default()
    }
}

fn make_ir(path: &str, paths: [Vec<f32>; 4], id: u64) -> (PreparedIr, ConvolutionRuntime) {
    let prepared = PreparedIr::from_paths_for_test(path, 48_000, paths)
        .unwrap()
        .with_id(id);
    let runtime = ConvolutionRuntime::new(prepared.clone(), 48_000);
    (prepared, runtime)
}

fn direct_convolution(input: &[f32], ir: &[f32]) -> Vec<f32> {
    let mut out = vec![0.0f32; input.len()];
    for (index, value) in input.iter().enumerate() {
        for (tap, coefficient) in ir.iter().enumerate() {
            if index + tap < out.len() {
                out[index + tap] += value * coefficient;
            }
        }
    }
    out
}

#[test]
fn fir_convolution_matches_direct_reference_with_block_latency() {
    let rate = 48_000.0f32;
    let ir = vec![0.5, 0.25, -0.125, 0.0625];
    let (prepared, runtime) = make_ir("test.wav", [ir.clone(), vec![], vec![], ir.clone()], 1);
    let mut processor = SpatialProcessor::default();
    let preset = convolution_preset();
    processor.set_preset_with_runtime(&preset, Some(&prepared), Some(Box::new(runtime)), rate);
    assert_eq!(
        processor.latency_frames(),
        crate::spatial::convolution::BLOCK_FRAMES as u32
    );

    let input: Vec<f32> = (0..512)
        .map(|index| ((index as f32) * 0.07).sin() * 0.5)
        .collect();
    let expected = direct_convolution(&input, &ir);
    let latency = crate::spatial::convolution::BLOCK_FRAMES;
    let mut output = Vec::with_capacity(input.len() + latency);
    for index in 0..input.len() + latency {
        let sample = input.get(index).copied().unwrap_or(0.0);
        let (left, _) = processor.process(sample, 0.0);
        output.push(left);
    }
    for index in 0..input.len() {
        let actual = output[latency + index];
        assert!(
            (actual - expected[index]).abs() < 2e-4,
            "sample {index}: {actual} vs {}",
            expected[index]
        );
    }
}

#[test]
fn true_stereo_uses_four_paths_and_stereo_ignores_cross_paths() {
    let rate = 48_000.0f32;
    let paths = [vec![0.5], vec![0.25], vec![-0.125], vec![0.75]];
    let latency = crate::spatial::convolution::BLOCK_FRAMES;
    for (mode, expected_left, expected_right) in [
        (ConvolutionChannelMode::TrueStereo, 0.5f32, 0.25f32),
        (ConvolutionChannelMode::Stereo, 0.5f32, 0.0f32),
    ] {
        let (prepared, runtime) = make_ir("test.wav", paths.clone(), 1);
        let mut preset = convolution_preset();
        preset.convolution.as_mut().unwrap().channel_mode = mode;
        let mut processor = SpatialProcessor::default();
        processor.set_preset_with_runtime(&preset, Some(&prepared), Some(Box::new(runtime)), rate);
        let mut left_out = 0.0;
        let mut right_out = 0.0;
        for index in 0..latency + 1 {
            let (input_left, input_right) = if index == 0 { (1.0, 0.0) } else { (0.0, 0.0) };
            let (left, right) = processor.process(input_left, input_right);
            if index == latency {
                left_out = left;
                right_out = right;
            }
        }
        assert!(
            (left_out - expected_left).abs() < 1e-4,
            "{mode:?}: {left_out}"
        );
        assert!(
            (right_out - expected_right).abs() < 1e-4,
            "{mode:?}: {right_out}"
        );
    }

    let (prepared, runtime) = make_ir("test.wav", paths, 1);
    let mut processor = SpatialProcessor::default();
    processor.set_preset_with_runtime(
        &convolution_preset(),
        Some(&prepared),
        Some(Box::new(runtime)),
        rate,
    );
    let mut left_out = 0.0;
    let mut right_out = 0.0;
    for index in 0..latency + 1 {
        let (input_left, input_right) = if index == 0 { (0.0, 1.0) } else { (0.0, 0.0) };
        let (left, right) = processor.process(input_left, input_right);
        if index == latency {
            left_out = left;
            right_out = right;
        }
    }
    assert!((left_out + 0.125).abs() < 1e-4);
    assert!((right_out - 0.75).abs() < 1e-4);
}

#[test]
fn convolution_mix_preamp_normalize_and_pre_delay_work() {
    let rate = 48_000.0f32;
    let latency = crate::spatial::convolution::BLOCK_FRAMES;
    let (prepared, runtime) = make_ir("test.wav", [vec![2.0], vec![], vec![], vec![2.0]], 1);
    let mut preset = convolution_preset();
    {
        let conv = preset.convolution.as_mut().unwrap();
        conv.mix = 0.5;
        conv.preamp_db = -6.0206;
        conv.normalize = true;
        conv.pre_delay_ms = 10.0;
    }
    let mut processor = SpatialProcessor::default();
    processor.set_preset_with_runtime(&preset, Some(&prepared), Some(Box::new(runtime)), rate);
    let pre_delay = 480;
    assert_eq!(processor.latency_frames(), (latency + pre_delay) as u32);
    let mut outputs = Vec::new();
    for index in 0..latency + pre_delay + 1 {
        let (left, _) = processor.process(if index == 0 { 1.0 } else { 0.0 }, 0.0);
        outputs.push(left);
    }
    // Dry impulse: 0.5 * 0.5 block delay. Wet: 0.5 mix * 0.5 preamp * 0.5 peak norm * 2 IR = 0.25.
    assert!(
        (outputs[latency] - 0.5).abs() < 1e-3,
        "dry {:?}",
        outputs[latency]
    );
    assert!(
        (outputs[latency + pre_delay] - 0.25).abs() < 1e-3,
        "wet {:?}",
        outputs[latency + pre_delay]
    );
}

#[test]
fn reset_clears_fir_tail_and_missing_ir_falls_back_to_dry() {
    let rate = 48_000.0f32;
    let (prepared, runtime) = make_ir(
        "test.wav",
        [vec![0.0, 0.0, 0.0, 0.0, 1.0], vec![], vec![], vec![]],
        1,
    );
    let mut processor = SpatialProcessor::default();
    processor.set_preset_with_runtime(
        &convolution_preset(),
        Some(&prepared),
        Some(Box::new(runtime)),
        rate,
    );
    let latency = crate::spatial::convolution::BLOCK_FRAMES;
    for index in 0..latency + 8 {
        let _ = processor.process(if index == 0 { 1.0 } else { 0.0 }, 0.0);
    }
    processor.reset();
    for _ in 0..512 {
        assert_eq!(processor.process(0.0, 0.0), (0.0, 0.0));
    }

    let mut missing = SpatialProcessor::default();
    let mut preset = convolution_preset();
    preset.convolution.as_mut().unwrap().ir_path = "missing.wav".into();
    missing.set_preset_with_runtime(&preset, None, None, rate);
    assert_eq!(missing.latency_frames(), 0);
    assert_eq!(missing.process(0.125, -0.25), (0.125, -0.25));
}

#[test]
fn switching_ir_fades_without_a_click() {
    let rate = 48_000.0f32;
    let (first, runtime) = make_ir("first.wav", [vec![1.0], vec![], vec![], vec![1.0]], 1);
    let mut preset = convolution_preset();
    let mut processor = SpatialProcessor::default();
    processor.set_preset_with_runtime(&preset, Some(&first), Some(Box::new(runtime)), rate);
    let mut phase = 0.0f32;
    let step = std::f32::consts::TAU * 440.0 / rate;
    let amplitude = 0.1f32;
    let mut previous = 0.0f32;
    for index in 0..4096 {
        if index == 2048 {
            let (second, runtime) =
                make_ir("second.wav", [vec![0.5], vec![], vec![], vec![0.5]], 2);
            preset.convolution.as_mut().unwrap().ir_path = "second.wav".into();
            processor.queue_preset_with_runtime(
                &preset,
                Some(&second),
                Some(Box::new(runtime)),
                rate,
            );
        }
        let sample = amplitude * phase.sin();
        phase += step;
        let (left, _) = processor.process(sample, sample);
        if index > crate::spatial::convolution::BLOCK_FRAMES + 4 {
            assert!((left - previous).abs() < 2.0 * amplitude * step + 1e-4);
        }
        previous = left;
    }
}

#[test]
fn spatial_control_reports_status_and_latency_after_rate_change() {
    let control = SpatialControl::new(convolution_preset());
    let loaded = LoadedIr {
        path: "test.wav".into(),
        source_rate: 48_000,
        channels: 1,
        frames: 4,
        left: vec![0.5, 0.25, 0.0, 0.0],
        right: vec![0.5, 0.25, 0.0, 0.0],
    };
    let prepared = PreparedIr::new_from_loaded(&loaded, 48_000).unwrap();
    control.install_ir(std::sync::Arc::new(loaded), prepared);
    control.set(
        true,
        Some(SpatialPreset {
            convolution: Some(ConvolutionConfig {
                enabled: true,
                ir_path: "test.wav".into(),
                pre_delay_ms: 10.0,
                ..ConvolutionConfig::default()
            }),
            ..SpatialPreset::default()
        }),
    );
    let status = control.status(48_000, false);
    assert!(status.ir_loaded);
    assert!(status.ir_info.is_some());
    assert_eq!(
        status.latency_frames,
        crate::spatial::convolution::BLOCK_FRAMES as u32 + 480
    );
    assert_eq!(control.status(96_000, false).latency_frames, 0);
    assert_eq!(control.status(48_000, true).latency_frames, 0);
}

#[test]
fn enhancement_module_switch_bypasses_pre_fir_stages_and_keeps_parameters() {
    let preset_off = SpatialPreset {
        enhance_enabled: false,
        width: 0.0,
        ..SpatialPreset::default()
    };
    let mut processor = SpatialProcessor::default();
    processor.set_preset(&preset_off, 48_000.0);
    assert_eq!(processor.process(0.4, 0.0), (0.4, 0.0));
    assert!(!preset_off.enhance_enabled);
    assert_eq!(preset_off.width, 0.0);

    let mut restored = preset_off.clone();
    restored.enhance_enabled = true;
    processor.queue_preset(&restored, 48_000.0);
    for _ in 0..1024 {
        let _ = processor.process(0.0, 0.0);
    }
    let (left, right) = processor.process(0.4, 0.0);
    assert!((left - 0.2).abs() < 1e-3);
    assert!((right - 0.2).abs() < 1e-3);

    let old_json = r#"{"channel_mode":"stereo","width":1.0}"#;
    let parsed: SpatialPreset = serde_json::from_str(old_json).unwrap();
    assert!(parsed.enhance_enabled);
}

#[test]
fn spatial_state_round_trips_flattened_config_and_status() {
    let state = SpatialState {
        config: SpatialConfig {
            enabled: true,
            preset: SpatialPreset {
                name: "room".into(),
                width: 1.2,
                ..SpatialPreset::default()
            },
            saved: vec![SpatialPreset {
                name: "saved".into(),
                ..SpatialPreset::default()
            }],
            version: SPATIAL_CONFIG_VERSION,
        },
        status: SpatialStatus {
            ir_loaded: false,
            ir_path: Some("/tmp/missing.wav".into()),
            ir_error: Some("not found".into()),
            ir_info: None,
            latency_frames: 0,
            latency_ms: 0.0,
            sample_rate: 48_000,
        },
    };
    let text = serde_json::to_string(&state).unwrap();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["enabled"], true);
    assert_eq!(value["preset"]["name"], "room");
    assert_eq!(value["saved"].as_array().unwrap().len(), 1);
    assert_eq!(value["status"]["ir_error"], "not found");
    let parsed: SpatialState = serde_json::from_str(&text).unwrap();
    assert_eq!(parsed, state);
}
