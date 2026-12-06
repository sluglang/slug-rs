use std::{
    cell::RefCell,
    fs,
    sync::atomic::{AtomicUsize, Ordering},
};

use slug::DesktopLoader as ModuleLoader;

use slug_desktop_loader::{ClutchPluginRegistrar, ClutchRepository, ClutchRepositoryError};

use slug_frontend::{ModuleGraph, ModuleHost as FrontendModuleHost, compile};

use slug_loader::{ModuleKey, ModuleLoadError, ModuleRequest, ModuleResolver, ModuleSource};

use slug_vm::{
    NativeArity, NativeCall, NativeDescriptorError, NativeModule, NativeOwnedValue, NativeStatus,
    RuntimeErrorKind, Value, Vm,
};

use std::rc::Rc;

// Tests by theme; the resolvers, plugins, and helpers they share are here.
#[path = "module_loader/assets.rs"]
mod assets;
#[path = "module_loader/clutches.rs"]
mod clutches;
#[path = "module_loader/cycles.rs"]
mod cycles;
#[path = "module_loader/imports.rs"]
mod imports;
#[path = "module_loader/metadata.rs"]
mod metadata;
#[path = "module_loader/overloads.rs"]
mod overloads;
#[path = "module_loader/resolution.rs"]
mod resolution;

trait VmWithModuleLoader {
    fn with_module_loader(loader: ModuleLoader) -> Self;
}

impl VmWithModuleLoader for Vm {
    fn with_module_loader(loader: ModuleLoader) -> Self {
        Self::with_host(slug_vm::Shared::new(loader))
    }
}

/// `chan(capacity = 0)`, as the CLI defines it, for modules that make
/// channels.
fn channel_builtin(call: &mut NativeCall<'_>) -> NativeStatus {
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

fn define_channel_builtin(vm: &mut Vm) {
    let builtins = NativeModule::new("slug.builtin", ()).expect("builtin module");
    vm.define_builtin(
        builtins
            .function(
                "chan",
                NativeArity::Range {
                    minimum: 0,
                    maximum: 1,
                },
                channel_builtin,
            )
            .expect("chan builtin"),
    )
    .expect("define chan");
}

type MemoryRequests = Rc<RefCell<Vec<(Option<String>, String)>>>;

struct MemoryResolver {
    modules: std::collections::HashMap<String, String>,
    requests: MemoryRequests,
}

struct OpaqueKeyResolver;

impl ModuleResolver for OpaqueKeyResolver {
    fn resolve(&self, request: ModuleRequest<'_>) -> Result<ModuleSource, ModuleLoadError> {
        let module = match (request.importer.map(ModuleKey::as_str), request.name) {
            (None, "parent") => (
                "resolver:parent",
                "diagnostics/parent.slug",
                "val child = import(\"child\")\nexport val value = child.value\n",
            ),
            (Some("resolver:parent"), "child") => (
                "resolver:child",
                "diagnostics/child.slug",
                "export val value = 42\n",
            ),
            _ => {
                return Err(ModuleLoadError::NotFound {
                    name: request.name.into(),
                    searched: Vec::new(),
                    suggestions: Vec::new(),
                    elsewhere: Vec::new(),
                    hints: Vec::new(),
                });
            }
        };
        Ok(ModuleSource {
            key: ModuleKey::new(module.0),
            diagnostic_name: module.1.into(),
            text: module.2.into(),
            activation: None,
        })
    }
}

impl ModuleResolver for MemoryResolver {
    fn resolve(&self, request: ModuleRequest<'_>) -> Result<ModuleSource, ModuleLoadError> {
        self.requests.borrow_mut().push((
            request.importer.map(ModuleKey::as_str).map(str::to_owned),
            request.name.into(),
        ));
        let text = self
            .modules
            .get(request.name)
            .ok_or_else(|| ModuleLoadError::NotFound {
                name: request.name.into(),
                searched: Vec::new(),
                suggestions: Vec::new(),
                elsewhere: Vec::new(),
                hints: Vec::new(),
            })?;
        Ok(ModuleSource {
            key: ModuleKey::new(format!("memory:{}", request.name)),
            diagnostic_name: format!("memory:{}", request.name),
            text: text.clone(),
            activation: None,
        })
    }
}

fn returns_nil(call: &mut NativeCall<'_>) -> NativeStatus {
    call.return_value(NativeOwnedValue::nil())
}

fn returns_native(call: &mut NativeCall<'_>) -> NativeStatus {
    call.return_value(NativeOwnedValue::string("native"))
}

fn returns_seven(call: &mut NativeCall<'_>) -> NativeStatus {
    call.return_value(NativeOwnedValue::integer(7))
}

static ANSWER_PLUGIN_CLEANUPS: AtomicUsize = AtomicUsize::new(0);

static INVALID_PLUGIN_CLEANUPS: AtomicUsize = AtomicUsize::new(0);

static RETRY_PLUGIN_CLEANUPS: AtomicUsize = AtomicUsize::new(0);

static RESOURCE_PLUGIN_CLEANUPS: AtomicUsize = AtomicUsize::new(0);

static ALPHA_PLUGIN_CLEANUPS: AtomicUsize = AtomicUsize::new(0);

static BETA_PLUGIN_CLEANUPS: AtomicUsize = AtomicUsize::new(0);

static SHARED_PLUGIN_CLEANUPS: AtomicUsize = AtomicUsize::new(0);

fn record_answer_plugin_cleanup() {
    ANSWER_PLUGIN_CLEANUPS.fetch_add(1, Ordering::SeqCst);
}

fn record_invalid_plugin_cleanup() {
    INVALID_PLUGIN_CLEANUPS.fetch_add(1, Ordering::SeqCst);
}

fn record_retry_plugin_cleanup() {
    RETRY_PLUGIN_CLEANUPS.fetch_add(1, Ordering::SeqCst);
}

fn record_resource_plugin_cleanup() {
    RESOURCE_PLUGIN_CLEANUPS.fetch_add(1, Ordering::SeqCst);
}

fn record_alpha_plugin_cleanup() {
    ALPHA_PLUGIN_CLEANUPS.fetch_add(1, Ordering::SeqCst);
}

fn record_beta_plugin_cleanup() {
    BETA_PLUGIN_CLEANUPS.fetch_add(1, Ordering::SeqCst);
}

fn record_shared_plugin_cleanup() {
    SHARED_PLUGIN_CLEANUPS.fetch_add(1, Ordering::SeqCst);
}

fn answer_plugin(registrar: &mut ClutchPluginRegistrar) -> Result<(), NativeDescriptorError> {
    let module = NativeModule::new(registrar.module_name(), ())?;
    registrar.define_foreign(module.function("answer", NativeArity::Exact(0), returns_seven)?)?;
    registrar.set_cleanup(record_answer_plugin_cleanup)
}

fn missing_plugin(registrar: &mut ClutchPluginRegistrar) -> Result<(), NativeDescriptorError> {
    registrar.set_cleanup(record_invalid_plugin_cleanup)
}

fn failing_plugin(registrar: &mut ClutchPluginRegistrar) -> Result<(), NativeDescriptorError> {
    registrar.set_cleanup(record_invalid_plugin_cleanup)?;
    NativeModule::new("", ()).map(|_| ())
}

fn wrong_module_plugin(registrar: &mut ClutchPluginRegistrar) -> Result<(), NativeDescriptorError> {
    let module = NativeModule::new("example.unrelated", ())?;
    registrar.define_foreign(module.function("answer", NativeArity::Exact(0), returns_seven)?)
}

static RETRY_PLUGIN_CALLS: AtomicUsize = AtomicUsize::new(0);

fn retry_plugin(registrar: &mut ClutchPluginRegistrar) -> Result<(), NativeDescriptorError> {
    let module = NativeModule::new(registrar.module_name(), ())?;
    let arity = if RETRY_PLUGIN_CALLS.fetch_add(1, Ordering::SeqCst) == 0 {
        NativeArity::Exact(1)
    } else {
        NativeArity::Exact(0)
    };
    registrar.define_foreign(module.function("answer", arity, returns_seven)?)?;
    registrar.set_cleanup(record_retry_plugin_cleanup)
}

fn close_unit(_: &mut ()) {}

fn destroy_unit(_: ()) {}

fn resource_plugin(registrar: &mut ClutchPluginRegistrar) -> Result<(), NativeDescriptorError> {
    let module = NativeModule::new(registrar.module_name(), ())?;
    let _file = module.resource_type("File", close_unit, destroy_unit)?;
    registrar.define_foreign(module.function("open", NativeArity::Exact(0), returns_nil)?)?;
    registrar.set_cleanup(record_resource_plugin_cleanup)
}

fn alpha_plugin(registrar: &mut ClutchPluginRegistrar) -> Result<(), NativeDescriptorError> {
    let module = NativeModule::new("example.alpha", ())?;
    registrar.define_foreign(module.function("value", NativeArity::Exact(0), returns_seven)?)?;
    registrar.set_cleanup(record_alpha_plugin_cleanup)
}

fn beta_plugin(registrar: &mut ClutchPluginRegistrar) -> Result<(), NativeDescriptorError> {
    let module = NativeModule::new("example.beta", ())?;
    registrar.define_foreign(module.function("value", NativeArity::Exact(0), returns_seven)?)?;
    registrar.set_cleanup(record_beta_plugin_cleanup)
}

fn shared_plugin(registrar: &mut ClutchPluginRegistrar) -> Result<(), NativeDescriptorError> {
    for module_name in ["example.alpha", "example.beta"] {
        let module = NativeModule::new(module_name, ())?;
        registrar.define_foreign(module.function(
            "value",
            NativeArity::Exact(0),
            returns_seven,
        )?)?;
    }
    registrar.set_cleanup(record_shared_plugin_cleanup)
}

fn describes_enum_case(call: &mut NativeCall<'_>) -> NativeStatus {
    let value = match call
        .argument(0)
        .and_then(slug_vm::NativeValueRef::as_enum_case)
    {
        Ok(value) => value,
        Err(error) => return call.raise(error),
    };
    call.return_value(NativeOwnedValue::string(format!(
        "{}.{}",
        value.enum_name(),
        value.case_name()
    )))
}

fn root(kind: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("slug-module-{kind}-{}", std::process::id()))
}

fn write_source_clutch(
    root: &std::path::Path,
    modules: &[(&str, &str, &str)],
) -> std::path::PathBuf {
    let clutch = root.join("example.clutch");
    fs::create_dir_all(clutch.join("modules")).expect("create clutch module directory");
    let entries = modules
        .iter()
        .map(|(name, path, source)| {
            fs::write(clutch.join("modules").join(path), source)
                .expect("write clutch source module");
            format!("\"{name}\" = {{ source = \"modules/{path}\" }}")
        })
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(
        clutch.join("clutch.toml"),
        format!(
            "[modules]\n\
             {entries}\n"
        ),
    )
    .expect("write clutch manifest");
    clutch
}

fn write_plugin_clutch(
    root: &std::path::Path,
    module_name: &str,
    source: &str,
    plugin_entry: &str,
) -> std::path::PathBuf {
    let clutch = root.join("plugin.clutch");
    fs::create_dir_all(clutch.join("modules")).expect("create plugin clutch module directory");
    fs::write(clutch.join("modules/module.slug"), source).expect("write plugin clutch module");
    fs::write(
        clutch.join("clutch.toml"),
        format!(
            "[modules]\n\
             \"{module_name}\" = {{ source = \"modules/module.slug\", plugin = \"{plugin_entry}\" }}\n"
        ),
    )
    .expect("write plugin clutch manifest");
    clutch
}

fn write_multi_plugin_clutch(
    root: &std::path::Path,
    alpha_plugin: &str,
    beta_plugin: &str,
) -> std::path::PathBuf {
    let clutch = root.join("multi-plugin.clutch");
    fs::create_dir_all(clutch.join("modules")).expect("create multi-plugin module directory");
    fs::write(
        clutch.join("modules/alpha.slug"),
        "export foreign value = fn():num\n",
    )
    .expect("write alpha module");
    fs::write(
        clutch.join("modules/beta.slug"),
        "export foreign value = fn():num\n",
    )
    .expect("write beta module");
    fs::write(
        clutch.join("clutch.toml"),
        format!(
            "[modules]\n\
             \"example.alpha\" = {{ source = \"modules/alpha.slug\", plugin = \"{alpha_plugin}\" }}\n\
             \"example.beta\" = {{ source = \"modules/beta.slug\", plugin = \"{beta_plugin}\" }}\n"
        ),
    )
    .expect("write multi-plugin clutch manifest");
    clutch
}

/// A clutch with `example.assets`, whose `assets` folder holds `htmx.js`,
/// `images/dot.png`, and a directory `empty`, in a repository a loader uses.
fn asset_clutch(kind: &str, module_source: &str) -> (std::path::PathBuf, ModuleLoader) {
    let root = root(kind);
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("create asset root");
    let clutch = write_source_clutch(&root, &[("example.assets", "assets.slug", module_source)]);
    fs::create_dir_all(clutch.join("assets/images")).expect("create asset folders");
    fs::create_dir_all(clutch.join("assets/empty")).expect("create empty asset folder");
    fs::write(clutch.join("assets/htmx.js"), "var htmx=1;\n").expect("write script asset");
    fs::write(
        clutch.join("assets/images/dot.png"),
        [0x89, b'P', b'N', b'G', 0, 255],
    )
    .expect("write image asset");
    let repository = ClutchRepository::new(vec![("example.assets".into(), clutch)])
        .expect("create clutch repository");
    let loader = ModuleLoader::with_clutch_repository(&root, None, repository);
    (root, loader)
}
