//! Bindings for declared values, enums, schemas, and the VM's builtins.

use super::call_facts::keys_source;
use super::expectation::as_expected_tuple;
use super::expectation::expect_down;
use super::functions::callable_signature;
use super::functions::function_type;
use super::functions::recursive_result;
use super::nil_starts::explain_nil_start;
use super::nil_starts::explain_nil_start_assignment;
use super::nil_starts::explain_possible_nil;
use super::patterns::bind_semantic_pattern;
use super::patterns::check_pattern;
use super::patterns::pattern_binding_names;
use super::require;
use crate::source::SourceErrorCode;
use crate::source::ast::ForeignSignature;
use crate::source::ast::MapPatternKey;
use crate::source::ast::Pattern;
use crate::source::ast::TypeAnnotation;
use crate::source::environment::CheckPlace;
use crate::source::environment::function_value_type;
use std::rc::Rc;

use slug_vm::{SourceSpan, Value};

use super::module::{imported_modules, unavailable_import};
use super::{check_expression, value_type};
use crate::source::{
    SourceError,
    ast::{Expr, ExprKind},
    environment::{CallableSignature, Environment, SemanticBinding},
    semantic::{SchemaIdentity, Type, resolve_static_annotation},
};

pub(super) fn expression_binding(
    expression: &Expr,
    environment: &Environment,
) -> Option<SemanticBinding> {
    crate::source::stack::grow(|| match &expression.kind {
        ExprKind::Name(name) => environment.lookup(name).cloned(),
        ExprKind::TypeApply { callee, .. } => expression_binding(callee, environment),
        ExprKind::Index { collection, index } => {
            let collection = expression_binding(collection, environment)?;
            let ExprKind::Value(Value::Str(name)) = &index.kind else {
                return None;
            };
            // A member that says nothing of its value, as a map literal's
            // key does, leaves the read to the collection's type.
            collection
                .members
                .get(name.as_ref())
                .filter(|member| {
                    !matches!(member.value_type, Type::Unknown)
                        || !member.callables.is_empty()
                        || !member.members.is_empty()
                        || member.schema_identity.is_some()
                })
                .cloned()
        }
        ExprKind::Call { callee, arguments } if matches!(&callee.kind, ExprKind::Name(name) if name == "import") => {
            imported_modules(arguments, environment)
        }
        _ => None,
    })
}

/// The binding an unannotated declaration gives its value. It keeps the
/// value's type, including any part the checker could not infer, which stays
/// dynamic as it is where the value is used directly: naming a value never
/// changes its type.
pub(super) fn value_binding(
    expression: &Expr,
    value_type: &Type,
    environment: &mut Environment,
    type_parameters: &[String],
) -> Result<SemanticBinding, SourceError> {
    crate::source::stack::grow(|| {
        if let Some(binding) = expression_binding(expression, environment) {
            return Ok(binding);
        }
        // An import keeps naming its module when it has no types, as
        // `bind_imports` declared it, so a type named through it in a
        // function body says why, as one in an alias does.
        if let ExprKind::Call { callee, arguments } = &expression.kind
            && let Some(binding) = unavailable_import(callee, arguments, environment)
        {
            return Ok(binding);
        }
        if let ExprKind::Map(entries) = &expression.kind {
            let mut binding = SemanticBinding::value(value_type.clone());
            for (key, value) in entries {
                if let ExprKind::Value(Value::Str(name)) = &key.kind {
                    binding.members.insert(
                        name.to_string(),
                        static_map_member_binding(value, environment, type_parameters)?,
                    );
                }
            }
            return Ok(binding);
        }
        if let Some(schema) = known_struct_schema(value_type, environment) {
            let mut binding = SemanticBinding::value(value_type.clone());
            binding.members = schema.members;
            return Ok(binding);
        }
        let mut binding = SemanticBinding::value(value_type.clone());
        binding.unavailable_module = environment.deferred_import_value(expression);
        Ok(binding)
    })
}

pub(super) fn static_map_member_binding(
    expression: &Expr,
    environment: &mut Environment,
    type_parameters: &[String],
) -> Result<SemanticBinding, SourceError> {
    crate::source::stack::grow(|| {
        if let Some(binding) = expression_binding(expression, environment) {
            return Ok(binding);
        }
        match &expression.kind {
            ExprKind::Value(value) => Ok(SemanticBinding::value(value_type(value))),
            ExprKind::Map(_) => {
                value_binding(expression, &Type::Map(None), environment, type_parameters)
            }
            _ => {
                let mut member = SemanticBinding::value(Type::Unknown);
                member.unavailable_module = environment.deferred_import_value(expression);
                Ok(member)
            }
        }
    })
}

/// Declares the VM's own builtins with a fixed result. `cfg` gives a
/// configured value as it is when it does not convert to its fallback's type,
/// so it stays dynamic. `describe` gives a module's declarations in the shape
/// the VM builds them.
pub(super) fn declare_vm_builtins(environment: &mut Environment) {
    let parameter = |label: &str, value_type: Type, has_default: bool| {
        crate::source::environment::CallableParameter {
            label: Some(label.into()),
            value_type,
            has_default,
            variadic: false,
            inferred: false,
        }
    };
    let tag = Type::record(
        vec![
            (
                "arguments".into(),
                Type::List(Some(Box::new(Type::universal()))),
            ),
            ("name".into(), Type::Str),
        ],
        false,
    );
    let declaration = Type::record(
        vec![
            ("documentation".into(), Type::union([Type::Str, Type::Nil])),
            ("exported".into(), Type::Bool),
            ("mutable".into(), Type::Bool),
            ("name".into(), Type::Str),
            ("tags".into(), Type::List(Some(Box::new(tag)))),
            ("task".into(), Type::Bool),
            ("value".into(), Type::universal()),
        ],
        false,
    );
    for (name, parameters, result) in [
        ("int", vec![parameter("value", Type::Num, false)], Type::Num),
        (
            "stacktrace",
            vec![parameter("error", Type::universal(), false)],
            Type::Str,
        ),
        (
            "describe",
            vec![
                parameter("module", Type::Str, false),
                parameter("unexported", Type::Bool, true),
            ],
            Type::List(Some(Box::new(declaration))),
        ),
    ] {
        if environment.lookup(name).is_none() {
            let mut binding = SemanticBinding::callable(CallableSignature {
                identity_cache: std::cell::OnceCell::new(),
                generic_arity: 0,
                generic_base: 0,
                type_parameter_names: Vec::new(),
                parameters,
                result,
                result_unproven: false,
                bounds: Vec::new(),
            });
            binding.implicit = true;
            environment.declare(name.into(), binding);
        }
    }
    declare_error(environment);
    // `value as Type`, which the parser makes `as<Type>(value)`: its result
    // is unproven, so each call checks it against the type, or, where the
    // type names its function's type parameters, its caller does.
    if environment.lookup("as").is_none() {
        let mut binding = SemanticBinding::callable(CallableSignature {
            identity_cache: std::cell::OnceCell::new(),
            generic_arity: 1,
            generic_base: 0,
            type_parameter_names: vec!["T".into()],
            parameters: vec![parameter("value", Type::universal(), false)],
            result: Type::Generic(0),
            result_unproven: true,
            bounds: Vec::new(),
        });
        binding.implicit = true;
        environment.declare("as".into(), binding);
    }
    // `cfg(key, fallback)` gives a configured value of its fallback's type,
    // as configuration converts strings to it: its result is unproven, so
    // each call checks it, and a configured value of another type throws
    // there rather than flowing on.
    if environment.lookup("cfg").is_none() {
        let mut binding = SemanticBinding::callable(CallableSignature {
            identity_cache: std::cell::OnceCell::new(),
            generic_arity: 1,
            generic_base: 0,
            type_parameter_names: vec!["T".into()],
            parameters: vec![
                parameter("key", Type::Str, false),
                parameter("fallback", Type::Generic(0), false),
            ],
            result: Type::Generic(0),
            result_unproven: true,
            bounds: Vec::new(),
        });
        binding.implicit = true;
        environment.declare("cfg".into(), binding);
    }
}

/// Declares the enum type `name` and its binding, whose members are its
/// fieldless cases; [`declare_enum_payloads`] adds its payload cases.
pub(super) fn declare_enum(
    environment: &mut Environment,
    expression: &Expr,
    module_name: Option<&str>,
) {
    let ExprKind::Enum {
        name,
        cases,
        type_parameters,
        payloads,
        ..
    } = &expression.kind
    else {
        return;
    };
    let mut identity = crate::source::semantic::EnumIdentity::declared(
        expression.span.path.as_ref(),
        name.clone(),
    );
    if let Some(module) = module_name {
        identity.set_runtime_module(module.into());
    }
    identity.set_position(expression.span.line, expression.span.column);
    let mut binding = SemanticBinding::value(Type::Map(None));
    for case in cases {
        binding.members.insert(
            case.clone(),
            SemanticBinding::value(Type::Enum(identity.clone(), Vec::new())),
        );
    }
    environment.declare_type(
        name.clone(),
        crate::source::environment::TypeMember::Enum {
            identity,
            cases: cases.clone(),
            arity: type_parameters.len(),
            payloads: payloads.iter().map(|(case, _)| case.clone()).collect(),
        },
    );
    environment.declare(name.clone(), binding);
}

/// Makes each enum payload case a schema member of its enum's binding, as
/// `Result.Ok`, with fields typed once aliases are resolved. Its identity is
/// the enum's, qualified by the case, so its structs are the enum's values.
pub(super) fn declare_enum_payloads(
    expressions: &[Expr],
    environment: &mut Environment,
) -> Result<(), SourceError> {
    for expression in expressions {
        let ExprKind::Enum {
            name,
            type_parameters,
            payloads,
            ..
        } = &expression.kind
        else {
            continue;
        };
        let Some(crate::source::environment::TypeMember::Enum { identity, .. }) =
            environment.type_member(name).cloned()
        else {
            continue;
        };
        for (case, fields) in payloads {
            let mut schema =
                schema_binding(fields, type_parameters, environment, &[], &expression.span)?;
            // A generic enum's fieldless schema still takes its parameters.
            schema.schema_arity = type_parameters.len();
            schema.schema_identity = Some(identity.enum_case(case));
            register_schema(&schema);
            if let Some(binding) = environment.lookup_mut(name) {
                binding.members.insert(case.clone(), schema);
            }
        }
    }
    Ok(())
}

/// The type parameters a schema's field annotations may name: a generic
/// schema's own, or else those of the code around it.
pub(super) fn schema_type_parameters<'a>(own: &'a [String], outer: &'a [String]) -> &'a [String] {
    if own.is_empty() { outer } else { own }
}

pub(super) fn schema_binding(
    fields: &[crate::source::ast::StructSchemaField],
    own_parameters: &[String],
    environment: &mut Environment,
    type_parameters: &[String],
    span: &SourceSpan,
) -> Result<SemanticBinding, SourceError> {
    let field_parameters = schema_type_parameters(own_parameters, type_parameters);
    let mut binding = SemanticBinding::value(Type::Schema);
    binding.schema_arity = own_parameters.len();
    binding.schema_identity = Some(SchemaIdentity::declared(
        format!("{}:{}:{}", span.path, span.line, span.column),
        "<schema>",
    ));
    for field in fields {
        let value_type = if let Some(annotation) = &field.annotation {
            let expected = resolve_static_annotation(
                annotation,
                field_parameters,
                &field.default.as_ref().map_or_else(
                    || SourceSpan::new("<schema>", 1, 1),
                    |default| default.span.clone(),
                ),
                environment,
            )?;
            if let Some(default) = &field.default {
                // A default naming a value declared later has no type yet.
                if let Ok(actual) = check_expression(default, environment, type_parameters) {
                    super::require(&expected, &actual, &default.span)?;
                }
            }
            expected
        } else if let Some(default) = &field.default {
            // Construction and copying can replace a default, so like a
            // `var` initializer, a `nil` default means no value yet.
            match check_expression(default, environment, type_parameters)?.widen_unknown() {
                Type::Nil => Type::universal(),
                default_type => default_type,
            }
        } else {
            Type::Unknown
        };
        if field.default.is_none() {
            binding.required_fields.insert(field.name.clone());
        }
        binding
            .members
            .insert(field.name.clone(), SemanticBinding::value(value_type));
    }
    register_schema(&binding);
    Ok(binding)
}

/// Records the field types of `binding`'s schema, and of the schemas it
/// carries as a module, for comparing their structs with record types.
pub(super) fn register_schema(binding: &SemanticBinding) {
    if let Some(identity) = &binding.schema_identity {
        crate::source::semantic::register_schema_fields(
            identity,
            binding.schema_arity,
            binding
                .members
                .iter()
                .map(|(name, field)| (name.clone(), field.value_type.clone()))
                .collect(),
        );
    }
    // A module carries its schemas, and an enum its payload cases' schemas.
    for member in binding.members.values().chain(&binding.schemas) {
        if member.module_binding || member.schema_identity.is_some() || !member.members.is_empty() {
            register_schema(member);
        }
    }
}

/// The schema of a struct of `value_type`, with a generic schema's field
/// types given its type arguments, unknown where it has none.
pub(super) fn known_struct_schema(
    value_type: &Type,
    environment: &Environment,
) -> Option<SemanticBinding> {
    let Type::Struct(Some(identity), arguments) = value_type else {
        return None;
    };
    let mut schema = environment.schema_by_identity(identity)?;
    if schema.schema_arity > 0 {
        let substitutions = arguments.iter().cloned().enumerate().collect();
        for field in schema.members.values_mut() {
            field.value_type =
                crate::source::semantic::substitute(&field.value_type, &substitutions);
        }
    }
    Some(schema)
}

pub(super) fn known_struct_field_type(
    collection_type: &Type,
    expression: &ExprKind,
    environment: &Environment,
) -> Option<Type> {
    let ExprKind::Index { index, .. } = expression else {
        return None;
    };
    let ExprKind::Value(Value::Str(name)) = &index.kind else {
        return None;
    };
    known_struct_schema(collection_type, environment)
        .and_then(|schema| schema.members.get(name.as_ref()).cloned())
        .map(|field| field.value_type)
}

pub(super) fn known_schema_identity(
    expression: &Expr,
    environment: &Environment,
) -> Option<SchemaIdentity> {
    let ExprKind::Name(name) = &expression.kind else {
        return None;
    };
    environment.lookup(name).and_then(|binding| {
        (binding.value_type == Type::Schema)
            .then(|| binding.schema_identity.clone())
            .flatten()
    })
}

/// A `val` or `var` declaration: its value, checked against its annotation,
/// and the bindings its pattern makes.
#[allow(clippy::too_many_lines)]
pub(super) fn check_declaration(
    expression: &Expr,
    pattern: &Pattern,
    annotation: Option<&TypeAnnotation>,
    value: &Expr,
    mutable: bool,
    environment: &mut Environment,
    type_parameters: &[String],
) -> Result<Type, SourceError> {
    // An annotated function literal takes its parameters' types
    // from the annotation, and an annotated call its result's;
    // a wrong annotation is reported below.
    if let Some(annotation) = annotation
        && let Ok(expected) =
            resolve_static_annotation(annotation, type_parameters, &expression.span, environment)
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
        environment.declare_callable(name.clone(), signature.clone(), &expression.span)?;
    }
    let actual = check_expression(value, environment, type_parameters)?;
    if let Some((name, signature)) = &callable
        && let Some(types) =
            crate::source::environment::function_value_parts(&actual, signature.generic_base)
        && let Some(result) = types.first()
    {
        environment.update_callable_result(name, &signature.identity(), result.clone());
        if let Some(module) = environment.deferred_import_value(value)
            && let Some(binding) = environment.lookup_mut(name)
        {
            binding.unavailable_module = Some(module);
        }
    }
    let declared = annotation
        .as_ref()
        .map(|annotation| {
            resolve_static_annotation(annotation, type_parameters, &expression.span, environment)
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
            // A declared function that fits the annotation only through its
            // signatures, instantiated or with defaults left out, is called
            // as the annotation says: `val k: fn(num):num = inc` takes one
            // argument.
            if !binding.callables.is_empty() && !binding.value_type.is_assignable_to(&declared) {
                binding.callables.clear();
            }
            binding.value_type = declared;
        }
        // A `val` read from a `var` holds its value, not its
        // place: nothing assigns it.
        if !mutable {
            binding.declared = None;
            binding.nil_start = None;
        }
        if !mutable && matches!(pattern, Pattern::Binding(_)) {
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
        if mutable {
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

/// A `foreign` declaration: the callable it binds, and its defaults.
pub(super) fn check_foreign(
    expression: &Expr,
    name: &str,
    signature: &ForeignSignature,
    environment: &mut Environment,
    _type_parameters: &[String],
) -> Result<Type, SourceError> {
    let mut callable = function_type(
        &signature.type_parameters,
        &signature.parameters,
        signature.return_annotation.as_ref(),
        &expression.span,
        environment,
        None,
    )?;
    // Its result is checked when the host function returns, so it must be
    // a type a check can establish; a builtin's is the runtime's own.
    if !environment.builtin_contract
        && let Some(reason) = super::calls::uncheckable_reason(&callable.result)
    {
        return Err(SourceError::semantic(
            SourceErrorCode::UncheckableConversion,
            format!(
                "the result of `foreign {name}` is checked when the host function returns, so it cannot be `{}`: {reason}",
                callable.result
            ),
            expression.span.clone(),
        ));
    }
    // What host code sends into a sink it is given is checked against the
    // sink's type when it enters the channel, so that type must be one the
    // declaration fixes, not a type parameter.
    if !environment.builtin_contract
        && let Some(parameter) = callable.parameters.iter().find(|parameter| {
            parameter.value_type.contains_part(&|part| {
                matches!(part, Type::Sink(Some(element))
                    if element.contains_part(&|inner| matches!(inner, Type::Generic(_))))
            })
        })
    {
        return Err(SourceError::semantic(
            SourceErrorCode::UncheckableConversion,
            format!(
                "what host code sends into `{}` of `foreign {name}` is checked when it enters the channel, so its sink cannot be of a type parameter, which no check at run time can see: give the sink a concrete type, as `sink<str>`",
                parameter.label.clone().unwrap_or_default()
            ),
            expression.span.clone(),
        ));
    }
    // Its result is checked when the host function returns.
    callable.result_unproven = false;
    environment.record_foreign(
        expression.span.clone(),
        callable.identity(),
        crate::source::environment::foreign_resource_signature(&callable),
    );
    let value_type = function_value_type(&callable);
    environment.record_boundary_check(
        &expression.span,
        &Type::Unknown,
        &callable.result,
        CheckPlace::ForeignResult,
    );
    // A sink it is given may mint a producer, whose sends are checked
    // against what the sink takes.
    for (index, parameter) in callable.parameters.iter().enumerate() {
        if let Type::Sink(Some(element)) = &parameter.value_type {
            environment.record_boundary_check(
                &expression.span,
                &Type::Unknown,
                element,
                CheckPlace::ForeignSend(index),
            );
        }
    }
    environment.declare_callable(name.to_string(), callable, &expression.span)?;
    if let Some(binding) = environment.lookup_mut(name) {
        binding.function_kind = crate::source::environment::FunctionKind::Foreign;
    }
    for parameter in &signature.parameters {
        if let Some(default) = &parameter.default {
            let actual = check_expression(default, environment, &signature.type_parameters)?;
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

/// An assignment to a `var`: its value, checked against the `var`'s type.
pub(super) fn check_assignment(
    expression: &Expr,
    name: &str,
    value: &Expr,
    environment: &mut Environment,
    type_parameters: &[String],
) -> Result<Type, SourceError> {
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
            CheckPlace::Assignment(name.to_string()),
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

/// `Error`, a function `Error(msg, type = "Error", code = nil, data = nil,
/// cause = nil)` and, unless the module declares a type of that name, the
/// closed record type it returns.
fn declare_error(environment: &mut Environment) {
    let parameter = |label: &str, value_type: Type, has_default: bool| {
        crate::source::environment::CallableParameter {
            label: Some(label.into()),
            value_type,
            has_default,
            variadic: false,
            inferred: false,
        }
    };
    if environment.lookup("Error").is_none() {
        let mut binding = SemanticBinding::callable(CallableSignature {
            identity_cache: std::cell::OnceCell::new(),
            generic_arity: 0,
            generic_base: 0,
            type_parameter_names: Vec::new(),
            parameters: vec![
                parameter("msg", Type::Str, false),
                parameter("type", Type::Str, true),
                parameter("code", Type::universal(), true),
                parameter("data", Type::universal(), true),
                parameter("cause", Type::universal(), true),
            ],
            result: Type::standard_error(),
            result_unproven: false,
            bounds: Vec::new(),
        });
        binding.implicit = true;
        environment.declare("Error".into(), binding);
    }
    if environment.type_member("Error").is_none() {
        environment.declare_type(
            "Error".into(),
            crate::source::environment::TypeMember::Alias(Type::standard_error()),
        );
    }
}
