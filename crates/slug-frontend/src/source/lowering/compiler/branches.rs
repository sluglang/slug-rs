//! Conditionals: `if` and its forms, and the jumps a condition branches by.

use slug_vm::{Op, SourceSpan};

use super::super::SourceError;
use super::super::ast::{Binary, Expr, ExprKind, ListElement, Prefix};
use super::super::state::State;
use super::Compiler;

/// How an `if`'s branches are compiled: for their value, in tail position,
/// or as a statement whose value is discarded.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum IfForm {
    Value,
    Tail,
    Statement,
}

/// Whether `condition` is a negation that branching can absorb: `!c`, or a
/// comparison compiled as the opposite comparison and `Not`.
pub(super) fn negated_condition(condition: &Expr) -> bool {
    match &condition.kind {
        ExprKind::Prefix { operators, .. } => {
            operators
                .iter()
                .all(|(operator, _)| matches!(operator, Prefix::Not))
                && operators.len() % 2 == 1
        }
        ExprKind::Binary { operator, .. } => matches!(
            operator,
            Binary::NotEqual | Binary::GreaterEqual | Binary::LessEqual
        ),
        _ => false,
    }
}

/// Whether evaluating `expression` can run no user code: it reads names and
/// literals and applies built-in operators, so it cannot rebind a module
/// name.
pub(super) fn runs_no_code(expression: &Expr) -> bool {
    match &expression.kind {
        ExprKind::Value(_)
        | ExprKind::Name(_)
        | ExprKind::Interpolate(_)
        | ExprKind::Pack { .. } => true,
        ExprKind::Prefix { value, .. } => runs_no_code(value),
        ExprKind::Binary {
            left,
            operator,
            right,
        } => !matches!(operator, Binary::Pipeline) && runs_no_code(left) && runs_no_code(right),
        ExprKind::Index { collection, index } => runs_no_code(collection) && runs_no_code(index),
        ExprKind::List(values) => values.iter().all(|value| match value {
            ListElement::Value(value) | ListElement::Spread(value) => runs_no_code(value),
        }),
        _ => false,
    }
}

/// Branches on the value on the stack, jumping when its truthiness equals
/// `when`. A jump on a truthy value is a `JumpIfFalsePop` over a `Jump`.
pub(super) fn primitive_branch(state: &mut State, when: bool, span: &SourceSpan) -> Vec<usize> {
    let skip = state.jump_if_false_pop(span);
    if !when {
        return vec![skip];
    }
    let jump = state.jump(span);
    state.patch(skip);
    vec![jump]
}

impl Compiler {
    /// Compiles an `if`. The branch that runs when control falls through the
    /// condition comes first: the `then` branch, unless the condition is
    /// negated (`!c`, `a != b`, `a >= b`, `a <= b`), when branching on the
    /// condition without its negation reaches `then` by the jump instead.
    pub(super) fn compile_if(
        &mut self,
        state: &mut State,
        span: &SourceSpan,
        condition: &Expr,
        then_branch: &Expr,
        else_branch: Option<&Expr>,
        form: IfForm,
    ) -> Result<(), SourceError> {
        super::super::stack::grow(|| {
            let arm = |this: &mut Self, state: &mut State, arm: Option<&Expr>| match (arm, form) {
                (Some(arm), IfForm::Tail) => this.tail_expression(state, arm),
                (Some(arm), IfForm::Value) => this.expression(state, arm),
                (Some(arm), IfForm::Statement) => {
                    this.expression(state, arm)?;
                    state.emit(Op::Pop, span);
                    Ok(())
                }
                (None, IfForm::Statement) => Ok(()),
                (None, _) => {
                    state.emit(Op::Nil, span);
                    Ok(())
                }
            };
            // A statement without `else` has nothing to jump over, so it
            // keeps `then` first and needs no jump past the other branch.
            let swap = negated_condition(condition) && form != IfForm::Statement;
            let jumps = self.branch(state, condition, swap)?;
            let (first, second) = if swap {
                (else_branch, Some(then_branch))
            } else {
                (Some(then_branch), else_branch)
            };
            arm(self, state, first)?;
            if second.is_none() && form == IfForm::Statement {
                for jump in jumps {
                    state.patch(jump);
                }
                return Ok(());
            }
            let end = state.jump(span);
            for jump in jumps {
                state.patch(jump);
            }
            arm(self, state, second)?;
            state.patch(end);
            Ok(())
        })
    }

    /// Compiles `condition` to jumps instead of a value. The returned jumps
    /// are taken when its truthiness equals `when`; otherwise control falls
    /// through. `&&`, `||`, and `!` become control flow, and a negated
    /// comparison branches on the comparison itself.
    pub(super) fn branch(
        &mut self,
        state: &mut State,
        condition: &Expr,
        when: bool,
    ) -> Result<Vec<usize>, SourceError> {
        super::super::stack::grow(|| {
            match &condition.kind {
                ExprKind::Prefix { operators, value }
                    if operators
                        .iter()
                        .all(|(operator, _)| matches!(operator, Prefix::Not)) =>
                {
                    return self.branch(state, value, when ^ (operators.len() % 2 == 1));
                }
                ExprKind::Binary {
                    left,
                    operator: operator @ (Binary::And | Binary::Or),
                    right,
                } => {
                    // `&&` is decided by a falsy operand, `||` by a truthy one.
                    let deciding = matches!(operator, Binary::Or);
                    let short_circuit = self.branch(state, left, deciding)?;
                    if when == deciding {
                        let mut jumps = short_circuit;
                        jumps.extend(self.branch(state, right, when)?);
                        return Ok(jumps);
                    }
                    let jumps = self.branch(state, right, when)?;
                    for jump in short_circuit {
                        state.patch(jump);
                    }
                    return Ok(jumps);
                }
                ExprKind::Binary {
                    left,
                    operator:
                        operator @ (Binary::NotEqual | Binary::GreaterEqual | Binary::LessEqual),
                    right,
                } => {
                    self.expression(state, left)?;
                    self.expression(state, right)?;
                    let comparison = match operator {
                        Binary::NotEqual => Op::Equal,
                        Binary::GreaterEqual => self.less_op(left, right),
                        _ => self.greater_op(left, right),
                    };
                    state.emit(comparison, &condition.span);
                    return Ok(primitive_branch(state, !when, &condition.span));
                }
                _ => {}
            }
            self.expression(state, condition)?;
            Ok(primitive_branch(state, when, &condition.span))
        })
        .map_err(|error: SourceError| error.claimed_by(condition))
    }
}
