use std::sync::{Arc, Mutex};
use std::{
    cell::Cell,
    panic::{AssertUnwindSafe, catch_unwind},
    rc::Rc,
};

use slug_frontend::{ModuleHost, compile};
use slug_loader::{ModuleLoadError, ModuleRequest, ModuleResolver, ModuleSource};
#[cfg(feature = "concurrency")]
use slug_vm::SelectCase;
use slug_vm::VmProgress;
use slug_vm::{
    CallArgumentKind, CallableIdentity, Capture, CaptureListId, Chunk, EmptyVmConfiguration,
    GlobalNameId, MatchMapKey, MatchPatternId, MatchRest, NativeArity, NativeCall, NativeError,
    NativeModule, NativeOwnedValue, NativeResourceType, NativeStatus, Op, PackLayout, Program,
    ProgramBuilder, RuntimeErrorKind, SchemaField, SchemaFields, SchemaFieldsId, SourceSpan,
    SpanId, StructFieldsId, Value, Vm,
};

#[cfg(feature = "metrics")]
use slug_vm::MatchPattern;

fn program_with_main(main: Chunk) -> Program {
    program_with(Program::new(), main)
}

/// `program`, whose metadata `main`'s instructions refer to, with `main`.
fn program_with(mut program: Program, main: Chunk) -> Program {
    program.add_chunk(main);
    program
}

trait VmWithModuleHost {
    fn with_module_loader(loader: ModuleHost) -> Self;
}

impl VmWithModuleHost for Vm {
    fn with_module_loader(loader: ModuleHost) -> Self {
        Self::with_host(slug_vm::Shared::new(loader))
    }
}

struct NoModuleResolver;

/// A host that compiles with the desktop host's builtin contract, so a
/// source's builtins, as `chan<T>(capacity)`, have their types.
fn host_with_builtins() -> ModuleHost {
    let contract = slug_loader::StaticModuleProvider::new(
        slug_loader::BUILTIN_CONTRACT,
        ModuleSource {
            key: slug_loader::ModuleKey::new("static:slug.builtin"),
            diagnostic_name: "slug.builtin".into(),
            text: include_str!("../../../lib/slug/builtin.slug").into(),
            activation: None,
        },
    )
    .expect("the builtin contract is a module");
    let resolver =
        slug_loader::StaticModuleResolver::new([contract]).expect("one provider has a unique name");
    ModuleHost::with_resolver(Rc::new(resolver), Rc::new(EmptyVmConfiguration))
}

/// Compiles `source` with the desktop host's builtin contract.
fn compile_with_builtins(path: &str, source: &str) -> Result<Program, slug_frontend::SourceError> {
    host_with_builtins().compile_source(path, source)
}

/// Compiles `source`, with the builtin contract, as the module `module`,
/// whose `foreign` declarations bind the host functions of that name.
#[cfg(feature = "concurrency")]
fn compile_hosted(
    module: &str,
    path: &str,
    source: &str,
) -> Result<Program, slug_frontend::SourceError> {
    let mut program = compile_with_builtins(path, source)?;
    program.set_module_name(module);
    Ok(program)
}

/// A VM on a module host, with the builtins `chan` and `close`, whose
/// `foreign` declarations bind `natives`.
#[cfg(feature = "concurrency")]
fn hosted_vm(natives: Vec<slug_vm::NativeFunction>) -> Vm {
    let mut vm = Vm::with_module_loader(host_with_builtins());
    let builtins = vm_with_channel_constructor_natives();
    for native in builtins {
        vm.define_native(native).expect("a builtin is defined once");
    }
    vm.define_foreign_batch(natives)
        .expect("the test's host functions are unique");
    vm
}

/// A VM running `source`, compiled as the module `module`, whose `foreign`
/// declarations bind `natives`.
#[cfg(feature = "concurrency")]
fn hosted(module: &str, source: &str, natives: Vec<slug_vm::NativeFunction>) -> (Vm, Program) {
    let program = compile_hosted(module, &format!("{module}.slug"), source)
        .unwrap_or_else(|error| panic!("compile {module}: {error:?}"));
    (hosted_vm(natives), program)
}

impl ModuleResolver for NoModuleResolver {
    fn resolve(&self, request: ModuleRequest<'_>) -> Result<ModuleSource, ModuleLoadError> {
        Err(ModuleLoadError::NotFound {
            name: request.name.into(),
            searched: Vec::new(),
            suggestions: Vec::new(),
            elsewhere: Vec::new(),
            hints: Vec::new(),
        })
    }
}

/// The `chan` builtin, as the desktop host provides it: a channel's ends.
#[cfg(feature = "concurrency")]
fn native_make_channel(call: &mut NativeCall<'_>) -> NativeStatus {
    if call.argument_count() == 0 {
        let channel = call.plain_channel(0);
        return call.return_value(channel);
    }
    let capacity = match call.argument(0).and_then(slug_vm::NativeValueRef::as_i64) {
        Ok(value) => match usize::try_from(value) {
            Ok(value) => value,
            Err(_) => {
                return call.raise(NativeError::new(
                    "native.type",
                    "channel capacity must not be negative or too large",
                ));
            }
        },
        Err(error) => return call.raise(error),
    };
    let channel = call.plain_channel(capacity);
    call.return_value(channel)
}

#[cfg(feature = "concurrency")]
fn native_close(call: &mut NativeCall<'_>) -> NativeStatus {
    if let Err(error) = call.close_channel(0) {
        return call.raise(error);
    }
    call.return_value(slug_vm::NativeOwnedValue::nil())
}

/// A VM with the builtins `chan` and `close`, which the sources these tests
/// compile call as the desktop host provides them.
#[cfg(feature = "concurrency")]
fn vm_with_channel_constructor() -> Vm {
    let mut vm = Vm::new();
    for native in vm_with_channel_constructor_natives() {
        vm.define_native(native).expect("a builtin is defined once");
    }
    vm
}

/// The builtins `chan` and `close`.
#[cfg(feature = "concurrency")]
fn vm_with_channel_constructor_natives() -> Vec<slug_vm::NativeFunction> {
    let module = NativeModule::new("slug.builtin", ()).expect("native module is valid");
    vec![
        module
            .function(
                "chan",
                NativeArity::Range {
                    minimum: 0,
                    maximum: 1,
                },
                native_make_channel,
            )
            .expect("native channel constructor is valid"),
        module
            .function("close", NativeArity::Exact(1), native_close)
            .expect("native close is valid"),
    ]
}

mod native_resource_fixture {
    use std::{cell::RefCell, rc::Rc};

    use super::*;

    struct Payload {
        closed: Rc<Cell<usize>>,
        destroyed: Rc<Cell<usize>>,
        panic_on_first_close: bool,
    }

    struct State {
        first: Rc<RefCell<Option<NativeResourceType<Payload>>>>,
        second: Rc<RefCell<Option<NativeResourceType<Payload>>>>,
        closed: Rc<Cell<usize>>,
        destroyed: Rc<Cell<usize>>,
    }

    pub fn module(closed: Rc<Cell<usize>>, destroyed: Rc<Cell<usize>>) -> NativeModule {
        let first = Rc::new(RefCell::new(None));
        let second = Rc::new(RefCell::new(None));
        let module = NativeModule::new(
            "test.shared_resources",
            State {
                first: first.clone(),
                second: second.clone(),
                closed,
                destroyed,
            },
        )
        .unwrap();
        *first.borrow_mut() = Some(module.resource_type("first", close, destroy).unwrap());
        *second.borrow_mut() = Some(module.resource_type("second", close, destroy).unwrap());
        module
    }

    pub fn install(vm: &mut Vm, module: &NativeModule) {
        for (name, arity, callback) in [
            (
                "make_resource",
                NativeArity::Exact(0),
                make_resource as for<'call> fn(&mut NativeCall<'call>) -> NativeStatus,
            ),
            ("wrong_resource", NativeArity::Exact(1), wrong_resource),
            ("close_resource", NativeArity::Exact(1), close_resource),
            ("busy_then_close", NativeArity::Exact(1), busy_then_close),
            ("retry_close", NativeArity::Exact(1), retry_close),
            (
                "fail_with_resource",
                NativeArity::Exact(0),
                fail_with_resource,
            ),
            (
                "make_panicking_resource",
                NativeArity::Exact(0),
                make_panicking_resource,
            ),
        ] {
            vm.define_native(module.function(name, arity, callback).unwrap())
                .unwrap();
        }
    }

    fn close(payload: &mut Payload) {
        if payload.panic_on_first_close {
            payload.panic_on_first_close = false;
            panic!("first close fails");
        }
        payload.closed.set(payload.closed.get() + 1);
    }

    fn destroy(payload: Payload) {
        let Payload { destroyed, .. } = payload;
        destroyed.set(destroyed.get() + 1);
    }

    fn make_resource(call: &mut NativeCall<'_>) -> NativeStatus {
        let state = call.state::<State>().unwrap();
        let resource_type = state.first.borrow().as_ref().unwrap().clone();
        let payload = Payload {
            closed: state.closed.clone(),
            destroyed: state.destroyed.clone(),
            panic_on_first_close: false,
        };
        match call.resource(&resource_type, payload) {
            Ok(value) => call.return_value(value),
            Err(error) => call.raise(error),
        }
    }

    fn make_panicking_resource(call: &mut NativeCall<'_>) -> NativeStatus {
        let state = call.state::<State>().unwrap();
        let resource_type = state.first.borrow().as_ref().unwrap().clone();
        let payload = Payload {
            closed: state.closed.clone(),
            destroyed: state.destroyed.clone(),
            panic_on_first_close: true,
        };
        match call.resource(&resource_type, payload) {
            Ok(value) => call.return_value(value),
            Err(error) => call.raise(error),
        }
    }

    fn wrong_resource(call: &mut NativeCall<'_>) -> NativeStatus {
        let resource_type = call
            .state::<State>()
            .unwrap()
            .second
            .borrow()
            .as_ref()
            .unwrap()
            .clone();
        match call.with_resource(0, &resource_type, |_| ()) {
            Ok(()) => call.return_value(NativeOwnedValue::nil()),
            Err(error) => call.raise(error),
        }
    }

    fn close_resource(call: &mut NativeCall<'_>) -> NativeStatus {
        let resource_type = call
            .state::<State>()
            .unwrap()
            .first
            .borrow()
            .as_ref()
            .unwrap()
            .clone();
        if let Err(error) = call.close_resource(0, &resource_type) {
            return call.raise(error);
        }
        if let Err(error) = call.close_resource(0, &resource_type) {
            return call.raise(error);
        }
        call.return_value(NativeOwnedValue::nil())
    }

    fn busy_then_close(call: &mut NativeCall<'_>) -> NativeStatus {
        let resource_type = call
            .state::<State>()
            .unwrap()
            .first
            .borrow()
            .as_ref()
            .unwrap()
            .clone();
        let nested = match call.with_resource(0, &resource_type, |_| {
            call.close_resource(0, &resource_type)
        }) {
            Ok(result) => result,
            Err(error) => return call.raise(error),
        };
        if nested.is_ok() {
            return call.raise(NativeError::new(
                "test.expected_busy",
                "overlapping close unexpectedly succeeded",
            ));
        }
        if let Err(error) = call.close_resource(0, &resource_type) {
            return call.raise(error);
        }
        call.return_value(NativeOwnedValue::nil())
    }

    fn retry_close(call: &mut NativeCall<'_>) -> NativeStatus {
        let resource_type = call
            .state::<State>()
            .unwrap()
            .first
            .borrow()
            .as_ref()
            .unwrap()
            .clone();
        if call.close_resource(0, &resource_type).is_ok() {
            return call.raise(NativeError::new(
                "test.expected_close_failure",
                "first close unexpectedly succeeded",
            ));
        }
        if let Err(error) = call.close_resource(0, &resource_type) {
            return call.raise(error);
        }
        call.return_value(NativeOwnedValue::nil())
    }

    fn fail_with_resource(call: &mut NativeCall<'_>) -> NativeStatus {
        let state = call.state::<State>().unwrap();
        let resource_type = state.first.borrow().as_ref().unwrap().clone();
        let payload = Payload {
            closed: state.closed.clone(),
            destroyed: state.destroyed.clone(),
            panic_on_first_close: false,
        };
        match call.resource(&resource_type, payload) {
            Ok(value) => call.raise(
                NativeError::new("test.resource_error", "resource in error data").with_data(value),
            ),
            Err(error) => call.raise(error),
        }
    }
}

// Feature-oriented VM test modules. Shared bytecode and native-resource
// fixtures remain here because several independent execution boundaries use
// them.
#[path = "vm/bytecode.rs"]
mod bytecode;
#[path = "vm/calls_and_native.rs"]
mod calls_and_native;
#[path = "vm/collections.rs"]
mod collections;
#[cfg(feature = "concurrency")]
#[path = "vm/concurrency.rs"]
mod concurrency;
#[path = "vm/host_contract.rs"]
mod host_contract;
#[path = "vm/json.rs"]
mod json;
#[path = "vm/lifecycle.rs"]
mod lifecycle;
#[cfg(feature = "threads")]
#[path = "vm/profile.rs"]
mod profile;
#[path = "vm/runtime.rs"]
mod runtime;
