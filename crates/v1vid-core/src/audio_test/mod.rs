//! Read-only audio-test input and evidence logic (P3/A1 prototype layer).
//!
//! Owns strict FLAC/WAV/RF64/AIFF/WavPack/APE/TTA probing and streaming, file identity/snapshots,
//! Track/CUE/reference resolution, bounded cancellation helpers and split
//! spectral evidence computation. It does not touch the database, daemon IPC,
//! UI, encoder, or playback decoder.

mod aiff;
mod alac;
mod ape;
mod caf;
mod dsd;
pub mod error;
pub mod evidence;
pub mod identity;
pub mod job;
mod lossy;
mod shn;
pub mod source;
pub mod spectrum;
pub mod strict;
mod tags;
mod task;
mod tta;
mod wavpack;

pub use error::{AudioTestError, ErrorCode, Result};
pub use evidence::{
    ANALYZER_NAME, BandLimitCliff, ChannelEvidence, EvidenceReport, FixedConversionTone,
    FixedConversionTones, InsufficientReason, MirrorImage, QUICK_MAX_SEGMENTS, QUICK_SEGMENT_MS,
    SPECTRUM_CURVE_POINTS, SampledCoverage, SampledRange, UltrasonicContent, analyze_file,
    analyze_file_quick, analyze_source, analyze_source_quick,
};
pub use identity::{FileIdentity, FileSnapshot, OpenFile};
pub use job::{CancelFlag, StreamLimits, StreamStats, stream_chunks, verify_file_unchanged};
pub use source::{ResolvedSource, SourceProvenance, resolve_track};
pub use spectrum::{ActiveSpectrum, SpectrumParams};
pub use strict::{
    AudioChunk, AudioProbe, CodecKind, ContainerKind, DsdCompression, DsdObservation, FlacSpanMode,
    FrameSpan, SampleFormat, StrictReader,
};
pub use task::{
    AUDIO_TEST_DEFAULT_PAGE_LIMIT, AUDIO_TEST_MAX_PAGE_LIMIT, AudioTestJob, MAX_AUDIO_TEST_ENTRIES,
};

#[cfg(test)]
mod tests;
