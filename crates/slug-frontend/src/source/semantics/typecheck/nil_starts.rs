//! `var`s declared `nil`: inferring their types from their first
//! assignments, and explaining a `nil` start in an error.

use std::rc::Rc;

use crate::fxhash::HashMap;

use slug_vm::{SourceSpan, Value};

use super::module::predeclare_functions;
use super::{Continuation, check_expression_with_flow};
use crate::source::{
    SourceEdit, SourceError, SourceErrorCode, SourceRange,
    ast::{Expr, ExprKind, Pattern},
    environment::{Environment, NilStartSite, SemanticBinding},
    semantic::Type,
};

/// Infers the type of each `var` these statements start with `nil` from a
/// trial check of them, which logs every assignment to it, including in
/// nested functions and in later code: its declared type is `nil` with the
/// type of the first one written, which later assignments must then conform
/// to. A trial that fails because of such a `var`, or that finds no
/// assignment or a first one of unknown type, leaves the `var` `any|nil`. Within a trial every such `var` is
/// dynamic and no further trial runs, so nested blocks are checked a bounded
/// number of extra times.
pub(super) fn infer_nil_starts(
    values: &[Expr],
    environment: &Environment,
    type_parameters: &[String],
    scoped: bool,
) {
    crate::source::stack::grow(|| {
        if environment.in_trial() {
            return;
        }
        let sites = values
            .iter()
            .filter_map(|value| match &value.kind {
                ExprKind::Declare {
                    mutable: true,
                    pattern: Pattern::Binding(name),
                    annotation: None,
                    value: initial,
                    ..
                } if matches!(initial.kind, ExprKind::Value(Value::Nil)) => {
                    Some((value.span.clone(), name.clone()))
                }
                _ => None,
            })
            .collect::<Vec<NilStartSite>>();
        if sites.is_empty() {
            return;
        }
        // Each round seeds every `var` with the first assignment's type the last
        // one found, so an accumulator such as `count = count + 1` is typed once
        // `count` is. The first round is final when every first assignment's
        // type is known, since none then came from a dynamic `var`; a later one
        // when it finds exactly the types it was seeded with. A trial checks no
        // assignment to these vars, so a later assignment of another type is
        // reported by the real check rather than ending the trial.
        let mut seed = HashMap::default();
        for round in 0..MAX_NIL_START_ROUNDS {
            let mut trial = environment.trial(seed.clone());
            if scoped {
                trial.enter_scope();
                predeclare_functions(values, &mut trial);
            }
            // An error in the first round, in which these vars are dynamic, is
            // not theirs, so the assignments checked before it still count.
            let mut failed = false;
            for value in values {
                match check_expression_with_flow(value, &mut trial, type_parameters) {
                    Ok(checked) if checked.continuation == Continuation::Terminates => break,
                    Ok(_) => {}
                    Err(_) if round == 0 => {
                        failed = true;
                        break;
                    }
                    Err(_) => return,
                }
            }
            let mut assignments = trial.trial_assignments();
            let mut next = HashMap::default();
            let mut settled = true;
            for site in &sites {
                let mut found = assignments.remove(site).unwrap_or_default();
                found.truncate(1);
                let known = found
                    .iter()
                    .filter(|(_, value_type)| value_type.clone().widen_unknown() == *value_type)
                    .cloned()
                    .collect::<Vec<_>>();
                let seeded = seed.get(site).map(|types: &Rc<Vec<(SourceSpan, Type)>>| {
                    Type::union(types.iter().map(|(_, value_type)| value_type.clone()))
                });
                let complete = !found.is_empty() && known.len() == found.len();
                let union = Type::union(known.iter().map(|(_, value_type)| value_type.clone()));
                settled &= known.is_empty()
                    || if round == 0 {
                        complete
                    } else {
                        seeded.as_ref() == Some(&union)
                    };
                if !known.is_empty() {
                    next.insert(site.clone(), (complete, known));
                }
            }
            if settled || failed {
                for (site, (complete, known)) in next {
                    if complete {
                        environment.infer_nil_start(site, known);
                    }
                }
                return;
            }
            seed = next
                .into_iter()
                .map(|(site, (_, known))| (site, Rc::new(known)))
                .collect();
        }
    });
}

/// Trial rounds before a `nil`-started `var` whose assignments keep changing
/// its type is left `any|nil`.
pub(super) const MAX_NIL_START_ROUNDS: usize = 3;

/// Explains a mismatch whose value is a `var` that started as `nil`. Its
/// declared type then comes from its first assignment, which the message
/// names; with none of known type it is `any|nil`, and a nested function,
/// which may run after any assignment, sees only that, so the fix is to
/// declare the type it holds.
pub(super) fn explain_nil_start(
    mut error: SourceError,
    value: &Expr,
    environment: &Environment,
) -> SourceError {
    let ExprKind::Name(name) = &value.kind else {
        return error;
    };
    if !matches!(error.code, SourceErrorCode::TypeMismatch) {
        return error;
    }
    let Some(binding) = environment.lookup(name) else {
        return error;
    };
    if binding.nil_start.is_none() {
        return error;
    }
    // What started as `nil` says better than the general hint how to type it.
    if let Some(hint) = error
        .message
        .find("; a value of any type is narrowed first")
    {
        error.message.truncate(hint);
    }
    if let Some(origin) = nil_start_origin(name, binding) {
        error.message = format!("{}: {origin}", error.message);
        return error;
    }
    let Some(expected) = error.expected.clone() else {
        return error;
    };
    let declared = if expected.split('|').any(|member| member == "nil") {
        expected.to_string()
    } else {
        format!("{expected}|nil")
    };
    error.message = format!(
        "{}: `{name}` starts as `nil`, so its type is `any|nil`; declare the type it holds, as in `var {name}:{declared} = nil`",
        error.message
    );
    error
}

/// Explains an assignment whose value fits the `var` except that it may be
/// `nil`, such as `name = find(...)` for a `var name = ""`: it names the two
/// ways out and suggests a `??` default when the type has an obvious one.
pub(super) fn explain_possible_nil(
    mut error: SourceError,
    name: &str,
    value: &Expr,
    expected: &Type,
    actual: &Type,
) -> SourceError {
    if !matches!(error.code, SourceErrorCode::TypeMismatch)
        || !matches!(actual, Type::Union(members) if members.contains(&Type::Nil))
        || expected.includes_nil()
        || !actual.without_nil().is_assignable_to(expected)
    {
        return error;
    }
    error.message = format!(
        "{}: the value may be `nil`; give a default with `??`, or declare `var {name}:{expected}|nil`",
        error.message
    );
    let default = match expected {
        Type::Str => "\"\"",
        Type::Num => "0",
        Type::Bool => "false",
        Type::List(_) => "[]",
        Type::Map(_) => "{}",
        _ => return error,
    };
    // `??` binds more loosely than arithmetic, so only a value that is
    // already a single operand takes it without parentheses.
    let bare = matches!(
        value.kind,
        ExprKind::Call { .. }
            | ExprKind::Index { .. }
            | ExprKind::Slice { .. }
            | ExprKind::Name(_)
            | ExprKind::TypeApply { .. }
    );
    let end = SourceEdit {
        range: SourceRange {
            start: value.end,
            end: value.end,
        },
        text: if bare {
            format!(" ?? {default}")
        } else {
            format!(") ?? {default}")
        },
    };
    if bare {
        error.with_suggestion(format!("use `{default}` when the value is `nil`"), end)
    } else {
        let start = value.extent_start();
        error.with_suggestion_edits(
            format!("use `{default}` when the value is `nil`"),
            vec![
                SourceEdit {
                    range: SourceRange { start, end: start },
                    text: "(".into(),
                },
                end,
            ],
        )
    }
}

/// Explains a mismatch in an assignment to a `var` that started as `nil`,
/// whose declared type its first assignment set: it names that assignment
/// and the declaration that would hold both types.
pub(super) fn explain_nil_start_assignment(
    mut error: SourceError,
    name: &str,
    binding: &SemanticBinding,
    actual: &Type,
) -> SourceError {
    let Some(origin) = nil_start_origin(name, binding) else {
        return error;
    };
    if !matches!(error.code, SourceErrorCode::TypeMismatch) {
        return error;
    }
    let declared = binding.declared.clone().unwrap_or(Type::universal());
    let both = Type::union([declared, actual.clone()]);
    error.message = format!(
        "{}: {origin}; to hold both, declare `var {name}:{both} = nil`",
        error.message
    );
    error
}

/// Where a `nil`-started `var`'s declared type came from, when its first
/// assignment set it.
pub(super) fn nil_start_origin(name: &str, binding: &SemanticBinding) -> Option<String> {
    let (span, _) = binding.nil_start.as_ref()?.assignments.first()?;
    let declared = binding.declared.clone().unwrap_or(Type::universal());
    Some(format!(
        "`{name}` is `{declared}`, from its first value `nil` and its first assignment at {}:{}",
        span.line, span.column
    ))
}
