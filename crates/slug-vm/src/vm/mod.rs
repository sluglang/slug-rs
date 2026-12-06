use crate::sync::Rc;
use alloc::{
    boxed::Box,
    string::{String, ToString},
    vec::Vec,
};
#[cfg(any(feature = "concurrency", feature = "metrics"))]
use core::cell::RefCell;
use core::{cmp, mem};

use crate::platform::HashSet;

#[cfg(feature = "concurrency")]
use crate::platform::Instant;
#[cfg(feature = "concurrency")]
use core::cell::Cell;
#[cfg(any(feature = "concurrency", feature = "metrics"))]
use core::time::Duration;

use crate::value::ForeignDeclaration;
#[cfg(feature = "concurrency")]
use crate::value::Task;
#[cfg(feature = "concurrency")]
use crate::value::TaskAdmission;
use crate::{
    CallArgumentKind, CallableIdentity, Capture, ForeignResourceSignature, MatchPatternId,
    ModuleDeclaration, NativeDescriptorError, NativeFunction, Program, SourceSpan, SpanId, Value,
    VmHost,
    bytecode::{
        BinaryOperator, CallArgumentsId, CaptureListId, DeferMode, EntrypointArguments,
        GlobalNameId, InterpolationId, ListSpreadId, MOVE_LOCAL, MOVE_LOCAL_OPERAND,
        PackedInstruction, PackedOpcode, SchemaFieldsId, SelectCase, SelectCasesId, SelectedCallId,
        StructFieldsId,
    },
    collections::{List, Map},
    native::{NativeInvocation, NativeResourceRegistry, native_resource_registry},
    value::{
        Builtin, Channel, ChannelReceive, ChannelSend, Closure, GlobalEnvironment, GlobalSlots,
        RootWaiter, SelectWake, UNRESOLVED_GLOBAL, WaitRegistration, WaitSet, Waiter, binding_cell,
        global_environment, global_slots, module_binding,
    },
};

#[cfg(feature = "concurrency")]
use crate::value::task_state_layout;

mod calls;
mod cleanup;
mod error;
#[cfg(feature = "concurrency")]
mod fork;
mod frames;
mod installation;
#[cfg(feature = "native-hooks")]
mod native;
#[cfg(feature = "native-hooks")]
pub use native::{NativeOperation, NativeReadSource};
#[cfg(all(feature = "threads", not(target_os = "none")))]
pub(crate) mod island;
mod operations;
#[cfg(feature = "metrics")]
mod profile;
mod progress;
mod reads;
#[cfg(feature = "concurrency")]
mod scheduler;
mod stack;
#[cfg(feature = "concurrency")]
pub(crate) mod timers;
mod updates;

#[cfg(feature = "concurrency")]
use calls::ClosureCallOptions;
use calls::{CallableRuntimeSignature, ExpandedCallArguments, NamedArgument};
use cleanup::{Cleanup, Deferred};
use error::render_stacktrace;
pub use error::{
    CallFrame, ImportFailure, InitializationFailure, NativeErrorDetails, RuntimeError,
    RuntimeErrorKind,
};
use frames::{CallSpan, Frame, LocalSlot, ProvidedArguments};
pub use installation::InstalledProgram;
use operations::{
    add, add_num, bit_not, bitwise, construct_struct, copy_value, divide, divide_num, index_value,
    is_map_key, list_append, list_prepend, map_key_error, matches_pattern, modulo, modulo_num,
    multiply, multiply_num, negate, numbers, numeric_binary, shift, slice_value, subtract,
    subtract_num,
};

const MIN_I64_AS_F64: f64 = -9_223_372_036_854_775_808.0;
const EXCLUSIVE_MAX_I64_AS_F64: f64 = 9_223_372_036_854_775_808.0;
use progress::ProgressDriver;
#[cfg(feature = "concurrency")]
use scheduler::Nursery;

pub type VmResult<T> = Result<T, RuntimeError>;

/// The observable result of one host-driven VM progress turn.
#[derive(Clone, Debug)]
pub enum VmProgress {
    MadeProgress,
    Stalled,
    Completed(Value),
    Failed(RuntimeError),
}

struct HostExecution {
    root: RootWaiter,
    result: Option<VmResult<Value>>,
}

/// Deterministic Rust-layout measurements for the VM's hot data structures.
///
/// These sizes exclude heap allocations owned by vectors, reference counts,
/// and host allocator bookkeeping.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VmLayoutMetrics {
    pub value_size_bytes: usize,
    pub value_alignment_bytes: usize,
    pub local_slot_size_bytes: usize,
    pub local_slot_alignment_bytes: usize,
    pub frame_size_bytes: usize,
    pub frame_alignment_bytes: usize,
    pub closure_size_bytes: usize,
    pub closure_alignment_bytes: usize,
    #[cfg(feature = "concurrency")]
    pub task_size_bytes: usize,
    #[cfg(feature = "concurrency")]
    pub task_alignment_bytes: usize,
    #[cfg(feature = "concurrency")]
    pub task_state_size_bytes: usize,
    #[cfg(feature = "concurrency")]
    pub task_state_alignment_bytes: usize,
    #[cfg(feature = "concurrency")]
    pub task_execution_size_bytes: usize,
    #[cfg(feature = "concurrency")]
    pub task_execution_alignment_bytes: usize,
    pub instruction_size_bytes: usize,
    pub instruction_alignment_bytes: usize,
}

/// Execution counters for one public VM invocation.
///
/// The counters describe private representation costs, not source semantics.
/// They are available only with the opt-in `metrics` feature and are not a
/// profiling or compatibility API.
#[cfg(feature = "metrics")]
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct VmMetrics {
    /// Instructions fetched by the dispatch loop, including spawned tasks.
    pub instructions_executed: usize,
    /// Whole instructions cloned while fetching them for dispatch.
    pub instruction_clones: usize,
    /// Source spans cloned because execution needs an owned diagnostic or state.
    pub source_span_clones: usize,
    /// Source-table entries resolved because execution needs an owned span.
    pub source_span_lookups: usize,
    /// Frames allocated for the root invocation, calls, and spawned tasks.
    pub frames_created: usize,
    /// Frame-local binding cells allocated by the current representation.
    pub local_binding_cells_created: usize,
    /// Frame-local vectors constructed while entering or restarting frames.
    pub frame_local_vectors_created: usize,
    /// Frame-local vectors supplied by the VM-local recycler.
    pub frame_local_vectors_reused: usize,
    /// Total capacity reserved by newly constructed frame-local vectors.
    pub frame_local_capacity_total: usize,
    /// Argument values written into frame-local slots.
    pub argument_values_copied_to_locals: usize,
    /// Temporary argument vectors constructed before ordinary closure entry.
    pub closure_argument_vectors_created: usize,
    /// Temporary vectors constructed by an exact positional closure call.
    ///
    /// The direct stack-to-local path keeps this at zero; retaining the
    /// counter makes an accidental reintroduction observable in VM tests.
    pub exact_positional_temporary_argument_vectors_created: usize,
    /// Exact positional argument values initialized directly from operand-stack slots.
    pub exact_positional_stack_local_initializations: usize,
    /// Non-uniform provided-argument bitmaps retained by frames.
    pub provided_argument_bitmaps_created: usize,
    /// Total capacity retained by non-uniform provided-argument bitmaps.
    pub provided_argument_bitmap_capacity_total: usize,
    /// Scope stacks materialized only after a frame registers a deferred action.
    pub defer_scope_stacks_created: usize,
    /// Scope entries initialized when lazy defer storage is materialized.
    pub defer_scope_entries_materialized: usize,
    /// `recur` restarts that reused an all-direct frame-local vector.
    pub recur_local_vectors_reused: usize,
    /// `recur` restarts that replaced locals to preserve captured-cell identity.
    pub recur_local_vectors_replaced: usize,
    /// Exact positional `recur` restarts that bypassed generic argument binding.
    pub exact_positional_recur_restarts: usize,
    /// `recur` restarts that entered generic argument binding.
    pub generic_recur_argument_bindings: usize,
    /// Exact positional closure calls that bypassed generic argument binding.
    pub exact_positional_closure_calls: usize,
    /// Calls that entered generic argument expansion and binding.
    pub generic_call_argument_bindings: usize,
    /// Lists, maps, bytes, and structs constructed by VM collection operations.
    pub collection_constructions: usize,
    /// Elements or fields supplied while constructing collection values.
    pub collection_elements_constructed: usize,
    /// Collection index operations, including map lookups.
    pub collection_lookups: usize,
    /// Slice operations over lists, bytes, or strings.
    pub collection_slices: usize,
    /// Map entries inspected by the current lookup representation.
    pub map_entries_examined: usize,
    /// Persistent collection update operations.
    pub collection_updates: usize,
    /// Elements or fields copied while producing a persistent update.
    pub collection_elements_copied: usize,
    /// Updates whose source collection had one reference-counted owner.
    pub collection_unique_owner_updates: usize,
    /// Updates whose source collection was shared by another value.
    pub collection_shared_owner_updates: usize,
    /// Logical list ranges retained by list-pattern rest bindings.
    pub list_views_created: usize,
    /// Retained list views materialized by persistent list operations.
    pub list_views_materialized: usize,
    /// Logical elements copied while materializing retained list views.
    pub list_view_elements_materialized: usize,
    /// Timed waits registered with nursery timer services.
    #[cfg(feature = "concurrency")]
    pub timer_registrations: usize,
    /// Timer-service scans for the next deadline.
    #[cfg(feature = "concurrency")]
    pub timer_deadline_lookups: usize,
    /// Waiters resumed after their timer deadline became due.
    #[cfg(feature = "concurrency")]
    pub timer_wakeups: usize,
    /// Wait registrations removed when a select settles or a task is cancelled.
    pub wait_registration_removals: usize,
    /// Timer entries examined while finding the next deadline.
    #[cfg(feature = "concurrency")]
    pub timer_deadline_entries_examined: usize,
    /// Timer entries examined while waking due waiters.
    #[cfg(feature = "concurrency")]
    pub timer_wakeup_entries_examined: usize,
    /// Channel waiter entries examined while removing registrations.
    pub channel_waiter_entries_examined: usize,
    /// Task waiter entries examined while removing registrations.
    #[cfg(feature = "concurrency")]
    pub task_waiter_entries_examined: usize,
    /// Indexed timer-registration lookups while removing registrations.
    #[cfg(feature = "concurrency")]
    pub timer_waiter_entries_examined: usize,
    /// Largest timer queue depth in the invocation.
    #[cfg(feature = "concurrency")]
    pub peak_timer_waiters: usize,
    /// Largest ready-queue depth in the invocation.
    #[cfg(feature = "concurrency")]
    pub peak_ready_queue: usize,
    /// Largest channel waiter queue observed during registration removal.
    pub peak_channel_waiters: usize,
    /// Largest task waiter queue observed during registration removal.
    #[cfg(feature = "concurrency")]
    pub peak_task_waiters: usize,
    /// Time spent blocked in the scheduler signal wait.
    #[cfg(feature = "concurrency")]
    pub scheduler_wait_time: Duration,
    /// Time spent structurally validating private bytecode.
    pub verification_time: Duration,
    /// Structural bytecode validations performed while installing programs.
    pub program_validations: usize,
    /// Whole programs cloned to establish an installed execution owner.
    pub program_clones: usize,
    /// Estimated inline bytecode bytes copied by whole-program clones.
    pub program_clone_bytes: usize,
}

#[cfg(all(feature = "metrics", feature = "threads", not(target_os = "none")))]
impl VmMetrics {
    /// Adds the counters of `other`, a fork's island, into these: counts and
    /// times add up, and peaks keep the larger. Every field is named, so a
    /// new counter cannot be left out.
    #[allow(
        clippy::too_many_lines,
        reason = "one line per counter, each named so none is left out"
    )]
    pub(crate) fn merge(&mut self, other: &Self) {
        let Self {
            instructions_executed,
            instruction_clones,
            source_span_clones,
            source_span_lookups,
            frames_created,
            local_binding_cells_created,
            frame_local_vectors_created,
            frame_local_vectors_reused,
            frame_local_capacity_total,
            argument_values_copied_to_locals,
            closure_argument_vectors_created,
            exact_positional_temporary_argument_vectors_created,
            exact_positional_stack_local_initializations,
            provided_argument_bitmaps_created,
            provided_argument_bitmap_capacity_total,
            defer_scope_stacks_created,
            defer_scope_entries_materialized,
            recur_local_vectors_reused,
            recur_local_vectors_replaced,
            exact_positional_recur_restarts,
            generic_recur_argument_bindings,
            exact_positional_closure_calls,
            generic_call_argument_bindings,
            collection_constructions,
            collection_elements_constructed,
            collection_lookups,
            collection_slices,
            map_entries_examined,
            collection_updates,
            collection_elements_copied,
            collection_unique_owner_updates,
            collection_shared_owner_updates,
            list_views_created,
            list_views_materialized,
            list_view_elements_materialized,
            timer_registrations,
            timer_deadline_lookups,
            timer_wakeups,
            wait_registration_removals,
            timer_deadline_entries_examined,
            timer_wakeup_entries_examined,
            channel_waiter_entries_examined,
            task_waiter_entries_examined,
            timer_waiter_entries_examined,
            peak_timer_waiters,
            peak_ready_queue,
            peak_channel_waiters,
            peak_task_waiters,
            scheduler_wait_time,
            verification_time,
            program_validations,
            program_clones,
            program_clone_bytes,
        } = other.clone();
        self.instructions_executed += instructions_executed;
        self.instruction_clones += instruction_clones;
        self.source_span_clones += source_span_clones;
        self.source_span_lookups += source_span_lookups;
        self.frames_created += frames_created;
        self.local_binding_cells_created += local_binding_cells_created;
        self.frame_local_vectors_created += frame_local_vectors_created;
        self.frame_local_vectors_reused += frame_local_vectors_reused;
        self.frame_local_capacity_total += frame_local_capacity_total;
        self.argument_values_copied_to_locals += argument_values_copied_to_locals;
        self.closure_argument_vectors_created += closure_argument_vectors_created;
        self.exact_positional_temporary_argument_vectors_created +=
            exact_positional_temporary_argument_vectors_created;
        self.exact_positional_stack_local_initializations +=
            exact_positional_stack_local_initializations;
        self.provided_argument_bitmaps_created += provided_argument_bitmaps_created;
        self.provided_argument_bitmap_capacity_total += provided_argument_bitmap_capacity_total;
        self.defer_scope_stacks_created += defer_scope_stacks_created;
        self.defer_scope_entries_materialized += defer_scope_entries_materialized;
        self.recur_local_vectors_reused += recur_local_vectors_reused;
        self.recur_local_vectors_replaced += recur_local_vectors_replaced;
        self.exact_positional_recur_restarts += exact_positional_recur_restarts;
        self.generic_recur_argument_bindings += generic_recur_argument_bindings;
        self.exact_positional_closure_calls += exact_positional_closure_calls;
        self.generic_call_argument_bindings += generic_call_argument_bindings;
        self.collection_constructions += collection_constructions;
        self.collection_elements_constructed += collection_elements_constructed;
        self.collection_lookups += collection_lookups;
        self.collection_slices += collection_slices;
        self.map_entries_examined += map_entries_examined;
        self.collection_updates += collection_updates;
        self.collection_elements_copied += collection_elements_copied;
        self.collection_unique_owner_updates += collection_unique_owner_updates;
        self.collection_shared_owner_updates += collection_shared_owner_updates;
        self.list_views_created += list_views_created;
        self.list_views_materialized += list_views_materialized;
        self.list_view_elements_materialized += list_view_elements_materialized;
        self.timer_registrations += timer_registrations;
        self.timer_deadline_lookups += timer_deadline_lookups;
        self.timer_wakeups += timer_wakeups;
        self.wait_registration_removals += wait_registration_removals;
        self.timer_deadline_entries_examined += timer_deadline_entries_examined;
        self.timer_wakeup_entries_examined += timer_wakeup_entries_examined;
        self.channel_waiter_entries_examined += channel_waiter_entries_examined;
        self.task_waiter_entries_examined += task_waiter_entries_examined;
        self.timer_waiter_entries_examined += timer_waiter_entries_examined;
        self.peak_timer_waiters = self.peak_timer_waiters.max(peak_timer_waiters);
        self.peak_ready_queue = self.peak_ready_queue.max(peak_ready_queue);
        self.peak_channel_waiters = self.peak_channel_waiters.max(peak_channel_waiters);
        self.peak_task_waiters = self.peak_task_waiters.max(peak_task_waiters);
        self.scheduler_wait_time += scheduler_wait_time;
        self.verification_time += verification_time;
        self.program_validations += program_validations;
        self.program_clones += program_clones;
        self.program_clone_bytes += program_clone_bytes;
    }
}

/// Whether `callee`'s parameters accept `arguments`, bound to them, by the
/// kinds their entry checks accept: an argument not `provided` takes its
/// default, which its entry check tests.
fn parameters_accept(callee: &Value, arguments: &[Value], provided: &[bool]) -> bool {
    let Value::Closure(closure) = callee else {
        return true;
    };
    let Some(chunk) = closure.program.chunk(closure.chunk) else {
        return true;
    };
    chunk
        .parameters
        .iter()
        .zip(arguments.iter().zip(provided))
        .all(|(parameter, (argument, provided))| {
            !provided
                || parameter.kinds.is_none_or(|kinds| match argument {
                    Value::Binding { .. } => argument
                        .resolve()
                        .is_ok_and(|argument| argument.has_kind_in(kinds)),
                    argument => argument.has_kind_in(kinds),
                })
        })
}

impl Vm {
    /// `==` as this task sees its operands: a module `var` inside either is
    /// read through the task's view, which in a fork is its snapshot, on
    /// every build.
    fn values_equal(&self, left: &Value, right: &Value) -> bool {
        left.equals_with(right, &|cell, name| self.seen_binding(cell, name))
    }

    /// The value of the module binding `cell`, `name`, as this task sees it.
    /// One a fork has no snapshot of reads as uninitialized.
    #[cfg_attr(not(feature = "concurrency"), allow(clippy::unused_self))]
    fn seen_binding(
        &self,
        cell: &crate::value::BindingCell,
        name: &crate::variables::BindingName,
    ) -> Value {
        #[cfg(feature = "concurrency")]
        return fork::seen_through(self.view.as_deref(), cell, name);
        #[cfg(not(feature = "concurrency"))]
        {
            let _ = name;
            cell.borrow().clone()
        }
    }
}

/// A task's view of the variables, by reference, or nothing on a build
/// without tasks.
#[cfg(feature = "concurrency")]
type ViewRef<'a> = Option<&'a fork::TaskView>;
#[cfg(not(feature = "concurrency"))]
type ViewRef<'a> = Option<&'a ()>;

/// `int(value)` of a float: toward zero, when the integer fits.
pub(super) fn float_to_int(value: f64) -> Option<i64> {
    #[allow(clippy::cast_possible_truncation)] // In range, as checked.
    (MIN_I64_AS_F64..EXCLUSIVE_MAX_I64_AS_F64)
        .contains(&value)
        .then_some(value as i64)
}

/// A module binding as the task whose view is `view` sees it, for a
/// comparison: a reader borrowing only the view, so it can be passed beside
/// the VM's stack.
fn read_binding(
    view: ViewRef<'_>,
    cell: &crate::value::BindingCell,
    name: &crate::variables::BindingName,
) -> Value {
    #[cfg(feature = "concurrency")]
    return fork::seen_through(view, cell, name);
    #[cfg(not(feature = "concurrency"))]
    {
        let _ = (view, name);
        cell.borrow().clone()
    }
}

/// Why `value` cannot cross between a fork and the rest of the program, if
/// it cannot.
#[cfg(feature = "concurrency")]
pub(crate) use fork::seen_binding;

#[cfg(feature = "concurrency")]
pub(crate) fn unsendable_reason(value: &Value) -> Option<String> {
    fork::unsendable(value, &crate::value::running_reader)
}

/// Reported when no task can make progress while one is still waiting.
const BLOCKED_TASK_MESSAGE: &str = "task remains blocked with no runnable work";

/// What a task's VM takes from the VM that starts it, or, for a fork's
/// island, from the worker it runs on.
#[cfg(feature = "concurrency")]
struct Inherited {
    host: Option<Rc<dyn VmHost>>,
    progress: Rc<ProgressDriver>,
    view: Option<Rc<fork::TaskView>>,
    domain: u32,
    #[cfg(all(feature = "threads", not(target_os = "none")))]
    cancel: Option<alloc::sync::Arc<island::IslandControl>>,
    #[cfg(all(feature = "threads", not(target_os = "none")))]
    attention: alloc::sync::Arc<island::Inbox>,
    variables: crate::ModuleVariables,
    native_resources: NativeResourceRegistry,
    #[cfg(feature = "metrics")]
    metrics: Rc<RefCell<VmMetrics>>,
    #[cfg(feature = "metrics")]
    profile: profile::Samples,
}

/// The independently owned interpreter state for a spawned task.
///
/// It currently runs to settlement, but keeping the VM intact makes future
/// blocking operations able to return it to the scheduler without rebuilding
/// frames, locals, or the operand stack.
#[cfg(feature = "concurrency")]
pub(crate) struct TaskExecution {
    vm: Vm,
    settle_nursery: bool,
    /// What a nursery's body returned, while it waits for its children.
    settling: Option<VmResult<Value>>,
    interactive_imported_globals: Option<Rc<RefCell<HashSet<String>>>>,
    /// A fork's task, whose result must be sendable.
    forked: bool,
}

#[cfg(feature = "concurrency")]
enum TaskRunOutcome {
    Settled(VmResult<Value>),
    Suspended(Box<TaskExecution>),
}

enum ExecutionOutcome {
    Settled(VmResult<Value>),
    Suspended,
}

/// What entering a frame's native code did.
#[cfg(feature = "native-hooks")]
enum NativeEntry {
    /// The frame stays interpreted.
    Declined,
    /// Native code left the frame to the interpreter.
    Exited,
    /// The function returned this value.
    Returned(Value),
}

/// A deferred action native code runs: whether it recovers an error, and
/// the depth of the frame whose cleanup it is.
#[cfg(feature = "native-hooks")]
#[derive(Clone, Copy)]
struct NativeCleanup {
    recovers: bool,
    owner_depth: usize,
}

/// What the dispatch loop does after an instruction. Jumps write the loop's
/// instruction pointer instead, and a settled execution leaves its value on
/// the stack, so the outcome carries no data and decodes with one compare.
enum InstructionOutcome {
    Continue,
    Settled,
}

#[derive(Clone)]
enum Suspension {
    Select {
        #[cfg(feature = "concurrency")]
        span: Option<SourceSpan>,
    },
    /// A fork's turn is over on a build that runs forks cooperatively: it
    /// waits in the ready queue, to resume where it stopped, so the tasks it
    /// would otherwise run in parallel with get to run.
    #[cfg(all(
        feature = "concurrency",
        not(all(feature = "threads", not(target_os = "none")))
    ))]
    Yield,
}

/// How many calls, returns, and `recur`s a fork runs on a cooperative build
/// before it yields to other tasks.
#[cfg(all(
    feature = "concurrency",
    not(all(feature = "threads", not(target_os = "none")))
))]
const FORK_TURN: u32 = 10_000;

enum RuntimeSelectCase {
    Receive {
        channel: Rc<Channel>,
        handler: Option<Value>,
    },
    Send {
        channel: Rc<Channel>,
        value: Value,
        handler: Option<Value>,
    },
    #[cfg(feature = "concurrency")]
    After {
        deadline: Instant,
        handler: Option<Value>,
    },
    #[cfg(feature = "concurrency")]
    Await {
        task: Rc<Task>,
        handler: Option<Value>,
    },
    Default {
        handler: Option<Value>,
    },
}

#[cfg(feature = "concurrency")]
impl TaskExecution {
    /// Whether this is a fork's execution, which runs on an island.
    #[cfg(all(feature = "threads", not(target_os = "none")))]
    pub(crate) fn is_fork(&self) -> bool {
        self.forked
    }

    /// Whether this task suspended only because its fork's turn was over.
    #[cfg(all(
        feature = "concurrency",
        not(all(feature = "threads", not(target_os = "none")))
    ))]
    pub(crate) fn yielded(&self) -> bool {
        matches!(self.vm.suspension, Some(Suspension::Yield))
    }

    /// The fork domain this task's code runs in, or zero.
    #[cfg(all(
        feature = "concurrency",
        not(all(feature = "threads", not(target_os = "none")))
    ))]
    pub(crate) fn domain(&self) -> u32 {
        self.vm.domain
    }

    /// The error reporting that this suspended task can never resume, at the
    /// operation it is suspended in and with its own call frames.
    pub(crate) fn blocked_error(&self) -> RuntimeError {
        self.vm.suspended_error()
    }

    fn run(mut self) -> TaskRunOutcome {
        let result = if let Some(result) = self.settling.take() {
            // Woken because a child settled, with nothing to take.
            self.vm.resume = None;
            result
        } else {
            let outcome = self.vm.execute();
            self.sync_interactive_imports();
            match outcome {
                ExecutionOutcome::Suspended => return TaskRunOutcome::Suspended(Box::new(self)),
                ExecutionOutcome::Settled(result) => result,
            }
        };
        let result = if self.settle_nursery {
            let Some(result) = self.vm.settle_body(&result) else {
                self.settling = Some(result);
                return TaskRunOutcome::Suspended(Box::new(self));
            };
            result
        } else {
            result
        };
        let result = if self.forked {
            self.vm.sendable_outcome(result)
        } else {
            result
        };
        TaskRunOutcome::Settled(result)
    }

    fn sync_interactive_imports(&self) {
        if let Some(imported_globals) = &self.interactive_imported_globals {
            imported_globals
                .borrow_mut()
                .clone_from(&self.vm.imported_globals);
        }
    }

    pub(crate) fn set_current_task(&mut self, task: &Rc<Task>) {
        self.vm.current_waiter = Some(Waiter::task(task));
    }

    pub(crate) fn resume(&mut self, result: VmResult<Value>) {
        self.vm.resume = Some(result);
    }

    pub(crate) fn reject_closed_send(&mut self) {
        let span = match &self.vm.suspension {
            Some(Suspension::Select { span }) => span.clone(),
            _ => None,
        };
        self.vm.resume = Some(Err(self.vm.error(
            RuntimeErrorKind::InvalidCall,
            "send on a closed channel".into(),
            span,
        )));
    }

    pub(crate) fn take_wait_registration(&mut self) -> Option<WaitSet> {
        self.vm.wait_registration.take()
    }

    /// For a nursery body suspended to settle, the watch on its children.
    pub(crate) fn settling_watch(&self) -> Option<Rc<crate::value::NurseryWatch>> {
        self.settling.as_ref()?;
        self.vm.nursery.watch().cloned()
    }
}

/// A small, checked stack VM for compiler-produced Slug bytecode.
pub struct Vm {
    host: Option<Rc<dyn VmHost>>,
    module_program: Option<crate::sync::Code<Program>>,
    globals: GlobalEnvironment,
    imported_globals: HashSet<String>,
    module_metadata: Vec<ModuleDeclaration>,
    stack: Vec<Value>,
    frames: Vec<Frame>,
    local_slot_pool: Vec<Vec<LocalSlot>>,
    /// The arguments of an entry into native code, kept so that entering
    /// allocates nothing.
    #[cfg(feature = "native-hooks")]
    native_arguments: Vec<Value>,
    /// Native code entered at a call left a frame at its first
    /// instruction, which the interpreter runs rather than entering native
    /// code for it again.
    #[cfg(feature = "native-hooks")]
    native_resumed: bool,
    cleanup: Vec<Cleanup>,
    progress: Rc<ProgressDriver>,
    #[cfg(feature = "concurrency")]
    nursery: Rc<Nursery>,
    #[cfg(feature = "concurrency")]
    direct_task_limit: Option<usize>,
    #[cfg(feature = "concurrency")]
    direct_task_count: Option<Rc<Cell<usize>>>,
    /// What this VM's task sees of the module variables, when that is not
    /// simply their values: inside a fork, or with `task var`s of its own.
    /// A nursery body shares its task's view.
    #[cfg(feature = "concurrency")]
    view: Option<Rc<fork::TaskView>>,
    /// The domain of the fork this VM's task runs in, or zero: its view's,
    /// kept here so a call compares it with the callee's at no extra cost.
    #[cfg(feature = "concurrency")]
    domain: u32,
    /// On a fork's island, the flag its spawner sets to cancel it, read at
    /// every call, return, and `recur`, so a fork busy computing stops too.
    #[cfg(all(feature = "threads", not(target_os = "none")))]
    cancel: Option<alloc::sync::Arc<island::IslandControl>>,
    /// This thread's inbox, whose attention flag every call, return, and
    /// `recur` reads: to serve forks' host calls while this VM is busy, and
    /// to stop a cancelled fork.
    #[cfg(all(feature = "threads", not(target_os = "none")))]
    attention: alloc::sync::Arc<island::Inbox>,
    /// What is left of this fork's turn, on a build that runs forks
    /// cooperatively (see [`FORK_TURN`]).
    #[cfg(all(
        feature = "concurrency",
        not(all(feature = "threads", not(target_os = "none")))
    ))]
    fork_turn: u32,
    /// The module variables of every VM sharing this one's host.
    #[cfg(feature = "concurrency")]
    variables: crate::ModuleVariables,
    native_resources: NativeResourceRegistry,
    current_waiter: Option<Waiter>,
    suspension: Option<Suspension>,
    resume: Option<VmResult<Value>>,
    wait_registration: Option<WaitSet>,
    host_execution: Option<HostExecution>,
    /// Changes whenever the active frame may have changed or execution was
    /// suspended, so the dispatch loop knows to reload its cached code.
    frame_epoch: u32,
    shutdown: bool,
    #[cfg(feature = "metrics")]
    metrics: Rc<RefCell<VmMetrics>>,
    #[cfg(feature = "metrics")]
    profile: profile::Samples,
}

/// Global bindings retained by one interactive session using a shared VM.
#[doc(hidden)]
pub struct InteractiveEnvironment {
    globals: GlobalEnvironment,
    host_globals: GlobalEnvironment,
    local_bindings: HashSet<String>,
    imported_globals: HashSet<String>,
}

/// Detached root-execution state for a slim interactive session.
#[cfg(not(feature = "concurrency"))]
#[doc(hidden)]
pub struct InteractiveExecution {
    module_program: Option<crate::sync::Code<Program>>,
    imported_globals: HashSet<String>,
    module_metadata: Vec<ModuleDeclaration>,
    stack: Vec<Value>,
    frames: Vec<Frame>,
    cleanup: Vec<Cleanup>,
    progress: Rc<ProgressDriver>,
    current_waiter: Option<Waiter>,
    suspension: Option<Suspension>,
    resume: Option<VmResult<Value>>,
    wait_registration: Option<WaitSet>,
    host_execution: Option<HostExecution>,
}

/// A scheduler-owned interactive submission running in the shared VM.
#[cfg(feature = "concurrency")]
#[derive(Clone)]
#[doc(hidden)]
pub struct InteractiveTask {
    task: Rc<Task>,
    nursery: Rc<Nursery>,
    globals: GlobalEnvironment,
    imported_globals: Rc<RefCell<HashSet<String>>>,
}

#[cfg(feature = "concurrency")]
impl InteractiveTask {
    #[doc(hidden)]
    #[must_use]
    pub fn outcome(&self) -> Option<VmResult<Value>> {
        self.task.outcome()
    }

    #[doc(hidden)]
    pub fn synchronize_environment(
        &self,
        environment: &mut InteractiveEnvironment,
        program: &Program,
    ) {
        let task_globals = self.globals.borrow();
        let mut session_globals = environment.globals.borrow_mut();
        for name in program.bindings() {
            if let Some(value) = task_globals.get(name) {
                // An overlay shares an existing mutable binding cell with its
                // session. Read its current value before synchronizing so a
                // redeclaration cannot store the binding wrapper in itself.
                let value = value.resolve().unwrap_or_else(|_| value.clone());
                let value =
                    Self::rebind_interactive_value(value, &self.globals, &environment.globals);
                let mutable = program
                    .declarations()
                    .iter()
                    .any(|declaration| declaration.mutable && declaration.bindings.contains(name));
                if mutable {
                    if !session_globals
                        .get(name)
                        .is_some_and(|binding| binding.replace_binding(value.clone()))
                    {
                        session_globals.insert(
                            name.clone(),
                            Value::Binding {
                                name: crate::sync::Code::new(crate::variables::BindingName::new(
                                    name.clone(),
                                    crate::variables::declared_kind(program, name),
                                )),
                                cell: binding_cell(value),
                            },
                        );
                    }
                } else {
                    session_globals.insert(name.clone(), value);
                }
            }
        }
        for name in self.imported_globals.borrow().iter() {
            if let Some(value) = task_globals.get(name) {
                session_globals.insert(name.clone(), value.clone());
            }
        }
        drop(session_globals);
        environment
            .imported_globals
            .clone_from(&self.imported_globals.borrow());
    }

    fn rebind_interactive_value(
        value: Value,
        task_globals: &GlobalEnvironment,
        session_globals: &GlobalEnvironment,
    ) -> Value {
        match value {
            Value::Closure(closure)
                if crate::sync::Code::ptr_eq(&closure.globals, task_globals) =>
            {
                Value::Closure(crate::sync::Code::new(Closure {
                    chunk: closure.chunk,
                    captures: closure.captures.clone(),
                    program: closure.program.clone(),
                    globals: session_globals.clone(),
                    global_slots: Some(global_slots(&closure.program)),
                    #[cfg(feature = "concurrency")]
                    capture_sources: closure.capture_sources.clone(),
                    #[cfg(feature = "concurrency")]
                    domain: closure.domain,
                }))
            }
            Value::Overloads(values) => Value::Overloads(Rc::new(
                values
                    .iter()
                    .cloned()
                    .map(|value| {
                        Self::rebind_interactive_value(value, task_globals, session_globals)
                    })
                    .collect(),
            )),
            value => value,
        }
    }
}

impl Default for Vm {
    fn default() -> Self {
        #[cfg(feature = "metrics")]
        let metrics = Rc::new(RefCell::new(VmMetrics::default()));
        let progress = Rc::new(ProgressDriver::new());
        Self {
            host: None,
            module_program: None,
            globals: global_environment(),
            imported_globals: HashSet::new(),
            module_metadata: Vec::new(),
            stack: Vec::new(),
            frames: Vec::new(),
            local_slot_pool: Vec::new(),
            #[cfg(feature = "native-hooks")]
            native_arguments: Vec::new(),
            #[cfg(feature = "native-hooks")]
            native_resumed: false,
            cleanup: Vec::new(),
            progress: progress.clone(),
            #[cfg(feature = "concurrency")]
            nursery: Rc::new(Nursery::root(
                progress,
                #[cfg(feature = "metrics")]
                metrics.clone(),
            )),
            #[cfg(feature = "concurrency")]
            direct_task_limit: None,
            #[cfg(feature = "concurrency")]
            direct_task_count: None,
            #[cfg(feature = "concurrency")]
            view: None,
            #[cfg(feature = "concurrency")]
            domain: 0,
            #[cfg(all(feature = "threads", not(target_os = "none")))]
            cancel: None,
            #[cfg(all(feature = "threads", not(target_os = "none")))]
            attention: island::Inbox::current(),
            #[cfg(all(
                feature = "concurrency",
                not(all(feature = "threads", not(target_os = "none")))
            ))]
            fork_turn: FORK_TURN,
            #[cfg(feature = "concurrency")]
            variables: crate::module_variables(),
            native_resources: native_resource_registry(),
            current_waiter: None,
            suspension: None,
            resume: None,
            wait_registration: None,
            host_execution: None,
            frame_epoch: 0,
            shutdown: false,
            #[cfg(feature = "metrics")]
            metrics,
            #[cfg(feature = "metrics")]
            profile: profile::Samples::default(),
        }
    }
}

impl Vm {
    #[must_use]
    pub fn new() -> Self {
        let mut vm = Self::default();
        vm.install_configuration_builtins();
        vm
    }

    /// Returns deterministic Rust-layout measurements for VM runtime state.
    #[must_use]
    pub fn layout_metrics() -> VmLayoutMetrics {
        #[cfg(feature = "concurrency")]
        let (task_state_size_bytes, task_state_alignment_bytes) = task_state_layout();
        VmLayoutMetrics {
            value_size_bytes: mem::size_of::<Value>(),
            value_alignment_bytes: mem::align_of::<Value>(),
            local_slot_size_bytes: mem::size_of::<LocalSlot>(),
            local_slot_alignment_bytes: mem::align_of::<LocalSlot>(),
            frame_size_bytes: mem::size_of::<Frame>(),
            frame_alignment_bytes: mem::align_of::<Frame>(),
            closure_size_bytes: mem::size_of::<Closure>(),
            closure_alignment_bytes: mem::align_of::<Closure>(),
            #[cfg(feature = "concurrency")]
            task_size_bytes: mem::size_of::<Task>(),
            #[cfg(feature = "concurrency")]
            task_alignment_bytes: mem::align_of::<Task>(),
            #[cfg(feature = "concurrency")]
            task_state_size_bytes,
            #[cfg(feature = "concurrency")]
            task_state_alignment_bytes,
            #[cfg(feature = "concurrency")]
            task_execution_size_bytes: mem::size_of::<TaskExecution>(),
            #[cfg(feature = "concurrency")]
            task_execution_alignment_bytes: mem::align_of::<TaskExecution>(),
            instruction_size_bytes: mem::size_of::<crate::bytecode::PackedInstruction>(),
            instruction_alignment_bytes: mem::align_of::<crate::Instruction>(),
        }
    }

    /// Creates a VM using explicitly supplied host callbacks.
    ///
    /// This contract is intentionally unstable and exists only at the private
    /// frontend-to-runtime seam during the crate migration.
    #[must_use]
    pub fn with_host(host: Rc<dyn VmHost>) -> Self {
        let native_resources = host.native_resources();
        #[cfg(feature = "concurrency")]
        let variables = host.module_variables();
        let mut vm = Self {
            host: Some(host),
            native_resources,
            #[cfg(feature = "concurrency")]
            variables,
            ..Self::default()
        };
        vm.install_configuration_builtins();
        vm
    }

    #[doc(hidden)]
    #[must_use]
    pub fn has_module_loader(&self) -> bool {
        self.host.is_some()
    }

    /// Stops this VM and releases clutch-owned runtime state.
    ///
    /// Further execution attempts return a checked runtime error. Hosts sharing
    /// a module loader must shut down all dependent VMs before this call.
    pub fn shutdown(&mut self) {
        if self.shutdown {
            return;
        }
        self.shutdown = true;
        if let Some(execution) = self.host_execution.take() {
            let cancellation = self.error(
                RuntimeErrorKind::InvalidCall,
                "VM has shut down".into(),
                None,
            );
            self.release_host_execution(execution, Some(&cancellation));
        }
        self.native_resources.close_all();
        // Forks it cancelled report back, and what they let go of last is
        // destroyed here, before the host goes.
        #[cfg(all(feature = "threads", not(target_os = "none")))]
        self.progress.group().join_islands(&self.attention);
        if let Some(host) = &self.host {
            host.shutdown();
        }
    }

    #[doc(hidden)]
    pub fn with_module_bindings(host: &Rc<dyn VmHost>, names: &[String]) -> Self {
        let vm = Self::with_host(host.clone());
        vm.globals.borrow_mut().extend(host.builtin_globals());
        vm.globals.borrow_mut().extend(host.native_globals());
        for name in names {
            vm.globals
                .borrow_mut()
                .insert(name.clone(), module_binding(name.as_str()));
        }
        vm
    }

    #[doc(hidden)]
    pub fn run_module(&mut self, program: &InstalledProgram) -> VmResult<Value> {
        self.module_program = Some(program.program.clone());
        self.install_implicit_builtins();
        self.bind_foreign_declarations(&program.program)?;
        #[cfg(feature = "concurrency")]
        let _initializing = self.variables.initializing();
        let value = self.run_installed_execution(program)?;
        #[cfg(feature = "concurrency")]
        self.immortalize_code();
        Ok(value)
    }

    /// Executes top-level code and then the program module's validated `main`.
    ///
    /// Loaded modules use [`Self::run_module`], which intentionally does not
    /// invoke their `main` binding.
    ///
    /// # Errors
    ///
    /// Returns a Slug runtime error when top-level execution or the entrypoint
    /// call fails.
    pub fn run_program(&mut self, program: &Program) -> VmResult<Value> {
        let result = self.run_program_settled(program);
        self.after_forks(result)
    }

    fn run_program_settled(&mut self, program: &Program) -> VmResult<Value> {
        self.reset_metrics();
        let program = self.install_compat_named(program, "main")?;
        self.install_implicit_builtins();
        self.bind_foreign_declarations(&program.program)?;
        #[cfg(feature = "concurrency")]
        let initializing = self.variables.initializing();
        let top_level = self.run_installed_execution(&program)?;
        #[cfg(feature = "concurrency")]
        self.immortalize_code();
        #[cfg(feature = "concurrency")]
        drop(initializing);
        let Some(entrypoint_specification) = program.program.entrypoint() else {
            return Ok(top_level);
        };
        let identity = program
            .program
            .callable_identity(entrypoint_specification.callable_identity)
            .ok_or_else(|| {
                self.error(
                    RuntimeErrorKind::InvalidBytecode,
                    "program entrypoint references missing callable identity".into(),
                    None,
                )
            })?;
        let entrypoint = self
            .globals
            .borrow()
            .get("main")
            .ok_or_else(|| {
                self.error(
                    RuntimeErrorKind::InvalidBytecode,
                    "program entrypoint `main` does not exist".into(),
                    None,
                )
            })?
            .resolve()
            .map_err(|message| self.error(RuntimeErrorKind::Name, message, None))?;
        let entrypoint = self.entrypoint_callable(entrypoint, identity)?;
        let arguments = match entrypoint_specification.arguments {
            EntrypointArguments::None => Vec::new(),
            EntrypointArguments::List => vec![Value::list(
                self.configuration(None)?
                    .arguments()
                    .iter()
                    .map(|argument| Value::string(argument.as_str()))
                    .collect(),
            )],
            EntrypointArguments::Map => vec![self.configuration(None)?.argument_map()],
        };
        self.stack.clear();
        self.stack.push(entrypoint);
        self.stack.extend(arguments);
        let count = self.stack.len() - 1;
        self.call(&program.program, count, None)?;
        self.run_root_execution()
    }

    #[must_use]
    pub fn module_metadata(&self) -> &[ModuleDeclaration] {
        &self.module_metadata
    }

    #[must_use]
    pub fn global(&self, name: &str) -> Option<Value> {
        self.globals.borrow().get(name).cloned()
    }

    #[doc(hidden)]
    #[must_use]
    pub fn interactive_environment(&self) -> InteractiveEnvironment {
        InteractiveEnvironment {
            globals: global_environment(),
            host_globals: self.globals.clone(),
            local_bindings: HashSet::new(),
            imported_globals: HashSet::new(),
        }
    }

    #[cfg(not(feature = "concurrency"))]
    #[doc(hidden)]
    pub fn start_named_interactive_execution(
        &mut self,
        program: &Program,
        entry: &str,
        environment: &mut InteractiveEnvironment,
    ) -> VmResult<InteractiveExecution> {
        Self::synchronize_host_interactive_environment(environment);
        let host_globals = mem::replace(&mut self.globals, environment.globals.clone());
        let host_imported = mem::replace(
            &mut self.imported_globals,
            mem::take(&mut environment.imported_globals),
        );
        if let Err(error) = self.start_named(program, entry) {
            environment
                .imported_globals
                .clone_from(&self.imported_globals);
            self.globals = host_globals;
            self.imported_globals = host_imported;
            return Err(error);
        }
        Ok(self.detach_interactive_execution(environment, host_globals, host_imported))
    }

    #[cfg(not(feature = "concurrency"))]
    #[doc(hidden)]
    pub fn run_interactive_execution_until_stalled(
        &mut self,
        execution: &mut InteractiveExecution,
        environment: &mut InteractiveEnvironment,
    ) -> VmProgress {
        let (host_globals, host_imported) =
            self.activate_interactive_execution(execution, environment);
        let progress = self.run_until_stalled();
        *execution = self.detach_interactive_execution(environment, host_globals, host_imported);
        progress
    }

    #[cfg(not(feature = "concurrency"))]
    #[doc(hidden)]
    pub fn cancel_interactive_execution(
        &mut self,
        execution: &mut InteractiveExecution,
        environment: &mut InteractiveEnvironment,
    ) {
        let (host_globals, host_imported) =
            self.activate_interactive_execution(execution, environment);
        let error = self.error(
            RuntimeErrorKind::InvalidCall,
            "interactive session was closed".into(),
            None,
        );
        if let Some(host_execution) = self.host_execution.take() {
            self.release_host_execution(host_execution, Some(&error));
        }
        *execution = self.detach_interactive_execution(environment, host_globals, host_imported);
    }

    #[cfg(not(feature = "concurrency"))]
    fn activate_interactive_execution(
        &mut self,
        execution: &mut InteractiveExecution,
        environment: &mut InteractiveEnvironment,
    ) -> (GlobalEnvironment, HashSet<String>) {
        debug_assert!(self.host_execution.is_none());
        let host_globals = mem::replace(&mut self.globals, environment.globals.clone());
        let host_imported = mem::replace(
            &mut self.imported_globals,
            mem::take(&mut execution.imported_globals),
        );
        self.module_program = execution.module_program.take();
        self.module_metadata = mem::take(&mut execution.module_metadata);
        self.stack = mem::take(&mut execution.stack);
        self.frames = mem::take(&mut execution.frames);
        self.frames_changed();
        self.cleanup = mem::take(&mut execution.cleanup);
        self.progress = mem::replace(&mut execution.progress, Rc::new(ProgressDriver::new()));
        self.current_waiter = execution.current_waiter.take();
        self.suspension = execution.suspension.take();
        self.resume = execution.resume.take();
        self.wait_registration = execution.wait_registration.take();
        self.host_execution = execution.host_execution.take();
        (host_globals, host_imported)
    }

    #[cfg(not(feature = "concurrency"))]
    fn detach_interactive_execution(
        &mut self,
        environment: &mut InteractiveEnvironment,
        host_globals: GlobalEnvironment,
        host_imported: HashSet<String>,
    ) -> InteractiveExecution {
        let execution_imported = mem::take(&mut self.imported_globals);
        environment.globals.clone_from(&self.globals);
        environment.imported_globals.clone_from(&execution_imported);
        self.globals = host_globals;
        self.imported_globals = host_imported;
        InteractiveExecution {
            module_program: self.module_program.take(),
            imported_globals: execution_imported,
            module_metadata: mem::take(&mut self.module_metadata),
            stack: mem::take(&mut self.stack),
            frames: {
                self.frames_changed();
                mem::take(&mut self.frames)
            },
            cleanup: mem::take(&mut self.cleanup),
            progress: mem::replace(&mut self.progress, Rc::new(ProgressDriver::new())),
            current_waiter: self.current_waiter.take(),
            suspension: self.suspension.take(),
            resume: self.resume.take(),
            wait_registration: self.wait_registration.take(),
            host_execution: self.host_execution.take(),
        }
    }

    #[cfg(feature = "concurrency")]
    #[doc(hidden)]
    pub fn start_named_interactive_task(
        &mut self,
        program: &Program,
        entry: &str,
        environment: &mut InteractiveEnvironment,
    ) -> VmResult<InteractiveTask> {
        self.reset_metrics();
        let task_environment = Self::interactive_overlay(environment);
        let nursery = Rc::new(Nursery::root(
            self.progress.clone(),
            #[cfg(feature = "metrics")]
            self.metrics.clone(),
        ));
        let installed = self.install_compat_named(program, entry)?;
        let program = installed.program;
        let entry = installed.entry;
        let closure = crate::sync::Code::new(Closure {
            chunk: entry,
            captures: Vec::new(),
            program: program.clone(),
            globals: task_environment.globals.clone(),
            global_slots: Some(global_slots(&program)),
            capture_sources: Vec::new(),
            domain: 0,
        });
        let imported_globals = Rc::new(RefCell::new(task_environment.imported_globals));
        let mut task_vm = self.module_closure_vm(
            program.clone(),
            closure,
            Vec::new(),
            None,
            None,
            ClosureCallOptions {
                direct_task_limit: None,
                direct_task_count: None,
                nursery: nursery.clone(),
            },
        )?;
        task_vm
            .imported_globals
            .clone_from(&imported_globals.borrow());
        let task = Rc::new(Task::pending(
            TaskExecution {
                vm: task_vm,
                settle_nursery: false,
                settling: None,
                interactive_imported_globals: Some(imported_globals.clone()),
                forked: false,
            },
            None,
            nursery.ready_queue(),
        ));
        nursery.start(task.clone());
        Ok(InteractiveTask {
            task,
            nursery,
            globals: task_environment.globals,
            imported_globals,
        })
    }

    #[cfg(feature = "concurrency")]
    #[doc(hidden)]
    pub fn cancel_interactive_task(&self, task: &InteractiveTask) {
        let error = self.error(
            RuntimeErrorKind::InvalidCall,
            "interactive session was closed".into(),
            None,
        );
        task.nursery.cancel_all(&error);
        task.nursery.clear();
    }

    #[cfg(feature = "concurrency")]
    #[doc(hidden)]
    pub fn release_interactive_task(task: &InteractiveTask) {
        task.nursery.clear();
    }

    #[cfg(feature = "concurrency")]
    #[doc(hidden)]
    pub fn run_interactive_task_until_stalled(&mut self, task: &InteractiveTask) -> VmProgress {
        loop {
            if let Some(result) = task.outcome() {
                let cancellation = self.error(
                    RuntimeErrorKind::Thrown,
                    "sibling cancelled due to fail-fast".into(),
                    None,
                );
                if let Some(result) = task.nursery.settle_available(&result, &cancellation) {
                    return match result {
                        Ok(value) => VmProgress::Completed(value),
                        Err(error) => VmProgress::Failed(error),
                    };
                }
            }
            let ingress_progress = self.progress.make_available_progress();
            let task_progress = task.nursery.make_available_progress();
            let timer_progress = task.nursery.wake_due_timers();
            if !(ingress_progress || task_progress || timer_progress) {
                return VmProgress::Stalled;
            }
        }
    }

    fn synchronize_host_interactive_environment(environment: &mut InteractiveEnvironment) {
        let host = environment.host_globals.borrow();
        let mut globals = environment.globals.borrow_mut();
        for (name, value) in host.iter() {
            if !environment.local_bindings.contains(name) {
                globals.insert(name.clone(), value.clone());
            }
        }
    }

    #[doc(hidden)]
    pub fn interactive_overlay(environment: &mut InteractiveEnvironment) -> InteractiveEnvironment {
        Self::synchronize_host_interactive_environment(environment);
        InteractiveEnvironment {
            globals: crate::sync::Code::new(crate::sync::SoloCell::new(
                environment.globals.borrow().clone(),
            )),
            host_globals: environment.host_globals.clone(),
            local_bindings: environment.local_bindings.clone(),
            imported_globals: environment.imported_globals.clone(),
        }
    }

    #[doc(hidden)]
    pub fn commit_interactive_bindings(
        environment: &mut InteractiveEnvironment,
        program: &Program,
    ) {
        environment
            .local_bindings
            .extend(program.bindings().iter().cloned());
    }

    #[cfg(not(feature = "concurrency"))]
    #[doc(hidden)]
    pub fn synchronize_interactive_submission(
        source: &InteractiveEnvironment,
        destination: &mut InteractiveEnvironment,
        program: &Program,
    ) {
        let source_globals = source.globals.borrow();
        let mut destination_globals = destination.globals.borrow_mut();
        for name in program.bindings() {
            if let Some(value) = source_globals.get(name) {
                // An overlay shares an existing mutable binding cell with its
                // session. Read its current value before synchronizing so a
                // redeclaration cannot store the binding wrapper in itself.
                let value = value.resolve().unwrap_or_else(|_| value.clone());
                let value = Self::rebind_slim_interactive_value(
                    value,
                    &source.globals,
                    &destination.globals,
                );
                let mutable = program
                    .declarations()
                    .iter()
                    .any(|declaration| declaration.mutable && declaration.bindings.contains(name));
                if mutable
                    && !destination_globals
                        .get(name)
                        .is_some_and(|binding| binding.replace_binding(value.clone()))
                {
                    destination_globals.insert(
                        name.clone(),
                        Value::Binding {
                            name: crate::sync::Code::new(crate::variables::BindingName::new(
                                name.clone(),
                                crate::variables::declared_kind(program, name),
                            )),
                            cell: binding_cell(value.clone()),
                        },
                    );
                } else if !mutable {
                    destination_globals.insert(name.clone(), value);
                }
            }
        }
        for name in &source.imported_globals {
            if let Some(value) = source_globals.get(name) {
                destination_globals.insert(name.clone(), value.clone());
            }
        }
        destination
            .imported_globals
            .clone_from(&source.imported_globals);
    }

    #[cfg(not(feature = "concurrency"))]
    fn rebind_slim_interactive_value(
        value: Value,
        source: &GlobalEnvironment,
        destination: &GlobalEnvironment,
    ) -> Value {
        match value {
            Value::Closure(closure) if crate::sync::Code::ptr_eq(&closure.globals, source) => {
                Value::Closure(crate::sync::Code::new(Closure {
                    chunk: closure.chunk,
                    captures: closure.captures.clone(),
                    program: closure.program.clone(),
                    globals: destination.clone(),
                    global_slots: Some(global_slots(&closure.program)),
                }))
            }
            Value::Overloads(values) => Value::Overloads(Rc::new(
                values
                    .iter()
                    .cloned()
                    .map(|value| Self::rebind_slim_interactive_value(value, source, destination))
                    .collect(),
            )),
            value => value,
        }
    }

    /// Returns counters for the most recent public VM invocation.
    #[must_use]
    #[cfg(feature = "metrics")]
    pub fn metrics(&self) -> VmMetrics {
        self.metrics.borrow().clone()
    }

    #[must_use]
    pub fn exported_values(&self, program: &Program) -> Value {
        Value::Map(Map::new(
            program
                .exports()
                .iter()
                .filter_map(|name| {
                    self.globals
                        .borrow()
                        .get(name)
                        .and_then(|value| value.resolve().ok())
                        .map(|value| (Value::string(name.as_str()), value))
                })
                .collect(),
        ))
    }

    #[doc(hidden)]
    #[must_use]
    pub fn live_exported_values(&self, program: &Program) -> Value {
        Value::Map(Map::new(
            program
                .exports()
                .iter()
                .filter_map(|name| {
                    self.globals
                        .borrow()
                        .get(name)
                        .cloned()
                        .map(|value| (Value::string(name.as_str()), value))
                })
                .collect(),
        ))
    }

    /// Reuses export cells that escaped during an earlier initialization
    /// attempt. The retry keeps its own environment and private bindings.
    #[doc(hidden)]
    pub fn reuse_module_exports(&mut self, program: &Program, exports: &Value) {
        let Value::Map(exports) = exports else { return };
        let mut globals = self.globals.borrow_mut();
        for name in program.exports() {
            if let Some(binding @ Value::Binding { .. }) =
                exports.get(&Value::string(name.as_str()))
            {
                globals.insert(name.clone(), binding.clone());
            }
        }
    }

    /// Invalidates exports of an initialization attempt that failed after
    /// exposing its binding cells to another module.
    #[doc(hidden)]
    pub fn reset_module_exports(exports: &Value) {
        if let Value::Map(exports) = exports {
            for (_, binding) in exports.iter() {
                binding.replace_binding(Value::Uninitialized);
            }
        }
    }

    /// Installs one validated native descriptor as a local VM global.
    ///
    /// # Errors
    ///
    /// Returns an error when that binding is already defined.
    pub fn define_native(&mut self, function: NativeFunction) -> Result<(), NativeDescriptorError> {
        let name = function.name().to_string();
        if self.globals.borrow().contains_key(&name) {
            return Err(NativeDescriptorError::new(format!(
                "native binding `{name}` is already defined"
            )));
        }
        let value = Value::Native(function);
        if let Some(host) = &self.host {
            host.define_native_global(name.clone(), value.clone());
        }
        self.globals.borrow_mut().insert(name, value);
        Ok(())
    }

    /// Registers one native descriptor for a matching source `foreign` declaration.
    ///
    /// The descriptor is visible only through a declaration in its owning module.
    ///
    /// # Errors
    ///
    /// Returns an error when the VM has no module loader or the module-qualified
    /// descriptor name is already registered.
    pub fn define_foreign(
        &mut self,
        function: NativeFunction,
    ) -> Result<(), NativeDescriptorError> {
        let host = self.host.as_ref().ok_or_else(|| {
            NativeDescriptorError::new("foreign bindings require a module loader")
        })?;
        host.define_foreign_batch(vec![function])
    }

    /// Registers native descriptors atomically for matching source `foreign`
    /// declarations.
    ///
    /// # Errors
    ///
    /// Returns an error when the VM has no module loader or when any descriptor
    /// conflicts with an existing or sibling descriptor. No descriptor is
    /// registered on failure.
    pub fn define_foreign_batch(
        &mut self,
        functions: Vec<NativeFunction>,
    ) -> Result<(), NativeDescriptorError> {
        let host = self.host.as_ref().ok_or_else(|| {
            NativeDescriptorError::new("foreign bindings require a module loader")
        })?;
        host.define_foreign_batch(functions)
    }

    /// Registers a host function in the implicitly available foundation module.
    ///
    /// # Errors
    ///
    /// Returns an error when the function does not belong to `slug.builtin`,
    /// or when its foreign descriptor cannot be registered.
    pub fn define_builtin(
        &mut self,
        function: NativeFunction,
    ) -> Result<(), NativeDescriptorError> {
        if function.module_name() != "slug.builtin" {
            return Err(NativeDescriptorError::new(
                "builtin bindings must belong to module slug.builtin",
            ));
        }
        self.define_foreign(function)
    }

    fn bind_foreign_declarations(&mut self, program: &Program) -> VmResult<()> {
        let declared_resource_types = program
            .declarations()
            .iter()
            .filter_map(|declaration| declaration.resource_type.as_deref())
            .collect::<HashSet<_>>();
        let Some(host) = self.host.clone() else {
            return if program
                .declarations()
                .iter()
                .any(|declaration| declaration.foreign)
                || !declared_resource_types.is_empty()
            {
                Err(self.error(
                    RuntimeErrorKind::Module,
                    "foreign declarations and resource types require a module loader".into(),
                    None,
                ))
            } else {
                Ok(())
            };
        };
        let mut registered_resource_types = HashSet::new();
        for declaration in program
            .declarations()
            .iter()
            .filter(|declaration| declaration.foreign)
        {
            registered_resource_types.extend(self.bind_foreign_declaration(
                host.as_ref(),
                program,
                declaration,
            )?);
        }
        self.validate_resource_type_registrations(
            program,
            &declared_resource_types,
            registered_resource_types,
        )
    }

    fn bind_foreign_declaration(
        &mut self,
        host: &dyn VmHost,
        program: &Program,
        declaration: &ModuleDeclaration,
    ) -> VmResult<HashSet<String>> {
        let mut resource_types = HashSet::new();
        for name in &declaration.bindings {
            let function = host
                .foreign_function(program.module_name(), name)
                .ok_or_else(|| {
                    self.error(
                        RuntimeErrorKind::Module,
                        format!(
                            "foreign function `{}.{name}` is not registered",
                            program.module_name()
                        ),
                        None,
                    )
                })?;
            let (minimum, maximum) = declaration.foreign_arity.ok_or_else(|| {
                self.error(
                    RuntimeErrorKind::InvalidBytecode,
                    format!("foreign declaration `{name}` has no arity metadata"),
                    None,
                )
            })?;
            if !function.matches_declared_arity(minimum, maximum) {
                return Err(self.error(
                    RuntimeErrorKind::Module,
                    format!(
                        "foreign function `{}.{name}` does not accept its declared arity",
                        program.module_name()
                    ),
                    None,
                ));
            }
            resource_types.extend(function.resource_type_names());
            let identity = declaration
                .foreign_callable_identity
                .clone()
                .ok_or_else(|| {
                    self.error(
                        RuntimeErrorKind::InvalidBytecode,
                        format!("foreign declaration `{name}` has no callable identity"),
                        None,
                    )
                })?;
            let resource_signature =
                declaration
                    .foreign_resource_signature
                    .clone()
                    .ok_or_else(|| {
                        self.error(
                            RuntimeErrorKind::InvalidBytecode,
                            format!("foreign declaration `{name}` has no resource signature"),
                            None,
                        )
                    })?;
            let value = Value::DeclaredNative {
                function,
                declaration: crate::sync::Code::new(ForeignDeclaration {
                    identity,
                    resources: resource_signature,
                }),
            };
            self.install_foreign_value(name, &value);
        }
        Ok(resource_types)
    }

    fn install_foreign_value(&mut self, name: &str, value: &Value) {
        let binding = self.globals.borrow().get(name).cloned();
        let value = binding
            .as_ref()
            .and_then(|binding| binding.resolve().ok())
            .and_then(|existing| self.callable_signature(&existing).map(|_| existing))
            .map_or_else(
                || value.clone(),
                |existing| match existing {
                    Value::Overloads(overloads) => {
                        let mut overloads = overloads.as_ref().clone();
                        overloads.push(value.clone());
                        Value::Overloads(Rc::new(overloads))
                    }
                    existing => Value::Overloads(Rc::new(vec![existing, value.clone()])),
                },
            );
        if !binding.is_some_and(|binding| binding.replace_binding(value.clone())) {
            self.globals.borrow_mut().insert(name.into(), value);
        }
    }

    fn validate_resource_type_registrations(
        &self,
        program: &Program,
        declared: &HashSet<&str>,
        registered: HashSet<String>,
    ) -> VmResult<()> {
        for name in declared {
            if !registered.contains(*name) {
                return Err(self.error(
                    RuntimeErrorKind::Module,
                    format!(
                        "native module `{}` does not register declared resource type `{name}`",
                        program.module_name()
                    ),
                    None,
                ));
            }
        }
        for name in registered {
            if !declared.contains(name.as_str()) {
                return Err(self.error(
                    RuntimeErrorKind::Module,
                    format!(
                        "native module `{}` registers resource type `{name}` without a matching source declaration",
                        program.module_name()
                    ),
                    None,
                ));
            }
        }
        Ok(())
    }

    /// Installs the host's builtins, which it registers under `slug.builtin`.
    /// The VM's own, such as `Error`, are installed when it is made. Neither
    /// comes from a module: `slug.builtin` is their contract, which only the
    /// compiler reads.
    fn install_implicit_builtins(&mut self) {
        let Some(host) = &self.host else {
            return;
        };
        let mut globals = self.globals.borrow_mut();
        for (name, value) in host.builtin_globals() {
            globals.insert_if_absent(name, || value);
        }
    }

    fn install_configuration_builtins(&mut self) {
        let mut globals = self.globals.borrow_mut();
        globals.insert("cfg".into(), Value::Builtin(Builtin::Cfg));
        globals.insert("int".into(), Value::Builtin(Builtin::Int));
        globals.insert("stacktrace".into(), Value::Builtin(Builtin::Stacktrace));
        globals.insert("describe".into(), Value::Builtin(Builtin::Describe));
        // `value as Type`: the value, whose check the call site makes.
        globals.insert("as".into(), Value::Builtin(Builtin::As));
        globals.insert(
            "Error".into(),
            Value::StructSchema(Rc::new(crate::StructSchema::error())),
        );
    }

    #[cfg(not(feature = "concurrency"))]
    fn runtime_capability_error(&self, capability: &str) -> RuntimeError {
        self.error_at(
            RuntimeErrorKind::CapabilityUnavailable,
            format!("runtime capability `{capability}` is unavailable"),
        )
    }

    /// Executes a zero-argument entry chunk.
    ///
    /// # Errors
    ///
    /// Returns a Slug runtime error when the entry is invalid or evaluation
    /// encounters invalid bytecode or a language-level runtime fault.
    pub fn run(&mut self, program: &Program, entry: usize) -> VmResult<Value> {
        self.reset_metrics();
        let program = self.install_compat(program, entry)?;
        let result = self.run_installed_execution(&program);
        self.after_forks(result)
    }

    /// Starts a zero-argument entry for host-driven execution. Call
    /// [`Self::poll`] or [`Self::run_until_stalled`] to drive it. Neither
    /// method waits for an operating-system event.
    ///
    /// # Errors
    ///
    /// Returns a checked error for invalid bytecode, an invalid entry, a shut
    /// down VM, or an already active host-driven execution.
    pub fn start(&mut self, program: &Program, entry: usize) -> VmResult<()> {
        self.reset_metrics();
        let program = self.install_compat(program, entry)?;
        self.start_installed_execution(&program)
    }

    /// Validates and takes ownership of bytecode for one zero-argument entry.
    ///
    /// The resulting value may be reused by any VM without cloning or
    /// revalidating the program. It retains no VM execution state.
    ///
    /// # Errors
    ///
    /// Returns a checked error when the entry is invalid or the program's
    /// private bytecode is malformed.
    pub fn install(&mut self, mut program: Program, entry: usize) -> VmResult<InstalledProgram> {
        #[cfg(feature = "metrics")]
        let verification_started = self.progress.now();
        program
            .validate(entry)
            .map_err(|message| self.error(RuntimeErrorKind::InvalidBytecode, message, None))?;
        if program.contains_non_finite_number() {
            return Err(self.error(
                RuntimeErrorKind::InvalidBytecode,
                "bytecode contains a non-finite number".into(),
                None,
            ));
        }
        #[cfg(feature = "metrics")]
        {
            let mut metrics = self.metrics.borrow_mut();
            metrics.program_validations += 1;
            metrics.verification_time += self
                .progress
                .now()
                .saturating_duration_since(verification_started);
        }
        program.share_string_constants();
        #[cfg(feature = "concurrency")]
        self.register_module_variables(&program);
        Ok(InstalledProgram {
            program: crate::sync::Code::new(program),
            entry,
        })
    }

    /// Validates and takes ownership of bytecode selected by its chunk name.
    ///
    /// # Errors
    ///
    /// Returns a checked name or bytecode error when the requested entry cannot
    /// be installed.
    pub fn install_named(&mut self, program: Program, entry: &str) -> VmResult<InstalledProgram> {
        let index = program.find_chunk(entry).ok_or_else(|| {
            self.error(
                RuntimeErrorKind::Name,
                format!("unknown entry `{entry}`"),
                None,
            )
        })?;
        self.install(program, index)
    }

    /// Executes an immutable program previously installed by a VM.
    ///
    /// # Errors
    ///
    /// Returns a Slug runtime error when the entry is invalid or evaluation
    /// encounters invalid bytecode or a language-level runtime fault.
    pub fn run_installed(&mut self, program: &InstalledProgram) -> VmResult<Value> {
        self.reset_metrics();
        let result = self.run_installed_execution(program);
        self.after_forks(result)
    }

    /// Starts an already installed entry for host-driven execution.
    ///
    /// # Errors
    ///
    /// Returns a checked error for invalid bytecode, an invalid entry, a shut
    /// down VM, or an already active host-driven execution.
    pub fn start_installed(&mut self, program: &InstalledProgram) -> VmResult<()> {
        self.reset_metrics();
        self.start_installed_execution(program)
    }

    fn run_installed_execution(&mut self, program: &InstalledProgram) -> VmResult<Value> {
        self.start_installed_execution(program)?;
        self.blocking_run_until_settled()
    }

    fn start_installed_execution(&mut self, installed: &InstalledProgram) -> VmResult<()> {
        if self.host_execution.is_some() {
            return Err(self.error(
                RuntimeErrorKind::InvalidCall,
                "VM already has a host-driven execution".into(),
                None,
            ));
        }
        if self.shutdown {
            return Err(self.error(
                RuntimeErrorKind::InvalidCall,
                "VM has shut down".into(),
                None,
            ));
        }
        let program = &installed.program;
        self.module_program = Some(program.clone());
        let chunk = program.chunk(installed.entry).ok_or_else(|| {
            self.error(
                RuntimeErrorKind::InvalidBytecode,
                format!("entry chunk {} does not exist", installed.entry),
                None,
            )
        })?;
        if chunk.arity != 0 {
            return Err(self.error(
                RuntimeErrorKind::Arity,
                format!(
                    "entry function `{}` expects {} arguments",
                    chunk.name, chunk.arity
                ),
                None,
            ));
        }
        if chunk.locals < chunk.arity {
            return Err(self.error(
                RuntimeErrorKind::InvalidBytecode,
                format!(
                    "entry function `{}` has {} local slots for {} parameters",
                    chunk.name, chunk.locals, chunk.arity
                ),
                None,
            ));
        }
        self.stack.clear();
        self.frames.clear();
        self.frames_changed();
        self.cleanup.clear();
        #[cfg(feature = "concurrency")]
        self.nursery.clear();
        self.progress.clear();
        self.module_metadata = program.declarations().to_vec();
        let (locals, reused) = self.take_frame_locals(Vec::new(), chunk.locals);
        self.record_frame_locals(locals.capacity(), 0, reused);
        #[cfg(feature = "metrics")]
        self.record_frame(chunk.locals);
        self.push_frame(Frame {
            closure: crate::sync::Code::new(Closure {
                chunk: installed.entry,
                captures: Vec::new(),
                program: program.clone(),
                globals: self.globals.clone(),
                global_slots: None,
                #[cfg(feature = "concurrency")]
                capture_sources: Vec::new(),
                #[cfg(feature = "concurrency")]
                domain: 0,
            }),
            call_span: None,
            ip: 0,
            stack_base: 0,
            locals,
            provided: self.frame_provided(Some(vec![false; chunk.arity])),
            scope_depth: 1,
            scopes: Vec::new(),
            cleanup_action: false,
            cleanup_recovers: false,
            cleanup_owner_depth: None,
        });
        let root = RootWaiter::new();
        self.current_waiter = Some(Waiter::root(root.clone()));
        self.host_execution = Some(HostExecution { root, result: None });
        Ok(())
    }

    /// Executes a zero-argument chunk selected by name.
    ///
    /// # Errors
    ///
    /// Returns a Slug runtime error when the entry is absent or evaluation
    /// encounters invalid bytecode or a language-level runtime fault.
    pub fn run_named(&mut self, program: &Program, entry: &str) -> VmResult<Value> {
        self.reset_metrics();
        let program = self.install_compat_named(program, entry)?;
        let result = self.run_installed_execution(&program);
        self.after_forks(result)
    }

    /// Starts an entry selected by name for host-driven execution.
    ///
    /// # Errors
    ///
    /// Returns a checked error when the named entry is absent or cannot be
    /// started for host-driven execution.
    pub fn start_named(&mut self, program: &Program, entry: &str) -> VmResult<()> {
        self.reset_metrics();
        let program = self.install_compat_named(program, entry)?;
        self.start_installed_execution(&program)
    }

    /// Executes an entry selected by name from an installed program.
    ///
    /// # Errors
    ///
    /// Returns a Slug runtime error when the entry is absent or evaluation
    /// encounters invalid bytecode or a language-level runtime fault.
    pub fn run_named_installed(&mut self, program: &InstalledProgram) -> VmResult<Value> {
        self.reset_metrics();
        let result = self.run_installed_execution(program);
        self.after_forks(result)
    }

    #[cfg_attr(not(feature = "metrics"), allow(clippy::unused_self))]
    fn reset_metrics(&mut self) {
        #[cfg(feature = "metrics")]
        self.metrics.borrow_mut().clone_from(&VmMetrics::default());
    }

    /// Gives the VM the host's monotonic clock, in microseconds, which
    /// timers (`select { after }`) read: a freestanding build has no clock
    /// of its own, and until a host sets one, time stands still. The tasks
    /// the VM starts share it.
    #[cfg(target_os = "none")]
    pub fn set_clock(&mut self, clock: fn() -> u64) {
        self.progress.set_clock(clock);
    }

    /// How long a host may wait before polling again for a timer: zero when
    /// one is due, and `None` with no timer pending, when only native input
    /// can make progress after [`Self::poll`] stalls.
    #[cfg(feature = "concurrency")]
    #[must_use]
    pub fn next_timer_in(&self) -> Option<core::time::Duration> {
        self.nursery.next_timer_in()
    }

    /// Performs one host-driven progress round. This method never waits for
    /// external input and never re-enters Slug from a producer callback.
    #[must_use]
    pub fn poll(&mut self) -> VmProgress {
        if self.shutdown {
            return VmProgress::Failed(self.error(
                RuntimeErrorKind::InvalidCall,
                "VM has shut down".into(),
                None,
            ));
        }
        let Some(mut execution) = self.host_execution.take() else {
            #[cfg(feature = "concurrency")]
            {
                return if self.nursery.make_available_progress() {
                    VmProgress::MadeProgress
                } else {
                    VmProgress::Stalled
                };
            }
            #[cfg(not(feature = "concurrency"))]
            return VmProgress::Stalled;
        };
        let mut made_progress = false;

        if execution.result.is_none() {
            if let Some(result) = execution.root.take_resume() {
                if let Some(wait_registration) = self.wait_registration.take() {
                    wait_registration.remove_for_waiter(&Waiter::root(execution.root.clone()));
                }
                self.resume = Some(result);
                made_progress = true;
            }
            match self.execute() {
                ExecutionOutcome::Settled(result) => {
                    execution.result = Some(result);
                    made_progress = true;
                }
                ExecutionOutcome::Suspended => {}
            }
        }

        #[cfg(feature = "concurrency")]
        let settled = execution
            .result
            .as_ref()
            .and_then(|result| self.settle_tasks_available(result));
        #[cfg(not(feature = "concurrency"))]
        let settled = execution.result.clone();
        if let Some(result) = settled {
            self.release_host_execution(execution, None);
            return match result {
                Ok(value) => VmProgress::Completed(value),
                Err(error) => VmProgress::Failed(error),
            };
        }

        let scheduler_progress = {
            #[cfg(feature = "concurrency")]
            {
                self.nursery.make_available_progress()
            }
            #[cfg(not(feature = "concurrency"))]
            {
                false
            }
        };
        if self.progress.make_available_progress() || scheduler_progress {
            made_progress = true;
        }
        self.host_execution = Some(execution);
        if made_progress {
            VmProgress::MadeProgress
        } else {
            VmProgress::Stalled
        }
    }

    /// Drives all immediately available VM work to a local fixed point. It
    /// does not perform an operating-system wait.
    #[must_use]
    pub fn run_until_stalled(&mut self) -> VmProgress {
        loop {
            match self.poll() {
                VmProgress::MadeProgress => {}
                result => return result,
            }
        }
    }

    /// Convenience adapter for command-line and simple embedding hosts. The
    /// core progress API remains non-blocking; this method alone waits for
    /// native wake notifications or scheduled timers.
    ///
    /// # Errors
    ///
    /// Returns the execution error, or a checked blocked-task error when no
    /// runnable work or future progress source remains.
    pub fn blocking_run(&mut self) -> VmResult<Value> {
        let result = self.blocking_run_until_settled();
        self.after_forks(result)
    }

    /// `result`, once every fork of this program has reported back:
    /// those a failure cancelled may still be stopping, and what they let go
    /// of last is destroyed on this thread. Only a whole program's run
    /// waits so; a module initializing during one must not wait for its
    /// forks, which may be waiting for it.
    #[cfg_attr(
        not(all(feature = "threads", not(target_os = "none"))),
        allow(clippy::unused_self)
    )]
    fn after_forks(&self, result: VmResult<Value>) -> VmResult<Value> {
        #[cfg(all(feature = "threads", not(target_os = "none")))]
        self.progress.group().join_islands(&self.attention);
        result
    }

    fn blocking_run_until_settled(&mut self) -> VmResult<Value> {
        loop {
            match self.run_until_stalled() {
                VmProgress::Completed(value) => return Ok(value),
                VmProgress::Failed(error) => return Err(error),
                VmProgress::MadeProgress => unreachable!("run_until_stalled exhausts progress"),
                VmProgress::Stalled
                    if {
                        #[cfg(feature = "concurrency")]
                        {
                            self.nursery.wait_for_progress()
                        }
                        #[cfg(not(feature = "concurrency"))]
                        {
                            self.progress.wait_for_progress()
                        }
                    } => {}
                VmProgress::Stalled => {
                    let result = self
                        .host_execution
                        .as_ref()
                        .and_then(|execution| execution.result.as_ref())
                        .and_then(|result| result.as_ref().err())
                        .cloned()
                        .unwrap_or_else(|| self.blocked_error());
                    if let Some(execution) = self.host_execution.take() {
                        self.release_host_execution(execution, Some(&result));
                    }
                    return Err(result);
                }
            }
        }
    }

    /// Discards the local state for one host-driven invocation. Callers retain
    /// the terminal result separately so this routine can serve successful,
    /// failed, blocked, and lifecycle-cancelled executions alike.
    fn release_host_execution(
        &mut self,
        execution: HostExecution,
        cancellation: Option<&RuntimeError>,
    ) {
        #[cfg(not(feature = "concurrency"))]
        let _ = cancellation;
        if let Some(wait_registration) = self.wait_registration.take() {
            wait_registration.remove_for_waiter(&Waiter::root(execution.root));
        }
        self.suspension = None;
        self.resume = None;
        self.current_waiter = None;
        self.stack.clear();
        self.frames.clear();
        self.frames_changed();
        self.cleanup.clear();
        self.progress.clear();
        #[cfg(feature = "concurrency")]
        if let Some(error) = cancellation {
            self.nursery.cancel_all(error);
            self.nursery.clear();
        }
    }

    #[cfg_attr(not(feature = "metrics"), allow(clippy::unused_self))]
    fn install_compat(&mut self, program: &Program, entry: usize) -> VmResult<InstalledProgram> {
        #[cfg(feature = "metrics")]
        {
            let mut metrics = self.metrics.borrow_mut();
            metrics.program_clones += 1;
            metrics.program_clone_bytes += program.layout_metrics().instruction_bytes;
        }
        self.install(program.clone(), entry)
    }

    fn install_compat_named(
        &mut self,
        program: &Program,
        entry: &str,
    ) -> VmResult<InstalledProgram> {
        #[cfg(feature = "metrics")]
        {
            let mut metrics = self.metrics.borrow_mut();
            metrics.program_clones += 1;
            metrics.program_clone_bytes += program.layout_metrics().instruction_bytes;
        }
        self.install_named(program.clone(), entry)
    }

    #[allow(clippy::too_many_lines)]
    fn execute(&mut self) -> ExecutionOutcome {
        // Reads of module bindings that no VM makes see this task's view.
        #[cfg(all(feature = "concurrency", not(target_os = "none")))]
        let _view = fork::enter_view(self.view.as_ref());
        // A yielded fork carries on where it stopped, with no value to take.
        #[cfg(all(
            feature = "concurrency",
            not(all(feature = "threads", not(target_os = "none")))
        ))]
        if matches!(self.suspension, Some(Suspension::Yield)) {
            self.suspension = None;
        }
        if let Some(result) = self.resume.take() {
            self.suspension = None;
            match result {
                Ok(value) => {
                    if let Some(slot) = self.stack.last_mut() {
                        *slot = value;
                    }
                }
                Err(error) => {
                    self.begin_error(error);
                    match self.drive_cleanup() {
                        Ok(Some(value)) => return ExecutionOutcome::Settled(Ok(value)),
                        Ok(None) => {}
                        Err(error) => return ExecutionOutcome::Settled(Err(error)),
                    }
                }
            }
        }
        loop {
            match self.execute_raw() {
                Ok(ExecutionOutcome::Settled(result)) => return ExecutionOutcome::Settled(result),
                Ok(ExecutionOutcome::Suspended) => return ExecutionOutcome::Suspended,
                Err(error) if self.frames.is_empty() => {
                    return ExecutionOutcome::Settled(Err(error));
                }
                Err(error) => {
                    self.begin_error(error);
                    match self.drive_cleanup() {
                        Ok(Some(value)) => return ExecutionOutcome::Settled(Ok(value)),
                        Ok(None) => {}
                        Err(error) => return ExecutionOutcome::Settled(Err(error)),
                    }
                }
            }
        }
    }

    fn run_root_execution(&mut self) -> VmResult<Value> {
        let root = RootWaiter::new();
        self.current_waiter = Some(Waiter::root(root.clone()));
        loop {
            match self.execute() {
                ExecutionOutcome::Settled(result) => {
                    #[cfg(feature = "concurrency")]
                    return self.settle_tasks(&result);
                    #[cfg(not(feature = "concurrency"))]
                    return result;
                }
                ExecutionOutcome::Suspended => loop {
                    if let Some(result) = root.take_resume() {
                        if let Some(wait_registration) = self.wait_registration.take() {
                            wait_registration.remove_for_waiter(&Waiter::root(root.clone()));
                        }
                        self.resume = Some(result);
                        break;
                    }
                    if !self.make_progress() {
                        if let Some(wait_registration) = self.wait_registration.take() {
                            wait_registration.remove_for_waiter(&Waiter::root(root.clone()));
                        }
                        // The root itself is waiting, at its own position.
                        let blocked = self.blocked_error();
                        #[cfg(feature = "concurrency")]
                        return self.settle_tasks(&Err(blocked));
                        #[cfg(not(feature = "concurrency"))]
                        return Err(blocked);
                    }
                },
            }
        }
    }

    fn execute_raw(&mut self) -> VmResult<ExecutionOutcome> {
        let mut program: Option<crate::sync::Code<Program>> = None;
        // Set after native code exits: the frame it left may be at its first
        // instruction, which must now be interpreted.
        #[cfg(feature = "native-hooks")]
        let mut interpret_entry = false;
        loop {
            if self.suspension.is_some() {
                return Ok(ExecutionOutcome::Suspended);
            }
            #[cfg(all(feature = "threads", not(target_os = "none")))]
            self.check_attention()?;
            #[cfg(all(
                feature = "concurrency",
                not(all(feature = "threads", not(target_os = "none")))
            ))]
            if self.fork_turn_over() {
                self.suspension = Some(Suspension::Yield);
                return Ok(ExecutionOutcome::Suspended);
            }
            // Calls, returns, and suspension change the active frame rarely
            // relative to instructions, so the active code is looked up only
            // when `frame_epoch` says it may have changed.
            let epoch = self.frame_epoch;
            // Most calls and returns stay within one program, so keep its
            // reference rather than cloning it again.
            match (&program, self.frames.last()) {
                (Some(current), Some(frame))
                    if crate::sync::Code::ptr_eq(current, frame.program()) => {}
                _ => program = Some(self.active_program()?),
            }
            let program = program.as_ref().expect("active program was loaded");
            let chunk = self.current_chunk(program)?;
            // The instruction pointer stays in a local, so fetching the next
            // instruction does not reload it through the frame. The frame's
            // copy is kept current for calls and errors, and jumps write the
            // local instead.
            let code = chunk.code.as_slice();
            let mut ip = self.frames.last().expect("active frame was checked").ip;
            // A frame at its first instruction has just been entered: count
            // it for the native tier, and run its native code if it has
            // some. `recur` counts its own entries.
            #[cfg(feature = "native-hooks")]
            if ip == 0
                && !core::mem::take(&mut interpret_entry)
                && !core::mem::take(&mut self.native_resumed)
            {
                let index = self
                    .frames
                    .last()
                    .expect("active frame was checked")
                    .closure
                    .chunk;
                if let Some(native) = chunk.native.tick(program, index) {
                    let entry = self.enter_native(native)?;
                    chunk
                        .native
                        .record_entry(!matches!(entry, NativeEntry::Returned(_)));
                    match entry {
                        NativeEntry::Declined => {}
                        NativeEntry::Exited => {
                            // The active frame may be a new one, of another
                            // chunk: look it up again.
                            interpret_entry = true;
                            continue;
                        }
                        NativeEntry::Returned(value) => {
                            // As `Return` does.
                            if let Err(value) = self.return_without_cleanup(value)
                                && let Some(value) = self.begin_return(value)?
                            {
                                self.stack.push(value);
                                let value = self.pop_unresolved()?;
                                return Ok(ExecutionOutcome::Settled(Ok(value)));
                            }
                            continue;
                        }
                    }
                }
            }
            loop {
                let Some(instruction) = code.get(ip) else {
                    return Err(self.missing_return(&chunk.name));
                };
                ip += 1;
                self.frames.last_mut().expect("active frame was checked").ip = ip;
                #[cfg(feature = "metrics")]
                {
                    let executed = {
                        let mut metrics = self.metrics.borrow_mut();
                        metrics.instructions_executed += 1;
                        metrics.instructions_executed
                    };
                    if executed % profile::PERIOD == 0 {
                        self.sample_stack();
                    }
                }
                if let InstructionOutcome::Settled =
                    self.execute_instruction(program, chunk, instruction, &mut ip)?
                {
                    let value = self.pop_unresolved()?;
                    return Ok(ExecutionOutcome::Settled(Ok(value)));
                }
                if self.frame_epoch != epoch {
                    break;
                }
            }
        }
    }

    /// Counts a `recur`, which re-enters its chunk, for the native tier.
    /// Once the chunk has native code, the dispatch loop is sent back to its
    /// frame check, which enters it.
    #[cfg(feature = "native-hooks")]
    #[inline]
    /// Counts a `recur` for the native tier; whether its code is ready, so
    /// that the frame re-enters at its first instruction to run it.
    fn count_recur(&mut self, chunk: &crate::bytecode::CompiledChunk) -> bool {
        let Some(frame) = self.frames.last_mut() else {
            return false;
        };
        if chunk
            .native
            .tick(&frame.closure.program, frame.closure.chunk)
            .is_some()
        {
            frame.ip = 0;
            self.frames_changed();
            return true;
        }
        false
    }

    /// Runs the active frame's native code from its first instruction.
    /// A frame with a captured local stays interpreted.
    #[cfg(feature = "native-hooks")]
    fn enter_native(
        &mut self,
        native: &alloc::sync::Arc<dyn crate::tiering::NativeCode>,
    ) -> VmResult<NativeEntry> {
        let frame = self.frames.last_mut().expect("active frame was checked");
        // Native code takes every parameter as passed, so it skips each
        // default; a call that left one out stays interpreted.
        let parameters = frame
            .program()
            .chunk(frame.closure.chunk)
            .map_or(0, |chunk| chunk.arity);
        if !(0..parameters).all(|slot| frame.provided.is_provided(slot))
            || frame.scope_depth != 1
            || !frame.scopes.is_empty()
        {
            return Ok(NativeEntry::Declined);
        }
        let mut locals = core::mem::take(&mut self.native_arguments);
        for slot in &mut frame.locals {
            match slot {
                LocalSlot::Direct(value) => locals.push(core::mem::replace(value, Value::Nil)),
                LocalSlot::Captured(_) => {
                    // Nothing was taken from a slot that is not direct yet;
                    // put back what was.
                    for (slot, value) in frame.locals.iter_mut().zip(locals.drain(..)) {
                        *slot = LocalSlot::Direct(value);
                    }
                    self.native_arguments = locals;
                    return Ok(NativeEntry::Declined);
                }
            }
        }
        let closure = Value::Closure(frame.closure.clone());
        let outcome = native.run(self, &closure, &mut locals, false);
        locals.clear();
        self.native_arguments = locals;
        match outcome {
            crate::tiering::NativeOutcome::Return(value) => Ok(NativeEntry::Returned(value)),
            crate::tiering::NativeOutcome::Exit {
                ip,
                locals,
                stack,
                frames,
                failure,
                scopes,
                unwinding,
            } => {
                let frame = self.frames.last_mut().expect("active frame was checked");
                (frame.scope_depth, frame.scopes) = cleanup::native_scopes(scopes, unwinding);
                if locals.len() != frame.locals.len() {
                    return Err(self.error(
                        RuntimeErrorKind::InvalidBytecode,
                        "native code left a frame with the wrong number of locals".into(),
                        None,
                    ));
                }
                for (slot, local) in frame.locals.iter_mut().zip(locals) {
                    *slot = LocalSlot::from_native(local);
                }
                frame.ip = ip;
                self.stack.extend(stack);
                self.push_native_frames(frames, unwinding)?;
                if let Some(failure) = failure {
                    return Err(self.native_raise(failure));
                }
                Ok(NativeEntry::Exited)
            }
        }
    }

    /// Runs `closure`'s native code for an exact positional call, when it
    /// has some, with the arguments from `arguments` on the stack up: no
    /// interpreter frame is made unless the code leaves to the interpreter,
    /// and then the frame is the one it leaves. Gives `closure` back when
    /// it has no native code, or the thread needs attention, which the
    /// interpreter's call deals with.
    ///
    /// A `cleanup` action's frame, if code leaves to the interpreter, is
    /// marked as [`cleanup::Vm::call_cleanup`] marks one.
    #[cfg(feature = "native-hooks")]
    fn enter_native_call(
        &mut self,
        closure: crate::sync::Code<Closure>,
        stack_base: usize,
        arguments: usize,
        cleanup: Option<NativeCleanup>,
        past_checks: bool,
    ) -> VmResult<Option<crate::sync::Code<Closure>>> {
        let compiled = closure
            .program
            .chunk(closure.chunk)
            .is_some_and(|chunk| chunk.native.compiled().is_some());
        if !compiled || self.native_needs_attention() {
            return Ok(Some(closure));
        }
        let callee = Value::Closure(closure);
        let Value::Closure(closure) = &callee else {
            unreachable!("made a closure just now");
        };
        let chunk = closure
            .program
            .chunk(closure.chunk)
            .expect("chunk was checked");
        let native = chunk.native.compiled().expect("code was checked");
        let mut arguments_moved = core::mem::take(&mut self.native_arguments);
        arguments_moved.extend(self.stack.drain(arguments..));
        let outcome = native.run(self, &callee, &mut arguments_moved, past_checks);
        arguments_moved.clear();
        self.native_arguments = arguments_moved;
        chunk
            .native
            .record_entry(!matches!(outcome, crate::tiering::NativeOutcome::Return(_)));
        let local_count = chunk.locals;
        let Value::Closure(closure) = callee else {
            unreachable!("made a closure just now");
        };
        match outcome {
            crate::tiering::NativeOutcome::Return(value) => {
                // As a return to the caller does.
                self.stack.truncate(stack_base);
                self.stack.push(value);
                Ok(None)
            }
            crate::tiering::NativeOutcome::Exit {
                ip,
                locals,
                stack,
                frames,
                failure,
                scopes,
                unwinding,
            } => {
                if locals.len() != local_count {
                    return Err(self.error(
                        RuntimeErrorKind::InvalidBytecode,
                        "native code left a frame with the wrong number of locals".into(),
                        None,
                    ));
                }
                #[cfg(feature = "metrics")]
                self.record_frame(local_count);
                let (scope_depth, scopes) = cleanup::native_scopes(scopes, unwinding);
                let locals = self.native_frame_locals(locals);
                self.push_frame(Frame {
                    closure,
                    call_span: if cleanup.is_some() {
                        None
                    } else {
                        self.frame_call_span()
                    },
                    ip,
                    stack_base,
                    locals,
                    provided: ProvidedArguments::All,
                    scope_depth,
                    scopes,
                    cleanup_action: cleanup.is_some(),
                    cleanup_recovers: cleanup.is_some_and(|cleanup| cleanup.recovers),
                    cleanup_owner_depth: cleanup.map(|cleanup| cleanup.owner_depth),
                });
                self.stack.extend(stack);
                self.push_native_frames(frames, unwinding)?;
                if self.frames.last().is_some_and(|frame| frame.ip == 0) {
                    self.native_resumed = true;
                }
                if let Some(failure) = failure {
                    return Err(self.native_raise(failure));
                }
                Ok(None)
            }
        }
    }

    /// Pushes the frames of the calls native code was making when it
    /// exited, outermost first, above the active frame, which left while
    /// running its deferred actions when `unwinding`.
    #[cfg(feature = "native-hooks")]
    fn push_native_frames(
        &mut self,
        frames: Vec<crate::tiering::NativeFrame>,
        unwinding: bool,
    ) -> VmResult<()> {
        // A frame left while running its deferred actions queues their
        // cleanup before the action's frame, the next, is pushed above.
        if unwinding {
            self.queue_native_unwinding()?;
        }
        let mut owner = unwinding.then(|| self.frames.len() - 1);
        for frame in frames {
            let unwinding = frame.unwinding;
            self.push_native_frame(frame, owner)?;
            if unwinding {
                self.queue_native_unwinding()?;
            }
            owner = unwinding.then(|| self.frames.len() - 1);
        }
        Ok(())
    }

    /// Pushes the frame of a call native code was making when it exited,
    /// as an exact positional call would have entered it, or, a deferred
    /// action of the frame at depth `owner`, as
    /// [`cleanup::Vm::call_cleanup`] would have.
    #[cfg(feature = "native-hooks")]
    fn push_native_frame(
        &mut self,
        frame: crate::tiering::NativeFrame,
        owner: Option<usize>,
    ) -> VmResult<()> {
        let crate::tiering::NativeFrame {
            closure,
            ip,
            locals,
            stack,
            scopes,
            unwinding,
        } = frame;
        let (scope_depth, scopes) = cleanup::native_scopes(scopes, unwinding);
        let Value::Closure(closure) = closure else {
            return Err(self.error(
                RuntimeErrorKind::InvalidBytecode,
                "native code left a frame that is not a closure's".into(),
                None,
            ));
        };
        let local_count = closure
            .program
            .chunk(closure.chunk)
            .map(|chunk| chunk.locals);
        if local_count != Some(locals.len()) {
            return Err(self.error(
                RuntimeErrorKind::InvalidBytecode,
                "native code left a frame with the wrong number of locals".into(),
                None,
            ));
        }
        let locals = self.native_frame_locals(locals);
        self.push_frame(Frame {
            closure,
            call_span: if owner.is_some() {
                None
            } else {
                self.frame_call_span()
            },
            ip,
            stack_base: self.stack.len(),
            locals,
            provided: ProvidedArguments::All,
            scope_depth,
            scopes,
            cleanup_action: owner.is_some(),
            cleanup_recovers: false,
            cleanup_owner_depth: owner,
        });
        self.stack.extend(stack);
        Ok(())
    }

    /// The stamp of `closure`'s module table, which changes whenever any
    /// of its entries does: native code that cached what a name resolves
    /// to compares it. Null for anything but a closure. It lives as long as
    /// the closure's table.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_globals_version(closure: &Value) -> *const core::sync::atomic::AtomicU64 {
        match closure {
            Value::Closure(closure) => core::ptr::from_ref(closure.globals.borrow().version()),
            _ => core::ptr::null(),
        }
    }

    /// The flag this thread's VMs check at each call: nonzero when one must
    /// stop at its next safe point. It lives as long as the VM.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_attention_flag(&self) -> *const core::sync::atomic::AtomicU8 {
        core::ptr::from_ref(self.attention.attention_flag())
    }

    /// Whether module-level name `name`, as `caller` resolves it, holds a
    /// closure that captures nothing in the table itself, not in a
    /// variable's cell: what it resolves to changes only with the table's
    /// stamp, and the closure may be shared with other threads.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_global_is_fixed(caller: &Value, name: GlobalNameId) -> bool {
        let Value::Closure(caller) = caller else {
            return false;
        };
        let Some(slot) = native::native_slot(caller, name) else {
            return false;
        };
        matches!(
            caller.globals.borrow().value(slot),
            Value::Closure(function) if function.captures.is_empty()
        )
    }

    /// A module binding's value, whose tag native code checks for.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_binding_sample() -> Value {
        crate::value::module_binding("")
    }

    /// The value native code in `caller` calls as module-level name
    /// `name`, when `caller` has resolved it, as
    /// [`Vm::native_value_callee`] reads it.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_global_callee(&self, caller: &Value, name: GlobalNameId) -> Option<Value> {
        let Value::Closure(caller) = caller else {
            return None;
        };
        let slot = native::native_slot(caller, name)?;
        self.native_value_callee(caller.globals.borrow().value(slot))
    }

    /// The value native code calls as `callee`, as `CallPositional` calls
    /// it: a module binding's value, read through the task's view of the
    /// variables when it has one, as `native_global` reads it. Module
    /// functions are `val`s, which every view sees as they are.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_value_callee(&self, callee: &Value) -> Option<Value> {
        match callee {
            Value::Binding { cell, name } => {
                #[cfg(feature = "concurrency")]
                if self.view.is_some()
                    && let Some(value) = self.viewed_binding(cell, name).ok()?
                {
                    return Some(value);
                }
                #[cfg(not(feature = "concurrency"))]
                let _ = name;
                Some(cell.borrow().clone())
            }
            value => Some(value.clone()),
        }
    }

    /// `target` and its native code, when it is a closure an exact
    /// positional call of `count` arguments enters, counting the call. A
    /// call that leaves out parameters with plain defaults enters too, with
    /// [`Vm::native_default`]s for them.
    /// `None` for anything else: native code then leaves to the
    /// interpreter, which makes the call.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_entry(
        &self,
        target: Value,
        count: usize,
    ) -> Option<(Value, alloc::sync::Arc<dyn crate::tiering::NativeCode>)> {
        let Value::Closure(closure) = target else {
            return None;
        };
        #[cfg(feature = "concurrency")]
        if closure.domain != self.domain && !closure.captures.is_empty() {
            return None;
        }
        let chunk = closure.program.chunk(closure.chunk)?;
        if !(chunk.fewest_positional()..=chunk.arity).contains(&count)
            || !chunk.binds_full_positional_calls
            || chunk.locals < chunk.arity
        {
            return None;
        }
        let code = chunk.native.tick(&closure.program, closure.chunk)?.clone();
        Some((Value::Closure(closure), code))
    }

    /// The default of parameter `slot` of `closure`, a closure
    /// [`Vm::native_entry`] entered for a call that left it out.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_default(closure: &Value, slot: usize) -> Value {
        let Value::Closure(closure) = closure else {
            unreachable!("native_entry gives a closure");
        };
        closure
            .program
            .chunk(closure.chunk)
            .expect("native_entry checked the chunk")
            .plain_default(slot)
    }

    /// Whether this thread needs attention: native code leaves to the
    /// interpreter at its next `recur`, whose own check deals with it.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_needs_attention(&self) -> bool {
        self.attention.needs_attention()
    }

    /// `operator` applied as the interpreter applies it, after resolving
    /// module bindings, for native code's slow paths. `None` when it fails:
    /// native code then leaves to the interpreter, which fails the same way
    /// with the error and its trace.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_binary(
        &self,
        operator: BinaryOperator,
        left: &Value,
        right: &Value,
    ) -> Option<Value> {
        let left = left.resolve_in(self).ok()?;
        let right = right.resolve_in(self).ok()?;
        self.binary_values(operator, left, right).ok()
    }

    /// [`Vm::native_binary`] of a `left` its caller reads for the last
    /// time: an addition or subtraction that cannot fail takes it, leaving
    /// `nil`, so that a collection nothing else holds is updated in place,
    /// as the interpreter's own does. Anything else leaves it.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_binary_moving(
        &self,
        operator: BinaryOperator,
        left: &mut Value,
        right: &Value,
    ) -> Option<Value> {
        let update = match operator {
            BinaryOperator::Add => Some(crate::GlobalUpdate::Add),
            BinaryOperator::Subtract => Some(crate::GlobalUpdate::Subtract),
            _ => None,
        };
        if let Some(update) = update
            && updates::update_cannot_fail(update, left, right)
        {
            let left = core::mem::replace(left, Value::Nil);
            return self.binary_values(operator, left, right.clone()).ok();
        }
        self.native_binary(operator, left, right)
    }

    #[cold]
    #[inline(never)]
    fn missing_return(&self, name: &str) -> RuntimeError {
        self.error(
            RuntimeErrorKind::InvalidBytecode,
            format!("function `{name}` ended without Return"),
            None,
        )
    }

    /// Executes one installed instruction. Every opcode is matched here once;
    /// operations too large or rare to share the hot loop's code layout live
    /// in `#[inline(never)]` helpers, and the rarest are also `#[cold]`.
    #[allow(clippy::too_many_lines)]
    #[inline]
    fn execute_instruction(
        &mut self,
        program: &Program,
        chunk: &crate::bytecode::CompiledChunk,
        instruction: &PackedInstruction,
        ip: &mut usize,
    ) -> VmResult<InstructionOutcome> {
        let operand = instruction.a as usize;
        match instruction.opcode {
            PackedOpcode::Constant => {
                let value = match chunk.constants.get(operand) {
                    Some(crate::Constant::Value(value)) => value.clone(),
                    Some(crate::Constant::Function(function)) => {
                        Value::Closure(crate::sync::Code::new(Closure {
                            chunk: *function,
                            captures: Vec::new(),
                            program: self.active_program()?,
                            globals: self.globals.clone(),
                            global_slots: Some(self.shared_global_slots(program)),
                            #[cfg(feature = "concurrency")]
                            capture_sources: Vec::new(),
                            #[cfg(feature = "concurrency")]
                            domain: self.domain(),
                        }))
                    }
                    None => {
                        return Err(self.error_at(
                            RuntimeErrorKind::InvalidBytecode,
                            format!("constant {operand} does not exist"),
                        ));
                    }
                };
                self.stack.push(value);
            }
            PackedOpcode::Interpolate => {
                self.interpolate(program, InterpolationId::new(instruction.a))?;
            }
            PackedOpcode::Nil => self.stack.push(Value::Nil),
            PackedOpcode::True => self.stack.push(Value::Bool(true)),
            PackedOpcode::False => self.stack.push(Value::Bool(false)),
            PackedOpcode::Pop => {
                self.pop()?;
            }
            PackedOpcode::Duplicate => self.stack.push(self.peek()?.clone()),
            // A direct local is read here rather than through a `VmResult`,
            // which the push otherwise stages through memory. Captured and
            // missing locals take the helpers.
            PackedOpcode::GetLocal if instruction.b == MOVE_LOCAL => {
                let value = match self
                    .frames
                    .last_mut()
                    .and_then(|frame| frame.locals.get_mut(operand))
                {
                    Some(LocalSlot::Direct(value)) => core::mem::replace(value, Value::Nil),
                    _ => self.take_local(operand)?,
                };
                self.stack.push(value);
            }
            PackedOpcode::GetLocal => {
                let value = match self
                    .frames
                    .last()
                    .and_then(|frame| frame.locals.get(operand))
                {
                    Some(LocalSlot::Direct(value)) => value.clone(),
                    _ => self.local_value(operand)?,
                };
                self.stack.push(value);
            }
            PackedOpcode::SetLocal => {
                let value = self.pop()?;
                self.set_local(operand, value)?;
            }
            PackedOpcode::GetCapture => {
                let value = self
                    .frames
                    .last()
                    .and_then(|frame| frame.closure.captures.get(operand))
                    .map(|cell| cell.borrow().clone())
                    .ok_or_else(|| {
                        self.error_at(
                            RuntimeErrorKind::InvalidBytecode,
                            format!("capture {operand} does not exist"),
                        )
                    })?;
                self.stack.push(value);
            }
            PackedOpcode::SetCapture => {
                let value = self.pop()?;
                let capture = self
                    .frames
                    .last()
                    .and_then(|frame| frame.closure.captures.get(operand))
                    .ok_or_else(|| {
                        self.error_at(
                            RuntimeErrorKind::InvalidBytecode,
                            format!("capture {operand} does not exist"),
                        )
                    })?;
                #[cfg(feature = "concurrency")]
                if let Some(fork) = self.view.as_ref().and_then(|view| view.fork.as_ref())
                    && fork.is_frozen(capture)
                {
                    return Err(self.error_at(
                        RuntimeErrorKind::Fork,
                        format!(
                            "a fork cannot change a variable it captured from outside it: the fork{} sees a snapshot of it, so the change would never reach the code that declared it; return the value from the fork instead",
                            fork.location()
                        ),
                    ));
                }
                *capture.borrow_mut() = value;
            }
            PackedOpcode::GetGlobal => {
                let value = self.global_value(program, GlobalNameId::new(instruction.a))?;
                self.stack.push(value);
            }
            PackedOpcode::NotImplemented => {
                return Err(
                    self.error_at(RuntimeErrorKind::NotImplemented, "not implemented".into())
                );
            }
            PackedOpcode::DefineGlobal => {
                self.define_global(program, GlobalNameId::new(instruction.a))?;
            }
            PackedOpcode::CombineOverloads => self.combine_overloads()?,
            PackedOpcode::DefineMapGlobals => self.define_map_globals()?,
            PackedOpcode::RecordModuleTag => {
                self.record_module_tag(operand, instruction.b as usize, instruction.c as usize)?;
            }
            PackedOpcode::SetGlobal => {
                self.set_global(program, GlobalNameId::new(instruction.a))?;
            }
            PackedOpcode::MakeClosure => {
                self.make_closure(program, operand, CaptureListId::new(instruction.b))?;
            }
            PackedOpcode::List => {
                let values = self.pop_values(operand)?;
                #[cfg(feature = "metrics")]
                self.record_collection_construction(values.len());
                self.stack.push(Value::List(List::from_values(values)));
            }
            PackedOpcode::ListSpread => {
                let spreads = program
                    .list_spread(ListSpreadId::new(instruction.a))
                    .ok_or_else(|| {
                        self.error_at(
                            RuntimeErrorKind::InvalidBytecode,
                            "list spread metadata does not exist".into(),
                        )
                    })?;
                self.list_spread(spreads)?;
            }
            PackedOpcode::Map => self.construct_map(operand)?,
            PackedOpcode::StructSchema => {
                self.struct_schema(program, SchemaFieldsId::new(instruction.a))?;
            }
            PackedOpcode::Struct => {
                self.construct_struct(program, StructFieldsId::new(instruction.a))?;
            }
            PackedOpcode::StructCopy => {
                self.copy_struct(program, StructFieldsId::new(instruction.a))?;
            }
            PackedOpcode::UpdateGlobal
            | PackedOpcode::CopyGlobal
            | PackedOpcode::CopyGlobalUpdate
            | PackedOpcode::UpdateCapture => self.fused_update(program, instruction)?,
            PackedOpcode::GetIndexConstant => {
                self.get_index_constant(program, operand)?;
            }
            PackedOpcode::ReadIndex | PackedOpcode::ReadIndexConstant => {
                self.read_index(program, instruction)?;
            }
            PackedOpcode::GetIndex => {
                let (collection, index) = self.pop_pair()?;
                self.stack.push(
                    index_value(
                        &collection,
                        &index,
                        #[cfg(feature = "metrics")]
                        &self.metrics,
                    )
                    .map_err(|(kind, message)| self.error_at(kind, message))?,
                );
            }
            PackedOpcode::GetSlice => {
                self.get_slice(instruction.a != 0, instruction.b != 0, instruction.c != 0)?;
            }
            // Two numbers compute in place; anything else takes the owned arm below.
            PackedOpcode::Add if self.numeric_in_place(BinaryOperator::Add) => {}
            PackedOpcode::AddNum if self.numeric_in_place(BinaryOperator::AddNum) => {}
            PackedOpcode::Subtract if self.numeric_in_place(BinaryOperator::Subtract) => {}
            PackedOpcode::SubtractNum if self.numeric_in_place(BinaryOperator::SubtractNum) => {}
            PackedOpcode::Multiply if self.numeric_in_place(BinaryOperator::Multiply) => {}
            PackedOpcode::MultiplyNum if self.numeric_in_place(BinaryOperator::MultiplyNum) => {}
            PackedOpcode::Equal if self.numeric_in_place(BinaryOperator::Equal) => {}
            PackedOpcode::Greater if self.numeric_in_place(BinaryOperator::Greater) => {}
            PackedOpcode::GreaterNum if self.numeric_in_place(BinaryOperator::GreaterNum) => {}
            PackedOpcode::Less if self.numeric_in_place(BinaryOperator::Less) => {}
            PackedOpcode::LessNum if self.numeric_in_place(BinaryOperator::LessNum) => {}
            PackedOpcode::BitAnd if self.numeric_in_place(BinaryOperator::BitAnd) => {}
            PackedOpcode::BitOr if self.numeric_in_place(BinaryOperator::BitOr) => {}
            PackedOpcode::BitXor if self.numeric_in_place(BinaryOperator::BitXor) => {}
            PackedOpcode::Add => {
                let (left, right) = self.pop_pair()?;
                #[cfg(feature = "metrics")]
                self.record_add(&left, &right);
                self.stack.push(
                    add(left, right).map_err(|(kind, message)| self.error_at(kind, message))?,
                );
            }
            PackedOpcode::AddNum => {
                let (left, right) = self.pop_pair()?;
                self.stack.push(
                    add_num(left, right)
                        .map_err(|message| self.error_at(RuntimeErrorKind::Type, message))?,
                );
            }
            PackedOpcode::Subtract => {
                let (left, right) = self.pop_pair()?;
                #[cfg(feature = "metrics")]
                self.record_subtract(&left);
                self.stack.push(
                    subtract(left, right)
                        .map_err(|(kind, message)| self.error_at(kind, message))?,
                );
            }
            PackedOpcode::SubtractNum => self.binary(subtract_num)?,
            PackedOpcode::Multiply => self.binary(multiply)?,
            PackedOpcode::MultiplyNum => self.binary(multiply_num)?,
            PackedOpcode::Divide => self.binary(divide)?,
            PackedOpcode::DivideNum => self.binary(divide_num)?,
            PackedOpcode::Modulo => self.binary(modulo)?,
            PackedOpcode::ModuloNum => self.binary(modulo_num)?,
            PackedOpcode::BitAnd => {
                self.binary(|left, right| bitwise(left, right, |a, b| a & b))?;
            }
            PackedOpcode::BitOr => {
                self.binary(|left, right| bitwise(left, right, |a, b| a | b))?;
            }
            PackedOpcode::BitXor => {
                self.binary(|left, right| bitwise(left, right, |a, b| a ^ b))?;
            }
            PackedOpcode::ShiftLeft => {
                self.binary(|left, right| shift(left, right, i64::checked_shl))?;
            }
            PackedOpcode::ShiftRight => {
                self.binary(|left, right| shift(left, right, i64::checked_shr))?;
            }
            PackedOpcode::ListAppend => {
                let (list, value) = self.pop_pair()?;
                #[cfg(feature = "metrics")]
                self.record_list_append(&list);
                self.stack.push(
                    list_append(list, value)
                        .map_err(|message| self.error_at(RuntimeErrorKind::Type, message))?,
                );
            }
            PackedOpcode::ListPrepend => {
                let (value, list) = self.pop_pair()?;
                #[cfg(feature = "metrics")]
                match &list {
                    Value::List(values) => {
                        self.record_list_view_materialization(values);
                        self.record_collection_update(values.len(), values.is_uniquely_owned());
                    }
                    Value::Bytes(values) => {
                        self.record_collection_update(values.len(), Rc::strong_count(values) == 1);
                    }
                    _ => {}
                }
                self.stack.push(
                    list_prepend(value, list)
                        .map_err(|message| self.error_at(RuntimeErrorKind::Type, message))?,
                );
            }
            PackedOpcode::Negate => {
                let value = self.pop()?;
                self.stack.push(
                    negate(value)
                        .map_err(|message| self.error_at(RuntimeErrorKind::Type, message))?,
                );
            }
            PackedOpcode::Not => {
                let value = self.pop()?;
                self.stack.push(Value::Bool(!value.is_truthy()));
            }
            PackedOpcode::BitNot => {
                let value = self.pop()?;
                self.stack.push(
                    bit_not(&value)
                        .map_err(|message| self.error_at(RuntimeErrorKind::Type, message))?,
                );
            }
            PackedOpcode::Equal => {
                let (left, right) = self.pop_pair()?;
                self.stack
                    .push(Value::Bool(self.values_equal(&left, &right)));
            }
            PackedOpcode::Greater => self.compare(cmp::Ordering::Greater)?,
            PackedOpcode::GreaterNum => {
                self.numeric_compare(cmp::Ordering::Greater)?;
            }
            PackedOpcode::Less => self.compare(cmp::Ordering::Less)?,
            PackedOpcode::LessNum => self.numeric_compare(cmp::Ordering::Less)?,
            PackedOpcode::GuardGreater => self.guard_compare(cmp::Ordering::Greater)?,
            PackedOpcode::GuardLess => self.guard_compare(cmp::Ordering::Less)?,
            PackedOpcode::Jump => *ip = operand,
            PackedOpcode::JumpIfFalse => {
                if !self.peek()?.is_truthy() {
                    *ip = operand;
                }
            }
            // One arm keeps a single `binary_values` call site in this loop.
            PackedOpcode::LocalConstantBinary | PackedOpcode::ConstantBinary => {
                let Some(crate::Constant::Value(right)) =
                    chunk.constants.get(instruction.b as usize)
                else {
                    return Err(self.error_at(
                        RuntimeErrorKind::InvalidBytecode,
                        format!("operand constant {} does not exist", instruction.b),
                    ));
                };
                let operator = BinaryOperator::from_code(instruction.c & !MOVE_LOCAL_OPERAND)
                    .expect("validated binary operator");
                // Numbers compute where they are, without cloning either
                // operand or dispatching through the owned operations.
                if instruction.opcode == PackedOpcode::ConstantBinary {
                    if let Some(top) = self.stack.last_mut()
                        && let Some(value) = numeric_binary(operator, top, right)
                    {
                        *top = value;
                        return Ok(InstructionOutcome::Continue);
                    }
                } else if let Some(LocalSlot::Direct(left)) = self
                    .frames
                    .last()
                    .and_then(|frame| frame.locals.get(operand))
                    && let Some(value) = numeric_binary(operator, left, right)
                {
                    self.stack.push(value);
                    return Ok(InstructionOutcome::Continue);
                }
                let right = right.clone();
                let left = if instruction.opcode == PackedOpcode::ConstantBinary {
                    self.pop()?
                } else if instruction.c & MOVE_LOCAL_OPERAND == 0 {
                    self.local_value(operand)?
                } else {
                    self.take_local(operand)?
                };
                let value = self.binary_values(operator, left, right)?;
                self.stack.push(value);
            }
            PackedOpcode::JumpIfFalsePop => {
                if !self.pop()?.is_truthy() {
                    *ip = operand;
                }
            }
            PackedOpcode::JumpIfProvided => {
                if self
                    .frames
                    .last()
                    .is_some_and(|frame| frame.provided.is_provided(operand))
                {
                    *ip = instruction.b as usize;
                }
            }
            PackedOpcode::Call => self.call(program, operand, None)?,
            // One call site keeps `call_positional` inlined here: a second
            // caller changed this loop's code layout and slowed every call.
            PackedOpcode::CallPositional | PackedOpcode::CallGlobal => {
                // A proven call is marked in `c` for a global, `b` otherwise.
                let (count, proven) = if instruction.opcode == PackedOpcode::CallGlobal {
                    let count = instruction.b as usize;
                    let proven = instruction.c != 0;
                    if self.call_global(program, GlobalNameId::new(instruction.a), count, proven)? {
                        return Ok(InstructionOutcome::Continue);
                    }
                    (count, proven)
                } else {
                    (operand, instruction.b != 0)
                };
                self.call_positional(program, count, proven)?;
            }
            PackedOpcode::CallSpread => {
                let kinds =
                    self.pooled_call_arguments(program, CallArgumentsId::new(instruction.a))?;
                self.call_spread(program, kinds, None)?;
            }
            PackedOpcode::CallSelected => {
                self.call_selected(program, SelectedCallId::new(instruction.a), false)?;
            }
            PackedOpcode::PipelineCall => {
                let kinds =
                    self.pooled_call_arguments(program, CallArgumentsId::new(instruction.a))?;
                self.pipeline_call(program, kinds, None)?;
            }
            PackedOpcode::PipelineCallSelected => {
                self.call_selected(program, SelectedCallId::new(instruction.a), true)?;
            }
            PackedOpcode::Import => self.import(program, CallArgumentsId::new(instruction.a))?,
            PackedOpcode::Spawn => self.spawn(program)?,
            PackedOpcode::Fork => self.fork(program)?,
            PackedOpcode::Nursery => self.nursery(program, instruction.a != 0)?,
            PackedOpcode::Select => self.select(program, SelectCasesId::new(instruction.a))?,
            PackedOpcode::SelectApply => self.select_apply(program)?,
            PackedOpcode::TryMatch => self.try_match(
                program,
                MatchPatternId::new(instruction.a),
                instruction.b as usize,
                instruction.c as usize,
            )?,
            PackedOpcode::MatchCase => {
                if !self.match_case(
                    program,
                    MatchPatternId::new(instruction.a),
                    instruction.c as usize,
                )? {
                    *ip = instruction.b as usize;
                }
            }
            PackedOpcode::MatchLocals => {
                if !self.match_locals(
                    program,
                    MatchPatternId::new(instruction.a),
                    instruction.c as usize,
                )? {
                    *ip = instruction.b as usize;
                }
            }
            PackedOpcode::MatchFailure => {
                return Err(self.error_at(
                    RuntimeErrorKind::Match,
                    if instruction.a == 0 {
                        "destructuring pattern did not match".into()
                    } else {
                        "no case of this match matched the value".into()
                    },
                ));
            }
            PackedOpcode::CheckFailed => {
                let mut error = self.check_failed(chunk, instruction.a as usize);
                // A check is its match, a jump past this, and this: the part
                // that failed is found by the match's type.
                if let Some(detail) = (*ip)
                    .checked_sub(3)
                    .and_then(|at| chunk.code.get(at))
                    .filter(|matched| matched.opcode == PackedOpcode::MatchCase)
                    .and_then(|matched| program.match_pattern(MatchPatternId::new(matched.a)))
                    .and_then(|pattern| match pattern {
                        crate::MatchPattern::Constrained { constraint, .. } => {
                            self.stack.last().and_then(|value| {
                                value.resolve().ok().and_then(|value| {
                                    operations::first_mismatch(constraint, &value)
                                })
                            })
                        }
                        _ => None,
                    })
                {
                    error.message.push_str(": ");
                    error.message.push_str(&detail);
                }
                return Err(error);
            }
            PackedOpcode::CheckKinds => {
                let passes = match self.stack.last() {
                    Some(value @ Value::Binding { .. }) => value
                        .resolve()
                        .is_ok_and(|value| value.has_kind_in(instruction.a)),
                    Some(value) => value.has_kind_in(instruction.a),
                    None => false,
                };
                if !passes {
                    return Err(self.check_failed(chunk, instruction.b as usize));
                }
            }
            PackedOpcode::Throw => {
                let value = self.pop()?;
                return Err(self.thrown(value, self.owned_span(None)));
            }
            PackedOpcode::EnterScope => self.enter_scope()?,
            PackedOpcode::LeaveScope => {
                if !self.leave_scope_without_cleanup()?
                    && let Some(value) = self.leave_scope_with_cleanup()?
                {
                    self.stack.push(value);
                    return Ok(InstructionOutcome::Settled);
                }
            }
            PackedOpcode::Defer => self.defer(instruction.a)?,
            PackedOpcode::Recur => {
                let kinds =
                    self.pooled_call_arguments(program, CallArgumentsId::new(instruction.a))?;
                self.recur(program, kinds)?;
                #[cfg(feature = "native-hooks")]
                let _ = self.count_recur(chunk);
                #[cfg(all(feature = "threads", not(target_os = "none")))]
                self.check_attention()?;
                #[cfg(all(
                    feature = "concurrency",
                    not(all(feature = "threads", not(target_os = "none")))
                ))]
                self.yield_at_recur();
                *ip = 0;
            }
            PackedOpcode::RecurPositional => {
                self.recur_positional(program, operand)?;
                // Every parameter given, checked where the `recur` is: past
                // the entry checks, unless native code is ready to run.
                let target = if operand == chunk.arity {
                    chunk.recur_entry
                } else {
                    0
                };
                #[cfg(feature = "native-hooks")]
                let target = if self.count_recur(chunk) { 0 } else { target };
                #[cfg(all(feature = "threads", not(target_os = "none")))]
                self.check_attention()?;
                #[cfg(all(
                    feature = "concurrency",
                    not(all(feature = "threads", not(target_os = "none")))
                ))]
                self.yield_at_recur();
                *ip = target;
            }
            PackedOpcode::Return => {
                let value = self.pop()?;
                if let Err(value) = self.return_without_cleanup(value)
                    && let Some(value) = self.begin_return(value)?
                {
                    self.stack.push(value);
                    return Ok(InstructionOutcome::Settled);
                }
            }
        }
        Ok(InstructionOutcome::Continue)
    }

    /// Reads a global through the active closure's cached slot, resolving
    /// and caching the slot by name on its first read. With `call_global` as
    /// a second caller, `#[inline]` left it out of the dispatch loop, which
    /// slowed every `GetGlobal`.
    #[allow(clippy::inline_always)]
    #[inline(always)]
    fn global_value(&self, program: &Program, id: GlobalNameId) -> VmResult<Value> {
        let slot = self
            .frames
            .last()
            .and_then(|frame| frame.closure.global_slots.as_ref())
            .and_then(|slots| slots.get(id.index()))
            .map_or(UNRESOLVED_GLOBAL, crate::sync::Hint::get);
        if slot != UNRESOLVED_GLOBAL {
            // A module's top-level names are binding cells; read through an
            // initialized one and leave an uninitialized one to report.
            // Every variable is a cell, so a plain entry is a `val`.
            match self.globals.borrow().value(slot) {
                Value::Binding { cell, name } => {
                    // A task with its own view of the variables reads a
                    // variable through it; a `val` it reads as anyone does.
                    #[cfg(feature = "concurrency")]
                    if self.view.is_some()
                        && let Some(value) = self
                            .viewed_binding(cell, name)
                            .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))?
                    {
                        return Ok(value);
                    }
                    #[cfg(not(feature = "concurrency"))]
                    let _ = name;
                    let value = cell.borrow();
                    if !matches!(*value, Value::Uninitialized) {
                        return Ok(value.clone());
                    }
                }
                value => return Ok(value.clone()),
            }
        }
        self.global_value_by_name(program, id)
    }

    #[cold]
    #[inline(never)]
    fn global_value_by_name(&self, program: &Program, id: GlobalNameId) -> VmResult<Value> {
        let name = program
            .global_name(id)
            .expect("validated global name metadata");
        let globals = self.globals.borrow();
        let slot = globals.slot(name).ok_or_else(|| {
            self.error_at(RuntimeErrorKind::Name, format!("unknown name `{name}`"))
        })?;
        // Written only when it changes: forks on other threads read the
        // same cache, and a write each time would bounce its line between
        // them.
        if let Some(cached) = self
            .frames
            .last()
            .and_then(|frame| frame.closure.global_slots.as_ref())
            .and_then(|slots| slots.get(id.index()))
            && cached.get() != slot
        {
            cached.set(slot);
        }
        #[cfg(feature = "concurrency")]
        if let Some(view) = &self.view
            && let Some(value) = Self::viewed_value(view, &globals, slot)
        {
            return Ok(value);
        }
        globals
            .value(slot)
            .resolve_in(self)
            .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))
    }

    /// The slot cache for a closure created by the active frame, which shares
    /// that frame's program and global environment.
    fn shared_global_slots(&self, program: &Program) -> GlobalSlots {
        self.frames
            .last()
            .and_then(|frame| frame.closure.global_slots.clone())
            .unwrap_or_else(|| global_slots(program))
    }

    /// Applies a fused operator exactly as its standalone instruction would.
    #[inline]
    fn binary_values(
        &self,
        operator: BinaryOperator,
        left: Value,
        right: Value,
    ) -> VmResult<Value> {
        let fault = |(kind, message)| self.error_at(kind, message);
        let type_fault = |message| self.error_at(RuntimeErrorKind::Type, message);
        Ok(match operator {
            BinaryOperator::Add => {
                #[cfg(feature = "metrics")]
                self.record_add(&left, &right);
                add(left, right).map_err(fault)?
            }
            BinaryOperator::AddNum => add_num(left, right).map_err(type_fault)?,
            BinaryOperator::Subtract => {
                #[cfg(feature = "metrics")]
                self.record_subtract(&left);
                subtract(left, right).map_err(fault)?
            }
            BinaryOperator::SubtractNum => subtract_num(left, right).map_err(fault)?,
            BinaryOperator::Multiply => multiply(left, right).map_err(fault)?,
            BinaryOperator::MultiplyNum => multiply_num(left, right).map_err(fault)?,
            BinaryOperator::Divide => divide(left, right).map_err(fault)?,
            BinaryOperator::DivideNum => divide_num(left, right).map_err(fault)?,
            BinaryOperator::Modulo => modulo(left, right).map_err(fault)?,
            BinaryOperator::ModuloNum => modulo_num(left, right).map_err(fault)?,
            BinaryOperator::Equal => Value::Bool(self.values_equal(&left, &right)),
            BinaryOperator::Greater => {
                Value::Bool(self.compare_values(left, right, cmp::Ordering::Greater)?)
            }
            BinaryOperator::GreaterNum => {
                Value::Bool(self.numeric_compare_values(left, right, cmp::Ordering::Greater)?)
            }
            BinaryOperator::Less => {
                Value::Bool(self.compare_values(left, right, cmp::Ordering::Less)?)
            }
            BinaryOperator::LessNum => {
                Value::Bool(self.numeric_compare_values(left, right, cmp::Ordering::Less)?)
            }
            BinaryOperator::BitAnd => bitwise(left, right, |a, b| a & b).map_err(fault)?,
            BinaryOperator::BitOr => bitwise(left, right, |a, b| a | b).map_err(fault)?,
            BinaryOperator::BitXor => bitwise(left, right, |a, b| a ^ b).map_err(fault)?,
            BinaryOperator::ShiftLeft => shift(left, right, i64::checked_shl).map_err(fault)?,
            BinaryOperator::ShiftRight => shift(left, right, i64::checked_shr).map_err(fault)?,
        })
    }

    #[cfg(feature = "metrics")]
    fn record_add(&self, left: &Value, right: &Value) {
        match (left, right) {
            (Value::List(left), Value::List(right)) => {
                self.record_list_view_materialization(left);
                self.record_collection_update(left.len() + right.len(), left.is_uniquely_owned());
            }
            (Value::Map(left), Value::Map(right)) => {
                self.record_collection_update(left.len() + right.len(), left.is_uniquely_owned());
            }
            (Value::Bytes(left), Value::Bytes(right)) => {
                self.record_collection_update(
                    left.len() + right.len(),
                    Rc::strong_count(left) == 1,
                );
            }
            (Value::Str(left), _) => {
                self.record_collection_update(left.len(), left.is_uniquely_owned());
            }
            _ => {}
        }
    }

    #[cfg(feature = "metrics")]
    fn record_subtract(&self, left: &Value) {
        if let Value::Map(entries) = left {
            self.record_collection_update(entries.len(), entries.is_uniquely_owned());
        }
    }

    #[cfg(feature = "metrics")]
    fn record_list_append(&self, list: &Value) {
        match list {
            Value::List(values) => {
                self.record_list_view_materialization(values);
                self.record_collection_update(values.len(), values.is_uniquely_owned());
            }
            Value::Bytes(values) => {
                self.record_collection_update(values.len(), Rc::strong_count(values) == 1);
            }
            _ => {}
        }
    }

    #[cfg(feature = "metrics")]
    fn record_copy(&self, value: &Value) {
        match value {
            Value::Map(value) => {
                self.record_collection_update(value.len(), value.is_uniquely_owned());
            }
            Value::Struct(value) => {
                self.record_collection_update(value.values.len(), Rc::strong_count(value) == 1);
            }
            _ => {}
        }
    }

    fn pooled_call_arguments<'a>(
        &self,
        program: &'a Program,
        id: CallArgumentsId,
    ) -> VmResult<&'a [CallArgumentKind]> {
        program.call_arguments(id).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call metadata does not exist".into(),
            )
        })
    }

    #[inline(never)]
    fn call_selected(
        &mut self,
        program: &Program,
        id: SelectedCallId,
        pipeline: bool,
    ) -> VmResult<()> {
        let (kinds, identity) = program.selected_call(id).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "selected call metadata does not exist".into(),
            )
        })?;
        let kinds = self.pooled_call_arguments(program, kinds)?;
        let identity = program.callable_identity(identity).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "selected callable identity does not exist".into(),
            )
        })?;
        if pipeline {
            self.pipeline_call(program, kinds, Some(identity))
        } else {
            self.call_spread(program, kinds, Some(identity))
        }
    }

    #[inline(never)]
    fn interpolate(&mut self, program: &Program, id: InterpolationId) -> VmResult<()> {
        let parts = program.interpolation(id).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "interpolation metadata does not exist".into(),
            )
        })?;
        let values = self.pop_values(parts.len().saturating_sub(1))?;
        let mut output = String::new();
        for (index, text) in parts.iter().enumerate() {
            output.push_str(text);
            if let Some(value) = values.get(index) {
                output.push_str(&value.to_string());
            }
        }
        self.stack.push(Value::string(output));
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn define_global(&mut self, program: &Program, id: GlobalNameId) -> VmResult<()> {
        let name = program
            .global_name(id)
            .expect("validated global name metadata");
        let value = self.pop_unresolved()?;
        if self.imported_globals.remove(name) {
            self.warning(format!(
                "local binding `{name}` shadows an imported binding"
            ));
        }
        if !self
            .globals
            .borrow()
            .get(name)
            .is_some_and(|binding| binding.replace_binding(value.clone()))
        {
            self.globals.borrow_mut().insert(name.into(), value);
        }
        #[cfg(feature = "concurrency")]
        self.register_defined_variable(program, name);
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn set_global(&mut self, program: &Program, id: GlobalNameId) -> VmResult<()> {
        let name = program
            .global_name(id)
            .expect("validated global name metadata");
        if !self.globals.borrow().contains_key(name) {
            return Err(self.error_at(RuntimeErrorKind::Name, format!("unknown name `{name}`")));
        }
        let value = self.pop()?;
        #[cfg(feature = "concurrency")]
        let Some(value) = self.set_viewed_global(name, value)? else {
            return Ok(());
        };
        if !self
            .globals
            .borrow()
            .get(name)
            .is_some_and(|binding| binding.replace_binding(value.clone()))
        {
            self.globals.borrow_mut().insert(name.into(), value);
        }
        Ok(())
    }

    #[cold]
    #[inline(never)]
    /// The error of a failed annotation check of the value on the stack.
    /// The message constant at `index` is the expected type, a NUL, and the
    /// place the check guards; the error reads `expected T, got U: place`.
    fn check_failed(
        &self,
        chunk: &crate::bytecode::CompiledChunk,
        index: usize,
    ) -> crate::vm::RuntimeError {
        let Some(crate::Constant::Value(Value::Str(message))) = chunk.constants.get(index) else {
            return self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "check message constant is missing".into(),
            );
        };
        let (expected, place) = message.split_once('\0').unwrap_or((message.as_ref(), ""));
        let actual = match self.stack.last().map(Value::resolve) {
            Some(Ok(Value::Enum(value))) => value.name.to_string(),
            Some(Ok(value)) => value.type_name().into(),
            _ => "nothing".into(),
        };
        let mut text = alloc::format!("expected {expected}, got {actual}");
        if !place.is_empty() {
            text.push_str(": ");
            text.push_str(place);
        }
        self.error_at(RuntimeErrorKind::AnnotationMismatch, text)
    }

    fn combine_overloads(&mut self) -> VmResult<()> {
        let existing = self.pop_unresolved()?;
        let new = self.pop_unresolved()?;
        let mut overloads = match existing {
            Value::Overloads(overloads) => overloads.as_ref().clone(),
            value if self.callable_signature(&value).is_some() => vec![value],
            _ => {
                return Err(self.error_at(
                    RuntimeErrorKind::InvalidBytecode,
                    "overload combination requires callable values".into(),
                ));
            }
        };
        match new {
            Value::Overloads(values) => overloads.extend(values.iter().cloned()),
            value if self.callable_signature(&value).is_some() => overloads.push(value),
            _ => {
                return Err(self.error_at(
                    RuntimeErrorKind::InvalidBytecode,
                    "overload combination requires callable values".into(),
                ));
            }
        }
        self.stack.push(Value::Overloads(Rc::new(overloads)));
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn define_map_globals(&mut self) -> VmResult<()> {
        let value = self.pop_unresolved()?;
        let Value::Map(entries) = value else {
            return Err(self.error_at(
                RuntimeErrorKind::Type,
                format!("{{*}} binding expects a map, got {}", value.type_name()),
            ));
        };
        for (key, value) in entries.iter() {
            let Value::Str(name) = key else {
                return Err(self.error_at(
                    RuntimeErrorKind::Type,
                    "{*} binding requires string map keys".into(),
                ));
            };
            let name = name.to_string();
            let existing = self.globals.borrow().get(&name).cloned();
            let Some(existing) = existing else {
                self.globals
                    .borrow_mut()
                    .insert(name.clone(), value.clone());
                self.imported_globals.insert(name);
                continue;
            };
            if existing.is_uninitialized_binding() {
                existing.replace_binding(value.clone());
                self.imported_globals.insert(name);
            } else {
                self.warning(format!(
                    "imported binding `{name}` is shadowed by a local binding"
                ));
            }
        }
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn record_module_tag(
        &mut self,
        declaration: usize,
        tag: usize,
        arguments: usize,
    ) -> VmResult<()> {
        let arguments = self.pop_values(arguments)?;
        if self
            .module_metadata
            .get(declaration)
            .is_none_or(|declaration| declaration.tags.get(tag).is_none())
        {
            return Err(self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "module tag metadata does not exist".into(),
            ));
        }
        self.module_metadata[declaration].tags[tag].arguments = arguments;
        Ok(())
    }

    #[inline(never)]
    fn make_closure(
        &mut self,
        program: &Program,
        chunk: usize,
        captures: CaptureListId,
    ) -> VmResult<()> {
        program.chunk(chunk).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                format!("function chunk {chunk} does not exist"),
            )
        })?;
        let capture_sources = program
            .capture_list(captures)
            .expect("validated capture metadata");
        let captures = capture_sources
            .iter()
            .map(|capture| match capture {
                Capture::Local(slot) => self.promote_local(*slot),
                Capture::Capture(slot) => self
                    .frames
                    .last()
                    .and_then(|frame| frame.closure.captures.get(*slot))
                    .cloned()
                    .ok_or_else(|| {
                        self.error_at(
                            RuntimeErrorKind::InvalidBytecode,
                            format!("capture {slot} does not exist"),
                        )
                    }),
            })
            .collect::<VmResult<Vec<_>>>()?;
        self.stack
            .push(Value::Closure(crate::sync::Code::new(Closure {
                chunk,
                captures,
                program: self.active_program()?,
                globals: self.globals.clone(),
                global_slots: Some(self.shared_global_slots(program)),
                #[cfg(feature = "concurrency")]
                capture_sources: capture_sources.to_vec(),
                #[cfg(feature = "concurrency")]
                domain: self.domain(),
            })));
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn struct_schema(&mut self, program: &Program, id: SchemaFieldsId) -> VmResult<()> {
        let fields = program
            .schema_fields(id)
            .expect("validated schema field metadata");
        let default_count = fields.iter().filter(|field| field.has_default).count();
        let defaults = self.pop_values(default_count)?;
        let mut defaults = defaults.into_iter();
        let mut names = Vec::with_capacity(fields.len());
        let mut schema_fields = Vec::with_capacity(fields.len());
        for field in fields {
            if names.contains(&field.name) {
                return Err(self.error_at(
                    RuntimeErrorKind::InvalidBytecode,
                    format!("duplicate struct schema field '{}'", field.name),
                ));
            }
            names.push(field.name.clone());
            schema_fields.push(crate::StructField {
                check: field
                    .check
                    .as_ref()
                    .map(|(kinds, expected)| (*kinds, expected.as_str().into())),
                name: field.name.clone().into(),
                default: field.has_default.then(|| {
                    defaults
                        .next()
                        .expect("default count was derived from field metadata")
                }),
            });
        }
        self.stack
            .push(Value::StructSchema(Rc::new(crate::StructSchema {
                fields: schema_fields,
                builtin: None,
                declared_at: self.active_span().cloned(),
            })));
        Ok(())
    }

    #[inline(never)]
    fn construct_map(&mut self, count: usize) -> VmResult<()> {
        let values = self.pop_values(count.saturating_mul(2))?;
        let mut entries = Vec::with_capacity(count);
        for pair in values.chunks_exact(2) {
            if !is_map_key(&pair[0]) {
                return Err(self.error_at(RuntimeErrorKind::Type, map_key_error(&pair[0])));
            }
            entries.push((pair[0].clone(), pair[1].clone()));
        }
        #[cfg(feature = "metrics")]
        self.record_collection_construction(entries.len());
        let map = Map::from_literal(entries).map_err(|key| {
            let key = match key {
                Value::Str(name) => format!("\"{name}\""),
                key => key.to_string(),
            };
            self.error_at(
                RuntimeErrorKind::Type,
                format!("map literal repeats key {key}"),
            )
        })?;
        self.stack.push(Value::Map(map));
        Ok(())
    }

    #[inline(never)]
    fn construct_struct(&mut self, program: &Program, id: StructFieldsId) -> VmResult<()> {
        let fields = program
            .struct_fields(id)
            .expect("validated struct field metadata");
        let values = self.pop_values(fields.len())?;
        let schema = self.pop()?;
        #[cfg(feature = "metrics")]
        self.record_collection_construction(values.len());
        self.stack.push(
            construct_struct(schema, fields, &values)
                .map_err(|(kind, message)| self.error_at(kind, message))?,
        );
        Ok(())
    }

    #[inline(never)]
    fn copy_struct(&mut self, program: &Program, id: StructFieldsId) -> VmResult<()> {
        let fields = program
            .struct_fields(id)
            .expect("validated struct field metadata");
        let replacements = self.pop_values(fields.len())?;
        let value = self.pop()?;
        #[cfg(feature = "metrics")]
        self.record_copy(&value);
        self.stack.push(
            copy_value(value, fields, &replacements)
                .map_err(|(kind, message)| self.error_at(kind, message))?,
        );
        Ok(())
    }

    #[inline(never)]
    fn get_slice(&mut self, has_start: bool, has_end: bool, has_step: bool) -> VmResult<()> {
        let count = usize::from(has_start) + usize::from(has_end) + usize::from(has_step);
        let mut values = self.pop_values(count + 1)?.into_iter();
        let collection = values
            .next()
            .expect("slice operation includes a collection");
        #[cfg(feature = "metrics")]
        self.record_collection_slice();
        let start = has_start.then(|| values.next().expect("slice start is present"));
        let end = has_end.then(|| values.next().expect("slice end is present"));
        let step = has_step.then(|| values.next().expect("slice step is present"));
        self.stack.push(
            slice_value(collection, start.as_ref(), end.as_ref(), step.as_ref())
                .map_err(|message| self.error_at(RuntimeErrorKind::Type, message))?,
        );
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn spawn(&mut self, program: &Program) -> VmResult<()> {
        #[cfg(feature = "concurrency")]
        return self.start_task(program, false);
        #[cfg(not(feature = "concurrency"))]
        {
            let _ = program;
            Err(self.runtime_capability_error("spawn"))
        }
    }

    #[cold]
    #[inline(never)]
    fn fork(&mut self, program: &Program) -> VmResult<()> {
        #[cfg(feature = "concurrency")]
        return self.start_task(program, true);
        #[cfg(not(feature = "concurrency"))]
        {
            let _ = program;
            Err(self.runtime_capability_error("fork"))
        }
    }

    #[cold]
    #[inline(never)]
    fn nursery(&mut self, program: &Program, has_limit: bool) -> VmResult<()> {
        #[cfg(feature = "concurrency")]
        return self.run_nursery(program, has_limit);
        #[cfg(not(feature = "concurrency"))]
        {
            let _ = (program, has_limit);
            Err(self.runtime_capability_error("nursery"))
        }
    }

    /// Leaves a scope whose deferred actions must run before execution
    /// continues in this frame. `leave_scope_without_cleanup` has already
    /// checked the frame and scope depth.
    #[cold]
    #[inline(never)]
    fn leave_scope_with_cleanup(&mut self) -> VmResult<Option<Value>> {
        self.queue_leave_scope();
        self.drive_cleanup()
    }

    /// Queues the cleanup of the active frame's innermost scope, as
    /// [`Self::leave_scope_with_cleanup`] runs it.
    fn queue_leave_scope(&mut self) {
        let frame = self.frames.last_mut().expect("frame was checked");
        frame.scope_depth -= 1;
        let actions = frame.scopes.pop().unwrap_or_default();
        // Leaving a scope while cleanup is in progress resumes this
        // frame once the scope's own actions have run.
        if !self.cleanup.is_empty() {
            self.cleanup.push(Cleanup::Resume);
        }
        self.cleanup.push(Cleanup::Actions {
            actions,
            success: true,
            frame_depth: self.frames.len() - 1,
        });
    }

    #[inline(never)]
    fn defer(&mut self, mode: u32) -> VmResult<()> {
        let mode = match mode {
            0 => DeferMode::Always,
            1 => DeferMode::Success,
            2 => DeferMode::Error,
            _ => {
                return Err(self.error_at(
                    RuntimeErrorKind::InvalidBytecode,
                    "packed instruction references missing defer mode".into(),
                ));
            }
        };
        let action = self.pop()?;
        if !matches!(
            action,
            Value::Closure(_) | Value::Native(_) | Value::DeclaredNative { .. } | Value::Builtin(_)
        ) {
            return Err(self.error_at(
                RuntimeErrorKind::Type,
                "defer expects a callable action".into(),
            ));
        }
        let Some(frame) = self.frames.last_mut() else {
            return Err(self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "no active call frame".into(),
            ));
        };
        if frame.scope_depth == 0 {
            return Err(self.error_at(RuntimeErrorKind::InvalidBytecode, "no active scope".into()));
        }
        let materialized_depth = frame.scopes.is_empty().then_some(frame.scope_depth);
        if let Some(depth) = materialized_depth {
            frame.scopes.resize_with(depth as usize, Vec::new);
        }
        let scope = frame.scopes.last_mut().expect("scope depth was checked");
        scope.push(Deferred { action, mode });
        if let Some(depth) = materialized_depth {
            self.record_defer_scope_stack(depth as usize);
        }
        Ok(())
    }

    fn enter_scope(&mut self) -> VmResult<()> {
        if self.frames.is_empty() {
            return Err(self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "no active call frame".into(),
            ));
        }
        if self
            .frames
            .last()
            .is_some_and(|frame| frame.scope_depth == u32::MAX)
        {
            return Err(self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "scope nesting is too deep".into(),
            ));
        }
        let frame = self.frames.last_mut().expect("frame was checked");
        frame.scope_depth += 1;
        if !frame.scopes.is_empty() {
            frame.scopes.push(Vec::new());
        }
        Ok(())
    }

    /// Exits a scope directly only when it has no deferred work and cannot
    /// resume a cleanup action. All other exits retain the cleanup dispatcher.
    fn leave_scope_without_cleanup(&mut self) -> VmResult<bool> {
        let Some(frame) = self.frames.last_mut() else {
            return Err(self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "no active call frame".into(),
            ));
        };
        if frame.scope_depth <= 1 {
            return Err(self.error_at(RuntimeErrorKind::InvalidBytecode, "no active scope".into()));
        }
        if frame.cleanup_action || !frame.scopes.is_empty() {
            return Ok(false);
        }
        frame.scope_depth -= 1;
        Ok(true)
    }

    /// Matches the value under `operands` in place, leaving it on the stack.
    /// A match pushes the pattern's bindings above it; a failure pushes
    /// nothing.
    fn match_case(
        &mut self,
        program: &Program,
        pattern: MatchPatternId,
        operands: usize,
    ) -> VmResult<bool> {
        let pattern = program
            .match_pattern(pattern)
            .expect("validated match pattern metadata");
        let operands = self.pop_values(operands)?;
        let value = self.pop()?;
        let start = self.stack.len();
        let mut list_views_created = 0;
        #[cfg(feature = "concurrency")]
        let view = self.view.as_deref();
        #[cfg(not(feature = "concurrency"))]
        let view = None;
        let matched = matches_pattern(
            pattern,
            &value,
            &operands,
            &mut self.stack,
            &mut list_views_created,
            &|cell, name| read_binding(view, cell, name),
        );
        #[cfg(feature = "metrics")]
        {
            self.metrics.borrow_mut().list_views_created += list_views_created;
        }
        let matched = matched.map_err(|(kind, message)| self.error_at(kind, message))?;
        if !matched {
            self.stack.truncate(start);
        }
        // Bindings are few, so shifting them up past the value is cheap.
        self.stack.insert(start, value);
        Ok(matched)
    }

    /// Matches a list pattern's items against the active frame's first
    /// locals, as `match_case` would against a list of them, without
    /// building that list.
    fn match_locals(
        &mut self,
        program: &Program,
        pattern: MatchPatternId,
        operands: usize,
    ) -> VmResult<bool> {
        let Some(crate::MatchPattern::List { items, .. }) = program.match_pattern(pattern) else {
            unreachable!("validated local match pattern");
        };
        let operands = if operands == 0 {
            Vec::new()
        } else {
            self.pop_values(operands)?
        };
        let start = self.stack.len();
        let locals = &self.frames.last().expect("active frame was checked").locals;
        let mut list_views_created = 0;
        #[cfg(feature = "concurrency")]
        let view = self.view.as_deref();
        #[cfg(not(feature = "concurrency"))]
        let view = None;
        let mut matched = Ok(true);
        for (item, local) in items.iter().zip(locals) {
            let result = match local {
                LocalSlot::Direct(value) => matches_pattern(
                    item,
                    value,
                    &operands,
                    &mut self.stack,
                    &mut list_views_created,
                    &|cell, name| read_binding(view, cell, name),
                ),
                LocalSlot::Captured(cell) => matches_pattern(
                    item,
                    &cell.borrow(),
                    &operands,
                    &mut self.stack,
                    &mut list_views_created,
                    &|cell, name| read_binding(view, cell, name),
                ),
            };
            if !matches!(result, Ok(true)) {
                matched = result;
                break;
            }
        }
        #[cfg(feature = "metrics")]
        {
            self.metrics.borrow_mut().list_views_created += list_views_created;
        }
        let matched = matched.map_err(|(kind, message)| self.error_at(kind, message))?;
        if !matched {
            self.stack.truncate(start);
        }
        Ok(matched)
    }

    fn try_match(
        &mut self,
        program: &Program,
        pattern: MatchPatternId,
        bindings: usize,
        operands: usize,
    ) -> VmResult<()> {
        let pattern = program
            .match_pattern(pattern)
            .expect("validated match pattern metadata");
        let operands = self.pop_values(operands)?;
        let value = self.pop()?;
        // Bindings go straight onto the operand stack, where they belong.
        let start = self.stack.len();
        let mut list_views_created = 0;
        #[cfg(feature = "concurrency")]
        let view = self.view.as_deref();
        #[cfg(not(feature = "concurrency"))]
        let view = None;
        let matched = matches_pattern(
            pattern,
            &value,
            &operands,
            &mut self.stack,
            &mut list_views_created,
            &|cell, name| read_binding(view, cell, name),
        )
        .map_err(|(kind, message)| self.error_at(kind, message))?;
        #[cfg(feature = "metrics")]
        {
            self.metrics.borrow_mut().list_views_created += list_views_created;
        }
        if matched && self.stack.len() - start != bindings {
            return Err(self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "match pattern binding count is invalid".into(),
            ));
        }
        if !matched {
            self.stack.truncate(start);
            self.stack.extend((0..bindings).map(|_| Value::Nil));
        }
        self.stack.push(Value::Bool(matched));
        Ok(())
    }

    pub(in crate::vm) fn push_frame(&mut self, frame: Frame) {
        // Calls rarely cross global environments; skip the reference-count
        // round trip when they do not.
        if !crate::sync::Code::ptr_eq(&self.globals, frame.globals()) {
            self.globals = frame.globals().clone();
        }
        self.frames.push(frame);
        self.frames_changed();
    }

    pub(in crate::vm) fn pop_frame(&mut self) -> Option<Frame> {
        let frame = self.frames.pop();
        self.frames_changed();
        if let Some(active) = self.frames.last()
            && !crate::sync::Code::ptr_eq(&self.globals, active.globals())
        {
            self.globals = active.globals().clone();
        }
        frame
    }

    /// Whether a fork's turn is over on a build that runs forks
    /// cooperatively. Code outside forks never yields: tasks there suspend
    /// only where the language says, and may rely on running uninterrupted
    /// between. A fork's writes stay its own, so stopping it anywhere is
    /// invisible but for timing.
    #[cfg(all(
        feature = "concurrency",
        not(all(feature = "threads", not(target_os = "none")))
    ))]
    #[inline]
    fn fork_turn_over(&mut self) -> bool {
        if self.domain == 0 {
            return false;
        }
        self.fork_turn -= 1;
        if self.fork_turn > 0 {
            return false;
        }
        self.fork_turn = FORK_TURN;
        true
    }

    /// At a `recur`, which loops within one frame, ends the fork's turn
    /// from the top of its function.
    #[cfg(all(
        feature = "concurrency",
        not(all(feature = "threads", not(target_os = "none")))
    ))]
    #[inline]
    fn yield_at_recur(&mut self) {
        if self.fork_turn_over() {
            if let Some(frame) = self.frames.last_mut() {
                frame.ip = 0;
            }
            self.frames_changed();
            self.suspension = Some(Suspension::Yield);
        }
    }

    /// Invalidates the dispatch loop's cached frame code.
    #[inline]
    pub(in crate::vm) fn frames_changed(&mut self) {
        self.frame_epoch = self.frame_epoch.wrapping_add(1);
    }

    fn take_frame_locals(
        &mut self,
        arguments: Vec<Value>,
        local_count: usize,
    ) -> (Vec<LocalSlot>, bool) {
        let reused = !self.local_slot_pool.is_empty();
        let mut locals = self.local_slot_pool.pop().unwrap_or_default();
        locals.clear();
        locals.extend(arguments.into_iter().map(LocalSlot::Direct));
        locals.resize_with(local_count, || LocalSlot::Direct(Value::Nil));
        (locals, reused)
    }

    /// A frame's locals for those native code left, in a vector from the
    /// pool, as an interpreted call takes one: a frame's return gives its
    /// vector back, so one native code made would grow the pool.
    #[cfg(feature = "native-hooks")]
    fn native_frame_locals(&mut self, locals: Vec<crate::tiering::NativeLocal>) -> Vec<LocalSlot> {
        let mut slots = self.local_slot_pool.pop().unwrap_or_default();
        slots.clear();
        slots.extend(locals.into_iter().map(LocalSlot::from_native));
        slots
    }

    pub(in crate::vm) fn recycle_frame_locals(&mut self, mut locals: Vec<LocalSlot>) {
        locals.clear();
        self.local_slot_pool.push(locals);
    }

    fn get_index_constant(&mut self, program: &Program, constant: usize) -> VmResult<()> {
        let collection = self.pop()?;
        let chunk = self.current_chunk(program)?;
        let Some(crate::Constant::Value(key)) = chunk.constants.get(constant) else {
            return Err(self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                format!("index constant {constant} does not exist"),
            ));
        };
        let hint = chunk.index_hints.get(constant);
        if let Value::Map(map) = &collection {
            #[cfg(feature = "metrics")]
            {
                self.metrics.borrow_mut().collection_lookups += 1;
            }
            let value = hint
                .map_or_else(|| map.get(key), |hint| map.get_hinted(key, hint))
                .map_or(Value::Nil, Value::read_out);
            self.stack.push(value);
            return Ok(());
        }
        let value = index_value(
            &collection,
            key,
            #[cfg(feature = "metrics")]
            &self.metrics,
        )
        .map_err(|(kind, message)| self.error_at(kind, message))?;
        self.stack.push(value);
        Ok(())
    }

    fn current_chunk<'a>(
        &self,
        program: &'a Program,
    ) -> VmResult<&'a crate::bytecode::CompiledChunk> {
        let chunk = self
            .frames
            .last()
            .map(|frame| frame.closure.chunk)
            .ok_or_else(|| {
                self.error(
                    RuntimeErrorKind::InvalidBytecode,
                    "no active call frame".into(),
                    None,
                )
            })?;
        program.chunk(chunk).ok_or_else(|| {
            self.error(
                RuntimeErrorKind::InvalidBytecode,
                "active chunk does not exist".into(),
                None,
            )
        })
    }

    fn active_program(&self) -> VmResult<crate::sync::Code<Program>> {
        self.frames
            .last()
            .map(|frame| frame.program().clone())
            .ok_or_else(|| {
                self.error(
                    RuntimeErrorKind::InvalidBytecode,
                    "no active call frame".into(),
                    None,
                )
            })
    }

    #[allow(clippy::too_many_lines)]
    fn call(
        &mut self,
        program: &Program,
        count: usize,
        provided: Option<Vec<bool>>,
    ) -> VmResult<()> {
        let required = count.checked_add(1).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call argument count is too large".into(),
            )
        })?;
        let base = self.stack.len().checked_sub(required).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call has too few stack values".into(),
            )
        })?;
        let callee = self.stack[base]
            .resolve_in(self)
            .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))?;
        match callee {
            Value::Closure(closure) => {
                let frame_program = &closure.program;
                let chunk = frame_program.chunk(closure.chunk).ok_or_else(|| {
                    self.error_at(
                        RuntimeErrorKind::InvalidBytecode,
                        "closure references missing chunk".into(),
                    )
                })?;
                if chunk.arity != count {
                    return Err(self.error_at(
                        RuntimeErrorKind::Arity,
                        format!(
                            "`{}` expects {} arguments, got {count}",
                            chunk.name, chunk.arity
                        ),
                    ));
                }
                if chunk.locals < chunk.arity {
                    return Err(self.error_at(
                        RuntimeErrorKind::InvalidBytecode,
                        format!(
                            "function `{}` has {} local slots for {} parameters",
                            chunk.name, chunk.locals, chunk.arity
                        ),
                    ));
                }
                self.record_closure_argument_vector();
                let locals = self.stack[base + 1..]
                    .iter()
                    .map(|value| {
                        value
                            .resolve_in(self)
                            .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))
                    })
                    .collect::<VmResult<Vec<_>>>()?;
                let argument_count = locals.len();
                let (locals, reused) = self.take_frame_locals(locals, chunk.locals);
                self.record_frame_locals(locals.capacity(), argument_count, reused);
                #[cfg(feature = "metrics")]
                self.record_frame(chunk.locals);
                #[cfg(feature = "concurrency")]
                if closure.domain != self.domain && self.refuses_fork_call(&closure) {
                    return Err(self.fork_call_error(&closure));
                }
                self.push_frame(Frame {
                    closure,
                    call_span: self.frame_call_span(),
                    ip: 0,
                    stack_base: base,
                    locals,
                    provided: self.frame_provided(provided),
                    scope_depth: 1,
                    scopes: Vec::new(),
                    cleanup_action: false,
                    cleanup_recovers: false,
                    cleanup_owner_depth: None,
                });
            }
            Value::Native(function) => self.call_native_at(base, &function, None)?,
            Value::DeclaredNative {
                function,
                declaration,
                ..
            } => self.call_native_at(base, &function, Some(&declaration.resources))?,
            Value::Builtin(builtin) => {
                let arguments = self.stack[base + 1..]
                    .iter()
                    .map(|value| {
                        value
                            .resolve_in(self)
                            .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))
                    })
                    .collect::<VmResult<Vec<_>>>()?;
                let result =
                    self.call_builtin(builtin, program, &arguments, self.owned_span(None))?;
                self.stack.truncate(base);
                self.stack.push(result);
            }
            Value::Overloads(overloads) => {
                let positional = self.stack[base + 1..]
                    .iter()
                    .map(|value| {
                        value
                            .resolve_in(self)
                            .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))
                    })
                    .collect::<VmResult<Vec<_>>>()?;
                let (callee, arguments, provided) =
                    self.bind_overload_arguments(program, &overloads, &positional, &[])?;
                self.stack.truncate(base);
                self.stack.push(callee);
                self.stack.extend(arguments);
                let count = self.stack.len() - base - 1;
                return self.call(program, count, Some(provided));
            }
            value => {
                return Err(self.error_at(
                    RuntimeErrorKind::InvalidCall,
                    format!("cannot call {}", value.type_name()),
                ));
            }
        }
        Ok(())
    }

    /// Calls a native with the arguments above `base` on the operand stack,
    /// then replaces the callee and arguments with its result. The natives
    /// read the arguments where they lie rather than from a copy.
    fn call_native_at(
        &mut self,
        base: usize,
        function: &NativeFunction,
        resource_signature: Option<&ForeignResourceSignature>,
    ) -> VmResult<()> {
        // The arguments are consumed, so a binding can be resolved in place.
        for index in base + 1..self.stack.len() {
            if matches!(self.stack[index], Value::Binding { .. }) {
                self.stack[index] = self.stack[index]
                    .resolve_in(self)
                    .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))?;
            }
        }
        // Invoking a native never touches the operand stack, so it is set
        // aside for the call rather than borrowed across `&mut self`.
        let stack = mem::take(&mut self.stack);
        let result = self.invoke_native(function, &stack[base + 1..], resource_signature, None);
        self.stack = stack;
        let result = result?;
        self.stack.truncate(base);
        self.stack.push(result);
        Ok(())
    }

    #[cfg(feature = "concurrency")]
    #[allow(clippy::needless_pass_by_value)]
    fn module_closure_vm(
        &self,
        program: crate::sync::Code<Program>,
        closure: crate::sync::Code<Closure>,
        arguments: Vec<Value>,
        provided: Option<Vec<bool>>,
        span: Option<SourceSpan>,
        options: ClosureCallOptions,
    ) -> VmResult<Vm> {
        let chunk = program.chunk(closure.chunk).ok_or_else(|| {
            self.error(
                RuntimeErrorKind::InvalidBytecode,
                "closure references missing chunk".into(),
                span.clone(),
            )
        })?;
        if chunk.arity != arguments.len() {
            return Err(self.error(
                RuntimeErrorKind::Arity,
                format!(
                    "`{}` expects {} arguments, got {}",
                    chunk.name,
                    chunk.arity,
                    arguments.len()
                ),
                span,
            ));
        }
        Ok(Self::closure_vm(
            self.inherited(),
            closure,
            arguments,
            provided,
            span,
            options,
        ))
    }

    /// What a task's VM takes from this one, which starts it.
    #[cfg(feature = "concurrency")]
    fn inherited(&self) -> Inherited {
        Inherited {
            host: self.host.clone(),
            progress: self.progress.clone(),
            view: self.view.clone(),
            domain: self.domain,
            #[cfg(all(feature = "threads", not(target_os = "none")))]
            cancel: self.cancel.clone(),
            #[cfg(all(feature = "threads", not(target_os = "none")))]
            attention: self.attention.clone(),
            variables: self.variables.clone(),
            native_resources: self.native_resources.clone(),
            #[cfg(feature = "metrics")]
            metrics: self.metrics.clone(),
            #[cfg(feature = "metrics")]
            profile: self.profile.clone(),
        }
    }

    /// A VM about to call `closure`, whose chunk exists and takes
    /// `arguments`: every field is either `inherited` or starts empty, so a
    /// new field must be one or the other, here, for tasks and islands
    /// alike.
    #[cfg(feature = "concurrency")]
    fn closure_vm(
        inherited: Inherited,
        closure: crate::sync::Code<Closure>,
        arguments: Vec<Value>,
        provided: Option<Vec<bool>>,
        span: Option<SourceSpan>,
        options: ClosureCallOptions,
    ) -> Vm {
        let Inherited {
            host,
            progress,
            view,
            domain,
            #[cfg(all(feature = "threads", not(target_os = "none")))]
            cancel,
            #[cfg(all(feature = "threads", not(target_os = "none")))]
            attention,
            variables,
            native_resources,
            #[cfg(feature = "metrics")]
            metrics,
            #[cfg(feature = "metrics")]
            profile,
        } = inherited;
        let program = closure.program.clone();
        let locals_count = program
            .chunk(closure.chunk)
            .expect("the closure's chunk was checked")
            .locals;
        let mut vm = Self {
            host,
            module_program: Some(program),
            globals: closure.globals.clone(),
            imported_globals: HashSet::new(),
            module_metadata: Vec::new(),
            stack: Vec::new(),
            frames: Vec::new(),
            local_slot_pool: Vec::new(),
            #[cfg(feature = "native-hooks")]
            native_arguments: Vec::new(),
            #[cfg(feature = "native-hooks")]
            native_resumed: false,
            cleanup: Vec::new(),
            progress,
            nursery: options.nursery,
            direct_task_limit: options.direct_task_limit,
            direct_task_count: options.direct_task_count,
            view,
            domain,
            #[cfg(all(feature = "threads", not(target_os = "none")))]
            cancel,
            #[cfg(all(feature = "threads", not(target_os = "none")))]
            attention,
            #[cfg(not(all(feature = "threads", not(target_os = "none"))))]
            fork_turn: FORK_TURN,
            variables,
            native_resources,
            current_waiter: None,
            suspension: None,
            resume: None,
            wait_registration: None,
            host_execution: None,
            frame_epoch: 0,
            shutdown: false,
            #[cfg(feature = "metrics")]
            metrics,
            #[cfg(feature = "metrics")]
            profile,
        };
        let argument_count = arguments.len();
        let (locals, reused) = vm.take_frame_locals(arguments, locals_count);
        vm.record_frame_locals(locals.capacity(), argument_count, reused);
        #[cfg(feature = "metrics")]
        vm.record_frame(locals_count);
        let provided = vm.frame_provided(provided);
        vm.push_frame(Frame {
            closure,
            call_span: span.map(|span| CallSpan::Owned(Box::new(span))),
            ip: 0,
            stack_base: 0,
            locals,
            provided,
            scope_depth: 1,
            scopes: Vec::new(),
            cleanup_action: false,
            cleanup_recovers: false,
            cleanup_owner_depth: None,
        });
        vm
    }

    /// Starts a task from the closure on the stack: a spawned task shares
    /// every variable it captures, as any closure does, and a fork
    /// (`forked`) sees a snapshot of all of them, which it cannot assign.
    #[cfg(feature = "concurrency")]
    fn start_task(&mut self, _program: &Program, forked: bool) -> VmResult<()> {
        let closure = self.pop()?;
        let Value::Closure(closure) = closure else {
            return Err(self.error_at(
                RuntimeErrorKind::Type,
                if forked {
                    "fork expects a function or block".into()
                } else {
                    "spawn expects a function or block".into()
                },
            ));
        };
        let admission = if let Some(limit) = self.direct_task_limit {
            let count = self.direct_task_count.as_ref().ok_or_else(|| {
                self.error_at(
                    RuntimeErrorKind::InvalidBytecode,
                    "limited nursery is missing its task counter".into(),
                )
            })?;
            Some(TaskAdmission {
                limit,
                count: count.clone(),
            })
        } else {
            None
        };
        let captures: Vec<_> = closure
            .captures
            .iter()
            .map(|cell| {
                if forked {
                    binding_cell(cell.borrow().clone())
                } else {
                    cell.clone()
                }
            })
            .collect();
        if forked && self.variables.any_initializing() {
            return Err(self.error_at(
                RuntimeErrorKind::Fork,
                "a fork cannot start while a module initializes: it could see the module's values set after it started; start it from a function, such as `main`".into(),
            ));
        }
        let view = self.task_view(forked, &captures);
        let closure = crate::sync::Code::new(Closure {
            chunk: closure.chunk,
            captures,
            program: closure.program.clone(),
            globals: closure.globals.clone(),
            global_slots: closure.global_slots.clone(),
            capture_sources: closure.capture_sources.clone(),
            domain: view
                .as_ref()
                .and_then(|view| view.fork.as_ref())
                .map_or(closure.domain, |fork| fork.domain),
        });
        let task_program = closure.program.clone();
        let mut vm = self.module_closure_vm(
            task_program.clone(),
            closure,
            Vec::new(),
            None,
            self.owned_span(None),
            ClosureCallOptions {
                direct_task_limit: None,
                direct_task_count: None,
                nursery: self.nursery.clone(),
            },
        )?;
        vm.domain = view
            .as_ref()
            .and_then(|view| view.fork.as_ref())
            .map_or(0, |fork| fork.domain);
        vm.view = view;
        let execution = TaskExecution {
            vm,
            settle_nursery: false,
            settling: None,
            interactive_imported_globals: None,
            forked,
        };
        let task = Rc::new(
            Task::pending(execution, admission, self.nursery.ready_queue())
                .in_domain(self.domain()),
        );
        self.nursery.start(task.clone());
        self.stack.push(Value::Task(task));
        Ok(())
    }

    fn make_progress(&self) -> bool {
        self.progress.make_available_progress() || {
            #[cfg(feature = "concurrency")]
            {
                self.nursery.make_progress()
            }
            #[cfg(not(feature = "concurrency"))]
            {
                self.progress.wait_for_progress()
            }
        }
    }

    #[cfg(feature = "concurrency")]
    fn settle_tasks(&self, result: &VmResult<Value>) -> VmResult<Value> {
        let cancellation = self.error(
            RuntimeErrorKind::Thrown,
            "sibling cancelled due to fail-fast".into(),
            None,
        );
        let blocked = self.blocked_error();
        self.nursery.settle(result, &cancellation, &blocked)
    }

    /// The description `describe` reads of the module `name`, imported by
    /// the module whose code is running.
    fn module_description(
        &self,
        host: &dyn VmHost,
        name: &str,
        span: Option<&SourceSpan>,
    ) -> VmResult<crate::VmModuleDescription> {
        let importer = self.running_module_key();
        self.load_module(
            name,
            "describe",
            || host.describe_initialized(importer, name),
            || host.describe_module(importer, name),
        )?
        .map_err(|error| self.import_error(&error, span.cloned()))
    }

    /// What `operation` (`import` or `describe`) on the module `name` gives:
    /// in a fork, only a module already initialized, found and given in one
    /// lookup (`initialized`), since loading one would initialize it;
    /// elsewhere, whatever `load` gives.
    #[cfg_attr(
        not(feature = "concurrency"),
        allow(clippy::unused_self, clippy::unnecessary_wraps)
    )]
    fn load_module<T>(
        &self,
        name: &str,
        operation: &str,
        initialized: impl FnOnce() -> Option<Result<T, crate::VmHostError>>,
        load: impl FnOnce() -> Result<T, crate::VmHostError>,
    ) -> VmResult<Result<T, crate::VmHostError>> {
        #[cfg(feature = "concurrency")]
        if self.fork_context().is_some() {
            return initialized().ok_or_else(|| self.fork_cannot_load(name, operation));
        }
        #[cfg(not(feature = "concurrency"))]
        let _ = (name, operation, initialized);
        Ok(load())
    }

    /// The error for a fork's `operation` (`import` or `describe`) on the
    /// module `name`, which has not initialized: initializing it would run
    /// the module's code, which sets variables the rest of the program
    /// shares, on the spawner's thread at whatever point it serves the
    /// fork's request.
    #[cfg(feature = "concurrency")]
    fn fork_cannot_load(&self, name: &str, operation: &str) -> RuntimeError {
        self.error_at(
            RuntimeErrorKind::Fork,
            format!(
                "a fork cannot initialize `{name}`, as `{operation}` would: initializing a module runs code that sets its variables, which the rest of the program would share; import it before the fork starts"
            ),
        )
    }

    /// Settles the body of an explicit nursery, this VM's, without waiting:
    /// `None` while a child is pending.
    #[cfg(feature = "concurrency")]
    fn settle_body(&self, result: &VmResult<Value>) -> Option<VmResult<Value>> {
        let cancellation = self.error(
            RuntimeErrorKind::Thrown,
            "sibling cancelled due to fail-fast".into(),
            None,
        );
        self.nursery.settle_body(result, &cancellation)
    }

    #[cfg(feature = "concurrency")]
    fn settle_tasks_available(&self, result: &VmResult<Value>) -> Option<VmResult<Value>> {
        let cancellation = self.error(
            RuntimeErrorKind::Thrown,
            "sibling cancelled due to fail-fast".into(),
            None,
        );
        self.nursery.settle_available(result, &cancellation)
    }

    #[cfg(feature = "concurrency")]
    fn run_nursery(&mut self, _program: &Program, has_limit: bool) -> VmResult<()> {
        let closure = self.pop()?;
        let limit = has_limit.then(|| self.pop()).transpose()?;
        let limit = if let Some(limit) = limit {
            let Value::Int(limit) = limit else {
                return Err(self.error_at(
                    RuntimeErrorKind::Type,
                    "nursery limit expects an integer".into(),
                ));
            };
            if limit < 0 {
                return Err(self.error_at(
                    RuntimeErrorKind::Type,
                    "nursery limit must not be negative".into(),
                ));
            }
            if limit == 0 {
                return Err(self.error_at(
                    RuntimeErrorKind::Type,
                    "nursery limit must be positive".into(),
                ));
            }
            Some(usize::try_from(limit).map_err(|_| {
                self.error_at(RuntimeErrorKind::Type, "nursery limit is too large".into())
            })?)
        } else {
            None
        };
        let Value::Closure(closure) = closure else {
            return Err(self.error_at(
                RuntimeErrorKind::Type,
                "nursery expects a function or block".into(),
            ));
        };
        let nursery = Rc::new(Nursery::explicit(&self.nursery));
        let task_program = closure.program.clone();
        let vm = self.module_closure_vm(
            task_program.clone(),
            closure,
            Vec::new(),
            None,
            self.owned_span(None),
            ClosureCallOptions {
                direct_task_limit: limit,
                direct_task_count: limit.map(|_| Rc::new(Cell::new(0))),
                nursery: nursery.clone(),
            },
        )?;
        let execution = TaskExecution {
            vm,
            settle_nursery: true,
            settling: None,
            interactive_imported_globals: None,
            forked: false,
        };
        let body = Rc::new(Task::pending(execution, None, nursery.ready_queue()));
        // This task waits for the body as it would `await` it, so whoever
        // drives the scheduler, a host's `poll` among them, runs the body and
        // its children a turn at a time instead of here until they finish.
        let waiter = self.blocking_waiter()?;
        body.wait_for(waiter);
        nursery.enqueue(body.clone());
        let cancellation = self.error_at(
            RuntimeErrorKind::Thrown,
            "nursery cancelled with the task that started it".into(),
        );
        let cancel: Rc<dyn Fn()> = Rc::new({
            let body = body.clone();
            move || {
                nursery.cancel_all(&cancellation);
                body.cancel(&cancellation);
            }
        });
        self.wait_registration = Some(WaitSet::many(
            vec![WaitRegistration::Nursery { body, cancel }],
            #[cfg(feature = "metrics")]
            self.metrics.clone(),
        ));
        self.stack.push(Value::Nil);
        self.frames_changed();
        self.suspension = Some(Suspension::Select {
            span: self.owned_span(None),
        });
        Ok(())
    }

    fn warning(&self, message: String) {
        if let Some(host) = &self.host {
            host.warn(message);
        }
    }

    #[cold]
    #[inline(never)]
    fn import(&mut self, program: &Program, id: CallArgumentsId) -> VmResult<()> {
        let kinds = self.pooled_call_arguments(program, id)?;
        let values = self.pop_values(kinds.len())?;
        let (names, named_arguments) = self.expand_call_arguments(values, kinds)?;
        if !named_arguments.is_empty() {
            return Err(self.error_at(
                RuntimeErrorKind::Arity,
                "import does not accept named arguments".into(),
            ));
        }
        if names.is_empty() {
            return Err(self.error_at(
                RuntimeErrorKind::Arity,
                "import expects at least one module name".into(),
            ));
        }
        let host = self.host.clone().ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::Module,
                "module loader is not configured".into(),
            )
        })?;
        // The importer is the module whose code is running, which differs
        // from this VM's module when it runs a function another module made.
        let importer = program.module_key().or_else(|| {
            self.module_program
                .as_ref()
                .and_then(|program| program.module_key())
        });
        let mut exports = Vec::new();
        for name in names {
            let Value::Str(name) = name else {
                return Err(self.error_at(
                    RuntimeErrorKind::Type,
                    format!(
                        "import expects string module names, got {}",
                        name.type_name()
                    ),
                ));
            };
            let loaded = self.load_module(
                &name,
                "import",
                || host.import_initialized(importer, &name),
                || host.import_module(importer, &name),
            )?;
            let instance =
                loaded.map_err(|error| self.import_error(&error, self.owned_span(None)))?;
            let Value::Map(module_exports) = instance.exports else {
                return Err(self.error_at(
                    RuntimeErrorKind::InvalidBytecode,
                    "module exports are not a map".into(),
                ));
            };
            for (key, value) in module_exports.iter() {
                let Some(index) = exports.iter().position(|(existing, _)| existing == key) else {
                    exports.push((key.clone(), value.clone()));
                    continue;
                };
                let existing = exports[index].1.clone();
                if let (Some(existing_signatures), Some(incoming_signature)) = (
                    self.callable_signatures(&existing),
                    self.callable_signature(value),
                ) {
                    if existing_signatures
                        .iter()
                        .any(|signature| signature == &incoming_signature)
                    {
                        if let Value::Str(name) = key {
                            self.warning(format!(
                                "imported callable `{name}` with a duplicate signature was ignored because an earlier module provided it"
                            ));
                        }
                    } else {
                        let mut overloads = match existing {
                            Value::Overloads(overloads) => overloads.as_ref().clone(),
                            value => vec![value],
                        };
                        overloads.push(value.clone());
                        exports[index].1 = Value::Overloads(Rc::new(overloads));
                    }
                } else if let Value::Str(name) = key {
                    self.warning(format!(
                        "imported binding `{name}` was ignored because an earlier module provided it"
                    ));
                }
            }
        }
        self.stack.push(Value::Map(Map::new(exports)));
        Ok(())
    }

    fn callable_signature(&self, value: &Value) -> Option<CallableRuntimeSignature> {
        match value.resolve_in(self).ok()? {
            Value::Closure(closure) => {
                let program = &closure.program;
                program
                    .chunk(closure.chunk)
                    .map(|chunk| CallableRuntimeSignature {
                        identity: chunk
                            .callable_identity
                            .and_then(|identity| program.callable_identity(identity))
                            .cloned(),
                        shape: chunk
                            .parameters
                            .iter()
                            .map(|parameter| (parameter.has_default, parameter.variadic))
                            .collect(),
                    })
            }
            Value::DeclaredNative { declaration, .. } => Some(CallableRuntimeSignature {
                identity: Some(declaration.identity.clone()),
                shape: Vec::new(),
            }),
            _ => None,
        }
    }

    /// Whether `value` is the callable `selected` names, read without
    /// building its runtime signature.
    fn has_callable_identity(&self, value: &Value, selected: &CallableIdentity) -> bool {
        match value {
            Value::Closure(closure) => {
                let program = &closure.program;
                program
                    .chunk(closure.chunk)
                    .and_then(|chunk| chunk.callable_identity)
                    .and_then(|identity| program.callable_identity(identity))
                    == Some(selected)
            }
            Value::DeclaredNative { declaration, .. } => &declaration.identity == selected,
            Value::Binding { .. } => value
                .resolve_in(self)
                .is_ok_and(|value| self.has_callable_identity(&value, selected)),
            _ => false,
        }
    }

    fn callable_signatures(&self, value: &Value) -> Option<Vec<CallableRuntimeSignature>> {
        match value {
            Value::Overloads(overloads) => overloads
                .iter()
                .map(|value| self.callable_signature(value))
                .collect(),
            value => self
                .callable_signature(value)
                .map(|signature| vec![signature]),
        }
    }

    fn entrypoint_callable(&self, value: Value, identity: &CallableIdentity) -> VmResult<Value> {
        match value {
            Value::Overloads(overloads) => overloads
                .iter()
                .find(|candidate| {
                    self.callable_signature(candidate)
                        .and_then(|signature| signature.identity)
                        .as_ref()
                        == Some(identity)
                })
                .cloned()
                .ok_or_else(|| {
                    self.error(
                        RuntimeErrorKind::InvalidBytecode,
                        "selected program entrypoint is no longer present in the live `main` binding"
                            .into(),
                        None,
                    )
                }),
            value
                if self.callable_signature(&value)
                    .and_then(|signature| signature.identity)
                    .as_ref()
                    == Some(identity) =>
            {
                Ok(value)
            }
            _ => Err(self.error(
                RuntimeErrorKind::InvalidBytecode,
                "selected program entrypoint is no longer present in the live `main` binding".into(),
                None,
            )),
        }
    }

    fn list_spread(&mut self, spreads: &[bool]) -> VmResult<()> {
        let values = self.pop_values(spreads.len())?;
        let mut result = Vec::new();
        for (value, spread) in values.into_iter().zip(spreads) {
            if *spread {
                let Value::List(values) = value else {
                    return Err(
                        self.error_at(RuntimeErrorKind::Type, "list spread expects a list".into())
                    );
                };
                result.extend(values.iter().cloned());
            } else {
                result.push(value);
            }
        }
        self.stack.push(Value::List(List::from_values(result)));
        Ok(())
    }

    fn call_spread(
        &mut self,
        program: &Program,
        kinds: &[CallArgumentKind],
        selected: Option<&CallableIdentity>,
    ) -> VmResult<()> {
        if kinds
            .iter()
            .all(|kind| matches!(kind, CallArgumentKind::Positional))
            && self.call_positional_closure(program, kinds.len(), selected, false)?
        {
            #[cfg(feature = "metrics")]
            self.record_exact_positional_closure_call();
            return Ok(());
        }
        #[cfg(feature = "metrics")]
        self.record_generic_call_argument_binding();
        let required = kinds.len().checked_add(1).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call argument count is too large".into(),
            )
        })?;
        let base = self.stack.len().checked_sub(required).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call has too few stack values".into(),
            )
        })?;
        let callee = self.stack[base]
            .resolve_in(self)
            .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))?;
        let values = self.stack.split_off(base + 1);
        self.stack.truncate(base);
        let (positional, named) = self.expand_call_arguments(values, kinds)?;
        let (callee, arguments, provided) = if let Value::Overloads(overloads) = &callee {
            if let Some(selected) = selected {
                self.bind_selected_overload_arguments(
                    program,
                    overloads,
                    selected,
                    &positional,
                    &named,
                )?
            } else {
                self.bind_overload_arguments(program, overloads, &positional, &named)?
            }
        } else {
            if let Some(selected) = selected
                && !self.has_callable_identity(&callee, selected)
            {
                return Err(self.error_at(
                    RuntimeErrorKind::InvalidCall,
                    "selected callable signature is no longer present in the live binding".into(),
                ));
            }
            let (arguments, provided) =
                self.bind_call_arguments(program, &callee, positional, named)?;
            (callee, arguments, provided)
        };
        self.stack.push(callee);
        self.stack.extend(arguments);
        let count = self.stack.len() - base - 1;
        self.call(program, count, Some(provided))
    }

    /// Handles a source call whose compiler-provided argument shape is exactly
    /// positional, retaining the generic binder only for closures that need it.
    fn call_positional(&mut self, program: &Program, count: usize, proven: bool) -> VmResult<()> {
        if self.positional_callee_is_native(count) {
            return self.call(program, count, None);
        }
        if self.call_positional_closure(program, count, None, proven)? {
            #[cfg(feature = "metrics")]
            self.record_exact_positional_closure_call();
            return Ok(());
        }
        #[cfg(feature = "metrics")]
        self.record_generic_call_argument_binding();
        let required = count.checked_add(1).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call argument count is too large".into(),
            )
        })?;
        let base = self.stack.len().checked_sub(required).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call has too few stack values".into(),
            )
        })?;
        let callee = self.stack[base]
            .resolve_in(self)
            .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))?;
        let positional = self.stack.split_off(base + 1);
        self.stack.truncate(base);
        let positional = positional
            .into_iter()
            .map(|value| {
                value
                    .into_resolved_in(self)
                    .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))
            })
            .collect::<VmResult<Vec<_>>>()?;
        let (callee, arguments, provided) = if let Value::Overloads(overloads) = &callee {
            self.bind_overload_arguments(program, overloads, &positional, &[])?
        } else {
            let (arguments, provided) =
                self.bind_call_arguments(program, &callee, positional, Vec::new())?;
            (callee, arguments, provided)
        };
        self.stack.push(callee);
        self.stack.extend(arguments);
        let count = self.stack.len() - base - 1;
        self.call(program, count, Some(provided))
    }

    /// Starts a call of a module-level name whose `count` positional
    /// arguments are on the stack, inserting the callee under them. It
    /// enters an exact closure call itself and reports whether it did;
    /// otherwise the caller finishes the call as `CallPositional`.
    #[inline(never)]
    fn call_global(
        &mut self,
        program: &Program,
        id: GlobalNameId,
        count: usize,
        proven: bool,
    ) -> VmResult<bool> {
        let callee = self.global_value(program, id)?;
        let base = self.stack.len().checked_sub(count).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call has too few stack values".into(),
            )
        })?;
        let callee = match callee {
            Value::Closure(closure) => {
                match self.enter_positional_closure(closure, base, count, proven)? {
                    None => {
                        #[cfg(feature = "metrics")]
                        self.record_exact_positional_closure_call();
                        return Ok(true);
                    }
                    Some(closure) => Value::Closure(closure),
                }
            }
            callee => callee,
        };
        // Swapping the callee down under a call's few arguments is cheaper
        // than `Vec::insert`'s `memmove`.
        self.stack.push(callee);
        for index in (base..self.stack.len() - 1).rev() {
            self.stack.swap(index, index + 1);
        }
        Ok(false)
    }

    /// Reports whether a positional call's callee is a native function, looking
    /// through a live binding without cloning it.
    ///
    /// Natives take positional arguments as-is, so such a call can skip the
    /// closure probe and generic argument binding. Anything else, including a
    /// malformed stack or an uninitialized binding, keeps the general path and
    /// its checked errors.
    fn positional_callee_is_native(&self, count: usize) -> bool {
        let Some(callee) = count
            .checked_add(1)
            .and_then(|required| self.stack.len().checked_sub(required))
            .and_then(|base| self.stack.get(base))
        else {
            return false;
        };
        let is_native =
            |value: &Value| matches!(value, Value::Native(_) | Value::DeclaredNative { .. });
        match callee {
            Value::Binding { cell, .. } => is_native(&cell.borrow()),
            value => is_native(value),
        }
    }

    /// Starts an exact positional closure call without constructing generic
    /// argument-binding intermediates or a temporary argument vector.
    ///
    /// A selected call still verifies the identity against the current live
    /// callee value before this path can run.
    fn call_positional_closure(
        &mut self,
        _program: &Program,
        count: usize,
        selected: Option<&CallableIdentity>,
        proven: bool,
    ) -> VmResult<bool> {
        let required = count.checked_add(1).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call argument count is too large".into(),
            )
        })?;
        let base = self.stack.len().checked_sub(required).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call has too few stack values".into(),
            )
        })?;
        let callee = self.stack[base]
            .resolve_in(self)
            .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))?;
        let callee = match callee {
            Value::Overloads(overloads) => selected.and_then(|selected| {
                overloads.iter().find_map(|candidate| {
                    let candidate = candidate.resolve_in(self).ok()?;
                    self.has_callable_identity(&candidate, selected)
                        .then_some(candidate)
                })
            }),
            candidate => match selected {
                None => Some(candidate),
                Some(selected) => self
                    .has_callable_identity(&candidate, selected)
                    .then_some(candidate),
            },
        };
        let Some(Value::Closure(closure)) = callee else {
            return Ok(false);
        };
        Ok(self
            .enter_positional_closure(closure, base, count, proven)?
            .is_none())
    }

    /// Enters `closure` with the `count` arguments at the top of the stack as
    /// its locals, discarding the stack from `stack_base` when it returns.
    /// It hands the closure back when the call needs generic argument
    /// binding instead. Both callers are out of line, so inlining it into each
    /// keeps an exact call to one function call.
    #[allow(clippy::inline_always)]
    #[inline(always)]
    fn enter_positional_closure(
        &mut self,
        closure: crate::sync::Code<Closure>,
        stack_base: usize,
        count: usize,
        proven: bool,
    ) -> VmResult<Option<crate::sync::Code<Closure>>> {
        let arguments = self.stack.len() - count;
        // Arguments move from the stack into the callee's locals. A live
        // module binding must be resolved first, which the general path does.
        if self.stack[arguments..]
            .iter()
            .any(|value| matches!(value, Value::Binding { .. }))
        {
            return Ok(Some(closure));
        }
        let frame_program = &closure.program;
        // A proven call that gives every parameter starts past the entry
        // checks, where the chunk marks they end, as a full `recur` does.
        let mut entry = 0;
        let local_count = {
            let chunk = frame_program.chunk(closure.chunk).ok_or_else(|| {
                self.error_at(
                    RuntimeErrorKind::InvalidBytecode,
                    "closure references missing chunk".into(),
                )
            })?;
            // A call across fork domains to a closure with captures takes
            // the general path, which checks that none is a `var`. One
            // without captures, such as every module function a fork calls,
            // has nothing to check.
            #[cfg(feature = "concurrency")]
            let other_domain = closure.domain != self.domain && !closure.captures.is_empty();
            #[cfg(not(feature = "concurrency"))]
            let other_domain = false;
            if !(chunk.fewest_positional()..=chunk.arity).contains(&count)
                || !chunk.binds_full_positional_calls
                || other_domain
            {
                return Ok(Some(closure));
            }
            // The parameters left out have plain defaults, which the call
            // supplies itself.
            for slot in count..chunk.arity {
                self.stack.push(chunk.plain_default(slot));
            }
            if proven && count == chunk.arity {
                entry = chunk.recur_entry;
                // The interpreter counts an entry at the first instruction
                // for the native tier; one past the checks counts here, and
                // starts at the first instruction once there is native code
                // to run.
                #[cfg(feature = "native-hooks")]
                if entry != 0
                    && chunk.native.compiled().is_none()
                    && chunk.native.tick(frame_program, closure.chunk).is_some()
                {
                    entry = 0;
                }
            }
            if chunk.locals < chunk.arity {
                return Err(self.error_at(
                    RuntimeErrorKind::InvalidBytecode,
                    format!(
                        "function `{}` has {} local slots for {} parameters",
                        chunk.name, chunk.locals, chunk.arity
                    ),
                ));
            }
            chunk.locals
        };
        #[cfg(feature = "native-hooks")]
        let Some(closure) =
            self.enter_native_call(closure, stack_base, arguments, None, entry != 0)?
        else {
            return Ok(None);
        };
        let count = self.stack.len() - arguments;
        let (mut locals, reused) = self.take_frame_locals(Vec::new(), local_count);
        for (local, value) in locals.iter_mut().zip(self.stack.drain(arguments..)) {
            *local = LocalSlot::Direct(value);
        }
        self.record_frame_locals(locals.capacity(), count, reused);
        self.record_exact_positional_stack_local_initialization(count);
        #[cfg(feature = "metrics")]
        self.record_frame(local_count);
        self.push_frame(Frame {
            closure,
            call_span: self.frame_call_span(),
            ip: entry,
            stack_base,
            locals,
            provided: ProvidedArguments::All,
            scope_depth: 1,
            scopes: Vec::new(),
            cleanup_action: false,
            cleanup_recovers: false,
            cleanup_owner_depth: None,
        });
        Ok(None)
    }

    fn pipeline_call(
        &mut self,
        program: &Program,
        kinds: &[CallArgumentKind],
        selected: Option<&CallableIdentity>,
    ) -> VmResult<()> {
        let required = kinds.len().checked_add(2).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "pipeline argument count is too large".into(),
            )
        })?;
        let base = self.stack.len().checked_sub(required).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "pipeline has too few stack values".into(),
            )
        })?;
        // `value /> callee(arguments)` calls `callee(value, arguments)`: put
        // the callee first and the piped value becomes its first argument.
        self.stack.swap(base, base + 1);
        let count = kinds.len() + 1;
        if kinds
            .iter()
            .all(|kind| matches!(kind, CallArgumentKind::Positional))
        {
            // Calls `call_positional`'s parts directly: a second caller of
            // the dispatch loop's own call path changed its code layout and
            // slowed ordinary calls.
            if selected.is_none() && self.positional_callee_is_native(count) {
                return self.call(program, count, None);
            }
            if self.call_positional_closure(program, count, selected, false)? {
                return Ok(());
            }
        }
        let mut all_kinds = Vec::with_capacity(kinds.len() + 1);
        all_kinds.push(CallArgumentKind::Positional);
        all_kinds.extend_from_slice(kinds);
        self.call_spread(program, &all_kinds, selected)
    }

    fn expand_call_arguments(
        &self,
        values: Vec<Value>,
        kinds: &[CallArgumentKind],
    ) -> VmResult<ExpandedCallArguments> {
        let mut positional = Vec::new();
        let mut named = Vec::new();
        for (value, kind) in values.into_iter().zip(kinds) {
            let value = value
                .into_resolved_in(self)
                .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))?;
            match kind {
                CallArgumentKind::Positional => positional.push(value),
                CallArgumentKind::Spread => {
                    let Value::List(values) = value else {
                        return Err(self.error_at(
                            RuntimeErrorKind::Type,
                            "call spread expects a list".into(),
                        ));
                    };
                    positional.extend(values.iter().cloned());
                }
                CallArgumentKind::Named(name) => named.push((name.clone(), value)),
            }
        }
        Ok((positional, named))
    }

    fn call_builtin(
        &mut self,
        builtin: Builtin,
        program: &Program,
        arguments: &[Value],
        span: Option<SourceSpan>,
    ) -> VmResult<Value> {
        match builtin {
            Builtin::Cfg => {
                let configuration = self.configuration(span.clone())?;
                if arguments.len() != 2 {
                    return Err(self.error(
                        RuntimeErrorKind::Arity,
                        format!("`cfg` expects 2 arguments, got {}", arguments.len()),
                        span,
                    ));
                }
                let Value::Str(key) = &arguments[0] else {
                    return Err(self.error(
                        RuntimeErrorKind::Type,
                        format!("cfg key expects str, got {}", arguments[0].type_name()),
                        span,
                    ));
                };
                let key = if key.contains('.') || program.module_name().is_empty() {
                    key.to_string()
                } else {
                    format!("{}.{}", program.module_name(), key)
                };
                // A fork asks its spawner's host, so its fallback crosses.
                #[cfg(feature = "concurrency")]
                if self.fork_context().is_some() {
                    self.check_sendable(&arguments[1], "a `cfg` fallback in a fork")?;
                }
                let value = configuration.resolve(&key, &arguments[1]);
                if value.contains_non_finite_number() {
                    return Err(self.error(
                        RuntimeErrorKind::Type,
                        "configuration produced a non-finite number".into(),
                        span,
                    ));
                }
                Ok(value)
            }
            Builtin::Int => {
                if arguments.len() != 1 {
                    return Err(self.error(
                        RuntimeErrorKind::Arity,
                        format!("`int` expects 1 argument, got {}", arguments.len()),
                        span,
                    ));
                }
                match arguments[0] {
                    Value::Int(value) => Ok(Value::Int(value)),
                    Value::Float(value) => {
                        if let Some(value) = float_to_int(value) {
                            return Ok(Value::Int(value));
                        }
                        Err(self.error(
                            RuntimeErrorKind::Type,
                            "`int` argument is outside the supported integer range".into(),
                            span,
                        ))
                    }
                    ref value => Err(self.error(
                        RuntimeErrorKind::Type,
                        format!("`int` expects num, got {}", value.type_name()),
                        span,
                    )),
                }
            }
            Builtin::Stacktrace => {
                if arguments.len() != 1 {
                    return Err(self.error(
                        RuntimeErrorKind::Arity,
                        format!("`stacktrace` expects 1 argument, got {}", arguments.len()),
                        span,
                    ));
                }
                let active = self.active_error().ok_or_else(|| {
                    self.error(
                        RuntimeErrorKind::InvalidCall,
                        "`stacktrace` is only valid while handling an active error".into(),
                        span.clone(),
                    )
                })?;
                if arguments[0] != Self::error_value(active.clone()) {
                    return Err(self.error(
                        RuntimeErrorKind::InvalidCall,
                        "`stacktrace` expects the active error".into(),
                        span,
                    ));
                }
                Ok(Value::string(render_stacktrace(&active)))
            }
            Builtin::Describe => self.describe(arguments, span),
            Builtin::As => match arguments {
                [value] => Ok(value.clone()),
                _ => Err(self.error(
                    RuntimeErrorKind::Arity,
                    format!("`as` converts one value, got {}", arguments.len()),
                    span,
                )),
            },
        }
    }

    /// The key of the module whose code is running, which `describe`
    /// resolves module names from. It differs from this VM's module when the
    /// VM runs a function another module made.
    fn running_module_key(&self) -> Option<&str> {
        self.frames
            .last()
            .and_then(|frame| frame.program().module_key())
            .or_else(|| {
                self.module_program
                    .as_ref()
                    .and_then(|program| program.module_key())
            })
    }

    /// `describe(module, unexported = false)`: the top-level declarations of
    /// the named module, one map per binding, in source order. Unexported
    /// ones are included only when asked for and the host's user granted it.
    fn describe(&self, arguments: &[Value], span: Option<SourceSpan>) -> VmResult<Value> {
        if arguments.is_empty() || arguments.len() > 2 {
            return Err(self.error(
                RuntimeErrorKind::Arity,
                format!(
                    "`describe` expects 1 or 2 arguments, got {}",
                    arguments.len()
                ),
                span,
            ));
        }
        let Value::Str(name) = &arguments[0] else {
            return Err(self.error(
                RuntimeErrorKind::Type,
                format!(
                    "`describe` expects a module name, got {}",
                    arguments[0].type_name()
                ),
                span,
            ));
        };
        let unexported = match arguments.get(1) {
            None => false,
            Some(Value::Bool(unexported)) => *unexported,
            Some(other) => {
                return Err(self.error(
                    RuntimeErrorKind::Type,
                    format!(
                        "`describe` expects `unexported` to be bool, got {}",
                        other.type_name()
                    ),
                    span,
                ));
            }
        };
        let host = self.host.clone().ok_or_else(|| {
            self.error(
                RuntimeErrorKind::Module,
                "module loader is not configured".into(),
                span.clone(),
            )
        })?;
        if unexported && !host.permits(crate::DESCRIBE_UNEXPORTED) {
            return Err(self.error(
                RuntimeErrorKind::Permission,
                "`describe` with `unexported = true` requires running slug with --allow-unexported"
                    .into(),
                span,
            ));
        }
        let description = self.module_description(host.as_ref(), name, span.as_ref())?;
        let mut declarations = Vec::new();
        for declaration in &description.declarations {
            if !declaration.exported && !unexported {
                continue;
            }
            let tags = Value::list(
                declaration
                    .tags
                    .iter()
                    .map(|tag| {
                        Value::map(vec![
                            (Value::string("name"), Value::string(tag.name.as_str())),
                            (
                                Value::string("arguments"),
                                Value::list(tag.arguments.clone()),
                            ),
                        ])
                    })
                    .collect(),
            );
            let documentation = declaration
                .documentation
                .as_deref()
                .map_or(Value::Nil, |raw| {
                    Value::string(Self::documentation_text(raw))
                });
            for binding in &declaration.bindings {
                let value = description
                    .values
                    .get(binding)
                    .cloned()
                    .unwrap_or(Value::Nil);
                declarations.push(Value::map(vec![
                    (Value::string("name"), Value::string(binding.as_str())),
                    (Value::string("exported"), Value::Bool(declaration.exported)),
                    (Value::string("mutable"), Value::Bool(declaration.mutable)),
                    (Value::string("task"), Value::Bool(declaration.task)),
                    (Value::string("documentation"), documentation.clone()),
                    (Value::string("tags"), tags.clone()),
                    (Value::string("value"), value),
                ]));
            }
        }
        Ok(Value::list(declarations))
    }

    /// A doc block's text without its comment markers: each line's leading
    /// `*` and the one space after it, and blank lines at either end.
    fn documentation_text(raw: &str) -> String {
        let lines = raw
            .lines()
            .map(|line| {
                let line = line.trim_start();
                let line = line.strip_prefix('*').unwrap_or(line);
                line.strip_prefix(' ').unwrap_or(line).trim_end()
            })
            .collect::<Vec<_>>();
        let first = lines.iter().position(|line| !line.is_empty());
        let last = lines.iter().rposition(|line| !line.is_empty());
        match (first, last) {
            (Some(first), Some(last)) => lines[first..=last].join("\n"),
            _ => String::new(),
        }
    }

    /// The values of the module's top-level declarations, as initialization
    /// left them, by binding name.
    #[doc(hidden)]
    #[must_use]
    pub fn declared_values(&self) -> crate::platform::HashMap<String, Value> {
        let globals = self.globals.borrow();
        self.module_metadata
            .iter()
            .flat_map(|declaration| &declaration.bindings)
            .filter_map(|name| {
                globals
                    .get(name)
                    .and_then(|value| value.resolve().ok())
                    .map(|value| (name.clone(), value))
            })
            .collect()
    }

    fn configuration(&self, span: Option<SourceSpan>) -> VmResult<&dyn crate::VmConfiguration> {
        self.host
            .as_ref()
            .ok_or_else(|| {
                self.error(
                    RuntimeErrorKind::Module,
                    "configuration service is not configured".into(),
                    span,
                )
            })
            .map(|host| host.configuration())
    }

    #[allow(clippy::too_many_lines)]
    #[cold]
    #[inline(never)]
    fn select(&mut self, program: &Program, id: SelectCasesId) -> VmResult<()> {
        let cases = program.select_cases(id).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "select metadata does not exist".into(),
            )
        })?;
        #[cfg(not(feature = "concurrency"))]
        if cases
            .iter()
            .any(|case| matches!(case, SelectCase::After { .. } | SelectCase::Await { .. }))
        {
            return Err(self.runtime_capability_error("select timer or task-await"));
        }
        if cases.is_empty() {
            return Err(self.error_at(
                RuntimeErrorKind::InvalidCall,
                "select requires at least one case".into(),
            ));
        }
        let mut values = Vec::with_capacity(cases.len());
        for case in cases.iter().rev() {
            let has_handler = match case {
                SelectCase::Receive { has_handler }
                | SelectCase::Send { has_handler }
                | SelectCase::After { has_handler }
                | SelectCase::Await { has_handler }
                | SelectCase::Default { has_handler } => *has_handler,
            };
            let handler = has_handler.then(|| self.pop()).transpose()?;
            let value = match case {
                SelectCase::Receive { .. } => {
                    let value = self.pop()?;
                    let Value::Channel(channel) = value else {
                        return Err(self.error_at(
                            RuntimeErrorKind::Type,
                            format!("select recv expects chan, got {}", value.type_name()),
                        ));
                    };
                    #[cfg(feature = "concurrency")]
                    if self.fork_context().is_some() {
                        channel.mark_crossed();
                    }
                    RuntimeSelectCase::Receive { channel, handler }
                }
                SelectCase::Send { .. } => {
                    let value = self.pop()?;
                    let channel = self.pop()?;
                    let Value::Channel(channel) = channel else {
                        return Err(self.error_at(
                            RuntimeErrorKind::Type,
                            format!("select send expects chan, got {}", channel.type_name()),
                        ));
                    };
                    if matches!(value, Value::Nil) {
                        return Err(
                            self.error_at(RuntimeErrorKind::Type, "send cannot send nil".into())
                        );
                    }
                    #[cfg(feature = "concurrency")]
                    if self.view.is_some() || channel.crossed() {
                        self.check_channel_send(&channel, &value)?;
                    }
                    RuntimeSelectCase::Send {
                        channel,
                        value,
                        handler,
                    }
                }
                #[cfg(feature = "concurrency")]
                SelectCase::After { .. } => {
                    let duration = self.pop()?;
                    let Value::Int(milliseconds) = duration else {
                        return Err(self.error_at(
                            RuntimeErrorKind::Type,
                            format!("select after expects num, got {}", duration.type_name()),
                        ));
                    };
                    let milliseconds = u64::try_from(milliseconds).map_err(|_| {
                        self.error_at(
                            RuntimeErrorKind::Type,
                            "select after must not be negative or too large".into(),
                        )
                    })?;
                    RuntimeSelectCase::After {
                        deadline: self
                            .progress
                            .now()
                            .checked_add(Duration::from_millis(milliseconds))
                            .ok_or_else(|| {
                                self.error_at(
                                    RuntimeErrorKind::Type,
                                    "select after is too large".into(),
                                )
                            })?,
                        handler,
                    }
                }
                #[cfg(not(feature = "concurrency"))]
                SelectCase::After { .. } => {
                    return Err(self.runtime_capability_error("select timer"));
                }
                #[cfg(feature = "concurrency")]
                SelectCase::Await { .. } => {
                    let value = self.pop()?;
                    let Value::Task(task) = value else {
                        return Err(self.error_at(
                            RuntimeErrorKind::Type,
                            format!("select await expects task, got {}", value.type_name()),
                        ));
                    };
                    if task.domain() != self.domain() {
                        return Err(self.error_at(
                            RuntimeErrorKind::Fork,
                            "this task handle is not sendable: only the task that started it, outside this fork, can await it".into(),
                        ));
                    }
                    RuntimeSelectCase::Await { task, handler }
                }
                #[cfg(not(feature = "concurrency"))]
                SelectCase::Await { .. } => {
                    return Err(self.runtime_capability_error("select task-await"));
                }
                SelectCase::Default { .. } => RuntimeSelectCase::Default { handler },
            };
            values.push(value);
        }
        values.reverse();
        let mut default = None;
        for case in &values {
            match case {
                RuntimeSelectCase::Receive { channel, handler } => {
                    self.progress.track_native_channel(channel);
                    if let ChannelReceive::Ready(value) = channel.try_receive() {
                        #[cfg(feature = "concurrency")]
                        if self.fork_context().is_some() {
                            self.check_sendable(&value, "a value received on a channel")?;
                        }
                        self.push_select_result(value, handler.clone());
                        return Ok(());
                    }
                }
                RuntimeSelectCase::Send {
                    channel,
                    value,
                    handler,
                } => {
                    self.progress.track_native_channel(channel);
                    match channel.try_send(value) {
                        ChannelSend::Ready => {
                            self.push_select_result(Value::Nil, handler.clone());
                            return Ok(());
                        }
                        ChannelSend::Closed => {
                            return Err(self.error_at(
                                RuntimeErrorKind::InvalidCall,
                                "send on a closed channel".into(),
                            ));
                        }
                        ChannelSend::Pending => {}
                    }
                }
                #[cfg(feature = "concurrency")]
                RuntimeSelectCase::Await { task, handler } => {
                    if task.is_running() {
                        return Err(self.error_at(
                            RuntimeErrorKind::InvalidCall,
                            "task cannot await itself while it is running".into(),
                        ));
                    }
                    if let Some(outcome) = task.outcome() {
                        task.observe();
                        self.push_select_result(outcome?, handler.clone());
                        return Ok(());
                    }
                }
                // A timer is never ready at once: even `after 0` parks, and
                // the scheduler wakes it on its next round, once the other
                // ready tasks and native channels have had their turn.
                #[cfg(feature = "concurrency")]
                RuntimeSelectCase::After { .. } => {}
                RuntimeSelectCase::Default { handler } => default = Some(handler.clone()),
            }
        }
        if let Some(handler) = default {
            self.push_select_result(Value::Nil, handler);
            return Ok(());
        }
        // Every channel of the select stays locked, in one order, from its
        // last check through its parking, so no send or receive on another
        // thread can slip between them and leave both sides waiting.
        let mut channels = values
            .iter()
            .filter_map(|case| match case {
                RuntimeSelectCase::Receive { channel, .. }
                | RuntimeSelectCase::Send { channel, .. } => Some(channel.clone()),
                #[cfg(feature = "concurrency")]
                RuntimeSelectCase::After { .. } | RuntimeSelectCase::Await { .. } => None,
                RuntimeSelectCase::Default { .. } => None,
            })
            .collect::<Vec<_>>();
        channels.sort_by_key(|channel| Rc::as_ptr(channel) as usize);
        channels.dedup_by(|a, b| Rc::ptr_eq(a, b));
        for channel in &channels {
            channel.drain_native();
        }
        let mut states = channels
            .iter()
            .map(|channel| channel.lock_state())
            .collect::<Vec<_>>();
        let locked = |channel: &Rc<Channel>| {
            channels
                .iter()
                .position(|candidate| Rc::ptr_eq(candidate, channel))
                .expect("every channel of the select is locked")
        };
        let mut wakes = Vec::new();
        let mut taken = None;
        for case in &values {
            match case {
                RuntimeSelectCase::Receive { channel, handler } => {
                    if let Some(value) =
                        channel.receive_locked(&mut states[locked(channel)], &mut wakes)
                    {
                        taken = Some(Some((value, handler.clone(), true)));
                        break;
                    }
                }
                RuntimeSelectCase::Send {
                    channel,
                    value,
                    handler,
                } => match channel.send_locked(&mut states[locked(channel)], value, &mut wakes) {
                    ChannelSend::Ready => {
                        taken = Some(Some((Value::Nil, handler.clone(), false)));
                        break;
                    }
                    ChannelSend::Closed => {
                        taken = Some(None);
                        break;
                    }
                    ChannelSend::Pending => {}
                },
                #[cfg(feature = "concurrency")]
                RuntimeSelectCase::After { .. } | RuntimeSelectCase::Await { .. } => {}
                RuntimeSelectCase::Default { .. } => {}
            }
        }
        if let Some(taken) = taken {
            drop(states);
            crate::value::run_wakes(wakes);
            let Some((value, handler, received)) = taken else {
                return Err(self.error_at(
                    RuntimeErrorKind::InvalidCall,
                    "send on a closed channel".into(),
                ));
            };
            #[cfg(feature = "concurrency")]
            if received && self.fork_context().is_some() {
                self.check_sendable(&value, "a value received on a channel")?;
            }
            #[cfg(not(feature = "concurrency"))]
            let _ = received;
            self.push_select_result(value, handler);
            return Ok(());
        }
        let base = self.blocking_waiter()?;
        let select_state = WaitSet::select_state(base.clone());
        let mut registrations = Vec::new();
        for case in values {
            match case {
                RuntimeSelectCase::Receive { channel, handler } => {
                    #[cfg(feature = "concurrency")]
                    let wake = if self.fork_context().is_some() {
                        SelectWake::ForkReceive {
                            handler,
                            unsendable: Box::new(
                                self.error_at(RuntimeErrorKind::Fork, String::new()),
                            ),
                        }
                    } else {
                        SelectWake::Value { handler }
                    };
                    #[cfg(not(feature = "concurrency"))]
                    let wake = SelectWake::Value { handler };
                    Channel::park_receiver(
                        &mut states[locked(&channel)],
                        Waiter::select(select_state.clone(), wake),
                    );
                    registrations.push(WaitRegistration::ChannelReceive(channel));
                }
                RuntimeSelectCase::Send {
                    channel,
                    value,
                    handler,
                } => {
                    let waiter =
                        Waiter::select(select_state.clone(), SelectWake::Value { handler });
                    waiter.set_closed_send_error(self.error_at(
                        RuntimeErrorKind::InvalidCall,
                        "send on a closed channel".into(),
                    ));
                    Channel::park_sender(&mut states[locked(&channel)], waiter, value);
                    registrations.push(WaitRegistration::ChannelSend(channel));
                }
                #[cfg(feature = "concurrency")]
                RuntimeSelectCase::Await { task, handler } => {
                    task.wait_for(Waiter::select(
                        select_state.clone(),
                        SelectWake::TaskAwait {
                            handler,
                            observer: task.observer(),
                        },
                    ));
                    registrations.push(WaitRegistration::TaskAwait(task));
                }
                #[cfg(feature = "concurrency")]
                RuntimeSelectCase::After { deadline, handler } => {
                    let timers = self.nursery.timer_service();
                    let timer = timers.borrow_mut().register(
                        deadline,
                        Waiter::select(select_state.clone(), SelectWake::Value { handler }),
                    );
                    registrations.push(WaitRegistration::Timer(timers::TimerRegistration::new(
                        timers,
                        timer,
                        #[cfg(feature = "metrics")]
                        self.metrics.clone(),
                    )));
                }
                RuntimeSelectCase::Default { .. } => {}
            }
        }
        drop(states);
        let registrations = WaitSet::many(
            registrations,
            #[cfg(feature = "metrics")]
            self.metrics.clone(),
        );
        WaitSet::set_select_registrations(&select_state, registrations.clone());
        self.wait_registration = Some(registrations);
        self.stack.push(Value::Nil);
        self.frames_changed();
        self.suspension = Some(Suspension::Select {
            #[cfg(feature = "concurrency")]
            span: self.owned_span(None),
        });
        Ok(())
    }

    fn push_select_result(&mut self, value: Value, handler: Option<Value>) {
        self.stack
            .push(Value::list(vec![value, handler.unwrap_or(Value::Nil)]));
    }

    fn select_apply(&mut self, program: &Program) -> VmResult<()> {
        let selected = self.pop()?;
        let Value::List(values) = selected else {
            return Err(self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "select result is invalid".into(),
            ));
        };
        if values.len() != 2 {
            return Err(self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "select result has invalid arity".into(),
            ));
        }
        let value = values
            .get(0)
            .expect("select result arity was checked")
            .clone();
        let handler = values
            .get(1)
            .expect("select result arity was checked")
            .clone();
        if matches!(handler, Value::Nil) {
            self.stack.push(value);
        } else {
            self.stack.push(handler);
            self.stack.push(value);
            self.call(program, 1, None)?;
        }
        Ok(())
    }

    fn blocking_waiter(&self) -> VmResult<Waiter> {
        self.current_waiter.clone().ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidCall,
                "blocking operations require scheduler-owned execution".into(),
            )
        })
    }

    pub(super) fn invoke_native(
        &mut self,
        function: &NativeFunction,
        arguments: &[Value],
        resource_signature: Option<&ForeignResourceSignature>,
        span: Option<&SourceSpan>,
    ) -> VmResult<Value> {
        #[cfg(feature = "concurrency")]
        if self.view.is_some() {
            self.check_fork_native(function)?;
        }
        if let Some(signature) = resource_signature {
            self.validate_foreign_resource_arguments(function, signature, arguments, span)?;
        }
        let invocation = self.start_native(function, arguments);
        self.settle_native(function, invocation, resource_signature, span)
    }

    /// Calls `function` with `arguments`, which [`Vm::settle_native`] then
    /// makes a result or an error of.
    pub(super) fn start_native(
        &mut self,
        function: &NativeFunction,
        arguments: &[Value],
    ) -> NativeInvocation {
        #[cfg(feature = "concurrency")]
        let domain = self.domain;
        #[cfg(not(feature = "concurrency"))]
        let domain = 0;
        let invocation = function.invoke(arguments, domain);
        // A producer minted from a channel argument needs progress wakeups,
        // as a native-created channel result does.
        for argument in arguments {
            if let Value::Channel(channel) = argument
                && channel.has_native_producer()
            {
                self.progress.track_native_channel(channel);
            }
        }
        invocation
    }

    /// Watches a channel a native returned that a native producer feeds,
    /// for progress wakeups.
    pub(super) fn track_native_result(&mut self, value: &Value) {
        if let Value::Channel(channel) = value
            && channel.has_native_producer()
        {
            self.progress.track_native_channel(channel);
        }
    }

    /// What a call of `function` gave: its result, or the error it reports.
    pub(super) fn settle_native(
        &mut self,
        function: &NativeFunction,
        invocation: NativeInvocation,
        resource_signature: Option<&ForeignResourceSignature>,
        span: Option<&SourceSpan>,
    ) -> VmResult<Value> {
        match invocation {
            NativeInvocation::Result(value, resources) => {
                self.native_resources.register(resources);
                if let Some(signature) = resource_signature {
                    self.validate_foreign_resource_result(function, signature, &value, span)?;
                }
                self.track_native_result(&value);
                Ok(value)
            }
            NativeInvocation::NonFinite(resources) => {
                self.native_resources.register(resources);
                Err(self.error(
                    RuntimeErrorKind::NativeContract,
                    format!(
                        "native `{}` returned a non-finite number",
                        function.qualified_name()
                    ),
                    self.owned_span(span),
                ))
            }
            NativeInvocation::Error(error, resources) => {
                self.native_resources.register(resources);
                let (code, message, data) = error.into_parts();
                let mut error = self.error(
                    RuntimeErrorKind::Native,
                    format!("native `{}`: {message}", function.qualified_name()),
                    self.owned_span(span),
                );
                error.native = Some(Box::new(NativeErrorDetails { code, data }));
                Err(error)
            }
            NativeInvocation::ContractViolation(message) => Err(self.error(
                RuntimeErrorKind::NativeContract,
                message,
                self.owned_span(span),
            )),
        }
    }

    fn validate_foreign_resource_arguments(
        &self,
        function: &NativeFunction,
        signature: &ForeignResourceSignature,
        arguments: &[Value],
        span: Option<&SourceSpan>,
    ) -> VmResult<()> {
        for (index, value) in arguments.iter().enumerate() {
            let Some(expected) = signature.parameter_identity(index) else {
                continue;
            };
            self.validate_foreign_resource_value(function, expected, value, "argument", span)?;
        }
        Ok(())
    }

    fn validate_foreign_resource_result(
        &self,
        function: &NativeFunction,
        signature: &ForeignResourceSignature,
        value: &Value,
        span: Option<&SourceSpan>,
    ) -> VmResult<()> {
        if let Some((kinds, expected)) = signature.result_kinds()
            && !value.has_kind_in(kinds)
        {
            return Err(self.error(
                RuntimeErrorKind::AnnotationMismatch,
                format!(
                    "expected {expected}, got {}: the result of foreign `{}`",
                    value.type_name(),
                    function.qualified_name()
                ),
                self.owned_span(span),
            ));
        }
        let Some(expected) = signature.result_identity() else {
            return Ok(());
        };
        self.validate_foreign_resource_value(function, expected, value, "result", span)
    }

    fn validate_foreign_resource_value(
        &self,
        function: &NativeFunction,
        expected: (Option<&str>, &str),
        value: &Value,
        position: &str,
        span: Option<&SourceSpan>,
    ) -> VmResult<()> {
        let expected_module = expected.0.unwrap_or_else(|| function.module_name());
        let Value::NativeResource(resource) = value else {
            return Err(self.error(
                RuntimeErrorKind::NativeContract,
                format!(
                    "native `{}` returned a non-resource {position} where `{}.{}` is declared",
                    function.qualified_name(),
                    expected_module,
                    expected.1
                ),
                self.owned_span(span),
            ));
        };
        if resource.has_type_in_scope(function.resource_scope_id(), expected_module, expected.1) {
            return Ok(());
        }
        Err(self.error(
            RuntimeErrorKind::NativeContract,
            format!(
                "native `{}` returned the wrong resource type for its {position}; expected `{}.{}`",
                function.qualified_name(),
                expected_module,
                expected.1
            ),
            self.owned_span(span),
        ))
    }

    /// Places a builtin's named arguments at their parameters' positions.
    /// Builtins take no gaps: every parameter before the last one given must
    /// be given.
    fn bind_builtin_arguments(
        &self,
        builtin: Builtin,
        positional: Vec<Value>,
        named: Vec<(String, Value)>,
    ) -> VmResult<(Vec<Value>, Vec<bool>)> {
        let parameters = builtin.parameter_names();
        let mut bound = positional.into_iter().map(Some).collect::<Vec<_>>();
        for (name, value) in named {
            let slot = parameters
                .iter()
                .position(|parameter| *parameter == name)
                .ok_or_else(|| {
                    self.error_at(
                        RuntimeErrorKind::Name,
                        format!("unknown parameter `{name}`"),
                    )
                })?;
            if bound.len() <= slot {
                bound.resize_with(slot + 1, || None);
            }
            if bound[slot].is_some() {
                return Err(self.error_at(
                    RuntimeErrorKind::Arity,
                    format!("parameter `{name}` was assigned more than once"),
                ));
            }
            bound[slot] = Some(value);
        }
        let arguments = bound
            .into_iter()
            .enumerate()
            .map(|(slot, value)| {
                value.ok_or_else(|| {
                    self.error_at(
                        RuntimeErrorKind::Arity,
                        format!("missing argument for parameter `{}`", parameters[slot]),
                    )
                })
            })
            .collect::<VmResult<Vec<_>>>()?;
        let provided = vec![true; arguments.len()];
        Ok((arguments, provided))
    }

    fn bind_call_arguments(
        &self,
        _program: &Program,
        callee: &Value,
        mut positional: Vec<Value>,
        named: Vec<(String, Value)>,
    ) -> VmResult<(Vec<Value>, Vec<bool>)> {
        if let Value::Builtin(builtin) = callee
            && !named.is_empty()
        {
            return self.bind_builtin_arguments(*builtin, positional, named);
        }
        let Value::Closure(closure) = callee else {
            if named.is_empty() {
                return Ok((positional.clone(), vec![true; positional.len()]));
            }
            return Err(self.error_at(
                RuntimeErrorKind::Arity,
                "native functions do not accept named arguments".into(),
            ));
        };
        let closure_program = &*closure.program;
        let chunk = closure_program.chunk(closure.chunk).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "closure references missing chunk".into(),
            )
        })?;
        if chunk.parameters.is_empty() {
            if chunk.arity != 0 {
                return Ok((positional.clone(), vec![true; positional.len()]));
            }
            if positional.is_empty() && named.is_empty() {
                return Ok((Vec::new(), Vec::new()));
            }
            return Err(self.error_at(
                RuntimeErrorKind::Arity,
                format!("`{}` expects no arguments", chunk.name),
            ));
        }
        let variadic = chunk
            .parameters
            .last()
            .filter(|parameter| parameter.variadic);
        let fixed = chunk.parameters.len() - usize::from(variadic.is_some());
        if positional.len() > chunk.parameters.len() && variadic.is_none() {
            return Err(self.error_at(
                RuntimeErrorKind::Arity,
                format!("`{}` received too many positional arguments", chunk.name),
            ));
        }
        let rest = positional.split_off(fixed.min(positional.len()));
        let mut bound = positional.into_iter().map(Some).collect::<Vec<_>>();
        bound.resize_with(chunk.parameters.len(), || None);
        for (name, value) in named {
            let slot = chunk
                .parameters
                .iter()
                .position(|parameter| parameter.name == name)
                .ok_or_else(|| {
                    self.error_at(
                        RuntimeErrorKind::Name,
                        format!("unknown parameter `{name}`"),
                    )
                })?;
            if bound[slot].is_some() {
                return Err(self.error_at(
                    RuntimeErrorKind::Arity,
                    format!("parameter `{name}` was assigned more than once"),
                ));
            }
            if chunk.parameters[slot].variadic && !matches!(value, Value::List(_)) {
                return Err(self.error_at(
                    RuntimeErrorKind::Type,
                    format!("variadic parameter `{name}` expects a list"),
                ));
            }
            bound[slot] = Some(value);
        }
        if variadic.is_some() && bound[fixed].is_none() {
            bound[fixed] = Some(Value::List(List::from_values(rest)));
        }
        let provided = bound.iter().map(Option::is_some).collect::<Vec<_>>();
        let values = bound
            .into_iter()
            .enumerate()
            .map(|(slot, value)| {
                value
                    .or_else(|| chunk.parameters[slot].has_default.then_some(Value::Nil))
                    .ok_or_else(|| {
                        self.error_at(
                            RuntimeErrorKind::Arity,
                            format!(
                                "missing required parameter `{}`",
                                chunk.parameters[slot].name
                            ),
                        )
                    })
            })
            .collect::<VmResult<Vec<_>>>()?;
        Ok((values, provided))
    }

    fn bind_overload_arguments(
        &self,
        program: &Program,
        overloads: &[Value],
        positional: &[Value],
        named: &[NamedArgument],
    ) -> VmResult<(Value, Vec<Value>, Vec<bool>)> {
        let mut error = None;
        // The first member whose parameters accept the arguments by kind, or
        // else the first that binds them, whose entry check then fails.
        let mut first_bound = None;
        for callee in overloads {
            let callee = callee
                .resolve_in(self)
                .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))?;
            match self.bind_call_arguments(program, &callee, positional.to_vec(), named.to_vec()) {
                Ok((arguments, provided)) => {
                    if parameters_accept(&callee, &arguments, &provided) {
                        return Ok((callee, arguments, provided));
                    }
                    first_bound.get_or_insert((callee, arguments, provided));
                }
                Err(next) => error = Some(next),
            }
        }
        if let Some(bound) = first_bound {
            return Ok(bound);
        }
        Err(error.unwrap_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidCall,
                "overload set is empty".into(),
            )
        }))
    }

    fn bind_selected_overload_arguments(
        &self,
        program: &Program,
        overloads: &[Value],
        selected: &CallableIdentity,
        positional: &[Value],
        named: &[NamedArgument],
    ) -> VmResult<(Value, Vec<Value>, Vec<bool>)> {
        for callee in overloads {
            let callee = callee
                .resolve_in(self)
                .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))?;
            if !self.has_callable_identity(&callee, selected) {
                continue;
            }
            let (arguments, provided) =
                self.bind_call_arguments(program, &callee, positional.to_vec(), named.to_vec())?;
            return Ok((callee, arguments, provided));
        }
        Err(self.error_at(
            RuntimeErrorKind::InvalidCall,
            "selected callable signature is no longer present in the live binding".into(),
        ))
    }

    #[cfg(feature = "metrics")]
    fn record_frame(&self, _local_count: usize) {
        let mut metrics = self.metrics.borrow_mut();
        metrics.frames_created += 1;
    }

    #[cfg(feature = "metrics")]
    fn record_local_cell(&self) {
        self.metrics.borrow_mut().local_binding_cells_created += 1;
    }

    #[cfg_attr(not(feature = "metrics"), allow(clippy::unused_self))]
    pub(super) fn record_frame_locals(&self, capacity: usize, arguments: usize, reused: bool) {
        #[cfg(feature = "metrics")]
        {
            let mut metrics = self.metrics.borrow_mut();
            metrics.frame_local_vectors_created += 1;
            metrics.frame_local_vectors_reused += usize::from(reused);
            metrics.frame_local_capacity_total += capacity;
            metrics.argument_values_copied_to_locals += arguments;
        }
        #[cfg(not(feature = "metrics"))]
        let _ = (capacity, arguments, reused);
    }

    #[cfg_attr(not(feature = "metrics"), allow(clippy::unused_self))]
    pub(super) fn record_local_argument_writes(&self, arguments: usize) {
        #[cfg(feature = "metrics")]
        {
            self.metrics.borrow_mut().argument_values_copied_to_locals += arguments;
        }
        #[cfg(not(feature = "metrics"))]
        let _ = arguments;
    }

    fn frame_provided(&self, provided: Option<Vec<bool>>) -> ProvidedArguments {
        let Some(provided) = provided else {
            return ProvidedArguments::All;
        };
        self.record_provided_argument_bitmap(provided.capacity());
        ProvidedArguments::Bitmap(provided)
    }

    pub(super) fn provided_bitmap(&self, provided: Vec<bool>) -> ProvidedArguments {
        self.record_provided_argument_bitmap(provided.capacity());
        ProvidedArguments::Bitmap(provided)
    }

    #[cfg_attr(not(feature = "metrics"), allow(clippy::unused_self))]
    fn record_provided_argument_bitmap(&self, capacity: usize) {
        #[cfg(feature = "metrics")]
        {
            let mut metrics = self.metrics.borrow_mut();
            metrics.provided_argument_bitmaps_created += 1;
            metrics.provided_argument_bitmap_capacity_total += capacity;
        }
        #[cfg(not(feature = "metrics"))]
        let _ = capacity;
    }

    #[cfg_attr(not(feature = "metrics"), allow(clippy::unused_self))]
    fn record_defer_scope_stack(&self, entries: usize) {
        #[cfg(feature = "metrics")]
        {
            let mut metrics = self.metrics.borrow_mut();
            metrics.defer_scope_stacks_created += 1;
            metrics.defer_scope_entries_materialized += entries;
        }
        #[cfg(not(feature = "metrics"))]
        let _ = entries;
    }

    #[cfg_attr(not(feature = "metrics"), allow(clippy::unused_self))]
    fn record_closure_argument_vector(&self) {
        #[cfg(feature = "metrics")]
        {
            self.metrics.borrow_mut().closure_argument_vectors_created += 1;
        }
    }

    #[cfg_attr(not(feature = "metrics"), allow(clippy::unused_self))]
    fn record_exact_positional_stack_local_initialization(&self, arguments: usize) {
        #[cfg(feature = "metrics")]
        {
            self.metrics
                .borrow_mut()
                .exact_positional_stack_local_initializations += arguments;
        }
        #[cfg(not(feature = "metrics"))]
        let _ = arguments;
    }

    #[cfg_attr(not(feature = "metrics"), allow(clippy::unused_self))]
    pub(super) fn record_recur_local_vector(&self, reused: bool) {
        #[cfg(feature = "metrics")]
        {
            let mut metrics = self.metrics.borrow_mut();
            if reused {
                metrics.recur_local_vectors_reused += 1;
            } else {
                metrics.recur_local_vectors_replaced += 1;
            }
        }
        #[cfg(not(feature = "metrics"))]
        let _ = reused;
    }

    #[cfg(feature = "metrics")]
    pub(super) fn record_exact_positional_recur_restart(&self) {
        self.metrics.borrow_mut().exact_positional_recur_restarts += 1;
    }

    #[cfg(feature = "metrics")]
    pub(super) fn record_generic_recur_argument_binding(&self) {
        self.metrics.borrow_mut().generic_recur_argument_bindings += 1;
    }

    #[cfg(feature = "metrics")]
    fn record_exact_positional_closure_call(&self) {
        self.metrics.borrow_mut().exact_positional_closure_calls += 1;
    }

    #[cfg(feature = "metrics")]
    fn record_generic_call_argument_binding(&self) {
        self.metrics.borrow_mut().generic_call_argument_bindings += 1;
    }

    #[cfg(feature = "metrics")]
    pub(super) fn record_collection_construction(&self, elements: usize) {
        let mut metrics = self.metrics.borrow_mut();
        metrics.collection_constructions += 1;
        metrics.collection_elements_constructed += elements;
    }

    #[cfg(feature = "metrics")]
    fn record_collection_update(&self, copied: usize, unique_owner: bool) {
        let mut metrics = self.metrics.borrow_mut();
        metrics.collection_updates += 1;
        if unique_owner {
            metrics.collection_unique_owner_updates += 1;
        } else {
            metrics.collection_elements_copied += copied;
            metrics.collection_shared_owner_updates += 1;
        }
    }

    #[cfg(feature = "metrics")]
    fn record_collection_slice(&self) {
        self.metrics.borrow_mut().collection_slices += 1;
    }

    #[cfg(feature = "metrics")]
    fn record_list_view_materialization(&self, list: &List) {
        if list.is_view() {
            let mut metrics = self.metrics.borrow_mut();
            metrics.list_views_materialized += 1;
            metrics.list_view_elements_materialized += list.len();
        }
    }

    #[cold]
    #[inline(never)]
    /// The error for a stalled program. When this VM has nothing of its own
    /// to wait for, the blocked work is a child task's, reported where it
    /// waits.
    fn blocked_error(&self) -> RuntimeError {
        #[cfg(feature = "concurrency")]
        if self.suspension.is_none()
            && let Some(error) = self.nursery.first_blocked_error()
        {
            return error;
        }
        self.suspended_error()
    }

    /// The error for this VM, suspended and never to resume, located at the
    /// `select` it waits in when one is recorded.
    fn suspended_error(&self) -> RuntimeError {
        #[cfg(feature = "concurrency")]
        let span = match &self.suspension {
            Some(Suspension::Select { span: Some(span) }) => Some(span.clone()),
            _ => self.owned_span(None),
        };
        #[cfg(not(feature = "concurrency"))]
        let span = self.owned_span(None);
        self.error(
            RuntimeErrorKind::InvalidCall,
            BLOCKED_TASK_MESSAGE.into(),
            span,
        )
    }

    fn error_at(&self, kind: RuntimeErrorKind, message: String) -> RuntimeError {
        self.error(kind, message, self.owned_span(None))
    }

    fn owned_span(&self, span: Option<&SourceSpan>) -> Option<SourceSpan> {
        let span = span.or_else(|| self.active_span());
        #[cfg(feature = "metrics")]
        if span.is_some() {
            let mut metrics = self.metrics.borrow_mut();
            metrics.source_span_clones += 1;
        }
        span.cloned()
    }

    /// Retains a compact caller instruction reference whenever this call is
    /// entered by the dispatch loop. The caller frame owns the corresponding
    /// program until this frame returns, so diagnostics can resolve it lazily.
    fn frame_call_span(&self) -> Option<CallSpan> {
        let frame = self.frames.last()?;
        Self::executing_span(frame).map(CallSpan::Instruction)
    }

    /// The span of the instruction `frame` is executing. The dispatch loop
    /// stores `ip` past each instruction before running it, so the span is
    /// looked up only when a diagnostic needs it.
    fn executing_span(frame: &Frame) -> Option<SpanId> {
        let index = frame.ip.checked_sub(1)?;
        frame
            .program()
            .chunk(frame.closure.chunk)?
            .code
            .get(index)?
            .span
    }

    fn active_span(&self) -> Option<&SourceSpan> {
        let span = self
            .frames
            .last()
            .and_then(|frame| frame.program().span(Self::executing_span(frame)?));
        #[cfg(feature = "metrics")]
        if span.is_some() {
            self.metrics.borrow_mut().source_span_lookups += 1;
        }
        span
    }
}
