//! Stable error codes for the read-only audio-test input layer.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    UnsupportedContainer,
    UnsupportedCodec,
    UnsupportedSampleFormat,
    UnsupportedSampleRate,
    SpecMismatch,
    InvalidMetadata,
    Truncated,
    BadChecksum,
    FrameGap,
    DecodeFailed,
    ReferenceInvalid,
    CueSpanInvalid,
    InvalidPath,
    OutsideRoot,
    SymlinkOrReparse,
    NotRegularFile,
    NotFound,
    IdentityUnavailable,
    FileChanged,
    LimitExceeded,
    Cancelled,
    Io,
}

impl ErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnsupportedContainer => "unsupported_container",
            Self::UnsupportedCodec => "unsupported_codec",
            Self::UnsupportedSampleFormat => "unsupported_sample_format",
            Self::UnsupportedSampleRate => "unsupported_sample_rate",
            Self::SpecMismatch => "spec_mismatch",
            Self::InvalidMetadata => "invalid_metadata",
            Self::Truncated => "truncated",
            Self::BadChecksum => "bad_checksum",
            Self::FrameGap => "frame_gap",
            Self::DecodeFailed => "decode_failed",
            Self::ReferenceInvalid => "reference_invalid",
            Self::CueSpanInvalid => "cue_span_invalid",
            Self::InvalidPath => "invalid_path",
            Self::OutsideRoot => "outside_root",
            Self::SymlinkOrReparse => "symlink_or_reparse",
            Self::NotRegularFile => "not_regular_file",
            Self::NotFound => "not_found",
            Self::IdentityUnavailable => "identity_unavailable",
            Self::FileChanged => "file_changed",
            Self::LimitExceeded => "limit_exceeded",
            Self::Cancelled => "cancelled",
            Self::Io => "io_error",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioTestError {
    code: ErrorCode,
    message: String,
}

impl AudioTestError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub const fn code(&self) -> ErrorCode {
        self.code
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for AudioTestError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for AudioTestError {}

impl From<std::io::Error> for AudioTestError {
    fn from(error: std::io::Error) -> Self {
        let code = if error.kind() == std::io::ErrorKind::NotFound {
            ErrorCode::NotFound
        } else {
            ErrorCode::Io
        };
        Self::new(code, error.to_string())
    }
}

pub type Result<T> = std::result::Result<T, AudioTestError>;
