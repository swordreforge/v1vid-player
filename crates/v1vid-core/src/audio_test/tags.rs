//! Shared strict validation of trailing APEv2 / ID3v1 tags on audio-test
//! containers (WavPack, Monkey's Audio and True Audio).

use std::io::{Read, Seek, SeekFrom};

use super::error::{AudioTestError, ErrorCode, Result};
use super::identity::OpenFile;

const APE_HEADER_MAGIC: &[u8; 8] = b"APETAGEX";

/// Returns the byte offset where a valid trailing APEv2/ID3v1 tag starts,
/// or `None` when the file does not end with a recognized tag.
///
/// The APEv2 header is optional; the footer-declared size is checked against
/// both header-present and headerless layouts. Malformed footer sizes are
/// rejected instead of being treated as untagged audio bytes.
pub(super) fn trailing_tag_start(open_file: &mut OpenFile, file_len: u64) -> Result<Option<u64>> {
    let mut tag_end = file_len;
    let mut has_id3v1 = false;
    if file_len >= 128 {
        let mut id3v1 = [0u8; 3];
        read_at(open_file, file_len - 128, &mut id3v1)?;
        if &id3v1 == b"TAG" {
            tag_end -= 128;
            has_id3v1 = true;
        }
    }
    if tag_end >= 32 {
        let mut footer = [0u8; 32];
        read_at(open_file, tag_end - 32, &mut footer)?;
        if &footer[..8] == APE_HEADER_MAGIC {
            let size = u64::from(u32::from_le_bytes(footer[12..16].try_into().unwrap()));
            if size < 32 {
                return Err(AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    "APEv2 tag size is below its footer length",
                ));
            }
            if let Some(with_header_start) = tag_end
                .checked_sub(32)
                .and_then(|start| start.checked_sub(size))
            {
                let mut magic = [0u8; 8];
                read_at(open_file, with_header_start, &mut magic)?;
                if &magic == APE_HEADER_MAGIC {
                    return Ok(Some(with_header_start));
                }
            }
            let headerless_start = tag_end.checked_sub(size).ok_or_else(|| {
                AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    "APEv2 tag size runs before the start of the file",
                )
            })?;
            return Ok(Some(headerless_start));
        }
    }
    if has_id3v1 {
        return Ok(Some(tag_end));
    }
    Ok(None)
}

/// Requires bytes from `offset` to end-of-file to be exactly a valid trailing
/// tag (or nothing at all when `offset == file_len`).
pub(super) fn validate_trailing_tags(
    open_file: &mut OpenFile,
    offset: u64,
    file_len: u64,
) -> Result<()> {
    if offset == file_len {
        return Ok(());
    }
    if offset > file_len {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "container payload extends past end of file",
        ));
    }
    match trailing_tag_start(open_file, file_len)? {
        Some(start) if start == offset => Ok(()),
        Some(start) if start > offset => Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            format!(
                "unexpected {} bytes between container payload and trailing tag",
                start - offset
            ),
        )),
        Some(_) => Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "trailing tag overlaps container payload",
        )),
        None => Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "unexpected data after container payload",
        )),
    }
}

fn read_at(open_file: &mut OpenFile, offset: u64, buffer: &mut [u8]) -> Result<()> {
    open_file.file_mut().seek(SeekFrom::Start(offset))?;
    open_file.file_mut().read_exact(buffer).map_err(|error| {
        if error.kind() == std::io::ErrorKind::UnexpectedEof {
            AudioTestError::new(ErrorCode::Truncated, "file truncated while reading tag")
        } else {
            error.into()
        }
    })
}
