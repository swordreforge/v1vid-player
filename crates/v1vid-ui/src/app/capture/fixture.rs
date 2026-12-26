//! Synthetic and local-library capture fixtures.

use std::collections::HashMap;
use std::error::Error;
use std::fs;
use std::path::Path;

use v1vid_core::analysis;
use v1vid_core::api::LibrarySnapshot;
use v1vid_core::config::Config;
use v1vid_core::db::Db;
use v1vid_core::eq::{EqConfig, EqPreset};
use v1vid_core::lyrics::{self, LyricDoc};
use v1vid_core::model::{ReplayGainMode, Track};
use v1vid_core::spectrum::{self, Spectrum};

use crate::library::WallFacet;
use crate::palette::{self, CoverPalette};
use crate::stage::scene::{Background, EffectElement, Element as SceneElement, Layer, Scene};

use super::art::{CoverAsset, load_cover_asset, make_cover};

#[derive(Debug, Clone)]
pub(super) struct Fixture {
    pub(super) tracks: Vec<Track>,
    pub(super) covers: HashMap<String, CoverAsset>,
    pub(super) featured_index: usize,
    pub(super) featured_cover: String,
    pub(super) featured_palette: CoverPalette,
    pub(super) lyrics: Option<LyricDoc>,
    pub(super) stage_scene: Scene,
    pub(super) real_stage: Option<Scene>,
    pub(super) spectrum: Option<Spectrum>,
    pub(super) eq_config: EqConfig,
    pub(super) volume: f32,
    pub(super) loudness_enabled: bool,
    pub(super) loudness_amount: f32,
    pub(super) replaygain_mode: ReplayGainMode,
    pub(super) start_ms: u64,
    pub(super) loudness_levels: Vec<f32>,
    pub(super) source_label: String,
}

const ALBUM_DATA: &[(&str, &str, &str, [&str; 4])] = &[
    (
        "夜航",
        "林间电台",
        "2025",
        ["潮汐线", "末班渡轮", "雨后的霓虹", "慢速公路"],
    ),
    (
        "Tidal Glass",
        "Lumen",
        "2024",
        ["Low Tide", "Glass Harbour", "Blue Hour", "Undertow"],
    ),
    (
        "Corridor",
        "Kite Season",
        "2023",
        ["North Hall", "Passenger", "Thin Light", "Return"],
    ),
    (
        "琥珀时刻",
        "温差",
        "2024",
        ["慢半拍", "琥珀时刻", "余温", "夜班电台"],
    ),
    (
        "Afterglow",
        "Mira Vale",
        "2022",
        ["Afterglow", "Pale Fire", "Sunday Static", "Horizon"],
    ),
    (
        "低空飞行",
        "南方合成器",
        "2025",
        ["低空飞行", "云层以下", "玻璃跑道", "降落练习"],
    ),
    (
        "Static Bloom",
        "Peach Static",
        "2023",
        ["Static Bloom", "Soft Machine", "Candy Wire", "Daydream"],
    ),
    (
        "雨停以后",
        "木星旅馆",
        "2021",
        ["雨停以后", "屋檐", "潮湿的街", "慢车"],
    ),
    (
        "Analog Hearts",
        "VHS Garden",
        "2024",
        ["Analog Hearts", "Tracking", "Rewind", "Magnetic"],
    ),
    (
        "蓝色房间",
        "海雾",
        "2020",
        ["蓝色房间", "窗边", "潮气", "安静的海"],
    ),
    (
        "Slow Orbit",
        "Polaroid Club",
        "2023",
        ["Slow Orbit", "Gravity", "Satellite", "Drift"],
    ),
    (
        "纸月",
        "白昼梦",
        "2022",
        ["纸月", "折光", "透明街道", "午后"],
    ),
    (
        "Neon Lawns",
        "Sunday Tape",
        "2024",
        ["Neon Lawns", "Backyard", "Long Way Home", "Cassette"],
    ),
    (
        "回声走廊",
        "远山",
        "2021",
        ["回声走廊", "山谷", "雾中信号", "归途"],
    ),
    (
        "Velvet Signal",
        "Mono Lake",
        "2025",
        ["Velvet Signal", "Receiver", "Quiet Channel", "Static"],
    ),
    (
        "夏日残留",
        "汽水海岸",
        "2023",
        ["夏日残留", "橘子汽水", "海风", "傍晚"],
    ),
    (
        "Parallel Lines",
        "Kite Season",
        "2025",
        ["Parallel Lines", "Intersection", "Two Trains", "Far Side"],
    ),
    (
        "潮汐信箱",
        "林间电台",
        "2024",
        ["潮汐信箱", "寄语", "海边的邮局", "晚风"],
    ),
];

const LYRICS_LRC: &str = "\
[00:00.40]<00:00.40>城市的灯火<00:00.95>从窗外缓缓退后
[00:02.60]<00:02.60>我们把夜色<00:03.15>折成安静的蓝
[00:04.80]<00:04.80>在低频里<00:05.35>等一场潮汐
[00:07.00]<00:07.00>让时间从耳机里经过
";

/// Finds the densest six-second lyric window so a short clip starts where
/// real lines actually advance instead of on a long intro.
pub(super) fn lyric_start_ms(doc: &LyricDoc) -> u64 {
    if doc.lines.is_empty() {
        return 0;
    }
    let mut best_start = doc.lines[0].start_ms.max(0) as u64;
    let mut best_count = 0usize;
    for line in &doc.lines {
        let start = line.start_ms.max(0) as u64;
        let end = start + 6_500;
        let count = doc
            .lines
            .iter()
            .filter(|candidate| {
                let stamp = candidate.start_ms;
                stamp >= start as i64 && stamp < end as i64
            })
            .count();
        if count > best_count {
            best_count = count;
            best_start = start;
        }
    }
    best_start
}

fn orb_scene() -> Scene {
    let mut scene = Scene {
        background: Background::Frost { dim: 0.58 },
        ..Default::default()
    };
    scene.layers.insert(
        0,
        Layer {
            parallax: 0.28,
            elements: vec![SceneElement::Effect(EffectElement {
                radius: 190.0,
                opacity: 0.52,
                color: crate::stage::scene::ColorSpec::Accent,
                wobble: 0.16,
                response: 0.7,
                ticks: 56,
                tick_length: 24.0,
                spin: 0.16,
                pulse: 0.05,
                pulse_hz: 0.19,
                glow: 0.85,
                ..EffectElement::default()
            })],
        },
    );
    scene.line_advance = 104.0;
    scene
}

fn synthetic_spectrum() -> Spectrum {
    let bands = (0..v1vid_core::spectrum::BAND_COUNT)
        .map(|index| {
            let x = index as f32 / 239.0;
            let slope = (1.0 - x).powf(1.65) * 0.62;
            let pulse = (x * 19.0 + 1.1).sin().abs() * 0.16;
            (slope + pulse + 0.13).clamp(0.0, 1.0)
        })
        .collect();
    Spectrum {
        bands,
        coverage_ms: 12_000,
    }
}

/// Loads the user's configured stage scene from the copied scenes/shaders.
/// The scene is still validated/compiled by the caller; a broken scene falls
/// back to the generated orb.
fn real_stage_scene(source_data: &Path) -> Option<Scene> {
    let text = fs::read_to_string(source_data.join("ui.json")).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let scene_ref = value.get("stage_scene")?.as_str()?;
    let relative = Path::new(scene_ref);
    if relative.is_absolute() {
        return None;
    }
    let copied = v1vid_core::paths::data_dir().join(relative);
    if !copied.is_file() {
        return None;
    }
    match Scene::load(relative) {
        Ok(scene) => Some(scene),
        Err(error) => {
            eprintln!("v1vid capture: stage scene {}: {error}", relative.display());
            None
        }
    }
}

impl Fixture {
    pub(super) fn generate(cover_dir: &Path) -> Result<Self, Box<dyn Error>> {
        fs::create_dir_all(cover_dir)?;
        let mut covers = HashMap::new();
        let mut tracks = Vec::with_capacity(ALBUM_DATA.len() * 4);
        let mut first_cover = String::new();

        for (album_index, (album, artist, year, titles)) in ALBUM_DATA.iter().enumerate() {
            let cover = cover_dir.join(format!("cover-{album_index:02}.png"));
            let (palette, thumb, frost) = make_cover(&cover, album_index)?;
            let accent = palette.accent;
            let cover_string = cover.to_string_lossy().into_owned();
            if album_index == 0 {
                first_cover = cover_string.clone();
            }
            covers.insert(
                cover_string.clone(),
                CoverAsset {
                    thumb,
                    tone: None,
                    accent,
                    palette,
                    frost: Some(frost),
                },
            );

            for (track_index, title) in titles.iter().enumerate() {
                let disc = if track_index < 2 { 1 } else { 2 };
                let number = (track_index % 2 + 1) as u32;
                tracks.push(Track {
                    id: (album_index * 4 + track_index) as i64 + 1,
                    path: format!("/music/{artist}/{album}/{disc:02}-{number:02} - {title}.flac"),
                    title: (*title).to_string(),
                    artist: (*artist).to_string(),
                    album: (*album).to_string(),
                    album_artist: Some((*artist).to_string()),
                    track_no: Some(number),
                    disc_no: Some(disc as u32),
                    year: Some(year.parse().unwrap_or(2024)),
                    genre: Some("Electronic".to_string()),
                    duration_ms: 186_000
                        + (album_index as u64 * 13_000 + track_index as u64 * 21_000) % 78_000,
                    bitrate: Some(920),
                    sample_rate: Some(96_000),
                    channels: Some(2),
                    codec: Some("FLAC".to_string()),
                    cover_path: Some(cover_string.clone()),
                    size: 38_000_000 + album_index as u64 * 1_700_000,
                    mtime: 1_700_000_000 + album_index as i64 * 86_400,
                    replaygain_track_gain: Some(-6.2),
                    replaygain_track_peak: Some(0.94),
                    lufs: Some(-13.4),
                    lufs_peak: Some(-0.4),
                    ..Track::default()
                });
            }
        }

        let featured_cover = first_cover;
        let featured_palette = covers
            .get(&featured_cover)
            .map(|asset| asset.palette)
            .unwrap_or_else(palette::fallback);
        let mut lyrics = lyrics::parse_lrc(LYRICS_LRC, "capture fixture");
        for (line, translation) in lyrics.lines.iter_mut().zip([
            "City lights drift past the window",
            "We fold the night into a quiet blue",
            "Wait for the tide inside the low end",
            "Let the hours pass through the headphones",
        ]) {
            line.translation = Some(translation.to_string());
        }
        let start_ms = lyric_start_ms(&lyrics);

        Ok(Self {
            tracks,
            covers,
            featured_index: 0,
            featured_cover,
            featured_palette,
            lyrics: Some(lyrics),
            stage_scene: orb_scene(),
            real_stage: None,
            spectrum: Some(synthetic_spectrum()),
            eq_config: EqConfig {
                enabled: true,
                preset: EqPreset::leteciel_mira(),
                saved: vec![EqPreset::flat(), EqPreset::leteciel_mira()],
                version: 1,
            },
            volume: 0.72,
            loudness_enabled: true,
            loudness_amount: 0.65,
            replaygain_mode: ReplayGainMode::Track,
            start_ms,
            loudness_levels: Vec::new(),
            source_label: "generated fixture".into(),
        })
    }

    pub(super) fn load_real(
        source_data: &Path,
        dest_data: &Path,
        cache_dir: &Path,
    ) -> Result<Self, Box<dyn Error>> {
        let db = Db::open(&dest_data.join("library.db"))?;
        let tracks = db.list_tracks()?;
        drop(db);
        if tracks.is_empty() {
            return Err("capture: the snapshot library has no tracks".into());
        }

        let config = Config::load();
        let snapshot = LibrarySnapshot::from_tracks(tracks.clone());
        let groups = crate::library::wall_groups(&snapshot, WallFacet::Album);
        let mut featured_index = 0usize;
        let mut featured_lyrics = None;
        let mut best_lines = 0usize;
        for (index, track) in tracks.iter().enumerate() {
            let Some(cover) = track.cover_path.as_deref() else {
                continue;
            };
            if !Path::new(cover).is_file() {
                continue;
            }
            let sidecar = Path::new(track.media()).with_extension("lrc");
            if !sidecar.is_file() {
                continue;
            }
            let Ok(doc) = lyrics::load_lrc(&sidecar) else {
                continue;
            };
            if doc.lines.len() > best_lines {
                best_lines = doc.lines.len();
                featured_index = index;
                featured_lyrics = Some(doc);
            }
        }
        if featured_lyrics.is_none() {
            if let Some(index) = tracks.iter().position(|track| {
                track
                    .cover_path
                    .as_deref()
                    .is_some_and(|cover| Path::new(cover).is_file())
            }) {
                featured_index = index;
            }
            let track = &tracks[featured_index];
            featured_lyrics = lyrics::load_for_track(Path::new(track.media()));
        }

        let featured = &tracks[featured_index];
        let featured_cover = featured
            .cover_path
            .clone()
            .ok_or_else(|| "capture: the featured library track has no cover path".to_string())?;
        let start_ms = featured_lyrics.as_ref().map(lyric_start_ms).unwrap_or(0);

        let mut covers = HashMap::new();
        for group in &groups {
            let Some(cover) = group
                .indices
                .iter()
                .filter_map(|&index| tracks.get(index))
                .filter_map(|track| track.cover_path.as_deref())
                .find(|cover| Path::new(cover).is_file())
            else {
                continue;
            };
            if covers.contains_key(cover) {
                continue;
            }
            let full = cover == featured_cover;
            if let Some(asset) = load_cover_asset(cover, cache_dir, full) {
                covers.insert(cover.to_string(), asset);
            }
        }
        if !covers.contains_key(&featured_cover)
            && let Some(asset) = load_cover_asset(&featured_cover, cache_dir, true)
        {
            covers.insert(featured_cover.clone(), asset);
        }
        let featured_palette = covers
            .get(&featured_cover)
            .map(|asset| asset.palette)
            .ok_or_else(|| format!("capture: cannot load cover {featured_cover}"))?;

        let spectrum = match spectrum::analyze(featured) {
            Ok(spectrum) => spectrum,
            Err(error) => {
                eprintln!("v1vid capture: spectrum: {error}");
                None
            }
        };
        let loudness_levels = match analysis::analyze_loudness_blocks(Path::new(featured.media())) {
            Ok(analysis) if !analysis.blocks.is_empty() => {
                let max = analysis
                    .blocks
                    .iter()
                    .cloned()
                    .fold(0.0_f64, f64::max)
                    .max(1e-12);
                analysis
                    .blocks
                    .iter()
                    .map(|energy| {
                        let db = 10.0 * (energy / max).max(1e-12).log10();
                        ((db + 32.0) / 32.0).clamp(0.0, 1.0) as f32
                    })
                    .collect()
            }
            Ok(_) => Vec::new(),
            Err(error) => {
                eprintln!("v1vid capture: loudness: {error}");
                Vec::new()
            }
        };
        let real_stage = real_stage_scene(source_data);
        let source_label = format!(
            "local library snapshot ({} tracks / {} albums)",
            tracks.len(),
            groups.len()
        );

        Ok(Self {
            tracks,
            covers,
            featured_index,
            featured_cover,
            featured_palette,
            lyrics: featured_lyrics,
            stage_scene: orb_scene(),
            real_stage,
            spectrum,
            eq_config: config.eq,
            volume: config.volume,
            loudness_enabled: config.equal_loudness.enabled,
            loudness_amount: config.equal_loudness.amount,
            replaygain_mode: config.replaygain_mode,
            start_ms,
            loudness_levels,
            source_label,
        })
    }

    pub(super) fn loudness_at(&self, position_ms: u64, seconds: f32) -> f32 {
        if self.loudness_levels.is_empty() {
            // Synthetic fallback has no decoded audio to measure; keep the
            // visual envelope deterministic.
            return (0.34 + 0.24 * (seconds * 1.7).sin().abs()).clamp(0.0, 1.0);
        }
        let index = (position_ms / 100) as usize;
        self.loudness_levels
            .get(index)
            .or_else(|| self.loudness_levels.last())
            .copied()
            .unwrap_or(0.0)
            .clamp(0.0, 1.0)
    }
}
