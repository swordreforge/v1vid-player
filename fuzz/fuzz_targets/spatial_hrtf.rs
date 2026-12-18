//! SOFA HRTF loader: hostile HDF5/SOFA headers, datasets and filter data.
//!
//! The loader rejects files over the size cap, non-`.sofa` names, missing
//! datasets, malformed filters and wrong receiver counts. `inspect_hrtf` runs
//! parsing, source-rate detection, directional interpolation and preparation
//! on arbitrary bytes.

#![no_main]

mod common;

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let path = common::write_temp("sofa", data);
    let _ = v1vid_core::spatial::inspect_hrtf(&path);
    let _ = std::fs::remove_file(&path);
});
