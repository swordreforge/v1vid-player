use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::analysis::AnalysisJob;
use crate::config::Config;
use crate::db::Db;
use crate::error::{Error, Result};
use crate::lyrics::LyricDoc;
use crate::paths;
use crate::player::Player;

mod handlers;

pub struct Engine {
    pub db: Arc<Db>,
    pub config: Arc<Mutex<Config>>,
    pub player: Player,
    analysis: Arc<AnalysisJob>,
    lyrics_cache: Mutex<HashMap<String, LyricDoc>>,
}

impl Engine {
    pub fn new() -> Result<Self> {
        let config = Config::load();
        let db = Db::open(&paths::db_path())?;
        let player = Player::new()?;
        player.set_dsd_mode(config.dsd_mode)?;
        player.set_eq(config.eq.enabled, Some(config.eq.preset.clone()))?;
        player.set_replaygain_mode(config.replaygain_mode)?;
        player.set_replaygain_target(config.replaygain_target_lufs)?;
        player.set_crossfeed(config.crossfeed)?;
        player.set_output_preference(config.output_preferred.clone());

        Ok(Self {
            db: Arc::new(db),
            config: Arc::new(Mutex::new(config)),
            player,
            analysis: AnalysisJob::new(),
            lyrics_cache: Mutex::new(HashMap::new()),
        })
    }

    pub fn dispatch(&self, method: &str, params: Value) -> Result<Value> {
        match method {
            "ping" => Ok(json!("pong")),
            "app.version" => Ok(json!(env!("CARGO_PKG_VERSION"))),
            "lyrics.get" | "lyrics.layer" => self.handle_lyrics(method, params),
            _ if method.starts_with("library.") => self.handle_library(method, params),
            _ if method.starts_with("player.") => self.handle_player(method, params),
            _ if method.starts_with("output.") => self.handle_output(method, params),
            _ if method.starts_with("playlist.") => self.handle_playlist(method, params),
            _ if method.starts_with("dac.") => self.handle_device(method, params),
            _ => Err(Error::Ipc(format!("unknown method: {method}"))),
        }
    }
}
