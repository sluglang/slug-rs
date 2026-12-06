//! The type checker: it analyzes a module's syntax into a
//! `SemanticAnalysis`, inferring and checking the type of every expression.
//!
//! This module holds the entry points and `check_expression`, which
//! dispatches on each kind of expression. The rest is by concern:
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
//! - `patterns`, `coverage`, `narrowing`: patterns, match coverage, and the
//!   facts a condition proves on each branch.
//! - `nil_starts`: `var`s declared `nil`.
//! - `validate`: syntax rules checked without types.
//! - `type_relations`: intersections and differences of types.

use std::{collections::HashMap, rc::Rc};

use slug_vm::{DeferMode, SourceSpan, Value, ValueKind};

use super::{
    SourceError, SourceErrorCode,
    ast::{
        Binary, CallArgument, Expr, ExprKind, ListElement, MapPatternKey, Pattern, SelectCaseKind,
    },
    environment::{
        CheckPlace, Environment, ImportSnapshots, ModuleSnapshot, SemanticAnalysis,
        SemanticBinding, SessionSnapshot, function_value_type,
    },
    semantic::{Type, resolve_static_annotation, substitute},
};

mod aliases;
mod calls;
mod constraints;
mod coverage;
mod declarations;
mod expectation;
mod functions;
mod generics;
mod module;
mod narrowing;
mod nil_starts;
mod operators;
mod parametricity;
mod patterns;
mod type_relations;
mod validate;

use self::calls::{callable_result_type, check_argument, check_call, note_generic_result};
use self::constraints::{parameter_constraints, solved_parameter_types};
use self::declarations::{
    expression_binding, known_schema_identity, known_struct_field_type, known_struct_schema,
    schema_type_parameters, value_binding,
};
use self::expectation::{as_expected_tuple, expect_down, literal_type};
use self::functions::{
    apply_expected_parameters, callable_signature, check_function_body, function_type,
    recursive_result, resolve_type_bounds, result_expression, scoped_type_parameters,
};
use self::generics::{first_generic_parameter, infer};
use self::module::{
    analyze_expressions, collect_imports, predeclare_functions, unavailable_import_name,
};
use self::narrowing::{FlowFact, apply_flow_facts, condition_facts, lists_literal, tag_split};
use self::nil_starts::{
    explain_nil_start, explain_nil_start_assignment, explain_possible_nil, infer_nil_starts,
};
use self::operators::{
    binary_result, check_field_update, constant_index, index_result, is_field_merge_target,
    prefix_result, require_operation_operand, slice_result,
};
use self::parametricity::{is_key_of, keys_source, stable_path};
use self::patterns::{
    bind_case_pattern, bind_semantic_pattern, check_case_pattern, check_pattern, covers_struct,
    enum_case, enum_cases, enum_cases_for_constraint, is_closed_coverage_type,
    is_irrefutable_pattern, join_branches, literal_subject, non_exhaustive, pattern_binding_names,
    pattern_covers, runtime_constraint, strict_kind, subject_root, with_subject_arguments,
};
use self::validate::{certainly_unsendable, validate_expression};

use type_relations::{type_intersection, type_subtract};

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
                ExprKind::Call { callee, arguments }
                    if matches!(&callee.kind, ExprKind::Name(name) if name == "import") =>
                {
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
            .map_err(|error| error.claimed_by(expression))?
            .unfolded();
        environment.record_expression_type(expression.span.clone(), value_type.clone());
        if environment.has_unavailable_imports() {
            let dependency = deferred_import_value(expression, &value_type, environment);
            environment.record_deferred_import_value(expression, dependency);
        }
        Ok(value_type)
    })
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
        ExprKind::Function { body, .. } if matches!(value_type, Type::Function(Some(types)) if types.first() == Some(&Type::Unknown)) =>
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
            } => {
                // An annotated function literal takes its parameters' types
                // from the annotation, and an annotated call its result's;
                // a wrong annotation is reported below.
                if let Some(annotation) = annotation
                    && let Ok(expected) = resolve_static_annotation(
                        annotation,
                        type_parameters,
                        &expression.span,
                        environment,
                    )
                {
                    expect_down(value, &expected, environment);
                }
                let mut callable = if let Pattern::Binding(name) = pattern {
                    callable_signature(value, &expression.span, environment, type_parameters)?
                        .map(|signature| (name.clone(), signature))
                } else {
                    None
                };
                // A function that calls itself, its result not declared, is
                // checked as declared to give what its body is found to.
                if let Some((name, signature)) = &mut callable
                    && let Some(result) = recursive_result(
                        name,
                        signature,
                        value,
                        &expression.span,
                        environment,
                        type_parameters,
                    )
                {
                    signature.result = result;
                }
                if let Some((name, signature)) = &callable {
                    environment.declare_callable(
                        name.clone(),
                        signature.clone(),
                        &expression.span,
                    )?;
                }
                let actual = check_expression(value, environment, type_parameters)?;
                if let Some((name, signature)) = &callable
                    && let Type::Function(Some(types)) = &actual
                    && let Some(result) = types.first()
                {
                    environment.update_callable_result(
                        name,
                        &signature.identity(),
                        result.clone(),
                        environment.has_unproven_result(&value.span),
                        environment.is_parametric(&value.span),
                    );
                    if let Some(module) = environment.deferred_import_value(value)
                        && let Some(binding) = environment.lookup_mut(name)
                    {
                        binding.unavailable_module = Some(module);
                    }
                }
                let declared = annotation
                    .as_ref()
                    .map(|annotation| {
                        resolve_static_annotation(
                            annotation,
                            type_parameters,
                            &expression.span,
                            environment,
                        )
                    })
                    .transpose()?;
                if let Some(expected) = &declared {
                    let actual = as_expected_tuple(expected, value, actual.clone(), environment);
                    require(expected, &actual, &expression.span)
                        .map_err(|error| explain_nil_start(error, value, environment))?;
                    environment.record_boundary_check(
                        &expression.span,
                        &actual,
                        expected,
                        CheckPlace::Binding(match pattern {
                            Pattern::Binding(name) => Some(name.clone()),
                            _ => None,
                        }),
                    );
                }
                if callable.is_none() {
                    let mut binding = value_binding(value, &actual, environment, type_parameters)?;
                    if matches!(value.kind, ExprKind::StructSchema(..))
                        && let Pattern::Binding(name) = pattern
                        && let Some(identity) = &mut binding.schema_identity
                    {
                        identity.name.clone_from(name);
                    }
                    // A record type annotation says what each field holds,
                    // which the map literal it was declared from need not:
                    // `var d:D = {m: {}}` holds `D`'s field types, not the
                    // empty literal's.
                    if declared
                        .as_ref()
                        .is_some_and(|declared| matches!(declared.unfolded(), Type::Record { .. }))
                        && matches!(value.kind, ExprKind::Map(_))
                    {
                        binding.members.clear();
                    }
                    if let Some(declared) = declared {
                        binding.value_type = declared;
                    }
                    // A `val` read from a `var` holds its value, not its
                    // place: nothing assigns it.
                    if !*mutable {
                        binding.declared = None;
                        binding.nil_start = None;
                    }
                    if !*mutable && matches!(pattern, Pattern::Binding(_)) {
                        binding.keys_of = keys_source(value, environment).map(Rc::new);
                        // An element of a list of a map's keys is one of them.
                        if let ExprKind::Index { collection, .. } = &value.kind {
                            binding.key_of = keys_source(collection, environment).map(Rc::new);
                        }
                    }
                    // A destructuring declaration's typed bindings name
                    // types, resolved before it binds.
                    check_pattern(pattern, environment, type_parameters)?;
                    // A module's type that is not also a value, as a type
                    // alias, has nothing to destructure when it runs.
                    if binding.module_binding
                        && let Pattern::Map { entries, .. } = pattern
                        && let Some(name) = entries.iter().find_map(|(key, _)| match key {
                            MapPatternKey::String(name)
                                if binding.type_members.contains_key(name)
                                    && !binding.members.contains_key(name) =>
                            {
                                Some(name)
                            }
                            _ => None,
                        })
                    {
                        return Err(SourceError::semantic(
                            SourceErrorCode::UnknownName,
                            format!(
                                "`{name}` is a type of the module, not a value, so it cannot be \
                                 destructured; name it through the module, as `module.{name}`"
                            ),
                            expression.span.clone(),
                        ));
                    }
                    bind_semantic_pattern(pattern, &binding, environment);
                    if *mutable {
                        let declared_here = annotation.is_some();
                        let mut names = Vec::new();
                        pattern_binding_names(pattern, &mut names);
                        for name in names {
                            environment.declare_mutable(name, &expression.span, declared_here);
                        }
                    }
                }
                Ok(actual)
            }
            ExprKind::Foreign {
                name, signature, ..
            } => {
                let mut callable = function_type(
                    &signature.type_parameters,
                    &signature.parameters,
                    signature.return_annotation.as_ref(),
                    &expression.span,
                    environment,
                    None,
                )?;
                // Its result is checked when the host function returns.
                callable.result_unproven = Some(false);
                environment.record_foreign(
                    expression.span.clone(),
                    callable.identity(),
                    super::environment::foreign_resource_signature(&callable),
                );
                let value_type = function_value_type(&callable);
                environment.record_boundary_check(
                    &expression.span,
                    &Type::Unknown,
                    &callable.result,
                    CheckPlace::ForeignResult,
                );
                environment.declare_callable(name.clone(), callable, &expression.span)?;
                if let Some(binding) = environment.lookup_mut(name) {
                    binding.function_kind = super::environment::FunctionKind::Foreign;
                }
                for parameter in &signature.parameters {
                    if let Some(default) = &parameter.default {
                        let actual =
                            check_expression(default, environment, &signature.type_parameters)?;
                        if let Some(annotation) = &parameter.annotation {
                            let expected = resolve_static_annotation(
                                annotation,
                                &signature.type_parameters,
                                &default.span,
                                environment,
                            )?;
                            require(&expected, &actual, &default.span)?;
                        }
                    }
                }
                Ok(value_type)
            }
            ExprKind::Function {
                type_parameters: own_type_parameters,
                type_bounds: own_type_bounds,
                parameters,
                return_annotation,
                body,
            } => {
                let function_type_parameters =
                    scoped_type_parameters(own_type_parameters, type_parameters);
                let constraints = parameter_constraints(parameters, body, environment)?;
                let mut inferred_parameters = solved_parameter_types(&constraints);
                apply_expected_parameters(
                    parameters,
                    &mut inferred_parameters,
                    &expression.span,
                    environment,
                );
                let mut signature = function_type(
                    function_type_parameters,
                    parameters,
                    return_annotation.as_ref(),
                    &expression.span,
                    environment,
                    Some(&inferred_parameters),
                )?;
                // The enclosing function's parameters are fixed here, not
                // its own.
                signature.generic_arity = own_type_parameters.len();
                signature.bounds =
                    resolve_type_bounds(own_type_bounds, &expression.span, environment)?;
                environment.record_function(expression.span.clone(), signature.identity());
                let actual = check_function_body(
                    &expression.span,
                    parameters,
                    &signature,
                    return_annotation.as_ref(),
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
            ExprKind::StructSchema(fields, own) => {
                let field_parameters = schema_type_parameters(own, type_parameters);
                for field in fields {
                    // The schema checks what each annotated field is given,
                    // wherever it is constructed or copied: a construction
                    // may not know the schema.
                    if let Some(annotation) = &field.annotation
                        && let Ok(expected) = resolve_static_annotation(
                            annotation,
                            field_parameters,
                            &expression.span,
                            environment,
                        )
                    {
                        environment.record_boundary_check(
                            &expression.span,
                            &Type::Unknown,
                            &expected,
                            CheckPlace::Field(field.name.clone()),
                        );
                    }
                    if let Some(default) = &field.default {
                        let actual = check_expression(default, environment, type_parameters)?;
                        if let Some(annotation) = &field.annotation {
                            let expected = resolve_static_annotation(
                                annotation,
                                field_parameters,
                                &default.span,
                                environment,
                            )?;
                            require(&expected, &actual, &default.span)?;
                        }
                    }
                }
                Ok(Type::Schema)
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
            } => {
                let left_type = check_expression(left, environment, type_parameters)?;
                if matches!(operator, Binary::Pipeline) {
                    return match &right.kind {
                        ExprKind::Call { callee, arguments } => check_call(
                            callee,
                            arguments,
                            right,
                            environment,
                            type_parameters,
                            Some(left_type),
                        ),
                        ExprKind::Name(_) | ExprKind::TypeApply { .. } | ExprKind::Index { .. } => {
                            check_call(
                                right,
                                &[],
                                right,
                                environment,
                                type_parameters,
                                Some(left_type),
                            )
                        }
                        // A subjectless `match` matches the value piped to it.
                        ExprKind::Match { subject: None, .. } => {
                            environment.record_implicit_subject(right.span.clone(), left_type);
                            check_expression(right, environment, type_parameters)
                        }
                        _ => check_expression(right, environment, type_parameters),
                    };
                }
                if matches!(operator, Binary::And | Binary::Or) {
                    let mut right_environment = environment.clone();
                    let (then_facts, else_facts) = condition_facts(left, environment);
                    apply_flow_facts(
                        &mut right_environment,
                        if matches!(operator, Binary::And) {
                            then_facts
                        } else {
                            else_facts
                        },
                    );
                    let right = check_expression(right, &mut right_environment, type_parameters)?;
                    return Ok(Type::union([left_type, right]));
                }
                // `value + {field: v, ...}` on a struct or record sets its
                // fields, checked as a struct's copy checks them.
                if matches!(operator, Binary::Add)
                    && is_field_merge_target(&left_type)
                    && right.field_merge_names().is_some()
                    && let ExprKind::Map(entries) = &right.kind
                {
                    let names = right.field_merge_names().unwrap_or_default();
                    let fields = names
                        .iter()
                        .zip(entries)
                        .map(|(name, (key, value))| (name.as_str(), key, value))
                        .collect::<Vec<_>>();
                    return check_field_update(
                        expression,
                        left_type.unfolded(),
                        &fields,
                        true,
                        environment,
                        type_parameters,
                    );
                }
                let right_type = check_expression(right, environment, type_parameters)?;
                // A list literal appended to a list of tuples is the tuple
                // its elements make, as `pairs :+ [x, y]`; a map literal
                // added to a map of tuples has them as its values.
                let (left_type, right_type) = match operator {
                    Binary::Append => {
                        let right_type = match left_type.as_list() {
                            Type::List(Some(element)) => {
                                as_expected_tuple(&element, right, right_type, environment)
                            }
                            _ => right_type,
                        };
                        (left_type, right_type)
                    }
                    Binary::Prepend => {
                        let left_type = match right_type.as_list() {
                            Type::List(Some(element)) => {
                                as_expected_tuple(&element, left, left_type, environment)
                            }
                            _ => left_type,
                        };
                        (left_type, right_type)
                    }
                    // An empty literal after `??` is an empty one of the
                    // kind before it, as `xs ?? []` for a `list<T>|nil`.
                    Binary::Coalesce => {
                        let right_type = match type_subtract(&left_type, &Type::Nil) {
                            Some(present @ Type::List(Some(_))) if matches!(&right.kind, ExprKind::List(items) if items.is_empty()) => {
                                present
                            }
                            Some(present @ Type::Map(Some(_))) if matches!(&right.kind, ExprKind::Map(entries) if entries.is_empty()) => {
                                present
                            }
                            _ => right_type,
                        };
                        (left_type, right_type)
                    }
                    // And a map literal added to a map of tuples.
                    Binary::Add if matches!(left_type, Type::Map(Some(_))) => {
                        let right_type =
                            as_expected_tuple(&left_type, right, right_type, environment);
                        (left_type, right_type)
                    }
                    _ => (left_type, right_type),
                };
                binary_result(*operator, &left_type, &right_type, &expression.span)
            }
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
                let actual = check_expression(value, environment, type_parameters)?;
                // A list literal is the tuple the variable's type asks for,
                // as in its declaration: `target = [x, y]` for a
                // `target:[num, num]|nil`.
                let actual = match environment.lookup(name).map(|binding| {
                    binding
                        .declared
                        .as_ref()
                        .unwrap_or(&binding.value_type)
                        .clone()
                }) {
                    Some(expected) => as_expected_tuple(&expected, value, actual, environment),
                    None => actual,
                };
                if environment.in_trial() {
                    environment.log_assignment(name, &value.span, &actual);
                }
                if let Some(binding) = environment
                    .lookup(name)
                    .filter(|binding| !(environment.in_trial() && binding.nil_start.is_some()))
                {
                    let expected = binding.declared.as_ref().unwrap_or(&binding.value_type);
                    environment.record_boundary_check(
                        &expression.span,
                        &actual,
                        expected,
                        CheckPlace::Assignment(name.clone()),
                    );
                    require(expected, &actual, &value.span).map_err(|error| {
                        let error = error.with_extent(value);
                        if binding
                            .nil_start
                            .as_ref()
                            .is_some_and(|start| !start.assignments.is_empty())
                        {
                            explain_nil_start_assignment(error, name, binding, &actual)
                        } else {
                            let error = explain_nil_start(error, value, environment);
                            if binding.nil_start.is_none() {
                                explain_possible_nil(error, name, value, expected, &actual)
                            } else {
                                error
                            }
                        }
                    })?;
                }
                if let Some(binding) = environment.lookup_mut(name) {
                    binding.callables.clear();
                    // A value not proven to be of the declared type is checked
                    // as it is assigned, and so is of it from then on.
                    let checked = binding
                        .declared
                        .as_ref()
                        .filter(|declared| !actual.is_proven_assignable_to(declared))
                        .cloned();
                    if let Some(declared) = checked {
                        binding.value_type = declared;
                    } else if !matches!(actual, Type::Unknown) {
                        binding.value_type = actual.clone();
                    }
                }
                Ok(actual)
            }
            ExprKind::Return { value } => {
                let actual = check_expression(value, environment, type_parameters)?;
                if let Some(expected) = environment.expected_return() {
                    let actual = as_expected_tuple(&expected, value, actual.clone(), environment);
                    require(&expected, &actual, &value.span).map_err(|error| {
                        explain_nil_start(error.with_extent(value), value, environment)
                    })?;
                    environment.record_boundary_check(
                        &expression.span,
                        &actual,
                        &expected,
                        CheckPlace::Result,
                    );
                    note_generic_result(environment, &actual, &expected);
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
            } => {
                // What an `onerror` handler catches may be anything thrown,
                // so its binding is of any type, narrowed where it is used.
                let handled = if let Some(name) = error_name {
                    let mut scoped = environment.clone();
                    scoped.enter_scope();
                    scoped.declare(name.clone(), SemanticBinding::value(Type::universal()));
                    scoped.enter_handler(name);
                    let handled = check_expression(value, &mut scoped, type_parameters)?;
                    environment.merge_compatible_types(&scoped, &scoped);
                    handled
                } else {
                    check_expression(value, environment, type_parameters)?
                };
                // An error handler that completes normally recovers, and its
                // value becomes the enclosing function's result.
                if matches!(mode, DeferMode::Error) {
                    if let Some(expected) = environment.expected_return() {
                        require(&expected, &handled, &value.span)
                            .map_err(|error| error.with_extent(value))?;
                        environment.record_boundary_check(
                            &expression.span,
                            &handled,
                            &expected,
                            CheckPlace::Result,
                        );
                        note_generic_result(environment, &handled, &expected);
                    }
                    environment.record_return(handled);
                }
                Ok(Type::Nil)
            }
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
                check_expression(body, environment, type_parameters)
            }
            ExprKind::Recur(arguments) => {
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
                    if known && matches!(value.kind, ExprKind::Map(_) | ExprKind::List(_)) {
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
            ExprKind::Select(cases) => {
                let mut results = Vec::new();
                for case in cases {
                    // The value the case selects with: what a receive takes,
                    // or `nil` once the channel is closed; a task's result;
                    // and `nil` for a send, a timer, or the default.
                    let selected = match &case.kind {
                        SelectCaseKind::Receive(value) => {
                            match check_expression(value, environment, type_parameters)?.unfolded()
                            {
                                Type::Channel(Some(element)) => {
                                    Type::union([element.as_ref().clone(), Type::Nil])
                                }
                                _ => Type::Unknown,
                            }
                        }
                        SelectCaseKind::Await(value) => {
                            match check_expression(value, environment, type_parameters)?.unfolded()
                            {
                                Type::Task(Some(result)) => result.as_ref().clone(),
                                _ => Type::Unknown,
                            }
                        }
                        SelectCaseKind::After(value) => {
                            check_expression(value, environment, type_parameters)?;
                            Type::Nil
                        }
                        SelectCaseKind::Send { channel, value } => {
                            check_expression(channel, environment, type_parameters)?;
                            check_expression(value, environment, type_parameters)?;
                            Type::Nil
                        }
                        SelectCaseKind::Default => Type::Nil,
                    };
                    results.push(match &case.handler {
                        None => selected,
                        Some(handler) => {
                            // A function literal handler takes the selected
                            // value as its parameter.
                            if matches!(handler.kind, ExprKind::Function { .. }) {
                                environment.expect_parameters(handler.span.clone(), vec![selected]);
                            }
                            let handler = check_expression(handler, environment, type_parameters)?;
                            callable_result_type(&handler)
                        }
                    });
                }
                Ok(Type::union(results))
            }
            ExprKind::Match { subject, cases } => {
                let subject_type = subject
                    .as_ref()
                    .map(|subject| check_expression(subject, environment, type_parameters))
                    .transpose()?
                    .or_else(|| environment.implicit_subject(&expression.span))
                    .unwrap_or_else(Type::universal);
                let mut enum_remaining = enum_cases(&subject_type, environment);
                let coverage_enabled =
                    enum_remaining.is_some() || is_closed_coverage_type(&subject_type);
                let mut remaining = coverage_enabled.then_some(subject_type.clone());
                if enum_remaining.is_some() {
                    remaining = None;
                }
                let mut results = Vec::new();
                let mut surviving_subject_types = Vec::new();
                // The patterns of the unguarded cases so far, with the types
                // their cases constrain them to, for structural coverage.
                let mut covering: Vec<coverage::CaseRow> = Vec::new();
                // The type a value can still have on reaching each case, after
                // every earlier unguarded case that matches it whole.
                let mut unmatched = Some(subject_type.clone());
                // For a match over a tag, as `match item.kind`, the binding
                // whose tag it is and the members it may still be.
                let mut tagged = match subject.as_deref().map(|subject| &subject.kind) {
                    Some(ExprKind::Index { collection, index }) => match &collection.kind {
                        ExprKind::Name(name) => environment
                            .lookup(name)
                            .filter(|binding| binding.declared.is_none())
                            .filter(|binding| {
                                matches!(binding.value_type.unfolded(), Type::Union(_))
                            })
                            .map(|binding| {
                                (
                                    name.clone(),
                                    index.as_ref().clone(),
                                    binding.value_type.clone(),
                                )
                            }),
                        _ => None,
                    },
                    _ => None,
                };
                for case in cases {
                    let reaching_type = unmatched.clone().unwrap_or_else(|| subject_type.clone());
                    let mut scoped = environment.clone();
                    scoped.enter_scope();
                    let mut constraints = Vec::new();
                    let mut irrefutable_constraints = Vec::new();
                    for pattern in &case.patterns {
                        let constraint =
                            check_case_pattern(pattern, &mut scoped, type_parameters, &case.span)?
                                .map(|constraint| {
                                    with_subject_arguments(&constraint, &reaching_type)
                                });
                        constraints.push(constraint.clone());
                        if is_irrefutable_pattern(&pattern.pattern) {
                            irrefutable_constraints.push(constraint.clone());
                        } else if let Pattern::Literal(value) = &pattern.pattern
                            && value.kind() == ValueKind::Nil
                        {
                            // `nil` is the only value of its type, so its
                            // literal covers the type whole.
                            irrefutable_constraints.push(Some(Type::Nil));
                        } else if let Some(covered) =
                            pattern_covers(&pattern.pattern, &reaching_type)
                        {
                            // A pattern of a union's tag and bindings covers
                            // the members it may match.
                            irrefutable_constraints.push(Some(covered));
                        } else if let Pattern::Literal(value) = &pattern.pattern
                            && let Some(literal) = literal_type(value)
                            && lists_literal(&reaching_type, &literal)
                        {
                            // So does a string or number of a literal type
                            // the subject lists.
                            irrefutable_constraints.push(Some(literal));
                        }
                        // A kind with nothing said of its contents, as
                        // `l:list`, binds what of the subject is of that kind,
                        // as a `list<Value>` of a `Value`.
                        let bound = match constraint.as_ref() {
                            Some(
                                kind @ (Type::List(None)
                                | Type::Map(None)
                                | Type::Function(None)
                                | Type::Task(None)
                                | Type::Channel(None)),
                            ) => strict_kind(
                                type_intersection(&reaching_type, kind)
                                    .unwrap_or_else(|| kind.clone()),
                            ),
                            Some(constraint) => constraint.clone(),
                            None => reaching_type.clone(),
                        };
                        bind_case_pattern(&pattern.pattern, &bound, &mut scoped);
                    }
                    if case.guard.is_none() {
                        unmatched = case.patterns.iter().zip(&constraints).fold(
                            unmatched,
                            |unmatched, (pattern, constraint)| {
                                let unmatched = unmatched?;
                                match (&pattern.pattern, constraint) {
                                    (pattern, None) if is_irrefutable_pattern(pattern) => None,
                                    (pattern, Some(constraint))
                                        if is_irrefutable_pattern(pattern) =>
                                    {
                                        type_subtract(&unmatched, constraint)
                                    }
                                    (Pattern::Literal(value), _)
                                        if value.kind() == ValueKind::Nil =>
                                    {
                                        type_subtract(&unmatched, &Type::Nil)
                                    }
                                    (pattern, _)
                                        if pattern_covers(pattern, &unmatched).is_some() =>
                                    {
                                        type_subtract(
                                            &unmatched,
                                            &pattern_covers(pattern, &unmatched).expect("checked"),
                                        )
                                    }
                                    (Pattern::Literal(value), _)
                                        if literal_type(value).is_some_and(|literal| {
                                            lists_literal(&unmatched, &literal)
                                        }) =>
                                    {
                                        type_subtract(
                                            &unmatched,
                                            &literal_type(value).expect("checked"),
                                        )
                                    }
                                    _ => Some(unmatched),
                                }
                            },
                        );
                    }
                    // A case of string or number literals narrows the tag's
                    // binding to the members whose tag it may be; any other
                    // case, to those no earlier case matched.
                    if let Some((name, index, remaining_members)) = &mut tagged {
                        let texts = case
                            .patterns
                            .iter()
                            .map(|pattern| match &pattern.pattern {
                                Pattern::Literal(value) => literal_type(value),
                                _ => None,
                            })
                            .collect::<Option<Vec<_>>>();
                        let narrowed = match &texts {
                            Some(texts) => tag_split(remaining_members, index, texts),
                            None => Some((remaining_members.clone(), remaining_members.clone())),
                        };
                        if let Some((matched, rest)) = narrowed {
                            apply_flow_facts(
                                &mut scoped,
                                vec![FlowFact::Binding(name.clone(), matched)],
                            );
                            if case.guard.is_none() && texts.is_some() {
                                *remaining_members = rest;
                            }
                        }
                    }
                    let mut case_subject_type = None;
                    if let Some(Expr {
                        kind: ExprKind::Name(name),
                        ..
                    }) = subject.as_deref()
                    {
                        let narrowed = case
                            .patterns
                            .iter()
                            .zip(&constraints)
                            .filter_map(|(pattern, constraint)| {
                                constraint.clone().or_else(|| match &pattern.pattern {
                                    Pattern::Literal(value) => Some(value_type(value)),
                                    Pattern::Wildcard
                                    | Pattern::Binding(_)
                                    | Pattern::At { .. }
                                    | Pattern::Typed { .. }
                                    | Pattern::List { .. }
                                    | Pattern::Map { .. }
                                    | Pattern::Pinned(_)
                                    | Pattern::MapAll
                                    | Pattern::EnumCase { .. } => None,
                                })
                            })
                            .collect::<Vec<_>>();
                        if !narrowed.is_empty() {
                            let narrowed = Type::union(narrowed);
                            apply_flow_facts(
                                &mut scoped,
                                vec![FlowFact::Binding(name.clone(), narrowed.clone())],
                            );
                            case_subject_type = Some(narrowed);
                        } else if reaching_type != subject_type
                            && case
                                .patterns
                                .iter()
                                .any(|pattern| is_irrefutable_pattern(&pattern.pattern))
                        {
                            apply_flow_facts(
                                &mut scoped,
                                vec![FlowFact::Binding(name.clone(), reaching_type.clone())],
                            );
                            case_subject_type = Some(reaching_type.clone());
                        }
                    }
                    environment.record_match_constraints(
                        case.span.clone(),
                        constraints
                            .iter()
                            .map(|constraint| {
                                constraint
                                    .as_ref()
                                    .map(|constraint| runtime_constraint(constraint, environment))
                            })
                            .collect(),
                    );
                    if let Some(remaining_cases) = &mut enum_remaining {
                        if remaining_cases.is_empty() {
                            return Err(SourceError::semantic(
                                SourceErrorCode::UnreachableMatchCase,
                                "match case is unreachable",
                                case.span.clone(),
                            )
                            .unreachable_case(case));
                        }
                        let mut covered = Vec::new();
                        // Payload cases a refutable pattern may match, but
                        // does not cover, as `{value: 0}: Result.Ok`.
                        let mut reachable = Vec::new();
                        for (pattern, constraint) in case.patterns.iter().zip(&constraints) {
                            let payload_schema = constraint
                                .as_ref()
                                .filter(|constraint| {
                                    matches!(constraint, Type::Struct(Some(schema), _) if schema.case_enum().is_some())
                                })
                                .and_then(|constraint| known_struct_schema(constraint, environment));
                            match &pattern.pattern {
                                Pattern::EnumCase {
                                    path,
                                    case: case_name,
                                } => covered.push(enum_case(
                                    path,
                                    case_name,
                                    environment,
                                    &case.span,
                                )?),
                                pattern if payload_schema.is_some() => {
                                    let cases = enum_cases_for_constraint(
                                        constraint.as_ref(),
                                        &subject_type,
                                        environment,
                                    );
                                    if payload_schema
                                        .as_ref()
                                        .is_some_and(|schema| covers_struct(pattern, schema))
                                    {
                                        covered.extend(cases);
                                    } else {
                                        reachable.extend(cases);
                                    }
                                }
                                pattern if is_irrefutable_pattern(pattern) => {
                                    covered.extend(enum_cases_for_constraint(
                                        constraint.as_ref(),
                                        &subject_type,
                                        environment,
                                    ));
                                }
                                _ => {}
                            }
                        }
                        covered.sort_by(|left, right| left.1.cmp(&right.1));
                        covered.dedup();
                        let matching = covered
                            .iter()
                            .filter(|candidate| remaining_cases.contains(candidate))
                            .cloned()
                            .collect::<Vec<_>>();
                        if matching.is_empty()
                            && !reachable
                                .iter()
                                .any(|candidate| remaining_cases.contains(candidate))
                        {
                            return Err(SourceError::semantic(
                                SourceErrorCode::UnreachableMatchCase,
                                "match case cannot match remaining enum cases",
                                case.span.clone(),
                            )
                            .unreachable_case(case));
                        }
                        if case.guard.is_none() {
                            remaining_cases.retain(|candidate| !matching.contains(candidate));
                        }
                    }
                    if enum_remaining.is_none() && coverage_enabled && remaining.is_none() {
                        return Err(SourceError::semantic(
                            SourceErrorCode::UnreachableMatchCase,
                            "match case is unreachable",
                            case.span.clone(),
                        )
                        .unreachable_case(case));
                    }
                    if let Some(current) = &remaining {
                        if constraints.iter().all(Option::is_some)
                            && constraints.iter().all(|constraint| {
                                type_intersection(
                                    current,
                                    constraint.as_ref().expect("checked above"),
                                )
                                .is_none()
                            })
                        {
                            return Err(SourceError::semantic(
                                SourceErrorCode::UnreachableMatchCase,
                                format!("match case cannot match remaining type {current}"),
                                case.span.clone(),
                            )
                            .unreachable_case(case));
                        }
                        if case.guard.is_none() && !irrefutable_constraints.is_empty() {
                            let coverage = if irrefutable_constraints.iter().any(Option::is_none) {
                                current.clone()
                            } else {
                                Type::union(irrefutable_constraints.into_iter().flatten())
                            };
                            if type_intersection(current, &coverage).is_none() {
                                return Err(SourceError::semantic(
                                    SourceErrorCode::UnreachableMatchCase,
                                    "match case is unreachable",
                                    case.span.clone(),
                                )
                                .unreachable_case(case));
                            }
                            remaining = type_subtract(current, &coverage);
                        }
                    }
                    // A case whose every pattern earlier cases already
                    // cover, as a `[_, ...]` after `[]` and `[h, ...t]`.
                    let rows = case
                        .patterns
                        .iter()
                        .zip(&constraints)
                        .map(|(pattern, constraint)| coverage::CaseRow {
                            constraint: constraint.clone(),
                            pattern: &pattern.pattern,
                        })
                        .collect::<Vec<_>>();
                    if !covering.is_empty()
                        && rows.iter().all(|row| {
                            !coverage::reachable(&subject_type, &covering, row, environment)
                        })
                    {
                        return Err(SourceError::semantic(
                            SourceErrorCode::UnreachableMatchCase,
                            "match case is unreachable: earlier cases match every value it does",
                            case.span.clone(),
                        )
                        .unreachable_case(case));
                    }
                    if case.guard.is_none() {
                        covering.extend(rows);
                    }
                    if let Some(guard) = &case.guard {
                        check_expression(guard, &mut scoped, type_parameters)?;
                        {
                            let (facts, _) = condition_facts(guard, &scoped);
                            apply_flow_facts(&mut scoped, facts);
                        }
                    }
                    let checked =
                        check_expression_with_flow(&case.value, &mut scoped, type_parameters)?;
                    // A case that falls through leaves the subject with the type
                    // it narrowed it to, or, narrowing nothing, the type that
                    // reached it.
                    if checked.continuation == Continuation::FallsThrough && case.guard.is_none() {
                        surviving_subject_types.push(case_subject_type.unwrap_or(reaching_type));
                    }
                    results.push(checked.value_type);
                }
                // Every match covers every value of its subject
                // (docs/decisions/2026-12-04-exhaustive-matches.md): by the
                // types its cases take whole, or by their structure.
                let covered_by_type = if coverage_enabled {
                    remaining.is_none()
                } else {
                    unmatched
                        .as_ref()
                        .is_none_or(|rest| matches!(rest, Type::Never))
                };
                // A subject of unknown type, or with unknown parts, as the
                // arguments of a function whose parameters have no types, is
                // gradual code, checked once it has types; under strict
                // typing every subject has them.
                let unchecked = subject_type.contains_part(&|part| matches!(part, Type::Unknown));
                if !covered_by_type
                    && !unchecked
                    && !coverage::exhaustive(
                        &literal_subject(subject.as_deref(), environment)
                            .unwrap_or_else(|| subject_type.clone()),
                        &covering,
                        environment,
                    )
                {
                    // In an `onerror` handler, a match over what it caught
                    // rethrows what it does not handle, rather than
                    // recovering from it with `nil`.
                    let rethrown = environment
                        .caught()
                        .filter(|caught| subject_root(subject.as_deref()) == Some(*caught));
                    let rest = match rethrown {
                        Some(caught) => format!(
                            "`_ => throw {caught}` to rethrow the errors this handler does not \
                             handle"
                        ),
                        None => "`_ => nil` to give `nil` for the rest".into(),
                    };
                    let message = match remaining.filter(|_| coverage_enabled) {
                        Some(remaining) => format!("non-exhaustive match; missing {remaining}"),
                        None => format!(
                            "non-exhaustive match: no case matches some values of {}; add cases \
                             for them, or {rest}",
                            subject_type.widen_literals()
                        ),
                    };
                    return Err(non_exhaustive(message, expression, cases, rethrown));
                }
                if let Some(remaining) = enum_remaining
                    && !remaining.is_empty()
                {
                    let missing = remaining
                        .iter()
                        .map(|(identity, case)| format!("{}.{}", identity.name, case))
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Err(SourceError::semantic(
                        SourceErrorCode::NonExhaustiveMatch,
                        format!("non-exhaustive match; missing {missing}"),
                        expression.span.clone(),
                    )
                    .with_extent(expression));
                }
                if let Some(Expr {
                    kind: ExprKind::Name(name),
                    ..
                }) = subject.as_deref()
                    && !surviving_subject_types.is_empty()
                {
                    apply_flow_facts(
                        environment,
                        vec![FlowFact::Binding(
                            name.clone(),
                            Type::union(surviving_subject_types),
                        )],
                    );
                }
                Ok(
                    if results
                        .iter()
                        .all(|value_type| matches!(value_type, Type::Never))
                    {
                        Type::Never
                    } else {
                        join_branches(results)
                    },
                )
            }
            ExprKind::StructInit { schema, fields } => {
                let schema_type = check_expression(schema, environment, type_parameters)?;
                require_operation_operand(&Type::Schema, &schema_type, &expression.span)?;
                let schema_binding = expression_binding(schema, environment)
                    .filter(|binding| binding.value_type == Type::Schema);
                let mut provided = std::collections::HashSet::new();
                // A generic schema's type arguments are inferred from the
                // fields given.
                let generic = schema_binding
                    .as_ref()
                    .is_some_and(|schema| schema.schema_arity > 0);
                let mut substitutions = HashMap::new();
                for (name, value) in fields {
                    if !provided.insert(name) {
                        return Err(SourceError::semantic(
                            SourceErrorCode::DuplicateName,
                            format!("duplicate struct field `{name}`"),
                            value.span.clone(),
                        )
                        .with_extent(value));
                    }
                    let actual = check_expression(value, environment, type_parameters)?;
                    if let Some(schema) = &schema_binding {
                        let expected = schema.members.get(name).ok_or_else(|| {
                            SourceError::semantic(
                                SourceErrorCode::UnknownMember,
                                format!("struct schema has no field `{name}`"),
                                value.span.clone(),
                            )
                            .with_extent(value)
                        })?;
                        if generic {
                            infer(
                                &expected.value_type,
                                &actual,
                                &mut substitutions,
                                &value.span,
                            )
                        } else {
                            require(&expected.value_type, &actual, &value.span)
                        }
                        .map_err(|error| explain_nil_start(error, value, environment))?;
                        // A generic field is checked as of the type arguments
                        // inferred so far, which include its own.
                        environment.record_boundary_check(
                            &expression.span,
                            &actual,
                            &super::semantic::substitute(&expected.value_type, &substitutions),
                            CheckPlace::Field(name.clone()),
                        );
                    }
                }
                if let Some(schema) = &schema_binding
                    && let Some(name) = schema
                        .required_fields
                        .iter()
                        .find(|name| !provided.contains(*name))
                {
                    return Err(SourceError::semantic(
                        SourceErrorCode::MissingField,
                        format!("missing required struct field `{name}`"),
                        expression.span.clone(),
                    )
                    .with_extent(expression));
                }
                // A schema reached through a module, as in `shapes.Point {...}`,
                // has its identity on the member's binding. A type argument no
                // field given determines types no value the struct holds, as
                // the error type of `Result.Ok {value: 1}`: it is `never`.
                let arguments = schema_binding.as_ref().map_or_else(Vec::new, |schema| {
                    (0..schema.schema_arity)
                        .map(|index| substitutions.get(&index).cloned().unwrap_or(Type::Never))
                        .collect()
                });
                Ok(schema_binding
                    .and_then(|binding| binding.schema_identity)
                    .or_else(|| known_schema_identity(schema, environment))
                    .map_or(Type::Struct(None, Vec::new()), |identity| {
                        Type::Struct(Some(identity), arguments)
                    }))
            }
            ExprKind::StructCopy { value, fields } => {
                let result = check_expression(value, environment, type_parameters)?;
                let fields = fields
                    .iter()
                    .map(|(name, replacement)| (name.as_str(), replacement, replacement))
                    .collect::<Vec<_>>();
                check_field_update(
                    expression,
                    result,
                    &fields,
                    false,
                    environment,
                    type_parameters,
                )
            }
            ExprKind::Index { collection, index } => {
                let collection_expression = collection;
                // A statically imported module's exports are known, so one
                // it does not have is an error here, not `nil` when it runs.
                if let ExprKind::Name(module) = &collection_expression.kind
                    && let ExprKind::Value(Value::Str(member)) = &index.kind
                    && let Some(binding) = environment.lookup(module)
                    && binding.module_binding
                    && !binding.members.contains_key(member.as_ref())
                {
                    return Err(SourceError::semantic(
                        SourceErrorCode::UnknownName,
                        format!("module `{module}` has no export `{member}`"),
                        expression.span.clone(),
                    )
                    .with_extent(expression));
                }
                let collection = check_expression(collection, environment, type_parameters)?;
                let index_type = check_expression(index, environment, type_parameters)?;
                // A bounded type parameter's value has the fields its bound
                // lists, and only those are known of it.
                if let Type::Generic(parameter) = &collection
                    && let Some(bound) = super::semantic::type_parameter_bound(*parameter)
                {
                    return match &index.kind {
                        ExprKind::Value(Value::Str(name))
                            if let Some(field) = bound.unfolded().record_field(name) =>
                        {
                            Ok(field.clone())
                        }
                        _ => Err(SourceError::semantic(
                            SourceErrorCode::UnknownMember,
                            format!(
                                "{collection} is known only by its bound {bound}, which lists no such field"
                            ),
                            expression.span.clone(),
                        )
                        .with_extent(expression)),
                    };
                }
                if let Type::Tuple(elements) = &collection
                    && let Some(element) = constant_index(index, elements.len())
                {
                    return Ok(elements[element].clone());
                }
                // So does one into a union of tuples, each long enough: one
                // of their elements there, as a tag `r[0]`.
                if let Type::Union(members) = collection.unfolded()
                    && let Some(elements) = members
                        .iter()
                        .map(|member| match member.unfolded() {
                            Type::Tuple(elements) => {
                                constant_index(index, elements.len()).map(|at| elements[at].clone())
                            }
                            _ => None,
                        })
                        .collect::<Option<Vec<_>>>()
                {
                    return Ok(Type::union(elements));
                }
                let result = index_result(&collection, &index_type, &expression.span)?;
                // One of a map's own keys reads one of its values.
                if let Some(path) = stable_path(collection_expression, environment)
                    && is_key_of(index, &path, environment)
                    && let Type::Map(Some((_, value))) = collection.as_map()
                {
                    return Ok(*value);
                }
                if let Some(schema) = known_struct_schema(&collection, environment)
                    && let ExprKind::Value(Value::Str(name)) = &index.kind
                    && !schema.members.contains_key(name.as_ref())
                {
                    return Err(SourceError::semantic(
                        SourceErrorCode::UnknownMember,
                        format!("struct has no field `{name}`"),
                        expression.span.clone(),
                    )
                    .with_extent(expression));
                }
                if let (ExprKind::Name(name), ExprKind::Value(Value::Str(key))) =
                    (&collection_expression.kind, &index.kind)
                    && let Some(narrowed) = environment
                        .lookup(name)
                        .and_then(|binding| binding.member_facts.get(key.as_ref()))
                {
                    return Ok(narrowed.clone());
                }
                if let ExprKind::Value(Value::Str(name)) = &index.kind
                    && let Some(field) = collection.record_field(name)
                {
                    return Ok(field.clone());
                }
                // A field every member of a union lists is of any of their
                // types for it, as a tag is: a record's or a struct's field,
                // or a string-keyed map's value or `nil`.
                if let ExprKind::Value(Value::Str(name)) = &index.kind
                    && let Type::Union(members) = collection.unfolded()
                    && let Some(fields) = members
                        .iter()
                        .map(|member| match member.unfolded() {
                            Type::Struct(Some(identity), arguments) => {
                                super::semantic::schema_fields(&identity, &arguments)?
                                    .get(name.as_ref())
                                    .cloned()
                            }
                            Type::Map(Some((key, value))) if Type::Str.is_assignable_to(&key) => {
                                Some(Type::union([*value, Type::Nil]))
                            }
                            other => other.record_field(name).cloned(),
                        })
                        .collect::<Option<Vec<_>>>()
                {
                    return Ok(Type::union(fields));
                }
                Ok(expression_binding(expression, environment)
                    .map(|binding| binding.value_type)
                    .or_else(|| known_struct_field_type(&collection, &expression.kind, environment))
                    .unwrap_or(result))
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
                    environment.merge_compatible_types(&scoped, &scoped);
                    return Ok(CheckedExpression::terminates(result));
                }
            }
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
        ValueKind::Channel => Type::Channel(None),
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
        // A value of any type, as an element of a bare `list` or a field of
        // parsed JSON, is narrowed or converted before it is used as one.
        let any = if actual.contains_part(&|part| matches!(part, Type::Any))
            && !expected.contains_part(&|part| matches!(part, Type::Any))
        {
            // A type parameter of a generic callee names nothing where the
            // value is: the examples show `num` in its place.
            let example = (0..32)
                .filter(|index| {
                    expected.contains_part(&|part| matches!(part, Type::Generic(i) if i == index))
                })
                .map(|index| (index, Type::Num))
                .collect::<HashMap<_, _>>();
            let example = if example.is_empty() {
                expected_display.clone()
            } else {
                substitute(expected, &example).to_string()
            };
            format!(
                "; a value of any type is narrowed first: match it by its type, or convert it \
                 with `as`, as `value as {example}`, or give where it comes from a type, as \
                 `list<{example}>` for a bare `list`"
            )
        } else {
            String::new()
        };
        let detail = format!("{detail}{literal}{any}");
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
