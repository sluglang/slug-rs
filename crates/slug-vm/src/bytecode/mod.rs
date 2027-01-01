//! Public-but-unstable in-process bytecode construction and installation types.
//!
//! The modules separate metadata, builder operations, chunk storage, and
//! program installation/validation. They remain one private bytecode boundary:
//! the portable .cslug contract remains distinct.

mod chunk;
mod listed;
mod liveness;
mod metadata;
mod op;
mod pack;
mod program;

pub use chunk::Chunk;
pub use metadata::{
    CallArgumentsId, CallableIdentity, Capture, CaptureDetail, CaptureListId, Constant,
    ForeignResourceSignature, ForeignResultCheck, GlobalNameId, InterpolationId, ListSpreadId,
    MatchMapKey, MatchPattern, MatchPatternId, MatchRest, MatchType, ModuleDeclaration, ModuleTag,
    ParameterSignature, SchemaField, SchemaFields, SchemaFieldsId, SelectCase, SelectCasesId,
    SelectedCallId, SourceId, SourceSpan, SpanId, StructFieldsId,
};
pub use op::{
    BinaryOperator, CallArgumentKind, DeferMode, GlobalUpdate, Instruction, Op, ReadSource,
};
pub use pack::PackLayout;
pub(crate) use pack::{PackFailure, Unpacked, pack, pack_fields, pattern_fields, unpack};
pub use program::{BytecodeLayoutMetrics, Program, ProgramBuilder};

#[doc(hidden)]
pub use chunk::{CompiledChunk, PackedInstruction, PackedOpcode};
pub(crate) use liveness::{MOVE_LOCAL, MOVE_LOCAL_OPERAND};
pub use program::{Entrypoint, EntrypointArguments};
#[cfg(feature = "native-hooks")]
pub use program::{VerifiedChunk, VerifiedInstruction};
