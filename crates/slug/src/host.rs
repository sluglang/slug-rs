//! Construction of the standard Slug host environment shared by executables.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    env, fs, io,
    path::{Path, PathBuf},
    rc::Rc,
};

use slug_desktop_loader::{
    ClutchInfo, ClutchRepository, ClutchRepositoryError, Dependency, DesktopResolver, PROJECT_FILE,
    catalogue::{CATALOGUE_FILE, Catalogue, CatalogueUse},
    clutch::rebase_dependencies,
    read_project_dependencies,
    resolve::DependencyScopes,
    store::{Store, default_root},
};
use slug_frontend::{
    InteractiveCompilation, InteractiveCompilerState, ModuleGraph, ModuleGraphHost, ModuleInstance,
    SourceError,
};
use slug_loader::{ModuleKey, ModuleLoadError, ModuleRequest, ModuleResolver, ModuleSource};
use slug_vm::{
    NativeDescriptorError, NativeFunction, NativeResourceRegistry, Program, Value, Vm,
    VmConfiguration, VmHost, VmHostError, VmModuleDescription, VmModuleExports,
    native_resource_registry,
};

use crate::Configuration;

/// Desktop host policy for entry programs and imported modules.
#[derive(Clone)]
pub struct DesktopLoader {
    state: Rc<DesktopLoaderState>,
}

struct DesktopLoaderState {
    resolver: DesktopResolver,
    graph: ModuleGraph,
    configuration: Configuration,
    native_globals: RefCell<HashMap<String, Value>>,
    native_resources: NativeResourceRegistry,
    module_variables: slug_vm::ModuleVariables,
    warnings: RefCell<Vec<String>>,
    shutdown_errors: RefCell<Vec<String>>,
    /// What the user running slug granted, such as `describe.unexported`.
    permissions: RefCell<HashSet<String>>,
}

impl DesktopLoader {
    /// Creates a desktop host with default configuration and no Clutch repository.
    #[must_use]
    pub fn new(source_root: impl Into<PathBuf>, library_root: Option<PathBuf>) -> Self {
        Self::with_configuration(source_root, library_root, Configuration::default())
    }

    /// Creates a desktop host with the configuration shared by all modules.
    #[must_use]
    pub fn with_configuration(
        source_root: impl Into<PathBuf>,
        library_root: Option<PathBuf>,
        configuration: Configuration,
    ) -> Self {
        Self::with_configuration_and_clutch_repository(
            source_root,
            library_root,
            configuration,
            ClutchRepository::default(),
        )
    }

    /// Creates a desktop host with an explicit Clutch repository.
    #[must_use]
    pub fn with_clutch_repository(
        source_root: impl Into<PathBuf>,
        library_root: Option<PathBuf>,
        clutches: ClutchRepository,
    ) -> Self {
        Self::with_configuration_and_clutch_repository(
            source_root,
            library_root,
            Configuration::default(),
            clutches,
        )
    }

    /// Creates a desktop host with caller-supplied configuration and Clutches.
    #[must_use]
    pub fn with_configuration_and_clutch_repository(
        source_root: impl Into<PathBuf>,
        library_root: Option<PathBuf>,
        configuration: Configuration,
        clutches: ClutchRepository,
    ) -> Self {
        Self::with_resolver(
            DesktopResolver::with_clutch_repository(source_root, library_root, clutches),
            configuration,
        )
    }

    /// Creates a desktop host from explicitly assembled resolution and VM policy.
    #[must_use]
    pub fn with_resolver(resolver: DesktopResolver, configuration: Configuration) -> Self {
        Self {
            state: Rc::new(DesktopLoaderState {
                resolver,
                graph: ModuleGraph::new(),
                configuration,
                native_globals: RefCell::new(HashMap::new()),
                native_resources: native_resource_registry(),
                module_variables: slug_vm::module_variables(),
                warnings: RefCell::new(Vec::new()),
                shutdown_errors: RefCell::new(Vec::new()),
                permissions: RefCell::new(HashSet::new()),
            }),
        }
    }

    /// Reads an entry program by explicit path, module root, or installed library name.
    ///
    /// The library fallback accepts a bare name such as `hello` and reads
    /// `lib/hello.slug`; explicit paths retain their supplied extension.
    ///
    /// # Errors
    ///
    /// Returns the candidate path and its read failure when a matching entry
    /// cannot be read.
    pub fn load_entry(
        path: &str,
        source_root: Option<&Path>,
        library_root: Option<&Path>,
    ) -> Result<(PathBuf, String), (PathBuf, io::Error)> {
        let requested = Path::new(path);
        let mut candidates = vec![requested.to_path_buf()];
        if let Some(source_root) = source_root {
            let candidate = source_root.join(requested);
            if !candidates.contains(&candidate) {
                candidates.push(candidate);
            }
        }
        if let Some(library_root) = library_root {
            let library_entry = if requested.extension().is_some() {
                requested.to_path_buf()
            } else {
                requested.with_extension("slug")
            };
            candidates.push(library_root.join(library_entry));
        }

        for candidate in candidates {
            match fs::read_to_string(&candidate) {
                Ok(source) => return Ok((candidate, source)),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err((candidate, error)),
            }
        }
        Err((
            requested.to_path_buf(),
            io::Error::from(io::ErrorKind::NotFound),
        ))
    }

    /// Resolves the module `name` as an import with no importer would: its
    /// key and source, for running a module as the entry program.
    ///
    /// # Errors
    ///
    /// Returns the loader error when the module cannot be found or read.
    pub fn resolve_module(&self, name: &str) -> Result<ModuleSource, ModuleLoadError> {
        self.state.resolver.resolve(ModuleRequest::new(None, name))
    }

    /// Compiles entry source while resolving imports through this desktop host.
    ///
    /// # Errors
    ///
    /// Returns checked source errors.
    pub fn compile_source(
        &self,
        path: &str,
        source: &str,
    ) -> Result<slug_vm::Program, SourceError> {
        self.state.graph.compile_source(self, path, source)
    }

    /// Compiles entry source and all static imports into a closed artifact.
    ///
    /// # Errors
    ///
    /// Returns checked loader or source errors when a static dependency is unavailable.
    pub fn compile_artifact(
        &self,
        path: &str,
        source: &str,
    ) -> Result<slug_vm::cslug::Artifact, ModuleLoadError> {
        self.state.graph.compile_artifact(self, path, source)
    }

    /// Activates the installed native clutches that provide a compiled
    /// artifact's foreign bindings, and returns those bindings for the host
    /// that runs it. The clutches stay active while this loader lives.
    ///
    /// # Errors
    ///
    /// Returns a checked loader error when a module that declares foreign
    /// bindings is not installed or its native clutch cannot be activated.
    pub fn artifact_foreign_functions(
        &self,
        artifact: &slug_vm::cslug::Artifact,
    ) -> Result<Vec<NativeFunction>, ModuleLoadError> {
        let mut functions = Vec::new();
        for module in &artifact.modules {
            let bindings = module
                .program
                .declarations()
                .iter()
                .filter(|declaration| declaration.foreign)
                .flat_map(|declaration| &declaration.bindings)
                .collect::<Vec<_>>();
            if bindings.is_empty() {
                continue;
            }
            self.state.graph.activate_foreign(self, &module.name)?;
            // A binding the clutch does not provide is reported by the VM
            // when the module is installed.
            functions.extend(
                bindings
                    .into_iter()
                    .filter_map(|name| self.state.resolver.foreign_function(&module.name, name)),
            );
        }
        Ok(functions)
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
    ) -> Result<slug_frontend::CapabilityReport, ModuleLoadError> {
        self.state.graph.capability_report(self, path, source)
    }

    /// Resolves one import without initializing it.
    ///
    /// # Errors
    ///
    /// Returns an error when the requested module cannot be resolved or read.
    pub fn load(
        &self,
        importer: Option<&Path>,
        name: &str,
    ) -> Result<ModuleSource, ModuleLoadError> {
        let importer = importer.map(|path| ModuleKey::new(path.to_string_lossy()));
        self.resolve(ModuleRequest::new(importer.as_ref(), name))
    }

    /// Resolves and compiles one module, caching its program for repeat requests.
    ///
    /// # Errors
    ///
    /// Returns an error when the requested module cannot be resolved, read, or
    /// compiled.
    pub fn compile(&self, importer: Option<&Path>, name: &str) -> Result<Program, ModuleLoadError> {
        let importer = importer.map(|path| ModuleKey::new(path.to_string_lossy()));
        self.state
            .graph
            .compile(self, ModuleRequest::new(importer.as_ref(), name))
    }

    /// Returns the number of compiled modules retained by this host graph.
    #[must_use]
    pub fn cached_module_count(&self) -> usize {
        self.state.graph.cached_module_count()
    }

    /// Initializes one import through this desktop host.
    ///
    /// # Errors
    ///
    /// Returns an error when the requested module cannot be resolved, loaded,
    /// compiled, or initialized.
    pub fn initialize(
        &self,
        importer: Option<&Path>,
        name: &str,
    ) -> Result<ModuleInstance, ModuleLoadError> {
        let importer = importer.map(|path| ModuleKey::new(path.to_string_lossy()));
        self.state
            .graph
            .initialize(self, ModuleRequest::new(importer.as_ref(), name))
    }

    /// Returns the number of initialized modules retained by this host graph.
    #[must_use]
    pub fn initialized_module_count(&self) -> usize {
        self.state.graph.initialized_module_count()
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

    /// Returns and clears warnings accumulated during evaluation.
    #[must_use]
    pub fn take_warnings(&self) -> Vec<String> {
        std::mem::take(&mut *self.state.warnings.borrow_mut())
    }

    fn shutdown(&self) {
        self.state
            .shutdown_errors
            .borrow_mut()
            .extend(self.state.native_resources.finalize_all_for_shutdown());
        self.state.resolver.shutdown();
    }
}

impl ModuleResolver for DesktopLoader {
    fn resolve(&self, request: ModuleRequest<'_>) -> Result<ModuleSource, ModuleLoadError> {
        self.state.resolver.resolve(request)
    }

    fn asset(&self, module: &ModuleKey, name: &str) -> Result<Vec<u8>, String> {
        self.state.resolver.asset(module, name)
    }

    fn builtin_contract(&self) -> Option<ModuleSource> {
        self.state.resolver.builtin_contract()
    }
}

impl ModuleGraphHost for DesktopLoader {
    fn stage_activation(
        &self,
        source: &ModuleSource,
    ) -> Result<Option<Box<dyn slug_loader::ModuleActivationTransaction>>, ModuleLoadError> {
        self.state.resolver.stage_activation(source)
    }

    fn check_foreign_declarations(
        &self,
        source: &ModuleSource,
        module_name: &str,
        declarations: &[slug_loader::ForeignDeclaration],
    ) -> Result<(), ModuleLoadError> {
        self.state
            .resolver
            .check_foreign_declarations(source, module_name, declarations)
    }

    fn builtin_globals(&self) -> HashMap<String, Value> {
        self.state.resolver.builtin_globals()
    }

    fn module_vm(&self, bindings: &[String]) -> Vm {
        let host: slug_vm::Shared<dyn VmHost> = slug_vm::Shared::new(self.clone());
        Vm::with_module_bindings(&host, bindings)
    }
}

impl DesktopLoader {
    /// Grants `permission`, such as [`slug_vm::DESCRIBE_UNEXPORTED`], to the
    /// programs this loader runs. Only the user running slug grants one.
    pub fn grant(&self, permission: &str) {
        // Test modules use their clutch's unexported declarations, so they
        // resolve under the same permission.
        if permission == slug_vm::DESCRIBE_UNEXPORTED {
            self.state.resolver.enable_test_modules();
        }
        self.state
            .permissions
            .borrow_mut()
            .insert(permission.into());
    }
}

impl VmHost for DesktopLoader {
    fn import_initialized(
        &self,
        importer: Option<&str>,
        name: &str,
    ) -> Option<Result<VmModuleExports, VmHostError>> {
        let _running = self.state.resolver.running_import();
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
        let _running = self.state.resolver.running_import();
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
        let _running = self.state.resolver.running_import();
        let importer = importer.map(ModuleKey::new);
        let instance = self
            .state
            .graph
            .initialize(self, ModuleRequest::new(importer.as_ref(), name))
            .map_err(VmHostError::from)?;
        Ok(VmModuleExports {
            exports: instance.live_exports(),
        })
    }

    fn describe_module(
        &self,
        importer: Option<&str>,
        name: &str,
    ) -> Result<VmModuleDescription, VmHostError> {
        let _running = self.state.resolver.running_import();
        let importer = importer.map(ModuleKey::new);
        let instance = self
            .state
            .graph
            .initialize(self, ModuleRequest::new(importer.as_ref(), name))
            .map_err(VmHostError::from)?;
        Ok(instance.description())
    }

    fn check_import_interface(
        &self,
        importer: Option<&str>,
        names: &[String],
        interface: usize,
    ) -> Result<Option<String>, VmHostError> {
        let _running = self.state.resolver.running_import();
        self.state
            .graph
            .check_import_interface(self, importer, names, interface)
    }

    fn permits(&self, permission: &str) -> bool {
        self.state.permissions.borrow().contains(permission)
    }

    fn builtin_globals(&self) -> HashMap<String, Value> {
        ModuleGraphHost::builtin_globals(self)
    }

    fn native_globals(&self) -> HashMap<String, Value> {
        self.state.native_globals.borrow().clone()
    }

    fn foreign_function(&self, module: &str, name: &str) -> Option<NativeFunction> {
        self.state.resolver.foreign_function(module, name)
    }

    fn define_foreign_batch(
        &self,
        functions: Vec<NativeFunction>,
    ) -> Result<(), NativeDescriptorError> {
        self.state.resolver.define_foreign_batch(functions)
    }

    fn define_native_global(&self, name: String, value: Value) {
        self.state.native_globals.borrow_mut().insert(name, value);
    }

    fn native_resources(&self) -> NativeResourceRegistry {
        self.state.native_resources.clone()
    }

    fn module_variables(&self) -> slug_vm::ModuleVariables {
        self.state.module_variables.clone()
    }

    fn configuration(&self) -> &dyn VmConfiguration {
        &self.state.configuration
    }

    fn warn(&self, message: String) {
        self.state.warnings.borrow_mut().push(message);
    }

    fn shutdown(&self) {
        self.shutdown();
    }
}

impl Drop for DesktopLoaderState {
    fn drop(&mut self) {
        self.shutdown_errors
            .get_mut()
            .extend(self.native_resources.finalize_all_for_shutdown());
        self.resolver.shutdown();
    }
}

/// The Slug installation programs import from: `$SLUG_HOME` when it is set,
/// otherwise the directory holding the running executable's `bin/`, when it
/// is laid out as an installation, with `lib/` and `clutch/` or
/// `catalogue.toml`, as a release archive is. A build in a checkout's `target/` has neither, so it
/// keeps needing `$SLUG_HOME`.
#[must_use]
pub fn slug_home() -> Option<PathBuf> {
    if let Some(home) = env::var_os("SLUG_HOME") {
        return Some(PathBuf::from(home));
    }
    let executable = fs::canonicalize(env::current_exe().ok()?).ok()?;
    installed_home(&executable)
}

/// The installation `executable` belongs to, if it is `<home>/bin/<name>`.
fn installed_home(executable: &Path) -> Option<PathBuf> {
    let bin = executable.parent()?;
    if bin.file_name()? != "bin" {
        return None;
    }
    let home = bin.parent()?;
    let clutches = home.join("clutch").is_dir() || home.join(CATALOGUE_FILE).is_file();
    (home.join("lib").is_dir() && clutches).then(|| home.to_path_buf())
}

/// Resolves the bundled library root from the standard host environment.
#[must_use]
pub fn default_library_root(slug_home: Option<&Path>) -> Option<PathBuf> {
    env::var_os("SLUG_FIXTURE_LIBRARY_ROOT")
        .map(PathBuf::from)
        .or_else(|| slug_home.map(|home| home.join("lib")))
}

/// The file whose presence marks a project root.
pub const PROJECT_MARKER: &str = slug_desktop_loader::PROJECT_FILE;

/// Where a program's modules, configuration, assets, and project clutches
/// are.
///
/// In a project, the directory holding `project.toml` is the project root: its
/// `src/` is the module root, and it holds `assets/` and `clutch/`. Outside
/// one, the program's directory is the module root and holds the rest.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProgramLayout {
    module_root: PathBuf,
    project_root: Option<PathBuf>,
}

impl ProgramLayout {
    /// The layout of a program in `directory`: the project of the nearest of
    /// `directory` and its ancestors that holds `project.toml`, or no project,
    /// with `directory` as the module root, when none does. A project root
    /// is canonical.
    #[must_use]
    pub fn discover(directory: &Path) -> Self {
        // A bare file name's parent is the empty path: the current directory.
        let directory = if directory.as_os_str().is_empty() {
            Path::new(".")
        } else {
            directory
        };
        let project_root = fs::canonicalize(directory).ok().and_then(|canonical| {
            canonical
                .ancestors()
                .find(|ancestor| ancestor.join(PROJECT_MARKER).is_file())
                .map(Path::to_path_buf)
        });
        match project_root {
            Some(root) => Self {
                module_root: root.join("src"),
                project_root: Some(root),
            },
            None => Self::module_root(directory),
        }
    }

    /// A host-selected module root, outside any project.
    #[must_use]
    pub fn module_root(root: impl Into<PathBuf>) -> Self {
        Self {
            module_root: root.into(),
            project_root: None,
        }
    }

    /// The directory imports search after the importer's own.
    #[must_use]
    pub fn modules(&self) -> &Path {
        &self.module_root
    }

    /// The project root, or `None` outside a project.
    #[must_use]
    pub fn project(&self) -> Option<&Path> {
        self.project_root.as_deref()
    }

    /// The directory whose `slug.toml` and `clutch/` apply: the project root,
    /// or outside a project the module root.
    #[must_use]
    pub fn configuration_root(&self) -> &Path {
        self.project_root.as_deref().unwrap_or(&self.module_root)
    }
}

/// Builds the default Slug host VM, including module resolution and configuration.
///
/// The caller supplies its program layout and entry-module identity; library
/// and clutch discovery deliberately follow the same environment contract as
/// `slug`.
///
/// # Errors
///
/// Returns an error when the installed or project clutch manifest cannot be
/// loaded, or when both index the same module.
pub fn build_default_host_vm(
    layout: &ProgramLayout,
    slug_home: Option<&Path>,
    program_arguments: &[String],
    entry_module: &str,
) -> Result<(Vm, DesktopLoader), ClutchRepositoryError> {
    let configuration = Configuration::load(
        layout.configuration_root(),
        slug_home,
        env::vars(),
        program_arguments,
        entry_module,
    );
    let home = slug_home.map(|home| home.join("clutch"));
    let mut clutches = home_repository(home.as_deref())?;
    // A project's clutches come before the installed ones of the same name,
    // unless its folder is the installed one, as for a program at
    // `$SLUG_HOME`.
    let project = layout.configuration_root().join("clutch");
    if home.as_deref().and_then(|home| fs::canonicalize(home).ok())
        != fs::canonicalize(&project).ok()
    {
        let own = home_repository(Some(&project))?;
        clutches = own
            .clutch_names()
            .iter()
            .fold(clutches, |installed, name| installed.without_clutch(name))
            .layer(own)?;
    }
    let mut scopes = None;
    if let Some(project) = layout.project() {
        let dependencies = read_project_dependencies(project).map_err(|message| {
            ClutchRepositoryError::Manifest {
                path: project.join(PROJECT_FILE),
                message,
            }
        })?;
        (clutches, scopes) = layer_dependencies(
            clutches,
            &dependencies,
            &project.join(PROJECT_FILE),
            Some(project),
            &BTreeSet::new(),
        )?;
    }
    let mut resolver = DesktopResolver::with_clutch_repository(
        layout.modules().to_path_buf(),
        default_library_root(slug_home),
        clutches,
    );
    if let Some(project) = layout.project() {
        let declared = scopes.as_ref().map(DependencyScopes::declared);
        resolver = resolver
            .with_project_root(project.to_path_buf())
            .warning_of_undeclared(declared.unwrap_or_default());
    }
    if let Some(scopes) = scopes {
        resolver = resolver.with_dependency_scopes(scopes);
    }
    if let Some(home) = slug_home
        && let Some(catalogue) = read_catalogue(home)?
    {
        // A project pins its own; only a script fetches.
        let used = match default_root() {
            Ok(root) if layout.project().is_none() => {
                let store = Store::new(root).with_vendored(crate::deps::vendored(None, Some(home)));
                CatalogueUse::on_demand(catalogue, store, crate::deps::offline())
            }
            _ => CatalogueUse::hints(catalogue),
        };
        resolver = resolver.with_catalogue(used);
    }
    let loader = DesktopLoader::with_resolver(resolver, configuration);
    Ok((Vm::with_host(slug_vm::Shared::new(loader.clone())), loader))
}

/// The catalogue of the installation at `home`, when it has one.
fn read_catalogue(home: &Path) -> Result<Option<Catalogue>, ClutchRepositoryError> {
    Catalogue::read(home).map_err(|message| ClutchRepositoryError::Manifest {
        path: home.join(CATALOGUE_FILE),
        message,
    })
}

/// `clutches` with the closure of `dependencies` layered over it, fetched
/// into the store under `SLUG_ROOT` unless `SLUG_OFFLINE` is set. `source`
/// names the manifest that pins them, for errors.
fn layer_dependencies(
    clutches: ClutchRepository,
    dependencies: &BTreeMap<String, Dependency>,
    source: &Path,
    project: Option<&Path>,
    ignored: &BTreeSet<String>,
) -> Result<(ClutchRepository, Option<DependencyScopes>), ClutchRepositoryError> {
    let manifest = |message| ClutchRepositoryError::Manifest {
        path: source.to_path_buf(),
        message,
    };
    if dependencies.is_empty() {
        return match crate::deps::forks().first() {
            Some(fork) => Err(manifest(format!(
                "--fork {} matches no dependency of this project",
                fork.name
            ))),
            None => Ok((clutches, None)),
        };
    }
    let resolved = crate::deps::resolve_closure(dependencies, project).map_err(manifest)?;
    for forked in resolved.clutches.iter().filter(|c| c.forked_from.is_some()) {
        if let Some(path) = &forked.forked_from {
            eprintln!(
                "slug: using the local fork of `{}` from {} (not hash-verified)",
                forked.name,
                path.display()
            );
        }
    }
    let passed_over = resolved
        .clutches
        .iter()
        .filter(|clutch| ignored.contains(&clutch.name))
        .map(|clutch| format!("`{}`", clutch.name))
        .collect::<Vec<_>>();
    if !passed_over.is_empty() {
        eprintln!(
            "slug: note: packed against the pinned {}, not the source in clutch/",
            passed_over.join(", ")
        );
    }
    // A clutch directory in a `clutch/` folder stands in for a pinned clutch
    // of its name, unless a fork was asked for.
    let folders = clutches.clutch_names();
    let mut installed = clutches;
    let mut pinned = resolved.repository;
    let mut stood_in = Vec::new();
    for dependency in &resolved.clutches {
        if dependency.forked_from.is_some() {
            installed = installed.without_clutch(&dependency.name);
        } else if folders.contains(&dependency.name) {
            pinned = pinned.without_path(&dependency.path);
            stood_in.push(format!("`{}`", dependency.name));
        }
    }
    if !stood_in.is_empty() {
        eprintln!(
            "slug: using clutch/ source in place of the pinned {} (not hash-verified)",
            stood_in.join(", ")
        );
    }
    Ok((installed.layer(pinned)?, Some(resolved.scopes)))
}

/// The clutch directories in the `clutch/` folder `folder`, or none when
/// there is no folder.
fn home_repository(folder: Option<&Path>) -> Result<ClutchRepository, ClutchRepositoryError> {
    match folder {
        Some(folder) if folder.is_dir() => ClutchRepository::from_folder(folder),
        _ => Ok(ClutchRepository::default()),
    }
}

/// Builds the host VM for a program that the clutch at `clutch`, described
/// by `info`, runs, whose module is `entry_module`. The clutch is layered
/// over the installed clutches, in place of any of its name, and imports
/// find only the library and clutches. Configuration comes from the
/// library, the clutch's `slug.toml`, the project of the working directory,
/// the environment, and `program_arguments`.
///
/// # Errors
///
/// Returns an error when the installed repository or the clutch cannot be
/// indexed, or when both provide the same module.
pub fn build_clutch_host_vm(
    clutch: &Path,
    info: &ClutchInfo,
    slug_home: Option<&Path>,
    program_arguments: &[String],
    entry_module: &str,
) -> Result<(Vm, DesktopLoader), ClutchRepositoryError> {
    let installed = home_repository(slug_home.map(|home| home.join("clutch")).as_deref())?;
    clutch_host_vm(
        installed,
        &BTreeSet::new(),
        clutch,
        info,
        slug_home,
        program_arguments,
        entry_module,
    )
}

/// Builds the host VM that checks the archive at `clutch`: as
/// [`build_clutch_host_vm`], but without the installed clutches, so that it
/// imports only what it holds and declares, as it must wherever it is used.
///
/// # Errors
///
/// Returns an error when the archive or a dependency cannot be indexed.
pub fn build_archive_host_vm(
    clutch: &Path,
    info: &ClutchInfo,
    slug_home: Option<&Path>,
    source: &Path,
) -> Result<(Vm, DesktopLoader), ClutchRepositoryError> {
    // Named only to say they were passed over.
    let mut folders = BTreeSet::new();
    for root in [Some(source), slug_home].into_iter().flatten() {
        folders.extend(home_repository(Some(&root.join("clutch")))?.clutch_names());
    }
    let none = ClutchRepository::default();
    clutch_host_vm(none, &folders, clutch, info, slug_home, &[], "")
}

fn clutch_host_vm(
    installed: ClutchRepository,
    ignored: &BTreeSet<String>,
    clutch: &Path,
    info: &ClutchInfo,
    slug_home: Option<&Path>,
    program_arguments: &[String],
    entry_module: &str,
) -> Result<(Vm, DesktopLoader), ClutchRepositoryError> {
    let working = ProgramLayout::discover(Path::new("."));
    let configuration = Configuration::load_for_clutch(
        info.configuration.as_deref(),
        Some(working.configuration_root()),
        slug_home,
        env::vars(),
        program_arguments,
        entry_module,
    );
    // The clutch runs in place of an installed clutch of its name, if any.
    let clutches = installed
        .without_clutch(&info.name)
        .layer(ClutchRepository::from_clutch(clutch)?)?;
    // A clutch directory's relative pins start at it; an archive has no
    // directory to start from.
    let mut dependencies = info.dependencies.clone();
    if let Ok(root) = fs::canonicalize(clutch)
        && root.is_dir()
    {
        rebase_dependencies(&mut dependencies, &root);
    }
    let (clutches, scopes) = layer_dependencies(clutches, &dependencies, clutch, None, ignored)?;
    let mut resolver =
        DesktopResolver::with_clutch_repository(".", default_library_root(slug_home), clutches)
            .without_project_modules();
    if let Some(scopes) = scopes {
        resolver = resolver.with_dependency_scopes(scopes);
    }
    // A clutch pins what it imports; the catalogue only says what it could.
    if let Some(home) = slug_home
        && let Some(catalogue) = read_catalogue(home)?
    {
        resolver = resolver.with_catalogue(CatalogueUse::hints(catalogue));
    }
    let loader = DesktopLoader::with_resolver(resolver, configuration);
    Ok((Vm::with_host(slug_vm::Shared::new(loader.clone())), loader))
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use super::installed_home;

    fn scratch(name: &str) -> std::path::PathBuf {
        let root =
            std::env::temp_dir().join(format!("slug-installed-home-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("bin")).unwrap();
        root
    }

    #[test]
    fn a_catalogue_is_enough_to_mark_an_installation() {
        let root = scratch("catalogue-only");
        fs::create_dir_all(root.join("lib")).unwrap();
        assert_eq!(installed_home(&root.join("bin/slug")), None);
        fs::write(root.join("catalogue.toml"), "").unwrap();
        assert_eq!(installed_home(&root.join("bin/slug")), Some(root.clone()));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_executable_in_an_installation_finds_its_home() {
        let root = scratch("laid-out");
        fs::create_dir_all(root.join("lib")).unwrap();
        fs::create_dir_all(root.join("clutch")).unwrap();
        assert_eq!(installed_home(&root.join("bin/slug")), Some(root.clone()));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_executable_outside_an_installation_has_no_home() {
        let root = scratch("bare");
        assert_eq!(installed_home(&root.join("bin/slug")), None);
        fs::create_dir_all(root.join("lib")).unwrap();
        assert_eq!(
            installed_home(&root.join("bin/slug")),
            None,
            "needs clutch/ or catalogue.toml"
        );
        assert_eq!(installed_home(Path::new("target/debug/slug")), None);
        fs::remove_dir_all(root).unwrap();
    }
}
