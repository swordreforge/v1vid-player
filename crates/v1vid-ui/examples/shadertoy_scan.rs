//! Reports how Shadertoy-style GLSL files fare with our wrapper.
//!
//!     cargo run -p v1vid-ui --example shadertoy_scan -- <path>...
//!
//! Options (before or after the paths):
//!
//! * `--summary` only prints the totals and the most common failures.
//! * `--oracle` also runs `glslangValidator`, so a failure is marked as a naga
//!   gap (glslang accepts it), a shader error (both reject it), or `policy`
//!   (a declaration the runtime cannot bind is rejected on purpose).
//! * `--top N` lists N failure kinds instead of 10.
//!
//! The point is discovery, not a gate: run it over a directory of real
//! Shadertoy exports to see the support rate and the failure inventory, then
//! turn each distinct failure into a minimal case in `tests/shaders/`. The
//! original files stay out of the repository (most are not MIT), and the
//! synthetic case is what `cargo test` keeps covering.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// `// channels: 3d,2d` picks the channel dimensions, like the corpus does.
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

/// The first line of a compile error without its position, so failures with
/// the same cause group together: `Unknown function 'texture'`.
fn failure_kind(error: &str) -> String {
    let first = error.lines().next().unwrap_or("").trim();
    let mut text = first.strip_prefix("GLSL: ").unwrap_or(first).trim();

    for prefix in ["line ", "Common line "] {
        let Some(rest) = text.strip_prefix(prefix) else {
            continue;
        };
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let Some(after_line) = rest[digits..].strip_prefix(':') else {
            break;
        };
        let digits = after_line.bytes().take_while(u8::is_ascii_digit).count();
        let Some(after_column) = after_line[digits..].strip_prefix(':') else {
            break;
        };
        text = after_column.trim();
        break;
    }

    text.to_owned()
}

/// glslang cannot use our separate texture/sampler bindings, so it gets
/// combined sampler uniforms. Only the body is judged.
fn glslang_wrapper(source: &str, depths: &[u32; 4]) -> String {
    let body = source
        .lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            !trimmed.starts_with("#version") && !trimmed.starts_with("precision ")
        })
        .collect::<Vec<_>>()
        .join("\n");

    let mut channels = String::new();
    for (index, depth) in depths.iter().enumerate() {
        let texture = if *depth > 1 { "sampler3D" } else { "sampler2D" };
        channels.push_str(&format!("uniform {texture} iChannel{index};\n"));
    }

    // 320 es is the newest ES profile glslang takes here: it has the 3.1+
    // functions (textureGather, ...) that 300 es rejects, while still allowing
    // the precision qualifiers. Legacy `texture2D` calls are not available in
    // any ES 3.x profile; our prelude defines them, the oracle does not, so
    // such a shader can look like a shader error.
    format!(
        r#"#version 320 es
precision highp float;
layout(location = 0) out vec4 v1vid_color;
uniform vec3 iResolution;
uniform float iTime;
uniform float iTimeDelta;
uniform int iFrame;
uniform float iFrameRate;
uniform vec4 iDate;
uniform float iSampleRate;
uniform float iChannelTime[4];
uniform float iLevel;
uniform vec4 iMouse;
uniform vec4 iChannelResolution[4];
{channels}{body}
void main() {{
    vec4 result = vec4(0.0);
    mainImage(result, gl_FragCoord.xy);
    v1vid_color = result;
}}
"#
    )
}

/// `Ok` when glslang accepts the shader, `Err(first error)` when it does not.
fn glslang_accepts(source: &str, depths: &[u32; 4], path: &Path) -> Result<(), String> {
    let directory = std::env::temp_dir().join(format!("v1vid-scan-{}", std::process::id()));
    std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    let stem = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let file = directory.join(format!("{stem}.frag"));
    std::fs::write(&file, glslang_wrapper(source, depths)).map_err(|error| error.to_string())?;

    let output = Command::new("glslangValidator")
        .arg("-S")
        .arg("frag")
        .arg(&file)
        .stdin(Stdio::null())
        .output();
    let _ = std::fs::remove_file(&file);

    match output {
        Err(error) => Err(error.to_string()),
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => {
            let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&output.stderr));
            let first = text
                .lines()
                .find(|line| line.contains("ERROR:"))
                .unwrap_or_default()
                .trim()
                .to_owned();
            Err(first)
        }
    }
}

#[derive(Default)]
struct Options {
    summary_only: bool,
    oracle: bool,
    top: usize,
    paths: Vec<PathBuf>,
}

fn parse_args() -> Options {
    let mut options = Options {
        top: 10,
        ..Options::default()
    };
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--summary" => options.summary_only = true,
            "--oracle" => options.oracle = true,
            "--top" => {
                options.top = arguments
                    .next()
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(10);
            }
            other if other.starts_with("--") => {
                eprintln!("unknown option: {other}");
                std::process::exit(2);
            }
            path => options.paths.push(PathBuf::from(path)),
        }
    }
    if options.paths.is_empty() {
        eprintln!("usage: shadertoy_scan [--summary] [--oracle] [--top N] <file-or-directory>...");
        std::process::exit(2);
    }
    options
}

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

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Verdict {
    /// Our pipeline accepted it.
    Pass,
    /// We rejected a declaration the runtime cannot satisfy. glslang accepting
    /// it is intentional, so this is not a naga gap.
    Policy,
    /// Both we and glslang rejected it: the shader itself is wrong for this
    /// wrapper.
    ShaderError,
    /// glslang accepts it, we do not: a gap in the pipeline.
    Gap,
    /// No oracle run, or glslang is not installed.
    Unclassified,
}

impl Verdict {
    fn label(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Policy => "policy",
            Self::ShaderError => "shader",
            Self::Gap => "gap",
            Self::Unclassified => "unknown",
        }
    }
}

fn main() {
    let options = parse_args();
    let mut files = Vec::new();
    for path in &options.paths {
        collect(path, &mut files);
    }
    files.dedup();

    let oracle_available = options.oracle
        && Command::new("glslangValidator")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok();
    if options.oracle && !oracle_available {
        eprintln!("glslangValidator is not on PATH; failures stay unclassified");
    }

    let mut counts: BTreeMap<Verdict, usize> = BTreeMap::new();
    let mut kinds: BTreeMap<(Verdict, String), usize> = BTreeMap::new();

    for path in &files {
        let name = path.display();
        let source = match std::fs::read_to_string(path) {
            Ok(source) => source,
            Err(error) => {
                println!("SKIP {name}: {error}");
                continue;
            }
        };

        let depths = channel_depths(&source);
        let result = v1vid_ui::stage::shader::compile_with_depths(&source, &depths);

        let verdict = match &result {
            Ok(_) => Verdict::Pass,
            Err(error) if v1vid_ui::stage::shader::is_unsupported_declaration(error) => {
                Verdict::Policy
            }
            Err(_) if !oracle_available => Verdict::Unclassified,
            Err(_) => match glslang_accepts(&source, &depths, path) {
                Ok(()) => Verdict::Gap,
                Err(_) => Verdict::ShaderError,
            },
        };

        *counts.entry(verdict).or_default() += 1;

        match &result {
            Ok(wgsl) => {
                if !options.summary_only {
                    println!("PASS {name} ({} wgsl chars)", wgsl.len());
                }
            }
            Err(error) => {
                let kind = failure_kind(error);
                *kinds.entry((verdict, kind.clone())).or_default() += 1;
                if !options.summary_only {
                    println!("FAIL [{}] {name}: {kind}", verdict.label());
                }
            }
        }
    }

    let total = files.len();
    let passed = counts.get(&Verdict::Pass).copied().unwrap_or(0);
    let failed = total - passed;
    let gap = counts.get(&Verdict::Gap).copied().unwrap_or(0);
    let shader = counts.get(&Verdict::ShaderError).copied().unwrap_or(0);
    let policy = counts.get(&Verdict::Policy).copied().unwrap_or(0);
    let unknown = counts.get(&Verdict::Unclassified).copied().unwrap_or(0);

    println!();
    println!("scanned {total} files: {passed} compile, {failed} fail");
    if policy > 0 {
        println!("  {policy} rejected by design (declarations the pipeline cannot satisfy)");
    }
    if options.oracle {
        println!("  {gap} naga gaps, {shader} shader errors, {unknown} unclassified");
    }

    let mut ranked: Vec<((Verdict, String), usize)> = kinds.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    if !ranked.is_empty() {
        println!("most common failures:");
        for ((verdict, kind), count) in ranked.into_iter().take(options.top) {
            println!("  {count:4}x [{}] {kind}", verdict.label());
        }
    }
}
