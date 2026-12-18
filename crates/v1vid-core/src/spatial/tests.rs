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
