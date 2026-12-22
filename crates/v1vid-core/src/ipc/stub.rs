//! Non-Unix IPC stub.
//!
//! The daemon and `ctl` still start, but every request reports that the
//! transport is missing. A Windows named-pipe implementation replaces this
//! when the backend lands.

use std::time::Duration;

use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::error::{Error, Result};
use crate::ipc::protocol::{RawResponse, Reply};

fn unsupported() -> Error {
    Error::Ipc("the IPC transport is not implemented on this platform".into())
}

pub fn request(_method: &str, _params: Value) -> Result<Value> {
    Err(unsupported())
}

pub fn request_with_timeout<T: DeserializeOwned>(
    _method: &str,
    _params: Value,
    _timeout: Duration,
) -> Result<T> {
    Err(unsupported())
}

pub(crate) fn request_raw_with_timeout(
    _method: &str,
    _params: Value,
    _timeout: Duration,
) -> Result<RawResponse> {
    Err(unsupported())
}

pub fn serve<F>(_handler: F) -> Result<()>
where
    F: Fn(&str, Value) -> Result<Reply> + Send + Sync + 'static,
{
    Err(unsupported())
}
