//! Running generated code: the context it runs with, the Rust functions it
//! calls, and entering it from the VM.
//!
//! This module and [`crate::jit`] hold the crate's only `unsafe` code. Each
//! function generated code calls takes raw pointers into the native frame,
//! turns them into references, and calls safe Rust, including `slug-vm`'s
//! own operations.

#![allow(unsafe_code)]

use std::mem::{MaybeUninit, offset_of, size_of};
use std::sync::atomic::{AtomicPtr, AtomicU8, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use slug_vm::{
    BinaryOperator, Capture, DeferMode, GlobalNameId, MatchPatternId, NativeCode, NativeDeferred,
    NativeFailure, NativeFrame, NativeLocal, NativeOperation, NativeOutcome, NativeReadSource,
    NativeScopes, Value, Vm,
};

/// Where generated code finds a [`Value`]'s parts. `Value` is `repr(u64)`
/// on 64-bit targets: a word tag, then its payload from the next word.
pub(crate) mod layout {
    pub(crate) const SIZE: i32 = 24;
    pub(crate) const PAYLOAD: i32 = 8;
    pub(crate) const NIL: i64 = 1;
    pub(crate) const BOOL: i64 = 2;
    pub(crate) const INT: i64 = 3;
    pub(crate) const FLOAT: i64 = 4;
    /// Tags from here on may own something to count or drop.
    pub(crate) const FIRST_COUNTED: i64 = 5;
}

/// Where a shaped map keeps what generated code reads to find a field, as
/// byte offsets from where it is held: a `Value::Map`'s payload points at
/// the map's storage, whose count comes first, then its tag, then the
/// shape and the values. Found by looking at a map made for it, since the
/// layout of Rust's own types is not one the language fixes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ShapedLayout {
    /// The tag of a `Value::Map`.
    pub(crate) map_tag: i64,
    /// The byte after the storage's count is a one for a shaped map.
    pub(crate) values_pointer: i32,
    pub(crate) length: i32,
    pub(crate) shape: i32,
    /// Within the shape's storage: where its keys start.
    pub(crate) keys_pointer: i32,
    /// The tags a value read from a map may have, one bit each, which
    /// is every one that has a kind (a module binding does not).
    pub(crate) readable: u64,
}

/// The offset of a shaped map's tag within its storage, and what it is.
pub(crate) const SHAPED_TAG_OFFSET: i32 = 8;
pub(crate) const SHAPED_TAG: i64 = 1;

/// The tags of the values that have a kind, one bit each: every value but a
/// module binding to resolve and the marker of a name not yet defined.
pub(crate) fn readable_tags() -> u64 {
    (0..64u64)
        .filter(|tag| {
            usize::try_from(*tag)
                .ok()
                .and_then(|tag| slug_vm::check_kinds::BY_TAG.get(tag).copied())
                .is_some_and(|kind| kind != 0)
        })
        .fold(0u64, |mask, tag| mask | (1 << tag))
}

/// Whether string `value` equals the string literal at `literal`, which
/// `native_simple_pattern` gave.
pub(crate) extern "C" fn native_str_equals(value: *const Value, literal: usize) -> u32 {
    // SAFETY: generated code passes an initialized string and the address of
    // a string pattern literal of the program its code belongs to.
    unsafe {
        match (&*value, &*(literal as *const Value)) {
            (Value::Str(left), Value::Str(right)) => u32::from(left == right),
            _ => 0,
        }
    }
}

/// The layout of shaped maps, or `None` where it is not as generated code
/// expects, which keeps it to calling the runtime.
pub(crate) fn shaped_layout() -> Option<&'static ShapedLayout> {
    static LAYOUT: OnceLock<Option<ShapedLayout>> = OnceLock::new();
    LAYOUT.get_or_init(probe_shaped_layout).as_ref()
}

fn probe_shaped_layout() -> Option<ShapedLayout> {
    // SAFETY: reads the words of values made here, which are as long as
    // the types they are of say, at addresses those values point to.
    unsafe {
        let words = |value: &Value| std::ptr::from_ref(value).cast::<u64>();
        let map = Value::native_shaped_probe();
        let map_tag = words(&map).read();
        let storage = words(&map).add(1).read() as *const u64;
        // The count, with this one reference.
        if storage.read() != 1 || storage.cast::<u8>().add(SHAPED_TAG_OFFSET as usize).read() != 1 {
            return None;
        }
        let (mut values_pointer, mut length, mut shape) = (None, None, None);
        // The shaped storage's four words follow the tag, which is padded
        // out; the allocation past them holds whatever it held before.
        for word in 2..6usize {
            let found = storage.add(word).read();
            let offset = i32::try_from(word * 8).ok()?;
            match found {
                3 => length = Some(offset),
                // The capacity, which is five, and any unused word.
                0 | 5 => {}
                pointer => {
                    let target = pointer as *const u64;
                    if target.read() == layout::INT as u64 && target.add(1).read() == 1 {
                        values_pointer = Some(offset);
                    } else if shape.is_none() {
                        shape = Some((offset, target));
                    }
                }
            }
        }
        let (values_pointer, length) = (values_pointer?, length?);
        let (shape_offset, shape_storage) = shape?;
        // The shape's storage: a count, then the keys, a pointer and a
        // length of three.
        let (mut keys_pointer, mut keys_length) = (None, None);
        // Its two words, and no more: the storage ends after them.
        for word in 1..3usize {
            let found = shape_storage.add(word).read();
            let offset = i32::try_from(word * 8).ok()?;
            if found == 3 {
                keys_length = Some(offset);
            } else if found > 4096 {
                let key = found as *const u64;
                if key.read() == words(&Value::string("k")).read() {
                    keys_pointer = Some(offset);
                }
            }
        }
        keys_length?;
        let keys_pointer = keys_pointer?;
        let readable = readable_tags();
        drop(map);
        Some(ShapedLayout {
            map_tag: i64::try_from(map_tag).ok()?,
            values_pointer,
            length,
            shape: shape_offset,
            keys_pointer,
            readable,
        })
    }
}

/// What identifies the string key constant at `address`, a `Value::Str`:
/// the address of its text, which every use of the same constant shares.
pub(crate) fn key_identity(address: usize) -> u64 {
    // SAFETY: the address is of a string key constant of the chunk the
    // calling code belongs to, whose `Value` is two words or more.
    unsafe { (address as *const u64).add(1).read() }
}

/// The address of module-level name `name`'s value, or null where
/// the interpreter must read it.
pub(crate) extern "C" fn native_global_address(context: *mut Context, name: u32) -> *const Value {
    // SAFETY: generated code passes its own context.
    unsafe {
        let context = &*context;
        (*context.vm)
            .native_global_address(&*context.closure, GlobalNameId::new(name))
            .unwrap_or(std::ptr::null())
    }
}

/// Whether this build's `Value` has the layout [`layout`] describes. The
/// tier compiles nothing if not.
pub(crate) fn layout_matches() -> bool {
    fn tag(value: &Value) -> u64 {
        // SAFETY: a `Value` is 24 bytes, and a `repr(u64)` enum's tag is
        // its initialized first word.
        unsafe { std::ptr::from_ref(value).cast::<u64>().read() }
    }
    fn word(value: &Value) -> u64 {
        // SAFETY: an `Int` or `Float` payload is the initialized second word.
        unsafe { std::ptr::from_ref(value).cast::<u64>().add(1).read() }
    }
    fn byte(value: &Value) -> u8 {
        // SAFETY: a `Bool` payload is the initialized byte at offset 8.
        unsafe { std::ptr::from_ref(value).cast::<u8>().add(8).read() }
    }
    // A `CheckKinds` tests a tag against `check_kinds::tag_mask`, which
    // takes each tag's kind from the variant's position: each value here has
    // the kind its tag says.
    let kinds_match = [
        Value::Nil,
        Value::Bool(true),
        Value::Int(1),
        Value::Float(1.5),
        Value::string("s"),
        Value::Bytes(std::sync::Arc::new(vec![1])),
        Value::list(vec![Value::Int(1)]),
        Value::map(vec![(Value::string("k"), Value::Nil)]),
        Value::Builtin(slug_vm::Builtin::Int),
        Value::Uninitialized,
    ]
    .iter()
    .all(|value| {
        let kind = usize::try_from(tag(value))
            .ok()
            .and_then(|tag| slug_vm::check_kinds::BY_TAG.get(tag).copied());
        kind.is_some_and(|kind| {
            (kind == 0 && !value.has_kind_in(u32::MAX)) || (kind != 0 && value.has_kind_in(kind))
        })
    });
    kinds_match
        && size_of::<Value>() == layout::SIZE as usize
        && tag(&Value::Nil) == layout::NIL as u64
        && tag(&Value::Bool(true)) == layout::BOOL as u64
        && byte(&Value::Bool(true)) == 1
        && byte(&Value::Bool(false)) == 0
        && tag(&Value::Int(-7)) == layout::INT as u64
        && word(&Value::Int(-7)) == (-7i64).cast_unsigned()
        && tag(&Value::Float(1.5)) == layout::FLOAT as u64
        && word(&Value::Float(1.5)) == 1.5f64.to_bits()
}

/// An exit table's entry for a captured local, which the context holds
/// rather than a slot.
pub(crate) const CELL_LOCAL: u32 = u32::MAX;

/// One frame's state as the interpreter will see it at an exit: each
/// local's slot, or [`CELL_LOCAL`], and each of the function's own stack
/// values' slot.
#[derive(Clone, Debug)]
pub(crate) struct ExitTable {
    pub(crate) ip: usize,
    /// The frame's scope depth there.
    pub(crate) scope: u32,
    /// Whether it leaves while running the deferred actions of the
    /// instruction at `ip`, one of which left: [`native_cleanup`]'s
    /// [`CLEANUP_EXITED`].
    pub(crate) unwinding: bool,
    pub(crate) locals: Vec<u32>,
    pub(crate) stack: Vec<u32>,
}

/// The machine stack native calls may use from where the interpreter
/// entered native code. A call past it leaves to the interpreter, which
/// keeps its frames on the heap and has no limit of its own. Frames differ
/// in size, so the bound is in bytes rather than calls; it leaves most of
/// a fork thread's 2 MiB stack to everything else.
pub(crate) const STACK_BUDGET: usize = 256 * 1024;

/// Counts for `SLUG_NATIVE_TRACE`'s summary, kept only while tracing.
pub(crate) mod stats {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    pub(crate) static TRACING: AtomicBool = AtomicBool::new(false);
    /// Entries into native code from the interpreter.
    pub(crate) static ENTRIES: AtomicU64 = AtomicU64::new(0);
    /// Activations that left to the interpreter, callers included.
    pub(crate) static EXITS: AtomicU64 = AtomicU64::new(0);
    /// Calls native code could not make because the callee had no native
    /// code (or was not a closure an exact call enters).
    pub(crate) static UNCOMPILED_CALLS: AtomicU64 = AtomicU64::new(0);
    /// Deferred actions native code ran.
    pub(crate) static ACTIONS: AtomicU64 = AtomicU64::new(0);
    /// Deferred actions native code ran that left to the interpreter.
    pub(crate) static ACTIONS_LEFT: AtomicU64 = AtomicU64::new(0);

    #[inline]
    pub(crate) fn count(counter: &AtomicU64) {
        if TRACING.load(Ordering::Relaxed) {
            counter.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// What every activation of one entry from the interpreter shares.
/// Generated code reads `base`, first.
#[repr(C)]
struct Root {
    /// An address near the top of the machine stack at the entry.
    base: usize,
    /// The frames of exiting calls, innermost first.
    frames: Vec<NativeFrame>,
    /// A builtin's failed call, which the innermost frame left past.
    failure: Option<NativeFailure>,
    /// A match's bindings, kept between matches so each reuses the space.
    bindings: Vec<Value>,
}

/// The machine stack used since `root`'s entry, roughly: native frames
/// and the Rust frames between them.
#[inline]
fn stack_used(root: &Root) -> usize {
    let here = 0u8;
    root.base.abs_diff(std::ptr::from_ref(&here) as usize)
}

/// A frame native code left to the interpreter.
struct Exited {
    ip: usize,
    locals: Vec<NativeLocal>,
    stack: Vec<Value>,
    scopes: NativeScopes,
    unwinding: bool,
}

impl Exited {
    /// The frame, of `closure`, as a call native code was making.
    fn into_frame(self, closure: Value) -> NativeFrame {
        let Self {
            ip,
            locals,
            stack,
            scopes,
            unwinding,
        } = self;
        NativeFrame {
            closure,
            ip,
            locals,
            stack,
            scopes,
            unwinding,
        }
    }
}

/// What one activation of generated code runs with. Its address is the
/// code's first argument. Plain data, so generated code builds one for a
/// compiled function it calls directly.
#[repr(C)]
pub(crate) struct Context {
    vm: *mut Vm,
    compiled: *const Compiled,
    /// The captured locals, by slot, of a function a closure captures
    /// locals of, whose other entries are unused; null for a function
    /// with none.
    cells: *mut Vec<NativeLocal>,
    /// The function running, a closure.
    closure: *const Value,
    root: *mut Root,
    /// The stamp of the running function's module table.
    globals: *const AtomicU64,
    /// The flag the VM checks at each call.
    attention: *const AtomicU8,
    /// Where a returning function writes its value, uninitialized until
    /// then: a local of [`Compiled::enter`], or the result slot of the
    /// caller that called it directly.
    ret: *mut Value,
    /// What an exit leaves for the interpreter, once it has: a `Box`.
    exit: *mut Exited,
    /// What the activation deferred, in order, of a function that
    /// defers; null for any other.
    deferred: *mut Vec<NativeDeferred>,
    /// Nonzero for a call proven to pass the entry checks, which starts
    /// where they end.
    past_checks: u32,
}

impl Context {
    /// The activation's cells: none for a function without them.
    ///
    /// # Safety
    ///
    /// The context must be a running activation's.
    unsafe fn cells(&mut self) -> &mut [NativeLocal] {
        if self.cells.is_null() {
            &mut []
        } else {
            // SAFETY: as the caller promises; `enter` points it at the
            // activation's cells.
            unsafe { &mut *self.cells }
        }
    }
}

/// Offsets generated code uses.
#[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)] // Small structs.
pub(crate) mod offsets {
    use super::{CallRecord, Context, Root, offset_of};

    pub(crate) const CONTEXT_VM: i32 = offset_of!(Context, vm) as i32;
    pub(crate) const CONTEXT_COMPILED: i32 = offset_of!(Context, compiled) as i32;
    pub(crate) const CONTEXT_CELLS: i32 = offset_of!(Context, cells) as i32;
    pub(crate) const CONTEXT_CLOSURE: i32 = offset_of!(Context, closure) as i32;
    pub(crate) const CONTEXT_ROOT: i32 = offset_of!(Context, root) as i32;
    pub(crate) const CONTEXT_GLOBALS: i32 = offset_of!(Context, globals) as i32;
    pub(crate) const CONTEXT_ATTENTION: i32 = offset_of!(Context, attention) as i32;
    pub(crate) const CONTEXT_RET: i32 = offset_of!(Context, ret) as i32;
    pub(crate) const CONTEXT_EXIT: i32 = offset_of!(Context, exit) as i32;
    pub(crate) const CONTEXT_DEFERRED: i32 = offset_of!(Context, deferred) as i32;
    pub(crate) const CONTEXT_PAST_CHECKS: i32 = offset_of!(Context, past_checks) as i32;
    pub(crate) const CONTEXT_SIZE: u32 = size_of::<Context>() as u32;
    pub(crate) const ROOT_BASE: i32 = offset_of!(Root, base) as i32;
    pub(crate) const RECORD_GLOBALS: i32 = offset_of!(CallRecord, globals) as i32;
    pub(crate) const RECORD_VERSION: i32 = offset_of!(CallRecord, version) as i32;
    pub(crate) const RECORD_ENTRY: i32 = offset_of!(CallRecord, entry) as i32;
    pub(crate) const RECORD_COMPILED: i32 = offset_of!(CallRecord, compiled) as i32;
    pub(crate) const RECORD_CALLEE_GLOBALS: i32 = offset_of!(CallRecord, callee_globals) as i32;
    pub(crate) const RECORD_CLOSURE: i32 = offset_of!(CallRecord, closure) as i32;
}

/// What a call site to a module-level name last called, for generated code
/// to call again directly while the caller's module table keeps its stamp:
/// a compiled closure that captures nothing and makes no cells, which an
/// exact call of the site's argument count enters.
#[repr(C)]
pub(crate) struct CallRecord {
    /// The caller's module table's stamp, and its value then.
    globals: *const AtomicU64,
    version: u64,
    entry: usize,
    compiled: *const Compiled,
    callee_globals: *const AtomicU64,
    /// For a record of a call of a value, not a name: the first two words
    /// of the host's `len` function, the one callee the record is for.
    /// Zero for a record of a call of a name.
    identity: [u64; 2],
    /// The callee, which this keeps alive, and its context points to.
    closure: Value,
}

// SAFETY: a record is shared by the threads that run its function. Its
// closure captures nothing, so it holds only its program, which is
// `val`-only data forks share already, its module table, a `SoloCell`
// that forks read, and resolved slots, which are atomic; cloning or
// dropping it changes only atomic counts (as `slug_vm`'s `Sendable`
// argues). The pointers are to a table the closure keeps alive and to
// code that lives as long as the process.
unsafe impl Send for CallRecord {}
// SAFETY: as for `Send`; threads only read a record.
unsafe impl Sync for CallRecord {}

/// The most records a function keeps: call sites refill theirs only when
/// a module table changes, as at a REPL's definitions.
const MAX_RECORDS: usize = 256;

/// The site argument of a call [`native_call`] keeps no record for.
pub(crate) const NO_SITE: u32 = u32::MAX;

/// The tag of a module binding's value, which a direct call's argument
/// must not be: the interpreter resolves it first.
pub(crate) fn binding_tag() -> i64 {
    static TAG: OnceLock<i64> = OnceLock::new();
    *TAG.get_or_init(|| {
        let sample = Vm::native_binding_sample();
        // SAFETY: a `Value`'s first word is its initialized tag (see
        // `layout`).
        unsafe { std::ptr::from_ref(&sample).cast::<i64>().read() }
    })
}

/// Status generated code returns.
pub(crate) const RETURNED: u32 = 0;
pub(crate) const EXITED: u32 = 1;

/// Status [`native_call`] returns: the callee returned, it was not called
/// (the caller leaves before the call), or it exited (the caller leaves
/// after it).
pub(crate) const CALL_RETURNED: u32 = 0;
pub(crate) const CALL_DECLINED: u32 = 1;
pub(crate) const CALL_EXITED: u32 = 2;

type Entry = unsafe extern "C" fn(*mut Context, *mut Value) -> u32;

/// A chunk compiled to native code.
pub(crate) struct Compiled {
    entry: usize,
    arity: usize,
    exits: Vec<ExitTable>,
    owning: Vec<u32>,
    /// Each module-level call site's record, or null; generated code reads
    /// them by address.
    sites: Box<[AtomicPtr<CallRecord>]>,
    /// The records, which live as long as the code, each where its site
    /// points.
    #[allow(clippy::vec_box, reason = "a record must not move")]
    records: Mutex<Vec<Box<CallRecord>>>,
    /// Which locals a closure captures, if any does.
    cells: Vec<bool>,
    /// The chunk and captures of each closure the function makes.
    closures: Vec<(usize, Vec<Capture>)>,
    operations: Vec<Operation>,
    matches: Vec<MatchSite>,
    /// The keys and hints of each fused chain of reads, which generated
    /// code reads by address.
    #[allow(dead_code, reason = "owned for its addresses")]
    chains: Vec<Box<[(usize, usize)]>>,
    /// Whether the function defers actions, which each activation keeps.
    defers: bool,
}

/// A `MatchCasePooled` [`native_match`] runs: its pattern, the slots of
/// the value and the pattern's operands, and how many values it pushes
/// when it matches, the value first.
pub(crate) struct MatchSite {
    pub(crate) pattern: MatchPatternId,
    pub(crate) operands: Vec<u32>,
    pub(crate) results: usize,
    /// A `TryMatchPooled`, which always continues: it pushes the bindings,
    /// or `nil` for each when the pattern fails, then whether it matched.
    pub(crate) tries: bool,
    /// For a `MatchLocalsPooled`, the slots of the parameters its items
    /// match, item `i` against parameter `i`; `operands` then holds only
    /// the pattern's operands, and it pushes only the bindings.
    pub(crate) subjects: Option<Vec<u32>>,
}

/// An instruction [`native_operation`] runs: its operands' slots, and
/// which of them it reads for the last time and so may move.
pub(crate) struct Operation {
    pub(crate) op: NativeOperation,
    pub(crate) operands: Vec<u32>,
    pub(crate) moves: Vec<bool>,
}

/// What [`Compiled`] is built from besides its code.
pub(crate) struct Tables {
    pub(crate) exits: Vec<ExitTable>,
    pub(crate) owning: Vec<u32>,
    pub(crate) cells: Vec<bool>,
    pub(crate) closures: Vec<(usize, Vec<Capture>)>,
    pub(crate) operations: Vec<Operation>,
    pub(crate) matches: Vec<MatchSite>,
    pub(crate) chains: Vec<Box<[(usize, usize)]>>,
    pub(crate) sites: Box<[AtomicPtr<CallRecord>]>,
    pub(crate) defers: bool,
}

/// Empty call-site records for a function with `count` module-level call
/// sites, whose addresses its code is generated with.
pub(crate) fn call_sites(count: usize) -> Box<[AtomicPtr<CallRecord>]> {
    (0..count)
        .map(|_| AtomicPtr::new(std::ptr::null_mut()))
        .collect()
}

impl Compiled {
    /// `entry` must be the address of finalized code generated for a
    /// function of `arity` parameters with these tables, which stays
    /// mapped for the life of the process.
    pub(crate) fn new(entry: *const u8, arity: usize, tables: Tables) -> Self {
        Self {
            entry: entry as usize,
            arity,
            exits: tables.exits,
            owning: tables.owning,
            sites: tables.sites,
            records: Mutex::new(Vec::new()),
            // With nothing captured, each activation's cells are empty,
            // and making them allocates nothing.
            cells: if tables.cells.contains(&true) {
                tables.cells
            } else {
                Vec::new()
            },
            closures: tables.closures,
            operations: tables.operations,
            matches: tables.matches,
            chains: tables.chains,
            defers: tables.defers,
        }
    }

    /// Fresh cells for an activation: a captured parameter takes its
    /// argument from `arguments`, leaving `nil` there, and any other
    /// captured local starts `nil`.
    ///
    /// # Safety
    ///
    /// `arguments` must point to `arity` initialized values.
    unsafe fn fresh_cells(&self, arguments: *mut Value) -> Vec<NativeLocal> {
        self.cells
            .iter()
            .enumerate()
            .map(|(index, cell)| {
                NativeLocal::Value(if *cell && index < self.arity {
                    // SAFETY: as the caller promises.
                    unsafe { std::ptr::replace(arguments.add(index), Value::Nil) }
                } else {
                    Value::Nil
                })
            })
            .collect()
    }

    /// Runs the code with the `arity` arguments at `arguments`, which it
    /// moves out.
    ///
    /// # Safety
    ///
    /// `vm` and `root` must be valid for the call, `closure` must be the
    /// function this code was compiled from, and `arguments` must point to
    /// `arity` initialized values the caller then forgets.
    unsafe fn enter(
        &self,
        vm: *mut Vm,
        closure: *const Value,
        root: *mut Root,
        arguments: *mut Value,
        past_checks: bool,
    ) -> Result<Value, Exited> {
        // SAFETY: as the caller promises.
        let mut cells = unsafe { self.fresh_cells(arguments) };
        // SAFETY: as the caller promises.
        let (globals, attention) = unsafe {
            (
                Vm::native_globals_version(&*closure),
                (*vm).native_attention_flag(),
            )
        };
        let mut ret = MaybeUninit::<Value>::uninit();
        let mut deferred = Vec::new();
        let mut context = Context {
            deferred: if self.defers {
                &raw mut deferred
            } else {
                std::ptr::null_mut()
            },
            vm,
            compiled: self,
            cells: if self.cells.is_empty() {
                std::ptr::null_mut()
            } else {
                &raw mut cells
            },
            closure,
            root,
            globals,
            attention,
            ret: ret.as_mut_ptr(),
            exit: std::ptr::null_mut(),
            past_checks: u32::from(past_checks),
        };
        // SAFETY: `entry` is finalized code with this signature (see
        // `Compiled::new`). It returns `RETURNED` only after writing `ret`,
        // and `EXITED` only after `native_exit` set `exit`.
        unsafe {
            let entry: Entry = std::mem::transmute::<usize, Entry>(self.entry);
            if entry(&raw mut context, arguments) == RETURNED {
                Ok(ret.assume_init())
            } else {
                assert!(
                    !context.exit.is_null(),
                    "native code exited through native_exit"
                );
                Err(*Box::from_raw(context.exit))
            }
        }
    }
}

impl NativeCode for Compiled {
    fn run(
        &self,
        vm: &mut Vm,
        closure: &Value,
        locals: &mut Vec<Value>,
        past_checks: bool,
    ) -> NativeOutcome {
        // The code takes the arguments; the other locals are the frame's
        // unset `nil`s, which it does not need.
        locals.truncate(self.arity);
        if locals.len() != self.arity {
            locals.resize(self.arity, Value::Nil);
        }
        stats::count(&stats::ENTRIES);
        let mut root = Root {
            bindings: Vec::new(),
            base: 0,
            frames: Vec::new(),
            failure: None,
        };
        root.base = std::ptr::from_ref(&root) as usize;
        // SAFETY: everything passed lives across the call; the code moves
        // the arguments out of `locals`, so they are forgotten here rather
        // than dropped twice.
        let outcome = unsafe {
            let outcome = self.enter(
                std::ptr::from_mut(vm),
                std::ptr::from_ref(closure),
                &raw mut root,
                locals.as_mut_ptr(),
                past_checks,
            );
            locals.set_len(0);
            outcome
        };
        match outcome {
            Ok(value) => NativeOutcome::Return(value),
            Err(Exited {
                ip,
                locals,
                stack,
                scopes,
                unwinding,
            }) => {
                root.frames.reverse();
                NativeOutcome::Exit {
                    ip,
                    locals,
                    stack,
                    frames: root.frames,
                    failure: root.failure,
                    scopes,
                    unwinding,
                }
            }
        }
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// The most parameters a call [`native_call`] supplies defaults for may
/// have.
const FILLED_ARGUMENTS: usize = 8;

/// Calls `callee`, or module-level name `name` when `callee` is null, with
/// the `count` arguments at `arguments`, which it takes, when it is a
/// compiled closure an exact positional call enters or a builtin: writes
/// its result to `out` and returns `CALL_RETURNED`. Returns `CALL_EXITED`
/// when the callee left to the interpreter, its frame recorded, or a
/// builtin failed, its failure recorded for the interpreter to report past
/// the call; and `CALL_DECLINED` when there was no such callee, the native
/// calls have used their stack budget, or the thread needs attention (a
/// cancelled fork, say), which the interpreter checks at every call.
/// A declined call drops its arguments but those `moved` marks, by bit,
/// which native code moved from its own slots and moves back. A call to a
/// module-level name at call site `site` (not [`NO_SITE`]) records the
/// closure it entered there, when it may, for the site to call directly.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)] // Generated code's call.
pub(crate) extern "C" fn native_call(
    context: *mut Context,
    name: u32,
    count: u32,
    site: u32,
    callee: *const Value,
    arguments: *mut Value,
    moved: u64,
    out: *mut Value,
    past_checks: u32,
) -> u32 {
    // SAFETY: generated code passes its own context, null or an
    // initialized callee, `count` initialized values it gives up, and a
    // slot holding no value that needs dropping. The VM is not otherwise
    // borrowed while native code runs.
    unsafe {
        let context = &*context;
        let root = context.root;
        // A closure held as a value, called with every argument and with
        // code to enter, is entered where it is: no clone of it, and no
        // count on its code.
        if !callee.is_null()
            && matches!(&*callee, Value::Closure(_))
            && stack_used(&*root) < STACK_BUDGET
            && !(*context.vm).native_needs_attention()
            && !std::slice::from_raw_parts(arguments, count as usize)
                .iter()
                .any(|value| matches!(value, Value::Binding { .. }))
            && let Some(code) = (*context.vm).native_entry_ref(&*callee, count as usize)
            && let Some(compiled) = code.as_any().downcast_ref::<Compiled>()
            && compiled.arity == count as usize
        {
            let outcome = compiled.enter(context.vm, callee, root, arguments, past_checks != 0);
            return match outcome {
                Ok(value) => {
                    out.write(value);
                    CALL_RETURNED
                }
                Err(exited) => {
                    (*root).frames.push(exited.into_frame((*callee).clone()));
                    CALL_EXITED
                }
            };
        }
        let arguments_slice = std::slice::from_raw_parts_mut(arguments, count as usize);
        let target = {
            let vm = &*context.vm;
            if stack_used(&*root) < STACK_BUDGET
                && !vm.native_needs_attention()
                // An argument the interpreter must resolve first.
                && !arguments_slice
                    .iter()
                    .any(|value| matches!(value, Value::Binding { .. }))
            {
                if callee.is_null() {
                    vm.native_global_callee(&*context.closure, GlobalNameId::new(name))
                } else {
                    vm.native_value_callee(&*callee)
                }
            } else {
                None
            }
        };
        let declined = |arguments: &mut [Value]| {
            for (index, argument) in arguments.iter_mut().enumerate() {
                if index >= 64 || moved & (1 << index) == 0 {
                    std::ptr::drop_in_place(argument);
                }
            }
            CALL_DECLINED
        };
        let Some(target) = target else {
            return declined(arguments_slice);
        };
        if matches!(
            target,
            Value::Native(_) | Value::DeclaredNative { .. } | Value::Builtin(_)
        ) {
            let Some(invoked) = (*context.vm).native_invoke(&target, arguments_slice) else {
                stats::count(&stats::UNCOMPILED_CALLS);
                return declined(arguments_slice);
            };
            std::ptr::drop_in_place(arguments_slice);
            return match invoked {
                Ok(value) => {
                    if site != NO_SITE && !callee.is_null() {
                        record_length(context, site, &*callee);
                    }
                    out.write(value);
                    CALL_RETURNED
                }
                Err(failure) => {
                    (*root).failure = Some(failure);
                    CALL_EXITED
                }
            };
        }
        let Some((closure, code)) = (*context.vm).native_entry(target, count as usize) else {
            stats::count(&stats::UNCOMPILED_CALLS);
            return declined(arguments_slice);
        };
        let Some(compiled) = code.as_any().downcast_ref::<Compiled>() else {
            return declined(arguments_slice);
        };
        let count = count as usize;
        // A call that leaves out parameters with plain defaults passes
        // them here; a site records only calls that pass every one, since
        // it calls the code with its own arguments.
        let mut full = [const { std::mem::MaybeUninit::<Value>::uninit() }; FILLED_ARGUMENTS];
        let arguments = if count == compiled.arity {
            if site != NO_SITE && callee.is_null() {
                record_call(context, name, site, &closure, compiled);
            }
            arguments
        } else if compiled.arity <= FILLED_ARGUMENTS {
            let full = full.as_mut_ptr().cast::<Value>();
            std::ptr::copy_nonoverlapping(arguments, full, count);
            for slot in count..compiled.arity {
                full.add(slot).write(Vm::native_default(&closure, slot));
            }
            full
        } else {
            return declined(arguments_slice);
        };
        // Only a call that gives every parameter starts past the checks.
        let past_checks = past_checks != 0 && count == compiled.arity;
        let outcome = compiled.enter(context.vm, &raw const closure, root, arguments, past_checks);
        match outcome {
            Ok(value) => {
                out.write(value);
                CALL_RETURNED
            }
            Err(exited) => {
                (*root).frames.push(exited.into_frame(closure));
                CALL_EXITED
            }
        }
    }
}

/// Records `closure`, which module-level name `name` resolved to, and its
/// code, as what call site `site` of the running function calls, when its
/// module table's stamp says when that changes and the code needs no
/// cells.
///
/// # Safety
///
/// `context` must be a running activation's, with a site `site`.
unsafe fn record_call(
    context: &Context,
    name: u32,
    site: u32,
    closure: &Value,
    compiled: &Compiled,
) {
    // SAFETY: as the caller promises.
    unsafe {
        let caller = &*context.compiled;
        if !compiled.cells.is_empty()
            || compiled.defers
            || context.globals.is_null()
            || !Vm::native_global_is_fixed(&*context.closure, GlobalNameId::new(name))
        {
            return;
        }
        let version = (*context.globals).load(Ordering::Acquire);
        let current = caller.sites[site as usize].load(Ordering::Acquire);
        if !current.is_null()
            && (*current).globals == context.globals
            && (*current).version == version
        {
            // Still holds: the call came here for another reason.
            return;
        }
        let mut records = caller
            .records
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if records.len() >= MAX_RECORDS {
            return;
        }
        let mut record = Box::new(CallRecord {
            globals: context.globals,
            version,
            entry: compiled.entry,
            compiled,
            callee_globals: Vm::native_globals_version(closure),
            identity: [0; 2],
            closure: closure.clone(),
        });
        caller.sites[site as usize].store(&raw mut *record, Ordering::Release);
        records.push(record);
    }
}

/// Records `callee`, the value a call site of one argument called, as what
/// the site calls inline, when it is the host's builtin `len`: generated
/// code then compares the callee's first two words with the record's and
/// takes the length itself.
///
/// # Safety
///
/// `context` must be a running activation's, with a site `site`.
unsafe fn record_length(context: &Context, site: u32, callee: &Value) {
    let Value::Native(function) = callee else {
        return;
    };
    if function.module_name() != "slug.builtin" || function.name() != "len" {
        return;
    }
    // SAFETY: as the caller promises; a `Value` is at least two words, the
    // first its tag, and a `Native`'s second the function's pointer.
    unsafe {
        let owner = &*context.compiled;
        let slot = &owner.sites[site as usize];
        if !slot.load(Ordering::Acquire).is_null() {
            return;
        }
        let words = std::ptr::from_ref(callee).cast::<u64>();
        let mut records = owner.records.lock().unwrap_or_else(PoisonError::into_inner);
        if records.len() >= MAX_RECORDS {
            return;
        }
        let mut record = Box::new(CallRecord {
            globals: std::ptr::null(),
            version: 0,
            entry: 0,
            compiled: std::ptr::null(),
            callee_globals: std::ptr::null(),
            identity: [words.read(), words.add(1).read()],
            closure: callee.clone(),
        });
        slot.store(&raw mut *record, Ordering::Release);
        records.push(record);
    }
}

/// How a list pattern sees the value at `value`: see
/// [`Vm::native_list_kind`].
pub(crate) extern "C" fn native_list_kind(value: *const Value) -> u32 {
    // SAFETY: generated code passes an initialized value.
    unsafe { Vm::native_list_kind(&*value) }
}

/// Writes the first element of the list at `value` to `head` and the rest
/// to `tail`, which `native_list_kind` said has an element.
pub(crate) extern "C" fn native_list_split(
    context: *mut Context,
    value: *const Value,
    head: *mut Value,
    tail: *mut Value,
) {
    // SAFETY: generated code passes its own context, a list with an
    // element, and two free slots.
    unsafe {
        let (first, rest) = (*(*context).vm)
            .native_list_split(&*value)
            .expect("the list has an element");
        head.write(first);
        tail.write(rest);
    }
}

/// For a call of one argument at the site whose record is at `slot`, whose
/// callee is `callee`: when the site recorded this callee as the host's
/// `len`, writes the length of the value at `argument` to `out`, drops the
/// argument, and returns `0`. Otherwise, or for a value `len` does not
/// take, as one the interpreter reports, returns `1` with the argument
/// still there.
pub(crate) extern "C" fn native_length(
    slot: *const AtomicPtr<CallRecord>,
    callee: *const Value,
    argument: *mut Value,
    out: *mut Value,
) -> u32 {
    // SAFETY: generated code passes the address of a site of its own
    // function's table, an initialized callee and argument, which it gives
    // up on success, and a slot holding no value that needs dropping.
    unsafe {
        let record = (*slot).load(Ordering::Acquire);
        if record.is_null() {
            return 1;
        }
        let words = callee.cast::<u64>();
        if (*record).identity != [words.read(), words.add(1).read()] {
            return 1;
        }
        let Some(length) = Vm::native_length(&*argument) else {
            return 1;
        };
        std::ptr::drop_in_place(argument);
        out.write(Value::Int(length));
        0
    }
}

/// Records the exit of a function generated code called directly, whose
/// context is `callee`, as [`native_call`] records one: the caller then
/// leaves past the call.
pub(crate) extern "C" fn native_call_exited(context: *mut Context, callee: *mut Context) {
    // SAFETY: generated code passes its own context, and the context of a
    // call it made that returned `EXITED`, which `native_exit` set.
    unsafe {
        let callee = &mut *callee;
        let exited = Box::from_raw(callee.exit);
        callee.exit = std::ptr::null_mut();
        (*(*context).root)
            .frames
            .push(exited.into_frame((*callee.closure).clone()));
    }
}

/// `operator` applied by the interpreter's own code, for an operand that is
/// not on a fast path. Writes the result to `out` and returns 0, or returns
/// 1 when the operation fails, so native code exits and the interpreter
/// fails with the error.
pub(crate) extern "C" fn native_binary(
    context: *mut Context,
    operator: u32,
    left: *const Value,
    right: *const Value,
    out: *mut Value,
) -> u32 {
    let Some(operator) = BINARY_OPERATORS.get(operator as usize) else {
        return 1;
    };
    // SAFETY: generated code passes its own context, and pointers to
    // initialized values in its frame; `out` is a slot holding no value
    // that needs dropping.
    unsafe {
        let vm = &*(*context).vm;
        match vm.native_binary(*operator, &*left, &*right) {
            Some(value) => {
                out.write(value);
                0
            }
            None => 1,
        }
    }
}

/// [`native_binary`] whose left operand, which `left` holds, the
/// instruction reads for the last time: the VM takes it, and adds to or
/// takes from a collection nothing else holds in place.
pub(crate) extern "C" fn native_binary_moving(
    context: *mut Context,
    operator: u32,
    left: *mut Value,
    right: *const Value,
    out: *mut Value,
) -> u32 {
    let Some(operator) = BINARY_OPERATORS.get(operator as usize) else {
        return 1;
    };
    // SAFETY: generated code passes its own context, its own initialized
    // slot for `left`, an initialized `right`, and a free slot.
    unsafe {
        let vm = &*(*context).vm;
        produce(out, vm.native_binary_moving(*operator, &mut *left, &*right))
    }
}

/// Writes `value` to `out` and returns 0, or returns 1 for `None`, so
/// native code leaves before the instruction and the interpreter runs it.
///
/// # Safety
///
/// `out` must be a slot holding no value that needs dropping.
unsafe fn produce(out: *mut Value, value: Option<Value>) -> u32 {
    match value {
        Some(value) => {
            // SAFETY: as the caller promises.
            unsafe { out.write(value) };
            0
        }
        None => 1,
    }
}

/// Module-level name `name` as the running function reads it.
pub(crate) extern "C" fn native_global(context: *mut Context, name: u32, out: *mut Value) -> u32 {
    // SAFETY: generated code passes its own context and a free slot.
    unsafe {
        let context = &*context;
        let value = (*context.vm).native_global(&*context.closure, GlobalNameId::new(name));
        produce(out, value)
    }
}

/// Sets module variable `name` to a clone of `value`: 0, or 1 when the
/// interpreter must.
pub(crate) extern "C" fn native_set_global(
    context: *mut Context,
    name: u32,
    value: *const Value,
) -> u32 {
    // SAFETY: generated code passes its own context and an initialized
    // value.
    unsafe {
        let context = &*context;
        u32::from(!(*context.vm).native_set_global(
            &*context.closure,
            GlobalNameId::new(name),
            &*value,
        ))
    }
}

/// Capture `index` of the running function.
pub(crate) extern "C" fn native_capture(context: *mut Context, index: u32, out: *mut Value) -> u32 {
    // SAFETY: generated code passes its own context and a free slot.
    unsafe {
        let context = &*context;
        let value = (*context.vm).native_capture(&*context.closure, index as usize);
        produce(out, value)
    }
}

/// Where [`native_index`] finds its collection.
pub(crate) const SOURCE_VALUE: u32 = 0;
pub(crate) const SOURCE_CAPTURE: u32 = 1;
pub(crate) const SOURCE_GLOBAL: u32 = 2;
pub(crate) const SOURCE_CELL: u32 = 3;
/// [`native_index`]'s `constant` when the key is a value.
pub(crate) const NO_CONSTANT: u32 = u32::MAX;

/// An index read: the collection is `collection` for `SOURCE_VALUE`, or
/// capture, module-level name, or captured local `operand`; the key is `key`, or value
/// constant `constant` of the running function's chunk.
pub(crate) extern "C" fn native_index(
    context: *mut Context,
    source: u32,
    operand: u32,
    collection: *const Value,
    key: *const Value,
    constant: u32,
    out: *mut Value,
) -> u32 {
    // SAFETY: generated code passes its own context, initialized values
    // where `source` and `constant` say there are some, and a free slot.
    unsafe {
        let context = &*context;
        let (key, constant) = if constant == NO_CONSTANT {
            (Some(&*key), None)
        } else {
            (None, Some(constant as usize))
        };
        let read = |source: NativeReadSource<'_>| {
            (*context.vm).native_index(&*context.closure, source, key, constant)
        };
        let value = match source {
            SOURCE_VALUE => read(NativeReadSource::Value(&*collection)),
            SOURCE_CAPTURE => read(NativeReadSource::Capture(operand as usize)),
            SOURCE_CELL => (&*context.cells)[operand as usize]
                .read(|collection| read(NativeReadSource::Value(collection))),
            _ => read(NativeReadSource::Global(GlobalNameId::new(operand))),
        };
        produce(out, value)
    }
}

/// The most constant-key reads one [`native_index_chain`] makes.
pub(crate) const MAX_CHAIN: usize = 4;

/// `count` constant-key reads one after another, `sites` the addresses of
/// each one's key and index hint, from the collection `source` says, without
/// keeping what each read but the last gives.
pub(crate) extern "C" fn native_index_chain(
    context: *mut Context,
    source: u32,
    operand: u32,
    collection: *const Value,
    sites: *const (usize, usize),
    count: u32,
    out: *mut Value,
) -> u32 {
    // SAFETY: generated code passes its own context, initialized values
    // where `source` says there is one, `count` (at most `MAX_CHAIN`)
    // addresses its function's program gave, which the code's chunk
    // outlives, and a free slot.
    unsafe {
        let context = &*context;
        let sites = std::slice::from_raw_parts(sites, count as usize);
        if count == 1 {
            let vm = &*context.vm;
            let held = match source {
                SOURCE_VALUE => Some(collection),
                SOURCE_CAPTURE => vm.native_capture_address(&*context.closure, operand as usize),
                SOURCE_GLOBAL => {
                    vm.native_global_address(&*context.closure, GlobalNameId::new(operand))
                }
                _ => None,
            };
            if let Some(held) = held
                && let Some(value) = vm.native_index_one(
                    &*held,
                    &*(sites[0].0 as *const Value),
                    &*(sites[0].1 as *const slug_vm::Hint),
                )
            {
                out.write(value);
                return 0;
            }
        }
        let first = &*(sites[0].0 as *const Value);
        let first_hint = &*(sites[0].1 as *const slug_vm::Hint);
        let mut refs = [(first, first_hint); MAX_CHAIN];
        for (slot, site) in refs.iter_mut().zip(sites) {
            *slot = (
                &*(site.0 as *const Value),
                &*(site.1 as *const slug_vm::Hint),
            );
        }
        let refs = &refs[..sites.len()];
        let read = |source: NativeReadSource<'_>| {
            (*context.vm).native_index_chain(&*context.closure, source, refs)
        };
        let value = match source {
            SOURCE_VALUE => read(NativeReadSource::Value(&*collection)),
            SOURCE_CAPTURE => read(NativeReadSource::Capture(operand as usize)),
            SOURCE_CELL => (&*context.cells)[operand as usize]
                .read(|collection| read(NativeReadSource::Value(collection))),
            _ => read(NativeReadSource::Global(GlobalNameId::new(operand))),
        };
        produce(out, value)
    }
}

/// `-value`, for a value that is not on the fast path.
pub(crate) extern "C" fn native_negate(
    context: *mut Context,
    value: *const Value,
    out: *mut Value,
) -> u32 {
    // SAFETY: generated code passes its own context, an initialized value,
    // and a free slot.
    unsafe { produce(out, (*(*context).vm).native_negate(&*value)) }
}

/// `~value`, for a value that is not an integer.
pub(crate) extern "C" fn native_bit_not(
    context: *mut Context,
    value: *const Value,
    out: *mut Value,
) -> u32 {
    // SAFETY: generated code passes its own context, an initialized value,
    // and a free slot.
    unsafe { produce(out, (*(*context).vm).native_bit_not(&*value)) }
}

/// `not value`, for a value that is not on the fast path.
pub(crate) extern "C" fn native_not(
    context: *mut Context,
    value: *const Value,
    out: *mut Value,
) -> u32 {
    // SAFETY: generated code passes its own context, an initialized value,
    // and a free slot.
    unsafe { produce(out, (*(*context).vm).native_not(&*value)) }
}

/// Constant `index` of the running function's chunk, for one that is not
/// a number, a boolean, or `nil`.
pub(crate) extern "C" fn native_constant(
    context: *mut Context,
    index: u32,
    out: *mut Value,
) -> u32 {
    // SAFETY: generated code passes its own context and a free slot.
    unsafe {
        let context = &*context;
        let value = (*context.vm).native_constant(&*context.closure, index as usize);
        produce(out, value)
    }
}

/// A list of the `count` values at `values`, which it takes.
pub(crate) extern "C" fn native_list(
    context: *mut Context,
    count: u32,
    values: *mut Value,
    out: *mut Value,
) {
    // SAFETY: generated code passes its own context, `count` initialized
    // values it gives up, and a free slot.
    unsafe {
        let values = std::slice::from_raw_parts(values, count as usize);
        let values = values.iter().map(|value| std::ptr::read(value)).collect();
        out.write((*(*context).vm).native_list(values));
    }
}

/// Captured local `slot`'s value, as `GetLocal` reads it.
pub(crate) extern "C" fn native_get_cell(context: *mut Context, slot: u32, out: *mut Value) -> u32 {
    // SAFETY: generated code passes its own context, a captured local's
    // slot, and a free slot.
    unsafe { produce(out, Some((*context).cells()[slot as usize].get())) }
}

/// Sets captured local `slot` to a clone of `value`, as `SetLocal` does.
pub(crate) extern "C" fn native_set_cell(
    context: *mut Context,
    slot: u32,
    value: *const Value,
) -> u32 {
    // SAFETY: generated code passes its own context, a captured local's
    // slot, and an initialized value.
    unsafe { (*context).cells()[slot as usize].set((*value).clone()) };
    0
}

/// Sets capture `index` of the running function to a clone of `value`:
/// 0, or 1 when the interpreter must.
pub(crate) extern "C" fn native_set_capture(
    context: *mut Context,
    index: u32,
    value: *const Value,
) -> u32 {
    // SAFETY: generated code passes its own context and an initialized
    // value.
    unsafe {
        let context = &*context;
        u32::from(!(*context.vm).native_set_capture(&*context.closure, index as usize, &*value))
    }
}

/// The closure the function's closure `site` makes.
pub(crate) extern "C" fn native_closure(context: *mut Context, site: u32, out: *mut Value) -> u32 {
    // SAFETY: generated code passes its own context, a closure site it was
    // compiled with, and a free slot.
    unsafe {
        let context = &mut *context;
        let compiled = &*context.compiled;
        let (chunk, captures) = &compiled.closures[site as usize];
        let value =
            (*context.vm).native_closure(&*context.closure, *chunk, captures, context.cells());
        produce(out, value)
    }
}

/// Runs the function's operation `site` on its operands in the frame at
/// `base`, moving those it reads for the last time and cloning the rest:
/// writes the result to `out` and returns 0, or returns 1 with each moved
/// operand back in its slot, for the interpreter to run it.
pub(crate) extern "C" fn native_operation(
    context: *mut Context,
    site: u32,
    base: *mut Value,
    out: *mut Value,
) -> u32 {
    // SAFETY: generated code passes its own context, an operation site it
    // was compiled with, its slots, each initialized, and a free slot.
    unsafe {
        let context = &*context;
        let compiled = &*context.compiled;
        let operation = &compiled.operations[site as usize];
        let slots = || operation.operands.iter().zip(&operation.moves);
        let operands = slots()
            .map(|(slot, moves)| {
                let slot = base.add(*slot as usize);
                if *moves {
                    std::ptr::replace(slot, Value::Nil)
                } else {
                    (*slot).clone()
                }
            })
            .collect();
        match (*context.vm).native_operation(&*context.closure, &operation.op, operands) {
            Ok(value) => {
                out.write(value);
                0
            }
            Err(operands) => {
                for ((slot, moves), operand) in slots().zip(operands) {
                    if *moves {
                        *base.add(*slot as usize) = operand;
                    }
                }
                1
            }
        }
    }
}

/// [`native_match`]'s status: the pattern matched, its results written;
/// it did not; or the interpreter must run it.
pub(crate) const MATCHED: u32 = 0;
pub(crate) const NOT_MATCHED: u32 = 1;

/// Runs the function's match `site` on the values in the frame at `base`,
/// writing the value and what the pattern binds to the slots from `out`
/// when it matches.
pub(crate) extern "C" fn native_match(
    context: *mut Context,
    site: u32,
    base: *const Value,
    out: *mut Value,
) -> u32 {
    // SAFETY: generated code passes its own context, a match site it was
    // compiled with, its slots, each initialized, and as many free slots
    // from `out` as the site has results.
    unsafe {
        let context = &*context;
        let compiled = &*context.compiled;
        let site = &compiled.matches[site as usize];
        // A match runs no Slug code, so nothing else takes these while it
        // does.
        let root = &mut *context.root;
        let mut bindings = std::mem::take(&mut root.bindings);
        let status = 'done: {
            if let Some(subjects) = &site.subjects {
                let subjects: Vec<&Value> = subjects
                    .iter()
                    .map(|slot| &*base.add(*slot as usize))
                    .collect();
                let operands: Vec<Value> = site
                    .operands
                    .iter()
                    .map(|slot| (*base.add(*slot as usize)).clone())
                    .collect();
                break 'done match (*context.vm).native_match_locals(
                    &*context.closure,
                    site.pattern,
                    &subjects,
                    &operands,
                    &mut bindings,
                ) {
                    Some(true) if bindings.len() == site.results => {
                        for (index, binding) in bindings.drain(..).enumerate() {
                            out.add(index).write(binding);
                        }
                        MATCHED
                    }
                    Some(false) => NOT_MATCHED,
                    _ => 2,
                };
            }
            let Some((value, operands)) = site.operands.split_first() else {
                break 'done 2;
            };
            let value = &*base.add(*value as usize);
            let operands: Vec<Value> = operands
                .iter()
                .map(|slot| (*base.add(*slot as usize)).clone())
                .collect();
            let matched = (*context.vm).native_match(
                &*context.closure,
                site.pattern,
                value,
                &operands,
                &mut bindings,
            );
            if site.tries {
                let Some(matched) = matched else {
                    break 'done 2;
                };
                let count = site.results - 1;
                if matched && bindings.len() != count {
                    break 'done 2;
                }
                bindings.resize(count, Value::Nil);
                for (index, binding) in bindings.drain(..).enumerate() {
                    out.add(index).write(binding);
                }
                out.add(count).write(Value::Bool(matched));
                break 'done MATCHED;
            }
            match matched {
                Some(true) if bindings.len() + 1 == site.results => {
                    out.write(value.clone());
                    for (index, binding) in bindings.drain(..).enumerate() {
                        out.add(index + 1).write(binding);
                    }
                    MATCHED
                }
                Some(false) => NOT_MATCHED,
                _ => 2,
            }
        };
        // A failed match leaves its bindings, which must go before the
        // space is kept.
        bindings.clear();
        root.bindings = bindings;
        status
    }
}

/// Fresh cells for a `recur`, whose arguments are at `arguments`.
pub(crate) extern "C" fn native_recur_cells(context: *mut Context, arguments: *mut Value) {
    // SAFETY: generated code passes its own context and its `recur`'s
    // arguments, each initialized.
    unsafe {
        let context = &mut *context;
        // Only a function with cells makes fresh ones.
        *context.cells = (*context.compiled).fresh_cells(arguments);
    }
}

/// Clones `source` into `target`, a slot holding no value that needs
/// dropping.
pub(crate) extern "C" fn native_clone(source: *const Value, target: *mut Value) {
    // SAFETY: generated code passes initialized values and a free slot.
    unsafe { target.write((*source).clone()) }
}

/// Drops the value in `slot` and leaves `nil` there.
pub(crate) extern "C" fn native_drop(slot: *mut Value) {
    // SAFETY: generated code passes an initialized slot it owns.
    unsafe {
        std::ptr::drop_in_place(slot);
        slot.write(Value::Nil);
    }
}

/// Drops what every owning slot of the frame at `base` holds, leaving
/// `nil`: one call in place of a check per slot, for a function with many.
pub(crate) extern "C" fn native_release(context: *mut Context, base: *mut Value) {
    // SAFETY: generated code passes its own context and its slots, each
    // initialized; the owning slots are its own.
    unsafe {
        let context = &*context;
        for slot in &(*context.compiled).owning {
            let slot = base.add(*slot as usize);
            // Most slots hold `nil` or a number, which need no drop; the
            // tag is the slot's first word (see `layout`).
            if slot.cast::<i64>().read() >= layout::FIRST_COUNTED {
                drop(std::ptr::replace(slot, Value::Nil));
            }
        }
    }
}

/// Defers the action at `action`, a clone of it, in the activation's
/// scope `operand / 4`, with mode `operand % 4` (`Always`, `Success`,
/// `Error`). Returns 1, deferring nothing, when it is not something to
/// call, for the interpreter to fail as it does.
pub(crate) extern "C" fn native_defer(
    context: *mut Context,
    operand: u32,
    action: *mut Value,
) -> u32 {
    // SAFETY: generated code passes its own context, of a function that
    // defers, and an initialized slot.
    unsafe {
        let context = &mut *context;
        let action = &*action;
        if context.deferred.is_null()
            || !matches!(
                action,
                Value::Closure(_)
                    | Value::Native(_)
                    | Value::DeclaredNative { .. }
                    | Value::Builtin(_)
            )
        {
            return 1;
        }
        let mode = match operand % 4 {
            0 => DeferMode::Always,
            1 => DeferMode::Success,
            _ => DeferMode::Error,
        };
        (*context.deferred).push(NativeDeferred {
            action: action.clone(),
            mode,
            depth: operand / 4,
        });
        0
    }
}

/// [`native_cleanup`]'s result when every action ran.
pub(crate) const CLEANUP_DONE: u32 = 0;
/// [`native_cleanup`]'s result when it left the next action for the
/// interpreter to run.
pub(crate) const CLEANUP_DECLINED: u32 = 1;
/// [`native_cleanup`]'s result when an action left to the interpreter.
pub(crate) const CLEANUP_EXITED: u32 = 2;

/// Runs what the activation deferred in its scopes from `scope` in, as
/// the interpreter's cleanup on success does, newest first: drops each
/// action deferred `onerror`, and calls each other one, a compiled
/// closure of no parameters. Returns [`CLEANUP_DONE`] once all have run;
/// [`CLEANUP_DECLINED`], leaving the rest deferred, when the next is not
/// such a closure, the native calls have used their stack budget, or the
/// thread needs attention; and [`CLEANUP_EXITED`] when one left to the
/// interpreter, its frame recorded, for the activation to leave
/// unwinding.
pub(crate) extern "C" fn native_cleanup(context: *mut Context, scope: u32) -> u32 {
    // SAFETY: generated code passes its own context. The VM is not
    // otherwise borrowed while native code runs.
    unsafe {
        let context = &mut *context;
        if context.deferred.is_null() {
            return CLEANUP_DONE;
        }
        loop {
            let deferred = &mut *context.deferred;
            let Some(last) = deferred.last() else {
                return CLEANUP_DONE;
            };
            if last.depth < scope {
                return CLEANUP_DONE;
            }
            if last.mode == DeferMode::Error {
                deferred.pop();
                continue;
            }
            let root = context.root;
            let entry = {
                let vm = &*context.vm;
                if stack_used(&*root) < STACK_BUDGET && !vm.native_needs_attention() {
                    vm.native_entry(last.action.clone(), 0)
                } else {
                    None
                }
            };
            let Some((closure, code)) = entry else {
                stats::count(&stats::UNCOMPILED_CALLS);
                return CLEANUP_DECLINED;
            };
            let Some(compiled) = code.as_any().downcast_ref::<Compiled>() else {
                return CLEANUP_DECLINED;
            };
            if compiled.arity != 0 {
                return CLEANUP_DECLINED;
            }
            deferred.pop();
            stats::count(&stats::ACTIONS);
            let arguments = std::ptr::NonNull::<Value>::dangling().as_ptr();
            match compiled.enter(context.vm, &raw const closure, root, arguments, false) {
                Ok(value) => drop(value),
                Err(exited) => {
                    (*root).frames.push(exited.into_frame(closure));
                    stats::count(&stats::ACTIONS_LEFT);
                    return CLEANUP_EXITED;
                }
            }
        }
    }
}

/// Records exit `exit`: clones the frame its table describes from the
/// slots at `base` into the context. Generated code then drops its slots
/// and returns `EXITED`.
pub(crate) extern "C" fn native_exit(context: *mut Context, exit: u32, base: *const Value) {
    // SAFETY: generated code passes its own context, an exit id it was
    // compiled with, and its slots, each initialized.
    stats::count(&stats::EXITS);
    unsafe {
        let context = &mut *context;
        let table = &(&(*context.compiled).exits)[exit as usize];
        let read = |slot: &u32| (*base.add(*slot as usize)).clone();
        let locals = table
            .locals
            .iter()
            .enumerate()
            .map(|(index, slot)| {
                if *slot == CELL_LOCAL {
                    // The activation ends here: its cells move out.
                    std::mem::replace(&mut context.cells()[index], NativeLocal::Value(Value::Nil))
                } else {
                    NativeLocal::Value(read(slot))
                }
            })
            .collect();
        let deferred = if context.deferred.is_null() {
            Vec::new()
        } else {
            std::mem::take(&mut *context.deferred)
        };
        context.exit = Box::into_raw(Box::new(Exited {
            ip: table.ip,
            locals,
            stack: table.stack.iter().map(read).collect(),
            scopes: NativeScopes {
                depth: table.scope,
                deferred,
            },
            unwinding: table.unwinding,
        }));
    }
}

/// The operators generated code names by index.
pub(crate) const BINARY_OPERATORS: [BinaryOperator; 20] = [
    BinaryOperator::Add,
    BinaryOperator::AddNum,
    BinaryOperator::Subtract,
    BinaryOperator::SubtractNum,
    BinaryOperator::Multiply,
    BinaryOperator::MultiplyNum,
    BinaryOperator::Divide,
    BinaryOperator::DivideNum,
    BinaryOperator::Modulo,
    BinaryOperator::ModuloNum,
    BinaryOperator::Equal,
    BinaryOperator::Greater,
    BinaryOperator::GreaterNum,
    BinaryOperator::Less,
    BinaryOperator::LessNum,
    BinaryOperator::BitAnd,
    BinaryOperator::BitOr,
    BinaryOperator::BitXor,
    BinaryOperator::ShiftLeft,
    BinaryOperator::ShiftRight,
];

/// The address of a function generated code calls.
pub(crate) fn address(function: usize) -> i64 {
    i64::try_from(function).expect("addresses fit in 63 bits")
}

#[cfg(test)]
mod tests {
    #[test]
    fn values_have_the_layout_generated_code_assumes() {
        assert!(super::layout_matches());
    }
}

#[cfg(test)]
mod shaped_layout_tests {
    #[test]
    fn the_layout_of_a_shaped_map_is_found() {
        let layout =
            super::shaped_layout().expect("shaped maps have the layout generated code reads");
        assert_eq!(layout.map_tag, 8);
        assert!(layout.keys_pointer > 0 && layout.length > 0);
    }
}
