//! The validation pass: rules checked over the syntax that do not need
//! types, as where tags, sendable values, and runtime constraints may appear.

use slug_vm::SourceSpan;

use super::patterns::kind_test;
use crate::source::{
    SourceError, SourceErrorCode,
    ast::{CasePattern, Expr, ExprKind, MapPatternKey, Parameter, Pattern, Tag},
    semantic::{Type, resolve_annotation},
};

pub(super) fn validate_expression(
    expression: &Expr,
    type_parameters: &[String],
) -> Result<(), SourceError> {
    crate::source::stack::grow(|| {
        validate_expression_inner(expression, type_parameters)
            .map_err(|error| error.claimed_by(expression))
    })
}

#[allow(clippy::too_many_lines)]
pub(super) fn validate_expression_inner(
    expression: &Expr,
    type_parameters: &[String],
) -> Result<(), SourceError> {
    crate::source::stack::grow(|| match &expression.kind {
        ExprKind::Declare {
            annotation,
            value,
            tags,
            ..
        } => {
            if let Some(annotation) = annotation {
                resolve_annotation(annotation, type_parameters, &expression.span)?;
            }
            validate_tags(tags, type_parameters)?;
            validate_expression(value, type_parameters)
        }
        ExprKind::Foreign {
            signature, tags, ..
        } => {
            validate_tags(tags, type_parameters)?;
            for parameter in &signature.parameters {
                validate_parameter(parameter, &signature.type_parameters, &expression.span)?;
            }
            if let Some(result) = &signature.return_annotation {
                resolve_annotation(result, &signature.type_parameters, &expression.span)?;
            }
            Ok(())
        }
        ExprKind::Function {
            type_parameters: function_type_parameters,
            type_bounds: function_type_bounds,
            parameters,
            return_annotation,
            body,
        } => {
            // A bound may not mention the function's type parameters.
            for bound in function_type_bounds.iter().flatten() {
                resolve_annotation(bound, &[], &expression.span)?;
            }
            for parameter in parameters {
                validate_parameter(parameter, function_type_parameters, &expression.span)?;
            }
            if let Some(result) = return_annotation {
                resolve_annotation(result, function_type_parameters, &expression.span)?;
            }
            validate_expression(body, function_type_parameters)
        }
        ExprKind::TypeApply { callee, arguments } => {
            validate_expression(callee, type_parameters)?;
            for argument in arguments {
                resolve_annotation(argument, type_parameters, &expression.span)?;
            }
            Ok(())
        }
        ExprKind::Match { subject, cases } => {
            if let Some(subject) = subject {
                validate_expression(subject, type_parameters)?;
            }
            for case in cases {
                for pattern in &case.patterns {
                    validate_case_pattern(pattern, type_parameters, &case.span)?;
                }
                if let Some(guard) = &case.guard {
                    validate_expression(guard, type_parameters)?;
                }
                validate_expression(&case.value, type_parameters)?;
            }
            Ok(())
        }
        // Their defaults are not walked.
        ExprKind::Enum { .. } => Ok(()),
        _ => expression.try_for_each_child(|child| validate_expression(child, type_parameters)),
    })
}

pub(super) fn validate_parameter(
    parameter: &Parameter,
    type_parameters: &[String],
    span: &SourceSpan,
) -> Result<(), SourceError> {
    crate::source::stack::grow(|| {
        if let Some(annotation) = &parameter.annotation {
            resolve_annotation(annotation, type_parameters, span)?;
        }
        validate_tags(&parameter.tags, type_parameters)?;
        if let Some(default) = &parameter.default {
            validate_expression(default, type_parameters)?;
        }
        Ok(())
    })
}

pub(super) fn validate_tags(tags: &[Tag], type_parameters: &[String]) -> Result<(), SourceError> {
    crate::source::stack::grow(|| {
        for tag in tags {
            for argument in &tag.arguments {
                validate_expression(argument, type_parameters)?;
            }
        }
        Ok(())
    })
}

/// The error for a match type constraint the runtime cannot check, saying
/// so when it is a generic struct's type arguments, which are erased.
pub(super) fn unreifiable_constraint(constraint: &Type, span: &SourceSpan) -> SourceError {
    pub(super) fn struct_with_arguments(value_type: &Type) -> Option<String> {
        match value_type {
            Type::Struct(Some(identity), arguments)
                if arguments.iter().any(|argument| *argument != Type::Unknown) =>
            {
                Some(identity.name.clone())
            }
            Type::Enum(identity, arguments)
                if arguments.iter().any(|argument| *argument != Type::Unknown) =>
            {
                Some(identity.name.clone())
            }
            Type::List(Some(value)) => struct_with_arguments(value),
            Type::Map(Some((key, value))) => {
                struct_with_arguments(key).or_else(|| struct_with_arguments(value))
            }
            Type::Union(members) => members.iter().find_map(struct_with_arguments),
            Type::Record { fields, .. } => fields
                .iter()
                .find_map(|(_, value)| struct_with_arguments(value)),
            _ => None,
        }
    }
    let message = struct_with_arguments(constraint).map_or_else(
        || "match type constraint is not runtime-checkable".to_owned(),
        |schema| {
            let bare = if constraint_names_enum(constraint) {
                schema.clone()
            } else {
                format!("struct<{schema}>")
            };
            format!(
                "match type constraint is not runtime-checkable: type arguments are not checked at run time, so match `{bare}`"
            )
        },
    );
    SourceError::semantic(SourceErrorCode::InvalidMatch, message, span.clone())
}

pub(super) fn constraint_names_enum(constraint: &Type) -> bool {
    match constraint {
        Type::Enum(..) => true,
        Type::Union(members) => members.iter().any(constraint_names_enum),
        _ => false,
    }
}

pub(super) fn validate_case_pattern(
    pattern: &CasePattern,
    type_parameters: &[String],
    span: &SourceSpan,
) -> Result<(), SourceError> {
    crate::source::stack::grow(|| {
        if let Some(constraint) = &pattern.constraint {
            let constraint = kind_test(resolve_annotation(constraint, type_parameters, span)?);
            if !constraint.is_reifiable_match_constraint() {
                return Err(unreifiable_constraint(&constraint, span));
            }
        }
        validate_pattern(&pattern.pattern, type_parameters)
    })
}

pub(super) fn validate_pattern(
    pattern: &Pattern,
    type_parameters: &[String],
) -> Result<(), SourceError> {
    crate::source::stack::grow(|| match pattern {
        Pattern::At { pattern, .. } | Pattern::Typed { pattern, .. } => {
            validate_pattern(pattern, type_parameters)
        }
        Pattern::List { items, .. } | Pattern::Bytes { fields: items, .. } => {
            for item in items {
                validate_pattern(item, type_parameters)?;
            }
            Ok(())
        }
        Pattern::Map { entries, .. } => {
            for (key, value) in entries {
                if let MapPatternKey::Computed(key) = key {
                    validate_expression(key, type_parameters)?;
                }
                validate_pattern(value, type_parameters)?;
            }
            Ok(())
        }
        Pattern::Literal(_)
        | Pattern::Wildcard
        | Pattern::Binding(_)
        | Pattern::Pinned(_)
        | Pattern::MapAll
        | Pattern::EnumCase { .. } => Ok(()),
    })
}

/// Whether every value of `value_type` is a task handle or a native resource,
/// which a fork cannot return. Collections are not checked: a `list<task>`
/// may be empty, and the runtime checks what a fork returns.
pub(super) fn certainly_unsendable(value_type: &Type) -> bool {
    match value_type {
        Type::Task(_) | Type::Resource(_) => true,
        Type::Union(members) => !members.is_empty() && members.iter().all(certainly_unsendable),
        _ => false,
    }
}
