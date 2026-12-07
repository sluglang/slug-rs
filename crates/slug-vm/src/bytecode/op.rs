use alloc::{string::String, vec::Vec};

use super::metadata::{
    CallArgumentsId, Capture, CaptureListId, GlobalNameId, InterpolationId, ListSpreadId,
    MatchPattern, MatchPatternId, SchemaField, SchemaFieldsId, SelectCase, SelectCasesId,
    SelectedCallId, SpanId, StructFieldsId,
};

/// One VM instruction. Opcode numbers are intentionally not stable.
#[derive(Clone, Debug)]
pub struct Instruction {
    pub op: Op,
    pub span: Option<SpanId>,
}

impl Instruction {
    #[must_use]
    pub fn new(op: Op) -> Self {
        Self { op, span: None }
    }

    #[must_use]
    pub fn at(mut self, span: SpanId) -> Self {
        self.span = Some(span);
        self
    }
}

/// Stack-machine operations emitted by a future Slug compiler.
#[derive(Clone, Debug)]
pub enum Op {
    Constant(usize),
    Interpolate(Vec<String>),
    InterpolatePooled(InterpolationId),
    Nil,
    True,
    False,
    Pop,
    Duplicate,
    GetLocal(usize),
    SetLocal(usize),
    GetCapture(usize),
    SetCapture(usize),
    GetGlobal(String),
    GetGlobalPooled(GlobalNameId),
    NotImplemented,
    DefineGlobal(String),
    DefineGlobalPooled(GlobalNameId),
    /// Combines the existing callable value above the new callable below it.
    CombineOverloads,
    /// Defines globals from the string keys of the map on top of the stack.
    DefineMapGlobals,
    RecordModuleTag {
        declaration: usize,
        tag: usize,
        arguments: usize,
    },
    SetGlobal(String),
    SetGlobalPooled(GlobalNameId),
    MakeClosure {
        chunk: usize,
        captures: Vec<Capture>,
    },
    MakeClosurePooled {
        chunk: usize,
        captures: CaptureListId,
    },
    List(usize),
    ListSpread(Vec<bool>),
    ListSpreadPooled(ListSpreadId),
    Map(usize),
    StructSchema(Vec<SchemaField>),
    StructSchemaPooled(SchemaFieldsId),
    Struct(Vec<String>),
    StructPooled(StructFieldsId),
    StructCopy(Vec<String>),
    StructCopyPooled(StructFieldsId),
    GetIndex,
    /// `GetIndex` whose key is a value constant of the current chunk.
    GetIndexConstant(usize),
    GetSlice {
        has_start: bool,
        has_end: bool,
        has_step: bool,
    },
    Add,
    /// Numeric-only addition selected from compiler type facts.
    AddNum,
    Subtract,
    SubtractNum,
    Multiply,
    MultiplyNum,
    Divide,
    DivideNum,
    Modulo,
    ModuloNum,
    BitAnd,
    BitOr,
    BitXor,
    ShiftLeft,
    ShiftRight,
    ListAppend,
    ListPrepend,
    Negate,
    Not,
    BitNot,
    Equal,
    Greater,
    GreaterNum,
    Less,
    LessNum,
    GuardGreater,
    GuardLess,
    Jump(usize),
    JumpIfFalse(usize),
    /// Pops the condition, then jumps when it is falsy.
    JumpIfFalsePop(usize),
    /// Pushes `operator` applied to a local and a value constant: the fused
    /// form of `GetLocal(slot)`, `Constant(constant)`, `operator`.
    LocalConstantBinary {
        slot: usize,
        constant: usize,
        operator: BinaryOperator,
    },
    /// Pushes `operator` applied to the popped value and a value constant:
    /// the fused form of `Constant(constant)`, `operator`.
    ConstantBinary {
        constant: usize,
        operator: BinaryOperator,
    },
    JumpIfProvided {
        slot: usize,
        target: usize,
    },
    Call(usize),
    /// A source call whose arguments are syntactically positional.
    CallPositional(usize),
    /// A positional call whose arguments the checker proved pass every one
    /// of the callee's entry checks, each parameter given: a closure that
    /// marks where those checks end is entered there, as a full positional
    /// `recur` re-enters it.
    CallPositionalProven(usize),
    /// A `CallPositional` of a function value whose result the next three
    /// instructions check (`MatchCase`, `Jump`, `CheckFailed`) against the
    /// type the value constant `signature` names, a string of its canonical
    /// form. A closure whose chunk's `result_signature` names the same type
    /// returns only values of it, so the call returns past the check.
    CallPositionalResult {
        count: usize,
        signature: usize,
    },
    /// A positional call of a module-level name, whose `count` arguments are
    /// on the stack without the callee: it reads the name itself.
    CallGlobal {
        name: String,
        count: usize,
        /// Whether the arguments are proven, as for `CallPositionalProven`.
        proven: bool,
    },
    CallGlobalPooled {
        name: GlobalNameId,
        count: usize,
        proven: bool,
    },
    CallSpread(Vec<CallArgumentKind>),
    CallSpreadPooled(CallArgumentsId),
    CallSelected {
        kinds: Vec<CallArgumentKind>,
        identity: usize,
    },
    CallSelectedPooled(SelectedCallId),
    PipelineCall(Vec<CallArgumentKind>),
    PipelineCallPooled(CallArgumentsId),
    PipelineCallSelected {
        kinds: Vec<CallArgumentKind>,
        identity: usize,
    },
    PipelineCallSelectedPooled(SelectedCallId),
    Import(Vec<CallArgumentKind>),
    ImportPooled(CallArgumentsId),
    Spawn,
    /// Starts a task that sees a snapshot of its captures and the module
    /// variables, from the closure on the stack.
    Fork,
    Nursery {
        has_limit: bool,
    },
    Select(Vec<SelectCase>),
    SelectPooled(SelectCasesId),
    /// Applies the selected case's optional handler to its result.
    SelectApply,
    TryMatch {
        pattern: MatchPattern,
        bindings: usize,
        operands: usize,
    },
    TryMatchPooled {
        pattern: MatchPatternId,
        bindings: usize,
        operands: usize,
    },
    /// Matches the value under its `operands` without consuming it. A match
    /// pushes the pattern's bindings; a failure pushes nothing and jumps to
    /// `target`.
    MatchCase {
        pattern: MatchPattern,
        operands: usize,
        target: usize,
    },
    MatchCasePooled {
        pattern: MatchPatternId,
        operands: usize,
        target: usize,
    },
    /// Matches a list pattern's items against the frame's first locals, item
    /// `i` against local `i`, as if they were one list. The compiler checks
    /// the length; it emits this for a `match` on a list of parameters,
    /// which would otherwise build that list on every call. A match pushes
    /// the bindings; a failure pushes nothing and jumps to `target`.
    MatchLocals {
        pattern: MatchPattern,
        operands: usize,
        target: usize,
    },
    MatchLocalsPooled {
        pattern: MatchPatternId,
        operands: usize,
        target: usize,
    },
    /// Fails a pattern: a destructuring declaration's, or, `unmatched`, a
    /// `match` no case of which matched, which every match must cover.
    MatchFailure {
        unmatched: bool,
    },
    /// Fails an annotation check of the value on the stack: a runtime type
    /// error whose message is the string constant at the index, followed by
    /// the value's type.
    CheckFailed(usize),
    /// Checks that the value on the stack, which stays there, is of one of
    /// `kinds`, a set of `check_kinds` bits; otherwise fails as
    /// `CheckFailed(message)` does. The check of a first-order type.
    CheckKinds {
        kinds: u32,
        message: usize,
    },
    Throw,
    EnterScope,
    LeaveScope,
    Defer {
        mode: DeferMode,
    },
    Recur(Vec<CallArgumentKind>),
    RecurPooled(CallArgumentsId),
    RecurPositional(usize),
    Return,
    /// Applies `operator` to the two values on top of the stack, assigns the
    /// result to the module-level `name`, and pushes it: the fused form of
    /// the operator, `Duplicate`, `SetGlobal(name)`. When the left value is
    /// the one `name` holds, the operation cannot fail, and nothing else
    /// holds that value, the collection is updated in place instead of being
    /// copied, as `players = players + {[id]: player}` wants.
    UpdateGlobal {
        name: String,
        operator: GlobalUpdate,
    },
    UpdateGlobalPooled {
        name: GlobalNameId,
        operator: GlobalUpdate,
    },
    /// `StructCopy(fields)` whose result is assigned to the module-level
    /// `name` and pushed, updating in place as `UpdateGlobal` does.
    CopyGlobal {
        name: String,
        fields: Vec<String>,
    },
    CopyGlobalPooled {
        name: GlobalNameId,
        fields: StructFieldsId,
    },
    /// `CopyGlobal` whose last replacement is `operator` applied to the two
    /// values on top of the stack: the fused form of the operator and
    /// `CopyGlobal`, for `player = player + {memory: player.memory +
    /// entry}`. When nothing can fail and nothing else holds the copied
    /// value, the last field's value is taken out of it first, so that the
    /// operator updates that collection in place too.
    CopyGlobalUpdate {
        name: String,
        fields: Vec<String>,
        operator: GlobalUpdate,
    },
    CopyGlobalUpdatePooled {
        name: GlobalNameId,
        fields: StructFieldsId,
        operator: GlobalUpdate,
    },
    /// Applies `operator` to the two values on top of the stack, assigns the
    /// result to the closure's capture `slot`, and pushes it: the fused form
    /// of the operator, `Duplicate`, `SetCapture(slot)`. A captured `var`
    /// lives in a cell its closures share, so while the operator runs the
    /// cell holds the left value too; when the operation cannot fail, the
    /// cell is emptied first, so that a collection nothing else holds is
    /// updated in place, as `found = found + {[key]: true}` in a loop wants.
    UpdateCapture {
        slot: usize,
        operator: GlobalUpdate,
    },
    /// Indexes the value `source` holds with the key on top of the stack,
    /// without taking a reference to that value: the fused form of reading
    /// `source`, then the key, then `GetIndex`. The compiler fuses only a key
    /// that cannot change `source`.
    ReadIndex {
        source: ReadSource,
    },
    /// Indexes the value `source` holds with the value constant `constant`,
    /// without taking a reference to that value: the fused form of reading
    /// `source`, then `GetIndexConstant(constant)`.
    ReadIndexConstant {
        source: ReadSource,
        constant: usize,
    },
}

/// Where a fused index read finds its collection. Reading a value pushes a
/// new reference to it, and taking and releasing references to one value
/// from several threads makes them wait on each other; a fused read looks
/// inside the value where it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadSource {
    Local(usize),
    Capture(usize),
    Global(String),
    GlobalPooled(GlobalNameId),
}

impl ReadSource {
    /// Its kind as packed in operand `b`, and its operand `a`.
    pub(crate) fn packed(&self) -> Option<(u32, u32)> {
        let operand = |value: usize| u32::try_from(value).ok();
        match self {
            ReadSource::Local(slot) => Some((0, operand(*slot)?)),
            ReadSource::Capture(slot) => Some((1, operand(*slot)?)),
            ReadSource::GlobalPooled(id) => Some((2, id.0)),
            ReadSource::Global(_) => None,
        }
    }

    pub(crate) fn from_packed(kind: u32, a: u32) -> Option<Self> {
        match kind {
            0 => Some(ReadSource::Local(a as usize)),
            1 => Some(ReadSource::Capture(a as usize)),
            2 => Some(ReadSource::GlobalPooled(GlobalNameId(a))),
            _ => None,
        }
    }
}

/// The operator of an `UpdateGlobal` instruction, which behaves exactly like
/// its standalone instruction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GlobalUpdate {
    Add,
    Subtract,
    Append,
}

impl GlobalUpdate {
    // Append new operators: a `.cslug` artifact stores the position as the
    // operator's code.
    const ALL: [Self; 3] = [Self::Add, Self::Subtract, Self::Append];

    /// The update operator a standalone instruction performs, if any.
    #[must_use]
    pub fn of(op: &Op) -> Option<Self> {
        Some(match op {
            Op::Add => Self::Add,
            Op::Subtract => Self::Subtract,
            Op::ListAppend => Self::Append,
            _ => return None,
        })
    }

    pub(crate) fn code(self) -> u32 {
        Self::ALL
            .iter()
            .position(|operator| *operator == self)
            .and_then(|index| u32::try_from(index).ok())
            .expect("operator is listed")
    }

    pub(crate) fn from_code(code: u32) -> Option<Self> {
        Self::ALL.get(usize::try_from(code).ok()?).copied()
    }
}

/// The source ordering and expansion mode for a dynamic call argument.
#[derive(Clone, Debug)]
pub enum CallArgumentKind {
    Positional,
    Spread,
    Named(String),
}

/// The condition under which a deferred action runs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeferMode {
    Always,
    Success,
    Error,
}

/// An operator a fused `LocalConstantBinary` or `ConstantBinary` instruction
/// can apply. Each one
/// behaves exactly like its standalone instruction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BinaryOperator {
    Add,
    AddNum,
    Subtract,
    SubtractNum,
    Multiply,
    MultiplyNum,
    Divide,
    DivideNum,
    Modulo,
    ModuloNum,
    Equal,
    Greater,
    GreaterNum,
    Less,
    LessNum,
    BitAnd,
    BitOr,
    BitXor,
    ShiftLeft,
    ShiftRight,
}

impl BinaryOperator {
    // Append new operators: a `.cslug` artifact stores the position as the
    // operator's code.
    const ALL: [Self; 20] = [
        Self::Add,
        Self::AddNum,
        Self::Subtract,
        Self::SubtractNum,
        Self::Multiply,
        Self::MultiplyNum,
        Self::Divide,
        Self::DivideNum,
        Self::Modulo,
        Self::ModuloNum,
        Self::Equal,
        Self::Greater,
        Self::GreaterNum,
        Self::Less,
        Self::LessNum,
        Self::BitAnd,
        Self::BitOr,
        Self::BitXor,
        Self::ShiftLeft,
        Self::ShiftRight,
    ];

    /// The fusable operator a standalone instruction performs, if any.
    #[must_use]
    pub fn of(op: &Op) -> Option<Self> {
        Some(match op {
            Op::Add => Self::Add,
            Op::AddNum => Self::AddNum,
            Op::Subtract => Self::Subtract,
            Op::SubtractNum => Self::SubtractNum,
            Op::Multiply => Self::Multiply,
            Op::MultiplyNum => Self::MultiplyNum,
            Op::Divide => Self::Divide,
            Op::DivideNum => Self::DivideNum,
            Op::Modulo => Self::Modulo,
            Op::ModuloNum => Self::ModuloNum,
            Op::Equal => Self::Equal,
            Op::Greater => Self::Greater,
            Op::GreaterNum => Self::GreaterNum,
            Op::Less => Self::Less,
            Op::LessNum => Self::LessNum,
            Op::BitAnd => Self::BitAnd,
            Op::BitOr => Self::BitOr,
            Op::BitXor => Self::BitXor,
            Op::ShiftLeft => Self::ShiftLeft,
            Op::ShiftRight => Self::ShiftRight,
            _ => return None,
        })
    }

    pub(crate) fn code(self) -> u32 {
        Self::ALL
            .iter()
            .position(|operator| *operator == self)
            .and_then(|index| u32::try_from(index).ok())
            .expect("operator is listed")
    }

    pub(crate) fn from_code(code: u32) -> Option<Self> {
        Self::ALL.get(usize::try_from(code).ok()?).copied()
    }
}
