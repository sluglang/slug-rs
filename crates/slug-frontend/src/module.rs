use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    path::Path,
    rc::Rc,
};

use crate::{
    SourceError,
    source::{
        InteractiveCompilation, InteractiveCompilerState, compile_with_resolver,
        environment::{ModuleSnapshot, Unavailable},
        foreign_declarations, interface_with_resolver,
    },
};
use slug_loader::{
    BUILTIN_CONTRACT, ForeignDeclaration, ModuleActivationTransaction, ModuleKey, ModuleLoadError,
    ModuleRequest, ModuleResolver, ModuleSource, builtin_import_error,
};

/// Resolves the module `request` names. `slug.builtin` is the builtins'
/// contract, never a module, whatever a resolver would find under its name.
fn resolve_module(
    resolver: &dyn ModuleResolver,
    request: ModuleRequest<'_>,
) -> Result<ModuleSource, ModuleLoadError> {
    if request.name == BUILTIN_CONTRACT {
        return Err(builtin_import_error());
    }
    resolver.resolve(request)
}
use slug_vm::{
    ModuleDeclaration, NativeDescriptorError, NativeFunction, NativeResourceRegistry, Program,
    Value, Vm, VmConfiguration, VmHost, VmHostError, VmModuleDescription, VmModuleExports,
    cslug::{Artifact, ImportEdge, Module as ArtifactModule},
    native_resource_registry,
};

pub use slug_vm::cslug::ArtifactHost;

/// Host-owned roots used to load Slug module source.
#[derive(Clone)]
pub struct ModuleHost {
    state: Rc<ModuleHostState>,
}

struct ModuleHostState {
    resolver: Rc<dyn ModuleResolver>,
    graph: ModuleGraph,
    services: ModuleRuntimeServices,
}

/// Runtime services shared by a module graph, independent of desktop lookup.
struct ModuleRuntimeServices {
    configuration: Rc<dyn VmConfiguration>,
    native_globals: RefCell<HashMap<String, Value>>,
    foreign_functions: RefCell<HashMap<(String, String), NativeFunction>>,
    native_resources: slug_vm::NativeResourceRegistry,
    module_variables: slug_vm::ModuleVariables,
    warnings: RefCell<Vec<String>>,
    shutdown_errors: RefCell<Vec<String>>,
}

/// Source text retained for one module of a compiled artifact.
pub(crate) struct ArtifactSource {
    pub(crate) diagnostic_name: String,
    pub(crate) text: String,
}

/// The storage-independent state shared by all requests for one module graph.
///
/// Resolver and host services remain on `ModuleHost` while this type is
/// extracted; keeping the graph caches together makes that boundary explicit.
#[derive(Clone, Debug)]
pub struct ModuleGraph {
    state: Rc<ModuleGraphState>,
}

#[derive(Debug)]
struct ModuleGraphState {
    compiled: RefCell<HashMap<ModuleKey, Program>>,
    semantic_snapshots: RefCell<HashMap<ModuleKey, ModuleSnapshot>>,
    /// The interfaces each compiled module's `import<I>(...)`s name, for
    /// checking one whose module names were computed when it runs.
    interfaces: RefCell<HashMap<ModuleKey, crate::source::ImportInterfaces>>,
    resolving_snapshots: RefCell<HashSet<ModuleKey>>,
    /// Whether the compilation of the module whose snapshot is being made
    /// found an import already being resolved, an import cycle, and so
    /// compiled without that import's snapshot.
    cycle_cut: Cell<bool>,
    /// The modules whose interfaces are being made, for an import cycle
    /// back to each: a cycle through these too has no snapshot.
    interfacing: RefCell<HashSet<ModuleKey>>,
    instances: RefCell<HashMap<ModuleKey, ModuleInstance>>,
    /// The module each importer's name resolved to, so that importing a
    /// loaded module again does not resolve it: resolving reads its source.
    resolutions: RefCell<HashMap<(Option<ModuleKey>, String), ModuleKey>>,
    /// Cells observed by a cyclic importer, kept across failed attempts.
    observed_exports: RefCell<HashMap<ModuleKey, Value>>,
}

/// The non-resolution services module initialization needs from its host.
///
/// This keeps graph state independent from the desktop loader. In particular,
/// `ModuleGraph` never inspects an activation's storage representation or
/// native registrations; it only sequences their lifecycle around module
/// compilation and execution.
///
/// This is an intentionally unstable composition seam. A frontend graph host
/// supplies VM services, while a resolver owns source and any activation
/// transaction. Desktop policy does not belong to the graph itself.
pub trait ModuleGraphHost: ModuleResolver {
    /// Stages host capabilities required by a resolved module.
    ///
    /// The graph sequences this transaction around module initialization, but
    /// the embedding host owns native registration and activation storage.
    ///
    /// # Errors
    ///
    /// Returns a checked error when the host cannot stage an activation lease.
    fn stage_activation(
        &self,
        source: &ModuleSource,
    ) -> Result<Option<Box<dyn ModuleActivationTransaction>>, ModuleLoadError> {
        if source.activation.is_some() {
            return Err(ModuleLoadError::Clutch {
                location: source.diagnostic_name.clone(),
                message: "module activation requires host support".into(),
            });
        }
        Ok(None)
    }

    /// Checks the `foreign` declarations of a module whose source carries an
    /// activation, after it compiles and before its activation registers.
    ///
    /// # Errors
    ///
    /// Returns a checked error when a declaration does not match the native
    /// binding the host will register for it.
    fn check_foreign_declarations(
        &self,
        _source: &ModuleSource,
        _module_name: &str,
        _declarations: &[ForeignDeclaration],
    ) -> Result<(), ModuleLoadError> {
        Ok(())
    }

    fn builtin_globals(&self) -> HashMap<String, Value>;

    fn module_vm(&self, bindings: &[String]) -> Vm;
}

impl Default for ModuleGraph {
    fn default() -> Self {
        Self::new()
    }
}

impl ModuleGraph {
    /// Creates an empty module graph.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: Rc::new(ModuleGraphState {
                compiled: RefCell::new(HashMap::new()),
                semantic_snapshots: RefCell::new(HashMap::new()),
                interfaces: RefCell::new(HashMap::new()),
                resolving_snapshots: RefCell::new(HashSet::new()),
                interfacing: RefCell::new(HashSet::new()),
                cycle_cut: Cell::new(false),
                instances: RefCell::new(HashMap::new()),
                resolutions: RefCell::new(HashMap::new()),
                observed_exports: RefCell::new(HashMap::new()),
            }),
        }
    }

    /// Resolves and compiles one module, caching its program in this graph.
    ///
    /// # Errors
    ///
    /// Returns a checked resolver or source error.
    pub fn compile(
        &self,
        resolver: &dyn ModuleResolver,
        request: ModuleRequest<'_>,
    ) -> Result<Program, ModuleLoadError> {
        let source = resolve_module(resolver, request)?;
        if let Some(program) = self.state.compiled.borrow().get(&source.key) {
            return Ok(program.clone());
        }
        let mut compilation = self
            .compile_source_for_module(
                resolver,
                &source.key,
                &source.diagnostic_name,
                &source.text,
                Some(request.name),
            )
            .map_err(|error| ModuleLoadError::Compile {
                location: source.diagnostic_name.clone(),
                error: Box::new((&error).into()),
            })?;
        compilation.program.set_module_name(request.name);
        // The resolver key, rather than the diagnostic label, is the stable
        // identity passed back to the host for runtime relative imports.
        compilation.program.set_module_key(source.key.as_str());
        self.state
            .semantic_snapshots
            .borrow_mut()
            .insert(source.key.clone(), compilation.snapshot);
        self.state
            .compiled
            .borrow_mut()
            .insert(source.key, compilation.program.clone());
        Ok(compilation.program)
    }

    /// Compiles interactive forms using this graph's cached module snapshots.
    ///
    /// # Errors
    ///
    /// Returns a checked source error for invalid syntax or semantics.
    pub fn compile_interactive_forms(
        &self,
        resolver: &dyn ModuleResolver,
        path: &str,
        source: &str,
        state: &InteractiveCompilerState,
    ) -> Result<Vec<InteractiveCompilation>, SourceError> {
        let importer = ModuleKey::new(path);
        crate::source::compile_interactive_forms_with_resolver(path, source, state, |name| {
            self.semantic_snapshot(resolver, ModuleRequest::new(Some(&importer), name))
        })
    }

    /// Compiles entry source while resolving static imports through `resolver`.
    ///
    /// # Errors
    ///
    /// Returns a checked source error for invalid syntax or semantics.
    pub fn compile_source(
        &self,
        resolver: &dyn ModuleResolver,
        path: &str,
        source: &str,
    ) -> Result<Program, SourceError> {
        let program = self
            .compile_source_for_module(resolver, &ModuleKey::new(path), path, source, None)?
            .program;
        if !program.has_entrypoint() {
            crate::source::check_entrypoint(path, source)?;
        }
        Ok(program)
    }

    /// Compiles an entry source and every literal import into a closed artifact.
    ///
    /// # Errors
    ///
    /// Returns checked loader or source errors when an entry or static dependency
    /// cannot be resolved and compiled.
    pub fn compile_artifact(
        &self,
        resolver: &dyn ModuleResolver,
        path: &str,
        source: &str,
    ) -> Result<Artifact, ModuleLoadError> {
        self.compile_artifact_with_sources(resolver, path, source)
            .map(|(artifact, _)| artifact)
    }

    /// Like [`Self::compile_artifact`], also returning each module's source
    /// text at its module index.
    pub(crate) fn compile_artifact_with_sources(
        &self,
        resolver: &dyn ModuleResolver,
        path: &str,
        source: &str,
    ) -> Result<(Artifact, Vec<ArtifactSource>), ModuleLoadError> {
        let mut modules = Vec::new();
        let mut indexes = HashMap::new();
        let mut imports = Vec::new();
        let mut sources = Vec::new();
        let key = ModuleKey::new(path);
        let root = self.collect_artifact_module(
            resolver,
            &key,
            path,
            path,
            source,
            &mut modules,
            &mut indexes,
            &mut imports,
            &mut sources,
        )?;
        if !modules[root].program.has_entrypoint() {
            crate::source::check_entrypoint(path, source).map_err(|error| {
                ModuleLoadError::Compile {
                    location: path.into(),
                    error: Box::new((&error).into()),
                }
            })?;
        }
        let artifact = Artifact {
            root,
            modules,
            imports,
        };
        Ok((artifact, sources))
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_artifact_module(
        &self,
        resolver: &dyn ModuleResolver,
        key: &ModuleKey,
        name: &str,
        diagnostic_name: &str,
        source: &str,
        modules: &mut Vec<ArtifactModule>,
        indexes: &mut HashMap<ModuleKey, usize>,
        imports: &mut Vec<ImportEdge>,
        sources: &mut Vec<ArtifactSource>,
    ) -> Result<usize, ModuleLoadError> {
        if let Some(index) = indexes.get(key) {
            return Ok(*index);
        }
        let cached = self.state.compiled.borrow().get(key).cloned();
        let mut program = if let Some(program) = cached {
            program
        } else {
            let compilation = self
                .compile_source_for_module(resolver, key, diagnostic_name, source, Some(name))
                .map_err(|error| ModuleLoadError::Compile {
                    location: diagnostic_name.into(),
                    error: Box::new((&error).into()),
                })?;
            self.state
                .semantic_snapshots
                .borrow_mut()
                .insert(key.clone(), compilation.snapshot);
            compilation.program
        };
        program.set_module_name(name);
        program.set_module_key(key.as_str());
        self.state
            .compiled
            .borrow_mut()
            .insert(key.clone(), program.clone());

        let index = modules.len();
        indexes.insert(key.clone(), index);
        modules.push(ArtifactModule {
            key: key.as_str().into(),
            name: name.into(),
            program,
        });
        sources.push(ArtifactSource {
            diagnostic_name: diagnostic_name.into(),
            text: source.into(),
        });
        for import_name in
            crate::source::static_import_names(diagnostic_name, source).map_err(|error| {
                ModuleLoadError::Compile {
                    location: diagnostic_name.into(),
                    error: Box::new((&error).into()),
                }
            })?
        {
            let module_source =
                resolve_module(resolver, ModuleRequest::new(Some(key), &import_name))?;
            let target = self.collect_artifact_module(
                resolver,
                &module_source.key,
                &import_name,
                &module_source.diagnostic_name,
                &module_source.text,
                modules,
                indexes,
                imports,
                sources,
            )?;
            imports.push(ImportEdge {
                importer: index,
                name: import_name,
                target,
            });
        }
        Ok(index)
    }

    fn compile_source_for_module(
        &self,
        resolver: &dyn ModuleResolver,
        key: &ModuleKey,
        diagnostic_name: &str,
        source: &str,
        module_name: Option<&str>,
    ) -> Result<crate::source::CompiledSource, SourceError> {
        let compilation = compile_with_resolver(
            diagnostic_name,
            source,
            module_name,
            |name| self.semantic_snapshot(resolver, ModuleRequest::new(Some(key), name)),
            |name| resolver.asset(key, name),
        )?;
        self.state
            .interfaces
            .borrow_mut()
            .insert(key.clone(), compilation.interfaces.clone());
        Ok(compilation)
    }

    /// Checks that the modules `names`, imported by `importer`, conform to
    /// the importer's interface `interface`, compiling them if they are not
    /// yet, without running any: an interface import whose names were
    /// computed. `Ok(Some(mismatch))` says what does not conform.
    ///
    /// # Errors
    ///
    /// Returns a checked host failure when a module cannot be loaded or does
    /// not compile, or the importer has no such interface.
    pub fn check_import_interface(
        &self,
        resolver: &dyn ModuleResolver,
        importer: Option<&str>,
        names: &[String],
        interface: usize,
    ) -> Result<Option<String>, VmHostError> {
        let importer = importer.map(ModuleKey::new);
        let interfaces = importer
            .as_ref()
            .and_then(|key| self.state.interfaces.borrow().get(key).cloned())
            .ok_or_else(|| {
                VmHostError::new("the importing module's interfaces are not known to this host")
            })?;
        let mut modules = Vec::with_capacity(names.len());
        for name in names {
            let request = ModuleRequest::new(importer.as_ref(), name);
            if self.resolved_key(request).is_none() {
                let source = resolve_module(resolver, request).map_err(VmHostError::from)?;
                self.remember_resolution(request, &source.key);
            }
            let snapshot = self
                .semantic_snapshot(resolver, request)
                .map_err(|reason| VmHostError::new(format!("cannot import `{name}`: {reason}")))?;
            modules.push((name.clone(), snapshot));
        }
        interfaces
            .mismatch(interface, modules)
            .map_err(VmHostError::new)
    }

    /// The semantic snapshot of the module `request` imports, or why it has
    /// none, which a type named through the import reports.
    fn semantic_snapshot(
        &self,
        resolver: &dyn ModuleResolver,
        request: ModuleRequest<'_>,
    ) -> Result<ModuleSnapshot, Unavailable> {
        if request.name == BUILTIN_CONTRACT {
            return self.builtin_snapshot(resolver).ok_or_else(|| {
                Unavailable::CannotLoad("the host's builtin contract does not compile".into())
            });
        }
        if let Some(key) = self.resolved_key(request)
            && let Some(snapshot) = self.state.semantic_snapshots.borrow().get(&key)
        {
            return Ok(snapshot.clone());
        }
        let source = resolve_module(resolver, request)
            .map_err(|error| Unavailable::CannotLoad(error.to_string()))?;
        self.remember_resolution(request, &source.key);
        if let Some(snapshot) = self.state.semantic_snapshots.borrow().get(&source.key) {
            return Ok(snapshot.clone());
        }
        if !self
            .state
            .resolving_snapshots
            .borrow_mut()
            .insert(source.key.clone())
        {
            // An import cycle: the module is being compiled, so the importer
            // gets its interface, its types and its exports' declared types,
            // and is compiled again once the module's own snapshot exists.
            self.state.cycle_cut.set(true);
            if !self
                .state
                .interfacing
                .borrow_mut()
                .insert(source.key.clone())
            {
                return Err(Unavailable::Cycle("it imports this module".into()));
            }
            let interface = interface_with_resolver(
                &source.diagnostic_name,
                &source.text,
                Some(request.name),
                |name| {
                    self.semantic_snapshot(resolver, ModuleRequest::new(Some(&source.key), name))
                },
            );
            self.state.interfacing.borrow_mut().remove(&source.key);
            self.state.cycle_cut.set(true);
            return interface.map_err(|error| {
                Unavailable::Cycle(format!(
                    "it imports this module, and its declarations do not compile: {error}"
                ))
            });
        }
        let outer_cut = self.state.cycle_cut.replace(false);
        let compilation = self
            .compile_source_for_module(
                resolver,
                &source.key,
                &source.diagnostic_name,
                &source.text,
                Some(request.name),
            )
            .map_err(|error| Unavailable::DoesNotCompile(Box::new(error)));
        let cut = self.state.cycle_cut.replace(outer_cut);
        self.state
            .resolving_snapshots
            .borrow_mut()
            .remove(&source.key);
        let compilation = compilation?;
        // The program is the one compiling the module for itself would make,
        // so it is kept, unless an import cycle left out a snapshot that a
        // later compilation will have.
        if !cut {
            let mut program = compilation.program;
            program.set_module_name(request.name);
            program.set_module_key(source.key.as_str());
            self.state
                .compiled
                .borrow_mut()
                .entry(source.key.clone())
                .or_insert(program);
        }
        let snapshot = compilation.snapshot;
        self.state
            .semantic_snapshots
            .borrow_mut()
            .insert(source.key, snapshot.clone());
        Ok(snapshot)
    }

    /// Activates the native clutch that provides module `name`'s foreign
    /// bindings, without compiling or initializing the module, for a host
    /// that runs it from a compiled artifact. The module's installed source
    /// is checked against the native bindings as an import checks it. A
    /// module with no native clutch activates nothing.
    ///
    /// # Errors
    ///
    /// Returns a checked error when the module cannot be resolved, or its
    /// native clutch cannot be staged, does not match the module's foreign
    /// declarations, or cannot be registered.
    pub fn activate_foreign<H: ModuleGraphHost>(
        &self,
        host: &H,
        name: &str,
    ) -> Result<(), ModuleLoadError> {
        let source = resolve_module(host, ModuleRequest::new(None, name))?;
        let Some(mut activation) = host.stage_activation(&source)? else {
            return Ok(());
        };
        if let Err(error) = Self::check_foreign_declarations(host, &source, name)
            .and_then(|()| activation.register())
        {
            activation.cleanup();
            return Err(error);
        }
        activation.retain();
        Ok(())
    }

    /// What `request` resolved to before, if it has.
    fn resolved_key(&self, request: ModuleRequest<'_>) -> Option<ModuleKey> {
        let request = (request.importer.cloned(), request.name.to_owned());
        self.state.resolutions.borrow().get(&request).cloned()
    }

    fn remember_resolution(&self, request: ModuleRequest<'_>, key: &ModuleKey) {
        self.state.resolutions.borrow_mut().insert(
            (request.importer.cloned(), request.name.to_owned()),
            key.clone(),
        );
    }

    /// The instance of the module `request` names, only if it has
    /// initialized: at most one resolution and one lookup, never initializing it, so
    /// what a fork is given is what was checked. One whose code is still
    /// running has not; the virtual `slug.builtin` always has.
    pub fn initialized_instance<H: ModuleGraphHost>(
        &self,
        host: &H,
        request: ModuleRequest<'_>,
    ) -> Option<ModuleInstance> {
        let key = if let Some(key) = self.resolved_key(request) {
            key
        } else {
            let source = resolve_module(host, request).ok()?;
            self.remember_resolution(request, &source.key);
            source.key
        };
        self.state
            .instances
            .borrow()
            .get(&key)
            .filter(|instance| instance.initialized)
            .cloned()
    }

    /// Resolves, compiles, and initializes one module instance.
    ///
    /// # Errors
    ///
    /// Returns a checked resolver, source, or module-runtime error.
    pub fn initialize<H: ModuleGraphHost>(
        &self,
        host: &H,
        request: ModuleRequest<'_>,
    ) -> Result<ModuleInstance, ModuleLoadError> {
        if let Some(key) = self.resolved_key(request)
            && let Some(instance) = self.cached_for_import(&key)
        {
            return Ok(instance);
        }
        let source = resolve_module(host, request)?;
        self.remember_resolution(request, &source.key);
        if let Some(instance) = self.cached_for_import(&source.key) {
            return Ok(instance);
        }

        let mut activation = host.stage_activation(&source)?;
        let program = match self
            .compile_cached_or_source(host, &source, request.name)
            .and_then(|program| {
                Self::check_foreign_declarations(host, &source, request.name)?;
                Ok(program)
            }) {
            Ok(program) => program,
            Err(error) => {
                if let Some(activation) = activation.as_mut() {
                    activation.cleanup();
                }
                return Err(error);
            }
        };
        if let Some(staged) = activation.as_ref()
            && let Err(error) = staged.register()
        {
            if let Some(activation) = activation.as_mut() {
                activation.cleanup();
            }
            return Err(error);
        }

        let mut vm = host.module_vm(program.bindings());
        if let Some(exports) = self.state.observed_exports.borrow().get(&source.key) {
            vm.reuse_module_exports(&program, exports);
        }
        let program = match vm.install_named(program, "main") {
            Ok(program) => program,
            Err(error) => {
                if let Some(staged) = activation.as_ref() {
                    staged.rollback();
                }
                if let Some(activation) = activation.as_mut() {
                    activation.cleanup();
                }
                return Err(ModuleLoadError::Source {
                    location: source.diagnostic_name.clone(),
                    message: error.to_string(),
                });
            }
        };
        let instance = ModuleInstance {
            key: source.key.clone(),
            diagnostic_name: source.diagnostic_name.clone(),
            exports: Value::map(Vec::new()),
            metadata: vm.module_metadata().to_vec(),
            values: HashMap::new(),
            live_exports: vm.live_exported_values(program.program()),
            initialized: false,
        };
        self.record(&source.key, &instance);
        if let Err(error) = vm.run_module(&program) {
            self.rollback_instance(&source.key);
            if let Some(staged) = activation.as_ref() {
                staged.rollback();
            }
            if let Some(activation) = activation.as_mut() {
                activation.cleanup();
            }
            // A module whose own import failed to compile reports that
            // source error, which is what needs fixing.
            return Err(match error.compile_error().cloned().map(Box::new) {
                Some(compile_error) => ModuleLoadError::Compile {
                    location: compile_error.span.as_ref().map_or_else(
                        || source.diagnostic_name.clone(),
                        |span| span.path.to_string(),
                    ),
                    error: compile_error,
                },
                // The failure is the runtime error that began it, whether
                // in this module's code or a module it imported.
                None => ModuleLoadError::Initialization {
                    location: source.diagnostic_name.clone(),
                    failure: Box::new(slug_vm::InitializationFailure::from_runtime(&error)),
                },
            });
        }
        let instance = ModuleInstance {
            exports: vm.exported_values(program.program()),
            metadata: vm.module_metadata().to_vec(),
            values: vm.declared_values(),
            initialized: true,
            ..instance
        };
        self.record(&source.key, &instance);
        self.state.observed_exports.borrow_mut().remove(&source.key);
        if let Some(activation) = activation {
            activation.retain();
        }
        Ok(instance)
    }

    fn cached_for_import(&self, key: &ModuleKey) -> Option<ModuleInstance> {
        let instances = self.state.instances.borrow();
        let instance = instances.get(key)?;
        if !instance.initialized {
            self.state
                .observed_exports
                .borrow_mut()
                .insert(key.clone(), instance.live_exports.clone());
        }
        Some(instance.clone())
    }

    fn rollback_instance(&self, key: &ModuleKey) {
        self.state.instances.borrow_mut().remove(key);
        let observed = self.state.observed_exports.borrow().get(key).cloned();
        if let Some(exports) = observed {
            Vm::reset_module_exports(&exports);
        }
    }

    /// Caches `instance` as the module `key`'s, provisional or initialized.
    fn record(&self, key: &ModuleKey, instance: &ModuleInstance) {
        self.state
            .instances
            .borrow_mut()
            .insert(key.clone(), instance.clone());
    }

    fn check_foreign_declarations<H: ModuleGraphHost>(
        host: &H,
        source: &ModuleSource,
        module_name: &str,
    ) -> Result<(), ModuleLoadError> {
        if source.activation.is_none() {
            return Ok(());
        }
        let declarations =
            foreign_declarations(&source.diagnostic_name, &source.text).map_err(|error| {
                ModuleLoadError::Compile {
                    location: source.diagnostic_name.clone(),
                    error: Box::new((&error).into()),
                }
            })?;
        host.check_foreign_declarations(source, module_name, &declarations)
    }

    fn compile_cached_or_source(
        &self,
        resolver: &dyn ModuleResolver,
        source: &ModuleSource,
        module_name: &str,
    ) -> Result<Program, ModuleLoadError> {
        if let Some(program) = self.state.compiled.borrow().get(&source.key) {
            return Ok(program.clone());
        }
        let mut compilation = self
            .compile_source_for_module(
                resolver,
                &source.key,
                &source.diagnostic_name,
                &source.text,
                Some(module_name),
            )
            .map_err(|error| ModuleLoadError::Compile {
                location: source.diagnostic_name.clone(),
                error: Box::new((&error).into()),
            })?;
        compilation.program.set_module_name(module_name);
        compilation.program.set_module_key(source.key.as_str());
        self.state
            .semantic_snapshots
            .borrow_mut()
            .insert(source.key.clone(), compilation.snapshot);
        self.state
            .compiled
            .borrow_mut()
            .insert(source.key.clone(), compilation.program.clone());
        Ok(compilation.program)
    }

    /// The semantic snapshot of the host's `slug.builtin` contract, which
    /// the compiler reads for the builtins' names and types. The contract
    /// compiles once, and never runs.
    fn builtin_snapshot(&self, resolver: &dyn ModuleResolver) -> Option<ModuleSnapshot> {
        let contract = resolver.builtin_contract()?;
        if let Some(snapshot) = self.state.semantic_snapshots.borrow().get(&contract.key) {
            return Some(snapshot.clone());
        }
        let snapshot = compile_with_resolver(
            &contract.diagnostic_name,
            &contract.text,
            Some(BUILTIN_CONTRACT),
            |_| {
                Err(Unavailable::CannotLoad(
                    "the builtin contract imports nothing".into(),
                ))
            },
            |name| {
                Err(format!(
                    "no asset `{name}`: the builtin contract has no assets"
                ))
            },
        )
        .ok()?
        .snapshot;
        self.state
            .semantic_snapshots
            .borrow_mut()
            .insert(contract.key, snapshot.clone());
        Some(snapshot)
    }

    /// Returns the number of compiled module programs held by this graph.
    #[must_use]
    pub fn cached_module_count(&self) -> usize {
        self.state.compiled.borrow().len()
    }

    /// Returns the number of initialized module instances held by this graph.
    #[must_use]
    pub fn initialized_module_count(&self) -> usize {
        self.state.instances.borrow().len()
    }
}

#[derive(Clone, Debug)]
pub struct ModuleInstance {
    pub key: ModuleKey,
    pub diagnostic_name: String,
    pub exports: Value,
    pub metadata: Vec<ModuleDeclaration>,
    /// Every top-level binding's value as initialization left it, exported or
    /// not, for `describe`.
    pub values: HashMap<String, Value>,
    pub(crate) live_exports: Value,
    /// False while its code runs: the entry is provisional then, there so
    /// an import cycle back to it finds it.
    pub(crate) initialized: bool,
}

impl ModuleInstance {
    /// Its declarations and their values, as `describe` reports them.
    #[must_use]
    pub fn description(&self) -> VmModuleDescription {
        VmModuleDescription {
            declarations: self.metadata.clone(),
            values: self
                .values
                .iter()
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
        }
    }

    /// Returns the live export map used by runtime `import()` calls.
    #[must_use]
    pub fn live_exports(&self) -> Value {
        self.live_exports.clone()
    }
}

impl ModuleHost {
    /// Creates a graph host backed by an explicitly supplied import resolver.
    ///
    /// This constructor is intended for restricted and in-memory hosts. The
    /// resolver supplies every external module; desktop filesystem and Clutch
    /// lookup remain unavailable through this path.
    #[must_use]
    pub fn with_resolver(
        resolver: Rc<dyn ModuleResolver>,
        configuration: Rc<dyn VmConfiguration>,
    ) -> Self {
        Self {
            state: Rc::new(ModuleHostState {
                resolver,
                graph: ModuleGraph::new(),
                services: ModuleRuntimeServices {
                    configuration,
                    native_globals: RefCell::new(HashMap::new()),
                    foreign_functions: RefCell::new(HashMap::new()),
                    native_resources: native_resource_registry(),
                    module_variables: slug_vm::module_variables(),
                    warnings: RefCell::new(Vec::new()),
                    shutdown_errors: RefCell::new(Vec::new()),
                },
            }),
        }
    }

    /// The immutable configuration shared by the program module and loaded modules.
    #[must_use]
    pub fn configuration(&self) -> &dyn VmConfiguration {
        self.state.services.configuration.as_ref()
    }

    /// Loads a dotted module name without exposing file-system operations to Slug code.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid name, an unavailable module, or a host read failure.
    pub fn load(
        &self,
        importer: Option<&Path>,
        name: &str,
    ) -> Result<ModuleSource, ModuleLoadError> {
        let importer = importer.map(|path| ModuleKey::new(path.to_string_lossy()));
        self.resolve(ModuleRequest::new(importer.as_ref(), name))
    }
}

impl ModuleResolver for ModuleHost {
    fn resolve(&self, request: ModuleRequest<'_>) -> Result<ModuleSource, ModuleLoadError> {
        self.state.resolver.resolve(request)
    }

    fn builtin_contract(&self) -> Option<ModuleSource> {
        self.state.resolver.builtin_contract()
    }

    fn asset(&self, module: &ModuleKey, name: &str) -> Result<Vec<u8>, String> {
        self.state.resolver.asset(module, name)
    }
}

impl ModuleHost {
    /// Loads and compiles a module, returning a cached program for repeat requests.
    ///
    /// # Errors
    ///
    /// Returns an error for loader failures or invalid module source.
    pub fn compile(&self, importer: Option<&Path>, name: &str) -> Result<Program, ModuleLoadError> {
        let importer = importer.map(|path| ModuleKey::new(path.to_string_lossy()));
        self.state
            .graph
            .compile(self, ModuleRequest::new(importer.as_ref(), name))
    }

    /// Compiles source while resolving cached semantic snapshots for static imports.
    ///
    /// # Errors
    ///
    /// Returns a checked source error for invalid syntax or semantics.
    pub fn compile_source(&self, path: &str, source: &str) -> Result<Program, SourceError> {
        self.state.graph.compile_source(self, path, source)
    }

    /// Compiles entry source and its resolved static imports into a closed artifact.
    ///
    /// # Errors
    ///
    /// Returns checked loader or source errors when a static dependency is unavailable.
    pub fn compile_artifact(&self, path: &str, source: &str) -> Result<Artifact, ModuleLoadError> {
        self.state.graph.compile_artifact(self, path, source)
    }

    /// Compiles entry source and its static imports and reports their capabilities.
    ///
    /// # Errors
    ///
    /// Returns checked loader or source errors when a static dependency is
    /// unavailable or invalid.
    pub fn capability_report(
        &self,
        path: &str,
        source: &str,
    ) -> Result<crate::CapabilityReport, ModuleLoadError> {
        self.state.graph.capability_report(self, path, source)
    }

    #[doc(hidden)]
    pub fn compile_interactive_forms(
        &self,
        path: &str,
        source: &str,
        state: &InteractiveCompilerState,
    ) -> Result<Vec<InteractiveCompilation>, SourceError> {
        self.state
            .graph
            .compile_interactive_forms(self, path, source, state)
    }

    #[must_use]
    pub fn cached_module_count(&self) -> usize {
        self.state.graph.cached_module_count()
    }

    /// Compiles and initializes one isolated module instance.
    ///
    /// # Errors
    ///
    /// Returns checked loader, source, or module-runtime failures.
    pub fn initialize(
        &self,
        importer: Option<&Path>,
        name: &str,
    ) -> Result<ModuleInstance, ModuleLoadError> {
        let importer = importer.map(|path| ModuleKey::new(path.to_string_lossy()));
        self.initialize_request(ModuleRequest::new(importer.as_ref(), name))
    }

    pub(crate) fn initialize_request(
        &self,
        request: ModuleRequest<'_>,
    ) -> Result<ModuleInstance, ModuleLoadError> {
        self.state.graph.initialize(self, request)
    }

    #[must_use]
    pub fn initialized_module_count(&self) -> usize {
        self.state.graph.initialized_module_count()
    }

    /// Returns and clears module warnings accumulated during evaluation.
    #[must_use]
    pub fn take_warnings(&self) -> Vec<String> {
        std::mem::take(&mut *self.state.services.warnings.borrow_mut())
    }

    pub(crate) fn warn(&self, message: impl Into<String>) {
        self.state
            .services
            .warnings
            .borrow_mut()
            .push(message.into());
    }

    pub(crate) fn define_native(&self, name: String, value: Value) {
        self.state
            .services
            .native_globals
            .borrow_mut()
            .insert(name, value);
    }

    pub(crate) fn builtin_globals(&self) -> HashMap<String, Value> {
        self.state
            .services
            .foreign_functions
            .borrow()
            .iter()
            .filter(|((module, _), _)| module == "slug.builtin")
            .map(|((_, name), function)| (name.clone(), Value::Native(function.clone())))
            .collect()
    }

    pub(crate) fn define_foreign_batch(
        &self,
        functions: Vec<NativeFunction>,
    ) -> Result<(), NativeDescriptorError> {
        let keys = functions
            .iter()
            .map(|function| {
                (
                    function.module_name().to_string(),
                    function.name().to_string(),
                )
            })
            .collect::<Vec<_>>();
        let mut registry = self.state.services.foreign_functions.borrow_mut();
        for (index, key) in keys.iter().enumerate() {
            if registry.contains_key(key) || keys[..index].contains(key) {
                return Err(NativeDescriptorError::new(format!(
                    "foreign binding `{}.{}` is already defined",
                    key.0, key.1
                )));
            }
        }
        for (key, function) in keys.into_iter().zip(functions) {
            registry.insert(key, function);
        }
        Ok(())
    }

    pub(crate) fn foreign(&self, module: &str, name: &str) -> Option<NativeFunction> {
        self.state
            .services
            .foreign_functions
            .borrow()
            .get(&(module.into(), name.into()))
            .cloned()
    }

    pub(crate) fn native_resources(&self) -> NativeResourceRegistry {
        self.state.services.native_resources.clone()
    }

    /// Finalizes native resources and releases every clutch-owned registration.
    ///
    /// A host must not execute additional work through a loader after shutdown.
    pub fn shutdown(&self) {
        self.state.services.shutdown_errors.borrow_mut().extend(
            self.state
                .services
                .native_resources
                .finalize_all_for_shutdown(),
        );
    }

    /// Returns and clears failures reported by best-effort plugin shutdown.
    #[must_use]
    pub fn take_shutdown_errors(&self) -> Vec<String> {
        std::mem::take(&mut *self.state.services.shutdown_errors.borrow_mut())
    }
}

impl ModuleGraphHost for ModuleHost {
    fn builtin_globals(&self) -> HashMap<String, Value> {
        self.builtin_globals()
    }

    fn module_vm(&self, bindings: &[String]) -> Vm {
        let host: slug_vm::Shared<dyn VmHost> = slug_vm::Shared::new(self.clone());
        Vm::with_module_bindings(&host, bindings)
    }
}

impl VmHost for ModuleHost {
    fn import_initialized(
        &self,
        importer: Option<&str>,
        name: &str,
    ) -> Option<Result<VmModuleExports, VmHostError>> {
        let importer = importer.map(ModuleKey::new);
        let instance = self
            .state
            .graph
            .initialized_instance(self, ModuleRequest::new(importer.as_ref(), name))?;
        Some(Ok(VmModuleExports {
            exports: instance.live_exports(),
        }))
    }

    fn describe_initialized(
        &self,
        importer: Option<&str>,
        name: &str,
    ) -> Option<Result<VmModuleDescription, VmHostError>> {
        let importer = importer.map(ModuleKey::new);
        let instance = self
            .state
            .graph
            .initialized_instance(self, ModuleRequest::new(importer.as_ref(), name))?;
        Some(Ok(instance.description()))
    }

    fn import_module(
        &self,
        importer: Option<&str>,
        name: &str,
    ) -> Result<VmModuleExports, VmHostError> {
        let importer = importer.map(ModuleKey::new);
        let instance = self
            .initialize_request(ModuleRequest::new(importer.as_ref(), name))
            .map_err(VmHostError::from)?;
        Ok(VmModuleExports {
            exports: instance.live_exports,
        })
    }

    fn describe_module(
        &self,
        importer: Option<&str>,
        name: &str,
    ) -> Result<VmModuleDescription, VmHostError> {
        let importer = importer.map(ModuleKey::new);
        let instance = self
            .initialize_request(ModuleRequest::new(importer.as_ref(), name))
            .map_err(VmHostError::from)?;
        Ok(instance.description())
    }

    fn check_import_interface(
        &self,
        importer: Option<&str>,
        names: &[String],
        interface: usize,
    ) -> Result<Option<String>, VmHostError> {
        self.state.graph.check_import_interface(
            self.state.resolver.as_ref(),
            importer,
            names,
            interface,
        )
    }

    fn builtin_globals(&self) -> HashMap<String, Value> {
        self.builtin_globals()
    }

    fn native_globals(&self) -> HashMap<String, Value> {
        self.state.services.native_globals.borrow().clone()
    }

    fn foreign_function(&self, module: &str, name: &str) -> Option<NativeFunction> {
        self.foreign(module, name)
    }

    fn define_foreign_batch(
        &self,
        functions: Vec<NativeFunction>,
    ) -> Result<(), NativeDescriptorError> {
        self.define_foreign_batch(functions)
    }

    fn define_native_global(&self, name: String, value: Value) {
        self.define_native(name, value);
    }

    fn native_resources(&self) -> slug_vm::NativeResourceRegistry {
        self.native_resources()
    }

    fn module_variables(&self) -> slug_vm::ModuleVariables {
        self.state.services.module_variables.clone()
    }

    fn configuration(&self) -> &dyn VmConfiguration {
        self.configuration()
    }

    fn warn(&self, message: String) {
        self.warn(message);
    }

    fn shutdown(&self) {
        self.shutdown();
    }
}

impl Drop for ModuleHostState {
    fn drop(&mut self) {
        self.services
            .shutdown_errors
            .get_mut()
            .extend(self.services.native_resources.finalize_all_for_shutdown());
    }
}

#[cfg(test)]
mod tests {
    use super::{ArtifactHost, ModuleHost};
    use slug_loader::{
        ModuleKey, ModuleLoadError, ModuleRequest, ModuleResolver, ModuleSource,
        StaticModuleProvider, StaticModuleResolver,
    };
    use slug_vm::{EmptyVmConfiguration, Value, cslug};
    use std::{cell::Cell, rc::Rc};

    fn host() -> ModuleHost {
        let resolver = StaticModuleResolver::new([StaticModuleProvider::new(
            "child",
            ModuleSource {
                key: ModuleKey::new("memory:child"),
                diagnostic_name: "child.slug".into(),
                text: "export val value = 42\n".into(),
                activation: None,
            },
        )
        .expect("valid child provider")])
        .expect("valid resolver");
        ModuleHost::with_resolver(Rc::new(resolver), Rc::new(EmptyVmConfiguration))
    }

    /// Counts the resolutions of the one module it provides.
    struct CountingResolver(Rc<Cell<usize>>);

    impl ModuleResolver for CountingResolver {
        fn resolve(&self, request: ModuleRequest<'_>) -> Result<ModuleSource, ModuleLoadError> {
            self.0.set(self.0.get() + 1);
            Ok(ModuleSource {
                key: ModuleKey::new(request.name),
                diagnostic_name: "child.slug".into(),
                text: "export val value = 14\n".into(),
                activation: None,
            })
        }
    }

    #[test]
    fn imports_of_a_loaded_module_do_not_resolve_it_again() {
        let resolutions = Rc::new(Cell::new(0));
        let host = ModuleHost::with_resolver(
            Rc::new(CountingResolver(resolutions.clone())),
            Rc::new(EmptyVmConfiguration),
        );
        let program = host
            .compile_source(
                "entry.slug",
                "val get = fn() { import(\"child\").value }\nget() + get() + get()\n",
            )
            .expect("compile");
        resolutions.set(0);
        let result = slug_vm::Vm::with_host(slug_vm::Shared::new(host))
            .run_named(&program, "main")
            .expect("run");
        assert_eq!(result, Value::Int(42));
        assert_eq!(resolutions.get(), 1);
    }

    #[test]
    fn executes_decoded_closed_artifact() {
        let artifact = host()
            .compile_artifact(
                "entry.slug",
                "val child = import(\"child\")\nval main = fn() { child.value }\n",
            )
            .expect("compile artifact");
        assert_eq!(artifact.modules.len(), 2);
        assert_eq!(artifact.imports.len(), 1);
        assert_eq!(artifact.imports[0].name, "child");

        let bytes = cslug::encode(&artifact).expect("encode artifact");
        let artifact = cslug::decode(&bytes, cslug::Limits::default()).expect("decode artifact");
        assert_eq!(
            ArtifactHost::new(artifact, slug_vm::Shared::new(EmptyVmConfiguration))
                .expect("valid artifact")
                .run()
                .expect("execute artifact"),
            Value::Int(42)
        );
    }

    #[test]
    fn rejects_imports_absent_from_closed_artifact() {
        let artifact = host()
            .compile_artifact(
                "entry.slug",
                "val name = \"missing\"\nval main = fn() { import<{x: num}>(name) }\n",
            )
            .expect("compile artifact");
        let error = ArtifactHost::new(artifact, slug_vm::Shared::new(EmptyVmConfiguration))
            .expect("valid artifact")
            .run()
            .expect_err("missing artifact edge");
        assert!(
            error
                .to_string()
                .contains("cannot check the interface of a computed import"),
            "{error}"
        );
    }
}
