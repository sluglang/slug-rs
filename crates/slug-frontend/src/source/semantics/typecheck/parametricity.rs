//! Whether a generic function is parametric, and which closures and
//! function values a call may pass without checking them again.

use slug_vm::{SourceSpan, Value};

use super::declarations::expression_binding;
use super::expectation::as_expected_empty;
use super::generics::{InstantiatedCandidate, first_generic_parameter};
use super::narrowing::{FlowFact, condition_facts};
use super::patterns::pattern_binding_names;
use crate::source::{
    ast::{Binary, CallArgument, Expr, ExprKind, ListElement, Parameter, Pattern},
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
/// a generic `fn<T>(list<T>, fn<bool, T>):list<T>` may as well give the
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

/// Records whether the generic function at `span`, with `body` and the
/// function-typed parameters `through`, is parametric: it passed them only
/// what they take, let none escape, and proved its result.
pub(super) fn record_parametricity(
    scoped: &Environment,
    span: &SourceSpan,
    body: &Expr,
    through: &[(String, usize, Vec<Type>)],
) {
    let names = through
        .iter()
        .map(|(name, index, _)| (name.as_str(), *index))
        .collect::<Vec<_>>();
    scoped.record_parametric(
        span.clone(),
        !scoped.unparametric()
            && !scoped.result_unproven()
            && !parameters_escape(body, &names, false),
    );
}

/// A generic function's function-typed parameters, by name and position,
/// with the types each takes; none for a function that is not generic.
pub(super) fn watched_parameters(
    parameters: &[Parameter],
    signature: &CallableSignature,
    type_parameters: &[String],
) -> Vec<(String, usize, Vec<Type>)> {
    if type_parameters.is_empty() {
        return Vec::new();
    }
    parameters
        .iter()
        .zip(&signature.parameters)
        .enumerate()
        .filter_map(|(index, (parameter, signature_parameter))| {
            match &signature_parameter.value_type {
                Type::Function(Some(types)) if !parameter.discard && !parameter.variadic => {
                    Some((parameter.name.clone(), index, types[1..].to_vec()))
                }
                _ => None,
            }
        })
        .collect()
}

/// Notes, for each function literal a call gives a parametric function,
/// whether it may go without checking its parameters: when every other
/// argument is proven to be of its parameter's type and the literal's result
/// of the one the function expects, the function passes the literal only
/// values from those.
pub(super) fn trust_closures(
    candidate: &InstantiatedCandidate,
    arguments: &[CallArgument],
    actuals: &[Type],
    piped_count: usize,
    environment: &Environment,
) {
    if candidate.bound_types.len() < actuals.len()
        || !arguments
            .iter()
            .all(|argument| matches!(argument, CallArgument::Positional(_)))
    {
        return;
    }
    let literal = |index: usize| {
        index
            .checked_sub(piped_count)
            .and_then(|index| arguments.get(index))
            .and_then(|argument| match argument {
                CallArgument::Positional(value)
                    if matches!(value.kind, ExprKind::Function { .. }) =>
                {
                    Some(value)
                }
                _ => None,
            })
    };
    // A named function of one signature, taking just the values the callee
    // passes it, one of them checked deeply on entry: called through a
    // literal that calls it by name, it is not checked.
    let reference = |index: usize, expected: &Type| -> Option<(&Expr, usize)> {
        let CallArgument::Positional(value) = arguments.get(index.checked_sub(piped_count)?)?
        else {
            return None;
        };
        let ExprKind::Name(name) = &value.kind else {
            return None;
        };
        let binding = environment.lookup(name)?;
        let [signature] = binding.callables.as_slice() else {
            return None;
        };
        let Type::Function(Some(passed)) = expected else {
            return None;
        };
        let arity = passed.len().checked_sub(1)?;
        let fits = !binding.implicit
            && !matches!(
                binding.function_kind,
                crate::source::environment::FunctionKind::Foreign
            )
            && signature.parameters.len() == arity
            && signature
                .parameters
                .iter()
                .all(|parameter| !parameter.variadic && !parameter.has_default)
            && signature
                .parameters
                .iter()
                .any(|parameter| checked_deeply(&parameter.value_type));
        fits.then_some((value, arity))
    };
    let others_proven = actuals
        .iter()
        .zip(&candidate.bound_types)
        .enumerate()
        .filter(|(index, expected)| {
            literal(*index).is_none() && reference(*index, expected.1).is_none()
        })
        .all(|(index, (actual, expected))| {
            // An empty start is of whatever collection the call made it.
            let empty = index
                .checked_sub(piped_count)
                .and_then(|index| arguments.get(index))
                .is_some_and(|argument| match argument {
                    CallArgument::Positional(value) => as_expected_empty(expected, value).is_some(),
                    _ => false,
                });
            empty || actual.is_proven_assignable_to(expected)
        });
    for (index, (actual, expected)) in actuals.iter().zip(&candidate.bound_types).enumerate() {
        if let Some((value, arity)) = reference(index, expected) {
            let trusted = others_proven && function_result_proven(actual, expected);
            environment.record_trusted_reference(value.span.clone(), trusted.then_some(arity));
            continue;
        }
        let Some(value) = literal(index) else {
            continue;
        };
        let result_proven = function_result_proven(actual, expected);
        environment.record_trusted_closure(value.span.clone(), others_proven && result_proven);
    }
}

/// Whether a function of type `actual` returns what `expected`, the function
/// type a parameter takes, says it returns.
pub(super) fn function_result_proven(actual: &Type, expected: &Type) -> bool {
    match (actual, expected) {
        (Type::Function(Some(actual)), Type::Function(Some(expected))) => {
            actual.len() == expected.len() && actual[0].is_proven_assignable_to(&expected[0])
        }
        _ => false,
    }
}

/// Whether a parameter of `value_type` is checked on entry by more than its
/// kind: a collection with elements, a record, a tuple, or a function type.
pub(super) fn checked_deeply(value_type: &Type) -> bool {
    match value_type.unfolded() {
        Type::Union(members) => members.iter().any(checked_deeply),
        Type::List(Some(_))
        | Type::Map(Some(_))
        | Type::Record { .. }
        | Type::Tuple(_)
        | Type::Function(Some(_)) => true,
        _ => false,
    }
}

/// Whether one of a generic function's function-typed `parameters`, by name
/// and position, escapes its `body`: is used other than called, given to a
/// `recur` in its own position, or piped into; inside a nested function at
/// all; or shadowed.
pub(super) fn parameters_escape(body: &Expr, parameters: &[(&str, usize)], nested: bool) -> bool {
    let watched = |name: &str| parameters.iter().any(|(parameter, _)| *parameter == name);
    let named =
        |expression: &Expr| matches!(&expression.kind, ExprKind::Name(name) if watched(name));
    let escapes = |expression: &Expr| parameters_escape(expression, parameters, nested);
    let arguments_escape = |arguments: &[CallArgument]| {
        arguments.iter().any(|argument| match argument {
            CallArgument::Positional(value)
            | CallArgument::Named { value, .. }
            | CallArgument::Spread(value) => escapes(value),
        })
    };
    let shadows = |pattern: &Pattern| {
        let mut bound = Vec::new();
        pattern_binding_names(pattern, &mut bound);
        bound.iter().any(|name| watched(name))
    };
    crate::source::stack::grow(|| {
        match &body.kind {
        ExprKind::Name(name) => watched(name),
        ExprKind::Call { callee, arguments } if named(callee) && !nested => {
            arguments_escape(arguments)
        }
        ExprKind::Binary {
            left,
            operator: Binary::Pipeline,
            right,
        } if !nested => match &right.kind {
            _ if named(right) => escapes(left),
            ExprKind::Call { callee, arguments } if named(callee) => {
                escapes(left) || arguments_escape(arguments)
            }
            _ => escapes(left) || escapes(right),
        },
        ExprKind::Recur(arguments) if !nested => {
            arguments.iter().enumerate().any(|(position, argument)| match argument {
                CallArgument::Positional(value)
                    if matches!(&value.kind, ExprKind::Name(name)
                        if parameters.iter().any(|(parameter, index)| parameter == name && *index == position)) =>
                {
                    false
                }
                CallArgument::Positional(value)
                | CallArgument::Named { value, .. }
                | CallArgument::Spread(value) => escapes(value),
            })
        }
        ExprKind::Function { parameters: inner, body: inner_body, .. } => {
            inner.iter().any(|parameter| watched(&parameter.name))
                || parameters_escape(inner_body, parameters, true)
        }
        // A function whose body is a `match` matches its arguments: the
        // subject lists its parameters, and a parameter escapes only if a
        // case binds its position.
        ExprKind::Match {
            subject: Some(subject),
            cases,
        } if subject_lists_parameters(subject, parameters)
            || matches!(&subject.kind, ExprKind::Name(name)
                if parameters.len() == 1 && parameters[0] == (name.as_str(), 0)) =>
        {
            cases.iter().any(|case| {
                case.patterns
                    .iter()
                    .any(|pattern| binds_watched(&pattern.pattern, subject, parameters))
                    || case.guard.as_ref().is_some_and(escapes)
                    || escapes(&case.value)
            })
        }
        ExprKind::Declare { pattern, .. } if shadows(pattern) => true,
        ExprKind::Match { cases, .. }
            if cases
                .iter()
                .any(|case| case.patterns.iter().any(|pattern| shadows(&pattern.pattern))) =>
        {
            true
        }
        _ => {
            let mut found = false;
            body.for_each_child(|child| found = found || escapes(child));
            found
        }
    }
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

/// Whether `subject` is the list of a function's parameters that a `match`
/// body matches, with each watched one of `parameters` in its own position.
pub(super) fn subject_lists_parameters(subject: &Expr, parameters: &[(&str, usize)]) -> bool {
    let ExprKind::List(items) = &subject.kind else {
        return false;
    };
    parameters.iter().all(|(name, index)| {
        matches!(items.get(*index), Some(ListElement::Value(Expr { kind: ExprKind::Name(item), .. })) if item == name)
    })
}

/// Whether `pattern`, a case of a `match` body over `subject`, the
/// parameters, binds one of the watched `parameters`: a list pattern does
/// unless the item at its position, or the rest past its items, discards it;
/// any other pattern but `_` binds the arguments whole.
pub(super) fn binds_watched(
    pattern: &Pattern,
    subject: &Expr,
    parameters: &[(&str, usize)],
) -> bool {
    match (pattern, &subject.kind) {
        (Pattern::Wildcard, _) => false,
        (Pattern::List { items, rest }, ExprKind::List(_)) => {
            parameters.iter().any(|(_, index)| match items.get(*index) {
                Some(item) => {
                    !matches!(item, Pattern::Wildcard) && !matches!(item, Pattern::Literal(_))
                }
                None => matches!(rest, Some(crate::source::ast::RestPattern::Binding(_))),
            })
        }
        _ => true,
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
/// cannot prove: each parameter given, positionally. A generic callee,
/// whose checks depend on its type arguments, is left to make them.
pub(super) fn enters_past_checks(
    signature: &CallableSignature,
    arguments: &[CallArgument],
) -> bool {
    signature.generic_arity == 0
        && arguments.len() == signature.parameters.len()
        && arguments
            .iter()
            .all(|argument| matches!(argument, CallArgument::Positional(_)))
        && signature
            .parameters
            .iter()
            .all(|parameter| !parameter.variadic)
}

/// Records a check of a generic call's result where its callee cannot
/// vouch for it, at a type parameter: when the callee's result is unproven,
/// which a callee declared later in the module is only known to be once the
/// module is checked, or when a type argument may come from a function
/// value, whose type nothing enforced, as `map(xs, g)` for a `g` that was
/// only checked to be a function.
pub(super) fn check_generic_result(
    callables: &[CallableSignature],
    selected: &InstantiatedCandidate,
    arguments: &[CallArgument],
    piped: &[Type],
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
    if first_generic_parameter(&signature.result).is_none() {
        return;
    }
    let unproven_function = calls_for_type_parameters(signature)
        && (piped.iter().any(holds_function_signature)
            || arguments.iter().any(|argument| match argument {
                CallArgument::Positional(value) | CallArgument::Named { value, .. } => {
                    is_unproven_function_value(value, environment)
                }
                CallArgument::Spread(_) => false,
            }));
    let unproven = unproven_function || signature.result_unproven == Some(true);
    // A check here tests nothing of the enclosing function's own type
    // parameters, so where they appear in an unproven result, the enclosing
    // function's result is unproven too, and its callers check it: even a
    // bare `T`, which nothing here can test.
    if unproven
        && selected
            .result
            .contains_part(&|part| matches!(part, Type::Generic(_)))
    {
        environment.mark_result_unproven();
    }
    if selected.result.accepts_every_value() {
        return;
    }
    if !unproven {
        if signature.result_unproven.is_none() {
            environment.record_conditional_result(
                expression.span.clone(),
                selected.result.clone(),
                selected.identity.clone(),
            );
        }
        return;
    }
    environment.record_boundary_check(&expression.span, &Type::Unknown, &selected.result, place);
}

/// Whether a call of `signature` may get values of its type parameters by
/// calling a function it is given: a parameter's type holds a function type
/// that mentions one. Only then can a function value whose type nothing
/// enforced, among the arguments, put an unchecked value where the result
/// has a type parameter; `must<T>(value:T|nil):T` gives back only what it
/// was given. A generic struct, enum, or alias applied to a type parameter
/// may hold such a function in a field or case the walk does not see, so it
/// counts as one.
fn calls_for_type_parameters(signature: &CallableSignature) -> bool {
    let mentions_parameter =
        |value_type: &Type| value_type.contains_part(&|part| matches!(part, Type::Generic(_)));
    signature.parameters.iter().any(|parameter| {
        parameter.value_type.contains_part(&|part| match part {
            Type::Function(Some(types))
            | Type::Struct(_, types)
            | Type::Enum(_, types)
            | Type::AliasApplication(_, types) => types.iter().any(mentions_parameter),
            _ => false,
        })
    })
}

/// Whether `value` may hold a function whose type the checker has but
/// nothing enforced: one that is neither a function literal nor a declared
/// function, which are checked as they are defined, but has a function type,
/// as a parameter `g:fn<num, str>` does, or holds one.
pub(super) fn is_unproven_function_value(value: &Expr, environment: &Environment) -> bool {
    if matches!(value.kind, ExprKind::Function { .. })
        || expression_binding(value, environment)
            .is_some_and(|binding| !binding.callables.is_empty())
    {
        return false;
    }
    environment
        .recorded_expression_type(&value.span)
        .is_some_and(|value_type| holds_function_signature(&value_type))
}

/// Whether a value of `value_type` is, or holds, a function of known type.
pub(super) fn holds_function_signature(value_type: &Type) -> bool {
    holds_function_signature_in(value_type, &mut Vec::new())
}

/// [`holds_function_signature`], inside the generic structs and enums
/// `entered` names, whose fields are not walked again.
fn holds_function_signature_in(value_type: &Type, entered: &mut Vec<Type>) -> bool {
    let mut holds = |value_type: &Type| holds_function_signature_in(value_type, entered);
    match value_type {
        Type::Function(signature) => signature.is_some(),
        Type::List(Some(value))
        | Type::Task(Some(value))
        | Type::Sink(Some(value))
        | Type::Source(Some(value)) => holds(value),
        Type::Map(Some((key, value))) => holds(key) || holds(value),
        Type::Tuple(values) | Type::Union(values) => values.iter().any(holds),
        Type::Record { fields, .. } => fields.iter().any(|(_, value)| holds(value)),
        Type::Struct(_, arguments) | Type::Enum(_, arguments) if arguments.is_empty() => false,
        // A generic struct or enum holds one when an argument does, or when
        // a field does once the arguments are given, as `get: fn<T>` in
        // `Box<num>`: a callee may call that field for its `T`. One the
        // checker has not seen may hold anything.
        Type::Struct(Some(identity), arguments) | Type::Enum(identity, arguments) => {
            if arguments.iter().any(&mut holds) {
                return true;
            }
            if entered.contains(value_type) {
                return false;
            }
            entered.push(value_type.clone());
            let fields = crate::source::semantic::nominal_field_types(identity, arguments);
            let held = fields.is_none_or(|fields| {
                fields
                    .iter()
                    .any(|field| holds_function_signature_in(field, entered))
            });
            entered.pop();
            held
        }
        Type::Struct(None, arguments) => arguments.iter().any(holds),
        // A recursive type holds one when its body does: a reference to
        // itself there adds nothing, and unfolding it would never end.
        Type::Recursive { body, .. } => holds(body),
        _ => false,
    }
}
