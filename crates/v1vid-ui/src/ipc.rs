use serde::de::DeserializeOwned;
use serde_json::Value;

use v1vid_core::error::Error;
use v1vid_core::ipc;

pub fn request(method: &str, params: Value) -> Result<Value, Error> {
    ipc::request(method, params)
}

pub fn get<T: DeserializeOwned>(method: &str, params: Value) -> Result<T, Error> {
    let value = ipc::request(method, params)?;
    serde_json::from_value(value).map_err(Error::from)
}
