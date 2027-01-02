//! The native tier's side of the VM: entering compiled code from the
//! interpreter, the hooks it reads globals and callees through, and the
//! operations its generated code calls.
//!
//! Native code runs a function without a VM frame of its own, so each
//! operation here takes the running closure, and reads its module through
//! that closure's own globals and slot cache, as the interpreter would with
//! the closure's frame on top. Each gives `None` wherever the interpreter
//! would do more than read: native code then leaves to the interpreter
//! before the instruction, which runs it and reports any error with its
//! trace.

#[cfg(feature = "native-hooks")]
use super::CleanupAction;
#[cfg(feature = "native-hooks")]
use super::NativeEntry;
use super::VmResult;
use super::error::RuntimeErrorKind;
use super::frames::{Frame, LocalSlot, ProvidedArguments};
use crate::bytecode::BinaryOperator;
use crate::value::Closure;
#[cfg(not(feature = "native-hooks"))]
use crate::value::module_binding;
#[cfg(not(feature = "native-hooks"))]
use core::mem;

use alloc::string::String;
use alloc::vec::Vec;

use crate::bytecode::{GlobalNameId, GlobalUpdate};
use crate::collections::{List, Map, is_map_key};
use crate::native::NativeInvocation;
use crate::tiering::{NativeCell, NativeFailure, NativeLocal};
use crate::value::{UNRESOLVED_GLOBAL, binding_cell};
use crate::{Capture, Constant, MatchPatternId, Op, Value};

use super::operations::{
    bit_not, construct_struct, copy_value, list_append, list_prepend, matches_pattern, negate,
    slice_value,
};
use super::updates::{copy_cannot_fail, update_cannot_fail};
use super::{Vm, read_binding};

/// Where an index read finds its collection.
#[doc(hidden)]
#[derive(Clone, Copy, Debug)]
pub enum NativeReadSource<'a> {
    /// A value native code holds.
    Value(&'a Value),
    /// The running closure's capture.
    Capture(usize),
    /// A module-level name, as the running closure reads it.
    Global(GlobalNameId),
}

/// The string `parts` and the values between them make, as `Interpolate`
/// writes it, unless the parts are missing or do not fit the values.
fn native_interpolate(parts: Option<&[String]>, operands: Vec<Value>) -> Result<Value, Vec<Value>> {
    let Some(parts) = parts else {
        return Err(operands);
    };
    if operands.len() != parts.len().saturating_sub(1) {
        return Err(operands);
    }
    let mut output = String::new();
    for (index, text) in parts.iter().enumerate() {
        output.push_str(text);
        if let Some(value) = operands.get(index) {
            output.push_str(&alloc::string::ToString::to_string(value));
        }
    }
    Ok(Value::string(output))
}

/// The function a builtin or typed native `callee` runs, and the typed
/// native's resource signature.
fn native_callable(
    callee: &Value,
) -> Option<(
    &crate::NativeFunction,
    Option<&crate::ForeignResourceSignature>,
)> {
    match callee {
        Value::Native(function) => Some((function, None)),
        Value::DeclaredNative {
            function,
            declaration,
        } => Some((function, Some(&declaration.resources))),
        _ => None,
    }
}

/// What a function declared to measure length returns for `value`, when it
/// is something with a length.
#[cfg(feature = "native-hooks")]
fn length_of(value: &Value) -> Option<i64> {
    let length = match value {
        Value::Str(text) => text.char_len(),
        Value::Bytes(bytes) => bytes.len(),
        Value::List(values) => values.len(),
        Value::Map(entries) => entries.view().len(),
        _ => return None,
    };
    i64::try_from(length).ok()
}

/// The slot of module-level name `name` in `closure`'s module: the one
/// its slot cache holds, or else the one its name has, which the cache
/// then holds, as the interpreter's read by name caches it. A write by
/// name does not, so code that only writes a variable would otherwise
/// never find its slot.
pub(super) fn native_slot(closure: &crate::value::Closure, name: GlobalNameId) -> Option<u32> {
    let cached = closure.global_slots.as_ref()?.get(name.index())?;
    let slot = cached.get();
    if slot != UNRESOLVED_GLOBAL {
        return Some(slot);
    }
    let slot = closure
        .globals
        .borrow()
        .slot(closure.program.global_name(name)?)?;
    cached.set(slot);
    Some(slot)
}

impl Vm {
    /// Whether [`Vm::native_operation`] runs `op`: what native code hands
    /// back to the VM, with its operands, rather than doing itself. The
    /// match there has an arm for each, which a test checks.
    #[doc(hidden)]
    #[must_use]
    pub fn has_native_operation(op: &Op) -> bool {
        matches!(
            op,
            Op::ListAppend
                | Op::ListPrepend
                | Op::GetSlice { .. }
                | Op::Map(_)
                | Op::Interpolate(_)
                | Op::Pack { .. }
                | Op::Struct(_)
                | Op::StructCopy(_)
                | Op::CopyGlobal { .. }
                | Op::UpdateCapture { .. }
                | Op::UpdateGlobal { .. }
                | Op::CopyGlobalUpdate { .. }
        )
    }

    /// Module-level name `name` as code in `caller` reads it: `None` when
    /// `caller` has not resolved the name yet or it is uninitialized, which
    /// the interpreter resolves or reports.
    #[doc(hidden)]
    #[must_use]
    pub fn native_global(&self, caller: &Value, name: GlobalNameId) -> Option<Value> {
        self.with_native_global(caller, name, Value::clone)
    }

    /// Calls `read` with module-level name `name` as code in `caller` reads
    /// it, in place where it can be, as `global_value` reads it otherwise.
    fn with_native_global<R>(
        &self,
        caller: &Value,
        name: GlobalNameId,
        read: impl FnOnce(&Value) -> R,
    ) -> Option<R> {
        let Value::Closure(closure) = caller else {
            return None;
        };
        let slot = native_slot(closure, name)?;
        let globals = closure.globals.borrow();
        match globals.value(slot) {
            Value::Binding { cell, name } => {
                // A task with its own view of the variables reads one
                // through it, as `global_value` does.
                #[cfg(feature = "concurrency")]
                if self.view.is_some()
                    && let Some(value) = self.viewed_binding(cell, name).ok()?
                {
                    return Some(read(&value));
                }
                #[cfg(not(feature = "concurrency"))]
                let _ = name;
                let value = cell.borrow();
                if matches!(*value, Value::Uninitialized) {
                    return None;
                }
                Some(read(&value))
            }
            value => Some(read(value)),
        }
    }

    /// Sets module variable `name` to a clone of `value`, as code in
    /// `caller` sets it, and returns whether it did. It does not when the
    /// task has its own view of the variables, which decides what a write
    /// means, or `caller` has not resolved the name.
    #[doc(hidden)]
    #[must_use]
    pub fn native_set_global(&self, caller: &Value, name: GlobalNameId, value: &Value) -> bool {
        #[cfg(feature = "concurrency")]
        if self.view.is_some() {
            return false;
        }
        let Value::Closure(closure) = caller else {
            return false;
        };
        let Some(slot) = native_slot(closure, name) else {
            return false;
        };
        let globals = closure.globals.borrow();
        globals.value(slot).replace_binding(value.clone())
    }

    /// Capture `index` of `caller`, as `GetCapture` reads it.
    #[doc(hidden)]
    #[must_use]
    pub fn native_capture(&self, caller: &Value, index: usize) -> Option<Value> {
        let Value::Closure(closure) = caller else {
            return None;
        };
        Some(closure.captures.get(index)?.borrow().clone())
    }

    /// `collection[key]` for `GetIndex`, `GetIndexConstant`, `ReadIndex`,
    /// and `ReadIndexConstant` in `caller`: the key is `key`, or else value
    /// constant `constant` of `caller`'s chunk, read through its index
    /// hint as the interpreter reads it.
    #[doc(hidden)]
    #[must_use]
    pub fn native_index(
        &self,
        caller: &Value,
        source: NativeReadSource<'_>,
        key: Option<&Value>,
        constant: Option<usize>,
    ) -> Option<Value> {
        let resolved;
        let (key, hint) = match (key, constant) {
            (Some(key), None) => {
                // A popped key is resolved, as `pop` resolves it.
                if matches!(key, Value::Binding { .. }) {
                    resolved = key.resolve_in(self).ok()?;
                    (&resolved, None)
                } else {
                    (key, None)
                }
            }
            (None, Some(constant)) => {
                let Value::Closure(closure) = caller else {
                    return None;
                };
                let chunk = closure.program.chunk(closure.chunk)?;
                let Some(Constant::Value(key)) = chunk.constants.get(constant) else {
                    return None;
                };
                (key, chunk.index_hints.get(constant))
            }
            _ => return None,
        };
        // A read that gives a binding, of a module's name that has not run
        // yet, is left to the interpreter, which reports its use.
        let read = |collection: &Value| {
            self.index_read(collection, key, hint)
                .ok()
                .filter(|value| !matches!(value, Value::Binding { .. }))
        };
        match source {
            NativeReadSource::Value(collection) => read(collection),
            NativeReadSource::Capture(index) => {
                let Value::Closure(closure) = caller else {
                    return None;
                };
                read(&closure.captures.get(index)?.borrow())
            }
            NativeReadSource::Global(name) => self.with_native_global(caller, name, read)?,
        }
    }

    /// `-value`, as `Negate` computes it.
    #[doc(hidden)]
    #[must_use]
    pub fn native_negate(&self, value: &Value) -> Option<Value> {
        negate(value.resolve_in(self).ok()?).ok()
    }

    /// `~value`, as `BitNot` computes it.
    #[doc(hidden)]
    #[must_use]
    pub fn native_bit_not(&self, value: &Value) -> Option<Value> {
        bit_not(&value.resolve_in(self).ok()?).ok()
    }

    /// Whether `cell` is a capture a fork's snapshot made, which the fork
    /// cannot change, as `SetCapture` and `UpdateCapture` check.
    #[cfg(feature = "concurrency")]
    fn frozen_by_fork(&self, cell: &crate::value::BindingCell) -> bool {
        self.view
            .as_ref()
            .and_then(|view| view.fork.as_ref())
            .is_some_and(|fork| fork.is_frozen(cell))
    }

    /// `not value`, as `Not` computes it.
    #[doc(hidden)]
    #[must_use]
    pub fn native_not(&self, value: &Value) -> Option<Value> {
        Some(Value::Bool(!value.resolve_in(self).ok()?.is_truthy()))
    }

    /// Sets capture `index` of `caller` to a clone of `value`, as
    /// `SetCapture` does, and returns whether it did. It does not when a
    /// fork froze the capture, for the interpreter to refuse the write.
    #[doc(hidden)]
    #[must_use]
    pub fn native_set_capture(&self, caller: &Value, index: usize, value: &Value) -> bool {
        let Value::Closure(closure) = caller else {
            return false;
        };
        let Some(capture) = closure.captures.get(index) else {
            return false;
        };
        #[cfg(feature = "concurrency")]
        if self.frozen_by_fork(capture) {
            return false;
        }
        *capture.borrow_mut() = value.clone();
        true
    }

    /// A closure of chunk `chunk` capturing `captures` from `caller`, whose
    /// frame's locals are `locals`, as `MakeClosure` makes it: a captured
    /// local becomes a cell its closures share, if it is not one already.
    #[doc(hidden)]
    #[must_use]
    pub fn native_closure(
        &self,
        caller: &Value,
        chunk: usize,
        captures: &[Capture],
        locals: &mut [NativeLocal],
    ) -> Option<Value> {
        let Value::Closure(closure) = caller else {
            return None;
        };
        closure.program.chunk(chunk)?;
        let cells = captures
            .iter()
            .map(|capture| match capture {
                Capture::Local(slot) => {
                    let local = locals.get_mut(*slot)?;
                    Some(match local {
                        NativeLocal::Value(value) => {
                            let cell = binding_cell(core::mem::replace(value, Value::Nil));
                            #[cfg(feature = "metrics")]
                            self.record_local_cell();
                            *local = NativeLocal::Cell(NativeCell(cell.clone()));
                            cell
                        }
                        NativeLocal::Cell(cell) => cell.0.clone(),
                    })
                }
                Capture::Capture(slot) => closure.captures.get(*slot).cloned(),
            })
            .collect::<Option<Vec<_>>>()?;
        Some(
            self.made_closure(
                chunk,
                cells,
                captures,
                closure.program.clone(),
                closure.globals.clone(),
                closure
                    .global_slots
                    .clone()
                    .unwrap_or_else(|| crate::value::global_slots(&closure.program)),
            ),
        )
    }

    /// Constant `index` of `caller`'s chunk, as `Constant` pushes it: a
    /// function constant becomes a closure with no captures in `caller`'s
    /// module.
    #[doc(hidden)]
    #[must_use]
    pub fn native_constant(&self, caller: &Value, index: usize) -> Option<Value> {
        let Value::Closure(closure) = caller else {
            return None;
        };
        let chunk = match closure.program.chunk(closure.chunk)?.constants.get(index)? {
            Constant::Value(value) => return Some(value.clone()),
            Constant::Function(chunk) => *chunk,
        };
        Some(
            self.made_closure(
                chunk,
                Vec::new(),
                &[],
                closure.program.clone(),
                closure.globals.clone(),
                closure
                    .global_slots
                    .clone()
                    .unwrap_or_else(|| crate::value::global_slots(&closure.program)),
            ),
        )
    }

    /// A list of `values`, as `List` makes it.
    #[doc(hidden)]
    #[must_use]
    pub fn native_list(&self, values: Vec<Value>) -> Value {
        #[cfg(feature = "metrics")]
        self.record_collection_construction(values.len());
        Value::List(List::from_values(values))
    }

    /// An instruction that builds a value from its operands, popped bottom
    /// first, as the interpreter runs it: `ListAppend`, `ListPrepend`,
    /// `GetSlice`, `Struct`, `StructCopy`, `CopyGlobal`, and
    /// `UpdateCapture`, for code in `caller`. Gives the operands back,
    /// untouched, wherever the interpreter would fail or do more, so that
    /// native code leaves before the instruction with them.
    ///
    /// The operands are its own: an operand nothing else holds is updated
    /// in place where the interpreter would update it, and a copy or update
    /// that cannot fail lets go of the variable's value first, as the
    /// interpreter does, so that the operand is all that holds it.
    #[doc(hidden)]
    pub fn native_operation(
        &self,
        caller: &Value,
        op: &Op,
        mut operands: Vec<Value>,
    ) -> Result<Value, Vec<Value>> {
        let Value::Closure(closure) = caller else {
            return Err(operands);
        };
        // A popped binding is resolved first, which the interpreter does.
        if operands
            .iter()
            .any(|operand| matches!(operand, Value::Binding { .. }))
        {
            return Err(operands);
        }
        let program = &closure.program;
        let fields = |id| program.struct_fields(id);
        match op {
            Op::ListAppend | Op::ListPrepend => {
                self.native_append(matches!(op, Op::ListAppend), operands)
            }
            Op::GetSlice {
                has_start,
                has_end,
                has_step,
            } => self.native_slice([*has_start, *has_end, *has_step], operands),
            Op::Map(count) => self.native_map(*count, operands),
            Op::Interpolate(id) => native_interpolate(program.interpolation(*id), operands),
            Op::Pack { layout, .. } => {
                // A failure leaves to the interpreter, which reports it.
                let packed = match program
                    .chunk(closure.chunk)
                    .and_then(|chunk| chunk.constants.get(*layout))
                {
                    Some(Constant::Value(Value::Bytes(layout))) => {
                        crate::bytecode::pack(layout, &mut operands).ok()
                    }
                    _ => None,
                };
                match packed {
                    Some(bytes) => Ok(Value::Bytes(bytes)),
                    None => Err(operands),
                }
            }
            Op::Struct(id) => {
                let names = fields(*id);
                let Some(names) = names else {
                    return Err(operands);
                };
                let built = construct_struct(operands[0].clone(), names, &operands[1..]);
                #[cfg(feature = "metrics")]
                if built.is_ok() {
                    self.record_collection_construction(operands.len() - 1);
                }
                built.map_err(|_| operands)
            }
            Op::StructCopy(id) => {
                let names = fields(*id);
                let Some(names) = names else {
                    return Err(operands);
                };
                if operands.is_empty() {
                    return Err(operands);
                }
                #[cfg(feature = "metrics")]
                self.record_copy(&operands[0]);
                Self::native_copy(names, operands)
            }
            Op::CopyGlobal { name, fields: id } => {
                let (Some(cell), Some(names)) = (self.native_variable(caller, *name), fields(*id))
                else {
                    return Err(operands);
                };
                if operands.is_empty() {
                    return Err(operands);
                }
                if copy_cannot_fail(&operands[0], names, &operands[1..]) {
                    // Dropped once the cell is no longer borrowed.
                    drop(cell.replace(Value::Nil));
                }
                #[cfg(feature = "metrics")]
                self.record_copy(&operands[0]);
                let value = Self::native_copy(names, operands)?;
                drop(cell.replace(value.clone()));
                Ok(value)
            }
            Op::UpdateCapture { slot, operator } => {
                let Some(cell) = closure.captures.get(*slot).cloned() else {
                    return Err(operands);
                };
                #[cfg(feature = "concurrency")]
                if self.frozen_by_fork(&cell) {
                    return Err(operands);
                }
                self.native_update(&cell, *operator, operands)
            }
            Op::UpdateGlobal { .. } | Op::CopyGlobalUpdate { .. } => {
                self.native_global_update(caller, op, operands)
            }
            // The interpreter runs it, which is right but never meant:
            // `has_native_operation` and these arms must list the same ops.
            _ => {
                debug_assert!(
                    !Self::has_native_operation(op),
                    "{op:?} has no native operation"
                );
                Err(operands)
            }
        }
    }

    /// An `UpdateGlobal` or `CopyGlobalUpdate` for [`Vm::native_operation`],
    /// out of line, so that the other operations' code stays as it was.
    #[inline(never)]
    fn native_global_update(
        &self,
        caller: &Value,
        op: &Op,
        operands: Vec<Value>,
    ) -> Result<Value, Vec<Value>> {
        let Value::Closure(closure) = caller else {
            return Err(operands);
        };
        match op {
            Op::UpdateGlobal { name, operator } => {
                let Some(cell) = self.native_variable(caller, *name) else {
                    return Err(operands);
                };
                self.native_update(&cell, *operator, operands)
            }
            Op::CopyGlobalUpdate {
                name,
                fields,
                operator,
            } => {
                let (Some(cell), Some(names)) = (
                    self.native_variable(caller, *name),
                    closure.program.struct_fields(*fields),
                ) else {
                    return Err(operands);
                };
                self.native_copy_update(&cell, names, *operator, operands)
            }
            _ => Err(operands),
        }
    }

    /// `operator` applied to `operands`, the two values, assigned to
    /// `cell`, as `UpdateGlobal` assigns (and `UpdateCapture`): the cell lets
    /// go of its value first when nothing can fail, so that an operand
    /// nothing else holds is updated in place.
    fn native_update(
        &self,
        cell: &crate::value::BindingCell,
        operator: GlobalUpdate,
        operands: Vec<Value>,
    ) -> Result<Value, Vec<Value>> {
        let [left, right] = <[Value; 2]>::try_from(operands)?;
        let value = if update_cannot_fail(operator, &left, &right) {
            drop(cell.replace(Value::Nil));
            // It cannot fail, as checked.
            self.apply_update(operator, left, right)
                .map_err(|_| Vec::new())?
        } else {
            match self.apply_update(operator, left.clone(), right.clone()) {
                Ok(value) => value,
                Err(_) => return Err(Vec::from([left, right])),
            }
        };
        drop(cell.replace(value.clone()));
        Ok(value)
    }

    /// A `CopyGlobalUpdate` of `operands`, the copied value, the other
    /// replacements, then the two values `operator` applies to, assigned
    /// to `cell`, when nothing can fail; otherwise the interpreter runs it.
    /// As the interpreter does, the cell lets go of its value and the
    /// updated field is taken out of the copied one first, so that a field
    /// nothing else holds is updated in place.
    fn native_copy_update(
        &self,
        cell: &crate::value::BindingCell,
        names: &[String],
        operator: GlobalUpdate,
        mut operands: Vec<Value>,
    ) -> Result<Value, Vec<Value>> {
        let (Some(last), true) = (names.last(), operands.len() == names.len() + 2) else {
            return Err(operands);
        };
        let right = &operands[operands.len() - 1];
        let left = &operands[operands.len() - 2];
        if !update_cannot_fail(operator, left, right)
            || !copy_cannot_fail(&operands[0], names, &operands[1..names.len()])
        {
            return Err(operands);
        }
        let right = operands.pop().expect("length was checked");
        let left = operands.pop().expect("length was checked");
        drop(cell.replace(Value::Nil));
        drop(match &mut operands[0] {
            Value::Map(map) => map.take_string_field(last),
            Value::Struct(value) => crate::value::StructValue::take_field(value, last),
            _ => None,
        });
        // Neither can fail, as checked.
        operands.push(
            self.apply_update(operator, left, right)
                .map_err(|_| Vec::new())?,
        );
        #[cfg(feature = "metrics")]
        self.record_copy(&operands[0]);
        let value = Self::native_copy(names, operands).map_err(|_| Vec::new())?;
        drop(cell.replace(value.clone()));
        Ok(value)
    }

    /// `list :+ value` or, unless `append`, `value +: list`, of `operands`
    /// in that order, unless it can fail.
    #[cfg_attr(not(feature = "metrics"), allow(clippy::unused_self))]
    fn native_append(&self, append: bool, operands: Vec<Value>) -> Result<Value, Vec<Value>> {
        let [first, second] = <[Value; 2]>::try_from(operands)?;
        let (list, value) = if append {
            (&first, &second)
        } else {
            (&second, &first)
        };
        if !update_cannot_fail(GlobalUpdate::Append, list, value) {
            return Err(Vec::from([first, second]));
        }
        #[cfg(feature = "metrics")]
        if append {
            self.record_list_append(list);
        } else if let Value::List(values) = list {
            self.record_list_view_materialization(values);
            self.record_collection_update(values.len(), values.is_uniquely_owned());
        }
        let result = if append {
            list_append(first, second)
        } else {
            list_prepend(first, second)
        };
        // It cannot fail, as checked.
        result.map_err(|_| Vec::new())
    }

    /// A map of the `count` key and value pairs in `operands`, as `Map`
    /// makes it, unless a key is not one or repeats.
    #[cfg_attr(not(feature = "metrics"), allow(clippy::unused_self))]
    fn native_map(&self, count: usize, operands: Vec<Value>) -> Result<Value, Vec<Value>> {
        if operands.len() != count.saturating_mul(2)
            || operands.chunks_exact(2).any(|pair| !is_map_key(&pair[0]))
        {
            return Err(operands);
        }
        let entries = operands
            .chunks_exact(2)
            .map(|pair| (pair[0].clone(), pair[1].clone()))
            .collect();
        match Map::from_literal(entries) {
            Ok(map) => {
                #[cfg(feature = "metrics")]
                self.record_collection_construction(count);
                Ok(Value::Map(map))
            }
            Err(_) => Err(operands),
        }
    }

    /// Matches `value` against pattern `pattern` of `caller`'s program,
    /// with `operands`, as `MatchCase` does, pushing what it binds onto
    /// `bindings`: whether it matched, or `None` where the interpreter
    /// must run it, which reports any error.
    #[doc(hidden)]
    #[must_use]
    pub fn native_match(
        &self,
        caller: &Value,
        pattern: MatchPatternId,
        value: &Value,
        operands: &[Value],
        bindings: &mut Vec<Value>,
    ) -> Option<bool> {
        let Value::Closure(closure) = caller else {
            return None;
        };
        // A popped binding is resolved first, which the interpreter does.
        if core::iter::once(value)
            .chain(operands)
            .any(|value| matches!(value, Value::Binding { .. }))
        {
            return None;
        }
        let pattern = closure.program.match_pattern(pattern)?;
        let mut list_views_created = 0;
        #[cfg(feature = "concurrency")]
        let view = self.view.as_deref();
        #[cfg(not(feature = "concurrency"))]
        let view = None;
        let matched = matches_pattern(
            pattern,
            value,
            operands,
            bindings,
            &mut list_views_created,
            &|cell, name| read_binding(view, cell, name),
        )
        .ok()?;
        #[cfg(feature = "metrics")]
        {
            self.metrics.borrow_mut().list_views_created += list_views_created;
        }
        if !matched {
            bindings.clear();
        }
        Some(matched)
    }

    /// Matches the items of list pattern `pattern` of `caller`'s program
    /// against `subjects`, item `i` against subject `i`, with `operands`,
    /// as `MatchLocals` does against a frame's first locals, pushing what
    /// it binds onto `bindings`: whether it matched, or `None` where the
    /// interpreter must run it, which reports any error.
    #[doc(hidden)]
    #[must_use]
    pub fn native_match_locals(
        &self,
        caller: &Value,
        pattern: MatchPatternId,
        subjects: &[&Value],
        operands: &[Value],
        bindings: &mut Vec<Value>,
    ) -> Option<bool> {
        let Value::Closure(closure) = caller else {
            return None;
        };
        // Bindings are left to the interpreter, as `native_match` leaves them.
        if subjects
            .iter()
            .copied()
            .chain(operands)
            .any(|value| matches!(value, Value::Binding { .. }))
        {
            return None;
        }
        let Some(crate::MatchPattern::List { items, .. }) = closure.program.match_pattern(pattern)
        else {
            return None;
        };
        if items.len() > subjects.len() {
            return None;
        }
        let mut list_views_created = 0;
        #[cfg(feature = "concurrency")]
        let view = self.view.as_deref();
        #[cfg(not(feature = "concurrency"))]
        let view = None;
        let mut matched = true;
        for (item, subject) in items.iter().zip(subjects) {
            matched = matches_pattern(
                item,
                subject,
                operands,
                bindings,
                &mut list_views_created,
                &|cell, name| read_binding(view, cell, name),
            )
            .ok()?;
            if !matched {
                break;
            }
        }
        #[cfg(feature = "metrics")]
        {
            self.metrics.borrow_mut().list_views_created += list_views_created;
        }
        if !matched {
            bindings.clear();
        }
        Some(matched)
    }

    /// `operands[0]` sliced by the start, end, and step that follow it,
    /// those `present`.
    #[cfg_attr(not(feature = "metrics"), allow(clippy::unused_self))]
    fn native_slice(&self, present: [bool; 3], operands: Vec<Value>) -> Result<Value, Vec<Value>> {
        if operands.is_empty() {
            return Err(operands);
        }
        let mut rest = operands[1..].iter();
        let [start, end, step] = present.map(|present| if present { rest.next() } else { None });
        let sliced = slice_value(operands[0].clone(), start, end, step);
        #[cfg(feature = "metrics")]
        if sliced.is_ok() {
            self.record_collection_slice();
        }
        sliced.map_err(|_| operands)
    }

    /// `operands[0]`, which there is, copied with `names` replaced by the
    /// rest, as `StructCopy` copies it: in place when nothing else holds it
    /// and the copy cannot fail.
    fn native_copy(names: &[String], mut operands: Vec<Value>) -> Result<Value, Vec<Value>> {
        if copy_cannot_fail(&operands[0], names, &operands[1..]) {
            let base = core::mem::replace(&mut operands[0], Value::Nil);
            // It cannot fail, as checked.
            return copy_value(base, names, &operands[1..]).map_err(|_| Vec::new());
        }
        match copy_value(operands[0].clone(), names, &operands[1..]) {
            Ok(value) => Ok(value),
            Err(_) => Err(operands),
        }
    }

    /// The cell of module variable `name` as code in `caller` resolved it,
    /// outside a task with its own view of the variables.
    fn native_variable(
        &self,
        caller: &Value,
        name: GlobalNameId,
    ) -> Option<crate::value::BindingCell> {
        #[cfg(feature = "concurrency")]
        if self.view.is_some() {
            return None;
        }
        let Value::Closure(closure) = caller else {
            return None;
        };
        let slot = native_slot(closure, name)?;
        match closure.globals.borrow().value(slot) {
            Value::Binding { cell, .. } => Some(cell.clone()),
            _ => None,
        }
    }

    /// Calls `callee` with `arguments` when it is a builtin or a typed
    /// native, which native code may call itself: its result, or the
    /// failure the interpreter is to report with [`Vm::native_raise`], once
    /// native code has left with the caller's frame past the call. `None`
    /// when the interpreter must make the call, before anything ran:
    /// `callee` is neither, a fork may not call it, or the arguments are
    /// not the resources its declaration names, which the interpreter
    /// reports.
    #[doc(hidden)]
    pub fn native_invoke(
        &mut self,
        callee: &Value,
        arguments: &[Value],
    ) -> Option<Result<Value, NativeFailure>> {
        // `int` has no effects, so one the interpreter must report it
        // makes again.
        if let Value::Builtin(crate::value::Builtin::Int) = callee {
            return match arguments {
                [Value::Int(value)] => Some(Ok(Value::Int(*value))),
                [Value::Float(value)] => {
                    super::float_to_int(*value).map(|value| Ok(Value::Int(value)))
                }
                _ => None,
            };
        }
        let (function, signature) = native_callable(callee)?;
        #[cfg(feature = "concurrency")]
        if self.view.is_some() && self.check_fork_native(function).is_err() {
            return None;
        }
        if let Some(signature) = signature
            && self
                .validate_foreign_resource_arguments(function, signature, arguments, None)
                .is_err()
        {
            return None;
        }
        let failure = |invocation| NativeFailure {
            callee: callee.clone(),
            invocation,
        };
        Some(match self.start_native(function, arguments, signature) {
            // A result the interpreter would accept, settled as it settles
            // one: anything else fails the same way when it is reported.
            NativeInvocation::Result(value, resources)
                if signature.is_none_or(|signature| {
                    self.validate_foreign_resource_result(function, signature, &value, None)
                        .is_ok()
                }) =>
            {
                self.native_resources.register(resources);
                self.track_native_result(&value);
                Ok(value)
            }
            invocation => Err(failure(invocation)),
        })
    }

    /// The error a builtin's failed call reports, in the frame on top,
    /// which native code left past the call.
    pub(super) fn native_raise(&mut self, failure: NativeFailure) -> crate::RuntimeError {
        let NativeFailure { callee, invocation } = failure;
        let settled = match native_callable(&callee) {
            Some((function, signature)) => {
                self.settle_native(function, invocation, signature, None)
            }
            None => Ok(Value::Nil),
        };
        match settled {
            Err(error) => error,
            Ok(_) => self.error_at(
                crate::RuntimeErrorKind::InvalidBytecode,
                "native code reported a builtin's result as its failure".into(),
            ),
        }
    }
}

impl Vm {
    /// Runs the active frame's native code from its first instruction, or
    /// with `past_checks` from where the parameter checks end.
    /// A frame with a captured local stays interpreted.
    #[cfg(feature = "native-hooks")]
    pub(super) fn enter_native(
        &mut self,
        native: &alloc::sync::Arc<dyn crate::tiering::NativeCode>,
        past_checks: bool,
    ) -> VmResult<NativeEntry> {
        let frame = self.frames.last_mut().expect("active frame was checked");
        // Native code takes every parameter as passed, so it skips each
        // default; a call that left one out stays interpreted.
        let parameters = frame
            .program()
            .chunk(frame.closure.chunk)
            .map_or(0, |chunk| chunk.arity);
        if !(0..parameters).all(|slot| frame.provided.is_provided(slot))
            || frame.scope_depth != 1
            || !frame.scopes.is_empty()
        {
            return Ok(NativeEntry::Declined);
        }
        let mut locals = core::mem::take(&mut self.native_arguments);
        for slot in &mut frame.locals {
            match slot {
                LocalSlot::Direct(value) => locals.push(core::mem::replace(value, Value::Nil)),
                LocalSlot::Captured(_) => {
                    // Nothing was taken from a slot that is not direct yet;
                    // put back what was.
                    for (slot, value) in frame.locals.iter_mut().zip(locals.drain(..)) {
                        *slot = LocalSlot::Direct(value);
                    }
                    self.native_arguments = locals;
                    return Ok(NativeEntry::Declined);
                }
            }
        }
        let closure = Value::Closure(frame.closure.clone());
        let outcome = native.run(self, &closure, &mut locals, past_checks);
        locals.clear();
        self.native_arguments = locals;
        match outcome {
            crate::tiering::NativeOutcome::Return(value) => Ok(NativeEntry::Returned(value)),
            crate::tiering::NativeOutcome::Exit {
                ip,
                locals,
                stack,
                frames,
                failure,
                scopes,
                unwinding,
            } => {
                let frame = self.frames.last_mut().expect("active frame was checked");
                (frame.scope_depth, frame.scopes) =
                    super::cleanup::native_scopes(scopes, unwinding);
                if locals.len() != frame.locals.len() {
                    return Err(self.error(
                        RuntimeErrorKind::InvalidBytecode,
                        "native code left a frame with the wrong number of locals".into(),
                        None,
                    ));
                }
                for (slot, local) in frame.locals.iter_mut().zip(locals) {
                    *slot = LocalSlot::from_native(local);
                }
                frame.ip = ip;
                self.stack.extend(stack);
                self.push_native_frames(frames, unwinding)?;
                if let Some(failure) = failure {
                    return Err(self.native_raise(failure));
                }
                Ok(NativeEntry::Exited)
            }
        }
    }

    /// Runs `closure`'s native code for an exact positional call, when it
    /// has some, with the arguments from `arguments` on the stack up: no
    /// interpreter frame is made unless the code leaves to the interpreter,
    /// and then the frame is the one it leaves. Gives `closure` back when
    /// it has no native code, or the thread needs attention, which the
    /// interpreter's call deals with.
    ///
    /// A `cleanup` action's frame, if code leaves to the interpreter, is
    /// marked as [`super::cleanup::Vm::call_cleanup`] marks one.
    #[cfg(feature = "native-hooks")]
    pub(super) fn enter_native_call(
        &mut self,
        closure: crate::sync::Code<Closure>,
        stack_base: usize,
        arguments: usize,
        cleanup: Option<CleanupAction>,
        past_checks: bool,
    ) -> VmResult<Option<crate::sync::Code<Closure>>> {
        let compiled = closure
            .program
            .chunk(closure.chunk)
            .is_some_and(|chunk| chunk.native.compiled().is_some());
        if !compiled || self.native_needs_attention() {
            return Ok(Some(closure));
        }
        let callee = Value::Closure(closure);
        let Value::Closure(closure) = &callee else {
            unreachable!("made a closure just now");
        };
        let chunk = closure
            .program
            .chunk(closure.chunk)
            .expect("chunk was checked");
        // Another thread may have settled the chunk since the check above:
        // it exits often, and each exit counts toward settling, which
        // `compiled` reports as no code. The interpreter's call takes it.
        let Some(native) = chunk.native.compiled() else {
            let Value::Closure(closure) = callee else {
                unreachable!("made a closure just now");
            };
            return Ok(Some(closure));
        };
        let mut arguments_moved = core::mem::take(&mut self.native_arguments);
        arguments_moved.extend(self.stack.drain(arguments..));
        // What is due fell due in the caller, not in the code about to run.
        #[cfg(all(feature = "threads", not(target_os = "none")))]
        self.sample_before_leaving();
        let outcome = native.run(self, &callee, &mut arguments_moved, past_checks);
        arguments_moved.clear();
        self.native_arguments = arguments_moved;
        // An exit for a profile sample says nothing of the function.
        let sampled = self.attention.sample_pending();
        let returned = matches!(outcome, crate::tiering::NativeOutcome::Return(_));
        self.attribute_native_sample(returned, Some(closure));
        chunk.native.record_entry(!returned && !sampled);
        let local_count = chunk.locals;
        let Value::Closure(closure) = callee else {
            unreachable!("made a closure just now");
        };
        match outcome {
            crate::tiering::NativeOutcome::Return(value) => {
                // As a return to the caller does.
                self.stack.truncate(stack_base);
                self.stack.push(value);
                Ok(None)
            }
            crate::tiering::NativeOutcome::Exit {
                ip,
                locals,
                stack,
                frames,
                failure,
                scopes,
                unwinding,
            } => {
                if locals.len() != local_count {
                    return Err(self.error(
                        RuntimeErrorKind::InvalidBytecode,
                        "native code left a frame with the wrong number of locals".into(),
                        None,
                    ));
                }
                #[cfg(feature = "metrics")]
                self.record_frame(local_count);
                let (scope_depth, scopes) = super::cleanup::native_scopes(scopes, unwinding);
                let locals = self.native_frame_locals(locals);
                self.push_frame(Frame {
                    closure,
                    call_span: if cleanup.is_some() {
                        None
                    } else {
                        self.frame_call_span()
                    },
                    ip,
                    stack_base,
                    locals,
                    provided: ProvidedArguments::All,
                    scope_depth,
                    scopes,
                    cleanup,
                    #[cfg(feature = "native-hooks")]
                    recur_checked: false,
                });
                self.stack.extend(stack);
                self.push_native_frames(frames, unwinding)?;
                if self.frames.last().is_some_and(|frame| frame.ip == 0) {
                    self.native_resumed = true;
                }
                if let Some(failure) = failure {
                    return Err(self.native_raise(failure));
                }
                Ok(None)
            }
        }
    }

    /// Pushes the frames of the calls native code was making when it
    /// exited, outermost first, above the active frame, which left while
    /// running its deferred actions when `unwinding`.
    #[cfg(feature = "native-hooks")]
    pub(super) fn push_native_frames(
        &mut self,
        frames: Vec<crate::tiering::NativeFrame>,
        unwinding: bool,
    ) -> VmResult<()> {
        // A frame left while running its deferred actions queues their
        // cleanup before the action's frame, the next, is pushed above.
        if unwinding {
            self.queue_native_unwinding()?;
        }
        let mut owner = unwinding.then(|| self.frames.len() - 1);
        for frame in frames {
            let unwinding = frame.unwinding;
            // A deferred action's frame, as `call_cleanup` starts one.
            if owner.is_some() {
                self.queue_native_action();
            }
            self.push_native_frame(frame, owner)?;
            if unwinding {
                self.queue_native_unwinding()?;
            }
            owner = unwinding.then(|| self.frames.len() - 1);
        }
        Ok(())
    }

    /// Pushes the frame of a call native code was making when it exited,
    /// as an exact positional call would have entered it, or, a deferred
    /// action of the frame at depth `owner`, as
    /// [`super::cleanup::Vm::call_cleanup`] would have.
    #[cfg(feature = "native-hooks")]
    pub(super) fn push_native_frame(
        &mut self,
        frame: crate::tiering::NativeFrame,
        owner: Option<usize>,
    ) -> VmResult<()> {
        let crate::tiering::NativeFrame {
            closure,
            ip,
            locals,
            stack,
            scopes,
            unwinding,
        } = frame;
        let (scope_depth, scopes) = super::cleanup::native_scopes(scopes, unwinding);
        let Value::Closure(closure) = closure else {
            return Err(self.error(
                RuntimeErrorKind::InvalidBytecode,
                "native code left a frame that is not a closure's".into(),
                None,
            ));
        };
        let local_count = closure
            .program
            .chunk(closure.chunk)
            .map(|chunk| chunk.locals);
        if local_count != Some(locals.len()) {
            return Err(self.error(
                RuntimeErrorKind::InvalidBytecode,
                "native code left a frame with the wrong number of locals".into(),
                None,
            ));
        }
        let locals = self.native_frame_locals(locals);
        self.push_frame(Frame {
            closure,
            call_span: if owner.is_some() {
                None
            } else {
                self.frame_call_span()
            },
            ip,
            stack_base: self.stack.len(),
            locals,
            provided: ProvidedArguments::All,
            scope_depth,
            scopes,
            // Native code runs deferred actions only on success.
            cleanup: owner.map(|owner_depth| CleanupAction {
                recovers: false,
                owner_depth,
            }),
            #[cfg(feature = "native-hooks")]
            recur_checked: false,
        });
        self.stack.extend(stack);
        Ok(())
    }

    /// The stamp of `closure`'s module table, which changes whenever any
    /// of its entries does: native code that cached what a name resolves
    /// to compares it. Null for anything but a closure. It lives as long as
    /// the closure's table.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_globals_version(closure: &Value) -> *const core::sync::atomic::AtomicU64 {
        match closure {
            Value::Closure(closure) => core::ptr::from_ref(closure.globals.borrow().version()),
            _ => core::ptr::null(),
        }
    }

    /// The flag this thread's VMs check at each call: nonzero when one must
    /// stop at its next safe point. It lives as long as the VM.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_attention_flag(&self) -> *const core::sync::atomic::AtomicU8 {
        core::ptr::from_ref(self.attention.attention_flag())
    }

    /// Whether module-level name `name`, as `caller` resolves it, holds a
    /// closure that captures nothing in the table itself, not in a
    /// variable's cell: what it resolves to changes only with the table's
    /// stamp, and the closure may be shared with other threads.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_global_is_fixed(caller: &Value, name: GlobalNameId) -> bool {
        let Value::Closure(caller) = caller else {
            return false;
        };
        let Some(slot) = super::native::native_slot(caller, name) else {
            return false;
        };
        matches!(
            caller.globals.borrow().value(slot),
            Value::Closure(function) if function.captures.is_empty()
        )
    }

    /// A module binding's value, whose tag native code checks for.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_binding_sample() -> Value {
        crate::value::module_binding("")
    }

    /// The value native code in `caller` calls as module-level name
    /// `name`, when `caller` has resolved it, as
    /// [`Vm::native_value_callee`] reads it.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_global_callee(&self, caller: &Value, name: GlobalNameId) -> Option<Value> {
        let Value::Closure(caller) = caller else {
            return None;
        };
        let slot = super::native::native_slot(caller, name)?;
        self.native_value_callee(caller.globals.borrow().value(slot))
    }

    /// What `callee` returns for `argument`, when it is a function declared
    /// to measure length and `argument` has one: native code then makes no
    /// call. `None` for anything else, and native code calls `callee`.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_length(callee: &Value, argument: &Value) -> Option<Value> {
        let (function, _) = native_callable(callee)?;
        if !function.measures_length() {
            return None;
        }
        length_of(argument).map(Value::Int)
    }

    /// The value native code calls as `callee`, as `CallPositional` calls
    /// it: a module binding's value, read through the task's view of the
    /// variables when it has one, as `native_global` reads it. Module
    /// functions are `val`s, which every view sees as they are.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_value_callee(&self, callee: &Value) -> Option<Value> {
        match callee {
            Value::Binding { cell, name } => {
                #[cfg(feature = "concurrency")]
                if self.view.is_some()
                    && let Some(value) = self.viewed_binding(cell, name).ok()?
                {
                    return Some(value);
                }
                #[cfg(not(feature = "concurrency"))]
                let _ = name;
                Some(cell.borrow().clone())
            }
            value => Some(value.clone()),
        }
    }

    /// `target` and its native code, when it is a closure an exact
    /// positional call of `count` arguments enters, counting the call. A
    /// call that leaves out parameters with plain defaults enters too, with
    /// [`Vm::native_default`]s for them.
    /// `None` for anything else: native code then leaves to the
    /// interpreter, which makes the call.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_entry(
        &self,
        target: Value,
        count: usize,
    ) -> Option<(Value, alloc::sync::Arc<dyn crate::tiering::NativeCode>)> {
        let Value::Closure(closure) = target else {
            return None;
        };
        #[cfg(feature = "concurrency")]
        if closure.domain != self.domain && self.refuses_fork_call(&closure) {
            // The interpreter makes the call, and fails it.
            return None;
        }
        let chunk = closure.program.chunk(closure.chunk)?;
        if !(chunk.fewest_positional()..=chunk.arity).contains(&count)
            || !chunk.binds_full_positional_calls
            || chunk.locals < chunk.arity
        {
            return None;
        }
        let code = chunk.native.tick(&closure.program, closure.chunk)?.clone();
        Some((Value::Closure(closure), code))
    }

    /// The default of parameter `slot` of `closure`, a closure
    /// [`Vm::native_entry`] entered for a call that left it out.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_default(closure: &Value, slot: usize) -> Value {
        let Value::Closure(closure) = closure else {
            unreachable!("native_entry gives a closure");
        };
        closure
            .program
            .chunk(closure.chunk)
            .expect("native_entry checked the chunk")
            .plain_default(slot)
    }

    /// Whether this thread needs attention: native code leaves to the
    /// interpreter at its next `recur`, whose own check deals with it.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_needs_attention(&self) -> bool {
        self.attention.needs_attention()
    }

    /// `operator` applied as the interpreter applies it, after resolving
    /// module bindings, for native code's slow paths. `None` when it fails:
    /// native code then leaves to the interpreter, which fails the same way
    /// with the error and its trace.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_binary(
        &self,
        operator: BinaryOperator,
        left: &Value,
        right: &Value,
    ) -> Option<Value> {
        let left = left.resolve_in(self).ok()?;
        let right = right.resolve_in(self).ok()?;
        self.binary_values(operator, left, right).ok()
    }

    /// [`Vm::native_binary`] of a `left` its caller reads for the last
    /// time: an addition or subtraction that cannot fail takes it, leaving
    /// `nil`, so that a collection nothing else holds is updated in place,
    /// as the interpreter's own does. Anything else leaves it.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_binary_moving(
        &self,
        operator: BinaryOperator,
        left: &mut Value,
        right: &Value,
    ) -> Option<Value> {
        let update = match operator {
            BinaryOperator::Add => Some(crate::GlobalUpdate::Add),
            BinaryOperator::Subtract => Some(crate::GlobalUpdate::Subtract),
            _ => None,
        };
        if let Some(update) = update
            && super::updates::update_cannot_fail(update, left, right)
        {
            let left = core::mem::replace(left, Value::Nil);
            return self.binary_values(operator, left, right.clone()).ok();
        }
        self.native_binary(operator, left, right)
    }
}

#[cfg(test)]
mod tests {
    use crate::bytecode::{PackedInstruction, PackedOpcode};
    use crate::{Chunk, Op, Program, Value, Vm};

    /// `native_operation`'s match cannot be checked for exhaustiveness, so
    /// every op there is goes through it here: one that
    /// `has_native_operation` accepts and no arm runs fails its debug
    /// assertion.
    #[test]
    fn every_native_operation_has_an_arm() {
        let mut program = Program::new();
        let mut body = Chunk::new("body", 0);
        body.emit(Op::Nil).emit(Op::Return);
        let body = program.add_chunk(body);
        let mut main = Chunk::new("main", 0);
        main.emit(Op::MakeClosure {
            chunk: body,
            captures: program.push_capture_list(Vec::new()),
        })
        .emit(Op::Return);
        let main = program.add_chunk(main);
        let mut vm = Vm::new();
        let caller = vm.run(&program, main).expect("main returns a closure");
        assert!(matches!(caller, Value::Closure(_)));

        let mut run = 0;
        for opcode in (0..=u8::MAX).filter_map(PackedOpcode::from_cslug_tag) {
            let packed = PackedInstruction::from_cslug(opcode, 0, 0, 0, None);
            let op = Program::unpack_instruction(&packed)
                .expect("zero operands unpack")
                .op;
            if Vm::has_native_operation(&op) {
                // Whether it succeeds on these operands does not matter.
                let _ = vm.native_operation(&caller, &op, vec![Value::Nil; 4]);
                run += 1;
            }
        }
        assert!(run > 0, "no op has a native operation");
    }
}
