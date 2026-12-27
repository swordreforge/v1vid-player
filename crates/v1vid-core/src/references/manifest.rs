//! Versioned binary album-reference manifest (`.v1vid-album-refs.bin`).
//!
//! The format is deliberately hand-written rather than JSON/rkyv: the file is
//! small, read during directory scans and rewritten atomically by slim/
//! organize cascades. All integers are explicit little-endian values, all
//! offsets/lengths are bounds-checked before slicing, and the SHA-256 checksum
//! binds header + payload. See `docs/library-slim-album-references-plan.md`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use ring::digest::{Context, SHA256};

use crate::error::{Error, Result};
use crate::metadata::util::{fsync_dir, replace_file};

use super::identity::{ReferenceIdentity, ReferenceIdentityAlgorithm, ReferenceIdentityKind};
use super::resolve::{validate_keeper_path_syntax, validate_virtual_path};

pub const ALBUM_REFS_FORMAT: &str = "v1vid-album-refs";
pub const ALBUM_REFS_FILE_NAME: &str = ".v1vid-album-refs.bin";
pub const ALBUM_REFS_MAGIC: [u8; 4] = *b"V1AR";
pub const ALBUM_REFS_VERSION: u16 = 1;
pub const ALBUM_REFS_HEADER_LEN: usize = 80;
pub const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
pub const MAX_REFERENCES: usize = 1024;
pub const MAX_STRING_BYTES: usize = 4096;

/// Fixed width of one reference record in v1.
pub const REFERENCE_RECORD_SIZE: usize = 124;

const NONE_STRING: u32 = u32::MAX;
const FLAG_TRACK_NO: u32 = 1;
const FLAG_DISC_NO: u32 = 1 << 1;
const FLAG_YEAR: u32 = 1 << 2;
const KNOWN_FLAGS: u32 = FLAG_TRACK_NO | FLAG_DISC_NO | FLAG_YEAR;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReferenceMetadata {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: Option<String>,
    pub track_no: Option<u32>,
    pub disc_no: Option<u32>,
    pub year: Option<i32>,
    pub genre: Option<String>,
    pub codec: Option<String>,
    pub cover_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumReferenceEntry {
    /// Stable 16-byte reference id; it survives keeper repointing and moves.
    pub id: [u8; 16],
    /// Virtual track path relative to the manifest's album directory.
    pub path: String,
    /// Keeper path relative to the manifest's album directory.
    pub keeper: String,
    pub identity: ReferenceIdentity,
    pub metadata: ReferenceMetadata,
    pub created_at: i64,
    pub source_journal: Option<String>,
}

impl AlbumReferenceEntry {
    pub fn id_hex(&self) -> String {
        hex(&self.id)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AlbumReferenceManifest {
    pub updated_at: i64,
    pub entries: Vec<AlbumReferenceEntry>,
}

impl AlbumReferenceManifest {
    pub fn validate(&self) -> Result<()> {
        if self.entries.len() > MAX_REFERENCES {
            return Err(Error::Other(format!(
                "album reference manifest has too many entries: {} > {}",
                self.entries.len(),
                MAX_REFERENCES
            )));
        }
        let mut ids = HashSet::with_capacity(self.entries.len());
        let mut paths = HashSet::with_capacity(self.entries.len());
        for entry in &self.entries {
            entry.identity.validate()?;
            validate_virtual_path(&entry.path)?;
            validate_keeper_path_syntax(&entry.keeper)?;
            if entry.id.iter().all(|byte| *byte == 0) {
                return Err(Error::Other(
                    "album reference id must not be all zero".into(),
                ));
            }
            if !ids.insert(entry.id) {
                return Err(Error::Other(format!(
                    "duplicate album reference id: {}",
                    entry.id_hex()
                )));
            }
            if !paths.insert(entry.path.as_str()) {
                return Err(Error::Other(format!(
                    "duplicate album reference path: {}",
                    entry.path
                )));
            }
            validate_text(&entry.path, "reference path")?;
            validate_text(&entry.keeper, "keeper path")?;
            if let Some(journal) = &entry.source_journal {
                validate_text(journal, "source journal")?;
            }
            validate_metadata_text(&entry.metadata)?;
        }
        Ok(())
    }

    /// Inserts or replaces one entry by stable id (or virtual path) after
    /// validating the resulting manifest as a whole.
    pub fn upsert_entry(&mut self, entry: AlbumReferenceEntry) -> Result<()> {
        let mut next = self.clone();
        if let Some(position) = next
            .entries
            .iter()
            .position(|existing| existing.id == entry.id || existing.path == entry.path)
        {
            next.entries[position] = entry;
        } else {
            next.entries.push(entry);
        }
        next.validate()?;
        *self = next;
        Ok(())
    }

    pub fn remove_id(&mut self, id: &[u8; 16]) -> Option<AlbumReferenceEntry> {
        let position = self.entries.iter().position(|entry| entry.id == *id)?;
        Some(self.entries.remove(position))
    }

    pub fn remove_path(&mut self, path: &str) -> Option<AlbumReferenceEntry> {
        let position = self.entries.iter().position(|entry| entry.path == path)?;
        Some(self.entries.remove(position))
    }

    /// Diagnostic JSON view; never used as the on-disk format. The CLI can use
    /// this for human inspection while runtime reads/writes stay binary.
    pub fn debug_json(&self) -> Result<String> {
        use serde_json::json;
        let refs: Vec<serde_json::Value> = self
            .entries
            .iter()
            .map(|entry| {
                json!({
                    "id": entry.id_hex(),
                    "path": entry.path,
                    "keeper": entry.keeper,
                    "identity": {
                        "kind": match entry.identity.kind {
                            ReferenceIdentityKind::Fingerprint => "fingerprint",
                            ReferenceIdentityKind::Pcm => "pcm",
                        },
                        "algorithm": match entry.identity.algorithm {
                            ReferenceIdentityAlgorithm::SlimFingerprintV1 => "v1vid-slim-fp-v1",
                            ReferenceIdentityAlgorithm::SlimPcmV1 => "v1vid-slim-pcm-v1",
                        },
                        "value": hex(&entry.identity.value),
                        "duration_ms": entry.identity.duration_ms,
                    },
                    "metadata": {
                        "title": entry.metadata.title,
                        "artist": entry.metadata.artist,
                        "album": entry.metadata.album,
                        "album_artist": entry.metadata.album_artist,
                        "track_no": entry.metadata.track_no,
                        "disc_no": entry.metadata.disc_no,
                        "year": entry.metadata.year,
                        "genre": entry.metadata.genre,
                        "codec": entry.metadata.codec,
                        "cover_path": entry.metadata.cover_path,
                    },
                    "created_at": entry.created_at,
                    "source_journal": entry.source_journal,
                })
            })
            .collect();
        serde_json::to_string_pretty(&json!({
            "format": ALBUM_REFS_FORMAT,
            "version": ALBUM_REFS_VERSION,
            "updated_at": self.updated_at,
            "refs": refs,
        }))
        .map_err(|error| Error::Other(format!("encode album reference debug JSON: {error}")))
    }

    /// Encode deterministic v1 bytes (sorted entries/strings, zeroed reserved
    /// fields, checksum over the full file with the checksum field zeroed).
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let mut entries = self.entries.clone();
        entries.sort_by(|left, right| {
            left.path
                .as_bytes()
                .cmp(right.path.as_bytes())
                .then_with(|| left.id.cmp(&right.id))
        });

        let mut strings: BTreeSet<String> = BTreeSet::new();
        for entry in &entries {
            for value in [
                Some(entry.path.as_str()),
                Some(entry.keeper.as_str()),
                Some(entry.metadata.title.as_str()),
                Some(entry.metadata.artist.as_str()),
                Some(entry.metadata.album.as_str()),
                entry.metadata.album_artist.as_deref(),
                entry.metadata.genre.as_deref(),
                entry.metadata.codec.as_deref(),
                entry.metadata.cover_path.as_deref(),
                entry.source_journal.as_deref(),
            ]
            .into_iter()
            .flatten()
            {
                if value.len() > MAX_STRING_BYTES {
                    return Err(Error::Other(format!(
                        "album reference string exceeds {} bytes",
                        MAX_STRING_BYTES
                    )));
                }
                strings.insert(value.to_owned());
            }
        }
        let strings: Vec<String> = strings.into_iter().collect();
        if strings.len() > u32::MAX as usize {
            return Err(Error::Other("too many album reference strings".into()));
        }
        let mut string_indices: HashMap<String, u32> = HashMap::with_capacity(strings.len());
        let mut blob = Vec::new();
        let mut table = Vec::new();
        for (index, value) in strings.iter().enumerate() {
            string_indices.insert(value.clone(), index as u32);
            let len = value.len() as u32;
            let offset = blob.len() as u32;
            table.push((offset, len));
            blob.extend_from_slice(value.as_bytes());
        }
        let table_bytes = table
            .len()
            .checked_mul(8)
            .ok_or_else(|| Error::Other("album reference string table overflow".into()))?;
        let records_bytes = entries
            .len()
            .checked_mul(REFERENCE_RECORD_SIZE)
            .ok_or_else(|| Error::Other("album reference record table overflow".into()))?;
        let payload_len = table_bytes
            .checked_add(records_bytes)
            .and_then(|value| value.checked_add(blob.len()))
            .ok_or_else(|| Error::Other("album reference payload overflow".into()))?;
        let total_len = ALBUM_REFS_HEADER_LEN
            .checked_add(payload_len)
            .ok_or_else(|| Error::Other("album reference file overflow".into()))?;
        if total_len > MAX_MANIFEST_BYTES {
            return Err(Error::Other(format!(
                "album reference manifest too large: {total_len} > {MAX_MANIFEST_BYTES}"
            )));
        }

        let mut bytes = vec![0u8; ALBUM_REFS_HEADER_LEN];
        bytes[0..4].copy_from_slice(&ALBUM_REFS_MAGIC);
        bytes[4..6].copy_from_slice(&ALBUM_REFS_VERSION.to_le_bytes());
        bytes[6..8].copy_from_slice(&0u16.to_le_bytes());
        bytes[8..12].copy_from_slice(&(ALBUM_REFS_HEADER_LEN as u32).to_le_bytes());
        bytes[12..16].copy_from_slice(&(payload_len as u32).to_le_bytes());
        bytes[16..20].copy_from_slice(&(entries.len() as u32).to_le_bytes());
        bytes[20..24].copy_from_slice(&(strings.len() as u32).to_le_bytes());
        bytes[24..28].copy_from_slice(&(blob.len() as u32).to_le_bytes());
        bytes[28..32].copy_from_slice(&(REFERENCE_RECORD_SIZE as u32).to_le_bytes());
        bytes[32..40].copy_from_slice(&self.updated_at.to_le_bytes());
        // checksum [40..72] stays zero until the end; reserved [72..80] zero.

        for (offset, len) in &table {
            bytes.extend_from_slice(&offset.to_le_bytes());
            bytes.extend_from_slice(&len.to_le_bytes());
        }
        for entry in &entries {
            let id_index = |value: &str| -> u32 {
                string_indices
                    .get(value)
                    .copied()
                    .expect("required string interned")
            };
            let option_index = |value: Option<&str>| -> u32 {
                value
                    .and_then(|value| string_indices.get(value).copied())
                    .unwrap_or(NONE_STRING)
            };
            let record_start = bytes.len();
            bytes.extend_from_slice(&entry.id);
            bytes.extend_from_slice(&id_index(&entry.path).to_le_bytes());
            bytes.extend_from_slice(&id_index(&entry.keeper).to_le_bytes());
            bytes.push(entry.identity.kind.as_u8());
            bytes.extend_from_slice(&entry.identity.algorithm.id().to_le_bytes());
            bytes.push(0); // reserved0
            bytes.extend_from_slice(&entry.identity.value);
            bytes.extend_from_slice(&entry.identity.duration_ms.to_le_bytes());
            bytes.extend_from_slice(&entry.created_at.to_le_bytes());
            bytes.extend_from_slice(&option_index(entry.source_journal.as_deref()).to_le_bytes());
            bytes.extend_from_slice(&id_index(&entry.metadata.title).to_le_bytes());
            bytes.extend_from_slice(&id_index(&entry.metadata.artist).to_le_bytes());
            bytes.extend_from_slice(&id_index(&entry.metadata.album).to_le_bytes());
            bytes.extend_from_slice(
                &option_index(entry.metadata.album_artist.as_deref()).to_le_bytes(),
            );
            bytes.extend_from_slice(&option_index(entry.metadata.genre.as_deref()).to_le_bytes());
            bytes.extend_from_slice(&option_index(entry.metadata.codec.as_deref()).to_le_bytes());
            bytes.extend_from_slice(
                &option_index(entry.metadata.cover_path.as_deref()).to_le_bytes(),
            );
            let mut flags = 0u32;
            if entry.metadata.track_no.is_some() {
                flags |= FLAG_TRACK_NO;
            }
            if entry.metadata.disc_no.is_some() {
                flags |= FLAG_DISC_NO;
            }
            if entry.metadata.year.is_some() {
                flags |= FLAG_YEAR;
            }
            bytes.extend_from_slice(&flags.to_le_bytes());
            bytes.extend_from_slice(&entry.metadata.track_no.unwrap_or(0).to_le_bytes());
            bytes.extend_from_slice(&entry.metadata.disc_no.unwrap_or(0).to_le_bytes());
            bytes.extend_from_slice(&entry.metadata.year.unwrap_or(0).to_le_bytes());
            debug_assert_eq!(bytes.len() - record_start, REFERENCE_RECORD_SIZE);
        }
        bytes.extend_from_slice(&blob);
        debug_assert_eq!(bytes.len(), total_len);

        let checksum = checksum_with_zeroed_field(&bytes)?;
        bytes[40..72].copy_from_slice(&checksum);
        Ok(bytes)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > MAX_MANIFEST_BYTES {
            return Err(Error::Other(format!(
                "album reference manifest too large: {} > {}",
                bytes.len(),
                MAX_MANIFEST_BYTES
            )));
        }
        if bytes.len() < ALBUM_REFS_HEADER_LEN {
            return Err(Error::Other("album reference manifest is truncated".into()));
        }
        if bytes[0..4] != ALBUM_REFS_MAGIC {
            return Err(Error::Other(
                "album reference manifest magic mismatch".into(),
            ));
        }
        let version = read_u16(bytes, 4)?;
        if version != ALBUM_REFS_VERSION {
            return Err(Error::Other(format!(
                "unsupported album reference manifest version: {version}"
            )));
        }
        let flags = read_u16(bytes, 6)?;
        if flags != 0 {
            return Err(Error::Other(format!(
                "unsupported album reference manifest flags: {flags:#x}"
            )));
        }
        let header_len = read_u32(bytes, 8)? as usize;
        if header_len != ALBUM_REFS_HEADER_LEN {
            return Err(Error::Other(format!(
                "unsupported album reference manifest header length: {header_len}"
            )));
        }
        let payload_len = read_u32(bytes, 12)? as usize;
        if ALBUM_REFS_HEADER_LEN.checked_add(payload_len) != Some(bytes.len()) {
            return Err(Error::Other(
                "album reference manifest payload length mismatch".into(),
            ));
        }
        if bytes[72..80].iter().any(|byte| *byte != 0) {
            return Err(Error::Other(
                "album reference manifest reserved header bytes are not zero".into(),
            ));
        }
        let expected = checksum_with_zeroed_field(bytes)?;
        if bytes[40..72] != expected {
            return Err(Error::Other(
                "album reference manifest checksum mismatch".into(),
            ));
        }

        let ref_count = read_u32(bytes, 16)? as usize;
        let string_count = read_u32(bytes, 20)? as usize;
        let blob_len = read_u32(bytes, 24)? as usize;
        let record_size = read_u32(bytes, 28)? as usize;
        if ref_count > MAX_REFERENCES {
            return Err(Error::Other(format!(
                "album reference manifest has too many references: {ref_count}"
            )));
        }
        if record_size != REFERENCE_RECORD_SIZE {
            return Err(Error::Other(format!(
                "unsupported album reference record size: {record_size}"
            )));
        }
        let table_len = string_count
            .checked_mul(8)
            .ok_or_else(|| Error::Other("album reference string table overflow".into()))?;
        let records_len = ref_count
            .checked_mul(REFERENCE_RECORD_SIZE)
            .ok_or_else(|| Error::Other("album reference record table overflow".into()))?;
        let sections_len = table_len
            .checked_add(records_len)
            .and_then(|value| value.checked_add(blob_len))
            .ok_or_else(|| Error::Other("album reference payload overflow".into()))?;
        if sections_len != payload_len {
            return Err(Error::Other(
                "album reference manifest payload section lengths mismatch".into(),
            ));
        }
        if blob_len > MAX_MANIFEST_BYTES || string_count > MAX_MANIFEST_BYTES / 2 {
            return Err(Error::Other(
                "album reference string table exceeds bounds".into(),
            ));
        }

        let table_start = ALBUM_REFS_HEADER_LEN;
        let records_start = table_start
            .checked_add(table_len)
            .ok_or_else(|| Error::Other("album reference offsets overflow".into()))?;
        let blob_start = records_start
            .checked_add(records_len)
            .ok_or_else(|| Error::Other("album reference offsets overflow".into()))?;
        let blob_end = blob_start
            .checked_add(blob_len)
            .ok_or_else(|| Error::Other("album reference offsets overflow".into()))?;
        if blob_end != bytes.len() {
            return Err(Error::Other(
                "album reference string blob is out of bounds".into(),
            ));
        }
        let blob = &bytes[blob_start..blob_end];
        let mut strings: Vec<&str> = Vec::with_capacity(string_count);
        let mut expected_offset = 0usize;
        for index in 0..string_count {
            let entry_offset = table_start + index * 8;
            let offset = read_u32(bytes, entry_offset)? as usize;
            let len = read_u32(bytes, entry_offset + 4)? as usize;
            if offset != expected_offset || len > MAX_STRING_BYTES {
                return Err(Error::Other(
                    "album reference string table ranges are invalid".into(),
                ));
            }
            let end = offset
                .checked_add(len)
                .ok_or_else(|| Error::Other("album reference string range overflow".into()))?;
            if end > blob_len {
                return Err(Error::Other(
                    "album reference string range is out of bounds".into(),
                ));
            }
            let text = std::str::from_utf8(&blob[offset..end])
                .map_err(|_| Error::Other("album reference string is not UTF-8".into()))?;
            if text.contains('\0') {
                return Err(Error::Other("album reference string contains NUL".into()));
            }
            strings.push(text);
            expected_offset = end;
        }
        if expected_offset != blob_len {
            return Err(Error::Other(
                "album reference string blob has trailing bytes".into(),
            ));
        }
        let string_at = |index: u32, field: &str| -> Result<&str> {
            if index == NONE_STRING {
                return Err(Error::Other(format!(
                    "album reference {field} is unexpectedly missing"
                )));
            }
            strings
                .get(index as usize)
                .copied()
                .ok_or_else(|| Error::Other(format!("album reference invalid {field} index")))
        };
        let optional_string_at = |index: u32| -> Result<Option<String>> {
            if index == NONE_STRING {
                return Ok(None);
            }
            strings
                .get(index as usize)
                .map(|value| Some((*value).to_owned()))
                .ok_or_else(|| Error::Other("album reference invalid optional string index".into()))
        };

        let mut entries = Vec::with_capacity(ref_count);
        for index in 0..ref_count {
            let record_start = records_start + index * REFERENCE_RECORD_SIZE;
            let record = &bytes[record_start..record_start + REFERENCE_RECORD_SIZE];
            let mut id = [0u8; 16];
            id.copy_from_slice(&record[0..16]);
            let path = string_at(read_u32(record, 16)?, "path")?.to_owned();
            let keeper = string_at(read_u32(record, 20)?, "keeper")?.to_owned();
            let kind = ReferenceIdentityKind::from_u8(record[24])?;
            let algorithm = ReferenceIdentityAlgorithm::from_id(read_u16(record, 25)?)?;
            if record[27] != 0 {
                return Err(Error::Other(
                    "album reference record reserved byte is not zero".into(),
                ));
            }
            let mut value = [0u8; 32];
            value.copy_from_slice(&record[28..60]);
            let duration_ms = read_u64(record, 60)?;
            let identity = ReferenceIdentity {
                kind,
                algorithm,
                value,
                duration_ms,
            };
            let created_at = read_i64(record, 68)?;
            let source_journal = optional_string_at(read_u32(record, 76)?)?;
            let metadata = ReferenceMetadata {
                title: string_at(read_u32(record, 80)?, "title")?.to_owned(),
                artist: string_at(read_u32(record, 84)?, "artist")?.to_owned(),
                album: string_at(read_u32(record, 88)?, "album")?.to_owned(),
                album_artist: optional_string_at(read_u32(record, 92)?)?,
                genre: optional_string_at(read_u32(record, 96)?)?,
                codec: optional_string_at(read_u32(record, 100)?)?,
                cover_path: optional_string_at(read_u32(record, 104)?)?,
                track_no: None,
                disc_no: None,
                year: None,
            };
            let flags = read_u32(record, 108)?;
            if flags & !KNOWN_FLAGS != 0 {
                return Err(Error::Other(
                    "album reference metadata has unknown flags".into(),
                ));
            }
            let track_no = read_u32(record, 112)?;
            let disc_no = read_u32(record, 116)?;
            let year = read_i32(record, 120)?;
            let metadata = ReferenceMetadata {
                track_no: (flags & FLAG_TRACK_NO != 0).then_some(track_no),
                disc_no: (flags & FLAG_DISC_NO != 0).then_some(disc_no),
                year: (flags & FLAG_YEAR != 0).then_some(year),
                ..metadata
            };
            if (flags & FLAG_TRACK_NO == 0 && track_no != 0)
                || (flags & FLAG_DISC_NO == 0 && disc_no != 0)
                || (flags & FLAG_YEAR == 0 && year != 0)
            {
                return Err(Error::Other(
                    "album reference optional metadata has non-zero sentinel value".into(),
                ));
            }
            entries.push(AlbumReferenceEntry {
                id,
                path,
                keeper,
                identity,
                metadata,
                created_at,
                source_journal,
            });
        }
        let manifest = Self {
            updated_at: read_i64(bytes, 32)?,
            entries,
        };
        manifest.validate()?;
        Ok(manifest)
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn checksum_with_zeroed_field(bytes: &[u8]) -> Result<[u8; 32]> {
    let mut context = Context::new(&SHA256);
    let before = bytes
        .get(..40)
        .ok_or_else(|| Error::Other("album reference checksum header truncated".into()))?;
    let after = bytes
        .get(72..)
        .ok_or_else(|| Error::Other("album reference checksum header truncated".into()))?;
    context.update(before);
    context.update(&[0u8; 32]);
    context.update(after);
    let digest = context.finish();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_ref());
    Ok(out)
}

fn validate_text(text: &str, field: &str) -> Result<()> {
    if text.len() > MAX_STRING_BYTES {
        return Err(Error::Other(format!(
            "album reference {field} exceeds {MAX_STRING_BYTES} bytes"
        )));
    }
    if text.contains('\0') {
        return Err(Error::Other(format!(
            "album reference {field} contains NUL"
        )));
    }
    Ok(())
}

fn validate_metadata_text(metadata: &ReferenceMetadata) -> Result<()> {
    validate_text(&metadata.title, "title")?;
    validate_text(&metadata.artist, "artist")?;
    validate_text(&metadata.album, "album")?;
    for (value, field) in [
        (metadata.album_artist.as_deref(), "album_artist"),
        (metadata.genre.as_deref(), "genre"),
        (metadata.codec.as_deref(), "codec"),
        (metadata.cover_path.as_deref(), "cover_path"),
    ] {
        if let Some(value) = value {
            validate_text(value, field)?;
        }
    }
    Ok(())
}

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16> {
    let slice = bytes
        .get(offset..offset + 2)
        .ok_or_else(|| Error::Other("album reference binary field out of bounds".into()))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32> {
    let slice = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| Error::Other("album reference binary field out of bounds".into()))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_i32(bytes: &[u8], offset: usize) -> Result<i32> {
    Ok(read_u32(bytes, offset)? as i32)
}

fn read_u64(bytes: &[u8], offset: usize) -> Result<u64> {
    let slice = bytes
        .get(offset..offset + 8)
        .ok_or_else(|| Error::Other("album reference binary field out of bounds".into()))?;
    Ok(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn read_i64(bytes: &[u8], offset: usize) -> Result<i64> {
    Ok(read_u64(bytes, offset)? as i64)
}

pub fn manifest_path(album_dir: &Path) -> PathBuf {
    album_dir.join(ALBUM_REFS_FILE_NAME)
}

/// Reads raw manifest bytes without decoding, rejecting symlinks/non-regular
/// files and enforcing the size bound. `Ok(None)` means the file is absent.
pub(crate) fn read_manifest_raw(path: &Path) -> Result<Option<Vec<u8>>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(Error::Other(format!(
                "无法读取专辑引用清单状态 {}：{error}",
                path.display()
            )));
        }
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(Error::Other(format!(
            "专辑引用清单不是普通文件：{}",
            path.display()
        )));
    }
    if metadata.len() > MAX_MANIFEST_BYTES as u64 {
        return Err(Error::Other(format!(
            "专辑引用清单超过 {} 字节上限：{}",
            MAX_MANIFEST_BYTES,
            path.display()
        )));
    }
    let bytes = fs::read(path).map_err(|error| {
        Error::Other(format!("读取专辑引用清单失败 {}：{error}", path.display()))
    })?;
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(Error::Other(format!(
            "专辑引用清单超过 {} 字节上限：{}",
            MAX_MANIFEST_BYTES,
            path.display()
        )));
    }
    Ok(Some(bytes))
}

pub fn read_manifest(path: &Path) -> Result<AlbumReferenceManifest> {
    let bytes = read_manifest_raw(path)?
        .ok_or_else(|| Error::Other(format!("专辑引用清单不存在：{}", path.display())))?;
    AlbumReferenceManifest::from_bytes(&bytes)
}

/// Writes arbitrary already-encoded manifest bytes atomically to `path`.
pub(crate) fn write_manifest_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(Error::Other(format!(
            "专辑引用清单超过 {} 字节上限",
            MAX_MANIFEST_BYTES
        )));
    }
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => {
            return Err(Error::Other(format!(
                "专辑引用清单路径不是普通文件：{}",
                path.display()
            )));
        }
        Ok(metadata) if metadata.len() > MAX_MANIFEST_BYTES as u64 => {
            return Err(Error::Other(format!(
                "已有专辑引用清单超过 {} 字节上限：{}",
                MAX_MANIFEST_BYTES,
                path.display()
            )));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(Error::Other(format!(
                "无法检查专辑引用清单状态 {}：{error}",
                path.display()
            )));
        }
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    if !parent.is_dir() {
        return Err(Error::Other(format!(
            "专辑目录不存在：{}",
            parent.display()
        )));
    }
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("album-refs.bin");
    let temp = parent.join(format!(".{name}.{}.v1vid-ref-tmp", std::process::id()));
    let _ = fs::remove_file(&temp);
    {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt as _;
            // FILE_ATTRIBUTE_HIDDEN (0x2) for the temporary sibling; the final
            // manifest is also hidden via the dot-name equivalent.
            options.attributes(2);
        }
        let mut file = options
            .open(&temp)
            .map_err(|error| Error::Other(format!("创建专辑引用清单临时文件失败：{error}")))?;
        file.write_all(bytes).map_err(|error| {
            let _ = fs::remove_file(&temp);
            Error::Other(format!("写入专辑引用清单临时文件失败：{error}"))
        })?;
        file.sync_all().map_err(|error| {
            let _ = fs::remove_file(&temp);
            Error::Other(format!("同步专辑引用清单临时文件失败：{error}"))
        })?;
        if let Ok(metadata) = fs::metadata(path) {
            let _ = fs::set_permissions(&temp, metadata.permissions());
        }
    }
    if let Err(error) = replace_file(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(Error::Other(format!(
            "替换专辑引用清单失败 {}：{error}",
            path.display()
        )));
    }
    fsync_dir(parent).map_err(|error| {
        Error::Other(format!(
            "同步专辑引用清单目录失败 {}：{error}",
            parent.display()
        ))
    })?;
    Ok(())
}

pub fn write_manifest(path: &Path, manifest: &AlbumReferenceManifest) -> Result<()> {
    let bytes = manifest.to_bytes()?;
    write_manifest_bytes_atomic(path, &bytes)
}

/// Removes an existing manifest regular file. Never follows symlinks.
#[allow(dead_code)] // Used by R2 journal recovery; exercised directly by R1 tests.
pub(crate) fn remove_manifest_file(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_file() {
                return Err(Error::Other(format!(
                    "专辑引用清单不是普通文件：{}",
                    path.display()
                )));
            }
            fs::remove_file(path).map_err(|error| {
                Error::Other(format!("删除专辑引用清单失败 {}：{error}", path.display()))
            })?;
            if let Some(parent) = path.parent() {
                let _ = fsync_dir(parent);
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Error::Other(format!(
            "读取专辑引用清单状态失败 {}：{error}",
            path.display()
        ))),
    }
}
