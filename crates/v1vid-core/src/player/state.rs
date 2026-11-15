//! Shared playback state and control atomics.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::hardware_volume::HardwareVolume;
use crate::model::{DsdMode, LoopMode, PlaybackStatus, PlayerState, ReplayGainMode, Track};

use super::SAMPLE_RATE;

#[derive(Clone)]
pub(super) struct Shared {
    pub(super) state: Arc<Mutex<PlayerState>>,
    pub(super) queue_tracks: Arc<Mutex<Vec<Track>>>,
    pub(super) paused: Arc<AtomicBool>,
    pub(super) volume: Arc<AtomicU32>,
    pub(super) position: Arc<AtomicU64>,
    pub(super) pending_track: Arc<Mutex<Option<(Track, u64)>>>,
    pub(super) pending_start: Arc<AtomicU64>,
    pub(super) current_start: Arc<AtomicU64>,
    pub(super) finish_at: Arc<AtomicU64>,
    pub(super) pending_queue_index: Arc<AtomicUsize>,
    pub(super) flush_epoch: Arc<AtomicU64>,
    pub(super) flush_ack: Arc<AtomicU64>,
    pub(super) loop_mode: Arc<AtomicU8>,
    pub(super) crossfade_ms: Arc<AtomicU64>,
    pub(super) dsd_mode: Arc<AtomicU8>,
    pub(super) replaygain_mode: Arc<AtomicU8>,
    pub(super) replaygain_target_lufs: Arc<AtomicU32>,
    pub(super) native_active: Arc<AtomicBool>,
    pub(super) hardware: Arc<Mutex<Option<HardwareVolume>>>,
    pub(super) pcm_connected: Arc<AtomicBool>,
}

impl Shared {
    pub(super) fn begin(&self, track: &Track) {
        self.flush();
        self.position.store(0, Ordering::Relaxed);
        self.pending_start.store(0, Ordering::Relaxed);
        self.current_start.store(0, Ordering::Relaxed);
        self.finish_at.store(0, Ordering::Relaxed);
        self.paused.store(false, Ordering::Relaxed);

        if let Ok(mut pending) = self.pending_track.lock() {
            *pending = None;
        }

        if let Ok(mut state) = self.state.lock() {
            state.status = PlaybackStatus::Playing;
            state.track = Some(track.clone());
            state.position_ms = 0;
            state.duration_ms = track.duration_ms;
            state.volume = f32::from_bits(self.volume.load(Ordering::Relaxed));
            state.output_notice = None;
        }
    }

    pub(super) fn begin_native(&self, track: &Track) {
        self.position.store(0, Ordering::Relaxed);
        self.pending_start.store(0, Ordering::Relaxed);
        self.current_start.store(0, Ordering::Relaxed);
        self.finish_at.store(0, Ordering::Relaxed);
        self.paused.store(false, Ordering::Relaxed);

        if let Ok(mut pending) = self.pending_track.lock() {
            *pending = None;
        }

        if let Ok(mut state) = self.state.lock() {
            state.status = PlaybackStatus::Playing;
            state.track = Some(track.clone());
            state.position_ms = 0;
            state.duration_ms = track.duration_ms;
            state.volume = f32::from_bits(self.volume.load(Ordering::Relaxed));
            state.output_notice = None;
        }
    }

    pub(super) fn advance_to(&self, track: &Track, pending_frames: u64) {
        let start = self
            .position
            .load(Ordering::Relaxed)
            .saturating_add(pending_frames);

        tracing::debug!(
            "advance_to title={} position={} pending={} start={}",
            track.title,
            self.position.load(Ordering::Relaxed),
            pending_frames,
            start
        );

        if let Ok(mut pending) = self.pending_track.lock() {
            *pending = Some((track.clone(), track.duration_ms));
        }
        self.pending_start.store(start, Ordering::Relaxed);
        self.finish_at.store(0, Ordering::Relaxed);
        self.paused.store(false, Ordering::Relaxed);

        if let Ok(mut state) = self.state.lock() {
            state.status = PlaybackStatus::Playing;
            state.volume = f32::from_bits(self.volume.load(Ordering::Relaxed));
        }
    }

    pub(super) fn crossfade_frames(&self) -> usize {
        let millis = self.crossfade_ms.load(Ordering::Relaxed);
        ((millis.saturating_mul(SAMPLE_RATE as u64)) / 1000) as usize
    }

    pub(super) fn pause(&self) {
        self.paused.store(true, Ordering::Relaxed);
        self.set_status(PlaybackStatus::Paused);
    }

    pub(super) fn resume(&self) {
        self.paused.store(false, Ordering::Relaxed);
        self.set_status(PlaybackStatus::Playing);
        self.clear_output_notice();
    }

    pub(super) fn stop(&self) {
        self.paused.store(true, Ordering::Relaxed);
        self.flush();
        self.position.store(0, Ordering::Relaxed);
        self.pending_start.store(0, Ordering::Relaxed);
        self.current_start.store(0, Ordering::Relaxed);
        self.finish_at.store(0, Ordering::Relaxed);
        if let Ok(mut pending) = self.pending_track.lock() {
            *pending = None;
        }
        self.set_status(PlaybackStatus::Stopped);
    }

    /// Pauses playback because the selected output disappeared or only a
    /// virtual sink remains, and exposes a notice for the UI.
    pub(super) fn output_lost(&self, notice: impl Into<String>) {
        let notice = notice.into();
        tracing::warn!("output lost: {notice}");
        self.paused.store(true, Ordering::Relaxed);

        if let Ok(mut state) = self.state.lock() {
            if state.status == PlaybackStatus::Playing {
                state.status = PlaybackStatus::Paused;
            }
            state.output_notice = Some(notice);
        }
    }

    pub(super) fn clear_output_notice(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.output_notice = None;
        }
    }

    /// Replaces an output-loss notice once the preferred sink is back and in
    /// use. Playback deliberately stays paused; the user decides when to go on.
    pub(super) fn output_recovered(&self, description: &str) {
        if let Ok(mut state) = self.state.lock()
            && state.output_notice.is_some()
        {
            state.output_notice = Some(format!("首选输出已恢复：{description}（按播放继续）"));
        }
    }

    pub(super) fn schedule_finish(&self, pending_frames: u64) {
        let at = self
            .position
            .load(Ordering::Relaxed)
            .saturating_add(pending_frames);
        self.finish_at.store(at, Ordering::Relaxed);
    }

    pub(super) fn set_status(&self, status: PlaybackStatus) {
        if let Ok(mut state) = self.state.lock() {
            state.status = status;
            state.volume = f32::from_bits(self.volume.load(Ordering::Relaxed));
        }
    }

    pub(super) fn set_volume(&self, volume: f32) {
        let volume = volume.clamp(0.0, 1.0);
        self.volume.store(volume.to_bits(), Ordering::Relaxed);
        if let Ok(mut state) = self.state.lock() {
            state.volume = volume;
        }
    }

    pub(super) fn set_hardware(&self, hardware: Option<HardwareVolume>) {
        let volume = hardware.as_ref().and_then(HardwareVolume::read);

        if let Ok(mut slot) = self.hardware.lock() {
            *slot = hardware;
        }

        if let Ok(mut state) = self.state.lock() {
            state.hardware_volume = volume;
        }
    }

    pub(super) fn mirror_queue(&self, tracks: &[Track]) {
        if let Ok(mut shared) = self.queue_tracks.lock() {
            shared.clear();
            shared.extend_from_slice(tracks);
        }
    }

    pub(super) fn set_queue_info(&self, len: usize, index: usize, defer_index: bool) {
        if let Ok(mut state) = self.state.lock() {
            state.queue_len = len;
            state.loop_mode = self.loop_mode();

            if defer_index {
                self.pending_queue_index.store(index, Ordering::Relaxed);
            } else {
                state.queue_index = index;
            }
        }
    }

    pub(super) fn loop_mode(&self) -> LoopMode {
        LoopMode::from_u8(self.loop_mode.load(Ordering::Relaxed))
    }

    pub(super) fn dsd_mode(&self) -> DsdMode {
        DsdMode::from_u8(self.dsd_mode.load(Ordering::Relaxed))
    }

    pub(super) fn replaygain_mode(&self) -> ReplayGainMode {
        ReplayGainMode::from_u8(self.replaygain_mode.load(Ordering::Relaxed))
    }

    pub(super) fn replaygain_target_lufs(&self) -> f32 {
        f32::from_bits(self.replaygain_target_lufs.load(Ordering::Relaxed))
    }

    pub(super) fn set_loop(&self, mode: LoopMode) {
        self.loop_mode.store(mode.as_u8(), Ordering::Relaxed);
        if let Ok(mut state) = self.state.lock() {
            state.loop_mode = mode;
        }
    }

    pub(super) fn seek_to(&self, position_ms: u64) {
        let frames = position_ms.saturating_mul(SAMPLE_RATE as u64) / 1000;
        self.position.store(frames, Ordering::Relaxed);
        self.pending_start.store(0, Ordering::Relaxed);
        self.current_start.store(0, Ordering::Relaxed);
        self.finish_at.store(0, Ordering::Relaxed);
        if let Ok(mut pending) = self.pending_track.lock() {
            *pending = None;
        }
        if let Ok(mut state) = self.state.lock() {
            state.position_ms = position_ms;
        }
    }

    pub(super) fn position_frames(&self) -> u64 {
        self.position.load(Ordering::Relaxed)
    }

    pub(super) fn flush(&self) {
        let epoch = self.flush_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        let start = Instant::now();

        while self.flush_ack.load(Ordering::Acquire) < epoch
            && start.elapsed() < Duration::from_millis(500)
        {
            thread::sleep(Duration::from_millis(1));
        }
    }
}
