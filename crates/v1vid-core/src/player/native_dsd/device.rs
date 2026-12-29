//! PipeWire/PulseAudio device probing and native DSD sink setup.

use std::path::PathBuf;
use std::process::Command;
use std::thread;
use std::time::Duration;

use pipewire::spa;
use pipewire::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pipewire::spa::pod::serialize::PodSerializer;
use pipewire::spa::pod::{
    Object as PodObject, Property as PodProperty, Value as PodValue, ValueArray,
};
use pipewire::spa::utils::Id as SpaId;
use serde_json::Value as JsonValue;

use crate::decode::dsd::DsdLayout;
use crate::error::{Error, Result};
use crate::hardware_volume::HardwareVolume;

use super::journal::{DeviceJournal, undo_device_change, write_journal};

pub(super) struct NativeSetup {
    pub(super) sink_node: u64,
    pub(super) sink_port: u64,
    pub(super) positions: Vec<u32>,
    card: Option<String>,
    /// Profile to put back, `Some` whenever the card profile could be read.
    /// Re-applying it also drops a `PortConfig=passthrough` on the card's nodes.
    restore_profile: Option<String>,
    previous_sink: Option<String>,
    pub(super) hardware: Option<HardwareVolume>,
    journal: Option<PathBuf>,
    restored: bool,
}

impl NativeSetup {
    /// Undoes the device change. Idempotent, and safe to call before the
    /// PipeWire objects are dropped: a blocked roundtrip during teardown must
    /// never keep the card in the DSD profile.
    pub(super) fn restore(&mut self) {
        if self.restored {
            return;
        }

        self.restored = true;

        let journal = DeviceJournal {
            card: self.card.clone(),
            profile: self.restore_profile.clone(),
            default_sink: self.previous_sink.clone(),
            sink_node: self.sink_node,
        };

        undo_device_change(&journal);

        if let Some(path) = self.journal.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

impl Drop for NativeSetup {
    fn drop(&mut self) {
        self.restore();
    }
}

pub(super) fn native_setup(header: &DsdLayout) -> Result<NativeSetup> {
    let rate = header.sample_rate / 8;
    let (current_sink, _) = find_dsd_sink(rate, header.channels)?;
    let (card, profile, alsa_card) = sink_card_info(current_sink)?;
    let previous_sink = default_sink_name();
    let previous_profile = format!("output:{profile}");
    let switched_profile = profile != "pro-audio";

    let mut setup = NativeSetup {
        sink_node: 0,
        sink_port: 0,
        positions: Vec::new(),
        card: Some(card.clone()),
        restore_profile: Some(previous_profile.clone()),
        previous_sink,
        hardware: None,
        journal: None,
        restored: false,
    };

    // Record the change before making it: a kill between these two lines is
    // exactly the case that leaves the card unusable.
    setup.journal = write_journal(&DeviceJournal {
        card: Some(card.clone()),
        profile: setup.restore_profile.clone(),
        default_sink: setup.previous_sink.clone(),
        sink_node: if switched_profile { 0 } else { current_sink },
    });

    if switched_profile {
        set_card_profile(&card, "pro-audio")?;
        thread::sleep(Duration::from_millis(300));
    }

    let (sink_node, _) = find_dsd_sink_retry(rate, header.channels, 15)?;
    setup.sink_node = sink_node;

    if switched_profile && setup.journal.is_some() {
        // The node id only exists after the profile switch; record it for the
        // last-resort restore path.
        setup.journal = write_journal(&DeviceJournal {
            card: Some(card),
            profile: setup.restore_profile.clone(),
            default_sink: setup.previous_sink.clone(),
            sink_node,
        });
    }

    set_port_config(sink_node, "Input", "passthrough", true)?;
    let (sink_port, positions) = find_dsd_sink_port(sink_node, rate, header.channels)?;

    setup.sink_port = sink_port;
    setup.positions = positions;
    let hardware_key = setup.card.clone().unwrap_or_default();
    setup.hardware = alsa_card.and_then(|card| HardwareVolume::open_alsa(card, hardware_key));
    Ok(setup)
}

pub(super) fn find_dsd_sink_retry(
    rate: u32,
    channels: usize,
    attempts: usize,
) -> Result<(u64, String)> {
    let mut last = None;

    for _ in 0..attempts {
        match find_dsd_sink(rate, channels) {
            Ok(found) => return Ok(found),
            Err(error) => {
                last = Some(error);
                thread::sleep(Duration::from_millis(100));
            }
        }
    }

    Err(last.unwrap_or_else(|| Error::Audio("native DSD sink not found".into())))
}

pub(super) fn sink_card_info(sink_node: u64) -> Result<(String, String, Option<u32>)> {
    let dump = pw_dump()?;
    let objects = dump
        .as_array()
        .ok_or_else(|| Error::Audio("invalid pw-dump output".into()))?;

    let device_id = objects
        .iter()
        .find_map(|object| {
            (object["type"] == "PipeWire:Interface:Node"
                && object["id"].as_u64() == Some(sink_node))
            .then(|| object["info"]["props"]["device.id"].as_u64())
            .flatten()
        })
        .ok_or_else(|| Error::Audio("DSD sink has no device".into()))?;

    let device = objects
        .iter()
        .find(|object| {
            object["type"] == "PipeWire:Interface:Device"
                && object["id"].as_u64() == Some(device_id)
        })
        .ok_or_else(|| Error::Audio("DSD device not found".into()))?;

    let card = device["info"]["props"]["device.name"]
        .as_str()
        .ok_or_else(|| Error::Audio("DSD card name not found".into()))?;
    let profile = device["info"]["props"]["device.profile.name"]
        .as_str()
        .unwrap_or("analog-stereo");
    let alsa_card = device["info"]["props"]["alsa.card"]
        .as_u64()
        .map(|card| card as u32)
        .or_else(|| {
            device["info"]["props"]["alsa.card"]
                .as_str()
                .and_then(|card| card.parse().ok())
        });

    Ok((card.to_string(), profile.to_string(), alsa_card))
}

pub(super) fn default_sink_name() -> Option<String> {
    Command::new("pactl")
        .args(["get-default-sink"])
        .output()
        .ok()
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

pub(super) fn set_default_sink(sink: &str) -> Result<()> {
    let output = Command::new("pactl")
        .args(["set-default-sink", sink])
        .output()?;

    if !output.status.success() {
        return Err(Error::Audio(format!(
            "set default sink {sink}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }

    Ok(())
}

pub(super) fn set_card_profile(card: &str, profile: &str) -> Result<()> {
    let output = Command::new("pactl")
        .args(["set-card-profile", card, profile])
        .output()?;

    if !output.status.success() {
        return Err(Error::Audio(format!(
            "set card profile {profile} on {card}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }

    Ok(())
}

pub(super) fn find_dsd_sink(rate: u32, channels: usize) -> Result<(u64, String)> {
    let dump = pw_dump()?;
    let default_sink = Command::new("pactl")
        .args(["get-default-sink"])
        .output()
        .ok()
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|value| value.trim().to_string());

    let mut fallback = None;

    for object in dump.as_array().into_iter().flatten() {
        if object["type"] != "PipeWire:Interface:Node" {
            continue;
        }

        let props = &object["info"]["props"];
        if props["media.class"] != "Audio/Sink" {
            continue;
        }

        if !dsd_formats_match(&object["info"]["params"]["EnumFormat"], rate, channels) {
            continue;
        }

        let Some(id) = object["id"].as_u64() else {
            continue;
        };
        let name = props["node.name"].as_str().unwrap_or_default().to_string();

        if default_sink.as_deref() == Some(name.as_str()) {
            return Ok((id, name));
        }

        if fallback.is_none() {
            fallback = Some((id, name));
        }
    }

    fallback.ok_or_else(|| Error::Audio("no PipeWire sink with native DSD support".into()))
}

pub(super) fn find_dsd_sink_port(
    node_id: u64,
    rate: u32,
    channels: usize,
) -> Result<(u64, Vec<u32>)> {
    let dump = pw_dump()?;

    for object in dump.as_array().into_iter().flatten() {
        if object["type"] != "PipeWire:Interface:Port" {
            continue;
        }

        let props = &object["info"]["props"];
        if props["node.id"].as_u64() != Some(node_id) || props["port.direction"] != "in" {
            continue;
        }

        let formats = &object["info"]["params"]["EnumFormat"];
        if !dsd_formats_match(formats, rate, channels) {
            continue;
        }

        let Some(port_id) = object["id"].as_u64() else {
            continue;
        };

        let positions = formats
            .as_array()
            .into_iter()
            .flatten()
            .find(|format| format["mediaSubtype"] == "dsd")
            .and_then(|format| format["position"].as_array())
            .map(|positions| {
                positions
                    .iter()
                    .filter_map(|position| position.as_str())
                    .filter_map(channel_id)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        return Ok((port_id, positions));
    }

    Err(Error::Audio(
        "native DSD sink did not expose a DSD port".into(),
    ))
}

pub(super) fn find_stream_node_id() -> Option<u64> {
    let dump = pw_dump().ok()?;

    dump.as_array()?.iter().find_map(|object| {
        if object["type"] != "PipeWire:Interface:Node" {
            return None;
        }

        (object["info"]["props"]["node.name"] == "v1vid-dsd")
            .then(|| object["id"].as_u64())
            .flatten()
    })
}

pub(super) fn find_stream_dsd_port() -> Option<u64> {
    let dump = pw_dump().ok()?;
    let objects = dump.as_array()?;

    let node_id = objects.iter().find_map(|object| {
        if object["type"] != "PipeWire:Interface:Node" {
            return None;
        }

        (object["info"]["props"]["node.name"] == "v1vid-dsd")
            .then(|| object["id"].as_u64())
            .flatten()
    })?;

    objects.iter().find_map(|object| {
        if object["type"] != "PipeWire:Interface:Port" {
            return None;
        }

        let props = &object["info"]["props"];
        if props["node.id"].as_u64() != Some(node_id)
            || props["port.direction"] != "out"
            || !object["info"]["params"]["EnumFormat"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|format| format["mediaSubtype"] == "dsd")
        {
            return None;
        }

        object["id"].as_u64()
    })
}

pub(super) fn build_dsd_format(rate: u32, channels: usize, positions: &[u32]) -> Result<Vec<u8>> {
    let positions = if positions.len() == channels {
        positions.to_vec()
    } else {
        vec![
            spa::sys::SPA_AUDIO_CHANNEL_FL,
            spa::sys::SPA_AUDIO_CHANNEL_FR,
        ]
    };

    let properties = vec![
        PodProperty::new(
            FormatProperties::MediaType.0,
            PodValue::Id(SpaId(MediaType::Audio.as_raw())),
        ),
        PodProperty::new(
            FormatProperties::MediaSubtype.0,
            PodValue::Id(SpaId(MediaSubtype::Dsd.as_raw())),
        ),
        PodProperty::new(
            FormatProperties::AudioBitorder.0,
            PodValue::Id(SpaId(spa::sys::SPA_PARAM_BITORDER_msb)),
        ),
        PodProperty::new(FormatProperties::AudioInterleave.0, PodValue::Int(4)),
        PodProperty::new(FormatProperties::AudioRate.0, PodValue::Int(rate as i32)),
        PodProperty::new(
            FormatProperties::AudioChannels.0,
            PodValue::Int(channels as i32),
        ),
        PodProperty::new(
            FormatProperties::AudioPosition.0,
            PodValue::ValueArray(ValueArray::Id(positions.into_iter().map(SpaId).collect())),
        ),
    ];

    let object = PodObject {
        type_: spa::sys::SPA_TYPE_OBJECT_Format,
        id: spa::sys::SPA_PARAM_EnumFormat,
        properties,
    };

    Ok(
        PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &PodValue::Object(object))
            .map_err(|error| Error::Audio(format!("DSD format: {error:?}")))?
            .0
            .into_inner(),
    )
}

pub(super) fn set_port_config(
    node_id: u64,
    direction: &str,
    mode: &str,
    monitor: bool,
) -> Result<()> {
    let value = format!(
        "{{ \"direction\": \"{direction}\", \"mode\": \"{mode}\", \"monitor\": {monitor}, \"control\": false }}"
    );
    let output = Command::new("pw-cli")
        .args(["set-param", &node_id.to_string(), "PortConfig", &value])
        .output()?;

    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    if !output.status.success() || text.to_ascii_lowercase().contains("error") {
        return Err(Error::Audio(format!(
            "PortConfig {mode} on node {node_id}: {}",
            text.trim()
        )));
    }

    Ok(())
}

pub(super) fn link_ports(output_port: u64, input_port: u64) -> Result<()> {
    let output = Command::new("pw-link")
        .args([output_port.to_string(), input_port.to_string()])
        .output()?;

    if !output.status.success() {
        return Err(Error::Audio(format!(
            "pw-link {} -> {}: {}",
            output_port,
            input_port,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }

    Ok(())
}

pub(super) fn pw_dump() -> Result<JsonValue> {
    let output = Command::new("pw-dump").output()?;
    if !output.status.success() {
        return Err(Error::Audio(format!(
            "pw-dump: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }

    Ok(serde_json::from_slice(&output.stdout)?)
}

/// Whether a DSD source sits above the configured ceiling.
///
/// Every DSD rate the readers accept is an exact multiple of 44.1 kHz, so the
/// comparison happens in those units instead of in Hz.
pub(super) fn exceeds_limit(sample_rate: u32, limit: u32) -> bool {
    sample_rate / 44_100 > limit
}

/// Whether this process's PCM stream still holds the sink.
///
/// The node outlives the disconnect (`node.pause-on-idle = false`), and other
/// v1vid instances use the same node name, so match the process id and ask
/// whether that node is still running.
pub(super) fn pcm_stream_present() -> bool {
    let pid = std::process::id().to_string();

    pw_dump()
        .ok()
        .and_then(|dump| {
            dump.as_array().map(|objects| {
                objects.iter().any(|object| {
                    object["type"] == "PipeWire:Interface:Node"
                        && object["info"]["props"]["node.name"] == "v1vid"
                        && object["info"]["props"]["application.process.id"] == pid.as_str()
                        && object["info"]["state"] == "running"
                })
            })
        })
        .unwrap_or(false)
}

pub(super) fn dsd_formats_match(formats: &JsonValue, rate: u32, channels: usize) -> bool {
    formats.as_array().into_iter().flatten().any(|format| {
        format["mediaSubtype"] == "dsd"
            && format["channels"]
                .as_u64()
                .map(|value| value as usize >= channels)
                .unwrap_or(false)
            && rate_matches(&format["rate"], rate)
    })
}

pub(super) fn rate_matches(rate: &JsonValue, wanted: u32) -> bool {
    if let Some(value) = rate.as_u64() {
        return value == wanted as u64;
    }

    let minimum = rate["min"].as_u64().unwrap_or(0);
    let maximum = rate["max"].as_u64().unwrap_or(u64::MAX);
    (wanted as u64) >= minimum && (wanted as u64) <= maximum
}

pub(super) fn channel_id(name: &str) -> Option<u32> {
    Some(match name {
        "FL" => spa::sys::SPA_AUDIO_CHANNEL_FL,
        "FR" => spa::sys::SPA_AUDIO_CHANNEL_FR,
        "AUX0" => spa::sys::SPA_AUDIO_CHANNEL_AUX0,
        "AUX1" => spa::sys::SPA_AUDIO_CHANNEL_AUX1,
        _ => return None,
    })
}
