//! Function literals: their signatures, their bodies, their declared
//! results, and the results of recursive functions inferred by trials.

use crate::source::environment::function_value_type;

use std::{collections::HashMap, rc::Rc};

use slug_vm::{SourceSpan, Value};

use super::calls::require_generic_result;
use super::constraints::{parameter_constraints, solved_parameter_types};
use super::expectation::{as_expected_tuple, expect_down};
use super::module::named_functions;
use super::narrowing::explain_ended_narrowing;
use super::type_relations::is_dynamic_operation_type;
use super::{check_expression, check_expression_with_flow, require};
use crate::source::{
    SourceEdit, SourceError, SourceErrorCode, SourceRange,
    ast::{Expr, ExprKind, Parameter, TypeAnnotation},
    environment::{CallableParameter, CallableSignature, CheckPlace, Environment, SemanticBinding},
    semantic::{Type, resolve_static_annotation},
};

/// How many times a recursive function's body is checked to find its result.
pub(super) const MAX_RECURSIVE_RESULT_ROUNDS: usize = 4;

/// The result of the function literal `value`, declared as `name` with
/// `signature`, when it calls itself and declares no result: a trial assumes
/// its calls to itself give nothing, so the paths that do not recurse give a
/// first result, and each next trial assumes the result the last one found
/// until the body gives no more than that. As a declared result would be, the
/// assumption is then proven, since the body gives only what it assumes its
/// calls do. `None` when a trial fails, its result is unknown, or the rounds
/// run out, and the function is checked as it would be otherwise.
pub(super) fn recursive_result(
    name: &str,
    signature: &CallableSignature,
    value: &Expr,
    span: &SourceSpan,
    environment: &Environment,
    type_parameters: &[String],
) -> Option<Type> {
    let ExprKind::Function {
        return_annotation: None,
        ..
    } = &value.kind
    else {
        return None;
    };
    let mut named = Vec::new();
    let itself = HashMap::from([(name.to_string(), Vec::new())]);
    named_functions(value, &itself, &[], &mut named);
    if named.is_empty() {
        return None;
    }
    let mut assumed = Type::Never;
    for _ in 0..MAX_RECURSIVE_RESULT_ROUNDS {
        let mut trial = environment.speculative();
        let mut assuming = signature.clone();
        assuming.result = assumed.clone();
        trial
            .declare_callable(name.to_string(), assuming, span)
            .ok()?;
        let types = check_expression(value, &mut trial, type_parameters)
            .ok()
            .and_then(|checked| {
                crate::source::environment::function_value_parts(&checked, signature.generic_base)
            })?;
        let found = types.first()?.clone();
        if found == Type::Never || found.clone().widen_unknown() != found {
            return None;
        }
        if assumed != Type::Never && found.is_assignable_to(&assumed) {
            return Some(assumed);
        }
        assumed = Type::union([assumed, found]);
    }
    None
}

pub(super) fn function_type(
    type_parameters: &[String],
    parameters: &[Parameter],
    result: Option<&TypeAnnotation>,
    span: &SourceSpan,
    environment: &Environment,
    inferred_parameters: Option<&HashMap<String, Type>>,
) -> Result<CallableSignature, SourceError> {
    Ok(CallableSignature {
        generic_arity: type_parameters.len(),
        generic_base: 0,
        type_parameter_names: type_parameters.to_vec(),
        parameters: parameters
            .iter()
            .map(|parameter| {
                Ok(CallableParameter {
                    label: (!parameter.discard).then(|| parameter.name.clone()),
                    value_type: parameter
                        .annotation
                        .as_ref()
                        .map(|annotation| {
                            resolve_static_annotation(
                                annotation,
                                type_parameters,
                                span,
                                environment,
                            )
                        })
                        .transpose()?
                        .or_else(|| {
                            (!parameter.discard && !parameter.variadic)
                                .then(|| {
                                    inferred_parameters
                                        .and_then(|parameters| parameters.get(&parameter.name))
                                        .cloned()
                                })
                                .flatten()
                        })
                        .unwrap_or_else(Type::universal),
                    has_default: parameter.default.is_some(),
                    variadic: parameter.variadic,
                    inferred: parameter.annotation.is_none()
                        && inferred_parameters
                            .is_some_and(|parameters| parameters.contains_key(&parameter.name)),
                })
            })
            .collect::<Result<Vec<_>, SourceError>>()?,
        result: result
            .map(|annotation| {
                resolve_static_annotation(annotation, type_parameters, span, environment)
            })
            .transpose()?
            .unwrap_or(Type::Unknown),
        result_unproven: false,
        bounds: Vec::new(),
    })
}

/// A function's type parameters' bounds, `T:{x: num}`, resolved: each a
/// record type, written out or named by an alias, that mentions none of the
/// function's type parameters.
pub(super) fn resolve_type_bounds(
    bounds: &[Option<TypeAnnotation>],
    span: &SourceSpan,
    environment: &Environment,
) -> Result<Vec<Option<Type>>, SourceError> {
    bounds
        .iter()
        .map(|bound| {
            bound
                .as_ref()
                .map(|annotation| {
                    let bound = resolve_static_annotation(annotation, &[], span, environment)?;
                    if matches!(bound.unfolded(), Type::Record { map: false, .. }) {
                        Ok(bound)
                    } else {
                        Err(SourceError::semantic(
                            SourceErrorCode::TypeMismatch,
                            format!("a type parameter's bound must be a record type, not {bound}"),
                            span.clone(),
                        ))
                    }
                })
                .transpose()
        })
        .collect()
}

/// The type parameters a function literal's annotations name: those of the
/// function it is written in, which are fixed types inside it, then its own,
/// numbered after them so that no two in scope share an index.
pub(super) fn scoped_type_parameters(own: &[String], enclosing: &[String]) -> Vec<String> {
    enclosing.iter().chain(own).cloned().collect()
}

/// `own`, a literal's bounds by its own type parameters, placed after the
/// enclosing function's, which it keeps, so a bound is found by index.
fn scoped_bounds(own: Vec<Option<Type>>, arity: usize, enclosing: usize) -> Vec<Option<Type>> {
    if arity == 0 {
        return own;
    }
    let mut own = own;
    own.resize(arity, None);
    (0..enclosing)
        .map(crate::source::semantic::type_parameter_bound)
        .chain(own)
        .collect()
}

/// What a function literal with no type parameters takes from the polymorphic
/// type expected of it: its names, bounds, and the type's parameters and
/// result, numbered after the `enclosing` parameters, as a literal's own are.
/// The literal is then generic as if it had been written `fn<T>(xs) {..}`.
struct AdoptedPoly {
    names: Vec<String>,
    bounds: Vec<Option<Type>>,
    parameters: Vec<Type>,
    result: Type,
}

fn adopt_expected_poly(
    own: &[String],
    span: &SourceSpan,
    enclosing: usize,
    environment: &Environment,
) -> Option<AdoptedPoly> {
    if !own.is_empty() {
        return None;
    }
    let Type::Poly {
        first,
        names,
        signature,
        bounds,
    } = environment.expected_poly(span)?
    else {
        return None;
    };
    let renumber = (0..names.0.len())
        .map(|offset| (first + offset, Type::Generic(enclosing + offset)))
        .collect::<HashMap<_, _>>();
    let mut types = signature
        .iter()
        .map(|part| crate::source::semantic::substitute_known(part, &renumber));
    let result = types.next()?;
    Some(AdoptedPoly {
        names: names.0.to_vec(),
        bounds,
        parameters: types.collect(),
        result,
    })
}

/// Gives each unannotated parameter of the literal at `parameters` the type
/// of the adopted polymorphic type's parameter in its place.
fn apply_adopted_parameters(
    parameters: &[Parameter],
    adopted: &AdoptedPoly,
    inferred: &mut HashMap<String, Type>,
) {
    for (parameter, wanted) in parameters.iter().zip(&adopted.parameters) {
        if parameter.annotation.is_none() && !parameter.discard && !parameter.variadic {
            inferred.insert(parameter.name.clone(), wanted.clone());
        }
    }
}

pub(super) fn callable_signature(
    expression: &Expr,
    span: &SourceSpan,
    environment: &Environment,
    enclosing: &[String],
) -> Result<Option<CallableSignature>, SourceError> {
    let ExprKind::Function {
        type_parameters: own,
        type_bounds,
        parameters,
        return_annotation,
        body,
    } = &expression.kind
    else {
        return Ok(None);
    };
    let adopted = adopt_expected_poly(own, &expression.span, enclosing.len(), environment);
    let own = adopted.as_ref().map_or(own.as_slice(), |a| &a.names);
    let type_parameters = scoped_type_parameters(own, enclosing);
    let type_parameters = type_parameters.as_slice();
    let constraints = parameter_constraints(parameters, body, environment)?;
    let mut inferred_parameters = solved_parameter_types(&constraints);
    apply_expected_parameters(
        parameters,
        &mut inferred_parameters,
        &expression.span,
        environment,
    );
    if let Some(adopted) = &adopted {
        apply_adopted_parameters(parameters, adopted, &mut inferred_parameters);
        environment.expect_literal_result(expression.span.clone(), adopted.result.clone());
    }
    let mut signature = function_type(
        type_parameters,
        parameters,
        return_annotation.as_ref(),
        span,
        environment,
        Some(&inferred_parameters),
    )?;
    // The enclosing function's parameters are fixed here, not its own.
    signature.generic_arity = own.len();
    signature.generic_base = enclosing.len();
    let own_bounds = match &adopted {
        Some(adopted) => adopted.bounds.clone(),
        None => resolve_type_bounds(type_bounds, span, environment)?,
    };
    signature.bounds = scoped_bounds(own_bounds, own.len(), enclosing.len());
    Ok(Some(signature))
}

/// Gives each unannotated parameter of the function literal at `span` the
/// type expected of it, where it is an argument or an annotated binding's
/// value, over what its body implies. Whether any was given.
pub(super) fn apply_expected_parameters(
    parameters: &[Parameter],
    inferred: &mut HashMap<String, Type>,
    span: &SourceSpan,
    environment: &Environment,
) -> bool {
    let Some(expected) = environment.expected_parameters(span) else {
        return false;
    };
    let mut applied = false;
    for (parameter, expected) in parameters.iter().zip(expected) {
        if parameter.annotation.is_none()
            && !parameter.discard
            && !parameter.variadic
            && !is_dynamic_operation_type(&expected)
        {
            inferred.insert(parameter.name.clone(), expected);
            applied = true;
        }
    }
    applied
}

pub(super) fn check_function_body(
    span: &SourceSpan,
    parameters: &[Parameter],
    signature: &CallableSignature,
    return_annotation: Option<&TypeAnnotation>,
    body: &Expr,
    environment: &Environment,
    type_parameters: &[String],
) -> Result<Type, SourceError> {
    // Diagnostics in the body name its type parameters as written, and its
    // own parameters' bounds say what their values have.
    crate::source::semantic::with_type_parameter_names(type_parameters, || {
        crate::source::semantic::with_fixed_type_parameters(type_parameters.len(), || {
            crate::source::semantic::with_type_parameter_bounds(
                signature.generic_arity > 0,
                &signature.bounds,
                || {
                    check_function_body_in_scope(
                        span,
                        parameters,
                        signature,
                        return_annotation,
                        body,
                        environment,
                        type_parameters,
                    )
                },
            )
        })
    })
}

/// `value_type`, a parameter's, as its entry check tests it: a type
/// parameter is erased, but a bounded one is checked as its bound.
pub(super) fn with_bounds_checked(value_type: &Type, bounds: &[Option<Type>]) -> Type {
    let bounds = bounds
        .iter()
        .enumerate()
        .filter_map(|(index, bound)| bound.clone().map(|bound| (index, bound)))
        .collect::<HashMap<_, _>>();
    if bounds.is_empty() {
        value_type.clone()
    } else {
        crate::source::semantic::substitute(value_type, &bounds)
    }
}

pub(super) fn check_function_body_in_scope(
    span: &SourceSpan,
    parameters: &[Parameter],
    signature: &CallableSignature,
    return_annotation: Option<&TypeAnnotation>,
    body: &Expr,
    environment: &Environment,
    type_parameters: &[String],
) -> Result<Type, SourceError> {
    crate::source::stack::grow(|| {
        let mut scoped = environment.clone();
        scoped.forget_mutable_facts();
        scoped.enter_scope();
        // A body that is a `match` without a subject matches the arguments,
        // a tuple of the parameters' types as the body sees them.
        let mut arguments = Vec::new();
        let mut parameter_checks = vec![None; parameters.len()];
        for (index, (parameter, signature_parameter)) in
            parameters.iter().zip(&signature.parameters).enumerate()
        {
            let parameter_type = &signature_parameter.value_type;
            if parameter.discard {
                arguments.push(Type::Unknown);
            }
            if !parameter.discard {
                // An unannotated parameter whose body supplies no type accepts
                // `any|nil`, but inside the body that is the checker's uncertainty,
                // not a declared type: it stays dynamic, so a result derived from
                // it, such as an accumulator returned by a recursive helper, does
                // not fail a caller's annotation.
                let inferred_nothing =
                    parameter.annotation.is_none() && *parameter_type == Type::universal();
                let element_type = if inferred_nothing {
                    Type::Unknown
                } else {
                    parameter_type.clone()
                };
                let binding_type = if parameter.variadic {
                    Type::List(Some(Box::new(element_type)))
                } else {
                    element_type
                };
                arguments.push(binding_type.clone());
                if crate::source::semantic::entry_cannot_establish(&binding_type) {
                    scoped.record_uncheckable_parameter(span, index, &binding_type);
                }
                // The body relies on the type it sees a parameter with, so the
                // function checks its argument on entry: any caller may call
                // it, as through a conversion.
                {
                    let checked = with_bounds_checked(&binding_type, &signature.bounds);
                    scoped.record_boundary_check(
                        span,
                        &Type::Unknown,
                        &checked,
                        CheckPlace::Parameter {
                            name: parameter.name.clone(),
                            index,
                            inferred: parameter.annotation.is_none(),
                        },
                    );
                    parameter_checks[index] = Some((
                        parameter.name.clone(),
                        checked,
                        parameter.annotation.is_none(),
                    ));
                }
                let mut binding = SemanticBinding::value(binding_type);
                binding.key_of = environment.key_parameter(span, index).map(Rc::new);
                scoped.declare(parameter.name.clone(), binding);
            }
            if let Some(default) = &parameter.default {
                let actual = check_expression(default, &mut scoped, type_parameters)?;
                require(parameter_type, &actual, &default.span)?;
            }
        }
        let expected = return_annotation
            .map(|annotation| {
                resolve_static_annotation(annotation, type_parameters, &body.span, environment)
            })
            .transpose()?;
        scoped.enter_function(expected.clone(), parameter_checks);
        // What the result is expected to be reaches the calls and literals
        // that make it before they are checked.
        if let Some(wanted) = expected
            .clone()
            .or_else(|| environment.expected_literal_result(span))
        {
            expect_down(result_expression(body), &wanted, &scoped);
        }
        if let ExprKind::Match { subject: None, .. } = &body.kind {
            scoped.record_implicit_subject(body.span.clone(), Type::Tuple(arguments));
        }
        let completed = check_expression_with_flow(body, &mut scoped, type_parameters)?.value_type;
        if let Some(expected) = &expected {
            check_declared_result(span, body, expected, &completed, &scoped)?;
        }
        // A literal given where its result is known, as `map(ks, fn(k) {
        // [k, rows] })` for a `list<[str, list<str>]>`, gives it.
        let completed = match (&expected, environment.expected_literal_result(span)) {
            (None, Some(wanted)) => {
                as_expected_tuple(&wanted, result_expression(body), completed, &scoped)
            }
            _ => completed,
        };
        // The function produces its body's value or any `return`'s, which were
        // each checked against `expected` where they occur.
        Ok(Type::union(
            std::iter::once(completed).chain(scoped.returned_types()),
        ))
    })
}

/// Offers to end a body declared to produce `nil` with `nil`. It is a fix
/// when the body's value comes only from assignments, which a reader may not
/// expect to have a value, and otherwise a suggestion, since the declared
/// result may be what is wrong.
pub(super) fn end_with_nil(error: SourceError, result: &Expr) -> SourceError {
    let edit = SourceEdit {
        range: SourceRange {
            start: result.end,
            end: result.end,
        },
        text: "; nil".into(),
    };
    if produces_only_assigned_values(result) {
        error.with_fix(
            "end the body with `nil`: an assignment's value is the value assigned",
            edit,
        )
    } else {
        error.with_suggestion("end the body with `nil` to produce nothing", edit)
    }
}

/// Whether an expression's value can only be an assignment's value or `nil`.
pub(super) fn produces_only_assigned_values(expression: &Expr) -> bool {
    crate::source::stack::grow(|| match &expression.kind {
        ExprKind::Assign { .. } | ExprKind::Value(Value::Nil) => true,
        ExprKind::Block(values) => values.last().is_none_or(produces_only_assigned_values),
        ExprKind::If {
            then_branch,
            else_branch,
            ..
        } => {
            produces_only_assigned_values(then_branch)
                && else_branch
                    .as_deref()
                    .is_none_or(produces_only_assigned_values)
        }
        ExprKind::Match { cases, .. } => cases
            .iter()
            .all(|case| produces_only_assigned_values(&case.value)),
        _ => false,
    })
}

/// The expression whose value a body produces: the last expression of each
/// nested block.
pub(super) fn result_expression(mut body: &Expr) -> &Expr {
    while let ExprKind::Block(values) = &body.kind
        && let Some(last) = values.last()
    {
        body = last;
    }
    body
}

/// Notes, for a function whose declared result `expected` has a type
/// parameter, whether `actual` proves it there.
/// Checks that `body`, which completes with `completed`, gives the result
/// `expected` its function declares, and notes where it must be checked.
pub(super) fn check_declared_result(
    span: &SourceSpan,
    body: &Expr,
    expected: &Type,
    completed: &Type,
    environment: &Environment,
) -> Result<(), SourceError> {
    let result = result_expression(body);
    let completed = as_expected_tuple(expected, result, completed.clone(), environment);
    require(expected, &completed, &result.span).map_err(|error| {
        let error = explain_ended_narrowing(error.with_extent(result), result, environment);
        if *expected == Type::Nil {
            end_with_nil(error, result)
        } else {
            error
        }
    })?;
    environment.record_boundary_check(span, &completed, expected, CheckPlace::Result);
    require_generic_result(&completed, expected, &result.span)?;
    Ok(())
}

/// A function literal: its signature, with its parameters' inferred or
/// expected types, and its body.
#[allow(clippy::too_many_arguments)] // One per part of the literal.
pub(super) fn check_function_literal(
    expression: &Expr,
    own_type_parameters: &[String],
    own_type_bounds: &[Option<TypeAnnotation>],
    parameters: &[Parameter],
    return_annotation: Option<&TypeAnnotation>,
    body: &Expr,
    environment: &mut Environment,
    type_parameters: &[String],
) -> Result<Type, SourceError> {
    let adopted = adopt_expected_poly(
        own_type_parameters,
        &expression.span,
        type_parameters.len(),
        environment,
    );
    let own_type_parameters = adopted
        .as_ref()
        .map_or(own_type_parameters, |adopted| &adopted.names);
    let function_type_parameters = scoped_type_parameters(own_type_parameters, type_parameters);
    let function_type_parameters = function_type_parameters.as_slice();
    let constraints = parameter_constraints(parameters, body, environment)?;
    let mut inferred_parameters = solved_parameter_types(&constraints);
    apply_expected_parameters(
        parameters,
        &mut inferred_parameters,
        &expression.span,
        environment,
    );
    if let Some(adopted) = &adopted {
        apply_adopted_parameters(parameters, adopted, &mut inferred_parameters);
        environment.expect_literal_result(expression.span.clone(), adopted.result.clone());
    }
    let mut signature = function_type(
        function_type_parameters,
        parameters,
        return_annotation,
        &expression.span,
        environment,
        Some(&inferred_parameters),
    )?;
    // The enclosing function's parameters are fixed here, not
    // its own.
    signature.generic_arity = own_type_parameters.len();
    signature.generic_base = type_parameters.len();
    let own_bounds = match &adopted {
        Some(adopted) => adopted.bounds.clone(),
        None => resolve_type_bounds(own_type_bounds, &expression.span, environment)?,
    };
    signature.bounds = scoped_bounds(own_bounds, own_type_parameters.len(), type_parameters.len());
    environment.record_function(expression.span.clone(), signature.identity());
    let actual = check_function_body(
        &expression.span,
        parameters,
        &signature,
        return_annotation,
        body,
        environment,
        function_type_parameters,
    )?;
    signature.result = return_annotation
        .as_ref()
        .map(|annotation| {
            resolve_static_annotation(
                annotation,
                function_type_parameters,
                &body.span,
                environment,
            )
        })
        .transpose()?
        .unwrap_or(actual);
    Ok(function_value_type(&signature))
}
