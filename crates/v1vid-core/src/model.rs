use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::references::{ReferenceState, TrackReference};
use crate::spatial::CrossfeedPreset;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Track {
    #[serde(default)]
    pub id: i64,
    pub path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub artist: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub album: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album_artist: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_no: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disc_no: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub genre: Option<String>,
    #[serde(default)]
    pub duration_ms: u64,
    /// Audio bitrate in kbps (lofty's unit; the DSD scan path derives the same
    /// unit from its sample rate and channel count).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate: Option<u32>,
    /// Sample rate in Hz.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_path: Option<String>,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub mtime: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaygain_track_gain: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaygain_track_peak: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaygain_album_gain: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaygain_album_peak: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lufs: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lufs_peak: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album_lufs: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album_lufs_peak: Option<f32>,
    /// Audio file that holds the samples. `None` for ordinary files; a CUE
    /// virtual track keeps the whole-file path here while `path` carries the
    /// `#cueN` fragment that makes the row unique.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_path: Option<String>,
    /// Album reference declaration/resolution state for a virtual track.
    /// Mutually exclusive with CUE spans; `media_path` remains CUE-only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<TrackReference>,
    /// Start of this track inside [`Self::media`], for CUE virtual tracks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cue_start_ms: Option<u64>,
    /// End of this track inside [`Self::media`], for CUE virtual tracks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cue_end_ms: Option<u64>,
}

impl Track {
    /// Filesystem path of the audio data — [`Self::path`] unless this row is a
    /// CUE virtual track; active album references resolve to their keeper.
    /// Invalid references intentionally do not resolve; callers must reject
    /// them before playback/analysis.
    pub fn media(&self) -> &str {
        if let Some(reference) = &self.reference
            && reference.state == ReferenceState::Active
            && let Some(keeper) = reference.keeper_path.as_deref()
        {
            return keeper;
        }
        self.media_path.as_deref().unwrap_or(&self.path)
    }

    pub fn is_reference(&self) -> bool {
        self.reference.is_some()
    }

    pub fn is_cue(&self) -> bool {
        self.cue_span().is_some() || self.media_path.is_some()
    }

    /// Explicit reason an invalid album reference cannot be played/analyzed.
    pub fn invalid_reference_error(&self) -> Option<String> {
        let reference = self.reference.as_ref()?;
        if reference.state == ReferenceState::Active {
            return None;
        }
        let code = reference
            .invalid_code
            .as_deref()
            .unwrap_or("invalid_reference");
        Some(match reference.invalid_detail.as_deref() {
            Some(detail) if !detail.trim().is_empty() => {
                format!("专辑引用已失效（{code}）：{}（{detail}）", self.path)
            }
            _ => format!("专辑引用已失效（{code}）：{}", self.path),
        })
    }

    pub fn is_reference_active(&self) -> bool {
        self.reference
            .as_ref()
            .is_some_and(|reference| reference.state == ReferenceState::Active)
    }

    pub fn reference_state(&self) -> Option<ReferenceState> {
        self.reference.as_ref().map(|reference| reference.state)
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

/// Which control owns the main volume slider right now.
///
/// `Software` is the normal DSP gain. `Hardware` means the DSP is bypassed and
/// the slider is driving an output mixer. `Unavailable` means the DSP must be
/// bypassed for bit-perfect/native playback, but the current output exposes no
/// hardware volume control: the samples stay untouched and the UI must disable
/// the slider instead of silently applying software gain or showing a stale
/// value from another output.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VolumeControl {
    #[default]
    Software,
    Hardware,
    Unavailable,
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
    /// True while [`AudioMode::Bitperfect`] is actually in effect and no DSP
    /// or software gain is being applied. Hardware volume availability is
    /// reported separately by [`Self::volume_control`].
    #[serde(default)]
    pub bitperfect: bool,
    /// Explicit volume-control state for the current output. `None` only
    /// appears for states from an older daemon; use [`Self::effective_volume_control`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume_control: Option<VolumeControl>,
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
    /// Advanced spatial processing master switch.
    #[serde(default)]
    pub spatial_enabled: bool,
    /// Fixed FIR processing latency in frames; playback position is displayed
    /// with this compensation while convolution is active.
    #[serde(default)]
    pub spatial_latency_frames: u32,
    #[serde(default)]
    pub spatial_latency_ms: f32,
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
    pub crossfeed: CrossfeedPreset,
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

    /// Volume-control state, with a fallback for an older daemon that does
    /// not send the explicit field yet.
    pub fn effective_volume_control(&self) -> VolumeControl {
        if let Some(control) = self.volume_control {
            return control;
        }
        if !self.dsp_bypassed() {
            return VolumeControl::Software;
        }
        if self.hardware_volume.is_some() {
            VolumeControl::Hardware
        } else {
            VolumeControl::Unavailable
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_json_omits_unset_optional_and_empty_text_fields() {
        let track = Track {
            path: "/music/a.flac".into(),
            title: "A".into(),
            ..Track::default()
        };
        let value = serde_json::to_value(&track).unwrap();
        let object = value.as_object().unwrap();
        assert_eq!(
            object.get("path"),
            Some(&serde_json::json!("/music/a.flac"))
        );
        assert_eq!(object.get("title"), Some(&serde_json::json!("A")));
        assert!(!object.contains_key("album"), "{value}");
        assert!(!object.contains_key("cover_path"), "{value}");
        assert!(!object.contains_key("cue_start_ms"), "{value}");
        assert!(!object.contains_key("replaygain_track_gain"), "{value}");

        let decoded: Track = serde_json::from_value(value).unwrap();
        assert_eq!(decoded.path, track.path);
        assert_eq!(decoded.title, track.title);
        assert!(decoded.album.is_empty());
        assert_eq!(decoded.cover_path, None);
        assert_eq!(decoded.cue_start_ms, None);

        // A minimal row from an older or newer peer still fills in defaults.
        let minimal: Track = serde_json::from_str(r#"{"path":"/music/b.flac"}"#).unwrap();
        assert_eq!(minimal.path, "/music/b.flac");
        assert!(minimal.title.is_empty());
        assert_eq!(minimal.track_no, None);
    }

    #[test]
    fn track_json_round_trips_set_optional_fields() {
        let track = Track {
            id: 9,
            path: "/music/album/track.flac#cue1".into(),
            title: "Title".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            album_artist: Some("Album Artist".into()),
            track_no: Some(3),
            disc_no: Some(1),
            year: Some(1999),
            genre: Some("Jazz".into()),
            duration_ms: 180_000,
            bitrate: Some(950),
            sample_rate: Some(44_100),
            channels: Some(2),
            codec: Some("Flac".into()),
            cover_path: Some("/covers/a.jpg".into()),
            size: 1234,
            mtime: 5678,
            replaygain_track_gain: Some(-2.5),
            replaygain_track_peak: Some(0.9),
            replaygain_album_gain: Some(-2.0),
            replaygain_album_peak: Some(0.8),
            lufs: Some(-14.0),
            lufs_peak: Some(0.9),
            album_lufs: Some(-13.0),
            album_lufs_peak: Some(1.0),
            media_path: Some("/music/album/track.flac".into()),
            reference: None,
            cue_start_ms: Some(1_000),
            cue_end_ms: Some(2_000),
        };
        let value = serde_json::to_value(&track).unwrap();
        let decoded: Track = serde_json::from_value(value).unwrap();
        assert_eq!(decoded.path, track.path);
        assert_eq!(decoded.album_artist, track.album_artist);
        assert_eq!(decoded.genre, track.genre);
        assert_eq!(decoded.codec, track.codec);
        assert_eq!(decoded.cover_path, track.cover_path);
        assert_eq!(decoded.media_path, track.media_path);
        assert_eq!(decoded.cue_start_ms, track.cue_start_ms);
        assert_eq!(decoded.cue_end_ms, track.cue_end_ms);
    }

    #[test]
    fn a_shared_fallback_still_counts_as_a_dsp_bypass() {
        let state = PlayerState {
            audio_mode: AudioMode::Bitperfect,
            bitperfect: false,
            ..PlayerState::default()
        };
        assert!(state.dsp_bypassed());
        assert_eq!(state.effective_volume_control(), VolumeControl::Unavailable);

        assert!(!PlayerState::default().dsp_bypassed());

        let explicit = PlayerState {
            audio_mode: AudioMode::Bitperfect,
            bitperfect: true,
            volume_control: Some(VolumeControl::Unavailable),
            hardware_volume: Some(0.2),
            ..PlayerState::default()
        };
        assert_eq!(
            explicit.effective_volume_control(),
            VolumeControl::Unavailable
        );

        let legacy = PlayerState {
            audio_mode: AudioMode::Bitperfect,
            bitperfect: true,
            hardware_volume: Some(0.2),
            ..PlayerState::default()
        };
        assert_eq!(legacy.effective_volume_control(), VolumeControl::Hardware);

        let software = PlayerState {
            volume_control: Some(VolumeControl::Software),
            ..PlayerState::default()
        };
        assert_eq!(software.effective_volume_control(), VolumeControl::Software);

        let native = PlayerState {
            native_dsd: true,
            ..PlayerState::default()
        };
        assert!(native.dsp_bypassed());
    }
}
