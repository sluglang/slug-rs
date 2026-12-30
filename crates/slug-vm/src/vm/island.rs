//! Forks on worker threads: each runs as an island, a VM with a scheduler of
//! its own, linked to the thread that made it only by its result, channel
//! wakes, cancellation, and forwarded host calls.
//!
//! See "Phase 4" in `docs/planning/fork-tasks.md`.

use alloc::{boxed::Box, collections::VecDeque, string::String, sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, OnceLock, PoisonError};

use super::{
    RootWaiter, TaskExecution, Vm, VmResult, Waiter, progress::ProgressDriver, scheduler::Nursery,
};
use crate::platform::HashMap;
use crate::{
    EmptyVmConfiguration, NativeDescriptorError, NativeFunction, NativeResourceRegistry, Value,
    VmConfiguration, VmHost, VmHostError, VmModuleDescription, VmModuleExports,
    scheduler_signal::ProgressSignal,
    sync::{Rc, Sendable},
    value::Task,
};

type Job = Sendable<Box<dyn FnOnce()>>;

/// Work carried to one thread from others: wakes of the executions it owns,
/// settled forks, and host requests. Every thread has one, and every
/// progress driver on a thread waits on its signal, so a post wakes
/// whichever is waiting.
pub(crate) struct Inbox {
    queue: Mutex<VecDeque<Job>>,
    /// Host calls from forks, which a busy thread serves at its next call,
    /// return, or `recur` rather than only when it waits (see `attention`).
    requests: Mutex<VecDeque<Job>>,
    /// What every VM on this thread checks at those points, in one load:
    /// [`REQUESTED`] while host calls are queued, and [`CANCELLED`] once this
    /// island's fork is cancelled.
    attention: AtomicU8,
    signal: Arc<ProgressSignal>,
    /// Forks started from this thread that have not reported back.
    remote: AtomicUsize,
    /// The group of the driver asleep on this thread until another wakes
    /// it, which a post counts as awake again.
    sleeper: Mutex<Option<Arc<Group>>>,
}

/// The threads running one program: its root and the islands of its forks.
/// Each counts as active unless it sleeps until another wakes it, so when
/// none is active, none ever will be: a deadlock, which the root reports.
pub(crate) struct Group {
    active: AtomicUsize,
    /// The program's islands that have not finished: what its run, or its
    /// VM's shutdown, waits for, rather than every fork of its thread,
    /// which may belong to another VM there.
    islands: AtomicUsize,
    deadlocked: AtomicBool,
    root: Arc<Inbox>,
}

impl Group {
    pub(crate) fn new(root: Arc<Inbox>) -> Self {
        Self {
            active: AtomicUsize::new(1),
            islands: AtomicUsize::new(0),
            deadlocked: AtomicBool::new(false),
            root,
        }
    }

    /// A thread of the program counts as active, as when it wakes.
    fn join(&self) {
        self.active.fetch_add(1, Ordering::AcqRel);
    }

    fn leave(&self) {
        self.active.fetch_sub(1, Ordering::AcqRel);
    }

    /// A fork starts on an island of this program, which is active.
    fn island_started(&self) {
        self.islands.fetch_add(1, Ordering::AcqRel);
        self.join();
    }

    /// An island of this program has finished, its last work posted. The
    /// root hears of it too, wherever it was started, since it may be
    /// waiting for the program's last island.
    fn island_finished(&self) {
        self.leave();
        self.islands.fetch_sub(1, Ordering::AcqRel);
        self.root.signal.notify();
    }

    /// Runs what this thread is posted, including the destruction of
    /// resources the program's forks let go of last, until every island of
    /// the program has finished. An island waits for its own forks before
    /// it finishes, so none is missed.
    pub(crate) fn join_islands(&self, inbox: &Inbox) {
        let waiter = inbox.signal.blocking_waiter();
        loop {
            let observed = inbox.signal.snapshot();
            inbox.drain();
            if self.islands.load(Ordering::Acquire) == 0 {
                break;
            }
            waiter.wait(&inbox.signal, observed, None);
        }
        // An island posts its last work before it stops counting.
        inbox.drain();
    }

    pub(crate) fn deadlocked(&self) -> bool {
        self.deadlocked.load(Ordering::Acquire)
    }

    pub(crate) fn report_deadlock(&self) {
        self.deadlocked.store(true, Ordering::Release);
        self.root.signal.notify();
    }
}

/// The control of the fork running on this thread: what its waits and
/// the forks it starts belong to. `None` on a thread no fork runs on.
pub(crate) fn current_island() -> Option<Arc<IslandControl>> {
    ISLAND.with(|island| island.borrow().clone())
}

/// [`Inbox::attention`]: host calls are queued.
const REQUESTED: u8 = 1;
/// [`Inbox::attention`]: the fork on this island is cancelled.
const CANCELLED: u8 = 2;
/// [`Inbox::attention`]: the profiler asks for a sample.
const SAMPLE: u8 = 4;

std::thread_local! {
    static CURRENT: Arc<Inbox> = Arc::new(Inbox::new());
    /// Set on a worker whose island could not be cleaned up after a panic:
    /// it ends rather than take another.
    static RETIRE: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
    /// The control of the fork whose island runs on this thread, if one does.
    static ISLAND: core::cell::RefCell<Option<Arc<IslandControl>>> =
        const { core::cell::RefCell::new(None) };
}

impl Inbox {
    fn new() -> Self {
        Self {
            queue: Mutex::new(VecDeque::new()),
            requests: Mutex::new(VecDeque::new()),
            attention: AtomicU8::new(0),
            signal: Arc::new(ProgressSignal::new()),
            remote: AtomicUsize::new(0),
            sleeper: Mutex::new(None),
        }
    }

    /// Marks this thread's driver asleep in `group` until woken: `None` when
    /// work was posted to it meanwhile, so it must not sleep, or else
    /// whether it was the last active thread of the group, a deadlock.
    ///
    /// A post that arrives before the mark is in the queue, and one after it
    /// counts the thread awake again, so the check below misses neither.
    pub(crate) fn begin_sleep(&self, group: &Arc<Group>) -> Option<bool> {
        let mut sleeper = self.sleeper.lock().unwrap_or_else(PoisonError::into_inner);
        *sleeper = Some(group.clone());
        let last = group.active.fetch_sub(1, Ordering::AcqRel) == 1;
        let pending = !self
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
            || !self
                .requests
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty();
        if pending {
            *sleeper = None;
            group.join();
            return None;
        }
        Some(last)
    }

    /// Counts this thread's driver as awake again, unless a post already did.
    pub(crate) fn end_sleep(&self) {
        if let Some(group) = self
            .sleeper
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            group.join();
        }
    }

    /// This thread's inbox.
    pub(crate) fn current() -> Arc<Self> {
        CURRENT
            .try_with(Arc::clone)
            .unwrap_or_else(|_| Arc::new(Self::new()))
    }

    pub(crate) fn is_current(&self) -> bool {
        CURRENT
            .try_with(|current| core::ptr::eq(Arc::as_ptr(current), self))
            .unwrap_or(false)
    }

    pub(crate) fn signal(&self) -> &Arc<ProgressSignal> {
        &self.signal
    }

    /// Carries `work` to this inbox's thread, which runs it when it next
    /// makes progress. It may hold values and scheduler state of that thread
    /// (see `Sendable`).
    pub(crate) fn post(&self, work: impl FnOnce() + 'static) {
        self.queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(Sendable::new(Box::new(work)));
        // Awake from now on: the work is pending until the thread runs it.
        self.end_sleep();
        self.signal.notify();
    }

    /// Carries a host call from a fork to this inbox's thread, which runs it
    /// at its next safe point, busy or waiting.
    fn request(&self, work: impl FnOnce() + 'static) {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(Sendable::new(Box::new(work)));
        self.attention.fetch_or(REQUESTED, Ordering::Release);
        self.end_sleep();
        self.signal.notify();
    }

    /// Whether a VM on this thread must stop at its next safe point: to
    /// serve host calls, or because its fork is cancelled. One relaxed load;
    /// `attend` synchronizes.
    #[inline]
    pub(crate) fn needs_attention(&self) -> bool {
        self.attention.load(Ordering::Relaxed) != 0
    }

    /// The flag [`Self::needs_attention`] reads, for native code that
    /// reads it itself.
    #[cfg(feature = "native-hooks")]
    pub(crate) fn attention_flag(&self) -> &AtomicU8 {
        &self.attention
    }

    /// Asks the VM on this thread for a profile sample. It does not wake the
    /// thread: one that sleeps has nothing to sample.
    pub(crate) fn raise_sample(&self) {
        self.attention.fetch_or(SAMPLE, Ordering::Release);
    }

    /// Whether a profile sample has been asked for and not yet taken.
    #[cfg(feature = "native-hooks")]
    #[inline]
    pub(crate) fn sample_pending(&self) -> bool {
        self.attention.load(Ordering::Relaxed) & SAMPLE != 0
    }

    /// Takes the request for a profile sample, if there is one.
    pub(crate) fn take_sample_request(&self) -> bool {
        self.attention.fetch_and(!SAMPLE, Ordering::AcqRel) & SAMPLE != 0
    }

    /// Runs the host calls queued so far; whether there were any.
    pub(crate) fn serve_requests(&self) -> bool {
        // Cleared before the queue is read: a request queued after this is
        // either served below or raises the flag again.
        self.attention.fetch_and(!REQUESTED, Ordering::AcqRel);
        let mut ran = false;
        loop {
            let work = self
                .requests
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_front();
            let Some(work) = work else {
                return ran;
            };
            ran = true;
            (work.into_inner())();
        }
    }

    /// Runs the work posted so far; whether there was any.
    pub(crate) fn drain(&self) -> bool {
        let mut ran = self.serve_requests();
        loop {
            let work = self
                .queue
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_front();
            let Some(work) = work else {
                return ran;
            };
            ran = true;
            (work.into_inner())();
        }
    }

    /// Whether a fork started from this thread may still post to it.
    pub(crate) fn has_remote(&self) -> bool {
        self.remote.load(Ordering::Acquire) > 0
    }

    /// Runs what this thread's forks post, including the destruction of
    /// resources they let go of last, until every one has reported back.
    pub(crate) fn join_remote(&self) {
        let waiter = self.signal.blocking_waiter();
        loop {
            let observed = self.signal.snapshot();
            self.drain();
            if !self.has_remote() {
                break;
            }
            waiter.wait(&self.signal, observed, None);
        }
        // A fork posts its last work before it stops counting.
        self.drain();
    }
}

impl Drop for Inbox {
    /// Work left for a thread that is gone is never run, and not dropped
    /// here, perhaps on another thread: it may hold that thread's values,
    /// such as a resource's payload awaiting destruction.
    fn drop(&mut self) {
        let queue = core::mem::take(self.queue.get_mut().unwrap_or_else(PoisonError::into_inner));
        let requests = core::mem::take(
            self.requests
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner),
        );
        core::mem::forget(queue);
        core::mem::forget(requests);
    }
}

/// What a fork's spawner and its island share: whether it was cancelled,
/// and the island's inbox, to wake it when it is.
pub(crate) struct IslandControl {
    cancelled: AtomicBool,
    /// Set once a cancelled island runs what it deferred, which may call its
    /// host as any code may.
    ending: AtomicBool,
    /// Set once the island has nothing left to run.
    finished: AtomicBool,
    inbox: OnceLock<Arc<Inbox>>,
    /// The control of the fork that started this one, if a fork did.
    parent: Option<Arc<IslandControl>>,
}

impl IslandControl {
    fn new(parent: Option<Arc<IslandControl>>) -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            ending: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            inbox: OnceLock::new(),
            parent,
        }
    }

    /// Whether this fork or one it runs inside was cancelled: what it waits
    /// for can never reach it, even before its island has stopped and left
    /// the queues it waits in, or before a cancelled fork's island has
    /// cancelled this one.
    pub(crate) fn abandoned(&self) -> bool {
        let mut control = self;
        loop {
            if control.cancelled() {
                return true;
            }
            match &control.parent {
                Some(parent) => control = parent,
                None => return false,
            }
        }
    }

    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        // Pairs with the fence in `run`: either this sees the island's inbox,
        // or the island sees the flag once it has set it.
        core::sync::atomic::fence(Ordering::SeqCst);
        if let Some(inbox) = self.inbox.get() {
            inbox.attention.fetch_or(CANCELLED, Ordering::Release);
            inbox.signal.notify();
        }
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub(super) fn begin_ending(&self) {
        self.ending.store(true, Ordering::Release);
    }

    fn ending(&self) -> bool {
        self.ending.load(Ordering::Acquire)
    }

    fn finish(&self) {
        self.finished.store(true, Ordering::Release);
    }

    /// Waits on the spawner's thread, whose inbox this is, until the cancelled
    /// island has run what it deferred, serving the host calls that makes.
    pub(crate) fn wait_until_finished(&self) {
        let inbox = Inbox::current();
        let waiter = inbox.signal.blocking_waiter();
        loop {
            let observed = inbox.signal.snapshot();
            // Read first, so that what the island asked for before it
            // finished is served.
            let finished = self.finished.load(Ordering::Acquire);
            inbox.serve_requests();
            if finished {
                return;
            }
            waiter.wait(&inbox.signal, observed, None);
        }
    }
}

/// How many forks may run at once in this process, each on a thread of its
/// own (see [`set_fork_limit`]).
const DEFAULT_FORK_LIMIT: usize = 256;

static FORK_LIMIT: AtomicUsize = AtomicUsize::new(DEFAULT_FORK_LIMIT);

/// Islands running now, each holding a worker thread.
static RUNNING: AtomicUsize = AtomicUsize::new(0);

/// Sets how many forks may run at once in this process, 256 unless set; at
/// least one. A fork started beyond it fails with a fork error, rather than
/// waiting, since the forks running might be waiting for it. Each running
/// fork holds a thread, which is what the limit bounds: forks that wait
/// sleep and cost no processor time, so the limit is well above the number
/// of cores, and a program pacing work to the cores does so with
/// `nursery limit`.
pub fn set_fork_limit(limit: usize) {
    FORK_LIMIT.store(limit.max(1), Ordering::Release);
}

/// How many forks may run at once in this process.
#[must_use]
pub fn fork_limit() -> usize {
    FORK_LIMIT.load(Ordering::Acquire)
}

/// Takes one of the running forks' places, if one is free.
fn reserve_place() -> bool {
    let limit = fork_limit();
    RUNNING
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |running| {
            (running < limit).then_some(running + 1)
        })
        .is_ok()
}

fn release_place() {
    RUNNING.fetch_sub(1, Ordering::AcqRel);
}

/// Ships `task`, a fork its nursery has admitted, to an island on a worker
/// thread. Returns whether it took the task: shipped, or failed because no
/// fork may start now; `false` leaves a fork not yet admitted queued.
pub(super) fn ship(task: &Rc<Task>) -> bool {
    let control = Arc::new(IslandControl::new(current_island()));
    // Kept to say that an island which cannot start has finished.
    let shared = control.clone();
    let Some(execution) = task.take_for_island(&control) else {
        return false;
    };
    // Built here, where the fork's start is still known, for either failure.
    let mut failure = execution
        .vm
        .error_at(crate::RuntimeErrorKind::Fork, String::new());
    if !reserve_place() {
        drop(execution);
        failure.message = alloc::format!(
            "this fork cannot start: {} forks are running already, the most this program may run at once; start fewer at a time, such as with `nursery limit`",
            fork_limit()
        );
        shared.finish();
        task.cancel(&failure);
        return true;
    }
    let parent = Inbox::current();
    let (inputs, link) = ForkInputs::take(execution, task.clone(), parent.clone(), control);
    // The host's arguments cross to the worker: a host may give any value.
    if let Some((_, argument_map)) = &inputs.configuration
        && let Some(reason) = super::fork::unsendable(argument_map, &crate::value::running_reader)
    {
        drop((inputs, link));
        release_place();
        failure.message = alloc::format!(
            "this fork cannot start: the host's argument map holds {reason}, which a fork cannot receive"
        );
        shared.finish();
        task.cancel(&failure);
        return true;
    }
    link.group.island_started();
    parent.remote.fetch_add(1, Ordering::AcqRel);
    #[cfg(all(debug_assertions, feature = "threads", not(target_os = "none")))]
    crate::sync::solo_check::fork_started();
    let group = link.group.clone();
    let package = Sendable::new((inputs, link));
    let started = submit(Sendable::new(Box::new(move || {
        let (inputs, link) = package.into_inner();
        run(inputs, link);
    })));
    if let Err(error) = started {
        // The package, and the task handle in it, dropped here with the job.
        group.island_finished();
        parent.remote.fetch_sub(1, Ordering::AcqRel);
        #[cfg(all(debug_assertions, feature = "threads", not(target_os = "none")))]
        crate::sync::solo_check::fork_ended();
        release_place();
        failure.message =
            alloc::format!("this fork cannot start: no thread could be started for it: {error}");
        shared.finish();
        task.cancel(&failure);
    }
    true
}

/// Everything a fork's island is built from, and all that crosses to its
/// worker for the island to own: the code it runs and what it may see.
/// Nothing of the spawner's scheduler, resources, or counters is in it.
struct ForkInputs {
    closure: crate::sync::Code<crate::value::Closure>,
    /// Where the fork was started, for its errors' call stacks.
    span: Option<crate::SourceSpan>,
    view: Option<Rc<super::fork::TaskView>>,
    domain: u32,
    /// The island's own registry of module variables.
    variables: crate::ModuleVariables,
    /// The host's arguments, read on the spawner's thread, which owns the
    /// host; `None` without a host.
    configuration: Option<(Vec<String>, Value)>,
    /// What the spawner's profile shares with the island, if it has one.
    profile: super::profile::Link,
}

/// What stays the spawner's while its fork runs: the island touches these
/// only to post work back to the spawner's thread, which alone uses them.
struct ParentLink {
    /// The spawner's host, which the island's forwards host calls to.
    host: Option<Rc<dyn VmHost>>,
    task: Rc<Task>,
    parent: Arc<Inbox>,
    control: Arc<IslandControl>,
    group: Arc<Group>,
    #[cfg(feature = "metrics")]
    counts: Counts,
}

impl ForkInputs {
    /// Takes a fork's inputs from the execution its spawner prepared,
    /// dropping the rest of that execution here, on the spawner's thread.
    fn take(
        execution: TaskExecution,
        task: Rc<Task>,
        parent: Arc<Inbox>,
        control: Arc<IslandControl>,
    ) -> (Self, ParentLink) {
        let vm = &execution.vm;
        let frame = vm
            .frames
            .first()
            .expect("a fork's execution starts with its closure's frame");
        let span = match &frame.call_span {
            Some(super::frames::CallSpan::Owned(span)) => Some((**span).clone()),
            _ => None,
        };
        let configuration = vm.host.as_ref().map(|host| {
            let configuration = host.configuration();
            (
                configuration.arguments().to_vec(),
                configuration.argument_map(),
            )
        });
        let inputs = Self {
            closure: frame.closure.clone(),
            span,
            view: vm.view.clone(),
            domain: vm.domain,
            variables: vm.variables.island_copy(),
            configuration,
            profile: super::profile::fork_link(vm),
        };
        let link = ParentLink {
            host: vm.host.clone(),
            task,
            parent,
            control,
            group: vm.progress.group().clone(),
            #[cfg(feature = "metrics")]
            counts: Counts {
                metrics: vm.metrics.clone(),
            },
        };
        // The rest is the spawner's, released on its thread.
        drop(execution);
        (inputs, link)
    }

    /// The island's VM, built on its worker from these inputs alone and
    /// the worker's own scheduler, cancellation, and attention.
    fn island_vm(self, link: &ParentLink, inbox: &Arc<Inbox>) -> Vm {
        let Self {
            closure,
            span,
            view,
            domain,
            variables,
            configuration,
            profile,
        } = self;
        let progress = Rc::new(ProgressDriver::island(
            link.control.clone(),
            link.group.clone(),
        ));
        #[cfg(feature = "metrics")]
        let metrics = Rc::new(core::cell::RefCell::new(super::VmMetrics::default()));
        let nursery = Rc::new(Nursery::root(
            progress.clone(),
            #[cfg(feature = "metrics")]
            metrics.clone(),
        ));
        let host = link.host.clone().map(|host| {
            let (arguments, argument_map) =
                configuration.unwrap_or_else(|| (Vec::new(), EmptyVmConfiguration.argument_map()));
            Rc::new(ForkHost::new(
                host,
                link.parent.clone(),
                link.control.clone(),
                arguments,
                argument_map,
                variables.clone(),
            )) as Rc<dyn VmHost>
        });
        Vm::closure_vm(
            super::Inherited {
                host,
                progress,
                view,
                domain,
                cancel: Some(link.control.clone()),
                attention: inbox.clone(),
                variables,
                native_resources: NativeResourceRegistry::new(),
                #[cfg(feature = "metrics")]
                metrics,
                profile: super::profile::fork_handle(&profile, inbox),
            },
            closure,
            Vec::new(),
            None,
            span,
            super::calls::ClosureCallOptions {
                direct_task_limit: None,
                direct_task_count: None,
                nursery,
            },
        )
    }
}

/// Runs a fork's island on this worker thread, then reports its result.
fn run(inputs: ForkInputs, link: ParentLink) {
    let inbox = Inbox::current();
    // The thread's previous island may have been cancelled.
    inbox.attention.fetch_and(!CANCELLED, Ordering::AcqRel);
    let _ = link.control.inbox.set(inbox.clone());
    core::sync::atomic::fence(Ordering::SeqCst);
    if link.control.cancelled() {
        inbox.attention.fetch_or(CANCELLED, Ordering::Release);
    }
    let previous = ISLAND.with(|island| island.replace(Some(link.control.clone())));
    let mut vm = inputs.island_vm(&link, &inbox);
    let ParentLink {
        host,
        task,
        parent,
        control,
        group,
        #[cfg(feature = "metrics")]
        counts,
    } = link;
    // The island's host holds its own handle on the spawner's.
    drop(host);
    // A panic here is a VM bug. Unwinding past this point would leave the
    // spawner waiting for a result that never comes, so it becomes the
    // fork's error instead, and the island's bookkeeping still runs. Release
    // builds abort on a panic, which cannot leave the spawner waiting either.
    let root = RootWaiter::new();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        vm.run_island(&control, &root)
            .map(|result| vm.sendable_outcome(result))
    }))
    .unwrap_or_else(|panic| {
        let error = vm.island_panic_error(panic.as_ref());
        // The panic skipped the island's own exit: it is released here as a
        // cancelled one is, before it reports. Should that fail too, this
        // worker takes no further island: its thread's state is suspect.
        // Each part on its own, so a failure taking the root off what it
        // waits on still leaves the island's forks cancelled and joined.
        let root_released =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| vm.release_root(&root)));
        let descendants_released =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| vm.release_descendants()));
        if root_released.is_err() || descendants_released.is_err() {
            RETIRE.with(|retire| retire.set(true));
        }
        Some(Err(error))
    });
    // Posted before the result, so the spawner has merged them by the time
    // it sees the fork settle.
    #[cfg(feature = "metrics")]
    counts.merge_from(&vm, &parent);
    // Likewise: the spawner reports after the forks it started have ended.
    vm.end_fork_profile();
    drop(vm);
    ISLAND.with(|island| *island.borrow_mut() = previous);
    #[cfg(all(debug_assertions, feature = "threads", not(target_os = "none")))]
    crate::sync::solo_check::fork_ended();
    // Free before the spawner can see the fork settle, which may lead it to
    // start the next fork at once.
    release_place();
    control.finish();
    parent.signal.notify();
    if let Some(result) = outcome
        && !control.cancelled()
    {
        parent.post(move || task.complete_remote(&result));
    } else {
        // The task is the spawner's; it is dropped there.
        parent.post(move || drop(task));
    }
    parent.remote.fetch_sub(1, Ordering::AcqRel);
    // After the post, which counts the parent awake if it slept.
    group.island_finished();
    parent.signal.notify();
}

/// A spawner's counters, which only its thread touches, kept while its
/// fork's island counts on its own.
#[cfg(feature = "metrics")]
struct Counts {
    metrics: Rc<core::cell::RefCell<super::VmMetrics>>,
}

#[cfg(feature = "metrics")]
impl Counts {
    /// Posts the island's counters to the spawner's thread, which adds them
    /// into its own.
    fn merge_from(self, vm: &Vm, parent: &Inbox) {
        let counts = vm.metrics.borrow().clone();
        parent.post(move || {
            self.metrics.borrow_mut().merge(&counts);
        });
    }
}

impl Vm {
    /// Stops at a safe point when this thread needs it: serves the host
    /// calls forks have queued, and fails once this island's fork is
    /// cancelled. Otherwise it is one load and a branch.
    #[inline]
    pub(super) fn check_attention(&mut self) -> VmResult<()> {
        if self.attention.needs_attention() {
            return self.attend();
        }
        Ok(())
    }

    /// [`Self::check_attention`] where the innermost frame is about to run.
    #[inline]
    pub(super) fn check_attention_entering(&mut self) -> VmResult<()> {
        if self.attention.needs_attention() {
            self.attribute_entry_sample();
            return self.attend();
        }
        Ok(())
    }

    /// Takes a sample that is due before control leaves what was running,
    /// which the next safe point would not see: an interpreted function
    /// returning, or calling compiled code. It serves nothing else, so a
    /// cancellation is raised where it was before.
    #[inline]
    pub(super) fn sample_before_leaving(&mut self) {
        if self.attention.needs_attention() {
            self.attribute_leaving_sample();
        }
    }

    #[cold]
    #[inline(never)]
    fn attend(&mut self) -> VmResult<()> {
        if self.attention.take_sample_request() {
            self.sample_profile();
        }
        self.attention.serve_requests();
        match &self.cancel {
            // Raised once: the code then run is what was deferred.
            Some(control) if control.cancelled() && self.unwinding.is_none() => {
                control.begin_ending();
                self.unwinding = Some(self.frames.len());
                Err(self.cancelled_error())
            }
            _ => Ok(()),
        }
    }

    #[cold]
    #[inline(never)]
    fn island_panic_error(&self, panic: &(dyn core::any::Any + Send)) -> super::RuntimeError {
        let message = panic
            .downcast_ref::<&str>()
            .map(|message| String::from(*message))
            .or_else(|| panic.downcast_ref::<String>().cloned())
            .unwrap_or_default();
        self.error_at(
            crate::RuntimeErrorKind::Fork,
            alloc::format!("this fork stopped on an internal VM error: {message}"),
        )
    }

    #[cold]
    #[inline(never)]
    fn cancelled_error(&self) -> super::RuntimeError {
        self.error_at(
            crate::RuntimeErrorKind::Cancelled,
            "this fork was cancelled".into(),
        )
    }

    /// Runs this island's fork to settlement, as the root runs `main`, or
    /// `None` once its spawner cancels it.
    fn run_island(
        &mut self,
        control: &IslandControl,
        root: &RootWaiter,
    ) -> Option<VmResult<Value>> {
        self.current_waiter = Some(Waiter::root(root.clone()));
        let outcome = self.run_island_root(control, root);
        if control.cancelled() {
            self.release_island(control, root);
            return None;
        }
        // Forks a failed body's settlement cancelled may still be stopping:
        // they report back before this island does, on every exit.
        self.attention.join_remote();
        outcome
    }

    /// After its fork is cancelled, or its worker caught a panic in it,
    /// takes this island's root and tasks out of every queue they wait in,
    /// cancels its nested forks, and waits until they have reported back, so
    /// that nothing they post reaches the next island on this thread.
    /// Otherwise a send could hand its value to a receiver here that will
    /// never run.
    fn release_island(&mut self, control: &IslandControl, root: &RootWaiter) {
        // What runs from here on was deferred, here or in a fork inside this
        // one, whose host calls this island passes on.
        control.begin_ending();
        self.release_root(root);
        if self.has_deferred() {
            let cancellation = self.cancelled_error();
            // Already unwinding, it stopped at a wait.
            let raised = if self.unwinding.is_some() {
                self.error_at(
                    crate::RuntimeErrorKind::Cancelled,
                    "a task that is ending cannot wait".into(),
                )
            } else {
                cancellation.clone()
            };
            let outcome = self.unwind(raised);
            self.warn_failed_cleanup(outcome, &cancellation);
        }
        self.release_descendants();
    }

    /// Takes the island's root out of whatever it waits on.
    fn release_root(&mut self, root: &RootWaiter) {
        if let Some(wait_registration) = self.wait_registration.take() {
            wait_registration.remove_for_waiter(&Waiter::root(root.clone()));
        }
    }

    /// Cancels the island's tasks and nested forks and waits until those
    /// have reported back.
    fn release_descendants(&mut self) {
        // Cancelling a task leaves the queues it waits in, cancels a nursery
        // it waits for, and cancels a fork running elsewhere.
        let error = self.cancelled_error();
        self.nursery.cancel_all(&error);
        // Nested forks' results and host calls, and wakes of tasks already
        // cancelled, which take nothing.
        self.attention.join_remote();
        self.nursery.clear();
    }

    fn run_island_root(
        &mut self,
        control: &IslandControl,
        root: &RootWaiter,
    ) -> Option<VmResult<Value>> {
        loop {
            if control.cancelled() {
                return None;
            }
            match self.execute() {
                // The fork's children settle as the root's do, but a
                // cancellation, which wakes this thread, ends the wait.
                super::ExecutionOutcome::Settled(result) => loop {
                    if control.cancelled() {
                        // Cancelled while running, it ran what it deferred
                        // within `execute`: nothing else reports a failure
                        // there, as `release_island` does for one that waited.
                        if self.unwinding.is_some() {
                            let cancellation = self.cancelled_error();
                            self.warn_failed_cleanup(result, &cancellation);
                        }
                        return None;
                    }
                    if let Some(settled) = self.settle_tasks_available(&result) {
                        return Some(settled);
                    }
                    self.make_progress();
                },
                super::ExecutionOutcome::Suspended => loop {
                    if control.cancelled() {
                        return None;
                    }
                    if let Some(result) = root.take_resume() {
                        if let Some(wait_registration) = self.wait_registration.take() {
                            wait_registration.remove_for_waiter(&Waiter::root(root.clone()));
                        }
                        self.resume = Some(result);
                        break;
                    }
                    // An island always may be woken from another thread, so
                    // it waits rather than reporting itself blocked.
                    self.make_progress();
                },
            }
        }
    }
}

// The worker pool: an idle worker takes the next island, and a new one
// starts when none is idle, so islands waiting on one another never wait
// for a worker.
type Worker = std::sync::mpsc::Sender<Job>;

static IDLE: Mutex<Vec<Worker>> = Mutex::new(Vec::new());

/// Runs `job` on an idle worker, or a new one; an error when no thread could
/// be started for it, the job dropped.
fn submit(mut job: Job) -> Result<(), std::io::Error> {
    loop {
        let idle = IDLE.lock().unwrap_or_else(PoisonError::into_inner).pop();
        let Some(worker) = idle else {
            break;
        };
        match worker.send(job) {
            Ok(()) => return Ok(()),
            Err(std::sync::mpsc::SendError(returned)) => job = returned,
        }
    }
    let (sender, receiver) = std::sync::mpsc::channel::<Job>();
    let started = std::thread::Builder::new()
        .name("slug-fork".into())
        .spawn(move || {
            let mut job = job;
            loop {
                (job.into_inner())();
                if RETIRE.with(core::cell::Cell::get) {
                    return;
                }
                IDLE.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(sender.clone());
                match receiver.recv() {
                    Ok(next) => job = next,
                    Err(_) => return,
                }
            }
        });
    started.map(drop)
}

/// The spawner's host, reached from an island: each call runs on the
/// spawner's thread, at the next call, return, or `recur` of any VM there,
/// or when it next waits.
struct Remote {
    host: Rc<dyn VmHost>,
    parent: Arc<Inbox>,
    /// The fork's: a host call it waits on ends when it is cancelled, since
    /// its spawner may never serve the call then.
    control: Arc<IslandControl>,
}

/// How often a fork waiting on a host call checks whether it was cancelled.
const HOST_CALL_RECHECK: std::time::Duration = std::time::Duration::from_millis(10);

impl Remote {
    /// The spawner's answer to `request`, or `None` once the fork is
    /// cancelled.
    fn call<R: 'static>(&self, request: impl FnOnce(&dyn VmHost) -> R + 'static) -> Option<R> {
        let reply = Arc::new((Mutex::new(None::<Sendable<R>>), Condvar::new()));
        let host = self.host.clone();
        let answer = reply.clone();
        let control = self.control.clone();
        let ending = control.ending();
        self.parent.request(move || {
            // A fork cancelled before its call is served no longer waits for
            // it: the host is not called for it at all.
            if control.cancelled() && !ending {
                return;
            }
            let result = request(&*host);
            *answer.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(Sendable::new(result));
            answer.1.notify_all();
        });
        let mut slot = reply.0.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(result) = slot.take() {
                return Some(result.into_inner());
            }
            // An answer that comes later is dropped on the spawner's thread,
            // with the request's last handle on the reply.
            if self.control.cancelled() && !ending {
                return None;
            }
            slot = reply
                .1
                .wait_timeout(slot, HOST_CALL_RECHECK)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Asks the spawner's host to run `request`, not waiting for it; one a
    /// fork cancelled before it is served is skipped, as `call`'s is.
    fn tell(&self, request: impl FnOnce(&dyn VmHost) + 'static) {
        let host = self.host.clone();
        let control = self.control.clone();
        let ending = control.ending();
        self.parent.request(move || {
            if ending || !control.cancelled() {
                request(&*host);
            }
        });
    }
}

/// What a host call answers once the fork that made it is cancelled.
fn cancelled_call() -> VmHostError {
    VmHostError::new("this fork was cancelled")
}

struct ForkHost {
    remote: Rc<Remote>,
    configuration: ForkConfiguration,
    variables: crate::ModuleVariables,
    resources: NativeResourceRegistry,
}

impl ForkHost {
    fn new(
        host: Rc<dyn VmHost>,
        parent: Arc<Inbox>,
        control: Arc<IslandControl>,
        arguments: Vec<String>,
        argument_map: Value,
        variables: crate::ModuleVariables,
    ) -> Self {
        let remote = Rc::new(Remote {
            host,
            parent,
            control,
        });
        Self {
            configuration: ForkConfiguration {
                remote: remote.clone(),
                arguments,
                argument_map,
            },
            remote,
            variables,
            resources: NativeResourceRegistry::new(),
        }
    }
}

impl VmHost for ForkHost {
    fn import_module(
        &self,
        importer: Option<&str>,
        name: &str,
    ) -> Result<VmModuleExports, VmHostError> {
        let (importer, name) = (importer.map(String::from), String::from(name));
        self.remote
            .call(move |host| host.import_module(importer.as_deref(), &name))
            .unwrap_or_else(|| Err(cancelled_call()))
    }

    fn describe_module(
        &self,
        importer: Option<&str>,
        name: &str,
    ) -> Result<VmModuleDescription, VmHostError> {
        let (importer, name) = (importer.map(String::from), String::from(name));
        self.remote
            .call(move |host| host.describe_module(importer.as_deref(), &name))
            .unwrap_or_else(|| Err(cancelled_call()))
    }

    fn permits(&self, permission: &str) -> bool {
        let permission = String::from(permission);
        self.remote
            .call(move |host| host.permits(&permission))
            .unwrap_or(false)
    }

    fn builtin_globals(&self) -> HashMap<String, Value> {
        self.remote
            .call(|host| host.builtin_globals())
            .unwrap_or_default()
    }

    fn native_globals(&self) -> HashMap<String, Value> {
        self.remote
            .call(|host| host.native_globals())
            .unwrap_or_default()
    }

    fn foreign_function(&self, module: &str, name: &str) -> Option<NativeFunction> {
        let (module, name) = (String::from(module), String::from(name));
        self.remote
            .call(move |host| host.foreign_function(&module, &name))
            .flatten()
    }

    fn define_foreign_batch(
        &self,
        functions: Vec<NativeFunction>,
    ) -> Result<(), NativeDescriptorError> {
        self.remote
            .call(move |host| host.define_foreign_batch(functions))
            .unwrap_or_else(|| Err(NativeDescriptorError::new("this fork was cancelled")))
    }

    fn define_native_global(&self, name: String, value: Value) {
        self.remote
            .tell(move |host| host.define_native_global(name, value));
    }

    fn native_resources(&self) -> NativeResourceRegistry {
        self.resources.clone()
    }

    fn import_initialized(
        &self,
        importer: Option<&str>,
        name: &str,
    ) -> Option<Result<VmModuleExports, VmHostError>> {
        let (importer, name) = (importer.map(String::from), String::from(name));
        self.remote
            .call(move |host| host.import_initialized(importer.as_deref(), &name))
            .unwrap_or_else(|| Some(Err(cancelled_call())))
    }

    fn describe_initialized(
        &self,
        importer: Option<&str>,
        name: &str,
    ) -> Option<Result<VmModuleDescription, VmHostError>> {
        let (importer, name) = (importer.map(String::from), String::from(name));
        self.remote
            .call(move |host| host.describe_initialized(importer.as_deref(), &name))
            .unwrap_or_else(|| Some(Err(cancelled_call())))
    }

    fn check_import_interface(
        &self,
        importer: Option<&str>,
        names: &[String],
        interface: usize,
    ) -> Result<Option<String>, VmHostError> {
        let (importer, names) = (importer.map(String::from), names.to_vec());
        self.remote
            .call(move |host| host.check_import_interface(importer.as_deref(), &names, interface))
            .unwrap_or_else(|| Err(cancelled_call()))
    }

    fn module_variables(&self) -> crate::ModuleVariables {
        self.variables.clone()
    }

    fn configuration(&self) -> &dyn VmConfiguration {
        &self.configuration
    }

    fn warn(&self, message: String) {
        // Not `tell`, which skips a cancelled fork's requests: a fork passing
        // on a warning from one inside it may itself be cancelled by then,
        // and nothing else would ever report what the warning says.
        let host = self.remote.host.clone();
        self.remote.parent.request(move || host.warn(message));
    }

    /// The spawner's host outlives its forks and shuts down with it.
    fn shutdown(&self) {}
}

struct ForkConfiguration {
    remote: Rc<Remote>,
    arguments: Vec<String>,
    argument_map: Value,
}

impl VmConfiguration for ForkConfiguration {
    fn resolve(&self, key: &str, fallback: &Value) -> Value {
        // The fork checked its fallback before it asked; the host's answer
        // is checked here, on the spawner's thread, before it crosses back.
        let (key, given) = (String::from(key), fallback.clone());
        let control = self.remote.control.clone();
        self.remote
            .call(move |host| {
                let value = host.configuration().resolve(&key, &given);
                // A fork cancelled meanwhile no longer waits for the reply.
                match super::fork::unsendable_until(&value, &crate::value::running_reader, &|| {
                    control.cancelled()
                }) {
                    None => value,
                    Some(reason) => {
                        host.warn(alloc::format!(
                            "configuration `{key}` holds {reason}, which a fork cannot receive; the fork gets its fallback"
                        ));
                        given
                    }
                }
            })
            .unwrap_or_else(|| fallback.clone())
    }

    fn arguments(&self) -> &[String] {
        &self.arguments
    }

    fn argument_map(&self) -> Value {
        self.argument_map.clone()
    }
}
