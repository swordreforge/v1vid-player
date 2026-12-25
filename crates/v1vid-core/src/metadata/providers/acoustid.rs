//! Optional AcoustID fingerprint lookup. Kept separate from album matching;
//! callers only invoke it when a key and `fpcalc` are available.

use std::path::Path;
use std::process::Command;

use serde_json::Value;

use crate::error::{Error, Result};
use crate::paths;

#[derive(Debug, Clone, PartialEq)]
pub struct AcoustidMatch {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub score: f32,
}

fn fingerprint_key(path: &Path) -> std::io::Result<String> {
    let metadata = std::fs::metadata(path)?;
    let cache = paths::metadata_cache_dir().join("fp").join(format!(
        "{}-{}-{}.json",
        crate::metadata::util::hash_str(&path.to_string_lossy()),
        metadata.len(),
        metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs())
            .unwrap_or(0)
    ));
    if let Ok(text) = std::fs::read_to_string(&cache)
        && let Ok(value) = serde_json::from_str::<Value>(&text)
        && let Some(fp) = value.get("fingerprint").and_then(Value::as_str)
    {
        let duration = value.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
        return Ok(format!("{}\n{duration}", fp));
    }
    let output = Command::new("fpcalc")
        .args(["-json", "-length", "120"])
        .arg(path)
        .output()?;
    if !output.status.success() {
        return Err(std::io::Error::other("fpcalc failed"));
    }
    let value: Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    if let Some(parent) = cache.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = crate::metadata::util::atomic_write(&cache, &output.stdout);
    let fp = value
        .get("fingerprint")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "missing fingerprint")
        })?;
    let duration = value.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
    Ok(format!("{fp}\n{duration}"))
}

pub fn key_from_environment() -> Option<String> {
    if let Ok(key) = std::env::var("ACOUSTID_KEY") {
        let key = key.trim();
        if !key.is_empty() {
            return Some(key.to_string());
        }
    }
    let key_file = paths::data_dir().join("acoustid.key");
    std::fs::read_to_string(key_file)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

pub fn acoustid_lookup(path: &Path, key: &str) -> Result<Option<AcoustidMatch>> {
    let encoded = fingerprint_key(path)
        .map_err(|error| Error::Other(format!("AcoustID fpcalc 失败: {error}")))?;
    let mut parts = encoded.splitn(2, '\n');
    let fingerprint = parts.next().unwrap_or("");
    let duration: f64 = parts.next().unwrap_or("0").parse().unwrap_or(0.0);
    if fingerprint.is_empty() {
        return Ok(None);
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(20)))
        .user_agent(concat!("v1vid/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    let duration = format!("{}", duration.round() as i64);
    let url = format!(
        "https://api.acoustid.org/v2/lookup?client={}&duration={}&fingerprint={}&meta=recordings+releasegroups",
        crate::metadata::providers::encode_for_acoustid(key),
        duration,
        crate::metadata::providers::encode_for_acoustid(fingerprint),
    );
    let response = agent
        .get(&url)
        .call()
        .map_err(|error| Error::Other(format!("AcoustID 请求失败: {error}")))?;
    let bytes = response
        .into_body()
        .read_to_vec()
        .map_err(|error| Error::Other(format!("AcoustID 响应失败: {error}")))?;
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|error| Error::Other(format!("AcoustID JSON: {error}")))?;
    let mut best: Option<AcoustidMatch> = None;
    for result in value
        .get("results")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let score = result.get("score").and_then(Value::as_f64).unwrap_or(0.0) as f32;
        if score < 0.85 {
            continue;
        }
        for recording in result
            .get("recordings")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let title = recording
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let artist = recording
                .get("artists")
                .and_then(Value::as_array)
                .and_then(|artists| artists.first())
                .and_then(|artist| artist.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let releasegroups = recording
                .get("releasegroups")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_else(|| vec![Value::Null]);
            for group in releasegroups {
                let album = group
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let candidate = AcoustidMatch {
                    title: title.clone(),
                    artist: artist.clone(),
                    album,
                    score,
                };
                if best
                    .as_ref()
                    .map(|current| candidate.score > current.score)
                    .unwrap_or(true)
                {
                    best = Some(candidate);
                }
            }
        }
    }
    Ok(best)
}
