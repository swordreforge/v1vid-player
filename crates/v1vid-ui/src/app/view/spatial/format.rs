//! Formatting and conversion helpers for the spatial page.

use v1vid_core::eq::{EqBand, EqPreset, EqResponse};
use v1vid_core::spatial::{ConvolutionChannelMode, SpatialEqBand};

pub(crate) fn format_gain(gain_db: f32) -> String {
    format!("{gain_db:+.1} dB")
}

pub(crate) fn format_percent(value: f32) -> String {
    format!("{:.0}%", value * 100.0)
}

pub(crate) fn format_balance(balance: f32) -> String {
    format!("{:+.0}", balance * 100.0)
}

pub(crate) fn format_delay(ms: f32) -> String {
    format!("{ms:.2} ms")
}

pub(crate) fn convolution_mode_label(mode: ConvolutionChannelMode) -> &'static str {
    match mode {
        ConvolutionChannelMode::Stereo => "立体声（2 路）",
        ConvolutionChannelMode::TrueStereo => "真立体声（4 路）",
    }
}

pub(crate) fn eq_band(band: &SpatialEqBand) -> EqBand {
    EqBand {
        kind: band.kind,
        freq: band.freq,
        gain_db: band.gain_db,
        q: band.q,
        enabled: band.enabled,
        dynamic: None,
    }
}

pub(crate) fn response_for_bands(bands: &[SpatialEqBand], sample_rate: f32) -> EqResponse {
    let preset = EqPreset {
        name: "spatial".into(),
        preamp_db: 0.0,
        bands: bands.iter().map(eq_band).collect(),
        spatial_preset: None,
    };
    EqResponse::new(&preset, sample_rate)
}

pub(crate) fn band_response(band: &SpatialEqBand, sample_rate: f32) -> EqResponse {
    let mut band = eq_band(band);
    band.enabled = true;
    EqResponse::band(&band, sample_rate)
}
