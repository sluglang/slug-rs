//! Operators and indexing: binary operations, comparisons, indexes, and
//! slices.

use std::collections::HashSet;

use slug_vm::Op;

use super::super::ast::{Binary, CallArgument, Expr, ExprKind};
use super::super::environment::CheckPlace;
use super::super::state::State;
use super::super::{SourceError, SourceErrorCode};
use super::branches::runs_no_code;
use super::{Compiler, inert_key};

impl Compiler {
    /// A binary operation, including a pipeline into a call.
    #[allow(clippy::too_many_lines)]
    pub(super) fn compile_binary(
        &mut self,
        state: &mut State,
        expression: &Expr,
    ) -> Result<(), SourceError> {
        let ExprKind::Binary {
            left,
            operator,
            right,
        } = &expression.kind
        else {
            unreachable!("compile_binary compiles a `Binary` expression");
        };
        if !matches!(operator, Binary::Pipeline) {
            self.expression(state, left)?;
        }
        match operator {
            Binary::Pipeline => {
                if let ExprKind::Match {
                    subject: None,
                    cases,
                } = &right.kind
                {
                    self.compile_match(state, left, cases, false)?;
                } else if matches!(&right.kind, ExprKind::Match { .. }) {
                    return Err(SourceError::semantic(
                        SourceErrorCode::InvalidMatch,
                        "pipeline match must omit its subject",
                        right.span.clone(),
                    )
                    .with_extent(right));
                } else if let ExprKind::Call { callee, arguments } = &right.kind
                    && self.proven_calls.contains(&right.span)
                    && runs_no_code(left)
                    && arguments
                        .iter()
                        .all(|argument| matches!(argument, CallArgument::Positional(_)))
                {
                    // A proven call, as one through a function value, is
                    // the call with the piped value first: compiled so, it
                    // enters past the callee's checks. A piped value that
                    // runs no code may be read after the callee.
                    let call = Expr::new(
                        ExprKind::Call {
                            callee: callee.clone(),
                            arguments: std::iter::once(CallArgument::Positional(
                                left.as_ref().clone(),
                            ))
                            .chain(arguments.iter().cloned())
                            .collect(),
                        },
                        right.span.clone(),
                        right.end,
                    );
                    self.expression(state, &call)?;
                } else {
                    self.expression(state, left)?;
                    self.compile_pipeline_call(state, right)?;
                    self.emit_checks(state, &right.span, |place| {
                        matches!(place, CheckPlace::Configuration)
                    })?;
                }
            }
            Binary::And => {
                let end = state.jump_if_false(&expression.span);
                state.emit(Op::Pop, &expression.span);
                self.expression(state, right)?;
                state.patch(end);
            }
            Binary::Coalesce => {
                state.emit(Op::Duplicate, &expression.span);
                state.emit(Op::Nil, &expression.span);
                state.emit(Op::Equal, &expression.span);
                let end = state.jump_if_false_pop(&expression.span);
                state.emit(Op::Pop, &expression.span);
                self.expression(state, right)?;
                state.patch(end);
            }
            Binary::Or => {
                let right_hand_side = state.jump_if_false(&expression.span);
                let end = state.jump(&expression.span);
                state.patch(right_hand_side);
                state.emit(Op::Pop, &expression.span);
                self.expression(state, right)?;
                state.patch(end);
            }
            Binary::NotEqual => {
                self.expression(state, right)?;
                state.emit(Op::Equal, &expression.span);
                state.emit(Op::Not, &expression.span);
            }
            Binary::GreaterEqual => {
                self.expression(state, right)?;
                state.emit(self.less_op(left, right), &expression.span);
                state.emit(Op::Not, &expression.span);
            }
            Binary::LessEqual => {
                self.expression(state, right)?;
                state.emit(self.greater_op(left, right), &expression.span);
                state.emit(Op::Not, &expression.span);
            }
            // `value + {field: v, ...}` sets those fields, as a
            // struct's copy does, without building the map: the
            // copy adds the literal as `+` would to anything that
            // is neither a struct nor a map.
            Binary::Add if right.field_merge_names().is_some() => {
                let ExprKind::Map(entries) = &right.kind else {
                    unreachable!("a field merge is a map literal");
                };
                let names = right.field_merge_names().expect("checked above");
                let mut seen = HashSet::new();
                for ((key, replacement), name) in entries.iter().zip(&names) {
                    if !seen.insert(name.as_str()) {
                        return Err(SourceError::semantic(
                            SourceErrorCode::RepeatedMapKey,
                            format!("map literal repeats key `{name}`"),
                            key.span.clone(),
                        )
                        .with_extent(key));
                    }
                    self.expression(state, replacement)?;
                    self.emit_checks(
                        state,
                        &expression.span,
                        |place| matches!(place, CheckPlace::Field(field) if field == name),
                    )?;
                }
                let fields = self.program.push_struct_fields(names);
                state.emit(Op::StructCopy(fields), &expression.span);
            }
            Binary::Add => {
                self.expression(state, right)?;
                state.emit(
                    if self.numeric_operands(left, right) {
                        Op::AddNum
                    } else {
                        Op::Add
                    },
                    &expression.span,
                );
            }
            Binary::Subtract => {
                self.expression(state, right)?;
                state.emit(
                    if self.numeric_operands(left, right) {
                        Op::SubtractNum
                    } else {
                        Op::Subtract
                    },
                    &expression.span,
                );
            }
            Binary::Multiply => {
                self.expression(state, right)?;
                state.emit(
                    if self.numeric_operands(left, right) {
                        Op::MultiplyNum
                    } else {
                        Op::Multiply
                    },
                    &expression.span,
                );
            }
            Binary::Divide => {
                self.expression(state, right)?;
                state.emit(
                    if self.numeric_operands(left, right) {
                        Op::DivideNum
                    } else {
                        Op::Divide
                    },
                    &expression.span,
                );
            }
            Binary::Modulo => {
                self.expression(state, right)?;
                state.emit(
                    if self.numeric_operands(left, right) {
                        Op::ModuloNum
                    } else {
                        Op::Modulo
                    },
                    &expression.span,
                );
            }
            Binary::BitAnd => {
                self.expression(state, right)?;
                state.emit(Op::BitAnd, &expression.span);
            }
            Binary::BitOr => {
                self.expression(state, right)?;
                state.emit(Op::BitOr, &expression.span);
            }
            Binary::BitXor => {
                self.expression(state, right)?;
                state.emit(Op::BitXor, &expression.span);
            }
            Binary::ShiftLeft => {
                self.expression(state, right)?;
                state.emit(Op::ShiftLeft, &expression.span);
            }
            Binary::ShiftRight => {
                self.expression(state, right)?;
                state.emit(Op::ShiftRight, &expression.span);
            }
            Binary::Append => {
                self.expression(state, right)?;
                state.emit(Op::ListAppend, &expression.span);
            }
            Binary::Prepend => {
                self.expression(state, right)?;
                state.emit(Op::ListPrepend, &expression.span);
            }
            Binary::Equal => {
                self.expression(state, right)?;
                state.emit(Op::Equal, &expression.span);
            }
            Binary::Greater => {
                self.expression(state, right)?;
                state.emit(self.greater_op(left, right), &expression.span);
            }
            Binary::Less => {
                self.expression(state, right)?;
                state.emit(self.less_op(left, right), &expression.span);
            }
        }
        Ok(())
    }

    /// An index, fused with a name's read where that is safe.
    pub(super) fn compile_index(
        &mut self,
        state: &mut State,
        expression: &Expr,
    ) -> Result<(), SourceError> {
        let ExprKind::Index { collection, index } = &expression.kind else {
            unreachable!("compile_index compiles a `Index` expression");
        };
        self.expression(state, collection)?;
        // A name's value is indexed where it is, without a
        // reference of its own (see `slug_vm`'s `vm::reads`). With
        // a computed key the name is read after the key, so only
        // a key that cannot assign it is fused.
        let source = if matches!(collection.kind, ExprKind::Name(_))
            && (matches!(index.kind, ExprKind::Value(_)) || inert_key(index))
        {
            state.take_trailing_read()
        } else {
            None
        };
        match (&index.kind, source) {
            (ExprKind::Value(key), Some(source)) => {
                let constant = state.constant(key.clone());
                state.emit(Op::ReadIndexConstant { source, constant }, &expression.span);
            }
            (ExprKind::Value(key), None) => {
                let constant = state.constant(key.clone());
                state.emit(Op::GetIndexConstant(constant), &expression.span);
            }
            (_, Some(source)) => {
                self.expression(state, index)?;
                state.emit(Op::ReadIndex { source }, &expression.span);
            }
            (_, None) => {
                self.expression(state, index)?;
                state.emit(Op::GetIndex, &expression.span);
            }
        }
        Ok(())
    }

    /// A slice, with its optional bounds and step.
    pub(super) fn compile_slice(
        &mut self,
        state: &mut State,
        expression: &Expr,
    ) -> Result<(), SourceError> {
        let ExprKind::Slice {
            collection,
            start,
            end,
            step,
        } = &expression.kind
        else {
            unreachable!("compile_slice compiles a `Slice` expression");
        };
        self.expression(state, collection)?;
        if let Some(start) = start {
            self.expression(state, start)?;
        }
        if let Some(end) = end {
            self.expression(state, end)?;
        }
        if let Some(step) = step {
            self.expression(state, step)?;
        }
        state.emit(
            Op::GetSlice {
                has_start: start.is_some(),
                has_end: end.is_some(),
                has_step: step.is_some(),
            },
            &expression.span,
        );
        Ok(())
    }

    pub(super) fn greater_op(&self, left: &Expr, right: &Expr) -> Op {
        if self.guard_comparisons {
            Op::GuardGreater
        } else if self.numeric_operands(left, right) {
            Op::GreaterNum
        } else {
            Op::Greater
        }
    }

    pub(super) fn less_op(&self, left: &Expr, right: &Expr) -> Op {
        if self.guard_comparisons {
            Op::GuardLess
        } else if self.numeric_operands(left, right) {
            Op::LessNum
        } else {
            Op::Less
        }
    }

    pub(super) fn numeric_operands(&self, left: &Expr, right: &Expr) -> bool {
        matches!(
            (
                self.expression_types.get(&left.span),
                self.expression_types.get(&right.span),
            ),
            (
                Some(super::super::semantic::Type::Num),
                Some(super::super::semantic::Type::Num),
            )
        )
    }
}
