//! Audio identity helpers for album references built from slim evidence.
//!
//! Album references use audio identity (fingerprint descriptor digest or
//! decoded lossless PCM hash), not whole-file SHA-256, so metadata/tag
//! rewrites of the keeper do not invalidate them.

use std::path::Path;

use crate::error::{Error, Result};
use crate::references::{
    ReferenceIdentity, ReferenceIdentityAlgorithm, ReferenceIdentityKind,
    fingerprint_descriptor_digest,
};

use super::fingerprint::fingerprint_audio_with_duration;
use super::hash::{decode_hex_32, pcm_digest};

/// Computes a fresh fingerprint identity for `path`, using `duration_ms` as
/// the identity duration (must be nonzero so manifest validation accepts it).
pub(crate) fn fingerprint_identity(
    path: &Path,
    duration_ms: u64,
    cancel: &(dyn Fn() -> bool + Sync),
) -> Result<Option<ReferenceIdentity>> {
    if cancel() {
        return Ok(None);
    }
    if duration_ms == 0 {
        return Err(Error::Other(format!(
            "无法建立专辑引用身份：音频时长为 0：{}",
            path.display()
        )));
    }
    let Some(fingerprint) = fingerprint_audio_with_duration(path, duration_ms, cancel)? else {
        return Ok(None);
    };
    if fingerprint.frames.is_empty() {
        return Err(Error::Other(format!(
            "无法建立专辑引用身份：指纹为空：{}",
            path.display()
        )));
    }
    let value = fingerprint_descriptor_digest(
        fingerprint.rate,
        fingerprint.frames.iter().map(|frame| frame.bits),
    );
    if value.iter().all(|byte| *byte == 0) {
        return Err(Error::Other(format!(
            "无法建立专辑引用身份：指纹摘要为空：{}",
            path.display()
        )));
    }
    let identity = ReferenceIdentity::fingerprint(value, duration_ms);
    identity.validate()?;
    Ok(Some(identity))
}

/// Computes the identity matching the kind already stored on a reference.
/// Used by slim's alternative-keeper repoint check.
pub(crate) fn identity_for_kind(
    path: &Path,
    duration_ms: u64,
    kind: ReferenceIdentityKind,
    cancel: &(dyn Fn() -> bool + Sync),
) -> Result<Option<ReferenceIdentity>> {
    match kind {
        ReferenceIdentityKind::Fingerprint => fingerprint_identity(path, duration_ms, cancel),
        ReferenceIdentityKind::Pcm => {
            if cancel() {
                return Ok(None);
            }
            let Some(digest) = pcm_digest(path, cancel)? else {
                return Ok(None);
            };
            let Some(value) = decode_hex_32(&digest.hash) else {
                return Err(Error::Other(format!(
                    "PCM 身份摘要格式无效：{}",
                    path.display()
                )));
            };
            if value.iter().all(|byte| *byte == 0) {
                return Err(Error::Other(format!(
                    "PCM 身份摘要为空：{}",
                    path.display()
                )));
            }
            let identity = ReferenceIdentity {
                kind: ReferenceIdentityKind::Pcm,
                algorithm: ReferenceIdentityAlgorithm::SlimPcmV1,
                value,
                duration_ms,
            };
            identity.validate()?;
            Ok(Some(identity))
        }
    }
}
