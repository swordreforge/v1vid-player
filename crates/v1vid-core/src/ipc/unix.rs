use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use crate::error::{Error, Result};
use crate::ipc::pool::{WorkerPool, worker_count};
use crate::ipc::protocol::{MAX_MESSAGE, Request, Response};
use crate::paths;

pub fn request(method: &str, params: Value) -> Result<Value> {
    request_with_timeout(method, params, Duration::from_secs(15))
}

pub fn request_with_timeout(method: &str, params: Value, timeout: Duration) -> Result<Value> {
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

    let mut reader = BufReader::new(stream);
    let line = read_line_limited(&mut reader)?;

    if line.trim().is_empty() {
        return Err(Error::Ipc("empty response from daemon".into()));
    }

    let response: Response = serde_json::from_str(&line)?;
    if response.ok {
        Ok(response.result)
    } else {
        Err(Error::Ipc(
            response
                .error
                .unwrap_or_else(|| "unknown daemon error".to_string()),
        ))
    }
}

type Handler = dyn Fn(&str, Value) -> Result<Value> + Send + Sync;

/// Whether a daemon is listening on the control socket.
///
/// A successful connect is enough: only `serve` creates the socket, and the
/// file a killed daemon leaves behind refuses connections until it is removed.
pub fn daemon_running() -> bool {
    UnixStream::connect(paths::socket_path()).is_ok()
}

pub fn serve<F>(handler: F) -> Result<()>
where
    F: Fn(&str, Value) -> Result<Value> + Send + Sync + 'static,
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
        return Err(Error::Ipc("message is too large".into()));
    }
    Ok(line)
}

fn write_response(mut stream: UnixStream, response: &Response) -> Result<()> {
    let mut payload = serde_json::to_vec(response)?;
    payload.push(b'\n');
    stream.write_all(&payload)?;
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
        assert!(error.to_string().contains("too large"), "{error}");
    }

    #[test]
    fn a_normal_line_stays_intact() {
        let mut reader = std::io::Cursor::new(b"{\"id\":1}\n".to_vec());
        assert_eq!(read_line_limited(&mut reader).unwrap(), "{\"id\":1}\n");
    }

    #[test]
    fn a_library_list_response_larger_than_one_megabyte_is_accepted() {
        let line = format!("{}\n", "x".repeat(2 * 1024 * 1024));
        let mut reader = std::io::Cursor::new(line.clone().into_bytes());
        assert_eq!(read_line_limited(&mut reader).unwrap(), line);
    }
}
