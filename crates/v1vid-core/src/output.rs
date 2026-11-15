//! Output sink discovery and system-default selection.
//!
//! Phase A keeps routing at the system level: selecting a sink calls
//! `pactl set-default-sink`, then the player reconnects its PCM stream so it
//! follows the new default. Per-application pinning comes later.

use std::process::Command;

use serde::{Deserialize, Serialize};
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
    sinks.sort_by(|left, right| {
        right
            .is_default
            .cmp(&left.is_default)
            .then_with(|| left.is_virtual.cmp(&right.is_virtual))
            .then_with(|| {
                left.description
                    .to_lowercase()
                    .cmp(&right.description.to_lowercase())
            })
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

fn prop_str<'a>(props: &'a Value, key: &str) -> Option<&'a str> {
    props.get(key).and_then(Value::as_str)
}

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

pub fn is_virtual_name(node_name: &str) -> bool {
    let name = node_name.to_ascii_lowercase();
    name.contains("auto_null") || name.contains("dummy") || name.contains("null_sink")
}

fn virtual_sink(node_name: &str, props: &Value) -> bool {
    if prop_bool(props, "node.virtual").unwrap_or(false) {
        return true;
    }

    is_virtual_name(node_name)
}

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
}
