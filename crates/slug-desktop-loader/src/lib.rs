//! Desktop external-import resolution and import-scoped activation.
//!
//! Callers provide already-selected project and library roots. This crate does
//! not discover process environment, command-line arguments, or configuration.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
};

use slug_loader::{
    ForeignDeclaration, ModuleActivation as ModuleActivationLease, ModuleActivationTransaction,
    ModuleKey, ModuleLoadError, ModuleRequest, ModuleResolver, ModuleSource, module_path,
    suggest_module_names,
};
use slug_vm::{NativeDescriptorError, NativeFunction, Value};
pub mod catalogue;
#[doc(hidden)]
pub mod clutch;
#[allow(unsafe_code)]
mod dynamic_library;
pub mod resolve;
pub mod store;
#[allow(unsafe_code)]
mod typed_native;

use clutch::StagedClutchPlugin;
pub use clutch::{
    ClutchInfo, ClutchPluginInitializer, ClutchPluginRegistrar, ClutchRepository,
    ClutchRepositoryError, ClutchVersion, Declared, Dependency, NativeInfo, PACKED_PROGRAM_PREFIX,
    PROJECT_FILE, PackedClutch, ProjectInfo, check_root_requires_slug, clutch_documentation,
    pack_clutch, read_archive_location, read_clutch_info, read_project_dependencies,
    read_project_identity, read_project_info,
};
pub use dynamic_library::NativeLibraryError;
use slug_native_adapter::TextResults;

/// Filesystem resolver for an explicitly configured desktop module search path.
#[derive(Clone, Debug)]
pub struct DesktopResolver {
    source_root: PathBuf,
    /// Whether imports search `source_root`, as they do except when a
    /// clutch's program runs.
    project_modules: bool,
    library_root: Option<PathBuf>,
    /// The project root, whose `assets/` the project's modules embed from;
    /// `None` outside a project.
    project_root: Option<PathBuf>,
    /// The project's own native code, from `[native]` in its `project.toml`.
    project_native: Option<Rc<clutch::ProjectNative>>,
    clutch_repository: ClutchRepository,
    /// The clutch whose program runs, whose `main` an import with no
    /// importer means.
    running: Option<clutch::ClutchRoot>,
    /// What the installation's catalogue offers beyond the repository.
    catalogue: Option<Rc<catalogue::CatalogueUse>>,
    /// Clutch directories that a project could declare, to say so when one
    /// provides a module it cannot find.
    declarable: Option<Rc<ClutchRepository>>,
    dependency_scopes: Option<Rc<resolve::DependencyScopes>>,
    activation_sources: Rc<RefCell<HashMap<ModuleActivationLease, ClutchPluginSource>>>,
    activation_state: Rc<RefCell<DesktopActivationState>>,
    /// Text-result switches of each staged typed activation.
    typed_text_results: Rc<RefCell<HashMap<ModuleActivationLease, TextResults>>>,
    /// Whether indexed clutches' test modules resolve, which only the user
    /// running slug enables.
    test_modules: Cell<bool>,
}

#[derive(Debug, Default)]
struct DesktopActivationState {
    foreign_functions: HashMap<(String, String), NativeFunction>,
    active_plugins: HashMap<ModuleActivationLease, DesktopActivation>,
    /// Activations registered while their module initializes, before
    /// `retain`. A sibling module imported during that initialization shares
    /// the activation instead of staging the clutch again.
    registered: HashSet<ModuleActivationLease>,
    shutdown_errors: Vec<String>,
}

impl Drop for DesktopActivationState {
    fn drop(&mut self) {
        let plugins = std::mem::take(&mut self.active_plugins);
        for (_, mut activation) in plugins {
            remove_foreign_batch(&mut self.foreign_functions, &activation.plugin.functions);
            if let Err(error) = activation.plugin.cleanup() {
                self.shutdown_errors.push(error);
            }
        }
    }
}

/// Staged desktop-native registrations owned by one imported Clutch module.
#[derive(Debug)]
struct DesktopActivation {
    resolver: DesktopResolver,
    lease: Option<ModuleActivationLease>,
    diagnostic_name: String,
    plugin: StagedClutchPlugin,
}

impl ModuleActivationTransaction for DesktopActivation {
    fn register(&self) -> Result<(), ModuleLoadError> {
        self.resolver
            .define_foreign_batch(self.plugin.functions.clone())
            .map_err(|error| ModuleLoadError::Clutch {
                location: self.diagnostic_name.clone(),
                message: error.to_string(),
            })?;
        if let Some(lease) = &self.lease {
            self.resolver
                .activation_state
                .borrow_mut()
                .registered
                .insert(lease.clone());
        }
        Ok(())
    }

    fn rollback(&self) {
        if let Some(lease) = &self.lease {
            self.resolver
                .activation_state
                .borrow_mut()
                .registered
                .remove(lease);
        }
        remove_foreign_batch(
            &mut self
                .resolver
                .activation_state
                .borrow_mut()
                .foreign_functions,
            &self.plugin.functions,
        );
    }

    fn cleanup(&mut self) {
        if let Some(lease) = &self.lease {
            self.resolver
                .activation_state
                .borrow_mut()
                .registered
                .remove(lease);
        }
        if let Err(error) = self.plugin.cleanup() {
            self.resolver
                .activation_state
                .borrow_mut()
                .shutdown_errors
                .push(error);
        }
    }

    fn retain(self: Box<Self>) {
        let mut activation = *self;
        let Some(lease) = activation.lease.take() else {
            activation.cleanup();
            return;
        };
        let state = activation.resolver.activation_state.clone();
        let mut state = state.borrow_mut();
        state.registered.remove(&lease);
        state.active_plugins.insert(lease, activation);
    }
}

impl DesktopResolver {
    /// Creates a resolver using caller-selected project and library roots.
    #[must_use]
    pub fn new(source_root: impl Into<PathBuf>, library_root: Option<PathBuf>) -> Self {
        Self::with_clutch_repository(source_root, library_root, ClutchRepository::default())
    }

    /// Creates a resolver with an explicit desktop Clutch repository.
    #[must_use]
    pub fn with_clutch_repository(
        source_root: impl Into<PathBuf>,
        library_root: Option<PathBuf>,
        clutch_repository: ClutchRepository,
    ) -> Self {
        Self {
            source_root: source_root.into(),
            project_modules: true,
            library_root,
            project_root: None,
            project_native: None,
            clutch_repository,
            running: None,
            catalogue: None,
            declarable: None,
            dependency_scopes: None,
            activation_sources: Rc::new(RefCell::new(HashMap::new())),
            activation_state: Rc::new(RefCell::new(DesktopActivationState::default())),
            typed_text_results: Rc::new(RefCell::new(HashMap::new())),
            test_modules: Cell::new(false),
        }
    }

    /// Says that the clutch indexed by `clutch`, from
    /// [`ClutchRepository::from_clutch`], is the one whose program runs.
    #[must_use]
    pub fn with_running_clutch(mut self, clutch: &ClutchRepository) -> Self {
        self.running = clutch.main_root().cloned();
        self
    }

    /// Limits which dependency archives each importer may import from.
    #[must_use]
    pub fn with_dependency_scopes(mut self, scopes: resolve::DependencyScopes) -> Self {
        self.dependency_scopes = Some(Rc::new(scopes));
        self
    }

    /// Names, when a module is not found, the directory of `clutches` that
    /// provides it.
    #[must_use]
    pub fn with_declarable(mut self, clutches: ClutchRepository) -> Self {
        self.declarable = Some(Rc::new(clutches));
        self
    }

    /// Consults a catalogue for modules nothing else provides.
    #[must_use]
    pub fn with_catalogue(mut self, catalogue: catalogue::CatalogueUse) -> Self {
        self.catalogue = Some(Rc::new(catalogue));
        self
    }

    /// Marks an import a running program makes, for as long as the result is
    /// held: the catalogue fetches nothing meanwhile.
    pub fn running_import(&self) -> Option<catalogue::RunningImport> {
        self.catalogue.as_ref().map(catalogue::RunningImport::new)
    }

    /// The indexed clutch providing `name`, or else one the catalogue
    /// fetches: what is installed always comes first.
    fn clutch_provider(&self, name: &str) -> Result<Option<&clutch::ClutchRoot>, ModuleLoadError> {
        if let Some(root) = self.clutch_repository.provider(name) {
            return Ok(Some(root));
        }
        let Some(catalogue) = &self.catalogue else {
            return Ok(None);
        };
        catalogue
            .provider(name)
            .map_err(|message| ModuleLoadError::Clutch {
                location: name.into(),
                message,
            })
    }

    /// The clutch whose `main` an import of `main` by `importer` means: the
    /// importer's own, or the running clutch when there is no importer.
    fn own_main(&self, request: ModuleRequest<'_>) -> Option<&clutch::ClutchRoot> {
        if request.name != clutch::PRIVATE_MAIN {
            return None;
        }
        let root = match request.importer {
            Some(importer) => self.clutch_containing(Path::new(importer.as_str()))?,
            None => self.running.as_ref()?,
        };
        // By what its manifest lists, so that a `main` it cannot load says
        // why.
        self.clutch_repository.owns_main(root).then_some(root)
    }

    /// Why a clutch without a `main` cannot import one, when `request` is
    /// such a clutch's and another clutch here has one.
    fn private_main(&self, request: ModuleRequest<'_>) -> Option<ModuleLoadError> {
        let importer = request.importer?;
        (request.name == clutch::PRIVATE_MAIN
            && self.clutch_repository.main_root().is_some()
            && self.clutch_containing(Path::new(importer.as_str())).is_some())
        .then(|| ModuleLoadError::Clutch {
            location: importer.as_str().into(),
            message: "`main` is private to the clutch that provides it; only its own modules can import it".into(),
        })
    }

    fn clutch_containing(&self, path: &Path) -> Option<&clutch::ClutchRoot> {
        self.clutch_repository
            .root_containing(path)
            .or_else(|| self.catalogue.as_ref()?.root_containing(path))
    }

    /// Places this resolver in the project at `root`: its modules outside
    /// any clutch embed assets from `root/assets`, and a missing source root
    /// is reported as the project's missing `src/`.
    #[must_use]
    pub fn with_project_root(mut self, root: PathBuf) -> Self {
        self.project_root = Some(root);
        self
    }

    /// Reads the native code of the project this resolver is in, so that the
    /// modules under `src/` that `[native]` binds can call it.
    ///
    /// # Errors
    ///
    /// Returns a message when `project.toml` cannot be read or its `[native]`
    /// is invalid.
    pub fn with_project_native(mut self) -> Result<Self, String> {
        if let Some(root) = &self.project_root {
            self.project_native = clutch::ProjectNative::read(root)?.map(Rc::new);
        }
        Ok(self)
    }

    /// Stops imports searching the source root, for a clutch's program,
    /// which imports only from the library and clutches.
    #[must_use]
    pub fn without_project_modules(mut self) -> Self {
        self.project_modules = false;
        self
    }

    /// Lets indexed clutches' test modules resolve. They see their clutch's
    /// unexported declarations, so a host enables them only when its user
    /// grants that.
    pub fn enable_test_modules(&self) {
        self.test_modules.set(true);
    }

    /// Stages the native registrations required by a resolved module.
    ///
    /// # Errors
    ///
    /// Returns a checked error when an activation lease is invalid or its
    /// plugin cannot be prepared.
    fn stage_module_activation(
        &self,
        source: &ModuleSource,
    ) -> Result<Option<DesktopActivation>, ModuleLoadError> {
        let Some(lease) = &source.activation else {
            return Ok(None);
        };
        {
            let state = self.activation_state.borrow();
            if state.active_plugins.contains_key(lease) || state.registered.contains(lease) {
                return Ok(None);
            }
        }
        let plugin = self
            .activation_sources
            .borrow()
            .get(lease)
            .cloned()
            .ok_or_else(|| ModuleLoadError::Clutch {
                location: source.diagnostic_name.clone(),
                message: "module activation lease is no longer available".into(),
            })?;
        let mut registrar = clutch::ClutchPluginRegistrar::new(plugin.module_names().to_vec());
        let result = match &plugin {
            ClutchPluginSource::Host { root, entry, .. } => {
                let initializer = self.clutch_repository.plugin(entry).ok_or_else(|| {
                    ModuleLoadError::Clutch {
                        location: root.to_string_lossy().into_owned(),
                        message: format!("plugin entry `{entry}` is not configured by the host"),
                    }
                })?;
                initializer(&mut registrar).map_err(|error| ModuleLoadError::Clutch {
                    location: root.to_string_lossy().into_owned(),
                    message: format!("plugin initialization failed: {error}"),
                })
            }
            ClutchPluginSource::Native {
                root,
                library,
                manifest,
                ..
            } => match library {
                Ok(library) => self.stage_typed(lease, root, library, manifest, &mut registrar),
                Err(message) => Err(ModuleLoadError::Clutch {
                    location: root.to_string_lossy().into_owned(),
                    message: message.clone(),
                }),
            },
        };
        if let Err(error) = result {
            let mut staged = registrar.finish();
            let _ = staged.cleanup();
            return Err(error);
        }
        Ok(Some(DesktopActivation {
            resolver: self.clone(),
            lease: source.activation.clone(),
            diagnostic_name: source.diagnostic_name.clone(),
            plugin: registrar.finish(),
        }))
    }

    fn stage_typed(
        &self,
        lease: &ModuleActivationLease,
        root: &Path,
        library: &Path,
        manifest: &slug_native_manifest::NativeManifest,
        registrar: &mut clutch::ClutchPluginRegistrar,
    ) -> Result<(), ModuleLoadError> {
        let installed =
            typed_native::load(library, manifest).map_err(|message| ModuleLoadError::Clutch {
                location: library.to_string_lossy().into_owned(),
                message: format!("cannot load typed native library: {message}"),
            })?;
        self.typed_text_results
            .borrow_mut()
            .insert(lease.clone(), installed.text_results);
        let clutch_error = |message: String| ModuleLoadError::Clutch {
            location: root.to_string_lossy().into_owned(),
            message,
        };
        installed.functions.into_iter().try_for_each(|function| {
            registrar
                .define_foreign(function)
                .map_err(|error| clutch_error(error.to_string()))
        })?;
        // Functions a VM still holds after shutdown must not enter the library.
        let activity = installed.activity;
        registrar
            .set_cleanup_operation(move || {
                activity.deactivate();
                Ok(())
            })
            .map_err(|error| clutch_error(format!("cannot retain native plugin cleanup: {error}")))
    }

    /// Checks a clutch module's `foreign` declarations against its typed
    /// native bindings. Modules of other clutch forms are not checked.
    ///
    /// # Errors
    ///
    /// Returns a checked clutch error naming the first mismatched declaration.
    pub fn check_foreign_declarations(
        &self,
        source: &ModuleSource,
        module_name: &str,
        declarations: &[ForeignDeclaration],
    ) -> Result<(), ModuleLoadError> {
        let Some(lease) = &source.activation else {
            return Ok(());
        };
        let Some(ClutchPluginSource::Native { manifest, .. }) =
            self.activation_sources.borrow().get(lease).cloned()
        else {
            return Ok(());
        };
        let non_null_text =
            slug_native_manifest::check_foreign_declarations(&manifest, module_name, declarations)
                .map_err(|message| ModuleLoadError::Clutch {
                    location: source.diagnostic_name.clone(),
                    message,
                })?;
        if let Some(text_results) = self.typed_text_results.borrow().get(lease) {
            for name in non_null_text {
                // The check above found this binding in the same manifest.
                let _ = text_results.reject_null(module_name, &name);
            }
        }
        Ok(())
    }

    /// Returns plugin-provided functions for one module-qualified declaration.
    #[must_use]
    pub fn foreign_function(&self, module: &str, name: &str) -> Option<NativeFunction> {
        self.activation_state
            .borrow()
            .foreign_functions
            .get(&(module.into(), name.into()))
            .cloned()
    }

    /// Returns native functions exported through the virtual builtin module.
    #[must_use]
    pub fn builtin_globals(&self) -> HashMap<String, Value> {
        self.activation_state
            .borrow()
            .foreign_functions
            .iter()
            .filter(|((module, _), _)| module == "slug.builtin")
            .map(|((_, name), function)| (name.clone(), Value::Native(function.clone())))
            .collect()
    }

    /// Registers foreign declarations atomically for the selected desktop host.
    ///
    /// # Errors
    ///
    /// Returns a descriptor error without retaining any supplied function when
    /// a declaration conflicts with an existing binding.
    pub fn define_foreign_batch(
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
        let mut state = self.activation_state.borrow_mut();
        for (index, key) in keys.iter().enumerate() {
            if state.foreign_functions.contains_key(key) || keys[..index].contains(key) {
                return Err(NativeDescriptorError::new(format!(
                    "foreign binding `{}.{}` is already defined",
                    key.0, key.1
                )));
            }
        }
        for (key, function) in keys.into_iter().zip(functions) {
            state.foreign_functions.insert(key, function);
        }
        Ok(())
    }

    /// Finalizes retained desktop-native activations.
    pub fn shutdown(&self) {
        let mut state = self.activation_state.borrow_mut();
        let plugins = std::mem::take(&mut state.active_plugins);
        for (_, mut activation) in plugins {
            remove_foreign_batch(&mut state.foreign_functions, &activation.plugin.functions);
            if let Err(error) = activation.plugin.cleanup() {
                state.shutdown_errors.push(error);
            }
        }
    }

    /// Resolves `name` when it is an indexed clutch's test module, which
    /// requires test modules to be enabled.
    fn resolve_test_module(&self, name: &str) -> Option<Result<ModuleSource, ModuleLoadError>> {
        let path = self.clutch_repository.test_module(name)?;
        if !self.test_modules.get() {
            return Some(Err(ModuleLoadError::Clutch {
                location: name.into(),
                message: format!(
                    "`{name}` is a clutch test module, which resolves only when slug runs with --allow-unexported"
                ),
            }));
        }
        Some(
            path.map_err(|message| ModuleLoadError::Clutch {
                location: name.into(),
                message,
            })
            .and_then(|(root, location)| {
                let text = root
                    .read_text(&location)
                    .map_err(|error| ModuleLoadError::Read {
                        location: location.clone(),
                        message: error.to_string(),
                    })?;
                Ok(ModuleSource {
                    key: ModuleKey::new(&location),
                    diagnostic_name: location,
                    text,
                    activation: None,
                })
            }),
        )
    }
}

fn remove_foreign_batch(
    registry: &mut HashMap<(String, String), NativeFunction>,
    functions: &[NativeFunction],
) {
    for function in functions {
        let key = (
            function.module_name().to_string(),
            function.name().to_string(),
        );
        if registry
            .get(&key)
            .is_some_and(|registered| registered.same_function(function))
        {
            registry.remove(&key);
        }
    }
}

/// The desktop runtime's `slug.builtin` contract, built into the binary so
/// programs are checked against the runtime that runs them, whatever library
/// is installed.
pub const BUILTIN_CONTRACT_SOURCE: &str = include_str!("../../../lib/slug/builtin.slug");

impl ModuleResolver for DesktopResolver {
    fn builtin_contract(&self) -> Option<ModuleSource> {
        Some(ModuleSource {
            key: ModuleKey::new("<slug.builtin>"),
            diagnostic_name: "<slug.builtin>".into(),
            text: BUILTIN_CONTRACT_SOURCE.into(),
            activation: None,
        })
    }

    fn resolve(&self, request: ModuleRequest<'_>) -> Result<ModuleSource, ModuleLoadError> {
        let relative = module_path(request.name)?;
        let mut candidates = Vec::new();
        // A module in a clutch archive imports by identity: nothing beside
        // it or in the project, only the library and clutches.
        let in_archive = request
            .importer
            .is_some_and(|importer| clutch::ClutchRoot::is_archive_location(importer.as_str()));
        // A bare importer file name has the empty path as its parent, which
        // names no directory; it means the current directory.
        if let Some(importer) = request
            .importer
            .filter(|_| !in_archive)
            .map(ModuleKey::as_str)
            .map(Path::new)
            .and_then(Path::parent)
            .map(|parent| {
                if parent.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    parent
                }
            })
        {
            candidates.push((importer, importer.join(&relative)));
        }
        if !in_archive && self.project_modules {
            candidates.push((&self.source_root, self.source_root.join(&relative)));
        }
        if let Some(library_root) = &self.library_root {
            candidates.push((library_root, library_root.join(&relative)));
        }
        // A clutch's `main` is its own, ahead of any file of that name.
        let own = self.own_main(request);
        for (root, path) in candidates.iter().filter(|_| own.is_none()) {
            match read_contained_source(root, path) {
                Ok(Some((path, text))) => {
                    return Ok(ModuleSource {
                        activation: self.project_activation(request.name, &relative, &path),
                        key: ModuleKey::new(path.to_string_lossy()),
                        diagnostic_name: path.to_string_lossy().into_owned(),
                        text,
                    });
                }
                Err(error) => {
                    return Err(error);
                }
                Ok(None) => {}
            }
        }
        let provider = match own {
            Some(root) => Some(root),
            None => self.clutch_provider(request.name)?,
        };
        if let Some(root) = provider {
            self.check_dependency_scope(request, root)?;
            let module = clutch::load_module(root, request.name).map_err(|message| {
                ModuleLoadError::Clutch {
                    location: root.path().to_string_lossy().into_owned(),
                    message,
                }
            })?;
            let text = root
                .read_text(&module.location)
                .map_err(|error| ModuleLoadError::Read {
                    location: module.location.clone(),
                    message: error.to_string(),
                })?;
            let activation = match (module.plugin_entry, module.native_plugin) {
                (Some(entry), None) => Some(ClutchPluginSource::Host {
                    root: module.root,
                    entry,
                    module_names: module.host_plugin_module_names,
                }),
                (None, Some(native)) => Some(ClutchPluginSource::Native {
                    root: module.root,
                    library: native.library,
                    manifest: native.manifest,
                    module_names: module.module_names,
                }),
                (None, None) => None,
                (Some(_), Some(_)) => unreachable!("clutch manifest validation is inconsistent"),
            };
            let lease = activation.map(|plugin| self.lease(plugin));
            return Ok(ModuleSource {
                key: ModuleKey::new(&module.location),
                diagnostic_name: module.location,
                text,
                activation: lease,
            });
        }
        if let Some(source) = self.resolve_test_module(request.name) {
            return source;
        }
        if let Some(error) = self.private_main(request) {
            return Err(error);
        }
        Err(self.not_found(request.name, &candidates, &relative))
    }

    /// A module's assets are the files in the `assets` folder of the indexed
    /// clutch its source file is in, or else of the project it is in.
    fn asset(&self, module: &ModuleKey, name: &str) -> Result<Vec<u8>, String> {
        let path = Path::new(module.as_str());
        if let Some(root) = self.clutch_containing(path) {
            return root.read_asset(name);
        }
        let project = self.project_root.as_ref().filter(|root| {
            let canonical = fs::canonicalize(path).ok();
            canonical.is_some_and(|path| path.starts_with(root))
        });
        let Some(project) = project else {
            return Err(format!(
                "no asset `{name}`: {} is not in a clutch or a project, and only those have assets",
                module.as_str()
            ));
        };
        if !project.join("assets").is_dir() {
            return Err(format!(
                "no asset `{name}`: the project at {} has no assets folder; create {}",
                project.display(),
                project.join("assets").display()
            ));
        }
        clutch::read_asset(project, name)
    }
}

impl DesktopResolver {
    /// Holds `plugin` for its activation, and names it.
    fn lease(&self, plugin: ClutchPluginSource) -> ModuleActivationLease {
        let lease = ModuleActivationLease::new(plugin.activation_identity());
        self.activation_sources
            .borrow_mut()
            .insert(lease.clone(), plugin);
        lease
    }

    /// The activation of the project's native code, for a module of its
    /// `src/` that calls it.
    fn project_activation(
        &self,
        name: &str,
        relative: &Path,
        path: &Path,
    ) -> Option<ModuleActivationLease> {
        let (root, native, module_names) = self
            .project_native
            .as_ref()?
            .plugin_for(name, relative, path)?;
        Some(self.lease(ClutchPluginSource::Native {
            root,
            library: native.library,
            manifest: native.manifest,
            module_names,
        }))
    }

    fn check_dependency_scope(
        &self,
        request: ModuleRequest<'_>,
        provider: &clutch::ClutchRoot,
    ) -> Result<(), ModuleLoadError> {
        let Some(scopes) = &self.dependency_scopes else {
            return Ok(());
        };
        let importer_root = request
            .importer
            .and_then(|importer| self.clutch_containing(Path::new(importer.as_str())));
        scopes
            .check(
                importer_root.map(clutch::ClutchRoot::path),
                provider.path(),
                request.name,
            )
            .map_err(|mut message| {
                if let Some(name) = scopes.name_of(provider.path())
                    && self.in_catalogue(name)
                    && message.ends_with("project.toml")
                {
                    let _ = write!(message, " (`slug add {name}`)");
                }
                ModuleLoadError::Clutch {
                    location: request
                        .importer
                        .map_or_else(|| "<entry>".into(), |importer| importer.as_str().into()),
                    message,
                }
            })
    }
}

/// How many directories above a searched one to look for a misplaced module.
const MODULE_SEARCH_ANCESTORS: usize = 4;

/// The module's file in a directory above any searched root, where a program
/// in a subdirectory, such as `tests/`, might expect its import to find it.
/// Each is relative to the root it is above, such as `../jobs.slug`.
fn modules_above<'a>(roots: impl Iterator<Item = &'a Path>, relative: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for root in roots {
        // A relative root such as `.` has no ancestors of its own.
        let Ok(root) = root.canonicalize() else {
            continue;
        };
        let mut up = PathBuf::new();
        for ancestor in root.ancestors().skip(1).take(MODULE_SEARCH_ANCESTORS) {
            up.push("..");
            if ancestor.join(relative).is_file() {
                let shown = up.join(relative).to_string_lossy().into_owned();
                if !found.contains(&shown) {
                    found.push(shown);
                }
                break;
            }
        }
    }
    found
}

impl DesktopResolver {
    /// The not-found error for `name`, with close module names and any file
    /// of that name above the directories searched.
    fn not_found(
        &self,
        name: &str,
        candidates: &[(&Path, PathBuf)],
        relative: &Path,
    ) -> ModuleLoadError {
        let local = local_module_names(candidates);
        let library_root = self.library_root.as_deref();
        let elsewhere = modules_above(
            candidates
                .iter()
                .filter(|(root, _)| Some(*root) != library_root)
                .map(|(root, _)| *root),
            relative,
        );
        ModuleLoadError::NotFound {
            name: name.into(),
            searched: candidates
                .iter()
                .map(|(_, path)| path.to_string_lossy().into_owned())
                .collect(),
            suggestions: suggest_module_names(
                name,
                local
                    .iter()
                    .map(String::as_str)
                    .chain(self.clutch_repository.module_names())
                    .chain(
                        self.catalogue
                            .iter()
                            .filter(|used| used.fetches())
                            .flat_map(|used| used.catalogue.modules()),
                    ),
            ),
            elsewhere,
            hints: self
                .missing_source_root()
                .into_iter()
                .chain(
                    self.directory_hint(name)
                        .or_else(|| self.catalogue_hint(name)),
                )
                .collect(),
        }
    }

    fn in_catalogue(&self, clutch: &str) -> bool {
        self.catalogue
            .as_ref()
            .is_some_and(|used| used.catalogue.entry(clutch).is_some())
    }

    /// How a project declares the clutch directory that provides `module`.
    fn directory_hint(&self, module: &str) -> Option<String> {
        let clutch = self.declarable.as_ref()?.provider(module)?.clutch_name()?;
        Some(format!(
            "`{module}` is in clutch/{clutch}.clutch: `slug add {clutch}`"
        ))
    }

    /// How to pin what provides `module`: the command for a project, or the
    /// manifest table for a clutch.
    fn catalogue_hint(&self, module: &str) -> Option<String> {
        let used = self.catalogue.as_ref().filter(|used| !used.fetches())?;
        let clutch = used.catalogue.provider_of(module)?;
        Some(if self.project_root.is_some() {
            format!("`{module}` is in the catalogue: `slug add {clutch}`")
        } else {
            format!(
                "`{module}` is in the catalogue clutch `{clutch}`: pin it in `[dependencies]` of clutch.toml"
            )
        })
    }

    /// Why a project's own modules cannot be found: it has no `src/`.
    fn missing_source_root(&self) -> Option<String> {
        let project = self.project_root.as_ref()?;
        (!self.source_root.is_dir()).then(|| {
            format!(
                "the project at {} has no `src` directory: its modules go in {}",
                project.display(),
                self.source_root.display()
            )
        })
    }
}

/// The modules in each searched root's top directory and in the directory
/// each search looked in, as candidates for a not-found suggestion. Reading
/// only those directories keeps a failed import from walking a source tree.
fn local_module_names(candidates: &[(&Path, PathBuf)]) -> Vec<String> {
    let mut names = Vec::new();
    for (root, path) in candidates {
        let mut directories = vec![root.to_path_buf()];
        if let Some(parent) = path.parent()
            && parent != *root
        {
            directories.push(parent.to_path_buf());
        }
        for directory in directories {
            let Ok(entries) = fs::read_dir(&directory) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_none_or(|extension| extension != "slug") {
                    continue;
                }
                let Ok(relative) = path
                    .with_extension("")
                    .strip_prefix(root)
                    .map(Path::to_path_buf)
                else {
                    continue;
                };
                let name = relative
                    .components()
                    .map(|component| component.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join(".");
                if module_path(&name).is_ok() {
                    names.push(name);
                }
            }
        }
    }
    names
}

impl DesktopResolver {
    /// Stages the native registrations required by a resolved module.
    ///
    /// The desktop host calls this while it owns the module initialization
    /// lifecycle and native-function registry.
    ///
    /// # Errors
    ///
    /// Returns a checked error when an activation lease cannot be staged.
    pub fn stage_activation(
        &self,
        source: &ModuleSource,
    ) -> Result<Option<Box<dyn ModuleActivationTransaction>>, ModuleLoadError> {
        self.stage_module_activation(source).map(|activation| {
            activation
                .map(|activation| Box::new(activation) as Box<dyn ModuleActivationTransaction>)
        })
    }
}

/// Reads a source candidate only after resolving both it and its selected
/// lookup root. This prevents a symlink below a project, library, or
/// importer-relative directory from widening the configured import boundary.
fn read_contained_source(
    root: &Path,
    path: &Path,
) -> Result<Option<(PathBuf, String)>, ModuleLoadError> {
    let canonical = match fs::canonicalize(path) {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(ModuleLoadError::Read {
                location: path.to_string_lossy().into_owned(),
                message: error.to_string(),
            });
        }
    };
    let canonical_root = fs::canonicalize(root).map_err(|error| ModuleLoadError::Read {
        location: root.to_string_lossy().into_owned(),
        message: error.to_string(),
    })?;
    if !canonical.starts_with(&canonical_root) {
        return Err(ModuleLoadError::Read {
            location: path.to_string_lossy().into_owned(),
            message: format!(
                "module path escapes configured import root {}",
                canonical_root.display()
            ),
        });
    }
    let text = fs::read_to_string(&canonical).map_err(|error| ModuleLoadError::Read {
        location: canonical.to_string_lossy().into_owned(),
        message: error.to_string(),
    })?;
    Ok(Some((canonical, text)))
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum ClutchPluginSource {
    Host {
        root: PathBuf,
        entry: String,
        module_names: Vec<String>,
    },
    Native {
        root: PathBuf,
        library: Result<PathBuf, String>,
        manifest: Rc<slug_native_manifest::NativeManifest>,
        module_names: Vec<String>,
    },
}

impl ClutchPluginSource {
    fn root(&self) -> &Path {
        match self {
            Self::Host { root, .. } | Self::Native { root, .. } => root,
        }
    }

    fn module_names(&self) -> &[String] {
        match self {
            Self::Host { module_names, .. } | Self::Native { module_names, .. } => module_names,
        }
    }

    fn activation_identity(&self) -> String {
        let root = self.root().to_string_lossy();
        match self {
            Self::Host { entry, .. } => format!("host\0{root}\0{entry}"),
            Self::Native { .. } => format!("native\0{root}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
    };

    #[cfg(unix)]
    use std::os::unix::fs::symlink;

    use super::{ClutchRepository, DesktopResolver};
    use slug_loader::{ModuleKey, ModuleRequest, ModuleResolver};

    static NEXT_DIRECTORY: AtomicUsize = AtomicUsize::new(0);

    fn root() -> PathBuf {
        std::env::temp_dir().join(format!(
            "slug-desktop-resolver-{}-{}",
            std::process::id(),
            NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[test]
    fn resolves_importer_relative_then_project_then_library_modules() {
        let root = root();
        let project = root.join("project");
        let library = root.join("library");
        fs::create_dir_all(project.join("nested")).expect("create project directory");
        fs::create_dir_all(&library).expect("create library directory");
        fs::write(project.join("nested/math.slug"), "relative").expect("write relative module");
        fs::write(project.join("fallback.slug"), "project").expect("write project module");
        fs::write(library.join("library.slug"), "library").expect("write library module");

        let resolver = DesktopResolver::new(&project, Some(library.clone()));
        let importer = ModuleKey::new(project.join("nested/main.slug").to_string_lossy());
        assert_eq!(
            resolver
                .resolve(ModuleRequest::new(Some(&importer), "math"))
                .expect("resolve relative module")
                .text,
            "relative"
        );
        assert_eq!(
            resolver
                .resolve(ModuleRequest::new(None, "fallback"))
                .expect("resolve project module")
                .text,
            "project"
        );
        assert_eq!(
            resolver
                .resolve(ModuleRequest::new(None, "library"))
                .expect("resolve library module")
                .text,
            "library"
        );
        fs::remove_dir_all(root).expect("remove temporary resolver directory");
    }

    #[test]
    fn resolves_explicit_clutch_modules_with_activation_leases() {
        let root = root();
        let clutch = root.join("example.clutch");
        fs::create_dir_all(clutch.join("modules")).expect("create clutch module directory");
        fs::write(
            clutch.join("modules/library.slug"),
            "export val answer = 42\n",
        )
        .expect("write clutch module");
        fs::write(
            clutch.join("clutch.toml"),
            "[modules]\n\"example.library\" = { source = \"modules/library.slug\", plugin = \"test.plugin\" }\n",
        )
        .expect("write clutch manifest");
        let repository = ClutchRepository::new(vec![("example.library".into(), clutch)])
            .expect("create clutch repository");
        let resolver = DesktopResolver::with_clutch_repository(&root, None, repository);

        let source = resolver
            .resolve(ModuleRequest::new(None, "example.library"))
            .expect("resolve clutch module");

        assert_eq!(source.text, "export val answer = 42\n");
        assert!(source.activation.is_some());
        fs::remove_dir_all(root).expect("remove temporary resolver directory");
    }

    /// Writes a repository at `repository` whose one clutch, `directory`,
    /// provides `modules` from sources that export their own name, declares
    /// `tests`, and holds an asset `name.txt`.
    fn write_repository(
        repository: &std::path::Path,
        directory: &str,
        modules: &[&str],
        tests: &[&str],
    ) {
        use std::fmt::Write as _;
        let clutch = repository.join(directory);
        fs::create_dir_all(clutch.join("modules")).expect("create clutch modules");
        fs::create_dir_all(clutch.join("tests")).expect("create clutch tests");
        fs::create_dir_all(clutch.join("assets")).expect("create clutch assets");
        fs::write(clutch.join("assets/name.txt"), directory).expect("write asset");
        let mut index = String::from("[modules]\n");
        let mut manifest = String::from("[modules]\n");
        for module in modules {
            let file = module.replace('.', "_");
            fs::write(
                clutch.join(format!("modules/{file}.slug")),
                format!("export val name = \"{module}\"\n"),
            )
            .expect("write clutch module");
            writeln!(index, "\"{module}\" = \"{directory}\"").unwrap();
            writeln!(
                manifest,
                "\"{module}\" = {{ source = \"modules/{file}.slug\" }}"
            )
            .unwrap();
        }
        if !tests.is_empty() {
            let files = tests
                .iter()
                .map(|test| {
                    fs::write(
                        clutch.join(format!("tests/{test}.slug")),
                        "export val ok = true\n",
                    )
                    .expect("write clutch test");
                    format!("\"tests/{test}.slug\"")
                })
                .collect::<Vec<_>>()
                .join(", ");
            write!(manifest, "\n[tests]\nfiles = [{files}]\n").unwrap();
        }
        fs::write(clutch.join("clutch.toml"), manifest).expect("write clutch manifest");
    }

    #[test]
    fn layered_repositories_resolve_modules_and_assets_from_both() {
        let root = root();
        write_repository(&root.join("home"), "base.clutch", &["base.lib"], &[]);
        write_repository(&root.join("project"), "app.clutch", &["app.lib"], &[]);
        let home = ClutchRepository::from_folder(root.join("home")).expect("load home");
        let project = ClutchRepository::from_folder(root.join("project")).expect("load project");
        let resolver = DesktopResolver::with_clutch_repository(
            &root,
            None,
            home.layer(project).expect("layer repositories"),
        );

        for (module, clutch) in [("base.lib", "base.clutch"), ("app.lib", "app.clutch")] {
            let source = resolver
                .resolve(ModuleRequest::new(None, module))
                .expect("resolve layered module");
            assert_eq!(source.text, format!("export val name = \"{module}\"\n"));
            assert_eq!(
                resolver.asset(&source.key, "name.txt").expect("read asset"),
                clutch.as_bytes()
            );
        }
        fs::remove_dir_all(root).expect("remove temporary resolver directory");
    }

    #[test]
    fn layered_repositories_reject_a_name_both_index() {
        type Layer<'a> = (&'a str, &'a [&'a str], &'a [&'a str]);
        let root = root();
        let cases: [(Layer, Layer, &str); 3] = [
            // A module both layers index.
            (
                ("base.clutch", &["app.lib"], &[]),
                ("app.clutch", &["app.lib"], &[]),
                "app.lib",
            ),
            // A test module of same-named clutches in both layers.
            (
                ("shared.clutch", &["shared.a"], &["unit"]),
                ("shared.clutch", &["shared.b"], &["unit"]),
                "shared.tests.unit",
            ),
            // One layer's module named like the other's test module.
            (
                ("base.clutch", &["app.tests.unit"], &[]),
                ("app.clutch", &["app.lib"], &["unit"]),
                "app.tests.unit",
            ),
        ];
        for ((home_clutch, home_modules, home_tests), (clutch, modules, tests), name) in cases {
            let _ = fs::remove_dir_all(&root);
            write_repository(&root.join("home"), home_clutch, home_modules, home_tests);
            write_repository(&root.join("project"), clutch, modules, tests);
            let home = ClutchRepository::from_folder(root.join("home")).expect("load home");
            let project =
                ClutchRepository::from_folder(root.join("project")).expect("load project");
            let message = home
                .layer(project)
                .expect_err("conflicting layers")
                .to_string();
            let installed = fs::canonicalize(root.join("home").join(home_clutch)).unwrap();
            let own = fs::canonicalize(root.join("project").join(clutch)).unwrap();
            assert_eq!(
                message,
                format!(
                    "module `{name}` is provided by both {} and {}",
                    installed.display(),
                    own.display()
                )
            );
        }
        fs::remove_dir_all(root).expect("remove temporary resolver directory");
    }

    #[test]
    fn resolves_declared_clutch_test_modules_only_when_enabled() {
        let root = root();
        let repository_root = root.join("repository");
        let clutch = repository_root.join("demo.clutch");
        fs::create_dir_all(clutch.join("modules")).expect("create clutch module directory");
        fs::create_dir_all(clutch.join("tests/unit")).expect("create clutch test directory");
        fs::write(clutch.join("modules/lib.slug"), "export val answer = 42\n")
            .expect("write clutch module");
        fs::write(
            clutch.join("tests/unit/lib.slug"),
            "export val checked = true\n",
        )
        .expect("write clutch test");
        let manifest = |files: &str| {
            fs::write(
                clutch.join("clutch.toml"),
                format!(
                    "[modules]\n\"demo.lib\" = {{ source = \"modules/lib.slug\" }}\n\n[tests]\nfiles = [{files}]\n"
                ),
            )
            .expect("write clutch manifest");
        };

        // A test file's name is the clutch's, then its path, without `.slug`.
        manifest("\"tests/unit/lib.slug\"");
        let repository =
            ClutchRepository::from_folder(&repository_root).expect("load clutch repository");
        let resolver = DesktopResolver::with_clutch_repository(&root, None, repository);
        let error = resolver
            .resolve(ModuleRequest::new(None, "demo.tests.unit.lib"))
            .expect_err("test modules are not enabled");
        assert!(
            error.to_string().contains(
                "`demo.tests.unit.lib` is a clutch test module, which resolves only when slug runs with --allow-unexported"
            ),
            "{error}"
        );
        resolver.enable_test_modules();
        let source = resolver
            .resolve(ModuleRequest::new(None, "demo.tests.unit.lib"))
            .expect("resolve test module");
        assert_eq!(source.text, "export val checked = true\n");
        assert!(source.activation.is_none());

        // A missing test file is reported when the module resolves, not when
        // the repository loads, so it does not break other programs.
        manifest("\"tests/missing.slug\"");
        let repository =
            ClutchRepository::from_folder(&repository_root).expect("load clutch repository");
        let resolver = DesktopResolver::with_clutch_repository(&root, None, repository);
        resolver.enable_test_modules();
        let error = resolver
            .resolve(ModuleRequest::new(None, "demo.tests.missing"))
            .expect_err("the test file is missing");
        assert!(
            error.to_string().contains("cannot access test file"),
            "{error}"
        );

        // Invalid declarations are manifest errors.
        for (files, message) in [
            (
                "\"../escape.slug\"",
                "test file `../escape.slug` escapes the clutch root",
            ),
            (
                "\"tests/notes.txt\"",
                "test file `tests/notes.txt` must name a `.slug` file",
            ),
            (
                "\"tests/bad-name.slug\"",
                "would be module `demo.tests.bad-name`",
            ),
            (
                "\"lib.slug\"",
                "module `demo.lib` has more than one clutch provider",
            ),
        ] {
            manifest(files);
            let error = ClutchRepository::from_folder(&repository_root)
                .expect_err("invalid test declaration");
            assert!(error.to_string().contains(message), "{files}: {error}");
        }
        fs::remove_dir_all(root).expect("remove temporary resolver directory");
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinked_modules_outside_configured_roots() {
        let root = root();
        let project = root.join("project");
        let library = root.join("library");
        let outside = root.join("outside");
        fs::create_dir_all(&project).expect("create project directory");
        fs::create_dir_all(project.join("nested")).expect("create importer directory");
        fs::create_dir_all(&library).expect("create library directory");
        fs::create_dir_all(&outside).expect("create outside directory");
        fs::write(outside.join("secret.slug"), "export val secret = 42\n")
            .expect("write outside module");
        symlink(&outside, project.join("project_escape")).expect("link project escape");
        symlink(&outside, project.join("nested/importer_escape")).expect("link importer escape");
        symlink(&outside, library.join("library_escape")).expect("link library escape");

        let resolver = DesktopResolver::new(&project, Some(library));
        for name in ["project_escape.secret", "library_escape.secret"] {
            let error = resolver
                .resolve(ModuleRequest::new(None, name))
                .expect_err("reject configured-root symlink escape");
            assert!(matches!(error, super::ModuleLoadError::Read { .. }));
            assert!(error.to_string().contains("escapes configured import root"));
        }
        let importer = ModuleKey::new(project.join("nested/main.slug").to_string_lossy());
        let error = resolver
            .resolve(ModuleRequest::new(
                Some(&importer),
                "importer_escape.secret",
            ))
            .expect_err("reject importer-relative symlink escape");
        assert!(matches!(error, super::ModuleLoadError::Read { .. }));
        assert!(error.to_string().contains("escapes configured import root"));

        fs::remove_dir_all(root).expect("remove temporary resolver directory");
    }

    const ARCHIVE_MANIFEST: &str = "name = \"demo\"\nversion = \"1.2.3\"\n\n\
        [modules]\n\"demo.lib\" = { source = \"modules/lib.slug\" }\n\
        \"demo.other\" = { source = \"modules/other.slug\" }\n\n\
        [tests]\nfiles = [\"tests/lib.slug\"]\n";

    /// Writes a repository at `root/repository` indexing a clutch archive
    /// named `file`, whose manifest is `manifest`, and loads it.
    fn archive_repository(
        root: &std::path::Path,
        file: &str,
        manifest: &str,
    ) -> Result<ClutchRepository, crate::ClutchRepositoryError> {
        let repository = root.join("repository");
        fs::create_dir_all(&repository).expect("create repository");
        let files = [
            ("clutch.toml", manifest.as_bytes()),
            (
                "modules/lib.slug",
                b"export val answer = import(\"helper\")\n".as_slice(),
            ),
            ("modules/other.slug", b"export val other = 1\n"),
            ("tests/lib.slug", b"export val checked = true\n"),
            ("assets/data.txt", b"hello"),
            ("assets/Images/dot.png", &[0x89, 0x50]),
        ]
        .into_iter()
        .map(|(name, contents)| (name.to_owned(), contents.to_vec()))
        .collect();
        fs::write(
            repository.join(file),
            crate::clutch::write_archive(b"", &files),
        )
        .expect("write archive");
        ClutchRepository::from_clutch(repository.join(file))
    }

    #[test]
    fn resolves_modules_tests_and_assets_from_a_clutch_archive() {
        let root = root();
        // The project has a `helper.slug`, which an archive's module must not
        // see: it imports by identity only.
        fs::create_dir_all(&root).expect("create project");
        fs::write(root.join("helper.slug"), "export val x = 1\n").expect("write helper");
        let repository = archive_repository(&root, "demo-1.2.3.clutch", ARCHIVE_MANIFEST)
            .expect("index the archive");
        let archive = fs::canonicalize(root.join("repository/demo-1.2.3.clutch"))
            .expect("canonical archive path");
        let resolver = DesktopResolver::with_clutch_repository(&root, None, repository);

        let lib = resolver
            .resolve(ModuleRequest::new(None, "demo.lib"))
            .expect("resolve archive module");
        let location = format!("{}!/modules/lib.slug", archive.display());
        assert_eq!(lib.key.as_str(), location);
        assert_eq!(lib.diagnostic_name, location);
        assert_eq!(lib.text, "export val answer = import(\"helper\")\n");
        assert!(lib.activation.is_none());
        assert_eq!(
            crate::read_archive_location(&location).as_deref(),
            Some(lib.text.as_str())
        );
        assert_eq!(crate::read_archive_location("plain/path.slug"), None);

        let error = resolver
            .resolve(ModuleRequest::new(Some(&lib.key), "helper"))
            .expect_err("an archive module sees no project modules");
        assert!(
            !error
                .to_string()
                .contains(&root.join("helper.slug").display().to_string()),
            "{error}"
        );
        let other = resolver
            .resolve(ModuleRequest::new(Some(&lib.key), "demo.other"))
            .expect("an archive module imports by identity");
        assert_eq!(other.text, "export val other = 1\n");

        resolver.enable_test_modules();
        let test = resolver
            .resolve(ModuleRequest::new(None, "demo.tests.lib"))
            .expect("resolve archive test module");
        assert_eq!(
            test.key.as_str(),
            format!("{}!/tests/lib.slug", archive.display())
        );

        assert_eq!(
            resolver.asset(&lib.key, "data.txt").expect("read asset"),
            b"hello"
        );
        assert_eq!(
            resolver
                .asset(&test.key, "Images/dot.png")
                .expect("read nested asset"),
            [0x89, 0x50]
        );
        for (name, expected) in [
            (
                "missing.txt",
                "no asset `missing.txt` in demo-1.2.3.clutch's assets folder",
            ),
            (
                "images/dot.png",
                "`Images` differs from `images` only in case",
            ),
            (
                "Images",
                "asset `Images` in demo-1.2.3.clutch is not a file",
            ),
        ] {
            let error = resolver.asset(&lib.key, name).expect_err(name);
            assert!(error.contains(expected), "{name}: {error}");
        }
        fs::remove_dir_all(root).expect("remove temporary resolver directory");
    }

    #[test]
    fn clutch_archives_are_named_for_their_manifest_and_platform() {
        let root = root();
        let native = format!(
            "{ARCHIVE_MANIFEST}\n[native]\nprofile = \"core\"\n\
             [native.libraries]\n\"macos-aarch64\" = \"native/lib.dylib\"\n"
        );
        let unversioned = ARCHIVE_MANIFEST.replace("version = \"1.2.3\"\n", "");
        // Native code is archived, under its plain name or its platform's.
        for file in [
            "demo.clutch",
            "demo-1.2.3.clutch",
            "demo-1.2.3-macos-aarch64.clutch",
        ] {
            archive_repository(&root, file, &native).expect(file);
            fs::remove_dir_all(&root).expect("remove repository");
        }
        for (file, manifest, expected) in [
            (
                "demo-1.2.4.clutch",
                ARCHIVE_MANIFEST,
                "the archive is named `demo-1.2.4.clutch`, but its manifest makes it `demo-1.2.3.clutch` or `demo.clutch`",
            ),
            (
                "other.clutch",
                ARCHIVE_MANIFEST,
                "manifest makes it `demo-1.2.3.clutch` or `demo.clutch`",
            ),
            (
                "demo.clutch",
                &unversioned,
                "must have a `name` and a `version`",
            ),
            (
                "demo-1.2.3.clutch",
                &unversioned,
                "must have a `name` and a `version`",
            ),
            (
                "demo-1.2.3-macos-aarch64.clutch",
                ARCHIVE_MANIFEST,
                "must embed that platform's library and no other",
            ),
            (
                "demo-1.2.3-linux-x86_64.clutch",
                &native,
                "must embed that platform's library and no other",
            ),
        ] {
            let error = archive_repository(&root, file, manifest).expect_err(file);
            assert!(error.to_string().contains(expected), "{file}: {error}");
            fs::remove_dir_all(&root).expect("remove repository");
        }

        // A file that is not a zip is reported as an archive.
        let repository = root.join("repository");
        fs::create_dir_all(&repository).expect("create repository");
        fs::write(repository.join("demo-1.2.3.clutch"), "not a zip").expect("write file");
        let error = ClutchRepository::from_clutch(repository.join("demo-1.2.3.clutch"))
            .expect_err("not a zip");
        assert!(
            error.to_string().contains("invalid clutch archive"),
            "{error}"
        );
        fs::remove_dir_all(root).expect("remove temporary resolver directory");
    }

    #[test]
    fn explicit_repositories_and_clutch_info_accept_archives() {
        let root = root();
        archive_repository(&root, "demo-1.2.3.clutch", ARCHIVE_MANIFEST).expect("write archive");
        let archive = root.join("repository/demo-1.2.3.clutch");
        let info = crate::read_clutch_info(&archive).expect("read archive info");
        assert_eq!(info.name, "demo");
        assert_eq!(
            info.version.map(|version| version.to_string()).as_deref(),
            Some("1.2.3")
        );

        let repository = ClutchRepository::new([("demo.other".to_owned(), archive.clone())])
            .expect("index an archive explicitly");
        let resolver = DesktopResolver::with_clutch_repository(&root, None, repository);
        let other = resolver
            .resolve(ModuleRequest::new(None, "demo.other"))
            .expect("resolve from an explicit archive");
        assert_eq!(other.text, "export val other = 1\n");
        fs::remove_dir_all(root).expect("remove temporary resolver directory");
    }

    /// Writes clutch directory `name.clutch` under `root` with `modules`,
    /// each a module name, file, and source, and returns it.
    fn directory_clutch(
        root: &std::path::Path,
        name: &str,
        modules: &[(&str, &str, &str)],
    ) -> std::path::PathBuf {
        use std::fmt::Write as _;
        let clutch = root.join(format!("{name}.clutch"));
        fs::create_dir_all(clutch.join("modules")).expect("create clutch");
        let mut manifest = String::from("[modules]\n");
        for (module, file, source) in modules {
            fs::write(clutch.join("modules").join(file), source).expect("write module");
            writeln!(manifest, "\"{module}\" = {{ source = \"modules/{file}\" }}")
                .expect("write to a string");
        }
        fs::write(clutch.join("clutch.toml"), manifest).expect("write manifest");
        clutch
    }

    #[test]
    fn main_is_private_to_its_clutch() {
        let root = root();
        let app = directory_clutch(
            &root,
            "app",
            &[
                ("main", "main.slug", "export val entry = true\n"),
                ("app.helper", "helper.slug", "export val x = 1\n"),
            ],
        );
        let other = directory_clutch(
            &root,
            "other",
            &[("other.lib", "lib.slug", "export val y = 2\n")],
        );

        // No repository indexes `main`.
        let error = ClutchRepository::new([("main".to_owned(), app.clone())])
            .expect_err("`main` is not indexed");
        assert!(
            error
                .to_string()
                .contains("a repository cannot index `main`"),
            "{error}"
        );

        // A running clutch provides its `main` to itself and the entry only.
        let repository = ClutchRepository::new([("other.lib".to_owned(), other)])
            .expect("index the other clutch")
            .layer(ClutchRepository::from_clutch(&app).expect("index the running clutch"))
            .expect("layer the running clutch");
        let running = ClutchRepository::from_clutch(&app).expect("index the running clutch");
        let resolver = DesktopResolver::with_clutch_repository(&root, None, repository)
            .with_running_clutch(&running);
        let main = resolver
            .resolve(ModuleRequest::new(None, "main"))
            .expect("the entry resolves `main`");
        assert_eq!(main.text, "export val entry = true\n");
        let helper = resolver
            .resolve(ModuleRequest::new(None, "app.helper"))
            .expect("resolve the clutch's helper");
        resolver
            .resolve(ModuleRequest::new(Some(&helper.key), "main"))
            .expect("the clutch's own module imports `main`");
        let lib = resolver
            .resolve(ModuleRequest::new(None, "other.lib"))
            .expect("resolve the other clutch's module");
        let error = resolver
            .resolve(ModuleRequest::new(Some(&lib.key), "main"))
            .expect_err("another clutch cannot import `main`");
        assert!(
            error
                .to_string()
                .contains("`main` is private to the clutch"),
            "{error}"
        );
        fs::remove_dir_all(root).expect("remove temporary resolver directory");
    }

    #[test]
    fn clutches_with_a_main_each_live_together() {
        let root = root();
        // One has nothing but its program, and is still known to be a clutch.
        let alone = directory_clutch(
            &root,
            "alone",
            &[("main", "main.slug", "export val who = \"alone\"\n")],
        );
        let library = directory_clutch(
            &root,
            "library",
            &[
                ("main", "main.slug", "export val who = \"library\"\n"),
                ("library.part", "part.slug", "export val x = 1\n"),
            ],
        );
        let project = root.join("project");
        fs::create_dir_all(&project).expect("create project");
        fs::write(project.join("main.slug"), "export val who = \"project\"\n")
            .expect("write project main");

        let repository = ClutchRepository::from_clutch(&alone)
            .expect("index one")
            .layer(ClutchRepository::from_clutch(&library).expect("index the other"))
            .expect("two clutches with a `main` do not conflict");
        assert_eq!(
            repository.module_names().collect::<Vec<_>>(),
            ["library.part"]
        );
        let resolver = DesktopResolver::with_clutch_repository(&project, None, repository);
        let text = |importer: Option<&ModuleKey>| {
            resolver
                .resolve(ModuleRequest::new(importer, "main"))
                .expect("resolve `main`")
                .text
        };
        // The project's own, and each clutch's from inside it.
        assert_eq!(text(None), "export val who = \"project\"\n");
        let part = resolver
            .resolve(ModuleRequest::new(None, "library.part"))
            .expect("resolve the library's module");
        assert_eq!(text(Some(&part.key)), "export val who = \"library\"\n");
        let inside = ModuleKey::new(alone.join("modules/main.slug").to_string_lossy());
        assert_eq!(text(Some(&inside)), "export val who = \"alone\"\n");
        // A `main` that is listed and cannot be loaded says why, rather
        // than giving way to another file.
        fs::remove_file(library.join("modules/main.slug")).expect("remove `main`");
        let error = resolver
            .resolve(ModuleRequest::new(Some(&part.key), "main"))
            .expect_err("the library's `main` is missing");
        assert!(error.to_string().contains("main.slug"), "{error}");
        fs::remove_dir_all(root).expect("remove temporary resolver directory");
    }
}
