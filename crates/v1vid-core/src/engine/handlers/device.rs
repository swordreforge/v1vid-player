use serde_json::Value;

use crate::error::{Error, Result};
use crate::model::PlaybackStatus;

use crate::engine::Engine;

impl Engine {
    pub(crate) fn handle_device(&self, method: &str, params: Value) -> Result<Value> {
        match method {
            "dac.status" => Ok(serde_json::to_value(crate::dac::read_status()?)?),
            "dac.balance" => {
                let left = params
                    .get("left")
                    .and_then(|value| value.as_u64())
                    .ok_or_else(|| Error::Other("missing DAC balance left".into()))?;
                let right = params
                    .get("right")
                    .and_then(|value| value.as_u64())
                    .ok_or_else(|| Error::Other("missing DAC balance right".into()))?;
                let left = u8::try_from(left)
                    .map_err(|_| Error::Other("DAC balance left out of range".into()))?;
                let right = u8::try_from(right)
                    .map_err(|_| Error::Other("DAC balance right out of range".into()))?;

                if self.player.state().status != PlaybackStatus::Stopped {
                    return Err(Error::Other(
                        "stop playback before changing DAC hardware settings".into(),
                    ));
                }

                Ok(serde_json::to_value(crate::dac::write_balance(
                    left, right,
                )?)?)
            }
            "dac.set" => {
                let field = params
                    .get("field")
                    .and_then(|value| value.as_str())
                    .ok_or_else(|| Error::Other("missing DAC field".into()))?;
                let value = params
                    .get("value")
                    .and_then(|value| value.as_u64())
                    .ok_or_else(|| Error::Other("missing DAC value".into()))?;
                let value = u8::try_from(value)
                    .map_err(|_| Error::Other("DAC value out of range".into()))?;

                if self.player.state().status != PlaybackStatus::Stopped {
                    return Err(Error::Other(
                        "stop playback before changing DAC hardware settings".into(),
                    ));
                }

                Ok(serde_json::to_value(crate::dac::write(field, value)?)?)
            }
            _ => Err(Error::Ipc(format!("unknown method: {method}"))),
        }
    }
}
