//! Static SOFA HRTF loading and virtual-speaker preparation.
//!
//! Two bundled profiles are MIT KEMAR measurements (Gardner & Martin 1995);
//! two are CC BY 4.0 individual listeners from the Meta Sound Sphere 2
//! dataset (Warnecke et al. 2024) with no public ethnicity label; custom
//! profiles load a user-supplied `.sofa` file. SOFA/HDF5 parsing
//! and directional interpolation come from the pure-Rust `sofar` crate. We
//! resample the four selected ear filters with the same windowed-sinc resampler
//! used for room-correction IRs and feed them into the existing partitioned
//! convolution runtime.

use std::borrow::Cow;
use std::path::Path;
use std::sync::Arc;

use sofar::hdf::{self, DataFormat};
use sofar::reader::{Filter, OpenOptions, Sofar};

use super::convolution::{PreparedIr, frequency_response, resample_channel};
use super::{HrtfConfig, HrtfInfo, HrtfProfile, IrInfo};

/// Bundled MIT KEMAR SOFA profiles. Both files are the unmodified measurements
/// distributed by MIT Media Lab; see THIRD_PARTY_NOTICES.md for the citation.
const KEMAR_NORMAL_SOFA: &[u8] =
    include_bytes!("../../../../assets/hrtf/mit_kemar_normal_pinna.sofa");
const KEMAR_LARGE_SOFA: &[u8] =
    include_bytes!("../../../../assets/hrtf/mit_kemar_large_pinna.sofa");

/// Bundled Meta Sound Sphere 2 individual listeners (CC BY 4.0). Both files
/// are unmodified SOFA downloads; the selected subjects carry no public
/// ethnicity label. See THIRD_PARTY_NOTICES.md for attribution.
const META_SS2_A_SOFA: &[u8] = include_bytes!("../../../../assets/hrtf/meta_ss2_a_mqj641.sofa");
const META_SS2_B_SOFA: &[u8] = include_bytes!("../../../../assets/hrtf/meta_ss2_b_ssq718.sofa");

const MAX_SOFA_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_HRTF_FILTER_TAPS: usize = 16_384;
const MAX_HRTF_PREPARED_TAPS: usize = 65_536;
const MAX_HRTF_DELAY_MS: f32 = 100.0;
const MIN_SOFA_RATE: u32 = 8_000;
const MAX_SOFA_RATE: u32 = 384_000;
const KEMAR_CITATION: &str =
    "Gardner & Martin (1995), J. Acoust. Soc. Am. 97, 3907-3908; DOI 10.1121/1.412407";
const META_SS2_CITATION: &str = "Warnecke et al. (2024), Sound Sphere 2: A High-resolution HRTF Database, AES AVAR 2024; CC BY 4.0";

/// Loaded SOFA dataset, cached across angle / stream-rate rebuilds.
pub(crate) struct LoadedHrtf {
    pub source_key: String,
    pub label: String,
    pub source_rate: u32,
    pub filter_len: usize,
    pub measurements: u32,
    pub note: Option<String>,
    sofa: Sofar,
}

impl LoadedHrtf {
    pub(crate) fn load(config: &HrtfConfig) -> Result<Self, String> {
        let source_key = hrtf_source_key(config);
        let (bytes, label, note): (Cow<'static, [u8]>, String, Option<String>) =
            match config.profile {
                HrtfProfile::KemarNormal => (
                    Cow::Borrowed(KEMAR_NORMAL_SOFA),
                    "MIT KEMAR Normal Pinna".to_string(),
                    Some(KEMAR_CITATION.to_string()),
                ),
                HrtfProfile::KemarLarge => (
                    Cow::Borrowed(KEMAR_LARGE_SOFA),
                    "MIT KEMAR Large Pinna".to_string(),
                    Some(KEMAR_CITATION.to_string()),
                ),
                HrtfProfile::MetaSs2A => (
                    Cow::Borrowed(META_SS2_A_SOFA),
                    "Meta SS2 A (MQJ641)".to_string(),
                    Some(META_SS2_CITATION.to_string()),
                ),
                HrtfProfile::MetaSs2B => (
                    Cow::Borrowed(META_SS2_B_SOFA),
                    "Meta SS2 B (SSQ718)".to_string(),
                    Some(META_SS2_CITATION.to_string()),
                ),
                HrtfProfile::Custom => {
                    let path_text = config.sofa_path.trim();
                    if path_text.is_empty() {
                        return Err("custom HRTF SOFA path is empty".into());
                    }
                    let path = Path::new(path_text);
                    if path
                        .extension()
                        .and_then(|value| value.to_str())
                        .is_none_or(|extension| !extension.eq_ignore_ascii_case("sofa"))
                    {
                        return Err("custom HRTF must be a .sofa file".into());
                    }
                    let metadata = std::fs::metadata(path)
                        .map_err(|error| format!("cannot open SOFA {}: {error}", path.display()))?;
                    if !metadata.is_file() {
                        return Err(format!("SOFA {} is not a regular file", path.display()));
                    }
                    if metadata.len() > MAX_SOFA_FILE_BYTES {
                        return Err(format!(
                            "SOFA file is too large ({} bytes; limit {MAX_SOFA_FILE_BYTES})",
                            metadata.len()
                        ));
                    }
                    let bytes = std::fs::read(path)
                        .map_err(|error| format!("cannot read SOFA {}: {error}", path.display()))?;
                    (
                        Cow::Owned(bytes),
                        path.file_name()
                            .and_then(|name| name.to_str())
                            .unwrap_or("custom HRTF")
                            .to_string(),
                        None,
                    )
                }
            };

        let source_rate = detect_sample_rate(bytes.as_ref())?;
        let mut options = OpenOptions::new();
        options.sample_rate(source_rate as f32).normalized(true);
        let sofa = options
            .open_data(bytes.as_ref())
            .map_err(|error| format!("cannot parse SOFA HRTF: {error}"))?;
        let filter_len = sofa.filter_len();
        if filter_len == 0 || filter_len > MAX_HRTF_FILTER_TAPS {
            return Err(format!(
                "SOFA HRTF filter length {filter_len} is outside 1..={MAX_HRTF_FILTER_TAPS}"
            ));
        }
        if sofa.hrtf().r() != 2 {
            return Err(format!(
                "SOFA HRTF must have 2 receivers (binaural); got {}",
                sofa.hrtf().r()
            ));
        }
        let measurements = sofa.num_measurements();
        if measurements == 0 {
            return Err("SOFA HRTF has no measurements".into());
        }
        let (label, note) = match config.profile {
            HrtfProfile::Custom => {
                let listener = sofa
                    .hrtf()
                    .get_attribute("ListenerShortName")
                    .filter(|value| !value.trim().is_empty());
                let label = match listener {
                    Some(listener) => format!("{listener} · {label}"),
                    None => label,
                };
                (label, note)
            }
            _ => (label, note),
        };
        Ok(Self {
            source_key,
            label,
            source_rate,
            filter_len,
            measurements,
            note,
            sofa,
        })
    }
}

/// Prepared static HRTF: metadata plus the four-path kernel template.
pub(crate) struct PreparedHrtf {
    pub key: String,
    pub info: HrtfInfo,
    pub template: Arc<PreparedIr>,
}

impl PreparedHrtf {
    pub(crate) fn with_id(self, id: u64) -> Self {
        let template = (*self.template).clone().with_id(id);
        Self {
            template: Arc::new(template),
            ..self
        }
    }

    pub(crate) fn stream_rate(&self) -> u32 {
        self.template.stream_rate()
    }
}

pub(crate) fn hrtf_source_key(config: &HrtfConfig) -> String {
    match config.profile {
        HrtfProfile::KemarNormal => "builtin:kemar_normal".into(),
        HrtfProfile::KemarLarge => "builtin:kemar_large".into(),
        HrtfProfile::MetaSs2A => "builtin:meta_ss2_a".into(),
        HrtfProfile::MetaSs2B => "builtin:meta_ss2_b".into(),
        HrtfProfile::Custom => format!("file:{}", config.sofa_path.trim()),
    }
}

/// Full cache key for a prepared HRTF. The angle/elevation are part of the key
/// because changing either rebuilds the four ear filters.
pub(crate) fn hrtf_key(config: &HrtfConfig) -> String {
    format!(
        "{}@az{:.3}:el{:.3}",
        hrtf_source_key(config),
        config.speaker_angle_deg,
        config.elevation_deg
    )
}

/// Extracts the two virtual-speaker HRTFs and builds the four-path binaural
/// kernel: left input -> left/right ear, right input -> left/right ear.
pub(crate) fn prepare_hrtf(
    source: &LoadedHrtf,
    config: &HrtfConfig,
    stream_rate: u32,
) -> Result<PreparedHrtf, String> {
    config.validate()?;
    if stream_rate == 0 {
        return Err("HRTF stream rate is zero".into());
    }
    let taps = source.filter_len;
    let mut left_speaker = Filter::new(taps);
    let mut right_speaker = Filter::new(taps);
    let left_dir = direction(config.speaker_angle_deg, config.elevation_deg);
    let right_dir = direction(-config.speaker_angle_deg, config.elevation_deg);
    source
        .sofa
        .filter(left_dir[0], left_dir[1], left_dir[2], &mut left_speaker);
    source
        .sofa
        .filter(right_dir[0], right_dir[1], right_dir[2], &mut right_speaker);

    let path_ll = prepare_path(
        &left_speaker.left,
        left_speaker.ldelay,
        source.source_rate,
        stream_rate,
    )?;
    let path_lr = prepare_path(
        &left_speaker.right,
        left_speaker.rdelay,
        source.source_rate,
        stream_rate,
    )?;
    let path_rl = prepare_path(
        &right_speaker.left,
        right_speaker.ldelay,
        source.source_rate,
        stream_rate,
    )?;
    let path_rr = prepare_path(
        &right_speaker.right,
        right_speaker.rdelay,
        source.source_rate,
        stream_rate,
    )?;
    let peak = [&path_ll, &path_lr, &path_rl, &path_rr]
        .into_iter()
        .flat_map(|path| path.iter())
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    if !peak.is_finite() || peak <= 1e-9 {
        return Err("SOFA HRTF filters are silent or contain non-finite samples".into());
    }

    let key = hrtf_key(config);
    let prepared_taps = [&path_ll, &path_lr, &path_rl, &path_rr]
        .into_iter()
        .map(|path| path.len())
        .max()
        .unwrap_or(0);
    let paths = [
        path_ll.as_slice(),
        path_lr.as_slice(),
        path_rl.as_slice(),
        path_rr.as_slice(),
    ];
    let response = frequency_response(&paths, stream_rate);
    let info = HrtfInfo {
        source: source.label.clone(),
        source_rate: source.source_rate,
        stream_rate,
        filter_len: prepared_taps,
        measurements: source.measurements,
        note: source.note.clone(),
        response: response.clone(),
    };
    let ir_info = IrInfo {
        path: key.clone(),
        sample_rate: source.source_rate,
        stream_rate,
        channels: 2,
        frames: prepared_taps,
        duration_ms: prepared_taps as f32 * 1_000.0 / stream_rate as f32,
        normalized_peak_gain_db: 0.0,
        response,
        note: info.note.clone(),
    };
    let template = PreparedIr::from_paths(key.clone(), ir_info, 1.0, prepared_taps, paths)?;
    Ok(PreparedHrtf {
        key,
        info,
        template: Arc::new(template),
    })
}

fn prepare_path(
    samples: &[f32],
    delay_s: f32,
    source_rate: u32,
    stream_rate: u32,
) -> Result<Vec<f32>, String> {
    if samples.is_empty() {
        return Err("SOFA HRTF contains an empty ear filter".into());
    }
    if samples.iter().any(|sample| !sample.is_finite()) {
        return Err("SOFA HRTF contains non-finite samples".into());
    }
    if !delay_s.is_finite() || delay_s < -1e-6 || delay_s > MAX_HRTF_DELAY_MS / 1_000.0 {
        return Err(format!("SOFA HRTF delay out of range: {delay_s} s"));
    }
    let mut output = resample_channel(samples, source_rate, stream_rate);
    if output.is_empty() {
        return Err("SOFA HRTF is empty after resampling".into());
    }
    let delay_frames = (delay_s.max(0.0) * stream_rate as f32).round() as usize;
    if delay_frames > 0 {
        let mut padded = vec![0.0; delay_frames];
        padded.extend(output);
        output = padded;
    }
    if output.len() > MAX_HRTF_PREPARED_TAPS {
        return Err(format!(
            "prepared HRTF is too long ({} > {MAX_HRTF_PREPARED_TAPS} taps)",
            output.len()
        ));
    }
    Ok(output)
}

/// SOFA spherical coordinates: azimuth 0 is front, positive is left; positive
/// elevation is up. Unit radius lets sofar clamp to the measured radius.
fn direction(azimuth_deg: f32, elevation_deg: f32) -> [f32; 3] {
    let azimuth = azimuth_deg.to_radians();
    let elevation = elevation_deg.to_radians();
    let horizontal = elevation.cos();
    [
        azimuth.cos() * horizontal,
        azimuth.sin() * horizontal,
        elevation.sin(),
    ]
}

fn detect_sample_rate(bytes: &[u8]) -> Result<u32, String> {
    let parsed = hdf::parse_with_children(bytes)
        .map_err(|error| format!("cannot parse SOFA HDF5 header: {error}"))?;
    let object = parsed
        .get_child("Data.SamplingRate")
        .ok_or_else(|| "SOFA file has no Data.SamplingRate dataset".to_string())?
        .map_err(|error| format!("cannot parse SOFA Data.SamplingRate: {error}"))?;
    let value = decode_first_number(&object)
        .ok_or_else(|| "SOFA Data.SamplingRate is not a supported numeric value".to_string())?;
    if !value.is_finite() || value <= 0.0 {
        return Err(format!("SOFA sampling rate is invalid: {value}"));
    }
    let rate = value.round();
    if !(MIN_SOFA_RATE as f64..=MAX_SOFA_RATE as f64).contains(&rate) {
        return Err(format!(
            "SOFA sample rate {rate} Hz is outside {MIN_SOFA_RATE}..={MAX_SOFA_RATE} Hz"
        ));
    }
    Ok(rate as u32)
}

fn decode_first_number(object: &hdf::DataObject) -> Option<f64> {
    let class = object.dt.class_and_version & 0x0f;
    match class {
        1 => {
            let DataFormat::Float { bit_precision, .. } = object.dt.data_fmt? else {
                return None;
            };
            let big_endian = object.dt.class_bit_field & 0x41 == 0x01;
            match (bit_precision, big_endian) {
                (32, false) => Some(f32::from_le_bytes(bytes4(object)?) as f64),
                (32, true) => Some(f32::from_be_bytes(bytes4(object)?) as f64),
                (64, false) => Some(f64::from_le_bytes(bytes8(object)?)),
                (64, true) => Some(f64::from_be_bytes(bytes8(object)?)),
                _ => None,
            }
        }
        0 => match object.dt.size {
            8 => Some(i64::from_le_bytes(bytes8(object)?) as f64),
            4 => Some(i32::from_le_bytes(bytes4(object)?) as f64),
            _ => None,
        },
        _ => None,
    }
}

fn bytes4(object: &hdf::DataObject) -> Option<[u8; 4]> {
    object.data.get(..4)?.try_into().ok()
}

fn bytes8(object: &hdf::DataObject) -> Option<[u8; 8]> {
    object.data.get(..8)?.try_into().ok()
}
