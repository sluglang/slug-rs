//! Native resources: their types, the registry that tracks and closes
//! them, and the handles values hold.

use crate::sync::{Rc, Weak};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::any::Any;
use core::cell::{Cell, RefCell};
use core::fmt;
use core::marker::PhantomData;

use super::catch_native_unwind;
use super::module::NativeModuleInner;

#[derive(Clone)]
#[doc(hidden)]
pub struct NativeResourceRegistry(pub(super) Rc<NativeResourceRegistryInner>);

pub(super) struct NativeResourceRegistryInner {
    pub(super) resources: RefCell<Vec<Weak<NativeResource>>>,
    /// The tracked count at which `register` next drops dead entries: twice
    /// the count left by the last compaction, so compaction is amortized
    /// constant time per registered resource.
    pub(super) compact_at: Cell<usize>,
}

/// The fewest tracked entries at which `register` compacts.
pub(super) const REGISTRY_COMPACT_MINIMUM: usize = 32;

#[doc(hidden)]
#[must_use]
pub fn native_resource_registry() -> NativeResourceRegistry {
    NativeResourceRegistry(Rc::new(NativeResourceRegistryInner {
        resources: RefCell::new(Vec::new()),
        compact_at: Cell::new(REGISTRY_COMPACT_MINIMUM),
    }))
}

impl NativeResourceRegistry {
    #[doc(hidden)]
    #[must_use]
    pub fn new() -> Self {
        native_resource_registry()
    }

    /// Tracks the resources a native call created. Most calls create none,
    /// so this does nothing for them; it drops dead entries only as the list
    /// grows, rather than scanning it on every call.
    pub(crate) fn register(&self, resources: Vec<Weak<NativeResource>>) {
        if resources.is_empty() {
            return;
        }
        let mut tracked = self.0.resources.borrow_mut();
        if tracked.len() >= self.0.compact_at.get() {
            tracked.retain(|resource| resource.strong_count() > 0);
            self.0
                .compact_at
                .set((tracked.len() * 2).max(REGISTRY_COMPACT_MINIMUM));
        }
        tracked.extend(
            resources
                .into_iter()
                .filter(|resource| resource.strong_count() > 0),
        );
    }

    pub(crate) fn close_all(&self) {
        let resources = self.0.resources.borrow().clone();
        for resource in resources {
            if let Some(resource) = resource.upgrade() {
                let _ = resource.close();
            }
        }
    }

    /// Deterministically closes and destroys every tracked resource.
    ///
    /// This is the shutdown counterpart to ordinary `close`: it takes each
    /// payload after closing it, so a later Rust drop has only a tombstone to
    /// observe.  Native plugin code can consequently be unloaded safely.
    #[doc(hidden)]
    #[must_use]
    pub fn finalize_all_for_shutdown(&self) -> Vec<String> {
        let resources = self.0.resources.borrow().clone();
        resources
            .into_iter()
            .filter_map(|resource| resource.upgrade())
            .filter_map(|resource| resource.finalize_for_shutdown().err())
            .collect()
    }

    #[cfg(test)]
    pub(super) fn tracked_count(&self) -> usize {
        self.0.resources.borrow().len()
    }
}

impl fmt::Debug for NativeResourceRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeResourceRegistry")
            .field("tracked", &self.0.resources.borrow().len())
            .finish()
    }
}

impl Drop for NativeResourceRegistryInner {
    fn drop(&mut self) {
        for resource in self.resources.get_mut().iter() {
            if let Some(resource) = resource.upgrade() {
                let _ = resource.close();
            }
        }
    }
}

pub struct NativeResourceType<T> {
    pub(super) registration: Rc<ResourceTypeRegistration>,
    pub(super) marker: PhantomData<fn() -> T>,
}

impl<T> Clone for NativeResourceType<T> {
    fn clone(&self) -> Self {
        Self {
            registration: self.registration.clone(),
            marker: PhantomData,
        }
    }
}

// Each wraps a function pointer, so a resource type can be held in the
// state of a module whose functions forks may call.
pub(super) type ResourceClose = dyn Fn(&mut dyn Any) + Send + Sync;

pub(super) type ResourceDestroy = dyn Fn(Box<dyn Any>) + Send + Sync;

pub(super) struct ResourceTypeRegistration {
    pub(super) id: usize,
    pub(super) module_id: usize,
    pub(super) name: Rc<str>,
    pub(super) close: Box<ResourceClose>,
    pub(super) destroy: Box<ResourceDestroy>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum NativeResourceState {
    Open,
    Closing,
    Closed,
}

#[doc(hidden)]
pub struct NativeResource {
    pub(super) registration: Rc<ResourceTypeRegistration>,
    pub(super) module: Rc<NativeModuleInner>,
    pub(super) payload: RefCell<Option<Box<dyn Any>>>,
    pub(super) state: Cell<NativeResourceState>,
    /// The fork domain of the task that made it, or zero: only tasks of the
    /// same domain use it, which a fork holding its spawner's resource is
    /// not. Its payload and state are those of one thread.
    pub(super) owner: u32,
    /// The thread that made it, where its payload is destroyed whichever
    /// thread lets go of it last.
    #[cfg(all(feature = "threads", not(target_os = "none")))]
    pub(super) home: alloc::sync::Arc<crate::vm::island::Inbox>,
}

impl fmt::Debug for NativeResource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeResource")
            .field("module", &self.module.name)
            .field("resource_type", &self.registration.name)
            .field("state", &self.state.get())
            .finish_non_exhaustive()
    }
}

impl NativeResource {
    pub(crate) fn has_type(&self, module_name: &str, type_name: &str) -> bool {
        self.module.name.as_ref() == module_name && self.registration.name.as_ref() == type_name
    }

    pub(crate) fn has_type_in_scope(
        &self,
        scope_id: usize,
        module_name: &str,
        type_name: &str,
    ) -> bool {
        self.registration.module_id == scope_id
            && self.module.name.as_ref() == module_name
            && self.registration.name.as_ref() == type_name
    }

    pub(crate) fn close(&self) -> Result<(), String> {
        match self.state.get() {
            NativeResourceState::Closed => return Ok(()),
            NativeResourceState::Closing => {
                return Err(format!(
                    "native resource `{}` is already being closed",
                    self.registration.name
                ));
            }
            NativeResourceState::Open => self.state.set(NativeResourceState::Closing),
        }

        let Ok(mut payload) = self.payload.try_borrow_mut() else {
            self.state.set(NativeResourceState::Open);
            return Err(format!(
                "native resource `{}` is already in use",
                self.registration.name
            ));
        };
        let Some(payload) = payload.as_deref_mut() else {
            self.state.set(NativeResourceState::Closed);
            return Ok(());
        };

        if catch_native_unwind(|| (self.registration.close)(payload)).is_ok() {
            self.state.set(NativeResourceState::Closed);
            Ok(())
        } else {
            self.state.set(NativeResourceState::Open);
            Err(format!(
                "native resource `{}` close callback panicked",
                self.registration.name
            ))
        }
    }

    pub(super) fn finalize_for_shutdown(&self) -> Result<(), String> {
        let close_error = self.close().err();
        let Ok(mut payload) = self.payload.try_borrow_mut() else {
            return Err(format!(
                "native resource `{}` is already in use during shutdown",
                self.registration.name
            ));
        };
        if let Some(payload) = payload.take()
            && catch_native_unwind(|| (self.registration.destroy)(payload)).is_err()
        {
            self.state.set(NativeResourceState::Closed);
            return Err(format!(
                "native resource `{}` destroy callback panicked",
                self.registration.name
            ));
        }
        self.state.set(NativeResourceState::Closed);
        close_error.map_or(Ok(()), Err)
    }
}

impl Drop for NativeResource {
    fn drop(&mut self) {
        // A fork that held its spawner's resource may be the last to let go;
        // the payload is the spawner's thread's to destroy.
        #[cfg(all(feature = "threads", not(target_os = "none")))]
        if !self.home.is_current() {
            if let Some(payload) = self.payload.get_mut().take() {
                let registration = self.registration.clone();
                self.home.post(move || {
                    let _ = catch_native_unwind(|| (registration.destroy)(payload));
                });
            }
            return;
        }
        if let Some(payload) = self.payload.get_mut().take() {
            let _ = catch_native_unwind(|| (self.registration.destroy)(payload));
        }
    }
}
