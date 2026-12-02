//! Runs the shader corpus through the real Shadertoy wrapper.
//!
//! Each file starts with `// expect: pass` or `// expect: fail`, so naga's
//! limits are documented next to the shader that hits them. A shader that
//! changes outcome fails the test instead of silently drifting.

use std::fs;
use std::path::Path;

#[test]
fn the_shadertoy_corpus_matches_its_expectations() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/shaders");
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
        let result = v1vid_ui::stage::shader::compile(&source);
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();

        match (&result, expected_pass) {
            (Ok(_), true) => passing += 1,
            (Err(_), false) => failing += 1,
            (Ok(_), false) => {
                mismatches.push(format!("{name}: expected fail, but it compiles now"))
            }
            (Err(error), true) => {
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
    assert!(
        mismatches.is_empty(),
        "the corpus no longer matches its expectations:\n{}",
        mismatches.join("\n")
    );
}
