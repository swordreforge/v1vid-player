//! Read-only file identity and snapshot helpers for the audio-test layer.

use std::fs::{self, File, Metadata};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use ring::digest::{Context, SHA256};

use super::error::{AudioTestError, ErrorCode, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileIdentity {
    pub volume: u64,
    pub file: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSnapshot {
    pub identity: FileIdentity,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub link_count: u32,
}

#[derive(Debug)]
pub struct OpenFile {
    path: PathBuf,
    file: File,
    snapshot: FileSnapshot,
}

impl OpenFile {
    pub fn open_read_only(path: &Path) -> Result<Self> {
        ensure_regular_non_reparse(path)?;
        let file = File::open(path)?;
        let snapshot = snapshot_from_file(&file)?;
        Ok(Self {
            path: path.to_path_buf(),
            file,
            snapshot,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn snapshot(&self) -> &FileSnapshot {
        &self.snapshot
    }

    pub fn file(&self) -> &File {
        &self.file
    }

    pub fn file_mut(&mut self) -> &mut File {
        &mut self.file
    }

    /// Checks that the open handle still has the original identity/version.
    pub fn verify_handle_unchanged(&self) -> Result<()> {
        let current = snapshot_from_file(&self.file)?;
        if current != self.snapshot {
            return Err(AudioTestError::new(
                ErrorCode::FileChanged,
                format!("open handle changed: {}", self.path.display()),
            ));
        }
        Ok(())
    }

    /// Checks that `path` still resolves to the original open file.
    pub fn verify_path_unchanged(&self) -> Result<()> {
        ensure_regular_non_reparse(&self.path)?;
        let reopened = File::open(&self.path)?;
        let current = snapshot_from_file(&reopened)?;
        if current != self.snapshot {
            return Err(AudioTestError::new(
                ErrorCode::FileChanged,
                format!("path changed since open: {}", self.path.display()),
            ));
        }
        Ok(())
    }

    /// Hashes through positional reads on the open handle without moving the
    /// shared seek position used by a streaming decoder clone.
    pub fn sha256(&self) -> Result<String> {
        let mut context = Context::new(&SHA256);
        let mut buffer = [0u8; 64 * 1024];
        let mut offset = 0u64;
        loop {
            let read = positional_read(&self.file, &mut buffer, offset)?;
            if read == 0 {
                break;
            }
            context.update(&buffer[..read]);
            offset += read as u64;
        }
        Ok(hex_digest(&context.finish()))
    }
}

#[cfg(unix)]
fn positional_read(file: &File, buffer: &mut [u8], offset: u64) -> std::io::Result<usize> {
    use std::os::unix::fs::FileExt;
    file.read_at(buffer, offset)
}

#[cfg(windows)]
fn positional_read(file: &File, buffer: &mut [u8], offset: u64) -> std::io::Result<usize> {
    use std::os::windows::fs::FileExt;
    file.seek_read(buffer, offset)
}

#[cfg(not(any(unix, windows)))]
fn positional_read(file: &File, buffer: &mut [u8], offset: u64) -> std::io::Result<usize> {
    use std::io::{Seek, SeekFrom};
    let mut clone = file.try_clone()?;
    clone.seek(SeekFrom::Start(offset))?;
    clone.read(buffer)
}

pub fn is_symlink_or_reparse(metadata: &Metadata) -> bool {
    metadata.file_type().is_symlink() || is_windows_reparse_point(metadata)
}

pub fn ensure_regular_non_reparse(path: &Path) -> Result<Metadata> {
    let metadata = fs::symlink_metadata(path)?;
    if is_symlink_or_reparse(&metadata) {
        return Err(AudioTestError::new(
            ErrorCode::SymlinkOrReparse,
            format!("path is a symlink/reparse point: {}", path.display()),
        ));
    }
    if !metadata.is_file() {
        return Err(AudioTestError::new(
            ErrorCode::NotRegularFile,
            format!("path is not a regular file: {}", path.display()),
        ));
    }
    Ok(metadata)
}

pub fn snapshot_from_file(file: &File) -> Result<FileSnapshot> {
    let metadata = file.metadata()?;
    let (identity, link_count) = platform_identity(file, &metadata)?;
    Ok(FileSnapshot {
        identity,
        size: metadata.len(),
        modified: metadata.modified().ok(),
        link_count,
    })
}

#[cfg(unix)]
fn platform_identity(_file: &File, metadata: &Metadata) -> Result<(FileIdentity, u32)> {
    use std::os::unix::fs::MetadataExt;
    Ok((
        FileIdentity {
            volume: metadata.dev(),
            file: metadata.ino(),
        },
        metadata.nlink().min(u64::from(u32::MAX)) as u32,
    ))
}

#[cfg(windows)]
fn platform_identity(file: &File, _metadata: &Metadata) -> Result<(FileIdentity, u32)> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };

    let mut info = unsafe { std::mem::zeroed::<BY_HANDLE_FILE_INFORMATION>() };
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }.map_err(
        |error| {
            AudioTestError::new(
                ErrorCode::IdentityUnavailable,
                format!("GetFileInformationByHandle failed: {error}"),
            )
        },
    )?;
    let file_index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Ok((
        FileIdentity {
            volume: u64::from(info.dwVolumeSerialNumber),
            file: file_index,
        },
        info.nNumberOfLinks,
    ))
}

#[cfg(not(any(unix, windows)))]
fn platform_identity(_file: &File, _metadata: &Metadata) -> Result<(FileIdentity, u32)> {
    Err(AudioTestError::new(
        ErrorCode::IdentityUnavailable,
        "file identity is not implemented on this platform",
    ))
}

#[cfg(windows)]
fn is_windows_reparse_point(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_windows_reparse_point(_metadata: &Metadata) -> bool {
    false
}

fn hex_digest(digest: &ring::digest::Digest) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(digest.as_ref().len() * 2);
    for &byte in digest.as_ref() {
        output.push(HEX[usize::from(byte >> 4)] as char);
        output.push(HEX[usize::from(byte & 0x0f)] as char);
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str) -> (PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!(
            "v1vid-audio-test-id-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&base).unwrap();
        let path = base.join("audio.bin");
        fs::write(&path, b"abcdef").unwrap();
        (base, path)
    }

    #[test]
    fn snapshot_identity_hash_and_change_detection() {
        let (base, path) = temp_file("change");
        let open = OpenFile::open_read_only(&path).unwrap();
        let snapshot = open.snapshot().clone();
        assert_eq!(snapshot.size, 6);
        assert_eq!(
            open.sha256().unwrap(),
            "bef57ec7f53a6d40beb640a780a639c83bc29ac8a9816f1fc6c5c6dcd93c4721"
        );
        open.verify_handle_unchanged().unwrap();
        open.verify_path_unchanged().unwrap();

        fs::write(&path, b"changed").unwrap();
        assert_eq!(
            open.verify_handle_unchanged().unwrap_err().code(),
            ErrorCode::FileChanged
        );
        assert_eq!(
            open.verify_path_unchanged().unwrap_err().code(),
            ErrorCode::FileChanged
        );

        fs::remove_file(&path).unwrap();
        assert_eq!(
            open.verify_path_unchanged().unwrap_err().code(),
            ErrorCode::NotFound
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rejects_directory_and_symlink() {
        let (base, _path) = temp_file("link");
        assert_eq!(
            OpenFile::open_read_only(&base).unwrap_err().code(),
            ErrorCode::NotRegularFile
        );
        #[cfg(unix)]
        {
            let link = base.join("link.bin");
            std::os::unix::fs::symlink(&_path, &link).unwrap();
            assert_eq!(
                OpenFile::open_read_only(&link).unwrap_err().code(),
                ErrorCode::SymlinkOrReparse
            );
        }
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn hardlink_count_is_visible() {
        let (base, path) = temp_file("hardlink");
        let link = base.join("hard.bin");
        fs::hard_link(&path, &link).unwrap();
        let open = OpenFile::open_read_only(&path).unwrap();
        assert_eq!(open.snapshot().link_count, 2);
        let _ = fs::remove_dir_all(&base);
    }
}
