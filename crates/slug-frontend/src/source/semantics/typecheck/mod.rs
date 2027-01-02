//! The type checker: it analyzes a module's syntax into a
//! `SemanticAnalysis`, inferring and checking the type of every expression.
//!
//! This module holds the entry points and `check_expression`, which
//! dispatches on each kind of expression: a small kind is checked in its
//! arm, and a larger one by a `check_<kind>` function in the module of its
//! concern. The rest is by concern:
//!
//! - `module`: checking a module as a whole: order, imports, exports.
//! - `declarations`: bindings for values, enums, schemas, and builtins.
//! - `aliases`: type aliases.
//! - `functions`: function literals, their bodies and results, including
//!   recursive results inferred by trials.
//! - `constraints`: body-derived inference of unannotated parameters.
//! - `expectation`: expected types passed down before checking.
//! - `calls`, `generics`, `parametricity`: calls, generic instantiation and
//!   inference, and what a call may pass unchecked.
//! - `operators`: operator, merge, index, and slice results.
//! - `patterns`, `matches`, `coverage`, `narrowing`: patterns, `match`
//!   expressions and their coverage, and the facts a condition proves on
//!   each branch.
//! - `structs`: struct schemas, constructions, and copies.
//! - `control`: `defer` and `onerror`, and `select`.
//! - `nil_starts`: `var`s declared `nil`.
//! - `validate`: syntax rules checked without types.
//! - `type_relations`: intersections and differences of types.

use self::calls::check_recur;
use self::control::check_defer;
use self::control::check_select;
use self::declarations::check_assignment;
use self::declarations::check_declaration;
use self::declarations::check_foreign;
use self::functions::check_function_literal;
use self::matches::check_match;
use self::operators::check_binary;
use self::operators::check_index;
use self::structs::check_struct_init;

use std::collections::HashMap;

use slug_vm::{PackLayout, SourceSpan, Value, ValueKind};

use super::{
    SourceError, SourceErrorCode,
    ast::{CallArgument, Expr, ExprKind, ListElement},
    environment::{
        CheckPlace, Environment, ImportSnapshots, ModuleSnapshot, SemanticAnalysis, SessionSnapshot,
    },
    semantic::{Type, substitute},
};

mod aliases;
mod call_facts;
mod calls;
mod constraints;
mod control;
mod coverage;
mod declarations;
mod expectation;
mod functions;
mod generics;
pub(in crate::source) use generics::{generalises, instantiate_poly};
mod interfaces;
mod matches;
mod module;
mod narrowing;
mod nil_starts;
mod operators;
mod patterns;
mod structs;
mod type_relations;
mod validate;

use self::calls::{check_call, require_generic_result};
use self::declarations::expression_binding;
use self::expectation::{as_expected_tuple, literal_type};
use self::functions::result_expression;
pub(in crate::source) use self::interfaces::modules_interface_mismatch;
pub(in crate::source) use self::module::is_import_callee;
use self::module::{
    analyze_expressions, collect_imports, predeclare_functions, unavailable_import_name,
};
use self::narrowing::{
    apply_flow_facts, condition_facts, explain_ended_narrowing, forget_deferred,
};
use self::nil_starts::{explain_nil_start, infer_nil_starts};
use self::operators::{prefix_result, require_operation_operand, slice_result};
use self::patterns::join_branches;
use self::validate::{certainly_unsendable, validate_expression};

use type_relations::type_intersection;

pub(super) fn analyze_with_imports(
    expressions: &[Expr],
    imports: ImportSnapshots,
    module_name: Option<&str>,
) -> Result<SemanticAnalysis, SourceError> {
    super::semantic::clear_type_caches();
    for expression in expressions {
        validate_expression(expression, &[])?;
    }
    analyze_expressions(
        expressions,
        imports,
        &SessionSnapshot::default(),
        module_name,
        false,
    )
}

/// A module's interface, for a module in an import cycle with the one being
/// checked: its types, schemas, and foreign functions, and its other
/// exports as their annotations give them, its functions by their
/// signatures, without checking any body. An export with no annotation is
/// of unknown type. `imports` need hold only its top-level imports.
pub(super) fn interface_with_imports(
    expressions: &[Expr],
    imports: ImportSnapshots,
    module_name: Option<&str>,
) -> Result<ModuleSnapshot, SourceError> {
    super::semantic::clear_type_caches();
    for expression in expressions {
        validate_expression(expression, &[])?;
    }
    analyze_expressions(
        expressions,
        imports,
        &SessionSnapshot::default(),
        module_name,
        true,
    )
    .map(|analysis| analysis.snapshot)
}

/// The modules a module's top-level declarations import, as
/// `val sqlite = import("slug.db.sqlite")`: what its interface can name.
pub(super) fn top_level_import_names(expressions: &[Expr]) -> Vec<String> {
    expressions
        .iter()
        .filter_map(|expression| match &expression.kind {
            ExprKind::Declare { value, .. } => match &value.kind {
                ExprKind::Call { callee, arguments } if is_import_callee(callee) => {
                    Some(arguments.iter().filter_map(|argument| match argument {
                        CallArgument::Positional(Expr {
                            kind: ExprKind::Value(Value::Str(name)),
                            ..
                        }) => Some(name.to_string()),
                        _ => None,
                    }))
                }
                _ => None,
            },
            _ => None,
        })
        .flatten()
        .collect()
}

pub(super) fn analyze_with_imports_and_session(
    expressions: &[Expr],
    imports: ImportSnapshots,
    session: &SessionSnapshot,
) -> Result<SemanticAnalysis, SourceError> {
    super::semantic::clear_type_caches();
    for expression in expressions {
        validate_expression(expression, &[])?;
    }
    analyze_expressions(expressions, imports, session, None, false)
}

/// Refuses a second declaration of a name among `expressions`, which are one
/// unit of source though each is checked alone, as a session's submission.
pub(super) fn reject_redeclared_names(expressions: &[Expr]) -> Result<(), SourceError> {
    module::reject_redeclared(expressions, &std::collections::HashMap::new())
}

pub(super) fn static_import_names(expressions: &[Expr]) -> Vec<String> {
    import_scan(expressions).names
}

/// Literal module names passed to `import`, and the calls that pass anything
/// else. A dynamic call can reach modules the literal names do not list.
#[derive(Debug, Default)]
pub(crate) struct ImportScan {
    pub(crate) names: Vec<String>,
    pub(crate) dynamic: Vec<SourceSpan>,
}

pub(super) fn import_scan(expressions: &[Expr]) -> ImportScan {
    let mut scan = ImportScan::default();
    for expression in expressions {
        collect_imports(expression, &mut scan);
    }
    scan.names.sort();
    scan.names.dedup();
    scan
}

/// Whether evaluating an expression can leave control at the following source
/// expression. This is deliberately independent from the expression's value
/// type: a `return value` contributes `value` to function-result checking but
/// cannot fall through to its enclosing block.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Continuation {
    FallsThrough,
    Terminates,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct CheckedExpression {
    value_type: Type,
    continuation: Continuation,
}

impl CheckedExpression {
    fn falls_through(value_type: Type) -> Self {
        Self {
            value_type,
            continuation: Continuation::FallsThrough,
        }
    }

    fn terminates(value_type: Type) -> Self {
        Self {
            value_type,
            continuation: Continuation::Terminates,
        }
    }
}

fn check_expression(
    expression: &Expr,
    environment: &mut Environment,
    type_parameters: &[String],
) -> Result<Type, SourceError> {
    super::stack::grow(|| {
        // A recursive type shows its structure, so that what inspects an
        // expression's type sees a list or a union rather than the alias.
        let value_type = check_expression_inner(expression, environment, type_parameters)
            .map_err(|error| {
                explain_ended_narrowing(error.claimed_by(expression), expression, environment)
            })?
            .unfolded();
        let value_type = fitted_declared_function(expression, value_type, environment);
        environment.record_expression_type(expression.span.clone(), value_type.clone());
        if environment.has_unavailable_imports() {
            let dependency = deferred_import_value(expression, &value_type, environment);
            environment.record_deferred_import_value(expression, dependency);
        }
        Ok(value_type)
    })
}

/// A bytes template: each field's value is a number, or `bytes` for a
/// `bytes` field. Kept out of the recursive dispatch, whose frame every nested
/// expression pays for.
#[inline(never)]
fn check_pack(
    layout: &[u8],
    values: &[String],
    expression: &Expr,
    environment: &mut Environment,
    type_parameters: &[String],
) -> Result<Type, SourceError> {
    for (name, bytes) in values.iter().zip(PackLayout::bytes_fields(layout)) {
        let name = Expr::new(
            ExprKind::Name(name.clone()),
            expression.span.clone(),
            expression.end,
        );
        let value = check_expression(&name, environment, type_parameters)?;
        let expected = if bytes { Type::Bytes } else { Type::Num };
        refuse_any_field(&expected, &value, &expression.span)?;
        require_operation_operand(&expected, &value, &expression.span)?;
    }
    Ok(Type::Bytes)
}

/// A field of a value of any type is narrowed first, as an operand is.
fn refuse_any_field(expected: &Type, value: &Type, span: &SourceSpan) -> Result<(), SourceError> {
    let any = match value {
        Type::Any => true,
        Type::Union(members) => members.contains(&Type::Any),
        _ => false,
    };
    if !any {
        return Ok(());
    }
    Err(SourceError::semantic(
        SourceErrorCode::UnnarrowedAny,
        format!(
            "this bytes template has a field of type {value}, which must be narrowed first: \
             match it by its type, or convert it with `as`, as `value as {expected}`"
        ),
        span.clone(),
    ))
}

/// A declared function named where a function type is expected, as `ident`
/// in `val h: fn(num):num = ident`, has that type when one of its
/// signatures fits it: instantiated, its trailing defaults left out.
fn fitted_declared_function(
    expression: &Expr,
    value_type: Type,
    environment: &Environment,
) -> Type {
    if !matches!(expression.kind, ExprKind::Name(_) | ExprKind::Index { .. }) {
        return value_type;
    }
    let Some(expected) = environment.expected_function(&expression.span) else {
        return value_type;
    };
    if value_type.is_assignable_to(&expected) {
        return value_type;
    }
    expression_binding(expression, environment)
        .and_then(|binding| {
            generics::fitted_function_type(
                &binding.callables,
                &expected,
                &expression.span,
                environment,
            )
        })
        .unwrap_or(value_type)
}

fn deferred_import_value(
    expression: &Expr,
    value_type: &Type,
    environment: &Environment,
) -> Option<String> {
    let direct = match &expression.kind {
        ExprKind::Name(name) => environment.lookup(name).map_or_else(
            || environment.deferred_glob.clone(),
            |binding| binding.unavailable_module.clone(),
        ),
        ExprKind::Call { callee, arguments } => {
            unavailable_import_name(callee, arguments, environment).map(str::to_string)
        }
        ExprKind::Index { collection, index } => {
            if let ExprKind::Value(Value::Str(name)) = &index.kind {
                expression_binding(collection, environment).and_then(|binding| {
                    binding
                        .members
                        .get(name.as_ref())?
                        .unavailable_module
                        .clone()
                })
            } else {
                None
            }
        }
        ExprKind::Return { value } => return environment.deferred_import_value(value),
        ExprKind::Function { body, .. }
            if super::environment::function_value_parts(value_type, 0)
                .is_some_and(|types| types.first() == Some(&Type::Unknown)) =>
        {
            return environment.deferred_import_value(result_expression(body));
        }
        _ => None,
    };
    if let Some(name) = direct
        && environment
            .unavailable_import(&name)
            .is_some_and(super::environment::deferred_import_failure)
    {
        return Some(name);
    }
    let mut dependency = None;
    if value_type == &Type::Unknown {
        expression.for_each_child(|child| {
            if dependency.is_none() {
                dependency = environment.deferred_import_value(child);
            }
        });
    }
    dependency
}

#[allow(clippy::too_many_lines)]
fn check_expression_inner(
    expression: &Expr,
    environment: &mut Environment,
    type_parameters: &[String],
) -> Result<Type, SourceError> {
    super::stack::grow(|| {
        match &expression.kind {
            ExprKind::Declare {
                pattern,
                annotation,
                value,
                mutable,
                ..
            } => check_declaration(
                expression,
                pattern,
                annotation.as_ref(),
                value,
                *mutable,
                environment,
                type_parameters,
            ),
            ExprKind::Foreign {
                name, signature, ..
            } => check_foreign(expression, name, signature, environment, type_parameters),
            ExprKind::Function {
                type_parameters: own_type_parameters,
                type_bounds: own_type_bounds,
                parameters,
                return_annotation,
                body,
            } => check_function_literal(
                expression,
                own_type_parameters,
                own_type_bounds,
                parameters,
                return_annotation.as_ref(),
                body,
                environment,
                type_parameters,
            ),
            ExprKind::Call { callee, arguments } => check_call(
                callee,
                arguments,
                expression,
                environment,
                type_parameters,
                None,
            ),
            ExprKind::TypeApply { callee, .. } => {
                check_expression(callee, environment, type_parameters)
            }
            ExprKind::Value(value) => Ok(value_type(value)),
            ExprKind::List(values) => {
                let mut elements = Vec::new();
                let mut lost_precision = false;
                // Whether every element's position is known: no spread of a list
                // whose length is not.
                let mut positional = true;
                for value in values {
                    match value {
                        ListElement::Value(value) => {
                            elements.push(check_expression(value, environment, type_parameters)?);
                        }
                        ListElement::Spread(value) => {
                            match check_expression(value, environment, type_parameters)? {
                                Type::Tuple(spread) => elements.extend(spread),
                                Type::List(Some(element)) => {
                                    positional = false;
                                    elements.push(*element);
                                }
                                _ => lost_precision = true,
                            }
                        }
                    }
                }
                // A literal whose elements differ in type is a tuple, so each
                // keeps its own: `[parts, headers][1]` is the map. One whose
                // elements share a type is a list of it.
                let mut distinct = elements.clone();
                distinct.sort_by_key(ToString::to_string);
                distinct.dedup();
                if positional && !lost_precision && distinct.len() > 1 {
                    return Ok(Type::Tuple(elements));
                }
                Ok(Type::List(
                    (!elements.is_empty() && !lost_precision)
                        .then(|| Box::new(Type::union(elements))),
                ))
            }
            ExprKind::Map(entries) => {
                let mut keys = Vec::new();
                let mut values = Vec::new();
                for (key, value) in entries {
                    keys.push(check_expression(key, environment, type_parameters)?);
                    values.push(check_expression(value, environment, type_parameters)?);
                }
                // A literal whose keys are all distinct string constants
                // has a record type, which says what each key holds.
                let mut names = std::collections::HashSet::new();
                let fields = entries
                    .iter()
                    .zip(&values)
                    .map(|((key, _), value)| match &key.kind {
                        ExprKind::Value(Value::Str(name)) if names.insert(name.to_string()) => {
                            Some((name.to_string(), value.clone()))
                        }
                        _ => None,
                    })
                    .collect::<Option<Vec<_>>>();
                if let Some(fields) = fields.filter(|fields| !fields.is_empty()) {
                    return Ok(Type::record(fields, true));
                }
                Ok(Type::Map((!entries.is_empty()).then(|| {
                    (Box::new(Type::union(keys)), Box::new(Type::union(values)))
                })))
            }
            ExprKind::Block(values) => {
                infer_nil_starts(values, environment, type_parameters, true);
                let mut scoped = environment.clone();
                scoped.enter_scope();
                predeclare_functions(values, &mut scoped);
                let mut result = Type::Nil;
                for value in values {
                    result = check_expression(value, &mut scoped, type_parameters)?;
                }
                forget_deferred(values, &mut scoped);
                environment.merge_compatible_types(&scoped, &scoped);
                Ok(result)
            }
            ExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                check_expression(condition, environment, type_parameters)?;
                let (then_facts, else_facts) = condition_facts(condition, environment);
                let mut then_environment = environment.clone();
                apply_flow_facts(&mut then_environment, then_facts);
                let left = check_expression(then_branch, &mut then_environment, type_parameters)?;
                let mut else_environment = environment.clone();
                apply_flow_facts(&mut else_environment, else_facts);
                let right = else_branch
                    .as_ref()
                    .map(|branch| check_expression(branch, &mut else_environment, type_parameters))
                    .transpose()?
                    .unwrap_or(Type::Nil);
                environment.merge_compatible_types(&then_environment, &else_environment);
                Ok(join_branches(vec![left, right]))
            }
            ExprKind::Binary {
                left,
                operator,
                right,
            } => check_binary(
                expression,
                left,
                *operator,
                right,
                environment,
                type_parameters,
            ),
            ExprKind::Prefix { operators, value } => {
                let mut result = check_expression(value, environment, type_parameters)?;
                for (operator, span) in operators.iter().rev() {
                    result = prefix_result(*operator, &result, span)?;
                }
                Ok(result)
            }
            ExprKind::Name(name) => Ok(environment
                .lookup(name)
                .map_or(Type::Unknown, |binding| binding.value_type.clone())),
            ExprKind::Assign { name, value } => {
                check_assignment(expression, name, value, environment, type_parameters)
            }
            ExprKind::Return { value } => {
                let actual = check_expression(value, environment, type_parameters)?;
                if let Some(expected) = environment.expected_return() {
                    let actual = as_expected_tuple(&expected, value, actual.clone(), environment);
                    require(&expected, &actual, &value.span).map_err(|error| {
                        let error = explain_nil_start(error.with_extent(value), value, environment);
                        explain_ended_narrowing(error, value, environment)
                    })?;
                    environment.record_boundary_check(
                        &expression.span,
                        &actual,
                        &expected,
                        CheckPlace::Result,
                    );
                    require_generic_result(&actual, &expected, &value.span)?;
                }
                environment.record_return(actual);
                // It leaves the function, so where it is written it gives
                // nothing, as `throw` does; the function's result has it.
                Ok(Type::Never)
            }
            ExprKind::Throw { value } => {
                check_expression(value, environment, type_parameters)?;
                Ok(Type::Never)
            }
            ExprKind::Defer {
                value,
                mode,
                error_name,
            } => check_defer(
                expression,
                value,
                *mode,
                error_name.as_deref(),
                environment,
                type_parameters,
            ),
            ExprKind::Spawn { body: value, fork } => {
                let result = check_expression(value, environment, type_parameters)?;
                if *fork && certainly_unsendable(&result) {
                    return Err(SourceError::semantic(
                        SourceErrorCode::UnsendableValue,
                        format!(
                            "this fork's result is a {result}, which is not sendable: a task handle or native resource stays with the task that made it; return the values it produces instead"
                        ),
                        expression.span.clone(),
                    )
                    .with_extent(expression));
                }
                Ok(Type::Task(Some(Box::new(result.widen_unknown()))))
            }
            ExprKind::Nursery { limit, body } => {
                if let Some(limit) = limit {
                    check_expression(limit, environment, type_parameters)?;
                }
                let result = check_expression(body, environment, type_parameters)?;
                // Leaving it waits for its tasks.
                environment.forget_after_wait(&expression.span);
                Ok(result)
            }
            ExprKind::Recur(arguments) => {
                check_recur(expression, arguments, environment, type_parameters)
            }
            ExprKind::Select(cases) => {
                environment.forget_after_wait(&expression.span);
                let result = check_select(expression, cases, environment, type_parameters)?;
                environment.forget_after_wait(&expression.span);
                Ok(result)
            }
            ExprKind::Match { subject, cases } => check_match(
                expression,
                subject.as_deref(),
                cases,
                environment,
                type_parameters,
            ),
            ExprKind::StructInit { schema, fields } => {
                check_struct_init(expression, schema, fields, environment, type_parameters)
            }
            ExprKind::Index { collection, index } => {
                check_index(expression, collection, index, environment, type_parameters)
            }
            ExprKind::Slice {
                collection,
                start,
                end,
                step,
            } => {
                let collection = check_expression(collection, environment, type_parameters)?;
                for bound in [start, end, step].into_iter().flatten() {
                    let bound = check_expression(bound, environment, type_parameters)?;
                    require_operation_operand(&Type::Num, &bound, &expression.span)?;
                }
                slice_result(&collection, &expression.span)
            }
            ExprKind::Interpolate(_) => Ok(Type::Str),
            ExprKind::Pack { layout, values } => {
                check_pack(layout, values, expression, environment, type_parameters)
            }
            ExprKind::Resource { .. }
            | ExprKind::Enum { .. }
            | ExprKind::TypeAlias { .. }
            | ExprKind::Documentation(_) => Ok(Type::Nil),
            // `???` throws when it runs, as `throw` does, so it gives no
            // value: it stands for code of any type.
            ExprKind::NotImplemented => Ok(Type::Never),
        }
    })
}

fn check_expression_with_flow(
    expression: &Expr,
    environment: &mut Environment,
    type_parameters: &[String],
) -> Result<CheckedExpression, SourceError> {
    super::stack::grow(|| {
        if let ExprKind::Block(values) = &expression.kind {
            infer_nil_starts(values, environment, type_parameters, true);
            let mut scoped = environment.clone();
            scoped.enter_scope();
            predeclare_functions(values, &mut scoped);
            let mut result = Type::Nil;
            for value in values {
                let checked = check_expression_with_flow(value, &mut scoped, type_parameters)?;
                result = checked.value_type;
                if checked.continuation == Continuation::Terminates {
                    forget_deferred(values, &mut scoped);
                    environment.merge_compatible_types(&scoped, &scoped);
                    return Ok(CheckedExpression::terminates(result));
                }
            }
            forget_deferred(values, &mut scoped);
            environment.merge_compatible_types(&scoped, &scoped);
            return Ok(CheckedExpression::falls_through(result));
        }
        if let ExprKind::If {
            condition,
            then_branch,
            else_branch,
        } = &expression.kind
        {
            check_expression(condition, environment, type_parameters)?;
            let (then_facts, else_facts) = condition_facts(condition, environment);
            let mut then_environment = environment.clone();
            apply_flow_facts(&mut then_environment, then_facts);
            let left =
                check_expression_with_flow(then_branch, &mut then_environment, type_parameters)?;
            let mut else_environment = environment.clone();
            apply_flow_facts(&mut else_environment, else_facts);
            let right = else_branch
                .as_ref()
                .map(|branch| {
                    check_expression_with_flow(branch, &mut else_environment, type_parameters)
                })
                .transpose()?
                .unwrap_or_else(|| CheckedExpression::falls_through(Type::Nil));

            return match (left.continuation, right.continuation) {
                (Continuation::FallsThrough, Continuation::Terminates) => {
                    environment.merge_reachable_types(Some(&then_environment), None);
                    Ok(CheckedExpression::falls_through(left.value_type))
                }
                (Continuation::Terminates, Continuation::FallsThrough) => {
                    environment.merge_reachable_types(None, Some(&else_environment));
                    Ok(CheckedExpression::falls_through(right.value_type))
                }
                (Continuation::FallsThrough, Continuation::FallsThrough) => {
                    environment
                        .merge_reachable_types(Some(&then_environment), Some(&else_environment));
                    Ok(CheckedExpression::falls_through(Type::union([
                        left.value_type,
                        right.value_type,
                    ])))
                }
                (Continuation::Terminates, Continuation::Terminates) => {
                    debug_assert!(!environment.merge_reachable_types(None, None));
                    Ok(CheckedExpression::terminates(Type::union([
                        left.value_type,
                        right.value_type,
                    ])))
                }
            };
        }
        let value_type = check_expression(expression, environment, type_parameters)?;
        Ok(match &expression.kind {
            ExprKind::Return { .. } | ExprKind::Throw { .. } | ExprKind::Recur(_) => {
                CheckedExpression::terminates(value_type)
            }
            // Whatever never completes, as a call to a function that only
            // throws, ends its block as `throw` does, so what it rules out
            // stays ruled out after it.
            _ if matches!(value_type, Type::Never) => CheckedExpression::terminates(value_type),
            _ => CheckedExpression::falls_through(value_type),
        })
    })
}

fn value_type(value: &Value) -> Type {
    if let Value::Enum(value) = value {
        return Type::Enum(
            super::semantic::EnumIdentity::declared(value.module.as_ref(), value.name.as_ref()),
            Vec::new(),
        );
    }
    match value.kind() {
        ValueKind::Nil => Type::Nil,
        ValueKind::Bool => Type::Bool,
        ValueKind::Num => Type::Num,
        ValueKind::Str => Type::Str,
        ValueKind::Bytes => Type::Bytes,
        ValueKind::List => Type::List(None),
        ValueKind::Map => Type::Map(None),
        ValueKind::StructSchema => Type::Schema,
        ValueKind::Struct => Type::Struct(None, Vec::new()),
        ValueKind::Enum => unreachable!("enum values are handled before kind conversion"),
        ValueKind::Sink => Type::Sink(None),
        ValueKind::Source => Type::Source(None),
        ValueKind::Function => Type::Function(None),
        ValueKind::Task => Type::Task(None),
        ValueKind::Unknown => Type::Unknown,
    }
}

/// Requires `actual` of `expected` with `substitutions` made, naming in a
/// mismatch each type parameter none determined, as `list<T>`, rather than
/// showing it `unknown`.
fn require_substituted(
    expected: &Type,
    substitutions: &HashMap<usize, Type>,
    actual: &Type,
    span: &SourceSpan,
) -> Result<(), SourceError> {
    require(&substitute(expected, substitutions), actual, span).map_err(|error| {
        require(
            &super::semantic::substitute_known(expected, substitutions),
            actual,
            span,
        )
        .err()
        .unwrap_or(error)
    })
}

fn require(expected: &Type, actual: &Type, span: &SourceSpan) -> Result<(), SourceError> {
    if actual.is_assignable_to(expected) {
        Ok(())
    } else {
        // Where no tuple is expected, a tuple is shown as the list it also
        // is: `expected list<num>, got list<num|str>`. Likewise, where no
        // record type is expected, a map literal is shown as its map type:
        // `expected map<str, num>, got map<str, str>`.
        let expected_text = expected.to_string();
        let shown = match (expected_text.contains('['), expected_text.contains('{')) {
            (true, _) => actual.clone(),
            (false, true) => actual.widen_tuples(),
            (false, false) => actual.widen_literals(),
        };
        let actual = &shown;
        let expected_display = expected.to_string();
        let actual_display = actual.to_string();
        let (expected_display, actual_display) = if expected_display == actual_display {
            (expected.diagnostic_display(), actual.diagnostic_display())
        } else {
            (expected_display, actual_display)
        };
        let detail = actual
            .record_mismatch(expected)
            .map_or_else(String::new, |detail| format!(": {detail}"));
        // A `str` where a literal type is wanted was a string the checker
        // could not see as one, as a name bound to a literal.
        let literal = if expected_display.contains('"') && actual_display.contains("str") {
            "; a string is of a literal type only where it is written as that literal, \
             or annotated as one"
        } else {
            ""
        };
        // A type parameter of a generic callee names nothing where the
        // value is: the examples show `num` in its place.
        let example = (0..32)
            .filter(|index| {
                expected.contains_part(&|part| matches!(part, Type::Generic(i) if i == index))
            })
            .map(|index| (index, Type::Num))
            .collect::<HashMap<_, _>>();
        let (example, uncheckable) = if example.is_empty() {
            (
                expected_display.clone(),
                calls::uncheckable_reason(expected).is_some(),
            )
        } else {
            let example = substitute(expected, &example);
            (
                example.to_string(),
                calls::uncheckable_reason(&example).is_some(),
            )
        };
        // A bare `fn` or `task` promises nothing a check could keep.
        let bare = if uncheckable
            && actual.contains_part(&|part| matches!(part, Type::Function(None) | Type::Task(None)))
        {
            "; a bare `fn` or `task` says nothing of what it takes, returns, or finishes \
             with, and no check at run time can find out: keep the type from where the \
             value is made, as a typed parameter, a record or enum that holds it, or \
             `import<I>(...)` for code chosen at run time"
        } else {
            ""
        };
        // A value of any type, as an element of a bare `list` or a field of
        // parsed JSON, is narrowed or converted before it is used as one; to
        // a type no check can establish, it cannot be.
        let any = if !actual.contains_part(&|part| matches!(part, Type::Any))
            || expected.contains_part(&|part| matches!(part, Type::Any))
        {
            String::new()
        } else if uncheckable {
            "; a value of any type is narrowed first, and to this type it cannot be: \
             no check at run time can establish it, so keep the type from where the value \
             is made"
                .to_owned()
        } else {
            format!(
                "; a value of any type is narrowed first: match it by its type, or convert it \
                 with `as`, as `value as {example}`, or give where it comes from a type, as \
                 `list<{example}>` for a bare `list`"
            )
        };
        // A typed function becomes a bare `fn`, which cannot be called with a
        // parameter no check can establish.
        let unprovable = match (expected, actual) {
            (Type::Function(None), Type::Function(Some(signature))) => signature
                .iter()
                .skip(1)
                .find(|parameter| crate::source::semantic::entry_cannot_establish(parameter)),
            _ => None,
        };
        let through_bare = unprovable.map_or_else(String::new, |parameter| {
            format!(
                "; a call through a bare `fn` could not enter it, because its parameter of type \
                 {} holds a function, sink, source, or task, which no check at run time can \
                 establish: take it as `{actual_display}`, or a type alias of it, \
                 where it is received",
                parameter.diagnostic_display()
            )
        });
        let detail = format!("{detail}{literal}{bare}{any}{through_bare}");
        Err(SourceError::semantic(
            SourceErrorCode::TypeMismatch,
            format!("expected {expected_display}, got {actual_display}{detail}"),
            span.clone(),
        )
        .with_expected_actual(expected_display, actual_display))
    }
}

#[cfg(test)]
mod tests;
