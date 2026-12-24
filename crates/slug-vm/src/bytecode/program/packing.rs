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
        // A count or index too large for an operand saturates, so that
        // verification still rejects it.
        let operand = |value: usize| u32::try_from(value).unwrap_or(u32::MAX);
        let (opcode, a, b, c) = match &instruction.op {
            Op::Constant(v) => (PackedOpcode::Constant, operand(*v), 0, 0),
            Op::Interpolate(v) => (PackedOpcode::Interpolate, v.0, 0, 0),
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
            Op::GetGlobal(v) => (PackedOpcode::GetGlobal, v.0, 0, 0),
            Op::NotImplemented => (PackedOpcode::NotImplemented, 0, 0, 0),
            Op::DefineGlobal(v) => (PackedOpcode::DefineGlobal, v.0, 0, 0),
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
            Op::SetGlobal(v) => (PackedOpcode::SetGlobal, v.0, 0, 0),
            Op::MakeClosure { chunk, captures } => {
                (PackedOpcode::MakeClosure, operand(*chunk), captures.0, 0)
            }
            Op::List(v) => (PackedOpcode::List, operand(*v), 0, 0),
            Op::ListSpread(v) => (PackedOpcode::ListSpread, v.0, 0, 0),
            Op::Map(v) => (PackedOpcode::Map, operand(*v), 0, 0),
            Op::StructSchema(v) => (PackedOpcode::StructSchema, v.0, 0, 0),
            Op::Struct(v) => (PackedOpcode::Struct, v.0, 0, 0),
            Op::StructCopy(v) => (PackedOpcode::StructCopy, v.0, 0, 0),
            Op::UpdateGlobal { name, operator } => {
                (PackedOpcode::UpdateGlobal, name.0, operator.code(), 0)
            }
            Op::CopyGlobal { name, fields } => (PackedOpcode::CopyGlobal, name.0, fields.0, 0),
            Op::CopyGlobalUpdate {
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
                let (kind, a) = source.packed().expect("read source operand fits");
                (PackedOpcode::ReadIndex, a, kind, 0)
            }
            Op::ReadIndexConstant { source, constant } => {
                let (kind, a) = source.packed().expect("read source operand fits");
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
            Op::CallGlobal {
                name,
                count,
                proven,
            } => (
                PackedOpcode::CallGlobal,
                name.0,
                operand(*count),
                u32::from(*proven),
            ),
            Op::CallSpread(v) => (PackedOpcode::CallSpread, v.0, 0, 0),
            Op::CallSelected(v) => (PackedOpcode::CallSelected, v.0, 0, 0),
            Op::PipelineCall(v) => (PackedOpcode::PipelineCall, v.0, 0, 0),
            Op::PipelineCallSelected(v) => (PackedOpcode::PipelineCallSelected, v.0, 0, 0),
            Op::Import(v) => (PackedOpcode::Import, v.0, 0, 0),
            Op::Spawn => (PackedOpcode::Spawn, 0, 0, 0),
            Op::Fork => (PackedOpcode::Fork, 0, 0, 0),
            Op::Nursery { has_limit } => (PackedOpcode::Nursery, u32::from(*has_limit), 0, 0),
            Op::Select(v) => (PackedOpcode::Select, v.0, 0, 0),
            Op::SelectApply => (PackedOpcode::SelectApply, 0, 0, 0),
            Op::TryMatch {
                pattern,
                bindings,
                operands,
            } => (
                PackedOpcode::TryMatch,
                pattern.0,
                operand(*bindings),
                operand(*operands),
            ),
            Op::MatchCase {
                pattern,
                operands,
                target,
            } => (
                PackedOpcode::MatchCase,
                pattern.0,
                operand(*target),
                operand(*operands),
            ),
            Op::MatchLocals {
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
            Op::Recur(v) => (PackedOpcode::Recur, v.0, 0, 0),
            Op::RecurPositional(v) => (PackedOpcode::RecurPositional, operand(*v), 0, 0),
            Op::Return => (PackedOpcode::Return, 0, 0, 0),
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
    pub(crate) fn unpack_instruction(
        instruction: &PackedInstruction,
    ) -> Result<Instruction, String> {
        let n = |value: u32| value as usize;
        let missing = |name: &str| Err(format!("packed instruction references missing {name}"));
        let op = match instruction.opcode {
            PackedOpcode::Constant => Op::Constant(n(instruction.a)),
            PackedOpcode::Interpolate => Op::Interpolate(InterpolationId(instruction.a)),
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
            PackedOpcode::GetGlobal => Op::GetGlobal(GlobalNameId(instruction.a)),
            PackedOpcode::NotImplemented => Op::NotImplemented,
            PackedOpcode::DefineGlobal => Op::DefineGlobal(GlobalNameId(instruction.a)),
            PackedOpcode::CombineOverloads => Op::CombineOverloads,
            PackedOpcode::DefineMapGlobals => Op::DefineMapGlobals,
            PackedOpcode::RecordModuleTag => Op::RecordModuleTag {
                declaration: n(instruction.a),
                tag: n(instruction.b),
                arguments: n(instruction.c),
            },
            PackedOpcode::SetGlobal => Op::SetGlobal(GlobalNameId(instruction.a)),
            PackedOpcode::MakeClosure => Op::MakeClosure {
                chunk: n(instruction.a),
                captures: CaptureListId(instruction.b),
            },
            PackedOpcode::List => Op::List(n(instruction.a)),
            PackedOpcode::ListSpread => Op::ListSpread(ListSpreadId(instruction.a)),
            PackedOpcode::Map => Op::Map(n(instruction.a)),
            PackedOpcode::StructSchema => Op::StructSchema(SchemaFieldsId(instruction.a)),
            PackedOpcode::Struct => Op::Struct(StructFieldsId(instruction.a)),
            PackedOpcode::StructCopy => Op::StructCopy(StructFieldsId(instruction.a)),
            PackedOpcode::UpdateGlobal => Op::UpdateGlobal {
                name: GlobalNameId(instruction.a),
                operator: GlobalUpdate::from_code(instruction.b).ok_or_else(|| {
                    String::from("packed instruction references missing update operator")
                })?,
            },
            PackedOpcode::CopyGlobal => Op::CopyGlobal {
                name: GlobalNameId(instruction.a),
                fields: StructFieldsId(instruction.b),
            },
            PackedOpcode::CopyGlobalUpdate => Op::CopyGlobalUpdate {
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
            PackedOpcode::CallPositional => Op::CallPositional(n(instruction.a)),
            PackedOpcode::CallGlobal => Op::CallGlobal {
                name: GlobalNameId(instruction.a),
                count: n(instruction.b),
                proven: instruction.c != 0,
            },
            PackedOpcode::CallSpread => Op::CallSpread(CallArgumentsId(instruction.a)),
            PackedOpcode::CallSelected => Op::CallSelected(SelectedCallId(instruction.a)),
            PackedOpcode::PipelineCall => Op::PipelineCall(CallArgumentsId(instruction.a)),
            PackedOpcode::PipelineCallSelected => {
                Op::PipelineCallSelected(SelectedCallId(instruction.a))
            }
            PackedOpcode::Import => Op::Import(CallArgumentsId(instruction.a)),
            PackedOpcode::Spawn => Op::Spawn,
            PackedOpcode::Fork => Op::Fork,
            PackedOpcode::Nursery => Op::Nursery {
                has_limit: instruction.a != 0,
            },
            PackedOpcode::Select => Op::Select(SelectCasesId(instruction.a)),
            PackedOpcode::SelectApply => Op::SelectApply,
            PackedOpcode::TryMatch => Op::TryMatch {
                pattern: MatchPatternId(instruction.a),
                bindings: n(instruction.b),
                operands: n(instruction.c),
            },
            PackedOpcode::MatchCase => Op::MatchCase {
                pattern: MatchPatternId(instruction.a),
                target: n(instruction.b),
                operands: n(instruction.c),
            },
            PackedOpcode::MatchLocals => Op::MatchLocals {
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
            PackedOpcode::Recur => Op::Recur(CallArgumentsId(instruction.a)),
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
            spans: Vec::new(),
            span_ids: HashMap::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use alloc::{format, vec::Vec};

    use super::{PackedInstruction, PackedOpcode, Program};

    fn opcodes() -> impl Iterator<Item = PackedOpcode> {
        (0..=u8::MAX).map_while(PackedOpcode::from_cslug_tag)
    }

    /// A `.cslug` artifact stores an opcode as its position, so the list may
    /// only be appended to. Append the new name here too.
    #[test]
    fn opcode_tags_are_stable() {
        let names = opcodes()
            .map(|opcode| format!("{opcode:?}"))
            .collect::<Vec<_>>();
        let tagged = "\
    Constant Interpolate Nil True False Pop Duplicate GetLocal SetLocal \
    GetCapture SetCapture GetGlobal NotImplemented DefineGlobal \
    CombineOverloads DefineMapGlobals RecordModuleTag SetGlobal MakeClosure \
    List ListSpread Map StructSchema Struct StructCopy GetIndex GetSlice \
    Add AddNum Subtract SubtractNum Multiply MultiplyNum Divide DivideNum \
    Modulo ModuloNum BitAnd BitOr BitXor ShiftLeft ShiftRight ListAppend \
    ListPrepend Negate Not BitNot Equal Greater GreaterNum Less LessNum \
    GuardGreater GuardLess Jump JumpIfFalse JumpIfProvided Call \
    CallPositional CallSpread CallSelected PipelineCall \
    PipelineCallSelected Import Spawn Nursery Select SelectApply TryMatch \
    MatchFailure Throw EnterScope LeaveScope Defer Recur RecurPositional \
    Return GetIndexConstant JumpIfFalsePop LocalConstantBinary MatchCase \
    CallGlobal ConstantBinary MatchLocals UpdateGlobal CopyGlobal \
    CopyGlobalUpdate Fork UpdateCapture ReadIndex ReadIndexConstant \
    CheckFailed CheckKinds";
        assert_eq!(names, tagged.split_whitespace().collect::<Vec<_>>());
    }

    /// Packing and unpacking agree on which operand holds what.
    #[test]
    fn operands_survive_a_round_trip() {
        // Each of 0, 1, and 2 is a valid operator, defer mode, and source.
        let orders = [
            [0, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ];
        for opcode in opcodes() {
            for [a, b, c] in orders {
                let packed = PackedInstruction {
                    opcode,
                    a,
                    b,
                    c,
                    span: None,
                };
                let first = Program::unpack_instruction(&packed).expect("valid operands");
                let again = Program::pack_instruction(&first);
                let second = Program::unpack_instruction(&again).expect("packed by us");
                assert_eq!(
                    format!("{:?}", first.op),
                    format!("{:?}", second.op),
                    "{opcode:?} {a} {b} {c}"
                );
            }
        }
    }
}
