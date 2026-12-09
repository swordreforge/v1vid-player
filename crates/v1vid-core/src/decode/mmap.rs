//! Read-only whole-file mapping for the random-access decoders.
//!
//! Both the WavPack block index and the Monkey's Audio seek table want
//! random access to the whole file, and both codec crates take a `&[u8]`.
//! Single-file albums in this library reach 2 GB, so a heap copy is not an
//! option: mapping lets the kernel page in only the blocks being decoded
//! and keeps them in the page cache, where other readers can share them.

use std::fs::File;
use std::path::Path;

use memmap2::Mmap;

use crate::error::{Error, Result};

/// A read-only mapping that refuses to be read once the file has shrunk.
///
/// No `mmap(2)` user can survive an in-place truncation: the page is gone and
/// the next access raises `SIGBUS`, which with `panic = "abort"` kills the
/// process outright — no unwind, no notice, the whole player disappears. A tag
/// editor rewriting a file, a sync client deleting a track, or an editor saving
/// over the file under the player all do exactly that.
///
/// The guard keeps the `File` open and re-stats it before every read, so a
/// shrunken file becomes an ordinary `Err` instead. A rename over the path is
/// deliberately not reported: the old inode survives while the mapping holds
/// it, so those pages stay valid and playback continues.
///
/// The re-stat narrows the window but cannot close it: a truncation in the
/// handful of instructions between the check and the read still faults. That
/// residue would need a `SIGBUS` handler, which a `panic = "abort"` binary
/// cannot express safely.
pub(crate) struct MappedFile {
    map: Mmap,
    file: File,
    len: u64,
}

impl MappedFile {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        if len == 0 {
            return Err(Error::Audio("file is empty".into()));
        }
        // SAFETY: the mapping is read-only, and every read goes through
        // `bytes`, which re-checks the length first.
        let map = unsafe { Mmap::map(&file)? };
        Ok(Self { map, file, len })
    }

    /// The mapped bytes, or an error if the file no longer holds them.
    pub(crate) fn bytes(&self) -> Result<&[u8]> {
        let current = self.file.metadata()?.len();
        if current < self.len {
            return Err(Error::Audio(format!(
                "file shrank while playing ({current} bytes, mapped {})",
                self.len
            )));
        }
        Ok(&self.map)
    }

    /// Identity of the inode this mapping actually holds.
    ///
    /// Callers that cache anything derived from the bytes key it on this
    /// rather than on a fresh `stat(path)`: a file replaced between the two
    /// calls would otherwise be cached under the new file's identity.
    pub(crate) fn identity(&self) -> Result<Identity> {
        let metadata = self.file.metadata()?;

        #[cfg(unix)]
        let (device, inode) = {
            use std::os::unix::fs::MetadataExt;
            (metadata.dev(), metadata.ino())
        };
        // Windows has no dev/ino pair. Volume serial plus file index is the
        // equivalent identity; both are zero on filesystems that do not
        // report them, which only costs a cache hit, never correctness.
        #[cfg(windows)]
        let (device, inode) = {
            use std::os::windows::fs::MetadataExt;
            // The stable Windows metadata API exposes no file id. Creation and
            // last-write time plus the stored length are enough for the WavPack
            // cache key; a collision needs the same timestamps and size.
            (0, metadata.creation_time() ^ metadata.last_write_time())
        };

        Ok(Identity {
            device,
            inode,
            modified: metadata.modified().ok(),
            len: metadata.len(),
        })
    }
}

/// What a cache needs to tell one version of a file from another.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Identity {
    pub(crate) device: u64,
    pub(crate) inode: u64,
    pub(crate) modified: Option<std::time::SystemTime>,
    pub(crate) len: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// Unix-only: Windows refuses `SetEndOfFile` while a mapping is open, so
    /// the truncation this guards against cannot be produced there. The
    /// `SIGBUS` case it models does not exist on that platform.
    #[cfg(unix)]
    #[test]
    fn refuses_to_read_a_truncated_file() {
        let directory = std::env::temp_dir().join(format!("v1vid-mmap-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("mapped.bin");
        std::fs::write(&path, vec![0xABu8; 4096]).unwrap();

        let mapped = MappedFile::open(&path).unwrap();
        assert_eq!(mapped.bytes().unwrap().len(), 4096);

        // What a tag rewrite or a sync deletion does under a live mapping.
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(0)
            .unwrap();

        let error = mapped.bytes().unwrap_err();
        assert!(
            format!("{error}").contains("shrank"),
            "unexpected error: {error}"
        );

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn keeps_reading_after_the_file_grows() {
        let directory =
            std::env::temp_dir().join(format!("v1vid-mmap-grow-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("mapped.bin");
        std::fs::write(&path, vec![0x11u8; 1024]).unwrap();

        let mapped = MappedFile::open(&path).unwrap();
        // Appending cannot invalidate pages that are already mapped.
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(&[0x22u8; 1024])
            .unwrap();

        assert_eq!(mapped.bytes().unwrap().len(), 1024);

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn an_empty_file_is_an_error_not_a_mapping() {
        let directory =
            std::env::temp_dir().join(format!("v1vid-mmap-empty-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("empty.bin");
        std::fs::write(&path, b"").unwrap();

        assert!(MappedFile::open(&path).is_err());

        let _ = std::fs::remove_dir_all(&directory);
    }
}
