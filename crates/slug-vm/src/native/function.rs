//! Native functions: their descriptors, and the errors a descriptor can
//! have.

use crate::sync::Rc;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;

use super::call::{NativeCall, NativeInvocation, NativeOutcome};
use super::catch_native_unwind;
use super::module::NativeModule;
use super::values::{NativeArity, NativeError, NativeStatus};
use crate::Value;
use crate::bytecode::MatchType;
use crate::platform::HashSet;

#[derive(Clone)]
pub struct NativeFunction(pub(super) crate::sync::Code<NativeFunctionInner>);

pub(super) struct NativeFunctionInner {
    pub(super) module: NativeModule,
    pub(super) name: Rc<str>,
    pub(super) arity: NativeArity,
    pub(super) member_key: Option<Rc<str>>,
    pub(super) callback: for<'call> fn(&mut NativeCall<'call>) -> NativeStatus,
    /// Its clutch declares it safe to call from any thread, so a fork may.
    pub(super) thread_safe: crate::sync::Flag,
    /// It returns its one argument's length, so compiled code may answer
    /// without calling it.
    measures_length: crate::sync::Flag,
    /// It only waits, so a profile counts its time as idle.
    waits: crate::sync::Flag,
}

impl NativeFunction {
    pub(super) fn new(
        module: NativeModule,
        name: Rc<str>,
        arity: NativeArity,
        member_key: Option<Rc<str>>,
        callback: for<'call> fn(&mut NativeCall<'call>) -> NativeStatus,
    ) -> Self {
        Self(crate::sync::Code::new(NativeFunctionInner {
            module,
            name,
            arity,
            member_key,
            callback,
            thread_safe: crate::sync::Flag::new(false),
            measures_length: crate::sync::Flag::new(false),
            waits: crate::sync::Flag::new(false),
        }))
    }

    /// Stops counting this function: its module has initialized, so it
    /// lives until the program ends.
    #[cfg_attr(not(feature = "concurrency"), allow(dead_code))]
    pub(crate) fn immortalize(&self) {
        crate::sync::immortalize(&self.0);
    }

    /// Declares the function safe to call from any thread, as its clutch's
    /// manifest says, so a fork may call it.
    ///
    /// # Errors
    ///
    /// Returns an error when the function's module was not created with
    /// [`NativeModule::new_thread_safe`]: a fork would read its state from
    /// another thread.
    pub fn declare_thread_safe(&self) -> Result<(), NativeDescriptorError> {
        if !self.0.module.inner.thread_safe_state {
            return Err(NativeDescriptorError::new(alloc::format!(
                "`{}.{}` cannot be declared thread-safe: its module's state is not known to be safe to share between threads; create the module with `NativeModule::new_thread_safe`",
                self.0.module.inner.name,
                self.0.name
            )));
        }
        self.0.thread_safe.set(true);
        Ok(())
    }

    /// Declares that the function only waits, as its clutch's manifest
    /// says: a profile counts the time in it as idle, not as work.
    pub fn declare_waits(&self) {
        self.0.waits.set(true);
    }

    pub(crate) fn waits(&self) -> bool {
        self.0.waits.get()
    }

    /// Declares that the function does nothing but return the length of its
    /// one argument: the characters of a `str`, or the elements of `bytes`,
    /// a `list` or a `map`. Compiled code then takes the length itself and
    /// calls the function only for other arguments.
    #[doc(hidden)]
    pub fn declare_measures_length(&self) {
        self.0.measures_length.set(true);
    }

    #[cfg(feature = "native-hooks")]
    pub(crate) fn measures_length(&self) -> bool {
        self.0.measures_length.get()
    }

    #[must_use]
    pub fn is_thread_safe(&self) -> bool {
        self.0.thread_safe.get()
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.0.name
    }

    #[must_use]
    pub fn module_name(&self) -> &str {
        &self.0.module.inner.name
    }

    #[must_use]
    pub fn qualified_name(&self) -> String {
        format!("{}.{}", self.module_name(), self.name())
    }

    #[must_use]
    pub fn member_key(&self) -> Option<&str> {
        self.0.member_key.as_deref()
    }

    #[doc(hidden)]
    #[must_use]
    pub fn same_function(&self, other: &Self) -> bool {
        crate::sync::Code::ptr_eq(&self.0, &other.0)
    }

    pub(crate) fn resource_scope_id(&self) -> usize {
        self.0.module.inner.id
    }

    /// Whether a `foreign` declaration accepting `minimum` to `maximum`
    /// arguments (`None`: any number) declares this function.
    #[must_use]
    pub fn matches_declared_arity(&self, minimum: usize, maximum: Option<usize>) -> bool {
        match (self.0.arity, maximum) {
            (NativeArity::Exact(expected), Some(maximum)) => {
                expected == minimum && expected == maximum
            }
            (
                NativeArity::Range {
                    minimum: expected_minimum,
                    maximum: expected_maximum,
                },
                Some(maximum),
            ) => expected_minimum == minimum && expected_maximum == maximum,
            (NativeArity::Variadic { minimum: expected }, None) => expected == minimum,
            _ => false,
        }
    }

    pub(crate) fn resource_type_names(&self) -> HashSet<String> {
        self.0.module.resource_type_names()
    }

    /// Calls the function with `arguments` for a task of fork `domain`, or
    /// zero outside forks.
    /// `sends` gives, for each argument that is a sink, what a producer
    /// minted from it must send.
    pub(crate) fn invoke(
        &self,
        arguments: &[Value],
        domain: u32,
        sends: &[Option<Arc<MatchType>>],
    ) -> NativeInvocation {
        if !self.0.arity.accepts(arguments.len()) {
            return NativeInvocation::Error(
                NativeError::new(
                    "native.arity",
                    format!(
                        "`{}` expects {} arguments, got {}",
                        self.qualified_name(),
                        self.0.arity.describe(),
                        arguments.len()
                    ),
                ),
                Vec::new(),
            );
        }
        let mut call = NativeCall {
            arguments,
            module: &self.0.module,
            member_key: self.0.member_key.as_deref(),
            outcome: None,
            violation: None,
            resources: Vec::new(),
            domain,
            sends,
        };
        let status = catch_native_unwind(|| (self.0.callback)(&mut call));
        let Ok(status) = status else {
            return call.contract_violation(format!("native `{}` panicked", self.qualified_name()));
        };
        if let Some(message) = call.violation.take() {
            return call.contract_violation(message);
        }
        match (status, call.outcome.take()) {
            (NativeStatus::Ok, Some(NativeOutcome::Result(value))) if value.is_non_finite() => {
                NativeInvocation::NonFinite(call.resources)
            }
            (NativeStatus::Ok, Some(NativeOutcome::Result(value))) => {
                NativeInvocation::Result(value.into_value(), call.resources)
            }
            (NativeStatus::Error, Some(NativeOutcome::Error(error))) => {
                NativeInvocation::Error(error, call.resources)
            }
            (NativeStatus::Ok, None) => call.contract_violation(format!(
                "native `{}` returned ok without a result",
                self.qualified_name()
            )),
            (NativeStatus::Error, None) => call.contract_violation(format!(
                "native `{}` returned error without an error value",
                self.qualified_name()
            )),
            (NativeStatus::Ok, Some(NativeOutcome::Error(_))) => {
                call.contract_violation("native callback returned ok after setting an error".into())
            }
            (NativeStatus::Error, Some(NativeOutcome::Result(_))) => call
                .contract_violation("native callback returned error after setting a result".into()),
        }
    }
}

impl fmt::Debug for NativeFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<native {}>", self.qualified_name())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NativeDescriptorError {
    pub(super) message: String,
}

impl NativeDescriptorError {
    #[doc(hidden)]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for NativeDescriptorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

#[cfg(not(target_os = "none"))]
impl std::error::Error for NativeDescriptorError {}
