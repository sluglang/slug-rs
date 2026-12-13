use std::rc::Rc;

use slug_frontend::ModuleHost;
use slug_loader::{ModuleKey, ModuleSource, StaticModuleProvider, StaticModuleResolver};
use slug_vm::{
    EmptyVmConfiguration, NativeArity, NativeCall, NativeError, NativeModule, NativeOwnedValue,
    NativeStatus, NativeValueKind, Value, VmHost, cslug,
};

fn host(modules: impl IntoIterator<Item = (&'static str, &'static str)>) -> ModuleHost {
    let providers = modules
        .into_iter()
        .map(|(name, text)| {
            StaticModuleProvider::new(
                name,
                ModuleSource {
                    key: ModuleKey::new(format!("memory:{name}")),
                    diagnostic_name: format!("{name}.slug"),
                    text: text.into(),
                    activation: None,
                },
            )
            .expect("valid static provider")
        })
        .collect::<Vec<_>>();
    let resolver = StaticModuleResolver::new(providers).expect("valid resolver");
    ModuleHost::with_resolver(Rc::new(resolver), Rc::new(EmptyVmConfiguration))
}

fn returns_seven(call: &mut NativeCall<'_>) -> NativeStatus {
    call.return_value(NativeOwnedValue::integer(7))
}

fn stops_after_first_gpio(call: &mut NativeCall<'_>) -> NativeStatus {
    call.raise(NativeError::new(
        "test.stop",
        "light walk reached its first GPIO write",
    ))
}

fn returns_nil(call: &mut NativeCall<'_>) -> NativeStatus {
    call.return_value(NativeOwnedValue::nil())
}

fn embedded_chan(call: &mut NativeCall<'_>) -> NativeStatus {
    let capacity = if call.argument_count() == 0 {
        0
    } else {
        match call.argument(0).and_then(slug_vm::NativeValueRef::as_i64) {
            Ok(value) => usize::try_from(value).unwrap_or(0),
            Err(error) => return call.raise(error),
        }
    };
    let channel = call.plain_channel(capacity);
    call.return_value(channel)
}

fn embedded_close(call: &mut NativeCall<'_>) -> NativeStatus {
    if let Err(error) = call.close_channel(0) {
        return call.raise(error);
    }
    call.return_value(NativeOwnedValue::nil())
}

fn embedded_len(call: &mut NativeCall<'_>) -> NativeStatus {
    let value = match call.argument(0) {
        Ok(value) => value,
        Err(error) => return call.raise(error),
    };
    let length = match value.kind() {
        NativeValueKind::String => match value.as_str() {
            Ok(value) => value.chars().count(),
            Err(error) => return call.raise(error),
        },
        NativeValueKind::Bytes => match value.as_bytes() {
            Ok(value) => value.len(),
            Err(error) => return call.raise(error),
        },
        NativeValueKind::List | NativeValueKind::Map => {
            value.len().expect("collection kind has a length")
        }
        kind => {
            return call.raise(NativeError::new(
                "native.type",
                format!("`len` expects str, bytes, list, or map, got {kind:?}"),
            ));
        }
    };
    let length = i64::try_from(length).expect("test values fit in an integer");
    call.return_value(NativeOwnedValue::integer(length))
}

fn firmware_host() -> ModuleHost {
    let host = host([
        (
            "slug.builtin",
            include_str!("../../../firmware/slug-embedded.clutch/modules/builtin.slug"),
        ),
        (
            "slug.gpio",
            include_str!("../../../firmware/slug-embedded.clutch/modules/gpio.slug"),
        ),
        (
            "slug.time",
            include_str!("../../../firmware/slug-embedded.clutch/modules/time.slug"),
        ),
    ]);
    let builtins = NativeModule::new("slug.builtin", ()).expect("valid native module");
    host.define_foreign_batch(vec![
        builtins
            .function("print", NativeArity::Variadic { minimum: 0 }, returns_nil)
            .expect("valid print function"),
        builtins
            .function("println", NativeArity::Variadic { minimum: 0 }, returns_nil)
            .expect("valid println function"),
        builtins
            .function("len", NativeArity::Exact(1), embedded_len)
            .expect("valid len function"),
    ])
    .expect("register embedded builtin descriptors");
    host
}

fn register_embedded_builtins(host: &cslug::ArtifactHost) {
    let builtins = NativeModule::new("slug.builtin", ()).expect("valid native module");
    for function in [
        builtins
            .function("print", NativeArity::Variadic { minimum: 0 }, returns_nil)
            .expect("valid print function"),
        builtins
            .function("println", NativeArity::Variadic { minimum: 0 }, returns_nil)
            .expect("valid println function"),
        builtins
            .function("len", NativeArity::Exact(1), embedded_len)
            .expect("valid len function"),
        builtins
            .function("keys", NativeArity::Exact(1), returns_nil)
            .expect("valid keys function"),
        builtins
            .function(
                "chan",
                NativeArity::Range {
                    minimum: 0,
                    maximum: 1,
                },
                embedded_chan,
            )
            .expect("valid chan function"),
        builtins
            .function("close", NativeArity::Exact(1), embedded_close)
            .expect("valid close function"),
    ] {
        host.register_builtin(function)
            .expect("register embedded builtin");
    }
}

#[test]
fn decoded_artifact_host_executes_closed_imports() {
    let artifact = host([("child", "export val value = 42\n")])
        .compile_artifact(
            "entry.slug",
            "val child = import(\"child\")\nval main = fn() { child.value }\n",
        )
        .expect("compile closed artifact");
    let bytes = cslug::encode(&artifact).expect("encode artifact");
    let artifact = cslug::decode(&bytes, cslug::Limits::default()).expect("decode artifact");

    assert_eq!(
        cslug::ArtifactHost::new(artifact, slug_vm::Shared::new(EmptyVmConfiguration))
            .expect("valid artifact")
            .run()
            .expect("execute closed import"),
        Value::Int(42)
    );
}

#[test]
fn artifact_host_rejects_imports_absent_from_its_graph() {
    let artifact = host([])
        .compile_artifact(
            "entry.slug",
            "val name = \"missing\"\nval main = fn() { import<{x: num}>(name) }\n",
        )
        .expect("compile artifact with dynamic import");

    let error = cslug::ArtifactHost::new(artifact, slug_vm::Shared::new(EmptyVmConfiguration))
        .expect("valid artifact")
        .run()
        .expect_err("missing artifact edge is checked");
    assert!(
        error
            .to_string()
            .contains("cannot check the interface of a computed import"),
        "{error}"
    );
}

fn returns_mixed_list(call: &mut NativeCall<'_>) -> NativeStatus {
    call.return_value(slug_vm::NativeOwnedValue::list(vec![
        slug_vm::NativeOwnedValue::integer(1),
        slug_vm::NativeOwnedValue::string("two"),
    ]))
}

#[test]
fn a_decoded_artifact_checks_a_foreign_result_in_full() {
    let artifact = host([(
        "slug.gpio",
        "export foreign pins = fn():list<num>\nexport foreign mixed = fn():list<num|str>\n",
    )])
    .compile_artifact(
        "entry.slug",
        "val gpio = import(\"slug.gpio\")\nval main = fn() { [gpio.mixed(), gpio.pins()] }\n",
    )
    .expect("compile artifact");
    let bytes = cslug::encode(&artifact).expect("encode artifact");
    let artifact = cslug::decode(&bytes, cslug::Limits::default()).expect("decode artifact");
    let artifact = cslug::ArtifactHost::new(artifact, slug_vm::Shared::new(EmptyVmConfiguration))
        .expect("valid artifact");
    let module = NativeModule::new("slug.gpio", ()).expect("valid native module");
    for name in ["pins", "mixed"] {
        artifact
            .register_foreign(
                module
                    .function(name, NativeArity::Exact(0), returns_mixed_list)
                    .expect("valid native function"),
            )
            .expect("register static provider");
    }
    let error = artifact.run().expect_err("\"two\" is not a num");
    assert!(
        error.message.contains(
            "expected list<num>, got list: the result of foreign `slug.gpio.pins`: the part `[1]` is str, but must be num"
        ),
        "{error:?}"
    );
}

#[test]
fn artifact_host_registers_static_module_qualified_foreign_functions() {
    let artifact = host([("slug.gpio", "export foreign write = fn():num\n")])
        .compile_artifact(
            "entry.slug",
            "val gpio = import(\"slug.gpio\")\nval main = fn() { gpio.write() }\n",
        )
        .expect("compile artifact");
    let artifact = cslug::ArtifactHost::new(artifact, slug_vm::Shared::new(EmptyVmConfiguration))
        .expect("valid artifact");
    let module = NativeModule::new("slug.gpio", ()).expect("valid native module");
    artifact
        .register_foreign(
            module
                .function("write", NativeArity::Exact(0), returns_seven)
                .expect("valid native function"),
        )
        .expect("register static provider");

    assert_eq!(
        artifact.run().expect("execute static provider"),
        Value::Int(7)
    );
}

#[test]
fn static_providers_must_exactly_match_artifact_foreign_contracts() {
    let compiled = || {
        host([("slug.gpio", "export foreign write = fn():num\n")])
            .compile_artifact(
                "entry.slug",
                "val gpio = import(\"slug.gpio\")\nval main = fn() { gpio.write() }\n",
            )
            .expect("compile artifact")
    };
    let missing = cslug::ArtifactHost::new(compiled(), slug_vm::Shared::new(EmptyVmConfiguration))
        .expect("valid artifact")
        .install_static_providers([])
        .expect_err("missing provider is rejected");
    assert!(matches!(missing, cslug::StaticProviderError::Missing(_)));

    let extra_host =
        cslug::ArtifactHost::new(compiled(), slug_vm::Shared::new(EmptyVmConfiguration))
            .expect("valid artifact");
    let extra_module = NativeModule::new("slug.extra", ()).expect("valid module");
    let extra = extra_module
        .function("write", NativeArity::Exact(0), returns_seven)
        .expect("valid function");
    assert!(matches!(
        extra_host.install_static_providers([cslug::StaticProvider::new(vec![extra])]),
        Err(cslug::StaticProviderError::Extra(_))
    ));

    let duplicate_host =
        cslug::ArtifactHost::new(compiled(), slug_vm::Shared::new(EmptyVmConfiguration))
            .expect("valid artifact");
    let gpio = NativeModule::new("slug.gpio", ()).expect("valid module");
    let first = gpio
        .function("write", NativeArity::Exact(0), returns_seven)
        .expect("valid function");
    let second_module = NativeModule::new("slug.gpio", ()).expect("valid module");
    let second = second_module
        .function("write", NativeArity::Exact(0), returns_seven)
        .expect("valid function");
    assert!(matches!(
        duplicate_host.install_static_providers([cslug::StaticProvider::new(vec![first, second])]),
        Err(cslug::StaticProviderError::Duplicate(_))
    ));

    let host = cslug::ArtifactHost::new(compiled(), slug_vm::Shared::new(EmptyVmConfiguration))
        .expect("valid artifact");
    let gpio = NativeModule::new("slug.gpio", ()).expect("valid module");
    let write = gpio
        .function("write", NativeArity::Exact(0), returns_seven)
        .expect("valid function");
    host.install_static_providers([cslug::StaticProvider::new(vec![write])])
        .expect("matching provider installs");
    assert_eq!(
        host.run().expect("matching provider executes"),
        Value::Int(7)
    );
}

#[test]
fn firmware_blink_graph_encodes_within_device_limits() {
    let artifact = firmware_host()
        .compile_artifact(
            "firmware/slug-esp32-s3/programs/blink.slug",
            include_str!("../../../firmware/slug-esp32-s3/programs/blink.slug"),
        )
        .expect("compile firmware blink graph");
    let bytes = cslug::encode(&artifact).expect("encode firmware blink graph");

    assert_eq!(
        cslug::decode(
            &bytes,
            cslug::Limits {
                artifact_bytes: 32 * 1024,
                section_bytes: 24 * 1024,
                modules: 4,
                imports: 3,
                string_bytes: 512,
                chunks_per_module: 32,
                entries_per_table: 512,
            },
        )
        .expect("firmware limits accept blink graph")
        .modules
        .len(),
        3
    );
}

#[test]
fn firmware_light_walk_reaches_its_first_gpio_write() {
    let artifact = firmware_host()
        .compile_artifact(
            "firmware/slug-esp32-s3/programs/blink.slug",
            include_str!("../../../firmware/slug-esp32-s3/programs/blink.slug"),
        )
        .expect("compile firmware light-walk graph");
    let artifact = cslug::ArtifactHost::new(artifact, slug_vm::Shared::new(EmptyVmConfiguration))
        .expect("valid artifact");
    register_embedded_builtins(&artifact);
    let module = NativeModule::new("slug.gpio", ()).expect("valid native module");
    artifact
        .register_foreign(
            module
                .function("write", NativeArity::Exact(2), stops_after_first_gpio)
                .expect("valid native function"),
        )
        .expect("register GPIO provider");
    let module = NativeModule::new("slug.time", ()).expect("valid native module");
    artifact
        .register_foreign(
            module
                .function("monotonicMs", NativeArity::Exact(0), returns_nil)
                .expect("valid native function"),
        )
        .expect("register time provider");

    let error = artifact
        .run()
        .expect_err("light walk reaches the first GPIO callback");
    assert!(
        error
            .to_string()
            .contains("light walk reached its first GPIO write"),
        "unexpected light-walk failure: {error}"
    );
}

#[test]
fn firmware_artifact_executes_builtins_without_carrying_their_contract() {
    let artifact = firmware_host()
        .compile_artifact(
            "firmware-builtin.slug",
            "val recover = fn() {\n\
                 defer onerror(err) { return len((err as {msg: str}).msg) }\n\
                 throw Error {msg: \"abc\"}\n\
             }\n\
             val main = fn() {\n\
                 print(\"implicit\")\n\
                 println(\"builtins\")\n\
                 len([1, 2]) + recover()\n\
             }\n",
        )
        .expect("compile embedded builtin users");
    assert_eq!(artifact.modules.len(), 1);
    let artifact = cslug::ArtifactHost::new(artifact, slug_vm::Shared::new(EmptyVmConfiguration))
        .expect("valid artifact");
    register_embedded_builtins(&artifact);

    assert_eq!(
        artifact.run().expect("embedded builtin users execute"),
        Value::Int(5)
    );
}

#[cfg(feature = "concurrency")]
#[test]
fn firmware_artifact_runs_tasks_on_channels_and_timers() {
    let artifact = firmware_host()
        .compile_artifact(
            "firmware-tasks.slug",
            "val main = fn() {\n\
                 val [results, arrived] = chan<num>(2)\n\
                 spawn { select { after 5 }; select { send results, 2 } }\n\
                 spawn { select { send results, 1 } }\n\
                 val first = select { recv arrived }\n\
                 val second = select { recv arrived }\n\
                 close(results)\n\
                 (first ?? 0) * 10 + (second ?? 0)\n\
             }\n",
        )
        .expect("compile embedded task users");
    let artifact = cslug::ArtifactHost::new(artifact, slug_vm::Shared::new(EmptyVmConfiguration))
        .expect("valid artifact");
    register_embedded_builtins(&artifact);

    assert_eq!(
        artifact.run().expect("embedded tasks execute"),
        Value::Int(12)
    );
}

#[test]
fn a_task_var_declaration_survives_encoding() {
    let artifact = host([])
        .compile_artifact(
            "entry.slug",
            "task var who = \"main\"\nvar count = 0\nval fixed = 1\nval main = fn() { fixed }\n",
        )
        .expect("compile task var artifact");
    let bytes = cslug::encode(&artifact).expect("encode artifact");
    let artifact = cslug::decode(&bytes, cslug::Limits::default()).expect("decode artifact");
    let declarations = artifact.modules[artifact.root].program.declarations();
    let flags = |name: &str| {
        declarations
            .iter()
            .find(|declaration| declaration.bindings.iter().any(|binding| binding == name))
            .map(|declaration| (declaration.mutable, declaration.task))
    };
    assert_eq!(flags("who"), Some((true, true)));
    assert_eq!(flags("count"), Some((true, false)));
    assert_eq!(flags("fixed"), Some((false, false)));
}
