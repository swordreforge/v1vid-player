//! Strong content identity and decoded-PCM identity for slimming analysis.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::SystemTime;

use ring::digest::{Context, SHA256};

use crate::decode::Reader;
use crate::error::{Error, Result};

/// File state captured before a read so analysis can detect a file changing
/// underneath the worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileVersion {
    pub size: u64,
    pub modified: Option<SystemTime>,
}

pub(crate) fn file_version(path: &Path) -> Result<FileVersion> {
    let metadata = fs::metadata(path)?;
    Ok(FileVersion {
        size: metadata.len(),
        modified: metadata.modified().ok(),
    })
}

#[cfg(unix)]
pub(crate) fn file_identity(metadata: &fs::Metadata) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    Some((metadata.dev(), metadata.ino()))
}

#[cfg(not(unix))]
pub(crate) fn file_identity(_metadata: &fs::Metadata) -> Option<(u64, u64)> {
    None
}

fn hex_digest(digest: &ring::digest::Digest) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let bytes = digest.as_ref();
    let mut output = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

/// SHA-256 of a short UTF-8 string, e.g. an advisory cache key.
pub(crate) fn sha256_str(text: &str) -> String {
    let mut context = Context::new(&SHA256);
    context.update(text.as_bytes());
    hex_digest(&context.finish())
}

/// Raw SHA-256 bytes of a short UTF-8 string.
pub(crate) fn sha256_bytes(text: &str) -> [u8; 32] {
    let mut context = Context::new(&SHA256);
    context.update(text.as_bytes());
    let digest = context.finish();
    let mut output = [0u8; 32];
    output.copy_from_slice(digest.as_ref());
    output
}

/// SHA-256 hex digest of arbitrary bytes.
pub(crate) fn sha256_raw(bytes: &[u8]) -> String {
    let mut context = Context::new(&SHA256);
    context.update(bytes);
    hex_digest(&context.finish())
}

pub(crate) fn decode_hex_32(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let mut output = [0u8; 32];
    let bytes = text.as_bytes();
    for index in 0..32 {
        let high = (bytes[index * 2] as char).to_digit(16)?;
        let low = (bytes[index * 2 + 1] as char).to_digit(16)?;
        output[index] = ((high << 4) | low) as u8;
    }
    Some(output)
}

/// SHA-256 of the whole file; `Ok(None)` means cancellation was requested.
pub(crate) fn sha256_file(
    path: &Path,
    cancel: &(dyn Fn() -> bool + Sync),
) -> Result<Option<String>> {
    let mut file = File::open(path)?;
    let mut context = Context::new(&SHA256);
    let mut buffer = [0u8; 64 * 1024];
    loop {
        if cancel() {
            return Ok(None);
        }
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        context.update(&buffer[..read]);
    }
    Ok(Some(hex_digest(&context.finish())))
}

const SAMPLE_CHUNK_BYTES: u64 = 64 * 1024;

/// Cheap first-pass prefilter for size-colliding files: hashes the file size
/// plus up to three 64 KiB windows (start, middle, end). Equal samples still
/// require the full SHA-256 before any duplicate decision.
pub(crate) fn sha256_sample(
    path: &Path,
    cancel: &(dyn Fn() -> bool + Sync),
) -> Result<Option<String>> {
    let metadata = fs::metadata(path)?;
    let size = metadata.len();
    let mut context = Context::new(&SHA256);
    context.update(&size.to_le_bytes());
    if size == 0 {
        return Ok(Some(hex_digest(&context.finish())));
    }
    let chunk = SAMPLE_CHUNK_BYTES.min(size);
    let mut offsets = Vec::with_capacity(3);
    offsets.push(0u64);
    if size > chunk {
        offsets.push((size - chunk) / 2);
        offsets.push(size - chunk);
    }
    offsets.sort_unstable();
    offsets.dedup();
    let mut buffer = vec![0u8; chunk as usize];
    let mut file = File::open(path)?;
    for offset in offsets {
        if cancel() {
            return Ok(None);
        }
        file.seek(SeekFrom::Start(offset))?;
        let mut remaining = chunk as usize;
        let mut filled = 0usize;
        while remaining > 0 {
            if cancel() {
                return Ok(None);
            }
            let read = file.read(&mut buffer[filled..filled + remaining])?;
            if read == 0 {
                break;
            }
            filled += read;
            remaining -= read;
        }
        context.update(&buffer[..filled]);
    }
    Ok(Some(hex_digest(&context.finish())))
}

/// Decoded audio identity at the source rate, for lossless files only.
///
/// The hash covers the decoded f32 samples in native channel order plus the
/// rate, frame count and mono/stereo flag. Comparing only same-rate lossless
/// streams avoids resampling artifacts and lossy decoder-delay differences.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PcmDigest {
    pub hash: String,
    pub rate: u32,
    pub frames: u64,
    pub mono: bool,
}

impl PcmDigest {
    pub(crate) fn key(&self) -> (String, u32, u64, bool) {
        (self.hash.clone(), self.rate, self.frames, self.mono)
    }
}

/// Hashes lossless decoded PCM without resampling. `Ok(None)` means cancelled.
pub(crate) fn pcm_digest(
    path: &Path,
    cancel: &(dyn Fn() -> bool + Sync),
) -> Result<Option<PcmDigest>> {
    let mut reader = Reader::open(path)?;
    let rate = reader.rate();
    if rate == 0 {
        return Err(Error::Audio("PCM sample rate is zero".into()));
    }
    reader.set_target_rate(rate);

    let mut context = Context::new(&SHA256);
    let mut sample_bytes = Vec::with_capacity(64 * 1024);
    let mut frames = 0u64;
    let mut mono = false;
    let mut channels_seen = 2usize;

    loop {
        if cancel() {
            return Ok(None);
        }
        let Some(decoded) = reader.next_audio()? else {
            break;
        };
        if cancel() {
            return Ok(None);
        }
        mono = decoded.mono;
        channels_seen = decoded.channels.max(1);
        frames += (decoded.samples.len() / channels_seen) as u64;
        sample_bytes.clear();
        sample_bytes.reserve(decoded.samples.len() * 4);
        for sample in &decoded.samples {
            sample_bytes.extend_from_slice(&sample.to_bits().to_le_bytes());
        }
        context.update(&sample_bytes);
    }

    let tail = reader.finish_audio();
    if !tail.is_empty() {
        frames += (tail.len() / channels_seen.max(1)) as u64;
        sample_bytes.clear();
        sample_bytes.reserve(tail.len() * 4);
        for sample in &tail {
            sample_bytes.extend_from_slice(&sample.to_bits().to_le_bytes());
        }
        context.update(&sample_bytes);
    }

    context.update(&rate.to_le_bytes());
    context.update(&[u8::from(mono), channels_seen.min(255) as u8]);
    context.update(&frames.to_le_bytes());
    Ok(Some(PcmDigest {
        hash: hex_digest(&context.finish()),
        rate,
        frames,
        mono,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_prefilter_still_requires_full_hash_for_unsampled_changes() {
        let base =
            std::env::temp_dir().join(format!("v1vid-slim-sample-hash-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let first = base.join("first.bin");
        let second = base.join("second.bin");
        let size = 256 * 1024usize;
        let mut bytes: Vec<u8> = (0..size).map(|index| (index % 251) as u8).collect();
        fs::write(&first, &bytes).unwrap();
        // 80 KiB falls between the first 64 KiB and the centered middle window.
        bytes[80 * 1024] ^= 0xff;
        fs::write(&second, &bytes).unwrap();

        let cancel = || false;
        let first_sample = sha256_sample(&first, &cancel).unwrap().unwrap();
        let second_sample = sha256_sample(&second, &cancel).unwrap().unwrap();
        assert_eq!(first_sample, second_sample);
        let first_full = sha256_file(&first, &cancel).unwrap().unwrap();
        let second_full = sha256_file(&second, &cancel).unwrap().unwrap();
        assert_ne!(first_full, second_full);
        let _ = fs::remove_dir_all(&base);
    }
}
