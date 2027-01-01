//! Patterns: lowering `match` cases and destructuring patterns to the VM's
//! match patterns, and binding the names a pattern introduces.

use std::collections::{HashMap, HashSet};

use slug_vm::{MatchMapKey, MatchPattern, MatchRest, MatchType, Op, SourceSpan, Value};

use super::super::ast::{
    CasePattern, Expr, ExprKind, ListElement, MapPatternKey, MatchCase, Pattern, RestPattern,
};
use super::super::state::{Binding, State};
use super::super::{SourceError, SourceErrorCode, SourcePosition};
use super::Compiler;

#[derive(Clone, Debug)]
pub(super) enum PatternOperand {
    Pinned(String),
    Computed(Expr),
    StructSchema(String),
}

/// `pattern` as the VM matches it; `constraints` are the types of the typed
/// bindings inside it, by their colons' spans.
pub(super) fn lower_pattern(
    pattern: &Pattern,
    constraints: &HashMap<SourceSpan, super::super::semantic::Type>,
    operands: &mut Vec<PatternOperand>,
) -> Result<MatchPattern, SourceError> {
    super::super::stack::grow(|| {
        Ok(match pattern {
            Pattern::Literal(value) => MatchPattern::Literal(value.clone()),
            Pattern::Wildcard => MatchPattern::Wildcard,
            Pattern::Binding(_) => MatchPattern::Binding,
            Pattern::Pinned(name) => {
                let index = operands.len();
                operands.push(PatternOperand::Pinned(name.clone()));
                MatchPattern::Pinned(index)
            }
            Pattern::At { pattern, .. } => {
                MatchPattern::At(Box::new(lower_pattern(pattern, constraints, operands)?))
            }
            Pattern::Typed { pattern, span, .. } => {
                let Some(constraint) = constraints.get(span) else {
                    return Err(SourceError::semantic(
                        SourceErrorCode::Internal,
                        "missing resolved pattern type",
                        span.as_ref().clone(),
                    ));
                };
                MatchPattern::Constrained {
                    pattern: Box::new(lower_pattern(pattern, constraints, operands)?),
                    constraint: lower_match_type(constraint, operands)?,
                }
            }
            Pattern::List { items, rest } => MatchPattern::List {
                items: items
                    .iter()
                    .map(|pattern| lower_pattern(pattern, constraints, operands))
                    .collect::<Result<_, _>>()?,
                rest: lower_rest_pattern(rest.as_ref()),
            },
            Pattern::Bytes { layout, fields } => MatchPattern::Bytes {
                layout: layout.clone(),
                fields: fields
                    .iter()
                    .map(|pattern| lower_pattern(pattern, constraints, operands))
                    .collect::<Result<_, _>>()?,
            },
            Pattern::Map {
                entries,
                rest,
                exact,
            } => MatchPattern::Map {
                entries: entries
                    .iter()
                    .map(|(key, pattern)| {
                        let key = match key {
                            MapPatternKey::String(key) => MatchMapKey::String(key.as_str().into()),
                            MapPatternKey::Computed(expression) => {
                                let index = operands.len();
                                operands.push(PatternOperand::Computed(expression.clone()));
                                MatchMapKey::Operand(index)
                            }
                        };
                        Ok((key, lower_pattern(pattern, constraints, operands)?))
                    })
                    .collect::<Result<_, SourceError>>()?,
                rest: lower_rest_pattern(rest.as_ref()),
                exact: *exact,
            },
            Pattern::MapAll => unreachable!("{{*}} declarations do not lower to match bytecode"),
            Pattern::EnumCase { path, case } => {
                let mut value = Expr::new(
                    ExprKind::Name(path.split('.').next().expect("enum path has a name").into()),
                    SourceSpan::new("<internal>", 1, 1),
                    SourcePosition { line: 1, column: 1 },
                );
                for member in path
                    .split('.')
                    .skip(1)
                    .chain(std::iter::once(case.as_str()))
                {
                    value = Expr::new(
                        ExprKind::Index {
                            collection: Box::new(value),
                            index: Box::new(Expr::new(
                                ExprKind::Value(Value::string(member)),
                                SourceSpan::new("<internal>", 1, 1),
                                SourcePosition { line: 1, column: 1 },
                            )),
                        },
                        SourceSpan::new("<internal>", 1, 1),
                        SourcePosition { line: 1, column: 1 },
                    );
                }
                let index = operands.len();
                operands.push(PatternOperand::Computed(value));
                MatchPattern::Enum(index)
            }
        })
    })
}

/// The length of a list literal whose elements name locals `0, 1, ...` in
/// order, which `MatchLocals` can read in place.
pub(super) fn local_list_subject(state: &State, subject: &Expr) -> Option<usize> {
    let ExprKind::List(elements) = &subject.kind else {
        return None;
    };
    elements
        .iter()
        .enumerate()
        .all(|(index, element)| {
            matches!(
                element,
                ListElement::Value(Expr { kind: ExprKind::Name(name), .. })
                    if matches!(state.lookup_local(name), Some(slot) if slot == index)
            )
        })
        .then_some(elements.len())
}

/// The list pattern a case applies to a `count`-element local list subject,
/// when it is one `MatchLocals` can test item by item: a list pattern of a
/// length that can match, without a rest binding, and constrained at most
/// to being a list. A `count` of `usize::MAX` skips the length check.
pub(super) fn local_list_pattern(pattern: &MatchPattern, count: usize) -> Option<&MatchPattern> {
    match pattern {
        MatchPattern::Constrained {
            pattern,
            constraint,
        } if matches!(constraint, MatchType::Any | MatchType::List(None))
            || matches!(constraint, MatchType::List(Some(item)) if matches!(**item, MatchType::Any)) =>
        {
            local_list_pattern(pattern, count)
        }
        MatchPattern::List { items, rest } => match rest {
            MatchRest::None if count == usize::MAX || items.len() == count => Some(pattern),
            MatchRest::Discard if count == usize::MAX || items.len() <= count => Some(pattern),
            _ => None,
        },
        _ => None,
    }
}

pub(super) fn lower_case_patterns(
    patterns: &[CasePattern],
    constraints: &[Option<super::super::semantic::Type>],
    nested: &HashMap<SourceSpan, super::super::semantic::Type>,
    span: &SourceSpan,
) -> Result<(MatchPattern, Vec<String>, Vec<PatternOperand>), SourceError> {
    if patterns.len() != constraints.len() {
        return Err(SourceError::semantic(
            SourceErrorCode::Internal,
            "missing resolved match constraint",
            span.clone(),
        ));
    }
    if patterns
        .iter()
        .any(|pattern| matches!(pattern.pattern, Pattern::MapAll))
    {
        return Err(SourceError::semantic(
            SourceErrorCode::TopLevelOnly,
            "{*} is only valid in a top-level declaration",
            span.clone(),
        ));
    }
    let mut operands = Vec::new();
    if let [pattern] = patterns {
        return Ok((
            lower_case_pattern(pattern, constraints[0].as_ref(), nested, &mut operands)?,
            pattern_bindings(&pattern.pattern, span)?,
            operands,
        ));
    }

    for pattern in patterns {
        if !pattern_bindings(&pattern.pattern, span)?.is_empty() {
            return Err(SourceError::semantic(
                SourceErrorCode::InvalidPattern,
                "match alternatives cannot introduce bindings",
                span.clone(),
            ));
        }
    }
    Ok((
        MatchPattern::Alternatives(
            patterns
                .iter()
                .zip(constraints)
                .map(|(pattern, constraint)| {
                    lower_case_pattern(pattern, constraint.as_ref(), nested, &mut operands)
                })
                .collect::<Result<Vec<_>, _>>()?,
        ),
        Vec::new(),
        operands,
    ))
}

pub(super) fn lower_case_pattern(
    case_pattern: &CasePattern,
    constraint: Option<&super::super::semantic::Type>,
    nested: &HashMap<SourceSpan, super::super::semantic::Type>,
    operands: &mut Vec<PatternOperand>,
) -> Result<MatchPattern, SourceError> {
    let pattern = lower_pattern(&case_pattern.pattern, nested, operands)?;
    let Some(constraint) = constraint else {
        return Ok(pattern);
    };
    Ok(MatchPattern::Constrained {
        pattern: Box::new(pattern),
        constraint: lower_match_type(constraint, operands)?,
    })
}

/// The expression `a.b.c` reads, for a dotted `path`.
pub(super) fn member_path(path: &str) -> Expr {
    let span = SourceSpan::new("<internal>", 1, 1);
    let end = SourcePosition { line: 1, column: 1 };
    let mut segments = path.split('.');
    let first = segments.next().unwrap_or(path);
    segments.fold(
        Expr::new(ExprKind::Name(first.to_owned()), span.clone(), end),
        |collection, segment| {
            Expr::new(
                ExprKind::Index {
                    collection: Box::new(collection),
                    index: Box::new(Expr::new(
                        ExprKind::Value(Value::string(segment)),
                        span.clone(),
                        end,
                    )),
                },
                span.clone(),
                end,
            )
        },
    )
}

pub(super) fn lower_match_type(
    value_type: &super::super::semantic::Type,
    operands: &mut Vec<PatternOperand>,
) -> Result<MatchType, SourceError> {
    use super::super::semantic::Type;

    match value_type {
        Type::Any => Ok(MatchType::Any),
        Type::Nil => Ok(MatchType::Nil),
        Type::Bool => Ok(MatchType::Bool),
        Type::Num => Ok(MatchType::Num),
        Type::Str => Ok(MatchType::Str),
        Type::Text(text) => Ok(MatchType::Text(text.clone())),
        Type::Number(value) => Ok(MatchType::Number(*value)),
        Type::Bytes => Ok(MatchType::Bytes),
        Type::Resource(identity) => Ok(MatchType::Resource {
            module: identity.runtime_module().into(),
            name: identity.name.clone(),
        }),
        Type::Enum(identity, _) => Ok(MatchType::Enum {
            module: identity.runtime_module().into(),
            name: identity.name.clone(),
        }),
        Type::List(element) => element
            .as_deref()
            .map(|element| lower_match_type(element, operands).map(Box::new))
            .transpose()
            .map(MatchType::List),
        Type::Map(entries) => entries
            .as_ref()
            .map(|(key, value)| {
                Ok((
                    Box::new(lower_match_type(key, operands)?),
                    Box::new(lower_match_type(value, operands)?),
                ))
            })
            .transpose()
            .map(MatchType::Map),
        Type::Function(None) => Ok(MatchType::Function),
        Type::Task(None) => Ok(MatchType::Task),
        Type::Sink(None) => Ok(MatchType::Sink),
        Type::Source(None) => Ok(MatchType::Source),
        Type::Schema => Ok(MatchType::Schema),
        Type::Struct(None, _) => Ok(MatchType::Struct(None)),
        Type::Struct(Some(identity), _) => {
            let index = operands.len();
            // A payload case's schema is a member of its enum, as `Result.Ok`
            // or `shapes.Result.Ok`, read when the match runs.
            operands.push(if identity.case_enum().is_some() {
                PatternOperand::Computed(member_path(&identity.name))
            } else {
                PatternOperand::StructSchema(identity.name.clone())
            });
            Ok(MatchType::Struct(Some(index)))
        }
        Type::Union(members) => members
            .iter()
            .map(|member| lower_match_type(member, operands))
            .collect::<Result<Vec<_>, _>>()
            .map(MatchType::Union),
        Type::Record { fields, closed, .. } => fields
            .iter()
            .map(|(name, field)| Ok((name.clone(), lower_match_type(field, operands)?)))
            .collect::<Result<Vec<_>, SourceError>>()
            .map(if *closed {
                MatchType::ExactRecord
            } else {
                MatchType::Record
            }),
        Type::Never
        | Type::Unknown
        | Type::Function(Some(_))
        | Type::Poly { .. }
        | Type::Task(Some(_))
        | Type::Sink(Some(_))
        | Type::Source(Some(_))
        | Type::Tuple(_)
        | Type::Generic(_)
        | Type::AliasApplication(..)
        | Type::Recursive { .. }
        | Type::RecursionVar(_) => Err(SourceError::semantic(
            SourceErrorCode::InvalidMatch,
            "match type constraint is not runtime-checkable",
            SourceSpan::new("<internal>", 1, 1),
        )),
    }
}

pub(super) fn pattern_bindings(
    pattern: &Pattern,
    span: &SourceSpan,
) -> Result<Vec<String>, SourceError> {
    fn collect(pattern: &Pattern, names: &mut Vec<String>) {
        super::super::stack::grow(|| match pattern {
            Pattern::Binding(name) => names.push(name.clone()),
            Pattern::At { name, pattern } => {
                names.push(name.clone());
                collect(pattern, names);
            }
            Pattern::Typed { pattern, .. } => collect(pattern, names),
            Pattern::Bytes { fields, .. } => {
                for field in fields {
                    collect(field, names);
                }
            }
            Pattern::List { items, rest } => {
                for item in items {
                    collect(item, names);
                }
                if let Some(RestPattern::Binding(name)) = rest {
                    names.push(name.clone());
                }
            }
            Pattern::Map { entries, rest, .. } => {
                for (_, pattern) in entries {
                    collect(pattern, names);
                }
                if let Some(RestPattern::Binding(name)) = rest {
                    names.push(name.clone());
                }
            }
            Pattern::MapAll
            | Pattern::Literal(_)
            | Pattern::Wildcard
            | Pattern::Pinned(_)
            | Pattern::EnumCase { .. } => {}
        });
    }

    let mut names = Vec::new();
    collect(pattern, &mut names);
    let mut seen = HashSet::new();
    if let Some(name) = names.iter().find(|name| !seen.insert(name.as_str())) {
        return Err(SourceError::semantic(
            SourceErrorCode::DuplicateName,
            format!("duplicate match binding `{name}`"),
            span.clone(),
        ));
    }
    Ok(names)
}

pub(super) fn lower_rest_pattern(rest: Option<&RestPattern>) -> MatchRest {
    match rest {
        None => MatchRest::None,
        Some(RestPattern::Discard) => MatchRest::Discard,
        Some(RestPattern::Binding(_)) => MatchRest::Binding,
    }
}

impl Compiler {
    pub(super) fn compile_match(
        &mut self,
        state: &mut State,
        subject: &Expr,
        cases: &[MatchCase],
        tail: bool,
    ) -> Result<(), SourceError> {
        super::super::stack::grow(|| {
            let lowered = cases
                .iter()
                .map(|case| {
                    let constraints = self.match_constraints.get(&case.span).ok_or_else(|| {
                        SourceError::semantic(
                            SourceErrorCode::Internal,
                            "missing resolved match constraints",
                            case.span.clone(),
                        )
                        .with_end(case.end)
                    })?;
                    lower_case_patterns(
                        &case.patterns,
                        constraints,
                        &self.pattern_constraints,
                        &case.span,
                    )
                })
                .collect::<Result<Vec<_>, _>>()?;
            // A match on a list of the first locals, such as a function's
            // `match` body on its parameters, reads them where they are
            // instead of building the list.
            let locals = local_list_subject(state, subject).is_some_and(|count| {
                lowered
                    .iter()
                    .all(|(pattern, ..)| local_list_pattern(pattern, count).is_some())
            });
            if !locals {
                self.expression(state, subject)?;
            }
            let mut ends = Vec::new();
            for (case, (pattern, names, operands)) in cases.iter().zip(lowered) {
                for operand in &operands {
                    self.emit_pattern_operand(state, operand, &case.span)?;
                }
                let next = if locals {
                    let pattern = local_list_pattern(&pattern, usize::MAX)
                        .expect("pattern was checked")
                        .clone();
                    let pattern = self.program.push_match_pattern(pattern);
                    state.match_locals(pattern, operands.len(), &case.span)
                } else {
                    let pattern = self.program.push_match_pattern(pattern);
                    state.match_case(pattern, operands.len(), &case.span)
                };
                state.enter_scope();
                let slots = names
                    .into_iter()
                    .map(|name| state.declare(name, false, false))
                    .collect::<Vec<_>>();
                for slot in slots.iter().rev() {
                    state.emit(Op::SetLocal(*slot), &case.span);
                }
                let guard_next = if let Some(guard) = &case.guard {
                    Some(self.guard_branch(state, guard)?)
                } else {
                    None
                };
                if !locals {
                    state.emit(Op::Pop, &case.span);
                }
                if tail {
                    self.tail_expression(state, &case.value)?;
                } else {
                    self.expression(state, &case.value)?;
                }
                state.leave_scope();
                ends.push(state.jump(&case.span));
                state.patch(next);
                for jump in guard_next.into_iter().flatten() {
                    state.patch(jump);
                }
            }
            // Every match covers its subject's values, which the checker
            // proves; one that does not match throws, as a destructuring does.
            if !locals {
                state.emit(Op::Pop, &subject.span);
            }
            state.emit(Op::MatchFailure { unmatched: true }, &subject.span);
            for end in ends {
                state.patch(end);
            }
            Ok(())
        })
    }

    /// Compiles a match guard to the jumps it takes when it fails.
    pub(super) fn guard_branch(
        &mut self,
        state: &mut State,
        expression: &Expr,
    ) -> Result<Vec<usize>, SourceError> {
        super::super::stack::grow(|| {
            let previous = std::mem::replace(&mut self.guard_comparisons, true);
            let result = self.branch(state, expression, false);
            self.guard_comparisons = previous;
            result
        })
    }

    pub(super) fn emit_pattern_operand(
        &mut self,
        state: &mut State,
        operand: &PatternOperand,
        span: &SourceSpan,
    ) -> Result<(), SourceError> {
        let name = match operand {
            PatternOperand::Pinned(name) | PatternOperand::StructSchema(name) => name,
            PatternOperand::Computed(expression) => return self.expression(state, expression),
        };
        let binding = state
            .lookup(name)
            .or_else(|| {
                self.globals
                    .get(name)
                    .map(|mutable| Binding::Global { mutable: *mutable })
            })
            .or_else(|| {
                self.is_builtin(name)
                    .then_some(Binding::Global { mutable: false })
            })
            .ok_or_else(|| {
                SourceError::semantic(
                    SourceErrorCode::UnknownName,
                    format!("unknown pinned binding `{name}`"),
                    span.clone(),
                )
            })?;
        match binding {
            Binding::Global { .. } => state.emit(
                Op::GetGlobal(self.program.intern_global_name(name.into())),
                span,
            ),
            Binding::Local { slot, .. } => state.emit(Op::GetLocal(slot), span),
            Binding::Capture { slot, .. } => state.emit(Op::GetCapture(slot), span),
            Binding::Inherited { .. } => unreachable!("inherited bindings are captured lazily"),
        }
        Ok(())
    }

    pub(super) fn bind_pattern(
        &mut self,
        state: &mut State,
        pattern: &Pattern,
        mutable: bool,
        callable: bool,
        span: &SourceSpan,
    ) -> Result<(), SourceError> {
        super::super::stack::grow(|| {
            if matches!(pattern, Pattern::MapAll) {
                if !state.is_root() {
                    return Err(SourceError::semantic(
                        SourceErrorCode::TopLevelOnly,
                        "{*} declarations are only valid at top level",
                        span.clone(),
                    ));
                }
                state.emit(Op::DefineMapGlobals, span);
                return Ok(());
            }
            let names = pattern_bindings(pattern, span)?;
            // A plain local name always matches, so it binds the value
            // directly; `SetLocal` resolves a module binding as the match
            // would. A top-level name keeps the match, because
            // `DefineGlobal` stores a binding unresolved.
            if let Pattern::Binding(name) = pattern
                && !state.is_root()
            {
                let slot = state.declare(name.clone(), mutable, callable);
                state.emit(Op::SetLocal(slot), span);
                return Ok(());
            }
            let mut operands = Vec::new();
            let pattern = lower_pattern(pattern, &self.pattern_constraints, &mut operands)?;
            for operand in &operands {
                self.emit_pattern_operand(state, operand, span)?;
            }
            let pattern = self.program.push_match_pattern(pattern);
            state.emit(
                Op::TryMatch {
                    pattern,
                    bindings: names.len(),
                    operands: operands.len(),
                },
                span,
            );
            let failed = state.jump_if_false_pop(span);
            let bindings = names
                .into_iter()
                .map(|name| {
                    let binding = if state.is_root() {
                        Binding::Global { mutable }
                    } else {
                        Binding::Local {
                            slot: state.declare(name.clone(), mutable, callable),
                            mutable,
                        }
                    };
                    (name, binding)
                })
                .collect::<Vec<_>>();
            for (name, binding) in bindings.iter().rev() {
                match binding {
                    Binding::Global { .. } => state.emit(
                        Op::DefineGlobal(self.program.intern_global_name(name.clone())),
                        span,
                    ),
                    Binding::Local { slot, .. } => state.emit(Op::SetLocal(*slot), span),
                    Binding::Capture { .. } => unreachable!("new bindings cannot be captures"),
                    Binding::Inherited { .. } => unreachable!("new bindings cannot be inherited"),
                }
            }
            let end = state.jump(span);
            state.patch(failed);
            for _ in &bindings {
                state.emit(Op::Pop, span);
            }
            state.emit(Op::MatchFailure { unmatched: false }, span);
            state.patch(end);
            Ok(())
        })
    }
}
