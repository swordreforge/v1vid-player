#![cfg_attr(windows, allow(dead_code))]

use std::time::Duration;

use nusb::MaybeFuture;
#[cfg(not(windows))]
use nusb::transfer::{ControlIn, ControlOut, ControlType, Recipient};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

const VENDOR_ID: u16 = 0x2fc6;
const PRODUCT_IDS: [u16; 2] = [0xf13a, 0xf13b];
const CONTROL_INDEX: u16 = 0x09a0;
pub const BALANCE_MAX: u8 = 200;
const CONTROL_TIMEOUT: Duration = Duration::from_millis(1000);

const VOLUME_HEX: [u8; 61] = [
    0xff, 0xc8, 0xb4, 0xaa, 0xa0, 0x96, 0x8c, 0x82, 0x7a, 0x74, 0x6e, 0x6a, 0x66, 0x62, 0x5e, 0x5a,
    0x58, 0x56, 0x54, 0x52, 0x50, 0x4e, 0x4c, 0x4a, 0x48, 0x46, 0x44, 0x42, 0x40, 0x3e, 0x3c, 0x3a,
    0x38, 0x36, 0x34, 0x32, 0x30, 0x2e, 0x2c, 0x2a, 0x28, 0x26, 0x24, 0x22, 0x20, 0x1e, 0x1c, 0x1a,
    0x18, 0x16, 0x14, 0x12, 0x10, 0x0e, 0x0c, 0x0a, 0x08, 0x06, 0x04, 0x02, 0x00,
];

const FILTERS: [&str; 5] = [
    "Fast / 低延迟",
    "Fast / 相位补偿",
    "Slow / 低延迟",
    "Slow / 相位补偿",
    "NOS（非过采样）",
];
const OUTPUTS: [&str; 2] = ["低输出", "高输出"];
const LEDS: [&str; 3] = ["开", "关（不记忆）", "关（记忆）"];
const DACS: [&str; 2] = ["Class AB", "Class H"];

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DacStatus {
    pub detected: bool,
    pub vendor_id: Option<u16>,
    pub product_id: Option<u16>,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub serial: Option<String>,
    pub usb_version: Option<String>,
    pub bus_id: Option<String>,
    pub firmware: Option<String>,
    pub sample_rate: Option<String>,
    pub filter: Option<String>,
    pub filter_code: Option<u8>,
    pub output: Option<String>,
    pub output_code: Option<u8>,
    pub led: Option<String>,
    pub led_code: Option<u8>,
    pub dac_class: Option<String>,
    pub dac_class_code: Option<u8>,
    pub hvc: Option<String>,
    pub hvc_code: Option<u8>,
    pub volume: Option<String>,
    pub balance: Option<String>,
    pub balance_left: Option<u8>,
    pub balance_right: Option<u8>,
    pub permission: bool,
    pub error: Option<String>,
}

pub fn read_status() -> Result<DacStatus> {
    let devices = nusb::list_devices()
        .wait()
        .map_err(|error| Error::Other(format!("USB enumeration: {error}")))?;

    let Some(info) = devices.into_iter().find(|device| {
        device.vendor_id() == VENDOR_ID && PRODUCT_IDS.contains(&device.product_id())
    }) else {
        return Ok(DacStatus::default());
    };

    let vendor_id = info.vendor_id();
    let product_id = info.product_id();
    let mut status = DacStatus {
        detected: true,
        vendor_id: Some(vendor_id),
        product_id: Some(product_id),
        manufacturer: info.manufacturer_string().map(str::to_string),
        product: info.product_string().map(str::to_string),
        serial: info.serial_number().map(str::to_string),
        usb_version: Some(format!("{:04x}", info.device_version())),
        bus_id: Some(info.bus_id().to_string()),
        ..DacStatus::default()
    };

    #[cfg(windows)]
    {
        status.error = Some("USB 控制传输尚未在 Windows 上实现".into());
        return Ok(status);
    }

    #[cfg(not(windows))]
    {
        let device = match info.open().wait() {
            Ok(device) => device,
            Err(error) => {
                status.error = Some(format!("USB 控制不可用（需要 udev 权限）：{error}"));
                return Ok(status);
            }
        };
        status.permission = true;

        let version = match query(&device, 0xa0) {
            Ok(reply) => reply,
            Err(error) => {
                status.error = Some(error);
                return Ok(status);
            }
        };
        status.firmware = Some(format!("{:x}.{}.{}", version[3], version[4], version[5]));

        if let Ok(reply) = query(&device, 0xa1) {
            status.sample_rate = Some(
                reply[3..]
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect(),
            );
        }

        if let Ok(reply) = query(&device, 0xa2) {
            status.volume = Some(decode_volume(reply[4]));
            status.balance = Some(format!("L{}  R{}", reply[5], reply[6]));
            status.balance_left = Some(reply[5]);
            status.balance_right = Some(reply[6]);
        }

        if let Ok(reply) = query(&device, 0xa3) {
            status.filter = Some(label(&FILTERS, reply[3]));
            status.filter_code = Some(reply[3]);
            status.output = Some(label(&OUTPUTS, reply[4]));
            status.output_code = Some(reply[4]);
            status.led = Some(label(&LEDS, reply[5]));
            status.led_code = Some(reply[5]);
        }

        if let Ok(reply) = query(&device, 0xa4) {
            status.dac_class = Some(label(&DACS, reply[3]));
            status.dac_class_code = Some(reply[3]);
            status.hvc = Some(on_off(reply[4]).to_string());
            status.hvc_code = Some(reply[4]);
        }
    }

    #[cfg(not(windows))]
    Ok(status)
}

#[cfg(windows)]
pub fn write(field: &str, value: u8) -> Result<DacStatus> {
    let _ = (field, value);
    Err(Error::Other(
        "USB control transfers are not implemented on Windows yet".into(),
    ))
}

#[cfg(not(windows))]
pub fn write(field: &str, value: u8) -> Result<DacStatus> {
    let (command, max) = match field {
        "filter" => (0x01, 4),
        "output" => (0x02, 1),
        "led" => (0x06, 2),
        "dac" | "dac_class" => (0x08, 1),
        "hvc" => (0x09, 1),
        "volume" => {
            return Err(Error::Other(
                "厂商音量暂不写入；请使用 ALSA/DSD 硬件音量条".into(),
            ));
        }
        "balance" => {
            return Err(Error::Other(
                "balance 需要 dac.balance 的 left/right 参数".into(),
            ));
        }
        _ => return Err(Error::Other(format!("unknown DAC setting: {field}"))),
    };

    if value > max {
        return Err(Error::Other(format!(
            "DAC setting {field} value {value} out of range 0..={max}"
        )));
    }

    let device = open_device()?;
    let frame = frame_value(command, value);
    device
        .control_out(
            ControlOut {
                control_type: ControlType::Vendor,
                recipient: Recipient::Other,
                request: 0xa0,
                value: 0,
                index: CONTROL_INDEX,
                data: &frame,
            },
            CONTROL_TIMEOUT,
        )
        .wait()
        .map_err(|error| Error::Other(format!("USB 写入失败：{error}")))?;

    std::thread::sleep(Duration::from_millis(100));
    read_status()
}

#[cfg(windows)]
pub fn write_balance(left: u8, right: u8) -> Result<DacStatus> {
    let _ = (left, right);
    Err(Error::Other(
        "USB control transfers are not implemented on Windows yet".into(),
    ))
}

#[cfg(not(windows))]
pub fn write_balance(left: u8, right: u8) -> Result<DacStatus> {
    if left > BALANCE_MAX || right > BALANCE_MAX {
        return Err(Error::Other(format!(
            "DAC balance attenuation out of range 0..={BALANCE_MAX}"
        )));
    }

    let device = open_device()?;
    let frame = frame_balance(left, right);
    device
        .control_out(
            ControlOut {
                control_type: ControlType::Vendor,
                recipient: Recipient::Other,
                request: 0xa0,
                value: 0,
                index: CONTROL_INDEX,
                data: &frame,
            },
            CONTROL_TIMEOUT,
        )
        .wait()
        .map_err(|error| Error::Other(format!("USB 写入失败：{error}")))?;

    std::thread::sleep(Duration::from_millis(100));
    read_status()
}

#[cfg(not(windows))]
fn open_device() -> Result<nusb::Device> {
    let devices = nusb::list_devices()
        .wait()
        .map_err(|error| Error::Other(format!("USB enumeration: {error}")))?;
    let Some(info) = devices.into_iter().find(|device| {
        device.vendor_id() == VENDOR_ID && PRODUCT_IDS.contains(&device.product_id())
    }) else {
        return Err(Error::Other("LETECIEL DAC not found".into()));
    };

    info.open()
        .wait()
        .map_err(|error| Error::Other(format!("USB 控制不可用：{error}")))
}

#[cfg(not(windows))]
fn query(device: &nusb::Device, command: u8) -> std::result::Result<[u8; 7], String> {
    let frame = frame(command);
    device
        .control_out(
            ControlOut {
                control_type: ControlType::Vendor,
                recipient: Recipient::Other,
                request: 0xa0,
                value: 0,
                index: CONTROL_INDEX,
                data: &frame,
            },
            CONTROL_TIMEOUT,
        )
        .wait()
        .map_err(|error| format!("USB 写入失败：{error}"))?;

    std::thread::sleep(Duration::from_millis(20));

    let reply = device
        .control_in(
            ControlIn {
                control_type: ControlType::Vendor,
                recipient: Recipient::Other,
                request: 0xa1,
                value: 0,
                index: CONTROL_INDEX,
                length: 7,
            },
            CONTROL_TIMEOUT,
        )
        .wait()
        .map_err(|error| format!("USB 读取失败：{error}"))?;

    if reply.len() < 7 {
        return Err(format!("USB 响应长度异常：{}", reply.len()));
    }

    let mut data = [0u8; 7];
    data.copy_from_slice(&reply[..7]);
    Ok(data)
}

fn frame(command: u8) -> [u8; 7] {
    frame_value(command, 0)
}

fn frame_value(command: u8, value: u8) -> [u8; 7] {
    let mut frame = [0xc1, 0xa7, command, value, 0, 0, 0];
    frame[6] = frame[..6]
        .iter()
        .fold(0u8, |sum, byte| sum.wrapping_add(*byte));
    frame
}

fn frame_balance(left: u8, right: u8) -> [u8; 7] {
    let mut frame = [0xc1, 0xa7, 0x05, left, right, 0, 0];
    frame[6] = frame[..6]
        .iter()
        .fold(0u8, |sum, byte| sum.wrapping_add(*byte));
    frame
}

fn decode_volume(code: u8) -> String {
    match VOLUME_HEX.iter().position(|value| *value == code) {
        Some(index) => format!("{}/60 (0x{code:02X})", 60 - index),
        None => format!("未知 (0x{code:02X})"),
    }
}

fn label<const N: usize>(values: &[&str; N], index: u8) -> String {
    values
        .get(index as usize)
        .map(|value| value.to_string())
        .unwrap_or_else(|| format!("未知 ({index})"))
}

fn on_off(value: u8) -> &'static str {
    if value == 0 { "关" } else { "开" }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendor_frame_has_sum_checksum() {
        assert_eq!(frame(0xa0), [0xc1, 0xa7, 0xa0, 0, 0, 0, 0x08]);
    }

    #[test]
    fn balance_frame_encodes_left_and_right() {
        assert_eq!(frame_balance(0, 5), [0xc1, 0xa7, 0x05, 0, 5, 0, 0x72]);
    }

    #[test]
    fn volume_codes_decode_to_levels() {
        assert_eq!(decode_volume(0xff), "60/60 (0xFF)");
        assert_eq!(decode_volume(0x3c), "30/60 (0x3C)");
        assert_eq!(decode_volume(0x00), "0/60 (0x00)");
    }
}
