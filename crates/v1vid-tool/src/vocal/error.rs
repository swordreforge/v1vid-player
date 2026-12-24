//! Error type for the pure logic layer.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VocalError {
    InvalidInput(String),
    InvalidModel(String),
    EmptyWindow,
}

impl fmt::Display for VocalError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(message) => write!(formatter, "invalid input: {message}"),
            Self::InvalidModel(message) => write!(formatter, "invalid model: {message}"),
            Self::EmptyWindow => formatter.write_str("cannot score an empty window"),
        }
    }
}

impl std::error::Error for VocalError {}
