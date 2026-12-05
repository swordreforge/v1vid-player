//! Rewrites the GLSL sampler patterns naga cannot parse.
//!
//! Naga's GLSL front-end has no first-class samplers, so `vec4 f(sampler2D t,
//! vec2 uv)` and `sampler2D s = iChannel0;` fail to parse. This pass parses the
//! source with `glsl-lang`, propagates sampler locals to their uses and
//! specialises functions with sampler parameters per call site, then prints
//! GLSL again. Anything it cannot handle is left untouched, so the caller can
//! fall back to the original source.

use std::collections::{HashMap, HashSet};

use glsl_lang::ast::*;
use glsl_lang::parse::DefaultParse;
use glsl_lang::transpiler::glsl as print;
use glsl_lang::visitor::{Host, HostMut, Visit, Visitor, VisitorMut};

/// Which of `iChannel0..3` a source mentions, or `None` when it does not
/// parse. Comments are part of the AST's trivia, not of its expressions, so a
/// channel named in a comment does not count.
pub fn referenced_channels(source: &str) -> Option<[bool; 4]> {
    let unit = TranslationUnit::parse(source).ok()?;
    let mut uses = ChannelUses([false; 4]);
    unit.visit(&mut uses);
    Some(uses.0)
}

struct ChannelUses([bool; 4]);

impl Visitor for ChannelUses {
    fn visit_expr(&mut self, expression: &Expr) -> Visit {
        if let ExprData::Variable(variable) = &expression.content {
            let name = variable.content.0.to_string();
            if let Some(index) = name
                .strip_prefix("iChannel")
                .and_then(|index| index.parse::<usize>().ok())
                && index < 4
            {
                self.0[index] = true;
            }
        }

        Visit::Children
    }
}

/// Returns the rewritten source, or `None` when nothing applies or the source
/// does not parse.
pub fn rewrite(source: &str) -> Option<String> {
    let mut unit = TranslationUnit::parse(source).ok()?;
    let mut changed = false;

    for declaration in &mut unit.0 {
        if let ExternalDeclarationData::FunctionDefinition(function) = &mut declaration.content {
            changed |= propagate_locals(&mut function.content.statement);
        }
    }

    let functions = sampler_functions(&unit);
    // The prelude defines these shims; when it does, the builtins naga lacks
    // are renamed onto them so the specializer below can see the call.
    if functions.contains_key("v1vid_gather4") {
        let mut gather = GatherCalls { changed: false };
        unit.visit_mut(&mut gather);
        changed |= gather.changed;
    }

    if !functions.is_empty() {
        let sampler_names: HashSet<String> = functions.keys().cloned().collect();
        let mut specializer = Specializer {
            functions,
            created: Vec::new(),
            used: HashSet::new(),
            failed: HashSet::new(),
            counter: 0,
            depth: 0,
        };
        unit.visit_mut(&mut specializer);

        if specializer.used != specializer.failed {
            changed = true;
        }

        // Replace each fully specialised original with its copies. They must
        // stay where the original was: naga requires a function to be declared
        // before the call, so appending them at the end would not resolve.
        let mut rebuilt = Vec::with_capacity(unit.0.len() + specializer.created.len());
        for declaration in unit.0 {
            let ExternalDeclarationData::FunctionDefinition(function) = &declaration.content else {
                rebuilt.push(declaration);
                continue;
            };
            let name = function
                .content
                .prototype
                .content
                .name
                .content
                .0
                .to_string();
            if sampler_names.contains(&name)
                && !specializer.used.contains(&name)
                && !specializer.failed.contains(&name)
            {
                // Naga cannot parse a function with a sampler parameter, and
                // no call was rewritten to reach this one, so it is dead. Drop
                // it instead of leaving an unparsable definition behind.
                changed = true;
                continue;
            }
            if specializer.used.contains(&name) && !specializer.failed.contains(&name) {
                for (original, specialized) in &specializer.created {
                    if *original == name {
                        rebuilt.push(Node::new(
                            ExternalDeclarationData::FunctionDefinition(specialized.clone()),
                            None,
                        ));
                    }
                }
            } else {
                rebuilt.push(declaration);
            }
        }
        unit.0 = rebuilt;
    }

    if !changed {
        return None;
    }

    let mut out = String::new();
    print::show_translation_unit(&mut out, &unit, print::FormattingState::default()).ok()?;
    Some(out)
}

/// Replaces `sampler2D s = expr;` with `s`'s uses of `expr` in the rest of the
/// block. Nested blocks inherit the substitution.
fn propagate_locals(function: &mut CompoundStatement) -> bool {
    fn walk(statements: &mut Vec<Statement>) -> bool {
        let mut changed = false;
        let mut substitutions: Vec<(String, Expr)> = Vec::new();
        let mut index = 0;

        while index < statements.len() {
            if let Some((name, value)) = sampler_local(&statements[index]) {
                statements.remove(index);
                substitutions.push((name, value));
                changed = true;
                continue;
            }

            for (name, value) in &substitutions {
                statements[index].visit_mut(&mut Substitute { name, value });
            }
            index += 1;
        }
        changed
    }

    fn sampler_local(statement: &Statement) -> Option<(String, Expr)> {
        let StatementData::Declaration(declaration) = &statement.content else {
            return None;
        };
        let DeclarationData::InitDeclaratorList(list) = &declaration.content else {
            return None;
        };
        let head = &list.content.head.content;
        if !is_sampler(&head.ty.content.ty) {
            return None;
        }
        let name = head.name.as_ref()?.content.0.to_string();
        let Some(initializer) = &head.initializer else {
            return None;
        };
        let InitializerData::Simple(expr) = &initializer.content else {
            return None;
        };
        // Only a plain identifier can be propagated without reordering work.
        if !matches!(expr.content, ExprData::Variable(_)) {
            return None;
        }

        Some((name, (**expr).clone()))
    }

    walk(&mut function.content.statement_list)
}

fn is_sampler(ty: &TypeSpecifier) -> bool {
    matches!(
        ty.content.ty.content,
        TypeSpecifierNonArrayData::Sampler2D
            | TypeSpecifierNonArrayData::Sampler3D
            | TypeSpecifierNonArrayData::SamplerCube
            | TypeSpecifierNonArrayData::Sampler2DArray
            | TypeSpecifierNonArrayData::SamplerCubeArray
    )
}

struct Substitute<'a> {
    name: &'a str,
    value: &'a Expr,
}

impl VisitorMut for Substitute<'_> {
    fn visit_expr(&mut self, expr: &mut Expr) -> Visit {
        if let ExprData::Variable(identifier) = &expr.content
            && identifier.content.0 == self.name
        {
            *expr = self.value.clone();
            return Visit::Parent;
        }
        Visit::Children
    }
}

/// Functions that take a sampler parameter, by name.
fn sampler_functions(unit: &TranslationUnit) -> HashMap<String, FunctionDefinition> {
    let mut functions = HashMap::new();
    for declaration in &unit.0 {
        let ExternalDeclarationData::FunctionDefinition(function) = &declaration.content else {
            continue;
        };
        if sampler_parameters(function).is_empty() {
            continue;
        }
        let name = function
            .content
            .prototype
            .content
            .name
            .content
            .0
            .to_string();
        functions.insert(name, function.clone());
    }
    functions
}

/// Sampler parameters as `(index, name)`.
fn sampler_parameters(function: &FunctionDefinition) -> Vec<(usize, String)> {
    function
        .content
        .prototype
        .content
        .parameters
        .iter()
        .enumerate()
        .filter_map(|(index, parameter)| {
            let FunctionParameterDeclarationData::Named(_, declarator) = &parameter.content else {
                return None;
            };
            if !is_sampler(&declarator.content.ty) {
                return None;
            }
            let name = declarator.content.ident.content.ident.content.0.to_string();
            Some((index, name))
        })
        .collect()
}

/// Renames `textureGather`/`textureGatherOffset` to the prelude shims.
///
/// Arity picks the shim: the gather builtins have two or three arguments, the
/// offset form three or four. The shims are ordinary GLSL functions, so the
/// specializer below can remove their sampler parameter per call site.
struct GatherCalls {
    changed: bool,
}

impl VisitorMut for GatherCalls {
    fn visit_expr(&mut self, expr: &mut Expr) -> Visit {
        let ExprData::FunCall(callee, args) = &mut expr.content else {
            return Visit::Children;
        };
        let FunIdentifierData::Expr(callee) = &mut callee.content else {
            return Visit::Children;
        };
        let ExprData::Variable(name) = &callee.content else {
            return Visit::Children;
        };
        let name = name.content.0.to_string();
        let renamed = match (name.as_str(), args.len()) {
            ("textureGather", 2) => Some("v1vid_gather2"),
            ("textureGather", 3) => Some("v1vid_gather3"),
            ("textureGatherOffset", 3) => Some("v1vid_gather3o"),
            ("textureGatherOffset", 4) => Some("v1vid_gather4"),
            _ => None,
        };
        if let Some(renamed) = renamed {
            callee.content = ExprData::Variable(Node::new(IdentifierData(renamed.into()), None));
            self.changed = true;
        }

        Visit::Children
    }
}

struct Specializer {
    functions: HashMap<String, FunctionDefinition>,
    created: Vec<(String, FunctionDefinition)>,
    /// Functions that had at least one call rewritten.
    used: HashSet<String>,
    /// Functions with a call that could not be rewritten.
    failed: HashSet<String>,
    counter: usize,
    /// How deep the current specialisation chain is. GLSL forbids recursion,
    /// so this only stops a pathological input from looping forever.
    depth: usize,
}

/// Deepest chain of sampler-parameter functions this pass will follow.
const MAX_CHAIN: usize = 16;

impl Specializer {
    /// Rewrites one call expression. Returns `true` when the call was
    /// specialised, so the visitor does not descend into the rewritten node.
    fn rewrite_call(&mut self, expr: &mut Expr) -> bool {
        // Only function calls whose callee is a plain identifier.
        let ExprData::FunCall(callee, args) = &mut expr.content else {
            return false;
        };
        let FunIdentifierData::Expr(callee_expr) = &mut callee.content else {
            return false;
        };
        let ExprData::Variable(callee_name) = &callee_expr.content else {
            return false;
        };
        let name = callee_name.content.0.to_string();
        let Some(function) = self.functions.get(&name).cloned() else {
            return false;
        };

        let parameters = sampler_parameters(&function);
        let mut substitutions = Vec::new();
        let mut drop = Vec::new();
        for (index, parameter) in &parameters {
            let Some(argument) = args.get(*index) else {
                self.failed.insert(name);
                return false;
            };
            // The argument must be a plain identifier such as iChannel0.
            if !matches!(argument.content, ExprData::Variable(_)) {
                self.failed.insert(name);
                return false;
            }
            substitutions.push((parameter.clone(), argument.clone()));
            drop.push(*index);
        }

        let mut specialized = function;
        for index in drop.iter().rev() {
            specialized
                .content
                .prototype
                .content
                .parameters
                .remove(*index);
        }
        for (parameter, argument) in &substitutions {
            specialized.content.statement.visit_mut(&mut Substitute {
                name: parameter,
                value: argument,
            });
        }

        // A specialised body can call another function with a sampler
        // parameter; specialise that too before recording the copy.
        if self.depth < MAX_CHAIN {
            self.depth += 1;
            specialized.content.statement.visit_mut(self);
            self.depth -= 1;
        } else {
            self.failed.insert(name.clone());
        }

        let new_name = format!("__v1vid_{name}_{}", self.counter);
        self.counter += 1;
        specialized.content.prototype.content.name =
            Node::new(IdentifierData(new_name.clone().into()), None);
        // Record before or after nested copies? Nested copies are created by
        // the visit above and pushed first, which keeps their declarations
        // ahead of the parent that calls them.
        self.created.push((name.clone(), specialized));

        callee_expr.content = ExprData::Variable(Node::new(IdentifierData(new_name.into()), None));
        for index in drop.iter().rev() {
            args.remove(*index);
        }
        self.used.insert(name);

        true
    }
}

impl VisitorMut for Specializer {
    fn visit_external_declaration(&mut self, declaration: &mut ExternalDeclaration) -> Visit {
        // Calls inside an original sampler-parameter function are handled
        // when that function is specialised, with the sampler substituted
        // first. Visiting them here would specialise against the parameter.
        if let ExternalDeclarationData::FunctionDefinition(function) = &declaration.content {
            let name = function
                .content
                .prototype
                .content
                .name
                .content
                .0
                .to_string();
            if self.functions.contains_key(&name) {
                return Visit::Parent;
            }
        }
        Visit::Children
    }

    fn visit_expr(&mut self, expr: &mut Expr) -> Visit {
        if self.rewrite_call(expr) {
            Visit::Parent
        } else {
            Visit::Children
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sampler_local_is_propagated() {
        let source = r#"
void mainImage(out vec4 o, vec2 F) {
    sampler2D s = iChannel0;
    o = texture(s, F / iResolution.xy);
}
"#;

        let rewritten = rewrite(source).expect("rewritten");

        assert!(!rewritten.contains("sampler2D s"), "{rewritten}");
        assert!(rewritten.contains("texture(iChannel0"), "{rewritten}");
    }

    #[test]
    fn a_sampler_parameter_is_specialized() {
        let source = r#"
vec4 fetch(sampler2D tex, vec2 uv) { return texture(tex, uv); }
void mainImage(out vec4 o, vec2 F) {
    o = fetch(iChannel0, F / iResolution.xy);
}
"#;

        let rewritten = rewrite(source).expect("rewritten");

        assert!(!rewritten.contains("sampler2D tex"), "{rewritten}");
        assert!(rewritten.contains("__v1vid_fetch_0"), "{rewritten}");
        assert!(rewritten.contains("texture(iChannel0"), "{rewritten}");
    }

    #[test]
    fn a_chain_of_sampler_parameters_is_specialised() {
        let source = r#"
vec4 inner(sampler2D tex, vec2 uv) { return texture(tex, uv); }
vec4 outer(sampler2D tex, vec2 uv) { return inner(tex, uv) * 0.5; }
void mainImage(out vec4 o, vec2 F) {
    o = outer(iChannel0, F / iResolution.xy);
}
"#;

        let rewritten = rewrite(source).expect("rewritten");

        assert!(!rewritten.contains("sampler2D"), "{rewritten}");
        assert!(rewritten.contains("__v1vid_inner_0"), "{rewritten}");
        assert!(rewritten.contains("__v1vid_outer_1"), "{rewritten}");
        // The inner copy must be declared before the outer one that calls it.
        let inner = rewritten.find("__v1vid_inner_0").unwrap();
        let outer = rewritten.find("__v1vid_outer_1").unwrap();
        assert!(inner < outer, "{rewritten}");

        // And it has to survive the real pipeline.
        v1vid_shader_compiles(&rewritten);
    }

    fn v1vid_shader_compiles(source: &str) {
        let header = r#"#version 450
layout(location = 0) out vec4 v1vid_color;
layout(binding = 0, std140) uniform Globals {
    vec3 iResolution;
    float iTime;
    int iFrame;
    float iLevel;
    float v1vid_flip;
    vec4 iMouse;
    vec4 iChannelResolution[4];
};
layout(binding = 1) uniform texture2D iChannel0_texture;
layout(binding = 2) uniform sampler iChannel0_sampler;
#define iChannel0 sampler2D(iChannel0_texture, iChannel0_sampler)
"#;
        let footer = r#"
void main() {
    vec4 v1vid_result = vec4(0.0);
    mainImage(v1vid_result, gl_FragCoord.xy);
    v1vid_color = v1vid_result;
}
"#;
        let wrapped = format!("{header}{source}{footer}");
        let mut frontend = naga::front::glsl::Frontend::default();
        frontend
            .parse(
                &naga::front::glsl::Options {
                    stage: naga::ShaderStage::Fragment,
                    defines: Default::default(),
                },
                &wrapped,
            )
            .expect("the rewritten shader parses");
    }

    #[test]
    fn a_source_without_samplers_is_left_alone() {
        assert!(rewrite("void mainImage(out vec4 o, vec2 F) { o = vec4(1.0); }").is_none());
    }

    #[test]
    fn the_channels_a_source_uses_are_collected() {
        let source = r#"
// iChannel3 appears only in this comment.
void mainImage(out vec4 o, vec2 F) {
    o = texture(iChannel0, F) + texture(iChannel2, F);
}
"#;

        assert_eq!(
            referenced_channels(source),
            Some([true, false, true, false])
        );
    }

    #[test]
    fn a_source_using_no_channel_reports_none_in_use() {
        assert_eq!(
            referenced_channels("void mainImage(out vec4 o, vec2 F) { o = vec4(F, 0.0, 1.0); }"),
            Some([false; 4])
        );
    }

    #[test]
    fn an_unparsable_source_has_no_channel_report() {
        assert_eq!(referenced_channels("void mainImage(out vec4 o"), None);
    }
}
