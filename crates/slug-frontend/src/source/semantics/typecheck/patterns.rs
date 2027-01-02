//! Patterns: binding what a pattern names, checking a pattern against its
//! subject, and the cases of enums and tagged unions a match may cover.

use slug_vm::{PackLayout, SourceSpan, Value};

use super::check_expression;
use super::declarations::known_struct_schema;
use super::expectation::literal_type;
use super::type_relations::type_intersection;
use super::validate::unreifiable_constraint;
use crate::source::{
    SourceEdit, SourceError, SourceErrorCode, SourceRange,
    ast::{CasePattern, Expr, ExprKind, ListElement, MapPatternKey, MatchCase, Pattern},
    environment::{Environment, SemanticBinding},
    semantic::{Type, resolve_static_annotation},
};

pub(super) fn pattern_binding_names<'a>(pattern: &'a Pattern, names: &mut Vec<&'a String>) {
    crate::source::stack::grow(|| match pattern {
        Pattern::Binding(name) | Pattern::At { name, .. } => names.push(name),
        Pattern::Typed { pattern, .. } => pattern_binding_names(pattern, names),
        Pattern::List { items, .. } | Pattern::Bytes { fields: items, .. } => {
            for item in items {
                pattern_binding_names(item, names);
            }
        }
        Pattern::Map { entries, .. } => {
            for (_, value) in entries {
                pattern_binding_names(value, names);
            }
        }
        Pattern::Literal(_)
        | Pattern::Wildcard
        | Pattern::Pinned(_)
        | Pattern::MapAll
        | Pattern::EnumCase { .. } => {}
    });
}

pub(super) fn is_closed_coverage_type(value_type: &Type) -> bool {
    match value_type {
        Type::Nil
        | Type::Bool
        | Type::Num
        | Type::Str
        | Type::Text(_)
        | Type::Number(_)
        | Type::Bytes
        | Type::Resource(_)
        | Type::Enum(..)
        | Type::Schema
        | Type::Struct(Some(_), _)
        | Type::Function(None)
        | Type::Task(None)
        | Type::Sink(None)
        | Type::Source(None) => true,
        // A union of records or tuples tagged by literals, as an item's
        // kinds, is closed: its members are what a match covers.
        Type::Union(members) => members
            .iter()
            .all(|member| is_closed_coverage_type(member) || is_tagged(member)),
        Type::Never
        | Type::Unknown
        | Type::Any
        | Type::List(_)
        | Type::Map(_)
        | Type::Function(Some(_))
        | Type::Poly { .. }
        | Type::Task(Some(_))
        | Type::Sink(Some(_))
        | Type::Source(Some(_))
        | Type::Struct(None, _)
        | Type::Tuple(_)
        | Type::Generic(_)
        | Type::AliasApplication(..)
        | Type::Record { .. }
        | Type::Recursive { .. }
        | Type::RecursionVar(_) => false,
    }
}

pub(super) type EnumCase = (crate::source::semantic::EnumIdentity, String);

pub(super) fn enum_cases(value_type: &Type, environment: &Environment) -> Option<Vec<EnumCase>> {
    match value_type {
        Type::Enum(identity, _) => environment.enum_cases(identity).map(|cases| {
            cases
                .into_iter()
                .map(|case| (identity.clone(), case))
                .collect()
        }),
        Type::Union(members) => members
            .iter()
            .map(|member| enum_cases(member, environment))
            .collect::<Option<Vec<_>>>()
            .map(|groups| groups.into_iter().flatten().collect()),
        _ => None,
    }
}

pub(super) fn enum_case(
    path: &str,
    case: &str,
    environment: &Environment,
    span: &SourceSpan,
) -> Result<EnumCase, SourceError> {
    let Some(crate::source::environment::TypeMember::Enum {
        identity, cases, ..
    }) = environment.type_member(path)
    else {
        return Err(SourceError::semantic(
            SourceErrorCode::UnknownType,
            format!("unknown enum `{path}`"),
            span.clone(),
        ));
    };
    if !cases.iter().any(|candidate| candidate == case) {
        return Err(SourceError::semantic(
            SourceErrorCode::UnknownMember,
            format!("enum `{path}` has no case `{case}`"),
            span.clone(),
        ));
    }
    Ok((identity.clone(), case.into()))
}

pub(super) fn enum_cases_for_constraint(
    constraint: Option<&Type>,
    subject: &Type,
    environment: &Environment,
) -> Vec<EnumCase> {
    match constraint {
        None => enum_cases(subject, environment).unwrap_or_default(),
        Some(Type::Enum(identity, _)) => environment
            .enum_cases(identity)
            .unwrap_or_default()
            .into_iter()
            .map(|case| (identity.clone(), case))
            .collect(),
        // A payload case's constraint, as `{value}: Result.Ok`, is that case.
        Some(Type::Struct(Some(schema), _)) => schema
            .case_enum()
            .and_then(|identity| {
                let (_, case) = schema.name.rsplit_once('.')?;
                Some(vec![(identity, case.to_owned())])
            })
            .unwrap_or_default(),
        Some(Type::Union(members)) => members
            .iter()
            .flat_map(|member| enum_cases_for_constraint(Some(member), subject, environment))
            .collect(),
        Some(_) => Vec::new(),
    }
}

/// `constraint` as the runtime checks it: an enum with payload cases is its
/// fieldless values or a struct of one of its cases' schemas. The union is
/// built as is, since normalizing it would fold the cases back into the enum.
pub(super) fn runtime_constraint(constraint: &Type, environment: &Environment) -> Type {
    match constraint {
        Type::Enum(identity, _) => {
            let payloads = environment.enum_payloads(identity);
            if payloads.is_empty() {
                return constraint.clone();
            }
            Type::Union(
                std::iter::once(Type::Enum(identity.clone(), Vec::new()))
                    .chain(
                        payloads
                            .iter()
                            .map(|case| Type::Struct(Some(identity.enum_case(case)), Vec::new())),
                    )
                    .collect(),
            )
        }
        Type::Union(members) => Type::Union(
            members
                .iter()
                .map(|member| runtime_constraint(member, environment))
                .collect(),
        ),
        Type::List(Some(element)) => {
            Type::List(Some(Box::new(runtime_constraint(element, environment))))
        }
        Type::Map(Some((key, value))) => Type::Map(Some((
            Box::new(runtime_constraint(key, environment)),
            Box::new(runtime_constraint(value, environment)),
        ))),
        Type::Record {
            fields,
            map,
            closed,
        } => Type::Record {
            fields: fields
                .iter()
                .map(|(name, field)| (name.clone(), runtime_constraint(field, environment)))
                .collect::<Vec<_>>()
                .into(),
            map: *map,
            closed: *closed,
        },
        other => other.clone(),
    }
}

/// `constraint` with the type arguments the subject gives an enum payload
/// case it names, which a constraint cannot write: `{value}: Result.Ok` on a
/// `Result<num, str>` binds `value` as a `num`.
pub(super) fn with_subject_arguments(constraint: &Type, subject: &Type) -> Type {
    pub(super) fn arguments_for(
        parent: &crate::source::semantic::EnumIdentity,
        subject: &Type,
    ) -> Option<Vec<Type>> {
        match subject {
            Type::Enum(identity, arguments) if identity == parent && !arguments.is_empty() => {
                Some(arguments.clone())
            }
            Type::Struct(Some(schema), arguments)
                if schema.case_enum().as_ref() == Some(parent) && !arguments.is_empty() =>
            {
                Some(arguments.clone())
            }
            Type::Union(members) => members
                .iter()
                .find_map(|member| arguments_for(parent, member)),
            _ => None,
        }
    }
    match constraint {
        Type::Struct(Some(schema), arguments) if arguments.is_empty() => schema
            .case_enum()
            .and_then(|parent| arguments_for(&parent, subject))
            .map_or_else(
                || constraint.clone(),
                |arguments| Type::Struct(Some(schema.clone()), arguments),
            ),
        Type::Union(members) => Type::union(
            members
                .iter()
                .map(|member| with_subject_arguments(member, subject)),
        ),
        other => other.clone(),
    }
}

/// Whether `value_type` is a union of more than one kind of non-nil value,
/// as `str|list`: `str|nil` and `list<num>|list<str>` are not.
pub(super) fn spans_families(value_type: &Type) -> bool {
    let Type::Union(members) = value_type else {
        return false;
    };
    let mut families = members
        .iter()
        .filter(|member| **member != Type::Nil)
        .map(std::mem::discriminant)
        .collect::<Vec<_>>();
    families.dedup();
    families.len() > 1
}

/// Whether `pattern` matches every struct of `schema`: a struct has each of
/// its schema's fields, so a map pattern of them, each irrefutable, does.
pub(super) fn covers_struct(pattern: &Pattern, schema: &SemanticBinding) -> bool {
    match pattern {
        Pattern::At { pattern, .. } => covers_struct(pattern, schema),
        Pattern::Map {
            entries,
            rest,
            exact,
        } => {
            entries.iter().all(|(key, pattern)| {
                matches!(key, MapPatternKey::String(name) if schema.members.contains_key(name))
                    && is_irrefutable_pattern(pattern)
            }) && (!*exact || rest.is_some() || entries.len() == schema.members.len())
        }
        pattern => is_irrefutable_pattern(pattern),
    }
}

/// Whether `value_type` is a record or tuple with a field or element of a
/// string literal type, a tag.
pub(super) fn is_tagged(value_type: &Type) -> bool {
    match value_type.unfolded() {
        Type::Record { fields, .. } => fields
            .iter()
            .any(|(_, field)| matches!(field, Type::Text(_) | Type::Number(_))),
        Type::Tuple(elements) => elements
            .iter()
            .any(|element| matches!(element, Type::Text(_) | Type::Number(_))),
        _ => false,
    }
}

/// The members of `value_type` a list or map pattern covers whole: those it
/// may match, when its parts other than string literals are bindings or
/// wildcards, which match any value.
pub(super) fn pattern_covers(pattern: &Pattern, value_type: &Type) -> Option<Type> {
    let parts_irrefutable = match pattern {
        // A rest, discarded or bound, takes whatever is left.
        Pattern::List { items, .. } => items.iter().all(|item| {
            is_irrefutable_pattern(item)
                || matches!(item, Pattern::Literal(value) if literal_type(value).is_some())
        }),
        Pattern::Map { entries, .. } => entries.iter().all(|(_, value)| {
            is_irrefutable_pattern(value)
                || matches!(value, Pattern::Literal(literal) if literal_type(literal).is_some())
        }),
        _ => false,
    };
    if !parts_irrefutable {
        return None;
    }
    let members = match value_type.unfolded() {
        Type::Union(members) => members,
        other => vec![other],
    };
    let covered = members
        .into_iter()
        .filter(|member| is_tagged(member) && pattern_may_match(pattern, member))
        .collect::<Vec<_>>();
    (!covered.is_empty()).then(|| Type::union(covered))
}

pub(super) fn is_irrefutable_pattern(pattern: &Pattern) -> bool {
    crate::source::stack::grow(|| match pattern {
        Pattern::Wildcard | Pattern::Binding(_) => true,
        Pattern::At { pattern, .. } => is_irrefutable_pattern(pattern),
        // A typed binding's type may reject a value.
        Pattern::Typed { .. }
        | Pattern::List { .. }
        | Pattern::Bytes { .. }
        | Pattern::Map { .. }
        | Pattern::Literal(_)
        | Pattern::Pinned(_)
        | Pattern::MapAll
        | Pattern::EnumCase { .. } => false,
    })
}

pub(super) fn bind_semantic_pattern(
    pattern: &Pattern,
    binding: &SemanticBinding,
    environment: &mut Environment,
) {
    crate::source::stack::grow(|| match pattern {
        Pattern::Binding(name) => environment.declare(name.clone(), held(binding.clone())),
        Pattern::At { name, pattern } => {
            environment.declare(name.clone(), held(binding.clone()));
            bind_semantic_pattern(pattern, binding, environment);
        }
        Pattern::Map { entries, rest, .. } => {
            let schema = known_struct_schema(&binding.value_type, environment);
            // What a module or an unavailable one gives is not read from
            // its value's type.
            let typed = !binding.module_binding && binding.unavailable_module.is_none();
            if let Some(crate::source::ast::RestPattern::Binding(name)) = rest
                && typed
            {
                let rest_type = map_pattern_rest(&binding.value_type);
                environment.declare(name.clone(), SemanticBinding::value(rest_type));
            }
            for (map_key, pattern) in entries {
                let MapPatternKey::String(key) = map_key else {
                    if typed {
                        bind_computed_entry(map_key, pattern, &binding.value_type, environment);
                    }
                    continue;
                };
                // Naming a module's type, as `val {Result} = import(...)`,
                // brings the type as well as its value.
                if let (Some(member), Pattern::Binding(name)) =
                    (binding.type_members.get(key), pattern)
                {
                    environment.declare_type(name.clone(), member.clone());
                }
                if let Some(member) = binding
                    .members
                    .get(key)
                    .cloned()
                    .or_else(|| {
                        schema
                            .as_ref()
                            .and_then(|schema| schema.members.get(key))
                            .cloned()
                    })
                    .or_else(|| {
                        binding.unavailable_module.as_ref().map(|module| {
                            let mut member = SemanticBinding::value(Type::Unknown);
                            member.unavailable_module = Some(module.clone());
                            member
                        })
                    })
                    .or_else(|| {
                        typed.then(|| {
                            SemanticBinding::value(map_pattern_field(
                                &binding.value_type,
                                map_key,
                                environment,
                            ))
                        })
                    })
                {
                    bind_semantic_pattern(pattern, &member, environment);
                }
            }
        }
        Pattern::MapAll => {
            let members = if binding.members.is_empty() {
                known_struct_schema(&binding.value_type, environment)
                    .map(|schema| schema.members)
                    .unwrap_or_default()
            } else {
                binding.members.clone()
            };
            environment.record_selection((!members.is_empty()).then(|| members.keys()));
            if let Some(module) = &binding.unavailable_module {
                environment.deferred_glob = Some(module.clone());
            }
            for (name, member) in members {
                environment.globbed.push(name.clone());
                // The module's own declaration, and whatever bound the name
                // first, keeps it, as when it runs.
                if environment.module_names.contains(&name)
                    || environment
                        .lookup_in_scope(&name)
                        .is_some_and(|binding| !binding.implicit)
                {
                    continue;
                }
                environment.declare(name, held(member));
            }
            for (name, member) in &binding.type_members {
                environment.declare_type(name.clone(), member.clone());
            }
        }
        // A destructured list binds its items as a match case does: a
        // tuple's in order, a list's by its element type.
        Pattern::List { .. } | Pattern::Bytes { .. } | Pattern::Typed { .. } => {
            bind_case_pattern(pattern, &binding.value_type, environment);
        }
        Pattern::Literal(_) | Pattern::Wildcard | Pattern::Pinned(_) | Pattern::EnumCase { .. } => {
        }
    });
}

/// `binding`, as a pattern binds it to a name.
fn held(mut binding: SemanticBinding) -> SemanticBinding {
    binding.held = true;
    binding
}

/// Binds what a declaration's entry with a computed key names.
#[inline(never)]
fn bind_computed_entry(
    key: &MapPatternKey,
    pattern: &Pattern,
    value_type: &Type,
    environment: &mut Environment,
) {
    let value = map_pattern_field(value_type, key, environment);
    bind_semantic_pattern(pattern, &SemanticBinding::value(value), environment);
}

pub(super) fn check_pattern(
    pattern: &Pattern,
    environment: &mut Environment,
    type_parameters: &[String],
) -> Result<(), SourceError> {
    crate::source::stack::grow(|| match pattern {
        Pattern::At { pattern, .. } => check_pattern(pattern, environment, type_parameters),
        Pattern::Typed {
            pattern,
            annotation,
            span,
        } => {
            let constraint = kind_test(resolve_static_annotation(
                annotation,
                type_parameters,
                span,
                environment,
            )?);
            if !constraint.is_reifiable_match_constraint() {
                return Err(unreifiable_constraint(&constraint, span));
            }
            environment.record_pattern_constraint(span.as_ref().clone(), constraint);
            check_pattern(pattern, environment, type_parameters)
        }
        Pattern::List { items, .. } | Pattern::Bytes { fields: items, .. } => {
            for item in items {
                check_pattern(item, environment, type_parameters)?;
            }
            Ok(())
        }
        Pattern::Map { entries, .. } => {
            for (key, value) in entries {
                if let MapPatternKey::Computed(key) = key {
                    check_expression(key, environment, type_parameters)?;
                }
                check_pattern(value, environment, type_parameters)?;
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

pub(super) fn check_case_pattern(
    pattern: &CasePattern,
    environment: &mut Environment,
    type_parameters: &[String],
    span: &SourceSpan,
) -> Result<Option<Type>, SourceError> {
    crate::source::stack::grow(|| {
        let constraint = if let Some(constraint) = &pattern.constraint {
            let constraint = kind_test(resolve_static_annotation(
                constraint,
                type_parameters,
                span,
                environment,
            )?);
            if !constraint.is_reifiable_match_constraint() {
                return Err(unreifiable_constraint(&constraint, span));
            }
            Some(constraint)
        } else {
            None
        };
        check_pattern(&pattern.pattern, environment, type_parameters)?;
        Ok(constraint)
    })
}

/// What branches of these types give together. Under strict typing a bare
/// kind beside the same kind of known contents, as an empty literal's `list`
/// beside a `list<str>`, is of the other's type, which an empty one is too:
/// a union keeps whichever sorts first, and that may be the bare kind.
pub(super) fn join_branches(mut results: Vec<Type>) -> Type {
    let typed = |bare: &Type| {
        results.iter().any(|other| {
            matches!(
                (bare, other),
                (Type::List(None), Type::List(Some(_))) | (Type::Map(None), Type::Map(Some(_)))
            )
        })
    };
    let bare = results.iter().map(typed).collect::<Vec<_>>();
    let mut flags = bare.into_iter();
    results.retain(|_| !flags.next().unwrap_or(false));
    Type::union(results)
}

/// A list literal subject's type as the tuple it is, of its items' types, as
/// for a function's `match` body, which matches the list of its arguments:
/// its length is known, though a list literal's type does not say so.
pub(super) fn literal_subject(subject: Option<&Expr>, environment: &Environment) -> Option<Type> {
    let ExprKind::List(elements) = &subject?.kind else {
        return None;
    };
    elements
        .iter()
        .map(|element| match element {
            ListElement::Value(Expr {
                kind: ExprKind::Name(name),
                ..
            }) => environment
                .lookup(name)
                .map(|binding| binding.value_type.clone()),
            ListElement::Value(item) => environment.recorded_expression_type(&item.span),
            ListElement::Spread(_) => None,
        })
        .collect::<Option<Vec<_>>>()
        .map(Type::Tuple)
}

/// A non-exhaustive match's error, suggesting a last case for the rest: in
/// an `onerror` handler matching what it caught, `rethrown`, one that
/// rethrows it, and elsewhere one that gives `nil`, what the match gave
/// before every match had to be exhaustive. It is a suggestion, not a fix,
/// as the rest may want a case of its own.
pub(super) fn non_exhaustive(
    message: String,
    expression: &Expr,
    cases: &[MatchCase],
    rethrown: Option<&str>,
) -> SourceError {
    let error = SourceError::semantic(
        SourceErrorCode::NonExhaustiveMatch,
        message,
        expression.span.clone(),
    )
    .with_extent(expression);
    let Some(last) = cases.last() else {
        return error;
    };
    let (advice, text) = match rethrown {
        Some(caught) => (
            format!(
                "add `_ => throw {caught}` as the last case to rethrow the errors this handler \
                 does not handle"
            ),
            format!("; _ => throw {caught}"),
        ),
        None => (
            "add `_ => nil` as the last case to give `nil` for the rest".into(),
            "; _ => nil".into(),
        ),
    };
    error.with_suggestion(
        advice,
        SourceEdit {
            range: SourceRange {
                start: last.end,
                end: last.end,
            },
            text,
        },
    )
}

/// The name a match subject reads from: `err` for `err`, `err.type`, or
/// `err[0]`.
pub(super) fn subject_root(subject: Option<&Expr>) -> Option<&str> {
    match &subject?.kind {
        ExprKind::Name(name) => Some(name),
        ExprKind::Index { collection, .. } => subject_root(Some(collection)),
        _ => None,
    }
}

/// A kind with nothing said of its contents, as a bare `list` a case binds,
/// holds values of any type, as the annotation `list` does.
pub(super) fn strict_kind(kind: Type) -> Type {
    let universal = || Box::new(Type::universal());
    match kind {
        Type::List(None) => Type::List(Some(universal())),
        Type::Map(None) => Type::Map(Some((Box::new(Type::Any), universal()))),
        Type::Task(None) => Type::Task(Some(universal())),
        Type::Source(None) => Type::Source(Some(universal())),
        other => other,
    }
}

/// A match constraint as a test of its value's kind where it names a bare
/// collection: under strict typing `list` resolves to `list<any|nil>` as an
/// annotation, but as a constraint it tests that the value is a list, and
/// the case binds what of the subject is one.
pub(super) fn kind_test(constraint: Type) -> Type {
    let universal = Type::universal();
    match constraint {
        Type::List(Some(element)) if *element == universal => Type::List(None),
        Type::Map(Some((key, value))) if *key == Type::Any && *value == universal => {
            Type::Map(None)
        }
        Type::Task(Some(result)) if *result == universal => Type::Task(None),
        Type::Source(Some(value)) if *value == universal => Type::Source(None),
        other => other,
    }
}

/// The members of `value_type`, a union of tuple or record types, that
/// `pattern`, a list or map pattern with string literals among its items or
/// values, may match, when that is fewer than all.
pub(super) fn pattern_members(pattern: &Pattern, value_type: &Type) -> Option<Type> {
    let members = alternatives(value_type);
    if members.len() < 2 {
        return None;
    }
    let matching = members
        .iter()
        .filter(|member| pattern_may_match(pattern, member))
        .cloned()
        .collect::<Vec<_>>();
    (!matching.is_empty() && matching.len() < members.len()).then(|| Type::union(matching))
}

/// Whether a list or map pattern may match a value of `member`, a tuple or
/// record type, by the string literals among its items or values: each one
/// is of a type the member has there.
pub(super) fn pattern_may_match(pattern: &Pattern, member: &Type) -> bool {
    let accepts = |tag: Option<&Type>, value: &Value| {
        tag.is_none_or(|tag| {
            literal_type(value).is_none_or(|literal| literal.is_assignable_to(tag))
        })
    };
    match (pattern, member.unfolded()) {
        (Pattern::List { items, rest }, Type::Tuple(elements)) => {
            (if rest.is_none() {
                elements.len() == items.len()
            } else {
                elements.len() >= items.len()
            }) && items
                .iter()
                .zip(&elements)
                .all(|(item, element)| match item {
                    Pattern::Literal(value) => accepts(Some(element), value),
                    _ => true,
                })
        }
        (Pattern::Map { entries, .. }, record @ Type::Record { .. }) => {
            entries.iter().all(|(key, value)| match (key, value) {
                (MapPatternKey::String(name), Pattern::Literal(value)) => {
                    accepts(record.record_field(name), value)
                }
                _ => true,
            })
        }
        // A map pattern matches only a map, record, or struct, and a list
        // pattern only a list, tuple, or bytes.
        (Pattern::Map { .. }, other) => !matches!(
            other,
            Type::Nil
                | Type::Bool
                | Type::Num
                | Type::Number(_)
                | Type::Str
                | Type::Text(_)
                | Type::Bytes
                | Type::List(_)
                | Type::Tuple(_)
                | Type::Function(_)
                | Type::Poly { .. }
                | Type::Task(_)
                | Type::Sink(_)
                | Type::Source(_)
        ),
        (Pattern::List { .. }, other) => !matches!(
            other,
            Type::Nil
                | Type::Bool
                | Type::Num
                | Type::Number(_)
                | Type::Str
                | Type::Text(_)
                | Type::Map(_)
                | Type::Record { .. }
                | Type::Struct(..)
                | Type::Function(_)
                | Type::Poly { .. }
                | Type::Task(_)
                | Type::Sink(_)
                | Type::Source(_)
        ),
        // Any other member, or pattern, may match.
        _ => true,
    }
}

/// The members of `value_type`: of a union, each of them, and otherwise
/// itself. A recursive type, alone or as a member, is unfolded.
fn alternatives(value_type: &Type) -> Vec<Type> {
    match value_type.unfolded() {
        Type::Union(members) => members
            .iter()
            .flat_map(|member| match member.unfolded() {
                Type::Union(inner) => inner.clone(),
                member => vec![member],
            })
            .collect(),
        other => vec![other],
    }
}

/// What the members a pattern may match give one name: what any of them
/// gives it. Where none says, it is unknown if the value's type is, and
/// otherwise a value of any type, which has to be narrowed to be used.
#[derive(Default)]
struct Part {
    types: Vec<Type>,
    unknown: bool,
}

impl Part {
    fn add(&mut self, value_type: Option<Type>) {
        match value_type {
            Some(Type::Unknown) | None => self.unknown = true,
            Some(value_type) => self.types.push(value_type),
        }
    }

    fn finish(self) -> Type {
        match (self.types.is_empty(), self.unknown) {
            (true, true) => Type::Unknown,
            (true, false) => Type::universal(),
            (false, _) => Type::union(self.types),
        }
    }
}

/// Whether a value of `member` is never a list or bytes.
fn is_no_list(member: &Type) -> bool {
    matches!(
        member,
        Type::Never
            | Type::Nil
            | Type::Bool
            | Type::Num
            | Type::Number(_)
            | Type::Str
            | Type::Text(_)
            | Type::Map(_)
            | Type::Record { .. }
            | Type::Struct(..)
            | Type::Function(_)
            | Type::Poly { .. }
            | Type::Task(_)
            | Type::Sink(_)
            | Type::Source(_)
    )
}

/// The types a list pattern of `count` items, and a rest after them if
/// `has_rest`, binds of a `value_type`: each item's, and the rest's.
#[inline(never)]
fn list_pattern_types(value_type: &Type, count: usize, has_rest: bool) -> (Vec<Type>, Type) {
    let members = alternatives(value_type);
    let mut items = (0..count).map(|_| Part::default()).collect::<Vec<_>>();
    let mut rest = Part::default();
    for member in &members {
        let (element, tail) = match member {
            // A tuple's items bind its elements in order, and a rest the
            // ones after them.
            Type::Tuple(elements)
                if elements.len() == count || (has_rest && elements.len() > count) =>
            {
                for (item, element) in items.iter_mut().zip(elements.iter()) {
                    item.add(Some(element.clone()));
                }
                rest.add(Some(Type::Tuple(elements[count..].to_vec())));
                continue;
            }
            // Beside other members, a tuple of another length is not matched.
            Type::Tuple(_) if members.len() > 1 => continue,
            Type::Tuple(_) => match member.as_list() {
                Type::List(Some(element)) => (Some(*element), None),
                _ => (None, None),
            },
            Type::List(Some(element)) => (Some((**element).clone()), None),
            Type::Bytes => (Some(Type::Num), Some(Type::Bytes)),
            Type::Unknown | Type::List(None) => (None, None),
            member if is_no_list(member) => continue,
            _ => (Some(Type::universal()), None),
        };
        for item in &mut items {
            item.add(element.clone());
        }
        rest.add(Some(tail.unwrap_or_else(|| {
            Type::List(Some(Box::new(element.unwrap_or(Type::Unknown))))
        })));
    }
    (items.into_iter().map(Part::finish).collect(), rest.finish())
}

/// The type a map pattern's `key` binds of a value of `member`, which is no
/// union: `Never` if the member is not matched, and none if it says nothing.
/// `alone` says whether the value's type has no other member.
fn member_field(
    member: &Type,
    key: &MapPatternKey,
    alone: bool,
    environment: &Environment,
) -> Option<Type> {
    let name = match key {
        MapPatternKey::String(name) => Some(name.as_str()),
        MapPatternKey::Computed(_) => None,
    };
    match member {
        Type::Record { .. } => {
            if let Some(field) = name.and_then(|name| member.record_field(name)) {
                return Some(field.clone());
            }
            match member.as_map() {
                // A record with exactly its fields does not match a key it
                // lacks, where another member may.
                Type::Map(Some(_)) if name.is_some() && !alone => Some(Type::Never),
                Type::Map(Some((_, value))) => Some(*value),
                _ => Some(Type::universal()),
            }
        }
        Type::Map(Some((_, value))) => Some((**value).clone()),
        Type::Unknown | Type::Map(None) => None,
        Type::Struct(..) => Some(
            known_struct_schema(member, environment)
                .zip(name)
                .and_then(|(schema, name)| schema.members.get::<str>(name).cloned())
                .map_or_else(Type::universal, |field| field.value_type),
        ),
        // A bounded type parameter's value has the fields its bound lists.
        Type::Generic(index) => Some(
            crate::source::semantic::type_parameter_bound(*index)
                .zip(name)
                .and_then(|(bound, name)| bound.unfolded().record_field(name).cloned())
                .unwrap_or_else(Type::universal),
        ),
        Type::Never
        | Type::Nil
        | Type::Bool
        | Type::Num
        | Type::Number(_)
        | Type::Str
        | Type::Text(_)
        | Type::Bytes
        | Type::List(_)
        | Type::Tuple(_)
        | Type::Function(_)
        | Type::Poly { .. }
        | Type::Task(_)
        | Type::Sink(_)
        | Type::Source(_) => Some(Type::Never),
        _ => Some(Type::universal()),
    }
}

/// The type a map pattern's `key` binds of a `value_type`.
#[inline(never)]
fn map_pattern_field(value_type: &Type, key: &MapPatternKey, environment: &Environment) -> Type {
    let members = alternatives(value_type);
    let mut part = Part::default();
    for member in &members {
        match member_field(member, key, members.len() == 1, environment) {
            Some(Type::Never) => {}
            field => part.add(field),
        }
    }
    part.finish()
}

/// The type of the map a map pattern's rest binds of a `value_type`.
#[inline(never)]
fn map_pattern_rest(value_type: &Type) -> Type {
    let mut keys = Part::default();
    let mut values = Part::default();
    for member in alternatives(value_type) {
        let (key, value) = match member.as_map() {
            Type::Map(Some((key, value))) => (Some(*key), Some(*value)),
            Type::Unknown | Type::Map(None) => (None, None),
            Type::Record { .. } | Type::Struct(..) => (Some(Type::Str), Some(Type::universal())),
            Type::Any | Type::Generic(_) => (Some(Type::Any), Some(Type::universal())),
            _ => continue,
        };
        keys.add(key);
        values.add(value);
    }
    Type::Map(Some((Box::new(keys.finish()), Box::new(values.finish()))))
}

/// Binds what a bytes pattern's fields name: a number, or the bytes left.
#[inline(never)]
fn bind_bytes_fields(layout: &[u8], fields: &[Pattern], environment: &mut Environment) {
    for (field, bytes) in fields.iter().zip(PackLayout::bytes_fields(layout)) {
        let value_type = if bytes { Type::Bytes } else { Type::Num };
        bind_case_pattern(field, &value_type, environment);
    }
}

pub(super) fn bind_case_pattern(
    pattern: &Pattern,
    value_type: &Type,
    environment: &mut Environment,
) {
    crate::source::stack::grow(|| {
        // A list or map pattern with string literals in it narrows a union
        // of tuples or records to the members it may match, as `["buy", n]`
        // does `["buy", num]|["sell", str]` to its first.
        if let Some(narrowed) = pattern_members(pattern, value_type) {
            return bind_case_pattern(pattern, &narrowed, environment);
        }
        match pattern {
            Pattern::Binding(name) => {
                environment.declare(name.clone(), SemanticBinding::value(value_type.clone()));
            }
            Pattern::At { name, pattern } => {
                environment.declare(name.clone(), SemanticBinding::value(value_type.clone()));
                bind_case_pattern(pattern, value_type, environment);
            }
            // What matches is of the type named, and of the value's.
            Pattern::Typed { pattern, span, .. } => {
                let narrowed = match environment.pattern_constraint(span) {
                    Some(constraint) => strict_kind(
                        type_intersection(value_type, &constraint).unwrap_or(constraint),
                    ),
                    None => value_type.clone(),
                };
                bind_case_pattern(pattern, &narrowed, environment);
            }
            Pattern::List { items, rest } => {
                let (types, rest_type) =
                    list_pattern_types(value_type, items.len(), rest.is_some());
                for (item, element) in items.iter().zip(&types) {
                    bind_case_pattern(item, element, environment);
                }
                if let Some(crate::source::ast::RestPattern::Binding(name)) = rest {
                    environment.declare(name.clone(), SemanticBinding::value(rest_type));
                }
            }
            Pattern::Bytes { layout, fields } => {
                bind_bytes_fields(layout, fields, environment);
            }
            Pattern::Map { entries, rest, .. } => {
                for (map_key, pattern) in entries {
                    let value = map_pattern_field(value_type, map_key, environment);
                    bind_case_pattern(pattern, &value, environment);
                }
                if let Some(crate::source::ast::RestPattern::Binding(name)) = rest {
                    let rest_type = map_pattern_rest(value_type);
                    environment.declare(name.clone(), SemanticBinding::value(rest_type));
                }
            }
            Pattern::Literal(_)
            | Pattern::Wildcard
            | Pattern::Pinned(_)
            | Pattern::MapAll
            | Pattern::EnumCase { .. } => {}
        }
    });
}
