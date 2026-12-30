//! What the checker knows of a call beyond its types: what a predicate
//! selects, which map's keys a value ranges over, whether a call names its
//! function and may enter it past its checks, and which generic results are
//! checked.

use slug_vm::Value;

use super::declarations::expression_binding;
use super::generics::{InstantiatedCandidate, first_generic_parameter};
use super::narrowing::{FlowFact, condition_facts};
use crate::source::{
    ast::{CallArgument, Expr, ExprKind},
    environment::{
        CallableSignature, CheckPlace, Environment, KeyPath, Selection, SemanticBinding,
    },
    semantic::Type,
};

/// What a call of `slug.std`'s `filter` or `find` gives, narrowed by its
/// predicate: the elements the predicate holds for are those its body,
/// holding, narrows its parameter to, as `fn(a) { a.kind == "war" }`
/// narrows a union of events to its `"war"` members, so `filter` gives a
/// list of them and `find` one of them or `nil`. `None` when the callee is
/// neither or the predicate narrows nothing.
///
/// The checker knows these two by what they do, not by a type that says it:
/// a generic `fn<T>(list<T>, fn(T):bool):list<T>` may as well give the
/// elements its predicate fails. A type for predicates that narrow, as
/// TypeScript's `x is S`, would let any function say so; see
/// docs/planning/typed-slug.md.
pub(super) fn selected_by_predicate(
    callee: &Expr,
    arguments: &[CallArgument],
    result: &Type,
    environment: &Environment,
) -> Option<Type> {
    let selection = expression_binding(callee, environment)?.selection?;
    let element = match (selection, result) {
        (Selection::Every, Type::List(Some(element))) => element.as_ref().clone(),
        (Selection::First, found) => found.without_nil(),
        _ => return None,
    };
    let (parameter, body) = arguments.iter().find_map(|argument| match argument {
        CallArgument::Positional(Expr {
            kind: ExprKind::Function {
                parameters, body, ..
            },
            ..
        }) => match parameters.as_slice() {
            [parameter] if !parameter.variadic => Some((parameter, body)),
            _ => None,
        },
        _ => None,
    })?;
    // The body's one expression is the predicate's condition; a body that
    // declares names first may rebind the parameter's.
    let condition = match &body.kind {
        ExprKind::Block(values) => match values.as_slice() {
            [value] => value,
            _ => return None,
        },
        _ => body.as_ref(),
    };
    let mut scoped = environment.clone();
    scoped.declare(
        parameter.name.clone(),
        SemanticBinding::value(element.clone()),
    );
    let (holds, _) = condition_facts(condition, &scoped);
    let narrowed = holds.into_iter().rev().find_map(|fact| match fact {
        FlowFact::Binding(name, narrowed) if name == parameter.name => Some(narrowed),
        _ => None,
    })?;
    if narrowed == element || !narrowed.is_assignable_to(&element) {
        return None;
    }
    Some(match selection {
        Selection::Every => Type::List(Some(Box::new(narrowed))),
        Selection::First => Type::union([narrowed, Type::Nil]),
    })
}

/// The map `expression` names, when it is an immutable binding's or its
/// constant fields', as `empire.kills`.
pub(super) fn stable_path(expression: &Expr, environment: &Environment) -> Option<KeyPath> {
    match &expression.kind {
        ExprKind::Name(name) => {
            let binding = environment.lookup(name)?;
            binding.declared.is_none().then(|| KeyPath {
                root: name.clone(),
                binding: std::ptr::from_ref(binding) as usize,
                fields: Vec::new(),
            })
        }
        ExprKind::Index { collection, index } => {
            let ExprKind::Value(Value::Str(field)) = &index.kind else {
                return None;
            };
            let mut path = stable_path(collection, environment)?;
            path.fields.push(field.as_ref().to_owned());
            Some(path)
        }
        _ => None,
    }
}

/// The map whose keys `expression` lists: `keys(m)` for a stable `m`, or a
/// `val` bound to it.
pub(super) fn keys_source(expression: &Expr, environment: &Environment) -> Option<KeyPath> {
    match &expression.kind {
        ExprKind::Call { callee, arguments } => match (&callee.kind, arguments.as_slice()) {
            (ExprKind::Name(name), [CallArgument::Positional(map)])
                if name == "keys" && environment.lookup(name).is_some_and(|keys| keys.implicit) =>
            {
                stable_path(map, environment)
            }
            _ => None,
        },
        ExprKind::Name(name) => environment.lookup(name)?.keys_of.as_deref().cloned(),
        _ => None,
    }
}

/// Whether `index` is one of the keys of the map at `path`: a parameter
/// ranging over them, or an element of a list of them.
pub(super) fn is_key_of(index: &Expr, path: &KeyPath, environment: &Environment) -> bool {
    match &index.kind {
        ExprKind::Name(name) => environment
            .lookup(name)
            .and_then(|binding| binding.key_of.as_deref())
            .is_some_and(|of| of == path),
        ExprKind::Index { collection, .. } => {
            keys_source(collection, environment).is_some_and(|of| of == *path)
        }
        _ => false,
    }
}

/// Notes, for each function literal a call to the generic `signature`
/// gives, which parameters range over the keys of a map another argument
/// lists with `keys(m)`: those whose type is the element type of the
/// parameter that list is given to.
pub(super) fn note_key_parameters(
    signature: &CallableSignature,
    arguments: &[CallArgument],
    environment: &Environment,
) {
    if signature.generic_arity == 0 {
        return;
    }
    let positional = |index: usize| match arguments.get(index) {
        Some(CallArgument::Positional(value)) => Some(value),
        _ => None,
    };
    let sources = signature
        .parameters
        .iter()
        .enumerate()
        .filter_map(|(index, parameter)| match &parameter.value_type {
            Type::List(Some(element)) => match element.as_ref() {
                Type::Generic(generic) => {
                    Some((*generic, keys_source(positional(index)?, environment)?))
                }
                _ => None,
            },
            _ => None,
        })
        .collect::<Vec<_>>();
    if sources.is_empty() {
        return;
    }
    for (index, parameter) in signature.parameters.iter().enumerate() {
        let (Some(value), Type::Function(Some(types))) = (positional(index), &parameter.value_type)
        else {
            continue;
        };
        if !matches!(value.kind, ExprKind::Function { .. }) {
            continue;
        }
        let keyed = types[1..]
            .iter()
            .enumerate()
            .filter_map(|(position, takes)| match takes {
                Type::Generic(generic) => sources
                    .iter()
                    .find(|(source, _)| source == generic)
                    .map(|(_, path)| (position, path.clone())),
                _ => None,
            })
            .collect::<Vec<_>>();
        if !keyed.is_empty() {
            environment.record_key_parameters(value.span.clone(), keyed);
        }
    }
}

/// Whether `callee` names its function directly, so a call knows which it
/// calls: a name, or an imported module's member, as `empire.holder`, whose
/// exports are fixed when it is imported.
pub(super) fn names_function(callee: &Expr, environment: &Environment) -> bool {
    match &callee.kind {
        ExprKind::Name(_) => true,
        ExprKind::Index { collection, index } => {
            matches!(&index.kind, ExprKind::Value(Value::Str(_)))
                && matches!(&collection.kind, ExprKind::Name(_))
                && expression_binding(collection, environment)
                    .is_some_and(|module| module.module_binding)
        }
        _ => false,
    }
}

/// Whether a call of `signature` with `arguments` may enter past the
/// callee's entry checks, checking where it is the arguments the checker
/// cannot prove: each parameter given positionally, or left to its default.
/// A generic callee, whose checks depend on its type arguments, is left to
/// make them.
pub(super) fn enters_past_checks(
    signature: &CallableSignature,
    arguments: &[CallArgument],
) -> bool {
    signature.generic_arity == 0
        // A parameter left out takes its default, which is proven of its type
        // where the function is written.
        && signature
            .parameters
            .get(arguments.len()..)
            .is_some_and(|omitted| omitted.iter().all(|parameter| parameter.has_default))
        && arguments
            .iter()
            .all(|argument| matches!(argument, CallArgument::Positional(_)))
        && signature
            .parameters
            .iter()
            .all(|parameter| !parameter.variadic)
}

/// Records a check of a generic call's result where its callee cannot
/// vouch for it: a conversion, `value as T`, and a configured value,
/// `cfg(key, fallback)`, whose results are unproven at their type
/// parameter. Every other callee's result is proven: what it returns at a
/// type parameter is a value it was given, which was proven.
pub(super) fn check_generic_result(
    callables: &[CallableSignature],
    selected: &InstantiatedCandidate,
    expression: &Expr,
    environment: &Environment,
    place: CheckPlace,
) {
    let Some(signature) = callables
        .iter()
        .find(|signature| signature.identity() == selected.identity)
    else {
        return;
    };
    if !signature.result_unproven
        || first_generic_parameter(&signature.result).is_none()
        || selected.result.accepts_every_value()
    {
        return;
    }
    environment.record_boundary_check(&expression.span, &Type::Unknown, &selected.result, place);
}
