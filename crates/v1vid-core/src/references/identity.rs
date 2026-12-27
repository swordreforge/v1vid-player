//! Audio identity stored with an album reference.
//!
//! Identity is deliberately audio-based (fingerprint or lossless PCM hash), not
//! a whole-file hash: tag/cover rewrites by metadata completion must not
//! invalidate a reference whose keeper still holds the same recording.

use crate::error::{Error, Result};

/// Stable on-disk identity kind bytes (used in the reference manifest).
pub const IDENTITY_KIND_FINGERPRINT: u8 = 1;
pub const IDENTITY_KIND_PCM: u8 = 2;

/// Stable algorithm ids for v1 identities.
pub const IDENTITY_ALGORITHM_FINGERPRINT_V1: u16 = 1;
pub const IDENTITY_ALGORITHM_PCM_V1: u16 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ReferenceIdentityKind {
    Fingerprint = IDENTITY_KIND_FINGERPRINT,
    Pcm = IDENTITY_KIND_PCM,
}

impl ReferenceIdentityKind {
    pub fn as_u8(self) -> u8 {
        self as u8
    }

    pub fn from_u8(value: u8) -> Result<Self> {
        match value {
            IDENTITY_KIND_FINGERPRINT => Ok(Self::Fingerprint),
            IDENTITY_KIND_PCM => Ok(Self::Pcm),
            other => Err(Error::Other(format!(
                "unknown album reference identity kind: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReferenceIdentityAlgorithm {
    SlimFingerprintV1,
    SlimPcmV1,
}

impl ReferenceIdentityAlgorithm {
    pub fn id(self) -> u16 {
        match self {
            Self::SlimFingerprintV1 => IDENTITY_ALGORITHM_FINGERPRINT_V1,
            Self::SlimPcmV1 => IDENTITY_ALGORITHM_PCM_V1,
        }
    }

    pub fn from_id(value: u16) -> Result<Self> {
        match value {
            IDENTITY_ALGORITHM_FINGERPRINT_V1 => Ok(Self::SlimFingerprintV1),
            IDENTITY_ALGORITHM_PCM_V1 => Ok(Self::SlimPcmV1),
            other => Err(Error::Other(format!(
                "unknown album reference identity algorithm: {other}"
            ))),
        }
    }

    pub fn kind(self) -> ReferenceIdentityKind {
        match self {
            Self::SlimFingerprintV1 => ReferenceIdentityKind::Fingerprint,
            Self::SlimPcmV1 => ReferenceIdentityKind::Pcm,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReferenceIdentity {
    pub kind: ReferenceIdentityKind,
    pub algorithm: ReferenceIdentityAlgorithm,
    /// Raw 32-byte digest of the fingerprint descriptor sequence or PCM hash.
    pub value: [u8; 32],
    pub duration_ms: u64,
}

/// Digest of an ordered local-fingerprint descriptor sequence. This is the
/// audio identity stored in album reference manifests (never whole-file
/// SHA-256): metadata/tag rewrites of the keeper must keep it valid. The
/// algorithm id is part of the hashed domain so future versions cannot be
/// silently compared with v1 values.
pub fn fingerprint_descriptor_digest(
    rate: u32,
    descriptors: impl IntoIterator<Item = u32>,
) -> [u8; 32] {
    use ring::digest::{Context, SHA256};
    let mut context = Context::new(&SHA256);
    context.update(b"v1vid-slim-fp-v1\0");
    context.update(&rate.to_le_bytes());
    for descriptor in descriptors {
        context.update(&descriptor.to_le_bytes());
    }
    let digest = context.finish();
    let mut value = [0u8; 32];
    value.copy_from_slice(digest.as_ref());
    value
}

impl ReferenceIdentity {
    pub fn fingerprint(value: [u8; 32], duration_ms: u64) -> Self {
        Self {
            kind: ReferenceIdentityKind::Fingerprint,
            algorithm: ReferenceIdentityAlgorithm::SlimFingerprintV1,
            value,
            duration_ms,
        }
    }

    pub fn pcm(value: [u8; 32], duration_ms: u64) -> Self {
        Self {
            kind: ReferenceIdentityKind::Pcm,
            algorithm: ReferenceIdentityAlgorithm::SlimPcmV1,
            value,
            duration_ms,
        }
    }

    pub fn validate(&self) -> Result<()> {
        if self.algorithm.kind() != self.kind {
            return Err(Error::Other(format!(
                "album reference identity kind {:?} does not match algorithm {:?}",
                self.kind, self.algorithm
            )));
        }
        if self.value.iter().all(|byte| *byte == 0) {
            return Err(Error::Other(
                "album reference identity digest is empty".into(),
            ));
        }
        if self.duration_ms == 0 {
            return Err(Error::Other(
                "album reference identity duration is zero".into(),
            ));
        }
        Ok(())
    }
}
