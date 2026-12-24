//! Public-but-unstable in-process bytecode construction and installation types.
//!
//! The modules separate metadata, builder operations, chunk storage, and
//! program installation/validation. They remain one private bytecode boundary:
//! the portable .cslug contract remains distinct.

mod chunk;
mod liveness;
mod metadata;
mod op;
mod program;

pub use chunk::Chunk;
pub use metadata::{
    CallableIdentity, Capture, CaptureDetail, CaptureListId, Constant, ForeignResourceSignature,
    ForeignResultCheck, GlobalNameId, MatchMapKey, MatchPattern, MatchPatternId, MatchRest,
    MatchType, ModuleDeclaration, ModuleTag, ParameterSignature, SchemaField, SchemaFields,
    SchemaFieldsId, SelectCase, SourceId, SourceSpan, SpanId, StructFieldsId,
};
pub use op::{
    BinaryOperator, CallArgumentKind, DeferMode, GlobalUpdate, Instruction, Op, ReadSource,
};
pub use program::{BytecodeLayoutMetrics, Program, ProgramBuilder};
#[cfg(feature = "native-hooks")]
pub use program::{NativeParameterItem, NativeSimpleTest};

#[doc(hidden)]
pub use chunk::{CompiledChunk, PackedInstruction, PackedOpcode};
pub(crate) use liveness::{MOVE_LOCAL, MOVE_LOCAL_OPERAND};
pub(crate) use metadata::{
    CallArgumentsId, InterpolationId, ListSpreadId, SelectCasesId, SelectedCallId,
};
pub use program::{Entrypoint, EntrypointArguments};
#[cfg(feature = "native-hooks")]
pub use program::{VerifiedChunk, VerifiedInstruction};
