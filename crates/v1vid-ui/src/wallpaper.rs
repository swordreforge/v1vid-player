//! Windows wallpaper host: parent the iced window behind the desktop icons.
//!
//! Explorer has no public wallpaper-window API. Two layouts are in the wild:
//!
//! * Windows 10 and Windows 11 up to 23H2: `0x052C` makes Progman split the
//!   desktop, the icon view moves into a top-level `WorkerW`, and the window
//!   behind it is the wallpaper host.
//! * Windows 11 24H2 and later: `SHELLDLL_DefView` stays inside `Progman`, the
//!   host is Progman itself, and a child only composites when it is
//!   `WS_EX_LAYERED`. Progman also has `WS_EX_NOREDIRECTIONBITMAP`, so an
//!   OpenGL swapchain would stay black; wgpu's DX12 path is fine.
//!
//! The wall is below the icon view, so it cannot receive input. A low-level
//! mouse hook forwards movement while the desktop is foreground, and forwards
//! clicks/wheel only inside the top strip where the toolbar lives. Clicks
//! elsewhere stay with the icons. This is the same technique as
//! `electron-as-wallpaper` / Wallpaper Engine; it is not a supported API.

use std::ffi::c_void;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromWindow, ScreenToClient,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, FindWindowExW, FindWindowW, GUITHREADINFO, GW_HWNDNEXT,
    GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetClientRect, GetForegroundWindow, GetGUIThreadInfo,
    GetMessageW, GetParent, GetWindow, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId,
    HHOOK, HWND_BOTTOM, IsWindow, IsWindowVisible, LWA_ALPHA, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE,
    PeekMessageW, PostMessageW, PostThreadMessageW, SMTO_NORMAL, SPI_GETDESKWALLPAPER, SW_SHOW,
    SW_SHOWNORMAL, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SendMessageTimeoutW, SetLayeredWindowAttributes,
    SetParent, SetWindowLongPtrW, SetWindowPos, SetWindowsHookExW, ShowWindow,
    SystemParametersInfoW, TranslateMessage, UnhookWindowsHookEx, WH_MOUSE_LL, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_QUIT,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WS_CHILD, WS_CLIPCHILDREN, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{HSTRING, PCWSTR};

/// Undocumented "give me the wallpaper layer" message for Progman.
const SPLIT_MESSAGE: u32 = 0x052C;

/// Logical pixels below the safe inset that count as the toolbar strip.
///
/// The disguised view puts the bar at `safe_inset + 16` with its own padding,
/// so this is deliberately generous; it only decides whether a click is
/// forwarded or left to the desktop icons.
const BAR_REACH: f32 = 96.0;

static TARGET: AtomicIsize = AtomicIsize::new(0);
static BAR: AtomicI32 = AtomicI32::new(0);
static WIDTH: AtomicI32 = AtomicI32::new(0);
static HEIGHT: AtomicI32 = AtomicI32::new(0);
static DRAGGING: AtomicBool = AtomicBool::new(false);

/// `v1vid-ui.exe` has no console, so `eprintln!` goes nowhere. The wallpaper
/// attach result is the one thing that has to survive for debugging.
fn log_line(message: &str) {
    let path = v1vid_core::paths::cache_dir().join("wallpaper.log");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{message}");
    }
    eprintln!("v1vid: {message}");
}

/// Desktop wallpaper as a cached PNG, for software adapters.
///
/// A child window has no per-pixel alpha of its own. Hardware adapters get it
/// from a DirectComposition swap chain, but that path cannot run on the
/// Microsoft Basic Render Driver, so the UI instead paints the wallpaper
/// itself. `rs-shell` (the desktop shell used here) caches its current
/// wallpaper in `wallpaper.bmp`; the Windows transcoded copy and the
/// `SPI_GETDESKWALLPAPER` path are the fallbacks.
pub(crate) fn background_image() -> Option<PathBuf> {
    let source = wallpaper_source()?;
    let target = v1vid_core::paths::cache_dir().join("wallpaper.png");
    let source_time = std::fs::metadata(&source).ok()?.modified().ok();
    let target_time = std::fs::metadata(&target)
        .ok()
        .and_then(|metadata| metadata.modified().ok());

    if target.is_file() && target_time >= source_time {
        return Some(target);
    }

    let bytes = std::fs::read(&source).ok()?;
    let image = image::load_from_memory(&bytes).ok()?;
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).ok()?;
    }
    image
        .save_with_format(&target, image::ImageFormat::Png)
        .ok()?;
    log_line(&format!(
        "wallpaper background: {} -> {}",
        source.display(),
        target.display()
    ));
    Some(target)
}

fn wallpaper_source() -> Option<PathBuf> {
    let shell_cache = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .map(|directory| directory.join("rs-shell").join("wallpaper.bmp"));
    if let Some(path) = shell_cache.filter(|path| path.is_file()) {
        return Some(path);
    }

    let transcoded = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .map(|directory| {
            directory
                .join("Microsoft")
                .join("Windows")
                .join("Themes")
                .join("TranscodedWallpaper")
        });
    if let Some(path) = transcoded.filter(|path| path.is_file()) {
        return Some(path);
    }

    desktop_wallpaper_path()
}

fn desktop_wallpaper_path() -> Option<PathBuf> {
    let mut buffer = [0u16; 260];
    unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buffer.len() as u32,
            Some(buffer.as_mut_ptr().cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .ok()?;
    }

    let length = buffer.iter().position(|&unit| unit == 0)?;
    let path = PathBuf::from(String::from_utf16_lossy(&buffer[..length]));
    path.is_file().then_some(path)
}

/// Keeps the wallpaper attached and the input hook alive. Drop detaches.
pub(crate) struct WallpaperHost {
    hwnd: isize,
    shutdown: Arc<AtomicBool>,
    input: Option<JoinHandle<()>>,
    input_thread: u32,
    watcher: Option<JoinHandle<()>>,
}

impl WallpaperHost {
    /// Updates the clickable toolbar height after the settings page changes it.
    pub(crate) fn set_safe_inset(&self, logical: f32) {
        let hwnd = HWND(self.hwnd as *mut c_void);
        let scale = dpi_scale(hwnd);
        BAR.store(((logical + BAR_REACH) * scale) as i32, Ordering::Relaxed);
    }
}

impl Drop for WallpaperHost {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        if self.input_thread != 0 {
            let _ = unsafe { PostThreadMessageW(self.input_thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
        }
        if let Some(input) = self.input.take() {
            let _ = input.join();
        }
        if let Some(watcher) = self.watcher.take() {
            let _ = watcher.join();
        }

        // Hand the window back before the app closes it, so Explorer does not
        // keep a dead child in its hierarchy.
        let hwnd = HWND(self.hwnd as *mut c_void);
        if unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            let _ = unsafe { SetParent(hwnd, None) };
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
            }
        }
        TARGET.store(0, Ordering::Relaxed);
    }
}

/// Where to attach and how.
struct Host {
    window: HWND,
    /// Insert the wall below this sibling (`None` = bottom of the host).
    insert_after: Option<HWND>,
    /// 24H2+ children of Progman only composite as layered windows.
    layered: bool,
}

/// Attaches the window to the wallpaper layer. `hwnd` is the raw id from iced
/// (the winit window handle on Windows).
pub(crate) fn attach(hwnd: u64, safe_inset: f32) -> Option<WallpaperHost> {
    let hwnd = HWND(hwnd as *mut c_void);
    let host = find_host()?;
    attach_window(hwnd, &host)?;

    let scale = dpi_scale(hwnd);
    BAR.store(((safe_inset + BAR_REACH) * scale) as i32, Ordering::Relaxed);
    update_size(hwnd);
    TARGET.store(hwnd.0 as isize, Ordering::Relaxed);
    DRAGGING.store(false, Ordering::Relaxed);

    let shutdown = Arc::new(AtomicBool::new(false));
    let (input, input_thread) = start_input_hook(shutdown.clone()).unwrap_or((None, 0));
    let watcher = start_watcher(hwnd, host.window, shutdown.clone());

    log_line(&format!(
        "wallpaper attached to {} host (layered={})",
        host_class(host.window).unwrap_or_else(|| "unknown".into()),
        host.layered
    ));

    Some(WallpaperHost {
        hwnd: hwnd.0 as isize,
        shutdown,
        input,
        input_thread,
        watcher,
    })
}

/// Fallback when attaching fails: turn the hidden borderless window into a
/// normal one so the app is usable and the settings page can switch modes.
pub(crate) fn show_as_window(hwnd: u64) {
    const WS_CAPTION: isize = 0x00C0_0000;
    const WS_SYSMENU: isize = 0x0008_0000;

    let hwnd = HWND(hwnd as *mut c_void);
    unsafe {
        let _ = SetParent(hwnd, None);
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let style =
            (style & !(WS_POPUP.0 as isize) & !(WS_CHILD.0 as isize)) | WS_CAPTION | WS_SYSMENU;
        SetWindowLongPtrW(hwnd, GWL_STYLE, style);
        let _ = SetWindowPos(
            hwnd,
            None,
            80,
            80,
            1100,
            720,
            SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED,
        );
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
    }
}

fn find_host() -> Option<Host> {
    unsafe {
        let progman = FindWindowW(&HSTRING::from("Progman"), PCWSTR::null()).ok()?;
        // Asking Progman to split is harmless when it has already happened.
        SendMessageTimeoutW(
            progman,
            SPLIT_MESSAGE,
            WPARAM(0),
            LPARAM(0),
            SMTO_NORMAL,
            1000,
            None,
        );

        let defview = FindWindowExW(
            Some(progman),
            None,
            &HSTRING::from("SHELLDLL_DefView"),
            PCWSTR::null(),
        )
        .ok()
        .or_else(|| {
            FindWindowExW(
                None,
                None,
                &HSTRING::from("SHELLDLL_DefView"),
                PCWSTR::null(),
            )
            .ok()
        });

        if let Some(defview) = defview {
            match GetParent(defview).ok() {
                // 24H2+: the icon view stays in Progman. Prefer the child
                // WorkerW that Explorer puts below it: a normal child composites
                // through it, while a direct Progman child has to be layered,
                // and a layered window cannot use a flip-model DXGI swapchain.
                Some(parent) if parent == progman => {
                    if let Ok(worker) = FindWindowExW(
                        Some(progman),
                        None,
                        &HSTRING::from("WorkerW"),
                        PCWSTR::null(),
                    ) && IsWindowVisible(worker).as_bool()
                        && covers_desktop(worker)
                    {
                        return Some(Host {
                            window: worker,
                            insert_after: None,
                            layered: false,
                        });
                    }
                    return Some(Host {
                        window: progman,
                        insert_after: Some(defview),
                        layered: true,
                    });
                }
                Some(parent) => {
                    // Classic: the icon host is a WorkerW; the wallpaper
                    // WorkerW is the next one in Z-order.
                    if let Some(worker) = worker_after(parent) {
                        return Some(Host {
                            window: worker,
                            insert_after: None,
                            layered: false,
                        });
                    }
                    return Some(Host {
                        window: progman,
                        insert_after: Some(defview),
                        layered: true,
                    });
                }
                None => {
                    return Some(Host {
                        window: progman,
                        insert_after: None,
                        layered: true,
                    });
                }
            }
        }

        // No icon view (yet): use a visible full-screen WorkerW if one exists,
        // otherwise Progman itself.
        if let Some(worker) = first_worker() {
            return Some(Host {
                window: worker,
                insert_after: None,
                layered: false,
            });
        }
        Some(Host {
            window: progman,
            insert_after: None,
            layered: true,
        })
    }
}

fn attach_window(hwnd: HWND, host: &Host) -> Option<()> {
    unsafe {
        // SetParent on a popup does not behave; turn it into a real child.
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let style = (style & !(WS_POPUP.0 as isize)) | WS_CHILD.0 as isize;
        SetWindowLongPtrW(hwnd, GWL_STYLE, style);

        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE)
            | WS_EX_NOACTIVATE.0 as isize
            | WS_EX_TOOLWINDOW.0 as isize
            | if host.layered {
                WS_EX_LAYERED.0 as isize
            } else {
                0
            };
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
        if host.layered {
            // A layered child needs an opaque alpha; 255 keeps the UI visible.
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
            let host_style = GetWindowLongPtrW(host.window, GWL_STYLE);
            SetWindowLongPtrW(
                host.window,
                GWL_STYLE,
                host_style | WS_CLIPCHILDREN.0 as isize,
            );
        }

        // The previous parent is NULL for a top-level window, which makes the
        // generated wrapper report an error even when the call succeeded, so
        // verify with GetParent instead of trusting the result.
        let _ = SetParent(hwnd, Some(host.window));
        if GetParent(hwnd).ok() != Some(host.window) {
            log_line("wallpaper SetParent failed");
            return None;
        }

        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
        let mut origin = POINT {
            x: info.rcMonitor.left,
            y: info.rcMonitor.top,
        };
        let _ = ScreenToClient(host.window, &mut origin);
        let width = info.rcMonitor.right - info.rcMonitor.left;
        let height = info.rcMonitor.bottom - info.rcMonitor.top;

        SetWindowPos(
            hwnd,
            Some(host.insert_after.unwrap_or(HWND_BOTTOM)),
            origin.x,
            origin.y,
            width,
            height,
            SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED,
        )
        .ok()?;
        let _ = ShowWindow(hwnd, SW_SHOW);
    }
    Some(())
}

/// The next visible `WorkerW` after `after` in Z-order.
unsafe fn worker_after(after: HWND) -> Option<HWND> {
    let mut current = unsafe { GetWindow(after, GW_HWNDNEXT) }.ok();
    while let Some(window) = current {
        if unsafe { class_name(window) }.as_deref() == Some("WorkerW")
            && unsafe { IsWindowVisible(window) }.as_bool()
            && unsafe { covers_desktop(window) }
        {
            return Some(window);
        }
        current = unsafe { GetWindow(window, GW_HWNDNEXT) }.ok();
    }
    None
}

/// Explorer keeps tiny hidden `WorkerW` leftovers around; only a window that
/// spans most of a display can host the wall.
unsafe fn covers_desktop(hwnd: HWND) -> bool {
    let mut rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
        return false;
    }
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    width >= 640 && height >= 480
}

unsafe fn first_worker() -> Option<HWND> {
    let mut current =
        unsafe { FindWindowExW(None, None, &HSTRING::from("WorkerW"), PCWSTR::null()) }.ok();
    while let Some(window) = current {
        if unsafe { IsWindowVisible(window) }.as_bool() {
            return Some(window);
        }
        current = unsafe {
            FindWindowExW(
                None,
                Some(window),
                &HSTRING::from("WorkerW"),
                PCWSTR::null(),
            )
        }
        .ok();
    }
    None
}

unsafe fn class_name(hwnd: HWND) -> Option<String> {
    let mut buffer = [0u16; 64];
    let length = unsafe { GetClassNameW(hwnd, &mut buffer) };
    (length > 0).then(|| String::from_utf16_lossy(&buffer[..length as usize]))
}

fn host_class(hwnd: HWND) -> Option<String> {
    unsafe { class_name(hwnd) }
}

fn dpi_scale(hwnd: HWND) -> f32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
}

fn update_size(hwnd: HWND) {
    let mut rect = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut rect) }.is_ok() {
        WIDTH.store(rect.right - rect.left, Ordering::Relaxed);
        HEIGHT.store(rect.bottom - rect.top, Ordering::Relaxed);
    }
}

fn start_watcher(hwnd: HWND, host: HWND, shutdown: Arc<AtomicBool>) -> Option<JoinHandle<()>> {
    let hwnd_raw = hwnd.0 as isize;
    let host_raw = host.0 as isize;
    thread::Builder::new()
        .name("v1vid-wallpaper-watch".into())
        .spawn(move || {
            while !shutdown.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_secs(1));
                let hwnd = HWND(hwnd_raw as *mut c_void);
                if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
                    // Explorer destroys the host and its children together.
                    break;
                }
                update_size(hwnd);
                let host = HWND(host_raw as *mut c_void);
                if unsafe { GetParent(hwnd) }.ok() != Some(host)
                    && let Some(next) = find_host()
                {
                    let _ = attach_window(hwnd, &next);
                }
            }
        })
        .ok()
}

fn start_input_hook(shutdown: Arc<AtomicBool>) -> Option<(Option<JoinHandle<()>>, u32)> {
    let (sender, receiver) = mpsc::sync_channel(1);
    let join = thread::Builder::new()
        .name("v1vid-wallpaper-input".into())
        .spawn(move || {
            let module = unsafe { GetModuleHandleW(PCWSTR::null()) }.ok();
            let hook: HHOOK = match unsafe {
                SetWindowsHookExW(
                    WH_MOUSE_LL,
                    Some(mouse_hook),
                    module.map(|module| HINSTANCE(module.0)),
                    0,
                )
            } {
                Ok(hook) => hook,
                Err(error) => {
                    log_line(&format!("wallpaper input hook: {error}"));
                    return;
                }
            };
            // Force the thread message queue to exist before publishing the
            // id; `Drop` posts WM_QUIT to it.
            let mut queue_message = MSG::default();
            let _ = unsafe { PeekMessageW(&mut queue_message, None, 0, 0, PM_NOREMOVE) };
            let _ = sender.send(unsafe { GetCurrentThreadId() });

            let mut message = MSG::default();
            while !shutdown.load(Ordering::Relaxed)
                && unsafe { GetMessageW(&mut message, None, 0, 0) }.0 != 0
            {
                unsafe {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            let _ = unsafe { UnhookWindowsHookEx(hook) };
        })
        .ok()?;

    let id = receiver.recv_timeout(Duration::from_secs(2)).ok()?;
    Some((Some(join), id))
}

unsafe extern "system" fn mouse_hook(n_code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if n_code < 0 {
        return unsafe { CallNextHookEx(None, n_code, wparam, lparam) };
    }

    let raw = TARGET.load(Ordering::Relaxed);
    if raw == 0 {
        return unsafe { CallNextHookEx(None, n_code, wparam, lparam) };
    }
    let target = HWND(raw as *mut c_void);
    let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
    let message = (wparam.0 & 0xFFFF) as u32;

    // Once the UI thread captures the mouse, real messages already reach it;
    // forwarding them again would move the UI twice. `GetCapture` is
    // per-thread, so ask the target's thread instead.
    if target_captures(target) {
        return unsafe { CallNextHookEx(None, n_code, wparam, lparam) };
    }

    let mut point = info.pt;
    let _ = unsafe { ScreenToClient(target, &mut point) };
    let width = WIDTH.load(Ordering::Relaxed);
    let height = HEIGHT.load(Ordering::Relaxed);
    let inside = point.x >= 0 && point.y >= 0 && point.x < width && point.y < height;
    let in_bar = point.y < BAR.load(Ordering::Relaxed);

    match message {
        WM_MOUSEMOVE if desktop_focused() && inside => {
            let _ = unsafe { PostMessageW(Some(target), WM_MOUSEMOVE, WPARAM(0), pack(point)) };
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN
            if desktop_focused() && in_bar && inside =>
        {
            DRAGGING.store(true, Ordering::Relaxed);
            let keys = match message {
                WM_LBUTTONDOWN => 0x0001, // MK_LBUTTON
                WM_RBUTTONDOWN => 0x0002,
                _ => 0x0010,
            };
            let _ = unsafe { PostMessageW(Some(target), message, WPARAM(keys), pack(point)) };
            return LRESULT(1);
        }
        WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP if DRAGGING.load(Ordering::Relaxed) => {
            DRAGGING.store(false, Ordering::Relaxed);
            let _ = unsafe { PostMessageW(Some(target), message, WPARAM(0), pack(point)) };
            return LRESULT(1);
        }
        WM_MOUSEWHEEL if desktop_focused() && in_bar && inside => {
            let delta = ((info.mouseData >> 16) as u16) as u32;
            let wheel = WPARAM(((delta & 0xFFFF) << 16) as usize);
            // This message carries screen coordinates.
            let screen = pack(info.pt);
            let _ = unsafe { PostMessageW(Some(target), WM_MOUSEWHEEL, wheel, screen) };
            return LRESULT(1);
        }
        _ => {}
    }

    unsafe { CallNextHookEx(None, n_code, wparam, lparam) }
}

/// Whether the UI thread currently holds mouse capture on `target`.
fn target_captures(target: HWND) -> bool {
    unsafe {
        let thread = GetWindowThreadProcessId(target, None);
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if GetGUIThreadInfo(thread, &mut info).is_err() {
            return false;
        }
        info.hwndCapture == target
    }
}

fn desktop_focused() -> bool {
    let foreground = unsafe { GetForegroundWindow() };
    matches!(
        unsafe { class_name(foreground) }.as_deref(),
        Some("Progman" | "WorkerW" | "SHELLDLL_DefView" | "SysListView32")
    )
}

fn pack(point: POINT) -> LPARAM {
    let x = (point.x as u16) as u32;
    let y = (point.y as u16) as u32;
    LPARAM(((y << 16) | x) as isize)
}
