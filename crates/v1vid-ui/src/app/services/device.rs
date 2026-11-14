//! Device-page actions: reading DAC status and writing stop-gated settings.

use serde_json::json;

use v1vid_core::dac::{BALANCE_MAX, DacStatus};
use v1vid_core::model::PlaybackStatus;

use super::super::{App, DacField};
use crate::ipc;

impl App {
    pub(crate) fn refresh_device(&mut self) {
        self.balance_drag = None;
        self.dac = Some(match ipc::get::<DacStatus>("dac.status", json!({})) {
            Ok(status) => status,
            Err(error) => DacStatus {
                error: Some(format!("dac.status: {error}")),
                ..DacStatus::default()
            },
        });
    }

    pub(crate) fn set_dac(&mut self, field: DacField, value: u8) {
        if self.player.status != PlaybackStatus::Stopped {
            self.status = "先停止播放再修改 DAC 硬件设置".into();
            return;
        }

        match ipc::get::<DacStatus>("dac.set", json!({ "field": field.key(), "value": value })) {
            Ok(status) => {
                self.dac = Some(status);
                self.status = format!("DAC: {} 已写入并回读", field.label());
            }
            Err(error) => self.status = format!("DAC: {error}"),
        }
    }

    pub(crate) fn commit_balance(&mut self) {
        let Some(value) = self.balance_drag.take() else {
            return;
        };

        if self.player.status != PlaybackStatus::Stopped {
            self.status = "先停止播放再修改 DAC 硬件设置".into();
            return;
        }

        let amount = value.abs().clamp(0.0, BALANCE_MAX as f32).round() as u8;
        let (left, right) = if value < 0.0 {
            (0, amount)
        } else {
            (amount, 0)
        };

        match ipc::get::<DacStatus>("dac.balance", json!({ "left": left, "right": right })) {
            Ok(status) => {
                self.dac = Some(status);
                self.status = "DAC: 平衡已写入并回读".into();
            }
            Err(error) => self.status = format!("DAC: {error}"),
        }
    }
}
