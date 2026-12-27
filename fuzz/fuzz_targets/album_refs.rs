//! Album reference binary manifests: hostile bytes must never panic/OOM.
//!
//! Valid manifests must round-trip deterministically, and field/string/path/
//! checksum validation runs before the manifest is accepted.

#![no_main]

use libfuzzer_sys::fuzz_target;
use v1vid_core::references::AlbumReferenceManifest;

fuzz_target!(|data: &[u8]| {
    if let Ok(manifest) = AlbumReferenceManifest::from_bytes(data) {
        let encoded = manifest.to_bytes().expect("accepted manifest encodes");
        let decoded = AlbumReferenceManifest::from_bytes(&encoded)
            .expect("canonical manifest bytes decode");
        assert_eq!(manifest, decoded);
        assert_eq!(
            decoded.to_bytes().expect("re-encode canonical bytes"),
            encoded
        );
    }
});
