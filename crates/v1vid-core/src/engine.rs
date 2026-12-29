use std::sync::{Arc, Mutex};

use serde_json::value::RawValue;
use serde_json::{Value, json};

use crate::analysis::AnalysisJob;
use crate::api::dto::{LibrarySnapshot, LibrarySync};
use crate::audio_test::AudioTestJob;
use crate::config::Config;
use crate::db::Db;
use crate::error::{Error, Result};
use crate::ipc::Reply;
use crate::ipc::protocol::{
    BINARY_FORMAT_SNAPSHOT_RKYV, BINARY_FORMAT_SYNC_RKYV, BINARY_SCHEMA_SNAPSHOT,
    BINARY_SCHEMA_SYNC,
};
use crate::lyrics_lookup::LyricsLookup;
use crate::metadata::MetadataJob;
use crate::organize::OrganizeJob;
use crate::paths;
use crate::player::Player;
use crate::scan::{ScanJob, ScanOptions};
use crate::slim::SlimJob;
use crate::spectrum::SpectrumCache;
use crate::vocal::VocalJob;

mod handlers;

pub struct Engine {
    pub db: Arc<Db>,
    pub config: Arc<Mutex<Config>>,
    pub player: Arc<Player>,
    analysis: Arc<AnalysisJob>,
    scan_job: Arc<ScanJob>,
    spectrum: Arc<SpectrumCache>,
    vocal: Arc<VocalJob>,
    pub(crate) audio_test: Arc<AudioTestJob>,
    organize: Arc<OrganizeJob>,
    pub(crate) metadata: Arc<MetadataJob>,
    slim: Arc<SlimJob>,
    lyrics_lookup: LyricsLookup,
    snapshot_cache: Mutex<Option<LibrarySnapshotCache>>,
    /// Serializes background-job starts against organize's exclusive filesystem
    /// and database passes. Individual jobs already reject duplicate starts.
    operation_gate: Mutex<()>,
}

/// Pre-encoded outputs for the current `library.snapshot`. Both payloads are
/// kept as shared immutable buffers so concurrent clients only clone an `Arc`.
#[derive(Clone)]
pub(crate) struct LibrarySnapshotCache {
    revision: u64,
    json: Arc<RawValue>,
    rkyv: Arc<Vec<u8>>,
    sync_json: Arc<RawValue>,
    sync_rkyv: Arc<Vec<u8>>,
}

impl LibrarySnapshotCache {
    pub(crate) fn build(revision: u64, snapshot: &LibrarySnapshot) -> Result<Self> {
        let json: Arc<RawValue> = Arc::from(serde_json::value::to_raw_value(snapshot)?);
        let rkyv = Arc::new(snapshot.to_rkyv()?);
        let sync = LibrarySync::full(revision, snapshot.clone());
        let sync_json: Arc<RawValue> = Arc::from(serde_json::value::to_raw_value(&sync)?);
        let sync_rkyv = Arc::new(sync.to_rkyv()?);
        Ok(Self {
            revision,
            json,
            rkyv,
            sync_json,
            sync_rkyv,
        })
    }

    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    pub(crate) fn matches(&self, revision: u64) -> bool {
        self.revision == revision
    }

    pub(crate) fn reply(&self, params: &Value) -> Reply {
        if wants_rkyv(params) {
            Reply::binary(
                BINARY_FORMAT_SNAPSHOT_RKYV,
                BINARY_SCHEMA_SNAPSHOT,
                self.rkyv.clone(),
            )
        } else {
            Reply::raw(self.json.clone())
        }
    }

    /// Full `LibrarySync` response for `since_revision = 0` or an unsupported
    /// revision, reusing the encoded full snapshot while the revision matches.
    pub(crate) fn reply_sync_full(&self, params: &Value) -> Reply {
        if wants_rkyv(params) {
            Reply::binary(
                BINARY_FORMAT_SYNC_RKYV,
                BINARY_SCHEMA_SYNC,
                self.sync_rkyv.clone(),
            )
        } else {
            Reply::raw(self.sync_json.clone())
        }
    }
}

pub(crate) fn wants_rkyv(params: &Value) -> bool {
    params.get("format").and_then(Value::as_str) == Some("rkyv")
}

impl Engine {
    pub fn new() -> Result<Self> {
        let config = Config::load();
        let db = Db::open(&paths::db_path())?;
        let player = Arc::new(Player::new()?);
        // The player starts from its own defaults; apply the persisted software
        // volume and remember each device's hardware level for the next mixer
        // adoption.
        player.set_startup_volume(
            config.volume,
            config
                .hardware_volumes
                .iter()
                .map(|(key, volume)| (key.clone(), *volume))
                .collect(),
        );
        player.set_dsd_mode(config.dsd_mode)?;
        player.set_dsd_max(config.dsd_max)?;
        player.set_dsd_convert(config.dsd_convert)?;
        player.set_audio_mode(config.audio_mode)?;
        player.set_eq(config.eq.enabled, Some(config.eq.preset.clone()))?;
        player.set_spatial(config.spatial.enabled, Some(config.spatial.preset.clone()))?;
        player.set_equal_loudness(config.equal_loudness)?;
        player.set_replaygain_mode(config.replaygain_mode)?;
        player.set_replaygain_target(config.replaygain_target_lufs)?;
        player.set_output_preference(config.output_preferred.clone());

        let strict_covers = config.strict_covers;
        let db = Arc::new(db);
        let config = Arc::new(Mutex::new(config));
        let organize = OrganizeJob::new();
        organize.start_recovery(db.clone(), player.clone());
        let metadata = MetadataJob::new();
        let organize_wait = organize.clone();
        metadata.start_recovery_after(db.clone(), ScanOptions { strict_covers }, move || {
            organize_wait.running()
        });
        let slim = SlimJob::new();
        let organize_wait = organize.clone();
        let metadata_wait = metadata.clone();
        slim.start_recovery(db.clone(), Some(player.clone()), move || {
            organize_wait.running() || metadata_wait.busy()
        });

        Ok(Self {
            lyrics_lookup: LyricsLookup::new(db.clone(), config.clone()),
            db,
            config,
            player,
            analysis: AnalysisJob::new(),
            scan_job: ScanJob::new(),
            spectrum: Arc::new(SpectrumCache::new()),
            vocal: VocalJob::new(),
            audio_test: AudioTestJob::new(),
            organize,
            metadata,
            slim,
            snapshot_cache: Mutex::new(None),
            operation_gate: Mutex::new(()),
        })
    }

    pub(crate) fn lock_operations(&self) -> Result<std::sync::MutexGuard<'_, ()>> {
        self.operation_gate
            .lock()
            .map_err(|_| Error::Other("operation gate lock poisoned".into()))
    }

    pub(crate) fn reject_while_organize_running(&self) -> Result<()> {
        if self.organize.running() {
            return Err(Error::Other("文件移动任务正在运行，请先等待完成".into()));
        }
        if self.metadata.busy() {
            return Err(Error::Other("元数据补全任务正在运行，请先等待完成".into()));
        }
        if self.slim.running() {
            return Err(Error::Other(
                "曲库瘦身分析正在运行，请先等待完成或取消".into(),
            ));
        }
        if self.audio_test.running() {
            return Err(Error::Other(
                "音频测试任务正在运行，请先等待完成或取消".into(),
            ));
        }
        Ok(())
    }

    /// Background metadata/organizer writes rewrite and rescan library files;
    /// do not start playback until those file passes finish.
    pub(crate) fn reject_playback_while_files_busy(&self) -> Result<()> {
        if self.metadata.running() {
            return Err(Error::Other(
                "元数据补全正在写入或回滚，请等待完成再播放".into(),
            ));
        }
        if self.organize.running() {
            return Err(Error::Other("文件整理正在运行，请等待完成再播放".into()));
        }
        if self.slim.files_busy() {
            return Err(Error::Other(
                "曲库瘦身正在移出、回滚或清空隔离文件，请等待完成再播放".into(),
            ));
        }
        Ok(())
    }

    pub(crate) fn reject_background_before_metadata(&self) -> Result<()> {
        let running = [
            ("扫描", self.scan_job.status().running),
            ("响度分析", self.analysis.status().running),
            ("人声分类", self.vocal.status().running),
            ("文件整理", self.organize.running()),
            ("曲库瘦身分析", self.slim.running()),
            ("音频测试", self.audio_test.running()),
        ]
        .into_iter()
        .find_map(|(name, running)| running.then_some(name));
        if let Some(name) = running {
            return Err(Error::Other(format!(
                "{name}正在运行，请先等待完成或取消后再补全元数据"
            )));
        }
        Ok(())
    }

    pub(crate) fn reject_background_before_organize(&self) -> Result<()> {
        let running = [
            ("扫描", self.scan_job.status().running),
            ("响度分析", self.analysis.status().running),
            ("人声分类", self.vocal.status().running),
            ("元数据补全", self.metadata.busy()),
            ("曲库瘦身分析", self.slim.running()),
            ("音频测试", self.audio_test.running()),
        ]
        .into_iter()
        .find_map(|(name, running)| running.then_some(name));
        if let Some(name) = running {
            return Err(Error::Other(format!(
                "{name}正在运行，请先等待完成或取消后再整理文件"
            )));
        }
        Ok(())
    }

    /// Explicit album-reference removal rewrites a manifest and DB rows, so
    /// every background pass that reads or writes library paths must be idle.
    pub(crate) fn reject_background_before_reference_change(&self) -> Result<()> {
        let running = [
            ("扫描", self.scan_job.status().running),
            ("响度分析", self.analysis.status().running),
            ("人声分类", self.vocal.status().running),
            (
                "文件整理",
                self.organize.running() || self.organize.planning(),
            ),
            ("元数据补全", self.metadata.busy()),
            ("曲库瘦身", self.slim.running()),
            ("音频测试", self.audio_test.running()),
        ]
        .into_iter()
        .find_map(|(name, running)| running.then_some(name));
        if let Some(name) = running {
            return Err(Error::Other(format!(
                "{name}正在运行，请先等待完成或取消后再移除专辑引用"
            )));
        }
        Ok(())
    }

    pub(crate) fn reject_background_before_slim(&self) -> Result<()> {
        let running = [
            ("扫描", self.scan_job.status().running),
            ("响度分析", self.analysis.status().running),
            ("人声分类", self.vocal.status().running),
            ("文件整理", self.organize.running()),
            ("元数据补全", self.metadata.busy()),
            ("音频测试", self.audio_test.running()),
        ]
        .into_iter()
        .find_map(|(name, running)| running.then_some(name));
        if let Some(name) = running {
            return Err(Error::Other(format!(
                "{name}正在运行，请先等待完成或取消后再进行曲库瘦身分析"
            )));
        }
        Ok(())
    }

    pub(crate) fn reject_background_before_audio_test(&self) -> Result<()> {
        let running = [
            ("扫描", self.scan_job.status().running),
            ("响度分析", self.analysis.status().running),
            ("人声分类", self.vocal.status().running),
            (
                "文件整理",
                self.organize.running() || self.organize.planning(),
            ),
            ("元数据补全", self.metadata.busy()),
            ("曲库瘦身分析", self.slim.running()),
        ]
        .into_iter()
        .find_map(|(name, running)| running.then_some(name));
        if let Some(name) = running {
            return Err(Error::Other(format!(
                "{name}正在运行，请先等待完成或取消后再进行音频测试"
            )));
        }
        Ok(())
    }

    pub fn dispatch(&self, method: &str, params: Value) -> Result<Reply> {
        match method {
            "ping" => Ok(Reply::from(json!("pong"))),
            "app.version" => Ok(Reply::from(json!(env!("CARGO_PKG_VERSION")))),
            _ if method.starts_with("lyrics.") => {
                self.handle_lyrics(method, params).map(Reply::from)
            }
            _ if method.starts_with("library.") => self.handle_library(method, params),
            _ if method.starts_with("player.") => self.handle_player(method, params),
            _ if method.starts_with("output.") => {
                self.handle_output(method, params).map(Reply::from)
            }
            _ if method.starts_with("playlist.") => self.handle_playlist(method, params),
            _ if method.starts_with("dac.") => self.handle_device(method, params).map(Reply::from),
            _ => Err(Error::Ipc(format!("unknown method: {method}"))),
        }
    }
}
