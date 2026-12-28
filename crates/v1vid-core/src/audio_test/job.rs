//! Bounded streaming/cancellation helpers for the read-only P3 harness.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::error::{AudioTestError, ErrorCode, Result};
use super::strict::{AudioChunk, StrictReader};

#[derive(Clone, Default, Debug)]
pub struct CancelFlag {
    flag: Arc<AtomicBool>,
}

impl CancelFlag {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Release);
    }

    pub fn reset(&self) {
        self.flag.store(false, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamLimits {
    pub max_frames: u64,
    pub max_chunks: usize,
}

impl Default for StreamLimits {
    fn default() -> Self {
        Self {
            max_frames: u64::MAX,
            max_chunks: usize::MAX,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamStats {
    pub source_frames: u64,
    pub frames_read: u64,
    pub chunks: usize,
}

pub fn stream_chunks<F>(
    reader: &mut StrictReader,
    cancel: &CancelFlag,
    limits: StreamLimits,
    mut on_chunk: F,
) -> Result<StreamStats>
where
    F: FnMut(&AudioChunk) -> Result<()>,
{
    let source_frames = reader.probe().source_frames;
    let mut frames_read = 0u64;
    let mut chunks = 0usize;
    loop {
        if cancel.is_cancelled() {
            return Err(AudioTestError::new(
                ErrorCode::Cancelled,
                "analysis cancelled",
            ));
        }
        let Some(chunk) = reader.next_chunk()? else {
            break;
        };
        chunks = chunks.checked_add(1).ok_or_else(|| {
            AudioTestError::new(ErrorCode::LimitExceeded, "chunk counter overflow")
        })?;
        if chunks > limits.max_chunks {
            return Err(AudioTestError::new(
                ErrorCode::LimitExceeded,
                format!("chunk count exceeded limit {}", limits.max_chunks),
            ));
        }
        frames_read = frames_read
            .checked_add(chunk.frames() as u64)
            .ok_or_else(|| {
                AudioTestError::new(ErrorCode::LimitExceeded, "frame counter overflow")
            })?;
        if frames_read > limits.max_frames {
            return Err(AudioTestError::new(
                ErrorCode::LimitExceeded,
                format!("decoded frames exceeded limit {}", limits.max_frames),
            ));
        }
        on_chunk(&chunk)?;
    }
    if cancel.is_cancelled() {
        return Err(AudioTestError::new(
            ErrorCode::Cancelled,
            "analysis cancelled",
        ));
    }
    if frames_read != source_frames {
        return Err(AudioTestError::new(
            ErrorCode::FrameGap,
            format!("decoded {frames_read} frames, expected {source_frames}"),
        ));
    }
    Ok(StreamStats {
        source_frames,
        frames_read,
        chunks,
    })
}

/// Verifies that the file path and open handle are unchanged and that their
/// current SHA-256 matches the hash captured before analysis.
pub fn verify_file_unchanged(reader: &StrictReader, before_sha256: &str) -> Result<()> {
    reader.file().verify_handle_unchanged()?;
    reader.file().verify_path_unchanged()?;
    let after = reader.file().sha256()?;
    if after != before_sha256 {
        return Err(AudioTestError::new(
            ErrorCode::FileChanged,
            "file content hash changed during analysis",
        ));
    }
    Ok(())
}
