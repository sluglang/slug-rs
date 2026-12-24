//! Calls: pipeline calls and the callable identities calls are selected by.

use slug_vm::{Builtin, CallArgumentKind, CallableIdentity, Op, SourceSpan, Value};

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
                    self.emit_unchecked_call_guard(state, &expression.span);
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
                    Op::PipelineCallSelected(self.program.push_selected_call(kinds, identity))
                } else {
                    Op::PipelineCall(self.program.push_call_arguments(kinds))
                };
                state.emit(op, &expression.span);
            } else {
                self.expression(state, expression)?;
                let op = match self.selected_identity(&expression.span) {
                    Some(identity) => Op::PipelineCallSelected(
                        self.program.push_selected_call(Vec::new(), identity),
                    ),
                    None => Op::PipelineCall(self.program.push_call_arguments(Vec::new())),
                };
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
                self.emit_unchecked_call_guard(state, &expression.span);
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
        if let Some(call) = self.builtin_call(state, expression, callee, arguments) {
            return self.compile_in_parameter_order(state, expression, call);
        }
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
            Op::Import(self.program.push_call_arguments(kinds))
        } else if let Some(name) = global {
            Op::CallGlobal {
                name,
                count: arguments.len(),
                proven,
            }
        } else if let Some(identity) = self.selected_identity(&expression.span) {
            Op::CallSelected(self.program.push_selected_call(kinds, identity))
        } else if positional && proven {
            Op::CallPositionalProven(arguments.len())
        } else if positional {
            Op::CallPositional(arguments.len())
        } else {
            Op::CallSpread(self.program.push_call_arguments(kinds))
        };
        state.emit(op, &expression.span);
        Ok(())
    }

    /// Passes a builtin's arguments by position. They are evaluated in the
    /// order written, through hidden locals when that is not the order of
    /// the parameters.
    fn compile_in_parameter_order(
        &mut self,
        state: &mut State,
        expression: &Expr,
        call: BuiltinCall<'_>,
    ) -> Result<(), SourceError> {
        let span = &expression.span;
        let count = call.slots.len();
        let in_order = call
            .slots
            .iter()
            .filter_map(|slot| match slot {
                Slot::Written(index) => Some(*index),
                Slot::Default(_) => None,
            })
            .is_sorted();
        state.enter_scope();
        let mut locals = Vec::new();
        if !in_order {
            for (index, argument) in call.written.iter().enumerate() {
                self.expression(state, argument)?;
                // A name no source can write.
                let local = state.declare(format!("<argument {index}>"), false, false);
                state.emit(Op::SetLocal(local), span);
                locals.push(local);
            }
        }
        for slot in call.slots {
            match slot {
                Slot::Written(index) if in_order => {
                    self.expression(state, call.written[index])?;
                }
                Slot::Written(index) => state.emit(Op::GetLocal(locals[index]), span),
                Slot::Default(value) => {
                    let constant = state.constant(value);
                    state.emit(Op::Constant(constant), span);
                }
            }
        }
        state.leave_scope();
        state.emit(Op::CallPositional(count), span);
        Ok(())
    }

    /// The positional form of a call that names a builtin's arguments. `None` leaves
    /// the names to be bound when the call runs, as for any other callee,
    /// and for a call that binding would reject.
    fn builtin_call<'a>(
        &self,
        state: &State,
        expression: &Expr,
        callee: &Expr,
        arguments: &'a [CallArgument],
    ) -> Option<BuiltinCall<'a>> {
        let ExprKind::Name(name) = &callee.kind else {
            return None;
        };
        let builtin = Builtin::named(name)?;
        // The callee was read as a module-level name, so no local binds it.
        if !self.fixed_builtins
            || state
                .trailing_global()
                .and_then(|id| self.program.global_name(id))
                != Some(name.as_str())
            || self.globals.contains_key(name)
            || self.selected_calls.contains_key(&expression.span)
            || !arguments
                .iter()
                .any(|argument| matches!(argument, CallArgument::Named { .. }))
        {
            return None;
        }
        in_parameter_order(builtin, arguments)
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
        state.emit(
            Op::GetGlobal(
                self.program
                    .intern_global_name(slug_vm::INTERFACE_IMPORT.into()),
            ),
            span,
        );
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

/// A call of a builtin with its arguments matched to parameters.
struct BuiltinCall<'a> {
    /// The arguments, in the order written.
    written: Vec<&'a Expr>,
    /// What to pass for each parameter, up to the last one given.
    slots: Vec<Slot>,
}

enum Slot {
    /// The argument at this index of those written.
    Written(usize),
    Default(Value),
}

/// The arguments of a call of `builtin` matched to its parameters as the VM
/// binds them: positional ones fill the first parameters, whatever is named
/// among them.
fn in_parameter_order(builtin: Builtin, arguments: &[CallArgument]) -> Option<BuiltinCall<'_>> {
    let parameters = builtin.parameter_names();
    let mut bound: Vec<Option<usize>> = vec![None; parameters.len()];
    let mut written = Vec::with_capacity(arguments.len());
    // Positional arguments first, as a name must not take their place.
    for (positional, index) in arguments
        .iter()
        .enumerate()
        .filter_map(|(index, argument)| {
            matches!(argument, CallArgument::Positional(_)).then_some(index)
        })
        .enumerate()
    {
        *bound.get_mut(positional)? = Some(index);
    }
    for (index, argument) in arguments.iter().enumerate() {
        match argument {
            CallArgument::Positional(value) => written.push(value),
            CallArgument::Named { name, value } => {
                let slot = parameters.iter().position(|parameter| parameter == name)?;
                if bound[slot].replace(index).is_some() {
                    return None;
                }
                written.push(value);
            }
            CallArgument::Spread(_) => return None,
        }
    }
    let count = bound.iter().rposition(Option::is_some)? + 1;
    let slots = bound
        .into_iter()
        .take(count)
        .enumerate()
        .map(|(slot, index)| match index {
            Some(index) => Some(Slot::Written(index)),
            None if slot >= builtin.required_parameters() => {
                builtin.default_argument(slot).map(Slot::Default)
            }
            None => None,
        })
        .collect::<Option<Vec<_>>>()?;
    Some(BuiltinCall { written, slots })
}
