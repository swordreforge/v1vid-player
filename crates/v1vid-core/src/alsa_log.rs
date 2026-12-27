//! Process-wide capture for libasound diagnostics.
//!
//! libasound writes probe failures straight to stderr from its default error
//! handler. During hotplug or output switching a stale card index produces a
//! burst of identical `confmisc.c ... Cannot get card index for N` lines with
//! no context. Installing a handler once before the first mixer call routes
//! those messages through `tracing`, downgrades ALSA errors to trace, and
//! keeps one line per identical message in a burst.

use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::{Mutex, Once, OnceLock};
use std::time::{Duration, Instant};

/// Repeated identical messages inside this window are one log line.
const DEDUP_WINDOW: Duration = Duration::from_secs(5);
/// Bound on tracked keys; stale entries are pruned on every message.
const MAX_KEYS: usize = 64;
/// Longest formatted ALSA message kept; longer text is truncated.
const MESSAGE_LIMIT: usize = 512;

const SND_LOG_ERROR: c_int = 1;
const SND_LOG_WARN: c_int = 2;
const SND_LOG_INFO: c_int = 3;

static INSTALL: Once = Once::new();
static DEDUP: OnceLock<Mutex<Dedup>> = OnceLock::new();

/// Installs the ALSA handler once. Safe to call before every mixer operation.
pub(crate) fn install() {
    INSTALL.call_once(|| unsafe {
        let log_handler = libc::dlsym(std::ptr::null_mut(), c"snd_lib_log_set_handler".as_ptr());
        if !log_handler.is_null() {
            // libasound >= 1.2.15 passes a va_list, so `vsnprintf` can expand
            // the message without defining a variadic function in Rust.
            let set: unsafe extern "C" fn(NewLogHandler) = std::mem::transmute::<
                *mut c_void,
                unsafe extern "C" fn(NewLogHandler),
            >(log_handler);
            set(new_handler);
            return;
        }

        let error_handler =
            libc::dlsym(std::ptr::null_mut(), c"snd_lib_error_set_handler".as_ptr());
        if !error_handler.is_null() {
            let set: unsafe extern "C" fn(LegacyErrorHandler) -> c_int = std::mem::transmute::<
                *mut c_void,
                unsafe extern "C" fn(LegacyErrorHandler) -> c_int,
            >(
                error_handler
            );
            set(legacy_handler);
        }
    });
}

type NewLogHandler = unsafe extern "C" fn(
    priority: c_int,
    interface: c_int,
    file: *const c_char,
    line: c_int,
    function: *const c_char,
    errcode: c_int,
    format: *const c_char,
    args: *mut c_void,
);

unsafe extern "C" {
    fn vsnprintf(
        buffer: *mut c_char,
        len: usize,
        format: *const c_char,
        args: *mut c_void,
    ) -> c_int;
}

unsafe extern "C" fn new_handler(
    priority: c_int,
    _interface: c_int,
    file: *const c_char,
    line: c_int,
    function: *const c_char,
    errcode: c_int,
    format: *const c_char,
    args: *mut c_void,
) {
    let message = unsafe { expand_message(format, args) };
    report(priority, file, line, function, errcode, &message);
}

type LegacyErrorHandler =
    unsafe extern "C" fn(*const c_char, c_int, *const c_char, c_int, *const c_char);

/// Pre-1.2.15 callback. The C prototype is variadic; ignoring the extra
/// arguments is ABI-safe on our targets, and the format template still names
/// the failure. Newer libasound uses [`new_handler`] above.
unsafe extern "C" fn legacy_handler(
    file: *const c_char,
    line: c_int,
    function: *const c_char,
    errcode: c_int,
    format: *const c_char,
) {
    let message = unsafe { c_string(format) };
    report(SND_LOG_ERROR, file, line, function, errcode, &message);
}

unsafe fn expand_message(format: *const c_char, args: *mut c_void) -> String {
    if format.is_null() || args.is_null() {
        return unsafe { c_string(format) };
    }
    let mut buffer = [0u8; MESSAGE_LIMIT];
    let written = unsafe {
        vsnprintf(
            buffer.as_mut_ptr().cast::<c_char>(),
            buffer.len(),
            format,
            args,
        )
    };
    if written <= 0 {
        return unsafe { c_string(format) };
    }
    let len = (written as usize).min(buffer.len() - 1);
    String::from_utf8_lossy(&buffer[..len]).into_owned()
}

unsafe fn c_string(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

fn report(
    priority: c_int,
    file: *const c_char,
    line: c_int,
    function: *const c_char,
    errcode: c_int,
    message: &str,
) {
    let file = unsafe { c_string(file) };
    let function = unsafe { c_string(function) };
    let line = format_alsa_line(&file, line, &function, errcode, message);
    let key = format!("{file}:{function}:{message}");

    let now = Instant::now();
    let allowed = {
        let dedup = DEDUP.get_or_init(|| Mutex::new(Dedup::new()));
        let mut guard = dedup.lock().unwrap_or_else(|poison| poison.into_inner());
        guard.allow(&key, now)
    };
    if !allowed {
        return;
    }

    if priority <= SND_LOG_WARN {
        tracing::trace!("{line}");
    } else if priority == SND_LOG_INFO {
        tracing::info!("{line}");
    } else {
        tracing::debug!("{line}");
    }
}

fn format_alsa_line(
    file: &str,
    line: c_int,
    function: &str,
    errcode: c_int,
    message: &str,
) -> String {
    let detail = message.replace(['\r', '\n'], " ");
    let detail = detail.trim();
    let error = if errcode != 0 {
        format!(" [errno {errcode}]")
    } else {
        String::new()
    };
    if detail.is_empty() {
        format!("ALSA lib {file}:{line} ({function}){error}")
    } else {
        format!("ALSA lib {file}:{line} ({function}): {detail}{error}")
    }
}

struct Dedup {
    recent: HashMap<String, Instant>,
}

impl Dedup {
    fn new() -> Self {
        Self {
            recent: HashMap::new(),
        }
    }

    fn allow(&mut self, key: &str, now: Instant) -> bool {
        self.recent
            .retain(|_, stamp| now.saturating_duration_since(*stamp) < DEDUP_WINDOW);
        if self.recent.contains_key(key) {
            return false;
        }
        if self.recent.len() >= MAX_KEYS
            && let Some((oldest, _)) = self.recent.iter().min_by_key(|(_, stamp)| **stamp)
        {
            let oldest = oldest.clone();
            self.recent.remove(&oldest);
        }
        self.recent.insert(key.to_string(), now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_messages_collapse_within_a_burst() {
        let mut dedup = Dedup::new();
        let start = Instant::now();
        let burst = "confmisc.c:snd_config_get_card:Cannot get card index for 1";

        assert!(dedup.allow(burst, start));
        assert!(!dedup.allow(burst, start + Duration::from_millis(10)));
        assert!(!dedup.allow(burst, start + DEDUP_WINDOW - Duration::from_millis(1)));
        assert!(dedup.allow(burst, start + DEDUP_WINDOW));
        assert!(dedup.allow(
            "confmisc.c:snd_config_get_card:Cannot get card index for 2",
            start + Duration::from_millis(20)
        ));
    }

    #[test]
    fn alsa_lines_are_single_line_diagnostics() {
        let line = format_alsa_line(
            "confmisc.c",
            165,
            "snd_config_get_card",
            0,
            "Cannot get card index for 1\n",
        );
        assert_eq!(
            line,
            "ALSA lib confmisc.c:165 (snd_config_get_card): Cannot get card index for 1"
        );
        let empty = format_alsa_line("confmisc.c", 165, "snd_config_get_card", 0, "");
        assert_eq!(empty, "ALSA lib confmisc.c:165 (snd_config_get_card)");
        let with_err = format_alsa_line("control.c", 10, "snd_ctl_open", -2, "No such file");
        assert_eq!(
            with_err,
            "ALSA lib control.c:10 (snd_ctl_open): No such file [errno -2]"
        );
    }

    #[test]
    fn stale_card_probe_uses_the_installed_handler() {
        install();
        // A missing card index makes ALSA emit the confmisc error this module
        // catches; with no tracing subscriber the handler stays silent, and the
        // point here is that it returns an error instead of aborting.
        let mixer = alsa::mixer::Mixer::new("hw:1023", false);
        assert!(mixer.is_err());
    }
}
