//! Hooks for a native-code tier, behind the `native-hooks` feature: a count
//! of entries per chunk, the tier the VM tells when a chunk becomes hot, and
//! the compiled code the VM then enters instead of interpreting.
//!
//! This is an internal contract with `slug-native-tier`, not part of the
//! native ABI; see `docs/decisions/2026-11-18-desktop-native-tier-crate.md`.

use alloc::{sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::OnceLock;

use crate::{
    Program, Value, Vm,
    sync::{Code, Sendable},
    value::BindingCell,
};

/// A native-code tier. The VM counts each chunk's entries (calls and
/// `recur`s) and tells the tier once a chunk reaches its threshold.
#[doc(hidden)]
pub trait NativeTier: Send + Sync {
    /// Entries before a chunk is hot. Zero and one both mean the first.
    fn threshold(&self) -> u32;

    /// `chunk` became hot: the tier may compile it and return its code, or
    /// compile it on another thread and [`HotChunk::install`] it there.
    /// Called at most once a chunk.
    fn hot(&self, chunk: HotChunk) -> Option<Arc<dyn NativeCode>>;
}

/// A chunk that became hot, which a tier may compile on another thread.
/// It may cross threads under `Sendable`'s rules: a program is `val`-only
/// data, which forks on other threads share already, and the chunk's
/// native slot is atomic.
///
/// One lives exactly as long as its chunk's compile is in flight.
#[doc(hidden)]
pub struct HotChunk {
    program: Sendable<Code<Program>>,
    chunk: usize,
}

/// Hot chunks the tier has not finished with. While any is in flight, a
/// compiled caller of one leaves native code at each call to it, so exits
/// are not held against a chunk then.
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

impl HotChunk {
    fn new(program: &Code<Program>, chunk: usize) -> Self {
        IN_FLIGHT.fetch_add(1, Ordering::Relaxed);
        Self {
            program: Sendable::new(Code::clone(program)),
            chunk,
        }
    }

    #[must_use]
    pub fn program(&self) -> &Program {
        self.program.get()
    }

    #[must_use]
    pub fn chunk(&self) -> usize {
        self.chunk
    }

    /// Makes `code` the chunk's native code, which its next entry runs.
    /// Returns false when it has code already.
    pub fn install(&self, code: Arc<dyn NativeCode>) -> bool {
        self.program()
            .chunk(self.chunk)
            .is_some_and(|chunk| chunk.native.install(code))
    }
}

impl Drop for HotChunk {
    fn drop(&mut self) {
        IN_FLIGHT.fetch_sub(1, Ordering::Relaxed);
    }
}

/// A chunk compiled to native code.
#[doc(hidden)]
pub trait NativeCode: Send + Sync {
    /// Runs the chunk from its first instruction, in the active frame, whose
    /// function is `closure`, with that frame's `locals`.
    /// Its `locals` are taken, leaving the vector empty. With `past_checks`,
    /// a call proven to pass the chunk's entry checks, it may start where
    /// they end, as a full positional `recur` re-enters.
    fn run(
        &self,
        vm: &mut Vm,
        closure: &Value,
        locals: &mut Vec<Value>,
        past_checks: bool,
    ) -> NativeOutcome;

    /// The tier's own type, for native code that calls this code directly.
    fn as_any(&self) -> &dyn core::any::Any;
}

/// How native code left its frame.
#[doc(hidden)]
#[allow(
    clippy::large_enum_variant,
    reason = "made once an entry and moved out at once; boxing an exit costs an allocation"
)]
pub enum NativeOutcome {
    /// The function returned this value.
    Return(Value),
    /// Native code stopped before instruction `ip`, leaving the frame's
    /// locals and its own operand-stack values as given, and above it the
    /// `frames` of the calls native code was making, outermost first; the
    /// interpreter continues in the innermost.
    Exit {
        ip: usize,
        locals: Vec<NativeLocal>,
        stack: Vec<Value>,
        frames: Vec<NativeFrame>,
        /// A builtin the innermost frame called, which failed: the
        /// interpreter reports it there, past the call.
        failure: Option<NativeFailure>,
        /// The frame's scopes and what is deferred in them.
        scopes: NativeScopes,
        /// Whether the frame left while running its deferred actions for
        /// the instruction at `ip`, one of which left too: its frame is
        /// the first of `frames`.
        unwinding: bool,
    },
}

/// The scopes of a frame native code leaves: how deep it is, and each
/// action deferred in it, first deferred first, with the depth of the
/// scope it belongs to (the function's own is 1).
#[doc(hidden)]
#[derive(Default)]
pub struct NativeScopes {
    pub depth: u32,
    pub deferred: Vec<NativeDeferred>,
}

/// An action native code deferred.
#[doc(hidden)]
pub struct NativeDeferred {
    pub action: Value,
    pub mode: crate::DeferMode,
    pub depth: u32,
}

/// What native code did that failed, past the instruction, for the
/// interpreter to report as that instruction's error.
#[doc(hidden)]
pub enum NativeFailure {
    /// A builtin's call.
    Builtin(BuiltinFailure),
    /// An instruction native code ran itself.
    Operation {
        kind: crate::RuntimeErrorKind,
        message: alloc::string::String,
    },
}

/// A builtin's call that failed.
#[doc(hidden)]
pub struct BuiltinFailure {
    pub(crate) callee: Value,
    pub(crate) invocation: crate::native::NativeInvocation,
}

/// A call native code was making when it exited, as an interpreter frame:
/// `closure` stopped before instruction `ip`.
#[doc(hidden)]
pub struct NativeFrame {
    pub closure: Value,
    pub ip: usize,
    pub locals: Vec<NativeLocal>,
    pub stack: Vec<Value>,
    pub scopes: NativeScopes,
    /// As [`NativeOutcome::Exit`]'s: the next frame is a deferred action
    /// of this one's.
    pub unwinding: bool,
}

/// A local of a frame native code runs or leaves: its value, or, once a
/// closure captured it, the cell that closure shares.
#[doc(hidden)]
pub enum NativeLocal {
    Value(Value),
    Cell(NativeCell),
}

/// A captured local's cell.
#[doc(hidden)]
#[derive(Clone)]
pub struct NativeCell(pub(crate) BindingCell);

impl NativeLocal {
    /// The local's value, as `GetLocal` reads it.
    #[must_use]
    pub fn get(&self) -> Value {
        match self {
            Self::Value(value) => value.clone(),
            Self::Cell(cell) => cell.0.borrow().clone(),
        }
    }

    /// Calls `read` with the local's value, in place.
    pub fn read<R>(&self, read: impl FnOnce(&Value) -> R) -> R {
        match self {
            Self::Value(value) => read(value),
            Self::Cell(cell) => read(&cell.0.borrow()),
        }
    }

    /// Sets the local, as `SetLocal` does.
    pub fn set(&mut self, value: Value) {
        match self {
            Self::Value(local) => *local = value,
            Self::Cell(cell) => *cell.0.borrow_mut() = value,
        }
    }
}

static TIER: OnceLock<Arc<dyn NativeTier>> = OnceLock::new();

/// Installs this process's native tier, before any program runs. Returns
/// false, and changes nothing, if a tier was installed already.
#[doc(hidden)]
pub fn install_native_tier(tier: Arc<dyn NativeTier>) -> bool {
    TIER.set(tier).is_ok()
}

/// Not counted yet: the first entry reads the tier's threshold.
const FRESH: u32 = 0;
/// Compiled: entries run the native code.
const COMPILED: u32 = u32::MAX - 1;
/// Hot but not compiled, or no tier is installed: nothing more to count.
/// A compiled chunk that settled, leaving early on most entries, is tried
/// again after [`RETRY_AFTER`] interpreted entries, then after twice as
/// many each time it settles again.
const SETTLED: u32 = u32::MAX;

/// A chunk's entries left before it is hot, and its native code once
/// compiled. Chunks are shared between threads; a racing decrement only
/// loses a count, so relaxed loads and stores suffice, as for
/// [`crate::sync::Hint`]. Only settling uses a compare-exchange, so the
/// tier hears of a chunk once.
pub(crate) struct NativeSlot {
    state: AtomicU32,
    code: OnceLock<Arc<dyn NativeCode>>,
    /// Entries into the native code from the interpreter, and how many of
    /// them it left again early, or declined.
    entries: AtomicU32,
    exits: AtomicU32,
    /// How many times the compiled chunk has settled.
    settles: AtomicU32,
}

/// Entries before a chunk's exits are judged.
const JUDGED_AFTER: u32 = 64;
/// Counts are halved here, so recent entries weigh most.
const DECAY_AT: u32 = 1 << 16;
/// Interpreted entries before a settled chunk's code is tried again: what
/// it left on may have been passing, a callee not compiled yet, say.
const RETRY_AFTER: u32 = 1 << 10;
/// The most the wait doubles.
const MOST_BACKOFF: u32 = 10;

impl NativeSlot {
    pub(crate) const fn new() -> Self {
        Self {
            state: AtomicU32::new(FRESH),
            code: OnceLock::new(),
            entries: AtomicU32::new(0),
            exits: AtomicU32::new(0),
            settles: AtomicU32::new(0),
        }
    }

    /// Records an entry into the native code from the interpreter, and
    /// whether it left early or was declined. A chunk that does so on most
    /// entries, such as a loop around a call native code cannot make,
    /// costs more entering and leaving than it saves: it settles, and stays
    /// interpreted from then on.
    #[inline]
    pub(crate) fn record_entry(&self, exited: bool) {
        // An exit while another chunk compiles may be a call to it.
        let exited = exited && IN_FLIGHT.load(Ordering::Relaxed) == 0;
        let mut entries = self.entries.load(Ordering::Relaxed) + 1;
        let mut exits = self.exits.load(Ordering::Relaxed) + u32::from(exited);
        let decayed = entries >= DECAY_AT;
        if decayed {
            entries /= 2;
            exits /= 2;
        }
        self.entries.store(entries, Ordering::Relaxed);
        if exited || decayed {
            self.exits.store(exits, Ordering::Relaxed);
        }
        if exited && entries >= JUDGED_AFTER && exits * 2 > entries {
            // From here `entries` counts interpreted entries to the retry.
            self.entries.store(0, Ordering::Relaxed);
            let settles = self.settles.load(Ordering::Relaxed);
            self.settles
                .store(settles.saturating_add(1), Ordering::Relaxed);
            self.state.store(SETTLED, Ordering::Relaxed);
        }
    }

    /// Counts one entry into chunk `chunk` of `program`, and returns its
    /// native code once it has some.
    #[inline]
    pub(crate) fn tick(
        &self,
        program: &Code<Program>,
        chunk: usize,
    ) -> Option<&Arc<dyn NativeCode>> {
        let left = self.state.load(Ordering::Relaxed);
        // One comparison for the common case, 2 ..= COMPILED - 1 left.
        if left.wrapping_sub(2) < COMPILED - 2 {
            self.state.store(left - 1, Ordering::Relaxed);
            None
        } else if left == COMPILED {
            self.code.get()
        } else if left == SETTLED {
            self.settled()
        } else {
            self.reached(program, chunk, left)
        }
    }

    /// An entry into a settled chunk: its code once it is due a retry.
    #[inline(never)]
    fn settled(&self) -> Option<&Arc<dyn NativeCode>> {
        let code = self.code.get()?;
        let entries = self.entries.load(Ordering::Relaxed) + 1;
        let backoff = self
            .settles
            .load(Ordering::Relaxed)
            .saturating_sub(1)
            .min(MOST_BACKOFF);
        if entries < RETRY_AFTER << backoff {
            self.entries.store(entries, Ordering::Relaxed);
            return None;
        }
        self.entries.store(0, Ordering::Relaxed);
        self.exits.store(0, Ordering::Relaxed);
        self.state.store(COMPILED, Ordering::Relaxed);
        Some(code)
    }

    #[cold]
    #[inline(never)]
    fn reached(
        &self,
        program: &Code<Program>,
        chunk: usize,
        left: u32,
    ) -> Option<&Arc<dyn NativeCode>> {
        let Some(tier) = TIER.get() else {
            self.state.store(SETTLED, Ordering::Relaxed);
            return None;
        };
        if left == FRESH {
            let threshold = tier.threshold();
            if threshold > 1 {
                self.state.store(threshold - 1, Ordering::Relaxed);
                return None;
            }
        }
        if self
            .state
            .compare_exchange(left, SETTLED, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
        {
            return None;
        }
        let code = tier.hot(HotChunk::new(program, chunk))?;
        self.install(code);
        self.code.get()
    }

    /// The chunk's native code, if it is compiled, without counting an
    /// entry.
    #[inline]
    pub(crate) fn compiled(&self) -> Option<&Arc<dyn NativeCode>> {
        if self.state.load(Ordering::Acquire) == COMPILED {
            self.code.get()
        } else {
            None
        }
    }

    /// Makes `code` the chunk's native code, which its next entry runs.
    /// The code is set before the state says so, and once only.
    pub(crate) fn install(&self, code: Arc<dyn NativeCode>) -> bool {
        if self.code.set(code).is_err() {
            return false;
        }
        self.state.store(COMPILED, Ordering::Release);
        true
    }
}

impl Clone for NativeSlot {
    /// A copied chunk starts counting again.
    fn clone(&self) -> Self {
        Self::new()
    }
}

impl core::fmt::Debug for NativeSlot {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("NativeSlot")
            .field("state", &self.state.load(Ordering::Relaxed))
            .field("compiled", &self.code.get().is_some())
            .field("entries", &self.entries.load(Ordering::Relaxed))
            .field("exits", &self.exits.load(Ordering::Relaxed))
            .field("settles", &self.settles.load(Ordering::Relaxed))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compiled() -> NativeSlot {
        let slot = NativeSlot::new();
        slot.state.store(COMPILED, Ordering::Relaxed);
        slot
    }

    #[test]
    fn a_chunk_that_mostly_exits_settles() {
        let slot = compiled();
        for _ in 0..JUDGED_AFTER - 1 {
            slot.record_entry(true);
        }
        assert_eq!(slot.state.load(Ordering::Relaxed), COMPILED);
        slot.record_entry(true);
        assert_eq!(slot.state.load(Ordering::Relaxed), SETTLED);
    }

    struct NoCode;

    impl NativeCode for NoCode {
        fn run(&self, _: &mut Vm, _: &Value, _: &mut Vec<Value>, _: bool) -> NativeOutcome {
            unreachable!("the test runs no code")
        }

        fn as_any(&self) -> &dyn core::any::Any {
            self
        }
    }

    fn settle(slot: &NativeSlot) {
        for _ in 0..JUDGED_AFTER {
            slot.record_entry(true);
        }
        assert_eq!(slot.state.load(Ordering::Relaxed), SETTLED);
    }

    #[test]
    fn a_settled_chunk_is_tried_again_later_each_time() {
        let slot = NativeSlot::new();
        assert!(slot.install(Arc::new(NoCode)));
        for wait in [RETRY_AFTER, RETRY_AFTER * 2, RETRY_AFTER * 4] {
            settle(&slot);
            for _ in 1..wait {
                assert!(slot.settled().is_none());
            }
            assert!(slot.settled().is_some());
            assert_eq!(slot.state.load(Ordering::Relaxed), COMPILED);
        }
    }

    #[test]
    fn a_chunk_without_code_stays_settled() {
        let slot = NativeSlot::new();
        slot.state.store(SETTLED, Ordering::Relaxed);
        for _ in 0..RETRY_AFTER * 2 {
            assert!(slot.settled().is_none());
        }
    }

    #[test]
    fn a_chunk_that_mostly_returns_stays_compiled() {
        let slot = compiled();
        for entry in 0..DECAY_AT * 3 {
            slot.record_entry(entry % 3 == 0);
        }
        assert_eq!(slot.state.load(Ordering::Relaxed), COMPILED);
        assert!(slot.entries.load(Ordering::Relaxed) < DECAY_AT);
    }
}
