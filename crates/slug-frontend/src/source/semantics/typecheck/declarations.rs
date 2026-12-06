//! Bindings for declared values, enums, schemas, and the VM's builtins.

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
        if let ExprKind::StructSchema(fields, own) = &expression.kind {
            return schema_binding(fields, own, environment, type_parameters, &expression.span);
        }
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
                generic_arity: 0,
                type_parameter_names: Vec::new(),
                parameters,
                result,
                result_unproven: Some(false),
                parametric: false,
                bounds: Vec::new(),
            });
            binding.implicit = true;
            environment.declare(name.into(), binding);
        }
    }
    // `value as Type`, which the parser makes `as<Type>(value)`: its result
    // is unproven, so each call checks it against the type, or, where the
    // type names its function's type parameters, its caller does.
    if environment.lookup("as").is_none() {
        let mut binding = SemanticBinding::callable(CallableSignature {
            generic_arity: 1,
            type_parameter_names: vec!["T".into()],
            parameters: vec![parameter("value", Type::universal(), false)],
            result: Type::Generic(0),
            result_unproven: Some(true),
            parametric: false,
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
            generic_arity: 1,
            type_parameter_names: vec!["T".into()],
            parameters: vec![
                parameter("key", Type::Str, false),
                parameter("fallback", Type::Generic(0), false),
            ],
            result: Type::Generic(0),
            result_unproven: Some(true),
            parametric: false,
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
            resolve_static_annotation(
                annotation,
                field_parameters,
                &field.default.as_ref().map_or_else(
                    || SourceSpan::new("<schema>", 1, 1),
                    |default| default.span.clone(),
                ),
                environment,
            )?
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
