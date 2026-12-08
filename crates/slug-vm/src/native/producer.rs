//! Channel producers: how a foreign thread publishes owned values to a
//! channel, and the embedded build's producer without threads.

#[cfg(target_os = "none")]
use crate::sync::Rc;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::{Arc, Weak as SyncWeak};
use alloc::vec::Vec;
#[cfg(target_os = "none")]
use core::cell::RefCell;
#[cfg(not(target_os = "none"))]
use core::sync::atomic::AtomicUsize;
#[cfg(not(target_os = "none"))]
use core::sync::atomic::Ordering;
#[cfg(not(target_os = "none"))]
use std::sync::Mutex;
#[cfg(not(target_os = "none"))]
use std::sync::atomic::AtomicBool;

use crate::Value;
use crate::bytecode::MatchType;
use crate::collections::Bytes;
use crate::scheduler_signal::ProgressSignal;

/// An owned value that a foreign thread may publish through a channel producer.
#[derive(Clone, Debug, PartialEq)]
pub enum NativeSendValue {
    Nil,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    Bytes(Vec<u8>),
    /// A list, received as one message: a reply of several values arrives
    /// whole, with one wake of its receiver.
    List(Vec<NativeSendValue>),
}

impl NativeSendValue {
    #[must_use]
    pub fn nil() -> Self {
        Self::Nil
    }
    #[must_use]
    pub fn boolean(value: bool) -> Self {
        Self::Bool(value)
    }
    #[must_use]
    pub fn integer(value: i64) -> Self {
        Self::Int(value)
    }
    #[must_use]
    pub fn float(value: f64) -> Self {
        Self::Float(value)
    }
    #[must_use]
    pub fn string(value: impl Into<String>) -> Self {
        Self::String(value.into())
    }
    #[must_use]
    pub fn bytes(value: impl Into<Vec<u8>>) -> Self {
        Self::Bytes(value.into())
    }
    #[must_use]
    pub fn list(values: impl Into<Vec<NativeSendValue>>) -> Self {
        Self::List(values.into())
    }

    pub(crate) fn into_value(self) -> Value {
        match self {
            Self::Nil => Value::Nil,
            Self::Bool(value) => Value::Bool(value),
            Self::Int(value) => Value::Int(value),
            Self::Float(value) => Value::Float(value),
            Self::String(value) => Value::string(value),
            Self::Bytes(value) => Value::Bytes(Bytes::from_values(value).into_shared()),
            Self::List(values) => Value::list(values.into_iter().map(Self::into_value).collect()),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum NativeProducerStatus {
    Sent,
    /// The bounded mailbox was full. The caller retains the value and may
    /// retry, coalesce, or discard it according to its own policy.
    Full(NativeSendValue),
    /// The receiver or runtime was closed. The caller retains the value.
    Closed(NativeSendValue),
    /// The value is not of the type the sink the producer was minted from
    /// takes, as its `foreign` declaration says: a `native.type` error. It
    /// was not sent, and the caller retains it.
    Invalid(NativeSendValue),
}

/// Whether `value` is of the type `accepts`, within the recursive types
/// `recursion` encloses, innermost last. A sent value is a scalar or a list
/// of them, so a type of any other kind takes none.
fn send_matches<'a>(
    accepts: &'a MatchType,
    value: &NativeSendValue,
    recursion: &mut Vec<&'a MatchType>,
) -> bool {
    use NativeSendValue as V;
    match (accepts, value) {
        (MatchType::Union(members), _) => members
            .iter()
            .any(|member| send_matches(member, value, recursion)),
        (MatchType::Recursive(body), _) => {
            recursion.push(body);
            let matches = send_matches(body, value, recursion);
            recursion.pop();
            matches
        }
        (MatchType::Recur(index), _) => {
            let Some(position) = recursion.len().checked_sub(index + 1) else {
                return false;
            };
            let body = recursion[position];
            let outer = recursion.split_off(position + 1);
            let matches = send_matches(body, value, recursion);
            recursion.extend(outer);
            matches
        }
        (MatchType::Any, value) => !matches!(value, V::Nil),
        (MatchType::Nil, V::Nil)
        | (MatchType::Bool, V::Bool(_))
        | (MatchType::Num, V::Int(_) | V::Float(_))
        | (MatchType::Str, V::String(_))
        | (MatchType::Bytes, V::Bytes(_))
        | (MatchType::List(None), V::List(_)) => true,
        (MatchType::Text(expected), V::String(actual)) => expected == actual,
        (MatchType::Number(expected), V::Int(actual)) => expected == actual,
        // A whole number, compared exactly, as a match of a literal type is.
        #[allow(clippy::cast_precision_loss, clippy::float_cmp)]
        (MatchType::Number(expected), V::Float(actual)) => *expected as f64 == *actual,
        (MatchType::List(Some(element)), V::List(values)) => values
            .iter()
            .all(|value| send_matches(element, value, recursion)),
        (MatchType::Tuple(elements), V::List(values)) => {
            elements.len() == values.len()
                && elements
                    .iter()
                    .zip(values)
                    .all(|(element, value)| send_matches(element, value, recursion))
        }
        _ => false,
    }
}

#[cfg(not(target_os = "none"))]
pub struct NativeChannelProducer {
    pub(super) state: Arc<NativeProducerState>,
    pub(super) producer_lease: bool,
    /// What a send must be of: the type of the sink it was minted from, as
    /// the `foreign` declaration it was given to says.
    pub(super) accepts: Option<Arc<MatchType>>,
}

#[cfg(not(target_os = "none"))]
pub(super) struct NativeProducerState {
    pub(super) capacity: usize,
    pub(super) occupied: AtomicUsize,
    pub(super) queue: Mutex<VecDeque<NativeSendValue>>,
    pub(super) closed: AtomicBool,
    pub(super) producer_leases: AtomicUsize,
    pub(super) progress_signals: Mutex<Vec<SyncWeak<ProgressSignal>>>,
}

#[cfg(not(target_os = "none"))]
impl NativeChannelProducer {
    #[must_use]
    pub(crate) fn bounded(capacity: usize) -> Self {
        Self::bounded_with_occupied(capacity, 0)
    }

    #[must_use]
    pub(crate) fn bounded_with_occupied(capacity: usize, occupied: usize) -> Self {
        Self {
            state: Arc::new(NativeProducerState {
                capacity,
                occupied: AtomicUsize::new(occupied),
                queue: Mutex::new(VecDeque::new()),
                closed: AtomicBool::new(false),
                producer_leases: AtomicUsize::new(1),
                progress_signals: Mutex::new(Vec::new()),
            }),
            producer_lease: true,
            accepts: None,
        }
    }
    /// This producer, whose sends must be of the type `accepts`.
    #[must_use]
    pub(crate) fn accepting(mut self, accepts: Option<Arc<MatchType>>) -> Self {
        self.accepts = accepts;
        self
    }

    #[must_use]
    pub fn try_send(&self, value: NativeSendValue) -> NativeProducerStatus {
        self.try_send_after_accepting(value, || {})
    }

    /// Publishes an owned value after its sender has finalized transferred
    /// resources. The callback runs only for a send that has committed to the
    /// channel, before a receiver can observe the value.
    #[doc(hidden)]
    pub fn try_send_after_accepting<F>(
        &self,
        value: NativeSendValue,
        finalize: F,
    ) -> NativeProducerStatus
    where
        F: FnOnce(),
    {
        if let Some(accepts) = &self.accepts
            && !send_matches(accepts, &value, &mut Vec::new())
        {
            return NativeProducerStatus::Invalid(value);
        }
        if !self.reserve_slot() {
            return if self.is_closed() {
                NativeProducerStatus::Closed(value)
            } else {
                NativeProducerStatus::Full(value)
            };
        }
        if self.is_closed() {
            self.release_slot();
            return NativeProducerStatus::Closed(value);
        }
        let Ok(mut queue) = self.state.queue.lock() else {
            self.release_slot();
            return NativeProducerStatus::Closed(value);
        };
        if self.is_closed() {
            self.release_slot();
            return NativeProducerStatus::Closed(value);
        }
        finalize();
        queue.push_back(value);
        drop(queue);
        self.notify_progress();
        NativeProducerStatus::Sent
    }
    pub fn close(&self) {
        self.state.closed.store(true, Ordering::Release);
        self.notify_progress();
    }
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.state.closed.load(Ordering::Acquire)
    }
    pub(crate) fn drain(&self, limit: usize) -> Vec<NativeSendValue> {
        self.state.queue.lock().map_or_else(
            |_| Vec::new(),
            |mut queue| {
                let end = limit.min(queue.len());
                queue.drain(..end).collect()
            },
        )
    }

    pub(crate) fn reserve_slot(&self) -> bool {
        let mut occupied = self.state.occupied.load(Ordering::Acquire);
        loop {
            if occupied >= self.state.capacity {
                return false;
            }
            match self.state.occupied.compare_exchange_weak(
                occupied,
                occupied + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return true,
                Err(actual) => occupied = actual,
            }
        }
    }

    pub(crate) fn release_slot(&self) {
        let previous = self.state.occupied.fetch_sub(1, Ordering::AcqRel);
        debug_assert!(previous > 0, "native channel occupancy underflow");
    }

    pub(crate) fn register_progress_signal(&self, signal: &Arc<ProgressSignal>) {
        let mut signals = self
            .state
            .progress_signals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        signals.retain(|candidate| candidate.strong_count() > 0);
        if !signals
            .iter()
            .any(|candidate| candidate.ptr_eq(&Arc::downgrade(signal)))
        {
            signals.push(Arc::downgrade(signal));
        }
    }

    #[cfg_attr(
        all(target_os = "none", not(feature = "concurrency")),
        allow(dead_code)
    )]
    pub(crate) fn has_external_producer(&self) -> bool {
        self.state.producer_leases.load(Ordering::Acquire) > 0 && !self.is_closed()
    }

    pub(crate) fn receiver_handle(&self) -> Self {
        Self {
            state: self.state.clone(),
            producer_lease: false,
            accepts: None,
        }
    }

    /// A new producer lease on this queue, for another native producer.
    pub(crate) fn producer_lease(&self) -> Self {
        self.state.producer_leases.fetch_add(1, Ordering::AcqRel);
        Self {
            state: self.state.clone(),
            producer_lease: true,
            accepts: None,
        }
    }

    pub(super) fn notify_progress(&self) {
        let signals = {
            let mut signals = self
                .state
                .progress_signals
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            signals.retain(|signal| signal.strong_count() > 0);
            signals
                .iter()
                .filter_map(SyncWeak::upgrade)
                .collect::<Vec<_>>()
        };
        for signal in signals {
            signal.notify();
        }
    }
}

#[cfg(not(target_os = "none"))]
impl Clone for NativeChannelProducer {
    fn clone(&self) -> Self {
        if self.producer_lease {
            self.state.producer_leases.fetch_add(1, Ordering::AcqRel);
        }
        Self {
            state: self.state.clone(),
            producer_lease: self.producer_lease,
            accepts: self.accepts.clone(),
        }
    }
}

#[cfg(not(target_os = "none"))]
impl Drop for NativeChannelProducer {
    fn drop(&mut self) {
        if self.producer_lease {
            let previous = self.state.producer_leases.fetch_sub(1, Ordering::AcqRel);
            debug_assert!(previous > 0, "native producer lease underflow");
        }
        self.notify_progress();
    }
}

/// A single-threaded native producer for freestanding hosts.
///
/// Interrupt and multi-core ingress require a host-specific adapter; this
/// minimal implementation keeps the same bounded mailbox contract for native
/// callbacks executing on the VM-driving thread.
#[cfg(target_os = "none")]
pub struct NativeChannelProducer {
    pub(super) state: Rc<RefCell<EmbeddedNativeProducerState>>,
    pub(super) producer_lease: bool,
    /// What a send must be of, as on hosts with threads.
    pub(super) accepts: Option<Arc<MatchType>>,
}

#[cfg(target_os = "none")]
pub(super) struct EmbeddedNativeProducerState {
    pub(super) capacity: usize,
    pub(super) queue: VecDeque<NativeSendValue>,
    pub(super) closed: bool,
    pub(super) producer_leases: usize,
    pub(super) progress_signals: Vec<SyncWeak<ProgressSignal>>,
}

#[cfg(target_os = "none")]
impl NativeChannelProducer {
    #[must_use]
    pub(crate) fn bounded(capacity: usize) -> Self {
        Self::bounded_with_occupied(capacity, 0)
    }

    /// The embedded queue counts only its own entries, so buffered Slug
    /// messages need no occupancy offset here.
    #[must_use]
    pub(crate) fn bounded_with_occupied(capacity: usize, _occupied: usize) -> Self {
        Self {
            state: Rc::new(RefCell::new(EmbeddedNativeProducerState {
                capacity,
                queue: VecDeque::new(),
                closed: false,
                producer_leases: 1,
                progress_signals: Vec::new(),
            })),
            producer_lease: true,
            accepts: None,
        }
    }

    /// This producer, whose sends must be of the type `accepts`.
    #[must_use]
    pub(crate) fn accepting(mut self, accepts: Option<Arc<MatchType>>) -> Self {
        self.accepts = accepts;
        self
    }

    #[must_use]
    pub fn try_send(&self, value: NativeSendValue) -> NativeProducerStatus {
        self.try_send_after_accepting(value, || {})
    }

    #[doc(hidden)]
    pub fn try_send_after_accepting<F>(
        &self,
        value: NativeSendValue,
        finalize: F,
    ) -> NativeProducerStatus
    where
        F: FnOnce(),
    {
        if let Some(accepts) = &self.accepts
            && !send_matches(accepts, &value, &mut Vec::new())
        {
            return NativeProducerStatus::Invalid(value);
        }
        let mut state = self.state.borrow_mut();
        if state.closed {
            return NativeProducerStatus::Closed(value);
        }
        if state.queue.len() >= state.capacity {
            return NativeProducerStatus::Full(value);
        }
        finalize();
        state.queue.push_back(value);
        drop(state);
        self.notify_progress();
        NativeProducerStatus::Sent
    }

    pub fn close(&self) {
        self.state.borrow_mut().closed = true;
        self.notify_progress();
    }

    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.state.borrow().closed
    }

    pub(crate) fn drain(&self, limit: usize) -> Vec<NativeSendValue> {
        let mut state = self.state.borrow_mut();
        let end = limit.min(state.queue.len());
        state.queue.drain(..end).collect()
    }

    pub(crate) fn reserve_slot(&self) -> bool {
        let state = self.state.borrow();
        !state.closed && state.queue.len() < state.capacity
    }

    pub(crate) fn release_slot(&self) {}

    pub(crate) fn register_progress_signal(&self, signal: &Arc<ProgressSignal>) {
        let mut state = self.state.borrow_mut();
        state
            .progress_signals
            .retain(|candidate| candidate.strong_count() > 0);
        if !state
            .progress_signals
            .iter()
            .any(|candidate| candidate.ptr_eq(&Arc::downgrade(signal)))
        {
            state.progress_signals.push(Arc::downgrade(signal));
        }
    }

    #[cfg_attr(
        all(target_os = "none", not(feature = "concurrency")),
        allow(dead_code)
    )]
    pub(crate) fn has_external_producer(&self) -> bool {
        let state = self.state.borrow();
        state.producer_leases > 0 && !state.closed
    }

    pub(crate) fn receiver_handle(&self) -> Self {
        Self {
            state: self.state.clone(),
            producer_lease: false,
            accepts: None,
        }
    }

    /// A new producer lease on this queue, for another native producer.
    pub(crate) fn producer_lease(&self) -> Self {
        self.state.borrow_mut().producer_leases += 1;
        Self {
            state: self.state.clone(),
            producer_lease: true,
            accepts: None,
        }
    }

    pub(super) fn notify_progress(&self) {
        let signals = self
            .state
            .borrow()
            .progress_signals
            .iter()
            .filter_map(SyncWeak::upgrade)
            .collect::<Vec<_>>();
        for signal in signals {
            signal.notify();
        }
    }
}

#[cfg(target_os = "none")]
impl Clone for NativeChannelProducer {
    fn clone(&self) -> Self {
        if self.producer_lease {
            self.state.borrow_mut().producer_leases += 1;
        }
        Self {
            state: self.state.clone(),
            producer_lease: self.producer_lease,
            accepts: self.accepts.clone(),
        }
    }
}

#[cfg(target_os = "none")]
impl Drop for NativeChannelProducer {
    fn drop(&mut self) {
        if self.producer_lease {
            let mut state = self.state.borrow_mut();
            debug_assert!(state.producer_leases > 0, "native producer lease underflow");
            state.producer_leases -= 1;
        }
        self.notify_progress();
    }
}
