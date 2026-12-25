//! User-initiated, metadata-only tag/cover completion.
//!
//! The module is independent from file relocation and vocal classification.
//! Inventory and planning are read-only; writing only happens after a
//! confirmed plan token and is recorded in a rollback journal.

pub mod job;
pub mod journal;
pub mod matching;
pub mod normalize;
pub mod plan;
pub mod probe;
pub mod providers;
pub mod util;
pub mod write;

pub use job::MetadataJob;
