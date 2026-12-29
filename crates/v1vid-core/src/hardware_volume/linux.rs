//! Linux hardware volume: the selected PipeWire sink when it exposes
//! `HW_VOLUME_CTRL`, or an ALSA card mixer for native DSD (which switches the
//! card to a dedicated `pro-audio` sink).

use std::process::Command;

use alsa::mixer::{Mixer, SelemChannelId, SelemId};

use crate::error::{Error, Result};
use crate::sink::DefaultOutput;

#[derive(Clone, Debug)]
enum Backend {
    Alsa { card: u32, control: String },
    PipeWire { sink: String },
}

#[derive(Clone, Debug)]
pub struct HardwareVolume {
    backend: Backend,
    key: String,
}

impl HardwareVolume {
    /// ALSA card mixer used by native DSD, where the card is switched to its
    /// dedicated passthrough profile. `key` is the stable device name so the
    /// saved level follows the same device between PCM and native DSD.
    pub fn open_alsa(card: u32, key: String) -> Option<Self> {
        crate::alsa_log::install();
        let mixer = Mixer::new(&format!("hw:{card}"), false).ok()?;

        for control in ["PCM", "Master", "Speaker", "Headphone"] {
            let Some(selem) = mixer.find_selem(&SelemId::new(control, 0)) else {
                continue;
            };

            if selem.has_playback_volume() {
                return Some(Self {
                    backend: Backend::Alsa {
                        card,
                        control: control.to_string(),
                    },
                    key,
                });
            }
        }

        None
    }

    /// PCM-mode hardware volume for the selected output. Only a sink whose
    /// PipeWire flags advertise `HW_VOLUME_CTRL` qualifies; falling back to an
    /// arbitrary ALSA control on the same card can hit another route (for
    /// example an HDMI sink sharing a card with the analog codec) and lets
    /// software-volume-only sinks pretend to have hardware control.
    pub fn for_output(output: &DefaultOutput) -> Option<Self> {
        let flags = sink_flags(&output.name)?;
        if !flags
            .split_whitespace()
            .any(|flag| flag == "HW_VOLUME_CTRL")
        {
            return None;
        }
        let sink = output.name.clone();
        let key = output
            .device_key
            .clone()
            .filter(|key| !key.is_empty())
            .unwrap_or_else(|| sink.clone());
        Some(Self {
            backend: Backend::PipeWire { sink },
            key,
        })
    }

    pub fn open_default() -> Option<Self> {
        let output = crate::sink::default_output()?;
        Self::for_output(&output)
    }

    /// Stable identity of the output this mixer belongs to.
    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn read(&self) -> Option<f32> {
        match &self.backend {
            Backend::Alsa { card, control } => read_alsa(*card, control),
            Backend::PipeWire { sink } => read_sink(sink),
        }
    }

    pub fn set(&self, volume: f32) -> Result<()> {
        let volume = volume.clamp(0.0, 1.0);
        match &self.backend {
            Backend::Alsa { card, control } => set_alsa(*card, control, volume),
            Backend::PipeWire { sink } => set_sink(sink, volume),
        }
    }
}

fn read_alsa(card: u32, control: &str) -> Option<f32> {
    crate::alsa_log::install();
    let mixer = Mixer::new(&format!("hw:{card}"), false).ok()?;
    let selem = mixer.find_selem(&SelemId::new(control, 0))?;
    let (min, max) = selem.get_playback_volume_range();

    if max <= min {
        return None;
    }

    if selem.has_playback_switch()
        && selem.get_playback_switch(SelemChannelId::FrontLeft).ok() == Some(0)
    {
        return Some(0.0);
    }

    let value = selem.get_playback_volume(SelemChannelId::FrontLeft).ok()?;
    Some(((value - min) as f32 / (max - min) as f32).clamp(0.0, 1.0))
}

fn set_alsa(card: u32, control: &str, volume: f32) -> Result<()> {
    crate::alsa_log::install();
    let mixer = Mixer::new(&format!("hw:{card}"), false)
        .map_err(|error| Error::Audio(format!("hardware mixer: {error}")))?;
    let selem = mixer
        .find_selem(&SelemId::new(control, 0))
        .ok_or_else(|| Error::Audio(format!("hardware mixer: no {control} control")))?;
    let (min, max) = selem.get_playback_volume_range();

    if max <= min {
        return Err(Error::Audio("hardware mixer: invalid volume range".into()));
    }

    let value = min + ((max - min) as f32 * volume).round() as i64;
    selem
        .set_playback_volume_all(value)
        .map_err(|error| Error::Audio(format!("hardware mixer volume: {error}")))?;

    if selem.has_playback_switch() {
        let _ = selem.set_playback_switch_all(if volume > 0.0001 { 1 } else { 0 });
    }

    Ok(())
}

fn read_sink(sink: &str) -> Option<f32> {
    let output = Command::new("pactl")
        .args(["list", "sinks"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    parse_sink_volume(&text, sink)
}

fn set_sink(sink: &str, volume: f32) -> Result<()> {
    // `pactl` treats a bare decimal as a *linear amplitude* factor
    // (0.38 -> 72% / -8.4 dB), while `list sinks` reports the raw PulseAudio
    // volume 0..65536 (0.38 -> 38% / -25.2 dB). Pass the raw integer so the
    // value read back and the value written use the same scale.
    let raw = volume_to_raw(volume).to_string();
    run_pactl(Command::new("pactl").args(["set-sink-volume", sink, raw.as_str()]))?;
    run_pactl(Command::new("pactl").args([
        "set-sink-mute",
        sink,
        if volume > 0.0001 { "0" } else { "1" },
    ]))?;
    Ok(())
}

fn volume_to_raw(volume: f32) -> u32 {
    (volume.clamp(0.0, 1.0) * 65_536.0).round() as u32
}

fn run_pactl(command: &mut Command) -> Result<()> {
    let output = command
        .output()
        .map_err(|error| Error::Audio(format!("pactl: {error}")))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(Error::Audio(format!("pactl failed: {}", stderr.trim())))
}

fn sink_flags(sink: &str) -> Option<String> {
    let output = Command::new("pactl")
        .args(["list", "sinks"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    parse_sink_flags(&text, sink)
}

fn parse_sink_flags(text: &str, sink: &str) -> Option<String> {
    let mut matched = false;
    for line in text.lines() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix("Name:") {
            if matched {
                break;
            }
            matched = name.trim() == sink;
        } else if matched && let Some(flags) = line.strip_prefix("Flags:") {
            return Some(flags.trim().to_string());
        }
    }
    None
}

fn parse_sink_volume(text: &str, sink: &str) -> Option<f32> {
    let mut matched = false;
    let mut mute = false;
    let mut raw = None;

    for line in text.lines() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix("Name:") {
            if matched {
                break;
            }
            matched = name.trim() == sink;
            continue;
        }
        if !matched {
            continue;
        }
        if let Some(value) = line.strip_prefix("Mute:") {
            mute = value.trim().eq_ignore_ascii_case("yes");
        } else if let Some(value) = parse_volume_line(line) {
            raw = Some(value);
        }
    }

    if !matched {
        return None;
    }
    if mute {
        return Some(0.0);
    }
    let raw = raw?;
    Some((raw as f32 / 65_536.0).clamp(0.0, 1.0))
}

fn parse_volume_line(line: &str) -> Option<u64> {
    let rest = line.strip_prefix("Volume:")?;
    // `Volume: front-left: 24904 /  38% / -25.21 dB, ...`
    let after_channel = rest.split_once(':')?.1.trim();
    let raw = after_channel
        .split(|c: char| c.is_whitespace() || c == '/')
        .next()?;
    raw.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SINKS: &str = "\
Sink #70
\tState: SUSPENDED
\tName: alsa_output.pci.HDMI1__sink
\tDescription: HDMI 1
\tFlags: HARDWARE DECIBEL_VOLUME LATENCY
\tMute: no
\tVolume: front-left: 65536 / 100% / 0.00 dB,   front-right: 65536 / 100% / 0.00 dB

Sink #115
\tState: RUNNING
\tName: bluez_output.B0_F1_A3_A7_F9_BD.1
\tDescription: FIIL CC Pro2
\tFlags: HARDWARE HW_VOLUME_CTRL DECIBEL_VOLUME LATENCY
\tMute: no
\tVolume: front-left: 24904 /  38% / -25.21 dB,   front-right: 24904 /  38% / -25.21 dB
";

    #[test]
    fn hardware_volume_needs_the_pipewire_flag() {
        assert_eq!(
            parse_sink_flags(SINKS, "bluez_output.B0_F1_A3_A7_F9_BD.1").as_deref(),
            Some("HARDWARE HW_VOLUME_CTRL DECIBEL_VOLUME LATENCY")
        );
        let hdmi = parse_sink_flags(SINKS, "alsa_output.pci.HDMI1__sink").unwrap();
        assert!(!hdmi.split_whitespace().any(|flag| flag == "HW_VOLUME_CTRL"));
        assert!(parse_sink_flags(SINKS, "missing").is_none());
    }

    #[test]
    fn sink_volume_maps_raw_channels_and_mute() {
        let volume = parse_sink_volume(SINKS, "bluez_output.B0_F1_A3_A7_F9_BD.1").unwrap();
        assert!((volume - 0.38).abs() < 0.001);
        assert_eq!(parse_sink_volume(SINKS, "missing"), None);

        let muted = SINKS.replace("Mute: no", "Mute: yes");
        assert_eq!(
            parse_sink_volume(&muted, "bluez_output.B0_F1_A3_A7_F9_BD.1"),
            Some(0.0)
        );
    }

    #[test]
    fn written_volume_uses_the_raw_pactl_scale() {
        assert_eq!(volume_to_raw(0.0), 0);
        assert_eq!(volume_to_raw(0.38), 24_904);
        assert_eq!(volume_to_raw(1.0), 65_536);
    }
}
