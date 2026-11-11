use std::f32::consts::PI;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

pub const MAX_BANDS: usize = 10;
pub const SAMPLE_RATE: f32 = 48_000.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EqBand {
    #[serde(default = "default_freq")]
    pub freq: f32,
    #[serde(default)]
    pub gain_db: f32,
    #[serde(default = "default_q")]
    pub q: f32,
}

fn default_freq() -> f32 {
    1000.0
}

fn default_q() -> f32 {
    1.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EqPreset {
    #[serde(default = "default_name")]
    pub name: String,
    #[serde(default)]
    pub preamp_db: f32,
    #[serde(default)]
    pub bands: Vec<EqBand>,
}

fn default_name() -> String {
    "Flat".into()
}

impl Default for EqPreset {
    fn default() -> Self {
        Self::flat()
    }
}

impl EqPreset {
    pub fn flat() -> Self {
        let bands = (0..MAX_BANDS)
            .map(|index| EqBand {
                freq: 31.25 * 2f32.powi(index as i32),
                gain_db: 0.0,
                q: std::f32::consts::SQRT_2,
            })
            .collect();

        Self {
            name: "Flat".into(),
            preamp_db: 0.0,
            bands,
        }
    }

    pub fn leteciel_mira() -> Self {
        Self {
            name: "Leteciel MIRA (JM-1)".into(),
            preamp_db: -3.5,
            bands: vec![
                EqBand {
                    freq: 488.0,
                    gain_db: 3.8,
                    q: 0.60,
                },
                EqBand {
                    freq: 2156.0,
                    gain_db: -3.9,
                    q: 1.36,
                },
                EqBand {
                    freq: 4608.0,
                    gain_db: -6.0,
                    q: 2.00,
                },
                EqBand {
                    freq: 20.0,
                    gain_db: -1.9,
                    q: 1.26,
                },
                EqBand {
                    freq: 35.0,
                    gain_db: -2.3,
                    q: 0.86,
                },
                EqBand {
                    freq: 8957.0,
                    gain_db: -2.5,
                    q: 2.00,
                },
                EqBand {
                    freq: 3429.0,
                    gain_db: 4.0,
                    q: 2.00,
                },
                EqBand {
                    freq: 1038.0,
                    gain_db: -1.2,
                    q: 1.58,
                },
                EqBand {
                    freq: 161.0,
                    gain_db: 0.5,
                    q: 1.42,
                },
                EqBand {
                    freq: 64.0,
                    gain_db: -0.9,
                    q: 1.51,
                },
            ],
        }
    }

    pub fn from_autoeq(text: &str, name: impl Into<String>) -> Result<Self, String> {
        let mut preset = Self {
            name: name.into(),
            preamp_db: 0.0,
            bands: Vec::new(),
        };
        let mut preamp_seen = false;

        for line in text.lines() {
            let line = line.trim();
            if let Some(rest) = line.strip_prefix("Preamp:") {
                preset.preamp_db = parse_first_number(rest)
                    .ok_or_else(|| format!("invalid preamp line: {line}"))?;
                preamp_seen = true;
                continue;
            }

            if !line.starts_with("Filter") {
                continue;
            }
            if line.split_whitespace().any(|token| token == "OFF") {
                continue;
            }

            let tokens: Vec<&str> = line.split_whitespace().collect();
            if !tokens
                .iter()
                .any(|token| *token == "PK" || *token == "PEAKING")
            {
                return Err(format!("unsupported filter type: {line}"));
            }

            let freq = token_after(&tokens, "Fc")
                .and_then(parse_number)
                .ok_or_else(|| format!("missing Fc: {line}"))?;
            let gain_db = token_after(&tokens, "Gain")
                .and_then(parse_number)
                .ok_or_else(|| format!("missing Gain: {line}"))?;
            let q = token_after(&tokens, "Q")
                .and_then(parse_number)
                .ok_or_else(|| format!("missing Q: {line}"))?;

            if !freq.is_finite() || !(10.0..=24_000.0).contains(&freq) {
                return Err(format!("freq out of range: {line}"));
            }
            if !gain_db.is_finite() || !(-24.0..=24.0).contains(&gain_db) {
                return Err(format!("gain out of range: {line}"));
            }
            if !q.is_finite() || !(0.1..=10.0).contains(&q) {
                return Err(format!("Q out of range: {line}"));
            }

            if preset.bands.len() == MAX_BANDS {
                return Err(format!("too many filters (max {MAX_BANDS})"));
            }

            preset.bands.push(EqBand { freq, gain_db, q });
        }

        if preset.bands.is_empty() {
            return Err("no parametric filters found".into());
        }

        let auto_preamp = preset.auto_preamp();
        if !preamp_seen || auto_preamp < preset.preamp_db {
            preset.preamp_db = auto_preamp;
        }

        Ok(preset)
    }

    pub fn auto_preamp(&self) -> f32 {
        let mut max_gain = 0.0f32;
        for step in 0..=300 {
            let freq = 20.0 * (20_000.0f32 / 20.0).powf(step as f32 / 300.0);
            let mut gain = 0.0f32;
            for band in &self.bands {
                gain += Biquad::peaking(SAMPLE_RATE, band.freq, band.gain_db, band.q)
                    .magnitude_db(freq);
            }
            max_gain = max_gain.max(gain);
        }

        if max_gain > 0.0 {
            -(max_gain + 0.2)
        } else {
            0.0
        }
    }
}

fn token_after<'a>(tokens: &'a [&str], key: &str) -> Option<&'a str> {
    let index = tokens.iter().position(|token| *token == key)?;
    tokens.get(index + 1).copied()
}

fn parse_first_number(text: &str) -> Option<f32> {
    text.split_whitespace().find_map(parse_number)
}

fn parse_number(text: &str) -> Option<f32> {
    text.trim_end_matches("dB").parse().ok()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EqConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub preset: EqPreset,
}

impl Default for EqConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            preset: EqPreset::leteciel_mira(),
        }
    }
}

pub struct EqControl {
    enabled: AtomicBool,
    version: AtomicU64,
    preset: Mutex<EqPreset>,
}

impl EqControl {
    pub fn new(preset: EqPreset) -> Self {
        Self {
            enabled: AtomicBool::new(false),
            version: AtomicU64::new(0),
            preset: Mutex::new(preset),
        }
    }

    pub fn set(&self, enabled: bool, preset: Option<EqPreset>) {
        if let Some(preset) = preset
            && let Ok(mut slot) = self.preset.lock()
        {
            *slot = preset;
        }
        self.enabled.store(enabled, Ordering::Release);
        self.version.fetch_add(1, Ordering::Release);
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn preset_name(&self) -> String {
        self.preset
            .lock()
            .map(|preset| preset.name.clone())
            .unwrap_or_else(|_| "Flat".into())
    }

    pub fn apply(&self, processor: &mut EqProcessor, seen_version: &mut u64) {
        let version = self.version.load(Ordering::Acquire);
        if version == *seen_version {
            return;
        }

        if let Ok(preset) = self.preset.try_lock() {
            processor.set_preset(&preset);
            *seen_version = version;
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn peaking(sample_rate: f32, freq: f32, gain_db: f32, q: f32) -> Self {
        let freq = freq.clamp(10.0, sample_rate * 0.49);
        let q = q.clamp(0.1, 10.0);
        let a = 10f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq / sample_rate;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);

        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * cos_w0;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha / a;

        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn process(&mut self, sample: f32) -> f32 {
        let output = self.b0 * sample + self.z1;
        self.z1 = self.b1 * sample - self.a1 * output + self.z2;
        self.z2 = self.b2 * sample - self.a2 * output;
        output
    }

    fn magnitude_db(&self, freq: f32) -> f32 {
        let w = 2.0 * PI * freq / SAMPLE_RATE;
        let (sin1, cos1) = (w.sin(), w.cos());
        let (sin2, cos2) = (2.0 * w).sin_cos();
        let numerator =
            (self.b0 + self.b1 * cos1 + self.b2 * cos2).hypot(self.b1 * sin1 + self.b2 * sin2);
        let denominator =
            (1.0 + self.a1 * cos1 + self.a2 * cos2).hypot(self.a1 * sin1 + self.a2 * sin2);
        20.0 * (numerator / denominator.max(1e-12)).log10()
    }

    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

pub struct EqProcessor {
    left: [Biquad; MAX_BANDS],
    right: [Biquad; MAX_BANDS],
    count: usize,
    preamp: f32,
}

impl Default for EqProcessor {
    fn default() -> Self {
        Self {
            left: [Biquad::identity(); MAX_BANDS],
            right: [Biquad::identity(); MAX_BANDS],
            count: 0,
            preamp: 1.0,
        }
    }
}

impl EqProcessor {
    pub fn set_preset(&mut self, preset: &EqPreset) {
        self.preamp = 10f32.powf(preset.preamp_db / 20.0);
        self.count = preset.bands.len().min(MAX_BANDS);

        for index in 0..MAX_BANDS {
            if let Some(band) = preset.bands.get(index) {
                self.left[index] = Biquad::peaking(SAMPLE_RATE, band.freq, band.gain_db, band.q);
                self.right[index] = Biquad::peaking(SAMPLE_RATE, band.freq, band.gain_db, band.q);
            } else {
                self.left[index] = Biquad::identity();
                self.right[index] = Biquad::identity();
            }
        }
    }

    pub fn process(&mut self, left: f32, right: f32) -> (f32, f32) {
        let mut left = left * self.preamp;
        let mut right = right * self.preamp;

        for index in 0..self.count {
            left = self.left[index].process(left);
            right = self.right[index].process(right);
        }

        (left, right)
    }

    pub fn reset(&mut self) {
        for filter in &mut self.left {
            filter.reset();
        }
        for filter in &mut self.right {
            filter.reset();
        }
    }
}

pub fn soft_limit(sample: f32) -> f32 {
    const THRESHOLD: f32 = 0.891_250_9;

    let magnitude = sample.abs();
    if magnitude <= THRESHOLD {
        return sample;
    }

    let over = (magnitude - THRESHOLD) / (1.0 - THRESHOLD);
    let limited = THRESHOLD + (1.0 - THRESHOLD) * over.tanh();
    sample.signum() * limited.min(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_preset_is_unity() {
        let mut processor = EqProcessor::default();
        processor.set_preset(&EqPreset::flat());
        let (left, right) = processor.process(0.25, -0.5);
        assert!((left - 0.25).abs() < 1e-6);
        assert!((right + 0.5).abs() < 1e-6);
    }

    #[test]
    fn peaking_filter_hits_requested_gain() {
        let filter = Biquad::peaking(SAMPLE_RATE, 1000.0, 6.0, 1.0);
        assert!((filter.magnitude_db(1000.0) - 6.0).abs() < 0.05);
    }

    #[test]
    fn parses_autoeq_profile() {
        let text = "\
Preamp: -3.5 dB
Filter 1: ON PK Fc 488 Hz Gain 3.8 dB Q 0.60
Filter 2: ON PK Fc 2156 Hz Gain -3.9 dB Q 1.36
";
        let preset = EqPreset::from_autoeq(text, "test").unwrap();
        assert_eq!(preset.name, "test");
        assert_eq!(preset.bands.len(), 2);
        assert!((preset.bands[0].freq - 488.0).abs() < 1e-3);
        assert!((preset.bands[0].gain_db - 3.8).abs() < 1e-3);
        assert!(preset.preamp_db <= 0.0);
    }

    #[test]
    fn auto_preamp_compensates_boost() {
        let preset = EqPreset {
            name: "boost".into(),
            preamp_db: 0.0,
            bands: vec![EqBand {
                freq: 1000.0,
                gain_db: 6.0,
                q: 1.0,
            }],
        };
        assert!(preset.auto_preamp() < -6.0);
    }

    #[test]
    fn soft_limiter_leaves_normal_signal_untouched() {
        assert_eq!(soft_limit(0.5), 0.5);
        assert!(soft_limit(2.0).abs() <= 1.0);
    }
}
