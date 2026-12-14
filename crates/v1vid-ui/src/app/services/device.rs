//! Device-page actions: reading DAC status and writing stop-gated settings.
//!
//! Every daemon call here can take a while (the sink list runs `pw-dump`), so
//! each one runs on a worker and comes back as a `DeviceUpdate`.

use iced::Task;
use v1vid_core::api;
use v1vid_core::dac::{BALANCE_MAX, DacStatus};
use v1vid_core::model::{NoticeLevel, PlaybackStatus};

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
                    status_level: Some(NoticeLevel::Error),
                    ..DeviceUpdate::default()
                },
            },
            Message::DeviceChanged,
        )
    }

    pub(crate) fn set_dac(&mut self, field: DacField, value: u8) -> Task<Message> {
        if self.player.status != PlaybackStatus::Stopped {
            self.set_status_level(NoticeLevel::Warn, "先停止播放再修改 DAC 硬件设置".into());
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
                    status_level: Some(NoticeLevel::Error),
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
            self.set_status_level(NoticeLevel::Warn, "先停止播放再修改 DAC 硬件设置".into());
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
                    status_level: Some(NoticeLevel::Error),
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
            match update.status_level {
                Some(level) => self.set_status_level(level, status),
                None => self.set_status(status),
            }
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
        status_level: None,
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

    #[test]
    fn an_error_result_reaches_the_bar_as_an_alert() {
        let mut app = App::default();

        app.apply_device(DeviceUpdate {
            status: Some("DAC: no such device".into()),
            status_level: Some(NoticeLevel::Error),
            ..DeviceUpdate::default()
        });

        assert_eq!(app.status_level, NoticeLevel::Error);
        assert_eq!(app.status, "DAC: no such device");
    }

    #[test]
    fn a_confirmation_is_not_an_alert() {
        let mut app = App {
            status_level: NoticeLevel::Error,
            ..App::default()
        };

        app.apply_device(DeviceUpdate {
            status: Some("DAC: 已写入并回读".into()),
            ..DeviceUpdate::default()
        });

        assert_eq!(app.status_level, NoticeLevel::Info);
    }

    #[test]
    fn a_success_can_clear_the_alert() {
        let mut app = App::default();
        app.note_error("play", "no such file");

        app.clear_status();

        assert_eq!(app.status_level, NoticeLevel::Info);
        assert!(app.status.is_empty());
    }

    #[test]
    fn note_error_sets_the_alert_level() {
        let mut app = App::default();

        app.note_error("scan failed", "permission denied");

        assert_eq!(app.status_level, NoticeLevel::Error);
        assert_eq!(app.status, "scan failed: permission denied");
    }
}
