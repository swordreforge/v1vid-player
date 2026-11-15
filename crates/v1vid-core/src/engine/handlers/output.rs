//! Output sink discovery, preferred-sink selection and system-default routing.

use serde_json::{Value, json};

use crate::engine::Engine;
use crate::error::{Error, Result};
use crate::output::{self, OutputPreference};

impl Engine {
    pub(crate) fn handle_output(&self, method: &str, params: Value) -> Result<Value> {
        match method {
            "output.sinks" => {
                let mut sinks = output::list_sinks()?;
                let preference = self
                    .config
                    .lock()
                    .ok()
                    .and_then(|config| config.output_preferred.clone());
                output::mark_preferred(&mut sinks, preference.as_ref());
                Ok(serde_json::to_value(sinks)?)
            }
            "output.select" => {
                let node_name = params
                    .get("node_name")
                    .and_then(|value| value.as_str())
                    .ok_or_else(|| Error::Other("missing output sink name".into()))?;

                let sink = output::select_sink(node_name)?;
                let preference = OutputPreference::from_sink(&sink);

                self.player.set_output_preference(Some(preference.clone()));
                self.player.watch_output(Some(sink.node_name.clone()));
                self.player.reconnect_output()?;

                if let Ok(mut config) = self.config.lock() {
                    config.output_preferred = Some(preference);
                    config.save()?;
                }

                Ok(json!({ "ok": true, "default": sink.node_name }))
            }
            "output.preferred" => {
                let preference = self
                    .config
                    .lock()
                    .ok()
                    .and_then(|config| config.output_preferred.clone());

                let resolved = preference.as_ref().and_then(|preference| {
                    output::list_sinks()
                        .ok()?
                        .into_iter()
                        .find(|sink| !sink.is_virtual && preference.matches_sink(sink))
                        .map(|sink| sink.node_name)
                });

                Ok(json!({ "preferred": preference, "resolved": resolved }))
            }
            "output.preferred.clear" => {
                self.player.set_output_preference(None);

                if let Ok(mut config) = self.config.lock() {
                    config.output_preferred = None;
                    config.save()?;
                }

                Ok(json!({ "ok": true }))
            }
            _ => Err(Error::Ipc(format!("unknown method: {method}"))),
        }
    }
}
