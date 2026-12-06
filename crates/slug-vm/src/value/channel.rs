//! Channels, and the waiters a blocked task, `select`, or root parks on them
//! with.

use crate::sync::Rc;
#[cfg(feature = "concurrency")]
use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::fmt;

use super::Value;
#[cfg(feature = "concurrency")]
use super::task::Task;
#[cfg(feature = "concurrency")]
use super::task::TaskObserver;
use crate::native::NativeChannelProducer;
use crate::scheduler_signal::ProgressSignal;

/// A FIFO channel with bounded buffering and parked task wait queues.
pub struct Channel {
    pub(crate) state: Rc<crate::sync::Lock<ChannelState>>,
    /// Set when native code creates the channel, or when a producer is first
    /// minted from a Slug-created channel.
    pub(super) native_producer: crate::sync::Once<NativeChannelProducer>,
    /// Set once a fork sends or receives on the channel: every value sent on
    /// it is then checked as sendable.
    #[cfg(feature = "concurrency")]
    pub(super) crossed: crate::sync::Flag,
}

pub(crate) struct ChannelState {
    pub(crate) capacity: usize,
    pub(crate) messages: VecDeque<Value>,
    pub(crate) senders: VecDeque<(Waiter, Value)>,
    pub(crate) receivers: VecDeque<Waiter>,
    pub(crate) closed: bool,
}

pub(crate) enum ChannelSend {
    Ready,
    Pending,
    Closed,
}

pub(crate) enum ChannelReceive {
    Ready(Value),
    Pending,
}

#[cfg(feature = "concurrency")]
pub(super) type Screen =
    dyn Fn(Result<Value, crate::RuntimeError>) -> Result<Value, crate::RuntimeError>;

#[derive(Clone)]
pub(crate) struct Waiter {
    pub(super) identity: usize,
    /// For one case of a `select`: the flag its cases share, which the first
    /// wake to claim sets, so no other case is taken as well.
    pub(super) claim: Option<Arc<core::sync::atomic::AtomicBool>>,
    /// The thread whose scheduler owns the waiting execution: a wake from
    /// another thread is carried there to run.
    #[cfg(all(feature = "threads", not(target_os = "none")))]
    pub(super) home: Arc<crate::vm::island::Inbox>,
    /// The fork the waiting execution runs in, if any: once it is
    /// cancelled, nothing should hand the waiter a value.
    #[cfg(all(feature = "threads", not(target_os = "none")))]
    pub(super) fork: Option<Arc<crate::vm::island::IslandControl>>,
    pub(super) resume: Rc<dyn Fn(Result<Value, crate::RuntimeError>)>,
    /// Applied to a wake before it is carried to the waiter's thread: a
    /// fork's receive rejects an unsendable value here, so the value never
    /// reaches the fork's thread.
    #[cfg(feature = "concurrency")]
    pub(super) screen: Option<Rc<Screen>>,
    pub(super) reject_closed_send: Rc<dyn Fn()>,
    pub(super) set_closed_send_error: Rc<dyn Fn(crate::RuntimeError)>,
}

#[derive(Clone)]
pub(crate) enum SelectWake {
    Value {
        handler: Option<Value>,
    },
    /// A receive case of a fork's `select`: the value it is woken with must
    /// be sendable, checked by the waker before the wake leaves its thread,
    /// since its sender may have sent before it saw the channel cross into a
    /// fork. `unsendable` is the
    /// error to report one with, its reason to be added.
    #[cfg(feature = "concurrency")]
    ForkReceive {
        handler: Option<Value>,
        unsendable: Box<crate::RuntimeError>,
    },
    #[cfg(feature = "concurrency")]
    TaskAwait {
        handler: Option<Value>,
        observer: TaskObserver,
    },
}

impl SelectWake {
    pub(super) fn selected(&self) -> Option<Value> {
        match self {
            Self::Value { handler } => handler.clone(),
            #[cfg(feature = "concurrency")]
            Self::ForkReceive { handler, .. } => handler.clone(),
            #[cfg(feature = "concurrency")]
            Self::TaskAwait { handler, observer } => {
                observer.observe();
                handler.clone()
            }
        }
    }
}

pub(crate) struct SelectWaitState {
    pub(super) waiter: Waiter,
    pub(super) claimed: Arc<core::sync::atomic::AtomicBool>,
    pub(super) registrations: Option<WaitSet>,
}

impl Waiter {
    pub(crate) fn root(root: RootWaiter) -> Self {
        let identity = Rc::as_ptr(&root.state) as usize;
        Self {
            identity,
            claim: None,
            resume: Rc::new({
                let root = root.clone();
                move |result| root.resume(result)
            }),
            #[cfg(feature = "concurrency")]
            screen: None,
            reject_closed_send: Rc::new({
                let root = root.clone();
                move || root.reject_closed_send()
            }),
            set_closed_send_error: Rc::new(move |error| root.set_closed_send_error(error)),
            #[cfg(all(feature = "threads", not(target_os = "none")))]
            home: crate::vm::island::Inbox::current(),
            #[cfg(all(feature = "threads", not(target_os = "none")))]
            fork: crate::vm::island::current_island(),
        }
    }

    #[cfg(feature = "concurrency")]
    pub(crate) fn task(task: &Task) -> Self {
        let identity = Rc::as_ptr(&task.state) as usize;
        Self {
            identity,
            claim: None,
            resume: Rc::new({
                let task = task.clone();
                move |result| task.resume(result)
            }),
            #[cfg(feature = "concurrency")]
            screen: None,
            reject_closed_send: Rc::new({
                let task = task.clone();
                move || task.reject_closed_send()
            }),
            set_closed_send_error: Rc::new(|_| {}),
            #[cfg(all(feature = "threads", not(target_os = "none")))]
            home: crate::vm::island::Inbox::current(),
            #[cfg(all(feature = "threads", not(target_os = "none")))]
            fork: crate::vm::island::current_island(),
        }
    }

    pub(crate) fn select(state: Rc<RefCell<SelectWaitState>>, wake: SelectWake) -> Self {
        let identity = state.borrow().waiter.identity;
        let claim = Some(state.borrow().claimed.clone());
        #[cfg(all(feature = "threads", not(target_os = "none")))]
        let home = state.borrow().waiter.home.clone();
        #[cfg(all(feature = "threads", not(target_os = "none")))]
        let fork = state.borrow().waiter.fork.clone();
        let resume_state = state.clone();
        #[cfg(feature = "concurrency")]
        let screen: Option<Rc<Screen>> = match &wake {
            SelectWake::ForkReceive { unsendable, .. } => {
                let unsendable = unsendable.clone();
                Some(Rc::new(move |result| match result {
                    Ok(value) => match crate::vm::unsendable_reason(&value) {
                        Some(reason) => {
                            let mut error = (*unsendable).clone();
                            error.message = alloc::format!(
                                "a value received on a channel is not sendable: it holds {reason}, which stays with the task that made it"
                            );
                            Err(error)
                        }
                        None => Ok(value),
                    },
                    result => result,
                }))
            }
            SelectWake::Value { .. } | SelectWake::TaskAwait { .. } => None,
        };
        Self {
            identity,
            claim,
            // Runs once the wake has claimed the select.
            resume: Rc::new(move |result| {
                let mut selected = resume_state.borrow_mut();
                let registrations = selected.registrations.take();
                let waiter = selected.waiter.clone();
                drop(selected);
                if let Some(registrations) = registrations {
                    registrations.remove_for_waiter(&waiter);
                }
                let handler = wake.selected();
                waiter.resume(
                    result.map(|value| Value::list(vec![value, handler.unwrap_or(Value::Nil)])),
                );
            }),
            #[cfg(feature = "concurrency")]
            screen,
            reject_closed_send: Rc::new({
                let state = state.clone();
                move || state.borrow().waiter.reject_closed_send()
            }),
            set_closed_send_error: Rc::new(move |error| {
                state.borrow().waiter.set_closed_send_error(error);
            }),
            #[cfg(all(feature = "threads", not(target_os = "none")))]
            home,
            #[cfg(all(feature = "threads", not(target_os = "none")))]
            fork,
        }
    }

    /// Whether the waiter's fork was cancelled, so that nothing may hand it
    /// a value: it never runs to take one.
    #[cfg_attr(
        not(all(feature = "threads", not(target_os = "none"))),
        allow(
            clippy::unused_self,
            reason = "only a threaded build has forks to cancel"
        )
    )]
    pub(super) fn abandoned(&self) -> bool {
        #[cfg(all(feature = "threads", not(target_os = "none")))]
        return self.fork.as_ref().is_some_and(|fork| fork.abandoned());
        #[cfg(not(all(feature = "threads", not(target_os = "none"))))]
        false
    }

    /// Claims this waiter's select, when it has one; whether the claim is
    /// this wake's, so the waiter is to be woken.
    pub(crate) fn try_claim(&self) -> bool {
        self.claim
            .as_ref()
            .is_none_or(|claim| !claim.swap(true, core::sync::atomic::Ordering::AcqRel))
    }

    pub(crate) fn resume(&self, result: Result<Value, crate::RuntimeError>) {
        if self.try_claim() {
            self.resume_claimed(result);
        }
    }

    /// Wakes a waiter whose claim this wake already holds.
    pub(crate) fn resume_claimed(&self, result: Result<Value, crate::RuntimeError>) {
        #[cfg(feature = "concurrency")]
        let result = match &self.screen {
            Some(screen) => screen(result),
            None => result,
        };
        #[cfg(all(feature = "threads", not(target_os = "none")))]
        if !self.home.is_current() {
            let waiter = self.clone();
            self.home.post(move || (waiter.resume)(result));
            return;
        }
        (self.resume)(result);
    }

    pub(crate) fn set_closed_send_error(&self, error: crate::RuntimeError) {
        (self.set_closed_send_error)(error);
    }

    pub(crate) fn reject_closed_send(&self) {
        if self.try_claim() {
            self.reject_claimed();
        }
    }

    pub(crate) fn reject_claimed(&self) {
        #[cfg(all(feature = "threads", not(target_os = "none")))]
        if !self.home.is_current() {
            let waiter = self.clone();
            self.home.post(move || (waiter.reject_closed_send)());
            return;
        }
        (self.reject_closed_send)();
    }

    pub(crate) fn is_same(&self, other: &Waiter) -> bool {
        self.identity == other.identity
    }
}

#[derive(Clone)]
pub(crate) enum WaitRegistration {
    ChannelSend(Rc<Channel>),
    ChannelReceive(Rc<Channel>),
    #[cfg(feature = "concurrency")]
    TaskAwait(Rc<Task>),
    /// A task waiting in a `nursery` for its body to settle. Leaving that
    /// wait other than by the body's settling, as when the task is
    /// cancelled, cancels the body and its children: nothing can settle
    /// them any more.
    #[cfg(feature = "concurrency")]
    Nursery {
        body: Rc<Task>,
        cancel: Rc<dyn Fn()>,
    },
    #[cfg(feature = "concurrency")]
    Timer(crate::vm::timers::TimerRegistration),
}

impl WaitRegistration {
    pub(super) fn remove(
        self,
        waiter: &Waiter,
        #[cfg(feature = "metrics")] metrics: &Rc<RefCell<crate::vm::VmMetrics>>,
    ) {
        match self {
            Self::ChannelSend(channel) => {
                let mut state = channel.state.lock();
                #[cfg(feature = "metrics")]
                {
                    let mut metrics = metrics.borrow_mut();
                    metrics.channel_waiter_entries_examined += state.senders.len();
                    metrics.peak_channel_waiters =
                        metrics.peak_channel_waiters.max(state.senders.len());
                }
                state
                    .senders
                    .retain(|(candidate, _)| !candidate.is_same(waiter));
            }
            Self::ChannelReceive(channel) => {
                let mut state = channel.state.lock();
                #[cfg(feature = "metrics")]
                {
                    let mut metrics = metrics.borrow_mut();
                    metrics.channel_waiter_entries_examined += state.receivers.len();
                    metrics.peak_channel_waiters =
                        metrics.peak_channel_waiters.max(state.receivers.len());
                }
                state
                    .receivers
                    .retain(|candidate| !candidate.is_same(waiter));
            }
            #[cfg(feature = "concurrency")]
            Self::TaskAwait(target) => {
                let mut state = target.state.borrow_mut();
                #[cfg(feature = "metrics")]
                {
                    let mut metrics = metrics.borrow_mut();
                    metrics.task_waiter_entries_examined += state.waiters.len();
                    metrics.peak_task_waiters = metrics.peak_task_waiters.max(state.waiters.len());
                }
                state.waiters.retain(|candidate| !candidate.is_same(waiter));
            }
            #[cfg(feature = "concurrency")]
            Self::Nursery { body, cancel } => {
                body.state
                    .borrow_mut()
                    .waiters
                    .retain(|candidate| !candidate.is_same(waiter));
                // A settled body has no children left to cancel.
                cancel();
            }
            #[cfg(feature = "concurrency")]
            Self::Timer(registration) => registration.remove(waiter),
        }
    }
}

/// All queues a suspended execution currently occupies. A regular blocking
/// operation has one entry; a future select owns several and removes losers
/// before its winner resumes.
#[derive(Clone)]
pub(crate) struct WaitSet {
    pub(super) registrations: Vec<WaitRegistration>,
    #[cfg(feature = "metrics")]
    pub(super) metrics: Rc<RefCell<crate::vm::VmMetrics>>,
}

impl WaitSet {
    pub(crate) fn many(
        registrations: Vec<WaitRegistration>,
        #[cfg(feature = "metrics")] metrics: Rc<RefCell<crate::vm::VmMetrics>>,
    ) -> Self {
        Self {
            registrations,
            #[cfg(feature = "metrics")]
            metrics,
        }
    }

    pub(crate) fn select_state(waiter: Waiter) -> Rc<RefCell<SelectWaitState>> {
        Rc::new(RefCell::new(SelectWaitState {
            waiter,
            claimed: Arc::new(core::sync::atomic::AtomicBool::new(false)),
            registrations: None,
        }))
    }

    pub(crate) fn set_select_registrations(
        state: &Rc<RefCell<SelectWaitState>>,
        registrations: WaitSet,
    ) {
        state.borrow_mut().registrations = Some(registrations);
    }

    pub(super) fn remove(self, waiter: &Waiter) {
        #[cfg(feature = "metrics")]
        {
            self.metrics.borrow_mut().wait_registration_removals += self.registrations.len();
        }
        for registration in self.registrations {
            registration.remove(
                waiter,
                #[cfg(feature = "metrics")]
                &self.metrics,
            );
        }
    }

    #[cfg(feature = "concurrency")]
    pub(super) fn remove_losers(self, task: &Task) {
        if self.registrations.len() > 1 {
            self.remove(&Waiter::task(task));
        }
    }

    pub(crate) fn remove_for_waiter(self, waiter: &Waiter) {
        self.remove(waiter);
    }
}

#[derive(Clone)]
pub(crate) struct RootWaiter {
    pub(super) state: Rc<RefCell<RootWaiterState>>,
}

pub(super) struct RootWaiterState {
    pub(super) resume: Option<Result<Value, crate::RuntimeError>>,
    pub(super) closed_send_error: Option<crate::RuntimeError>,
}

impl RootWaiter {
    pub(crate) fn new() -> Self {
        Self {
            state: Rc::new(RefCell::new(RootWaiterState {
                resume: None,
                closed_send_error: None,
            })),
        }
    }

    pub(crate) fn resume(&self, result: Result<Value, crate::RuntimeError>) {
        self.state.borrow_mut().resume = Some(result);
    }

    pub(crate) fn set_closed_send_error(&self, error: crate::RuntimeError) {
        self.state.borrow_mut().closed_send_error = Some(error);
    }

    pub(crate) fn reject_closed_send(&self) {
        let mut state = self.state.borrow_mut();
        if let Some(error) = state.closed_send_error.clone() {
            state.resume = Some(Err(error));
        }
    }

    pub(crate) fn take_resume(&self) -> Option<Result<Value, crate::RuntimeError>> {
        self.state.borrow_mut().resume.take()
    }
}

impl Channel {
    /// Whether a fork has used the channel, so what is sent on it may reach
    /// one.
    #[cfg(feature = "concurrency")]
    pub(crate) fn crossed(&self) -> bool {
        self.crossed.get()
    }

    #[cfg(feature = "concurrency")]
    pub(crate) fn mark_crossed(&self) {
        self.crossed.set(true);
    }

    #[must_use]
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            state: Rc::new(crate::sync::Lock::new(ChannelState {
                capacity,
                messages: VecDeque::new(),
                senders: VecDeque::new(),
                receivers: VecDeque::new(),
                closed: false,
            })),
            native_producer: crate::sync::Once::new(),
            #[cfg(feature = "concurrency")]
            crossed: crate::sync::Flag::new(false),
        }
    }

    pub(crate) fn native(capacity: usize) -> (Self, NativeChannelProducer) {
        let producer = NativeChannelProducer::bounded(capacity);
        (
            Self {
                state: Rc::new(crate::sync::Lock::new(ChannelState {
                    capacity,
                    messages: VecDeque::new(),
                    senders: VecDeque::new(),
                    receivers: VecDeque::new(),
                    closed: false,
                })),
                native_producer: crate::sync::Once::from(producer.receiver_handle()),
                #[cfg(feature = "concurrency")]
                crossed: crate::sync::Flag::new(false),
            },
            producer,
        )
    }

    /// Mints a producer lease for native code. The first mint attaches a
    /// producer queue whose occupancy counts the messages already buffered,
    /// so native and Slug sends share the channel's capacity. Returns `None`
    /// for an unbuffered channel, which no native send could ever enter.
    pub(crate) fn attach_native_producer(&self) -> Option<NativeChannelProducer> {
        let state = self.state.lock();
        if state.capacity == 0 {
            return None;
        }
        if let Some(existing) = self.native_producer.get() {
            return Some(existing.producer_lease());
        }
        let producer =
            NativeChannelProducer::bounded_with_occupied(state.capacity, state.messages.len());
        if state.closed {
            producer.close();
        }
        // Published before the lock is released, so a second attach on
        // another thread leases this producer rather than making one the
        // channel never drains.
        let _ = self.native_producer.set(producer.receiver_handle());
        drop(state);
        Some(producer)
    }

    pub(crate) fn has_native_producer(&self) -> bool {
        self.native_producer.get().is_some()
    }

    pub(crate) fn revoke_native_producer(&self) {
        if let Some(producer) = self.native_producer.get() {
            producer.close();
        }
    }

    pub(crate) fn register_progress_signal(&self, signal: &Arc<ProgressSignal>) {
        if let Some(producer) = self.native_producer.get() {
            producer.register_progress_signal(signal);
        }
    }

    #[cfg_attr(
        all(target_os = "none", not(feature = "concurrency")),
        allow(dead_code)
    )]
    pub(crate) fn has_live_native_producer(&self) -> bool {
        self.native_producer
            .get()
            .is_some_and(NativeChannelProducer::has_external_producer)
    }

    pub(crate) fn reserve_buffer_slot(&self) -> bool {
        self.native_producer
            .get()
            .is_none_or(NativeChannelProducer::reserve_slot)
    }

    pub(crate) fn release_buffer_slot(&self) {
        if let Some(producer) = self.native_producer.get() {
            producer.release_slot();
        }
    }

    pub(crate) fn drain_native(&self) -> bool {
        let Some(producer) = self.native_producer.get() else {
            return false;
        };
        // Drained under the channel's lock, so two threads draining at once
        // cannot buffer the producer's values out of order. The producer
        // never takes this lock, so the order of the two locks is fixed.
        let mut state = self.state.lock();
        // Read before draining: a producer closes after its last send, so
        // every value it sent is then queued and drains with the others.
        let producer_closed = producer.is_closed();
        let values = producer.drain(usize::MAX);
        // A channel closed by an earlier drain is no progress; reporting it
        // as progress forever would keep the scheduler from running tasks.
        let changed = !values.is_empty() || (producer_closed && !state.closed);
        let mut wakes = Vec::new();
        for value in values {
            if let Some(receiver) = pop_receiver(&mut state) {
                self.release_buffer_slot();
                wakes.push(ChannelWake::Resume(receiver, value.into_value()));
            } else {
                state.messages.push_back(value.into_value());
            }
        }
        if producer_closed {
            state.closed = true;
            close_waiters(&mut state, &mut wakes);
        }
        drop(state);
        let changed = changed || !wakes.is_empty();
        run_wakes(wakes);
        changed
    }

    /// The channel's state, locked: a `select` about to wait holds the locks
    /// of all its channels while it checks them once more and parks on
    /// them, so no send or receive can slip between the check and the park.
    pub(crate) fn lock_state(&self) -> crate::sync::LockGuard<'_, ChannelState> {
        self.state.lock()
    }

    pub(crate) fn try_send(&self, value: &Value) -> ChannelSend {
        self.drain_native();
        let mut wakes = Vec::new();
        let outcome = self.send_locked(&mut self.state.lock(), value, &mut wakes);
        run_wakes(wakes);
        outcome
    }

    /// Sends `value` on the locked `state`, if a receiver or buffer space
    /// takes it, adding the wakes it owes to `wakes`.
    pub(crate) fn send_locked(
        &self,
        state: &mut ChannelState,
        value: &Value,
        wakes: &mut Vec<ChannelWake>,
    ) -> ChannelSend {
        if state.closed {
            return ChannelSend::Closed;
        }
        if let Some(receiver) = pop_receiver(state) {
            wakes.push(ChannelWake::Resume(receiver, value.clone()));
            return ChannelSend::Ready;
        }
        if state.messages.len() < state.capacity && self.reserve_buffer_slot() {
            state.messages.push_back(value.clone());
            return ChannelSend::Ready;
        }
        ChannelSend::Pending
    }

    pub(crate) fn park_sender(state: &mut ChannelState, waiter: Waiter, value: Value) {
        state.senders.push_back((waiter, value));
    }

    pub(crate) fn try_receive(&self) -> ChannelReceive {
        self.drain_native();
        let mut wakes = Vec::new();
        let outcome = self.receive_locked(&mut self.state.lock(), &mut wakes);
        run_wakes(wakes);
        outcome.map_or(ChannelReceive::Pending, ChannelReceive::Ready)
    }

    /// Receives from the locked `state`, if a message, a waiting sender, or
    /// the channel's closing gives a value, adding the wakes it owes.
    pub(crate) fn receive_locked(
        &self,
        state: &mut ChannelState,
        wakes: &mut Vec<ChannelWake>,
    ) -> Option<Value> {
        if let Some(value) = state.messages.pop_front() {
            self.release_buffer_slot();
            if !state.senders.is_empty() && self.reserve_buffer_slot() {
                if let Some((sender, pending)) = pop_sender(state) {
                    state.messages.push_back(pending);
                    wakes.push(ChannelWake::Resume(sender, Value::Nil));
                } else {
                    self.release_buffer_slot();
                }
            }
            return Some(value);
        }
        if let Some((sender, value)) = pop_sender(state) {
            wakes.push(ChannelWake::Resume(sender, Value::Nil));
            return Some(value);
        }
        state.closed.then_some(Value::Nil)
    }

    pub(crate) fn park_receiver(state: &mut ChannelState, waiter: Waiter) {
        state.receivers.push_back(waiter);
    }

    pub(crate) fn close(&self) {
        // Under the lock that publishes a first producer, so one attached
        // as the channel closes is either revoked here or made closed.
        let mut state = self.state.lock();
        self.revoke_native_producer();
        if state.closed {
            return;
        }
        state.closed = true;
        let mut wakes = Vec::new();
        close_waiters(&mut state, &mut wakes);
        drop(state);
        run_wakes(wakes);
    }
}

/// A wake a channel owes a waiter it has claimed, run once its lock is
/// released.
pub(crate) enum ChannelWake {
    Resume(Waiter, Value),
    Reject(Waiter),
}

pub(crate) fn run_wakes(wakes: Vec<ChannelWake>) {
    for wake in wakes {
        match wake {
            ChannelWake::Resume(waiter, value) => waiter.resume_claimed(Ok(value)),
            ChannelWake::Reject(waiter) => waiter.reject_claimed(),
        }
    }
}

/// The first parked receiver this channel can claim. One already claimed,
/// by another case of its `select`, is stale and dropped, as is one in a
/// cancelled fork, whose island may not have left the queue yet.
pub(super) fn pop_receiver(state: &mut ChannelState) -> Option<Waiter> {
    while let Some(receiver) = state.receivers.pop_front() {
        if !receiver.abandoned() && receiver.try_claim() {
            return Some(receiver);
        }
    }
    None
}

/// The first parked sender this channel can claim, as [`pop_receiver`]
/// finds a receiver: a cancelled fork's send never completes.
pub(super) fn pop_sender(state: &mut ChannelState) -> Option<(Waiter, Value)> {
    while let Some((sender, value)) = state.senders.pop_front() {
        if !sender.abandoned() && sender.try_claim() {
            return Some((sender, value));
        }
    }
    None
}

/// Wakes every waiter a closing channel can claim: receivers with `nil`,
/// senders with the closed-send error.
pub(super) fn close_waiters(state: &mut ChannelState, wakes: &mut Vec<ChannelWake>) {
    for receiver in state.receivers.drain(..) {
        if receiver.try_claim() {
            wakes.push(ChannelWake::Resume(receiver, Value::Nil));
        }
    }
    for (sender, _) in state.senders.drain(..) {
        if sender.try_claim() {
            wakes.push(ChannelWake::Reject(sender));
        }
    }
}

impl fmt::Debug for Channel {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("<chan>")
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        self.revoke_native_producer();
    }
}
