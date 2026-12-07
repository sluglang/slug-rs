//! Packing instructions to the compact form chunks store, and unpacking
//! them back to `Instruction`s and `Chunk`s.

use super::super::chunk::{Chunk, CompiledChunk, PackedInstruction, PackedOpcode};
use super::super::liveness::MOVE_LOCAL_OPERAND;
use super::super::metadata::{
    CallArgumentsId, CaptureListId, GlobalNameId, InterpolationId, ListSpreadId, MatchPatternId,
    SchemaFieldsId, SelectCasesId, SelectedCallId, StructFieldsId,
};
use super::super::op::{BinaryOperator, DeferMode, GlobalUpdate, Instruction, Op, ReadSource};
use super::Program;
use crate::platform::HashMap;
use alloc::string::String;
use alloc::vec::Vec;

impl Program {
    #[allow(clippy::too_many_lines)]
    pub(super) fn pack_instruction(instruction: &Instruction) -> PackedInstruction {
        // Builder programs are intentionally malformed-testable; validation
        // still observes the builder form during this transition.
        let operand = |value: usize| u32::try_from(value).unwrap_or(u32::MAX);
        let (opcode, a, b, c) = match &instruction.op {
            Op::Constant(v) => (PackedOpcode::Constant, operand(*v), 0, 0),
            Op::InterpolatePooled(v) => (PackedOpcode::Interpolate, v.0, 0, 0),
            Op::Nil => (PackedOpcode::Nil, 0, 0, 0),
            Op::True => (PackedOpcode::True, 0, 0, 0),
            Op::False => (PackedOpcode::False, 0, 0, 0),
            Op::Pop => (PackedOpcode::Pop, 0, 0, 0),
            Op::Duplicate => (PackedOpcode::Duplicate, 0, 0, 0),
            Op::GetLocal(v) => (PackedOpcode::GetLocal, operand(*v), 0, 0),
            Op::SetLocal(v) => (PackedOpcode::SetLocal, operand(*v), 0, 0),
            Op::GetCapture(v) => (PackedOpcode::GetCapture, operand(*v), 0, 0),
            Op::SetCapture(v) => (PackedOpcode::SetCapture, operand(*v), 0, 0),
            Op::UpdateCapture { slot, operator } => (
                PackedOpcode::UpdateCapture,
                operand(*slot),
                operator.code(),
                0,
            ),
            Op::GetGlobalPooled(v) => (PackedOpcode::GetGlobal, v.0, 0, 0),
            Op::NotImplemented => (PackedOpcode::NotImplemented, 0, 0, 0),
            Op::DefineGlobalPooled(v) => (PackedOpcode::DefineGlobal, v.0, 0, 0),
            Op::CombineOverloads => (PackedOpcode::CombineOverloads, 0, 0, 0),
            Op::DefineMapGlobals => (PackedOpcode::DefineMapGlobals, 0, 0, 0),
            Op::RecordModuleTag {
                declaration,
                tag,
                arguments,
            } => (
                PackedOpcode::RecordModuleTag,
                operand(*declaration),
                operand(*tag),
                operand(*arguments),
            ),
            Op::SetGlobalPooled(v) => (PackedOpcode::SetGlobal, v.0, 0, 0),
            Op::MakeClosurePooled { chunk, captures } => {
                (PackedOpcode::MakeClosure, operand(*chunk), captures.0, 0)
            }
            Op::List(v) => (PackedOpcode::List, operand(*v), 0, 0),
            Op::ListSpreadPooled(v) => (PackedOpcode::ListSpread, v.0, 0, 0),
            Op::Map(v) => (PackedOpcode::Map, operand(*v), 0, 0),
            Op::StructSchemaPooled(v) => (PackedOpcode::StructSchema, v.0, 0, 0),
            Op::StructPooled(v) => (PackedOpcode::Struct, v.0, 0, 0),
            Op::StructCopyPooled(v) => (PackedOpcode::StructCopy, v.0, 0, 0),
            Op::UpdateGlobalPooled { name, operator } => {
                (PackedOpcode::UpdateGlobal, name.0, operator.code(), 0)
            }
            Op::CopyGlobalPooled { name, fields } => {
                (PackedOpcode::CopyGlobal, name.0, fields.0, 0)
            }
            Op::CopyGlobalUpdatePooled {
                name,
                fields,
                operator,
            } => (
                PackedOpcode::CopyGlobalUpdate,
                name.0,
                fields.0,
                operator.code(),
            ),
            Op::GetIndex => (PackedOpcode::GetIndex, 0, 0, 0),
            Op::GetIndexConstant(v) => (PackedOpcode::GetIndexConstant, operand(*v), 0, 0),
            Op::ReadIndex { source } => {
                let (kind, a) = source.packed().expect("installed read sources are pooled");
                (PackedOpcode::ReadIndex, a, kind, 0)
            }
            Op::ReadIndexConstant { source, constant } => {
                let (kind, a) = source.packed().expect("installed read sources are pooled");
                (PackedOpcode::ReadIndexConstant, a, kind, operand(*constant))
            }
            Op::GetSlice {
                has_start,
                has_end,
                has_step,
            } => (
                PackedOpcode::GetSlice,
                u32::from(*has_start),
                u32::from(*has_end),
                u32::from(*has_step),
            ),
            Op::Add => (PackedOpcode::Add, 0, 0, 0),
            Op::AddNum => (PackedOpcode::AddNum, 0, 0, 0),
            Op::Subtract => (PackedOpcode::Subtract, 0, 0, 0),
            Op::SubtractNum => (PackedOpcode::SubtractNum, 0, 0, 0),
            Op::Multiply => (PackedOpcode::Multiply, 0, 0, 0),
            Op::MultiplyNum => (PackedOpcode::MultiplyNum, 0, 0, 0),
            Op::Divide => (PackedOpcode::Divide, 0, 0, 0),
            Op::DivideNum => (PackedOpcode::DivideNum, 0, 0, 0),
            Op::Modulo => (PackedOpcode::Modulo, 0, 0, 0),
            Op::ModuloNum => (PackedOpcode::ModuloNum, 0, 0, 0),
            Op::BitAnd => (PackedOpcode::BitAnd, 0, 0, 0),
            Op::BitOr => (PackedOpcode::BitOr, 0, 0, 0),
            Op::BitXor => (PackedOpcode::BitXor, 0, 0, 0),
            Op::ShiftLeft => (PackedOpcode::ShiftLeft, 0, 0, 0),
            Op::ShiftRight => (PackedOpcode::ShiftRight, 0, 0, 0),
            Op::ListAppend => (PackedOpcode::ListAppend, 0, 0, 0),
            Op::ListPrepend => (PackedOpcode::ListPrepend, 0, 0, 0),
            Op::Negate => (PackedOpcode::Negate, 0, 0, 0),
            Op::Not => (PackedOpcode::Not, 0, 0, 0),
            Op::BitNot => (PackedOpcode::BitNot, 0, 0, 0),
            Op::Equal => (PackedOpcode::Equal, 0, 0, 0),
            Op::Greater => (PackedOpcode::Greater, 0, 0, 0),
            Op::GreaterNum => (PackedOpcode::GreaterNum, 0, 0, 0),
            Op::Less => (PackedOpcode::Less, 0, 0, 0),
            Op::LessNum => (PackedOpcode::LessNum, 0, 0, 0),
            Op::GuardGreater => (PackedOpcode::GuardGreater, 0, 0, 0),
            Op::GuardLess => (PackedOpcode::GuardLess, 0, 0, 0),
            Op::Jump(v) => (PackedOpcode::Jump, operand(*v), 0, 0),
            Op::JumpIfFalse(v) => (PackedOpcode::JumpIfFalse, operand(*v), 0, 0),
            Op::JumpIfFalsePop(v) => (PackedOpcode::JumpIfFalsePop, operand(*v), 0, 0),
            Op::LocalConstantBinary {
                slot,
                constant,
                operator,
            } => (
                PackedOpcode::LocalConstantBinary,
                operand(*slot),
                operand(*constant),
                operator.code(),
            ),
            Op::ConstantBinary { constant, operator } => (
                PackedOpcode::ConstantBinary,
                0,
                operand(*constant),
                operator.code(),
            ),
            Op::JumpIfProvided { slot, target } => (
                PackedOpcode::JumpIfProvided,
                operand(*slot),
                operand(*target),
                0,
            ),
            Op::Call(v) => (PackedOpcode::Call, operand(*v), 0, 0),
            Op::CallPositional(v) => (PackedOpcode::CallPositional, operand(*v), 0, 0),
            // `b` marks a proven call, which older artifacts never have.
            Op::CallPositionalProven(v) => (PackedOpcode::CallPositional, operand(*v), 1, 0),
            // `c` holds the signature constant plus one, so zero is none.
            Op::CallPositionalResult { count, signature } => (
                PackedOpcode::CallPositional,
                operand(*count),
                0,
                operand(signature + 1),
            ),
            Op::CallGlobalPooled {
                name,
                count,
                proven,
            } => (
                PackedOpcode::CallGlobal,
                name.0,
                operand(*count),
                u32::from(*proven),
            ),
            Op::CallSpreadPooled(v) => (PackedOpcode::CallSpread, v.0, 0, 0),
            Op::CallSelectedPooled(v) => (PackedOpcode::CallSelected, v.0, 0, 0),
            Op::PipelineCallPooled(v) => (PackedOpcode::PipelineCall, v.0, 0, 0),
            Op::PipelineCallSelectedPooled(v) => (PackedOpcode::PipelineCallSelected, v.0, 0, 0),
            Op::ImportPooled(v) => (PackedOpcode::Import, v.0, 0, 0),
            Op::Spawn => (PackedOpcode::Spawn, 0, 0, 0),
            Op::Fork => (PackedOpcode::Fork, 0, 0, 0),
            Op::Nursery { has_limit } => (PackedOpcode::Nursery, u32::from(*has_limit), 0, 0),
            Op::SelectPooled(v) => (PackedOpcode::Select, v.0, 0, 0),
            Op::SelectApply => (PackedOpcode::SelectApply, 0, 0, 0),
            Op::TryMatchPooled {
                pattern,
                bindings,
                operands,
            } => (
                PackedOpcode::TryMatch,
                pattern.0,
                operand(*bindings),
                operand(*operands),
            ),
            Op::MatchCasePooled {
                pattern,
                operands,
                target,
            } => (
                PackedOpcode::MatchCase,
                pattern.0,
                operand(*target),
                operand(*operands),
            ),
            Op::MatchLocalsPooled {
                pattern,
                operands,
                target,
            } => (
                PackedOpcode::MatchLocals,
                pattern.0,
                operand(*target),
                operand(*operands),
            ),
            Op::MatchFailure { unmatched } => {
                (PackedOpcode::MatchFailure, u32::from(*unmatched), 0, 0)
            }
            Op::CheckFailed(message) => (PackedOpcode::CheckFailed, operand(*message), 0, 0),
            Op::CheckKinds { kinds, message } => {
                (PackedOpcode::CheckKinds, *kinds, operand(*message), 0)
            }
            Op::Throw => (PackedOpcode::Throw, 0, 0, 0),
            Op::EnterScope => (PackedOpcode::EnterScope, 0, 0, 0),
            Op::LeaveScope => (PackedOpcode::LeaveScope, 0, 0, 0),
            Op::Defer { mode } => (
                PackedOpcode::Defer,
                match mode {
                    DeferMode::Always => 0,
                    DeferMode::Success => 1,
                    DeferMode::Error => 2,
                },
                0,
                0,
            ),
            Op::RecurPooled(v) => (PackedOpcode::Recur, v.0, 0, 0),
            Op::RecurPositional(v) => (PackedOpcode::RecurPositional, operand(*v), 0, 0),
            Op::Return => (PackedOpcode::Return, 0, 0, 0),
            _ => unreachable!("all installed metadata must be pooled"),
        };
        PackedInstruction {
            opcode,
            a,
            b,
            c,
            span: instruction.span,
        }
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn unpack_instruction(
        instruction: &PackedInstruction,
    ) -> Result<Instruction, String> {
        let n = |value: u32| value as usize;
        let missing = |name: &str| Err(format!("packed instruction references missing {name}"));
        let op = match instruction.opcode {
            PackedOpcode::Constant => Op::Constant(n(instruction.a)),
            PackedOpcode::Interpolate => Op::InterpolatePooled(InterpolationId(instruction.a)),
            PackedOpcode::Nil => Op::Nil,
            PackedOpcode::True => Op::True,
            PackedOpcode::False => Op::False,
            PackedOpcode::Pop => Op::Pop,
            PackedOpcode::Duplicate => Op::Duplicate,
            PackedOpcode::GetLocal => Op::GetLocal(n(instruction.a)),
            PackedOpcode::SetLocal => Op::SetLocal(n(instruction.a)),
            PackedOpcode::GetCapture => Op::GetCapture(n(instruction.a)),
            PackedOpcode::SetCapture => Op::SetCapture(n(instruction.a)),
            PackedOpcode::UpdateCapture => Op::UpdateCapture {
                slot: n(instruction.a),
                operator: GlobalUpdate::from_code(instruction.b).ok_or_else(|| {
                    String::from("packed instruction references missing update operator")
                })?,
            },
            PackedOpcode::GetGlobal => Op::GetGlobalPooled(GlobalNameId(instruction.a)),
            PackedOpcode::NotImplemented => Op::NotImplemented,
            PackedOpcode::DefineGlobal => Op::DefineGlobalPooled(GlobalNameId(instruction.a)),
            PackedOpcode::CombineOverloads => Op::CombineOverloads,
            PackedOpcode::DefineMapGlobals => Op::DefineMapGlobals,
            PackedOpcode::RecordModuleTag => Op::RecordModuleTag {
                declaration: n(instruction.a),
                tag: n(instruction.b),
                arguments: n(instruction.c),
            },
            PackedOpcode::SetGlobal => Op::SetGlobalPooled(GlobalNameId(instruction.a)),
            PackedOpcode::MakeClosure => Op::MakeClosurePooled {
                chunk: n(instruction.a),
                captures: CaptureListId(instruction.b),
            },
            PackedOpcode::List => Op::List(n(instruction.a)),
            PackedOpcode::ListSpread => Op::ListSpreadPooled(ListSpreadId(instruction.a)),
            PackedOpcode::Map => Op::Map(n(instruction.a)),
            PackedOpcode::StructSchema => Op::StructSchemaPooled(SchemaFieldsId(instruction.a)),
            PackedOpcode::Struct => Op::StructPooled(StructFieldsId(instruction.a)),
            PackedOpcode::StructCopy => Op::StructCopyPooled(StructFieldsId(instruction.a)),
            PackedOpcode::UpdateGlobal => Op::UpdateGlobalPooled {
                name: GlobalNameId(instruction.a),
                operator: GlobalUpdate::from_code(instruction.b).ok_or_else(|| {
                    String::from("packed instruction references missing update operator")
                })?,
            },
            PackedOpcode::CopyGlobal => Op::CopyGlobalPooled {
                name: GlobalNameId(instruction.a),
                fields: StructFieldsId(instruction.b),
            },
            PackedOpcode::CopyGlobalUpdate => Op::CopyGlobalUpdatePooled {
                name: GlobalNameId(instruction.a),
                fields: StructFieldsId(instruction.b),
                operator: GlobalUpdate::from_code(instruction.c).ok_or_else(|| {
                    String::from("packed instruction references missing update operator")
                })?,
            },
            PackedOpcode::GetIndex => Op::GetIndex,
            PackedOpcode::GetIndexConstant => Op::GetIndexConstant(n(instruction.a)),
            PackedOpcode::ReadIndex => Op::ReadIndex {
                source: ReadSource::from_packed(instruction.b & !MOVE_LOCAL_OPERAND, instruction.a)
                    .ok_or_else(|| {
                        String::from("packed instruction references missing read source")
                    })?,
            },
            PackedOpcode::ReadIndexConstant => Op::ReadIndexConstant {
                source: ReadSource::from_packed(instruction.b & !MOVE_LOCAL_OPERAND, instruction.a)
                    .ok_or_else(|| {
                        String::from("packed instruction references missing read source")
                    })?,
                constant: n(instruction.c),
            },
            PackedOpcode::GetSlice => Op::GetSlice {
                has_start: instruction.a != 0,
                has_end: instruction.b != 0,
                has_step: instruction.c != 0,
            },
            PackedOpcode::Add => Op::Add,
            PackedOpcode::AddNum => Op::AddNum,
            PackedOpcode::Subtract => Op::Subtract,
            PackedOpcode::SubtractNum => Op::SubtractNum,
            PackedOpcode::Multiply => Op::Multiply,
            PackedOpcode::MultiplyNum => Op::MultiplyNum,
            PackedOpcode::Divide => Op::Divide,
            PackedOpcode::DivideNum => Op::DivideNum,
            PackedOpcode::Modulo => Op::Modulo,
            PackedOpcode::ModuloNum => Op::ModuloNum,
            PackedOpcode::BitAnd => Op::BitAnd,
            PackedOpcode::BitOr => Op::BitOr,
            PackedOpcode::BitXor => Op::BitXor,
            PackedOpcode::ShiftLeft => Op::ShiftLeft,
            PackedOpcode::ShiftRight => Op::ShiftRight,
            PackedOpcode::ListAppend => Op::ListAppend,
            PackedOpcode::ListPrepend => Op::ListPrepend,
            PackedOpcode::Negate => Op::Negate,
            PackedOpcode::Not => Op::Not,
            PackedOpcode::BitNot => Op::BitNot,
            PackedOpcode::Equal => Op::Equal,
            PackedOpcode::Greater => Op::Greater,
            PackedOpcode::GreaterNum => Op::GreaterNum,
            PackedOpcode::Less => Op::Less,
            PackedOpcode::LessNum => Op::LessNum,
            PackedOpcode::GuardGreater => Op::GuardGreater,
            PackedOpcode::GuardLess => Op::GuardLess,
            PackedOpcode::Jump => Op::Jump(n(instruction.a)),
            PackedOpcode::JumpIfFalse => Op::JumpIfFalse(n(instruction.a)),
            PackedOpcode::JumpIfFalsePop => Op::JumpIfFalsePop(n(instruction.a)),
            PackedOpcode::LocalConstantBinary => Op::LocalConstantBinary {
                slot: n(instruction.a),
                constant: n(instruction.b),
                operator: BinaryOperator::from_code(instruction.c & !MOVE_LOCAL_OPERAND)
                    .ok_or_else(|| {
                        String::from("packed instruction references missing binary operator")
                    })?,
            },
            PackedOpcode::ConstantBinary => Op::ConstantBinary {
                constant: n(instruction.b),
                operator: BinaryOperator::from_code(instruction.c).ok_or_else(|| {
                    String::from("packed instruction references missing binary operator")
                })?,
            },
            PackedOpcode::JumpIfProvided => Op::JumpIfProvided {
                slot: n(instruction.a),
                target: n(instruction.b),
            },
            PackedOpcode::Call => Op::Call(n(instruction.a)),
            PackedOpcode::CallPositional if instruction.b != 0 => {
                Op::CallPositionalProven(n(instruction.a))
            }
            PackedOpcode::CallPositional if instruction.c != 0 => Op::CallPositionalResult {
                count: n(instruction.a),
                signature: n(instruction.c - 1),
            },
            PackedOpcode::CallPositional => Op::CallPositional(n(instruction.a)),
            PackedOpcode::CallGlobal => Op::CallGlobalPooled {
                name: GlobalNameId(instruction.a),
                count: n(instruction.b),
                proven: instruction.c != 0,
            },
            PackedOpcode::CallSpread => Op::CallSpreadPooled(CallArgumentsId(instruction.a)),
            PackedOpcode::CallSelected => Op::CallSelectedPooled(SelectedCallId(instruction.a)),
            PackedOpcode::PipelineCall => Op::PipelineCallPooled(CallArgumentsId(instruction.a)),
            PackedOpcode::PipelineCallSelected => {
                Op::PipelineCallSelectedPooled(SelectedCallId(instruction.a))
            }
            PackedOpcode::Import => Op::ImportPooled(CallArgumentsId(instruction.a)),
            PackedOpcode::Spawn => Op::Spawn,
            PackedOpcode::Fork => Op::Fork,
            PackedOpcode::Nursery => Op::Nursery {
                has_limit: instruction.a != 0,
            },
            PackedOpcode::Select => Op::SelectPooled(SelectCasesId(instruction.a)),
            PackedOpcode::SelectApply => Op::SelectApply,
            PackedOpcode::TryMatch => Op::TryMatchPooled {
                pattern: MatchPatternId(instruction.a),
                bindings: n(instruction.b),
                operands: n(instruction.c),
            },
            PackedOpcode::MatchCase => Op::MatchCasePooled {
                pattern: MatchPatternId(instruction.a),
                target: n(instruction.b),
                operands: n(instruction.c),
            },
            PackedOpcode::MatchLocals => Op::MatchLocalsPooled {
                pattern: MatchPatternId(instruction.a),
                target: n(instruction.b),
                operands: n(instruction.c),
            },
            PackedOpcode::MatchFailure => Op::MatchFailure {
                unmatched: instruction.a != 0,
            },
            PackedOpcode::CheckFailed => Op::CheckFailed(n(instruction.a)),
            PackedOpcode::CheckKinds => Op::CheckKinds {
                kinds: instruction.a,
                message: n(instruction.b),
            },
            PackedOpcode::Throw => Op::Throw,
            PackedOpcode::EnterScope => Op::EnterScope,
            PackedOpcode::LeaveScope => Op::LeaveScope,
            PackedOpcode::Defer => Op::Defer {
                mode: match instruction.a {
                    0 => DeferMode::Always,
                    1 => DeferMode::Success,
                    2 => DeferMode::Error,
                    _ => return missing("defer mode"),
                },
            },
            PackedOpcode::Recur => Op::RecurPooled(CallArgumentsId(instruction.a)),
            PackedOpcode::RecurPositional => Op::RecurPositional(n(instruction.a)),
            PackedOpcode::Return => Op::Return,
        };
        Ok(Instruction {
            op,
            span: instruction.span,
        })
    }

    pub(super) fn unpack_chunk(chunk: &CompiledChunk) -> Result<Chunk, String> {
        Ok(Chunk {
            name: chunk.name.clone(),
            arity: chunk.arity,
            parameters: chunk.parameters.clone(),
            callable_identity: chunk.callable_identity,
            locals: chunk.locals,
            constants: chunk.constants.clone(),
            code: chunk
                .code
                .iter()
                .map(Self::unpack_instruction)
                .collect::<Result<_, _>>()?,
            captures: chunk.captures.clone(),
            recur_entry: (chunk.recur_entry != 0).then_some(chunk.recur_entry),
            result_signature: chunk.result_signature,
            spans: Vec::new(),
            span_ids: HashMap::new(),
        })
    }
}
