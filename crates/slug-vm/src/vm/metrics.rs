//! Counters a host reads after an invocation: the VM's layout, and, in
//! counting builds, what each run created and did.

#[cfg(feature = "concurrency")]
use super::TaskExecution;
use super::Vm;
use super::frames::{Frame, LocalSlot};
use crate::Value;
#[cfg(feature = "metrics")]
use crate::collections::List;
#[cfg(feature = "metrics")]
use crate::sync::Rc;
use crate::value::Closure;
#[cfg(feature = "concurrency")]
use crate::value::Task;
#[cfg(feature = "concurrency")]
use crate::value::task_state_layout;
use core::mem;
#[cfg(feature = "metrics")]
use core::time::Duration;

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

impl Vm {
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

    /// Returns counters for the most recent public VM invocation.
    #[must_use]
    #[cfg(feature = "metrics")]
    pub fn metrics(&self) -> VmMetrics {
        self.metrics.borrow().clone()
    }

    #[cfg_attr(not(feature = "metrics"), allow(clippy::unused_self))]
    pub(super) fn reset_metrics(&mut self) {
        #[cfg(feature = "metrics")]
        self.metrics.borrow_mut().clone_from(&VmMetrics::default());
    }

    #[cfg(feature = "metrics")]
    pub(super) fn record_add(&self, left: &Value, right: &Value) {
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
    pub(super) fn record_subtract(&self, left: &Value) {
        if let Value::Map(entries) = left {
            self.record_collection_update(entries.len(), entries.is_uniquely_owned());
        }
    }

    #[cfg(feature = "metrics")]
    pub(super) fn record_list_append(&self, list: &Value) {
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
    pub(super) fn record_copy(&self, value: &Value) {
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

    #[cfg(feature = "metrics")]
    pub(super) fn record_frame(&self, _local_count: usize) {
        let mut metrics = self.metrics.borrow_mut();
        metrics.frames_created += 1;
    }

    #[cfg(feature = "metrics")]
    pub(super) fn record_local_cell(&self) {
        self.metrics.borrow_mut().local_binding_cells_created += 1;
    }

    #[cfg_attr(not(feature = "metrics"), allow(clippy::unused_self))]
    pub(crate) fn record_frame_locals(&self, capacity: usize, arguments: usize, reused: bool) {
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
    pub(crate) fn record_local_argument_writes(&self, arguments: usize) {
        #[cfg(feature = "metrics")]
        {
            self.metrics.borrow_mut().argument_values_copied_to_locals += arguments;
        }
        #[cfg(not(feature = "metrics"))]
        let _ = arguments;
    }

    #[cfg_attr(not(feature = "metrics"), allow(clippy::unused_self))]
    pub(super) fn record_provided_argument_bitmap(&self, capacity: usize) {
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
    pub(super) fn record_defer_scope_stack(&self, entries: usize) {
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
    pub(super) fn record_closure_argument_vector(&self) {
        #[cfg(feature = "metrics")]
        {
            self.metrics.borrow_mut().closure_argument_vectors_created += 1;
        }
    }

    #[cfg_attr(not(feature = "metrics"), allow(clippy::unused_self))]
    pub(super) fn record_exact_positional_stack_local_initialization(&self, arguments: usize) {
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
    pub(crate) fn record_recur_local_vector(&self, reused: bool) {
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
    pub(crate) fn record_exact_positional_recur_restart(&self) {
        self.metrics.borrow_mut().exact_positional_recur_restarts += 1;
    }

    #[cfg(feature = "metrics")]
    pub(crate) fn record_generic_recur_argument_binding(&self) {
        self.metrics.borrow_mut().generic_recur_argument_bindings += 1;
    }

    #[cfg(feature = "metrics")]
    pub(super) fn record_exact_positional_closure_call(&self) {
        self.metrics.borrow_mut().exact_positional_closure_calls += 1;
    }

    #[cfg(feature = "metrics")]
    pub(super) fn record_generic_call_argument_binding(&self) {
        self.metrics.borrow_mut().generic_call_argument_bindings += 1;
    }

    #[cfg(feature = "metrics")]
    pub(crate) fn record_collection_construction(&self, elements: usize) {
        let mut metrics = self.metrics.borrow_mut();
        metrics.collection_constructions += 1;
        metrics.collection_elements_constructed += elements;
    }

    #[cfg(feature = "metrics")]
    pub(super) fn record_collection_update(&self, copied: usize, unique_owner: bool) {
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
    pub(super) fn record_collection_slice(&self) {
        self.metrics.borrow_mut().collection_slices += 1;
    }

    #[cfg(feature = "metrics")]
    pub(super) fn record_list_view_materialization(&self, list: &List) {
        if list.is_view() {
            let mut metrics = self.metrics.borrow_mut();
            metrics.list_views_materialized += 1;
            metrics.list_view_elements_materialized += list.len();
        }
    }
}
