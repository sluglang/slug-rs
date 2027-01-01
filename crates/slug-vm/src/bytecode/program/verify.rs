//! Verification: the checks a program passes before the VM runs it, over
//! each instruction's operands and metadata, its successors, and the operand
//! stack's height along every path; and the verified view the native tier
//! reads.

use super::super::chunk::CompiledChunk;
#[cfg(feature = "native-hooks")]
use super::super::metadata::SpanId;
use super::super::metadata::{
    Capture, Constant, MatchMapKey, MatchPattern, MatchRest, MatchType, SelectCase,
};
use super::super::op::{Instruction, Op, ReadSource};
use super::Program;
use alloc::string::String;
use alloc::vec::Vec;

/// What verification tracks at an instruction: the operand-stack height and
/// lexical scope depth on entry.
#[derive(Clone, Copy)]
pub(super) struct VerificationState {
    pub(super) height: usize,
    pub(super) scope_depth: usize,
}

/// A chunk as verification sees it; see [`Program::verified_chunk`].
#[cfg(feature = "native-hooks")]
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct VerifiedChunk {
    pub name: String,
    pub arity: usize,
    /// Local slots, parameters first.
    pub locals: usize,
    /// Operand-stack values below the chunk's own at its first instruction.
    pub initial_height: usize,
    /// Whether a call or `recur` with exactly `arity` positional arguments
    /// binds them straight into the parameters: no parameter is variadic.
    pub exact_positional: bool,
    /// Where a `recur` passing every parameter positionally re-enters, past
    /// the entry checks: the first instruction when `None`.
    pub recur_entry: Option<usize>,
    pub constants: Vec<Constant>,
    pub instructions: Vec<VerifiedInstruction>,
}

/// One instruction of a [`VerifiedChunk`].
#[cfg(feature = "native-hooks")]
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct VerifiedInstruction {
    pub op: Op,
    pub span: Option<SpanId>,
    /// Operand-stack height on entry: the lowest any path brings. `None`
    /// when no path reaches the instruction.
    pub height: Option<usize>,
    /// Values the instruction pops, and pushes on its fall-through path.
    pub pops: usize,
    pub pushes: usize,
    /// Where control goes next, each with the stack height it brings.
    pub successors: Vec<(usize, usize)>,
    /// The instruction is a `recur`, which restarts at instruction 0.
    pub recurs: bool,
}

impl Program {
    pub(crate) fn validate(&self, entry: usize) -> Result<(), String> {
        if self.names.len() != self.chunks.len() {
            return Err("program contains duplicate function chunk names".into());
        }
        if let Some(entrypoint) = self.entrypoint
            && self
                .callable_identity(entrypoint.callable_identity)
                .is_none()
        {
            return Err("program entrypoint references missing callable identity".into());
        }
        for (chunk_index, chunk) in self.chunks.iter().enumerate() {
            if chunk
                .callable_identity
                .is_some_and(|identity| self.callable_identity(identity).is_none())
            {
                return Err(format!(
                    "function `{}` references missing callable identity",
                    chunk.name
                ));
            }
            if let Some(error) = chunk.invalid_instructions.values().next() {
                return Err(error.clone());
            }
            if let Some(span) = chunk.code.iter().find_map(|instruction| {
                instruction
                    .span
                    .filter(|span| span.index() >= self.spans.len())
            }) {
                return Err(format!(
                    "function `{}` references missing source span {}",
                    chunk.name,
                    span.index()
                ));
            }
            let code = Self::unpack_code(chunk)?;
            if chunk.locals < chunk.arity {
                return Err(format!(
                    "function `{}` has {} local slots for {} parameters",
                    chunk.name, chunk.locals, chunk.arity
                ));
            }
            if !chunk.parameters.is_empty() && chunk.parameters.len() != chunk.arity {
                return Err(format!(
                    "function `{}` has {} parameter metadata entries for {} parameters",
                    chunk.name,
                    chunk.parameters.len(),
                    chunk.arity
                ));
            }
            for constant in &chunk.constants {
                if let Constant::Function(target) = constant
                    && self.chunk(*target).is_none()
                {
                    return Err(format!(
                        "function `{}` references missing function chunk {target}",
                        chunk.name
                    ));
                }
            }
            for (instruction_index, instruction) in code.iter().enumerate() {
                if let Some(span) = instruction.span
                    && self.span(span).is_none()
                {
                    return Err(format!(
                        "function `{}` instruction {instruction_index} references missing source span {}",
                        chunk.name,
                        span.index()
                    ));
                }
                self.validate_op(instruction_index, chunk, &instruction.op)?;
            }
            let initial_stack = if chunk_index == entry {
                0
            } else {
                chunk
                    .arity
                    .checked_add(1)
                    .ok_or_else(|| format!("function `{}` has too many parameters", chunk.name))?
            };
            self.validate_stack(chunk, &code, initial_stack)?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn validate_op(
        &self,
        instruction_index: usize,
        chunk: &CompiledChunk,
        op: &Op,
    ) -> Result<(), String> {
        let location = || format!("function `{}` instruction {instruction_index}", chunk.name);
        match op {
            Op::Call(count) if count.checked_add(1).is_none() => {
                Err("call argument count is too large".into())
            }
            Op::Map(count) if count.checked_mul(2).is_none() => {
                Err(format!("{} has too many map operands", location()))
            }
            Op::Constant(index) if chunk.constants.get(*index).is_none() => Err(format!(
                "{} references missing constant {index}",
                location()
            )),
            Op::Pack { layout, count }
                if !matches!(
                    chunk.constants.get(*layout),
                    Some(Constant::Value(crate::Value::Bytes(bytes)))
                        if crate::bytecode::pack_fields(bytes) == Some(*count)
                ) =>
            {
                Err(format!(
                    "{} references missing bytes layout constant {layout}",
                    location()
                ))
            }
            Op::CheckFailed(index) | Op::CheckKinds { message: index, .. }
                if !matches!(
                    chunk.constants.get(*index),
                    Some(Constant::Value(crate::Value::Str(_)))
                ) =>
            {
                Err(format!(
                    "{} references missing check message constant {index}",
                    location()
                ))
            }
            Op::GetIndexConstant(index)
                if !matches!(chunk.constants.get(*index), Some(Constant::Value(_))) =>
            {
                Err(format!(
                    "{} references missing index constant {index}",
                    location()
                ))
            }
            Op::LocalConstantBinary { constant, .. }
            | Op::ConstantBinary { constant, .. }
            | Op::ReadIndexConstant { constant, .. }
                if !matches!(chunk.constants.get(*constant), Some(Constant::Value(_))) =>
            {
                Err(format!(
                    "{} references missing operand constant {constant}",
                    location()
                ))
            }
            Op::GetLocal(slot)
            | Op::SetLocal(slot)
            | Op::JumpIfProvided { slot, .. }
            | Op::LocalConstantBinary { slot, .. }
            | Op::ReadIndex {
                source: ReadSource::Local(slot),
            }
            | Op::ReadIndexConstant {
                source: ReadSource::Local(slot),
                ..
            } if *slot >= chunk.locals => {
                Err(format!("{} references missing local {slot}", location()))
            }
            Op::Jump(target)
            | Op::JumpIfFalse(target)
            | Op::JumpIfFalsePop(target)
            | Op::JumpIfProvided { target, .. }
            | Op::MatchCase { target, .. }
            | Op::MatchLocals { target, .. }
                if *target >= chunk.code.len() =>
            {
                Err(format!(
                    "{} jumps to missing instruction {target}",
                    location()
                ))
            }
            // The compiler emits only forward jumps; loops restart through
            // `recur`. Verification and last-read analysis rely on it to
            // settle in one pass.
            Op::Jump(target)
            | Op::JumpIfFalse(target)
            | Op::JumpIfFalsePop(target)
            | Op::JumpIfProvided { target, .. }
            | Op::MatchCase { target, .. }
            | Op::MatchLocals { target, .. }
                if *target <= instruction_index =>
            {
                Err(format!(
                    "{} jumps backward to instruction {target}",
                    location()
                ))
            }
            Op::GetGlobal(id)
            | Op::DefineGlobal(id)
            | Op::SetGlobal(id)
            | Op::CallGlobal { name: id, .. }
            | Op::UpdateGlobal { name: id, .. }
            | Op::CopyGlobal { name: id, .. }
            | Op::CopyGlobalUpdate { name: id, .. }
            | Op::ReadIndex {
                source: ReadSource::Global(id),
            }
            | Op::ReadIndexConstant {
                source: ReadSource::Global(id),
                ..
            } if self.global_name(*id).is_none() => Err(format!(
                "{} references missing global name metadata",
                location()
            )),
            Op::MakeClosure {
                chunk: target,
                captures,
            } if self.chunk(*target).is_none() => Err(format!(
                "{} references missing function chunk {target}",
                location()
            )),
            Op::MakeClosure { captures, .. } if self.capture_list(*captures).is_none() => Err(
                format!("{} references missing capture metadata", location()),
            ),
            Op::MakeClosure { captures, .. }
                if self.capture_list(*captures).is_some_and(|captures| {
                    captures.iter().any(
                        |capture| matches!(capture, Capture::Local(slot) if *slot >= chunk.locals),
                    )
                }) =>
            {
                Err(format!("{} captures a missing local", location()))
            }
            Op::StructSchema(id) if self.schema_fields(*id).is_none() => Err(format!(
                "{} references missing schema field metadata",
                location()
            )),
            Op::Struct(id)
            | Op::StructCopy(id)
            | Op::CopyGlobal { fields: id, .. }
            | Op::CopyGlobalUpdate { fields: id, .. }
                if self.struct_fields(*id).is_none() =>
            {
                Err(format!(
                    "{} references missing struct field metadata",
                    location()
                ))
            }
            Op::CopyGlobalUpdate { fields: id, .. }
                if self.struct_fields(*id).is_some_and(<[String]>::is_empty) =>
            {
                Err(format!("{} updates no copied field", location()))
            }
            Op::Interpolate(id) if self.interpolation(*id).is_none() => Err(format!(
                "{} references missing interpolation metadata",
                location()
            )),
            Op::ListSpread(id) if self.list_spread(*id).is_none() => Err(format!(
                "{} references missing list spread metadata",
                location()
            )),
            Op::CallSpread(id) | Op::PipelineCall(id) | Op::Import(id) | Op::Recur(id)
                if self.call_arguments(*id).is_none() =>
            {
                Err(format!("{} references missing call metadata", location()))
            }
            Op::CallSelected(id) | Op::PipelineCallSelected(id) => {
                let (kinds, identity) = self.selected_call(*id).ok_or_else(|| {
                    format!("{} references missing selected call metadata", location())
                })?;
                if self.call_arguments(kinds).is_none() {
                    return Err(format!("{} references missing call metadata", location()));
                }
                if self.callable_identity(identity).is_none() {
                    return Err("selected callable identity does not exist".into());
                }
                Ok(())
            }
            Op::Select(id) if self.select_cases(*id).is_none() => {
                Err(format!("{} references missing select metadata", location()))
            }
            Op::RecordModuleTag {
                declaration, tag, ..
            } if self
                .declarations
                .get(*declaration)
                .is_none_or(|declaration| declaration.tags.get(*tag).is_none()) =>
            {
                Err(format!(
                    "{} references missing module tag metadata",
                    location()
                ))
            }
            Op::Select(id) if self.select_cases(*id).is_some_and(<[SelectCase]>::is_empty) => {
                Err(format!("{} has no select cases", location()))
            }
            Op::TryMatch {
                pattern,
                bindings,
                operands,
            } => {
                if operands.checked_add(1).is_none() || bindings.checked_add(1).is_none() {
                    return Err("match stack count is too large".into());
                }
                let pattern = self.match_pattern(*pattern).ok_or_else(|| {
                    format!("{} references missing match pattern metadata", location())
                })?;
                Self::validate_pattern(pattern, *operands)?;
                if Self::pattern_bindings(pattern) != Some(*bindings) {
                    return Err("match pattern binding count is invalid".into());
                }
                Ok(())
            }
            Op::MatchLocals {
                pattern, operands, ..
            } => {
                let pattern = self.match_pattern(*pattern).ok_or_else(|| {
                    format!("{} references missing match pattern metadata", location())
                })?;
                Self::validate_local_list_pattern(pattern, *operands, chunk.locals)
            }
            Op::MatchCase {
                pattern, operands, ..
            } => {
                if operands.checked_add(1).is_none() {
                    return Err("match stack count is too large".into());
                }
                let pattern = self.match_pattern(*pattern).ok_or_else(|| {
                    format!("{} references missing match pattern metadata", location())
                })?;
                Self::validate_pattern(pattern, *operands)?;
                Self::pattern_bindings(pattern)
                    .and_then(|bindings| bindings.checked_add(1))
                    .map(|_| ())
                    .ok_or_else(|| "match pattern binding count is invalid".into())
            }
            _ => Ok(()),
        }
    }

    /// A `MatchLocals` pattern is a list whose items each read a local.
    pub(super) fn validate_local_list_pattern(
        pattern: &MatchPattern,
        operands: usize,
        locals: usize,
    ) -> Result<(), String> {
        let MatchPattern::List { items, .. } = pattern else {
            return Err("local match pattern is not a list".into());
        };
        if items.len() > locals {
            return Err("local match pattern reads a missing local".into());
        }
        Self::validate_pattern(pattern, operands)?;
        Self::pattern_bindings(pattern)
            .map(|_| ())
            .ok_or_else(|| "match pattern binding count is invalid".into())
    }

    pub(super) fn validate_pattern(pattern: &MatchPattern, operands: usize) -> Result<(), String> {
        let operand = |index: usize| {
            (index < operands)
                .then_some(())
                .ok_or_else(|| format!("match pattern operand {index} does not exist"))
        };
        match pattern {
            MatchPattern::Literal(_) | MatchPattern::Wildcard | MatchPattern::Binding => Ok(()),
            MatchPattern::Enum(index) | MatchPattern::Pinned(index) => operand(*index),
            MatchPattern::At(pattern) => Self::validate_pattern(pattern, operands),
            MatchPattern::Alternatives(patterns) => patterns
                .iter()
                .try_for_each(|pattern| Self::validate_pattern(pattern, operands)),
            MatchPattern::List { items, .. } => items
                .iter()
                .try_for_each(|pattern| Self::validate_pattern(pattern, operands)),
            MatchPattern::Map { entries, .. } => entries.iter().try_for_each(|(key, pattern)| {
                if let MatchMapKey::Operand(index) = key {
                    operand(*index)?;
                }
                Self::validate_pattern(pattern, operands)
            }),
            MatchPattern::Constrained {
                pattern,
                constraint,
            } => {
                Self::validate_pattern(pattern, operands)?;
                Self::validate_match_type(constraint, operands)
            }
            MatchPattern::Bytes { layout, fields } => {
                if crate::bytecode::pattern_fields(layout) != Some(fields.len()) {
                    return Err("match pattern has no bytes layout for its fields".into());
                }
                fields
                    .iter()
                    .try_for_each(|pattern| Self::validate_pattern(pattern, operands))
            }
        }
    }

    pub(super) fn validate_match_type(kind: &MatchType, operands: usize) -> Result<(), String> {
        Self::validate_match_type_in(kind, operands, 0)
    }

    /// Validates `kind` inside `recursive` enclosing recursive types.
    pub(super) fn validate_match_type_in(
        kind: &MatchType,
        operands: usize,
        recursive: usize,
    ) -> Result<(), String> {
        let each = |kinds: &mut dyn Iterator<Item = &MatchType>, recursive| {
            for kind in kinds {
                Self::validate_match_type_in(kind, operands, recursive)?;
            }
            Ok(())
        };
        match kind {
            MatchType::List(Some(element)) => {
                Self::validate_match_type_in(element, operands, recursive)
            }
            MatchType::Map(Some((key, value))) => {
                Self::validate_match_type_in(key, operands, recursive)?;
                Self::validate_match_type_in(value, operands, recursive)
            }
            MatchType::Struct(Some(index)) => (*index < operands)
                .then_some(())
                .ok_or_else(|| format!("match pattern operand {index} does not exist")),
            MatchType::Union(members) | MatchType::Tuple(members) => {
                each(&mut members.iter(), recursive)
            }
            MatchType::Record(fields) | MatchType::ExactRecord(fields) => {
                each(&mut fields.iter().map(|(_, field)| field), recursive)
            }
            MatchType::Recursive(body) => {
                Self::validate_match_type_in(body, operands, recursive + 1)
            }
            MatchType::Recur(index) => (*index < recursive)
                .then_some(())
                .ok_or_else(|| format!("match recursion {index} has no enclosing type")),
            MatchType::Fields(base, fields) => {
                Self::validate_match_type_in(base, operands, recursive)?;
                each(&mut fields.iter().map(|(_, field)| field), recursive)
            }
            _ => Ok(()),
        }
    }

    pub(super) fn pattern_bindings(pattern: &MatchPattern) -> Option<usize> {
        match pattern {
            MatchPattern::Literal(_)
            | MatchPattern::Enum(_)
            | MatchPattern::Wildcard
            | MatchPattern::Pinned(_) => Some(0),
            MatchPattern::Binding => Some(1),
            MatchPattern::At(pattern) => Self::pattern_bindings(pattern)?.checked_add(1),
            MatchPattern::Alternatives(patterns) => {
                let mut counts = patterns.iter().map(Self::pattern_bindings);
                let count = counts.next()??;
                counts.all(|next| next == Some(count)).then_some(count)
            }
            MatchPattern::List { items, rest } => items.iter().try_fold(
                usize::from(*rest == MatchRest::Binding),
                |count, pattern| count.checked_add(Self::pattern_bindings(pattern)?),
            ),
            MatchPattern::Map { entries, rest, .. } => entries.iter().try_fold(
                usize::from(*rest == MatchRest::Binding),
                |count, (_, pattern)| count.checked_add(Self::pattern_bindings(pattern)?),
            ),
            MatchPattern::Constrained { pattern, .. } => Self::pattern_bindings(pattern),
            MatchPattern::Bytes { fields, .. } => {
                fields.iter().try_fold(0_usize, |count, field| {
                    count.checked_add(Self::pattern_bindings(field)?)
                })
            }
        }
    }

    /// Checks every reachable instruction's operand-stack height and scope
    /// depth. Jumps go forward (checked by `validate_op`), so one pass in
    /// instruction order sees every predecessor first, and only `recur`
    /// returns to instruction 0, with the entry state. Where paths join, the
    /// lowest height is kept. Each instruction keeps two integers, so memory
    /// is linear in the chunk's length.
    /// The instructions `op` continues at, with their stack heights, or
    /// `None` for a `recur` restart.
    pub(super) fn successors(
        op: &Op,
        height: usize,
        remaining: usize,
        next: Option<(usize, usize)>,
    ) -> Option<Vec<(usize, usize)>> {
        Some(match op {
            Op::Return
            | Op::Throw
            | Op::MatchFailure { .. }
            | Op::CheckFailed(_)
            | Op::NotImplemented => Vec::new(),
            Op::Recur(_) | Op::RecurPositional(_) => return None,
            Op::Jump(target) => vec![(*target, height)],
            Op::JumpIfFalse(target)
            | Op::JumpIfFalsePop(target)
            | Op::JumpIfProvided { target, .. } => [Some((*target, height)), next]
                .into_iter()
                .flatten()
                .collect(),
            // A failed match jumps with only the matched value left.
            Op::MatchCase { target, .. } => [Some((*target, remaining + 1)), next]
                .into_iter()
                .flatten()
                .collect(),
            // `MatchLocals` has no subject, so a failure leaves nothing.
            Op::MatchLocals { target, .. } => [Some((*target, remaining)), next]
                .into_iter()
                .flatten()
                .collect(),
            _ => next.into_iter().collect(),
        })
    }

    pub(super) fn validate_stack(
        &self,
        chunk: &CompiledChunk,
        code: &[Instruction],
        initial_stack: usize,
    ) -> Result<(), String> {
        let states = self.stack_states(chunk, code, initial_stack)?;
        // A `recur` re-enters there with the stack as at the first
        // instruction and the frame's own scope.
        let entry = chunk.recur_entry;
        if entry != 0
            && !states.get(entry).is_some_and(|state| {
                state.is_some_and(|state| state.height == initial_stack && state.scope_depth == 0)
            })
        {
            return Err(format!(
                "function `{}` re-enters at instruction {entry}, which is not its entry state",
                chunk.name
            ));
        }
        Ok(())
    }

    /// Each instruction's verified state on entry, or `None` for an
    /// instruction no path reaches.
    pub(super) fn stack_states(
        &self,
        chunk: &CompiledChunk,
        code: &[Instruction],
        initial_stack: usize,
    ) -> Result<Vec<Option<VerificationState>>, String> {
        if code.is_empty() {
            return Err(format!(
                "function `{}` falls through without Return",
                chunk.name
            ));
        }
        let entry = VerificationState {
            height: initial_stack,
            scope_depth: 0,
        };
        let mut states = vec![None; code.len()];
        states[0] = Some(entry);
        for (index, instruction) in code.iter().enumerate() {
            let Some(state) = states[index] else {
                continue;
            };
            let (pops, pushes) = self.stack_effect(&instruction.op);
            let Some(remaining) = state.height.checked_sub(pops) else {
                return Err(format!(
                    "function `{}` instruction {index} requires {pops} stack values, has {}",
                    chunk.name, state.height
                ));
            };
            let height = remaining.checked_add(pushes).ok_or_else(|| {
                format!(
                    "function `{}` instruction {index} has too many stack values",
                    chunk.name
                )
            })?;
            let scope_depth = match instruction.op {
                Op::EnterScope => state.scope_depth.checked_add(1).ok_or_else(|| {
                    format!(
                        "function `{}` instruction {index} has too many scopes",
                        chunk.name
                    )
                })?,
                Op::LeaveScope => state.scope_depth.checked_sub(1).ok_or_else(|| {
                    format!(
                        "function `{}` instruction {index} leaves no active scope",
                        chunk.name
                    )
                })?,
                _ => state.scope_depth,
            };
            let next = (index + 1 < code.len()).then_some((index + 1, height));
            // `recur` restarts at instruction 0 with the entry state, which
            // that instruction already has.
            let Some(successors) = Self::successors(&instruction.op, height, remaining, next)
            else {
                continue;
            };
            if successors.is_empty()
                && !matches!(
                    instruction.op,
                    Op::Return
                        | Op::Throw
                        | Op::MatchFailure { .. }
                        | Op::CheckFailed(_)
                        | Op::NotImplemented
                )
            {
                return Err(format!(
                    "function `{}` instruction {index} falls through without Return",
                    chunk.name
                ));
            }
            for (successor, height) in successors {
                match &mut states[successor] {
                    Some(existing) => {
                        if existing.scope_depth != scope_depth {
                            return Err(format!(
                                "function `{}` instruction {successor} has inconsistent scope depth",
                                chunk.name
                            ));
                        }
                        existing.height = existing.height.min(height);
                    }
                    slot @ None => {
                        *slot = Some(VerificationState {
                            height,
                            scope_depth,
                        });
                    }
                }
            }
        }
        Ok(states)
    }

    /// Chunk `index` as verification sees it, for the native tier's lift:
    /// each instruction unpacked, with its operand-stack height on entry and
    /// the stack effect and successors verification gives it. Every chunk
    /// starts with `arity + 1` values below its own, as verification assumes
    /// of a function; the module body has none, which only means its
    /// heights here are one higher than its own verification's.
    ///
    /// # Errors
    ///
    /// Returns a message when the chunk is missing or does not verify.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    pub fn verified_chunk(&self, index: usize) -> Result<VerifiedChunk, String> {
        let compiled = self
            .chunk(index)
            .ok_or_else(|| format!("missing function chunk {index}"))?;
        let code = Self::unpack_code(compiled)?;
        let initial_height = compiled
            .arity
            .checked_add(1)
            .ok_or_else(|| format!("function `{}` has too many parameters", compiled.name))?;
        let states = self.stack_states(compiled, &code, initial_height)?;
        let instructions = code
            .into_iter()
            .zip(states)
            .enumerate()
            .map(|(index, (instruction, state))| {
                let (pops, pushes) = self.stack_effect(&instruction.op);
                let (height, successors) = match state {
                    Some(state) => {
                        let remaining = state.height - pops;
                        let next = (index + 1 < compiled.code.len())
                            .then_some((index + 1, remaining + pushes));
                        let successors =
                            Self::successors(&instruction.op, remaining + pushes, remaining, next);
                        (Some(state.height), successors)
                    }
                    None => (None, Some(Vec::new())),
                };
                VerifiedInstruction {
                    op: instruction.op,
                    span: instruction.span,
                    height,
                    pops,
                    pushes,
                    recurs: successors.is_none(),
                    successors: successors.unwrap_or_default(),
                }
            })
            .collect();
        Ok(VerifiedChunk {
            name: compiled.name.clone(),
            arity: compiled.arity,
            locals: compiled.locals,
            initial_height,
            exact_positional: compiled.binds_full_positional_calls,
            recur_entry: (compiled.recur_entry != 0).then_some(compiled.recur_entry),
            constants: compiled.constants.clone(),
            instructions,
        })
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn stack_effect(&self, op: &Op) -> (usize, usize) {
        match op {
            Op::Constant(_)
            | Op::Nil
            | Op::True
            | Op::False
            | Op::GetLocal(_)
            | Op::LocalConstantBinary { .. }
            | Op::GetCapture(_)
            | Op::GetGlobal(_)
            | Op::ReadIndexConstant { .. }
            | Op::MakeClosure { .. } => (0, 1),
            Op::Interpolate(id) => (
                self.interpolation(*id)
                    .expect("validated interpolation metadata")
                    .len()
                    .saturating_sub(1),
                1,
            ),
            Op::Pop
            | Op::SetLocal(_)
            | Op::SetCapture(_)
            | Op::DefineGlobal(_)
            | Op::SetGlobal(_)
            | Op::DefineMapGlobals
            | Op::Defer { .. }
            | Op::JumpIfFalsePop(_)
            | Op::Throw
            | Op::Return => (1, 0),
            Op::Duplicate => (1, 2),
            Op::RecordModuleTag { arguments, .. } => (*arguments, 0),
            Op::List(count) | Op::CallGlobal { count, .. } | Op::Pack { count, .. } => (*count, 1),
            Op::ListSpread(id) => (
                self.list_spread(*id)
                    .expect("validated list spread metadata")
                    .len(),
                1,
            ),
            Op::Map(count) => (count.saturating_mul(2), 1),
            Op::StructSchema(id) => (
                self.schema_fields(*id)
                    .expect("validated schema field metadata")
                    .fields
                    .iter()
                    .filter(|field| field.has_default)
                    .count(),
                1,
            ),
            Op::Struct(id) | Op::StructCopy(id) | Op::CopyGlobal { fields: id, .. } => (
                self.struct_fields(*id)
                    .expect("validated struct field metadata")
                    .len()
                    + 1,
                1,
            ),
            // The base, every replacement but the last, and the last's two
            // operands.
            Op::CopyGlobalUpdate { fields: id, .. } => (
                self.struct_fields(*id)
                    .expect("validated struct field metadata")
                    .len()
                    + 2,
                1,
            ),
            Op::CombineOverloads
            | Op::GetIndex
            | Op::UpdateGlobal { .. }
            | Op::UpdateCapture { .. }
            | Op::Add
            | Op::AddNum
            | Op::Subtract
            | Op::SubtractNum
            | Op::Multiply
            | Op::MultiplyNum
            | Op::Divide
            | Op::DivideNum
            | Op::Modulo
            | Op::ModuloNum
            | Op::BitAnd
            | Op::BitOr
            | Op::BitXor
            | Op::ShiftLeft
            | Op::ShiftRight
            | Op::ListAppend
            | Op::ListPrepend
            | Op::Equal
            | Op::Greater
            | Op::GreaterNum
            | Op::Less
            | Op::LessNum
            | Op::GuardGreater
            | Op::GuardLess => (2, 1),
            Op::GetSlice {
                has_start,
                has_end,
                has_step,
            } => (
                1 + usize::from(*has_start) + usize::from(*has_end) + usize::from(*has_step),
                1,
            ),
            Op::Negate
            | Op::Not
            | Op::BitNot
            | Op::Spawn
            | Op::Fork
            | Op::SelectApply
            | Op::GetIndexConstant(_)
            | Op::ReadIndex { .. }
            | Op::ConstantBinary { .. } => (1, 1),
            Op::Jump(_)
            | Op::JumpIfFalse(_)
            | Op::JumpIfProvided { .. }
            | Op::EnterScope
            | Op::LeaveScope
            | Op::MatchFailure { .. }
            | Op::CheckFailed(_)
            | Op::CheckKinds { .. }
            | Op::NotImplemented => (0, 0),
            Op::Call(count) | Op::CallPositional(count) | Op::CallPositionalProven(count) => {
                (count.checked_add(1).unwrap_or(0), 1)
            }
            Op::CallSpread(id) => (
                self.call_arguments(*id)
                    .expect("validated call metadata")
                    .len()
                    + 1,
                1,
            ),
            Op::CallSelected(id) => (
                self.call_arguments(
                    self.selected_call(*id)
                        .expect("validated selected call metadata")
                        .0,
                )
                .expect("validated call metadata")
                .len()
                    + 1,
                1,
            ),
            Op::PipelineCall(id) => (
                self.call_arguments(*id)
                    .expect("validated call metadata")
                    .len()
                    + 2,
                1,
            ),
            Op::PipelineCallSelected(id) => (
                self.call_arguments(
                    self.selected_call(*id)
                        .expect("validated selected call metadata")
                        .0,
                )
                .expect("validated call metadata")
                .len()
                    + 2,
                1,
            ),
            Op::Import(id) => (
                self.call_arguments(*id)
                    .expect("validated call metadata")
                    .len(),
                1,
            ),
            Op::Nursery { has_limit } => (1 + usize::from(*has_limit), 1),
            Op::Select(id) => (
                self.select_cases(*id)
                    .expect("validated select metadata")
                    .iter()
                    .map(|case| match case {
                        SelectCase::Receive { has_handler }
                        | SelectCase::After { has_handler }
                        | SelectCase::Await { has_handler } => 1 + usize::from(*has_handler),
                        SelectCase::Send { has_handler } => 2 + usize::from(*has_handler),
                        SelectCase::Default { has_handler } => usize::from(*has_handler),
                    })
                    .sum(),
                1,
            ),
            Op::TryMatch {
                bindings, operands, ..
            } => (operands + 1, bindings + 1),
            // The value under the operands stays; the effect is the success
            // path's, and `validate_stack` gives the failure jump its own.
            Op::MatchLocals {
                pattern, operands, ..
            } => (
                *operands,
                Self::pattern_bindings(
                    self.match_pattern(*pattern)
                        .expect("validated match pattern metadata"),
                )
                .expect("validated match pattern"),
            ),
            Op::MatchCase {
                pattern, operands, ..
            } => (
                operands + 1,
                Self::pattern_bindings(
                    self.match_pattern(*pattern)
                        .expect("validated match pattern metadata"),
                )
                .expect("validated match pattern")
                    + 1,
            ),
            Op::Recur(id) => (
                self.call_arguments(*id)
                    .expect("validated call metadata")
                    .len(),
                0,
            ),
            Op::RecurPositional(count) => (*count, 0),
        }
    }
}
