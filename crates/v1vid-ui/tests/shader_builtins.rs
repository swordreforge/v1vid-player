//! Builtin function coverage: which GLSL functions a shader may call.
//!
//! Each case is a one-line `mainImage` body that calls one builtin with the
//! argument types GLSL defines. The table is the inventory: a case marked
//! `false` is a builtin the pipeline cannot lower yet, and when that changes
//! the test fails so the expectation gets flipped instead of drifting.
//!
//! This is the "function coverage" number for the shader surface: how many of
//! the functions a Shadertoy shader reaches for actually compile. It says
//! nothing about whether the maths is right - `tests/shaders/` has semantic
//! cases for the prelude shims (`modf`, `frexp`, `matrixCompMult`, ...).

use v1vid_ui::stage::shader::compile;

struct Case {
    /// The builtin under test, as it appears in the table below.
    name: &'static str,
    /// Statements for `mainImage`; they must leave the result in `o`.
    body: &'static str,
    /// Whether the pipeline supports it today.
    supported: bool,
}

const fn case(name: &'static str, body: &'static str, supported: bool) -> Case {
    Case {
        name,
        body,
        supported,
    }
}

/// One entry per builtin a Shadertoy shader is likely to call, grouped the way
/// the GLSL spec groups them.
const CASES: &[Case] = &[
    // Common.
    case("abs", "o = vec4(abs(-1.0));", true),
    case("sign", "o = vec4(sign(-1.0));", true),
    case("floor", "o = vec4(floor(1.5));", true),
    case("trunc", "o = vec4(trunc(1.5));", true),
    case("round", "o = vec4(round(1.5));", true),
    case("roundEven", "o = vec4(roundEven(1.5));", true),
    case("ceil", "o = vec4(ceil(1.5));", true),
    case("fract", "o = vec4(fract(1.5));", true),
    case("mod", "o = vec4(mod(5.0, 2.0));", true),
    case("min", "o = vec4(min(1.0, 2.0));", true),
    case("max", "o = vec4(max(1.0, 2.0));", true),
    case("clamp", "o = vec4(clamp(1.5, 0.0, 1.0));", true),
    case("mix", "o = vec4(mix(0.0, 1.0, 0.5));", true),
    case("mix_bool", "o = vec4(mix(0.0, 1.0, true));", true),
    case(
        "mix_bvec",
        "o = mix(vec4(0.0), vec4(1.0), bvec4(true, false, true, false));",
        true,
    ),
    case("step", "o = vec4(step(0.5, 1.0));", true),
    case("smoothstep", "o = vec4(smoothstep(0.0, 1.0, 0.5));", true),
    // Exponential.
    case("pow", "o = vec4(pow(2.0, 3.0));", true),
    case("exp", "o = vec4(exp(1.0));", true),
    case("log", "o = vec4(log(2.0));", true),
    case("exp2", "o = vec4(exp2(1.0));", true),
    case("log2", "o = vec4(log2(2.0));", true),
    case("sqrt", "o = vec4(sqrt(4.0));", true),
    case("inversesqrt", "o = vec4(inversesqrt(4.0));", true),
    // Trigonometry.
    case("radians", "o = vec4(radians(180.0));", true),
    case("degrees", "o = vec4(degrees(3.14159));", true),
    case("sin", "o = vec4(sin(0.5));", true),
    case("cos", "o = vec4(cos(0.5));", true),
    case("tan", "o = vec4(tan(0.5));", true),
    case("asin", "o = vec4(asin(0.5));", true),
    case("acos", "o = vec4(acos(0.5));", true),
    case("atan1", "o = vec4(atan(0.5));", true),
    case("atan2", "o = vec4(atan(1.0, 2.0));", true),
    // Geometric.
    case("length", "o = vec4(length(vec2(1.0)));", true),
    case(
        "distance",
        "o = vec4(distance(vec2(0.0), vec2(1.0)));",
        true,
    ),
    case("dot", "o = vec4(dot(vec2(1.0), vec2(1.0)));", true),
    case(
        "cross",
        "o = vec4(cross(vec3(1.0, 0.0, 0.0), vec3(0.0, 1.0, 0.0)), 1.0);",
        true,
    ),
    case(
        "normalize",
        "o = vec4(normalize(vec2(1.0)), 0.0, 1.0);",
        true,
    ),
    case(
        "faceforward",
        "o = vec4(faceforward(vec3(1.0), vec3(1.0), vec3(1.0)), 1.0);",
        true,
    ),
    case(
        "reflect",
        "o = vec4(reflect(vec3(1.0), vec3(1.0)), 1.0);",
        true,
    ),
    case(
        "refract",
        "o = vec4(refract(vec3(1.0), vec3(1.0), 0.5), 1.0);",
        true,
    ),
    // Matrix.
    case(
        "matrixCompMult",
        "mat2 m = matrixCompMult(mat2(1.0), mat2(1.0)); o = vec4(m[0], m[1]);",
        true,
    ),
    case(
        "outerProduct",
        "mat2 m = outerProduct(vec2(1.0), vec2(1.0)); o = vec4(m[0], m[1]);",
        true,
    ),
    case(
        "transpose",
        "mat2 m = transpose(mat2(1.0)); o = vec4(m[0], m[1]);",
        true,
    ),
    case("determinant", "o = vec4(determinant(mat2(1.0)));", true),
    case(
        "inverse",
        "mat2 m = inverse(mat2(1.0)); o = vec4(m[0], m[1]);",
        true,
    ),
    // Vector relational.
    case(
        "lessThan",
        "o = vec4(lessThan(vec2(0.0), vec2(1.0)).x ? 1.0 : 0.0);",
        true,
    ),
    case(
        "greaterThan",
        "o = vec4(greaterThan(vec2(1.0), vec2(0.0)).x ? 1.0 : 0.0);",
        true,
    ),
    case(
        "equal",
        "o = vec4(equal(vec2(1.0), vec2(1.0)).x ? 1.0 : 0.0);",
        true,
    ),
    case(
        "notEqual",
        "o = vec4(notEqual(vec2(1.0), vec2(0.0)).x ? 1.0 : 0.0);",
        true,
    ),
    case("any", "o = vec4(any(bvec2(true)) ? 1.0 : 0.0);", true),
    case("all", "o = vec4(all(bvec2(true)) ? 1.0 : 0.0);", true),
    case("not", "o = vec4(not(bvec2(false)).x ? 1.0 : 0.0);", true),
    // Texture.
    case("texture", "o = texture(iChannel0, vec2(0.5));", true),
    case(
        "textureLod",
        "o = textureLod(iChannel0, vec2(0.5), 0.0);",
        true,
    ),
    case(
        "texelFetch",
        "o = texelFetch(iChannel0, ivec2(0), 0);",
        true,
    ),
    case(
        "textureSize",
        "o = vec4(vec2(textureSize(iChannel0, 0)), 0.0, 1.0);",
        true,
    ),
    // Derivatives. Shadertoy shaders use these for cheap normals.
    case("dFdx", "o = vec4(dFdx(0.5));", true),
    case("dFdy", "o = vec4(dFdy(0.5));", true),
    case("fwidth", "o = vec4(fwidth(0.5));", true),
    // Bit casts.
    case("floatBitsToInt", "o = vec4(floatBitsToInt(1.0));", true),
    case("floatBitsToUint", "o = vec4(floatBitsToUint(1.0));", true),
    case("intBitsToFloat", "o = vec4(intBitsToFloat(1));", true),
    case("uintBitsToFloat", "o = vec4(uintBitsToFloat(1u));", true),
    // Predicates.
    case("isnan", "o = vec4(isnan(1.0) ? 1.0 : 0.0);", true),
    case("isinf", "o = vec4(isinf(1.0) ? 1.0 : 0.0);", true),
    // Less common, but naga lowers them: integers, packing and graded taps.
    case("ldexp", "o = vec4(ldexp(1.0, 2));", true),
    case(
        "bitfieldExtract",
        "o = vec4(bitfieldExtract(7, 1, 2));",
        true,
    ),
    case(
        "bitfieldInsert",
        "o = vec4(bitfieldInsert(1, 2, 0, 2));",
        true,
    ),
    case("bitCount", "o = vec4(bitCount(7));", true),
    case("findLSB", "o = vec4(findLSB(8));", true),
    case("findMSB", "o = vec4(findMSB(8));", true),
    case("bitfieldReverse", "o = vec4(bitfieldReverse(7));", true),
    case("packHalf2x16", "o = vec4(packHalf2x16(vec2(1.0)));", true),
    case(
        "unpackHalf2x16",
        "o = vec4(unpackHalf2x16(1u), 0.0, 1.0);",
        true,
    ),
    case("packUnorm2x16", "o = vec4(packUnorm2x16(vec2(1.0)));", true),
    case(
        "textureGrad",
        "o = textureGrad(iChannel0, vec2(0.5), vec2(0.0), vec2(0.0));",
        true,
    ),
    case(
        "textureProj",
        "o = textureProj(iChannel0, vec3(0.5));",
        true,
    ),
    case(
        "textureGather",
        "o = textureGather(iChannel0, vec2(0.5), 0);",
        true,
    ),
    case(
        "textureGather2",
        "o = textureGather(iChannel0, vec2(0.5));",
        true,
    ),
    case(
        "textureGatherOffset",
        "o = textureGatherOffset(iChannel0, vec2(0.5), ivec2(1, 0));",
        true,
    ),
    case("dFdxFine", "o = vec4(dFdxFine(0.5));", true),
    // Known gaps, kept so the boundary is a test rather than a rumour.
    case(
        "imulExtended",
        "int a; int b; imulExtended(1, 1, a, b); o = vec4(a);",
        true,
    ),
    case(
        "imulExtendedVec",
        "ivec3 a; ivec3 b; imulExtended(ivec3(-1), ivec3(2), a, b); o = vec4(vec3(a), 1.0);",
        true,
    ),
    case(
        "umulExtended",
        "uint a; uint b; umulExtended(1u, 1u, a, b); o = vec4(a);",
        true,
    ),
    case(
        "umulExtendedVec",
        "uvec3 a; uvec3 b; umulExtended(uvec3(2u), uvec3(3u), a, b); o = vec4(vec3(a), 1.0);",
        true,
    ),
    case(
        "interpolateAtCentroid",
        "o = vec4(interpolateAtCentroid(0.5));",
        false,
    ),
    // The prelude's own shims.
    case("modf", "float whole; o = vec4(modf(1.5, whole));", true),
    case(
        "frexp",
        "int exponent; o = vec4(frexp(1.5, exponent));",
        true,
    ),
    case("texture2D", "o = texture2D(iChannel0, vec2(0.5));", true),
];

#[test]
fn every_listed_builtin_matches_its_expectation() {
    let mut passing = 0;
    let mut failing = 0;
    let mut mismatches = Vec::new();

    for case in CASES {
        let source = format!(
            "void mainImage(out vec4 o, vec2 f) {{\n    {}\n}}\n",
            case.body
        );
        let result = compile(&source);

        match (&result, case.supported) {
            (Ok(_), true) => passing += 1,
            (Err(_), false) => failing += 1,
            (Ok(_), false) => mismatches.push(format!(
                "{}: marked unsupported, but it compiles now",
                case.name
            )),
            (Err(error), true) => mismatches.push(format!(
                "{}: expected to compile, but {}",
                case.name,
                error.lines().next().unwrap_or_default()
            )),
        }
    }

    println!("builtins: {passing} compile, {failing} known failures");

    // Losing support should fail the run, not quietly shrink the inventory.
    assert!(
        passing >= 75,
        "the builtin matrix lost coverage: {passing} compile"
    );
    assert!(
        mismatches.is_empty(),
        "the builtin matrix no longer matches its expectations:\n{}",
        mismatches.join("\n")
    );
}
