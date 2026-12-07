use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{Error, Result};
use crate::paths;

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
    let mut line = String::new();
    reader.read_line(&mut line)?;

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

    for incoming in listener.incoming() {
        let stream = match incoming {
            Ok(stream) => stream,
            Err(error) => {
                tracing::warn!("ipc accept: {error}");
                continue;
            }
        };

        let handler = handler.clone();
        std::thread::spawn(move || {
            if let Err(error) = handle_connection(stream, handler) {
                tracing::warn!("ipc connection: {error}");
            }
        });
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

fn handle_connection(stream: UnixStream, handler: Arc<Handler>) -> Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));

    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;

    let request: Request = match serde_json::from_str(&line) {
        Ok(request) => request,
        Err(error) => {
            let response = Response {
                id: 0,
                ok: false,
                result: Value::Null,
                error: Some(format!("bad request: {error}")),
            };
            return write_response(stream, &response);
        }
    };

    let response = match handler(&request.method, request.params) {
        Ok(result) => Response {
            id: request.id,
            ok: true,
            result,
            error: None,
        },
        Err(error) => Response {
            id: request.id,
            ok: false,
            result: Value::Null,
            error: Some(error.to_string()),
        },
    };

    write_response(stream, &response)
}

fn write_response(mut stream: UnixStream, response: &Response) -> Result<()> {
    let mut payload = serde_json::to_vec(response)?;
    payload.push(b'\n');
    stream.write_all(&payload)?;
    stream.flush()?;
    Ok(())
}
