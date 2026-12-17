//! Per-user names for the Windows control channel and the daemon lock.
//!
//! The pipe namespace is global, so a bare `v1vid` name would make two
//! logged-in accounts collide. The SID is unique per account and cannot be
//! renamed; the account name is only a fallback when the token lookup fails.
//! The pipe itself inherits the creating token's default DACL, which grants the
//! user and SYSTEM, so the name is a collision guard rather than the security
//! boundary.

use std::ffi::c_void;
use std::sync::OnceLock;

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HLOCAL, LocalFree,
};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess, OpenProcessToken};
use windows::core::{PCWSTR, PWSTR};

/// The named pipe the daemon serves and every client connects to.
pub fn pipe_name() -> String {
    format!(r"\\.\pipe\v1vid-{}", scope())
}

/// A `Local\` mutex that lets only one daemon copy run.
pub fn daemon_mutex_name() -> String {
    format!(r"Local\v1vid-daemon-{}", scope())
}

/// Keeps the daemon mutex alive for as long as it is held.
pub struct InstanceGuard(HANDLE);

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Claims the daemon mutex; `None` means another daemon already owns it.
pub fn claim_daemon() -> crate::Result<Option<InstanceGuard>> {
    let name = wide(&daemon_mutex_name());
    let handle = unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) }
        .map_err(|error| crate::Error::Other(format!("create the daemon mutex: {error}")))?;
    // CreateMutexW succeeds for both a fresh and an existing object, so the
    // thread's last error is what distinguishes "we own it" from "someone
    // else does".
    let existing = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if existing {
        unsafe {
            let _ = CloseHandle(handle);
        }
        return Ok(None);
    }
    Ok(Some(InstanceGuard(handle)))
}

fn scope() -> &'static str {
    static SCOPE: OnceLock<String> = OnceLock::new();
    SCOPE
        .get_or_init(|| sid_string().unwrap_or_else(user_name))
        .as_str()
}

fn sid_string() -> Option<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;

        let mut size = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut size);
        if size == 0 {
            let _ = CloseHandle(token);
            return None;
        }

        let mut buffer = vec![0u8; size as usize];
        let info = GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr() as *mut c_void),
            size,
            &mut size,
        );
        let _ = CloseHandle(token);
        info.ok()?;

        let user = &*(buffer.as_ptr() as *const TOKEN_USER);
        let mut raw = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut raw).ok()?;
        if raw.is_null() {
            return None;
        }
        let text = raw.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(raw.0 as *mut c_void)));
        text.filter(|value| !value.is_empty())
    }
}

fn user_name() -> String {
    std::env::var("USERNAME")
        .ok()
        .map(|name| {
            name.chars()
                .map(|ch| {
                    if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
                        ch
                    } else {
                        '_'
                    }
                })
                .collect::<String>()
        })
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "user".into())
}

pub(crate) fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}
