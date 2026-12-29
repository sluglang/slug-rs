//! The checker's unit tests, by theme, with the helpers they share.
//!
//! `lowering` tests the compiler's output where it depends on what the
//! checker proved; it lives here because it compiles through the checker.

use super::{
    constraints::parameter_constraints,
    generics::{
        ArgumentShape, InstantiatedCandidate, bind_arguments, infer, instantiate_candidate,
        more_specific,
    },
    *,
};
use crate::source::ast::Binary;
use crate::source::environment::Unavailable;

mod checks;
mod closed_records;
mod generics;
mod inference;
mod lowering;
mod patterns;
mod typing;

use crate::source::{
    ast::{Parameter, Prefix, TypeAnnotation},
    environment::{CallableParameter, CallableSignature},
    semantic::ResourceIdentity,
};

pub(super) fn span() -> SourceSpan {
    SourceSpan::new("test.slug", 1, 1)
}

pub(super) fn test_end() -> crate::source::SourcePosition {
    crate::source::SourcePosition { line: 1, column: 2 }
}

pub(super) fn name(name: &str) -> Expr {
    Expr::new(ExprKind::Name(name.into()), span(), test_end())
}

pub(super) fn parameter(name: &str) -> Parameter {
    Parameter {
        name: name.into(),
        discard: false,
        tags: Vec::new(),
        annotation: None,
        default: None,
        variadic: false,
    }
}

pub(super) fn analyzed_signatures(source: &str) -> HashMap<String, CallableSignature> {
    let tokens = super::super::Lexer::new("test.slug", source)
        .tokens()
        .expect("source lexes");
    let expressions = super::super::Parser::new(tokens)
        .parse()
        .expect("source parses");
    analyze_with_imports(&expressions, ImportSnapshots::new(), None)
        .expect("source analyzes")
        .snapshot
        .exports
        .into_iter()
        .map(|(name, binding)| {
            let signature = binding
                .callables
                .into_iter()
                .next()
                .expect("exported function has one signature");
            (name, signature)
        })
        .collect()
}

/// The runtime checks the checker records for `source`, by line: each
/// as its line, its place, and its expected type.
pub(super) fn recorded_checks(source: &str) -> Vec<(u32, CheckPlace, String)> {
    let tokens = super::super::Lexer::new("test.slug", source)
        .tokens()
        .expect("source lexes");
    let expressions = super::super::Parser::new(tokens)
        .parse()
        .expect("source parses");
    let mut checks = analyze_with_imports(&expressions, ImportSnapshots::new(), None)
        .expect("source analyzes")
        .boundary_checks
        .into_iter()
        .flat_map(|(span, checks)| {
            checks
                .into_iter()
                .map(move |check| (span.line, check.place, check.expected.to_string()))
        })
        .collect::<Vec<_>>();
    checks.sort_by(|left, right| format!("{left:?}").cmp(&format!("{right:?}")));
    checks
}

/// How many annotation checks `source` compiles to.
pub(super) fn check_count(source: &str) -> usize {
    let program =
        compile_with_builtins(source).unwrap_or_else(|error| panic!("{source}: {}", error.message));
    (0..program.chunk_count())
        .map(|index| {
            program
                .chunk(index)
                .expect("existing chunk")
                .code
                .iter()
                .filter(|instruction| instruction.opcode == slug_vm::PackedOpcode::CheckFailed)
                .count()
        })
        .sum::<usize>()
}

/// A function's code past the checks of its annotated parameters, each
/// `GetLocal, CheckKinds, Pop` for a kind, or `GetLocal, MatchCase,
/// Jump, CheckFailed, Pop` for a type of parts, which a test of its body
/// looks past.
pub(super) fn without_entry_checks(
    mut opcodes: Vec<slug_vm::PackedOpcode>,
) -> Vec<slug_vm::PackedOpcode> {
    use slug_vm::PackedOpcode::{CheckFailed, CheckKinds, GetLocal, Jump, MatchCase, Pop};
    loop {
        if opcodes.starts_with(&[GetLocal, CheckKinds, Pop]) {
            opcodes.drain(..3);
        } else if opcodes.starts_with(&[GetLocal, MatchCase, Jump, CheckFailed, Pop]) {
            opcodes.drain(..5);
        } else {
            return opcodes;
        }
    }
}

/// `source` compiled as the desktop host compiles it, with its builtin
/// contract's names and types, as `len`'s.
pub(super) fn compile_with_builtins(source: &str) -> Result<slug_vm::Program, SourceError> {
    let contract = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../lib/slug/builtin.slug"
    ));
    super::super::compile_with_resolver(
        "test.slug",
        source,
        None,
        |name| {
            if name != "slug.builtin" {
                return Err(Unavailable::CannotLoad(format!("no module `{name}` here")));
            }
            super::super::compile_with_resolver(
                "<slug.builtin>",
                contract,
                Some("slug.builtin"),
                |_| {
                    Err(Unavailable::CannotLoad(
                        "the builtin contract imports nothing".into(),
                    ))
                },
                super::super::no_assets,
            )
            .map(|compiled| compiled.snapshot)
            .map_err(|error| Unavailable::DoesNotCompile(Box::new(error)))
        },
        super::super::no_assets,
    )
    .map(|compiled| compiled.program)
}

pub(super) fn compiles(source: &str) {
    compile_with_builtins(source).unwrap_or_else(|error| panic!("{}", error.message));
}

pub(super) fn refuses(source: &str, message: &str) {
    let error = compile_with_builtins(source).expect_err(message);
    assert!(error.message.contains(message), "{}", error.message);
}

pub(super) fn binary(left: Expr, operator: Binary, right: Expr) -> Expr {
    Expr::new(
        ExprKind::Binary {
            left: Box::new(left),
            operator,
            right: Box::new(right),
        },
        span(),
        test_end(),
    )
}

pub(super) fn candidate(bound_types: Vec<Type>) -> InstantiatedCandidate {
    InstantiatedCandidate {
        bound_types,
        undetermined: None,
        generic_arity: 0,
        non_variadic: true,
        uses_empty_variadic: false,
        result: Type::Unknown,
        identity: CallableSignature {
            generic_arity: 0,
            generic_base: 0,
            type_parameter_names: Vec::new(),
            parameters: Vec::new(),
            result: Type::Unknown,
            result_unproven: false,
            bounds: Vec::new(),
        }
        .identity(),
    }
}
