//! v1vid-only album reference manifests.
//!
//! A hidden `.v1vid-album-refs.bin` sidecar in an album directory declares
//! virtual album entries backed by a keeper audio file. This module owns the
//! binary codec, path validation/resolution and pure cascade helpers; scan/
//! player/organize/slim integration is staged separately (see
//! `docs/library-slim-album-references-impl-plan.md`).

mod cascade;
mod identity;
mod journal;
pub(crate) mod manage;
pub mod manifest;
mod resolve;

use serde::{Deserialize, Serialize};

pub(crate) use cascade::relative_path;
pub use identity::{
    IDENTITY_ALGORITHM_FINGERPRINT_V1, IDENTITY_ALGORITHM_PCM_V1, IDENTITY_KIND_FINGERPRINT,
    IDENTITY_KIND_PCM, ReferenceIdentity, ReferenceIdentityAlgorithm, ReferenceIdentityKind,
    fingerprint_descriptor_digest,
};
pub use manifest::{
    ALBUM_REFS_FILE_NAME, ALBUM_REFS_FORMAT, ALBUM_REFS_HEADER_LEN, ALBUM_REFS_MAGIC,
    ALBUM_REFS_VERSION, AlbumReferenceEntry, AlbumReferenceManifest, MAX_MANIFEST_BYTES,
    MAX_REFERENCES, REFERENCE_RECORD_SIZE, ReferenceMetadata, manifest_path, read_manifest,
    write_manifest,
};
pub(crate) use resolve::validate_virtual_path;
pub use resolve::{
    INVALID_ALGORITHM_UNAVAILABLE, INVALID_AMBIGUOUS, INVALID_CHAIN, INVALID_INVALID_PATH,
    INVALID_KEEPER_CHANGED, INVALID_KEEPER_MISSING, INVALID_KEEPER_NOT_REGULAR,
    INVALID_KEEPER_OUTSIDE_ROOT, INVALID_KEEPER_UNREADABLE, INVALID_MANIFEST_UNWRITABLE,
    INVALID_VIRTUAL_COLLISION, INVALID_VIRTUAL_UNREADABLE, ReferenceResolution, RepointChoice,
    choose_unique_candidate, resolve_entry,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReferenceState {
    #[default]
    Active,
    Invalid,
}

impl ReferenceState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Invalid => "invalid",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "active" => Some(Self::Active),
            "invalid" => Some(Self::Invalid),
            _ => None,
        }
    }
}

/// Runtime reference state attached to a `Track` (also carried in snapshots).
/// The manifest on disk stores only the declaration; invalid state is derived.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackReference {
    pub id: String,
    #[serde(default)]
    pub state: ReferenceState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keeper_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invalid_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invalid_detail: Option<String>,
}

impl TrackReference {
    pub fn is_active(&self) -> bool {
        self.state == ReferenceState::Active
    }

    pub fn is_invalid(&self) -> bool {
        self.state == ReferenceState::Invalid
    }
}

#[cfg(test)]
mod tests;
