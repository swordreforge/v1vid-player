use std::sync::Arc;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Track {
    #[serde(default)]
    pub id: i64,
    pub path: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub album: String,
    #[serde(default)]
    pub album_artist: Option<String>,
    #[serde(default)]
    pub track_no: Option<u32>,
    #[serde(default)]
    pub disc_no: Option<u32>,
    #[serde(default)]
    pub year: Option<i32>,
    #[serde(default)]
    pub genre: Option<String>,
    #[serde(default)]
    pub duration_ms: u64,
    /// Audio bitrate in kbps (lofty's unit; the DSD scan path derives the same
    /// unit from its sample rate and channel count).
    #[serde(default)]
    pub bitrate: Option<u32>,
    /// Sample rate in Hz.
    #[serde(default)]
    pub sample_rate: Option<u32>,
    #[serde(default)]
    pub channels: Option<u32>,
    #[serde(default)]
    pub codec: Option<String>,
    #[serde(default)]
    pub cover_path: Option<String>,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub mtime: i64,
    #[serde(default)]
    pub replaygain_track_gain: Option<f32>,
    #[serde(default)]
    pub replaygain_track_peak: Option<f32>,
    #[serde(default)]
    pub replaygain_album_gain: Option<f32>,
    #[serde(default)]
    pub replaygain_album_peak: Option<f32>,
    #[serde(default)]
    pub lufs: Option<f32>,
    #[serde(default)]
    pub lufs_peak: Option<f32>,
    #[serde(default)]
    pub album_lufs: Option<f32>,
    #[serde(default)]
    pub album_lufs_peak: Option<f32>,
    /// Audio file that holds the samples. `None` for ordinary files; a CUE
    /// virtual track keeps the whole-file path here while `path` carries the
    /// `#cueN` fragment that makes the row unique.
    #[serde(default)]
    pub media_path: Option<String>,
    /// Start of this track inside [`Self::media`], for CUE virtual tracks.
    #[serde(default)]
    pub cue_start_ms: Option<u64>,
    /// End of this track inside [`Self::media`], for CUE virtual tracks.
    #[serde(default)]
    pub cue_end_ms: Option<u64>,
}

impl Track {
    /// Filesystem path of the audio data — [`Self::path`] unless this row is a
    /// CUE virtual track.
    pub fn media(&self) -> &str {
        self.media_path.as_deref().unwrap_or(&self.path)
    }

    /// Byte range of this track inside [`Self::media`], when it is a CUE span.
    pub fn cue_span(&self) -> Option<(u64, u64)> {
        match (self.cue_start_ms, self.cue_end_ms) {
            (Some(start), Some(end)) if end > start => Some((start, end)),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ReplayGainMode {
    #[default]
    Off,
    Track,
    Album,
}

impl ReplayGainMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ReplayGainMode::Off => "off",
            ReplayGainMode::Track => "track",
            ReplayGainMode::Album => "album",
        }
    }

    pub fn as_u8(self) -> u8 {
        match self {
            ReplayGainMode::Off => 0,
            ReplayGainMode::Track => 1,
            ReplayGainMode::Album => 2,
        }
    }

    pub fn from_u8(value: u8) -> Self {
        match value {
            1 => ReplayGainMode::Track,
            2 => ReplayGainMode::Album,
            _ => ReplayGainMode::Off,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AudioMode {
    /// Everything is resampled to 48 kHz and mixed in f32, as it always was.
    #[default]
    Fixed48,
    /// The output stream follows the track's sample rate; the PipeWire graph is
    /// forced to that rate so it does not resample in between.
    Follow,
    /// `Follow` plus bypassing everything that changes the samples: software
    /// volume, EQ, crossfeed, ReplayGain and crossfade.
    Bitperfect,
}

impl AudioMode {
    pub fn as_str(self) -> &'static str {
        match self {
            AudioMode::Fixed48 => "fixed48",
            AudioMode::Follow => "follow",
            AudioMode::Bitperfect => "bitperfect",
        }
    }

    pub fn as_u8(self) -> u8 {
        match self {
            AudioMode::Fixed48 => 0,
            AudioMode::Follow => 1,
            AudioMode::Bitperfect => 2,
        }
    }

    pub fn from_u8(value: u8) -> Self {
        match value {
            1 => AudioMode::Follow,
            2 => AudioMode::Bitperfect,
            _ => AudioMode::Fixed48,
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "fixed48" | "fixed" | "48k" => Some(AudioMode::Fixed48),
            "follow" | "auto" => Some(AudioMode::Follow),
            "bitperfect" | "bit-perfect" => Some(AudioMode::Bitperfect),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum CrossfeedMode {
    #[default]
    Off,
    Weak,
    Strong,
}

impl CrossfeedMode {
    pub fn as_str(self) -> &'static str {
        match self {
            CrossfeedMode::Off => "off",
            CrossfeedMode::Weak => "weak",
            CrossfeedMode::Strong => "strong",
        }
    }

    pub fn as_u8(self) -> u8 {
        match self {
            CrossfeedMode::Off => 0,
            CrossfeedMode::Weak => 1,
            CrossfeedMode::Strong => 2,
        }
    }

    pub fn from_u8(value: u8) -> Self {
        match value {
            1 => CrossfeedMode::Weak,
            2 => CrossfeedMode::Strong,
            _ => CrossfeedMode::Off,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LyricsLayer {
    #[default]
    Overlay,
    Background,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PlaybackStatus {
    #[default]
    Stopped,
    Playing,
    Paused,
}

impl PlaybackStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            PlaybackStatus::Stopped => "stopped",
            PlaybackStatus::Playing => "playing",
            PlaybackStatus::Paused => "paused",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LoopMode {
    #[default]
    Off,
    All,
    One,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DsdMode {
    #[default]
    Auto,
    Pcm,
    Native,
    /// DSD over PCM, for platforms without a raw DSD endpoint.
    Dop,
}

impl DsdMode {
    pub fn as_str(self) -> &'static str {
        match self {
            DsdMode::Auto => "auto",
            DsdMode::Pcm => "pcm",
            DsdMode::Native => "native",
            DsdMode::Dop => "dop",
        }
    }

    pub fn as_u8(self) -> u8 {
        match self {
            DsdMode::Auto => 0,
            DsdMode::Pcm => 1,
            DsdMode::Native => 2,
            DsdMode::Dop => 3,
        }
    }

    pub fn from_u8(value: u8) -> Self {
        match value {
            1 => DsdMode::Pcm,
            2 => DsdMode::Native,
            3 => DsdMode::Dop,
            _ => DsdMode::Auto,
        }
    }
}

/// DSD rates the native path may be told to accept, as multiples of 44.1 kHz.
///
/// They are also the only values the safety ceiling can take; DSD rates that
/// are not on this list are not accepted by the readers in the first place.
pub const DSD_MAX_CHOICES: [u32; 5] = [64, 128, 256, 512, 1024];

/// Default ceiling for the native passthrough path.
///
/// DSD256 is what practically every USB DAC handles. A wider advertisement
/// (PipeWire reports a *range*, not a capability list, and ALSA descriptors are
/// often optimistic) is not evidence that the hardware really accepts it, so
/// the automatic choice stops here unless the user raises the ceiling.
pub const DSD_MAX_DEFAULT: u32 = 256;

pub fn dsd_max_is_valid(value: u32) -> bool {
    DSD_MAX_CHOICES.contains(&value)
}

fn default_dsd_max() -> u32 {
    DSD_MAX_DEFAULT
}

/// How a DSD source actually reaches the output.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DsdForm {
    /// Raw passthrough: the DAC receives the file's own DSD rate.
    Native,
    /// Down-converted passthrough. Reserved: the 1-bit rate reducer is not
    /// implemented, and the UI paints it in the accent colour so it never reads
    /// as a plain native stream.
    Converted,
    /// The FIR→PCM reader; what every DSD file falls back to.
    #[default]
    Pcm,
}

impl DsdForm {
    pub fn as_str(self) -> &'static str {
        match self {
            DsdForm::Native => "native",
            DsdForm::Converted => "converted",
            DsdForm::Pcm => "pcm",
        }
    }
}

impl LoopMode {
    pub fn as_str(self) -> &'static str {
        match self {
            LoopMode::Off => "off",
            LoopMode::All => "all",
            LoopMode::One => "one",
        }
    }

    pub fn as_u8(self) -> u8 {
        match self {
            LoopMode::Off => 0,
            LoopMode::All => 1,
            LoopMode::One => 2,
        }
    }

    pub fn from_u8(value: u8) -> Self {
        match value {
            1 => LoopMode::All,
            2 => LoopMode::One,
            _ => LoopMode::Off,
        }
    }
}

fn default_loudness_amount() -> f32 {
    1.0
}

/// How urgent the toolbar's output notice is.
///
/// A degraded fallback (a DSD file above the ceiling, a virtual sink at
/// startup) is a warning; a sink that disappeared under playback is an error.
/// The UI colours them differently so a fallback does not read as a failure.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum NoticeLevel {
    Info,
    Warn,
    #[default]
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PlayerState {
    #[serde(default)]
    pub status: PlaybackStatus,
    /// Shared with the decoder's queue and pending state so polling the
    /// player state clones a reference instead of every track field.
    #[serde(default)]
    pub track: Option<Arc<Track>>,
    #[serde(default)]
    pub position_ms: u64,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub volume: f32,
    #[serde(default)]
    pub queue_len: usize,
    #[serde(default)]
    pub queue_index: usize,
    #[serde(default)]
    pub loop_mode: LoopMode,
    #[serde(default)]
    pub crossfade_ms: u64,
    #[serde(default)]
    pub dsd_mode: DsdMode,
    /// Highest DSD multiple the native path may use; `auto` and `native` share
    /// it. Anything above it is played as PCM.
    #[serde(default = "default_dsd_max")]
    pub dsd_max: u32,
    /// Whether an over-limit file may be down-converted instead of sent to PCM.
    #[serde(default)]
    pub dsd_convert: bool,
    #[serde(default)]
    pub native_dsd: bool,
    /// Which of the three DSD forms produced the current samples.
    #[serde(default)]
    pub dsd_form: DsdForm,
    /// How the output rate is chosen and whether the DSP path is bypassed.
    #[serde(default)]
    pub audio_mode: AudioMode,
    /// Sample rate the output stream is currently running at.
    #[serde(default)]
    pub output_rate: u32,
    /// True while [`AudioMode::Bitperfect`] is actually in effect (a hardware
    /// volume is available and no DSP is being applied).
    #[serde(default)]
    pub bitperfect: bool,
    #[serde(default)]
    pub hardware_volume: Option<f32>,
    /// Description of the sink the player is bound to, so the bar can name
    /// the device behind the hardware-volume slider.
    #[serde(default)]
    pub output_device: Option<String>,
    #[serde(default)]
    pub eq_enabled: bool,
    #[serde(default)]
    pub eq_preset: String,
    /// Advanced spatial processing master switch (M4.0 skeleton; DSP stages
    /// are added in later milestones).
    #[serde(default)]
    pub spatial_enabled: bool,
    /// Volume-dependent equal-loudness compensation.
    #[serde(default)]
    pub loudness_enabled: bool,
    /// Strength of the loudness compensation, 0..=1.
    #[serde(default = "default_loudness_amount")]
    pub loudness_amount: f32,
    #[serde(default)]
    pub replaygain_mode: ReplayGainMode,
    #[serde(default)]
    pub replaygain_target_lufs: f32,
    #[serde(default)]
    pub crossfeed: CrossfeedMode,
    /// Set when the current output disappears or only a virtual sink remains.
    #[serde(default)]
    pub output_notice: Option<String>,
    #[serde(default)]
    pub notice_level: NoticeLevel,
}

impl PlayerState {
    /// True while the software DSP is bypassed. This stays true after a
    /// backend falls back to shared output: `bitperfect` correctly turns
    /// false, but volume still goes to the DAC mixer and EQ is still off.
    pub fn dsp_bypassed(&self) -> bool {
        self.bitperfect || self.native_dsd || self.audio_mode == AudioMode::Bitperfect
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shared_fallback_still_counts_as_a_dsp_bypass() {
        let state = PlayerState {
            audio_mode: AudioMode::Bitperfect,
            bitperfect: false,
            ..PlayerState::default()
        };
        assert!(state.dsp_bypassed());

        assert!(!PlayerState::default().dsp_bypassed());

        let native = PlayerState {
            native_dsd: true,
            ..PlayerState::default()
        };
        assert!(native.dsp_bypassed());
    }
}
