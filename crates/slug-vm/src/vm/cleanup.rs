use alloc::{boxed::Box, vec::Vec};
use core::mem;

use crate::{DeferMode, Program, Value};

use super::frames::{Frame, LocalSlot, ProvidedArguments};
use super::{RuntimeError, RuntimeErrorKind, Vm, VmResult};

#[derive(Clone)]
pub(super) struct Deferred {
    pub(super) action: Value,
    pub(super) mode: DeferMode,
}

pub(super) enum Cleanup {
    Actions {
        actions: Vec<Deferred>,
        success: bool,
        frame_depth: usize,
    },
    Return(Value),
    Recover {
        value: Value,
        frame_depth: usize,
    },
    Resume,
    Recur {
        arguments: Vec<Value>,
        provided: Vec<bool>,
    },
    Error(RuntimeError),
    /// What lies below was queued before a deferred action was called, which
    /// runs in the frame at `frame_depth`. Nothing the action does touches it,
    /// except an error that leaves the action.
    Boundary {
        frame_depth: usize,
    },
}

/// A frame's `scope_depth` and `scopes` for the scopes native code left:
/// no list of scopes when nothing is deferred, as the interpreter keeps
/// a frame until its first `defer`, unless `unwinding`.
#[cfg(feature = "native-hooks")]
pub(super) fn native_scopes(
    scopes: crate::tiering::NativeScopes,
    unwinding: bool,
) -> (u32, Vec<Vec<Deferred>>) {
    let crate::tiering::NativeScopes { depth, deferred } = scopes;
    let depth = depth.max(1);
    // A frame left while its deferred actions run has a list for each
    // scope, which the cleanup it queues takes.
    if deferred.is_empty() && !unwinding {
        return (depth, Vec::new());
    }
    let mut lists: Vec<Vec<Deferred>> = (0..depth).map(|_| Vec::new()).collect();
    for crate::tiering::NativeDeferred {
        action,
        mode,
        depth: scope,
    } in deferred
    {
        let index = (scope.clamp(1, depth) - 1) as usize;
        lists[index].push(Deferred { action, mode });
    }
    (depth, lists)
}

impl Vm {
    pub(super) fn begin_return(&mut self, value: Value) -> VmResult<Option<Value>> {
        self.queue_return(value)?;
        self.drive_cleanup()
    }

    /// Queues the cleanup of the active frame's return of `value`, as
    /// [`Self::begin_return`] runs it.
    pub(super) fn queue_return(&mut self, value: Value) -> VmResult<()> {
        let frame_depth = self.frames.len().checked_sub(1).ok_or_else(|| {
            self.error(
                RuntimeErrorKind::InvalidBytecode,
                "return cleanup has no frame".into(),
                None,
            )
        })?;
        // An ordinary function returning while cleanup is in progress, at any
        // depth below a deferred action, resumes its caller. Without the
        // marker the cleanup loop would go on to drive the enclosing cleanup.
        let resumes_caller = !self
            .frames
            .last()
            .expect("frame was checked")
            .cleanup_action
            && !self.cleanup.is_empty();
        let frame = self.frames.last_mut().expect("frame was checked");
        let scopes = mem::take(&mut frame.scopes);
        let cleanup_recovers = frame.cleanup_action && frame.cleanup_recovers;
        let cleanup_owner_depth = frame.cleanup_owner_depth;
        if cleanup_recovers && cleanup_owner_depth.is_none() {
            return Err(self.error(
                RuntimeErrorKind::InvalidBytecode,
                "error cleanup has no owning frame".into(),
                None,
            ));
        }
        if resumes_caller {
            self.cleanup.push(Cleanup::Resume);
        }
        self.cleanup.push(if cleanup_recovers {
            Cleanup::Recover {
                value,
                frame_depth: cleanup_owner_depth.unwrap_or_default(),
            }
        } else {
            Cleanup::Return(value)
        });
        self.cleanup
            .extend(scopes.into_iter().map(|actions| Cleanup::Actions {
                actions,
                success: true,
                frame_depth,
            }));
        Ok(())
    }

    /// Returns to the caller directly when no cleanup can observe the
    /// return: no defer scope, no cleanup in progress, and not a cleanup
    /// action. Hands the value back when the cleanup queue must settle it.
    pub(super) fn return_without_cleanup(&mut self, value: Value) -> Result<(), Value> {
        let plain = self.cleanup.is_empty()
            && self.frames.len() > 1
            && self
                .frames
                .last()
                .is_some_and(|frame| frame.scopes.is_empty() && !frame.cleanup_action);
        if !plain {
            return Err(value);
        }
        let frame = self.pop_frame().expect("caller frame was checked");
        self.stack.truncate(frame.stack_base);
        self.recycle_frame_locals(frame.locals);
        self.stack.push(value);
        Ok(())
    }

    pub(super) fn recur(
        &mut self,
        program: &Program,
        kinds: &[crate::CallArgumentKind],
    ) -> VmResult<()> {
        let (arguments, provided) = self.recur_arguments(program, kinds)?;
        self.restart_recur(arguments, provided, program)
    }

    /// Pops and binds a `recur`'s arguments, whose kinds are `kinds`.
    fn recur_arguments(
        &mut self,
        program: &Program,
        kinds: &[crate::CallArgumentKind],
    ) -> VmResult<(Vec<Value>, Option<Vec<bool>>)> {
        let values = self.pop_values(kinds.len())?;
        let (positional, named) = self.expand_call_arguments(values, kinds)?;
        let closure = self
            .frames
            .last()
            .map(|frame| crate::Value::Closure(frame.closure.clone()))
            .ok_or_else(|| {
                self.error_at(
                    RuntimeErrorKind::InvalidBytecode,
                    "no active call frame".into(),
                )
            })?;
        let (arguments, provided) =
            self.bind_call_arguments(program, &closure, positional, named)?;
        Ok((arguments, Some(provided)))
    }

    pub(super) fn recur_positional(&mut self, program: &Program, count: usize) -> VmResult<()> {
        if self.restart_exact_recur_in_place(program, count) {
            return Ok(());
        }
        let (arguments, provided) = self.recur_positional_arguments(program, count)?;
        self.restart_recur(arguments, provided, program)
    }

    /// Pops and binds a positional `recur`'s `count` arguments.
    fn recur_positional_arguments(
        &mut self,
        program: &Program,
        count: usize,
    ) -> VmResult<(Vec<Value>, Option<Vec<bool>>)> {
        let values = self.pop_values(count)?;
        let closure = self
            .frames
            .last()
            .map(|frame| crate::Value::Closure(frame.closure.clone()))
            .ok_or_else(|| {
                self.error_at(
                    RuntimeErrorKind::InvalidBytecode,
                    "no active call frame".into(),
                )
            })?;
        let exact = {
            let chunk = self.current_chunk(program)?;
            chunk.arity == count && chunk.binds_full_positional_calls
        };
        if exact {
            #[cfg(feature = "metrics")]
            self.record_exact_positional_recur_restart();
            return Ok((values, None));
        }
        #[cfg(feature = "metrics")]
        self.record_generic_recur_argument_binding();
        let (arguments, provided) =
            self.bind_call_arguments(program, &closure, values, Vec::new())?;
        Ok((arguments, Some(provided)))
    }

    /// Restarts an exact positional `recur` by moving its stack arguments
    /// straight into the frame's direct locals. Returns `false`, leaving all
    /// state untouched, when a captured local, a nested defer scope, an
    /// unresolved binding, or a malformed frame needs the general path.
    fn restart_exact_recur_in_place(&mut self, program: &Program, count: usize) -> bool {
        let Some(frame) = self.frames.last_mut() else {
            return false;
        };
        let Some(chunk) = program.chunk(frame.closure.chunk) else {
            return false;
        };
        let Some(base) = self.stack.len().checked_sub(count) else {
            return false;
        };
        if chunk.arity != count
            || !chunk.binds_full_positional_calls
            || frame.locals.len() != chunk.locals
            || chunk.locals < count
            || frame.scopes.len() > 1
            || base < frame.stack_base
            || frame
                .locals
                .iter()
                .any(|local| matches!(local, LocalSlot::Captured(_)))
            || self.stack[base..]
                .iter()
                .any(|value| matches!(value, Value::Binding { .. }))
        {
            return false;
        }
        let mut arguments = self.stack.drain(base..);
        for local in &mut frame.locals {
            *local = LocalSlot::Direct(arguments.next().unwrap_or(Value::Nil));
        }
        drop(arguments);
        self.stack.truncate(frame.stack_base);
        frame.scope_depth = 1;
        frame.provided = ProvidedArguments::All;
        frame.ip = 0;
        #[cfg(feature = "metrics")]
        self.record_exact_positional_recur_restart();
        self.record_local_argument_writes(count);
        self.record_recur_local_vector(true);
        true
    }

    fn restart_recur(
        &mut self,
        arguments: Vec<Value>,
        provided: Option<Vec<bool>>,
        program: &Program,
    ) -> VmResult<()> {
        let arity = self.current_chunk(program)?.arity;
        let (_, local_count, stack_base) = self
            .frames
            .last()
            .map(|frame| (frame.closure.chunk, frame.locals.len(), frame.stack_base))
            .ok_or_else(|| {
                self.error_at(
                    RuntimeErrorKind::InvalidBytecode,
                    "no active call frame".into(),
                )
            })?;
        if local_count < arity {
            return Err(self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                format!("active function has {local_count} local slots for {arity} parameters"),
            ));
        }
        let nested_scopes = {
            let frame = self.frames.last_mut().expect("active frame was checked");
            frame.scope_depth = 1;
            if frame.scopes.len() > 1 {
                frame.scopes.split_off(1)
            } else {
                Vec::new()
            }
        };
        if !nested_scopes.is_empty() {
            self.queue_recur(arguments, provided, arity, nested_scopes);
            self.drive_cleanup()?;
            return Ok(());
        }
        if let Some(provided) = provided {
            self.finish_recur(arguments, provided, local_count, stack_base);
        } else {
            self.finish_recur_positional(arguments, local_count, stack_base);
        }
        Ok(())
    }

    /// Queues a `recur` of the active frame that runs the actions of its
    /// `nested_scopes` first.
    fn queue_recur(
        &mut self,
        arguments: Vec<Value>,
        provided: Option<Vec<bool>>,
        arity: usize,
        nested_scopes: Vec<Vec<Deferred>>,
    ) {
        self.cleanup.push(Cleanup::Recur {
            arguments,
            provided: provided.unwrap_or_else(|| vec![true; arity]),
        });
        self.cleanup
            .extend(nested_scopes.into_iter().map(|actions| Cleanup::Actions {
                actions,
                success: true,
                frame_depth: self.frames.len() - 1,
            }));
    }

    /// Queues the cleanup of the instruction at the active frame's ip, a
    /// `Return`, `LeaveScope` or `recur` whose deferred actions native
    /// code was running when one of them left to the interpreter, without
    /// running it: the action's frame, pushed next, finishes it.
    #[cfg(feature = "native-hooks")]
    pub(super) fn queue_native_unwinding(&mut self) -> VmResult<()> {
        use crate::bytecode::PackedOpcode;
        let frame = self.frames.last().expect("an unwinding frame was pushed");
        let program = frame.closure.program.clone();
        let ip = frame.ip;
        let instruction = program
            .chunk(frame.closure.chunk)
            .and_then(|chunk| chunk.code.get(ip))
            .map(|instruction| (instruction.opcode, instruction.a));
        match instruction {
            Some((PackedOpcode::Return, _)) => {
                let value = self.pop()?;
                self.queue_return(value)
            }
            Some((PackedOpcode::LeaveScope, _)) => {
                self.frames.last_mut().expect("frame was checked").ip = ip + 1;
                self.queue_leave_scope();
                Ok(())
            }
            Some((opcode @ (PackedOpcode::Recur | PackedOpcode::RecurPositional), operand)) => {
                let (arguments, provided) = if opcode == PackedOpcode::Recur {
                    let kinds = self
                        .pooled_call_arguments(
                            &program,
                            crate::bytecode::CallArgumentsId::new(operand),
                        )?
                        .to_vec();
                    self.recur_arguments(&program, &kinds)?
                } else {
                    self.recur_positional_arguments(&program, operand as usize)?
                };
                let arity = self.current_chunk(&program)?.arity;
                let frame = self.frames.last_mut().expect("frame was checked");
                frame.scope_depth = 1;
                let nested_scopes = if frame.scopes.len() > 1 {
                    frame.scopes.split_off(1)
                } else {
                    Vec::new()
                };
                self.queue_recur(arguments, provided, arity, nested_scopes);
                Ok(())
            }
            _ => Err(self.error(
                RuntimeErrorKind::InvalidBytecode,
                "native code left cleanup at an instruction without any".into(),
                None,
            )),
        }
    }

    /// Marks where the cleanup of a deferred action left by native code
    /// starts, before its frame is pushed.
    #[cfg(feature = "native-hooks")]
    pub(super) fn queue_native_action(&mut self) {
        self.cleanup.push(Cleanup::Boundary {
            frame_depth: self.frames.len(),
        });
    }

    pub(super) fn finish_recur(
        &mut self,
        arguments: Vec<Value>,
        provided: Vec<bool>,
        local_count: usize,
        stack_base: usize,
    ) {
        let provided = self.provided_bitmap(provided);
        self.finish_recur_with_provided(arguments, provided, local_count, stack_base);
    }

    pub(super) fn finish_recur_positional(
        &mut self,
        arguments: Vec<Value>,
        local_count: usize,
        stack_base: usize,
    ) {
        self.finish_recur_with_provided(arguments, ProvidedArguments::All, local_count, stack_base);
    }

    fn finish_recur_with_provided(
        &mut self,
        arguments: Vec<Value>,
        provided: ProvidedArguments,
        local_count: usize,
        stack_base: usize,
    ) {
        self.stack.truncate(stack_base);
        let argument_count = arguments.len();
        let reusable = self.frames.last().is_some_and(|frame| {
            frame.locals.len() == local_count
                && frame
                    .locals
                    .iter()
                    .all(|local| matches!(local, LocalSlot::Direct(_)))
        });
        if reusable {
            // Captured locals are cells whose identity belongs to the prior
            // iteration, so only direct slots may be overwritten in place.
            let frame = self.frames.last_mut().expect("active frame was checked");
            let mut arguments = arguments.into_iter();
            for local in &mut frame.locals {
                *local = LocalSlot::Direct(arguments.next().unwrap_or(Value::Nil));
            }
            frame.provided = provided;
            frame.ip = 0;
            self.record_local_argument_writes(argument_count);
            self.record_recur_local_vector(true);
            return;
        }
        let (locals, reused) = self.take_frame_locals(arguments, local_count);
        self.record_frame_locals(locals.capacity(), argument_count, reused);
        self.record_recur_local_vector(false);
        let frame = self.frames.last_mut().expect("active frame was checked");
        frame.locals = locals;
        frame.provided = provided;
        frame.ip = 0;
    }

    /// Where the unwinding state of the code running now starts in the
    /// cleanup stack, above the last boundary at or below `frame_depth`, and
    /// the depth of the first frame it covers.
    fn cleanup_segment(&self, frame_depth: usize) -> (usize, usize) {
        self.cleanup
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, cleanup)| match cleanup {
                Cleanup::Boundary { frame_depth: depth } if *depth <= frame_depth => {
                    Some((index + 1, *depth))
                }
                _ => None,
            })
            .unwrap_or_default()
    }

    /// Starts unwinding for `error`. Inside a deferred action it unwinds the
    /// action's own frames first, leaving what the action interrupted: a
    /// handler there may recover the error before it leaves the action.
    pub(super) fn begin_error(&mut self, mut error: RuntimeError) {
        let (base, depth) = self.cleanup_segment(usize::MAX);
        let segment = self.cleanup.split_off(base);
        if let Some(Cleanup::Error(previous)) = segment.first() {
            let mut cause = &mut error.cause;
            while let Some(link) = cause {
                cause = &mut link.cause;
            }
            *cause = Some(Box::new(previous.clone()));
        }
        self.cleanup.push(Cleanup::Error(error));
        self.cleanup
            .extend(segment.into_iter().filter_map(|item| match item {
                Cleanup::Actions {
                    actions,
                    frame_depth,
                    ..
                } => Some(Cleanup::Actions {
                    actions,
                    success: false,
                    frame_depth,
                }),
                _ => None,
            }));
        for (frame_depth, frame) in self.frames.iter_mut().enumerate().skip(depth) {
            let scopes = mem::take(&mut frame.scopes);
            self.cleanup
                .extend(scopes.into_iter().map(|actions| Cleanup::Actions {
                    actions,
                    success: false,
                    frame_depth,
                }));
        }
    }

    pub(super) fn active_error(&self) -> Option<RuntimeError> {
        self.cleanup.iter().rev().find_map(|cleanup| match cleanup {
            Cleanup::Error(error) => Some(error.clone()),
            _ => None,
        })
    }

    /// Returns `value` from the frame at `frame_depth`, whose handler
    /// recovered the active error.
    pub(super) fn recover_from_error(
        &mut self,
        value: Value,
        frame_depth: usize,
    ) -> VmResult<Option<Value>> {
        // A cancelled task is not resumed: its handlers run, and the error
        // carries on.
        if self.unwinding.is_some_and(|floor| frame_depth < floor) {
            return self.drive_cleanup();
        }
        if self.frames.get(frame_depth).is_none() {
            return Err(self.error(
                RuntimeErrorKind::InvalidBytecode,
                "error cleanup has no owning frame".into(),
                None,
            ));
        }
        let (base, _) = self.cleanup_segment(frame_depth);
        let mut recovered = Vec::new();
        for cleanup in self.cleanup.drain(base..) {
            match cleanup {
                Cleanup::Actions {
                    frame_depth: depth,
                    actions,
                    ..
                } if depth < frame_depth => self.frames[depth].scopes.push(actions),
                Cleanup::Actions {
                    frame_depth: depth,
                    actions,
                    ..
                } if depth == frame_depth => recovered.push(actions),
                _ => {}
            }
        }
        self.frames.truncate(frame_depth + 1);
        self.frames_changed();
        let stack_base = self.frames[frame_depth].stack_base;
        self.stack.truncate(stack_base);
        self.frames[frame_depth].scopes = recovered;
        self.queue_return(value)?;
        self.drive_cleanup()
    }

    /// Removes the boundary under a deferred action that has finished.
    fn pop_boundary(&mut self) {
        if matches!(self.cleanup.last(), Some(Cleanup::Boundary { .. })) {
            self.cleanup.pop();
        }
    }

    /// Takes an `error` whose unwinding is done further: out of the deferred
    /// action it was raised in, which it takes over from what the action
    /// interrupted, or out of the execution.
    fn leave_unwinding(&mut self, error: RuntimeError) -> VmResult<()> {
        if let Some(&Cleanup::Boundary { frame_depth }) = self.cleanup.last() {
            self.cleanup.pop();
            if let Some(frame) = self.frames.get(frame_depth) {
                self.stack.truncate(frame.stack_base);
                self.frames.truncate(frame_depth);
                self.frames_changed();
            }
            self.begin_error(error);
            return Ok(());
        }
        self.frames.clear();
        self.frames_changed();
        self.stack.clear();
        Err(error)
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn drive_cleanup(&mut self) -> VmResult<Option<Value>> {
        loop {
            match self.cleanup.last_mut() {
                Some(Cleanup::Actions {
                    actions,
                    success,
                    frame_depth,
                }) => match actions.pop() {
                    Some(Deferred {
                        mode: DeferMode::Success,
                        ..
                    }) if !*success => {}
                    Some(Deferred {
                        mode: DeferMode::Error,
                        ..
                    }) if *success => {}
                    Some(Deferred { action, mode }) => {
                        let frame_depth = *frame_depth;
                        return self.call_cleanup(action, mode == DeferMode::Error, frame_depth);
                    }
                    None => {
                        self.cleanup.pop();
                    }
                },
                Some(Cleanup::Return(_)) => {
                    let Cleanup::Return(value) = self.cleanup.pop().expect("cleanup exists") else {
                        unreachable!();
                    };
                    let frame = self.pop_frame().ok_or_else(|| {
                        self.error(
                            RuntimeErrorKind::InvalidBytecode,
                            "return cleanup has no frame".into(),
                            None,
                        )
                    })?;
                    self.stack.truncate(frame.stack_base);
                    let cleanup_action = frame.cleanup_action;
                    self.recycle_frame_locals(frame.locals);
                    if cleanup_action {
                        continue;
                    }
                    if self.frames.is_empty() {
                        return Ok(Some(value));
                    }
                    self.stack.push(value);
                }
                Some(Cleanup::Recover { .. }) => {
                    let Cleanup::Recover { value, frame_depth } =
                        self.cleanup.pop().expect("cleanup exists")
                    else {
                        unreachable!();
                    };
                    let frame = self.pop_frame().ok_or_else(|| {
                        self.error(
                            RuntimeErrorKind::InvalidBytecode,
                            "recovery cleanup has no frame".into(),
                            None,
                        )
                    })?;
                    self.stack.truncate(frame.stack_base);
                    self.recycle_frame_locals(frame.locals);
                    self.pop_boundary();
                    return self.recover_from_error(value, frame_depth);
                }
                Some(Cleanup::Resume) => {
                    self.cleanup.pop();
                    return Ok(None);
                }
                Some(Cleanup::Recur { .. }) => {
                    let Cleanup::Recur {
                        arguments,
                        provided,
                    } = self.cleanup.pop().expect("cleanup exists")
                    else {
                        unreachable!();
                    };
                    let (local_count, stack_base) = self
                        .frames
                        .last()
                        .map(|frame| (frame.locals.len(), frame.stack_base))
                        .ok_or_else(|| {
                            self.error(
                                RuntimeErrorKind::InvalidBytecode,
                                "recur cleanup has no frame".into(),
                                None,
                            )
                        })?;
                    self.finish_recur(arguments, provided, local_count, stack_base);
                    return Ok(None);
                }
                Some(Cleanup::Error(_)) => {
                    let Cleanup::Error(error) = self.cleanup.pop().expect("cleanup exists") else {
                        unreachable!();
                    };
                    self.leave_unwinding(error)?;
                }
                Some(Cleanup::Boundary { .. }) => {
                    self.cleanup.pop();
                }
                None => return Ok(None),
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn call_cleanup(
        &mut self,
        action: Value,
        recovers_error: bool,
        frame_depth: usize,
    ) -> VmResult<Option<Value>> {
        match action {
            Value::Closure(closure) => {
                let frame_program = &closure.program;
                let chunk = frame_program.chunk(closure.chunk).ok_or_else(|| {
                    self.error(
                        RuntimeErrorKind::InvalidBytecode,
                        "cleanup closure references missing chunk".into(),
                        None,
                    )
                })?;
                let expected_arity = usize::from(recovers_error);
                if chunk.arity != expected_arity || chunk.locals < chunk.arity {
                    return Err(self.error(
                        RuntimeErrorKind::InvalidBytecode,
                        "cleanup action has an invalid arity".into(),
                        None,
                    ));
                }
                let local_count = chunk.locals;
                #[cfg(feature = "native-hooks")]
                let compiled = chunk.native.compiled().is_some();
                let arguments = if recovers_error {
                    let error = self
                        .active_error()
                        .expect("error cleanup has an active error");
                    vec![Self::error_value(error)]
                } else {
                    Vec::new()
                };
                #[cfg(feature = "concurrency")]
                if closure.domain != self.domain && self.refuses_fork_call(&closure) {
                    return Err(self.fork_call_error(&closure));
                }
                self.cleanup.push(Cleanup::Boundary {
                    frame_depth: self.frames.len(),
                });
                // A compiled action runs without an interpreter frame, as a
                // native function's does, unless it leaves to the
                // interpreter, which then continues in the frame it leaves.
                #[cfg(feature = "native-hooks")]
                let (closure, arguments) = if compiled {
                    let stack_base = self.stack.len();
                    let frames = self.frames.len();
                    self.stack.extend(arguments);
                    let cleanup = super::NativeCleanup {
                        recovers: recovers_error,
                        owner_depth: frame_depth,
                    };
                    match self.enter_native_call(
                        closure,
                        stack_base,
                        stack_base,
                        Some(cleanup),
                        false,
                    )? {
                        None if self.frames.len() > frames => return Ok(None),
                        None => {
                            let value = self.stack.pop().expect("native code returned a value");
                            self.pop_boundary();
                            return if recovers_error {
                                self.recover_from_error(value, frame_depth)
                            } else {
                                drop(value);
                                self.drive_cleanup()
                            };
                        }
                        // Declined, as when the thread needs attention.
                        Some(closure) => (closure, self.stack.drain(stack_base..).collect()),
                    }
                } else {
                    (closure, arguments)
                };
                #[cfg(feature = "metrics")]
                self.record_frame(local_count);
                let argument_count = arguments.len();
                let (locals, reused) = self.take_frame_locals(arguments, local_count);
                self.record_frame_locals(locals.capacity(), argument_count, reused);
                self.push_frame(Frame {
                    closure,
                    call_span: None,
                    ip: 0,
                    stack_base: self.stack.len(),
                    locals,
                    provided: ProvidedArguments::All,
                    scope_depth: 1,
                    scopes: Vec::new(),
                    cleanup_action: true,
                    cleanup_recovers: recovers_error,
                    cleanup_owner_depth: Some(frame_depth),
                    #[cfg(feature = "native-hooks")]
                    recur_checked: false,
                });
                Ok(None)
            }
            Value::Native(function) => {
                let arguments = if recovers_error {
                    let error = self
                        .active_error()
                        .expect("error cleanup has an active error");
                    vec![Self::error_value(error)]
                } else {
                    Vec::new()
                };
                let value = self.invoke_native(&function, &arguments, None, None)?;
                if recovers_error {
                    self.recover_from_error(value, frame_depth)
                } else {
                    self.drive_cleanup()
                }
            }
            Value::DeclaredNative {
                function,
                declaration,
                ..
            } => {
                let arguments = if recovers_error {
                    let error = self
                        .active_error()
                        .expect("error cleanup has an active error");
                    vec![Self::error_value(error)]
                } else {
                    Vec::new()
                };
                let value =
                    self.invoke_native(&function, &arguments, Some(&declaration.resources), None)?;
                if recovers_error {
                    self.recover_from_error(value, frame_depth)
                } else {
                    self.drive_cleanup()
                }
            }
            Value::Builtin(builtin) => {
                let arguments = if recovers_error {
                    let error = self
                        .active_error()
                        .expect("error cleanup has an active error");
                    vec![Self::error_value(error)]
                } else {
                    Vec::new()
                };
                let program = self.active_program()?;
                let value = self.call_builtin(builtin, &program, &arguments, None)?;
                if recovers_error {
                    self.recover_from_error(value, frame_depth)
                } else {
                    self.drive_cleanup()
                }
            }
            _ => unreachable!("defer validates callability"),
        }
    }
}
