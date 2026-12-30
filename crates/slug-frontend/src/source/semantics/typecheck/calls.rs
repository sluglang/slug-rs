//! Calls: selecting an overload, checking arguments against parameters,
//! and the results of calls through function values.

use super::nil_starts::explain_nil_start;

use std::collections::HashMap;

use slug_vm::{SourceSpan, Value};

use super::call_facts::{
    check_generic_result, enters_past_checks, names_function, note_key_parameters,
    selected_by_predicate,
};
use super::declarations::expression_binding;
use super::expectation::{as_expected_tuple, expect_down};
use super::generics::{
    ArgumentShape, InstantiatedCandidate, first_generic_parameter, gives_way, infer,
    instantiate_candidate, more_specific,
};
use super::interfaces::{check_interface_import, interface_import_arguments, names_written_out};
use super::module::imported_modules;
use super::type_relations::{holds_unknown, is_dynamic_operation_type};
use super::{check_expression, require};
use crate::source::{
    SourceError, SourceErrorCode,
    ast::{CallArgument, Expr, ExprKind},
    environment::{CallableSignature, CheckPlace, Environment, SemanticBinding},
    semantic::{Type, holds_everything, resolve_static_annotation},
};

/// The signature of a call through the polymorphic function type `poly`: its
/// own type parameters numbered after those in `scope`, which are fixed, as
/// a generic function literal's are, so each call infers them afresh.
fn poly_signature(poly: &Type, scope: &[String]) -> Option<CallableSignature> {
    let Type::Poly {
        first,
        names,
        signature,
        bounds,
    } = poly
    else {
        return None;
    };
    let renumber = (0..names.0.len())
        .map(|offset| (first + offset, Type::Generic(scope.len() + offset)))
        .collect::<HashMap<_, _>>();
    let types = signature
        .iter()
        .map(|part| crate::source::semantic::substitute_known(part, &renumber))
        .collect::<Vec<_>>();
    let (result, parameters) = types.split_first()?;
    Some(CallableSignature {
        generic_arity: names.0.len(),
        generic_base: scope.len(),
        type_parameter_names: scope.iter().chain(names.0.iter()).cloned().collect(),
        parameters: parameters
            .iter()
            .map(|value_type| crate::source::environment::CallableParameter {
                label: None,
                value_type: value_type.clone(),
                has_default: false,
                variadic: false,
                inferred: false,
            })
            .collect(),
        result: result.clone(),
        result_unproven: false,
        bounds: std::iter::repeat_n(None, scope.len())
            .chain(bounds.iter().cloned())
            .collect(),
    })
}

pub(super) fn callable_result_type(value_type: &Type) -> Type {
    match value_type {
        Type::Function(Some(signature)) => signature.first().cloned().unwrap_or(Type::Unknown),
        _ => Type::Unknown,
    }
}

/// Checks a call, after which a `var` it may assign is known only by its
/// declared type.
pub(super) fn check_call(
    callee: &Expr,
    arguments: &[CallArgument],
    expression: &Expr,
    environment: &mut Environment,
    type_parameters: &[String],
    piped: Option<Type>,
) -> Result<Type, SourceError> {
    let result = check_invocation(
        callee,
        arguments,
        expression,
        environment,
        type_parameters,
        piped,
    )?;
    environment.forget_after_call(&expression.span);
    Ok(result)
}

#[allow(clippy::too_many_lines)]
fn check_invocation(
    callee: &Expr,
    arguments: &[CallArgument],
    expression: &Expr,
    environment: &mut Environment,
    type_parameters: &[String],
    piped: Option<Type>,
) -> Result<Type, SourceError> {
    crate::source::stack::grow(|| {
        // Its argument is a literal, already checked when the asset was read.
        if crate::source::assets::is_asset(callee) {
            return Ok(Type::Bytes);
        }
        // `import<I>(name)`: the modules' exports conform to the record
        // type `I`, checked here when the names are written out and when
        // the import runs when they are not.
        if let Some(type_arguments) = interface_import_arguments(callee, environment) {
            return check_interface_import(
                type_arguments,
                arguments,
                expression,
                environment,
                type_parameters,
            );
        }
        // An import whose module names are not all written out loads modules
        // the checker cannot know, so it must say what it uses of them.
        if matches!(&callee.kind, ExprKind::Name(name) if name == "import")
            && environment
                .lookup("import")
                .is_none_or(|binding| binding.implicit)
            && !names_written_out(arguments)
        {
            return Err(SourceError::semantic(
                SourceErrorCode::UntypedImport,
                "this import's modules are computed, so their exports have no type: name the exports it uses as a record type, as `import<{map: fn(list<num>, fn(num):num):list<num>}>(name)`",
                expression.span.clone(),
            )
            .with_extent(expression));
        }
        // A static import used as a value, as `me = import("selfref")`, is
        // the map of the module's exports, as its binding is.
        if matches!(&callee.kind, ExprKind::Name(name) if name == "import")
            && environment
                .lookup("import")
                .is_none_or(|binding| binding.implicit)
            && let Some(module) = imported_modules(arguments, environment)
        {
            return Ok(module.value_type);
        }
        let callee_type = check_expression(callee, environment, type_parameters)?;
        // A function literal argument of a callee with one signature takes
        // its parameters' types from what the signature expects there, with
        // the type arguments the arguments before it give.
        let sole_signature = match &callee.kind {
            ExprKind::TypeApply { .. } => None,
            _ => expression_binding(callee, environment).and_then(|binding| {
                match binding.callables.as_slice() {
                    [signature] => Some(signature.clone()),
                    _ => None,
                }
            }),
        };
        if let Some(signature) = &sole_signature {
            note_key_parameters(signature, arguments, environment);
        }
        let expected_result = environment.expected_result(&expression.span).or_else(|| {
            sole_signature.as_ref().and_then(|signature| {
                accumulator_seed(
                    signature,
                    arguments,
                    piped.as_ref(),
                    environment,
                    type_parameters,
                )
            })
        });
        // A function value's parameter types, which are not its own type
        // parameters: a declared function given to one may fit them.
        let value_parameters = match (&sole_signature, &callee_type) {
            (None, Type::Function(Some(types))) => types.get(1..).map(<[Type]>::to_vec),
            _ => None,
        };
        let mut actuals = piped.into_iter().collect::<Vec<_>>();
        let piped_count = actuals.len();
        for (position, argument) in arguments.iter().enumerate() {
            if let Some(parameters) = &value_parameters
                && let CallArgument::Positional(value) = argument
                && matches!(value.kind, ExprKind::Name(_) | ExprKind::Index { .. })
                && let Some(parameter) = parameters.get(piped_count + position)
            {
                expect_down(value, parameter, environment);
            }
            if let Some(signature) = &sole_signature {
                expect_function_argument(
                    signature,
                    piped_count + position,
                    argument,
                    &actuals,
                    expected_result.as_ref(),
                    environment,
                    type_parameters,
                );
                // A parameter's type known before inference reaches what
                // makes the argument.
                if let CallArgument::Positional(value) = argument
                    && matches!(
                        value.kind,
                        ExprKind::Map(_)
                            | ExprKind::List(_)
                            | ExprKind::Name(_)
                            | ExprKind::Index { .. }
                    )
                    && let Some(parameter) = signature.parameters.get(piped_count + position)
                    && !parameter.variadic
                    && first_generic_parameter(&parameter.value_type).is_none()
                {
                    expect_down(value, &parameter.value_type, environment);
                }
            }
            let actual = check_argument(argument, environment, type_parameters)?;
            // An argument is what its parameter wants of it, where that is
            // known before inference: a literal its literal type, a list
            // literal its tuple.
            let actual = match (&sole_signature, argument) {
                (Some(signature), CallArgument::Positional(value)) => {
                    match signature.parameters.get(piped_count + position) {
                        Some(parameter)
                            if !parameter.variadic
                                && first_generic_parameter(&parameter.value_type).is_none() =>
                        {
                            as_expected_tuple(&parameter.value_type, value, actual, environment)
                        }
                        _ => actual,
                    }
                }
                _ => actual,
            };
            actuals.push(actual);
        }
        // A spread's values reach the parameters unproven, checked only on
        // entry.
        if arguments
            .iter()
            .any(|argument| matches!(argument, CallArgument::Spread(_)))
        {
            environment.record_unchecked_call(&expression.span);
        }
        let mut shapes = vec![ArgumentShape::Positional; actuals.len() - arguments.len()];
        shapes.extend(arguments.iter().map(|argument| match argument {
            CallArgument::Positional(_) => ArgumentShape::Positional,
            CallArgument::Named { name, .. } => ArgumentShape::Named(name),
            CallArgument::Spread(_) => ArgumentShape::Spread,
        }));
        let (name, binding, explicit) = match &callee.kind {
            ExprKind::Name(name) => (name.clone(), environment.lookup(name).cloned(), None),
            ExprKind::TypeApply { callee, arguments } => {
                // A callee with no binding of its own, as a record's field,
                // is a function of the polymorphic type it has, if it has one.
                let Some(binding) = expression_binding(callee, environment).or_else(|| {
                    matches!(callee_type.unfolded(), Type::Poly { .. })
                        .then(|| SemanticBinding::value(callee_type.clone()))
                }) else {
                    return Ok(Type::Unknown);
                };
                (callable_name(callee), Some(binding), Some(arguments))
            }
            _ => (
                callable_name(callee),
                expression_binding(callee, environment),
                None,
            ),
        };
        // A callee with no binding of its own, as a record's field `g.state`,
        // a call's result, or a conversion to `fn`, is a function value of
        // the type it has.
        let binding = binding.or_else(|| {
            matches!(
                callee_type.unfolded(),
                Type::Function(_) | Type::Poly { .. }
            )
            .then(|| SemanticBinding::value(callee_type.clone()))
        });
        let Some(mut binding) = binding else {
            return Ok(Type::Unknown);
        };
        // A function generic in its own parameters, as a record's field or a
        // parameter of that type, is called as a generic function is: each
        // call infers them afresh. What it is called through is not known,
        // so no call is recorded as one of a known function.
        let through_poly = binding.callables.is_empty()
            && matches!(binding.value_type.unfolded(), Type::Poly { .. });
        if through_poly
            && let Some(signature) = poly_signature(&binding.value_type.unfolded(), type_parameters)
        {
            binding = SemanticBinding::callable(signature);
        }
        if binding.callables.is_empty() {
            // A bare `fn` says nothing of what it takes: the call's values
            // are checked only on entry.
            if matches!(binding.value_type.unfolded(), Type::Function(None)) {
                environment.record_unchecked_call(&expression.span);
            }
            let result = check_function_value_call(
                &name,
                &binding.value_type,
                &shapes,
                &actuals,
                &expression.span,
            )?;
            // A value of a function type is proven to be such a function,
            // so a positional call through it returns what the type says and
            // enters past the function's entry checks, checking here each
            // argument not proven of the type the function type gives it.
            // Checks are kept by where an expression starts, so a call of a
            // call's result, as `seer()(x, y)`, which starts where the
            // inner call does, keeps its entry checks.
            if let Type::Function(Some(signature)) = binding.value_type.unfolded()
                && shapes
                    .iter()
                    .all(|shape| matches!(shape, ArgumentShape::Positional))
                && !(callee.span == expression.span && matches!(callee.kind, ExprKind::Call { .. }))
            {
                for (index, (expected, actual)) in signature[1..].iter().zip(&actuals).enumerate() {
                    environment.record_boundary_check(
                        &expression.span,
                        actual,
                        expected,
                        CheckPlace::Parameter {
                            name: String::new(),
                            index,
                            inferred: false,
                        },
                    );
                }
                environment.record_proven_call(expression.span.clone(), true);
            }
            return Ok(result);
        }
        let callables = binding.callables.clone();
        if callables.len() > 1
            && shapes
                .iter()
                .any(|shape| matches!(shape, ArgumentShape::Spread))
        {
            return Err(SourceError::semantic(
                SourceErrorCode::NoMatchingOverload,
                format!("cannot resolve overload `{name}` with spread arguments"),
                expression.span.clone(),
            )
            .with_extent(expression));
        }
        let mut applicable = Vec::new();
        for signature in &callables {
            if let Some(candidate) = instantiate_candidate(
                signature,
                &shapes,
                &actuals,
                explicit,
                type_parameters,
                &expression.span,
                environment,
                callables.len() == 1,
                expected_result.as_ref().filter(|_| callables.len() == 1),
            )? {
                applicable.push(candidate);
            }
        }
        if applicable.is_empty() {
            if callables.len() == 1
                && shapes
                    .iter()
                    .any(|shape| matches!(shape, ArgumentShape::Spread))
            {
                // The runtime binder remains responsible for a dynamic spread's
                // arity. It cannot prove parameter or generic relationships, so
                // do not report a successfully instantiated callable here; but
                // a result that names no type parameter is what any call gives.
                let result = &callables[0].result;
                return Ok(
                    if first_generic_parameter(result).is_none() && !matches!(result, Type::Unknown)
                    {
                        result.clone()
                    } else {
                        Type::Unknown
                    },
                );
            }
            return Err(SourceError::semantic(
                SourceErrorCode::NoMatchingOverload,
                format!("no matching overload for `{name}`"),
                expression.span.clone(),
            )
            .with_extent(expression));
        }
        let most_specific = applicable
            .iter()
            .enumerate()
            .filter(|(index, candidate)| {
                !applicable.iter().enumerate().any(|(other_index, other)| {
                    index != &other_index && more_specific(other, candidate)
                })
            })
            .map(|(_, candidate)| candidate)
            .collect::<Vec<_>>();
        if most_specific.len() != 1 {
            return Err(SourceError::semantic(
                SourceErrorCode::AmbiguousOverload,
                format!("ambiguous overload for `{name}`"),
                expression.span.clone(),
            )
            .with_extent(expression));
        }
        if callables.len() > 1 {
            environment
                .record_selected_call(expression.span.clone(), most_specific[0].identity.clone());
        }
        environment.record_undetermined(
            &expression.span,
            most_specific[0].undetermined.as_ref().map(|parameter| {
                (
                    name.clone(),
                    parameter.clone(),
                    most_specific[0].generic_arity,
                )
            }),
        );
        if let ([signature], 0) = (callables.as_slice(), piped_count)
            && !through_poly
            && names_function(callee, environment)
            && binding.declared.is_none()
            && binding.function_kind != crate::source::environment::FunctionKind::Foreign
            && (!binding.implicit
                || binding.function_kind == crate::source::environment::FunctionKind::Predeclared)
        {
            let enters = enters_past_checks(signature, arguments);
            if enters {
                // It enters past the callee's entry checks, as a full `recur`
                // does, so it checks here each argument not proven to pass.
                for (index, (parameter, actual)) in
                    signature.parameters.iter().zip(&actuals).enumerate()
                {
                    environment.record_boundary_check(
                        &expression.span,
                        actual,
                        &parameter.value_type,
                        CheckPlace::Parameter {
                            name: parameter.label.clone().unwrap_or_default(),
                            index,
                            inferred: parameter.inferred,
                        },
                    );
                }
            }
            environment.record_proven_call(expression.span.clone(), enters);
        }
        // A conversion, `value as Type`, is checked where it is written,
        // unless the checker proves its value is of the type already.
        let conversion = matches!(&callee.kind,
            ExprKind::TypeApply { callee, .. } if matches!(&callee.kind, ExprKind::Name(name) if name == "as"));
        if conversion {
            uncheckable_conversion(&most_specific[0].result, expression)?;
        }
        if conversion
            && actuals.last().is_some_and(|actual| {
                !actual.contains_part(&|part| matches!(part, Type::Any | Type::Unknown))
                    && actual.is_exactly_assignable_to(&most_specific[0].result)
            })
        {
            return Ok(most_specific[0].result.clone());
        }
        let configuration = matches!(&callee.kind, ExprKind::Name(name) if name == "cfg")
            && environment
                .lookup("cfg")
                .is_some_and(|binding| binding.implicit);
        // A configured value replaces the fallback, as a `var`'s later value
        // does its first, so it need not keep a list literal's length or a
        // map literal's keys: its type is the fallback's, widened as a
        // `var`'s is.
        let widened;
        let selected = if configuration {
            widened = InstantiatedCandidate {
                result: most_specific[0].result.widen_literals(),
                ..most_specific[0].clone()
            };
            &widened
        } else {
            most_specific[0]
        };
        check_generic_result(
            &callables,
            selected,
            expression,
            environment,
            if conversion {
                CheckPlace::Conversion
            } else {
                CheckPlace::Configuration
            },
        );
        if configuration {
            return Ok(selected.result.clone());
        }
        Ok(
            selected_by_predicate(callee, arguments, &most_specific[0].result, environment)
                .unwrap_or_else(|| most_specific[0].result.clone()),
        )
    })
}

/// Refuses `value as target` when no run-time check can establish
/// `target`: when it holds a type parameter, which is erased, or a function,
/// task, or channel end type with what it gives or takes, a promise about
/// later that a check of the value now cannot keep.
fn uncheckable_conversion(target: &Type, expression: &Expr) -> Result<(), SourceError> {
    let Some(reason) = uncheckable_reason(target) else {
        return Ok(());
    };
    Err(SourceError::semantic(
        SourceErrorCode::UncheckableConversion,
        format!("`as` cannot convert to `{target}`: {reason}"),
        expression.span.clone(),
    )
    .with_extent(expression))
}

/// Why no run-time check can establish `target`, or `None` when one can.
pub(super) fn uncheckable_reason(target: &Type) -> Option<String> {
    if target.contains_part(&|part| matches!(part, Type::Generic(_))) {
        return Some(
            "it holds a type parameter, which no check at run time can see, so the value would be trusted unchecked. Convert to a concrete type where the value is used, or take the value as a typed parameter".to_owned(),
        );
    }
    let promises = [
        (
            "a function type",
            "what a function returns and accepts",
            "fn",
        ),
        ("a task type", "what a task finishes with", "task"),
        ("a sink type", "what a channel accepts", "sink"),
        ("a source type", "what a channel delivers", "source"),
    ];
    let (kind, promise, bare) = promises.into_iter().find(|(_, _, bare)| {
        target.contains_part(&|part| match part {
            Type::Function(Some(_)) => *bare == "fn",
            // Every task and source is one of `any|nil`: covariant, they are
            // the bare `task` and `source`.
            Type::Task(Some(given)) => *bare == "task" && !holds_everything(given),
            Type::Sink(Some(_)) => *bare == "sink",
            Type::Source(Some(given)) => *bare == "source" && !holds_everything(given),
            _ => false,
        })
    })?;
    Some(format!(
        "it holds {kind}, and {promise} is a promise about later that no check of the value now can keep; a check sees only that it is a `{bare}`. Convert to the bare `{bare}`, or keep the type from where the value is made: a typed parameter, a record or enum that holds it, a union narrowed by `match`, or `import<I>(...)` for code chosen at run time"
    ))
}

/// Requires a function's result of type `actual`, where it declares
/// `expected`, which has a type parameter, to be proven of it there: no
/// check at run time can see a type parameter, so callers trust it.
pub(super) fn require_generic_result(
    actual: &Type,
    expected: &Type,
    span: &SourceSpan,
) -> Result<(), SourceError> {
    if first_generic_parameter(expected).is_none() || actual.is_exactly_assignable_to(expected) {
        return Ok(());
    }
    Err(SourceError::semantic(
        SourceErrorCode::TypeMismatch,
        format!(
            "expected {expected}, got {actual}, which the checker cannot prove is of the type parameter: no check at run time can see one, so give the result a concrete type, or make the value from what the function was given"
        ),
        span.clone(),
    ))
}

pub(super) fn check_function_value_call(
    name: &str,
    value_type: &Type,
    shapes: &[ArgumentShape<'_>],
    actuals: &[Type],
    span: &SourceSpan,
) -> Result<Type, SourceError> {
    let Type::Function(Some(signature)) = value_type else {
        // A function of unknown parameters, as a bare `fn`, gives a value of
        // any type, which is narrowed before use.
        return Ok(Type::universal());
    };
    let Some((result, parameters)) = signature.split_first() else {
        return Ok(Type::Unknown);
    };
    // A function type lists its parameters' types, in order, and nothing
    // else: no names, defaults, or rest parameter. A call through a value of
    // one gives exactly those, positionally.
    let callee = if name.starts_with('<') {
        "this function value".to_string()
    } else {
        format!("`{name}`")
    };
    let named = shapes
        .iter()
        .any(|shape| matches!(shape, ArgumentShape::Named(_)));
    if named {
        return Err(SourceError::semantic(
            SourceErrorCode::TypeMismatch,
            format!(
                "{callee} is a {}, whose parameters have no names: give its arguments positionally",
                value_type.diagnostic_display()
            ),
            span.clone(),
        ));
    }
    if shapes
        .iter()
        .any(|shape| matches!(shape, ArgumentShape::Spread))
    {
        return Ok(Type::Unknown);
    }
    if actuals.len() != parameters.len() {
        let count = |n: usize| match n {
            1 => "1 argument".to_string(),
            n => format!("{n} arguments"),
        };
        return Err(SourceError::semantic(
            SourceErrorCode::TypeMismatch,
            format!(
                "{callee} is a {}, which takes {}, but this call gives {}",
                value_type.diagnostic_display(),
                count(parameters.len()),
                actuals.len()
            ),
            span.clone(),
        ));
    }
    for (expected, actual) in parameters.iter().zip(actuals) {
        require(expected, &actual.clone().widen_unknown(), span)?;
    }
    Ok(result.clone().widen_unknown())
}

pub(super) fn callable_name(expression: &Expr) -> String {
    match &expression.kind {
        ExprKind::Name(name) => name.clone(),
        ExprKind::Index { index, .. } => match &index.kind {
            ExprKind::Value(Value::Str(name)) => name.to_string(),
            _ => "<computed>".into(),
        },
        _ => "<callable>".into(),
    }
}

/// Records the parameter types `signature` expects of `argument` when it is a
/// function literal at `position`, filling in type arguments from the
/// arguments before it, `earlier`.
pub(super) fn expect_function_argument(
    signature: &CallableSignature,
    position: usize,
    argument: &CallArgument,
    earlier: &[Type],
    expected_result: Option<&Type>,
    environment: &Environment,
    type_parameters: &[String],
) {
    let (value, parameter) = match argument {
        CallArgument::Positional(value) => (value, signature.parameters.get(position)),
        CallArgument::Named { name, value } => (
            value,
            signature
                .parameters
                .iter()
                .find(|parameter| parameter.label.as_deref() == Some(name.as_str())),
        ),
        CallArgument::Spread(_) => return,
    };
    let (
        ExprKind::Function {
            return_annotation, ..
        },
        Some(parameter),
    ) = (&value.kind, parameter)
    else {
        return;
    };
    if parameter.variadic {
        return;
    }
    let mut substitutions = expected_result.map_or_else(HashMap::new, |expected| {
        expected_seed(signature, earlier, expected, &value.span)
    });
    for (earlier_parameter, actual) in signature.parameters.iter().zip(earlier) {
        if earlier_parameter.variadic || holds_unknown(actual) {
            continue;
        }
        // A mismatch is reported when the call is checked.
        let _ = infer(
            &earlier_parameter.value_type,
            actual,
            &mut substitutions,
            &value.span,
        );
    }
    // The result the literal declares, as `fn(best, x):Target`, is read before
    // its parameters are typed, so that a record written out in an earlier
    // argument gives way to it, as it does when the call is checked.
    if let Some(annotation) = return_annotation
        && let Type::Function(Some(types)) = &parameter.value_type
        && let Some(result) = types.first()
        && let Ok(declared) =
            resolve_static_annotation(annotation, type_parameters, &value.span, environment)
    {
        let mut from_result = substitutions.clone();
        let _ = infer(result, &declared, &mut from_result, &value.span);
        for (index, known) in &mut substitutions {
            if let Some(wider) = from_result.get(index)
                && gives_way(known, wider)
            {
                *known = wider.clone();
            }
        }
    }
    let expected = crate::source::semantic::substitute(&parameter.value_type, &substitutions);
    if matches!(expected, Type::Poly { .. }) {
        environment.expect_poly(value.span.clone(), expected.clone());
    }
    if let Type::Function(Some(types)) = expected
        && let Some((result, parameters)) = types.split_first()
    {
        environment.expect_parameters(value.span.clone(), parameters.to_vec());
        if first_generic_parameter(result).is_none() {
            environment.expect_literal_result(value.span.clone(), result.clone());
        }
    }
}

/// The result a call of `signature` gives when an empty literal stands for
/// the type parameter it returns, as the start of `reduce(xs, [], fn(acc, x)
/// { acc :+ x })`: what the function literal argument makes of it, so the
/// accumulator is the `list<T>` it builds rather than a bare `list`. Found
/// by checking the arguments twice in trials, with the empty start and then
/// with what that gave, which the literal must keep; `None` otherwise, and
/// inside a trial, so nested folds are not checked again for each.
pub(super) fn accumulator_seed(
    signature: &CallableSignature,
    arguments: &[CallArgument],
    piped: Option<&Type>,
    environment: &Environment,
    type_parameters: &[String],
) -> Option<Type> {
    if environment.in_trial() || signature.generic_arity == 0 {
        return None;
    }
    let Type::Generic(returned) = signature.result else {
        return None;
    };
    let offset = usize::from(piped.is_some());
    let positional = arguments
        .iter()
        .map(|argument| match argument {
            CallArgument::Positional(value) => Some(value),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    // The empty start as a collection of nothing, which what is added to it
    // then says the elements of.
    let empty_start = positional.iter().enumerate().find_map(|(index, value)| {
        let start = match &value.kind {
            ExprKind::List(items) if items.is_empty() => {
                Type::List(Some(Box::new(Type::Never)))
            }
            ExprKind::Map(entries) if entries.is_empty() => {
                Type::Map(Some((Box::new(Type::Never), Box::new(Type::Never))))
            }
            _ => return None,
        };
        signature
            .parameters
            .get(index + offset)
            .is_some_and(|parameter| matches!(parameter.value_type, Type::Generic(index) if index == returned))
            .then_some(start)
    });
    let literal = positional
        .iter()
        .any(|value| matches!(value.kind, ExprKind::Function { .. }));
    let start = empty_start.filter(|_| literal)?;
    // What the function literal given a parameter that returns the
    // accumulator, `fn(...):A`, returns, checked with `seed` for it.
    let result_with = |seed: &Type| -> Option<Type> {
        let mut trial = environment.trial(HashMap::new());
        let mut actuals = piped.into_iter().cloned().collect::<Vec<_>>();
        let mut made = None;
        for (position, argument) in arguments.iter().enumerate() {
            expect_function_argument(
                signature,
                offset + position,
                argument,
                &actuals,
                Some(seed),
                &trial,
                type_parameters,
            );
            let actual = check_argument(argument, &mut trial, type_parameters).ok()?;
            if let Some(Type::Function(Some(types))) = signature
                .parameters
                .get(offset + position)
                .map(|parameter| &parameter.value_type)
                && matches!(types.first(), Some(Type::Generic(index)) if *index == returned)
                && let Type::Function(Some(returns)) = &actual
            {
                made = returns.first().cloned();
            }
            actuals.push(actual);
        }
        made
    };
    let first = result_with(&start)?;
    if mentions(&first, &|part| {
        is_undetermined(part) || is_dynamic_operation_type(part) || matches!(part, Type::Never)
    }) {
        return None;
    }
    let kept = result_with(&first)?;
    kept.is_proven_assignable_to(&first).then_some(first)
}

/// Whether `value_type` or a list, map, tuple, or union member in it is
/// `what`: `never`, as a collection of nothing holds, or unknown, which an
/// accumulator gains nothing from.
pub(super) fn mentions(value_type: &Type, what: &dyn Fn(&Type) -> bool) -> bool {
    what(value_type)
        || match value_type {
            Type::List(Some(element)) => mentions(element, what),
            Type::Map(Some((key, value))) => mentions(key, what) || mentions(value, what),
            Type::Tuple(elements) | Type::Union(elements) => {
                elements.iter().any(|element| mentions(element, what))
            }
            _ => false,
        }
}

/// The type arguments the type an annotation gives a call's result
/// determines and its non-function arguments do not, as the accumulator of
/// `val names:list<str> = reduce(xs, [], f)`, which `[]` leaves open. An
/// argument that says more wins: `find([nil, 3], f)` keeps `num|nil`.
pub(super) fn expected_seed(
    signature: &CallableSignature,
    actuals: &[Type],
    expected: &Type,
    span: &SourceSpan,
) -> HashMap<usize, Type> {
    let mut from_arguments = HashMap::new();
    for (parameter, actual) in signature.parameters.iter().zip(actuals) {
        if parameter.variadic || holds_unknown(actual) || matches!(actual, Type::Function(_)) {
            continue;
        }
        let _ = infer(&parameter.value_type, actual, &mut from_arguments, span);
    }
    let mut from_expected = HashMap::new();
    let _ = infer(&signature.result, expected, &mut from_expected, span);
    from_expected
        .into_iter()
        .filter(|(index, _)| from_arguments.get(index).is_none_or(is_undetermined))
        .collect()
}

/// Whether inference learned nothing of a type argument's contents: an
/// unknown, or a collection of unknown elements, as `[]` gives.
pub(super) fn is_undetermined(value_type: &Type) -> bool {
    matches!(
        value_type,
        Type::Unknown
            | Type::List(None)
            | Type::Map(None)
            | Type::Function(None)
            | Type::Task(None)
            | Type::Sink(None)
            | Type::Source(None)
    )
}

pub(super) fn check_argument(
    argument: &CallArgument,
    environment: &mut Environment,
    type_parameters: &[String],
) -> Result<Type, SourceError> {
    crate::source::stack::grow(|| {
        let value = match argument {
            CallArgument::Positional(value)
            | CallArgument::Named { value, .. }
            | CallArgument::Spread(value) => value,
        };
        check_expression(value, environment, type_parameters)
    })
}

/// A `recur`: each argument against its parameter's entry check.
pub(super) fn check_recur(
    expression: &Expr,
    arguments: &[CallArgument],
    environment: &mut Environment,
    type_parameters: &[String],
) -> Result<Type, SourceError> {
    // A `recur` re-enters past the entry checks, so each argument
    // must be of its parameter's type, as a call's must, and one
    // the checker cannot prove is checked where it is.
    for (index, argument) in arguments.iter().enumerate() {
        let (CallArgument::Positional(value), Some((name, expected, inferred))) =
            (argument, environment.parameter_check(index))
        else {
            check_argument(argument, environment, type_parameters)?;
            continue;
        };
        // As a call's argument, a literal is what its parameter
        // wants of it, where that is known.
        let known = first_generic_parameter(&expected).is_none();
        if known
            && matches!(
                value.kind,
                ExprKind::Map(_) | ExprKind::List(_) | ExprKind::Name(_) | ExprKind::Index { .. }
            )
        {
            expect_down(value, &expected, environment);
        }
        let actual = check_argument(argument, environment, type_parameters)?;
        let actual = if known {
            as_expected_tuple(&expected, value, actual, environment)
        } else {
            actual
        };
        require(&expected, &actual, &value.span)
            .map_err(|error| explain_nil_start(error, value, environment))?;
        {
            environment.record_boundary_check(
                &expression.span,
                &actual,
                &expected,
                CheckPlace::Parameter {
                    name,
                    index,
                    inferred,
                },
            );
        }
    }
    Ok(Type::Never)
}
