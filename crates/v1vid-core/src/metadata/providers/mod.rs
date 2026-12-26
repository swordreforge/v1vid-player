//! Online metadata providers: Deezer, iTunes and QQ Music, with a disk cache.
//!
//! Endpoints follow the `补齐.py` prototype. All network failures are
//! isolated per provider and fall back to an existing cache entry when one is
//! available.

mod acoustid;
mod deezer;
mod itunes;
mod qq;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::api::dto::MetadataSource;
use crate::error::{Error, Result};

pub use acoustid::{AcoustidMatch, acoustid_lookup, key_from_environment};

const TIMEOUT: Duration = Duration::from_secs(10);
const SOURCE_FAILURE_LIMIT: usize = 2;
const CACHE_TTL_SECS: u64 = 7 * 24 * 3600;
const CACHE_RETENTION_SECS: u64 = 30 * 24 * 3600;
const MAX_CACHE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct AlbumCandidate {
    pub source: MetadataSource,
    pub id: String,
    pub album: String,
    pub artist: String,
    pub track_count: usize,
    pub cover: Option<String>,
    pub date: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CandidateTrack {
    pub title: String,
    pub artist: String,
    pub duration_s: f64,
    pub track: u32,
    pub disc: u32,
}

pub struct OnlineClient {
    agent: ureq::Agent,
    cache_dir: PathBuf,
    network_failures: Mutex<HashMap<MetadataSource, usize>>,
}

fn collect_cache_files(directory: &Path, files: &mut Vec<(PathBuf, u64, u64)>) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.is_dir() {
            collect_cache_files(&path, files);
            continue;
        }
        if !metadata.is_file() {
            continue;
        }
        let age = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs())
            .unwrap_or(0);
        files.push((path, metadata.len(), age));
    }
}

fn prune_cache_with_limits(cache_dir: &Path, retention_secs: u64, max_bytes: u64) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let mut files = Vec::new();
    collect_cache_files(cache_dir, &mut files);
    let mut kept = Vec::with_capacity(files.len());
    for (path, len, modified) in files {
        if now.saturating_sub(modified) > retention_secs {
            let _ = fs::remove_file(path);
        } else {
            kept.push((path, len, modified));
        }
    }
    let mut total: u64 = kept.iter().map(|(_, len, _)| *len).sum();
    if total <= max_bytes {
        return;
    }
    kept.sort_by_key(|(_, _, modified)| *modified);
    for (path, len, _) in kept {
        if total <= max_bytes {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

fn prune_cache(cache_dir: &Path) {
    prune_cache_with_limits(cache_dir, CACHE_RETENTION_SECS, MAX_CACHE_BYTES);
}

impl OnlineClient {
    pub fn new(cache_dir: PathBuf) -> Self {
        prune_cache(&cache_dir);
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .user_agent(concat!("v1vid/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        Self {
            agent,
            cache_dir,
            network_failures: Mutex::new(HashMap::new()),
        }
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    /// Fetch JSON with provider-aware cache. The cache stores successful
    /// responses only; an expired entry is still used as a fallback when the
    /// network request fails.
    fn fetch_json(
        &self,
        source: MetadataSource,
        url: &str,
        params: &[(&str, &str)],
    ) -> Result<Value> {
        let mut query = params
            .iter()
            .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
            .collect::<Vec<_>>()
            .join("&");
        if !query.is_empty() {
            query.insert(0, '?');
        }
        let full = format!("{url}{query}");
        let key = crate::metadata::util::hash_str(&format!("{}|{full}", source.as_str()));
        let cache_file = self.cache_dir.join(format!("{key}.json"));
        let cached = fs::read(&cache_file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
        let fresh = cache_file
            .metadata()
            .ok()
            .and_then(|metadata| metadata.modified().ok())
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .is_some_and(|age| age.as_secs() < CACHE_TTL_SECS);
        if fresh && let Some(value) = cached.clone() {
            return Ok(value);
        }

        let failures = self
            .network_failures
            .lock()
            .ok()
            .and_then(|map| map.get(&source).copied())
            .unwrap_or(0);
        if failures >= SOURCE_FAILURE_LIMIT {
            if let Some(value) = cached {
                return Ok(value);
            }
            return Err(Error::Other(format!(
                "{} 连续 {failures} 次网络请求失败，本次计划跳过该源（使用缓存/其他源）",
                source.as_str()
            )));
        }
        let mut request = self.agent.get(&full);
        if source == MetadataSource::Qq {
            request = request.header("Referer", "https://y.qq.com/");
        }
        let response = match request.call() {
            Ok(response) => {
                if let Ok(mut map) = self.network_failures.lock() {
                    map.remove(&source);
                }
                response
            }
            Err(error) => {
                if let Ok(mut map) = self.network_failures.lock() {
                    *map.entry(source).or_insert(0) += 1;
                }
                if let Some(value) = cached {
                    return Ok(value);
                }
                return Err(Error::Other(format!(
                    "{} 请求失败: {error}",
                    source.as_str()
                )));
            }
        };
        let bytes = response
            .into_body()
            .with_config()
            .limit(MAX_RESPONSE_BYTES)
            .read_to_vec()
            .map_err(|error| Error::Other(format!("{} 响应读取失败: {error}", source.as_str())))?;
        let value: Value = match serde_json::from_slice(&bytes) {
            Ok(value) => value,
            Err(error) => {
                if let Some(cached) = cached {
                    return Ok(cached);
                }
                return Err(Error::Other(format!(
                    "{} 响应解析失败: {error}",
                    source.as_str()
                )));
            }
        };
        let _ = crate::metadata::util::atomic_write(&cache_file, &bytes);
        Ok(value)
    }

    /// Raw JSON GET for the rare provider call that is not cached as JSON.
    fn fetch_bytes(&self, url: &str) -> Result<(Vec<u8>, Option<String>)> {
        if url.starts_with("http://") || url.starts_with("https://") {
            let key = crate::metadata::util::hash_str(url);
            let cache_file = self.cache_dir.join("covers").join(key);
            if let Ok(bytes) = fs::read(&cache_file)
                && !bytes.is_empty()
            {
                return Ok((bytes, None));
            }
            let response = self
                .agent
                .get(url)
                .call()
                .map_err(|error| Error::Other(format!("封面下载失败: {error}")))?;
            let mime = response
                .headers()
                .get("content-type")
                .and_then(|value| value.to_str().ok())
                .map(str::to_string);
            let bytes = response
                .into_body()
                .with_config()
                .limit(MAX_RESPONSE_BYTES)
                .read_to_vec()
                .map_err(|error| Error::Other(format!("封面读取失败: {error}")))?;
            if !bytes.is_empty() {
                let _ = crate::metadata::util::atomic_write(&cache_file, &bytes);
            }
            return Ok((bytes, mime));
        }
        let bytes = fs::read(url)?;
        Ok((bytes, None))
    }

    pub fn search_albums(
        &self,
        source: MetadataSource,
        query: &str,
    ) -> Result<Vec<AlbumCandidate>> {
        match source {
            MetadataSource::Deezer => {
                let value = self.fetch_json(
                    source,
                    "https://api.deezer.com/search/album",
                    &[("q", query), ("limit", "8")],
                )?;
                Ok(deezer::parse_search(&value))
            }
            MetadataSource::Itunes => {
                let value = self.fetch_json(
                    source,
                    "https://itunes.apple.com/search",
                    &[
                        ("term", query),
                        ("entity", "album"),
                        ("limit", "8"),
                        ("country", "us"),
                    ],
                )?;
                Ok(itunes::parse_search(&value))
            }
            MetadataSource::Qq => {
                let value = self.fetch_json(
                    source,
                    "https://c.y.qq.com/soso/fcgi-bin/client_search_cp",
                    &[("w", query), ("format", "json"), ("n", "8"), ("t", "8")],
                )?;
                Ok(qq::parse_search(&value))
            }
            _ => Ok(Vec::new()),
        }
    }

    pub fn album_tracks(&self, candidate: &mut AlbumCandidate) -> Result<Vec<CandidateTrack>> {
        match candidate.source {
            MetadataSource::Deezer => {
                let value = self.fetch_json(
                    candidate.source,
                    &format!("https://api.deezer.com/album/{}", candidate.id),
                    &[],
                )?;
                if candidate.date.is_empty() {
                    candidate.date = value
                        .get("release_date")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                }
                Ok(deezer::parse_album(&value))
            }
            MetadataSource::Itunes => {
                let value = self.fetch_json(
                    candidate.source,
                    "https://itunes.apple.com/lookup",
                    &[("id", &candidate.id), ("entity", "song"), ("limit", "200")],
                )?;
                Ok(itunes::parse_album(&value))
            }
            MetadataSource::Qq => {
                let value = self.fetch_json(
                    candidate.source,
                    "https://c.y.qq.com/v8/fcg-bin/fcg_v8_album_info_cp.fcg",
                    &[("albummid", &candidate.id), ("format", "json")],
                )?;
                let data = value.get("data").unwrap_or(&Value::Null);
                if candidate.date.is_empty() {
                    candidate.date = data
                        .get("aDate")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                }
                if candidate.artist.is_empty() {
                    candidate.artist = data
                        .get("singer_name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                }
                Ok(qq::parse_album(&value))
            }
            _ => Err(Error::Other("unsupported album provider".into())),
        }
    }

    pub fn artist_albums(&self, artist: &str) -> Result<(String, Vec<AlbumCandidate>)> {
        let search = self.fetch_json(
            MetadataSource::Deezer,
            "https://api.deezer.com/search/artist",
            &[("q", artist), ("limit", "3")],
        )?;
        let Some(first) = search
            .get("data")
            .and_then(Value::as_array)
            .and_then(|items| items.first())
        else {
            return Ok((String::new(), Vec::new()));
        };
        let id = first
            .get("id")
            .and_then(|value| {
                value
                    .as_str()
                    .map(str::to_string)
                    .or_else(|| value.as_u64().map(|v| v.to_string()))
            })
            .unwrap_or_default();
        if id.is_empty() {
            return Ok((String::new(), Vec::new()));
        }
        let artist_name = first
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(artist)
            .to_string();
        let albums = self.fetch_json(
            MetadataSource::Deezer,
            &format!("https://api.deezer.com/artist/{id}/albums"),
            &[("limit", "120")],
        )?;
        let mut out = Vec::new();
        for item in albums
            .get("data")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            out.push(AlbumCandidate {
                source: MetadataSource::Deezer,
                id: item
                    .get("id")
                    .map(|value| {
                        value
                            .as_str()
                            .map(str::to_string)
                            .unwrap_or_else(|| value.to_string())
                    })
                    .unwrap_or_default(),
                album: item
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                artist: artist_name.clone(),
                track_count: 0,
                cover: item
                    .get("cover_xl")
                    .or_else(|| item.get("cover_big"))
                    .and_then(Value::as_str)
                    .map(str::to_string),
                date: item
                    .get("release_date")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            });
        }
        Ok((artist_name, out))
    }

    pub fn fetch_cover(&self, url: &str) -> Result<Vec<u8>> {
        let (bytes, _) = self.fetch_bytes(url)?;
        Ok(bytes)
    }
}

pub(crate) fn encode_for_acoustid(value: &str) -> String {
    encode(value)
}

fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char);
            }
            b' ' => out.push_str("%20"),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Normalize an artwork URL from iTunes' 100px template to a larger image.
pub(crate) fn itunes_artwork(url: &str) -> Option<String> {
    if url.is_empty() {
        None
    } else {
        Some(url.replace("100x100bb", "3000x3000bb"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn parses_fixture_responses_without_network() {
        let deezer: Value = serde_json::from_str(
            r#"{"data":[{"id":42,"title":"Album","artist":{"name":"Artist"},"nb_tracks":2,"cover_xl":"http://cover"}]}"#,
        )
        .unwrap();
        let parsed = deezer::parse_search(&deezer);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].artist, "Artist");
        assert_eq!(parsed[0].track_count, 2);

        let itunes: Value = serde_json::from_str(
            r#"{"results":[{"collectionId":7,"collectionName":"Album","artistName":"Artist","trackCount":10,"artworkUrl100":"http://a/100x100bb.jpg","releaseDate":"2020-01-02T00:00:00Z"}]}"#,
        )
        .unwrap();
        let parsed = itunes::parse_search(&itunes);
        assert_eq!(parsed[0].id, "7");
        assert_eq!(parsed[0].cover.as_deref(), Some("http://a/3000x3000bb.jpg"));
        assert_eq!(parsed[0].date, "2020-01-02");

        let qq: Value = serde_json::from_str(
            r#"{"data":{"album":{"list":[{"albumMID":"mid","albumName":"专辑","singerName":"歌手","song_count":1}]}}}"#,
        )
        .unwrap();
        let parsed = qq::parse_search(&qq);
        assert_eq!(parsed[0].album, "专辑");
        assert_eq!(parsed[0].source, MetadataSource::Qq);
    }

    #[test]
    fn provider_parsers_tolerate_missing_and_wrongly_typed_fields() {
        for value in [
            Value::Null,
            serde_json::json!({}),
            serde_json::json!({"data": null, "results": null}),
            serde_json::json!({"data": [null, {"id": null, "title": 5}], "results": [null, {"wrapperType": "track"}]}),
            serde_json::json!({"data": {"album": {"list": [null, {"albumMID": 3}]}}}),
            serde_json::json!({"results": [{"wrapperType": "track", "trackTimeMillis": "bad"}]}),
        ] {
            let _ = deezer::parse_search(&value);
            let _ = deezer::parse_album(&value);
            let _ = itunes::parse_search(&value);
            let _ = itunes::parse_album(&value);
            let _ = qq::parse_search(&value);
            let _ = qq::parse_album(&value);
        }
        assert!(deezer::parse_search(&serde_json::json!({"data": []})).is_empty());
        assert!(qq::parse_album(&serde_json::json!({"data": {"list": []}})).is_empty());
    }

    #[test]
    fn query_encoding_handles_unicode_and_reserved_characters() {
        let encoded = encode("周杰伦 & A/B?");
        assert!(encoded.contains("%E5%91%A8"), "{encoded}");
        assert!(encoded.contains("%20"), "{encoded}");
        assert!(encoded.contains("%26"), "{encoded}");
        assert!(encoded.contains("%2F"), "{encoded}");
        assert!(encoded.contains("%3F"), "{encoded}");
    }

    fn spawn_http_server(body: &'static str, hits: Arc<std::sync::atomic::AtomicUsize>) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut buffer = [0u8; 4096];
                let _ = stream.read(&mut buffer);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        format!("http://{addr}")
    }

    #[test]
    fn provider_cache_prunes_expired_and_oversized_entries() {
        let base = std::env::temp_dir().join(format!(
            "v1vid-provider-prune-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let covers = base.join("covers");
        let fp = base.join("fp");
        fs::create_dir_all(&covers).unwrap();
        fs::create_dir_all(&fp).unwrap();
        let old = base.join("old.json");
        let oldest = covers.join("oldest.jpg");
        let newer = fp.join("newer.json");
        fs::write(&old, vec![b'o'; 100]).unwrap();
        fs::write(&oldest, vec![b'x'; 100]).unwrap();
        fs::write(&newer, vec![b'n'; 100]).unwrap();
        let far_past = UNIX_EPOCH + Duration::from_secs(1_000);
        for path in [&old, &oldest] {
            let file = fs::OpenOptions::new().write(true).open(path).unwrap();
            file.set_modified(far_past).unwrap();
        }
        prune_cache_with_limits(&base, CACHE_RETENTION_SECS, 150);
        assert!(
            !old.exists(),
            "expired top-level cache file must be removed"
        );
        assert!(
            !oldest.exists(),
            "expired nested cache file must be removed"
        );
        assert!(newer.exists(), "fresh cache file under size cap stays");
        // Still over the 100-byte cap: newer has to be evicted last.
        prune_cache_with_limits(&base, CACHE_RETENTION_SECS, 50);
        assert!(
            !newer.exists(),
            "oldest fresh entry must be evicted over cap"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn provider_cache_hits_avoids_network_and_stale_cache_falls_back_offline() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let base = std::env::temp_dir().join(format!(
            "v1vid-provider-cache-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let cache = base.join("cache");
        let hits = Arc::new(AtomicUsize::new(0));
        let base_url = spawn_http_server(r#"{"data":[]}"#, hits.clone());
        let client = OnlineClient::new(cache.clone());
        let first = client
            .fetch_json(
                MetadataSource::Deezer,
                &format!("{base_url}/test"),
                &[("q", "x")],
            )
            .unwrap();
        assert_eq!(first["data"].as_array().unwrap().len(), 0);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        // Fresh cache: no second network request.
        let second = client
            .fetch_json(
                MetadataSource::Deezer,
                &format!("{base_url}/test"),
                &[("q", "x")],
            )
            .unwrap();
        assert_eq!(second, first);
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // Expire the cache entry; the server thread has exited, so the next
        // request fails to connect and must fall back to the stale cache.
        let cache_file = std::fs::read_dir(&cache)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .find(|path| path.extension().and_then(|v| v.to_str()) == Some("json"))
            .unwrap();
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(&cache_file)
            .unwrap();
        file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1))
            .unwrap();
        drop(file);
        let stale = client
            .fetch_json(
                MetadataSource::Deezer,
                &format!("{base_url}/test"),
                &[("q", "x")],
            )
            .unwrap();
        assert_eq!(stale, first);
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // Invalid JSON is rejected and not cached for a new query.
        let hits_bad = Arc::new(AtomicUsize::new(0));
        let bad_url = spawn_http_server("not json", hits_bad);
        assert!(
            client
                .fetch_json(
                    MetadataSource::Deezer,
                    &format!("{bad_url}/test"),
                    &[("q", "y")]
                )
                .is_err()
        );
        let json_files = std::fs::read_dir(&cache)
            .unwrap()
            .flatten()
            .filter(|entry| entry.path().extension().and_then(|v| v.to_str()) == Some("json"))
            .count();
        assert_eq!(json_files, 1, "bad response must not create a cache entry");
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn repeatedly_failing_source_is_skipped_instead_of_stalling_every_album() {
        let base = std::env::temp_dir().join(format!(
            "v1vid-provider-breaker-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let client = OnlineClient::new(base.join("cache"));
        // Bind then drop a listener to get a definitely closed local port.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let url = format!("http://{addr}/search");
        for _ in 0..2 {
            let error = client
                .fetch_json(MetadataSource::Deezer, &url, &[("q", "x")])
                .unwrap_err();
            assert!(error.to_string().contains("请求失败"), "{error}");
        }
        let started = std::time::Instant::now();
        let skipped = client
            .fetch_json(MetadataSource::Deezer, &url, &[("q", "x")])
            .unwrap_err();
        assert!(skipped.to_string().contains("跳过该源"), "{skipped}");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "after repeated failures the source must not hit the network again"
        );
        // The breaker is per source: another provider is still attempted.
        let other = client
            .fetch_json(MetadataSource::Itunes, &url, &[("q", "x")])
            .unwrap_err();
        assert!(other.to_string().contains("请求失败"), "{other}");
        let _ = std::fs::remove_dir_all(base);
    }
}
