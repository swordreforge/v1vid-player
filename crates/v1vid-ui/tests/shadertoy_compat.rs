//! Runs the shader corpus through the real Shadertoy wrapper.
//!
//! Each file starts with `// expect: pass` or `// expect: fail`, so naga's
//! limits are documented next to the shader that hits them. A shader that
//! changes outcome fails the test instead of silently drifting.
//!
//! A shader that compiles is also fed back through naga's WGSL front-end: the
//! GLSL front-end can produce IR that validates but prints as WGSL wgpu
//! rejects, and that has happened with an `out` parameter whose component was
//! addressed.

use std::fs;
use std::path::Path;

use naga::valid::{Capabilities, ValidationFlags, Validator};

/// Channel dimensions from a `// channels:` header line: `3d` marks a volume
/// channel, anything else is a 2D image. `3d,2d` mixes them.
fn channel_depths(source: &str) -> [u32; 4] {
    let mut depths = [1; 4];
    for line in source.lines().take(4) {
        let Some(list) = line.trim().strip_prefix("// channels:") else {
            continue;
        };
        for (index, entry) in list.split(',').take(4).enumerate() {
            depths[index] = if entry.trim() == "3d" { 2 } else { 1 };
        }
    }
    depths
}

/// The last stage wgpu performs: the WGSL text has to parse and validate on
/// its own. Naga's GLSL front-end can emit invalid WGSL without noticing.
fn check_wgsl(wgsl: &str) -> Result<(), String> {
    let module = naga::front::wgsl::parse_str(wgsl).map_err(|error| error.to_string())?;
    Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .map_err(|error| error.to_string())?;

    Ok(())
}

#[test]
fn the_shadertoy_corpus_matches_its_expectations() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("shaders");
    let mut entries: Vec<_> = fs::read_dir(&dir)
        .expect("the corpus directory exists")
        .flatten()
        .map(|entry| entry.path())
        .collect();
    entries.sort();

    let mut passing = 0;
    let mut failing = 0;
    let mut mismatches = Vec::new();

    for path in entries {
        if path.extension().and_then(|extension| extension.to_str()) != Some("glsl") {
            continue;
        }

        let source = fs::read_to_string(&path).expect("the shader reads");
        let expected_pass = source
            .lines()
            .next()
            .is_some_and(|line| line.trim() == "// expect: pass");
        let result =
            v1vid_ui::stage::shader::compile_with_depths(&source, &channel_depths(&source));
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();

        let wgsl_error = result.as_ref().ok().and_then(|wgsl| check_wgsl(wgsl).err());

        match (&result, expected_pass, &wgsl_error) {
            (Ok(_), true, None) => passing += 1,
            (Err(_), false, _) => failing += 1,
            (Ok(_), true, Some(error)) => {
                mismatches.push(format!("{name}: generated WGSL is not valid: {error}"))
            }
            (Ok(_), false, _) => {
                mismatches.push(format!("{name}: expected fail, but it compiles now"))
            }
            (Err(error), true, _) => {
                let first = error.lines().next().unwrap_or_default();
                mismatches.push(format!("{name}: expected pass, but {first}"))
            }
        }

        if let Err(error) = &result {
            let first = error.lines().next().unwrap_or_default();
            println!("FAIL {name}: {first}");
        }
    }

    println!(
        "shadertoy corpus: {passing} compile, {failing} known failures, {} total",
        passing + failing
    );
    // A corpus that silently loses files still "passes"; the totals make that
    // visible. `1` known failure is the cube map, which has no data source.
    assert!(
        passing >= 30 && failing >= 1,
        "the corpus lost coverage: {passing} compile, {failing} known failures"
    );
    assert!(
        mismatches.is_empty(),
        "the corpus no longer matches its expectations:\n{}",
        mismatches.join("\n")
    );
}
