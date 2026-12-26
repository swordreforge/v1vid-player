//! The wire format shared by every IPC transport.
//!
//! One request per connection, newline-terminated JSON in both directions.
//! Keeping the types here means the Unix socket and the Windows named pipe
//! cannot drift apart.

use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;
use serde_json::value::RawValue;

use crate::error::{Error, Result};

/// Largest newline-delimited request or response both transports accept.
///
/// 16 MiB: `library.list` serializes the whole track table, and a modest
/// library of a few thousand tracks already exceeds 1 MiB. Shared so the Unix
/// socket cannot grow an unbounded line while Windows already enforces a cap.
pub(crate) const MAX_MESSAGE: usize = 16 << 20;

/// Binary response frame:
/// `magic(4) + format(1) + schema(2 LE) + length(4 LE) + payload(length)`.
pub(crate) const BINARY_MAGIC: [u8; 4] = *b"V1RK";
pub(crate) const BINARY_HEADER_LEN: usize = 4 + 1 + 2 + 4;
/// `format` byte for an rkyv-encoded `LibrarySnapshot`.
pub(crate) const BINARY_FORMAT_SNAPSHOT_RKYV: u8 = 1;
/// Layout/schema version for `LibrarySnapshot`; bump when fields or rkyv
/// format features change.
pub(crate) const BINARY_SCHEMA_SNAPSHOT: u16 = 1;
/// `format` byte for an rkyv-encoded `player.queue` LibrarySnapshot.
pub(crate) const BINARY_FORMAT_QUEUE_RKYV: u8 = 2;
pub(crate) const BINARY_SCHEMA_QUEUE: u16 = 1;
/// `format` byte for an rkyv-encoded `playlist.get` PlaylistSnapshot.
pub(crate) const BINARY_FORMAT_PLAYLIST_RKYV: u8 = 3;
pub(crate) const BINARY_SCHEMA_PLAYLIST: u16 = 1;
/// `format` byte for an rkyv-encoded `library.snapshot` LibrarySync.
pub(crate) const BINARY_FORMAT_SYNC_RKYV: u8 = 4;
pub(crate) const BINARY_SCHEMA_SYNC: u16 = 1;
/// `format` byte for an rkyv-encoded `library.organize.plan_result`.
pub(crate) const BINARY_FORMAT_ORGANIZE_PLAN_RKYV: u8 = 5;
pub(crate) const BINARY_SCHEMA_ORGANIZE_PLAN: u16 = 1;

#[derive(Debug, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// A response payload before it is placed into the JSON envelope.
///
/// Typed handlers serialize straight into a [`RawValue`], so large results are
/// never built as an intermediate `Value` tree and then serialized a second
/// time. Unmigrated handlers keep returning `Value`; both shapes have the same
/// wire representation.
#[derive(Debug)]
pub enum Reply {
    Raw(Arc<RawValue>),
    Value(Value),
    Null,
    /// A length-prefixed binary response, used only when the request opted in
    /// with a format parameter. `Response` serialization rejects this variant;
    /// transports frame it explicitly and errors stay JSON.
    Binary {
        format: u8,
        schema: u16,
        /// `Arc<Vec<u8>>` keeps a freshly encoded `Vec` movable without
        /// copying its bytes into a new `Arc<[u8]>` allocation.
        payload: Arc<Vec<u8>>,
    },
}

impl Reply {
    /// Serialize a typed result directly to raw JSON.
    pub fn typed<T: Serialize + ?Sized>(value: &T) -> Result<Self> {
        let raw: Arc<RawValue> = Arc::from(serde_json::value::to_raw_value(value)?);
        Ok(Self::Raw(raw))
    }

    /// Wrap an already serialized/validated JSON value (used by cached handlers).
    pub fn raw(value: Arc<RawValue>) -> Self {
        Self::Raw(value)
    }

    /// Frame a binary payload for the current connection.
    pub fn binary(format: u8, schema: u16, payload: impl Into<Arc<Vec<u8>>>) -> Self {
        Self::Binary {
            format,
            schema,
            payload: payload.into(),
        }
    }
}

impl From<Value> for Reply {
    fn from(value: Value) -> Self {
        Self::Value(value)
    }
}

impl Serialize for Reply {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::Raw(raw) => raw.as_ref().serialize(serializer),
            Self::Value(value) => value.serialize(serializer),
            Self::Null => serializer.serialize_unit(),
            Self::Binary { .. } => Err(<S::Error as serde::ser::Error>::custom(
                "binary reply must use a framed response",
            )),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Response {
    pub id: u64,
    pub ok: bool,
    pub result: Reply,
    #[serde(default)]
    pub error: Option<String>,
}

impl Response {
    pub fn ok(id: u64, result: impl Into<Reply>) -> Self {
        Self {
            id,
            ok: true,
            result: result.into(),
            error: None,
        }
    }

    pub fn error(id: u64, error: impl Into<String>) -> Self {
        Self {
            id,
            ok: false,
            result: Reply::Null,
            error: Some(error.into()),
        }
    }
}

/// A raw response for callers that choose a result format per request.
#[derive(Debug)]
pub(crate) enum RawResponse {
    Json(String),
    Binary {
        format: u8,
        schema: u16,
        payload: Vec<u8>,
    },
}

/// Borrow the result out of a response envelope without decoding it into a
/// `Value` tree first.
#[derive(Debug, Deserialize)]
struct ResponseView<'a> {
    ok: bool,
    #[serde(borrow)]
    result: &'a RawValue,
    #[serde(default)]
    error: Option<String>,
}

fn response_error(error: Option<String>) -> Error {
    Error::Ipc(error.unwrap_or_else(|| "unknown daemon error".to_string()))
}

/// Decode a response line straight into the caller's target type.
pub(crate) fn decode_response<T: DeserializeOwned>(line: &[u8]) -> Result<T> {
    let view: ResponseView<'_> = serde_json::from_slice(line)?;
    if !view.ok {
        return Err(response_error(view.error));
    }
    serde_json::from_str(view.result.get()).map_err(Error::from)
}

/// Decode a JSON response envelope and return its result payload as a string.
/// Used by the format-negotiated request path when an older daemon answers in
/// JSON instead of a binary frame.
pub(crate) fn decode_json_result(line: &[u8]) -> Result<String> {
    let view: ResponseView<'_> = serde_json::from_slice(line)?;
    if !view.ok {
        return Err(response_error(view.error));
    }
    Ok(view.result.get().to_owned())
}

/// Encode only the 11-byte binary frame header. Transports use this to write
/// header + payload directly instead of copying a large payload into a second
/// frame buffer.
pub(crate) fn encode_binary_header(
    format: u8,
    schema: u16,
    payload_len: usize,
) -> Result<[u8; BINARY_HEADER_LEN]> {
    let total = BINARY_HEADER_LEN
        .checked_add(payload_len)
        .ok_or(Error::MessageTooLarge)?;
    if total > MAX_MESSAGE {
        return Err(Error::MessageTooLarge);
    }
    let length = u32::try_from(payload_len).map_err(|_| Error::MessageTooLarge)?;
    let mut header = [0u8; BINARY_HEADER_LEN];
    header[..4].copy_from_slice(&BINARY_MAGIC);
    header[4] = format;
    header[5..7].copy_from_slice(&schema.to_le_bytes());
    header[7..11].copy_from_slice(&length.to_le_bytes());
    Ok(header)
}

/// Encode a binary response frame with its length/version header.
#[cfg(test)]
pub(crate) fn encode_binary_frame(format: u8, schema: u16, payload: &[u8]) -> Result<Vec<u8>> {
    let header = encode_binary_header(format, schema, payload.len())?;
    let mut frame = Vec::with_capacity(BINARY_HEADER_LEN + payload.len());
    frame.extend_from_slice(&header);
    frame.extend_from_slice(payload);
    Ok(frame)
}

/// Parse and validate a binary frame header; returns `(format, schema, length)`.
pub(crate) fn decode_binary_header(header: &[u8; BINARY_HEADER_LEN]) -> Result<(u8, u16, usize)> {
    if header[..4] != BINARY_MAGIC {
        return Err(Error::Ipc("bad binary response magic".into()));
    }
    let format = header[4];
    let schema = u16::from_le_bytes([header[5], header[6]]);
    let length = u32::from_le_bytes([header[7], header[8], header[9], header[10]]) as usize;
    if length > MAX_MESSAGE.saturating_sub(BINARY_HEADER_LEN) {
        return Err(Error::MessageTooLarge);
    }
    Ok((format, schema, length))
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
    fn a_typed_reply_is_embedded_without_quotes() {
        let response = Response::ok(9, Reply::typed(&[1u32, 2, 3]).unwrap());
        let value = serde_json::to_value(response).unwrap();
        assert_eq!(
            value,
            json!({ "id": 9, "ok": true, "result": [1, 2, 3], "error": null })
        );
    }

    #[test]
    fn client_decode_keeps_null_and_error_results_distinct() {
        let tracks: Vec<u32> =
            decode_response(br#"{"id":1,"ok":true,"result":[1,2,3],"error":null}"#).unwrap();
        assert_eq!(tracks, vec![1, 2, 3]);

        let none: Option<String> =
            decode_response(br#"{"id":2,"ok":true,"result":null,"error":null}"#).unwrap();
        assert_eq!(none, None);

        let error =
            decode_response::<Vec<u32>>(br#"{"id":3,"ok":false,"result":null,"error":"boom"}"#)
                .unwrap_err();
        assert_eq!(error.to_string(), "ipc: boom");
    }

    #[test]
    fn binary_frame_round_trips_and_checks_size() {
        let frame = encode_binary_frame(7, 9, &[1, 2, 3, 4]).unwrap();
        assert_eq!(&frame[..4], &BINARY_MAGIC);
        let mut header = [0u8; BINARY_HEADER_LEN];
        header.copy_from_slice(&frame[..BINARY_HEADER_LEN]);
        let (format, schema, length) = decode_binary_header(&header).unwrap();
        assert_eq!((format, schema, length), (7, 9, 4));
        assert_eq!(&frame[BINARY_HEADER_LEN..], &[1, 2, 3, 4]);

        let mut bad_magic = header;
        bad_magic[0] = b'X';
        assert!(decode_binary_header(&bad_magic).is_err());

        let mut too_long = header;
        too_long[7..11].copy_from_slice(&(MAX_MESSAGE as u32).to_le_bytes());
        let error = decode_binary_header(&too_long).unwrap_err();
        assert!(matches!(error, Error::MessageTooLarge), "{error}");

        let oversized = vec![0u8; MAX_MESSAGE];
        let error = encode_binary_frame(1, 1, &oversized).unwrap_err();
        assert!(matches!(error, Error::MessageTooLarge), "{error}");
    }

    #[test]
    fn json_result_extraction_stays_compatible() {
        let raw = decode_json_result(
            br#"{"id":1,"ok":true,"result":{"strings":[],"tracks":[]},"error":null}"#,
        )
        .unwrap();
        assert_eq!(raw, r#"{"strings":[],"tracks":[]}"#);
        let error =
            decode_json_result(br#"{"id":2,"ok":false,"result":null,"error":"nope"}"#).unwrap_err();
        assert_eq!(error.to_string(), "ipc: nope");
    }

    #[test]
    fn a_request_without_params_deserializes_to_null() {
        let request: Request = serde_json::from_str(r#"{"id":1,"method":"library.scan"}"#).unwrap();

        assert_eq!(request.id, 1);
        assert_eq!(request.method, "library.scan");
        assert!(request.params.is_null());
    }
}
