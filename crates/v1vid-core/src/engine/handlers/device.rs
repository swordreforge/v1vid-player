use serde_json::Value;

use crate::engine::handlers::{str_param, u64_param};
use crate::error::{Error, Result};
use crate::model::PlaybackStatus;

use crate::engine::Engine;

/// One `dac.*` IPC method.
type DeviceRoute = fn(&Engine, Value) -> Result<Value>;

/// The `dac.*` surface, in the same table shape as the other handlers. There
/// are only three methods, but the two writers share the "hardware settings are
/// not changeable while playing" rule, so it lives in one place.
const DEVICE_ROUTES: &[(&str, DeviceRoute)] = &[
    ("dac.status", Engine::dac_status),
    ("dac.balance", Engine::dac_balance),
    ("dac.set", Engine::dac_set),
];

impl Engine {
    pub(crate) fn handle_device(&self, method: &str, params: Value) -> Result<Value> {
        let route = DEVICE_ROUTES
            .iter()
            .find_map(|(name, route)| (*name == method).then_some(*route))
            .ok_or_else(|| Error::Ipc(format!("unknown method: {method}")))?;

        route(self, params)
    }

    fn dac_status(&self, _params: Value) -> Result<Value> {
        Ok(serde_json::to_value(crate::dac::read_status()?)?)
    }

    fn dac_balance(&self, params: Value) -> Result<Value> {
        let left = u8_param(&params, "left", "DAC balance left")?;
        let right = u8_param(&params, "right", "DAC balance right")?;
        self.ensure_playback_stopped()?;
        Ok(serde_json::to_value(crate::dac::write_balance(
            left, right,
        )?)?)
    }

    fn dac_set(&self, params: Value) -> Result<Value> {
        let field =
            str_param(&params, "field").ok_or_else(|| Error::Other("missing DAC field".into()))?;
        let value = u8_param(&params, "value", "DAC value")?;
        self.ensure_playback_stopped()?;
        Ok(serde_json::to_value(crate::dac::write(field, value)?)?)
    }

    /// DAC hardware writes go straight to the device node, so the stream has to
    /// release it first.
    fn ensure_playback_stopped(&self) -> Result<()> {
        if self.player.state().status == PlaybackStatus::Stopped {
            return Ok(());
        }

        Err(Error::Other(
            "stop playback before changing DAC hardware settings".into(),
        ))
    }
}

fn u8_param(params: &Value, key: &str, what: &str) -> Result<u8> {
    let raw = u64_param(params, key).ok_or_else(|| Error::Other(format!("missing {what}")))?;
    u8::try_from(raw).map_err(|_| Error::Other(format!("{what} out of range")))
}

#[cfg(test)]
mod tests {
    use crate::engine::handlers::device::{DEVICE_ROUTES, u8_param};

    #[test]
    fn device_routes_are_unique_and_namespaced() {
        let mut names: Vec<&str> = DEVICE_ROUTES.iter().map(|(name, _)| *name).collect();
        names.sort_unstable();
        assert!(
            names.windows(2).all(|pair| pair[0] != pair[1]),
            "duplicate dac route in {names:?}"
        );
        assert!(
            names.iter().all(|name| name.starts_with("dac.")),
            "dac route outside the dac namespace: {names:?}"
        );
    }

    #[test]
    fn a_balance_value_must_fit_a_byte() {
        let params = serde_json::json!({ "left": 300u64, "right": 0u64 });
        let error = u8_param(&params, "left", "DAC balance left").unwrap_err();
        assert_eq!(error.to_string(), "DAC balance left out of range");

        let missing = serde_json::json!({});
        let error = u8_param(&missing, "right", "DAC balance right").unwrap_err();
        assert_eq!(error.to_string(), "missing DAC balance right");
    }
}
