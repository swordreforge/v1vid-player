use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::analysis::AnalysisJob;
use crate::config::Config;
use crate::db::Db;
use crate::error::{Error, Result};
use crate::lyrics_lookup::LyricsLookup;
use crate::paths;
use crate::player::Player;
use crate::scan::ScanJob;
use crate::spectrum::SpectrumCache;

mod handlers;

pub struct Engine {
    pub db: Arc<Db>,
    pub config: Arc<Mutex<Config>>,
    pub player: Player,
    analysis: Arc<AnalysisJob>,
    scan_job: Arc<ScanJob>,
    spectrum: Arc<SpectrumCache>,
    lyrics_lookup: LyricsLookup,
}

impl Engine {
    pub fn new() -> Result<Self> {
        let config = Config::load();
        let db = Db::open(&paths::db_path())?;
        let player = Player::new()?;
        // The player starts from its own defaults; apply the persisted software
        // volume and remember the hardware value for the next mixer adoption.
        player.set_startup_volume(config.volume, config.hardware_volume);
        player.set_dsd_mode(config.dsd_mode)?;
        player.set_dsd_max(config.dsd_max)?;
        player.set_dsd_convert(config.dsd_convert)?;
        player.set_audio_mode(config.audio_mode)?;
        player.set_eq(config.eq.enabled, Some(config.eq.preset.clone()))?;
        player.set_spatial(config.spatial.enabled, Some(config.spatial.preset.clone()))?;
        player.set_equal_loudness(config.equal_loudness)?;
        player.set_replaygain_mode(config.replaygain_mode)?;
        player.set_replaygain_target(config.replaygain_target_lufs)?;
        player.set_crossfeed(config.crossfeed)?;
        player.set_output_preference(config.output_preferred.clone());

        let db = Arc::new(db);
        let config = Arc::new(Mutex::new(config));

        Ok(Self {
            lyrics_lookup: LyricsLookup::new(db.clone(), config.clone()),
            db,
            config,
            player,
            analysis: AnalysisJob::new(),
            scan_job: ScanJob::new(),
            spectrum: Arc::new(SpectrumCache::new()),
        })
    }

    pub fn dispatch(&self, method: &str, params: Value) -> Result<Value> {
        match method {
            "ping" => Ok(json!("pong")),
            "app.version" => Ok(json!(env!("CARGO_PKG_VERSION"))),
            _ if method.starts_with("lyrics.") => self.handle_lyrics(method, params),
            _ if method.starts_with("library.") => self.handle_library(method, params),
            _ if method.starts_with("player.") => self.handle_player(method, params),
            _ if method.starts_with("output.") => self.handle_output(method, params),
            _ if method.starts_with("playlist.") => self.handle_playlist(method, params),
            _ if method.starts_with("dac.") => self.handle_device(method, params),
            _ => Err(Error::Ipc(format!("unknown method: {method}"))),
        }
    }
}
