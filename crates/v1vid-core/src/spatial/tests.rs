use std::sync::Arc;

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

#[test]
fn hrtf_config_defaults_validate_and_round_trip() {
    assert!(SpatialPreset::default().hrtf.is_none());
    let hrtf = HrtfConfig::default();
    assert!(hrtf.enabled);
    assert_eq!(hrtf.profile, HrtfProfile::KemarNormal);
    assert_eq!(hrtf.speaker_angle_deg, 30.0);
    assert_eq!(hrtf.elevation_deg, 0.0);
    assert_eq!(hrtf.mix, 1.0);
    assert_eq!(hrtf.preamp_db, 0.0);
    hrtf.validate().unwrap();
    assert_eq!(HrtfProfile::parse("normal"), Some(HrtfProfile::KemarNormal));
    assert_eq!(
        HrtfProfile::parse("kemar_large"),
        Some(HrtfProfile::KemarLarge)
    );
    assert_eq!(
        HrtfProfile::parse("meta_ss2_a"),
        Some(HrtfProfile::MetaSs2A)
    );
    assert_eq!(HrtfProfile::parse("ss2-b"), Some(HrtfProfile::MetaSs2B));
    assert_eq!(HrtfProfile::parse("sofa"), Some(HrtfProfile::Custom));
    assert_eq!(HrtfProfile::parse("bogus"), None);
    assert_eq!(HrtfProfile::KemarNormal.as_str(), "kemar_normal");
    assert_eq!(HrtfProfile::KemarLarge.as_str(), "kemar_large");
    assert_eq!(HrtfProfile::MetaSs2A.as_str(), "meta_ss2_a");
    assert_eq!(HrtfProfile::MetaSs2B.as_str(), "meta_ss2_b");
    assert_eq!(HrtfProfile::Custom.as_str(), "custom");

    for bad in [
        HrtfConfig {
            speaker_angle_deg: 91.0,
            ..HrtfConfig::default()
        },
        HrtfConfig {
            elevation_deg: -41.0,
            ..HrtfConfig::default()
        },
        HrtfConfig {
            mix: 1.1,
            ..HrtfConfig::default()
        },
        HrtfConfig {
            preamp_db: 25.0,
            ..HrtfConfig::default()
        },
        HrtfConfig {
            sofa_path: "x".repeat(5000),
            ..HrtfConfig::default()
        },
    ] {
        assert!(bad.validate().is_err());
    }

    let preset = SpatialPreset {
        hrtf: Some(HrtfConfig {
            profile: HrtfProfile::Custom,
            sofa_path: "/tmp/custom.sofa".into(),
            speaker_angle_deg: 20.0,
            elevation_deg: 5.0,
            mix: 0.8,
            preamp_db: -2.0,
            ..HrtfConfig::default()
        }),
        ..SpatialPreset::default()
    };
    preset.validate().unwrap();
    let text = serde_json::to_string(&preset).unwrap();
    let parsed: SpatialPreset = serde_json::from_str(&text).unwrap();
    assert_eq!(parsed, preset);
    let old: SpatialPreset = serde_json::from_str(r#"{"width":1.0}"#).unwrap();
    assert!(old.hrtf.is_none());
}

#[test]
fn kemar_builtin_hrtf_loads_and_prepares_four_paths() {
    let config = HrtfConfig::default();
    let source = LoadedHrtf::load(&config).unwrap();
    assert!(source.label.contains("KEMAR"));
    assert_eq!(source.source_rate, 44_100);
    assert_eq!(source.filter_len, 512);
    assert_eq!(source.measurements, 710);
    assert!(
        source
            .note
            .as_deref()
            .is_some_and(|note| note.contains("Gardner"))
    );

    let prepared = prepare_hrtf(&source, &config, 48_000).unwrap();
    assert_eq!(prepared.key, hrtf_key(&config));
    assert_eq!(prepared.info.source, source.label);
    assert_eq!(prepared.info.source_rate, 44_100);
    assert_eq!(prepared.info.stream_rate, 48_000);
    assert_eq!(prepared.info.measurements, 710);
    assert!(prepared.info.filter_len > 512);
    assert_eq!(prepared.stream_rate(), 48_000);
    assert_eq!(prepared.info.response.len(), 64);
    assert!(
        prepared
            .info
            .response
            .iter()
            .all(|point| point.gain_db.is_finite() && (-60.0..=0.05).contains(&point.gain_db))
    );
    let loudest = prepared
        .info
        .response
        .iter()
        .map(|point| point.gain_db)
        .fold(f32::MIN, f32::max);
    assert!(loudest.abs() < 0.05, "loudest response point {loudest}");

    let large = HrtfConfig {
        profile: HrtfProfile::KemarLarge,
        ..HrtfConfig::default()
    };
    let large_source = LoadedHrtf::load(&large).unwrap();
    assert!(large_source.label.contains("Large"));
    let large_prepared = prepare_hrtf(&large_source, &large, 48_000).unwrap();
    assert_ne!(large_prepared.key, prepared.key);

    let asset = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/hrtf/mit_kemar_normal_pinna.sofa");
    let custom = HrtfConfig {
        profile: HrtfProfile::Custom,
        sofa_path: asset.to_string_lossy().into_owned(),
        ..HrtfConfig::default()
    };
    assert!(LoadedHrtf::load(&custom).is_ok());
    let missing = HrtfConfig {
        profile: HrtfProfile::Custom,
        sofa_path: "/definitely/missing.sofa".into(),
        ..HrtfConfig::default()
    };
    assert!(LoadedHrtf::load(&missing).is_err());
    let wrong_ext = HrtfConfig {
        profile: HrtfProfile::Custom,
        sofa_path: "/tmp/not-a-sofa.wav".into(),
        ..HrtfConfig::default()
    };
    assert!(LoadedHrtf::load(&wrong_ext).is_err());
}

#[test]
fn meta_ss2_builtin_hrtfs_load_and_prepare() {
    let mut labels = Vec::new();
    for (profile, subject) in [
        (HrtfProfile::MetaSs2A, "MQJ641"),
        (HrtfProfile::MetaSs2B, "SSQ718"),
    ] {
        let config = HrtfConfig {
            profile,
            ..HrtfConfig::default()
        };
        let source = LoadedHrtf::load(&config).unwrap();
        assert!(source.label.contains("Meta SS2"), "{}", source.label);
        assert!(source.label.contains(subject), "{}", source.label);
        assert_eq!(source.source_rate, 48_000);
        assert_eq!(source.filter_len, 384);
        assert_eq!(source.measurements, 1625);
        assert!(
            source
                .note
                .as_deref()
                .is_some_and(|note| note.contains("Sound Sphere 2") && note.contains("CC BY 4.0"))
        );
        assert_eq!(source.source_key, format!("builtin:{}", profile.as_str()));

        let prepared = prepare_hrtf(&source, &config, 48_000).unwrap();
        assert_eq!(prepared.key, hrtf_key(&config));
        assert_eq!(prepared.info.source, source.label);
        assert_eq!(prepared.info.source_rate, 48_000);
        assert_eq!(prepared.info.stream_rate, 48_000);
        assert_eq!(prepared.info.filter_len, 384);
        assert_eq!(prepared.info.measurements, 1625);
        assert_eq!(prepared.info.response.len(), 64);
        assert!(
            prepared
                .info
                .response
                .iter()
                .any(|point| point.gain_db < -10.0)
        );
        labels.push(prepared.info.source);
    }
    assert_ne!(labels[0], labels[1]);
}

fn synthetic_hrtf_preset(paths: [Vec<f32>; 4]) -> (SpatialPreset, PreparedIr) {
    let mut preset = SpatialPreset {
        hrtf: Some(HrtfConfig::default()),
        ..SpatialPreset::default()
    };
    let key = hrtf_key(preset.hrtf.as_ref().unwrap());
    let prepared = PreparedIr::from_paths_for_test(&key, 48_000, paths)
        .unwrap()
        .with_id(77);
    // Keep the config and template key in sync for SpatialSpec matching.
    preset.hrtf.as_mut().unwrap().enabled = true;
    (preset, prepared)
}

fn synthetic_paths() -> [Vec<f32>; 4] {
    let mut ll = vec![0.0; 16];
    let mut lr = vec![0.0; 16];
    let mut rl = vec![0.0; 16];
    let mut rr = vec![0.0; 16];
    ll[0] = 0.5;
    lr[0] = 0.25;
    rl[0] = 0.1;
    rr[0] = 0.2;
    [ll, lr, rl, rr]
}

#[test]
fn hrtf_stage_delays_binaural_mix_and_bypasses_crossfeed() {
    let (preset, prepared) = synthetic_hrtf_preset(synthetic_paths());
    let runtime = ConvolutionRuntime::new(prepared.clone(), 48_000);
    let mut processor = SpatialProcessor::default();
    processor.set_preset_with_runtimes(
        &preset,
        None,
        None,
        Some(&prepared),
        Some(Box::new(runtime)),
        48_000.0,
    );
    assert_eq!(processor.latency_frames(), 256);

    // Impulse on the left input: after the 256-frame block latency the left
    // ear gets LL=0.5 and the right ear LR=0.25 at the same frame.
    let mut outputs = Vec::new();
    for frame in 0..300 {
        let input = if frame == 0 { 1.0 } else { 0.0 };
        outputs.push(processor.process(input, 0.0));
    }
    assert!((outputs[255].0).abs() < 1e-6);
    assert!((outputs[256].0 - 0.5).abs() < 1e-4, "{:?}", outputs[256]);
    assert!((outputs[256].1 - 0.25).abs() < 1e-4, "{:?}", outputs[256]);

    // Right input reaches the ears through RL/RR.
    let (preset, prepared) = synthetic_hrtf_preset(synthetic_paths());
    let runtime = ConvolutionRuntime::new(prepared.clone(), 48_000);
    let mut processor = SpatialProcessor::default();
    processor.set_preset_with_runtimes(
        &preset,
        None,
        None,
        Some(&prepared),
        Some(Box::new(runtime)),
        48_000.0,
    );
    let mut outputs = Vec::new();
    for frame in 0..300 {
        let input = if frame == 0 { 1.0 } else { 0.0 };
        outputs.push(processor.process(0.0, input));
    }
    assert!((outputs[256].0 - 0.1).abs() < 1e-4);
    assert!((outputs[256].1 - 0.2).abs() < 1e-4);

    // Crossfeed is bypassed while HRTF is active: a left impulse must not leak
    // below the direct right-ear path.
    let (mut preset, prepared) = synthetic_hrtf_preset(synthetic_paths());
    preset.crossfeed = CrossfeedConfig::with_preset(CrossfeedPreset::Strong);
    let runtime = ConvolutionRuntime::new(prepared.clone(), 48_000);
    let mut processor = SpatialProcessor::default();
    processor.set_preset_with_runtimes(
        &preset,
        None,
        None,
        Some(&prepared),
        Some(Box::new(runtime)),
        48_000.0,
    );
    let mut outputs = Vec::new();
    for frame in 0..400 {
        let input = if frame == 0 { 1.0 } else { 0.0 };
        outputs.push(processor.process(input, 0.0));
    }
    let max_right = outputs
        .iter()
        .map(|pair| pair.1.abs())
        .fold(0.0f32, f32::max);
    assert!((max_right - 0.25).abs() < 1e-3, "max right {max_right}");
}

#[test]
fn hrtf_mix_preamp_and_ramp_use_precomputed_blend_gains() {
    let (mut preset, prepared) = synthetic_hrtf_preset(synthetic_paths());
    {
        let hrtf = preset.hrtf.as_mut().unwrap();
        hrtf.mix = 0.5;
        hrtf.preamp_db = -6.0206;
    }
    let runtime = ConvolutionRuntime::new(prepared.clone(), 48_000);
    let mut processor = SpatialProcessor::default();
    processor.set_preset_with_runtimes(
        &preset,
        None,
        None,
        Some(&prepared),
        Some(Box::new(runtime)),
        48_000.0,
    );
    let mut output = (0.0f32, 0.0f32);
    for index in 0..=256 {
        let (left, right) = processor.process(if index == 0 { 1.0 } else { 0.0 }, 0.0);
        if index == 256 {
            output = (left, right);
        }
    }
    // Dry 0.5 + wet 0.5 mix * 0.5 preamp * 0.5 LL; right only LR * 0.25.
    assert!((output.0 - 0.625).abs() < 1e-4, "left {output:?}");
    assert!((output.1 - 0.0625).abs() < 1e-4, "right {output:?}");

    // A numeric mix/preamp edit ramps and refreshes the cached wet/dry gains.
    let mut target = preset.clone();
    {
        let hrtf = target.hrtf.as_mut().unwrap();
        hrtf.mix = 0.0;
        hrtf.preamp_db = 0.0;
    }
    processor.queue_preset_with_runtimes(&target, None, None, Some(&prepared), None, 48_000.0);
    for _ in 0..2_000 {
        let _ = processor.process(0.0, 0.0);
    }
    let mut after = (0.0f32, 0.0f32);
    for index in 0..=256 {
        let (left, right) = processor.process(if index == 0 { 1.0 } else { 0.0 }, 0.0);
        if index == 256 {
            after = (left, right);
        }
    }
    assert!((after.0 - 1.0).abs() < 1e-4, "left after ramp {after:?}");
    assert!(after.1.abs() < 1e-4, "right after ramp {after:?}");
}

#[test]
#[ignore = "manual CPU benchmark; run with --ignored --nocapture"]
fn hrtf_processing_cpu_benchmark() {
    let config = HrtfConfig::default();
    let load_started = std::time::Instant::now();
    let source = Arc::new(LoadedHrtf::load(&config).unwrap());
    let load_elapsed = load_started.elapsed();
    let prepare_started = std::time::Instant::now();
    let _ = prepare_hrtf(&source, &config, 48_000).unwrap().with_id(1);
    let prepare_elapsed = prepare_started.elapsed();
    println!(
        "KEMAR load {:?}, prepare@48k {:?}",
        load_elapsed, prepare_elapsed
    );

    for rate in [48_000u32, 96_000, 192_000] {
        let prepared = prepare_hrtf(&source, &config, rate).unwrap().with_id(1);
        let template = (*prepared.template).clone();
        let runtime = ConvolutionRuntime::new(template.clone(), rate);
        let preset = SpatialPreset {
            hrtf: Some(config.clone()),
            ..SpatialPreset::default()
        };
        let mut processor = SpatialProcessor::default();
        processor.set_preset_with_runtimes(
            &preset,
            None,
            None,
            Some(&template),
            Some(Box::new(runtime)),
            rate as f32,
        );
        // Warm the filter state for 0.2 s, then time 10 s of stereo audio.
        let warmup = rate as usize / 5;
        let frames = rate as usize * 10;
        let step = std::f32::consts::TAU * 440.0 / rate as f32;
        let mut phase = 0.0f32;
        for _ in 0..warmup {
            let sample = phase.sin() * 0.1;
            let _ = processor.process(sample, -sample);
            phase += step;
            if phase > std::f32::consts::TAU {
                phase -= std::f32::consts::TAU;
            }
        }
        let started = std::time::Instant::now();
        for _ in 0..frames {
            let sample = phase.sin() * 0.1;
            let _ = processor.process(sample, -sample);
            phase += step;
            if phase > std::f32::consts::TAU {
                phase -= std::f32::consts::TAU;
            }
        }
        let elapsed = started.elapsed().as_secs_f64();
        println!(
            "HRTF @ {} Hz: {:.1} ms for 10 s audio ({:.2}% single core)",
            rate,
            elapsed * 1_000.0,
            elapsed * 10.0
        );
    }
}

fn benchmark_bands(gain: &[f32]) -> Vec<SpatialEqBand> {
    (0..MAX_SPATIAL_BANDS)
        .map(|index| {
            let fraction = index as f32 / (MAX_SPATIAL_BANDS - 1) as f32;
            let freq = 20.0 * (20_000.0f32 / 20.0).powf(fraction);
            SpatialEqBand::peaking(freq, gain[index], 1.4)
        })
        .collect()
}

fn benchmark_signal(rate: u32) -> Vec<(f32, f32)> {
    const FRAMES: usize = 4096;
    let mut phase = 0.0f32;
    let step = std::f32::consts::TAU * 440.0 / rate as f32;
    let mut signal = Vec::with_capacity(FRAMES);
    for index in 0..FRAMES {
        let sample = 0.05 * phase.sin() + 0.03 * (index as f32 * 0.017).sin();
        phase += step;
        if phase > std::f32::consts::TAU {
            phase -= std::f32::consts::TAU;
        }
        signal.push((sample, -sample * 0.8));
    }
    signal
}

fn benchmark_spatial_processor(label: &str, rate: u32, mut processor: SpatialProcessor) {
    let signal = benchmark_signal(rate);
    // Warm filter state for 0.2 s so the timed loop is steady-state only.
    let warmup = rate as usize / 5;
    for frame in 0..warmup {
        let (left, right) = signal[frame % signal.len()];
        let _ = processor.process(left, right);
    }
    let frames = rate as usize * 10;
    let mut accumulator = 0.0f32;
    let started = std::time::Instant::now();
    for frame in 0..frames {
        let (left, right) = signal[frame % signal.len()];
        let (left, right) = processor.process(left, right);
        accumulator += left + right;
    }
    std::hint::black_box(accumulator);
    let elapsed = started.elapsed().as_secs_f64();
    println!(
        "{label} @ {rate} Hz: {:.1} ms for 10 s audio ({:.2}% single core)",
        elapsed * 1_000.0,
        elapsed * 10.0
    );
}

#[test]
#[ignore = "manual CPU benchmark; run with --ignored --nocapture"]
fn spatial_eq_processing_cpu_benchmark() {
    let gains = [
        3.0, -2.0, 1.5, -1.0, 2.5, -3.0, 1.0, -1.5, 2.0, -2.5, 1.2, -0.8, 1.8, -1.2, 0.9, -0.6,
    ];
    let stereo_bands = benchmark_bands(&gains);
    let stereo_16 = SpatialPreset {
        left_eq: stereo_bands.clone(),
        right_eq: stereo_bands.clone(),
        ..SpatialPreset::default()
    };

    let mut half_gains = [0.0; MAX_SPATIAL_BANDS];
    let mut disabled = stereo_bands.clone();
    for (index, slot) in half_gains.iter_mut().enumerate() {
        if index % 2 == 0 {
            *slot = gains[index];
        }
    }
    for (index, band) in disabled.iter_mut().enumerate() {
        if index % 2 == 1 {
            band.enabled = false;
        }
    }
    let stereo_8 = SpatialPreset {
        left_eq: disabled.clone(),
        right_eq: disabled,
        ..SpatialPreset::default()
    };

    let midside_16 = SpatialPreset {
        channel_mode: ChannelMode::MidSide,
        mid_eq: stereo_bands.clone(),
        side_eq: stereo_bands.clone(),
        ..SpatialPreset::default()
    };

    let field = SpatialPreset {
        channel_mode: ChannelMode::Matrix,
        matrix: MatrixConfig {
            ll: 0.9,
            lr: 0.1,
            rl: -0.1,
            rr: 0.95,
        },
        width: 1.25,
        balance: -0.15,
        bass_mono: BassMonoConfig {
            enabled: true,
            freq_hz: 120.0,
        },
        crossfeed: CrossfeedConfig::with_preset(CrossfeedPreset::Strong),
        ..SpatialPreset::default()
    };

    let mut combined = field.clone();
    combined.channel_mode = ChannelMode::Stereo;
    combined.left_eq = stereo_bands.clone();
    combined.right_eq = stereo_bands.clone();

    for rate in [48_000u32, 96_000, 192_000] {
        for (label, preset) in [
            ("stereo 16-band", &stereo_16),
            ("stereo 8-active/16", &stereo_8),
            ("mid-side 16-band", &midside_16),
            ("matrix/field", &field),
            ("stereo 16-band + field", &combined),
        ] {
            let mut processor = SpatialProcessor::default();
            processor.set_preset(preset, rate as f32);
            benchmark_spatial_processor(label, rate, processor);
        }

        // 1 s four-path FIR at true-stereo, 0.5 mix and -3 dB preamp: the
        // worst realistic convolution load on top of the flat EQ path.
        let mut paths: [Vec<f32>; 4] = std::array::from_fn(|path| {
            (0..rate as usize)
                .map(|tap| {
                    let envelope = (-(tap as f32) / (rate as f32 * 0.12)).exp();
                    envelope * ((tap * (path + 3) * 7919 % 101) as f32 / 101.0 - 0.5) * 0.01
                })
                .collect()
        });
        paths[0][0] = 1.0;
        let prepared = PreparedIr::from_paths_for_test("bench-fir.wav", rate, paths)
            .unwrap()
            .with_id(1);
        let runtime = ConvolutionRuntime::new(prepared.clone(), rate);
        let fir_preset = SpatialPreset {
            convolution: Some(ConvolutionConfig {
                enabled: true,
                ir_path: "bench-fir.wav".into(),
                mix: 0.5,
                preamp_db: -3.0,
                pre_delay_ms: 0.0,
                channel_mode: ConvolutionChannelMode::TrueStereo,
                normalize: true,
            }),
            ..SpatialPreset::default()
        };
        let mut processor = SpatialProcessor::default();
        processor.set_preset_with_runtime(
            &fir_preset,
            Some(&prepared),
            Some(Box::new(runtime)),
            rate as f32,
        );
        benchmark_spatial_processor("fir 1s 4-path", rate, processor);
    }
}

#[test]
fn spatial_control_reports_hrtf_status_and_adds_latency() {
    let config = HrtfConfig::default();
    let source = Arc::new(LoadedHrtf::load(&config).unwrap());
    let prepared = prepare_hrtf(&source, &config, 48_000).unwrap();
    let preset = SpatialPreset {
        hrtf: Some(config),
        ..SpatialPreset::default()
    };
    let control = SpatialControl::new(preset.clone());
    control.install_hrtf(source, prepared);
    control.set(true, Some(preset.clone()));

    let status = control.status(48_000, false);
    assert!(status.hrtf_loaded);
    assert!(status.hrtf_error.is_none());
    let info = status.hrtf_info.unwrap();
    assert!(info.source.contains("KEMAR"));
    assert_eq!(info.stream_rate, 48_000);
    assert_eq!(status.latency_frames, 256);
    assert!(!control.status(96_000, false).hrtf_loaded);
    assert_eq!(control.status(96_000, false).latency_frames, 0);
    assert_eq!(control.status(48_000, true).latency_frames, 0);

    // A second 256-frame stage (FIR) adds to the same latency report.
    let mut left = vec![0.0; 8];
    let mut right = vec![0.0; 8];
    left[0] = 0.5;
    right[0] = 0.5;
    let loaded = LoadedIr {
        path: "test.wav".into(),
        source_rate: 48_000,
        channels: 2,
        frames: 8,
        left,
        left_to_right: Vec::new(),
        right_to_left: Vec::new(),
        right,
    };
    let ir = PreparedIr::new_from_loaded(&loaded, 48_000).unwrap();
    control.install_ir(Arc::new(loaded), ir);
    let mut both = preset;
    both.convolution = Some(ConvolutionConfig {
        enabled: true,
        ir_path: "test.wav".into(),
        ..ConvolutionConfig::default()
    });
    control.set(true, Some(both));
    assert_eq!(control.status(48_000, false).latency_frames, 512);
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum AiffEncoding {
    Pcm,
    Fl32,
    Fl64,
    Sowt,
}

fn extended_80(rate: u32) -> [u8; 10] {
    let value = rate as f64;
    let exponent = value.log2().floor() as i32;
    let mantissa = (value / 2f64.powi(exponent) * 2f64.powi(63)) as u64;
    let biased = (exponent + 16_383) as u16;
    let mut bytes = [0u8; 10];
    bytes[..2].copy_from_slice(&biased.to_be_bytes());
    bytes[2..].copy_from_slice(&mantissa.to_be_bytes());
    bytes
}

fn push_aiff_chunk(out: &mut Vec<u8>, tag: &[u8; 4], body: &[u8]) {
    out.extend_from_slice(tag);
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(body);
    if body.len() & 1 == 1 {
        out.push(0);
    }
}

fn write_aiff(
    path: &std::path::Path,
    encoding: AiffEncoding,
    channels: u16,
    rate: u32,
    bits: u16,
    frames: &[f32],
) {
    let mut data = Vec::new();
    for sample in frames {
        match encoding {
            AiffEncoding::Pcm => match bits {
                8 => data.push((sample.clamp(-1.0, 1.0) * 127.0).round() as i8 as u8),
                16 => {
                    let value = (sample.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
                    data.extend_from_slice(&value.to_be_bytes());
                }
                24 => {
                    let value = (sample.clamp(-1.0, 1.0) * 8_388_607.0).round() as i32;
                    let bytes = value.to_be_bytes();
                    data.extend_from_slice(&bytes[1..]);
                }
                32 => {
                    let value = (sample.clamp(-1.0, 1.0) * i32::MAX as f32).round() as i32;
                    data.extend_from_slice(&value.to_be_bytes());
                }
                _ => unreachable!(),
            },
            AiffEncoding::Fl32 => data.extend_from_slice(&sample.to_be_bytes()),
            AiffEncoding::Fl64 => data.extend_from_slice(&(*sample as f64).to_be_bytes()),
            AiffEncoding::Sowt => {
                let value = (sample.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
                data.extend_from_slice(&value.to_le_bytes());
            }
        }
    }

    let mut comm = Vec::new();
    comm.extend_from_slice(&channels.to_be_bytes());
    let frame_count = frames.len() / channels as usize;
    comm.extend_from_slice(&(frame_count as u32).to_be_bytes());
    comm.extend_from_slice(&bits.to_be_bytes());
    comm.extend_from_slice(&extended_80(rate));
    let compression = match encoding {
        AiffEncoding::Pcm => None,
        AiffEncoding::Fl32 => Some(*b"fl32"),
        AiffEncoding::Fl64 => Some(*b"fl64"),
        AiffEncoding::Sowt => Some(*b"sowt"),
    };
    if let Some(tag) = compression {
        comm.extend_from_slice(&tag);
        // Empty Pascal compression name padded to an even byte count.
        comm.extend_from_slice(&[0, 0]);
    }

    let mut ssnd = vec![0u8; 8];
    ssnd.extend_from_slice(&data);

    let mut out = Vec::new();
    out.extend_from_slice(b"FORM");
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(if compression.is_some() {
        b"AIFC"
    } else {
        b"AIFF"
    });
    push_aiff_chunk(&mut out, b"COMM", &comm);
    push_aiff_chunk(&mut out, b"SSND", &ssnd);
    let size = (out.len() - 8) as u32;
    out[4..8].copy_from_slice(&size.to_be_bytes());
    std::fs::write(path, out).unwrap();
}

#[test]
fn ir_loader_reads_wav_aiff_and_aifc_formats() {
    let directory = scratch_ir_dir("formats");
    let frames = [0.0f32, 0.25, 0.5, 0.25, 0.0, 0.25, 0.0, 0.25];
    for (format_tag, bits) in [(1u16, 16u16), (1, 24), (1, 32), (3, 32), (3, 64)] {
        let path = directory.join(format!("ir-{format_tag}-{bits}.wav"));
        write_wav(&path, format_tag, 2, 48_000, bits, &frames);
        let loaded = load_ir(&path).unwrap();
        assert_eq!(loaded.channels, 2);
        assert_eq!(loaded.source_rate, 48_000);
        assert_eq!(loaded.frames, 4);
        assert!((loaded.left[1] - 0.5).abs() < 0.01, "{format_tag}/{bits}");
        assert!((loaded.right[0] - 0.25).abs() < 0.01, "{format_tag}/{bits}");
        assert!(loaded.left_to_right.is_empty());
        assert!(loaded.right_to_left.is_empty());
    }

    for bits in [16u16, 24, 32] {
        let path = directory.join(format!("ir-pcm-{bits}.aiff"));
        let rate = if bits == 24 { 44_100 } else { 48_000 };
        write_aiff(&path, AiffEncoding::Pcm, 2, rate, bits, &frames);
        let loaded = load_ir(&path).unwrap();
        assert_eq!(loaded.channels, 2, "AIFF {bits}-bit");
        assert_eq!(loaded.source_rate, rate, "AIFF {bits}-bit");
        assert_eq!(loaded.frames, 4, "AIFF {bits}-bit");
        assert!((loaded.left[1] - 0.5).abs() < 0.01, "AIFF {bits}-bit left");
        assert!(
            (loaded.right[0] - 0.25).abs() < 0.01,
            "AIFF {bits}-bit right"
        );
        assert!(loaded.preview_note().is_none());
    }

    for (encoding, bits, name) in [
        (AiffEncoding::Fl32, 32u16, "fl32.aifc"),
        (AiffEncoding::Fl64, 64, "fl64.aifc"),
        (AiffEncoding::Sowt, 16, "sowt.aifc"),
    ] {
        let path = directory.join(name);
        write_aiff(&path, encoding, 2, 48_000, bits, &frames);
        let loaded = load_ir(&path).unwrap();
        assert_eq!(loaded.channels, 2, "{name}");
        assert_eq!(loaded.frames, 4, "{name}");
        assert_eq!(loaded.source_rate, 48_000, "{name}");
        assert!((loaded.left[1] - 0.5).abs() < 0.01, "{name} left");
        assert!((loaded.right[0] - 0.25).abs() < 0.01, "{name} right");
    }

    let _ = std::fs::remove_dir_all(&directory);
}

#[test]
fn ir_loader_duplicates_mono_and_maps_multichannel_paths() {
    let directory = scratch_ir_dir("channels");
    let mono = directory.join("mono.wav");
    write_wav(&mono, 3, 1, 48_000, 32, &[0.25, -0.5, 0.75]);
    let loaded = load_ir(&mono).unwrap();
    assert_eq!(loaded.channels, 1);
    assert_eq!(loaded.left, loaded.right);
    assert!(loaded.left_to_right.is_empty());
    assert!(
        loaded
            .preview_note()
            .as_deref()
            .is_some_and(|note| note.contains("mono"))
    );

    let surround = directory.join("surround-3ch.wav");
    write_wav(&surround, 3, 3, 48_000, 32, &[0.1, 0.2, 0.3, 0.4, 0.5, 0.6]);
    let loaded = load_ir(&surround).unwrap();
    assert_eq!(loaded.channels, 3);
    assert_eq!(loaded.frames, 2);
    assert_eq!(loaded.left, vec![0.1, 0.4]);
    assert_eq!(loaded.right, vec![0.2, 0.5]);
    assert!(loaded.left_to_right.is_empty());
    assert!(loaded.right_to_left.is_empty());
    assert!(
        loaded
            .preview_note()
            .as_deref()
            .is_some_and(|note| note.contains("3-channel") && note.contains("first two"))
    );

    let surround51 = directory.join("surround-6ch.wav");
    write_wav(
        &surround51,
        3,
        6,
        48_000,
        32,
        &[0.1, 0.2, 0.3, 0.4, 0.5, 0.6],
    );
    let loaded = load_ir(&surround51).unwrap();
    assert_eq!(loaded.left, vec![0.1]);
    assert_eq!(loaded.right, vec![0.2]);
    assert!(
        loaded
            .preview_note()
            .as_deref()
            .is_some_and(|note| note.contains("6-channel") && note.contains("first two"))
    );

    // 4-channel WAV and AIFF-C map file order LL, LR, RL, RR.
    let quad = directory.join("quad.wav");
    write_wav(&quad, 3, 4, 48_000, 32, &[0.5, 0.25, -0.125, 0.75]);
    for (path, loaded) in [(quad.clone(), load_ir(&quad).unwrap()), {
        let aiff = directory.join("quad.aifc");
        write_aiff(
            &aiff,
            AiffEncoding::Fl32,
            4,
            48_000,
            32,
            &[0.5, 0.25, -0.125, 0.75],
        );
        (aiff.clone(), load_ir(&aiff).unwrap())
    }] {
        assert_eq!(loaded.channels, 4, "{}", path.display());
        assert_eq!(loaded.frames, 1);
        assert_eq!(loaded.left, vec![0.5]);
        assert_eq!(loaded.left_to_right, vec![0.25]);
        assert_eq!(loaded.right_to_left, vec![-0.125]);
        assert_eq!(loaded.right, vec![0.75]);
        assert!(
            loaded
                .preview_note()
                .as_deref()
                .is_some_and(|note| note.contains("LL/LR/RL/RR"))
        );
    }

    // Integration: 4-channel file fills all four true-stereo convolution paths.
    let loaded = load_ir(&quad).unwrap();
    let prepared = PreparedIr::new_from_loaded(&loaded, 48_000)
        .unwrap()
        .with_id(1);
    let mut preset = convolution_preset();
    {
        let convolution = preset.convolution.as_mut().unwrap();
        convolution.ir_path = loaded.path.clone();
        convolution.normalize = false;
        convolution.channel_mode = ConvolutionChannelMode::TrueStereo;
    }
    let latency = crate::spatial::convolution::BLOCK_FRAMES;
    for (input_left, input_right, expected_left, expected_right) in
        [(1.0f32, 0.0f32, 0.5f32, 0.25f32), (0.0, 1.0, -0.125, 0.75)]
    {
        let mut processor = SpatialProcessor::default();
        let runtime = ConvolutionRuntime::new(prepared.clone(), 48_000);
        processor.set_preset_with_runtime(
            &preset,
            Some(&prepared),
            Some(Box::new(runtime)),
            48_000.0,
        );
        let mut actual = (0.0f32, 0.0f32);
        for index in 0..=latency {
            let (left, right) = processor.process(
                if index == 0 { input_left } else { 0.0 },
                if index == 0 { input_right } else { 0.0 },
            );
            if index == latency {
                actual = (left, right);
            }
        }
        assert!(
            (actual.0 - expected_left).abs() < 1e-4 && (actual.1 - expected_right).abs() < 1e-4,
            "input ({input_left}, {input_right}) -> {actual:?}"
        );
    }

    let _ = std::fs::remove_dir_all(&directory);
}

#[test]
fn ir_loader_rejects_bad_inputs_and_too_many_channels() {
    let directory = scratch_ir_dir("bad");
    let aiff = directory.join("room.aiff");
    std::fs::write(&aiff, b"FORM\x00\x00\x00\x04AIFF").unwrap();
    let error = load_ir(&aiff).unwrap_err();
    assert!(error.contains("AIFF"), "{error}");

    let eight_bit = directory.join("eight-bit.aiff");
    write_aiff(&eight_bit, AiffEncoding::Pcm, 2, 48_000, 8, &[0.0; 8]);
    let error = load_ir(&eight_bit).unwrap_err();
    assert!(error.contains("unsupported AIFF IR codec"), "{error}");

    let broken = directory.join("broken.wav");
    std::fs::write(&broken, b"not a wave file").unwrap();
    assert!(load_ir(&broken).is_err());

    let wrong_ext = directory.join("room.flac");
    std::fs::write(&wrong_ext, b"fLaC").unwrap();
    let error = load_ir(&wrong_ext).unwrap_err();
    assert!(
        error.contains("unsupported impulse response format"),
        "{error}"
    );

    let mono = directory.join("mono.wav");
    write_wav(&mono, 3, 1, 48_000, 32, &[0.25, -0.5, 0.75]);
    let truncated = directory.join("truncated.wav");
    let mut bytes = std::fs::read(&mono).unwrap();
    bytes.truncate(bytes.len() - 8);
    std::fs::write(&truncated, bytes).unwrap();
    match load_ir(&truncated) {
        Ok(loaded) => assert!(loaded.frames <= 3),
        Err(error) => assert!(!error.is_empty()),
    }

    let too_many = directory.join("many.wav");
    write_wav(&too_many, 3, 17, 48_000, 32, &[0.1; 17]);
    let error = load_ir(&too_many).unwrap_err();
    assert!(error.contains("channel count 17"), "{error}");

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
        left_to_right: Vec::new(),
        right_to_left: Vec::new(),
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
            hrtf_loaded: false,
            hrtf_error: None,
            hrtf_info: None,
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
