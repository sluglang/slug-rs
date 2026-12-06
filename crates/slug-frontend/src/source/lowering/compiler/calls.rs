//! Calls: pipeline calls and the callable identities calls are selected by.

use slug_vm::{CallArgumentKind, CallableIdentity, Op, SourceSpan};

use super::super::SourceError;
use super::super::ast::{CallArgument, Expr, ExprKind, ForeignSignature};
use super::super::state::State;
use super::Compiler;

pub(super) fn foreign_arity(signature: &ForeignSignature) -> (usize, Option<usize>) {
    let required = signature
        .parameters
        .iter()
        .filter(|parameter| !parameter.variadic && parameter.default.is_none())
        .count();
    let maximum = (!signature
        .parameters
        .iter()
        .any(|parameter| parameter.variadic))
    .then_some(signature.parameters.len());
    (required, maximum)
}

impl Compiler {
    pub(super) fn compile_pipeline_call(
        &mut self,
        state: &mut State,
        expression: &Expr,
    ) -> Result<(), SourceError> {
        super::super::stack::grow(|| {
            if let ExprKind::Call { callee, arguments } = &expression.kind {
                self.expression(state, callee)?;
                let mut kinds = Vec::with_capacity(arguments.len());
                for argument in arguments {
                    let argument = match argument {
                        CallArgument::Positional(argument) => {
                            kinds.push(CallArgumentKind::Positional);
                            argument
                        }
                        CallArgument::Named { name, value } => {
                            kinds.push(CallArgumentKind::Named(name.clone()));
                            value
                        }
                        CallArgument::Spread(argument) => {
                            kinds.push(CallArgumentKind::Spread);
                            argument
                        }
                    };
                    self.expression(state, argument)?;
                }
                let op = if let Some(identity) = self.selected_identity(&expression.span) {
                    Op::PipelineCallSelected { kinds, identity }
                } else {
                    Op::PipelineCall(kinds)
                };
                state.emit(op, &expression.span);
            } else {
                self.expression(state, expression)?;
                let op = self.selected_identity(&expression.span).map_or_else(
                    || Op::PipelineCall(Vec::new()),
                    |identity| Op::PipelineCallSelected {
                        kinds: Vec::new(),
                        identity,
                    },
                );
                state.emit(op, &expression.span);
            }
            Ok(())
        })
    }

    pub(super) fn selected_identity(&mut self, span: &SourceSpan) -> Option<usize> {
        let identity = self.selected_calls.get(span)?.clone();
        Some(self.intern_callable_identity(identity))
    }

    pub(super) fn function_identity(&mut self, span: &SourceSpan) -> Option<usize> {
        let identity = self.function_identities.get(span)?.clone();
        Some(self.intern_callable_identity(identity))
    }

    pub(super) fn intern_callable_identity(&mut self, identity: CallableIdentity) -> usize {
        if let Some(index) = self
            .callable_identities
            .iter()
            .position(|existing| existing == &identity)
        {
            return index;
        }
        let index = self.callable_identities.len();
        self.callable_identities.push(identity);
        index
    }
}
