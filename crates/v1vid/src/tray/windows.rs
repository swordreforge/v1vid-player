//! Windows tray: `Shell_NotifyIconW` on a hidden top-level window.
//!
//! The window is hidden rather than message-only because `TaskbarCreated` is a
//! broadcast, and message-only windows do not receive broadcasts. The daemon
//! owns the icon, not the UI child. The window thread only mutates the shared
//! `DesiredState` and enqueues transport actions; a worker thread owns the
//! engine handle so a slow dispatch can never stall the message loop.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetMessageW, HICON, IDI_APPLICATION, LoadIconW, MF_CHECKED,
    MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, PostMessageW, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, SetForegroundWindow, SetTimer, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TrackPopupMenu, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_COMMAND,
    WM_DESTROY, WM_LBUTTONDBLCLK, WM_NULL, WM_RBUTTONUP, WM_TIMER, WNDCLASSW,
};
use windows::core::{HSTRING, PCWSTR};

use v1vid_core::engine::Engine;
use v1vid_core::paths;
use v1vid_core::supervisor::{DesiredState, UiSurface, save_state, toggle_main_window};

use super::status;

const WM_TRAY: u32 = WM_APP + 1;
const WM_TRAY_TIP: u32 = WM_APP + 2;
const ID_MAIN: usize = 1;
const ID_QUIT: usize = 2;
const ID_PLAY_PAUSE: usize = 3;
const ID_PREVIOUS: usize = 4;
const ID_NEXT: usize = 5;
const TIMER_ID: usize = 1;

struct Context {
    desired: Arc<Mutex<DesiredState>>,
    state_path: PathBuf,
    shutdown: Arc<AtomicBool>,
    icon: HICON,
    taskbar_created: u32,
    playback: Option<Playback>,
}

/// The engine half of the tray. The message loop keeps only this handle and
/// enqueues; the worker thread it points at is the only caller of `dispatch`.
struct Playback {
    commands: SyncSender<TrayAction>,
    snapshot: Arc<Mutex<Snapshot>>,
}

#[derive(Debug, Clone, Copy)]
enum TrayAction {
    PlayPause,
    Previous,
    Next,
}

#[derive(Clone, Default)]
struct Snapshot {
    status: String,
    has_track: bool,
    tip: String,
}

thread_local! {
    static CONTEXT: RefCell<Option<Context>> = const { RefCell::new(None) };
}

/// Owns the tray window and its thread. Dropping it posts `WM_CLOSE` and joins
/// the message loop.
pub struct TrayHandle {
    hwnd: HWND,
    join: Option<std::thread::JoinHandle<()>>,
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        let _ = unsafe { PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

pub fn spawn(
    desired: Arc<Mutex<DesiredState>>,
    shutdown: Arc<AtomicBool>,
    engine: Arc<Engine>,
) -> Option<TrayHandle> {
    let (ready_tx, ready_rx) = sync_channel(1);
    let join = std::thread::Builder::new()
        .name("v1vid-tray".into())
        .spawn(move || {
            if let Err(error) = run(desired, shutdown, engine, ready_tx) {
                tracing::warn!("windows tray: {error}");
            }
        })
        .ok()?;

    // Wait for the window so the handle can close it on shutdown. The raw
    // pointer goes through the channel as isize; HWND is not Send.
    let raw = ready_rx.recv_timeout(Duration::from_secs(5)).ok()?;
    Some(TrayHandle {
        hwnd: HWND(raw as *mut _),
        join: Some(join),
    })
}

fn run(
    desired: Arc<Mutex<DesiredState>>,
    shutdown: Arc<AtomicBool>,
    engine: Arc<Engine>,
    ready: SyncSender<isize>,
) -> anyhow::Result<()> {
    let module = unsafe { GetModuleHandleW(PCWSTR::null()) }?;
    let instance = HINSTANCE(module.0);
    let icon = unsafe { LoadIconW(None, IDI_APPLICATION) }?;
    let taskbar_created = unsafe { RegisterWindowMessageW(&HSTRING::from("TaskbarCreated")) };
    let class_name = HSTRING::from("v1vid-tray-window");

    CONTEXT.with(|slot| {
        *slot.borrow_mut() = Some(Context {
            desired,
            state_path: paths::state_path(),
            shutdown: shutdown.clone(),
            icon,
            taskbar_created,
            playback: None,
        });
    });

    let window_class = WNDCLASSW {
        lpfnWndProc: Some(wndproc),
        hInstance: instance,
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };

    if unsafe { RegisterClassW(&window_class) } == 0 {
        CONTEXT.with(|slot| *slot.borrow_mut() = None);
        anyhow::bail!("RegisterClassW failed");
    }

    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            &class_name,
            &class_name,
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )
    }?;

    if add_icon(hwnd, icon) {
        tracing::info!("tray icon registered");
    } else {
        tracing::warn!("Shell_NotifyIcon add failed");
    }
    unsafe { SetTimer(Some(hwnd), TIMER_ID, 500, None) };

    let playback = start_worker(engine, hwnd);
    CONTEXT.with(|slot| {
        if let Some(context) = slot.borrow_mut().as_mut() {
            context.playback = Some(playback);
        }
    });

    let _ = ready.send(hwnd.0 as isize);

    let mut message = MSG::default();
    loop {
        let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
        if result.0 <= 0 {
            if result.0 == -1 {
                tracing::warn!("tray GetMessageW failed");
            }
            break;
        }
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }

    remove_icon(hwnd);
    CONTEXT.with(|slot| *slot.borrow_mut() = None);
    Ok(())
}

/// Starts the thread that owns the engine handle. It polls `player.state` once
/// a second so the tooltip follows changes made from the UI or `ctl`, not only
/// from this menu.
fn start_worker(engine: Arc<Engine>, hwnd: HWND) -> Playback {
    let snapshot = Arc::new(Mutex::new(Snapshot::default()));
    let (commands, receiver) = sync_channel(8);
    let shared = snapshot.clone();
    let raw = hwnd.0 as isize;

    let _ = std::thread::Builder::new()
        .name("v1vid-tray-engine".into())
        .spawn(move || {
            let hwnd = HWND(raw as *mut _);
            loop {
                match receiver.recv_timeout(Duration::from_secs(1)) {
                    Ok(action) => run_action(&engine, action),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
                if let Some(next) = now_playing(&engine) {
                    publish(&shared, hwnd, next);
                }
            }
        });

    Playback { commands, snapshot }
}

fn run_action(engine: &Engine, action: TrayAction) {
    match action {
        TrayAction::PlayPause => {
            let Some(current) = now_playing(engine) else {
                return;
            };
            // `resume` marks the player playing even with an empty queue, so
            // stop here instead of turning the icon into a lie.
            if !current.has_track {
                return;
            }
            let method = if current.status == "playing" {
                "player.pause"
            } else {
                "player.resume"
            };
            dispatch(engine, method);
        }
        TrayAction::Previous => dispatch(engine, "player.previous"),
        TrayAction::Next => dispatch(engine, "player.next"),
    }
}

fn dispatch(engine: &Engine, method: &str) {
    if let Err(error) = engine.dispatch(method, json!({})) {
        tracing::warn!("tray {method}: {error}");
    }
}

fn now_playing(engine: &Engine) -> Option<Snapshot> {
    let value = engine.dispatch("player.state", json!({})).ok()?;
    let playback_status = value
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("stopped");
    let track = value.get("track").filter(|track| !track.is_null());
    let title = track
        .and_then(|track| track.get("title"))
        .and_then(Value::as_str);
    let artist = track
        .and_then(|track| track.get("artist"))
        .and_then(Value::as_str);

    Some(Snapshot {
        status: playback_status.to_string(),
        has_track: track.is_some(),
        tip: status::tooltip(playback_status, title, artist),
    })
}

/// Stores the latest tooltip and wakes the window only when something visible
/// changed, so the one-second poll does not repaint the icon for nothing.
fn publish(snapshot: &Mutex<Snapshot>, hwnd: HWND, next: Snapshot) {
    let changed = match snapshot.lock() {
        Ok(mut current) => {
            let changed = current.tip != next.tip || current.status != next.status;
            if changed {
                tracing::debug!("tray tip: {}", next.tip);
            }
            *current = next;
            changed
        }
        Err(_) => false,
    };
    if changed {
        let _ = unsafe { PostMessageW(Some(hwnd), WM_TRAY_TIP, WPARAM(0), LPARAM(0)) };
    }
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    CONTEXT.with(|slot| {
        let borrowed = slot.borrow();
        let Some(context) = borrowed.as_ref() else {
            return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
        };

        match message {
            WM_CLOSE => {
                remove_icon(hwnd);
                let _ = unsafe { DestroyWindow(hwnd) };
                LRESULT(0)
            }
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            WM_TIMER => {
                if context.shutdown.load(Ordering::Relaxed) {
                    let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
                }
                LRESULT(0)
            }
            WM_TRAY_TIP => {
                if let Some(playback) = &context.playback
                    && let Ok(snapshot) = playback.snapshot.lock()
                {
                    update_tip(hwnd, &snapshot.tip);
                }
                LRESULT(0)
            }
            WM_COMMAND => {
                handle_command(context, hwnd, wparam.0 & 0xFFFF);
                LRESULT(0)
            }
            WM_TRAY => {
                on_tray(context, hwnd, lparam);
                LRESULT(0)
            }
            _ if message == context.taskbar_created && message != 0 => {
                if !add_icon(hwnd, context.icon) {
                    tracing::warn!("Shell_NotifyIcon re-add failed");
                }
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
        }
    })
}

fn on_tray(context: &Context, hwnd: HWND, lparam: LPARAM) {
    let event = (lparam.0 as u32) & 0xFFFF;
    match event {
        WM_LBUTTONDBLCLK => handle_command(context, hwnd, ID_MAIN),
        WM_RBUTTONUP => show_menu(context, hwnd),
        _ => {}
    }
}

fn show_menu(context: &Context, hwnd: HWND) {
    let Ok(menu) = (unsafe { CreatePopupMenu() }) else {
        return;
    };
    let checked = context
        .desired
        .lock()
        .map(|state| state.ui_surface == Some(UiSurface::Window))
        .unwrap_or(false);
    let playback_status = context
        .playback
        .as_ref()
        .and_then(|playback| {
            playback
                .snapshot
                .lock()
                .ok()
                .map(|snapshot| snapshot.status.clone())
        })
        .unwrap_or_default();
    let play = HSTRING::from(status::action_label(&playback_status));
    let previous = HSTRING::from("上一首");
    let next = HSTRING::from("下一首");
    let main = HSTRING::from("主界面");
    let quit = HSTRING::from("退出");

    unsafe {
        let _ = AppendMenuW(menu, MF_STRING, ID_PLAY_PAUSE, &play);
        let _ = AppendMenuW(menu, MF_STRING, ID_PREVIOUS, &previous);
        let _ = AppendMenuW(menu, MF_STRING, ID_NEXT, &next);
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let flags = MF_STRING | if checked { MF_CHECKED } else { MF_UNCHECKED };
        let _ = AppendMenuW(menu, flags, ID_MAIN, &main);
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, ID_QUIT, &quit);
        let _ = SetForegroundWindow(hwnd);

        let mut point = POINT::default();
        let _ = GetCursorPos(&mut point);
        let command = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            None,
            hwnd,
            None,
        );
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);

        if command.0 != 0 {
            handle_command(context, hwnd, command.0 as usize);
        }
    }
}

fn handle_command(context: &Context, hwnd: HWND, command: usize) {
    match command {
        ID_PLAY_PAUSE | ID_PREVIOUS | ID_NEXT => {
            let action = match command {
                ID_PLAY_PAUSE => TrayAction::PlayPause,
                ID_PREVIOUS => TrayAction::Previous,
                _ => TrayAction::Next,
            };
            // The engine dispatch happens on the worker thread; a full queue
            // drops the click instead of blocking the window procedure.
            if let Some(playback) = &context.playback {
                let _ = playback.commands.try_send(action);
            }
        }
        ID_MAIN => {
            if let Ok(mut state) = context.desired.lock() {
                toggle_main_window(&mut state);
                if let Err(error) = save_state(&context.state_path, &state) {
                    tracing::warn!("tray state: {error}");
                }
            }
        }
        ID_QUIT => {
            context.shutdown.store(true, Ordering::Relaxed);
            let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
        _ => {}
    }
}

fn add_icon(hwnd: HWND, icon: HICON) -> bool {
    let mut data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: icon,
        ..Default::default()
    };
    let tip = "v1vid".encode_utf16().collect::<Vec<_>>();
    data.szTip[..tip.len()].copy_from_slice(&tip);
    unsafe { Shell_NotifyIconW(NIM_ADD, &data).as_bool() }
}

fn remove_icon(hwnd: HWND) {
    let data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        ..Default::default()
    };
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
    }
}

fn update_tip(hwnd: HWND, text: &str) {
    let units = text.encode_utf16().take(127).collect::<Vec<_>>();
    let mut data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_TIP,
        ..Default::default()
    };
    data.szTip[..units.len()].copy_from_slice(&units);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
    }
}
