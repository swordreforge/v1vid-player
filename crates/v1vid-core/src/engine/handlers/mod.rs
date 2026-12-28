mod audio_test;
mod device;
mod library;
mod lyrics;
mod metadata;
mod organize;
mod output;
mod player;
mod playlist;
mod references;
mod slim;

use std::sync::MutexGuard;

use serde_json::Value;

use crate::config::Config;
use crate::engine::Engine;
use crate::error::{Error, Result};

/// Parameter readers shared by the `Engine` handlers.
///
/// Every handler parses the same shapes out of the request object, and the
/// missing value always means "use the default", never "error": the ones that
/// do require a key (`playlist_id`, `preset`, `path`) keep their own reader so
/// the message names the field.
fn str_param<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params.get(key).and_then(Value::as_str)
}

fn u64_param(params: &Value, key: &str) -> Option<u64> {
    params.get(key).and_then(Value::as_u64)
}

fn f64_param(params: &Value, key: &str) -> Option<f64> {
    params.get(key).and_then(Value::as_f64)
}

fn bool_param(params: &Value, key: &str) -> Option<bool> {
    params.get(key).and_then(Value::as_bool)
}

impl Engine {
    /// Locks the shared config, reporting a poisoned mutex instead of
    /// silently skipping a read or a save. Handler modules share this so a
    /// failed lock cannot look like a successful write.
    pub(crate) fn config_lock(&self) -> Result<MutexGuard<'_, Config>> {
        self.config
            .lock()
            .map_err(|_| Error::Other("config lock poisoned".into()))
    }
}
