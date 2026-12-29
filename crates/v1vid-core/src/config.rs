use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::eq::EqConfig;
use crate::equal_loudness::EqualLoudnessConfig;
use crate::error::Result;
use crate::model::{AudioMode, DsdMode, LyricsLayer, ReplayGainMode};
use crate::paths;
use crate::sink::OutputPreference;
use crate::spatial::{CrossfeedConfig, CrossfeedPreset, SpatialConfig};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    #[serde(default = "default_music_roots")]
    pub music_roots: Vec<PathBuf>,
    #[serde(default = "default_volume")]
    pub volume: f32,
    /// Legacy single hardware mixer volume from older builds. Kept for config
    /// compatibility and for older readers; the player restores per-device
    /// levels from [`Self::hardware_volumes`] instead.
    #[serde(default)]
    pub hardware_volume: Option<f32>,
    /// Last hardware volume per stable output-device key (`alsa_card...`,
    /// `bluez_card...`, Windows endpoint id). A level is only restored when
    /// the same device is selected again.
    #[serde(default)]
    pub hardware_volumes: BTreeMap<String, f32>,
    #[serde(default)]
    pub dsd_mode: DsdMode,
    /// Highest DSD multiple allowed into the native passthrough path
    /// (64/128/256/512/1024). `auto` and `native` both obey it; a file above it
    /// is played as PCM rather than trusting a device's advertised range.
    #[serde(default = "default_dsd_max")]
    pub dsd_max: u32,
    /// Whether a file above `dsd_max` may be down-converted and still played
    /// through the native path ("原生(转换版)").
    ///
    /// Off by default: the 1-bit re-modulator is measurably worse than PCM at
    /// the top octave, so it is an explicit choice, never a silent fallback.
    #[serde(default)]
    pub dsd_convert: bool,
    /// Rate selection and DSP bypass policy.
    #[serde(default)]
    pub audio_mode: AudioMode,
    #[serde(default)]
    pub eq: EqConfig,
    /// Advanced spatial processing (matrix, per-channel EQ, crossfeed, FIR).
    /// Disabled by default; old configs load it through `serde(default)`.
    #[serde(default)]
    pub spatial: SpatialConfig,
    /// Volume-dependent equal-loudness compensation.
    #[serde(default)]
    pub equal_loudness: EqualLoudnessConfig,
    #[serde(default)]
    pub replaygain_mode: ReplayGainMode,
    #[serde(default = "default_replaygain_target")]
    pub replaygain_target_lufs: f32,
    /// Legacy pre-spatial crossfeed field. Read once and migrated into
    /// `spatial.crossfeed` by [`Config::load_from`], never serialized again.
    #[serde(default, rename = "crossfeed", skip_serializing)]
    legacy_crossfeed: Option<serde_json::Value>,
    #[serde(default)]
    pub lyrics_layer: LyricsLayer,
    /// Sink the player keeps as the system default while it is available.
    /// `None` means plain follow-the-system-default behaviour.
    #[serde(default)]
    pub output_preferred: Option<OutputPreference>,
    /// Base URL of a Meting-compatible lyric service, tried after the built-in
    /// source finds nothing.
    ///
    /// Left configurable because the public instances come and go, and because
    /// a self-hosted one keeps the requests off someone else's server. Empty
    /// means the fallback is off.
    #[serde(default)]
    pub meting_url: String,
    /// Whether a file without an embedded picture may borrow a sidecar image
    /// (`cover.jpg`, `folder.jpg`, ...) from its directory.
    ///
    /// On by default: the fallback guesses, and showing an unrelated cover as
    /// if it were the track's own is worse than showing none. Turning it off
    /// only affects the next scan; existing rows keep what they were indexed
    /// with until then.
    #[serde(default = "default_true")]
    pub strict_covers: bool,
}

fn default_true() -> bool {
    true
}

fn default_dsd_max() -> u32 {
    crate::model::DSD_MAX_DEFAULT
}

fn default_replaygain_target() -> f32 {
    crate::replaygain::R128_TARGET_LUFS
}

fn default_volume() -> f32 {
    0.7
}

fn default_music_root() -> PathBuf {
    // The platform's music folder: `XDG_MUSIC_DIR` on Linux (normally
    // `~/音乐` on a Chinese desktop, `~/Music` elsewhere) and
    // `%USERPROFILE%\Music` on Windows. The old unconditional `~/音乐` guess
    // only worked where a directory with that exact name existed.
    dirs::audio_dir().unwrap_or_else(|| {
        dirs::home_dir()
            .map(|home| home.join("音乐"))
            .unwrap_or_else(|| PathBuf::from("音乐"))
    })
}

fn default_music_roots() -> Vec<PathBuf> {
    vec![default_music_root()]
}

impl Default for Config {
    fn default() -> Self {
        Self {
            music_roots: default_music_roots(),
            volume: default_volume(),
            hardware_volume: None,
            hardware_volumes: BTreeMap::new(),
            dsd_mode: DsdMode::Auto,
            dsd_max: default_dsd_max(),
            dsd_convert: false,
            audio_mode: AudioMode::Fixed48,
            eq: EqConfig::default(),
            spatial: SpatialConfig::default(),
            equal_loudness: EqualLoudnessConfig::default(),
            replaygain_mode: ReplayGainMode::Off,
            replaygain_target_lufs: default_replaygain_target(),
            legacy_crossfeed: None,
            lyrics_layer: LyricsLayer::Overlay,
            output_preferred: None,
            meting_url: String::new(),
            strict_covers: default_true(),
        }
    }
}

impl Config {
    pub fn load() -> Self {
        let mut config = Self::load_from(&paths::config_path());

        // A hand-edited file must not widen the ceiling past the rates the
        // readers accept, so an unknown value falls back to the default.
        if !crate::model::dsd_max_is_valid(config.dsd_max) {
            config.dsd_max = crate::model::DSD_MAX_DEFAULT;
        }

        config
    }

    /// Loads one config file. Only a missing file is created as defaults; an
    /// unreadable or malformed file falls back in memory and is left alone so
    /// a transient I/O error cannot overwrite the user's settings.
    fn load_from(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(text) => match serde_json::from_str::<serde_json::Value>(&text) {
                Ok(value) => {
                    let has_spatial = value.get("spatial").is_some();
                    match serde_json::from_value::<Config>(value) {
                        Ok(config) => {
                            let mut config = config;
                            let migrated = config.migrate_legacy_crossfeed(has_spatial);
                            if migrated && let Err(error) = config.save_to(path) {
                                tracing::warn!(
                                    "cannot write migrated config {}: {error}",
                                    path.display()
                                );
                            }
                            config
                        }
                        Err(error) => {
                            tracing::warn!("config {} is invalid: {error}", path.display());
                            Config::default()
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!("config {} is invalid: {error}", path.display());
                    Config::default()
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let config = Config::default();
                if let Err(error) = config.save_to(path) {
                    tracing::warn!("cannot write default config {}: {error}", path.display());
                }
                config
            }
            Err(error) => {
                tracing::warn!("cannot read config {}: {error}", path.display());
                Config::default()
            }
        }
    }

    /// Moves a legacy top-level `crossfeed` ("off"/"weak"/"strong") into
    /// `spatial.crossfeed`. Returns whether the file must be written back so
    /// the old field disappears from disk. An unknown value falls back to off.
    fn migrate_legacy_crossfeed(&mut self, has_spatial_section: bool) -> bool {
        let Some(legacy) = self.legacy_crossfeed.take() else {
            return false;
        };
        let preset = legacy
            .as_str()
            .and_then(CrossfeedPreset::parse)
            .unwrap_or_else(|| {
                tracing::warn!("config: unknown legacy crossfeed value: {legacy}");
                CrossfeedPreset::Off
            });
        if !has_spatial_section {
            self.spatial.preset.crossfeed = CrossfeedConfig::with_preset(preset);
            if preset != CrossfeedPreset::Off {
                self.spatial.enabled = true;
            }
        }
        true
    }

    pub fn save(&self) -> Result<()> {
        self.save_to(&paths::config_path())
    }

    fn save_to(&self, path: &Path) -> Result<()> {
        use std::io::Write;

        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        // Stream the document into the temp file instead of building a second
        // full copy of the JSON in memory before writing it.
        let result = (|| -> Result<()> {
            let file = std::fs::File::create(&tmp)?;
            let mut writer = std::io::BufWriter::new(file);
            serde_json::to_writer_pretty(&mut writer, self)?;
            writer.flush()?;
            drop(writer);
            std::fs::rename(&tmp, path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_music_root_is_one_absolute_directory() {
        let config = Config::default();
        assert_eq!(config.music_roots.len(), 1);
        assert!(config.music_roots[0].is_absolute());
    }

    #[test]
    fn old_config_without_hardware_volume_loads_none() {
        let config: Config = serde_json::from_str(r#"{"volume":0.5}"#).unwrap();
        assert_eq!(config.volume, 0.5);
        assert_eq!(config.hardware_volume, None);

        let saved: Config =
            serde_json::from_str(r#"{"volume":0.5,"hardware_volume":0.42}"#).unwrap();
        assert_eq!(saved.hardware_volume, Some(0.42));
        assert!(saved.hardware_volumes.is_empty());
    }

    #[test]
    fn hardware_volumes_are_per_device() {
        let saved: Config = serde_json::from_str(
            r#"{"volume":0.5,"hardware_volumes":{"bluez_card.FIIL":0.38,"alsa_card.FLUTE":0.25}}"#,
        )
        .unwrap();
        assert_eq!(saved.hardware_volumes.get("bluez_card.FIIL"), Some(&0.38));
        assert_eq!(saved.hardware_volumes.get("alsa_card.FLUTE"), Some(&0.25));
        assert_eq!(saved.hardware_volumes.get("alsa_card.other"), None);
    }

    #[test]
    fn old_config_without_cover_policy_loads_strict() {
        let config: Config = serde_json::from_str(r#"{"volume": 0.5}"#).unwrap();
        assert!(config.strict_covers);

        let relaxed: Config =
            serde_json::from_str(r#"{"volume": 0.5, "strict_covers": false}"#).unwrap();
        assert!(!relaxed.strict_covers);
    }

    #[test]
    fn old_config_without_dsd_max_loads_the_mainstream_ceiling() {
        let config: Config = serde_json::from_str(r#"{"volume": 0.5}"#).unwrap();
        assert_eq!(config.dsd_max, crate::model::DSD_MAX_DEFAULT);
        assert_eq!(config.dsd_max, 256);

        let raised: Config = serde_json::from_str(r#"{"dsd_max": 1024}"#).unwrap();
        assert_eq!(raised.dsd_max, 1024);
    }

    #[test]
    fn only_the_reader_rates_are_valid_ceilings() {
        for max in crate::model::DSD_MAX_CHOICES {
            assert!(crate::model::dsd_max_is_valid(max));
        }
        for max in [0, 1, 96, 176, 300, 2048] {
            assert!(!crate::model::dsd_max_is_valid(max));
        }
    }

    #[test]
    fn malformed_config_is_left_alone_on_load() {
        let directory =
            std::env::temp_dir().join(format!("v1vid-config-{}-malformed", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("config.json");
        std::fs::write(&path, "not json").unwrap();

        let config = Config::load_from(&path);
        assert_eq!(config.volume, default_volume());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "not json");

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn missing_config_is_created_with_defaults() {
        let directory =
            std::env::temp_dir().join(format!("v1vid-config-{}-missing", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("config.json");

        let config = Config::load_from(&path);
        assert_eq!(config.volume, default_volume());
        let saved: Config = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved.music_roots, config.music_roots);

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn old_config_without_loudness_loads_disabled() {
        let config: Config = serde_json::from_str(r#"{"volume": 0.5}"#).unwrap();
        assert_eq!(config.volume, 0.5);
        assert!(!config.equal_loudness.enabled);
        assert_eq!(config.equal_loudness.amount, 1.0);
    }

    #[test]
    fn legacy_crossfeed_is_migrated_once_and_removed_from_disk() {
        let directory = std::env::temp_dir().join(format!(
            "v1vid-config-{}-crossfeed-migration",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("config.json");
        std::fs::write(&path, r#"{"volume":0.5,"crossfeed":"weak"}"#).unwrap();

        let config = Config::load_from(&path);
        assert!(config.spatial.enabled);
        assert_eq!(
            config.spatial.preset.crossfeed.preset,
            crate::spatial::CrossfeedPreset::Weak
        );
        assert!((config.spatial.preset.crossfeed.effective().cross_gain - 0.20).abs() < 1e-6);

        let saved = std::fs::read_to_string(&path).unwrap();
        let raw: serde_json::Value = serde_json::from_str(&saved).unwrap();
        assert!(raw.get("crossfeed").is_none());
        let parsed: Config = serde_json::from_str(&saved).unwrap();
        assert_eq!(
            parsed.spatial.preset.crossfeed.preset,
            crate::spatial::CrossfeedPreset::Weak
        );
        assert!(parsed.spatial.enabled);

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn legacy_crossfeed_unknown_value_falls_back_to_off() {
        let directory = std::env::temp_dir().join(format!(
            "v1vid-config-{}-crossfeed-unknown",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("config.json");
        std::fs::write(&path, r#"{"volume":0.5,"crossfeed":"bogus"}"#).unwrap();

        let config = Config::load_from(&path);
        assert!(!config.spatial.enabled);
        assert_eq!(
            config.spatial.preset.crossfeed.preset,
            crate::spatial::CrossfeedPreset::Off
        );
        let saved = std::fs::read_to_string(&path).unwrap();
        let raw: serde_json::Value = serde_json::from_str(&saved).unwrap();
        assert!(raw.get("crossfeed").is_none());

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn existing_spatial_section_wins_over_legacy_crossfeed() {
        let directory = std::env::temp_dir().join(format!(
            "v1vid-config-{}-crossfeed-both",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("config.json");
        std::fs::write(
            &path,
            r#"{"volume":0.5,"crossfeed":"strong","spatial":{"enabled":false,"preset":{"width":1.5}}}"#,
        )
        .unwrap();

        let config = Config::load_from(&path);
        assert!(!config.spatial.enabled);
        assert!((config.spatial.preset.width - 1.5).abs() < 1e-6);
        assert_eq!(
            config.spatial.preset.crossfeed.preset,
            crate::spatial::CrossfeedPreset::Off
        );
        let saved = std::fs::read_to_string(&path).unwrap();
        let raw: serde_json::Value = serde_json::from_str(&saved).unwrap();
        assert!(raw.get("crossfeed").is_none());

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn old_config_without_spatial_loads_disabled_and_round_trips() {
        let config: Config = serde_json::from_str(r#"{"volume": 0.5}"#).unwrap();
        assert!(!config.spatial.enabled);
        assert_eq!(
            config.spatial.preset,
            crate::spatial::SpatialPreset::default()
        );

        let spatial = crate::spatial::SpatialConfig {
            enabled: true,
            preset: crate::spatial::SpatialPreset {
                name: "Room".into(),
                width: 1.4,
                crossfeed: crate::spatial::CrossfeedConfig::with_preset(
                    crate::spatial::CrossfeedPreset::Strong,
                ),
                ..crate::spatial::SpatialPreset::default()
            },
            ..crate::spatial::SpatialConfig::default()
        };
        let config = Config {
            spatial: spatial.clone(),
            ..Config::default()
        };
        let text = serde_json::to_string(&config).unwrap();
        let parsed: Config = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed.spatial, spatial);
    }
}
