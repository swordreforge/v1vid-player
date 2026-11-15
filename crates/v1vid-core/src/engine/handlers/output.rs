//! Output sink discovery and system-default selection.

use serde_json::{Value, json};

use crate::engine::Engine;
use crate::error::{Error, Result};

impl Engine {
    pub(crate) fn handle_output(&self, method: &str, params: Value) -> Result<Value> {
        match method {
            "output.sinks" => Ok(serde_json::to_value(crate::output::list_sinks()?)?),
            "output.select" => {
                let node_name = params
                    .get("node_name")
                    .and_then(|value| value.as_str())
                    .ok_or_else(|| Error::Other("missing output sink name".into()))?;

                crate::output::select_sink(node_name)?;
                self.player.watch_output(Some(node_name.to_string()));
                self.player.reconnect_output()?;

                if let Ok(mut config) = self.config.lock() {
                    config.output_device = Some(node_name.to_string());
                    config.save()?;
                }

                Ok(json!({ "ok": true, "default": node_name }))
            }
            _ => Err(Error::Ipc(format!("unknown method: {method}"))),
        }
    }
}
