//! Stamps the build identity the settings page's 「关于」 section shows.
//!
//! The stamp is the moment of *this* build: the script deliberately reruns on
//! every `cargo build`, because the useful value is when the binary was made,
//! not when some source file last changed. Cargo only reruns a build script
//! when one of its watched paths changes, and a watched path that does not
//! exist always counts as changed, hence the sentinel below.
//!
//! The price is that the crate is rebuilt whenever it is asked for. That is
//! why the stamp lives in `v1vid-ui` rather than in `v1vid-core`: a rerun there
//! would invalidate every crate above it.

use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn main() {
    // There is no "always rerun" directive; a missing watched file is the
    // documented way to get one, and the file must never be created.
    println!("cargo:rerun-if-changed=v1vid-build-stamp-never-exists");

    let epoch = match std::env::var("SOURCE_DATE_EPOCH") {
        // A reproducible build pins the timestamp; the distribution's package
        // build is then reproducible too, which is the whole point of the var.
        Ok(value) => value.parse::<u64>().ok().unwrap_or_else(now),
        Err(_) => now(),
    };

    println!("cargo:rustc-env=V1VID_BUILD_EPOCH={epoch}");
    println!("cargo:rustc-env=V1VID_GIT_COMMIT={}", commit());
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_secs())
        .unwrap_or(0)
}

/// Short commit of the checkout, `unknown` when the build has no `.git` (a
/// release tarball) or no git, and marked when the tree was dirty so a local
/// build is never mistaken for the tagged commit.
fn commit() -> String {
    let Some(hash) = git(&["rev-parse", "--short=7", "HEAD"]) else {
        return "unknown".to_string();
    };

    // Untracked files are ignored: a working tree with a scratch note in it is
    // still the commit's code.
    let dirty = git(&["status", "--porcelain", "--untracked-files=no"])
        .is_some_and(|changes| !changes.is_empty());

    if dirty { format!("{hash}-dirty") } else { hash }
}

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }

    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}
