//! Non-Linux hotplug stub. The real policy runs on the PipeWire registry.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::time::Instant;

use crate::sink::OutputPreference;

use super::super::state::Shared;

#[allow(dead_code)]
#[derive(Default)]
pub(crate) struct OutputWatch {
    pub(crate) watched: Option<String>,
    pub(crate) preferred: Option<OutputPreference>,
    pub(crate) preferred_name: Option<String>,
    pub(crate) claim_pending: bool,
    pub(crate) notice_active: bool,
    pub(crate) last_claim_failure: Option<Instant>,
    pub(crate) seen_default: Option<String>,
    pub(crate) claim_attempt: Option<String>,
    pub(crate) overridden_by: Option<Option<String>>,
    pub(crate) seen_sinks: bool,
}

pub(crate) fn spawn(
    _shared: Shared,
    _output_epoch: Arc<AtomicU64>,
    _watch: Arc<Mutex<OutputWatch>>,
    _shutdown: Arc<AtomicBool>,
) {
}
