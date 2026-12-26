//! Shadertoy/GLSL to WGSL compilation front-end and error reporting.

use super::*;

/// Drops directives that only make sense in a standalone GLSL file. Shadertoy
/// sources have no `#version`, but files copied from elsewhere often do, and a
/// second one cannot follow ours. `precision` lines are GLSL ES only.
///
/// The lines are emptied rather than removed: naga reports positions against
/// the wrapped source, and keeping the line count is what lets those positions
/// be translated back to the user's file.
pub(super) fn sanitize_source(source: &str) -> String {
    let mut cleaned = String::with_capacity(source.len());
    for line in source.split_inclusive('\n') {
        let directive = {
            let trimmed = line.trim_start();
            trimmed.starts_with("#version") || trimmed.starts_with("precision ")
        };
        if !directive {
            cleaned.push_str(line);
        } else if line.ends_with('\n') {
            // Preserve CRLF without keeping the directive itself.
            if line.ends_with("\r\n") {
                cleaned.push('\r');
            }
            cleaned.push('\n');
        }
    }
    cleaned
}

/// A declaration the pass pipeline cannot satisfy.
#[derive(Clone, Copy)]
pub(super) enum UnsupportedDeclaration {
    /// A fragment output other than the wrapper's `v1vid_color`.
    Output,
    /// A uniform or storage block; `binding` says whether it carried a
    /// `layout(binding = N)` qualifier.
    Uniform { binding: bool },
    /// A shadow sampler type, which needs a depth texture and a comparison
    /// sampler. A channel is a colour texture.
    ShadowSampler,
    /// A cube sampler type, which needs six faces. A channel is one 2D image.
    CubeSampler,
}

impl UnsupportedDeclaration {
    pub(super) fn message(self) -> &'static str {
        match self {
            Self::Output => {
                "only one fragment output is supported; write through mainImage's `fragColor` \
                 parameter instead of declaring `out` variables"
            }
            Self::Uniform { binding: true } => {
                "`layout(binding = N)` is not supported; the runtime binds Globals at 0 and \
                 iChannel0-3 at 1-8"
            }
            Self::Uniform { binding: false } => {
                "user-declared uniforms are not supported; use the globals (iTime, iResolution, \
                 ...) and iChannel0-3"
            }
            Self::ShadowSampler => {
                "shadow samplers need a depth texture and a comparison sampler; a channel is a \
                 colour texture, so sample the depth channel and compare manually"
            }
            Self::CubeSampler => {
                "cube samplers need six faces; a channel is one 2D image, so sample an \
                 equirectangular image or provide the faces explicitly"
            }
        }
    }
}

/// Blanks comments, string literals and preprocessor directives, keeping the
/// source length and its newlines so positions stay valid.
///
/// A macro definition can name a keyword (`#define OUT out`) and a comment can
/// contain anything; scanning the raw text would reject both. The lines that
/// start with `#` are blanked including backslash continuations.
pub(super) fn mask_non_code(source: &str) -> Vec<u8> {
    let bytes = source.as_bytes();
    let mut masked = bytes.to_vec();
    let mut index = 0;
    let mut line_start = true;

    while index < bytes.len() {
        match bytes[index] {
            b'\n' => {
                line_start = true;
                index += 1;
            }
            b' ' | b'\t' | b'\r' => index += 1,
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    masked[index] = b' ';
                    index += 1;
                }
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                masked[index] = b' ';
                masked[index + 1] = b' ';
                index += 2;
                while index < bytes.len() {
                    if bytes[index] == b'\n' {
                        line_start = true;
                        index += 1;
                        continue;
                    }
                    let closing = bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/');
                    masked[index] = b' ';
                    index += 1;
                    if closing {
                        masked[index] = b' ';
                        index += 1;
                        break;
                    }
                }
            }
            b'"' => {
                masked[index] = b' ';
                index += 1;
                while index < bytes.len() && bytes[index] != b'"' && bytes[index] != b'\n' {
                    masked[index] = b' ';
                    index += 1;
                    if bytes[index - 1] == b'\\' && index < bytes.len() && bytes[index] != b'\n' {
                        masked[index] = b' ';
                        index += 1;
                    }
                }
                if index < bytes.len() && bytes[index] == b'"' {
                    masked[index] = b' ';
                    index += 1;
                }
                line_start = false;
            }
            b'#' if line_start => loop {
                if index >= bytes.len() {
                    break;
                }
                if bytes[index] == b'\n' {
                    // A trailing backslash continues the directive on the
                    // next line; the newline itself has to stay.
                    let mut last = index;
                    while last > 0 && matches!(bytes[last - 1], b' ' | b'\t' | b'\r') {
                        last -= 1;
                    }
                    let continued = last > 0 && bytes[last - 1] == b'\\';
                    index += 1;
                    line_start = true;
                    if !continued {
                        break;
                    }
                    continue;
                }
                masked[index] = b' ';
                index += 1;
            },
            _ => {
                line_start = false;
                index += 1;
            }
        }
    }

    masked
}

/// Finds a sampler type the channel model cannot bind in the masked source.
///
/// A bare `uniform sampler2DShadow` reaches the `uniform` keyword before the
/// type, so this runs first and gives the type its own message.
pub(super) fn find_sampler_type(masked: &[u8]) -> Option<(u32, u32, UnsupportedDeclaration)> {
    let mut line = 1u32;
    let mut column = 1u32;
    let mut index = 0;

    while index < masked.len() {
        let byte = masked[index];
        if byte == b'\n' {
            line += 1;
            column = 1;
            index += 1;
            continue;
        }
        if byte.is_ascii_whitespace() {
            column += 1;
            index += 1;
            continue;
        }
        if byte.is_ascii_alphabetic() || byte == b'_' {
            let start = index;
            let start_column = column;
            while index < masked.len()
                && (masked[index].is_ascii_alphanumeric() || masked[index] == b'_')
            {
                index += 1;
                column += 1;
            }
            let word = &masked[start..index];
            if word == b"sampler1DShadow"
                || word == b"sampler2DShadow"
                || word == b"samplerCubeShadow"
                || word == b"sampler2DArrayShadow"
                || word == b"samplerCubeArrayShadow"
            {
                return Some((line, start_column, UnsupportedDeclaration::ShadowSampler));
            }
            if word == b"samplerCube"
                || word == b"samplerCubeArray"
                || word == b"textureCube"
                || word == b"textureCubeArray"
            {
                return Some((line, start_column, UnsupportedDeclaration::CubeSampler));
            }
            continue;
        }
        column += 1;
        index += 1;
    }

    None
}

/// Finds the first global `out`, `uniform` or `buffer` declaration, or a
/// shadow sampler.
///
/// Naga accepts both an extra output at `location = 1` and a user uniform at
/// `binding = 9`; the IR even validates, and the failure only appears when the
/// pipeline is built against bindings that do not exist. Compiling is the
/// right place to say so, because that is where the shader's file and line are
/// still known.
pub(super) fn unsupported_declaration(source: &str) -> Option<(u32, u32, UnsupportedDeclaration)> {
    let masked = mask_non_code(source);
    if let Some((line, column, kind)) = find_sampler_type(&masked) {
        return Some((line, column, kind));
    }
    let mut line = 1u32;
    let mut column = 1u32;
    let mut paren = 0i32;
    let mut brace = 0i32;
    let mut layout_open = false;
    let mut layout_depth = 0i32;
    let mut pending_binding = false;
    let mut index = 0;

    while index < masked.len() {
        let byte = masked[index];
        if byte == b'\n' {
            line += 1;
            column = 1;
            index += 1;
            continue;
        }
        if byte.is_ascii_whitespace() {
            column += 1;
            index += 1;
            continue;
        }
        match byte {
            b'(' => {
                paren += 1;
                if layout_open {
                    layout_depth = paren;
                    layout_open = false;
                }
                column += 1;
                index += 1;
            }
            b')' => {
                if layout_depth != 0 && paren == layout_depth {
                    layout_depth = 0;
                }
                paren -= 1;
                column += 1;
                index += 1;
            }
            b'{' => {
                brace += 1;
                column += 1;
                index += 1;
            }
            b'}' => {
                brace -= 1;
                if paren == 0 && brace == 0 {
                    pending_binding = false;
                }
                column += 1;
                index += 1;
            }
            b';' => {
                if paren == 0 && brace == 0 {
                    pending_binding = false;
                }
                column += 1;
                index += 1;
            }
            byte if byte.is_ascii_alphabetic() || byte == b'_' => {
                let start = index;
                let start_column = column;
                while index < masked.len()
                    && (masked[index].is_ascii_alphanumeric() || masked[index] == b'_')
                {
                    index += 1;
                    column += 1;
                }
                let word = &masked[start..index];
                if word == b"binding" && layout_depth != 0 {
                    pending_binding = true;
                }
                if paren == 0 && brace == 0 {
                    match word {
                        b"out" => {
                            return Some((line, start_column, UnsupportedDeclaration::Output));
                        }
                        b"uniform" | b"buffer" => {
                            return Some((
                                line,
                                start_column,
                                UnsupportedDeclaration::Uniform {
                                    binding: pending_binding,
                                },
                            ));
                        }
                        b"layout" => layout_open = true,
                        _ => {}
                    }
                }
            }
            _ => {
                column += 1;
                index += 1;
            }
        }
    }

    None
}

/// Prefix of the errors produced for declarations the pipeline cannot bind.
pub(super) const UNSUPPORTED_DECLARATION: &str = "GLSL: unsupported declaration: ";

/// True when `error` is a compile-time rejection of a declaration the pass
/// pipeline cannot provide, rather than a GLSL or naga error.
///
/// The oracle and the corpus scanner use this to keep a deliberate rejection
/// out of the "glslang accepts, we reject" gap count.
pub fn is_unsupported_declaration(error: &str) -> bool {
    error.starts_with(UNSUPPORTED_DECLARATION)
}

/// Rejects the global declarations the pass pipeline cannot bind, before naga
/// is asked to compile them.
pub(super) fn reject_unsupported_declarations(source: &str) -> Result<(), String> {
    match unsupported_declaration(source) {
        Some((line, column, kind)) => Err(format!(
            "{UNSUPPORTED_DECLARATION}line {line}:{column}: {}",
            kind.message()
        )),
        None => Ok(()),
    }
}

/// Finds the source spans of `mat2(vec4)` constructions.
///
/// naga's GLSL front-end lowers a matrix built from one vector to a matrix
/// compose whose components are that vector (once, or repeated per column).
/// The validator wants one column vector per component, so such a module fails
/// with "Composing 0's component type is not expected" even though the GLSL is
/// legal. The compose carries the span of the original call, which is what
/// makes a precise source rewrite possible.
///
/// `mat2(mat2)` and `mat2(scalar)` take other lowering paths; the resolved type
/// check keeps them out of this list.
pub(super) fn matrix_from_vector_spans(module: &naga::Module) -> Vec<std::ops::Range<usize>> {
    use naga::{Expression, TypeInner, VectorSize};

    let matrices: Vec<naga::Handle<naga::Type>> = module
        .types
        .iter()
        .filter(|(_, ty)| {
            matches!(
                ty.inner,
                TypeInner::Matrix {
                    columns: VectorSize::Bi,
                    rows: VectorSize::Bi,
                    ..
                }
            )
        })
        .map(|(handle, _)| handle)
        .collect();

    if matrices.is_empty() {
        return Vec::new();
    }

    let mut spans = Vec::new();

    for function in module.functions.iter().map(|(_, function)| function) {
        let context = naga::proc::ResolveContext::with_locals(
            module,
            &function.local_variables,
            &function.arguments,
        );
        let mut typifier = naga::front::Typifier::new();

        for (handle, expression) in function.expressions.iter() {
            let Expression::Compose { ty, components } = expression else {
                continue;
            };
            if !matrices.contains(ty) {
                continue;
            }

            let component = match components.as_slice() {
                [only] => *only,
                [first, second] if first == second => *first,
                _ => continue,
            };
            if typifier
                .grow(component, &function.expressions, &context)
                .is_err()
            {
                continue;
            }
            if !matches!(
                typifier.get(component, &module.types),
                TypeInner::Vector {
                    size: VectorSize::Quad,
                    ..
                }
            ) {
                continue;
            }

            if let Some(range) = function.expressions.get_span(handle).to_range() {
                spans.push(range);
            }
        }
    }

    spans.sort_by_key(|range| range.start);
    spans.dedup();
    spans
}

/// Turns `mat2(expr)` into `mat2((expr).xy, (expr).zw)`.
///
/// The argument is used twice, which is what the IR fix would avoid for a call
/// with side effects. Shadertoy helpers are pure, and this path only runs for
/// the matrix-from-vector shape naga cannot lower itself.
pub(super) fn split_matrix_call(call: &str) -> Option<String> {
    let open = call.find('(')?;
    let name = call[..open].trim();
    if name != "mat2" && name != "mat2x2" {
        return None;
    }

    let close = call.rfind(')')?;
    if close <= open {
        return None;
    }

    let argument = &call[open + 1..close];
    if has_top_level_comma(argument) {
        return None;
    }

    Some(format!("mat2(({argument}).xy, ({argument}).zw)"))
}

pub(super) fn has_top_level_comma(text: &str) -> bool {
    let mut depth = 0i32;
    for character in text.chars() {
        match character {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => return true,
            _ => {}
        }
    }
    false
}

pub(super) fn parse_glsl(
    wrapped: &str,
    rewritten: bool,
    wrapper: Wrapper,
) -> Result<naga::Module, String> {
    let mut frontend = naga::front::glsl::Frontend::default();
    frontend
        .parse(
            &naga::front::glsl::Options {
                stage: naga::ShaderStage::Fragment,
                defines: Default::default(),
            },
            wrapped,
        )
        .map_err(|errors| {
            format!(
                "GLSL: {}",
                describe_parse_errors(&errors, wrapped, rewritten, wrapper)
            )
        })
}

/// naga reports a builtin called with the wrong argument types as an unknown
/// function, which reads like the function is missing. Say so.
pub(super) fn builtin_hint(kind: &naga::front::glsl::ErrorKind) -> &'static str {
    const BUILTINS: &[&str] = &[
        "texture",
        "textureLod",
        "textureGrad",
        "textureOffset",
        "textureProj",
        "texelFetch",
        "textureSize",
        "modf",
        "frexp",
        "matrixCompMult",
        "outerProduct",
        "isnan",
        "isinf",
        "clamp",
        "mix",
        "smoothstep",
        "step",
        "dot",
        "cross",
        "normalize",
        "inverse",
        "transpose",
        "determinant",
    ];

    // The front-end has no dedicated variant for this; it formats the name
    // into a semantic error.
    let naga::front::glsl::ErrorKind::SemanticError(message) = kind else {
        return "";
    };
    let Some(name) = message
        .strip_prefix("Unknown function '")
        .and_then(|rest| rest.strip_suffix('\''))
    else {
        return "";
    };

    if name == "interpolateAtCentroid" {
        return " (interpolateAtCentroid needs an interpolated fragment input; this pipeline has no \
                varyings, so use gl_FragCoord or F / iResolution)";
    }

    if name.starts_with("v1vid_") || BUILTINS.contains(&name) {
        " (a builtin called with the wrong argument types is reported this way)"
    } else {
        ""
    }
}

/// Flattens a validation error and its causes.
///
/// `WithSpan` only prints the outermost message — "Function [9] 'mainImage'
/// is invalid" — because naga puts the reason in the `source` chain. Without
/// walking it the report says nothing about what is actually wrong.
pub(super) fn describe_validation_error(
    error: &naga::WithSpan<naga::valid::ValidationError>,
    module: &naga::Module,
    wrapped: &str,
    positions: bool,
    wrapper: Wrapper,
) -> String {
    let mut message = error.to_string();
    let mut cause = std::error::Error::source(error);
    while let Some(inner) = cause {
        message.push_str(": ");
        message.push_str(&inner.to_string());
        cause = std::error::Error::source(inner);
    }

    if let Some((value, target)) = store_types(error.as_inner(), module) {
        message.push_str(&format!(" (assigning {value} to {target})"));
    }

    let position = positions
        .then(|| validation_position(error, module, wrapped, wrapper))
        .flatten();

    match position {
        Some(position) => format!("line {position}: {message}"),
        None => message,
    }
}

/// The two types of a store mismatch, when the target is a plain variable.
///
/// naga names the expressions by handle; without the types the message says
/// nothing a shader author can act on.
pub(super) fn store_types(
    error: &naga::valid::ValidationError,
    module: &naga::Module,
) -> Option<(String, String)> {
    use naga::{Expression, valid::FunctionError};

    let naga::valid::ValidationError::Function { handle, source, .. } = error else {
        return None;
    };
    let FunctionError::InvalidStoreTypes { pointer, value } = source else {
        return None;
    };

    let function = &module.functions[*handle];
    let target = match &function.expressions[*pointer] {
        Expression::LocalVariable(variable) => function.local_variables[*variable].ty,
        Expression::GlobalVariable(variable) => module.global_variables[*variable].ty,
        _ => return None,
    };

    let context = naga::proc::ResolveContext::with_locals(
        module,
        &function.local_variables,
        &function.arguments,
    );
    let mut typifier = naga::front::Typifier::new();
    typifier
        .grow(*value, &function.expressions, &context)
        .ok()?;

    Some((
        type_name(typifier.get(*value, &module.types)),
        type_name(&module.types[target].inner),
    ))
}

pub(super) fn type_name(inner: &naga::TypeInner) -> String {
    use naga::{ScalarKind, TypeInner, VectorSize};

    let scalar = |kind: ScalarKind| match kind {
        ScalarKind::Float => "float",
        ScalarKind::Sint => "int",
        ScalarKind::Uint => "uint",
        ScalarKind::Bool => "bool",
        _ => "scalar",
    };

    match inner {
        TypeInner::Scalar(scalar_kind) => scalar(scalar_kind.kind).to_string(),
        TypeInner::Vector { size, scalar: kind } => {
            let prefix = match (kind.kind, size) {
                (ScalarKind::Float, _) => "vec",
                (ScalarKind::Sint, _) => "ivec",
                (ScalarKind::Uint, _) => "uvec",
                (ScalarKind::Bool, _) => "bvec",
                _ => "vec",
            };
            let width = match size {
                VectorSize::Bi => 2,
                VectorSize::Tri => 3,
                VectorSize::Quad => 4,
            };
            format!("{prefix}{width}")
        }
        _ => "a value".to_string(),
    }
}

/// The position of a validation error.
///
/// `WithSpan` carries spans for some errors, but a store mismatch only names
/// the two expressions, so the fallback reads the span of the pointer
/// expression (the assignment's left-hand side) from the module.
pub(super) fn validation_position(
    error: &naga::WithSpan<naga::valid::ValidationError>,
    module: &naga::Module,
    wrapped: &str,
    wrapper: Wrapper,
) -> Option<String> {
    // The expression span is more specific than the function span that
    // `WithSpan` may carry, so it wins when both exist.
    inner_span(error.as_inner(), module)
        .and_then(|span| span_position(span, wrapped, wrapper))
        .or_else(|| {
            error
                .spans()
                .find_map(|(span, _context)| span_position(*span, wrapped, wrapper))
        })
}

pub(super) fn inner_span(
    error: &naga::valid::ValidationError,
    module: &naga::Module,
) -> Option<naga::Span> {
    let naga::valid::ValidationError::Function { handle, source, .. } = error else {
        return None;
    };
    let function = &module.functions[*handle];

    match source {
        naga::valid::FunctionError::InvalidStoreTypes { pointer, .. } => {
            Some(function.expressions.get_span(*pointer))
        }
        _ => None,
    }
}

/// A span translated to a `line:column` in the user's file, if it points
/// inside the source rather than the generated wrapper.
pub(super) fn span_position(span: naga::Span, wrapped: &str, wrapper: Wrapper) -> Option<String> {
    let source_end = wrapped.len() - FOOTER.len();

    let location = span.location(wrapped);
    (wrapper.start..source_end)
        .contains(&(location.offset as usize))
        .then(|| {
            format!(
                "{}:{}",
                location.line_number - wrapper.lines,
                location.line_position
            )
        })
}

/// Where the user's source starts inside the wrapped text. The header depends
/// on the pass's channel dimensions, so its length is not a constant.
#[derive(Debug, Clone, Copy)]
pub(super) struct Wrapper {
    pub(super) start: usize,
    pub(super) lines: u32,
}

impl Wrapper {
    pub(super) fn new(header: &str, body_prefix: &str) -> Self {
        Self {
            start: header.len(),
            lines: (header.matches('\n').count() + body_prefix.matches('\n').count()) as u32,
        }
    }
}

/// Turns naga's byte spans into `line:column` positions in the user's file.
///
/// Only spans inside the user's source are translated: a span in the wrapper
/// (a missing `mainImage`, for instance) has no line in the file to point at.
/// After a sampler rewrite the text naga sees is printed from the AST, so its
/// lines have drifted; those errors keep their description but lose the
/// position rather than pointing at the wrong line.
pub(super) fn describe_parse_errors(
    errors: &naga::front::glsl::ParseErrors,
    wrapped: &str,
    rewritten: bool,
    wrapper: Wrapper,
) -> String {
    let source_start = wrapper.start;
    let source_end = wrapped.len() - FOOTER.len();

    errors
        .errors
        .iter()
        .map(|error| {
            let kind = error.kind.to_string();
            let hint = builtin_hint(&error.kind);
            let location = error.meta.location(wrapped);
            if rewritten || !(source_start..source_end).contains(&(location.offset as usize)) {
                return format!("{kind}{hint}");
            }

            format!(
                "line {}:{}: {kind}{hint}",
                location.line_number - wrapper.lines,
                location.line_position
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Wraps a Shadertoy source and transpiles it to WGSL. Every channel is 2D;
/// a pass that binds a volume uses [`compile_with_depths`].
pub fn compile(source: &str) -> Result<String, String> {
    compile_with_depths(source, &[1; 4])
}

/// `depths[i] > 1` makes channel `i` a volume: the header declares it as a 3D
/// texture so `texture(iChannelN, vec3)` is a 3D lookup.
pub fn compile_with_depths(source: &str, depths: &[u32; 4]) -> Result<String, String> {
    let source = sanitize_source(source);
    // Reject global bindings the runtime does not create before naga accepts
    // them: they validate, and only pipeline creation notices.
    reject_unsupported_declarations(&source)?;
    // The helpers go through the same rewriter as the source: the gather shim
    // takes a `sampler2D` parameter, which naga cannot parse until the
    // rewriter has specialised it per channel. Naga cannot parse sampler2D
    // parameters or locals; rewrite those away first. A source the rewriter
    // does not understand is passed through unchanged, so the error still
    // comes from naga. A rewritten source is printed afresh, so its line
    // numbers no longer match the file and errors from it are reported without
    // a position.
    // A function with a sampler parameter cannot be parsed by naga until it is
    // specialised, so the gather shims are only present when the source
    // actually mentions gather. An unused one would break every other shader.
    let helpers = if source.contains("textureGather") {
        format!("{HEADER_HELPERS}{HEADER_GATHER}")
    } else {
        HEADER_HELPERS.to_owned()
    };
    let body = format!("{helpers}{source}");
    let (body, rewritten) = match crate::stage::glsl_fix::rewrite(&body) {
        Some(rewritten) => (rewritten, true),
        None => (body, false),
    };
    let header = header_prefix(depths);
    let wrapper = Wrapper::new(&header, &helpers);
    let mut wrapped = format!("{header}{body}{FOOTER}");
    // Rewrites keep the line count unless the argument itself spans lines, so
    // later errors keep pointing at the right line as long as this stays
    // false. Columns after an edit may shift on the same line.
    let mut lines_shifted = false;
    let mut module = parse_glsl(&wrapped, rewritten, wrapper)?;

    // `mat2(vec4)` is legal GLSL that naga cannot lower. The module knows
    // which calls those are and where they start, so the source is repaired
    // and parsed again. Four rounds is far more than a real shader needs; the
    // loop stops as soon as a round changes nothing.
    for _ in 0..4 {
        let spans = matrix_from_vector_spans(&module);
        if spans.is_empty() {
            break;
        }

        let mut changed = false;
        for range in spans.into_iter().rev() {
            let Some(call) = wrapped.get(range.clone()).map(str::to_owned) else {
                continue;
            };
            let Some(replacement) = split_matrix_call(&call) else {
                continue;
            };
            if replacement == call {
                continue;
            }
            if call.matches('\n').count() != replacement.matches('\n').count() {
                lines_shifted = true;
            }

            wrapped.replace_range(range, &replacement);
            changed = true;
        }

        if !changed {
            break;
        }

        module = parse_glsl(&wrapped, rewritten || lines_shifted, wrapper)?;
    }

    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .map_err(|error| {
        format!(
            "GLSL: {}",
            describe_validation_error(
                &error,
                &module,
                &wrapped,
                !(rewritten || lines_shifted),
                wrapper,
            )
        )
    })?;

    let fragment =
        naga::back::wgsl::write_string(&module, &info, naga::back::wgsl::WriterFlags::empty())
            .map_err(|error| format!("WGSL: {error:?}"))?;

    Ok(format!("{VERTEX_WGSL}\n{fragment}"))
}

/// Appended after a Common source so it compiles on its own. It sits after
/// Common, so Common's line numbers are the ones the author wrote.
pub(super) const COMMON_STUB: &str =
    "\nvoid mainImage(out vec4 fragColor, in vec2 fragCoord) {\n    fragColor = vec4(0.0);\n}\n";

/// Compiles a pass with the scene's Common source in front of it, so helpers
/// defined there are visible to every pass. A position inside Common is
/// reported as `Common line L:C`; a position in the pass keeps its own line.
pub fn compile_with_common(common: Option<&str>, source: &str) -> Result<String, String> {
    compile_with_common_depths(common, source, &[1; 4])
}

/// `compile_with_common` for a pass whose channels are not all 2D.
pub fn compile_with_common_depths(
    common: Option<&str>,
    source: &str,
    depths: &[u32; 4],
) -> Result<String, String> {
    let Some(common) = common.filter(|common| !common.trim().is_empty()) else {
        return compile_with_depths(source, depths);
    };

    // Common's lines, then one separator line, come before the pass: the
    // pass's line 1 is line `common_lines + 1` of the combined text.
    let common_lines = common.matches('\n').count() as u32 + 1;
    let combined = format!("{common}\n{source}");
    compile_with_depths(&combined, depths).map_err(|error| relocate_positions(&error, common_lines))
}

/// Compiles a Common source by itself, with a stub `mainImage` after it.
pub fn compile_common(common: &str) -> Result<String, String> {
    compile_common_depths(common, &[1; 4])
}

/// `compile_common` with the channel dimensions the passes use, so a Common
/// that samples a volume is checked against the right header.
pub fn compile_common_depths(common: &str, depths: &[u32; 4]) -> Result<String, String> {
    compile_with_depths(&format!("{common}{COMMON_STUB}"), depths)
}

/// Rewrites the `line L:C` positions of a compile error from the combined text
/// back to the pass, or to Common when the position falls in its lines.
pub(super) fn relocate_positions(error: &str, common_lines: u32) -> String {
    let mut out = String::new();
    let mut rest = error;
    while let Some(at) = rest.find("line ") {
        out.push_str(&rest[..at]);
        let after = &rest[at + "line ".len()..];
        let line_digits = after.bytes().take_while(u8::is_ascii_digit).count();
        let (line_text, tail) = after.split_at(line_digits);
        let column_digits = tail.strip_prefix(':').map_or(0, |column| {
            column.bytes().take_while(u8::is_ascii_digit).count()
        });
        if line_digits == 0 || column_digits == 0 {
            out.push_str("line ");
            rest = after;
            continue;
        }

        let column = &tail[1..1 + column_digits];
        let line: u32 = line_text.parse().unwrap_or(0);
        if line > common_lines {
            out.push_str(&format!("line {}:{column}", line - common_lines));
        } else {
            out.push_str(&format!("Common line {line}:{column}"));
        }
        rest = &tail[1 + column_digits..];
    }
    out.push_str(rest);
    out
}
