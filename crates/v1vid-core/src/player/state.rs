//! Shared playback state and control atomics.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::hardware_volume::HardwareVolume;
use crate::model::{
    AudioMode, DsdMode, LoopMode, PlaybackStatus, PlayerState, ReplayGainMode, Track, VolumeControl,
};

use crate::decode::SAMPLE_RATE;
use crate::player::MAX_RATE;

/// Shared handle for the track promoted when its first frames reach output.
pub(super) type PendingTrack = Arc<Mutex<Option<(Arc<Track>, u64)>>>;

/// The current default output and the PCM hardware-volume control resolved for
/// it. `probed` distinguishes "not resolved yet" from "resolved and this sink
/// has no hardware volume", so an unsupported sink is not re-probed on every
/// player-state poll.
#[derive(Clone, Debug, Default)]
pub(crate) struct OutputState {
    pub(super) description: Option<String>,
    pub(super) hardware: Option<HardwareVolume>,
    pub(super) probed: bool,
}

/// Mirrors the cached hardware volume into `PlayerState` without spawning a
/// subprocess. `state()` uses only this cached value; explicit transitions
/// refresh it through [`apply_hardware_volume_state`].
pub(super) fn cached_volume_control(
    bypasses: bool,
    hardware_present: bool,
    cached_hardware_volume: Option<f32>,
) -> (VolumeControl, Option<f32>) {
    if !bypasses {
        return (VolumeControl::Software, None);
    }
    if hardware_present && cached_hardware_volume.is_some() {
        (VolumeControl::Hardware, cached_hardware_volume)
    } else {
        (VolumeControl::Unavailable, None)
    }
}

/// Reads the active hardware mixer once and mirrors it into `PlayerState`.
/// Callers must only use this on real transitions (mode/output/native changes
/// or an explicit hardware-volume write): Linux PipeWire reads run `pactl`.
pub(super) fn apply_hardware_volume_state(
    state: &Mutex<PlayerState>,
    bypasses: bool,
    hardware: Option<&HardwareVolume>,
    software_volume: &AtomicU32,
) {
    let (volume_control, hardware_volume, volume) = if bypasses {
        match hardware.and_then(HardwareVolume::read) {
            Some(volume) => (VolumeControl::Hardware, Some(volume), volume),
            None => (VolumeControl::Unavailable, None, 1.0),
        }
    } else {
        (
            VolumeControl::Software,
            None,
            f32::from_bits(software_volume.load(Ordering::Relaxed)),
        )
    };
    if let Ok(mut state) = state.lock() {
        state.volume_control = Some(volume_control);
        state.hardware_volume = hardware_volume;
        state.volume = volume;
    }
}

#[derive(Clone)]
#[cfg_attr(windows, allow(dead_code))]
pub(super) struct Shared {
    pub(super) state: Arc<Mutex<PlayerState>>,
    pub(super) queue_tracks: Arc<Mutex<Arc<[Arc<Track>]>>>,
    pub(super) paused: Arc<AtomicBool>,
    pub(super) volume: Arc<AtomicU32>,
    pub(super) position: Arc<AtomicU64>,
    pub(super) pending_track: PendingTrack,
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
    /// True once the passthrough stream is actually producing samples. Unlike
    /// `native_active` (which also covers the handshake before the switch), this
    /// is what `PlayerState` reports, so a failed attempt never claims to be
    /// playing DSD natively.
    pub(super) native_playing: Arc<AtomicBool>,
    /// Highest DSD multiple the native path may use.
    pub(super) dsd_max: Arc<AtomicU32>,
    /// Whether an over-limit file may be down-converted instead of sent to PCM.
    pub(super) dsd_convert: Arc<AtomicBool>,
    /// The stream being played was re-modulated from a higher DSD rate.
    pub(super) native_converted: Arc<AtomicBool>,
    pub(super) hardware: Arc<Mutex<Option<HardwareVolume>>>,
    /// Last hardware volume per stable device key; never carried across
    /// different outputs.
    pub(super) saved_hardware: Arc<Mutex<HashMap<String, f32>>>,
    pub(super) pcm_connected: Arc<AtomicBool>,
    pub(super) audio_mode: Arc<AtomicU8>,
    /// Rate the audio thread should connect the stream at.
    pub(super) requested_rate: Arc<AtomicU32>,
    /// Rate the stream is actually connected at.
    pub(super) stream_rate: Arc<AtomicU32>,
    /// Significant bits of the PCM the decoder feeds the ring.
    pub(super) source_bits: Arc<AtomicU8>,
    /// A DoP stream is active; the DSP must pass its words through untouched.
    pub(super) dop_active: Arc<AtomicBool>,
    /// Rebuild request for a format change that keeps the same rate.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(super) format_epoch: Arc<AtomicU64>,
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(super) format_ack: Arc<AtomicU64>,
    /// This process forced `clock.force-rate` and must undo it.
    pub(super) clock_forced: Arc<AtomicBool>,
    /// Current default sink, its description and its resolved PCM hardware
    /// volume (if any).
    pub(super) output: Arc<Mutex<OutputState>>,
    /// Bumped when the output must reconnect without a rate change.
    pub(super) output_epoch: Arc<AtomicU64>,
}

#[cfg_attr(windows, allow(dead_code))]
impl Shared {
    pub(super) fn begin(&self, track: &Arc<Track>) {
        self.flush();
        self.begin_track_state(track);
    }

    pub(super) fn begin_native(&self, track: &Arc<Track>) {
        self.begin_track_state(track);
    }

    fn begin_track_state(&self, track: &Arc<Track>) {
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

    pub(super) fn advance_to(&self, track: &Arc<Track>, pending_frames: u64) {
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

    /// Rate the output stream runs at.
    pub(super) fn rate(&self) -> u32 {
        self.stream_rate.load(Ordering::Relaxed).max(1)
    }

    pub(super) fn audio_mode(&self) -> AudioMode {
        AudioMode::from_u8(self.audio_mode.load(Ordering::Relaxed))
    }

    /// Bit-perfect means the samples must reach the DAC untouched: no software
    /// gain, EQ, crossfeed, ReplayGain or crossfade.
    pub(super) fn bitperfect(&self) -> bool {
        self.audio_mode() == AudioMode::Bitperfect
    }

    /// Whether the current stream must bypass volume, EQ, crossfeed and
    /// ReplayGain: bit-perfect or DoP.
    pub(super) fn bypassing(&self) -> bool {
        self.bitperfect() || self.dop_is_active()
    }

    pub(super) fn dop_is_active(&self) -> bool {
        self.dop_active.load(Ordering::Acquire)
    }

    pub(super) fn set_dop_active(&self, active: bool) {
        self.dop_active.store(active, Ordering::Release);
    }

    /// Forces the output backend to rebuild its client even when the rate is
    /// unchanged (DoP switches between f32 and 24-bit at one rate).
    #[cfg(windows)]
    pub(super) fn reconfigure_output(&self) {
        let epoch = self.format_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        let start = Instant::now();

        while self.format_ack.load(Ordering::Acquire) < epoch
            && start.elapsed() < Duration::from_millis(1000)
        {
            thread::sleep(Duration::from_millis(2));
        }
    }

    /// Rate to decode and output `source_rate` at.
    ///
    /// `fixed48` keeps the old behaviour; the following modes take the source
    /// rate as-is, and fall back to 48 kHz for anything the ring was not sized
    /// for (above [`MAX_RATE`] or nonsense).
    pub(super) fn target_rate(&self, source_rate: u32) -> u32 {
        match self.audio_mode() {
            AudioMode::Fixed48 => SAMPLE_RATE,
            AudioMode::Follow | AudioMode::Bitperfect => {
                if (8_000..=MAX_RATE).contains(&source_rate) {
                    source_rate
                } else {
                    SAMPLE_RATE
                }
            }
        }
    }

    /// Makes the output stream run at `rate` and returns the rate it ended up
    /// at. The decoder flushes first (the ring still holds frames of the old
    /// rate) and waits for the audio thread to reconnect.
    pub(super) fn sync_output_rate(&self, target: u32) -> u32 {
        let following = match self.audio_mode() {
            AudioMode::Fixed48 => false,
            AudioMode::Follow | AudioMode::Bitperfect => {
                !self.native_active.load(Ordering::Relaxed)
            }
        };

        if !following {
            self.clear_clock_force();
            self.connect_stream_rate(target);
            return target;
        }

        // Already connected at the requested rate: no reconnect or sink poll
        // is needed. Re-running the handshake here could flush a buffered
        // transition tail if the sink briefly reports a different rate.
        if self.rate() == target && self.requested_rate.load(Ordering::Relaxed) == target {
            if !self.clock_forced.swap(true, Ordering::Relaxed) {
                crate::sink::force_clock_rate(Some(target));
            }
            return target;
        }

        // A stream only avoids PipeWire's resampler when the graph runs at the
        // same rate. The switch is only observable on the sink, and the sink
        // renegotiates when the graph restarts, so: ask, reconnect, verify.
        self.clock_forced.store(true, Ordering::Relaxed);
        crate::sink::force_clock_rate(Some(target));
        self.connect_stream_rate(target);

        let actual = crate::sink::default_sink_name()
            .and_then(|sink| crate::sink::wait_for_sink_rate(&sink, target))
            .unwrap_or(target);

        if actual != target && actual != 0 {
            // The sink refused: run the stream at what it does support so the
            // graph does not have to convert.
            self.connect_stream_rate(actual);
            actual
        } else {
            target
        }
    }

    /// Records the decoder's significant bit depth before a rate change, so
    /// the Windows exclusive backend can choose 16/24/32-bit containers.
    pub(super) fn set_source_bits(&self, bits: u32) {
        self.source_bits
            .store(bits.clamp(1, 32) as u8, Ordering::Release);
    }

    /// Asks the audio thread for a new stream rate and waits for it.
    fn connect_stream_rate(&self, rate: u32) -> u32 {
        if self.rate() == rate && self.requested_rate.load(Ordering::Relaxed) == rate {
            return rate;
        }

        self.flush();
        self.requested_rate.store(rate, Ordering::Relaxed);

        let start = Instant::now();
        while self.rate() != rate && start.elapsed() < Duration::from_millis(1000) {
            thread::sleep(Duration::from_millis(2));
        }

        let actual = self.rate();
        if actual != rate {
            tracing::warn!("output stayed at {actual} Hz instead of {rate} Hz");
        }
        actual
    }

    /// Undoes a `clock.force-rate` this player set and puts the stream back on
    /// the fixed rate.
    pub(super) fn clear_clock_force(&self) {
        if self.clock_forced.swap(false, Ordering::Relaxed) {
            crate::sink::force_clock_rate(None);
            self.connect_stream_rate(SAMPLE_RATE);
        }
    }

    pub(super) fn crossfade_frames(&self) -> usize {
        let millis = self.crossfade_ms.load(Ordering::Relaxed);
        ((millis.saturating_mul(self.rate() as u64)) / 1000) as usize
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
        // Releasing a DoP stream lets the backend rebuild at the configured
        // rate instead of holding an exclusive 176.4/352.8 kHz endpoint.
        self.set_dop_active(false);
        self.clear_clock_force();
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
            state.notice_level = crate::model::NoticeLevel::Error;
        }
    }

    pub(super) fn clear_output_notice(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.output_notice = None;
        }
    }

    /// Shows a non-fatal status message unless a real output-loss notice is
    /// already present.
    pub(super) fn note_output(&self, notice: impl Into<String>) {
        if let Ok(mut state) = self.state.lock()
            && state.output_notice.is_none()
        {
            // A fallback, not a failure: the UI paints it as a warning.
            state.output_notice = Some(notice.into());
            state.notice_level = crate::model::NoticeLevel::Warn;
        }
    }

    /// Replaces an output-loss notice once the preferred sink is back and in
    /// use. Playback deliberately stays paused; the user decides when to go on.
    pub(super) fn output_recovered(&self, description: &str) {
        if let Ok(mut state) = self.state.lock()
            && state.output_notice.is_some()
        {
            state.output_notice = Some(format!("首选输出已恢复：{description}（按播放继续）"));
            state.notice_level = crate::model::NoticeLevel::Info;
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
        // Restore this device's saved level before mirroring the mixer; a
        // re-plugged DAC usually comes back at its own default. Never reuse a
        // value saved for another output.
        let saved = hardware.as_ref().and_then(|hardware| {
            self.saved_hardware
                .lock()
                .ok()
                .and_then(|saved| saved.get(hardware.key()).copied())
        });
        if let (Some(volume), Some(hardware)) = (saved, hardware.as_ref())
            && let Err(error) = hardware.set(volume)
        {
            tracing::warn!("restore hardware volume: {error}");
        }

        let volume = hardware.as_ref().and_then(HardwareVolume::read);

        if let Ok(mut slot) = self.hardware.lock() {
            *slot = hardware;
        }

        if let Ok(mut state) = self.state.lock() {
            state.hardware_volume = volume;
        }
    }

    pub(super) fn mirror_queue(&self, tracks: &Arc<[Arc<Track>]>) {
        if let Ok(mut shared) = self.queue_tracks.lock() {
            *shared = tracks.clone();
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

    /// Ceiling for the native DSD path, in multiples of 44.1 kHz.
    pub(super) fn dsd_max(&self) -> u32 {
        self.dsd_max.load(Ordering::Relaxed)
    }

    pub(super) fn dsd_convert(&self) -> bool {
        self.dsd_convert.load(Ordering::Relaxed)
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
        let frames = position_ms.saturating_mul(self.rate() as u64) / 1000;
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

/// The playback-loop tests drive `play_file` without the audio thread, so they
/// need a `Shared` whose atomics nobody else is poking.
#[cfg(test)]
impl Shared {
    /// Mirrors the values `Player::new` starts with, except that playback is
    /// not paused (a test wants the loop to run) and every flush is already
    /// acked, because the audio thread that would ack it does not exist here.
    /// Without that, `stop()` and `seek` would each wait out `flush`'s 500 ms
    /// timeout.
    pub(super) fn for_test() -> Self {
        Self {
            state: Arc::new(Mutex::new(PlayerState {
                volume: crate::player::DEFAULT_VOLUME,
                loudness_amount: 1.0,
                dsd_max: crate::model::DSD_MAX_DEFAULT,
                ..PlayerState::default()
            })),
            queue_tracks: Arc::new(Mutex::new(Arc::from([]))),
            paused: Arc::new(AtomicBool::new(false)),
            volume: Arc::new(AtomicU32::new(crate::player::DEFAULT_VOLUME.to_bits())),
            position: Arc::new(AtomicU64::new(0)),
            pending_track: Arc::new(Mutex::new(None)),
            pending_start: Arc::new(AtomicU64::new(0)),
            current_start: Arc::new(AtomicU64::new(0)),
            finish_at: Arc::new(AtomicU64::new(0)),
            pending_queue_index: Arc::new(AtomicUsize::new(0)),
            flush_epoch: Arc::new(AtomicU64::new(0)),
            flush_ack: Arc::new(AtomicU64::new(u64::MAX)),
            loop_mode: Arc::new(AtomicU8::new(LoopMode::Off.as_u8())),
            crossfade_ms: Arc::new(AtomicU64::new(0)),
            dsd_mode: Arc::new(AtomicU8::new(DsdMode::Auto.as_u8())),
            replaygain_mode: Arc::new(AtomicU8::new(ReplayGainMode::Off.as_u8())),
            replaygain_target_lufs: Arc::new(AtomicU32::new(
                crate::replaygain::R128_TARGET_LUFS.to_bits(),
            )),
            native_active: Arc::new(AtomicBool::new(false)),
            native_playing: Arc::new(AtomicBool::new(false)),
            dsd_max: Arc::new(AtomicU32::new(crate::model::DSD_MAX_DEFAULT)),
            dsd_convert: Arc::new(AtomicBool::new(false)),
            native_converted: Arc::new(AtomicBool::new(false)),
            hardware: Arc::new(Mutex::new(None)),
            saved_hardware: Arc::new(Mutex::new(HashMap::new())),
            pcm_connected: Arc::new(AtomicBool::new(true)),
            audio_mode: Arc::new(AtomicU8::new(AudioMode::Fixed48.as_u8())),
            requested_rate: Arc::new(AtomicU32::new(SAMPLE_RATE)),
            stream_rate: Arc::new(AtomicU32::new(SAMPLE_RATE)),
            source_bits: Arc::new(AtomicU8::new(24)),
            dop_active: Arc::new(AtomicBool::new(false)),
            format_epoch: Arc::new(AtomicU64::new(0)),
            format_ack: Arc::new(AtomicU64::new(0)),
            clock_forced: Arc::new(AtomicBool::new(false)),
            output: Arc::new(Mutex::new(OutputState::default())),
            output_epoch: Arc::new(AtomicU64::new(0)),
        }
    }
}

impl Shared {
    pub(super) fn volume_bypasses(&self) -> bool {
        self.audio_mode.load(Ordering::Relaxed) == AudioMode::Bitperfect.as_u8()
            || self.dop_active.load(Ordering::Relaxed)
            || self.native_active.load(Ordering::Relaxed)
    }

    fn active_hardware(&self) -> Option<HardwareVolume> {
        if self.native_active.load(Ordering::Relaxed) || self.dop_active.load(Ordering::Relaxed) {
            self.hardware.lock().ok().and_then(|slot| slot.clone())
        } else {
            self.output
                .lock()
                .ok()
                .and_then(|output| output.hardware.clone())
        }
    }

    /// Refreshes the cached hardware volume after an explicit transition.
    pub(super) fn refresh_hardware_state(&self) {
        let bypasses = self.volume_bypasses();
        let hardware = if bypasses {
            self.active_hardware()
        } else {
            None
        };
        apply_hardware_volume_state(&self.state, bypasses, hardware.as_ref(), &self.volume);
    }

    /// Re-reads the sink the stream should be on and its hardware volume;
    /// called when the output/default changes or native DSD ends.
    #[cfg_attr(windows, allow(dead_code))]
    pub(super) fn refresh_output(&self) {
        crate::player::refresh_output_info(&self.output);
        self.refresh_hardware_state();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_finish_keeps_the_forced_rate_and_buffered_audio() {
        let shared = Shared::for_test();
        shared
            .audio_mode
            .store(AudioMode::Bitperfect.as_u8(), Ordering::Relaxed);
        shared.stream_rate.store(44_100, Ordering::Relaxed);
        shared.requested_rate.store(44_100, Ordering::Relaxed);
        shared.clock_forced.store(true, Ordering::Relaxed);
        shared.position.store(4_410, Ordering::Relaxed);

        shared.schedule_finish(8_820);

        assert_eq!(shared.finish_at.load(Ordering::Relaxed), 13_230);
        // Restoring the graph rate before the buffer drains would flush the
        // last seconds and change the position denominator mid-track.
        assert_eq!(shared.stream_rate.load(Ordering::Relaxed), 44_100);
        assert_eq!(shared.requested_rate.load(Ordering::Relaxed), 44_100);
        assert!(shared.clock_forced.load(Ordering::Relaxed));
        assert_eq!(shared.flush_epoch.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn sync_output_rate_keeps_an_already_running_rate_without_flushing() {
        let shared = Shared::for_test();
        shared
            .audio_mode
            .store(AudioMode::Follow.as_u8(), Ordering::Relaxed);
        shared.stream_rate.store(44_100, Ordering::Relaxed);
        shared.requested_rate.store(44_100, Ordering::Relaxed);
        shared.clock_forced.store(true, Ordering::Relaxed);

        assert_eq!(shared.sync_output_rate(44_100), 44_100);
        assert_eq!(shared.flush_epoch.load(Ordering::Relaxed), 0);
        assert!(shared.clock_forced.load(Ordering::Relaxed));
    }

    #[test]
    fn cached_volume_control_never_reads_a_mixer_or_shows_stale_levels() {
        assert_eq!(
            cached_volume_control(false, true, Some(0.4)),
            (VolumeControl::Software, None)
        );
        assert_eq!(
            cached_volume_control(true, true, Some(0.4)),
            (VolumeControl::Hardware, Some(0.4))
        );
        // Bypassed with a mixer but no cached read yet, or a mixer-less
        // output with a stale cached number: unavailable, never unity-ish
        // stale data.
        assert_eq!(
            cached_volume_control(true, true, None),
            (VolumeControl::Unavailable, None)
        );
        assert_eq!(
            cached_volume_control(true, false, Some(0.4)),
            (VolumeControl::Unavailable, None)
        );
    }

    #[test]
    fn hardware_state_mirror_uses_software_and_unavailable_fallbacks() {
        let shared = Shared::for_test();
        shared.volume.store(0.3f32.to_bits(), Ordering::Relaxed);
        apply_hardware_volume_state(&shared.state, false, None, &shared.volume);
        {
            let state = shared.state.lock().unwrap();
            assert_eq!(state.volume_control, Some(VolumeControl::Software));
            assert_eq!(state.hardware_volume, None);
            assert!((state.volume - 0.3).abs() < 1e-6);
        }

        apply_hardware_volume_state(&shared.state, true, None, &shared.volume);
        {
            let state = shared.state.lock().unwrap();
            assert_eq!(state.volume_control, Some(VolumeControl::Unavailable));
            assert_eq!(state.hardware_volume, None);
            assert_eq!(state.volume, 1.0);
        }
    }

    #[test]
    fn reconnecting_to_the_same_stream_rate_applies_a_pending_rate_request() {
        let shared = Shared::for_test();
        shared.stream_rate.store(44_100, Ordering::Relaxed);
        shared.requested_rate.store(SAMPLE_RATE, Ordering::Relaxed);

        assert_eq!(shared.connect_stream_rate(44_100), 44_100);
        assert_eq!(shared.requested_rate.load(Ordering::Relaxed), 44_100);
        assert_eq!(shared.flush_epoch.load(Ordering::Relaxed), 1);
    }
}
