//! Output hotplug monitoring.
//!
//! A dedicated PipeWire connection watches `Audio/Sink` globals and a one-second
//! timer follows the system default. If the watched sink disappears, or the
//! default turns into a virtual/null sink, playback is paused and a notice is
//! exposed through `PlayerState.output_notice`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pipewire as pw;

use crate::error::{Error, Result};
use crate::output;

use super::state::Shared;

#[derive(Default)]
pub(super) struct OutputWatch {
    pub(super) watched: Option<String>,
}

pub(super) fn spawn(
    shared: Shared,
    output_epoch: Arc<AtomicU64>,
    watch: Arc<Mutex<OutputWatch>>,
    shutdown: Arc<AtomicBool>,
) {
    let _ = std::thread::Builder::new()
        .name("v1vid-output-monitor".into())
        .spawn(move || {
            if let Err(error) = run(shared, output_epoch, watch, shutdown) {
                tracing::warn!("output monitor: {error}");
            }
        });
}

fn run(
    shared: Shared,
    output_epoch: Arc<AtomicU64>,
    watch: Arc<Mutex<OutputWatch>>,
    shutdown: Arc<AtomicBool>,
) -> Result<()> {
    pw::init();

    let mainloop = pw::main_loop::MainLoopRc::new(None)
        .map_err(|error| Error::Audio(format!("output monitor loop: {error}")))?;
    let context = pw::context::ContextRc::new(&mainloop, None)
        .map_err(|error| Error::Audio(format!("output monitor context: {error}")))?;
    let core = context
        .connect_rc(None)
        .map_err(|error| Error::Audio(format!("output monitor connect: {error}")))?;
    let registry = core
        .get_registry_rc()
        .map_err(|error| Error::Audio(format!("output monitor registry: {error}")))?;

    let sinks: Rc<RefCell<HashMap<u32, String>>> = Rc::new(RefCell::new(HashMap::new()));

    let global_sinks = sinks.clone();
    let removed_sinks = sinks.clone();
    let removed_watch = watch.clone();
    let removed_shared = shared.clone();

    let _listener = registry
        .add_listener_local()
        .global(move |global| {
            let Some(props) = global.props else {
                return;
            };
            if props.get("media.class") != Some("Audio/Sink") {
                return;
            }
            let Some(name) = props.get("node.name") else {
                return;
            };
            global_sinks
                .borrow_mut()
                .insert(global.id, name.to_string());
        })
        .global_remove(move |id| {
            let Some(name) = removed_sinks.borrow_mut().remove(&id) else {
                return;
            };

            let watched = removed_watch
                .lock()
                .ok()
                .and_then(|watch| watch.watched.clone());

            if watched.as_deref() == Some(name.as_str()) {
                tracing::info!("watched output removed: {name}");
                removed_shared.output_lost(format!("输出设备已断开：{name}"));
            }
        })
        .register();

    let timer_loop = mainloop.clone();
    let timer_watch = watch;
    let timer_shared = shared;
    let timer_epoch = output_epoch;
    let timer_shutdown = shutdown;
    let timer = mainloop.loop_().add_timer(move |_| {
        if timer_shutdown.load(Ordering::Relaxed) {
            timer_loop.quit();
            return;
        }

        let default = output::default_sink_name();
        let Ok(mut watch) = timer_watch.lock() else {
            return;
        };

        match default {
            Some(default) => {
                if watch.watched.as_deref() == Some(default.as_str()) {
                    return;
                }

                watch.watched = Some(default.clone());
                drop(watch);

                let sinks = output::list_sinks().unwrap_or_default();
                let sink = sinks.iter().find(|sink| sink.node_name == default);

                match sink {
                    Some(sink) if sink.is_virtual => {
                        tracing::warn!("default output became virtual: {default}");
                        timer_shared.output_lost(format!("输出设备不可用（虚拟输出）：{default}"));
                    }
                    Some(_) => {
                        tracing::info!("default output changed: {default}");
                        timer_epoch.fetch_add(1, Ordering::Relaxed);
                    }
                    None => {
                        tracing::warn!("default output is missing: {default}");
                        timer_shared.output_lost(format!("输出设备已断开：{default}"));
                    }
                }
            }
            None => {
                if watch.watched.is_some() {
                    watch.watched = None;
                    drop(watch);
                    timer_shared.output_lost("输出设备已断开");
                }
            }
        }
    });

    let timer_result =
        timer.update_timer(Some(Duration::from_secs(1)), Some(Duration::from_secs(1)));
    if let Err(error) = timer_result.into_result() {
        return Err(Error::Audio(format!("output monitor timer: {error}")));
    }

    mainloop.run();
    Ok(())
}
