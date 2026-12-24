//! Assignments to module-level names that update a collection in place.
//!
//! `players = players + {[id]: player}` reads `players`, so while the merge
//! runs the binding and the operand share one map, and the merge copies it.
//! A local's last read moves the value out of its slot instead (see
//! `bytecode::liveness`); a module-level binding stays readable by every
//! function in the module, so its reference is dropped only here, within the
//! one instruction that also assigns the result to it. Nothing can observe
//! the binding meanwhile, and the old value would be overwritten at once
//! anyway, so it is dropped early only when the operation cannot fail: a
//! failure leaves the binding as it was.

use alloc::string::String;

use crate::{
    Value,
    bytecode::{GlobalNameId, GlobalUpdate, PackedInstruction, PackedOpcode, StructFieldsId},
    value::{StructValue, UNRESOLVED_GLOBAL},
};

use super::{
    Program, RuntimeErrorKind, Vm, VmResult,
    operations::{add, copy_value, is_map_key, list_append, subtract},
};

impl Vm {
    /// Runs an `UpdateGlobal`, `CopyGlobal`, `CopyGlobalUpdate`, or
    /// `UpdateCapture`. The dispatch loop has one call for the four, which
    /// decodes its own operands, so that they add as little as possible to
    /// the loop.
    #[inline(never)]
    pub(super) fn fused_update(
        &mut self,
        program: &Program,
        instruction: &PackedInstruction,
    ) -> VmResult<()> {
        let id = GlobalNameId::new(instruction.a);
        let operator = |code| GlobalUpdate::from_code(code).expect("validated update operator");
        match instruction.opcode {
            PackedOpcode::UpdateGlobal => self.update_global(program, id, operator(instruction.b)),
            PackedOpcode::CopyGlobal => {
                self.copy_global(program, id, StructFieldsId::new(instruction.b))
            }
            PackedOpcode::UpdateCapture => {
                self.update_capture(instruction.a as usize, instruction.b)
            }
            _ => self.copy_global_update(
                program,
                id,
                StructFieldsId::new(instruction.b),
                operator(instruction.c),
            ),
        }
    }

    /// Applies `operator` to the two values on the stack, assigns the result
    /// to the module-level `id`, and pushes it.
    fn update_global(
        &mut self,
        program: &Program,
        id: GlobalNameId,
        operator: GlobalUpdate,
    ) -> VmResult<()> {
        let (left, right) = self.pop_pair()?;
        if update_cannot_fail(operator, &left, &right) {
            self.release_global(id);
        }
        let value = self
            .apply_update(operator, left, right)
            .map_err(|(kind, message)| self.error_at(kind, message))?;
        self.assign_global(program, id, value)
    }

    /// Copies the struct or map under the stack's `fields` replacements, the
    /// last of them `operator` applied to the two values on top, assigns the
    /// copy to the module-level `id`, and pushes it.
    ///
    /// In `player = player + {memory: player.memory + entry}` both the
    /// binding and the copied value hold `player.memory` while the merge
    /// runs. When nothing can fail, the binding's value is dropped, and if
    /// that leaves the copied value unshared, the field is taken out of it:
    /// the copy replaces it anyway, and the merge then updates the map in
    /// place.
    fn copy_global_update(
        &mut self,
        program: &Program,
        id: GlobalNameId,
        fields: StructFieldsId,
        operator: GlobalUpdate,
    ) -> VmResult<()> {
        let fields = program
            .struct_fields(fields)
            .expect("validated struct field metadata");
        let last = fields.last().expect("validated updated field");
        let (left, right) = self.pop_pair()?;
        let mut replacements = self.pop_values(fields.len() - 1)?;
        let mut base = self.pop()?;
        if update_cannot_fail(operator, &left, &right)
            && copy_cannot_fail(&base, fields, &replacements)
        {
            self.release_global(id);
            drop(match &mut base {
                Value::Map(map) => map.take_string_field(last),
                Value::Struct(value) => StructValue::take_field(value, last),
                _ => None,
            });
        }
        replacements.push(
            self.apply_update(operator, left, right)
                .map_err(|(kind, message)| self.error_at(kind, message))?,
        );
        #[cfg(feature = "metrics")]
        self.record_copy(&base);
        let value = copy_value(base, fields, &replacements)
            .map_err(|(kind, message)| self.error_at(kind, message))?;
        self.assign_global(program, id, value)
    }

    /// `operator` applied to the two values, or why it cannot be.
    #[cfg_attr(not(feature = "metrics"), allow(clippy::unused_self))]
    pub(super) fn apply_update(
        &self,
        operator: GlobalUpdate,
        left: Value,
        right: Value,
    ) -> Result<Value, (RuntimeErrorKind, String)> {
        match operator {
            GlobalUpdate::Add => {
                #[cfg(feature = "metrics")]
                self.record_add(&left, &right);
                add(left, right)
            }
            GlobalUpdate::Subtract => {
                #[cfg(feature = "metrics")]
                self.record_subtract(&left);
                subtract(left, right)
            }
            GlobalUpdate::Append => {
                #[cfg(feature = "metrics")]
                self.record_list_append(&left);
                list_append(left, right).map_err(|message| (RuntimeErrorKind::Type, message))
            }
        }
    }

    /// Applies `operator` to the two values and assigns the result to
    /// `cell`, which lets go of its value first when nothing can fail, so
    /// that an operand nothing else holds is updated in place. A failure
    /// leaves the cell as it was.
    pub(super) fn update_cell(
        &self,
        cell: &crate::value::BindingCell,
        operator: GlobalUpdate,
        left: Value,
        right: Value,
    ) -> Result<Value, (RuntimeErrorKind, String)> {
        if update_cannot_fail(operator, &left, &right) {
            // Dropped once the cell is no longer borrowed.
            drop(cell.replace(Value::Nil));
        }
        let value = self.apply_update(operator, left, right)?;
        drop(cell.replace(value.clone()));
        Ok(value)
    }

    /// Copies the struct or map under the stack's `fields` replacements with
    /// them, assigns the copy to the module-level `id`, and pushes it.
    fn copy_global(
        &mut self,
        program: &Program,
        id: GlobalNameId,
        fields: StructFieldsId,
    ) -> VmResult<()> {
        let fields = program
            .struct_fields(fields)
            .expect("validated struct field metadata");
        let replacements = self.pop_values(fields.len())?;
        let value = self.pop()?;
        if copy_cannot_fail(&value, fields, &replacements) {
            self.release_global(id);
        }
        #[cfg(feature = "metrics")]
        self.record_copy(&value);
        let value = copy_value(value, fields, &replacements)
            .map_err(|(kind, message)| self.error_at(kind, message))?;
        self.assign_global(program, id, value)
    }

    /// Runs an `UpdateCapture`: applies the operator `code` names to the two
    /// values on the stack, assigns the result to the active closure's
    /// capture `slot`, and pushes it.
    ///
    /// A captured `var` lives in a cell the closures that capture it share,
    /// so `found = found + entry` reads a clone of the cell's value and the
    /// cell keeps its own reference while the operator runs. When the
    /// operation cannot fail, the cell is emptied first, as `release_global`
    /// does for a module-level binding: nothing runs between, and the cell
    /// is assigned at once. A fork cannot change a `var` it captured, as
    /// with `SetCapture`, and the check comes before the cell is touched.
    fn update_capture(&mut self, slot: usize, code: u32) -> VmResult<()> {
        let operator = GlobalUpdate::from_code(code).expect("validated update operator");
        let cell = self
            .frames
            .last()
            .and_then(|frame| frame.closure.captures.get(slot))
            .cloned()
            .ok_or_else(|| {
                self.error_at(
                    RuntimeErrorKind::InvalidBytecode,
                    format!("capture {slot} does not exist"),
                )
            })?;
        #[cfg(feature = "concurrency")]
        if let Some(fork) = self.view.as_ref().and_then(|view| view.fork.as_ref())
            && fork.is_frozen(&cell)
        {
            return Err(self.error_at(
                RuntimeErrorKind::Fork,
                format!(
                    "a fork cannot change a variable it captured from outside it: the fork{} sees a snapshot of it, so the change would never reach the code that declared it; return the value from the fork instead",
                    fork.location()
                ),
            ));
        }
        let (left, right) = self.pop_pair()?;
        let value = self
            .update_cell(&cell, operator, left, right)
            .map_err(|(kind, message)| self.error_at(kind, message))?;
        self.stack.push(value);
        Ok(())
    }

    /// Drops the value of the module-level `id`, which the instruction is
    /// about to replace, so that an operand it shared with is no longer
    /// shared. A binding the active closure has not resolved yet keeps its
    /// value: the instruction then only assigns it.
    fn release_global(&self, id: GlobalNameId) {
        // Dropped once no binding is borrowed.
        drop(self.replace_cached_global(id, Value::Nil));
    }

    /// Assigns `value` to the module-level `id` and pushes it, through the
    /// binding the active closure has resolved, or else by name.
    fn assign_global(&mut self, program: &Program, id: GlobalNameId, value: Value) -> VmResult<()> {
        match self.replace_cached_global(id, value.clone()) {
            Ok(old) => drop(old),
            Err(value) => {
                self.stack.push(value);
                self.set_global(program, id)?;
            }
        }
        self.stack.push(value);
        Ok(())
    }

    /// Replaces the value of the module-level binding `id` when the active
    /// closure has resolved its slot, returning the old value; otherwise
    /// hands `value` back.
    fn replace_cached_global(&self, id: GlobalNameId, value: Value) -> Result<Value, Value> {
        let slot = self
            .frames
            .last()
            .and_then(|frame| frame.closure.global_slots.as_ref())
            .and_then(|slots| slots.get(id.index()))
            .map_or(UNRESOLVED_GLOBAL, crate::sync::Hint::get);
        if slot == UNRESOLVED_GLOBAL {
            return Err(value);
        }
        match self.globals.borrow().value(slot) {
            Value::Binding { cell, name } => {
                // A task with its own view of the variables assigns through
                // it: its own copy of a `task var` in place, so that an
                // update releasing the old value leaves the operand unshared;
                // a fork's snapshot of any other `var` by name, which
                // reports that the fork cannot change it.
                #[cfg(feature = "concurrency")]
                if let Some(view) = &self.view {
                    match name.kind() {
                        crate::variables::BindingKind::TaskVar => {
                            return view.replace_own(crate::variables::VarKey::cell(cell), value);
                        }
                        crate::variables::BindingKind::Var if view.in_fork() => return Err(value),
                        _ => {}
                    }
                }
                #[cfg(not(feature = "concurrency"))]
                let _ = name;
                Ok(cell.replace(value))
            }
            _ => Err(value),
        }
    }
}

/// Whether applying `operator` to `left` and `right` always succeeds.
pub(super) fn update_cannot_fail(operator: GlobalUpdate, left: &Value, right: &Value) -> bool {
    match (operator, left, right) {
        (GlobalUpdate::Add, Value::Map(_), Value::Map(_))
        | (GlobalUpdate::Add, Value::List(_), Value::List(_))
        | (GlobalUpdate::Add, Value::Bytes(_), Value::Bytes(_))
        | (GlobalUpdate::Add, Value::Str(_), _)
        | (GlobalUpdate::Append, Value::List(_), _) => true,
        // A byte, as `:+` on bytes accepts: an integer from 0 through 255,
        // or bytes of length one.
        (GlobalUpdate::Append, Value::Bytes(_), Value::Int(value)) => (0..=255).contains(value),
        (GlobalUpdate::Append, Value::Bytes(_), Value::Bytes(value)) => value.len() == 1,
        (GlobalUpdate::Subtract, Value::Map(_), key) => is_map_key(key),
        _ => false,
    }
}

/// Whether copying `value` with `names` replaced by `replacements`, in order,
/// always succeeds: the names are distinct and, for a struct, all its
/// fields, each given a value its annotation accepts.
pub(super) fn copy_cannot_fail(value: &Value, names: &[String], replacements: &[Value]) -> bool {
    let distinct = names
        .iter()
        .enumerate()
        .all(|(index, name)| !names[..index].contains(name));
    distinct
        && match value {
            Value::Map(_) => true,
            // A field whose annotation is checked fails on a value of
            // another kind; one whose value is not given yet, as an
            // update's last field, may.
            Value::Struct(value) => names.iter().enumerate().all(|(index, name)| {
                value
                    .schema
                    .fields
                    .iter()
                    .find(|field| field.name.as_ref() == name)
                    .is_some_and(|field| match replacements.get(index) {
                        Some(replacement) => field.rejects(replacement, None).is_none(),
                        None => field.check.is_none(),
                    })
            }),
            _ => false,
        }
}
