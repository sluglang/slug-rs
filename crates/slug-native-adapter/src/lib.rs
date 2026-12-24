//! Calls generated typed native shims for the Slug VM.
//!
//! This crate is the only code that calls a shim entry. It verifies a shim
//! table against the bindings a host expects, registers each Slug-visible
//! binding as a native function, and encodes and decodes cells on each call.
//! It is `no_std + alloc`, so desktop loaders and static firmware builds share
//! it. Every `unsafe` operation lives in one private module.
//!
//! See `docs/decisions/2026-10-10-uniform-shim-entry.md` and
//! `docs/decisions/2026-10-11-typed-native-manifest-bindings.md`.

#![no_std]

extern crate alloc;

pub mod abi;
mod call;
mod raw;
mod signature;

use alloc::{
    borrow::ToOwned,
    collections::BTreeMap,
    format,
    rc::Rc,
    string::{String, ToString},
    sync::Arc,
    vec::Vec,
};
use core::{
    cell::OnceCell,
    fmt,
    sync::atomic::{AtomicBool, Ordering},
};

use slug_vm::{NativeArity, NativeFunction, NativeModule};

use abi::{MAX_CELLS, SHIM_ABI_VERSION};
use call::{Handle, Kind, ModuleState, RuntimeBinding};
use raw::TableBinding;
pub use raw::install;
use signature::{CellType, Direction};

/// A binding the host expects a shim to provide, with the canonical
/// signature the host derived from its manifest.
#[derive(Clone, Copy, Debug)]
pub struct ExpectedBinding<'a> {
    pub module: &'a str,
    /// The Slug function name, or `release:<resource>`.
    pub name: &'a str,
    pub signature: &'a str,
}

/// The result of [`install`]: the Slug-visible functions and the switches a
/// host sets after checking the bindings' `foreign` declarations.
pub struct Installed {
    pub functions: Vec<NativeFunction>,
    pub text_results: TextResults,
    pub activity: Activity,
}

/// Whether a table's functions may still call into its library. A host
/// deactivates it when it finalizes the clutch; a function called after
/// that fails with `native.plugin_inactive` instead of entering the
/// library. Resource release is unaffected.
///
/// Atomic, as the host may deactivate it while forks on other threads call
/// the table's functions.
#[derive(Clone, Default)]
pub struct Activity(Arc<AtomicBool>);

impl Activity {
    /// Makes every function of the table fail with `native.plugin_inactive`.
    pub fn deactivate(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub(crate) fn is_inactive(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

impl fmt::Debug for Activity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Activity")
            .field("inactive", &self.is_inactive())
            .finish()
    }
}

/// Per-binding switches for `cstr` results. By default a NULL text result
/// becomes `nil`; a binding whose declaration is annotated `str` without
/// `nil` must instead fail with `native.type`.
#[derive(Clone, Default)]
pub struct TextResults(Rc<Vec<(String, Arc<AtomicBool>)>>);

impl TextResults {
    /// Makes a NULL text result of `module.name` fail with `native.type`.
    /// Returns whether the binding exists.
    #[must_use = "false means the binding does not exist"]
    pub fn reject_null(&self, module: &str, name: &str) -> bool {
        let qualified = format!("{module}.{name}");
        self.0
            .iter()
            .find(|(binding, _)| *binding == qualified)
            .map(|(_, reject)| reject.store(true, Ordering::Release))
            .is_some()
    }
}

impl fmt::Debug for TextResults {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TextResults")
            .finish_non_exhaustive()
    }
}

/// A shim table that does not match what the host expects.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstallError {
    message: String,
}

impl InstallError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for InstallError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl core::error::Error for InstallError {}

struct Verified {
    table: TableBinding,
    parsed: signature::Parsed,
}

pub(crate) fn install_bindings(
    abi_version: u32,
    table: Vec<TableBinding>,
    expected: &[ExpectedBinding<'_>],
) -> Result<Installed, InstallError> {
    if abi_version != SHIM_ABI_VERSION {
        return Err(InstallError::new(format!(
            "shim ABI version {abi_version} is not the supported version {SHIM_ABI_VERSION}"
        )));
    }
    let mut modules = BTreeMap::<String, Vec<Verified>>::new();
    for binding in table {
        let qualified = format!("{}.{}", binding.module, binding.name);
        let wanted = expected
            .iter()
            .find(|wanted| wanted.module == binding.module && wanted.name == binding.name)
            .ok_or_else(|| {
                InstallError::new(format!("shim has unexpected binding `{qualified}`"))
            })?;
        if wanted.signature != binding.signature {
            return Err(InstallError::new(format!(
                "shim binding `{qualified}` is stale: expected `{}`, found `{}`",
                wanted.signature, binding.signature
            )));
        }
        let parsed = signature::parse(&binding.signature).map_err(|message| {
            InstallError::new(format!("shim binding `{qualified}`: {message}"))
        })?;
        let arguments = parsed.argument_cells();
        let results = parsed.result_cells();
        if parsed.module != binding.module
            || parsed.name != binding.name
            || usize::try_from(binding.argument_count) != Ok(arguments)
            || usize::try_from(binding.result_count) != Ok(results)
            || arguments > MAX_CELLS
            || results > MAX_CELLS
        {
            return Err(InstallError::new(format!(
                "shim binding `{qualified}` does not match its signature `{}`",
                binding.signature
            )));
        }
        let module = modules.entry(binding.module.clone()).or_default();
        if module.iter().any(|other| other.table.name == binding.name) {
            return Err(InstallError::new(format!(
                "shim has duplicate binding `{qualified}`"
            )));
        }
        module.push(Verified {
            table: binding,
            parsed,
        });
    }
    if let Some(missing) = expected.iter().find(|wanted| {
        !modules
            .get(wanted.module)
            .is_some_and(|module| module.iter().any(|found| found.table.name == wanted.name))
    }) {
        return Err(InstallError::new(format!(
            "shim is missing binding `{}.{}`",
            missing.module, missing.name
        )));
    }
    install_modules(modules)
}

/// A resource of one installed table: its module, name, and release binding.
struct TableResource<'a> {
    module: String,
    name: String,
    release: &'a Verified,
}

/// Collects every release binding of a table as one of its resources.
fn table_resources(
    releases: &[(String, Verified)],
) -> Result<Vec<TableResource<'_>>, InstallError> {
    releases
        .iter()
        .map(|(module, release)| {
            let name = &release.table.name["release:".len()..];
            let parameters = &release.parsed.parameters;
            if parameters.len() != 1
                || parameters[0] != (Direction::In, CellType::Handle(name.to_owned()))
            {
                return Err(InstallError::new(format!(
                    "shim binding `{module}.{}` must take exactly one `handle<{name}>`",
                    release.table.name
                )));
            }
            Ok(TableResource {
                module: module.clone(),
                name: name.to_owned(),
                release,
            })
        })
        .collect()
}

/// The module a typed binding group's functions belong to, which forks may
/// call: its state is declared thread-safe though `ModuleState` is not
/// `Send + Sync`.
fn typed_module(
    name: &str,
    state: ModuleState,
    scope: usize,
) -> Result<NativeModule, slug_vm::NativeDescriptorError> {
    // SAFETY: after install the state is only read, through shared
    // references, and its two switches are atomic; see `ModuleState`. Its
    // functions are immortal once their module initializes, so the state is
    // never dropped while a fork may call one.
    #[allow(unsafe_code, reason = "a typed module's state; see above")]
    unsafe {
        NativeModule::new_thread_safe_with_scope_unchecked(name, state, scope)
    }
}

/// Installs every module of one table in one native resource scope, so a
/// handle declared by one module can be passed to another.
fn install_modules(modules: BTreeMap<String, Vec<Verified>>) -> Result<Installed, InstallError> {
    let mut functions_by_module = Vec::new();
    let mut releases = Vec::new();
    for (module, bindings) in modules {
        let (module_releases, functions): (Vec<_>, Vec<_>) = bindings
            .into_iter()
            .partition(|binding| binding.table.name.starts_with("release:"));
        releases.extend(
            module_releases
                .into_iter()
                .map(|release| (module.clone(), release)),
        );
        functions_by_module.push((module, functions));
    }
    let resources = table_resources(&releases)?;

    let scope = NativeModule::new_shared_scope();
    let slots = Rc::new(OnceCell::new());
    let activity = Activity::default();
    let descriptor = |error: slug_vm::NativeDescriptorError| InstallError::new(error.to_string());
    let mut installed = Vec::new();
    for (module_name, functions) in functions_by_module {
        let runtime = functions
            .iter()
            .map(|function| runtime_binding(&module_name, function, &resources).map(Rc::new))
            .collect::<Result<Vec<_>, _>>()?;
        let state = ModuleState {
            bindings: runtime.clone(),
            resources: slots.clone(),
            activity: activity.clone(),
        };
        let module = typed_module(&module_name, state, scope).map_err(descriptor)?;
        installed.push((module_name, module, functions, runtime));
    }
    // Resource types belong to their declaring module, even one that binds no
    // functions of its own.
    let mut resource_only = Vec::new();
    for resource in &resources {
        if !installed.iter().any(|(name, ..)| *name == resource.module)
            && !resource_only
                .iter()
                .any(|(name, _): &(String, NativeModule)| *name == resource.module)
        {
            let state = ModuleState {
                bindings: Vec::new(),
                resources: slots.clone(),
                activity: activity.clone(),
            };
            let module = NativeModule::new_with_scope(resource.module.as_str(), state, scope)
                .map_err(descriptor)?;
            resource_only.push((resource.module.clone(), module));
        }
    }
    let resource_types = resources
        .iter()
        .map(|resource| {
            let module = installed
                .iter()
                .map(|(name, module, ..)| (name, module))
                .chain(resource_only.iter().map(|(name, module)| (name, module)))
                .find(|(name, _)| **name == resource.module)
                .map(|(_, module)| module)
                .ok_or_else(|| InstallError::new("resource module is not installed"))?;
            Ok(call::ResourceSlot {
                resource_type: module
                    .resource_type(resource.name.as_str(), Handle::close, Handle::destroy)
                    .map_err(descriptor)?,
                release: resource.release.table.entry,
                release_results: resource.release.parsed.result_cells(),
            })
        })
        .collect::<Result<Rc<[_]>, InstallError>>()?;
    let _ = slots.set(resource_types);

    let mut functions = Vec::new();
    let mut text_results = Vec::new();
    for (_, module, module_functions, runtime) in &installed {
        for (index, (function, binding)) in module_functions.iter().zip(runtime).enumerate() {
            functions.push(
                module
                    .function_with_member_key(
                        function.table.name.as_str(),
                        NativeArity::Exact(binding.arguments.len()),
                        index.to_string(),
                        call::call_binding,
                    )
                    .map_err(descriptor)?,
            );
        }
        text_results.extend(
            runtime
                .iter()
                .map(|binding| (binding.qualified.clone(), binding.reject_null_text.clone())),
        );
    }
    Ok(Installed {
        functions,
        text_results: TextResults(Rc::new(text_results)),
        activity,
    })
}

fn runtime_binding(
    module_name: &str,
    function: &Verified,
    resources: &[TableResource<'_>],
) -> Result<RuntimeBinding, InstallError> {
    let qualified = format!("{module_name}.{}", function.table.name);
    let kind = |cell_type: &CellType| -> Result<Kind, InstallError> {
        Kind::new(cell_type, |resource| {
            // `R` names the binding's own module; `module.R` another module.
            let (module, name) = resource.rsplit_once('.').unwrap_or((module_name, resource));
            resources
                .iter()
                .position(|candidate| candidate.module == module && candidate.name == name)
                .ok_or_else(|| {
                    InstallError::new(format!(
                        "shim binding `{qualified}` uses resource `{resource}`, which has no `release:{name}` binding in `{module}`"
                    ))
                })
        })
    };
    let parsed = &function.parsed;
    let mut arguments = Vec::new();
    let mut outs = Vec::new();
    let mut close = None;
    for (direction, cell_type) in &parsed.parameters {
        match direction {
            Direction::Out => outs.push(kind(cell_type)?),
            Direction::In | Direction::Close => {
                if *direction == Direction::Close {
                    if close.is_some() {
                        return Err(InstallError::new(format!(
                            "shim binding `{qualified}` closes more than one handle"
                        )));
                    }
                    close = Some(arguments.len());
                }
                arguments.push(kind(cell_type)?);
            }
        }
    }
    let list = !outs.is_empty();
    let results = parsed
        .result
        .as_ref()
        .map(&kind)
        .transpose()?
        .into_iter()
        .chain(outs)
        .collect();
    Ok(RuntimeBinding {
        qualified,
        entry: function.table.entry,
        arguments,
        results,
        close,
        list,
        reject_null_text: Arc::new(AtomicBool::new(false)),
    })
}
