//! Pure-Rust logic for user-initiated v1vid tools.
//!
//! This crate is a leaf library: it must not depend on `v1vid-core`, audio
//! backends, SQLite, IPC or UI. The first module is the vocal/instrumental
//! classifier used by `v1vid-core` later.

pub mod vocal;
