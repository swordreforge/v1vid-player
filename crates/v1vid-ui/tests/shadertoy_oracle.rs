//! Differential check of the shader corpus against `glslangValidator`.
//!
//! Our compiler is naga's GLSL front-end plus the rewrites in `stage/`. When a
//! shader fails there, it is useful to know whether the shader itself is wrong
//! or whether naga is missing something. glslang is an independent GLSL
//! compiler, so it is the oracle.
//!
//! Ignored by default because it shells out to `glslangValidator`:
//!
//! ```text
//! cargo test -p v1vid-ui --test shadertoy_oracle -- --ignored --nocapture
//! ```

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// glslang cannot use our separate `texture2D`/`sampler` bindings, so the
/// oracle gets the same uniforms as combined sampler uniforms. The shader body
/// is untouched: that is what is being judged.
fn glslang_wrapper(source: &str) -> String {
    let body = source
        .lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            !trimmed.starts_with("#version") && !trimmed.starts_with("precision ")
        })
        .collect::<Vec<_>>()
        .join("\n");

    format!(
        // 320 es has the ES 3.1 functions (textureGather, ...); 300 es
        // rejected them, which read as a bad shader instead of a gap.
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
uniform sampler2D iChannel0;
uniform sampler2D iChannel1;
uniform sampler2D iChannel2;
uniform sampler2D iChannel3;
{body}
void main() {{
    vec4 result = vec4(0.0);
    mainImage(result, gl_FragCoord.xy);
    v1vid_color = result;
}}
"#
    )
}

fn glslang_accepts(path: &Path, source: &str) -> Result<(), String> {
    let directory = std::env::temp_dir().join(format!("v1vid-glslang-{}", std::process::id()));
    fs::create_dir_all(&directory).unwrap();
    let file = directory.join(format!(
        "{}.frag",
        path.file_stem().unwrap_or_default().to_string_lossy()
    ));
    fs::write(&file, glslang_wrapper(source)).unwrap();

    let output = Command::new("glslangValidator")
        .arg("-S")
        .arg("frag")
        .arg(&file)
        .output()
        .map_err(|error| error.to_string());
    let _ = fs::remove_file(&file);

    match output {
        Err(error) => Err(error),
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => {
            let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&output.stderr));
            let first_error = text
                .lines()
                .find(|line| line.contains("ERROR:"))
                .unwrap_or_default()
                .to_string();
            Err(first_error)
        }
    }
}

#[test]
#[ignore = "needs glslangValidator on PATH"]
fn the_corpus_agrees_with_glslang() {
    if Command::new("glslangValidator")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("glslangValidator not found; skipping");
        return;
    }

    let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("shaders");
    let mut files: Vec<PathBuf> = fs::read_dir(&directory)
        .expect("the corpus directory exists")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("glsl"))
        .collect();
    files.sort();

    let mut agree = 0;
    let mut gaps = Vec::new();
    let mut lenient = Vec::new();

    for path in files {
        let source = fs::read_to_string(&path).expect("the shader reads");
        let result = v1vid_ui::stage::shader::compile(&source);
        let ours = result.is_ok();
        let policy = result
            .as_ref()
            .err()
            .is_some_and(|error| v1vid_ui::stage::shader::is_unsupported_declaration(error));
        let glslang = glslang_accepts(&path, &source);
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();

        // A declaration the runtime cannot bind is rejected on purpose;
        // glslang accepting it is not a naga gap.
        if policy {
            agree += 1;
            continue;
        }

        match (ours, glslang) {
            (true, Ok(())) | (false, Err(_)) => agree += 1,
            (true, Err(error)) => {
                let first = error.lines().next().unwrap_or_default();
                lenient.push(format!("{name}: we accept, glslang rejects: {first}"));
            }
            (false, Ok(())) => gaps.push(format!("{name}: glslang accepts, we reject")),
        }
    }

    for line in &gaps {
        println!("GAP {line}");
    }
    for line in &lenient {
        println!("LENIENT {line}");
    }
    println!(
        "oracle: {agree} agree, {} naga gaps, {} lenient",
        gaps.len(),
        lenient.len()
    );

    assert!(gaps.is_empty(), "shaders glslang accepts but we do not");
}
