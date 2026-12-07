//! Non-Unix IPC stub.
//!
//! The daemon and `ctl` still start, but every request reports that the
//! transport is missing. A Windows named-pipe implementation replaces this
//! when the backend lands.

use std::time::Duration;

use serde_json::Value;

use crate::error::{Error, Result};

fn unsupported() -> Error {
    Error::Ipc("the IPC transport is not implemented on this platform".into())
}

pub fn request(_method: &str, _params: Value) -> Result<Value> {
    Err(unsupported())
}

pub fn request_with_timeout(_method: &str, _params: Value, _timeout: Duration) -> Result<Value> {
    Err(unsupported())
}

pub fn serve<F>(_handler: F) -> Result<()>
where
    F: Fn(&str, Value) -> Result<Value> + Send + Sync + 'static,
{
    Err(unsupported())
}
