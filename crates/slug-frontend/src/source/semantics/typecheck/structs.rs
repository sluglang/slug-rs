//! Structs: schemas, constructions, and copies.

use super::check_expression;
use super::declarations::expression_binding;
use super::declarations::known_schema_identity;
use super::generics::infer;
use super::nil_starts::explain_nil_start;
use super::operators::check_field_update;
use super::operators::require_operation_operand;
use super::require;
use crate::fxhash::HashMap;
use crate::source::SourceError;
use crate::source::SourceErrorCode;
use crate::source::ast::Expr;
use crate::source::environment::CheckPlace;
use crate::source::environment::Environment;
use crate::source::semantic::Type;

/// A struct construction: its schema, and each field against it.
pub(super) fn check_struct_init(
    expression: &Expr,
    schema: &Expr,
    fields: &[(String, Expr)],
    environment: &mut Environment,
    type_parameters: &[String],
) -> Result<Type, SourceError> {
    let schema_type = check_expression(schema, environment, type_parameters)?;
    require_operation_operand(&Type::Schema, &schema_type, &expression.span)?;
    let schema_binding = expression_binding(schema, environment)
        .filter(|binding| binding.value_type == Type::Schema);
    let mut provided = crate::fxhash::HashSet::default();
    // A generic schema's type arguments are inferred from the
    // fields given.
    let generic = schema_binding
        .as_ref()
        .is_some_and(|schema| schema.schema_arity > 0);
    let mut substitutions = HashMap::default();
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
                &crate::source::semantic::substitute(&expected.value_type, &substitutions),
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

/// A struct copy with replaced fields.
pub(super) fn check_struct_copy(
    expression: &Expr,
    value: &Expr,
    fields: &[(String, Expr)],
    environment: &mut Environment,
    type_parameters: &[String],
) -> Result<Type, SourceError> {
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
