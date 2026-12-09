//! Calls: pipeline calls and the callable identities calls are selected by.

use slug_vm::{CallArgumentKind, CallableIdentity, Op, SourceSpan, Value};

use super::super::SourceError;
use super::super::ast::{CallArgument, Expr, ExprKind, ForeignSignature};
use super::super::environment::{CheckPlace, InterfaceImport};
use super::super::state::State;
use super::Compiler;
use super::branches::runs_no_code;
use super::reject_builtin_import;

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
                if self.unchecked_calls.contains(&expression.span) {
                    Self::emit_unchecked_call_guard(state, &expression.span);
                }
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

impl Compiler {
    /// A call: an import, a call to a module function or a selected overload,
    /// or a call through a value, with its arguments and checks.
    pub(super) fn compile_call(
        &mut self,
        state: &mut State,
        expression: &Expr,
    ) -> Result<(), SourceError> {
        let ExprKind::Call { callee, arguments } = &expression.kind else {
            unreachable!("compile_call compiles a `Call` expression");
        };
        if let Some(interface) = self.interface_imports.get(&expression.span).cloned() {
            return self.compile_interface_import(state, expression, arguments, &interface);
        }
        let import = matches!(&callee.kind, ExprKind::Name(name) if name == "import");
        if import {
            reject_builtin_import(arguments)?;
        }
        let positional = arguments
            .iter()
            .all(|argument| matches!(argument, CallArgument::Positional(_)));
        if !import {
            self.expression(state, callee)?;
            if self.unchecked_calls.contains(&expression.span) {
                Self::emit_unchecked_call_guard(state, &expression.span);
            }
        }
        // A module function can be read after the arguments when
        // they cannot run code that would rebind it. Natives keep
        // `CallPositional`, which calls them without a detour.
        let global = (positional
            && matches!(&callee.kind, ExprKind::Name(name) if self.module_functions.contains(name))
            && !self.selected_calls.contains_key(&expression.span)
            && arguments.iter().all(|argument| {
                matches!(argument, CallArgument::Positional(argument) if runs_no_code(argument))
            }))
        .then(|| state.take_trailing_global())
        .flatten();
        let proven = self.proven_calls.contains(&expression.span);
        let mut kinds = Vec::with_capacity(arguments.len());
        for (index, argument) in arguments.iter().enumerate() {
            let argument = match argument {
                CallArgument::Positional(argument) => {
                    kinds.push(CallArgumentKind::Positional);
                    // A proven call enters past the entry checks:
                    // what the checker cannot prove of this
                    // argument is checked here instead.
                    if proven {
                        self.expression(state, argument)?;
                        self.emit_checks(state, &expression.span, |place| {
                            matches!(place, CheckPlace::Parameter { index: checked, .. } if *checked == index)
                        })?;
                        continue;
                    }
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
        let op = if import {
            Op::Import(kinds)
        } else if let Some(name) = global {
            Op::CallGlobal {
                name,
                count: arguments.len(),
                proven,
            }
        } else if let Some(identity) = self.selected_identity(&expression.span) {
            Op::CallSelected { kinds, identity }
        } else if positional && proven {
            Op::CallPositionalProven(arguments.len())
        } else if positional {
            Op::CallPositional(arguments.len())
        } else {
            Op::CallSpread(kinds)
        };
        state.emit(op, &expression.span);
        Ok(())
    }

    /// `import<I>(names)`: a call of the VM's interface import with the
    /// exports `I` names, its index among the module's interfaces, whether
    /// the checker checked the modules against it, and the names.
    fn compile_interface_import(
        &mut self,
        state: &mut State,
        expression: &Expr,
        arguments: &[CallArgument],
        interface: &InterfaceImport,
    ) -> Result<(), SourceError> {
        reject_builtin_import(arguments)?;
        let span = &expression.span;
        state.emit(Op::GetGlobal(slug_vm::INTERFACE_IMPORT.into()), span);
        for field in &interface.fields {
            let constant = state.constant(Value::string(field.clone()));
            state.emit(Op::Constant(constant), span);
        }
        state.emit(Op::List(interface.fields.len()), span);
        let id = state.constant(Value::Int(
            i64::try_from(interface.id).expect("a module has fewer interfaces than i64::MAX"),
        ));
        state.emit(Op::Constant(id), span);
        state.emit(
            if interface.checked {
                Op::True
            } else {
                Op::False
            },
            span,
        );
        for argument in arguments {
            let CallArgument::Positional(argument) = argument else {
                unreachable!("the checker allows only positional module names");
            };
            self.expression(state, argument)?;
        }
        state.emit(Op::CallPositional(3 + arguments.len()), span);
        Ok(())
    }
}
