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

        sinks.push(SinkInfo {
            is_default: node_name == default,
            node_name,
            description,
            is_virtual,
            supports_dsd,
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

pub fn select_sink(node_name: &str) -> Result<()> {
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

    Ok(())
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
