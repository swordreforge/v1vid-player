//! Device-page actions: reading DAC status and writing stop-gated settings.

use v1vid_core::api;
use v1vid_core::dac::{BALANCE_MAX, DacStatus};
use v1vid_core::model::PlaybackStatus;

use super::super::{App, DacField};

impl App {
    pub(crate) fn refresh_device(&mut self) {
        self.balance_drag = None;
        self.dac = Some(match api::dac_status() {
            Ok(status) => status,
            Err(error) => DacStatus {
                error: Some(format!("dac.status: {error}")),
                ..DacStatus::default()
            },
        });
        self.refresh_output();
    }

    pub(crate) fn refresh_output(&mut self) {
        match api::output_sinks() {
            Ok(sinks) => self.sinks = sinks,
            Err(error) => self.status = format!("output sinks: {error}"),
        }
    }

    pub(crate) fn select_output(&mut self, node_name: String) {
        match api::output_select(&node_name) {
            Ok(_) => {
                self.status = format!("output: {node_name}");
                self.refresh_output();
                self.poll();
            }
            Err(error) => self.status = format!("output: {error}"),
        }
    }

    pub(crate) fn set_dac(&mut self, field: DacField, value: u8) {
        if self.player.status != PlaybackStatus::Stopped {
            self.status = "先停止播放再修改 DAC 硬件设置".into();
            return;
        }

        match api::dac_set(field.key(), value) {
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

        match api::dac_balance(left, right) {
            Ok(status) => {
                self.dac = Some(status);
                self.status = "DAC: 平衡已写入并回读".into();
            }
            Err(error) => self.status = format!("DAC: {error}"),
        }
    }
}
