//! Function literals and tail position: a function's chunk, its body, the
//! expressions in tail position that may become tail calls, and whether a
//! body holds a `defer` scoped to it.

use std::collections::HashSet;

use slug_vm::ParameterSignature;
use slug_vm::{CallArgumentKind, Capture, Chunk, Op, SourceSpan};

use super::super::ast::{
    CallArgument, Expr, ExprKind, ListElement, MapPatternKey, Parameter, Pattern, SelectCaseKind,
};
use super::super::environment::CheckPlace;
use super::super::state::State;
use super::super::{SourceError, SourceErrorCode};
use super::Compiler;
use super::branches::IfForm;

/// Declares the slot of each function a block declares by name, so the
/// block's functions can call one another whatever their order. Only
/// functions are hoisted: a function body runs after the block has declared
/// it, while other values could be read before they exist.
pub(super) fn hoist_functions(state: &mut State, values: &[Expr]) {
    if state.is_root() {
        return;
    }
    for value in values {
        if let ExprKind::Declare {
            pattern: Pattern::Binding(name),
            value: declared,
            mutable,
            ..
        } = &value.kind
        {
            if matches!(declared.kind, ExprKind::Function { .. }) {
                state.hoist(name, *mutable);
            } else {
                state.declare_later(name);
            }
        }
    }
}

pub(super) fn plain_parameters(
    parameters: &[Parameter],
    span: &SourceSpan,
) -> Result<Vec<String>, SourceError> {
    let mut names = HashSet::new();
    let mut plain = Vec::with_capacity(parameters.len());
    for parameter in parameters {
        if !parameter.discard && !names.insert(&parameter.name) {
            return Err(SourceError::semantic(
                SourceErrorCode::DuplicateName,
                format!("duplicate parameter '{}'", parameter.name),
                span.clone(),
            ));
        }
        plain.push(parameter.name.clone());
    }
    Ok(plain)
}

/// Whether `expression` registers a `defer` in the block that encloses it.
///
/// A block's runtime scope exists only to collect deferred work, and a
/// `defer` belongs to its innermost enclosing block, so a block without one
/// needs no `EnterScope`/`LeaveScope`. Nested blocks decide for themselves
/// and functions run in their own frames; every other expression is searched.
#[allow(clippy::too_many_lines, reason = "one arm per expression kind")]
pub(super) fn contains_scoped_defer(expression: &Expr) -> bool {
    super::super::stack::grow(|| {
        let arguments = |arguments: &[CallArgument]| {
            arguments.iter().any(|argument| match argument {
                CallArgument::Positional(value)
                | CallArgument::Named { value, .. }
                | CallArgument::Spread(value) => contains_scoped_defer(value),
            })
        };
        match &expression.kind {
            ExprKind::Defer { .. } => true,
            // A nested block decides for itself; a function runs in its own frame.
            ExprKind::Block(_)
            | ExprKind::Function { .. }
            | ExprKind::Value(_)
            | ExprKind::Interpolate(_)
            | ExprKind::Documentation(_)
            | ExprKind::NotImplemented
            | ExprKind::Name(_)
            | ExprKind::Foreign { .. }
            | ExprKind::Resource { .. }
            | ExprKind::Enum { .. }
            | ExprKind::TypeAlias { .. } => false,
            ExprKind::Declare {
                pattern,
                tags,
                value,
                ..
            } => {
                pattern_contains_scoped_defer(pattern)
                    || tags
                        .iter()
                        .any(|tag| tag.arguments.iter().any(contains_scoped_defer))
                    || contains_scoped_defer(value)
            }
            ExprKind::Assign { value, .. }
            | ExprKind::Return { value }
            | ExprKind::Throw { value }
            | ExprKind::Spawn { body: value, .. }
            | ExprKind::Prefix { value, .. } => contains_scoped_defer(value),
            ExprKind::Recur(values) => arguments(values),
            ExprKind::Nursery { limit, body } => {
                limit.as_deref().is_some_and(contains_scoped_defer) || contains_scoped_defer(body)
            }
            ExprKind::Select(cases) => cases.iter().any(|case| {
                let operand = match &case.kind {
                    SelectCaseKind::Receive(value)
                    | SelectCaseKind::After(value)
                    | SelectCaseKind::Await(value) => contains_scoped_defer(value),
                    SelectCaseKind::Send { channel, value } => {
                        contains_scoped_defer(channel) || contains_scoped_defer(value)
                    }
                    SelectCaseKind::Default => false,
                };
                operand || case.handler.as_ref().is_some_and(contains_scoped_defer)
            }),
            ExprKind::Match { subject, cases } => {
                subject.as_deref().is_some_and(contains_scoped_defer)
                    || cases.iter().any(|case| {
                        case.patterns
                            .iter()
                            .any(|pattern| pattern_contains_scoped_defer(&pattern.pattern))
                            || case.guard.as_ref().is_some_and(contains_scoped_defer)
                            || contains_scoped_defer(&case.value)
                    })
            }
            ExprKind::Binary { left, right, .. } => {
                contains_scoped_defer(left) || contains_scoped_defer(right)
            }
            ExprKind::Call {
                callee,
                arguments: values,
            } => contains_scoped_defer(callee) || arguments(values),
            ExprKind::TypeApply { callee, .. } => contains_scoped_defer(callee),
            ExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                contains_scoped_defer(condition)
                    || contains_scoped_defer(then_branch)
                    || else_branch.as_deref().is_some_and(contains_scoped_defer)
            }
            ExprKind::List(values) => values.iter().any(|value| match value {
                ListElement::Value(value) | ListElement::Spread(value) => {
                    contains_scoped_defer(value)
                }
            }),
            ExprKind::Map(entries) => entries
                .iter()
                .any(|(key, value)| contains_scoped_defer(key) || contains_scoped_defer(value)),
            ExprKind::StructSchema(fields, _) => fields
                .iter()
                .filter_map(|field| field.default.as_ref())
                .any(contains_scoped_defer),
            ExprKind::StructInit { schema, fields } => {
                contains_scoped_defer(schema)
                    || fields.iter().any(|(_, value)| contains_scoped_defer(value))
            }
            ExprKind::StructCopy { value, fields } => {
                contains_scoped_defer(value)
                    || fields
                        .iter()
                        .any(|(_, replacement)| contains_scoped_defer(replacement))
            }
            ExprKind::Index { collection, index } => {
                contains_scoped_defer(collection) || contains_scoped_defer(index)
            }
            ExprKind::Slice {
                collection,
                start,
                end,
                step,
            } => {
                contains_scoped_defer(collection)
                    || [start, end, step]
                        .into_iter()
                        .any(|bound| bound.as_deref().is_some_and(contains_scoped_defer))
            }
        }
    })
}

pub(super) fn pattern_contains_scoped_defer(pattern: &Pattern) -> bool {
    super::super::stack::grow(|| match pattern {
        Pattern::Literal(_)
        | Pattern::Wildcard
        | Pattern::Binding(_)
        | Pattern::Pinned(_)
        | Pattern::MapAll
        | Pattern::EnumCase { .. } => false,
        Pattern::At { pattern, .. } | Pattern::Typed { pattern, .. } => {
            pattern_contains_scoped_defer(pattern)
        }
        Pattern::List { items, .. } => items.iter().any(pattern_contains_scoped_defer),
        Pattern::Map { entries, .. } => entries.iter().any(|(key, pattern)| {
            matches!(key, MapPatternKey::Computed(key) if contains_scoped_defer(key))
                || pattern_contains_scoped_defer(pattern)
        }),
    })
}

impl Compiler {
    pub(super) fn function(
        &mut self,
        parameters: &[String],
        parameter_metadata: &[Parameter],
        body: &Expr,
        parent: &mut State,
        span: &SourceSpan,
    ) -> Result<(Chunk, Vec<Capture>), SourceError> {
        super::super::stack::grow(|| {
            let mut state = State::function(parameters, parent.visible());
            state.inherit_later(parent);
            for (slot, parameter) in parameter_metadata.iter().enumerate() {
                if let Some(default) = &parameter.default {
                    let end = state.jump_if_provided(slot, &default.span);
                    self.expression(&mut state, default)?;
                    state.emit(Op::SetLocal(slot), &default.span);
                    state.patch(end);
                }
            }
            // Each parameter is checked on entry, after its default: any
            // caller may call the function. A full positional `recur`
            // re-enters past these checks, its arguments checked where it
            // is; any other `recur` restarts at the first instruction.
            let mut checked = false;
            // A function literal given to a parametric function is passed
            // only values its parameters' types describe, and checks none.
            let trusted = self.trusted_closures.contains(span);
            for slot in 0..parameter_metadata.len() {
                if !trusted
                    && self.boundary_checks.get(span).is_some_and(|checks| {
                        checks.iter().any(|check| {
                        matches!(check.place, CheckPlace::Parameter { index, .. } if index == slot)
                    })
                    })
                {
                    state.emit(Op::GetLocal(slot), span);
                    self.emit_checks(&mut state, span, |place| {
                        matches!(place, CheckPlace::Parameter { index, .. } if *index == slot)
                    })?;
                    state.emit(Op::Pop, span);
                    checked = true;
                }
            }
            // Where a `recur` passing every argument re-enters, past the
            // defaults, which it does not need, and the entry checks, which
            // its own checks replace.
            let recur_entry = checked.then(|| state.chunk_len());
            self.tail_function_body(&mut state, body)?;
            self.emit_checks(&mut state, span, |place| {
                matches!(place, CheckPlace::Result)
            })?;
            state.emit(Op::Return, &body.span);
            // What the function returns is of its annotated result type, so
            // a call through a function value expecting that type need not
            // check it.
            let result_signature = self
                .declared_results
                .get(span)
                .cloned()
                .and_then(|result| self.signature_constant(&mut state, &result));
            let captures = parent.resolve_child_captures(state.captures());
            let mut chunk = state.finish("<fn>", parameters.len());
            chunk.recur_entry = recur_entry;
            chunk.result_signature = result_signature;
            Ok((chunk, captures))
        })
    }

    pub(super) fn tail_function_body(
        &mut self,
        state: &mut State,
        body: &Expr,
    ) -> Result<(), SourceError> {
        super::super::stack::grow(|| {
            let ExprKind::Block(values) = &body.kind else {
                return self.tail_expression(state, body);
            };
            hoist_functions(state, values);
            for (index, value) in values.iter().enumerate() {
                if index + 1 == values.len() {
                    self.tail_expression(state, value)?;
                } else {
                    self.statement(state, value)?;
                }
            }
            if values.is_empty() {
                state.emit(Op::Nil, &body.span);
            }
            Ok(())
        })
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn tail_expression(
        &mut self,
        state: &mut State,
        expression: &Expr,
    ) -> Result<(), SourceError> {
        super::super::stack::grow(|| {
            match &expression.kind {
                ExprKind::Recur(arguments) => {
                    if !state.allows_return() {
                        return Err(SourceError::semantic(
                            SourceErrorCode::InvalidControlFlow,
                            "recur is only valid inside a function",
                            expression.span.clone(),
                        )
                        .with_extent(expression));
                    }
                    let positional = arguments
                        .iter()
                        .all(|argument| matches!(argument, CallArgument::Positional(_)));
                    let mut kinds = (!positional).then(|| Vec::with_capacity(arguments.len()));
                    for (index, argument) in arguments.iter().enumerate() {
                        let argument = match argument {
                            CallArgument::Positional(argument) => {
                                if let Some(kinds) = &mut kinds {
                                    kinds.push(CallArgumentKind::Positional);
                                }
                                argument
                            }
                            CallArgument::Named { name, value } => {
                                kinds
                                    .as_mut()
                                    .expect("non-positional recur needs argument metadata")
                                    .push(CallArgumentKind::Named(name.clone()));
                                value
                            }
                            CallArgument::Spread(argument) => {
                                kinds
                                    .as_mut()
                                    .expect("non-positional recur needs argument metadata")
                                    .push(CallArgumentKind::Spread);
                                argument
                            }
                        };
                        self.expression(state, argument)?;
                        // A full positional `recur` re-enters past the entry
                        // checks: what the checker cannot prove is checked
                        // here instead.
                        if positional {
                            self.emit_checks(state, &expression.span, |place| {
                                matches!(place, CheckPlace::Parameter { index: checked, .. } if *checked == index)
                            })?;
                        }
                    }
                    state.emit(
                        if positional {
                            Op::RecurPositional(arguments.len())
                        } else {
                            Op::Recur(kinds.expect("non-positional recur collected metadata"))
                        },
                        &expression.span,
                    );
                }
                ExprKind::Block(values) => {
                    state.enter_scope();
                    hoist_functions(state, values);
                    let runtime_scope = values.iter().any(contains_scoped_defer);
                    if runtime_scope {
                        state.emit(Op::EnterScope, &expression.span);
                    }
                    for (index, value) in values.iter().enumerate() {
                        if index + 1 == values.len() {
                            self.tail_expression(state, value)?;
                        } else {
                            self.statement(state, value)?;
                        }
                    }
                    if values.is_empty() {
                        state.emit(Op::Nil, &expression.span);
                    }
                    if runtime_scope {
                        state.emit(Op::LeaveScope, &expression.span);
                    }
                    state.leave_scope();
                }
                ExprKind::If {
                    condition,
                    then_branch,
                    else_branch,
                } => self.compile_if(
                    state,
                    &expression.span,
                    condition,
                    then_branch,
                    else_branch.as_deref(),
                    IfForm::Tail,
                )?,
                ExprKind::Match { subject, cases } => {
                    let subject = subject.as_deref().ok_or_else(|| {
                        SourceError::semantic(
                            SourceErrorCode::InvalidMatch,
                            "match requires a subject or pipeline input",
                            expression.span.clone(),
                        )
                        .with_extent(expression)
                    })?;
                    self.compile_match(state, subject, cases, true)?;
                }
                _ => self.expression(state, expression)?,
            }
            Ok(())
        })
    }
}

impl Compiler {
    /// A function literal: its chunk, and the closure over its captures.
    pub(super) fn compile_function_literal(
        &mut self,
        state: &mut State,
        expression: &Expr,
    ) -> Result<(), SourceError> {
        let ExprKind::Function {
            parameters, body, ..
        } = &expression.kind
        else {
            unreachable!("compile_function_literal compiles a `Function` expression");
        };
        for parameter in parameters {
            self.tags(state, &parameter.tags, None, &expression.span)?;
        }
        let names = plain_parameters(parameters, &expression.span)?;
        let (mut chunk, captures) =
            self.function(&names, parameters, body, state, &expression.span)?;
        if let Some(identity) = self.function_identity(&expression.span) {
            chunk.callable_identity = Some(identity);
        }
        chunk.parameters = parameters
            .iter()
            .enumerate()
            .map(|(index, parameter)| ParameterSignature {
                name: parameter.name.clone(),
                has_default: parameter.default.is_some(),
                variadic: parameter.variadic,
                kinds: self.parameter_kinds(&expression.span, index),
                uncheckable: self
                    .uncheckable_parameters
                    .get(&expression.span)
                    .and_then(|parameters| parameters.get(&index))
                    .map(ToString::to_string),
            })
            .collect();
        let index = self.chunks.len();
        chunk.name = format!("<fn #{index}>");
        self.chunks.push(chunk);
        state.emit(
            Op::MakeClosure {
                chunk: index,
                captures,
            },
            &expression.span,
        );
        Ok(())
    }
}
