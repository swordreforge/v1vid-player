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

use crate::error::Result;

pub(crate) fn open(path: &Path) -> Result<Mmap> {
    let file = File::open(path)?;
    // SAFETY: the mapping is read-only. The player never writes to or
    // truncates its own library files; a concurrent truncation by another
    // process would fault this process on access (SIGBUS), which is a
    // crash, not a Rust aliasing or memory-safety violation.
    let map = unsafe { Mmap::map(&file)? };
    Ok(map)
}
