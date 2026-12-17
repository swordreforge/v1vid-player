//! Output sink discovery and system-default selection.
//!
//! Phase A keeps routing at the system level: selecting a sink calls
//! `pactl set-default-sink`, then the player reconnects its PCM stream so it
//! follows the new default. Per-application pinning comes later.

use std::process::Command;

use serde::{Deserialize, Serialize};
#[cfg(not(windows))]
use serde_json::Value;

use crate::error::{Error, Result};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SinkInfo {
    pub node_name: String,
    pub description: String,
    pub is_default: bool,
    pub is_virtual: bool,
    pub supports_dsd: bool,
    /// ALSA card name (`api.alsa.card.name`). Stable across re-plugs even when
    /// the card index inside `node_name` changes.
    #[serde(default)]
    pub card_name: Option<String>,
    /// Set by the `output.sinks` handler so the device page can mark the
    /// configured preferred sink.
    #[serde(default)]
    pub is_preferred: bool,
}

/// The sink the player keeps as the system default whenever it is available.
///
/// `node_name` is the fast path; USB DACs get a new ALSA card index after a
/// re-plug, so matching falls back to the card name and then the description.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputPreference {
    pub node_name: String,
    #[serde(default)]
    pub card_name: Option<String>,
    #[serde(default)]
    pub description: String,
}

impl OutputPreference {
    pub fn from_sink(sink: &SinkInfo) -> Self {
        Self {
            node_name: sink.node_name.clone(),
            card_name: sink.card_name.clone(),
            description: sink.description.clone(),
        }
    }

    pub fn matches(
        &self,
        node_name: &str,
        card_name: Option<&str>,
        description: Option<&str>,
    ) -> bool {
        if self.node_name == node_name {
            return true;
        }

        let expected_card = self.card_name.as_deref().filter(|name| !name.is_empty());
        let actual_card = card_name.filter(|name| !name.is_empty());
        if let (Some(expected), Some(actual)) = (expected_card, actual_card)
            && expected == actual
        {
            return true;
        }

        !self.description.is_empty() && description == Some(self.description.as_str())
    }

    pub fn matches_sink(&self, sink: &SinkInfo) -> bool {
        self.matches(
            &sink.node_name,
            sink.card_name.as_deref(),
            Some(&sink.description),
        )
    }
}

/// Marks the configured preferred sink in a freshly enumerated list.
pub fn mark_preferred(sinks: &mut [SinkInfo], preference: Option<&OutputPreference>) {
    for sink in sinks {
        sink.is_preferred = preference.is_some_and(|preference| preference.matches_sink(sink));
    }
}

/// Active render endpoints as the UI's `SinkInfo`.
#[cfg(windows)]
pub fn list_sinks() -> Result<Vec<SinkInfo>> {
    let devices = crate::platform::windows::audio::list_render_devices()?;

    Ok(devices
        .into_iter()
        .map(|device| SinkInfo {
            node_name: device.id,
            description: device.description,
            is_default: device.is_default,
            is_virtual: false,
            // WASAPI has no raw DSD path; DoP support is a user opt-in and not
            // something advertised by the endpoint.
            supports_dsd: false,
            card_name: device.interface,
            is_preferred: false,
        })
        .collect())
}

/// Makes a render endpoint the system default through `IPolicyConfig`.
#[cfg(windows)]
pub fn select_sink(node_name: &str) -> Result<SinkInfo> {
    let node_name = node_name.trim();
    if node_name.is_empty() {
        return Err(Error::Other("missing output sink name".into()));
    }

    let sink = list_sinks()?
        .into_iter()
        .find(|sink| sink.node_name == node_name)
        .ok_or_else(|| Error::Other(format!("output device not found: {node_name}")))?;

    crate::platform::windows::policy::set_default_endpoint(&sink.node_name)?;
    Ok(sink)
}

#[cfg(not(windows))]
pub fn list_sinks() -> Result<Vec<SinkInfo>> {
    let default = default_sink_name().unwrap_or_default();
    let output = Command::new("pw-dump")
        .output()
        .map_err(|error| Error::Other(format!("pw-dump: {error}")))?;

    if !output.status.success() {
        return Err(Error::Other(format!(
            "pw-dump failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }

    let value: Value = serde_json::from_slice(&output.stdout)?;
    let objects = value
        .as_array()
        .ok_or_else(|| Error::Other("pw-dump: expected an array".into()))?;

    let mut sinks = Vec::new();

    for object in objects {
        let Some(info) = object.get("info") else {
            continue;
        };
        let Some(props) = info.get("props") else {
            continue;
        };
        if prop_str(props, "media.class") != Some("Audio/Sink") {
            continue;
        }

        let Some(node_name) = prop_str(props, "node.name").map(str::to_string) else {
            continue;
        };
        let description = prop_str(props, "node.description")
            .or_else(|| prop_str(props, "node.nick"))
            .unwrap_or(&node_name)
            .to_string();
        let is_virtual = virtual_sink(&node_name, props);
        let supports_dsd = supports_dsd(info);
        let card_name = prop_str(props, "api.alsa.card.name").map(str::to_string);

        sinks.push(SinkInfo {
            is_default: node_name == default,
            node_name,
            description,
            is_virtual,
            supports_dsd,
            card_name,
            is_preferred: false,
        });
    }

    // Keep the default sink first, then real devices, then virtual ones.
    // The lowercase descriptions are cached per element once instead of being
    // allocated on every comparator call.
    sinks.sort_by_cached_key(|sink| {
        (
            !sink.is_default,
            sink.is_virtual,
            sink.description.to_lowercase(),
        )
    });

    Ok(sinks)
}

pub fn default_sink_name() -> Option<String> {
    let output = Command::new("pactl")
        .args(["get-default-sink"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }

    let name = String::from_utf8(output.stdout).ok()?;
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_string())
}

#[cfg(not(windows))]
pub fn select_sink(node_name: &str) -> Result<SinkInfo> {
    let node_name = node_name.trim();
    if node_name.is_empty() {
        return Err(Error::Other("missing output sink name".into()));
    }

    let sinks = list_sinks()?;
    let sink = sinks
        .iter()
        .find(|sink| sink.node_name == node_name)
        .ok_or_else(|| Error::Other(format!("output sink not found: {node_name}")))?;

    if sink.is_virtual {
        return Err(Error::Other(
            "refusing to select a virtual output sink".into(),
        ));
    }

    let output = Command::new("pactl")
        .args(["set-default-sink", node_name])
        .output()
        .map_err(|error| Error::Other(format!("pactl: {error}")))?;

    if !output.status.success() {
        return Err(Error::Other(format!(
            "pactl set-default-sink failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }

    Ok(sink.clone())
}

#[cfg(not(windows))]
fn prop_str<'a>(props: &'a Value, key: &str) -> Option<&'a str> {
    props.get(key).and_then(Value::as_str)
}

#[cfg(not(windows))]
fn prop_bool(props: &Value, key: &str) -> Option<bool> {
    match props.get(key) {
        Some(Value::Bool(value)) => Some(*value),
        Some(Value::String(value)) => match value.as_str() {
            "true" | "1" | "yes" => Some(true),
            "false" | "0" | "no" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn contains_ascii_ignore_case(haystack: &str, needle: &str) -> bool {
    let needle = needle.as_bytes();
    !needle.is_empty()
        && haystack
            .as_bytes()
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle))
}

pub fn is_virtual_name(node_name: &str) -> bool {
    ["auto_null", "dummy", "null_sink"]
        .iter()
        .any(|needle| contains_ascii_ignore_case(node_name, needle))
}

/// The system default sink together with the ALSA card behind it.
///
/// Bit-perfect playback hands the volume to the DAC's mixer, and the mixer is
/// addressed by card index; the description is what the bar names, so the
/// user can see which device the slider belongs to.
#[derive(Debug, Clone)]
pub struct DefaultOutput {
    pub name: String,
    pub description: Option<String>,
    pub card: Option<u32>,
}

/// Resolves the default sink, its description and its ALSA card in one pass.
///
/// The player calls this when the output changes (device selection, a default
/// change reported by the hotplug monitor, the end of a native DSD switch),
/// not on every volume step: `pw-dump` is a subprocess.
#[cfg(not(windows))]
pub fn default_output() -> Option<DefaultOutput> {
    let default = default_sink_name()?;
    let output = Command::new("pw-dump").output().ok()?;
    let dump: Value = serde_json::from_slice(&output.stdout).ok()?;
    let objects = dump.as_array()?;

    let node = objects.iter().find(|object| {
        object["type"] == "PipeWire:Interface:Node"
            && object["info"]["props"]["media.class"].as_str() == Some("Audio/Sink")
            && object["info"]["props"]["node.name"].as_str() == Some(default.as_str())
    })?;
    let props = &node["info"]["props"];

    let description = prop_str(props, "node.description")
        .or_else(|| prop_str(props, "node.nick"))
        .map(str::to_string);

    let card = node["info"]["props"]["device.id"]
        .as_u64()
        .and_then(|device_id| {
            objects.iter().find(|object| {
                object["type"] == "PipeWire:Interface:Device"
                    && object["id"].as_u64() == Some(device_id)
            })
        })
        .and_then(|device| device["info"]["props"]["alsa.card"].as_u64())
        .map(|card| card as u32);

    Some(DefaultOutput {
        name: default,
        description,
        card,
    })
}

/// The Windows backend follows the default render endpoint through COM; there
/// is no PipeWire sink to resolve.
#[cfg(windows)]
pub fn default_output() -> Option<DefaultOutput> {
    None
}

/// ALSA card index behind the default sink, when it is an ALSA device.
///
/// Bit-perfect playback hands the volume to the DAC's mixer, and the mixer is
/// addressed by card index.
pub fn default_sink_alsa_card() -> Option<u32> {
    default_output()?.card
}

/// Forces the PipeWire graph (and therefore the DAC) to run at `rate`, or lets
/// it return to its configured rate with `None`.
///
/// A stream running at the source rate only avoids PipeWire's resampler when
/// the graph runs at that rate too, so `follow`/`bitperfect` ask for it here.
/// Fire-and-forget: the switch is asynchronous, and `clock.rate` in the
/// settings metadata is not refreshed by this PipeWire version (the sink
/// actually moves while it keeps reporting the old value), so the result is
/// verified against the sink itself with [`wait_for_sink_rate`].
pub fn force_clock_rate(rate: Option<u32>) {
    let value = match rate {
        Some(rate) => rate.to_string(),
        None => "0".to_string(),
    };

    let _ = Command::new("pw-metadata")
        .args(["-n", "settings", "0", "clock.force-rate", &value])
        .output();
}

/// Waits until `node_name` runs at `rate` and returns the rate it reports.
///
/// The sink only renegotiates when the graph restarts, which happens after the
/// caller reconnects its stream, so this polls `pactl` for a while instead of
/// reading the graph rate once.
pub fn wait_for_sink_rate(node_name: &str, rate: u32) -> Option<u32> {
    let start = std::time::Instant::now();
    let mut last = None;

    loop {
        last = sink_rate(node_name).or(last);
        if last == Some(rate) || start.elapsed() > std::time::Duration::from_millis(700) {
            return last;
        }
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
}

/// Current rate of one sink, from `pactl list sinks`.
pub fn sink_rate(node_name: &str) -> Option<u32> {
    let output = Command::new("pactl")
        .args(["list", "sinks"])
        .output()
        .ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    parse_sink_rate(&text, node_name)
}

fn parse_sink_rate(text: &str, node_name: &str) -> Option<u32> {
    let mut matches = false;

    for line in text.lines() {
        let line = line.trim();

        if let Some(name) = line.strip_prefix("Name: ") {
            matches = name == node_name;
        } else if matches && let Some(spec) = line.strip_prefix("Sample Specification: ") {
            return spec
                .split_whitespace()
                .find_map(|part| part.strip_suffix("Hz"))
                .and_then(|value| value.parse().ok());
        }
    }

    None
}

#[cfg(not(windows))]
fn virtual_sink(node_name: &str, props: &Value) -> bool {
    if prop_bool(props, "node.virtual").unwrap_or(false) {
        return true;
    }

    is_virtual_name(node_name)
}

#[cfg(not(windows))]
fn supports_dsd(info: &Value) -> bool {
    info.get("params")
        .and_then(|params| params.get("EnumFormat"))
        .and_then(Value::as_array)
        .is_some_and(|formats| {
            formats
                .iter()
                .any(|format| format.get("mediaSubtype").and_then(Value::as_str) == Some("dsd"))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sink(node_name: &str, card_name: Option<&str>, description: &str) -> SinkInfo {
        SinkInfo {
            node_name: node_name.to_string(),
            description: description.to_string(),
            is_default: false,
            is_virtual: false,
            supports_dsd: false,
            card_name: card_name.map(str::to_string),
            is_preferred: false,
        }
    }

    #[test]
    fn preference_matches_node_name() {
        let preference = OutputPreference::from_sink(&sink("dac", Some("DAC"), "DAC analog"));
        assert!(preference.matches("dac", None, None));
    }

    #[test]
    fn preference_falls_back_to_card_name_after_replug() {
        let preference = OutputPreference::from_sink(&sink(
            "alsa_output.usb-dac-00.analog-stereo",
            Some("DAC"),
            "DAC analog",
        ));
        assert!(preference.matches(
            "alsa_output.usb-dac-01.analog-stereo",
            Some("DAC"),
            Some("DAC analog")
        ));
    }

    #[test]
    fn preference_falls_back_to_description() {
        let preference = OutputPreference::from_sink(&sink("old", None, "DAC analog"));
        assert!(preference.matches("new", None, Some("DAC analog")));
    }

    #[test]
    fn preference_does_not_match_empty_keys() {
        let preference = OutputPreference {
            node_name: "gone".into(),
            card_name: Some(String::new()),
            description: String::new(),
        };
        assert!(!preference.matches("other", Some(""), Some("")));
    }

    #[test]
    fn mark_preferred_marks_only_the_matching_sink() {
        let mut sinks = vec![
            sink("dac", Some("DAC"), "DAC analog"),
            sink("speaker", None, "Speaker"),
        ];
        let preference = OutputPreference::from_sink(&sinks[0]);
        mark_preferred(&mut sinks, Some(&preference));
        assert!(sinks[0].is_preferred);
        assert!(!sinks[1].is_preferred);
    }

    const SINKS: &str = "Sink #70
	State: RUNNING
	Name: alsa_output.usb-DAC.analog-stereo
	Description: DAC
	Sample Specification: s32le 2ch 44100Hz
	Channel Map: front-left,front-right
Sink #71
	State: SUSPENDED
	Name: alsa_output.pci.HDMI
	Sample Specification: s32le 2ch 48000Hz
";

    #[test]
    fn virtual_names_match_without_allocating_a_lowercase_copy() {
        assert!(is_virtual_name("auto_null"));
        assert!(is_virtual_name("ALSA_DUMMY_BUS"));
        assert!(is_virtual_name("Sink.Null_Sink"));
        assert!(!is_virtual_name("alsa_output.usb-DAC.analog-stereo"));
        assert!(!is_virtual_name(""));
    }

    #[test]
    fn reads_the_rate_of_one_sink_only() {
        assert_eq!(
            parse_sink_rate(SINKS, "alsa_output.usb-DAC.analog-stereo"),
            Some(44_100)
        );
        assert_eq!(parse_sink_rate(SINKS, "alsa_output.pci.HDMI"), Some(48_000));
        assert_eq!(parse_sink_rate(SINKS, "alsa_output.missing"), None);
    }
}
