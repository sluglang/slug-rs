//! The native function interface: how Rust functions and resources are
//! provided to Slug programs. This module holds the boundary that catches a
//! native function's panic; its children hold the rest:
//!
//! - `module`: native modules, which register functions and resource types.
//! - `function`: native functions and their descriptors.
//! - `call`: what a native function sees when called, and what it returns.
//! - `values`: values across the boundary, owned and borrowed, and errors.
//! - `resources`: resources, their types, and the registry that closes them.
//! - `producer`: channel producers foreign threads publish values through.

#[cfg(not(target_os = "none"))]
use alloc::boxed::Box;
#[cfg(not(target_os = "none"))]
use core::cell::Cell;
use core::sync::atomic::AtomicUsize;
#[cfg(not(target_os = "none"))]
use std::panic::{AssertUnwindSafe, catch_unwind};
#[cfg(not(target_os = "none"))]
use std::sync::Once;

mod call;
mod function;
mod module;
mod producer;
mod resources;
mod values;

pub use call::NativeCall;
pub(crate) use call::NativeInvocation;
pub use function::{NativeDescriptorError, NativeFunction};
pub use module::NativeModule;
pub use producer::{NativeChannelProducer, NativeProducerStatus, NativeSendValue};
pub use resources::{
    NativeResource, NativeResourceRegistry, NativeResourceType, native_resource_registry,
};
pub use values::{
    NativeArity, NativeEnumCase, NativeError, NativeOwnedValue, NativeStatus, NativeValueKind,
    NativeValueRef,
};

static NEXT_MODULE_ID: AtomicUsize = AtomicUsize::new(1);
static NEXT_RESOURCE_TYPE_ID: AtomicUsize = AtomicUsize::new(1);
#[cfg(not(target_os = "none"))]
static NATIVE_PANIC_HOOK: Once = Once::new();

#[cfg(not(target_os = "none"))]
thread_local! {
    static NATIVE_BOUNDARY_DEPTH: Cell<usize> = const { Cell::new(0) };
}

#[cfg(not(target_os = "none"))]
struct NativeBoundaryGuard {
    previous_depth: usize,
}

#[cfg(not(target_os = "none"))]
impl NativeBoundaryGuard {
    fn enter() -> Self {
        install_native_panic_hook();
        let previous_depth = NATIVE_BOUNDARY_DEPTH.with(|depth| {
            let previous = depth.get();
            depth.set(previous.saturating_add(1));
            previous
        });
        Self { previous_depth }
    }
}

#[cfg(not(target_os = "none"))]
impl Drop for NativeBoundaryGuard {
    fn drop(&mut self) {
        NATIVE_BOUNDARY_DEPTH.with(|depth| depth.set(self.previous_depth));
    }
}

#[cfg(not(target_os = "none"))]
fn install_native_panic_hook() {
    NATIVE_PANIC_HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let inside_native = NATIVE_BOUNDARY_DEPTH.with(|depth| depth.get() > 0);
            if !inside_native {
                previous(info);
            }
        }));
    });
}

#[cfg(not(target_os = "none"))]
fn catch_native_unwind<R>(operation: impl FnOnce() -> R) -> std::thread::Result<R> {
    let _guard = NativeBoundaryGuard::enter();
    catch_unwind(AssertUnwindSafe(operation))
}

#[cfg(target_os = "none")]
fn catch_native_unwind<R>(operation: impl FnOnce() -> R) -> Result<R, ()> {
    Ok(operation())
}

#[cfg(test)]
mod tests {
    use super::resources::{NativeResourceState, REGISTRY_COMPACT_MINIMUM};
    use super::*;
    use crate::platform::HashSet;
    use crate::sync::Rc;
    use crate::value::Channel;
    use core::cell::RefCell;

    #[test]
    fn resource_registration_names_are_unique_per_module() {
        let module = NativeModule::new("test.resources", ()).unwrap();
        module
            .resource_type("Resource", |_payload: &mut ()| {}, |_payload: ()| {})
            .unwrap();

        assert_eq!(
            module.resource_type_names(),
            HashSet::from(["Resource".to_owned()])
        );
        let result = module.resource_type("Resource", |_payload: &mut ()| {}, |_payload: ()| {});
        let Err(error) = result else {
            panic!("resource names must be unique per module");
        };
        assert!(
            error
                .to_string()
                .contains("native resource type `Resource` is already registered")
        );
    }

    #[test]
    fn native_resource_registry_compacts_dead_weak_entries() {
        let registry = native_resource_registry();
        let module = NativeModule::new("test.registry", ()).unwrap();
        let resource_type = module
            .resource_type("value", |_payload: &mut ()| {}, |_payload: ()| {})
            .unwrap();
        let resource = Rc::new(NativeResource {
            registration: resource_type.registration.clone(),
            module: module.inner.clone(),
            payload: RefCell::new(Some(Box::new(()))),
            state: Cell::new(NativeResourceState::Open),
            owner: 0,
            #[cfg(all(feature = "threads", not(target_os = "none")))]
            home: crate::vm::island::Inbox::current(),
        });
        registry.register(vec![Rc::downgrade(&resource)]);
        assert_eq!(registry.tracked_count(), 1);
        drop(resource);

        for _ in 0..1000 {
            let resource = Rc::new(NativeResource {
                registration: resource_type.registration.clone(),
                module: module.inner.clone(),
                payload: RefCell::new(Some(Box::new(()))),
                state: Cell::new(NativeResourceState::Open),
                owner: 0,
                #[cfg(all(feature = "threads", not(target_os = "none")))]
                home: crate::vm::island::Inbox::current(),
            });
            registry.register(vec![Rc::downgrade(&resource)]);
        }
        assert!(registry.tracked_count() <= REGISTRY_COMPACT_MINIMUM);
    }

    #[test]
    fn producer_is_thread_safe_bounded_and_closed() {
        let producer = NativeChannelProducer::bounded(1);
        let sender = producer.clone();
        let status = std::thread::spawn(move || sender.try_send(NativeSendValue::integer(7)))
            .join()
            .expect("producer thread completes");
        assert_eq!(status, NativeProducerStatus::Sent);
        assert_eq!(
            producer.try_send(NativeSendValue::integer(8)),
            NativeProducerStatus::Full(NativeSendValue::integer(8))
        );
        producer.close();
        assert!(producer.is_closed());
        assert_eq!(
            producer.try_send(NativeSendValue::integer(9)),
            NativeProducerStatus::Closed(NativeSendValue::integer(9))
        );
    }

    #[test]
    fn receiver_handles_do_not_count_as_external_producer_leases() {
        let producer = NativeChannelProducer::bounded(1);
        let receiver = producer.receiver_handle();
        let second = producer.clone();
        assert!(receiver.has_external_producer());

        drop(producer);
        assert!(receiver.has_external_producer());
        drop(second);
        assert!(!receiver.has_external_producer());
    }

    #[test]
    fn dropping_a_paired_receiver_revokes_its_producer() {
        let (channel, producer) = Channel::native(1);
        drop(channel);
        assert!(producer.is_closed());
        assert_eq!(
            producer.try_send(NativeSendValue::integer(7)),
            NativeProducerStatus::Closed(NativeSendValue::integer(7))
        );
    }

    #[test]
    fn rejected_producer_values_remain_owned_by_the_sender() {
        let producer = NativeChannelProducer::bounded(1);
        assert_eq!(
            producer.try_send(NativeSendValue::string("first")),
            NativeProducerStatus::Sent
        );
        assert_eq!(
            producer.try_send(NativeSendValue::bytes(vec![1, 2, 3])),
            NativeProducerStatus::Full(NativeSendValue::bytes(vec![1, 2, 3]))
        );
        producer.close();
        assert_eq!(
            producer.try_send(NativeSendValue::string("closed")),
            NativeProducerStatus::Closed(NativeSendValue::string("closed"))
        );
    }

    #[test]
    fn a_typed_producer_sends_only_values_of_its_type() {
        use crate::bytecode::MatchType;
        use NativeSendValue as V;
        use alloc::sync::Arc;

        // `type Tree = num|list<Tree>`, and `[str, num|nil]`.
        let tree = MatchType::Recursive(Box::new(MatchType::Union(vec![
            MatchType::Num,
            MatchType::List(Some(Box::new(MatchType::Recur(0)))),
        ])));
        let pair = MatchType::Tuple(vec![
            MatchType::Str,
            MatchType::Union(vec![MatchType::Num, MatchType::Nil]),
        ]);
        let send = |accepts: &MatchType, value: V| {
            NativeChannelProducer::bounded(1)
                .accepting(Some(Arc::new(accepts.clone())))
                .try_send(value)
        };
        let nested = V::list(vec![V::integer(1), V::list(vec![V::float(2.5)])]);
        assert_eq!(send(&tree, nested), NativeProducerStatus::Sent);
        let leaf = V::list(vec![V::list(vec![V::string("x")])]);
        assert_eq!(
            send(&tree, leaf.clone()),
            NativeProducerStatus::Invalid(leaf)
        );
        assert_eq!(
            send(&pair, V::list(vec![V::string("a"), V::nil()])),
            NativeProducerStatus::Sent
        );
        let short = V::list(vec![V::string("a")]);
        assert_eq!(
            send(&pair, short.clone()),
            NativeProducerStatus::Invalid(short)
        );
        // A literal type takes the value it names, an integer as a float.
        assert_eq!(
            send(&MatchType::Number(2), V::float(2.0)),
            NativeProducerStatus::Sent
        );
        assert_eq!(
            send(&MatchType::Text("on".into()), V::string("off")),
            NativeProducerStatus::Invalid(V::string("off"))
        );
    }

    #[test]
    fn concurrent_senders_observe_revocation_without_losing_rejected_values() {
        use std::sync::{Arc, Barrier};

        let producer = NativeChannelProducer::bounded(1);
        let start = Arc::new(Barrier::new(9));
        let senders = (0_i64..8)
            .map(|index| {
                let producer = producer.clone();
                let start = start.clone();
                std::thread::spawn(move || {
                    start.wait();
                    let mut value = NativeSendValue::integer(index);
                    loop {
                        match producer.try_send(value) {
                            NativeProducerStatus::Sent => {
                                value = NativeSendValue::integer(index);
                            }
                            NativeProducerStatus::Full(rejected) => value = rejected,
                            NativeProducerStatus::Closed(rejected) => return rejected,
                            NativeProducerStatus::Invalid(_) => unreachable!("untyped"),
                        }
                    }
                })
            })
            .collect::<Vec<_>>();
        start.wait();
        std::thread::sleep(std::time::Duration::from_millis(5));
        producer.close();

        for (index, sender) in (0_i64..).zip(senders) {
            assert_eq!(
                sender.join().expect("sender thread completes"),
                NativeSendValue::integer(index)
            );
        }
    }
}
