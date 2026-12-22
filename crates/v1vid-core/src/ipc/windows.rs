//! Windows IPC over a per-user named pipe.
//!
//! Mirrors `ipc/unix.rs`: one newline-terminated JSON request per connection,
//! one newline-terminated response. The pipe is byte-mode and message framing
//! comes from the newline, so a client that writes the request in pieces still
//! works.
//!
//! Reads poll `PeekNamedPipe` against a deadline instead of using overlapped
//! I/O, which keeps the transport synchronous and still gives the client the
//! same timeout behaviour as the Unix socket.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde_json::Value;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, GENERIC_READ,
    GENERIC_WRITE, HANDLE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE, FlushFileBuffers, OPEN_EXISTING,
    PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT, PeekNamedPipe,
    WaitNamedPipeW,
};
use windows::core::{Error as WinError, HRESULT, PCWSTR};

use crate::error::{Error, Result};
use crate::ipc::pool::{WorkerPool, worker_count};
use crate::ipc::protocol::{
    BINARY_HEADER_LEN, BINARY_MAGIC, MAX_MESSAGE, RawResponse, Reply, Request, Response,
    decode_binary_header, decode_json_result, decode_response, encode_binary_header,
};
use crate::platform::windows::identity;

const BUFFER_SIZE: u32 = 64 * 1024;

pub fn request(method: &str, params: Value) -> Result<Value> {
    request_with_timeout(method, params, Duration::from_secs(15))
}

pub fn request_with_timeout<T: DeserializeOwned>(
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<T> {
    let handle = connect(&identity::pipe_name(), timeout)?;
    let result = exchange(handle, method, params, timeout);
    unsafe {
        let _ = CloseHandle(handle);
    }
    result
}

pub(crate) fn request_raw_with_timeout(
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<RawResponse> {
    let handle = connect(&identity::pipe_name(), timeout)?;
    let result = exchange_raw(handle, method, params, timeout);
    unsafe {
        let _ = CloseHandle(handle);
    }
    result
}

fn write_request(handle: HANDLE, method: &str, params: Value) -> Result<()> {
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
    write_all(handle, &payload)
}

fn exchange<T: DeserializeOwned>(
    handle: HANDLE,
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<T> {
    write_request(handle, method, params)?;

    let line = read_line(handle, timeout)?;
    if line.is_empty() {
        return Err(Error::Ipc("empty response from daemon".into()));
    }

    decode_response(&line)
}

fn exchange_raw(
    handle: HANDLE,
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<RawResponse> {
    write_request(handle, method, params)?;
    read_raw_response(handle, timeout)
}

fn connect(name: &str, timeout: Duration) -> Result<HANDLE> {
    let wide = identity::wide(name);
    let deadline = Instant::now() + timeout;

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let millis = remaining.as_millis().min(u32::MAX as u128) as u32;

        if unsafe { WaitNamedPipeW(PCWSTR(wide.as_ptr()), millis) }.as_bool() {
            match unsafe {
                CreateFileW(
                    PCWSTR(wide.as_ptr()),
                    GENERIC_READ.0 | GENERIC_WRITE.0,
                    FILE_SHARE_NONE,
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )
            } {
                Ok(handle) => return Ok(handle),
                // Another client took the instance; wait for the next one.
                Err(error) if error.code() == HRESULT::from_win32(ERROR_PIPE_BUSY.0) => {}
                Err(error) => return Err(Error::Ipc(format!("open {name}: {error}"))),
            }
        } else {
            let error = WinError::from_thread();
            if error.code() == HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0) {
                return Err(Error::Ipc(format!(
                    "{name}: the v1vid daemon is not running"
                )));
            }
        }

        if Instant::now() >= deadline {
            return Err(Error::Ipc(format!(
                "{name}: timed out waiting for the daemon"
            )));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

type Handler = dyn Fn(&str, Value) -> Result<Reply> + Send + Sync;

pub fn serve<F>(handler: F) -> Result<()>
where
    F: Fn(&str, Value) -> Result<Reply> + Send + Sync + 'static,
{
    let wide = identity::wide(&identity::pipe_name());
    let handler: Arc<Handler> = Arc::new(handler);
    let pool = WorkerPool::new("v1vid-ipc", worker_count(), move |raw: usize| {
        let handle = HANDLE(raw as *mut std::ffi::c_void);
        let result = handle_connection(handle, handler.as_ref());
        unsafe {
            let _ = DisconnectNamedPipe(handle);
            let _ = CloseHandle(handle);
        }
        if let Err(error) = result {
            tracing::warn!("ipc connection: {error}");
        }
    })
    .ok_or_else(|| Error::Ipc("could not start IPC workers".into()))?;

    loop {
        let handle = match create_instance(&wide) {
            Ok(handle) => handle,
            Err(error) => {
                // Resource pressure can make instance creation fail
                // transiently; keep the server alive and retry shortly.
                tracing::warn!("ipc create instance: {error}");
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
        };
        match unsafe { ConnectNamedPipe(handle, None) } {
            Ok(()) => {}
            // A client can connect between CreateNamedPipe and ConnectNamedPipe;
            // Windows reports that race as an error although the pipe is up.
            Err(error) if error.code() == HRESULT::from_win32(ERROR_PIPE_CONNECTED.0) => {}
            Err(error) => {
                unsafe {
                    let _ = CloseHandle(handle);
                }
                tracing::warn!("ipc connect: {error}");
                continue;
            }
        }

        // The instance moves to exactly one worker and is closed there, so the
        // raw handle is sound to carry across; `HANDLE` itself is not `Send`.
        pool.submit(handle.0 as usize);
    }
}

fn create_instance(wide: &[u16]) -> Result<HANDLE> {
    let handle = unsafe {
        CreateNamedPipeW(
            PCWSTR(wide.as_ptr()),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            BUFFER_SIZE,
            BUFFER_SIZE,
            0,
            None,
        )
    };
    if handle.is_invalid() {
        return Err(Error::Ipc(format!(
            "create the control pipe: {}",
            WinError::from_thread()
        )));
    }
    Ok(handle)
}

fn handle_connection(handle: HANDLE, handler: &Handler) -> Result<()> {
    let line = read_line(handle, Duration::from_secs(30))?;
    let request: Request = match serde_json::from_slice(&line) {
        Ok(request) => request,
        Err(error) => {
            return write_response(handle, &Response::error(0, format!("bad request: {error}")));
        }
    };

    let response = match handler(&request.method, request.params) {
        Ok(result) => Response::ok(request.id, result),
        Err(error) => Response::error(request.id, error.to_string()),
    };
    write_response(handle, &response)
}

fn write_response(handle: HANDLE, response: &Response) -> Result<()> {
    match &response.result {
        Reply::Binary {
            format,
            schema,
            payload,
        } => {
            let header = encode_binary_header(*format, *schema, payload.len())?;
            write_all(handle, &header)?;
            write_all(handle, payload)?;
        }
        _ => {
            let mut payload = serde_json::to_vec(response)?;
            payload.push(b'\n');
            write_all(handle, &payload)?;
        }
    }
    // Wait until the client has read the response before the instance is
    // disconnected, otherwise a short reply can be lost with the pipe.
    unsafe { FlushFileBuffers(handle) }.map_err(|error| Error::Ipc(format!("flush: {error}")))
}

fn write_all(handle: HANDLE, payload: &[u8]) -> Result<()> {
    let mut offset = 0usize;
    while offset < payload.len() {
        let mut written = 0u32;
        unsafe { WriteFile(handle, Some(&payload[offset..]), Some(&mut written), None) }
            .map_err(|error| Error::Ipc(format!("write: {error}")))?;
        if written == 0 {
            return Err(Error::Ipc("the daemon closed the pipe".into()));
        }
        offset += written as usize;
    }
    Ok(())
}

fn read_line(handle: HANDLE, timeout: Duration) -> Result<Vec<u8>> {
    let deadline = Instant::now() + timeout;
    let mut line = Vec::new();
    let mut chunk = [0u8; 4096];

    loop {
        if let Some(end) = line.iter().position(|byte| *byte == b'\n') {
            line.truncate(end);
            return Ok(line);
        }

        let mut available = 0u32;
        unsafe { PeekNamedPipe(handle, None, 0, None, Some(&mut available), None) }
            .map_err(|error| Error::Ipc(format!("peek: {error}")))?;

        if available == 0 {
            if Instant::now() >= deadline {
                return Err(Error::Ipc("timed out waiting for the daemon".into()));
            }
            std::thread::sleep(Duration::from_millis(5));
            continue;
        }

        let take = (available as usize).min(chunk.len());
        let mut read = 0u32;
        unsafe { ReadFile(handle, Some(&mut chunk[..take]), Some(&mut read), None) }
            .map_err(|error| Error::Ipc(format!("read: {error}")))?;
        if read == 0 {
            return Err(Error::Ipc("the daemon closed the pipe".into()));
        }
        line.extend_from_slice(&chunk[..read as usize]);
        if line.len() > MAX_MESSAGE {
            return Err(Error::MessageTooLarge);
        }
    }
}

struct PipeReader {
    handle: HANDLE,
    deadline: Instant,
    pending: Vec<u8>,
}

impl PipeReader {
    fn new(handle: HANDLE, timeout: Duration) -> Self {
        Self {
            handle,
            deadline: Instant::now() + timeout,
            pending: Vec::new(),
        }
    }

    fn fill_at_least(&mut self, needed: usize) -> Result<()> {
        while self.pending.len() < needed {
            if self.pending.len() > MAX_MESSAGE {
                return Err(Error::MessageTooLarge);
            }
            let mut available = 0u32;
            unsafe { PeekNamedPipe(self.handle, None, 0, None, Some(&mut available), None) }
                .map_err(|error| Error::Ipc(format!("peek: {error}")))?;

            if available == 0 {
                if Instant::now() >= self.deadline {
                    return Err(Error::Ipc("timed out waiting for the daemon".into()));
                }
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }

            let take = (available as usize).min(4096);
            let mut chunk = [0u8; 4096];
            let mut read = 0u32;
            unsafe { ReadFile(self.handle, Some(&mut chunk[..take]), Some(&mut read), None) }
                .map_err(|error| Error::Ipc(format!("read: {error}")))?;
            if read == 0 {
                return Err(Error::Ipc("the daemon closed the pipe".into()));
            }
            self.pending.extend_from_slice(&chunk[..read as usize]);
            if self.pending.len() > MAX_MESSAGE {
                return Err(Error::MessageTooLarge);
            }
        }
        Ok(())
    }

    fn first_byte(&mut self) -> Result<u8> {
        self.fill_at_least(1)?;
        self.pending
            .first()
            .copied()
            .ok_or_else(|| Error::Ipc("empty response from daemon".into()))
    }

    fn read_exact_bytes(&mut self, out: &mut [u8]) -> Result<()> {
        self.fill_at_least(out.len())?;
        out.copy_from_slice(&self.pending[..out.len()]);
        self.pending.drain(..out.len());
        Ok(())
    }

    fn read_line(&mut self) -> Result<Vec<u8>> {
        loop {
            if let Some(end) = self.pending.iter().position(|byte| *byte == b'\n') {
                return Ok(self.pending.drain(..=end).collect());
            }
            self.fill_at_least(self.pending.len() + 1)?;
        }
    }
}

fn read_raw_response(handle: HANDLE, timeout: Duration) -> Result<RawResponse> {
    let mut reader = PipeReader::new(handle, timeout);
    let first = reader.first_byte()?;
    if first == b'{' {
        let line = reader.read_line()?;
        return decode_json_result(&line).map(RawResponse::Json);
    }
    if first == BINARY_MAGIC[0] {
        let mut header = [0u8; BINARY_HEADER_LEN];
        reader.read_exact_bytes(&mut header)?;
        let (format, schema, length) = decode_binary_header(&header)?;
        let mut payload = vec![0u8; length];
        reader.read_exact_bytes(&mut payload)?;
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
