//! A native call: the arguments and services a native function sees, and
//! what it returns to the VM.

use crate::sync::{Rc, Weak};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;
use core::cell::{Cell, RefCell};

use super::module::NativeModule;
#[cfg(not(target_os = "none"))]
use super::producer::NativeChannelProducer;
#[cfg(target_os = "none")]
use super::producer::NativeChannelProducer;
use super::resources::{NativeResource, NativeResourceState, NativeResourceType};
use super::values::{NativeError, NativeOwnedValue, NativeStatus, NativeValueRef};
use crate::Value;
use crate::bytecode::MatchType;
use crate::value::Channel;

pub(super) enum NativeOutcome {
    Result(NativeOwnedValue),
    Error(NativeError),
}

pub struct NativeCall<'call> {
    pub(super) arguments: &'call [Value],
    pub(super) module: &'call NativeModule,
    pub(super) member_key: Option<&'call str>,
    pub(super) outcome: Option<NativeOutcome>,
    pub(super) violation: Option<String>,
    pub(super) resources: Vec<Weak<NativeResource>>,
    /// The fork domain of the calling task, or zero.
    pub(super) domain: u32,
    /// For each argument that is a sink, what a producer minted from it must
    /// send, as the `foreign` declaration called says.
    pub(super) sends: &'call [Option<Arc<MatchType>>],
}

impl<'call> NativeCall<'call> {
    #[must_use]
    pub fn argument_count(&self) -> usize {
        self.arguments.len()
    }

    /// Borrows one argument for the dynamic extent of this callback.
    ///
    /// # Errors
    ///
    /// Returns `native.arity` when the slot does not exist.
    pub fn argument(&self, index: usize) -> Result<NativeValueRef<'_>, NativeError> {
        self.arguments
            .get(index)
            .map(|value| NativeValueRef { value })
            .ok_or_else(|| {
                NativeError::new("native.arity", format!("argument {index} does not exist"))
            })
    }

    /// The module's state, borrowed for the whole call, so a callback can
    /// hold it while it also uses the call.
    #[must_use]
    pub fn state<T: Any>(&self) -> Option<&'call T> {
        self.module.inner.state.downcast_ref()
    }

    /// Returns this callback's opaque module-defined member key, when present.
    #[must_use]
    pub fn member_key(&self) -> Option<&str> {
        self.member_key
    }

    pub fn set_result(&mut self, value: NativeOwnedValue) {
        self.set_outcome(NativeOutcome::Result(value));
    }

    pub fn return_value(&mut self, value: NativeOwnedValue) -> NativeStatus {
        self.set_result(value);
        NativeStatus::Ok
    }

    pub fn set_error(&mut self, error: NativeError) {
        if error.code.trim().is_empty() {
            self.violation = Some("native error code cannot be empty".into());
            return;
        }
        self.set_outcome(NativeOutcome::Error(error));
    }

    pub fn raise(&mut self, error: NativeError) -> NativeStatus {
        self.set_error(error);
        NativeStatus::Error
    }

    /// Reports a host-side callback contract violation.
    ///
    /// Native callbacks ordinarily report Slug-visible failures with
    /// [`NativeCall::raise`]. This operation is for adapter code that detects
    /// malformed foreign behavior such as an unknown ABI status.
    pub fn report_contract_violation(&mut self, message: impl Into<String>) -> NativeStatus {
        self.violation = Some(message.into());
        NativeStatus::Error
    }

    /// Creates a channel whose source Slug receives from, paired with a
    /// thread-safe native producer that sends into it.
    ///
    /// The producer accepts only [`NativeSendValue`] values and must not be
    /// used to access call-scoped values after this callback returns.
    pub fn channel(&mut self, capacity: usize) -> (NativeOwnedValue, NativeChannelProducer) {
        let (channel, producer) = Channel::native(capacity);
        (
            NativeOwnedValue(Value::Source(Rc::new(channel)), false),
            producer,
        )
    }

    /// Mints a native producer capability from a sink argument, attaching a
    /// producer queue to a Slug-created channel the first time.
    ///
    /// The producer may be used from any thread. It shares the channel's
    /// capacity with Slug senders, and closing it closes the channel.
    ///
    /// # Errors
    ///
    /// Returns `native.type` when the argument is not a sink or is the sink
    /// of an unbuffered channel, which no native send could ever enter.
    pub fn producer(&self, index: usize) -> Result<NativeChannelProducer, NativeError> {
        let value = self.argument(index)?;
        let Value::Sink(channel) = value.value else {
            return Err(value.type_error("sink"));
        };
        let accepts = self.sends.get(index).cloned().flatten();
        channel
            .attach_native_producer()
            .map(|producer| producer.accepting(accepts))
            .ok_or_else(|| {
                NativeError::new(
                    "native.type",
                    format!("argument {index} must be a buffered channel to receive native sends"),
                )
            })
    }

    /// Creates an ordinary Slug channel, without issuing a native producer
    /// capability: its ends, `[sink, source]`.
    #[must_use]
    pub fn plain_channel(&mut self, capacity: usize) -> NativeOwnedValue {
        let channel = Rc::new(Channel::new(capacity));
        NativeOwnedValue(
            Value::list(vec![Value::Sink(channel.clone()), Value::Source(channel)]),
            false,
        )
    }

    /// Closes a channel by either of its ends, an argument, and wakes blocked
    /// Slug senders and receivers.
    ///
    /// # Errors
    ///
    /// Returns `native.type` when the selected argument is not a channel end.
    pub fn close_channel(&mut self, index: usize) -> Result<(), NativeError> {
        let value = self.argument(index)?;
        let (Value::Sink(channel) | Value::Source(channel)) = value.value else {
            return Err(value.type_error("sink or source"));
        };
        channel.close();
        Ok(())
    }

    /// Constructs a typed resource owned by the callback's module.
    ///
    /// # Errors
    ///
    /// Returns `native.resource_type` when the registration belongs to another module.
    pub fn resource<T: Any>(
        &mut self,
        resource_type: &NativeResourceType<T>,
        payload: T,
    ) -> Result<NativeOwnedValue, NativeError> {
        self.validate_resource_type(resource_type)?;
        let resource = Rc::new(NativeResource {
            registration: resource_type.registration.clone(),
            module: self.module.inner.clone(),
            payload: RefCell::new(Some(Box::new(payload))),
            state: Cell::new(NativeResourceState::Open),
            owner: self.domain,
            #[cfg(all(feature = "threads", not(target_os = "none")))]
            home: crate::vm::island::Inbox::current(),
        });
        self.resources.push(Rc::downgrade(&resource));
        Ok(NativeOwnedValue(Value::NativeResource(resource), false))
    }

    /// Runs a synchronous operation against a checked resource payload.
    ///
    /// # Errors
    ///
    /// Returns a structured resource error for a wrong module, wrong type,
    /// closed handle, missing argument, or overlapping mutable access.
    pub fn with_resource<T: Any, R>(
        &self,
        index: usize,
        resource_type: &NativeResourceType<T>,
        operation: impl FnOnce(&mut T) -> R,
    ) -> Result<R, NativeError> {
        self.validate_resource_type(resource_type)?;
        let value = self.argument(index)?;
        let Value::NativeResource(resource) = value.value else {
            return Err(NativeError::new(
                "native.resource_type",
                "expected native resource",
            ));
        };
        if resource.registration.module_id != self.module.inner.id
            || resource.registration.id != resource_type.registration.id
        {
            return Err(NativeError::new(
                "native.resource_type",
                format!(
                    "expected resource type `{}`",
                    resource_type.registration.name
                ),
            ));
        }
        Self::check_owner(resource, self.domain)?;
        if resource.state.get() != NativeResourceState::Open {
            return Err(NativeError::new(
                "native.resource_closed",
                "native resource is closed",
            ));
        }
        let mut payload = resource.payload.try_borrow_mut().map_err(|_| {
            NativeError::new("native.resource_busy", "native resource is already in use")
        })?;
        let payload = payload
            .as_deref_mut()
            .and_then(|payload| payload.downcast_mut::<T>())
            .ok_or_else(|| {
                NativeError::new("native.resource_type", "invalid native resource payload")
            })?;
        Ok(operation(payload))
    }

    /// Idempotently closes a checked resource handle.
    ///
    /// # Errors
    ///
    /// Returns a structured resource error for a wrong module, wrong type,
    /// missing argument, or failed close callback.
    pub fn close_resource<T: Any>(
        &self,
        index: usize,
        resource_type: &NativeResourceType<T>,
    ) -> Result<(), NativeError> {
        self.validate_resource_type(resource_type)?;
        let value = self.argument(index)?;
        let Value::NativeResource(resource) = value.value else {
            return Err(NativeError::new(
                "native.resource_type",
                "expected native resource",
            ));
        };
        if resource.registration.module_id != self.module.inner.id
            || resource.registration.id != resource_type.registration.id
        {
            return Err(NativeError::new(
                "native.resource_type",
                format!(
                    "expected resource type `{}`",
                    resource_type.registration.name
                ),
            ));
        }
        Self::check_owner(resource, self.domain)?;
        resource
            .close()
            .map_err(|message| NativeError::new("native.resource_close", message))
    }

    /// Fails before a resource's state or payload is touched unless the
    /// task calling, of fork `domain`, is of the domain that made it: a fork
    /// may hold its spawner's resource, but not use it, since its state
    /// belongs to the spawner's thread.
    pub(super) fn check_owner(resource: &NativeResource, domain: u32) -> Result<(), NativeError> {
        if resource.owner == domain {
            return Ok(());
        }
        Err(NativeError::new(
            "native.resource_owner",
            format!(
                "this `{}` resource was made outside this fork, which may hold it but not use it",
                resource.registration.name
            ),
        ))
    }

    pub(super) fn validate_resource_type<T>(
        &self,
        resource_type: &NativeResourceType<T>,
    ) -> Result<(), NativeError> {
        if resource_type.registration.module_id != self.module.inner.id {
            return Err(NativeError::new(
                "native.resource_type",
                "resource type belongs to another native module",
            ));
        }
        Ok(())
    }

    pub(super) fn set_outcome(&mut self, outcome: NativeOutcome) {
        if self.outcome.is_some() {
            self.violation = Some("native callback set more than one outcome".into());
        } else {
            self.outcome = Some(outcome);
        }
    }

    pub(super) fn contract_violation(&mut self, message: String) -> NativeInvocation {
        for resource in &self.resources {
            if let Some(resource) = resource.upgrade() {
                let _ = resource.close();
            }
        }
        NativeInvocation::ContractViolation(message)
    }
}

pub(crate) enum NativeInvocation {
    Result(Value, Vec<Weak<NativeResource>>),
    /// A result holding a number that is not finite, which the VM refuses.
    NonFinite(Vec<Weak<NativeResource>>),
    Error(NativeError, Vec<Weak<NativeResource>>),
    ContractViolation(String),
}

impl NativeError {
    pub(crate) fn into_parts(self) -> (String, String, Option<Value>) {
        (
            self.code,
            self.message,
            self.data.map(|data| data.into_value()),
        )
    }
}
