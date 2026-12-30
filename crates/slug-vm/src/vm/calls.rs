//! The call path: every call the VM makes, from selecting a callee's
//! overload and binding its arguments, through validating the live binding
//! it was selected from, to entering a closure's frame or invoking a native
//! or builtin and settling its result. These steps stay in this one module
//! so that a call's checks are traced together.

use super::error::{NativeErrorDetails, RuntimeErrorKind, render_stacktrace};
use super::frames::{Frame, LocalSlot, ProvidedArguments};
use super::{Vm, VmResult, float_to_int};
use crate::bytecode::{CallArgumentsId, GlobalNameId, SelectedCallId};
use crate::collections::List;
use crate::native::NativeInvocation;
use crate::value::{Builtin, Closure};
use crate::{CallArgumentKind, ForeignResourceSignature, NativeFunction, Program, SourceSpan};
use alloc::boxed::Box;
use alloc::string::ToString;
use core::mem;

#[cfg(feature = "concurrency")]
use crate::sync::Rc;
use alloc::string::String;
use alloc::vec::Vec;
#[cfg(feature = "concurrency")]
use core::cell::Cell;

use crate::{CallableIdentity, Value};

#[cfg(feature = "concurrency")]
use super::Nursery;

pub(super) type NamedArgument = (String, Value);
pub(super) type ExpandedCallArguments = (Vec<Value>, Vec<NamedArgument>);

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct CallableRuntimeSignature {
    pub(super) identity: Option<CallableIdentity>,
    pub(super) shape: Vec<(bool, bool)>,
}

#[cfg(feature = "concurrency")]
pub(super) struct ClosureCallOptions {
    pub(super) direct_task_limit: Option<usize>,
    pub(super) direct_task_count: Option<Rc<Cell<usize>>>,
    pub(super) nursery: Rc<Nursery>,
}

/// Whether `callee`'s parameters accept `arguments`, bound to them, by the
/// kinds their entry checks accept: an argument not `provided` takes its
/// default, which its entry check tests.
pub(super) fn parameters_accept(callee: &Value, arguments: &[Value], provided: &[bool]) -> bool {
    let Value::Closure(closure) = callee else {
        return true;
    };
    let Some(chunk) = closure.program.chunk(closure.chunk) else {
        return true;
    };
    chunk
        .parameters
        .iter()
        .zip(arguments.iter().zip(provided))
        .all(|(parameter, (argument, provided))| {
            !provided
                || parameter.kinds.is_none_or(|kinds| match argument {
                    Value::Binding { .. } => argument
                        .resolve()
                        .is_ok_and(|argument| argument.has_kind_in(kinds)),
                    argument => argument.has_kind_in(kinds),
                })
        })
}

impl Vm {
    pub(super) fn pooled_call_arguments<'a>(
        &self,
        program: &'a Program,
        id: CallArgumentsId,
    ) -> VmResult<&'a [CallArgumentKind]> {
        program.call_arguments(id).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call metadata does not exist".into(),
            )
        })
    }

    #[inline(never)]
    pub(super) fn call_selected(
        &mut self,
        program: &Program,
        id: SelectedCallId,
        pipeline: bool,
    ) -> VmResult<()> {
        let (kinds, identity) = program.selected_call(id).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "selected call metadata does not exist".into(),
            )
        })?;
        let kinds = self.pooled_call_arguments(program, kinds)?;
        let identity = program.callable_identity(identity).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "selected callable identity does not exist".into(),
            )
        })?;
        if pipeline {
            self.pipeline_call(program, kinds, Some(identity))
        } else {
            self.call_spread(program, kinds, Some(identity))
        }
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn call(
        &mut self,
        program: &Program,
        count: usize,
        provided: Option<Vec<bool>>,
    ) -> VmResult<()> {
        let required = count.checked_add(1).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call argument count is too large".into(),
            )
        })?;
        let base = self.stack.len().checked_sub(required).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call has too few stack values".into(),
            )
        })?;
        let callee = self.stack[base]
            .resolve_in(self)
            .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))?;
        match callee {
            Value::Closure(closure) => {
                let frame_program = &closure.program;
                let chunk = frame_program.chunk(closure.chunk).ok_or_else(|| {
                    self.error_at(
                        RuntimeErrorKind::InvalidBytecode,
                        "closure references missing chunk".into(),
                    )
                })?;
                if chunk.arity != count {
                    return Err(self.error_at(
                        RuntimeErrorKind::Arity,
                        format!(
                            "`{}` expects {} arguments, got {count}",
                            chunk.name, chunk.arity
                        ),
                    ));
                }
                if chunk.locals < chunk.arity {
                    return Err(self.error_at(
                        RuntimeErrorKind::InvalidBytecode,
                        format!(
                            "function `{}` has {} local slots for {} parameters",
                            chunk.name, chunk.locals, chunk.arity
                        ),
                    ));
                }
                self.record_closure_argument_vector();
                let locals = self.stack[base + 1..]
                    .iter()
                    .map(|value| {
                        value
                            .resolve_in(self)
                            .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))
                    })
                    .collect::<VmResult<Vec<_>>>()?;
                let argument_count = locals.len();
                let (locals, reused) = self.take_frame_locals(locals, chunk.locals);
                self.record_frame_locals(locals.capacity(), argument_count, reused);
                #[cfg(feature = "metrics")]
                self.record_frame(chunk.locals);
                #[cfg(feature = "concurrency")]
                if closure.domain != self.domain && self.refuses_fork_call(&closure) {
                    return Err(self.fork_call_error(&closure));
                }
                self.push_frame(Frame {
                    closure,
                    call_span: self.frame_call_span(),
                    ip: 0,
                    stack_base: base,
                    locals,
                    provided: self.frame_provided(provided),
                    scope_depth: 1,
                    scopes: Vec::new(),
                    cleanup: None,
                    #[cfg(feature = "native-hooks")]
                    recur_checked: false,
                });
            }
            Value::Native(function) => self.call_native_at(base, &function, None)?,
            Value::DeclaredNative {
                function,
                declaration,
                ..
            } => self.call_native_at(base, &function, Some(&declaration.resources))?,
            Value::Builtin(builtin) => {
                let arguments = self.stack[base + 1..]
                    .iter()
                    .map(|value| {
                        value
                            .resolve_in(self)
                            .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))
                    })
                    .collect::<VmResult<Vec<_>>>()?;
                let result =
                    self.call_builtin(builtin, program, &arguments, self.owned_span(None))?;
                self.stack.truncate(base);
                self.stack.push(result);
            }
            Value::Overloads(overloads) => {
                let positional = self.stack[base + 1..]
                    .iter()
                    .map(|value| {
                        value
                            .resolve_in(self)
                            .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))
                    })
                    .collect::<VmResult<Vec<_>>>()?;
                let (callee, arguments, provided) =
                    self.bind_overload_arguments(program, &overloads, &positional, &[])?;
                self.stack.truncate(base);
                self.stack.push(callee);
                self.stack.extend(arguments);
                let count = self.stack.len() - base - 1;
                return self.call(program, count, Some(provided));
            }
            value => {
                return Err(self.error_at(
                    RuntimeErrorKind::InvalidCall,
                    format!("cannot call {}", value.type_name()),
                ));
            }
        }
        Ok(())
    }

    /// Calls a native with the arguments above `base` on the operand stack,
    /// then replaces the callee and arguments with its result. The natives
    /// read the arguments where they lie rather than from a copy.
    pub(super) fn call_native_at(
        &mut self,
        base: usize,
        function: &NativeFunction,
        resource_signature: Option<&ForeignResourceSignature>,
    ) -> VmResult<()> {
        // The arguments are consumed, so a binding can be resolved in place.
        for index in base + 1..self.stack.len() {
            if matches!(self.stack[index], Value::Binding { .. }) {
                self.stack[index] = self.stack[index]
                    .resolve_in(self)
                    .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))?;
            }
        }
        // Invoking a native never touches the operand stack, so it is set
        // aside for the call rather than borrowed across `&mut self`.
        let stack = mem::take(&mut self.stack);
        let result = self.invoke_native(function, &stack[base + 1..], resource_signature, None);
        self.stack = stack;
        let result = result?;
        self.stack.truncate(base);
        self.stack.push(result);
        Ok(())
    }

    pub(super) fn callable_signature(&self, value: &Value) -> Option<CallableRuntimeSignature> {
        match value.resolve_in(self).ok()? {
            Value::Closure(closure) => {
                let program = &closure.program;
                program
                    .chunk(closure.chunk)
                    .map(|chunk| CallableRuntimeSignature {
                        identity: chunk
                            .callable_identity
                            .and_then(|identity| program.callable_identity(identity))
                            .cloned(),
                        shape: chunk
                            .parameters
                            .iter()
                            .map(|parameter| (parameter.has_default, parameter.variadic))
                            .collect(),
                    })
            }
            Value::DeclaredNative { declaration, .. } => Some(CallableRuntimeSignature {
                identity: Some(declaration.identity.clone()),
                shape: Vec::new(),
            }),
            _ => None,
        }
    }

    /// Whether `value` is the callable `selected` names, read without
    /// building its runtime signature.
    pub(super) fn has_callable_identity(&self, value: &Value, selected: &CallableIdentity) -> bool {
        match value {
            Value::Closure(closure) => {
                let program = &closure.program;
                program
                    .chunk(closure.chunk)
                    .and_then(|chunk| chunk.callable_identity)
                    .and_then(|identity| program.callable_identity(identity))
                    == Some(selected)
            }
            Value::DeclaredNative { declaration, .. } => &declaration.identity == selected,
            Value::Binding { .. } => value
                .resolve_in(self)
                .is_ok_and(|value| self.has_callable_identity(&value, selected)),
            _ => false,
        }
    }

    pub(super) fn callable_signatures(
        &self,
        value: &Value,
    ) -> Option<Vec<CallableRuntimeSignature>> {
        match value {
            Value::Overloads(overloads) => overloads
                .iter()
                .map(|value| self.callable_signature(value))
                .collect(),
            value => self
                .callable_signature(value)
                .map(|signature| vec![signature]),
        }
    }

    pub(super) fn entrypoint_callable(
        &self,
        value: Value,
        identity: &CallableIdentity,
    ) -> VmResult<Value> {
        match value {
            Value::Overloads(overloads) => overloads
                .iter()
                .find(|candidate| {
                    self.callable_signature(candidate)
                        .and_then(|signature| signature.identity)
                        .as_ref()
                        == Some(identity)
                })
                .cloned()
                .ok_or_else(|| {
                    self.error(
                        RuntimeErrorKind::InvalidBytecode,
                        "selected program entrypoint is no longer present in the live `main` binding"
                            .into(),
                        None,
                    )
                }),
            value
                if self.callable_signature(&value)
                    .and_then(|signature| signature.identity)
                    .as_ref()
                    == Some(identity) =>
            {
                Ok(value)
            }
            _ => Err(self.error(
                RuntimeErrorKind::InvalidBytecode,
                "selected program entrypoint is no longer present in the live `main` binding".into(),
                None,
            )),
        }
    }

    pub(super) fn list_spread(&mut self, spreads: &[bool]) -> VmResult<()> {
        let values = self.pop_values(spreads.len())?;
        let mut result = Vec::new();
        for (value, spread) in values.into_iter().zip(spreads) {
            if *spread {
                let Value::List(values) = value else {
                    return Err(
                        self.error_at(RuntimeErrorKind::Type, "list spread expects a list".into())
                    );
                };
                result.extend(values.iter().cloned());
            } else {
                result.push(value);
            }
        }
        self.stack.push(Value::List(List::from_values(result)));
        Ok(())
    }

    pub(super) fn call_spread(
        &mut self,
        program: &Program,
        kinds: &[CallArgumentKind],
        selected: Option<&CallableIdentity>,
    ) -> VmResult<()> {
        if kinds
            .iter()
            .all(|kind| matches!(kind, CallArgumentKind::Positional))
            && self.call_positional_closure(program, kinds.len(), selected, false)?
        {
            #[cfg(feature = "metrics")]
            self.record_exact_positional_closure_call();
            return Ok(());
        }
        #[cfg(feature = "metrics")]
        self.record_generic_call_argument_binding();
        let required = kinds.len().checked_add(1).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call argument count is too large".into(),
            )
        })?;
        let base = self.stack.len().checked_sub(required).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call has too few stack values".into(),
            )
        })?;
        let callee = self.stack[base]
            .resolve_in(self)
            .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))?;
        let values = self.stack.split_off(base + 1);
        self.stack.truncate(base);
        let (positional, named) = self.expand_call_arguments(values, kinds)?;
        let (callee, arguments, provided) = if let Value::Overloads(overloads) = &callee {
            if let Some(selected) = selected {
                self.bind_selected_overload_arguments(
                    program,
                    overloads,
                    selected,
                    &positional,
                    &named,
                )?
            } else {
                self.bind_overload_arguments(program, overloads, &positional, &named)?
            }
        } else {
            if let Some(selected) = selected
                && !self.has_callable_identity(&callee, selected)
            {
                return Err(self.error_at(
                    RuntimeErrorKind::InvalidCall,
                    "selected callable signature is no longer present in the live binding".into(),
                ));
            }
            let (arguments, provided) =
                self.bind_call_arguments(program, &callee, positional, named)?;
            (callee, arguments, provided)
        };
        self.stack.push(callee);
        self.stack.extend(arguments);
        let count = self.stack.len() - base - 1;
        self.call(program, count, Some(provided))
    }

    /// Handles a source call whose compiler-provided argument shape is exactly
    /// positional, retaining the generic binder only for closures that need it.
    pub(super) fn call_positional(
        &mut self,
        program: &Program,
        count: usize,
        proven: bool,
    ) -> VmResult<()> {
        if self.positional_callee_is_native(count) {
            return self.call(program, count, None);
        }
        if self.call_positional_closure(program, count, None, proven)? {
            #[cfg(feature = "metrics")]
            self.record_exact_positional_closure_call();
            return Ok(());
        }
        #[cfg(feature = "metrics")]
        self.record_generic_call_argument_binding();
        let required = count.checked_add(1).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call argument count is too large".into(),
            )
        })?;
        let base = self.stack.len().checked_sub(required).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call has too few stack values".into(),
            )
        })?;
        let callee = self.stack[base]
            .resolve_in(self)
            .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))?;
        let positional = self.stack.split_off(base + 1);
        self.stack.truncate(base);
        let positional = positional
            .into_iter()
            .map(|value| {
                value
                    .into_resolved_in(self)
                    .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))
            })
            .collect::<VmResult<Vec<_>>>()?;
        let (callee, arguments, provided) = if let Value::Overloads(overloads) = &callee {
            self.bind_overload_arguments(program, overloads, &positional, &[])?
        } else {
            let (arguments, provided) =
                self.bind_call_arguments(program, &callee, positional, Vec::new())?;
            (callee, arguments, provided)
        };
        self.stack.push(callee);
        self.stack.extend(arguments);
        let count = self.stack.len() - base - 1;
        self.call(program, count, Some(provided))
    }

    /// Starts a call of a module-level name whose `count` positional
    /// arguments are on the stack, inserting the callee under them. It
    /// enters an exact closure call itself and reports whether it did;
    /// otherwise the caller finishes the call as `CallPositional`.
    #[inline(never)]
    pub(super) fn call_global(
        &mut self,
        program: &Program,
        id: GlobalNameId,
        count: usize,
        proven: bool,
    ) -> VmResult<bool> {
        let callee = self.global_value(program, id)?;
        let base = self.stack.len().checked_sub(count).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call has too few stack values".into(),
            )
        })?;
        let callee = match callee {
            Value::Closure(closure) => {
                match self.enter_positional_closure(closure, base, count, proven)? {
                    None => {
                        #[cfg(feature = "metrics")]
                        self.record_exact_positional_closure_call();
                        return Ok(true);
                    }
                    Some(closure) => Value::Closure(closure),
                }
            }
            callee => callee,
        };
        // Swapping the callee down under a call's few arguments is cheaper
        // than `Vec::insert`'s `memmove`.
        self.stack.push(callee);
        for index in (base..self.stack.len() - 1).rev() {
            self.stack.swap(index, index + 1);
        }
        Ok(false)
    }

    /// Reports whether a positional call's callee is a native function, looking
    /// through a live binding without cloning it.
    ///
    /// Natives take positional arguments as-is, so such a call can skip the
    /// closure probe and generic argument binding. Anything else, including a
    /// malformed stack or an uninitialized binding, keeps the general path and
    /// its checked errors.
    pub(super) fn positional_callee_is_native(&self, count: usize) -> bool {
        let Some(callee) = count
            .checked_add(1)
            .and_then(|required| self.stack.len().checked_sub(required))
            .and_then(|base| self.stack.get(base))
        else {
            return false;
        };
        let is_native =
            |value: &Value| matches!(value, Value::Native(_) | Value::DeclaredNative { .. });
        match callee {
            Value::Binding { cell, .. } => is_native(&cell.borrow()),
            value => is_native(value),
        }
    }

    /// Starts an exact positional closure call without constructing generic
    /// argument-binding intermediates or a temporary argument vector.
    ///
    /// A selected call still verifies the identity against the current live
    /// callee value before this path can run.
    pub(super) fn call_positional_closure(
        &mut self,
        _program: &Program,
        count: usize,
        selected: Option<&CallableIdentity>,
        proven: bool,
    ) -> VmResult<bool> {
        let required = count.checked_add(1).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call argument count is too large".into(),
            )
        })?;
        let base = self.stack.len().checked_sub(required).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call has too few stack values".into(),
            )
        })?;
        let callee = self.stack[base]
            .resolve_in(self)
            .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))?;
        let callee = match callee {
            Value::Overloads(overloads) => selected.and_then(|selected| {
                overloads.iter().find_map(|candidate| {
                    let candidate = candidate.resolve_in(self).ok()?;
                    self.has_callable_identity(&candidate, selected)
                        .then_some(candidate)
                })
            }),
            candidate => match selected {
                None => Some(candidate),
                Some(selected) => self
                    .has_callable_identity(&candidate, selected)
                    .then_some(candidate),
            },
        };
        let Some(Value::Closure(closure)) = callee else {
            return Ok(false);
        };
        Ok(self
            .enter_positional_closure(closure, base, count, proven)?
            .is_none())
    }

    /// Enters `closure` with the `count` arguments at the top of the stack as
    /// its locals, discarding the stack from `stack_base` when it returns.
    /// It hands the closure back when the call needs generic argument
    /// binding instead. Both callers are out of line, so inlining it into each
    /// keeps an exact call to one function call.
    #[allow(clippy::inline_always)]
    #[inline(always)]
    pub(super) fn enter_positional_closure(
        &mut self,
        closure: crate::sync::Code<Closure>,
        stack_base: usize,
        count: usize,
        proven: bool,
    ) -> VmResult<Option<crate::sync::Code<Closure>>> {
        let arguments = self.stack.len() - count;
        // Arguments move from the stack into the callee's locals. A live
        // module binding must be resolved first, which the general path does.
        if self.stack[arguments..]
            .iter()
            .any(|value| matches!(value, Value::Binding { .. }))
        {
            return Ok(Some(closure));
        }
        let frame_program = &closure.program;
        // A proven call starts past the entry checks, where the chunk marks
        // they end, as a full `recur` does.
        let mut entry = 0;
        let local_count = {
            let chunk = frame_program.chunk(closure.chunk).ok_or_else(|| {
                self.error_at(
                    RuntimeErrorKind::InvalidBytecode,
                    "closure references missing chunk".into(),
                )
            })?;
            // A call across fork domains to a closure with captures takes
            // the general path, which checks that none is a `var`. One
            // without captures, such as every module function a fork calls,
            // has nothing to check.
            #[cfg(feature = "concurrency")]
            let other_domain = closure.domain != self.domain && !closure.captures.is_empty();
            #[cfg(not(feature = "concurrency"))]
            let other_domain = false;
            if !(chunk.fewest_positional()..=chunk.arity).contains(&count)
                || !chunk.binds_full_positional_calls
                || other_domain
            {
                return Ok(Some(closure));
            }
            // The parameters left out have plain defaults, which the call
            // supplies itself.
            for slot in count..chunk.arity {
                self.stack.push(chunk.plain_default(slot));
            }
            // The parameters left out have their defaults by now, which the
            // checker has proven of their types.
            if proven {
                entry = chunk.recur_entry;
                // The interpreter counts an entry at the first instruction
                // for the native tier; one past the checks counts here, and
                // starts at the first instruction once there is native code
                // to run.
                #[cfg(feature = "native-hooks")]
                if entry != 0
                    && chunk.native.compiled().is_none()
                    && chunk.native.tick(frame_program, closure.chunk).is_some()
                {
                    entry = 0;
                }
            }
            if chunk.locals < chunk.arity {
                return Err(self.error_at(
                    RuntimeErrorKind::InvalidBytecode,
                    format!(
                        "function `{}` has {} local slots for {} parameters",
                        chunk.name, chunk.locals, chunk.arity
                    ),
                ));
            }
            chunk.locals
        };
        #[cfg(feature = "native-hooks")]
        let Some(closure) =
            self.enter_native_call(closure, stack_base, arguments, None, entry != 0)?
        else {
            return Ok(None);
        };
        let count = self.stack.len() - arguments;
        let (mut locals, reused) = self.take_frame_locals(Vec::new(), local_count);
        for (local, value) in locals.iter_mut().zip(self.stack.drain(arguments..)) {
            *local = LocalSlot::Direct(value);
        }
        self.record_frame_locals(locals.capacity(), count, reused);
        self.record_exact_positional_stack_local_initialization(count);
        #[cfg(feature = "metrics")]
        self.record_frame(local_count);
        self.push_frame(Frame {
            closure,
            call_span: self.frame_call_span(),
            ip: entry,
            stack_base,
            locals,
            provided: ProvidedArguments::All,
            scope_depth: 1,
            scopes: Vec::new(),
            cleanup: None,
            #[cfg(feature = "native-hooks")]
            recur_checked: false,
        });
        Ok(None)
    }

    pub(super) fn pipeline_call(
        &mut self,
        program: &Program,
        kinds: &[CallArgumentKind],
        selected: Option<&CallableIdentity>,
    ) -> VmResult<()> {
        let required = kinds.len().checked_add(2).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "pipeline argument count is too large".into(),
            )
        })?;
        let base = self.stack.len().checked_sub(required).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "pipeline has too few stack values".into(),
            )
        })?;
        // `value /> callee(arguments)` calls `callee(value, arguments)`: put
        // the callee first and the piped value becomes its first argument.
        self.stack.swap(base, base + 1);
        let count = kinds.len() + 1;
        if kinds
            .iter()
            .all(|kind| matches!(kind, CallArgumentKind::Positional))
        {
            // Calls `call_positional`'s parts directly: a second caller of
            // the dispatch loop's own call path changed its code layout and
            // slowed ordinary calls.
            if selected.is_none() && self.positional_callee_is_native(count) {
                return self.call(program, count, None);
            }
            if self.call_positional_closure(program, count, selected, false)? {
                return Ok(());
            }
        }
        let mut all_kinds = Vec::with_capacity(kinds.len() + 1);
        all_kinds.push(CallArgumentKind::Positional);
        all_kinds.extend_from_slice(kinds);
        self.call_spread(program, &all_kinds, selected)
    }

    pub(super) fn expand_call_arguments(
        &self,
        values: Vec<Value>,
        kinds: &[CallArgumentKind],
    ) -> VmResult<ExpandedCallArguments> {
        let mut positional = Vec::new();
        let mut named = Vec::new();
        for (value, kind) in values.into_iter().zip(kinds) {
            let value = value
                .into_resolved_in(self)
                .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))?;
            match kind {
                CallArgumentKind::Positional => positional.push(value),
                CallArgumentKind::Spread => {
                    let Value::List(values) = value else {
                        return Err(self.error_at(
                            RuntimeErrorKind::Type,
                            "call spread expects a list".into(),
                        ));
                    };
                    positional.extend(values.iter().cloned());
                }
                CallArgumentKind::Named(name) => named.push((name.clone(), value)),
            }
        }
        Ok((positional, named))
    }

    pub(super) fn call_builtin(
        &mut self,
        builtin: Builtin,
        program: &Program,
        arguments: &[Value],
        span: Option<SourceSpan>,
    ) -> VmResult<Value> {
        match builtin {
            Builtin::Cfg => {
                let configuration = self.configuration(span.clone())?;
                if arguments.len() != 2 {
                    return Err(self.error(
                        RuntimeErrorKind::Arity,
                        format!("`cfg` expects 2 arguments, got {}", arguments.len()),
                        span,
                    ));
                }
                let Value::Str(key) = &arguments[0] else {
                    return Err(self.error(
                        RuntimeErrorKind::Type,
                        format!("cfg key expects str, got {}", arguments[0].type_name()),
                        span,
                    ));
                };
                let key = if key.contains('.') || program.module_name().is_empty() {
                    key.to_string()
                } else {
                    format!("{}.{}", program.module_name(), key)
                };
                // A fork asks its spawner's host, so its fallback crosses.
                #[cfg(feature = "concurrency")]
                if self.fork_context().is_some() {
                    self.check_sendable(&arguments[1], "a `cfg` fallback in a fork")?;
                }
                let value = configuration.resolve(&key, &arguments[1]);
                if value.contains_non_finite_number() {
                    return Err(self.error(
                        RuntimeErrorKind::Type,
                        "configuration produced a non-finite number".into(),
                        span,
                    ));
                }
                Ok(value)
            }
            Builtin::Int => {
                if arguments.len() != 1 {
                    return Err(self.error(
                        RuntimeErrorKind::Arity,
                        format!("`int` expects 1 argument, got {}", arguments.len()),
                        span,
                    ));
                }
                match arguments[0] {
                    Value::Int(value) => Ok(Value::Int(value)),
                    Value::Float(value) => {
                        if let Some(value) = float_to_int(value) {
                            return Ok(Value::Int(value));
                        }
                        Err(self.error(
                            RuntimeErrorKind::Type,
                            "`int` argument is outside the supported integer range".into(),
                            span,
                        ))
                    }
                    ref value => Err(self.error(
                        RuntimeErrorKind::Type,
                        format!("`int` expects num, got {}", value.type_name()),
                        span,
                    )),
                }
            }
            Builtin::Stacktrace => {
                if arguments.len() != 1 {
                    return Err(self.error(
                        RuntimeErrorKind::Arity,
                        format!("`stacktrace` expects 1 argument, got {}", arguments.len()),
                        span,
                    ));
                }
                let active = self.active_error().ok_or_else(|| {
                    self.error(
                        RuntimeErrorKind::InvalidCall,
                        "`stacktrace` is only valid while handling an active error".into(),
                        span.clone(),
                    )
                })?;
                if arguments[0] != Self::error_value(active.clone()) {
                    return Err(self.error(
                        RuntimeErrorKind::InvalidCall,
                        "`stacktrace` expects the active error".into(),
                        span,
                    ));
                }
                Ok(Value::string(render_stacktrace(&active)))
            }
            Builtin::Describe => self.describe(arguments, span),
            Builtin::Error => self.error_value_of(arguments, span),
            Builtin::ImportInterface => self.interface_import(program, arguments, span),
            Builtin::As => match arguments {
                [value] => Ok(value.clone()),
                _ => Err(self.error(
                    RuntimeErrorKind::Arity,
                    format!("`as` converts one value, got {}", arguments.len()),
                    span,
                )),
            },
        }
    }

    pub(crate) fn invoke_native(
        &mut self,
        function: &NativeFunction,
        arguments: &[Value],
        resource_signature: Option<&ForeignResourceSignature>,
        span: Option<&SourceSpan>,
    ) -> VmResult<Value> {
        #[cfg(feature = "concurrency")]
        if self.view.is_some() {
            self.check_fork_native(function)?;
        }
        if let Some(signature) = resource_signature {
            self.validate_foreign_resource_arguments(function, signature, arguments, span)?;
        }
        let invocation = self.start_native(function, arguments, resource_signature);
        self.settle_native(function, invocation, resource_signature, span)
    }

    /// Calls `function` with `arguments`, which [`Vm::settle_native`] then
    /// makes a result or an error of.
    pub(crate) fn start_native(
        &mut self,
        function: &NativeFunction,
        arguments: &[Value],
        signature: Option<&ForeignResourceSignature>,
    ) -> NativeInvocation {
        #[cfg(feature = "concurrency")]
        let domain = self.domain;
        #[cfg(not(feature = "concurrency"))]
        let domain = 0;
        let sends = signature.map_or(&[][..], ForeignResourceSignature::send_types);
        let boundary = if function.waits() {
            super::profile::Boundary::Wait
        } else {
            super::profile::Boundary::Foreign
        };
        let watch = self.profile_watch();
        let invocation = function.invoke(arguments, domain, sends);
        self.profile_done(watch, boundary, || function.qualified_name());
        // A producer minted from a channel argument needs progress wakeups,
        // as a native-created channel result does.
        for argument in arguments {
            if let Value::Sink(channel) | Value::Source(channel) = argument
                && channel.has_native_producer()
            {
                self.progress.track_native_channel(channel);
            }
        }
        invocation
    }

    /// Watches a channel a native returned that a native producer feeds,
    /// for progress wakeups.
    pub(crate) fn track_native_result(&mut self, value: &Value) {
        if let Value::Sink(channel) | Value::Source(channel) = value
            && channel.has_native_producer()
        {
            self.progress.track_native_channel(channel);
        }
    }

    /// What a call of `function` gave: its result, or the error it reports.
    pub(crate) fn settle_native(
        &mut self,
        function: &NativeFunction,
        invocation: NativeInvocation,
        resource_signature: Option<&ForeignResourceSignature>,
        span: Option<&SourceSpan>,
    ) -> VmResult<Value> {
        match invocation {
            NativeInvocation::Result(value, resources) => {
                self.native_resources.register(resources);
                if let Some(signature) = resource_signature {
                    self.validate_foreign_resource_result(function, signature, &value, span)?;
                }
                self.track_native_result(&value);
                Ok(value)
            }
            NativeInvocation::NonFinite(resources) => {
                self.native_resources.register(resources);
                Err(self.error(
                    RuntimeErrorKind::NativeContract,
                    format!(
                        "native `{}` returned a non-finite number",
                        function.qualified_name()
                    ),
                    self.owned_span(span),
                ))
            }
            NativeInvocation::Error(error, resources) => {
                self.native_resources.register(resources);
                let (code, message, data) = error.into_parts();
                let mut error = self.error(
                    RuntimeErrorKind::Native,
                    format!("native `{}`: {message}", function.qualified_name()),
                    self.owned_span(span),
                );
                error.native = Some(Box::new(NativeErrorDetails { code, data }));
                Err(error)
            }
            NativeInvocation::ContractViolation(message) => Err(self.error(
                RuntimeErrorKind::NativeContract,
                message,
                self.owned_span(span),
            )),
        }
    }

    /// Places a builtin's named arguments at their parameters' positions.
    /// Builtins take no gaps: every parameter before the last one given must
    /// be given.
    /// `Error(msg, type, code, data, cause)`: the standard error, a map of the
    /// five keys; a parameter left out takes its default.
    fn error_value_of(&self, arguments: &[Value], span: Option<SourceSpan>) -> VmResult<Value> {
        let names = Builtin::Error.parameter_names();
        if arguments.is_empty() || arguments.len() > names.len() {
            return Err(self.error(
                RuntimeErrorKind::Arity,
                format!(
                    "`Error` expects 1 to {} arguments, got {}",
                    names.len(),
                    arguments.len()
                ),
                span,
            ));
        }
        let mut values = Vec::with_capacity(names.len());
        for (index, name) in names.iter().enumerate() {
            let value = arguments
                .get(index)
                .cloned()
                .or_else(|| Builtin::Error.default_argument(index))
                .unwrap_or(Value::Nil);
            // `msg` and `type` are text; the other three hold any value.
            if index < 2 && !matches!(value, Value::Str(_)) {
                return Err(self.error(
                    RuntimeErrorKind::Type,
                    format!(
                        "`Error` expects `{name}` to be str, got {}",
                        value.type_name()
                    ),
                    span,
                ));
            }
            values.push(value);
        }
        let [msg, error_type, code, data, cause] = <[Value; 5]>::try_from(values)
            .unwrap_or_else(|_| unreachable!("`Error` has five parameters"));
        Ok(Value::map(vec![
            (Value::string("type"), error_type),
            (Value::string("msg"), msg),
            (Value::string("code"), code),
            (Value::string("data"), data),
            (Value::string("cause"), cause),
        ]))
    }

    pub(super) fn bind_builtin_arguments(
        &self,
        builtin: Builtin,
        positional: Vec<Value>,
        named: Vec<(String, Value)>,
    ) -> VmResult<(Vec<Value>, Vec<bool>)> {
        let parameters = builtin.parameter_names();
        let mut bound = positional.into_iter().map(Some).collect::<Vec<_>>();
        for (name, value) in named {
            let slot = parameters
                .iter()
                .position(|parameter| *parameter == name)
                .ok_or_else(|| {
                    self.error_at(
                        RuntimeErrorKind::Name,
                        format!("unknown parameter `{name}`"),
                    )
                })?;
            if bound.len() <= slot {
                bound.resize_with(slot + 1, || None);
            }
            if bound[slot].is_some() {
                return Err(self.error_at(
                    RuntimeErrorKind::Arity,
                    format!("parameter `{name}` was assigned more than once"),
                ));
            }
            bound[slot] = Some(value);
        }
        let arguments = bound
            .into_iter()
            .enumerate()
            .map(|(slot, value)| {
                value
                    .or_else(|| {
                        (slot >= builtin.required_parameters())
                            .then(|| builtin.default_argument(slot))
                            .flatten()
                    })
                    .ok_or_else(|| {
                        self.error_at(
                            RuntimeErrorKind::Arity,
                            format!("missing argument for parameter `{}`", parameters[slot]),
                        )
                    })
            })
            .collect::<VmResult<Vec<_>>>()?;
        let provided = vec![true; arguments.len()];
        Ok((arguments, provided))
    }

    pub(super) fn bind_call_arguments(
        &self,
        _program: &Program,
        callee: &Value,
        mut positional: Vec<Value>,
        named: Vec<(String, Value)>,
    ) -> VmResult<(Vec<Value>, Vec<bool>)> {
        if let Value::Builtin(builtin) = callee
            && !named.is_empty()
        {
            return self.bind_builtin_arguments(*builtin, positional, named);
        }
        let Value::Closure(closure) = callee else {
            if named.is_empty() {
                return Ok((positional.clone(), vec![true; positional.len()]));
            }
            return Err(self.error_at(
                RuntimeErrorKind::Arity,
                "native functions do not accept named arguments".into(),
            ));
        };
        let closure_program = &*closure.program;
        let chunk = closure_program.chunk(closure.chunk).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "closure references missing chunk".into(),
            )
        })?;
        if chunk.parameters.is_empty() {
            if chunk.arity != 0 {
                return Ok((positional.clone(), vec![true; positional.len()]));
            }
            if positional.is_empty() && named.is_empty() {
                return Ok((Vec::new(), Vec::new()));
            }
            return Err(self.error_at(
                RuntimeErrorKind::Arity,
                format!("`{}` expects no arguments", chunk.name),
            ));
        }
        let variadic = chunk
            .parameters
            .last()
            .filter(|parameter| parameter.variadic);
        let fixed = chunk.parameters.len() - usize::from(variadic.is_some());
        if positional.len() > chunk.parameters.len() && variadic.is_none() {
            return Err(self.error_at(
                RuntimeErrorKind::Arity,
                format!("`{}` received too many positional arguments", chunk.name),
            ));
        }
        let rest = positional.split_off(fixed.min(positional.len()));
        let mut bound = positional.into_iter().map(Some).collect::<Vec<_>>();
        bound.resize_with(chunk.parameters.len(), || None);
        for (name, value) in named {
            let slot = chunk
                .parameters
                .iter()
                .position(|parameter| parameter.name == name)
                .ok_or_else(|| {
                    self.error_at(
                        RuntimeErrorKind::Name,
                        format!("unknown parameter `{name}`"),
                    )
                })?;
            if bound[slot].is_some() {
                return Err(self.error_at(
                    RuntimeErrorKind::Arity,
                    format!("parameter `{name}` was assigned more than once"),
                ));
            }
            if chunk.parameters[slot].variadic && !matches!(value, Value::List(_)) {
                return Err(self.error_at(
                    RuntimeErrorKind::Type,
                    format!("variadic parameter `{name}` expects a list"),
                ));
            }
            bound[slot] = Some(value);
        }
        if variadic.is_some() && bound[fixed].is_none() {
            bound[fixed] = Some(Value::List(List::from_values(rest)));
        }
        let provided = bound.iter().map(Option::is_some).collect::<Vec<_>>();
        let values = bound
            .into_iter()
            .enumerate()
            .map(|(slot, value)| {
                value
                    .or_else(|| chunk.parameters[slot].has_default.then_some(Value::Nil))
                    .ok_or_else(|| {
                        self.error_at(
                            RuntimeErrorKind::Arity,
                            format!(
                                "missing required parameter `{}`",
                                chunk.parameters[slot].name
                            ),
                        )
                    })
            })
            .collect::<VmResult<Vec<_>>>()?;
        Ok((values, provided))
    }

    pub(super) fn bind_overload_arguments(
        &self,
        program: &Program,
        overloads: &[Value],
        positional: &[Value],
        named: &[NamedArgument],
    ) -> VmResult<(Value, Vec<Value>, Vec<bool>)> {
        let mut error = None;
        // The first member whose parameters accept the arguments by kind, or
        // else the first that binds them, whose entry check then fails.
        let mut first_bound = None;
        for callee in overloads {
            let callee = callee
                .resolve_in(self)
                .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))?;
            match self.bind_call_arguments(program, &callee, positional.to_vec(), named.to_vec()) {
                Ok((arguments, provided)) => {
                    if parameters_accept(&callee, &arguments, &provided) {
                        return Ok((callee, arguments, provided));
                    }
                    first_bound.get_or_insert((callee, arguments, provided));
                }
                Err(next) => error = Some(next),
            }
        }
        if let Some(bound) = first_bound {
            return Ok(bound);
        }
        Err(error.unwrap_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidCall,
                "overload set is empty".into(),
            )
        }))
    }

    pub(super) fn bind_selected_overload_arguments(
        &self,
        program: &Program,
        overloads: &[Value],
        selected: &CallableIdentity,
        positional: &[Value],
        named: &[NamedArgument],
    ) -> VmResult<(Value, Vec<Value>, Vec<bool>)> {
        for callee in overloads {
            let callee = callee
                .resolve_in(self)
                .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))?;
            if !self.has_callable_identity(&callee, selected) {
                continue;
            }
            let (arguments, provided) =
                self.bind_call_arguments(program, &callee, positional.to_vec(), named.to_vec())?;
            return Ok((callee, arguments, provided));
        }
        Err(self.error_at(
            RuntimeErrorKind::InvalidCall,
            "selected callable signature is no longer present in the live binding".into(),
        ))
    }

    pub(super) fn frame_provided(&self, provided: Option<Vec<bool>>) -> ProvidedArguments {
        let Some(provided) = provided else {
            return ProvidedArguments::All;
        };
        self.record_provided_argument_bitmap(provided.capacity());
        ProvidedArguments::Bitmap(provided)
    }

    pub(crate) fn provided_bitmap(&self, provided: Vec<bool>) -> ProvidedArguments {
        self.record_provided_argument_bitmap(provided.capacity());
        ProvidedArguments::Bitmap(provided)
    }
}
