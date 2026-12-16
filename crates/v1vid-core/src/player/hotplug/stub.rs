//! Non-Linux/non-Windows hotplug stub.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64};

use crate::player::hotplug::watch::OutputWatch;
use crate::player::state::Shared;

pub(crate) fn spawn(
    _shared: Shared,
    _output_epoch: Arc<AtomicU64>,
    _watch: Arc<Mutex<OutputWatch>>,
    _shutdown: Arc<AtomicBool>,
) {
}
