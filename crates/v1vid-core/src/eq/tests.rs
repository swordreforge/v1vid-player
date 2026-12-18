//! Tests for the model, response and processor.
use std::f32::consts::PI;

use super::*;

fn sine_gain(processor: &mut EqProcessor, freq: f32, sample_rate: f32) -> f32 {
    let total = (sample_rate * 0.5) as usize;
    let step = 2.0 * PI * freq / sample_rate;
    let mut phase = 0.0f32;
    let mut input_energy = 0.0f64;
    let mut output_energy = 0.0f64;

    for index in 0..total {
        let input = phase.sin() * 0.1;
        phase += step;
        if phase > 2.0 * PI {
            phase -= 2.0 * PI;
        }
        let (left, _) = processor.process(input, input);
        if index >= total / 2 {
            input_energy += f64::from(input * input);
            output_energy += f64::from(left * left);
        }
    }

    (10.0 * (output_energy / input_energy).log10()) as f32
}

fn peak_preset(freq: f32, gain_db: f32) -> EqPreset {
    EqPreset {
        name: "test".into(),
        preamp_db: 0.0,
        bands: vec![EqBand::peaking(freq, gain_db, 1.0)],
        spatial_preset: None,
    }
}

fn dynamic_preset(
    mode: DynamicMode,
    threshold_db: f32,
    ratio: f32,
    range_db: f32,
    attack_ms: f32,
    release_ms: f32,
) -> EqPreset {
    let mut band = EqBand::peaking(1_000.0, 0.0, 1.0);
    band.dynamic = Some(DynamicParams {
        mode,
        threshold_db,
        ratio,
        attack_ms,
        release_ms,
        range_db,
        detect_q: Some(1.0),
    });
    EqPreset {
        name: "dynamic".into(),
        preamp_db: 0.0,
        bands: vec![band],
        spatial_preset: None,
    }
}

/// Steady tone through both channels; returns the measured L/R gain in dB
/// over the last quarter of the run, after the envelope has settled.
fn steady_tone_gain(
    processor: &mut EqProcessor,
    frequency: f32,
    left_amplitude: f32,
    right_amplitude: f32,
    sample_rate: f32,
    seconds: f32,
) -> (f32, f32) {
    let total = (sample_rate * seconds) as usize;
    let window = total / 4;
    let step = 2.0 * PI * frequency / sample_rate;
    let mut left_phase = 0.0f32;
    let mut right_phase = 0.0f32;
    let mut left_in = 0.0f64;
    let mut right_in = 0.0f64;
    let mut left_out = 0.0f64;
    let mut right_out = 0.0f64;

    for index in 0..total {
        let left = left_phase.sin() * left_amplitude;
        let right = right_phase.sin() * right_amplitude;
        left_phase += step;
        right_phase += step;
        if left_phase > 2.0 * PI {
            left_phase -= 2.0 * PI;
        }
        if right_phase > 2.0 * PI {
            right_phase -= 2.0 * PI;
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

/// Level the detector sees for a sine of `amplitude` at the band centre:
/// the band-pass is normalised to unity peak, and the envelope tracks
/// mean power, so a sine reads `amplitude / sqrt(2)` in dBFS.
fn tone_level_db(amplitude: f32) -> f32 {
    10.0 * (amplitude * amplitude / 2.0).log10()
}

fn cut_gain_db(amplitude: f32, threshold_db: f32, ratio: f32, range_db: f32) -> f32 {
    -dynamic_curve_db(
        tone_level_db(amplitude) - threshold_db,
        1.0 - 1.0 / ratio,
        range_db,
    )
}

#[test]
fn flat_preset_is_unity() {
    let mut processor = EqProcessor::default();
    processor.set_preset(&EqPreset::flat(), DEFAULT_SAMPLE_RATE);
    let (left, right) = processor.process(0.25, -0.5);
    assert!((left - 0.25).abs() < 1e-6);
    assert!((right + 0.5).abs() < 1e-6);
}

#[test]
fn disabled_band_is_bypassed() {
    let rate = DEFAULT_SAMPLE_RATE;
    let mut band = EqBand::peaking(1_000.0, 12.0, 1.0);
    band.enabled = false;
    // The detector must be off too, not just the static biquad.
    band.dynamic = Some(DynamicParams {
        mode: DynamicMode::Boost,
        threshold_db: -60.0,
        range_db: 24.0,
        ..DynamicParams::default()
    });
    let preset = EqPreset {
        name: "bypass".into(),
        preamp_db: 0.0,
        bands: vec![band],
        spatial_preset: None,
    };

    assert!(preset.response_db(1_000.0, rate).abs() < 1e-6);

    let mut processor = EqProcessor::default();
    processor.set_preset(&preset, rate);
    for _ in 0..512 {
        let (left, right) = processor.process(0.25, -0.5);
        assert!((left - 0.25).abs() < 1e-6);
        assert!((right + 0.5).abs() < 1e-6);
    }
}

#[test]
fn ramping_a_disabled_band_keeps_it_bypassed() {
    let rate = 48_000.0;
    let mut band = EqBand::peaking(1_000.0, 0.0, 1.0);
    band.enabled = false;
    let mut preset = EqPreset::flat();
    preset.bands = vec![band];

    let mut processor = EqProcessor::default();
    processor.set_preset(&preset, rate);

    let mut changed = preset.clone();
    changed.bands[0].gain_db = 24.0;
    processor.queue_preset(&changed, rate);

    for _ in 0..1_024 {
        let (left, right) = processor.process(0.25, 0.25);
        assert!((left - 0.25).abs() < 1e-5);
        assert!((right - 0.25).abs() < 1e-5);
    }
}

#[test]
fn response_matches_enabled_bands() {
    let rate = DEFAULT_SAMPLE_RATE;
    let mut low_shelf = EqBand::peaking(1_000.0, -4.0, 1.2);
    low_shelf.kind = FilterKind::LowShelf;
    let mut disabled = EqBand::peaking(10_000.0, 3.0, 0.7);
    disabled.enabled = false;
    let preset = EqPreset {
        name: "response".into(),
        preamp_db: 0.0,
        bands: vec![EqBand::peaking(80.0, 5.0, 0.8), low_shelf, disabled],
        spatial_preset: None,
    };

    for freq in [20.0, 80.0, 200.0, 1_000.0, 5_000.0, 10_000.0, 20_000.0] {
        let expected = Biquad::design(FilterKind::Peaking, rate, 80.0, 5.0, 0.8)
            .magnitude_db(freq, rate)
            + Biquad::design(FilterKind::LowShelf, rate, 1_000.0, -4.0, 1.2)
                .magnitude_db(freq, rate);
        let measured = preset.response_db(freq, rate);
        assert!(
            (measured - expected).abs() < 0.01,
            "{freq} Hz: {measured} vs {expected}"
        );
    }
}

#[test]
fn response_snapshot_matches_the_preset() {
    let rate = 48_000.0;
    let mut preset = EqPreset::flat();
    preset.bands = vec![
        EqBand::peaking(80.0, 5.0, 0.8),
        EqBand::peaking(1_000.0, -4.0, 1.2),
    ];
    let response = EqResponse::new(&preset, rate);
    for freq in [20.0, 80.0, 500.0, 1_000.0, 10_000.0] {
        assert!((response.response_db(freq) - preset.response_db(freq, rate)).abs() < 0.01);
    }

    let band = EqResponse::band(&preset.bands[0], rate);
    for freq in [50.0, 80.0, 200.0] {
        assert!((band.response_db(freq) - preset.bands[0].response_db(freq, rate)).abs() < 0.01);
    }
}

#[test]
fn band_response_is_zero_when_disabled() {
    let rate = DEFAULT_SAMPLE_RATE;
    let mut band = EqBand::peaking(1_000.0, 6.0, 1.0);
    assert!((band.response_db(1_000.0, rate) - 6.0).abs() < 0.05);

    band.enabled = false;
    assert_eq!(band.response_db(1_000.0, rate), 0.0);
}

#[test]
fn auto_preamp_ignores_disabled_bands() {
    let rate = DEFAULT_SAMPLE_RATE;
    let mut band = EqBand::peaking(100.0, 12.0, 1.0);
    band.enabled = false;
    let mut preset = EqPreset {
        name: "disabled boost".into(),
        preamp_db: 0.0,
        bands: vec![band],
        spatial_preset: None,
    };
    assert_eq!(preset.auto_preamp(rate), 0.0);

    preset.bands[0].enabled = true;
    assert!(preset.auto_preamp(rate) < -10.0);
}

#[test]
fn eq_control_snapshot_reads_the_live_preset() {
    let control = EqControl::new(EqPreset::flat());
    let mut preset = EqPreset::flat();
    preset.name = "live".into();
    preset.bands[0].gain_db = 3.0;
    control.set(true, Some(preset));

    assert!(control.enabled());
    let snapshot = control.snapshot();
    assert_eq!(snapshot.name, "live");
    assert!((snapshot.bands[0].gain_db - 3.0).abs() < 1e-6);
}

#[test]
fn live_gain_ramp_does_not_click() {
    let rate = 48_000.0;
    let mut quiet = EqPreset::flat();
    quiet.bands = vec![EqBand::peaking(1_000.0, -24.0, 1.0)];
    let mut loud = quiet.clone();
    loud.bands[0].gain_db = 24.0;

    let mut processor = EqProcessor::default();
    processor.set_preset(&quiet, rate);

    let step = 2.0 * PI * 1_000.0 / rate;
    let amplitude = 0.01f32;
    let mut phase = 0.0f32;
    let mut previous = 0.0f32;

    for _ in 0..(rate as usize / 10) {
        let input = amplitude * phase.sin();
        phase += step;
        let (output, _) = processor.process(input, input);
        previous = output;
    }

    processor.queue_preset(&loud, rate);

    // The 30 ms glide plus 50 ms of settle: the first 50 ms covers the
    // transition, the last 30 ms is the reference derivative.
    let mut transition_max = 0.0f32;
    let mut steady_max = 0.0f32;
    for index in 0..(rate as usize * 8 / 100) {
        let input = amplitude * phase.sin();
        phase += step;
        let (output, _) = processor.process(input, input);
        let delta = (output - previous).abs();
        if index < (rate as usize * 5 / 100) {
            transition_max = transition_max.max(delta);
        } else {
            steady_max = steady_max.max(delta);
        }
        previous = output;
    }

    assert!(transition_max.is_finite());
    assert!(
        transition_max <= steady_max * 1.5 + 1e-5,
        "transition {transition_max} vs steady {steady_max}"
    );
}

#[test]
fn structural_change_fades_without_click() {
    let rate = 48_000.0;
    let mut one = EqPreset::flat();
    one.bands = vec![EqBand::peaking(1_000.0, 6.0, 1.0)];
    let mut two = one.clone();
    two.bands.push(EqBand::peaking(2_000.0, -6.0, 1.0));

    let mut processor = EqProcessor::default();
    processor.set_preset(&one, rate);

    let step = 2.0 * PI * 1_000.0 / rate;
    let amplitude = 0.05f32;
    let mut phase = 0.0f32;
    let mut previous = 0.0f32;

    for _ in 0..(rate as usize / 10) {
        let input = amplitude * phase.sin();
        phase += step;
        let (output, _) = processor.process(input, input);
        previous = output;
    }

    processor.queue_preset(&two, rate);

    let mut transition_max = 0.0f32;
    let mut steady_max = 0.0f32;
    for index in 0..(rate as usize * 6 / 100) {
        let input = amplitude * phase.sin();
        phase += step;
        let (output, _) = processor.process(input, input);
        let delta = (output - previous).abs();
        if index < (rate as usize * 2 / 100) {
            transition_max = transition_max.max(delta);
        } else {
            steady_max = steady_max.max(delta);
        }
        previous = output;
    }

    assert!(transition_max.is_finite());
    assert!(
        transition_max <= steady_max * 1.5 + 1e-5,
        "transition {transition_max} vs steady {steady_max}"
    );
}

#[test]
fn live_ramp_reaches_the_target_response() {
    let rate = 48_000.0;
    let mut quiet = EqPreset::flat();
    quiet.bands = vec![EqBand::peaking(1_000.0, 0.0, 1.0)];
    let mut loud = quiet.clone();
    loud.bands[0].gain_db = 12.0;

    let mut processor = EqProcessor::default();
    processor.set_preset(&quiet, rate);
    processor.queue_preset(&loud, rate);

    let gain = sine_gain(&mut processor, 1_000.0, rate);
    assert!((gain - 12.0).abs() < 0.1, "gain {gain}");
}

#[test]
fn structural_fade_applies_the_new_bands() {
    let rate = 48_000.0;
    let mut one = EqPreset::flat();
    one.bands = vec![EqBand::peaking(1_000.0, 0.0, 1.0)];
    let mut two = one.clone();
    two.bands.push(EqBand::peaking(100.0, 12.0, 1.0));

    let mut processor = EqProcessor::default();
    processor.set_preset(&one, rate);
    processor.queue_preset(&two, rate);

    let gain = sine_gain(&mut processor, 100.0, rate);
    assert!((gain - 12.0).abs() < 0.5, "gain {gain}");
}

#[test]
fn live_preamp_ramp_reaches_the_target_level() {
    let rate = 48_000.0;
    let mut preset = EqPreset::flat();
    preset.bands.clear();
    let mut quiet = preset.clone();
    quiet.preamp_db = -6.0;

    let mut processor = EqProcessor::default();
    processor.set_preset(&preset, rate);
    processor.queue_preset(&quiet, rate);

    let gain = sine_gain(&mut processor, 1_000.0, rate);
    assert!((gain + 6.0).abs() < 0.1, "gain {gain}");
}

#[test]
fn reset_during_a_fade_keeps_the_pending_preset() {
    let rate = 48_000.0;
    let mut one = EqPreset::flat();
    one.bands = vec![EqBand::peaking(1_000.0, 0.0, 1.0)];
    let mut two = one.clone();
    two.bands.push(EqBand::peaking(100.0, 12.0, 1.0));

    let mut processor = EqProcessor::default();
    processor.set_preset(&one, rate);
    processor.queue_preset(&two, rate);
    // One millisecond in, the fade has not finished.
    for _ in 0..(rate as usize / 1_000) {
        processor.process(0.1, 0.1);
    }
    processor.reset();

    let gain = sine_gain(&mut processor, 100.0, rate);
    assert!((gain - 12.0).abs() < 0.5, "gain {gain}");
}

#[test]
fn peaking_filter_hits_requested_gain() {
    let filter = Biquad::design(FilterKind::Peaking, DEFAULT_SAMPLE_RATE, 1000.0, 6.0, 1.0);
    assert!((filter.magnitude_db(1000.0, DEFAULT_SAMPLE_RATE) - 6.0).abs() < 0.05);
}

#[test]
fn peaking_gain_holds_at_supported_rates() {
    for rate in [44_100.0, 48_000.0, 96_000.0, 192_000.0] {
        let filter = Biquad::design(FilterKind::Peaking, rate, 1000.0, 6.0, 1.0);
        let gain = filter.magnitude_db(1000.0, rate);
        assert!((gain - 6.0).abs() < 0.05, "gain {gain} at {rate} Hz");
    }
}

#[test]
fn filter_types_have_expected_response() {
    let rate = DEFAULT_SAMPLE_RATE;

    let low_shelf = Biquad::design(FilterKind::LowShelf, rate, 200.0, 6.0, 0.707);
    assert!((low_shelf.magnitude_db(20.0, rate) - 6.0).abs() < 0.5);
    assert!(low_shelf.magnitude_db(10_000.0, rate).abs() < 0.5);

    let high_shelf = Biquad::design(FilterKind::HighShelf, rate, 5_000.0, 6.0, 0.707);
    assert!((high_shelf.magnitude_db(15_000.0, rate) - 6.0).abs() < 0.5);
    assert!(high_shelf.magnitude_db(100.0, rate).abs() < 0.5);

    let low_pass = Biquad::design(FilterKind::LowPass, rate, 1_000.0, 0.0, 0.707);
    assert!((low_pass.magnitude_db(1_000.0, rate) + 3.0).abs() < 0.3);
    assert!(low_pass.magnitude_db(10_000.0, rate) < -30.0);
    assert!(low_pass.magnitude_db(100.0, rate).abs() < 0.3);

    let high_pass = Biquad::design(FilterKind::HighPass, rate, 1_000.0, 0.0, 0.707);
    assert!((high_pass.magnitude_db(1_000.0, rate) + 3.0).abs() < 0.3);
    assert!(high_pass.magnitude_db(100.0, rate) < -30.0);
    assert!(high_pass.magnitude_db(10_000.0, rate).abs() < 0.3);

    let notch = Biquad::design(FilterKind::Notch, rate, 1_000.0, 0.0, 1.0);
    assert!(notch.magnitude_db(1_000.0, rate) < -40.0);
    assert!(notch.magnitude_db(100.0, rate).abs() < 0.5);

    // `biquad`'s BandPass is the constant-skirt variant, so its peak gain
    // is Q; use Q=1 here to test the 0 dB centre.
    let band_pass = Biquad::design(FilterKind::BandPass, rate, 1_000.0, 0.0, 1.0);
    let band_peak = band_pass.magnitude_db(1_000.0, rate);
    assert!(band_peak.abs() < 0.1, "band-pass peak {band_peak}");
    assert!(band_pass.magnitude_db(100.0, rate) < -19.0);

    let all_pass = Biquad::design(FilterKind::AllPass, rate, 1_000.0, 0.0, 1.0);
    for freq in [100.0, 1_000.0, 10_000.0] {
        assert!(all_pass.magnitude_db(freq, rate).abs() < 0.05);
    }
}

#[test]
fn parses_autoeq_profile() {
    let text = "\
Preamp: -3.5 dB
Filter 1: ON PK Fc 488 Hz Gain 3.8 dB Q 0.60
Filter 2: ON PK Fc 2156 Hz Gain -3.9 dB Q 1.36
";
    let preset = EqPreset::from_autoeq(text, "test", DEFAULT_SAMPLE_RATE).unwrap();
    assert_eq!(preset.name, "test");
    assert_eq!(preset.bands.len(), 2);
    assert!((preset.bands[0].freq - 488.0).abs() < 1e-3);
    assert!((preset.bands[0].gain_db - 3.8).abs() < 1e-3);
    assert!(preset.preamp_db <= 0.0);
}

#[test]
fn parses_autoeq_filter_types() {
    let text = "\
Filter 1: ON LSC Fc 105 Hz Gain 5.5 dB Q 0.70
Filter 2: ON HSC Fc 10000 Hz Gain -4.0 dB Q 0.70
Filter 3: ON LPQ Fc 20000 Hz Q 0.70
Filter 4: ON HPQ Fc 30 Hz Q 0.70
Filter 5: OFF PK Fc 1000 Hz Gain 12.0 dB Q 1.0
";
    let preset = EqPreset::from_autoeq(text, "types", DEFAULT_SAMPLE_RATE).unwrap();
    assert_eq!(preset.bands.len(), 4);
    assert_eq!(preset.bands[0].kind, FilterKind::LowShelf);
    assert_eq!(preset.bands[1].kind, FilterKind::HighShelf);
    assert_eq!(preset.bands[2].kind, FilterKind::LowPass);
    assert_eq!(preset.bands[2].gain_db, 0.0);
    assert_eq!(preset.bands[3].kind, FilterKind::HighPass);
}

#[test]
fn rejects_unknown_autoeq_filter_type() {
    let text = "Filter 1: ON XX Fc 1000 Hz Gain 0 dB Q 1.0";
    let error = EqPreset::from_autoeq(text, "bad", DEFAULT_SAMPLE_RATE).unwrap_err();
    assert!(error.contains("line 1"), "{error}");
}

#[test]
fn old_band_without_kind_defaults_to_peaking() {
    let json = r#"{"name":"old","preamp_db":0.0,"bands":[{"freq":1000.0,"gain_db":3.0,"q":1.0}]}"#;
    let preset: EqPreset = serde_json::from_str(json).unwrap();
    assert_eq!(preset.bands[0].kind, FilterKind::Peaking);
    assert!(preset.bands[0].enabled);
}

#[test]
fn band_enabled_roundtrips() {
    let mut band = EqBand::peaking(1_000.0, 0.0, 1.0);
    band.enabled = false;
    let json = serde_json::to_string(&band).unwrap();
    let back: EqBand = serde_json::from_str(&json).unwrap();
    assert!(!back.enabled);
}

#[test]
fn flat_preset_tracks_the_current_band_limit() {
    let preset = EqPreset::flat();
    assert_eq!(preset.bands.len(), MAX_BANDS);
    preset.validate().unwrap();
}

#[test]
fn validate_rejects_too_many_bands() {
    let bands = (0..=MAX_BANDS)
        .map(|index| EqBand::peaking(100.0 + index as f32, 0.0, 1.0))
        .collect();
    let preset = EqPreset {
        name: "too many".into(),
        preamp_db: 0.0,
        bands,
        spatial_preset: None,
    };
    assert!(preset.validate().is_err());
}

#[test]
fn validate_rejects_bad_dynamic_params() {
    let mut band = EqBand::peaking(1000.0, -3.0, 1.0);
    band.dynamic = Some(DynamicParams {
        threshold_db: 10.0,
        ..DynamicParams::default()
    });
    let preset = EqPreset {
        name: "dynamic".into(),
        preamp_db: 0.0,
        bands: vec![band],
        spatial_preset: None,
    };
    assert!(preset.validate().is_err());
}

#[test]
fn old_eq_config_gets_saved_and_version_defaults() {
    let json = r#"{"enabled":true,"preset":{"name":"old","preamp_db":0.0,"bands":[{"freq":1000.0,"gain_db":3.0,"q":1.0}]}}"#;
    let config: EqConfig = serde_json::from_str(json).unwrap();
    assert!(config.enabled);
    assert!(config.saved.is_empty());
    assert_eq!(config.version, 1);
    assert_eq!(config.preset.bands[0].kind, FilterKind::Peaking);
    assert!(config.preset.bands[0].dynamic.is_none());
}

#[test]
fn dynamic_params_roundtrip() {
    let mut band = EqBand::peaking(1000.0, 0.0, 1.0);
    band.dynamic = Some(DynamicParams {
        mode: DynamicMode::Boost,
        threshold_db: -30.0,
        ratio: 3.0,
        attack_ms: 8.0,
        release_ms: 120.0,
        range_db: 6.0,
        detect_q: Some(1.0),
    });
    let preset = EqPreset {
        name: "dynamic".into(),
        preamp_db: 0.0,
        bands: vec![band],
        spatial_preset: None,
    };
    preset.validate().unwrap();

    let text = serde_json::to_string(&preset).unwrap();
    let back: EqPreset = serde_json::from_str(&text).unwrap();
    let dynamic = back.bands[0].dynamic.unwrap();
    assert_eq!(dynamic.mode, DynamicMode::Boost);
    assert!((dynamic.threshold_db + 30.0).abs() < 1e-6);
}

#[test]
fn auto_preamp_compensates_boost() {
    let preset = peak_preset(1000.0, 6.0);
    for rate in [44_100.0, 48_000.0, 96_000.0, 192_000.0] {
        let preamp = preset.auto_preamp(rate);
        assert!(preamp < -6.0, "preamp {preamp} at {rate} Hz");
    }
}

/// This is the regression for the old fixed-48k bug: designing at 96 kHz
/// and processing at 96 kHz must still hit the requested 1 kHz gain.
#[test]
fn processor_designs_at_stream_rate() {
    let mut processor = EqProcessor::default();
    processor.set_preset(&peak_preset(1000.0, 6.0), 96_000.0);
    assert!((processor.sample_rate() - 96_000.0).abs() < 1.0);

    let gain = sine_gain(&mut processor, 1000.0, 96_000.0);
    assert!((gain - 6.0).abs() < 0.2, "gain {gain} at 96 kHz");
}

#[test]
fn eq_control_rebuilds_on_rate_change() {
    let control = EqControl::new(peak_preset(1000.0, 6.0));
    let mut processor = EqProcessor::default();
    let mut seen_version = 0;
    let mut seen_rate = 0.0;

    control.apply(&mut processor, &mut seen_version, 48_000.0, &mut seen_rate);
    assert!((processor.sample_rate() - 48_000.0).abs() < 1.0);

    // Same preset version, new stream rate: `apply` must still rebuild.
    control.apply(&mut processor, &mut seen_version, 96_000.0, &mut seen_rate);
    assert!((processor.sample_rate() - 96_000.0).abs() < 1.0);

    let gain = sine_gain(&mut processor, 1000.0, 96_000.0);
    assert!((gain - 6.0).abs() < 0.2, "gain {gain} at 96 kHz");
}

#[test]
fn soft_limiter_leaves_normal_signal_untouched() {
    assert_eq!(soft_limit(0.5), 0.5);
    assert!(soft_limit(2.0).abs() <= 1.0);
}

#[test]
fn dynamic_curve_is_continuous_and_capped() {
    // Above the knee the curve is the plain ratio slope.
    assert!((dynamic_curve_db(10.0, 0.75, 12.0) - 7.5).abs() < 1e-4);
    // Below the knee it is flat.
    assert_eq!(dynamic_curve_db(-10.0, 0.75, 12.0), 0.0);
    // `range_db` is a hard ceiling.
    assert!((dynamic_curve_db(40.0, 0.75, 12.0) - 12.0).abs() < 1e-4);
    // The knee itself is smooth: the value at 0 dB is small and positive.
    let at_threshold = dynamic_curve_db(0.0, 0.75, 12.0);
    assert!(at_threshold > 0.0);
    assert!(at_threshold < dynamic_curve_db(3.0, 0.75, 12.0));
}

#[test]
fn dynamic_cut_reduces_a_tone_above_threshold() {
    let (threshold, ratio, range) = (-20.0, 4.0, 12.0);
    let mut processor = EqProcessor::default();
    processor.set_preset(
        &dynamic_preset(DynamicMode::Cut, threshold, ratio, range, 5.0, 100.0),
        DEFAULT_SAMPLE_RATE,
    );

    let (left_gain, right_gain) =
        steady_tone_gain(&mut processor, 1_000.0, 0.5, 0.5, DEFAULT_SAMPLE_RATE, 0.5);
    let expected = cut_gain_db(0.5, threshold, ratio, range);

    assert!(
        (left_gain - expected).abs() < 1.0,
        "left gain {left_gain} dB, expected {expected} dB"
    );
    assert!((right_gain - left_gain).abs() < 0.2);
}

#[test]
fn dynamic_cut_holds_at_supported_rates() {
    let (threshold, ratio, range) = (-20.0, 4.0, 12.0);
    let expected = cut_gain_db(0.5, threshold, ratio, range);

    // The detector and bell are designed at the stream rate, so the same
    // preset has to reach the same reduction at 44.1/96/192 kHz.
    for rate in [44_100.0, 96_000.0, 192_000.0] {
        let mut processor = EqProcessor::default();
        processor.set_preset(
            &dynamic_preset(DynamicMode::Cut, threshold, ratio, range, 5.0, 100.0),
            rate,
        );
        let (gain, _) = steady_tone_gain(&mut processor, 1_000.0, 0.5, 0.5, rate, 0.4);
        assert!(
            (gain - expected).abs() < 1.0,
            "gain {gain} dB at {rate} Hz, expected {expected} dB"
        );
    }
}

#[test]
fn dynamic_cut_ignores_a_tone_outside_the_band() {
    let mut processor = EqProcessor::default();
    processor.set_preset(
        &dynamic_preset(DynamicMode::Cut, -20.0, 8.0, 12.0, 5.0, 100.0),
        DEFAULT_SAMPLE_RATE,
    );

    // Same amplitude, but an octave and a half below the 1 kHz band: the
    // detector band-pass rejects it and the static/bell response is flat.
    let (gain, _) = steady_tone_gain(&mut processor, 100.0, 0.5, 0.5, DEFAULT_SAMPLE_RATE, 0.5);
    assert!(gain.abs() < 0.3, "gain {gain} dB at 100 Hz");
}

#[test]
fn dynamic_bands_are_stereo_linked() {
    let (threshold, ratio, range) = (-20.0, 4.0, 12.0);
    let mut processor = EqProcessor::default();
    processor.set_preset(
        &dynamic_preset(DynamicMode::Cut, threshold, ratio, range, 5.0, 100.0),
        DEFAULT_SAMPLE_RATE,
    );

    // The loud left channel sets the gain; the quiet right channel has to
    // receive the same reduction instead of keeping its level.
    let (left_gain, right_gain) =
        steady_tone_gain(&mut processor, 1_000.0, 0.5, 0.05, DEFAULT_SAMPLE_RATE, 0.5);
    let expected = cut_gain_db(0.5, threshold, ratio, range);
    assert!((left_gain - expected).abs() < 1.0, "left {left_gain}");
    assert!(
        (right_gain - left_gain).abs() < 0.3,
        "left {left_gain} dB, right {right_gain} dB"
    );
}

#[test]
fn dynamic_boost_lifts_a_tone_below_threshold() {
    let (threshold, ratio, range) = (-20.0, 2.0, 6.0);
    let mut processor = EqProcessor::default();
    processor.set_preset(
        &dynamic_preset(DynamicMode::Boost, threshold, ratio, range, 5.0, 100.0),
        DEFAULT_SAMPLE_RATE,
    );

    let (gain, _) = steady_tone_gain(
        &mut processor,
        1_000.0,
        0.05,
        0.05,
        DEFAULT_SAMPLE_RATE,
        1.0,
    );
    let under = threshold - tone_level_db(0.05);
    let expected = dynamic_curve_db(under, 0.5, range);
    assert!(
        (gain - expected).abs() < 1.0,
        "boost {gain} dB, expected {expected} dB"
    );
}

#[test]
fn auto_preamp_reserves_dynamic_boost_headroom() {
    let static_preamp = peak_preset(1_000.0, 0.0).auto_preamp(DEFAULT_SAMPLE_RATE);
    assert_eq!(static_preamp, 0.0);

    let mut band = EqBand::peaking(1_000.0, 0.0, 1.0);
    band.dynamic = Some(DynamicParams {
        mode: DynamicMode::Boost,
        range_db: 9.0,
        ..DynamicParams::default()
    });
    let preset = EqPreset {
        name: "boost".into(),
        preamp_db: 0.0,
        bands: vec![band],
        spatial_preset: None,
    };
    let preamp = preset.auto_preamp(DEFAULT_SAMPLE_RATE);
    assert!(preamp < -9.0, "preamp {preamp} dB");
}

#[test]
fn dynamic_attack_and_release_follow_the_time_constants() {
    let rate = DEFAULT_SAMPLE_RATE;
    let preset = dynamic_preset(DynamicMode::Cut, -20.0, 4.0, 12.0, 20.0, 100.0);
    let mut dynamic = DynamicBand::default();
    dynamic.configure(&preset.bands[0], rate);

    let final_gain = dynamic.target_gain_db(tone_level_db(0.5));
    assert!(final_gain < -6.0, "final gain {final_gain}");

    let step = 2.0 * PI * 1_000.0 / rate;
    let mut phase = 0.0f32;
    for _ in 0..(rate * 0.020) as usize {
        let input = phase.sin() * 0.5;
        phase += step;
        if phase > 2.0 * PI {
            phase -= 2.0 * PI;
        }
        dynamic.process(input, input, input, input);
    }

    // One attack time constant is ~63% of the way. The detector envelope
    // adds about 1 ms, so allow a wide band around that.
    let attack_fraction = dynamic.gain_db / final_gain;
    assert!(
        (0.45..=0.80).contains(&attack_fraction),
        "attack reached {attack_fraction:.2} after 20 ms"
    );

    // One release time constant leaves ~37% of the reduction.
    for _ in 0..(rate * 0.100) as usize {
        dynamic.process(0.0, 0.0, 0.0, 0.0);
    }
    let release_fraction = dynamic.gain_db / final_gain;
    assert!(
        (0.20..=0.55).contains(&release_fraction),
        "release left {release_fraction:.2} after 100 ms"
    );
}

#[test]
fn dynamic_bands_stay_finite_on_extreme_input() {
    let mut preset = EqPreset {
        name: "stress".into(),
        preamp_db: 0.0,
        bands: Vec::new(),
        spatial_preset: None,
    };
    for index in 0..MAX_BANDS {
        let position = index as f32 / (MAX_BANDS - 1) as f32;
        let freq = 20.0 * (20_000.0f32 / 20.0).powf(position);
        let mut band = EqBand::peaking(freq, if index % 2 == 0 { 6.0 } else { -6.0 }, 2.0);
        band.dynamic = Some(DynamicParams {
            mode: if index % 3 == 0 {
                DynamicMode::Boost
            } else {
                DynamicMode::Cut
            },
            threshold_db: -30.0,
            ratio: 8.0,
            attack_ms: 0.5,
            release_ms: 5.0,
            range_db: 18.0,
            detect_q: Some(0.7),
        });
        preset.bands.push(band);
    }

    let mut processor = EqProcessor::default();
    processor.set_preset(&preset, 192_000.0);
    let mut state = 0x1234_5678u32;

    for index in 0..(192_000 * 2) {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let noise = (state as f32 / u32::MAX as f32) * 2.0 - 1.0;
        let input = if index % 97 == 0 { 4.0 * noise } else { noise };
        let (left, right) = processor.process(input, -input);
        assert!(
            left.is_finite() && right.is_finite(),
            "non-finite output at sample {index}"
        );
    }
}

/// Timing benchmark, not a correctness gate: run it explicitly with
/// `cargo test --release -p v1vid-core dynamic_processor_realtime_budget
/// -- --ignored --nocapture`. The plan's targets are 16 static bands at
/// 192 kHz under 2% of one core and 10 dynamic bands under 8%.
#[test]
#[ignore = "timing benchmark"]
fn dynamic_processor_realtime_budget() {
    let rate = 192_000.0;
    let seconds = 5.0;
    let total = (rate * seconds) as usize;

    let mut static_preset = EqPreset {
        name: "static".into(),
        preamp_db: -6.0,
        bands: Vec::new(),
        spatial_preset: None,
    };
    let mut with_dynamic = static_preset.clone();
    with_dynamic.name = "dynamic".into();
    for index in 0..MAX_BANDS {
        let position = index as f32 / (MAX_BANDS - 1) as f32;
        let freq = 20.0 * (20_000.0f32 / 20.0).powf(position);
        let band = EqBand::peaking(freq, 0.0, 1.0);
        static_preset.bands.push(band);
        let mut band = EqBand::peaking(freq, 0.0, 1.0);
        if index < 10 {
            band.dynamic = Some(DynamicParams {
                threshold_db: -24.0,
                ..DynamicParams::default()
            });
        }
        with_dynamic.bands.push(band);
    }

    for preset in [&static_preset, &with_dynamic] {
        let mut processor = EqProcessor::default();
        processor.set_preset(preset, rate);

        let started = std::time::Instant::now();
        for index in 0..total {
            let input = ((index as f32) * 0.01).sin() * 0.5;
            let (left, right) = processor.process(input, input * 0.9);
            assert!(left.is_finite() && right.is_finite());
        }
        let elapsed = started.elapsed().as_secs_f64();
        let realtime = f64::from(seconds) / elapsed;
        let core_percent = 100.0 / realtime;

        println!(
            "{:?} @192 kHz: {elapsed:.3}s for {seconds:.1}s audio, \
                 {realtime:.1}x realtime, {core_percent:.2}% of one core",
            preset.name
        );
    }
}

#[test]
fn spatial_binding_defaults_none_and_round_trips() {
    let preset: EqPreset = serde_json::from_str(r#"{"name":"x","bands":[]}"#).unwrap();
    assert_eq!(preset.spatial_preset, None);

    let bound = EqPreset {
        spatial_preset: Some("Room".into()),
        ..EqPreset::flat()
    };
    let text = serde_json::to_string(&bound).unwrap();
    let parsed: EqPreset = serde_json::from_str(&text).unwrap();
    assert_eq!(parsed.spatial_preset.as_deref(), Some("Room"));
}
