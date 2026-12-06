//! Running an artifact: the host that installs its modules, imports them
//! in its closed graph, and provides foreign functions statically.

use super::{Artifact, Error};
use crate::platform::{HashMap, HashSet};
use crate::sync::Rc;
use crate::{
    NativeDescriptorError, NativeFunction, NativeResourceRegistry, Value, Vm, VmConfiguration,
    VmHost, VmHostError, VmModuleExports, VmResult, native_resource_registry,
};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;

/// Executes a closed `.cslug` artifact without consulting a source resolver.
///
/// The host owns the initialized-module cache and native resources, so live
/// exports remain visible across import cycles and resources live until the
/// host is dropped.
#[derive(Clone)]
pub struct ArtifactHost {
    pub(super) state: Rc<ArtifactHostState>,
}

/// One statically linked native provider selected by an embedded target.
#[derive(Clone)]
pub struct StaticProvider {
    pub(super) functions: Vec<NativeFunction>,
}

impl StaticProvider {
    /// Creates a provider from its module-qualified native functions.
    #[must_use]
    pub fn new(functions: Vec<NativeFunction>) -> Self {
        Self { functions }
    }
}

/// Checked failure while matching static providers to an artifact contract.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StaticProviderError {
    Missing(String),
    Extra(String),
    Duplicate(String),
    Descriptor(String),
}

impl core::fmt::Display for StaticProviderError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Missing(name) => write!(formatter, "missing static provider function `{name}`"),
            Self::Extra(name) => write!(formatter, "extra static provider function `{name}`"),
            Self::Duplicate(name) => {
                write!(formatter, "duplicate static provider function `{name}`")
            }
            Self::Descriptor(message) => write!(formatter, "invalid static provider: {message}"),
        }
    }
}

pub(super) struct ArtifactHostState {
    pub(super) artifact: Artifact,
    pub(super) configuration: Rc<dyn VmConfiguration>,
    pub(super) instances: RefCell<HashMap<String, Value>>,
    /// Modules whose code is running: their `instances` entries are
    /// provisional, there so an import cycle back to one finds it.
    pub(super) initializing: RefCell<HashSet<String>>,
    /// Cells observed by a cyclic importer, kept across failed attempts.
    pub(super) observed_exports: RefCell<HashMap<String, Value>>,
    pub(super) native_globals: RefCell<HashMap<String, Value>>,
    pub(super) foreign_functions: RefCell<HashMap<(String, String), NativeFunction>>,
    pub(super) native_resources: NativeResourceRegistry,
    pub(super) module_variables: crate::ModuleVariables,
    pub(super) warnings: RefCell<Vec<String>>,
    /// The host's monotonic clock, in microseconds, for every VM this host
    /// starts (`Vm::set_clock`).
    #[cfg(target_os = "none")]
    pub(super) clock: core::cell::Cell<Option<fn() -> u64>>,
}

impl ArtifactHost {
    /// Creates a host for a decoded or in-memory closed artifact.
    ///
    /// # Errors
    ///
    /// Returns a checked artifact error when graph references are invalid.
    pub fn new(artifact: Artifact, configuration: Rc<dyn VmConfiguration>) -> Result<Self, Error> {
        if artifact.modules.is_empty() || artifact.root >= artifact.modules.len() {
            return Err(Error::InvalidReference("root module index".into()));
        }
        let mut keys = HashSet::new();
        for module in &artifact.modules {
            if !keys.insert(module.key.as_str()) {
                return Err(Error::InvalidReference("duplicate module key".into()));
            }
        }
        let mut edges = HashSet::new();
        for edge in &artifact.imports {
            if edge.importer >= artifact.modules.len() || edge.target >= artifact.modules.len() {
                return Err(Error::InvalidReference("import module index".into()));
            }
            if !edges.insert((edge.importer, edge.name.as_str())) {
                return Err(Error::InvalidReference("duplicate import edge".into()));
            }
        }
        Ok(Self {
            state: Rc::new(ArtifactHostState {
                artifact,
                configuration,
                instances: RefCell::new(HashMap::new()),
                initializing: RefCell::new(HashSet::new()),
                observed_exports: RefCell::new(HashMap::new()),
                native_globals: RefCell::new(HashMap::new()),
                foreign_functions: RefCell::new(HashMap::new()),
                native_resources: native_resource_registry(),
                module_variables: crate::module_variables(),
                warnings: RefCell::new(Vec::new()),
                #[cfg(target_os = "none")]
                clock: core::cell::Cell::new(None),
            }),
        })
    }

    /// Gives every VM this host starts the host's monotonic clock, in
    /// microseconds, which timers (`select { after }`) read; without one,
    /// time stands still on a freestanding host.
    #[cfg(target_os = "none")]
    pub fn set_clock(&self, clock: fn() -> u64) {
        self.state.clock.set(Some(clock));
    }

    #[cfg_attr(not(target_os = "none"), allow(clippy::unused_self))]
    pub(super) fn prepare(&self, vm: &mut Vm) {
        #[cfg(target_os = "none")]
        if let Some(clock) = self.state.clock.get() {
            vm.set_clock(clock);
        }
        #[cfg(not(target_os = "none"))]
        let _ = vm;
    }

    /// Registers a host-provided module-qualified native function.
    ///
    /// This is the embedding API for statically linked providers such as
    /// `slug.gpio.write` and `slug.time.sleepMs`.
    ///
    /// # Errors
    ///
    /// Returns an error when the module-qualified binding is already registered.
    pub fn register_foreign(&self, function: NativeFunction) -> Result<(), NativeDescriptorError> {
        self.register_foreign_batch(vec![function])
    }

    /// Registers host-provided module-qualified native functions atomically.
    ///
    /// # Errors
    ///
    /// Returns an error without publishing any supplied function when a
    /// module-qualified binding is already registered.
    pub fn register_foreign_batch(
        &self,
        functions: Vec<NativeFunction>,
    ) -> Result<(), NativeDescriptorError> {
        self.define_foreign_batch(functions)
    }

    /// Validates and atomically installs every function selected by static
    /// embedded providers.
    ///
    /// # Errors
    ///
    /// Returns a checked failure when the provider set is missing, adds, or
    /// duplicates a foreign binding relative to this artifact. No functions are
    /// registered on failure.
    pub fn install_static_providers(
        &self,
        providers: impl IntoIterator<Item = StaticProvider>,
    ) -> Result<(), StaticProviderError> {
        let required = self.required_foreign_functions();
        let functions = providers
            .into_iter()
            .flat_map(|provider| provider.functions)
            .collect::<Vec<_>>();
        let mut supplied = HashSet::new();
        for function in &functions {
            let name = function.qualified_name();
            if !supplied.insert(name.clone()) {
                return Err(StaticProviderError::Duplicate(name));
            }
            if !required.contains(&name) {
                return Err(StaticProviderError::Extra(name));
            }
        }
        if let Some(name) = required.iter().find(|name| !supplied.contains(*name)) {
            return Err(StaticProviderError::Missing(name.clone()));
        }
        self.register_foreign_batch(functions)
            .map_err(|error| StaticProviderError::Descriptor(error.to_string()))
    }

    /// Registers a native function provided by the artifact's implicit builtin module.
    ///
    /// # Errors
    ///
    /// Returns an error when the function is not a `slug.builtin` member or its
    /// module-qualified name is already registered.
    pub fn register_builtin(&self, function: NativeFunction) -> Result<(), NativeDescriptorError> {
        if function.module_name() != "slug.builtin" {
            return Err(NativeDescriptorError::new(
                "builtin bindings must belong to module slug.builtin",
            ));
        }
        self.register_foreign(function)
    }

    /// Whether the artifact root declares a `main` entrypoint.
    #[must_use]
    pub fn has_entrypoint(&self) -> bool {
        self.state.artifact.modules[self.state.artifact.root]
            .program
            .has_entrypoint()
    }

    /// Executes the artifact root, including its declared entrypoint.
    ///
    /// # Errors
    ///
    /// Returns ordinary checked VM errors, including unavailable artifact imports.
    pub fn run(&self) -> VmResult<Value> {
        let host: Rc<dyn VmHost> = Rc::new(self.clone());
        let mut vm = Vm::with_host(host);
        self.prepare(&mut vm);
        vm.run_program(&self.state.artifact.modules[self.state.artifact.root].program)
    }

    /// The index of the module that `importer` imports as `name`.
    pub(super) fn import_target(&self, importer: Option<&str>, name: &str) -> Option<usize> {
        let importer = importer?;
        let importer = self
            .state
            .artifact
            .modules
            .iter()
            .position(|module| module.key == importer)?;
        self.state
            .artifact
            .imports
            .iter()
            .find(|edge| edge.importer == importer && edge.name == name)
            .map(|edge| edge.target)
    }

    pub(super) fn initialize(&self, index: usize) -> Result<Value, VmHostError> {
        let module = &self.state.artifact.modules[index];
        if let Some(exports) = self.state.instances.borrow().get(&module.key) {
            if self.state.initializing.borrow().contains(&module.key) {
                self.state
                    .observed_exports
                    .borrow_mut()
                    .insert(module.key.clone(), exports.clone());
            }
            return Ok(exports.clone());
        }
        let host: Rc<dyn VmHost> = Rc::new(self.clone());
        let mut vm = Vm::with_module_bindings(&host, module.program.bindings());
        self.prepare(&mut vm);
        if let Some(exports) = self.state.observed_exports.borrow().get(&module.key) {
            vm.reuse_module_exports(&module.program, exports);
        }
        let program = vm
            .install_named(module.program.clone(), "main")
            .map_err(|error| VmHostError::new(error.to_string()))?;
        let live_exports = vm.live_exported_values(program.program());
        self.state
            .instances
            .borrow_mut()
            .insert(module.key.clone(), live_exports);
        self.state
            .initializing
            .borrow_mut()
            .insert(module.key.clone());
        let ran = vm.run_module(&program);
        self.state.initializing.borrow_mut().remove(&module.key);
        if let Err(error) = ran {
            self.state.instances.borrow_mut().remove(&module.key);
            let observed = self
                .state
                .observed_exports
                .borrow()
                .get(&module.key)
                .cloned();
            if let Some(exports) = observed {
                Vm::reset_module_exports(&exports);
            }
            let failure = crate::InitializationFailure::from_runtime(&error);
            return Err(VmHostError::initialization(
                format!(
                    "cannot initialize module `{}`: {}",
                    module.name, failure.message
                ),
                failure,
            ));
        }
        let exports = vm.exported_values(program.program());
        self.state
            .instances
            .borrow_mut()
            .insert(module.key.clone(), exports.clone());
        self.state.observed_exports.borrow_mut().remove(&module.key);
        Ok(exports)
    }

    pub(super) fn required_foreign_functions(&self) -> HashSet<String> {
        self.state
            .artifact
            .modules
            .iter()
            .flat_map(|module| {
                module
                    .program
                    .declarations()
                    .iter()
                    .filter(|declaration| declaration.foreign)
                    .map(move |declaration| {
                        declaration
                            .bindings
                            .iter()
                            .map(|binding| format!("{}.{}", module.name, binding))
                    })
            })
            .flatten()
            .collect()
    }
}

impl VmHost for ArtifactHost {
    fn import_module(
        &self,
        importer: Option<&str>,
        name: &str,
    ) -> Result<VmModuleExports, VmHostError> {
        let Some(target) = self.import_target(importer, name) else {
            return Err(VmHostError::not_found(format!(
                "module `{name}` is not present in the compiled artifact"
            )));
        };
        self.initialize(target)
            .map(|exports| VmModuleExports { exports })
    }

    fn import_initialized(
        &self,
        importer: Option<&str>,
        name: &str,
    ) -> Option<Result<VmModuleExports, VmHostError>> {
        let module = &self.state.artifact.modules[self.import_target(importer, name)?];
        if self.state.initializing.borrow().contains(&module.key) {
            return None;
        }
        let exports = self.state.instances.borrow().get(&module.key).cloned()?;
        Some(Ok(VmModuleExports { exports }))
    }

    fn builtin_globals(&self) -> HashMap<String, Value> {
        self.state
            .foreign_functions
            .borrow()
            .iter()
            .filter(|((module, _), _)| module == "slug.builtin")
            .map(|((_, name), function)| (name.clone(), Value::Native(function.clone())))
            .collect()
    }

    fn native_globals(&self) -> HashMap<String, Value> {
        self.state.native_globals.borrow().clone()
    }

    fn foreign_function(&self, module: &str, name: &str) -> Option<NativeFunction> {
        self.state
            .foreign_functions
            .borrow()
            .get(&(module.into(), name.into()))
            .cloned()
    }

    fn define_foreign_batch(
        &self,
        functions: Vec<NativeFunction>,
    ) -> Result<(), NativeDescriptorError> {
        let keys = functions
            .iter()
            .map(|function| (function.module_name().into(), function.name().into()))
            .collect::<Vec<(String, String)>>();
        let mut registry = self.state.foreign_functions.borrow_mut();
        if keys
            .iter()
            .enumerate()
            .any(|(index, key)| registry.contains_key(key) || keys[..index].contains(key))
        {
            return Err(NativeDescriptorError::new(
                "foreign binding is already defined",
            ));
        }
        for (key, function) in keys.into_iter().zip(functions) {
            registry.insert(key, function);
        }
        Ok(())
    }

    fn define_native_global(&self, name: String, value: Value) {
        self.state.native_globals.borrow_mut().insert(name, value);
    }

    fn native_resources(&self) -> NativeResourceRegistry {
        self.state.native_resources.clone()
    }

    fn module_variables(&self) -> crate::ModuleVariables {
        self.state.module_variables.clone()
    }

    fn configuration(&self) -> &dyn VmConfiguration {
        self.state.configuration.as_ref()
    }

    fn warn(&self, message: String) {
        self.state.warnings.borrow_mut().push(message);
    }

    fn shutdown(&self) {}
}
