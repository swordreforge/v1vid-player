use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("database: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("tag: {0}")]
    Tag(String),
    #[error("audio: {0}")]
    Audio(String),
    #[error("lyrics: {0}")]
    Lyrics(String),
    #[error("ipc: {0}")]
    Ipc(String),
    /// A newline-delimited IPC frame exceeded the transport cap. Kept separate
    /// from generic I/O failures so the client can explain the real cause
    /// instead of reporting the daemon as offline.
    #[error("ipc: message is too large")]
    MessageTooLarge,
    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, Error>;
