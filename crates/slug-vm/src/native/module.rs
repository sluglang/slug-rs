//! Native modules: the functions and resource types a provider registers
//! under a module name.

use crate::sync::Rc;
use alloc::boxed::Box;
use alloc::string::{String, ToString};
use core::any::Any;
use core::marker::PhantomData;
use core::sync::atomic::Ordering;

use super::call::NativeCall;
use super::function::{NativeDescriptorError, NativeFunction};
use super::resources::{NativeResourceType, ResourceTypeRegistration};
use super::values::{NativeArity, NativeStatus};
use super::{NEXT_MODULE_ID, NEXT_RESOURCE_TYPE_ID};
use crate::platform::HashSet;

#[derive(Clone)]
pub struct NativeModule {
    pub(super) inner: Rc<NativeModuleInner>,
}

pub(super) struct NativeModuleInner {
    pub(super) id: usize,
    pub(super) name: Rc<str>,
    pub(super) state: Box<dyn Any>,
    /// Whether `state` is `Send + Sync`, as a module whose functions a fork
    /// may call, on another thread, must have.
    pub(super) thread_safe_state: bool,
    pub(super) function_signatures: crate::sync::Lock<HashSet<(String, NativeArity)>>,
    pub(super) resource_types: crate::sync::Lock<HashSet<String>>,
}

impl NativeModule {
    /// Creates one identity-bearing native module instance with opaque state.
    ///
    /// # Errors
    ///
    /// Returns an error when the module name is empty.
    pub fn new<T: Any>(name: impl Into<Rc<str>>, state: T) -> Result<Self, NativeDescriptorError> {
        Self::new_with_scope(name, state, NEXT_MODULE_ID.fetch_add(1, Ordering::Relaxed))
    }

    /// Creates a module whose state is safe to share between threads, so
    /// its functions may be declared thread-safe
    /// ([`NativeFunction::declare_thread_safe`]) and called from forks.
    ///
    /// # Errors
    ///
    /// Returns an error when the module name is empty.
    pub fn new_thread_safe<T: Any + Send + Sync>(
        name: impl Into<Rc<str>>,
        state: T,
    ) -> Result<Self, NativeDescriptorError> {
        Self::build(
            name,
            Box::new(state),
            NEXT_MODULE_ID.fetch_add(1, Ordering::Relaxed),
            true,
        )
    }

    /// A module in a shared resource scope whose state may be declared
    /// thread-safe though its type is not `Send + Sync`.
    ///
    /// # Safety
    ///
    /// While any of its functions declared thread-safe may run, on any
    /// thread, the state must be used only through shared references, with
    /// no reference count changed and nothing mutated but atomically, and it
    /// must not be dropped on a thread other than the one that made it.
    ///
    /// # Errors
    ///
    /// Returns an error when the module name is empty.
    #[doc(hidden)]
    #[allow(
        unsafe_code,
        reason = "the caller vouches for a state the compiler cannot check"
    )]
    pub unsafe fn new_thread_safe_with_scope_unchecked<T: Any>(
        name: impl Into<Rc<str>>,
        state: T,
        scope_id: usize,
    ) -> Result<Self, NativeDescriptorError> {
        Self::build(name, Box::new(state), scope_id, true)
    }

    /// Allocates a resource scope shared by several modules, from the same
    /// counter as [`Self::new`], so it never equals another module's id.
    #[doc(hidden)]
    #[must_use]
    pub fn new_shared_scope() -> usize {
        NEXT_MODULE_ID.fetch_add(1, Ordering::Relaxed)
    }

    #[doc(hidden)]
    pub fn new_with_scope<T: Any>(
        name: impl Into<Rc<str>>,
        state: T,
        scope_id: usize,
    ) -> Result<Self, NativeDescriptorError> {
        Self::build(name, Box::new(state), scope_id, false)
    }

    pub(super) fn build(
        name: impl Into<Rc<str>>,
        state: Box<dyn Any>,
        scope_id: usize,
        thread_safe_state: bool,
    ) -> Result<Self, NativeDescriptorError> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(NativeDescriptorError::new(
                "native module name cannot be empty",
            ));
        }
        Ok(Self {
            inner: Rc::new(NativeModuleInner {
                id: scope_id,
                name,
                state,
                thread_safe_state,
                function_signatures: crate::sync::Lock::new(HashSet::new()),
                resource_types: crate::sync::Lock::new(HashSet::new()),
            }),
        })
    }

    /// Describes a synchronous function owned by this module.
    ///
    /// # Errors
    ///
    /// Returns an error when the binding name is empty.
    pub fn function(
        &self,
        name: impl Into<Rc<str>>,
        arity: NativeArity,
        callback: for<'call> fn(&mut NativeCall<'call>) -> NativeStatus,
    ) -> Result<NativeFunction, NativeDescriptorError> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(NativeDescriptorError::new(
                "native function name cannot be empty",
            ));
        }
        if !self
            .inner
            .function_signatures
            .lock()
            .insert((name.to_string(), arity))
        {
            return Err(NativeDescriptorError::new(format!(
                "native function `{}.{name}` with arity {arity:?} is already registered",
                self.inner.name
            )));
        }
        Ok(NativeFunction::new(
            self.clone(),
            name,
            arity,
            None,
            callback,
        ))
    }

    /// Describes a synchronous function with an opaque module-defined member key.
    ///
    /// The key is available only to its callback. It does not participate in
    /// Slug source overload selection or expose source type annotations.
    ///
    /// # Errors
    ///
    /// Returns an error when the binding or member key is empty, or when the
    /// module already contains the same binding and arity.
    pub fn function_with_member_key(
        &self,
        name: impl Into<Rc<str>>,
        arity: NativeArity,
        member_key: impl Into<Rc<str>>,
        callback: for<'call> fn(&mut NativeCall<'call>) -> NativeStatus,
    ) -> Result<NativeFunction, NativeDescriptorError> {
        let member_key = member_key.into();
        if member_key.trim().is_empty() {
            return Err(NativeDescriptorError::new(
                "native function member key cannot be empty",
            ));
        }
        let function = self.function(name, arity, callback)?;
        Ok(NativeFunction::new(
            self.clone(),
            function.0.name.clone(),
            arity,
            Some(member_key),
            callback,
        ))
    }

    /// Registers an identity-bearing resource type and its lifecycle callbacks.
    ///
    /// # Errors
    ///
    /// Returns an error for an empty or duplicate type name.
    pub fn resource_type<T: Any>(
        &self,
        name: impl Into<Rc<str>>,
        close: fn(&mut T),
        destroy: fn(T),
    ) -> Result<NativeResourceType<T>, NativeDescriptorError> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(NativeDescriptorError::new(
                "native resource type name cannot be empty",
            ));
        }
        if !self.inner.resource_types.lock().insert(name.to_string()) {
            return Err(NativeDescriptorError::new(format!(
                "native resource type `{}` is already registered in module `{}`",
                name, self.inner.name
            )));
        }
        Ok(NativeResourceType {
            registration: Rc::new(ResourceTypeRegistration {
                id: NEXT_RESOURCE_TYPE_ID.fetch_add(1, Ordering::Relaxed),
                module_id: self.inner.id,
                name,
                close: Box::new(move |payload| {
                    if let Some(payload) = payload.downcast_mut::<T>() {
                        close(payload);
                    }
                }),
                destroy: Box::new(move |payload| {
                    if let Ok(payload) = payload.downcast::<T>() {
                        destroy(*payload);
                    }
                }),
            }),
            marker: PhantomData,
        })
    }

    pub(super) fn resource_type_names(&self) -> HashSet<String> {
        self.inner.resource_types.lock().clone()
    }
}
