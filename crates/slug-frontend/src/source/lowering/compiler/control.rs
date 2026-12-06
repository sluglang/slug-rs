//! Control flow beyond branches: `defer` and `onerror`, nurseries,
//! spawns, and `select`.

use slug_vm::{Op, SelectCase};

use super::super::SourceError;
use super::super::ast::{Expr, ExprKind, Parameter, SelectCaseKind};
use super::super::state::State;
use super::Compiler;

impl Compiler {
    /// A `defer` or `onerror` block.
    pub(super) fn compile_defer(
        &mut self,
        state: &mut State,
        expression: &Expr,
    ) -> Result<(), SourceError> {
        let ExprKind::Defer {
            value,
            mode,
            error_name,
        } = &expression.kind
        else {
            unreachable!("compile_defer compiles a `Defer` expression");
        };
        let deferred = Expr::new(
            ExprKind::Function {
                type_parameters: Vec::new(),
                type_bounds: Vec::new(),
                parameters: error_name
                    .iter()
                    .cloned()
                    .map(|name| Parameter {
                        name,
                        discard: false,
                        tags: Vec::new(),
                        annotation: None,
                        default: None,
                        variadic: false,
                    })
                    .collect(),
                return_annotation: None,
                body: value.clone(),
            },
            expression.span.clone(),
            expression.end,
        );
        self.expression(state, &deferred)?;
        state.emit(Op::Defer { mode: *mode }, &expression.span);
        state.emit(Op::Nil, &expression.span);
        Ok(())
    }

    /// A nursery: its optional limit and its body as a function.
    pub(super) fn compile_nursery(
        &mut self,
        state: &mut State,
        expression: &Expr,
    ) -> Result<(), SourceError> {
        let ExprKind::Nursery { limit, body } = &expression.kind else {
            unreachable!("compile_nursery compiles a `Nursery` expression");
        };
        if let Some(limit) = limit {
            self.expression(state, limit)?;
        }
        let function = if matches!(body.kind, ExprKind::Function { .. }) {
            body.as_ref().clone()
        } else {
            Expr::new(
                ExprKind::Function {
                    type_parameters: Vec::new(),
                    type_bounds: Vec::new(),
                    parameters: Vec::new(),
                    return_annotation: None,
                    body: body.clone(),
                },
                expression.span.clone(),
                expression.end,
            )
        };
        self.expression(state, &function)?;
        state.emit(
            Op::Nursery {
                has_limit: limit.is_some(),
            },
            &expression.span,
        );
        Ok(())
    }

    /// A `spawn` or `fork`: its body as a function.
    pub(super) fn compile_spawn(
        &mut self,
        state: &mut State,
        expression: &Expr,
    ) -> Result<(), SourceError> {
        let ExprKind::Spawn { body, fork } = &expression.kind else {
            unreachable!("compile_spawn compiles a `Spawn` expression");
        };
        let function = Expr::new(
            ExprKind::Function {
                type_parameters: Vec::new(),
                type_bounds: Vec::new(),
                parameters: Vec::new(),
                return_annotation: None,
                body: body.clone(),
            },
            expression.span.clone(),
            expression.end,
        );
        self.expression(state, &function)?;
        state.emit(if *fork { Op::Fork } else { Op::Spawn }, &expression.span);
        Ok(())
    }

    /// A `select`: each case's operands and handlers.
    pub(super) fn compile_select(
        &mut self,
        state: &mut State,
        expression: &Expr,
    ) -> Result<(), SourceError> {
        let ExprKind::Select(cases) = &expression.kind else {
            unreachable!("compile_select compiles a `Select` expression");
        };
        for case in cases {
            match &case.kind {
                SelectCaseKind::Receive(value) | SelectCaseKind::Await(value) => {
                    self.expression(state, value)?;
                }
                SelectCaseKind::Send { channel, value } => {
                    self.expression(state, channel)?;
                    self.expression(state, value)?;
                }
                SelectCaseKind::After(value) => self.expression(state, value)?,
                SelectCaseKind::Default => {}
            }
            if let Some(handler) = &case.handler {
                self.expression(state, handler)?;
            }
        }
        state.emit(
            Op::Select(
                cases
                    .iter()
                    .map(|case| match &case.kind {
                        SelectCaseKind::Receive(_) => SelectCase::Receive {
                            has_handler: case.handler.is_some(),
                        },
                        SelectCaseKind::Send { .. } => SelectCase::Send {
                            has_handler: case.handler.is_some(),
                        },
                        SelectCaseKind::After(_) => SelectCase::After {
                            has_handler: case.handler.is_some(),
                        },
                        SelectCaseKind::Await(_) => SelectCase::Await {
                            has_handler: case.handler.is_some(),
                        },
                        SelectCaseKind::Default => SelectCase::Default {
                            has_handler: case.handler.is_some(),
                        },
                    })
                    .collect(),
            ),
            &expression.span,
        );
        state.emit(Op::SelectApply, &expression.span);
        Ok(())
    }
}
