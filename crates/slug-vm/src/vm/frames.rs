//! Call-frame representation and frame-local binding storage.
//!
//! Frames retain the code owner, lexical locals, deferred scopes, and source
//! location needed to preserve checked runtime errors across calls and cleanup.

use alloc::vec::Vec;

use crate::{
    Program, SpanId, Value,
    value::{BindingCell, Closure, GlobalEnvironment},
};

use super::CleanupAction;
use super::Deferred;

#[derive(Clone)]
pub(super) struct Frame {
    /// The function running in this frame. It also owns the frame's program
    /// and global table, which the frame borrows rather than counts.
    pub(super) closure: crate::sync::Code<Closure>,
    pub(super) call_span: Option<CallSpan>,
    pub(super) ip: usize,
    pub(super) stack_base: usize,
    pub(super) locals: Vec<LocalSlot>,
    pub(super) provided: ProvidedArguments,
    pub(super) scopes: Vec<Vec<Deferred>>,
    /// Set when this frame is running a deferred action.
    pub(super) cleanup: Option<CleanupAction>,
    /// Lexical scope depth, including the function's root scope.
    pub(super) scope_depth: u32,
    /// Set when a full positional `recur` rewinds to the first instruction
    /// to reach native code: its arguments are checked, so neither the code
    /// nor the interpreter may run the entry checks on them again.
    #[cfg(feature = "native-hooks")]
    pub(super) recur_checked: bool,
}

impl Frame {
    /// The code unit that owns this frame's instruction pointer and chunk.
    ///
    /// An execution can cross program boundaries through closures, so this
    /// cannot be inferred from a VM-wide program owner.
    #[inline]
    pub(super) fn program(&self) -> &crate::sync::Code<Program> {
        &self.closure.program
    }

    #[inline]
    pub(super) fn globals(&self) -> &GlobalEnvironment {
        &self.closure.globals
    }
}

/// The call site retained for an eventual stack trace.
///
/// Ordinary source calls refer to the caller's installed span table. The
/// caller frame remains live while its callee runs, so the owned span only
/// remains necessary for a closure started in another task's execution.
#[derive(Clone)]
pub(super) enum CallSpan {
    Instruction(SpanId),
    #[cfg(feature = "concurrency")]
    Owned(alloc::boxed::Box<crate::SourceSpan>),
}

#[derive(Clone)]
pub(crate) enum ProvidedArguments {
    All,
    Bitmap(Vec<bool>),
}

impl ProvidedArguments {
    pub(super) fn is_provided(&self, slot: usize) -> bool {
        match self {
            Self::All => true,
            Self::Bitmap(provided) => provided.get(slot).copied().unwrap_or(false),
        }
    }
}

#[derive(Clone)]
pub(super) enum LocalSlot {
    Direct(Value),
    Captured(BindingCell),
}

#[cfg(feature = "native-hooks")]
impl LocalSlot {
    /// The slot for a local native code left.
    pub(super) fn from_native(local: crate::tiering::NativeLocal) -> Self {
        match local {
            crate::tiering::NativeLocal::Value(value) => Self::Direct(value),
            crate::tiering::NativeLocal::Cell(cell) => Self::Captured(cell.0),
        }
    }
}
