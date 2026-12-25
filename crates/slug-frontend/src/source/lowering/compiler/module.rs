//! The module as a whole: its entrypoint, its tags and struct schemas, and
//! the declarations it exports.

use std::collections::HashSet;

use slug_vm::{Entrypoint, EntrypointArguments, Op, SchemaField, SchemaFields, SourceSpan};

use super::super::ast::{Expr, ExprKind, Pattern, Tag, TypeAnnotation};
use super::super::state::State;
use super::super::{SourceError, SourceErrorCode};
use super::Compiler;

pub(super) fn entrypoint_candidate(
    expression: &Expr,
) -> Option<(EntrypointArguments, &SourceSpan)> {
    let ExprKind::Declare { pattern, value, .. } = &expression.kind else {
        return None;
    };
    let Pattern::Binding(name) = pattern else {
        return None;
    };
    let ExprKind::Function {
        type_parameters,
        parameters,
        ..
    } = &value.kind
    else {
        return None;
    };
    if name != "main" || !type_parameters.is_empty() {
        return None;
    }
    let arguments = match parameters.as_slice() {
        [] => EntrypointArguments::None,
        [parameter]
            if parameter.default.is_none()
                && !parameter.variadic
                && (matches!(&parameter.annotation,
                    Some(TypeAnnotation::Name(name)) if name == "list")
                    || matches!(&parameter.annotation,
                        Some(TypeAnnotation::Apply { name, arguments })
                            if name == "list" && matches!(arguments.as_slice(), [TypeAnnotation::Name(element)] if element == "str"))) =>
        {
            EntrypointArguments::List
        }
        [parameter]
            if parameter.default.is_none()
                && !parameter.variadic
                && matches!(&parameter.annotation, Some(TypeAnnotation::Name(name)) if name == "map") =>
        {
            EntrypointArguments::Map
        }
        _ => return None,
    };
    Some((arguments, &value.span))
}

impl Compiler {
    pub(super) fn entrypoint(&mut self) -> Result<Option<Entrypoint>, SourceError> {
        let candidates = self
            .expressions
            .iter()
            .filter_map(|expression| {
                entrypoint_candidate(expression).map(|(arguments, span)| (arguments, span.clone()))
            })
            .collect::<Vec<_>>();
        let mut entrypoint = None;
        for (arguments, span) in candidates {
            if entrypoint.is_some() {
                return Err(SourceError::semantic(
                    SourceErrorCode::InvalidEntrypoint,
                    "program has more than one eligible `main` entrypoint",
                    span,
                ));
            }
            let identity = self
                .function_identities
                .get(&span)
                .cloned()
                .ok_or_else(|| {
                    SourceError::semantic(
                        SourceErrorCode::InvalidEntrypoint,
                        "cannot identify program entrypoint",
                        span.clone(),
                    )
                })?;
            entrypoint = Some(Entrypoint::new(
                arguments,
                self.intern_callable_identity(identity),
            ));
        }
        Ok(entrypoint)
    }

    pub(super) fn tags(
        &mut self,
        state: &mut State,
        tags: &[Tag],
        declaration: Option<usize>,
        span: &SourceSpan,
    ) -> Result<(), SourceError> {
        super::super::stack::grow(|| {
            for (tag_index, tag) in tags.iter().enumerate() {
                debug_assert!(
                    !tag.name.is_empty(),
                    "the parser only constructs named tags"
                );
                for argument in &tag.arguments {
                    self.expression(state, argument)?;
                }
                if let Some(declaration) = declaration {
                    state.emit(
                        Op::RecordModuleTag {
                            declaration,
                            tag: tag_index,
                            arguments: tag.arguments.len(),
                        },
                        span,
                    );
                } else {
                    for argument in &tag.arguments {
                        state.emit(Op::Pop, &argument.span);
                    }
                }
            }
            Ok(())
        })
    }

    /// A schema of `fields`, with each default evaluated now.
    pub(super) fn struct_schema(
        &mut self,
        state: &mut State,
        fields: &[super::super::ast::StructSchemaField],
        expression: &Expr,
        case: Option<&str>,
    ) -> Result<(), SourceError> {
        let mut seen = HashSet::new();
        for field in fields {
            if !seen.insert(field.name.as_str()) {
                return Err(SourceError::semantic(
                    SourceErrorCode::DuplicateName,
                    format!("duplicate struct field '{}'", field.name),
                    expression.span.clone(),
                )
                .with_extent(expression));
            }
            if let Some(default) = &field.default {
                self.expression(state, default)?;
            }
        }
        let schema = self.program.push_schema_fields(SchemaFields {
            case: case.map(str::to_owned),
            fields: fields
                .iter()
                .map(|field| SchemaField {
                    name: field.name.clone(),
                    has_default: field.default.is_some(),
                    check: self.schema_field_check(&expression.span, &field.name),
                })
                .collect(),
        });
        state.emit(Op::StructSchema(schema), &expression.span);
        Ok(())
    }

    pub(super) fn module_declaration_index(&self, expression: &Expr) -> usize {
        self.expressions
            .iter()
            .filter(|candidate| {
                matches!(
                    candidate.kind,
                    ExprKind::Declare { .. }
                        | ExprKind::Foreign { .. }
                        | ExprKind::Resource { .. }
                        | ExprKind::Enum { .. }
                )
            })
            .position(|candidate| candidate.span == expression.span)
            .expect("compiled declaration was recorded")
    }
}
