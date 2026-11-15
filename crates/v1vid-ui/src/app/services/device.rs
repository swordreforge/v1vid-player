//! Device-page actions: reading DAC status and writing stop-gated settings.
//!
//! Every daemon call here can take a while (the sink list runs `pw-dump`), so
//! each one runs on a worker and comes back as a `DeviceUpdate`.

use iced::Task;
use v1vid_core::api;
use v1vid_core::dac::{BALANCE_MAX, DacStatus};
use v1vid_core::model::PlaybackStatus;

use super::super::{App, DacField, DeviceUpdate, Message};
use crate::background;

impl App {
    /// Reads the DAC and the output list. Only one refresh runs at a time, so the
    /// per-tick check on the device page cannot pile requests up behind a slow one.
    pub(crate) fn refresh_device(&mut self) -> Task<Message> {
        if self.device_refreshing {
            return Task::none();
        }

        self.device_refreshing = true;
        self.balance_drag = None;
        background::task(snapshot, Message::DeviceRefreshed)
    }

    /// Makes `node_name` the default output and reports the new list.
    pub(crate) fn select_output(&mut self, node_name: String) -> Task<Message> {
        background::task(
            move || match api::output_select(&node_name) {
                Ok(()) => DeviceUpdate {
                    sinks: api::output_sinks().ok(),
                    status: Some(format!("output: {node_name}")),
                    ..DeviceUpdate::default()
                },
                Err(error) => DeviceUpdate {
                    status: Some(format!("output: {error}")),
                    ..DeviceUpdate::default()
                },
            },
            Message::DeviceChanged,
        )
    }

    pub(crate) fn set_dac(&mut self, field: DacField, value: u8) -> Task<Message> {
        if self.player.status != PlaybackStatus::Stopped {
            self.status = "先停止播放再修改 DAC 硬件设置".into();
            return Task::none();
        }

        background::task(
            move || match api::dac_set(field.key(), value) {
                Ok(status) => DeviceUpdate {
                    dac: Some(status),
                    status: Some(format!("DAC: {} 已写入并回读", field.label())),
                    ..DeviceUpdate::default()
                },
                Err(error) => DeviceUpdate {
                    status: Some(format!("DAC: {error}")),
                    ..DeviceUpdate::default()
                },
            },
            Message::DeviceChanged,
        )
    }

    pub(crate) fn commit_balance(&mut self) -> Task<Message> {
        let Some(value) = self.balance_drag.take() else {
            return Task::none();
        };

        if self.player.status != PlaybackStatus::Stopped {
            self.status = "先停止播放再修改 DAC 硬件设置".into();
            return Task::none();
        }

        let amount = value.abs().clamp(0.0, BALANCE_MAX as f32).round() as u8;
        let (left, right) = if value < 0.0 {
            (0, amount)
        } else {
            (amount, 0)
        };

        background::task(
            move || match api::dac_balance(left, right) {
                Ok(status) => DeviceUpdate {
                    dac: Some(status),
                    status: Some("DAC: 平衡已写入并回读".into()),
                    ..DeviceUpdate::default()
                },
                Err(error) => DeviceUpdate {
                    status: Some(format!("DAC: {error}")),
                    ..DeviceUpdate::default()
                },
            },
            Message::DeviceChanged,
        )
    }

    pub(crate) fn apply_device(&mut self, update: DeviceUpdate) {
        if let Some(dac) = update.dac {
            self.dac = Some(dac);
        }
        if let Some(sinks) = update.sinks {
            self.sinks = sinks;
        }
        if let Some(status) = update.status {
            self.status = status;
        }
    }
}

/// Everything the device page shows, read in one worker pass.
fn snapshot() -> DeviceUpdate {
    let dac = match api::dac_status() {
        Ok(status) => status,
        Err(error) => DacStatus {
            error: Some(format!("dac.status: {error}")),
            ..DacStatus::default()
        },
    };

    let (sinks, status) = match api::output_sinks() {
        Ok(sinks) => (Some(sinks), None),
        Err(error) => (None, Some(format!("output sinks: {error}"))),
    };

    DeviceUpdate {
        dac: Some(dac),
        sinks,
        status,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::update::update;

    #[test]
    fn refresh_is_not_started_twice() {
        let mut app = App::default();

        let _ = app.refresh_device();
        assert!(app.device_refreshing);

        let _ = update(&mut app, Message::DeviceRefreshed(DeviceUpdate::default()));
        assert!(!app.device_refreshing);
    }

    #[test]
    fn update_only_touches_the_parts_it_carries() {
        let mut app = App {
            status: "before".into(),
            ..App::default()
        };

        app.apply_device(DeviceUpdate {
            status: Some("after".into()),
            ..DeviceUpdate::default()
        });

        assert_eq!(app.status, "after");
        assert!(app.dac.is_none());
        assert!(app.sinks.is_empty());
    }
}
