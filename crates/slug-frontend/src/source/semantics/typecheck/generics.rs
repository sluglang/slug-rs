//! Generic calls: instantiating a candidate signature, binding its
//! arguments, and inferring its type parameters.

use std::collections::HashMap;

use slug_vm::{CallableIdentity, SourceSpan};

use super::calls::expected_seed;
use super::type_relations::{holds_unknown, is_dynamic_operation_type};
use super::{require, require_substituted};
use crate::source::{
    SourceError, SourceErrorCode,
    ast::TypeAnnotation,
    environment::{CallableParameter, CallableSignature, Environment},
    semantic::{Type, resolve_static_annotation, substitute},
};

#[derive(Clone)]
pub(super) struct InstantiatedCandidate {
    pub(super) bound_types: Vec<Type>,
    /// The name of a type parameter the result has that nothing in the call
    /// determined, which leaves that part of the result untyped.
    pub(super) undetermined: Option<String>,
    pub(super) generic_arity: usize,
    pub(super) non_variadic: bool,
    pub(super) uses_empty_variadic: bool,
    pub(super) result: Type,
    pub(super) identity: CallableIdentity,
}

#[derive(Clone, Copy)]
pub(super) enum ArgumentShape<'a> {
    Positional,
    Named(&'a str),
    Spread,
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(super) fn instantiate_candidate(
    signature: &CallableSignature,
    arguments: &[ArgumentShape<'_>],
    actuals: &[Type],
    explicit: Option<&Vec<TypeAnnotation>>,
    type_parameters: &[String],
    span: &SourceSpan,
    environment: &Environment,
    report_mismatch: bool,
    expected_result: Option<&Type>,
) -> Result<Option<InstantiatedCandidate>, SourceError> {
    let mut substitutions = if explicit.is_none()
        && let Some(expected) = expected_result
    {
        expected_seed(signature, actuals, expected, span)
    } else {
        HashMap::new()
    };
    // The parameters of the functions a generic literal is written in are
    // fixed types in it: each stands for itself, which an argument must be.
    for index in 0..signature.generic_base {
        substitutions.insert(index, Type::Generic(index));
    }
    if let Some(explicit) = explicit {
        if explicit.len() != signature.generic_arity {
            if report_mismatch {
                return Err(SourceError::semantic(
                    SourceErrorCode::InvalidTypeArguments,
                    "wrong number of type arguments",
                    span.clone(),
                ));
            }
            return Ok(None);
        }
        for (index, value) in explicit.iter().enumerate() {
            let value = resolve_static_annotation(value, type_parameters, span, environment)?;
            substitutions.insert(signature.generic_base + index, value);
        }
    }
    let Some(bound) = bind_arguments(&signature.parameters, arguments, actuals) else {
        return Ok(None);
    };
    for (_, parameter, actual) in &bound.values {
        let actual = (*actual).clone();
        if holds_unknown(&actual) {
            continue;
        }
        if let Err(error) = crate::source::semantic::with_type_parameter_names(
            &signature.type_parameter_names,
            || infer(&parameter.value_type, &actual, &mut substitutions, span),
        ) {
            if report_mismatch {
                if let Some(index) = first_generic_parameter(&parameter.value_type)
                    && index >= signature.generic_base
                    && let Some(inferred) = substitutions.get(&index)
                {
                    let name = signature
                        .type_parameter_names
                        .get(index)
                        .cloned()
                        .unwrap_or_else(|| format!("T{index}"));
                    // A record written as a value prints as `{| ... |}`,
                    // as a closed record type does, and an open record type
                    // as `{...}`, so the two are told apart in the message.
                    let message = format!(
                        "{} (generic {name} was inferred as {})",
                        error.message,
                        inferred.diagnostic_display()
                    );
                    return Err(SourceError {
                        expected: error.expected,
                        actual: error.actual,
                        ..SourceError::semantic(error.code, message, span.clone())
                    });
                }
                return Err(error);
            }
            return Ok(None);
        }
    }
    // A bounded type argument is its literal's type widened, and must meet
    // its bound.
    for (index, bound) in signature
        .bounds
        .iter()
        .enumerate()
        .skip(signature.generic_base)
    {
        let (Some(bound), Some(argument)) = (bound, substitutions.get(&index)) else {
            continue;
        };
        let argument = argument.widen_literal_record();
        if !holds_unknown(&argument) && !argument.meets_bound(bound) {
            if report_mismatch {
                let name = signature
                    .type_parameter_names
                    .get(index)
                    .cloned()
                    .unwrap_or_else(|| format!("T{index}"));
                return Err(SourceError::semantic(
                    SourceErrorCode::TypeMismatch,
                    format!(
                        "{} does not meet {name}'s bound {bound}: it must have each field the \
                         bound lists, of exactly its type",
                        argument.diagnostic_display()
                    ),
                    span.clone(),
                ));
            }
            return Ok(None);
        }
        substitutions.insert(index, argument);
    }
    // Inference reads the arguments in turn, and a later one may widen a type
    // argument an earlier one was accepted under, so each must conform to its
    // parameter as it is now.
    for (_, parameter, actual) in &bound.values {
        if holds_unknown(actual) {
            continue;
        }
        if let Err(error) = crate::source::semantic::with_type_parameter_names(
            &signature.type_parameter_names,
            || require_substituted(&parameter.value_type, &substitutions, actual, span),
        ) {
            if report_mismatch {
                return Err(error);
            }
            return Ok(None);
        }
    }
    let bound_types = bound
        .values
        .iter()
        .map(|(_, parameter, _)| substitute(&parameter.value_type, &substitutions).widen_unknown())
        .collect();
    let undetermined = (signature.generic_base..signature.generic_base + signature.generic_arity)
        .find(|index| {
            !substitutions.contains_key(index)
                && signature
                    .result
                    .contains_part(&|part| matches!(part, Type::Generic(i) if i == index))
        })
        .map(|index| {
            signature
                .type_parameter_names
                .get(index)
                .cloned()
                .unwrap_or_else(|| format!("T{index}"))
        });
    Ok(Some(InstantiatedCandidate {
        bound_types,
        undetermined,
        generic_arity: signature.generic_arity,
        non_variadic: !signature
            .parameters
            .last()
            .is_some_and(|parameter| parameter.variadic),
        uses_empty_variadic: bound.uses_empty_variadic,
        result: substitute(&signature.result, &substitutions),
        identity: signature.identity(),
    }))
}

pub(super) fn first_generic_parameter(value_type: &Type) -> Option<usize> {
    match value_type {
        Type::Generic(index) => Some(*index),
        Type::List(Some(value))
        | Type::Task(Some(value))
        | Type::Sink(Some(value))
        | Type::Source(Some(value)) => first_generic_parameter(value),
        Type::Map(Some((key, value))) => {
            first_generic_parameter(key).or_else(|| first_generic_parameter(value))
        }
        // A polymorphic type's own parameters are not the caller's.
        Type::Poly { signature, .. } => signature.iter().find_map(|part| {
            first_generic_parameter(part)
                .filter(|index| *index < crate::source::semantic::POLY_BASE)
        }),
        Type::Function(Some(values))
        | Type::Tuple(values)
        | Type::Union(values)
        | Type::AliasApplication(_, values) => values.iter().find_map(first_generic_parameter),
        Type::Recursive { body, .. } => first_generic_parameter(body),
        Type::Record { fields, .. } => fields
            .iter()
            .find_map(|(_, value)| first_generic_parameter(value)),
        Type::Struct(_, arguments) | Type::Enum(_, arguments) => {
            arguments.iter().find_map(first_generic_parameter)
        }
        Type::Never
        | Type::Unknown
        | Type::Any
        | Type::Nil
        | Type::Bool
        | Type::Num
        | Type::Str
        | Type::Text(_)
        | Type::Number(_)
        | Type::Bytes
        | Type::Resource(_)
        | Type::List(None)
        | Type::Map(None)
        | Type::Function(None)
        | Type::Task(None)
        | Type::Sink(None)
        | Type::Source(None)
        | Type::Schema
        | Type::RecursionVar(_) => None,
    }
}

pub(super) struct BoundArguments<'a> {
    pub(super) values: Vec<(usize, &'a CallableParameter, &'a Type)>,
    pub(super) uses_empty_variadic: bool,
}

pub(super) fn bind_arguments<'a>(
    parameters: &'a [CallableParameter],
    arguments: &[ArgumentShape<'_>],
    actuals: &'a [Type],
) -> Option<BoundArguments<'a>> {
    if arguments
        .iter()
        .any(|argument| matches!(argument, ArgumentShape::Spread))
    {
        // Positional arguments for at least the fixed parameters, the rest
        // of them the variadic parameter's, then one spread of a typed list,
        // whose elements it takes too: `statement.query(prepared,
        // ...parameters)`, or `log("tag:", ...values)`.
        let variadic = parameters.len().checked_sub(1)?;
        if let Some((ArgumentShape::Spread, leading)) = arguments.split_last()
            && leading
                .iter()
                .all(|argument| matches!(argument, ArgumentShape::Positional))
            && parameters[variadic].variadic
            && leading.len() >= variadic
            && let Type::List(Some(element)) = &actuals[leading.len()]
        {
            let mut values = actuals
                .iter()
                .take(leading.len())
                .enumerate()
                .map(|(index, actual)| {
                    let at = index.min(variadic);
                    (at, &parameters[at], actual)
                })
                .collect::<Vec<_>>();
            values.push((variadic, &parameters[variadic], element.as_ref()));
            return Some(BoundArguments {
                values,
                uses_empty_variadic: false,
            });
        }
        return None;
    }
    let variadic = parameters
        .last()
        .is_some_and(|parameter| parameter.variadic);
    let fixed = parameters.len() - usize::from(variadic);
    let mut assigned = vec![false; parameters.len()];
    let mut bound = Vec::new();
    let mut positional = 0usize;
    let mut variadic_supplied = false;
    for (argument, actual) in arguments.iter().zip(actuals) {
        let index = match argument {
            ArgumentShape::Positional => {
                let index = if positional < fixed {
                    positional
                } else if variadic {
                    parameters.len() - 1
                } else {
                    return None;
                };
                positional += 1;
                if index < fixed {
                    assigned[index] = true;
                } else {
                    variadic_supplied = true;
                }
                index
            }
            ArgumentShape::Named(name) => {
                let index = parameters
                    .iter()
                    .position(|parameter| parameter.label.as_deref() == Some(*name))?;
                if assigned[index] {
                    return None;
                }
                assigned[index] = true;
                if parameters[index].variadic {
                    variadic_supplied = true;
                }
                index
            }
            ArgumentShape::Spread => unreachable!("spread calls were handled above"),
        };
        // A variadic parameter given by name takes a list of its values, as
        // `collect(rest = [2, 3])`, so the list's elements are its arguments.
        let actual = match (argument, actual) {
            (ArgumentShape::Named(_), Type::List(Some(element))) if parameters[index].variadic => {
                element.as_ref()
            }
            _ => actual,
        };
        bound.push((index, &parameters[index], actual));
    }
    if parameters
        .iter()
        .enumerate()
        .any(|(index, parameter)| !assigned[index] && !parameter.has_default && !parameter.variadic)
    {
        return None;
    }
    Some(BoundArguments {
        values: bound,
        uses_empty_variadic: variadic && !variadic_supplied,
    })
}

pub(super) fn more_specific(left: &InstantiatedCandidate, right: &InstantiatedCandidate) -> bool {
    if left.bound_types.len() != right.bound_types.len()
        || !left
            .bound_types
            .iter()
            .zip(&right.bound_types)
            .all(|(left, right)| left.is_assignable_to(right))
    {
        return false;
    }
    let type_or_generic_more_specific = left
        .bound_types
        .iter()
        .zip(&right.bound_types)
        .any(|(left, right)| !right.is_assignable_to(left))
        || left.generic_arity < right.generic_arity;
    type_or_generic_more_specific || (left.non_variadic && right.uses_empty_variadic)
}

/// Whether a type argument read from a map literal gives way to `actual`, a
/// declared record type the literal meets, as a state that `load` writes out
/// does to the `State` that `update` returns. Two literals are never joined,
/// and a closed record type is kept.
pub(super) fn gives_way(literal: &Type, actual: &Type) -> bool {
    matches!(literal, Type::Record { map: true, .. })
        && matches!(
            actual,
            Type::Record {
                map: false,
                closed: false,
                ..
            }
        )
        && !actual.is_assignable_to(literal)
        && literal.is_assignable_to(actual)
}

pub(super) fn infer(
    expected: &Type,
    actual: &Type,
    substitutions: &mut HashMap<usize, Type>,
    span: &SourceSpan,
) -> Result<(), SourceError> {
    if let Type::Generic(index) = expected {
        if matches!(actual, Type::Unknown) {
            return Ok(());
        }
        // A type argument may include `nil`: `T` is then `str|nil`, and a
        // body cannot assume a `T` is not `nil`.
        if let Some(previous) = substitutions.get(index) {
            // `nil` where `T` is known widens it, so `or(result, nil)` is a
            // `T|nil`; any other disagreement is an error.
            if !actual.is_assignable_to(previous)
                && (*actual == Type::Nil || *previous == Type::Nil)
            {
                let widened = Type::union([previous.clone(), actual.clone()]);
                substitutions.insert(*index, widened);
                return Ok(());
            }
            if gives_way(previous, actual) {
                substitutions.insert(*index, actual.clone());
                return Ok(());
            }
            return require(previous, actual, span);
        }
        substitutions.insert(*index, actual.clone());
        return Ok(());
    }
    if matches!(expected, Type::Map(_)) && matches!(actual, Type::Record { map: true, .. }) {
        return infer(expected, &actual.as_map(), substitutions, span);
    }
    if matches!(expected, Type::Record { map: false, .. }) && matches!(actual, Type::Record { .. })
    {
        return infer_record(expected, actual, substitutions, span);
    }
    match (expected, actual) {
        (Type::Poly { .. }, Type::Function(Some(_)) | Type::Poly { .. }) => {
            infer_poly(expected, actual, substitutions, span)
        }
        // A polymorphic function where a function of one type is: it is at
        // the types the parameters known so far give it.
        (Type::Function(Some(wanted)), Type::Poly { .. }) => {
            infer_instance(expected, wanted, actual, substitutions, span)
        }
        (Type::Union(expected), actual) => infer_union(expected, actual, substitutions, span),
        (Type::List(Some(expected)), Type::List(Some(actual))) => {
            infer(expected, actual, substitutions, span)
        }
        (Type::List(Some(_)), Type::Tuple(_)) => {
            infer(expected, &actual.as_list(), substitutions, span)
        }
        (Type::Sink(Some(expected)), Type::Sink(Some(actual)))
        | (Type::Source(Some(expected)), Type::Source(Some(actual)))
        | (Type::Task(Some(expected)), Type::Task(Some(actual))) => {
            infer_payload(expected, actual, substitutions, span)
        }
        (
            Type::Map(Some((expected_key, expected_value))),
            Type::Map(Some((actual_key, actual_value))),
        ) => {
            infer(expected_key, actual_key, substitutions, span)?;
            infer(expected_value, actual_value, substitutions, span)
        }
        (Type::Enum(expected_enum, expected), Type::Enum(actual_enum, actual))
            if expected_enum == actual_enum && expected.len() == actual.len() =>
        {
            for (expected, actual) in expected.iter().zip(actual) {
                infer(expected, actual, substitutions, span)?;
            }
            Ok(())
        }
        // A payload case's struct shares its enum's type parameters.
        (Type::Enum(expected_enum, expected), Type::Struct(Some(case), actual))
            if case.case_enum().as_ref() == Some(expected_enum)
                && expected.len() == actual.len() =>
        {
            for (expected, actual) in expected.iter().zip(actual) {
                infer(expected, actual, substitutions, span)?;
            }
            Ok(())
        }
        (
            Type::Struct(Some(expected_schema), expected),
            Type::Struct(Some(actual_schema), actual),
        ) if expected_schema == actual_schema && expected.len() == actual.len() => {
            for (expected, actual) in expected.iter().zip(actual) {
                infer(expected, actual, substitutions, span)?;
            }
            Ok(())
        }
        (Type::Tuple(expected), Type::Tuple(actual)) if expected.len() == actual.len() => {
            for (expected, actual) in expected.iter().zip(actual) {
                infer(expected, actual, substitutions, span)?;
            }
            Ok(())
        }
        // A function's result is covariant and its parameters contravariant:
        // one that accepts more than a parameter's type will do.
        (Type::Function(Some(expected)), Type::Function(Some(actual)))
            if expected.len() == actual.len() =>
        {
            let mut pairs = expected.iter().zip(actual);
            if let Some((expected, actual)) = pairs.next() {
                infer(expected, actual, substitutions, span)?;
            }
            for (expected, actual) in pairs {
                infer_parameter(expected, actual, substitutions, span)?;
            }
            Ok(())
        }
        _ => require_substituted(expected, substitutions, actual, span),
    }
}

/// Infers from the fields `actual` has of the record type `expected`. A
/// field that does not conform is reported with the whole record.
fn infer_record(
    expected: &Type,
    actual: &Type,
    substitutions: &mut HashMap<usize, Type>,
    span: &SourceSpan,
) -> Result<(), SourceError> {
    if let Type::Record { fields, .. } = expected {
        for (name, expected) in fields.iter() {
            if let Some(actual) = actual.record_field(name) {
                let _ = infer(expected, actual, substitutions, span);
            }
        }
    }
    require_substituted(expected, substitutions, actual, span)
}

/// `poly`, a polymorphic function type, as the function of the type
/// `expected`, a signature, asks of it: its own type parameters are the ones
/// the parameters `expected` gives it, and its result, fix. `None` where a
/// parameter is left open, or `expected` is not of its shape.
pub(in crate::source) fn instantiate_poly(poly: &Type, expected: &[Type]) -> Option<Type> {
    let Type::Poly {
        first,
        names,
        signature,
        bounds,
    } = poly
    else {
        return None;
    };
    if signature.len() != expected.len() {
        return None;
    }
    let span = SourceSpan::new("<internal>", 1, 1);
    let mut bound = HashMap::new();
    pin_other_generics(signature, *first..*first + names.0.len(), &mut bound);
    for (parameter, given) in signature.iter().zip(expected).skip(1) {
        infer(parameter, given, &mut bound, &span).ok()?;
    }
    // What the parameters leave open, the result fixes.
    let mut from_result = HashMap::new();
    let _ = infer(&signature[0], &expected[0], &mut from_result, &span);
    for index in *first..*first + names.0.len() {
        if let std::collections::hash_map::Entry::Vacant(slot) = bound.entry(index) {
            slot.insert(from_result.get(&index)?.clone());
        }
    }
    if !meets_bounds(bounds, *first, &bound) {
        return None;
    }
    Some(Type::Function(Some(
        signature
            .iter()
            .map(|part| substitute(part, &bound))
            .collect(),
    )))
}

/// Whether `given`, a function generic in its own parameters or a
/// polymorphic type, is at least as general as the polymorphic type
/// `expected`: the expected type's parameters are held opaque, and the
/// given function's own are inferred from them, as a call infers them.
pub(in crate::source) fn generalises(given: &Type, expected: &Type) -> bool {
    let Type::Poly {
        first: wanted_first,
        signature: wanted,
        bounds: wanted_bounds,
        ..
    } = expected
    else {
        return false;
    };
    // The given type's own parameters, apart from the expected type's, which
    // may be numbered alike.
    let apart = crate::source::semantic::POLY_BASE / 2;
    let (parts, own, own_bounds) = match given {
        Type::Function(Some(parts)) => (
            parts.clone(),
            crate::source::semantic::own_generics(parts),
            Vec::new(),
        ),
        Type::Poly {
            first,
            names,
            signature,
            bounds,
        } => {
            let renamed = (0..names.0.len())
                .map(|offset| (first + offset, Type::Generic(apart + offset)))
                .collect();
            (
                signature
                    .iter()
                    .map(|part| crate::source::semantic::substitute_known(part, &renamed))
                    .collect(),
                (apart..apart + names.0.len()).collect(),
                bounds.clone(),
            )
        }
        _ => return false,
    };
    if parts.len() != wanted.len() {
        return false;
    }
    let span = SourceSpan::new("<internal>", 1, 1);
    let mut bound = HashMap::new();
    pin_other_generics(&parts, own.iter().copied(), &mut bound);
    for (parameter, rigid) in parts.iter().zip(wanted).skip(1) {
        if infer(parameter, rigid, &mut bound, &span).is_err() {
            return false;
        }
    }
    let mut from_result = HashMap::new();
    let _ = infer(&parts[0], &wanted[0], &mut from_result, &span);
    for index in own {
        if let std::collections::hash_map::Entry::Vacant(slot) = bound.entry(index) {
            let Some(value) = from_result.get(&index) else {
                return false;
            };
            slot.insert(value.clone());
        }
    }
    // The given function's bounds must hold of what its parameters are at,
    // where each of the expected type's parameters is its bound: all that is
    // known of it. One with no bound is a type of which nothing is known.
    let rigid = wanted_bounds
        .iter()
        .enumerate()
        .filter_map(|(offset, bound)| bound.clone().map(|bound| (wanted_first + offset, bound)))
        .collect::<HashMap<_, _>>();
    let held = bound
        .iter()
        .map(|(index, value)| (*index, substitute_kept(value, &rigid)))
        .collect::<HashMap<_, _>>();
    if !meets_bounds(&own_bounds, apart, &held) {
        return false;
    }
    let instance = parts
        .iter()
        .map(|part| substitute(part, &bound))
        .collect::<Vec<_>>();
    // The function it is at those types takes what the type takes, and gives
    // what it gives.
    Type::Function(Some(instance)).is_assignable_to(&Type::Function(Some(wanted.clone())))
}

/// `value` with the type parameters in `with` replaced and the rest kept.
fn substitute_kept(value: &Type, with: &HashMap<usize, Type>) -> Type {
    crate::source::semantic::substitute_known(value, with)
}

/// Whether each type parameter that has a bound, those of a polymorphic type
/// from `first`, is at a type that meets it, as a bounded call's argument
/// must: widened as a literal's type is, and having each field of the bound
/// at exactly its type. A type of which nothing is known meets none.
fn meets_bounds(bounds: &[Option<Type>], first: usize, values: &HashMap<usize, Type>) -> bool {
    bounds.iter().enumerate().all(|(offset, bound)| {
        let Some(bound) = bound else {
            return true;
        };
        let Some(value) = values.get(&(first + offset)) else {
            return false;
        };
        let value = value.widen_literal_record();
        // A type parameter of the function around is as its own bound says.
        let nothing_known = matches!(value, Type::Generic(index)
            if index >= crate::source::semantic::type_parameters_in_scope());
        !nothing_known && (holds_unknown(&value) || value.meets_bound(bound))
    })
}

/// Pins to itself each type parameter in `parts` that is not among `own`, so
/// that inference leaves it alone: the function it is in is fixed there.
fn pin_other_generics(
    parts: &[Type],
    own: impl IntoIterator<Item = usize>,
    bound: &mut HashMap<usize, Type>,
) {
    let own = own.into_iter().collect::<Vec<_>>();
    let found = std::cell::RefCell::new(Vec::new());
    for part in parts {
        part.contains_part(&|part| {
            if let Type::Generic(index) = part {
                found.borrow_mut().push(*index);
            }
            false
        });
    }
    for index in found.into_inner() {
        if !own.contains(&index) {
            bound.insert(index, Type::Generic(index));
        }
    }
}

/// Infers from the polymorphic function `actual` where the function type
/// `expected`, of signature `wanted`, is: it is at the types the parameters
/// known so far give it.
fn infer_instance(
    expected: &Type,
    wanted: &[Type],
    actual: &Type,
    substitutions: &mut HashMap<usize, Type>,
    span: &SourceSpan,
) -> Result<(), SourceError> {
    let known = wanted
        .iter()
        .map(|part| substitute(part, substitutions))
        .collect::<Vec<_>>();
    match instantiate_poly(actual, &known) {
        Some(instance) => infer(expected, &instance, substitutions, span),
        None => require_substituted(expected, substitutions, actual, span),
    }
}

/// Infers from a function generic in its own parameters, `actual`, where the
/// polymorphic type `expected` is: what its parts say of the type parameters
/// around it, as `A` in `fn<T>(T, A):T`. Its own parameters stand for
/// themselves, so they are fixed while its parts are matched, and none is
/// inferred; whether it is of the type is for the assignability check.
fn infer_poly(
    expected: &Type,
    actual: &Type,
    substitutions: &mut HashMap<usize, Type>,
    span: &SourceSpan,
) -> Result<(), SourceError> {
    let Type::Poly {
        first,
        names,
        signature,
        ..
    } = expected
    else {
        return require_substituted(expected, substitutions, actual, span);
    };
    let given = match actual {
        Type::Poly { signature, .. } => signature.clone(),
        Type::Function(Some(given)) => {
            let own = crate::source::semantic::own_generics(given);
            if own.len() != names.0.len() {
                return require_substituted(expected, substitutions, actual, span);
            }
            let renamed = own
                .iter()
                .enumerate()
                .map(|(offset, index)| (*index, Type::Generic(first + offset)))
                .collect();
            given
                .iter()
                .map(|part| crate::source::semantic::substitute_known(part, &renamed))
                .collect()
        }
        _ => return require_substituted(expected, substitutions, actual, span),
    };
    if given.len() == signature.len() {
        let mut local = substitutions.clone();
        for index in *first..*first + names.0.len() {
            local.insert(index, Type::Generic(index));
        }
        let mut pairs = signature.iter().zip(&given);
        if let Some((expected, actual)) = pairs.next() {
            let _ = infer(expected, actual, &mut local, span);
        }
        for (expected, actual) in pairs {
            let _ = infer_parameter(expected, actual, &mut local, span);
        }
        for (index, value) in local {
            if index < crate::source::semantic::POLY_BASE {
                substitutions.insert(index, value);
            }
        }
    }
    require_substituted(expected, substitutions, actual, span)
}

/// Infers from a function argument's parameter type `actual` at a position
/// whose type is `expected`: the parameter must accept every value of
/// `expected`, so a type argument already known need only conform to it.
pub(super) fn infer_parameter(
    expected: &Type,
    actual: &Type,
    substitutions: &mut HashMap<usize, Type>,
    span: &SourceSpan,
) -> Result<(), SourceError> {
    if is_dynamic_operation_type(actual) {
        return Ok(());
    }
    // With nothing left to infer, as in `list<T>` where the arguments before
    // have given `T`, the argument's parameter need only take what the
    // expected one is given.
    if !expected.contains_part(
        &|part| matches!(part, Type::Generic(index) if !substitutions.contains_key(index)),
    ) {
        return require(actual, &substitute(expected, substitutions), span);
    }
    infer(expected, actual, substitutions, span)
}

pub(super) fn infer_union(
    expected: &[Type],
    actual: &Type,
    substitutions: &mut HashMap<usize, Type>,
    span: &SourceSpan,
) -> Result<(), SourceError> {
    let mut remaining = match actual {
        Type::Union(members) => members.clone(),
        actual => vec![actual.clone()],
    };
    for expected in expected {
        if matches!(expected, Type::Generic(_)) {
            continue;
        }
        let Some(index) = remaining.iter().position(|actual| {
            let mut trial = substitutions.clone();
            infer(expected, actual, &mut trial, span).is_ok()
        }) else {
            continue;
        };
        let actual = remaining.remove(index);
        infer(expected, &actual, substitutions, span)?;
    }
    let untouched = matches!(actual, Type::Union(members) if members.len() == remaining.len());
    for expected in expected {
        if let Type::Generic(index) = expected {
            // What no other member took is the rest of the union; all of it,
            // already normalized, when none did.
            let actual = if untouched && !remaining.is_empty() {
                remaining.clear();
                actual.clone()
            } else {
                Type::union(remaining.drain(..))
            };
            if !matches!(actual, Type::Never) {
                infer(&Type::Generic(*index), &actual, substitutions, span)?;
            }
        }
    }
    require(
        &substitute(&Type::union(expected.iter().cloned()), substitutions),
        actual,
        span,
    )
}

pub(super) fn infer_payload(
    expected: &Type,
    actual: &Type,
    substitutions: &mut HashMap<usize, Type>,
    span: &SourceSpan,
) -> Result<(), SourceError> {
    let Type::Generic(index) = expected else {
        return infer(expected, actual, substitutions, span);
    };
    if matches!(actual, Type::Unknown) {
        substitutions.entry(*index).or_insert(Type::Unknown);
        return Ok(());
    }
    if let Some(previous) = substitutions.get(index) {
        return require(previous, actual, span);
    }
    substitutions.insert(*index, actual.clone());
    Ok(())
}

/// The member of `expected`, a function type or a union with function
/// members, that the declared function with `signatures` fits: one its
/// signature could be called as, with positional arguments of the
/// function type's parameter types where a result of its result type is
/// wanted. A generic signature is instantiated, a trailing defaulted
/// parameter may be left out, and a rest parameter binds what is left. An
/// overload set, with several signatures, fits nothing here.
pub(super) fn fitted_function_type(
    signatures: &[CallableSignature],
    expected: &Type,
    span: &SourceSpan,
    environment: &Environment,
) -> Option<Type> {
    let [signature] = signatures else {
        return None;
    };
    let members = match expected.unfolded() {
        Type::Union(members) => members,
        other => vec![other],
    };
    members.into_iter().find(|member| {
        let Type::Function(Some(types)) = member.unfolded() else {
            return false;
        };
        let Some((result, parameters)) = types.split_first() else {
            return false;
        };
        signature_fits(signature, result, parameters, span, environment)
    })
}

fn signature_fits(
    signature: &CallableSignature,
    result: &Type,
    parameters: &[Type],
    span: &SourceSpan,
    environment: &Environment,
) -> bool {
    if holds_unknown(result) || parameters.iter().any(holds_unknown) {
        return false;
    }
    let shapes = vec![ArgumentShape::Positional; parameters.len()];
    let Ok(Some(candidate)) = instantiate_candidate(
        signature,
        &shapes,
        parameters,
        None,
        &[],
        span,
        environment,
        false,
        Some(result),
    ) else {
        return false;
    };
    candidate.undetermined.is_none()
        && candidate.bound_types.len() == parameters.len()
        && parameters
            .iter()
            .zip(&candidate.bound_types)
            .all(|(given, parameter)| given.is_assignable_to(parameter))
        && candidate.result.is_assignable_to(result)
}
