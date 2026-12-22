use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::error::{Error, Result};
use crate::ipc::pool::{WorkerPool, worker_count};
use crate::ipc::protocol::{
    BINARY_HEADER_LEN, BINARY_MAGIC, MAX_MESSAGE, RawResponse, Reply, Request, Response,
    decode_binary_header, decode_json_result, decode_response, encode_binary_header,
};
use crate::paths;

pub fn request(method: &str, params: Value) -> Result<Value> {
    request_with_timeout(method, params, Duration::from_secs(15))
}

fn send_request(method: &str, params: Value, timeout: Duration) -> Result<BufReader<UnixStream>> {
    let path = paths::socket_path();
    let mut stream = UnixStream::connect(&path)
        .map_err(|error| Error::Ipc(format!("connect {}: {error}", path.display())))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(1);

    let request = Request {
        id,
        method: method.to_string(),
        params,
    };

    let mut payload = serde_json::to_vec(&request)?;
    payload.push(b'\n');
    stream.write_all(&payload)?;
    stream.flush()?;
    Ok(BufReader::new(stream))
}

pub fn request_with_timeout<T: DeserializeOwned>(
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<T> {
    let mut reader = send_request(method, params, timeout)?;
    let line = read_line_limited(&mut reader)?;

    if line.trim().is_empty() {
        return Err(Error::Ipc("empty response from daemon".into()));
    }

    decode_response(line.as_bytes())
}

pub(crate) fn request_raw_with_timeout(
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<RawResponse> {
    let mut reader = send_request(method, params, timeout)?;
    read_raw_response(&mut reader)
}

fn read_raw_response(reader: &mut BufReader<UnixStream>) -> Result<RawResponse> {
    let first = {
        let buffered = reader.fill_buf()?;
        if buffered.is_empty() {
            return Err(Error::Ipc("empty response from daemon".into()));
        }
        buffered[0]
    };
    if first == b'{' {
        let line = read_line_limited(reader)?;
        if line.trim().is_empty() {
            return Err(Error::Ipc("empty response from daemon".into()));
        }
        return decode_json_result(line.as_bytes()).map(RawResponse::Json);
    }
    if first == BINARY_MAGIC[0] {
        let mut header = [0u8; BINARY_HEADER_LEN];
        reader.read_exact(&mut header)?;
        let (format, schema, length) = decode_binary_header(&header)?;
        let mut payload = vec![0u8; length];
        reader.read_exact(&mut payload)?;
        return Ok(RawResponse::Binary {
            format,
            schema,
            payload,
        });
    }
    Err(Error::Ipc(format!(
        "unexpected response prefix: {first:#04x}"
    )))
}

type Handler = dyn Fn(&str, Value) -> Result<Reply> + Send + Sync;

/// Whether a daemon is listening on the control socket.
///
/// A successful connect is enough: only `serve` creates the socket, and the
/// file a killed daemon leaves behind refuses connections until it is removed.
pub fn daemon_running() -> bool {
    UnixStream::connect(paths::socket_path()).is_ok()
}

pub fn serve<F>(handler: F) -> Result<()>
where
    F: Fn(&str, Value) -> Result<Reply> + Send + Sync + 'static,
{
    let path = paths::socket_path();
    remove_socket(&path);

    let listener = UnixListener::bind(&path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }

    let handler: Arc<Handler> = Arc::new(handler);
    let pool = WorkerPool::new("v1vid-ipc", worker_count(), move |stream: UnixStream| {
        if let Err(error) = handle_connection(stream, handler.as_ref()) {
            tracing::warn!("ipc connection: {error}");
        }
    })
    .ok_or_else(|| Error::Ipc("could not start IPC workers".into()))?;

    for incoming in listener.incoming() {
        let stream = match incoming {
            Ok(stream) => stream,
            Err(error) => {
                tracing::warn!("ipc accept: {error}");
                continue;
            }
        };

        pool.submit(stream);
    }

    Ok(())
}

fn remove_socket(path: &Path) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => tracing::warn!("remove stale socket {}: {error}", path.display()),
    }
}

fn handle_connection(stream: UnixStream, handler: &Handler) -> Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));

    let mut reader = BufReader::new(stream.try_clone()?);
    let line = match read_line_limited(&mut reader) {
        Ok(line) => line,
        Err(error) => return write_response(stream, &Response::error(0, error.to_string())),
    };
    // A client that connects only to check liveness (or disconnects before
    // writing) leaves a clean EOF; that is not a bad JSON request to log.
    if line.is_empty() {
        return Ok(());
    }

    let request: Request = match serde_json::from_str(&line) {
        Ok(request) => request,
        Err(error) => {
            return write_response(stream, &Response::error(0, format!("bad request: {error}")));
        }
    };

    let response = match handler(&request.method, request.params) {
        Ok(result) => Response::ok(request.id, result),
        Err(error) => Response::error(request.id, error.to_string()),
    };

    write_response(stream, &response)
}

fn read_line_limited(reader: &mut impl BufRead) -> Result<String> {
    let mut line = String::new();
    let mut limited = reader.take((MAX_MESSAGE + 1) as u64);
    limited.read_line(&mut line)?;
    if line.len() > MAX_MESSAGE {
        return Err(Error::MessageTooLarge);
    }
    Ok(line)
}

fn write_response(mut stream: UnixStream, response: &Response) -> Result<()> {
    match &response.result {
        Reply::Binary {
            format,
            schema,
            payload,
        } => {
            let header = encode_binary_header(*format, *schema, payload.len())?;
            stream.write_all(&header)?;
            stream.write_all(payload)?;
        }
        _ => {
            let mut payload = serde_json::to_vec(response)?;
            payload.push(b'\n');
            stream.write_all(&payload)?;
        }
    }
    stream.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_beyond_the_message_cap_is_rejected() {
        let mut reader = std::io::Cursor::new(vec![b'a'; MAX_MESSAGE + 2]);
        let error = read_line_limited(&mut reader).unwrap_err();
        assert!(matches!(error, Error::MessageTooLarge), "{error}");
        assert!(error.to_string().contains("too large"), "{error}");
    }

    #[test]
    fn a_normal_line_stays_intact() {
        let mut reader = std::io::Cursor::new(b"{\"id\":1}\n".to_vec());
        assert_eq!(read_line_limited(&mut reader).unwrap(), "{\"id\":1}\n");
    }

    #[test]
    fn raw_response_reads_json_and_binary_frames() {
        use std::io::Write;

        use crate::ipc::protocol::encode_binary_frame;

        let (mut writer, reader) = UnixStream::pair().unwrap();
        let mut reader = BufReader::new(reader);

        writer
            .write_all(br#"{"id":1,"ok":true,"result":{"a":1},"error":null}"#)
            .unwrap();
        writer.write_all(b"\n").unwrap();
        writer.flush().unwrap();
        match read_raw_response(&mut reader).unwrap() {
            RawResponse::Json(raw) => assert_eq!(raw, r#"{"a":1}"#),
            RawResponse::Binary { .. } => panic!("expected JSON"),
        }

        let frame = encode_binary_frame(3, 4, &[9, 8, 7]).unwrap();
        writer.write_all(&frame).unwrap();
        writer.flush().unwrap();
        match read_raw_response(&mut reader).unwrap() {
            RawResponse::Binary {
                format,
                schema,
                payload,
            } => {
                assert_eq!((format, schema), (3, 4));
                assert_eq!(payload, vec![9, 8, 7]);
            }
            RawResponse::Json(_) => panic!("expected binary"),
        }
    }

    #[test]
    fn binary_response_round_trips_through_write_response() {
        let (writer, reader) = UnixStream::pair().unwrap();
        write_response(writer, &Response::ok(7, Reply::binary(1, 2, vec![4, 5, 6]))).unwrap();
        let mut reader = BufReader::new(reader);
        match read_raw_response(&mut reader).unwrap() {
            RawResponse::Binary {
                format,
                schema,
                payload,
            } => {
                assert_eq!((format, schema), (1, 2));
                assert_eq!(payload, vec![4, 5, 6]);
            }
            RawResponse::Json(_) => panic!("expected binary"),
        }
    }

    #[test]
    fn a_library_list_response_larger_than_one_megabyte_is_accepted() {
        let line = format!("{}\n", "x".repeat(2 * 1024 * 1024));
        let mut reader = std::io::Cursor::new(line.clone().into_bytes());
        assert_eq!(read_line_limited(&mut reader).unwrap(), line);
    }
}
