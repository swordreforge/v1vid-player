//! The wire format shared by every IPC transport.
//!
//! One request per connection, newline-terminated JSON in both directions.
//! Keeping the types here means the Unix socket and the Windows named pipe
//! cannot drift apart.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Largest newline-delimited request or response both transports accept.
///
/// 16 MiB: `library.list` serializes the whole track table, and a modest
/// library of a few thousand tracks already exceeds 1 MiB. Shared so the Unix
/// socket cannot grow an unbounded line while Windows already enforces a cap.
pub(crate) const MAX_MESSAGE: usize = 16 << 20;

#[derive(Debug, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Response {
    pub id: u64,
    pub ok: bool,
    #[serde(default)]
    pub result: Value,
    #[serde(default)]
    pub error: Option<String>,
}

impl Response {
    pub fn ok(id: u64, result: Value) -> Self {
        Self {
            id,
            ok: true,
            result,
            error: None,
        }
    }

    pub fn error(id: u64, error: impl Into<String>) -> Self {
        Self {
            id,
            ok: false,
            result: Value::Null,
            error: Some(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn responses_keep_the_wire_shape_both_transports_rely_on() {
        let ok = serde_json::to_value(Response::ok(7, json!({ "a": 1 }))).unwrap();
        assert_eq!(
            ok,
            json!({ "id": 7, "ok": true, "result": { "a": 1 }, "error": null })
        );

        let error = serde_json::to_value(Response::error(8, "boom")).unwrap();
        assert_eq!(
            error,
            json!({ "id": 8, "ok": false, "result": null, "error": "boom" })
        );
    }

    #[test]
    fn a_request_without_params_deserializes_to_null() {
        let request: Request = serde_json::from_str(r#"{"id":1,"method":"library.scan"}"#).unwrap();

        assert_eq!(request.id, 1);
        assert_eq!(request.method, "library.scan");
        assert!(request.params.is_null());
    }
}
