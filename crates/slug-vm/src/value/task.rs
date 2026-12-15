//! Tasks: their state and phases, admission, nursery watches, and how a
//! settled task is observed and awaited.

#[cfg(feature = "concurrency")]
use crate::sync::Rc;
#[cfg(feature = "concurrency")]
use alloc::boxed::Box;
#[cfg(feature = "concurrency")]
use alloc::collections::VecDeque;
#[cfg(feature = "threads")]
use alloc::sync::Arc;
#[cfg(feature = "concurrency")]
use alloc::vec::Vec;
#[cfg(feature = "concurrency")]
use core::cell::RefCell;
#[cfg(feature = "concurrency")]
use core::fmt;
#[cfg(feature = "concurrency")]
use core::mem;

#[cfg(feature = "concurrency")]
use crate::sync::Weak;
#[cfg(feature = "concurrency")]
use core::cell::Cell;

#[cfg(feature = "concurrency")]
use super::Value;
#[cfg(feature = "concurrency")]
use super::channel::WaitSet;
#[cfg(feature = "concurrency")]
use super::channel::Waiter;

/// A cached task completion. Tasks are runtime-owned and retain their outcome
/// so repeated awaits can observe the same settlement.
#[cfg(feature = "concurrency")]
#[derive(Clone)]
pub struct Task {
    pub(super) state: Rc<RefCell<TaskState>>,
    /// The fork domain of the task that started this one, which alone may
    /// use its handle; zero outside forks.
    pub(super) domain: u32,
}

#[cfg(feature = "concurrency")]
pub(super) struct TaskState {
    pub(super) phase: TaskPhase,
    pub(super) admission: Option<TaskAdmission>,
    pub(super) admitted: bool,
    pub(super) observed: bool,
    pub(super) ready: Rc<RefCell<VecDeque<Rc<Task>>>>,
    pub(super) waiters: Vec<Waiter>,
    pub(super) wait_registration: Option<WaitSet>,
    /// The explicit nursery this task is a child of, told when it settles.
    pub(super) watch: Option<Rc<NurseryWatch>>,
    /// Where it is in that nursery's list of children.
    pub(super) slot: usize,
}

/// Below this many children a nursery's list is not worth closing up.
#[cfg(feature = "concurrency")]
pub(super) const COMPACT_FLOOR: usize = 64;

/// What the body of an explicit nursery, once it has returned, waits on:
/// its children all settling, or one failing, which may fail it fast.
#[cfg(feature = "concurrency")]
#[derive(Default)]
pub(crate) struct NurseryWatch {
    pub(super) pending: Cell<usize>,
    pub(super) failed: Cell<bool>,
    pub(super) settling: RefCell<Option<Rc<Task>>>,
    /// The children, in start order, while the nursery may still need
    /// them: pending, or settled with a failure nothing has awaited. A
    /// child that settles with a value leaves at once, so that the nursery
    /// does not keep its result alive: a server's loop that starts forks
    /// each tick would otherwise hold the results of many ticks.
    pub(super) children: RefCell<Vec<Option<Rc<Task>>>>,
    /// How many of `children` have left.
    pub(super) vacant: Cell<usize>,
}

#[cfg(feature = "concurrency")]
impl NurseryWatch {
    /// How many children have yet to settle.
    pub(crate) fn pending(&self) -> usize {
        self.pending.get()
    }

    /// Whether a child has failed since the last call.
    pub(crate) fn take_failed(&self) -> bool {
        self.failed.replace(false)
    }

    /// Wakes `body`, suspended to settle, once a child fails or the last
    /// one settles.
    pub(crate) fn wait(&self, body: Rc<Task>) {
        *self.settling.borrow_mut() = Some(body);
    }

    /// Adds `task` to the children this nursery waits on.
    pub(crate) fn adopt(self: &Rc<Self>, task: &Rc<Task>) {
        self.pending.set(self.pending.get() + 1);
        let mut children = self.children.borrow_mut();
        let mut state = task.state.borrow_mut();
        state.slot = children.len();
        state.watch = Some(self.clone());
        children.push(Some(task.clone()));
    }

    /// The children the nursery may still need, in start order.
    pub(crate) fn children(&self) -> Vec<Rc<Task>> {
        self.children.borrow().iter().flatten().cloned().collect()
    }

    /// Forgets every child.
    pub(crate) fn clear(&self) {
        self.children.borrow_mut().clear();
        self.vacant.set(0);
    }

    /// Closes up the list of children once half of it has left, keeping
    /// start order; a failure something has since awaited leaves too. Run
    /// between tasks, as it looks at each child's state.
    pub(crate) fn compact(&self) {
        let mut children = self.children.borrow_mut();
        if children.len() < COMPACT_FLOOR || self.vacant.get() * 2 < children.len() {
            return;
        }
        children.retain(|child| child.as_ref().is_some_and(|task| !task.is_done_with()));
        for (slot, child) in children.iter().enumerate() {
            if let Some(task) = child {
                task.state.borrow_mut().slot = slot;
            }
        }
        self.vacant.set(0);
    }

    pub(super) fn settled(&self, slot: usize, failed: bool) {
        if !failed {
            let left = self
                .children
                .borrow_mut()
                .get_mut(slot)
                .and_then(Option::take);
            if left.is_some() {
                self.vacant.set(self.vacant.get() + 1);
            }
        }
        self.pending.set(self.pending.get().saturating_sub(1));
        if failed {
            self.failed.set(true);
        }
        if failed || self.pending.get() == 0 {
            let body = self.settling.borrow_mut().take();
            if let Some(body) = body {
                // Ahead of every sibling, which a failure may cancel before
                // it runs, as when settlement looked between turns.
                body.resume_at(Ok(Value::Nil), failed);
            }
        }
    }
}

#[cfg(feature = "concurrency")]
pub(crate) fn task_state_layout() -> (usize, usize) {
    (mem::size_of::<TaskState>(), mem::align_of::<TaskState>())
}

#[cfg(feature = "concurrency")]
pub(super) enum TaskPhase {
    Pending(Box<crate::vm::TaskExecution>),
    Running,
    /// A fork running on its own island, on a worker thread.
    #[cfg(all(feature = "threads", not(target_os = "none")))]
    Remote(Arc<crate::vm::island::IslandControl>),
    Settled(Result<Value, crate::RuntimeError>),
}

#[derive(Clone)]
#[cfg(feature = "concurrency")]
pub(crate) struct TaskObserver(pub(super) Weak<RefCell<TaskState>>);

#[cfg(feature = "concurrency")]
impl TaskObserver {
    pub(super) fn observe(&self) {
        if let Some(state) = self.0.upgrade() {
            state.borrow_mut().observed = true;
        }
    }
}

#[cfg(feature = "concurrency")]
impl fmt::Debug for Task {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("<task>")
    }
}

#[cfg(feature = "concurrency")]
#[derive(Clone, Debug)]
pub(crate) struct TaskAdmission {
    pub(crate) limit: usize,
    pub(crate) count: Rc<Cell<usize>>,
}

#[cfg(feature = "concurrency")]
impl Task {
    #[must_use]
    pub(crate) fn pending(
        execution: crate::vm::TaskExecution,
        admission: Option<TaskAdmission>,
        ready: Rc<RefCell<VecDeque<Rc<Task>>>>,
    ) -> Self {
        let admitted = admission.as_ref().is_none_or(|admission| {
            if admission.count.get() < admission.limit {
                admission.count.set(admission.count.get() + 1);
                true
            } else {
                false
            }
        });
        Self {
            state: Rc::new(RefCell::new(TaskState {
                phase: TaskPhase::Pending(Box::new(execution)),
                admission,
                admitted,
                observed: false,
                ready,
                waiters: Vec::new(),
                wait_registration: None,
                watch: None,
                slot: 0,
            })),
            domain: 0,
        }
    }

    /// This task, whose handle belongs to the fork `domain`.
    pub(crate) fn in_domain(mut self, domain: u32) -> Self {
        self.domain = domain;
        self
    }

    pub(crate) fn domain(&self) -> u32 {
        self.domain
    }

    pub(crate) fn take_pending(&self, task: &Rc<Task>) -> Option<crate::vm::TaskExecution> {
        let mut state = self.state.borrow_mut();
        let phase = mem::replace(&mut state.phase, TaskPhase::Running);
        match phase {
            TaskPhase::Pending(mut execution) => {
                execution.set_current_task(task);
                Some(*execution)
            }
            phase => {
                state.phase = phase;
                None
            }
        }
    }

    pub(crate) fn is_running(&self) -> bool {
        matches!(self.state.borrow().phase, TaskPhase::Running)
    }

    /// Whether the task waits here for its scheduler to run it.
    pub(crate) fn is_queued(&self) -> bool {
        matches!(self.state.borrow().phase, TaskPhase::Pending(_))
    }

    /// Takes the execution of a fork its nursery has admitted, to run on an
    /// island, leaving the task waiting on `control`.
    #[cfg(all(feature = "threads", not(target_os = "none")))]
    pub(crate) fn take_for_island(
        &self,
        control: &Arc<crate::vm::island::IslandControl>,
    ) -> Option<crate::vm::TaskExecution> {
        let mut state = self.state.borrow_mut();
        if !state.admitted
            || !matches!(&state.phase, TaskPhase::Pending(execution) if execution.is_fork())
        {
            return None;
        }
        let TaskPhase::Pending(execution) =
            mem::replace(&mut state.phase, TaskPhase::Remote(control.clone()))
        else {
            unreachable!("the phase was checked");
        };
        Some(*execution)
    }

    /// Settles a fork whose island has finished, unless it was cancelled.
    #[cfg(all(feature = "threads", not(target_os = "none")))]
    pub(crate) fn complete_remote(&self, outcome: &Result<Value, crate::RuntimeError>) {
        let mut state = self.state.borrow_mut();
        if !matches!(state.phase, TaskPhase::Remote(_)) {
            return;
        }
        state.phase = TaskPhase::Settled(outcome.clone());
        release_admission(&mut state);
        let waiters = mem::take(&mut state.waiters);
        let watch = state.watch.take();
        let slot = state.slot;
        drop(state);
        for waiter in waiters {
            waiter.resume(outcome.clone());
        }
        if let Some(watch) = watch {
            watch.settled(slot, outcome.is_err());
        }
    }

    pub(crate) fn try_admit(&self) -> bool {
        let mut state = self.state.borrow_mut();
        if !matches!(state.phase, TaskPhase::Pending(_)) || state.admitted {
            return state.admitted;
        }
        let Some(admission) = &state.admission else {
            state.admitted = true;
            return true;
        };
        if admission.count.get() >= admission.limit {
            return false;
        }
        admission.count.set(admission.count.get() + 1);
        state.admitted = true;
        true
    }

    pub(crate) fn complete(&self, outcome: &Result<Value, crate::RuntimeError>) {
        let mut state = self.state.borrow_mut();
        debug_assert!(matches!(state.phase, TaskPhase::Running));
        state.phase = TaskPhase::Settled(outcome.clone());
        state.wait_registration = None;
        release_admission(&mut state);
        let waiters = mem::take(&mut state.waiters);
        let watch = state.watch.take();
        let slot = state.slot;
        drop(state);
        // Waiters first: one that observes the outcome keeps a failure from
        // failing the nursery fast.
        for waiter in waiters {
            waiter.resume(outcome.clone());
        }
        if let Some(watch) = watch {
            watch.settled(slot, outcome.is_err());
        }
    }

    pub(crate) fn suspend(
        &self,
        execution: crate::vm::TaskExecution,
        wait_registration: Option<WaitSet>,
    ) {
        let mut state = self.state.borrow_mut();
        debug_assert!(matches!(state.phase, TaskPhase::Running));
        state.phase = TaskPhase::Pending(Box::new(execution));
        state.wait_registration = wait_registration;
    }

    /// Puts a task that yielded straight back in its ready queue: it waits
    /// on nothing, and resumes where it stopped.
    #[cfg(all(
        feature = "concurrency",
        not(all(feature = "threads", not(target_os = "none")))
    ))]
    pub(crate) fn requeue(&self) {
        let ready = self.state.borrow().ready.clone();
        ready.borrow_mut().push_back(Rc::new(self.clone()));
    }

    /// Whether `other` is a handle on this same task.
    #[cfg(all(
        feature = "concurrency",
        not(all(feature = "threads", not(target_os = "none")))
    ))]
    pub(crate) fn is(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.state, &other.state)
    }

    /// The fork domain the code of a task waiting here runs in.
    #[cfg(all(
        feature = "concurrency",
        not(all(feature = "threads", not(target_os = "none")))
    ))]
    pub(crate) fn queued_domain(&self) -> Option<u32> {
        match &self.state.borrow().phase {
            TaskPhase::Pending(execution) => Some(execution.domain()),
            _ => None,
        }
    }

    pub(crate) fn resume(&self, result: Result<Value, crate::RuntimeError>) {
        self.resume_at(result, false);
    }

    /// Resumes the task, at the front of its ready queue when `first`.
    pub(super) fn resume_at(&self, result: Result<Value, crate::RuntimeError>, first: bool) {
        let mut state = self.state.borrow_mut();
        let wait_registration = state.wait_registration.take();
        let TaskPhase::Pending(execution) = &mut state.phase else {
            return;
        };
        execution.resume(result);
        let ready = state.ready.clone();
        drop(state);
        if let Some(wait_registration) = wait_registration {
            wait_registration.remove_losers(self);
        }
        let task = Rc::new(self.clone());
        if first {
            ready.borrow_mut().push_front(task);
        } else {
            ready.borrow_mut().push_back(task);
        }
    }

    pub(crate) fn reject_closed_send(&self) {
        let mut state = self.state.borrow_mut();
        let wait_registration = state.wait_registration.take();
        let TaskPhase::Pending(execution) = &mut state.phase else {
            return;
        };
        execution.reject_closed_send();
        let ready = state.ready.clone();
        drop(state);
        if let Some(wait_registration) = wait_registration {
            wait_registration.remove_losers(self);
        }
        ready.borrow_mut().push_back(Rc::new(self.clone()));
    }

    pub(crate) fn wait_for(&self, waiter: Waiter) {
        self.state.borrow_mut().waiters.push(waiter);
    }

    pub(crate) fn observe(&self) {
        self.state.borrow_mut().observed = true;
    }

    #[cfg(feature = "concurrency")]
    pub(crate) fn observer(&self) -> TaskObserver {
        TaskObserver(Rc::downgrade(&self.state))
    }

    pub(crate) fn outcome(&self) -> Option<Result<Value, crate::RuntimeError>> {
        match &self.state.borrow().phase {
            TaskPhase::Settled(outcome) => Some(outcome.clone()),
            _ => None,
        }
    }

    /// For a task still suspended, the error reporting that it can never
    /// resume, located where it waits.
    pub(crate) fn blocked_error(&self) -> Option<crate::RuntimeError> {
        match &self.state.borrow().phase {
            TaskPhase::Pending(execution) => Some(execution.blocked_error()),
            _ => None,
        }
    }

    /// Asks a fork running elsewhere to stop, without waiting for it.
    #[cfg_attr(
        not(all(feature = "threads", not(target_os = "none"))),
        allow(
            clippy::unused_self,
            reason = "only a threaded build runs forks elsewhere"
        )
    )]
    pub(crate) fn signal_cancel(&self) {
        #[cfg(all(feature = "threads", not(target_os = "none")))]
        if let TaskPhase::Remote(control) = &self.state.borrow().phase {
            control.cancel();
        }
    }

    /// Ends the task with `error`. One that is suspended first runs what it
    /// deferred, so nothing may be borrowed by the caller.
    pub(crate) fn cancel(&self, error: &crate::RuntimeError) {
        let mut state = self.state.borrow_mut();
        let phase = mem::replace(&mut state.phase, TaskPhase::Running);
        let execution = match phase {
            TaskPhase::Pending(execution) => Some(execution),
            // Its island runs what it deferred before this returns; its
            // result, when it comes, is dropped.
            #[cfg(all(feature = "threads", not(target_os = "none")))]
            TaskPhase::Remote(control) => {
                drop(state);
                control.cancel();
                control.wait_until_finished();
                state = self.state.borrow_mut();
                None
            }
            phase => {
                state.phase = phase;
                return;
            }
        };
        let wait_registration = state.wait_registration.take();
        let ready = state.ready.clone();
        drop(state);
        ready
            .borrow_mut()
            .retain(|candidate| !Rc::ptr_eq(&candidate.state, &self.state));
        // A nursery it waits for is cancelled here, and so ends first.
        if let Some(wait_registration) = wait_registration {
            wait_registration.remove_for_waiter(&Waiter::task(self));
        }
        if let Some(execution) = execution {
            execution.cancel(error);
        }
        let mut state = self.state.borrow_mut();
        let waiters = mem::take(&mut state.waiters);
        let watch = state.watch.take();
        let slot = state.slot;
        state.phase = TaskPhase::Settled(Err(error.clone()));
        release_admission(&mut state);
        drop(state);
        for waiter in waiters {
            waiter.resume(Err(error.clone()));
        }
        if let Some(watch) = watch {
            watch.settled(slot, true);
        }
    }

    /// Whether the task has settled with nothing left for its nursery to
    /// report: a value, or a failure something has awaited.
    pub(crate) fn is_done_with(&self) -> bool {
        let state = self.state.borrow();
        match &state.phase {
            TaskPhase::Settled(Ok(_)) => true,
            TaskPhase::Settled(Err(_)) => state.observed,
            _ => false,
        }
    }

    pub(crate) fn unobserved_error(&self) -> Option<crate::RuntimeError> {
        let state = self.state.borrow();
        if state.observed {
            None
        } else {
            match &state.phase {
                TaskPhase::Settled(Err(error)) => Some(error.clone()),
                _ => None,
            }
        }
    }
}

#[cfg(feature = "concurrency")]
pub(super) fn release_admission(state: &mut TaskState) {
    if state.admitted {
        if let Some(admission) = &state.admission {
            admission.count.set(admission.count.get().saturating_sub(1));
        }
        state.admitted = false;
    }
}
