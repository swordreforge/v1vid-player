//! Static average spectrum for the EQ editor's grey backdrop.
//!
//! This is *not* a real-time analyser: it samples a handful of four-second
//! windows from the file, averages their FFT power and reduces it to
//! 1/24-octave bands. The decode cost is bounded by `MAX_COVERAGE_MS`, not by
//! the track length, so a two-hour album does not decode two hours of audio.
//!
//! The module is deliberately independent of the player: it opens its own
//! `Reader`, so a slow analysis cannot stall the audio callback or the decode
//! thread. Results are cached in memory by file identity and CUE span.

use std::collections::HashMap;
use std::collections::VecDeque;
use std::f64::consts::PI;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

use serde::{Deserialize, Serialize};

use crate::decode::{Reader, SAMPLE_RATE};
use crate::error::{Error, Result};
use crate::model::Track;

/// Centre frequencies per octave. 24 gives roughly 240 bands over the audible
/// range, matching the curve's horizontal resolution at full zoom.
pub const BANDS_PER_OCTAVE: f32 = 24.0;
pub const MIN_FREQ: f32 = 20.0;
pub const MAX_FREQ: f32 = 20_000.0;
/// `20 Hz * 2^(239/24) ≈ 19.95 kHz`; the next band would pass 20 kHz.
pub const BAND_COUNT: usize = 240;

const FFT_SIZE: usize = 16_384;
const HOP: usize = FFT_SIZE / 2;
const WINDOW_MS: u64 = 4_000;
const MIN_WINDOWS: u64 = 8;
const MAX_WINDOWS: u64 = 24;
/// Upper bound on decoded audio per analysis. Keeping it fixed is what makes
/// the first analysis cost independent of track duration.
const MAX_COVERAGE_MS: u64 = 96_000;
/// Windows quieter than this are skipped; a quiet intro should not flatten the
/// average towards the noise floor.
const SILENCE_RMS: f32 = 0.001; // -60 dBFS
/// Smallest band level returned, relative to the loudest band.
const MIN_LEVEL_DB: f32 = -120.0;
/// One cached file/span identity per track. A few albums is plenty.
const MAX_CACHE_ENTRIES: usize = 32;

/// Centre frequency of a 1/24-octave band.
pub fn band_frequency(index: usize) -> f32 {
    MIN_FREQ * 2f32.powf(index as f32 / BANDS_PER_OCTAVE)
}

/// Normalized 1/24-octave levels, loudest band at 0 dB.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Spectrum {
    pub bands: Vec<f32>,
    pub coverage_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpectrumStatus {
    /// Nothing to draw: no track, an empty file or an all-silent track.
    #[serde(rename = "none")]
    Unavailable,
    Running,
    Ready,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpectrumResponse {
    pub status: SpectrumStatus,
    /// Identity of the track this answer belongs to. The UI compares it with
    /// the current track so a late answer cannot paint the wrong song.
    pub key: Option<String>,
    #[serde(default)]
    pub bands: Vec<f32>,
    #[serde(default)]
    pub coverage_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl SpectrumResponse {
    fn running(key: String) -> Self {
        Self {
            status: SpectrumStatus::Running,
            key: Some(key),
            bands: Vec::new(),
            coverage_ms: 0,
            message: None,
        }
    }

    fn unavailable(key: Option<String>) -> Self {
        Self {
            status: SpectrumStatus::Unavailable,
            key,
            bands: Vec::new(),
            coverage_ms: 0,
            message: None,
        }
    }
}

/// Stable identity for a track's samples: path, file version and CUE span.
///
/// `mtime`/`size` come from the scanner, so the UI and the daemon derive the
/// same key from the `Track` in `player.state`. Active album references key
/// on their keeper file version + reference state/keeper so keeper changes or
/// invalidation never reuse a stale spectrum cache entry.
pub fn track_key(track: &Track) -> String {
    let (start, end) = track.cue_span().unzip();
    let (media, mtime, size) = if track.is_reference() {
        let media = track.media();
        match fs::metadata(media) {
            Ok(meta) => {
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|duration| duration.as_secs() as i64)
                    .unwrap_or(track.mtime);
                (media, mtime, meta.len())
            }
            Err(_) => (media, track.mtime, track.size),
        }
    } else {
        (track.media(), track.mtime, track.size)
    };
    let reference = track
        .reference
        .as_ref()
        .map(|reference| {
            format!(
                "{}|{}|{}|{}",
                reference.id,
                reference.state.as_str(),
                reference.keeper_path.as_deref().unwrap_or(""),
                reference.invalid_code.as_deref().unwrap_or("")
            )
        })
        .unwrap_or_default();
    format!(
        "{}|{}|{}|{}|{}|{}",
        media,
        mtime,
        size,
        start.unwrap_or(0),
        end.unwrap_or(0),
        reference
    )
}

#[derive(Debug, Clone)]
enum Entry {
    Ready(Spectrum),
    Empty,
    Failed(String),
}

#[derive(Default)]
struct CacheInner {
    entries: HashMap<String, Entry>,
    order: VecDeque<String>,
    running: Option<String>,
}

/// Background analyzer plus a small in-memory cache.
///
/// One analysis runs at a time; a request for a different track while one is
/// running reports `running` for the in-flight key. The UI polls on its 500 ms
/// tick, so the new track starts as soon as the old one finishes.
pub struct SpectrumCache {
    inner: Mutex<CacheInner>,
}

impl Default for SpectrumCache {
    fn default() -> Self {
        Self::new()
    }
}

impl SpectrumCache {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(CacheInner::default()),
        }
    }

    /// Returns the cached answer, starts a background job, or reports the job
    /// that is already in flight.
    pub fn request(self: &Arc<Self>, track: &Track) -> SpectrumResponse {
        let key = track_key(track);
        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());

        if let Some(entry) = inner.entries.get(&key) {
            return response_for(&key, entry);
        }
        if inner.running.as_deref() == Some(key.as_str()) {
            return SpectrumResponse::running(key);
        }
        if let Some(running) = inner.running.clone() {
            return SpectrumResponse::running(running);
        }

        inner.running = Some(key.clone());
        drop(inner);

        let cache = self.clone();
        let job_track = track.clone();
        let job_key = key.clone();
        let spawned = thread::Builder::new()
            .name("v1vid-spectrum".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    analyze_track(&job_track)
                }))
                .unwrap_or_else(|_| Err(Error::Other("spectrum analysis panicked".into())));
                cache.finish(job_key, result);
            });

        if let Err(error) = spawned {
            self.finish(
                key.clone(),
                Err(Error::Other(format!(
                    "cannot start spectrum thread: {error}"
                ))),
            );
        }

        SpectrumResponse::running(key)
    }

    fn finish(&self, key: String, result: Result<Option<Spectrum>>) {
        let entry = match result {
            Ok(Some(spectrum)) if !spectrum.bands.is_empty() => Entry::Ready(spectrum),
            Ok(_) => Entry::Empty,
            Err(error) => Entry::Failed(error.to_string()),
        };

        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        if inner.running.as_deref() == Some(key.as_str()) {
            inner.running = None;
        }
        if inner.entries.insert(key.clone(), entry).is_none() {
            inner.order.push_back(key);
        }

        while inner.entries.len() > MAX_CACHE_ENTRIES {
            let Some(oldest) = inner.order.pop_front() else {
                break;
            };
            inner.entries.remove(&oldest);
        }
    }
}

fn response_for(key: &str, entry: &Entry) -> SpectrumResponse {
    match entry {
        Entry::Ready(spectrum) => SpectrumResponse {
            status: SpectrumStatus::Ready,
            key: Some(key.to_string()),
            bands: spectrum.bands.clone(),
            coverage_ms: spectrum.coverage_ms,
            message: None,
        },
        Entry::Empty => SpectrumResponse::unavailable(Some(key.to_string())),
        Entry::Failed(message) => SpectrumResponse {
            status: SpectrumStatus::Error,
            key: Some(key.to_string()),
            bands: Vec::new(),
            coverage_ms: 0,
            message: Some(message.clone()),
        },
    }
}

/// Positions of the sampled windows inside a track.
///
/// Short tracks are analysed whole (one window at zero). Longer tracks get
/// `duration / 10 s` windows clamped to 8–24, spread over 5–95% of the track.
/// Each returned position leaves room for a full `WINDOW_MS` window.
pub fn sample_starts(duration_ms: u64) -> Vec<u64> {
    let duration = duration_ms.max(1);
    let count = (duration / 10_000).clamp(MIN_WINDOWS, MAX_WINDOWS);
    let window = WINDOW_MS.min(duration);
    let last_start = duration.saturating_sub(window);
    // Malformed headers can report an enormous duration; multiplying in u128
    // keeps the percentage maths defined for the whole u64 range.
    let first = ((u128::from(duration) * 5 / 100).min(u128::from(last_start))) as u64;
    let last = ((u128::from(duration) * 95 / 100).min(u128::from(last_start))) as u64;

    if duration <= MAX_COVERAGE_MS || count <= 1 || last <= first {
        return vec![0];
    }

    (0..count)
        .map(|index| {
            let offset =
                (u128::from(last - first) * u128::from(index) / u128::from(count - 1)) as u64;
            (first + offset).min(last_start)
        })
        .collect()
}

/// Decode and analyse the sampled windows of `track`.
///
/// Public wrapper used by the headless capture role, which renders real
/// spectrum data for the EQ page without a running daemon.
pub fn analyze(track: &Track) -> Result<Option<Spectrum>> {
    analyze_track(track)
}

/// Decode and analyse the sampled windows of `track`.
pub(crate) fn analyze_track(track: &Track) -> Result<Option<Spectrum>> {
    if let Some(error) = track.invalid_reference_error() {
        return Err(Error::Other(error));
    }
    let path = Path::new(track.media());
    if !path.is_file() {
        return Err(Error::Other(format!(
            "spectrum source is missing: {}",
            path.display()
        )));
    }

    let mut reader = Reader::open_span(path, track.cue_span())?;
    let rate = SAMPLE_RATE;
    let mut accumulator = Accumulator::new(rate);

    if track.duration_ms <= MAX_COVERAGE_MS {
        let limit = frames_for(MAX_COVERAGE_MS, rate);
        let samples = read_mono(&mut reader, limit)?;
        accumulator.add_window(&samples);
    } else {
        let window_frames = frames_for(WINDOW_MS, rate);
        for start_ms in sample_starts(track.duration_ms) {
            reader.seek(start_ms)?;
            let samples = read_mono(&mut reader, window_frames)?;
            accumulator.add_window(&samples);
        }
    }

    if accumulator.frames == 0 {
        return Ok(None);
    }

    Ok(Some(Spectrum {
        bands: accumulator.band_levels(),
        coverage_ms: accumulator.coverage_ms(),
    }))
}

fn frames_for(ms: u64, rate: u32) -> usize {
    (ms as u128 * rate as u128 / 1_000) as usize
}

/// Reads at most `limit` mono frames, averaging stereo pairs.
fn read_mono(reader: &mut Reader, limit: usize) -> Result<Vec<f32>> {
    let mut mono = Vec::with_capacity(limit.min(1 << 20));
    while mono.len() < limit {
        let Some(decoded) = reader.next_audio()? else {
            break;
        };
        push_mono(&mut mono, &decoded.samples, limit);
    }
    Ok(mono)
}

fn push_mono(destination: &mut Vec<f32>, interleaved: &[f32], limit: usize) {
    for frame in interleaved.as_chunks::<2>().0 {
        if destination.len() >= limit {
            return;
        }
        destination.push(0.5 * (frame[0] + frame[1]));
    }
}

/// Iterative radix-2 FFT with precomputed twiddles and swaps.
///
/// The dependency list has no FFT crate, and the analysis needs exactly one
/// transform size, so a small in-tree implementation is cheaper than pulling
/// one in (and keeps the licence surface unchanged).
struct Fft {
    twiddle_re: Vec<f32>,
    twiddle_im: Vec<f32>,
    swaps: Vec<(usize, usize)>,
}

impl Fft {
    fn new(size: usize) -> Self {
        let mut twiddle_re = Vec::with_capacity(size / 2);
        let mut twiddle_im = Vec::with_capacity(size / 2);
        for index in 0..size / 2 {
            let angle = -2.0 * std::f64::consts::PI * index as f64 / size as f64;
            twiddle_re.push(angle.cos() as f32);
            twiddle_im.push(angle.sin() as f32);
        }

        let mut swaps = Vec::new();
        let mut reversed = 0usize;
        for index in 1..size {
            let mut bit = size >> 1;
            while reversed & bit != 0 {
                reversed ^= bit;
                bit >>= 1;
            }
            reversed |= bit;
            if index < reversed {
                swaps.push((index, reversed));
            }
        }

        Self {
            twiddle_re,
            twiddle_im,
            swaps,
        }
    }

    fn transform(&self, re: &mut [f32], im: &mut [f32]) {
        let size = re.len();
        for &(left, right) in &self.swaps {
            re.swap(left, right);
            im.swap(left, right);
        }

        let mut length = 2;
        while length <= size {
            let step = size / length;
            let half = length / 2;
            for start in (0..size).step_by(length) {
                for k in 0..half {
                    let twiddle = k * step;
                    let wr = self.twiddle_re[twiddle];
                    let wi = self.twiddle_im[twiddle];
                    let even = start + k;
                    let odd = even + half;
                    let tr = wr * re[odd] - wi * im[odd];
                    let ti = wr * im[odd] + wi * re[odd];
                    re[odd] = re[even] - tr;
                    im[odd] = im[even] - ti;
                    re[even] += tr;
                    im[even] += ti;
                }
            }
            length <<= 1;
        }
    }
}

/// The FFT plan is fixed-size and read-only, so every analysis shares one
/// instance instead of recomputing 8k twiddles and the bit-reversal table.
fn fft_plan() -> &'static Fft {
    static PLAN: OnceLock<Fft> = OnceLock::new();
    PLAN.get_or_init(|| Fft::new(FFT_SIZE))
}

/// Hann window for [`FFT_SIZE`], shared for the same reason as the plan.
fn hann_window() -> &'static [f32] {
    static WINDOW: OnceLock<Vec<f32>> = OnceLock::new();
    WINDOW.get_or_init(|| {
        (0..FFT_SIZE)
            .map(|index| {
                let phase = 2.0 * PI * index as f64 / (FFT_SIZE - 1) as f64;
                (0.5 - 0.5 * phase.cos()) as f32
            })
            .collect()
    })
}

/// Accumulates the average power spectrum of non-silent windows.
struct Accumulator {
    fft: &'static Fft,
    window: &'static [f32],
    power: Vec<f64>,
    frames: u64,
    samples: u64,
    rate: u32,
    scratch_re: Vec<f32>,
    scratch_im: Vec<f32>,
}

impl Accumulator {
    fn new(rate: u32) -> Self {
        Self {
            fft: fft_plan(),
            window: hann_window(),
            power: vec![0.0; FFT_SIZE / 2],
            frames: 0,
            samples: 0,
            rate,
            scratch_re: vec![0.0; FFT_SIZE],
            scratch_im: vec![0.0; FFT_SIZE],
        }
    }

    /// Adds one sampled window. Returns false when the window is too short or
    /// effectively silent.
    fn add_window(&mut self, mono: &[f32]) -> bool {
        if mono.len() < FFT_SIZE {
            return false;
        }
        let rms =
            (mono.iter().map(|sample| sample * sample).sum::<f32>() / mono.len() as f32).sqrt();
        if !rms.is_finite() || rms < SILENCE_RMS {
            return false;
        }

        let mut start = 0;
        while start + FFT_SIZE <= mono.len() {
            for index in 0..FFT_SIZE {
                self.scratch_re[index] = mono[start + index] * self.window[index];
                self.scratch_im[index] = 0.0;
            }
            self.fft
                .transform(&mut self.scratch_re, &mut self.scratch_im);

            for bin in 0..FFT_SIZE / 2 {
                let re = self.scratch_re[bin] as f64;
                let im = self.scratch_im[bin] as f64;
                self.power[bin] += re * re + im * im;
            }

            self.frames += 1;
            start += HOP;
        }

        self.samples += mono.len() as u64;
        true
    }

    fn coverage_ms(&self) -> u64 {
        self.samples * 1_000 / self.rate.max(1) as u64
    }

    /// Reduces the averaged bin power to 1/24-octave bands and normalizes the
    /// loudest band to 0 dB.
    fn band_levels(&self) -> Vec<f32> {
        let bin_hz = self.rate as f64 / FFT_SIZE as f64;
        let max_bin = FFT_SIZE / 2 - 1;
        let half_band = 2f64.powf(0.5 / BANDS_PER_OCTAVE as f64);
        let mut levels = Vec::with_capacity(BAND_COUNT);

        for index in 0..BAND_COUNT {
            let center = band_frequency(index) as f64;
            let low = center / half_band;
            let high = center * half_band;
            let first = (low / bin_hz).ceil() as usize;
            let last = ((high / bin_hz).floor() as usize).min(max_bin);

            let power = if first <= last {
                let count = (last - first + 1) as f64;
                self.power[first..=last].iter().sum::<f64>() / count
            } else {
                // A 1/24-octave band at 20 Hz is narrower than one 48 kHz FFT
                // bin. Interpolate the power density at the centre instead of
                // leaving a hole in the low end.
                let position = center / bin_hz;
                let lower = (position.floor() as usize).min(max_bin);
                let upper = (lower + 1).min(max_bin);
                let fraction = position - lower as f64;
                self.power[lower] * (1.0 - fraction) + self.power[upper] * fraction
            };

            levels.push(10.0 * power.max(1e-30).log10() as f32);
        }

        let loudest = levels.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        levels
            .into_iter()
            .map(|level| (level - loudest).max(MIN_LEVEL_DB))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn peak_band(bands: &[f32]) -> usize {
        bands
            .iter()
            .enumerate()
            .max_by(|left, right| left.1.total_cmp(right.1))
            .map(|(index, _)| index)
            .unwrap_or(0)
    }

    #[test]
    fn band_frequencies_span_the_audible_range() {
        assert!((band_frequency(0) - 20.0).abs() < 1e-4);
        let last = band_frequency(BAND_COUNT - 1);
        assert!(last > 19_000.0 && last < MAX_FREQ);
    }

    #[test]
    fn a_tone_lands_in_its_own_band() {
        let rate = 48_000;
        let mut accumulator = Accumulator::new(rate);
        let tone: Vec<f32> = (0..FFT_SIZE)
            .map(|index| {
                let phase = 2.0 * PI * 1_000.0 * index as f64 / rate as f64;
                (0.5 * phase.sin()) as f32
            })
            .collect();
        assert!(accumulator.add_window(&tone));

        let bands = accumulator.band_levels();
        assert_eq!(bands.len(), BAND_COUNT);
        assert!(bands[peak_band(&bands)] == 0.0);

        let peak = band_frequency(peak_band(&bands));
        assert!(
            (peak - 1_000.0).abs() < 100.0,
            "peak at {peak} Hz, expected ~1 kHz"
        );
    }

    #[test]
    fn silence_is_skipped_and_short_windows_are_ignored() {
        let mut accumulator = Accumulator::new(48_000);
        assert!(!accumulator.add_window(&vec![0.0; FFT_SIZE]));
        assert!(!accumulator.add_window(&vec![0.1; FFT_SIZE - 1]));
        assert_eq!(accumulator.frames, 0);
        assert_eq!(accumulator.coverage_ms(), 0);
    }

    #[test]
    fn window_positions_stay_inside_the_track_and_are_bounded() {
        for duration in [1_000, 30_000, 96_000, 100_000, 600_000, 7_200_000] {
            let starts = sample_starts(duration);
            assert!(!starts.is_empty());
            assert!(starts.len() <= MAX_WINDOWS as usize);
            for &start in &starts {
                assert!(start + WINDOW_MS.min(duration) <= duration);
            }
        }

        // A two-hour track gets the full 24 windows, the short one just zero.
        assert_eq!(sample_starts(7_200_000).len(), 24);
        assert_eq!(sample_starts(30_000), vec![0]);
    }

    #[test]
    fn enormous_durations_do_not_overflow_window_positions() {
        let starts = sample_starts(u64::MAX);
        assert_eq!(starts.len(), MAX_WINDOWS as usize);
        let last_start = u64::MAX - WINDOW_MS;
        assert!(starts.iter().all(|&start| start <= last_start));
    }

    #[test]
    fn track_key_separates_cue_spans_and_file_versions() {
        let base = Track {
            path: "/music/album.flac#cue1".into(),
            media_path: Some("/music/album.flac".into()),
            cue_start_ms: Some(0),
            cue_end_ms: Some(60_000),
            mtime: 10,
            size: 1_000,
            ..Track::default()
        };
        let mut other_span = base.clone();
        other_span.cue_start_ms = Some(60_000);
        other_span.cue_end_ms = Some(120_000);
        let mut other_version = base.clone();
        other_version.mtime = 11;

        assert_ne!(track_key(&base), track_key(&other_span));
        assert_ne!(track_key(&base), track_key(&other_version));
        assert_eq!(track_key(&base), track_key(&base.clone()));
    }

    #[test]
    fn wav_analysis_finds_a_one_khz_tone() {
        let path = std::env::temp_dir().join(format!(
            "v1vid-spectrum-{}-{}.wav",
            std::process::id(),
            scratch_suffix()
        ));
        write_wav(&path, 48_000, 2, |index| {
            let phase = 2.0 * PI * 1_000.0 * index as f64 / 48_000.0;
            (0.5 * phase.sin()) as f32
        })
        .expect("write wav");

        let track = Track {
            path: path.to_string_lossy().into_owned(),
            duration_ms: 2_000,
            ..Track::default()
        };
        let spectrum = analyze_track(&track).expect("analyse").expect("bands");
        let peak = band_frequency(peak_band(&spectrum.bands));
        assert!(
            (peak - 1_000.0).abs() < 100.0,
            "peak at {peak} Hz, expected ~1 kHz"
        );
        assert!(spectrum.coverage_ms >= 1_900);

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn an_empty_track_has_no_spectrum() {
        let path = std::env::temp_dir().join(format!(
            "v1vid-spectrum-silent-{}-{}.wav",
            std::process::id(),
            scratch_suffix()
        ));
        write_wav(&path, 48_000, 2, |_| 0.0).expect("write wav");

        let track = Track {
            path: path.to_string_lossy().into_owned(),
            duration_ms: 2_000,
            ..Track::default()
        };
        assert!(analyze_track(&track).expect("analyse").is_none());

        let _ = std::fs::remove_file(path);
    }

    /// The test harness names the thread after the full test path
    /// (`spectrum::tests::...`), and a Windows file name cannot contain `:`.
    fn scratch_suffix() -> String {
        std::thread::current()
            .name()
            .unwrap_or("test")
            .replace("::", "-")
    }

    /// Minimal 16-bit mono PCM WAV writer for the tests.
    fn write_wav(
        path: &Path,
        rate: u32,
        seconds: u32,
        mut sample: impl FnMut(usize) -> f32,
    ) -> std::io::Result<()> {
        let frames = rate as usize * seconds as usize;
        let data_bytes = frames * 2;
        let mut file = std::fs::File::create(path)?;
        file.write_all(b"RIFF")?;
        file.write_all(&((36 + data_bytes) as u32).to_le_bytes())?;
        file.write_all(b"WAVEfmt ")?;
        file.write_all(&16u32.to_le_bytes())?;
        file.write_all(&1u16.to_le_bytes())?;
        file.write_all(&1u16.to_le_bytes())?;
        file.write_all(&rate.to_le_bytes())?;
        file.write_all(&(rate * 2).to_le_bytes())?;
        file.write_all(&2u16.to_le_bytes())?;
        file.write_all(&16u16.to_le_bytes())?;
        file.write_all(b"data")?;
        file.write_all(&(data_bytes as u32).to_le_bytes())?;
        for index in 0..frames {
            let value = (sample(index).clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
            file.write_all(&value.to_le_bytes())?;
        }
        Ok(())
    }
}
