//! The validation pass: rules checked over the syntax that do not need
//! types, as where tags, sendable values, and runtime constraints may appear.

use slug_vm::SourceSpan;

use super::declarations::schema_type_parameters;
use super::patterns::kind_test;
use crate::source::{
    SourceError, SourceErrorCode,
    ast::{
        CallArgument, CasePattern, Expr, ExprKind, ListElement, MapPatternKey, Parameter, Pattern,
        SelectCaseKind, Tag,
    },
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
        ExprKind::Assign { value, .. }
        | ExprKind::Return { value }
        | ExprKind::Throw { value }
        | ExprKind::Defer { value, .. }
        | ExprKind::Spawn { body: value, .. }
        | ExprKind::Prefix { value, .. } => validate_expression(value, type_parameters),
        ExprKind::Recur(arguments) => validate_arguments(arguments, type_parameters),
        ExprKind::Nursery { limit, body } => {
            if let Some(limit) = limit {
                validate_expression(limit, type_parameters)?;
            }
            validate_expression(body, type_parameters)
        }
        ExprKind::Select(cases) => {
            for case in cases {
                match &case.kind {
                    SelectCaseKind::Receive(value)
                    | SelectCaseKind::After(value)
                    | SelectCaseKind::Await(value) => {
                        validate_expression(value, type_parameters)?;
                    }
                    SelectCaseKind::Send { channel, value } => {
                        validate_expression(channel, type_parameters)?;
                        validate_expression(value, type_parameters)?;
                    }
                    SelectCaseKind::Default => {}
                }
                if let Some(handler) = &case.handler {
                    validate_expression(handler, type_parameters)?;
                }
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
        ExprKind::Binary { left, right, .. } => {
            validate_expression(left, type_parameters)?;
            validate_expression(right, type_parameters)
        }
        ExprKind::Call { callee, arguments } => {
            validate_expression(callee, type_parameters)?;
            validate_arguments(arguments, type_parameters)
        }
        ExprKind::Block(values) => {
            for value in values {
                validate_expression(value, type_parameters)?;
            }
            Ok(())
        }
        ExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            validate_expression(condition, type_parameters)?;
            validate_expression(then_branch, type_parameters)?;
            if let Some(else_branch) = else_branch {
                validate_expression(else_branch, type_parameters)?;
            }
            Ok(())
        }
        ExprKind::List(values) => {
            for value in values {
                let value = match value {
                    ListElement::Value(value) | ListElement::Spread(value) => value,
                };
                validate_expression(value, type_parameters)?;
            }
            Ok(())
        }
        ExprKind::Map(entries) => {
            for (key, value) in entries {
                validate_expression(key, type_parameters)?;
                validate_expression(value, type_parameters)?;
            }
            Ok(())
        }
        ExprKind::StructSchema(fields, own) => {
            for field in fields {
                if let Some(annotation) = &field.annotation {
                    resolve_annotation(
                        annotation,
                        schema_type_parameters(own, type_parameters),
                        &expression.span,
                    )?;
                }
                if let Some(default) = &field.default {
                    validate_expression(default, type_parameters)?;
                }
            }
            Ok(())
        }
        ExprKind::StructInit { schema, fields } => {
            validate_expression(schema, type_parameters)?;
            for (_, value) in fields {
                validate_expression(value, type_parameters)?;
            }
            Ok(())
        }
        ExprKind::StructCopy { value, fields } => {
            validate_expression(value, type_parameters)?;
            for (_, replacement) in fields {
                validate_expression(replacement, type_parameters)?;
            }
            Ok(())
        }
        ExprKind::Index { collection, index } => {
            validate_expression(collection, type_parameters)?;
            validate_expression(index, type_parameters)
        }
        ExprKind::Slice {
            collection,
            start,
            end,
            step,
        } => {
            validate_expression(collection, type_parameters)?;
            for bound in [start, end, step].into_iter().flatten() {
                validate_expression(bound, type_parameters)?;
            }
            Ok(())
        }
        ExprKind::Resource { .. }
        | ExprKind::Enum { .. }
        | ExprKind::TypeAlias { .. }
        | ExprKind::Value(_)
        | ExprKind::Interpolate(_)
        | ExprKind::Documentation(_)
        | ExprKind::NotImplemented
        | ExprKind::Name(_) => Ok(()),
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

pub(super) fn validate_arguments(
    arguments: &[CallArgument],
    type_parameters: &[String],
) -> Result<(), SourceError> {
    crate::source::stack::grow(|| {
        for argument in arguments {
            let value = match argument {
                CallArgument::Positional(value)
                | CallArgument::Named { value, .. }
                | CallArgument::Spread(value) => value,
            };
            validate_expression(value, type_parameters)?;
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
        Pattern::List { items, .. } => {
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
