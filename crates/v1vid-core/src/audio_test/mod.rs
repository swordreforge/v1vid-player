//! Read-only audio-test input logic (P3 prototype layer).
//!
//! Owns strict FLAC/WAV probing and streaming, file identity/snapshots,
//! Track/CUE/reference resolution and bounded cancellation helpers. It does not
//! touch the database, daemon IPC, UI, encoder, or playback decoder.

pub mod error;
pub mod identity;
pub mod job;
pub mod source;
pub mod strict;

pub use error::{AudioTestError, ErrorCode, Result};
pub use identity::{FileIdentity, FileSnapshot, OpenFile};
pub use job::{CancelFlag, StreamLimits, StreamStats, stream_chunks, verify_file_unchanged};
pub use source::{ResolvedSource, SourceProvenance, resolve_track};
pub use strict::{
    AudioChunk, AudioProbe, CodecKind, ContainerKind, FlacSpanMode, FrameSpan, StrictReader,
};

#[cfg(test)]
mod tests;
