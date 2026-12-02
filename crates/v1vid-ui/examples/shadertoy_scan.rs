//! Reports whether Shadertoy-style GLSL files compile with our wrapper.
//!
//!     cargo run -p v1vid-ui --example shadertoy_scan -- <path>...

use std::path::{Path, PathBuf};

fn collect(path: &Path, out: &mut Vec<PathBuf>) {
    if path.is_dir() {
        let Ok(entries) = std::fs::read_dir(path) else {
            return;
        };
        let mut children: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        children.sort();
        for child in children {
            collect(&child, out);
        }
    } else if matches!(
        path.extension().and_then(|extension| extension.to_str()),
        Some("glsl" | "frag" | "txt")
    ) {
        out.push(path.to_path_buf());
    }
}

fn main() {
    let mut files = Vec::new();
    for arg in std::env::args().skip(1) {
        collect(Path::new(&arg), &mut files);
    }

    if files.is_empty() {
        eprintln!("usage: shadertoy_scan <file-or-directory>...");
        std::process::exit(2);
    }

    let mut passing = 0;
    for path in &files {
        let name = path.display();
        match std::fs::read_to_string(path) {
            Ok(source) => match v1vid_ui::stage::shader::compile(&source) {
                Ok(wgsl) => {
                    passing += 1;
                    println!("PASS {name} ({} wgsl chars)", wgsl.len());
                }
                Err(error) => {
                    let first = error.lines().next().unwrap_or_default();
                    println!("FAIL {name}: {first}");
                }
            },
            Err(error) => println!("SKIP {name}: {error}"),
        }
    }

    println!(
        "\n{} / {} compile ({:.0}%)",
        passing,
        files.len(),
        100.0 * passing as f32 / files.len() as f32
    );
}
