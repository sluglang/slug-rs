mod archive;
mod root;

#[doc(hidden)]
pub use archive::write_archive;
pub(crate) use root::ClutchRoot;
use slug_native_manifest::{NativeManifest, is_address};
use slug_vm::{NativeDescriptorError, NativeFunction};

use crate::store::{Store, default_root};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt, fs,
    path::{Component, Path, PathBuf},
    rc::Rc,
};

/// An explicit host-owned mapping from module names to exploded clutch roots.
///
/// Hosts may construct this mapping directly or load it from a local clutch
/// repository manifest.
/// A clutch root and the path of one of its test files within it.
type TestFile = (ClutchRoot, String);

#[derive(Clone, Default)]
pub struct ClutchRepository {
    providers: HashMap<String, ClutchRoot>,
    /// The clutches that have a `main`, which is each one's own and so is
    /// not indexed by name.
    mains: Vec<ClutchRoot>,
    /// Each indexed clutch's test files, by import name: the clutch root and
    /// the file's path in it, which is read only when the module resolves.
    tests: HashMap<String, TestFile>,
    plugin_initializers: HashMap<String, ClutchPluginInitializer>,
}

impl fmt::Debug for ClutchRepository {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ClutchRepository")
            .field("providers", &self.providers)
            .field("mains", &self.mains)
            .field("tests", &self.tests)
            .field("plugin_initializer_count", &self.plugin_initializers.len())
            .finish()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClutchRepositoryError {
    InvalidModuleName(String),
    DuplicateProvider {
        name: String,
    },
    /// Two combined repositories both index `name`.
    LayerConflict {
        name: String,
        first: PathBuf,
        second: PathBuf,
    },
    DuplicatePlugin {
        entry: String,
    },
    Read {
        path: PathBuf,
        message: String,
    },
    Manifest {
        path: PathBuf,
        message: String,
    },
}

impl fmt::Display for ClutchRepositoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidModuleName(name) => write!(f, "invalid module name `{name}`"),
            Self::DuplicateProvider { name } => {
                write!(f, "module `{name}` has more than one clutch provider")
            }
            Self::LayerConflict {
                name,
                first,
                second,
            } => write!(
                f,
                "module `{name}` is provided by both {} and {}",
                first.display(),
                second.display()
            ),
            Self::DuplicatePlugin { entry } => {
                write!(f, "clutch plugin entry `{entry}` is already defined")
            }
            Self::Read { path, message } => {
                write!(
                    f,
                    "cannot read clutch repository {}: {message}",
                    path.display()
                )
            }
            Self::Manifest { path, message } => {
                write!(f, "invalid clutch manifest {}: {message}", path.display())
            }
        }
    }
}

impl std::error::Error for ClutchRepositoryError {}

impl ClutchRepository {
    /// Creates an explicit repository index without inspecting clutch contents.
    ///
    /// # Errors
    ///
    /// Returns an error when a module name is invalid or appears more than once.
    pub fn new(
        providers: impl IntoIterator<Item = (String, PathBuf)>,
    ) -> Result<Self, ClutchRepositoryError> {
        let mut indexed = HashMap::new();
        for (name, path) in providers {
            if !valid_module_name(&name) {
                return Err(ClutchRepositoryError::InvalidModuleName(name));
            }
            if name == PRIVATE_MAIN {
                return Err(ClutchRepositoryError::Manifest {
                    path,
                    message: PRIVATE_MAIN_MESSAGE.into(),
                });
            }
            let root = ClutchRoot::open(&path).map_err(|message| ClutchRepositoryError::Read {
                path: path.clone(),
                message,
            })?;
            if indexed.insert(name.clone(), root).is_some() {
                return Err(ClutchRepositoryError::DuplicateProvider { name });
            }
        }
        Ok(Self {
            providers: indexed,
            ..Self::default()
        })
    }

    /// Indexes every clutch directory, named `<name>.clutch` and holding a
    /// `clutch.toml`, in the folder at `root`. Archives there are a cache,
    /// found by hash, and are not indexed.
    ///
    /// # Errors
    ///
    /// Returns an error when the folder or a clutch in it cannot be read or
    /// is invalid, or two provide one module.
    pub fn from_folder(root: impl AsRef<Path>) -> Result<Self, ClutchRepositoryError> {
        let root = root.as_ref();
        let read = |error: std::io::Error| ClutchRepositoryError::Read {
            path: root.into(),
            message: error.to_string(),
        };
        let mut directories = Vec::new();
        for entry in fs::read_dir(root).map_err(read)? {
            let path = entry.map_err(read)?.path();
            if path
                .extension()
                .is_some_and(|extension| extension == "clutch")
                && path.join("clutch.toml").is_file()
            {
                directories.push(path);
            }
        }
        directories.sort();
        directories
            .into_iter()
            .try_fold(Self::default(), |repository, path| {
                repository.layer(Self::from_clutch(path)?)
            })
    }

    /// Combines this repository with `other`, such as a project's over the
    /// installed one. Each module and test module still has one provider.
    ///
    /// # Errors
    ///
    /// Returns an error naming both providers when the two repositories index
    /// the same module or test-module name, or define the same plugin entry.
    pub fn layer(mut self, other: Self) -> Result<Self, ClutchRepositoryError> {
        for name in other.providers.keys().chain(other.tests.keys()) {
            if let Some(first) = self.origin(name) {
                return Err(ClutchRepositoryError::LayerConflict {
                    name: name.clone(),
                    first,
                    second: other.origin(name).expect("an indexed name has an origin"),
                });
            }
        }
        if let Some(entry) = other
            .plugin_initializers
            .keys()
            .find(|entry| self.plugin_initializers.contains_key(*entry))
        {
            return Err(ClutchRepositoryError::DuplicatePlugin {
                entry: entry.clone(),
            });
        }
        self.providers.extend(other.providers);
        self.mains.extend(other.mains);
        self.tests.extend(other.tests);
        self.plugin_initializers.extend(other.plugin_initializers);
        Ok(self)
    }

    /// Indexes every module and test file of the one clutch at `path`, a
    /// directory or an archive, under the checks a repository applies.
    ///
    /// # Errors
    ///
    /// Returns an error when the clutch cannot be read, its manifest is
    /// invalid, or it fails a check of its identity.
    pub fn from_clutch(path: impl AsRef<Path>) -> Result<Self, ClutchRepositoryError> {
        let path = path.as_ref();
        let read = |message| ClutchRepositoryError::Read {
            path: path.to_path_buf(),
            message,
        };
        let canonical = fs::canonicalize(path).map_err(|error| read(error.to_string()))?;
        let clutch = ClutchRoot::open(&canonical).map_err(read)?;
        let manifest_path = clutch.manifest_location();
        let invalid = |message| ClutchRepositoryError::Manifest {
            path: manifest_path.clone(),
            message,
        };
        let source = clutch
            .read_manifest()
            .map_err(|error| ClutchRepositoryError::Read {
                path: manifest_path.clone(),
                message: error.to_string(),
            })?;
        let manifest = parse_manifest(&source).map_err(invalid)?;
        let name = clutch_name(&clutch, &manifest).map_err(invalid)?;
        let tests = test_modules(&clutch, &name, &manifest.tests)
            .map_err(invalid)?
            .into_iter()
            .collect::<HashMap<_, _>>();
        let mut providers = manifest
            .modules
            .into_keys()
            .map(|module| (module, clutch.clone()))
            .collect::<HashMap<_, _>>();
        let mains = providers.remove(PRIVATE_MAIN).into_iter().collect();
        if let Some(name) = tests.keys().find(|test| providers.contains_key(*test)) {
            return Err(ClutchRepositoryError::DuplicateProvider { name: name.clone() });
        }
        Ok(Self {
            providers,
            mains,
            tests,
            plugin_initializers: HashMap::new(),
        })
    }

    /// This repository without the clutch named `name`: none of its
    /// modules or test modules, as when a clutch of that name runs in its
    /// place.
    #[must_use]
    pub fn without_clutch(mut self, name: &str) -> Self {
        let named = |root: &ClutchRoot| root.clutch_name().as_deref() == Some(name);
        self.providers.retain(|_, root| !named(root));
        self.mains.retain(|root| !named(root));
        self.tests.retain(|_, (root, _)| !named(root));
        self
    }

    /// The clutch that provides the module or test module `name`.
    fn origin(&self, name: &str) -> Option<PathBuf> {
        let clutch = self
            .providers
            .get(name)
            .or_else(|| self.tests.get(name).map(|(root, _)| root))?;
        Some(clutch.path().to_path_buf())
    }

    /// Registers one host-provided initializer for a manifest plugin entry.
    ///
    /// The entry is an opaque host configuration key. It is never interpreted
    /// as a native-library path by the clutch loader.
    ///
    /// # Errors
    ///
    /// Returns an error when the entry is empty or already configured.
    pub fn define_plugin(
        &mut self,
        entry: impl Into<String>,
        initializer: impl Fn(&mut ClutchPluginRegistrar) -> Result<(), NativeDescriptorError> + 'static,
    ) -> Result<(), ClutchRepositoryError> {
        let entry = entry.into();
        if entry.trim().is_empty() || self.plugin_initializers.contains_key(&entry) {
            return Err(ClutchRepositoryError::DuplicatePlugin { entry });
        }
        self.plugin_initializers.insert(entry, Rc::new(initializer));
        Ok(())
    }

    pub(crate) fn provider(&self, name: &str) -> Option<&ClutchRoot> {
        self.providers.get(name)
    }

    /// The root of the indexed clutch whose directory holds `path`, such as
    /// a module's source file, a test file, or a program in the clutch.
    #[must_use]
    pub fn clutch_containing(&self, path: &Path) -> Option<PathBuf> {
        self.root_containing(path)
            .and_then(|root| fs::canonicalize(root.path()).ok())
    }

    /// The indexed clutch whose files include `path`.
    pub(crate) fn root_containing(&self, path: &Path) -> Option<&ClutchRoot> {
        if path.to_str().is_some_and(ClutchRoot::is_archive_location) {
            return self.roots().find(|root| root.contains(path));
        }
        // An entry program's source need not be a file, but its directory is.
        let path = fs::canonicalize(path).ok().or_else(|| {
            let parent = match path.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => parent,
                _ => Path::new("."),
            };
            Some(fs::canonicalize(parent).ok()?.join(path.file_name()?))
        })?;
        self.roots().find(|root| root.contains(&path))
    }

    /// Every indexed clutch, one with only a `main` among them.
    fn roots(&self) -> impl Iterator<Item = &ClutchRoot> {
        self.providers.values().chain(&self.mains)
    }

    /// The first clutch indexed that has a `main`.
    pub(crate) fn main_root(&self) -> Option<&ClutchRoot> {
        self.mains.first()
    }

    /// Whether the clutch at `root` has a `main`.
    pub(crate) fn owns_main(&self, root: &ClutchRoot) -> bool {
        self.mains.iter().any(|main| main.path() == root.path())
    }

    /// Whether a clutch here has a `main`, which [`Self::module_names`]
    /// leaves out.
    #[must_use]
    pub fn has_main(&self) -> bool {
        !self.mains.is_empty()
    }

    /// The names of every module a clutch in this repository provides to
    /// others: a clutch's `main` is not one.
    pub fn module_names(&self) -> impl Iterator<Item = &str> {
        self.providers.keys().map(String::as_str)
    }

    /// The clutch and location of the test module an indexed clutch
    /// declares under `name`, or `None` when no indexed clutch declares one.
    /// The inner error reports a declared file that escapes its clutch or
    /// cannot be accessed.
    pub(crate) fn test_module(&self, name: &str) -> Option<Result<(&ClutchRoot, String), String>> {
        let (root, file) = self.tests.get(name)?;
        Some(
            root.locate_source(file)
                .map(|location| (root, location))
                .map_err(|message| message.replace("module source", "test file")),
        )
    }

    #[must_use]
    #[doc(hidden)]
    pub fn plugin(&self, entry: &str) -> Option<ClutchPluginInitializer> {
        self.plugin_initializers.get(entry).cloned()
    }
}

/// The module each clutch may have for itself alone: it is not indexed by
/// name, its own clutch's modules import it, and it is the entry when that
/// clutch runs.
pub(crate) const PRIVATE_MAIN: &str = "main";

const PRIVATE_MAIN_MESSAGE: &str =
    "a repository cannot index `main`: it is private to its clutch, whose own modules import it";

/// Initializes one manifest-selected plugin within one clutch-owned scope.
pub type ClutchPluginInitializer =
    Rc<dyn Fn(&mut ClutchPluginRegistrar) -> Result<(), NativeDescriptorError>>;

/// A clutch-bound, staged registrar exposed to experimental Rust clutch plugins.
pub struct ClutchPluginRegistrar {
    module_names: HashSet<String>,
    primary_module_name: String,
    functions: Vec<NativeFunction>,
    cleanup: Option<Box<dyn FnOnce() -> Result<(), String>>>,
}

impl ClutchPluginRegistrar {
    #[doc(hidden)]
    pub fn new(module_names: impl IntoIterator<Item = String>) -> Self {
        let module_names = module_names.into_iter().collect::<HashSet<_>>();
        let primary_module_name = module_names
            .iter()
            .next()
            .cloned()
            .expect("clutch plugin registrar requires at least one module");
        Self {
            module_names,
            primary_module_name,
            functions: Vec::new(),
            cleanup: None,
        }
    }

    /// Returns whether this clutch owns a module identity.
    #[must_use]
    pub fn serves_module(&self, module_name: &str) -> bool {
        self.module_names.contains(module_name)
    }

    /// Returns this registrar's primary module for legacy single-module host plugins.
    #[must_use]
    pub fn module_name(&self) -> &str {
        &self.primary_module_name
    }

    /// Stages a module-qualified foreign function for publication.
    ///
    /// # Errors
    ///
    /// Returns an error when the function belongs to another module or
    /// duplicates an already staged function name.
    pub fn define_foreign(
        &mut self,
        function: NativeFunction,
    ) -> Result<(), NativeDescriptorError> {
        if !self.serves_module(function.module_name()) {
            return Err(NativeDescriptorError::new(format!(
                "clutch plugin cannot register foreign function `{}` outside its modules",
                function.qualified_name()
            )));
        }
        if self.functions.iter().any(|existing| {
            existing.module_name() == function.module_name() && existing.name() == function.name()
        }) {
            return Err(NativeDescriptorError::new(format!(
                "clutch plugin foreign function `{}.{}` is already staged",
                function.module_name(),
                function.name()
            )));
        }
        self.functions.push(function);
        Ok(())
    }

    /// Sets the one cleanup hook run when a staged plugin fails or its loader drops.
    ///
    /// # Errors
    ///
    /// Returns an error when a cleanup hook is already registered.
    pub fn set_cleanup(&mut self, cleanup: fn()) -> Result<(), NativeDescriptorError> {
        self.set_cleanup_operation(move || {
            cleanup();
            Ok(())
        })
    }

    /// Sets an owned one-shot cleanup operation for this plugin.
    ///
    /// The operation runs once on rollback or shutdown. Its failure is
    /// recorded without preventing other plugins from being finalized.
    ///
    /// # Errors
    ///
    /// Returns an error when a cleanup operation has already been registered.
    pub fn set_cleanup_operation(
        &mut self,
        cleanup: impl FnOnce() -> Result<(), String> + 'static,
    ) -> Result<(), NativeDescriptorError> {
        if self.cleanup.replace(Box::new(cleanup)).is_some() {
            return Err(NativeDescriptorError::new(
                "clutch plugin cleanup hook is already registered",
            ));
        }
        Ok(())
    }

    #[doc(hidden)]
    #[must_use]
    pub fn finish(self) -> StagedClutchPlugin {
        StagedClutchPlugin {
            functions: self.functions,
            cleanup: self.cleanup,
        }
    }
}

#[doc(hidden)]
pub struct StagedClutchPlugin {
    pub functions: Vec<NativeFunction>,
    cleanup: Option<Box<dyn FnOnce() -> Result<(), String>>>,
}

impl fmt::Debug for StagedClutchPlugin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("StagedClutchPlugin")
            .field("functions", &self.functions)
            .field("has_cleanup", &self.cleanup.is_some())
            .finish()
    }
}

impl StagedClutchPlugin {
    #[doc(hidden)]
    pub fn cleanup(&mut self) -> Result<(), String> {
        if let Some(cleanup) = self.cleanup.take() {
            cleanup()
        } else {
            Ok(())
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ClutchModule {
    pub root: PathBuf,
    /// The module's key and diagnostic name.
    pub location: String,
    pub plugin_entry: Option<String>,
    pub native_plugin: Option<NativeClutchPlugin>,
    pub host_plugin_module_names: Vec<String>,
    pub module_names: Vec<String>,
}

#[derive(Clone, Debug)]
#[doc(hidden)]
pub struct NativeClutchPlugin {
    /// The host's library, or why there is none. It is reported only when
    /// the library is activated, so a clutch can be read and compiled, as
    /// `slug pack` does, on a platform it has no library for.
    pub library: Result<PathBuf, String>,
    /// The clutch's typed bindings, called through a generated shim.
    pub manifest: Rc<NativeManifest>,
}

pub(crate) fn load_module(clutch: &ClutchRoot, name: &str) -> Result<ClutchModule, String> {
    let root = clutch.path();
    if root.extension().and_then(|extension| extension.to_str()) != Some("clutch") {
        return Err("clutch root must end in `.clutch`".into());
    }
    let root = match clutch {
        ClutchRoot::Directory(root) => {
            let root = fs::canonicalize(root).map_err(|error| {
                format!("cannot access clutch root {}: {error}", root.display())
            })?;
            if !root.is_dir() {
                return Err(format!("clutch root {} is not a directory", root.display()));
            }
            root
        }
        ClutchRoot::Archive(archive) => archive.path().to_path_buf(),
    };
    let manifest = clutch.read_manifest().map_err(|error| {
        format!(
            "cannot read {}: {error}",
            clutch.manifest_location().display()
        )
    })?;
    let manifest = parse_manifest(&manifest)?;
    clutch_name(clutch, &manifest)?;
    let module = manifest
        .modules
        .get(name)
        .ok_or_else(|| format!("clutch does not provide indexed module `{name}`"))?;
    let location = clutch.locate_source(&module.source)?;
    let native_plugin = manifest.native.as_ref().map(|native| NativeClutchPlugin {
        library: native_library(clutch, &root, native),
        manifest: native.manifest.clone(),
    });
    let host_plugin_module_names = module.plugin_entry.as_ref().map_or_else(Vec::new, |entry| {
        manifest
            .modules
            .iter()
            .filter(|(_, module)| module.plugin_entry.as_ref() == Some(entry))
            .map(|(name, _)| name.clone())
            .collect()
    });
    Ok(ClutchModule {
        root,
        location,
        plugin_entry: module.plugin_entry.clone(),
        native_plugin,
        host_plugin_module_names,
        module_names: manifest.modules.into_keys().collect(),
    })
}

#[derive(Debug)]
struct ClutchManifest {
    modules: HashMap<String, ClutchModuleEntry>,
    native: Option<NativeClutch>,
    /// The clutch's test files, relative to its root, from `[tests] files`.
    tests: Vec<String>,
    /// `name`, which must match the directory name when present.
    name: Option<String>,
    version: Option<ClutchVersion>,
    requires_slug: Option<ClutchVersion>,
    /// The Slug that packed the archive, written by `slug pack`.
    packed_with: Option<ClutchVersion>,
    /// `[programs]`: each program name and the module it runs.
    programs: BTreeMap<String, String>,
    default_program: Option<String>,
    /// `[dependencies]`: each label and the clutch it declares.
    dependencies: BTreeMap<String, Declared>,
}

/// One `[dependencies]` entry: where to fetch a clutch and the hash that
/// is its identity. The table key is only a label for people.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Dependency {
    /// Where the archive is retrieved from; never compared.
    pub url: String,
    /// The archive's SHA-256, 64 lowercase hex digits.
    pub sha256: String,
}

/// What a `[dependencies]` entry declares.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Declared {
    /// An archive, pinned by its hash.
    Pinned(Dependency),
    /// An entry with no keys: the clutch directory `<label>.clutch` in a
    /// `clutch/` folder. It has no hash, so nothing that declares one packs.
    Local,
}

impl Declared {
    /// The pinned archive, unless this is a local directory.
    #[must_use]
    pub fn pinned(&self) -> Option<&Dependency> {
        match self {
            Self::Pinned(dependency) => Some(dependency),
            Self::Local => None,
        }
    }

    /// What identifies the clutch declared as `label`: its hash, or for a
    /// local one, which has none, its name.
    #[must_use]
    pub fn id(&self, label: &str) -> String {
        match self {
            Self::Pinned(dependency) => dependency.sha256.clone(),
            Self::Local => format!("local:{label}"),
        }
    }
}

pub(crate) fn parse_dependencies(
    value: &toml::Value,
) -> Result<BTreeMap<String, Declared>, String> {
    let table = value
        .as_table()
        .ok_or_else(|| "`dependencies` must be a table".to_string())?;
    let mut dependencies = BTreeMap::new();
    for (label, entry) in table {
        let context = format!("dependency `{label}`");
        check_label(label)?;
        let entry = entry
            .as_table()
            .ok_or_else(|| format!("{context} must be a table with `url` and `sha256`"))?;
        if entry.is_empty() {
            dependencies.insert(label.clone(), Declared::Local);
            continue;
        }
        require_keys(entry, &["url", "sha256"], &context)?;
        let url = string(entry, "url", &context)?;
        if !is_address(url) {
            return Err(format!(
                "`url` in {context} must be a path, or a URL with no spaces; \
                 a `file:` URL takes an absolute path"
            ));
        }
        let sha256 = string(entry, "sha256", &context)?;
        if sha256.len() != 64
            || !sha256
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(format!(
                "`sha256` in {context} must be 64 lowercase hexadecimal digits"
            ));
        }
        dependencies.insert(
            label.clone(),
            Declared::Pinned(Dependency {
                url: url.to_owned(),
                sha256: sha256.to_owned(),
            }),
        );
    }
    Ok(dependencies)
}

/// Checks that `label` can name a dependency.
///
/// # Errors
///
/// Returns a message when it is empty or holds any other character than
/// ASCII letters, digits, `_`, `-`, and `.`.
pub fn check_label(label: &str) -> Result<(), String> {
    if label.is_empty()
        || !label
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-.".contains(c))
    {
        return Err(format!(
            "invalid dependency label `{label}`: use letters, digits, `_`, `-`, and `.`"
        ));
    }
    Ok(())
}

/// Checks the `[dependencies]` of `text`, a `project.toml`, as running the
/// project would read them.
///
/// # Errors
///
/// Returns a message when it is not TOML or a dependency is malformed.
pub fn check_project_dependencies(text: &str) -> Result<(), String> {
    let table = text
        .parse::<toml::Table>()
        .map_err(|error| format!("invalid TOML: {error}"))?;
    table
        .get("dependencies")
        .map_or(Ok(()), |value| parse_dependencies(value).map(drop))
}

/// Whether `url` is a filesystem path that means different files from
/// different places.
#[doc(hidden)]
#[must_use]
pub fn is_relative_path(url: &str) -> bool {
    !url.contains("://") && Path::new(url).is_relative()
}

/// Makes each relative path of `dependencies` start from `base`, the
/// directory of the manifest that pins them, rather than from wherever
/// Slug was run.
#[doc(hidden)]
pub fn rebase_dependencies(dependencies: &mut BTreeMap<String, Declared>, base: &Path) {
    for declared in dependencies.values_mut() {
        let Declared::Pinned(dependency) = declared else {
            continue;
        };
        if !is_relative_path(&dependency.url) {
            continue;
        }
        let path = Path::new(&dependency.url);
        // By component: a canonical Windows base takes no `/` or `..`.
        let mut rebased = base.to_path_buf();
        for part in path.components() {
            match part {
                Component::CurDir => {}
                Component::ParentDir => {
                    rebased.pop();
                }
                other => rebased.push(other),
            }
        }
        dependency.url = rebased.display().to_string();
    }
}

/// A clutch's `version`, or the Slug version its `requires-slug` names:
/// `MAJOR.MINOR.PATCH`, without pre-release or build suffixes.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct ClutchVersion {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl ClutchVersion {
    /// Parses `MAJOR.MINOR.PATCH`, or also `MAJOR.MINOR` (patch 0) when
    /// `allow_short`: decimal numbers without leading zeros.
    fn parse(text: &str, allow_short: bool) -> Option<Self> {
        let parts = text
            .split('.')
            .map(|part| {
                let canonical = !part.is_empty()
                    && part.bytes().all(|byte| byte.is_ascii_digit())
                    && (part == "0" || !part.starts_with('0'));
                canonical.then(|| part.parse::<u64>().ok()).flatten()
            })
            .collect::<Option<Vec<_>>>()?;
        match parts[..] {
            [major, minor, patch] => Some(Self {
                major,
                minor,
                patch,
            }),
            [major, minor] if allow_short => Some(Self {
                major,
                minor,
                patch: 0,
            }),
            _ => None,
        }
    }

    /// The version of Slug this loader belongs to. A pre-release or build
    /// suffix, as in `0.7.0-rc.1`, is dropped, so it counts as `0.7.0`.
    #[must_use]
    pub fn slug() -> Self {
        let version = env!("CARGO_PKG_VERSION");
        let release = version.split(['-', '+']).next().unwrap_or(version);
        Self::parse(release, false).expect("the workspace version is MAJOR.MINOR.PATCH")
    }
}

impl fmt::Display for ClutchVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// What a clutch says about itself in `clutch.toml`: its identity and the
/// programs it can run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClutchInfo {
    /// `name`, or the directory name without `.clutch`.
    pub name: String,
    pub version: Option<ClutchVersion>,
    pub requires_slug: Option<ClutchVersion>,
    /// The version of Slug that packed the archive; none for a directory.
    pub packed_with: Option<ClutchVersion>,
    /// Each program name and the module identity it runs.
    pub programs: BTreeMap<String, String>,
    /// The program that runs when none is named: `default-program`, or the
    /// only program.
    pub default_program: Option<String>,
    /// The text of the `slug.toml` at the clutch's root, if it has one.
    pub configuration: Option<String>,
    /// `[dependencies]`: each label and the clutch it pins.
    pub dependencies: BTreeMap<String, Declared>,
    /// The platforms it has libraries for, if it has native code.
    pub native: Option<NativeInfo>,
}

/// A clutch directory packed as an archive by [`pack_clutch`].
#[derive(Clone, Debug)]
pub struct PackedClutch {
    /// What the archive must be named: `<name>-<version>.clutch`.
    pub file_name: String,
    /// The archive.
    pub bytes: Vec<u8>,
    /// What the clutch says about itself, its programs among it.
    pub info: ClutchInfo,
}

/// The `#!` line a packed clutch with programs starts with, so that it runs
/// as `./app.clutch` where `slug` is on the path.
pub const PACKED_PROGRAM_PREFIX: &[u8] = b"#!/usr/bin/env slug\n";

/// Packs the clutch directory at `directory` as an archive: its manifest,
/// each module source and test file, its root `slug.toml`, and every file
/// in `assets/`, in name order, so the same files always pack to the same
/// bytes. A clutch with programs starts with [`PACKED_PROGRAM_PREFIX`].
///
/// # Errors
///
/// Returns a message when the directory is not a valid clutch, has no
/// `name` or `version`, embeds a library that is not built, or holds a file that breaks an
/// archive rule.
pub fn pack_clutch(directory: &Path) -> Result<PackedClutch, String> {
    let packed = pack(directory, Libraries::All)?;
    if let Some((label, _)) = packed
        .info
        .dependencies
        .iter()
        .find(|(_, declared)| declared.pinned().is_none())
    {
        return Err(format!(
            "cannot pack: dependency `{label}` has no `url` or `sha256`; \
             an archive can only depend on published clutches"
        ));
    }
    Ok(packed)
}

/// Which of the libraries a native manifest embeds an archive must hold.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Libraries {
    /// Every one, as a published archive must.
    All,
    /// This platform's, and whichever others have been built.
    Host,
}

/// [`pack_clutch`] for a fork, which is run here and not published, so it
/// may declare a dependency by name, and needs no other platform's library.
pub(crate) fn pack_fork(directory: &Path) -> Result<PackedClutch, String> {
    pack(directory, Libraries::Host)
}

/// Packs the clutch directory or project at `directory`.
fn pack(directory: &Path, libraries: Libraries) -> Result<PackedClutch, String> {
    if !directory.is_dir() {
        return Err(format!(
            "{} is not a clutch directory or a project",
            directory.display()
        ));
    }
    let root = fs::canonicalize(directory)
        .map_err(|error| format!("cannot access {}: {error}", directory.display()))?;
    if root.extension().and_then(|extension| extension.to_str()) == Some("clutch") {
        pack_directory(&root, libraries)
    } else {
        pack_project(&root, libraries)
    }
}

/// Packs the clutch directory at `root`, canonical.
fn pack_directory(root: &Path, libraries: Libraries) -> Result<PackedClutch, String> {
    let clutch = ClutchRoot::Directory(root.to_path_buf());
    let info = read_clutch_info(root)?;
    let source = clutch.read_manifest().map_err(|error| error.to_string())?;
    let manifest = parse_manifest(&source)?;
    check_packable(&manifest, "clutch.toml")?;
    let mut files = BTreeMap::new();
    files.insert("clutch.toml".to_owned(), source.into_bytes());
    let sources = manifest
        .modules
        .values()
        .map(|module| &module.source)
        .chain(&manifest.tests);
    for relative in sources {
        let location = clutch
            .locate_source(relative)
            .map_err(|message| message.replace("module source", "source"))?;
        let contents =
            fs::read(&location).map_err(|error| format!("cannot read {location}: {error}"))?;
        files.insert(relative.replace('\\', "/"), contents);
    }
    if let Some(native) = &manifest.native {
        pack_native(&clutch, root, native, libraries, &mut files)?;
    }
    finish_pack(root, info, manifest.modules.is_empty(), files)
}

/// Adds a native clutch's headers and sources, so it can be read where it is
/// installed, and the libraries it embeds that `wanted` asks for.
fn pack_native(
    clutch: &ClutchRoot,
    root: &Path,
    native: &NativeClutch,
    wanted: Libraries,
    files: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), String> {
    let manifest = &native.manifest;
    // What `link_args` names is built when the library is staged, so it stays
    // out: it is not a source.
    let sources = manifest.headers.iter().chain(&manifest.sources);
    let host = current_platform().ok();
    let libraries = native
        .libraries
        .iter()
        .filter(|(platform, library)| {
            wanted == Libraries::All
                || Some(platform.as_str()) == host
                || root.join(library).exists()
        })
        .map(|(_, library)| library);
    for (what, relative) in sources
        .map(|path| ("native source", path))
        .chain(libraries.map(|path| ("native library", path)))
    {
        let location = file_path(root, relative, what).map_err(|message| {
            if what == "native library" {
                format!(
                    "{message}; build the libraries `{0}` embeds before packing, with \
                     `slug stage {0}` on each platform",
                    clutch.path().display()
                )
            } else {
                message
            }
        })?;
        let contents = fs::read(&location)
            .map_err(|error| format!("cannot read {}: {error}", location.display()))?;
        files.insert(relative.replace('\\', "/"), contents);
    }
    Ok(())
}

/// The file whose presence marks a project root, and which gives the
/// project's identity and programs.
pub const PROJECT_FILE: &str = "project.toml";

/// What a project's `project.toml` says about it, with its programs
/// completed from `src/`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ProjectInfo {
    pub name: Option<String>,
    pub version: Option<ClutchVersion>,
    pub requires_slug: Option<ClutchVersion>,
    /// Each program's name and the module it runs, which is a file under
    /// `src/`.
    pub programs: BTreeMap<String, String>,
    /// The program run when none is named: `default-program`, or the only
    /// program.
    pub default_program: Option<String>,
    /// `[dependencies]`: each label and the clutch it pins.
    pub dependencies: BTreeMap<String, Declared>,
}

/// Reads the `project.toml` at project root `root`: checks its keys and
/// identity, and that this Slug meets its `requires-slug`. It does not look
/// at `src/`, so it is cheap enough for every run in the project.
///
/// # Errors
///
/// Returns a message when the file cannot be read, holds a key a project
/// does not take, or requires a later Slug.
pub fn read_project_identity(root: &Path) -> Result<ProjectInfo, String> {
    let table = read_project_table(root)?;
    check_project_requires_slug(root, &table)?;
    let (name, version, requires_slug) =
        parse_identity(&table).map_err(|message| project_error(root, &message))?;
    Ok(ProjectInfo {
        name,
        version,
        requires_slug,
        ..ProjectInfo::default()
    })
}

/// The `[dependencies]` of the project at project root `root`, which is all
/// a run needs of it beyond its identity.
///
/// A relative path in a `url` is given from `root`.
///
/// # Errors
///
/// Returns a message when `project.toml` cannot be read or is invalid, or a
/// dependency is malformed.
pub fn read_project_dependencies(root: &Path) -> Result<BTreeMap<String, Declared>, String> {
    let table = read_project_table(root)?;
    let mut dependencies = table
        .get("dependencies")
        .map_or_else(|| Ok(BTreeMap::new()), parse_dependencies)
        .map_err(|message| project_error(root, &message))?;
    rebase_dependencies(&mut dependencies, root);
    Ok(dependencies)
}

/// Reads the project at project root `root`, with its programs: those its
/// `project.toml` lists, each a module under `src/`, or, when it lists none
/// and `src/main.slug` exists, the one program `main`, named after the
/// project.
///
/// # Errors
///
/// Returns a message as [`read_project_identity`] does, or when a program
/// names a module that is not under `src/`.
pub fn read_project_info(root: &Path) -> Result<ProjectInfo, String> {
    let project = load_project(root)?;
    let manifest = project.manifest;
    let default_program = manifest.default_program.clone().or_else(|| {
        (manifest.programs.len() == 1)
            .then(|| manifest.programs.keys().next().cloned())
            .flatten()
    });
    Ok(ProjectInfo {
        name: manifest.name,
        version: manifest.version,
        requires_slug: manifest.requires_slug,
        programs: manifest.programs,
        default_program,
        dependencies: manifest.dependencies,
    })
}

/// The `[native]` table of a project run from its sources, whose library the
/// modules under `src/` that it binds call.
#[derive(Debug)]
pub(crate) struct ProjectNative {
    root: PathBuf,
    native: NativeClutch,
}

impl ProjectNative {
    /// Reads the table of the project at `root`, canonical, if it has one.
    pub(crate) fn read(root: &Path) -> Result<Option<Self>, String> {
        let table = read_project_table(root)?;
        let Some(value) = table.get("native") else {
            return Ok(None);
        };
        let native = parse_native(value).map_err(|message| project_error(root, &message))?;
        Ok(Some(Self {
            root: root.to_path_buf(),
            native,
        }))
    }

    /// The plugin for the module imported as `name` from the canonical file
    /// `path`: one `[native]` binds, and that is its file under `src/`.
    pub(crate) fn plugin_for(
        &self,
        name: &str,
        relative: &Path,
        path: &Path,
    ) -> Option<(PathBuf, NativeClutchPlugin, Vec<String>)> {
        let manifest = &self.native.manifest;
        let mut bound = manifest
            .functions
            .iter()
            .map(|binding| &binding.module)
            .chain(manifest.resources.iter().map(|resource| &resource.module))
            .cloned()
            .collect::<Vec<_>>();
        bound.sort_unstable();
        bound.dedup();
        if !bound.iter().any(|module| module == name)
            || fs::canonicalize(self.root.join("src").join(relative)).ok()? != path
        {
            return None;
        }
        let clutch = ClutchRoot::Directory(self.root.clone());
        let plugin = NativeClutchPlugin {
            library: native_library(&clutch, &self.root, &self.native),
            manifest: manifest.clone(),
        };
        Some((self.root.clone(), plugin, bound))
    }
}

/// A project read as the clutch it packs to.
struct Project {
    manifest: ClutchManifest,
    /// The clutch manifest: `project.toml` with `[modules]`, and with the
    /// default program when it lists none.
    generated: String,
    /// Each module source, by its path in the project.
    sources: BTreeMap<String, Vec<u8>>,
}

fn load_project(root: &Path) -> Result<Project, String> {
    read_project_identity(root)?;
    let mut table = read_project_table(root)?;
    let mut sources = BTreeMap::new();
    if root.join("src").is_dir() {
        pack_folder(
            &root.join("src"),
            "src",
            &|name| {
                Path::new(name)
                    .extension()
                    .and_then(|extension| extension.to_str())
                    == Some("slug")
            },
            &mut sources,
        )?;
    }
    if sources.is_empty() {
        return Err(format!(
            "{} has no modules: a project's modules are the `.slug` files under its src/",
            root.display()
        ));
    }
    let mut modules = toml::Table::new();
    for member in sources.keys() {
        let identity = member
            .strip_prefix("src/")
            .and_then(|path| path.strip_suffix(".slug"))
            .map(|path| path.replace('/', "."))
            .unwrap_or_default();
        if !valid_module_name(&identity) {
            return Err(format!(
                "{member} would be module `{identity}`, which is not a valid module name"
            ));
        }
        let mut entry = toml::Table::new();
        entry.insert("source".into(), toml::Value::String(member.clone()));
        modules.insert(identity, toml::Value::Table(entry));
    }
    if !table.contains_key("programs") && modules.contains_key(PRIVATE_MAIN) {
        let name = table
            .get("name")
            .and_then(toml::Value::as_str)
            .unwrap_or(PRIVATE_MAIN)
            .to_owned();
        let mut programs = toml::Table::new();
        programs.insert(name, toml::Value::String(PRIVATE_MAIN.into()));
        table.insert("programs".into(), toml::Value::Table(programs));
    }
    table.insert("modules".into(), toml::Value::Table(modules));
    let generated = toml::to_string(&table)
        .map_err(|error| format!("cannot write the clutch manifest: {error}"))?;
    let manifest = parse_manifest(&generated).map_err(|message| {
        project_error(
            root,
            &message.replace("`modules` does not list", "is not a module under src/"),
        )
    })?;
    Ok(Project {
        manifest,
        generated,
        sources,
    })
}

/// The table in `root`'s `project.toml`, refusing the keys a project does
/// not take.
fn read_project_table(root: &Path) -> Result<toml::Table, String> {
    let path = root.join(PROJECT_FILE);
    let source = fs::read_to_string(&path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let table = source
        .parse::<toml::Table>()
        .map_err(|error| format!("invalid TOML in {}: {error}", path.display()))?;
    if let Err(message) = check_project_keys(root, &table) {
        check_project_requires_slug(root, &table)?;
        return Err(message);
    }
    Ok(table)
}

fn check_project_keys(root: &Path, table: &toml::Table) -> Result<(), String> {
    for (key, reason) in [
        (
            "modules",
            "a project's modules are the `.slug` files under src/",
        ),
        ("tests", "a project's tests are the programs in tests/"),
    ] {
        if table.contains_key(key) {
            return Err(project_error(
                root,
                &format!("`{key}` is not a project key: {reason}"),
            ));
        }
    }
    require_keys(
        table,
        &[
            "name",
            "version",
            "requires-slug",
            "programs",
            "default-program",
            "dependencies",
            "native",
        ],
        "project",
    )
    .map_err(|message| project_error(root, &message))
}

fn check_project_requires_slug(root: &Path, table: &toml::Table) -> Result<(), String> {
    check_requires_slug(table, "", &root.display().to_string())
}

fn project_error(root: &Path, message: &str) -> String {
    format!("{}: {message}", root.join(PROJECT_FILE).display())
}

/// Packs the project at `root`, canonical: its `project.toml`, with
/// `[modules]` made from the `.slug` files under `src/`.
fn pack_project(root: &Path, libraries: Libraries) -> Result<PackedClutch, String> {
    let shown = root.display();
    if !root.join(PROJECT_FILE).is_file() {
        return Err(format!(
            "{shown} is not a clutch directory, whose name ends in `.clutch`, or a project, with a project.toml"
        ));
    }
    let Project {
        manifest,
        generated,
        mut sources,
    } = load_project(root)?;
    check_packable(&manifest, "project.toml")?;
    if let Some(native) = &manifest.native {
        let clutch = ClutchRoot::Directory(root.to_path_buf());
        pack_native(&clutch, root, native, libraries, &mut sources)?;
    }
    let name = manifest.name.clone().unwrap_or_default();
    let configuration = fs::read_to_string(root.join("slug.toml")).ok();
    let info = clutch_info(name, manifest, configuration);
    sources.insert("clutch.toml".to_owned(), generated.into_bytes());
    finish_pack(root, info, false, sources)
}

/// Requires the `name` and `version` an archive is named by.
fn check_packable(manifest: &ClutchManifest, file: &str) -> Result<(), String> {
    if manifest.name.is_none() {
        return Err(format!("a packed clutch needs a `name` in {file}"));
    }
    if manifest.version.is_none() {
        return Err(format!("a packed clutch needs a `version` in {file}"));
    }
    Ok(())
}

/// Adds the root's `slug.toml`, `assets/` and documentation to `files` and
/// writes the archive.
fn finish_pack(
    root: &Path,
    mut info: ClutchInfo,
    library_only: bool,
    mut files: BTreeMap<String, Vec<u8>>,
) -> Result<PackedClutch, String> {
    let packed_with = ClutchVersion::slug();
    let manifest = files
        .get_mut("clutch.toml")
        .expect("a packed clutch has a manifest");
    *manifest = with_packed_with(manifest, packed_with)?;
    info.packed_with = Some(packed_with);
    if root.join("slug.toml").is_file() {
        let contents = fs::read(root.join("slug.toml"))
            .map_err(|error| format!("cannot read slug.toml: {error}"))?;
        files.insert("slug.toml".to_owned(), contents);
    }
    let assets = root.join("assets");
    if assets.is_dir() {
        pack_folder(&assets, "assets", &|_| true, &mut files)?;
    }
    let documentation = documentation_folder(root);
    if documentation.is_dir() {
        let shown = |name: &str| !name.starts_with('.');
        pack_folder(&documentation, DOCUMENTATION, &shown, &mut files)?;
    }
    let version = info.version.expect("a packable clutch has a version");
    let prefix = if info.programs.is_empty() {
        &[][..]
    } else {
        PACKED_PROGRAM_PREFIX
    };
    // A library for one platform and nothing else is named for it, so the
    // archives of a clutch's platforms do not collide.
    let platform = info
        .native
        .as_ref()
        .filter(|native| library_only && native.linked.is_empty())
        .and_then(|native| match native.embedded.as_slice() {
            [platform] => Some(format!("-{platform}")),
            _ => None,
        })
        .unwrap_or_default();
    Ok(PackedClutch {
        file_name: format!("{}-{version}{platform}.clutch", info.name),
        bytes: archive::write_archive(prefix, &files),
        info,
    })
}

/// `manifest` with `packed-with = "<version>"` among its top-level keys, before
/// the first table. The key is `slug pack`'s to write, so a manifest that has
/// one is refused.
fn with_packed_with(manifest: &[u8], version: ClutchVersion) -> Result<Vec<u8>, String> {
    let text = std::str::from_utf8(manifest).map_err(|_| "clutch.toml is not UTF-8".to_owned())?;
    let table = text
        .parse::<toml::Table>()
        .map_err(|error| format!("invalid TOML: {error}"))?;
    if table.contains_key("packed-with") {
        return Err(
            "`packed-with` is written by `slug pack`; remove it from the manifest".to_owned(),
        );
    }
    let line = format!("packed-with = \"{version}\"\n");
    let mut lines = text.split_inclusive('\n').peekable();
    let mut packed = String::with_capacity(text.len() + line.len());
    let mut inserted = false;
    while let Some(next) = lines.next() {
        if !inserted && next.trim_start().starts_with('[') {
            packed.push_str(&line);
            inserted = true;
        }
        packed.push_str(next);
        if lines.peek().is_none() && !inserted {
            if !next.ends_with('\n') {
                packed.push('\n');
            }
            packed.push_str(&line);
            inserted = true;
        }
    }
    if !inserted {
        packed.push_str(&line);
    }
    // Written where a top-level key reads back as one.
    let check = packed
        .parse::<toml::Table>()
        .map_err(|error| format!("cannot add `packed-with`: {error}"))?;
    if check.get("packed-with").and_then(toml::Value::as_str) != Some(&version.to_string()) {
        return Err("cannot add `packed-with` to the manifest".to_owned());
    }
    Ok(packed.into_bytes())
}

/// Adds every file under `folder` whose name `keep` accepts, named under
/// `prefix`, to `files`. A link is followed only to a file inside the
/// folder, as the asset rules allow.
fn pack_folder(
    folder: &Path,
    prefix: &str,
    keep: &dyn Fn(&str) -> bool,
    files: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), String> {
    let read_error =
        |path: &Path, error: std::io::Error| format!("cannot read {}: {error}", path.display());
    let root = fs::canonicalize(folder).map_err(|error| read_error(folder, error))?;
    let mut pending = vec![(folder.to_path_buf(), prefix.to_owned())];
    while let Some((directory, name)) = pending.pop() {
        for entry in fs::read_dir(&directory).map_err(|error| read_error(&directory, error))? {
            let entry = entry.map_err(|error| read_error(&directory, error))?;
            let file_name = entry.file_name();
            let Some(file_name) = file_name.to_str() else {
                return Err(format!(
                    "{} has a name that is not UTF-8",
                    entry.path().display()
                ));
            };
            let member = format!("{name}/{file_name}");
            let path = entry.path();
            let canonical = fs::canonicalize(&path).map_err(|error| read_error(&path, error))?;
            if !canonical.starts_with(&root) {
                return Err(format!("`{member}` links outside its folder"));
            }
            if canonical.is_dir() {
                pending.push((path, member));
            } else if canonical.is_file() && keep(file_name) {
                let contents = fs::read(&canonical).map_err(|error| read_error(&path, error))?;
                files.insert(member, contents);
            }
        }
    }
    Ok(())
}

/// The documentation of the clutch at `root`, a directory or an archive:
/// each file's `/`-separated name within its folder, and its bytes. Files
/// whose names start with `.` are left out.
///
/// # Errors
///
/// Returns a message when the clutch or a file of its documentation cannot be
/// read, or a link in a directory leads outside the folder.
pub fn clutch_documentation(root: &Path) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let mut files = BTreeMap::new();
    match ClutchRoot::open(root)? {
        ClutchRoot::Directory(directory) => {
            let documentation = documentation_folder(&directory);
            if documentation.is_dir() {
                let shown = |name: &str| !name.starts_with('.');
                pack_folder(&documentation, DOCUMENTATION, &shown, &mut files)?;
            }
        }
        ClutchRoot::Archive(archive) => {
            let mut pending = vec![DOCUMENTATION.to_owned()];
            while let Some(directory) = pending.pop() {
                for name in archive.entries(&directory) {
                    let member = format!("{directory}/{name}");
                    if archive.is_directory(&member) {
                        pending.push(member);
                    } else if !name.starts_with('.') {
                        let contents = archive.read(&member)?;
                        files.insert(member, contents);
                    }
                }
            }
        }
    }
    Ok(files
        .into_iter()
        .filter_map(|(member, contents)| {
            let name = member.strip_prefix(DOCUMENTATION)?.strip_prefix('/')?;
            Some((name.to_owned(), contents))
        })
        .collect())
}

/// Where an archive holds what its users read.
const DOCUMENTATION: &str = "docs";

/// Where the directory at `root` keeps what its users read: all of a clutch
/// directory's `docs/`, and a project's `docs/clutch/`, the rest of whose
/// `docs/` is its own.
#[must_use]
pub fn documentation_folder(root: &Path) -> PathBuf {
    let documentation = root.join(DOCUMENTATION);
    if root
        .extension()
        .is_some_and(|extension| extension == "clutch")
    {
        documentation
    } else {
        documentation.join("clutch")
    }
}

/// The text of the archive member at `location`, `<archive>!/<member>`,
/// as a module in a clutch archive is named, for showing its source in a
/// diagnostic. `None` when it is not such a location or cannot be read.
#[must_use]
pub fn read_archive_location(location: &str) -> Option<String> {
    let (archive, member) = location.split_once(".clutch!/")?;
    let archive = archive::ClutchArchive::open(Path::new(&format!("{archive}.clutch"))).ok()?;
    String::from_utf8(archive.read(member).ok()?).ok()
}

/// Reads and checks the identity and programs of the clutch at `root`.
///
/// # Errors
///
/// Returns a message when the manifest cannot be read or is invalid, its
/// `name` disagrees with the directory, or it requires a later Slug.
pub fn read_clutch_info(root: &Path) -> Result<ClutchInfo, String> {
    let clutch = ClutchRoot::open(root)?;
    let source = clutch.read_manifest().map_err(|error| {
        format!(
            "cannot read {}: {error}",
            clutch.manifest_location().display()
        )
    })?;
    let manifest = parse_manifest(&source)?;
    let name = clutch_name(&clutch, &manifest)?;
    Ok(clutch_info(
        name,
        manifest,
        clutch.read_root_file("slug.toml"),
    ))
}

fn clutch_info(
    name: String,
    manifest: ClutchManifest,
    configuration: Option<String>,
) -> ClutchInfo {
    let default_program = manifest.default_program.clone().or_else(|| {
        (manifest.programs.len() == 1)
            .then(|| manifest.programs.keys().next().cloned())
            .flatten()
    });
    ClutchInfo {
        name,
        version: manifest.version,
        requires_slug: manifest.requires_slug,
        packed_with: manifest.packed_with,
        programs: manifest.programs,
        default_program,
        configuration,
        dependencies: manifest.dependencies,
        native: manifest.native.as_ref().map(NativeClutch::info),
    }
}

/// The clutch's name, checked against its directory.
fn clutch_name(root: &ClutchRoot, manifest: &ClutchManifest) -> Result<String, String> {
    let path = root.path();
    let stem = path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(".clutch"))
        .ok_or_else(|| format!("clutch root {} must end in `.clutch`", path.display()))?;
    let name = match root {
        // An archive in the store is named by its hash, so only its manifest
        // says what it is.
        ClutchRoot::Archive(_) if crate::store::is_sha256(stem) => stored_archive_name(manifest)?,
        ClutchRoot::Directory(_) => {
            if let Some(name) = &manifest.name
                && name != stem
            {
                return Err(format!(
                    "`name` is `{name}`, but the clutch directory is `{stem}.clutch`"
                ));
            }
            stem.to_owned()
        }
        ClutchRoot::Archive(_) => archive_name(stem, manifest)?,
    };
    Ok(name)
}

/// The name of an archive whose file name, without `.clutch`, is `stem`:
/// its manifest must have a `name` and a `version`. The store names it by its
/// hash, so there is no file name to check.
fn stored_archive_name(manifest: &ClutchManifest) -> Result<String, String> {
    let (Some(name), Some(_)) = (&manifest.name, manifest.version) else {
        return Err("a clutch archive's manifest must have a `name` and a `version`".into());
    };
    Ok(name.clone())
}

/// The name of the archive file whose name, without `.clutch`, is `stem`. It
/// is the manifest's `name`, or `<name>-<version>`, with `-<platform>` for an
/// archive of one platform's library. A name without a version claims none,
/// so it suits an address that stays the same across releases.
fn archive_name(stem: &str, manifest: &ClutchManifest) -> Result<String, String> {
    let (Some(name), Some(version)) = (&manifest.name, manifest.version) else {
        return Err("a clutch archive's manifest must have a `name` and a `version`".into());
    };
    if stem == name {
        return Ok(name.clone());
    }
    // A name may hold `-`, so the file name is matched against the manifest
    // rather than split.
    let base = format!("{name}-{version}");
    let platform = stem
        .strip_prefix(&base)
        .and_then(|rest| rest.strip_prefix('-'))
        .filter(|platform| supported_platform(platform));
    let expected = match platform {
        // Such a name promises that platform's library and no other.
        Some(platform) => {
            let only_it = manifest.native.as_ref().is_some_and(|native| {
                native.linked.is_empty()
                    && native.libraries.len() == 1
                    && native.libraries.contains_key(platform)
            });
            if !only_it {
                return Err(format!(
                    "the archive is named for `{platform}`, so it must embed that platform's library and no other"
                ));
            }
            format!("{base}-{platform}")
        }
        None => base,
    };
    if stem != expected {
        return Err(format!(
            "the archive is named `{stem}.clutch`, but its manifest makes it `{expected}.clutch` or `{name}.clutch`"
        ));
    }
    Ok(name.clone())
}

#[derive(Debug)]
struct ClutchModuleEntry {
    source: String,
    plugin_entry: Option<String>,
}

#[derive(Debug)]
struct NativeClutch {
    manifest: Rc<NativeManifest>,
    /// The libraries the clutch embeds, by platform.
    libraries: HashMap<String, String>,
    /// The clutches holding the others, by platform.
    linked: BTreeMap<String, Dependency>,
}

/// The native side of a clutch: the platforms it has libraries for.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NativeInfo {
    /// Platforms whose libraries are in the clutch.
    pub embedded: Vec<String>,
    /// Platforms whose libraries are in a linked clutch, and that clutch.
    pub linked: BTreeMap<String, Dependency>,
}

impl NativeInfo {
    /// Every platform with a library, sorted.
    #[must_use]
    pub fn platforms(&self) -> Vec<&str> {
        let mut platforms = self
            .embedded
            .iter()
            .chain(self.linked.keys())
            .map(String::as_str)
            .collect::<Vec<_>>();
        platforms.sort_unstable();
        platforms
    }

    /// The message for a host with no library.
    #[must_use]
    pub fn unsupported(&self, platform: &str) -> String {
        format!(
            "native clutch has no library for platform `{platform}`; it has {}",
            self.platforms().join(", ")
        )
    }
}

fn parse_module_entries(
    modules: &toml::map::Map<String, toml::Value>,
) -> Result<HashMap<String, ClutchModuleEntry>, String> {
    let mut result = HashMap::new();
    for (name, entry) in modules {
        if !valid_module_name(name) {
            return Err(format!("invalid module name `{name}`"));
        }
        let entry = entry
            .as_table()
            .ok_or_else(|| format!("module `{name}` must be a table"))?;
        require_keys(entry, &["source", "plugin"], &format!("module `{name}`"))?;
        let path = string(entry, "source", &format!("module `{name}`"))?;
        let plugin_entry = entry
            .get("plugin")
            .map(|plugin| {
                let plugin = plugin
                    .as_str()
                    .ok_or_else(|| format!("`plugin` in module `{name}` must be a string"))?;
                if plugin.trim().is_empty() {
                    return Err(format!("`plugin` in module `{name}` must not be empty"));
                }
                Ok(plugin.to_owned())
            })
            .transpose()?;
        result.insert(
            name.clone(),
            ClutchModuleEntry {
                source: path.to_owned(),
                plugin_entry,
            },
        );
    }
    Ok(result)
}

fn parse_manifest(source: &str) -> Result<ClutchManifest, String> {
    let value = source
        .parse::<toml::Value>()
        .map_err(|error| format!("invalid TOML: {error}"))?;
    let table = value
        .as_table()
        .ok_or_else(|| "manifest root must be a table".to_string())?;
    check_requires_slug(table, "clutch ", "this clutch")?;
    require_keys(
        table,
        &[
            "modules",
            "native",
            "tests",
            "name",
            "version",
            "requires-slug",
            "packed-with",
            "programs",
            "default-program",
            "dependencies",
        ],
        "manifest",
    )?;
    let native = table.get("native").map(parse_native).transpose()?;
    let no_modules = toml::Table::new();
    let modules = match table.get("modules") {
        Some(modules) => modules
            .as_table()
            .ok_or_else(|| "`modules` must be a table".to_string())?,
        None => &no_modules,
    };
    // A clutch of libraries alone is what another clutch links to.
    if modules.is_empty() && native.is_none() {
        return Err("`modules` must provide at least one module".into());
    }
    if !modules.is_empty()
        && table
            .get("native")
            .is_some_and(|native| native.get("profile").is_none())
    {
        return Err("missing `profile` in native".into());
    }
    if let Some(NativeClutch { manifest, .. }) = &native
        && let Some(module) = manifest
            .functions
            .iter()
            .map(|binding| &binding.module)
            .chain(manifest.resources.iter().map(|resource| &resource.module))
            .find(|module| !modules.contains_key(module.as_str()))
    {
        return Err(format!(
            "native bindings name module `{module}`, which the clutch does not provide"
        ));
    }
    let result = parse_module_entries(modules)?;
    let tests = table
        .get("tests")
        .map(parse_tests)
        .transpose()?
        .unwrap_or_default();
    let (name, version, requires_slug) = parse_identity(table)?;
    let packed_with = optional_string(table, "packed-with")?
        .map(|text| {
            ClutchVersion::parse(&text, false)
                .ok_or_else(|| format!("`packed-with` `{text}` must be MAJOR.MINOR.PATCH"))
        })
        .transpose()?;
    let programs = table
        .get("programs")
        .map(|programs| parse_programs(programs, &result))
        .transpose()?
        .unwrap_or_default();
    let default_program = optional_string(table, "default-program")?;
    if let Some(program) = &default_program
        && !programs.contains_key(program)
    {
        return Err(format!(
            "`default-program` names `{program}`, which `programs` does not list"
        ));
    }
    let dependencies = table
        .get("dependencies")
        .map_or_else(|| Ok(BTreeMap::new()), parse_dependencies)?;
    Ok(ClutchManifest {
        modules: result,
        native,
        tests,
        name,
        version,
        requires_slug,
        packed_with,
        programs,
        default_program,
        dependencies,
    })
}

/// Checks only that this Slug meets the `requires-slug` of the clutch or
/// project at `root`, for a command that builds its native code.
///
/// # Errors
///
/// Returns a message naming both versions when it does not. A manifest that
/// cannot be read or parsed is left to the reader that needs it.
pub fn check_root_requires_slug(root: &Path) -> Result<(), String> {
    let clutch = root.join("clutch.toml");
    let (file, kind) = if !clutch.is_file() && root.join(PROJECT_FILE).is_file() {
        (root.join(PROJECT_FILE), "")
    } else {
        (clutch, "clutch ")
    };
    let table = fs::read_to_string(file)
        .ok()
        .and_then(|source| source.parse::<toml::Table>().ok());
    match table {
        Some(table) => check_requires_slug(&table, kind, &root.display().to_string()),
        None => Ok(()),
    }
}

/// Checks that this Slug meets the `requires-slug` of the manifest `table`,
/// which is named `kind` and its `name`, or `unnamed` when it has none. It
/// comes before any other check: a later Slug's manifest may hold what this
/// one rejects, and the version is what its reader needs to know. A `requires-slug` that is not a version is left to `parse_identity`.
fn check_requires_slug(table: &toml::Table, kind: &str, unnamed: &str) -> Result<(), String> {
    let required = table
        .get("requires-slug")
        .and_then(toml::Value::as_str)
        .and_then(|text| ClutchVersion::parse(text, true));
    let running = ClutchVersion::slug();
    match required {
        Some(required) if running < required => {
            let name = table.get("name").and_then(toml::Value::as_str);
            let what = name.map_or_else(|| unnamed.to_owned(), |name| format!("{kind}`{name}`"));
            Err(format!(
                "{what} requires Slug {required} or later; this is Slug {running}"
            ))
        }
        _ => Ok(()),
    }
}

/// The manifest's `name`, `version`, and `requires-slug`.
type Identity = (Option<String>, Option<ClutchVersion>, Option<ClutchVersion>);

fn parse_identity(table: &toml::map::Map<String, toml::Value>) -> Result<Identity, String> {
    let name = optional_string(table, "name")?;
    if let Some(name) = &name
        && !valid_clutch_name(name)
    {
        return Err(format!(
            "`name` `{name}` is not a valid clutch name: use dotted parts of letters, digits, `_`, and `-`, none starting with `-`"
        ));
    }
    let version = optional_string(table, "version")?
        .map(|text| {
            ClutchVersion::parse(&text, false).ok_or_else(|| {
                format!("`version` `{text}` must be MAJOR.MINOR.PATCH, such as `0.1.0`")
            })
        })
        .transpose()?;
    let requires_slug = optional_string(table, "requires-slug")?
        .map(|text| {
            ClutchVersion::parse(&text, true).ok_or_else(|| {
                format!("`requires-slug` `{text}` must be MAJOR.MINOR or MAJOR.MINOR.PATCH")
            })
        })
        .transpose()?;
    Ok((name, version, requires_slug))
}

fn optional_string(
    table: &toml::map::Map<String, toml::Value>,
    key: &str,
) -> Result<Option<String>, String> {
    table
        .get(key)
        .map(|value| {
            value
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("`{key}` must be a string"))
        })
        .transpose()
}

fn parse_programs(
    value: &toml::Value,
    modules: &HashMap<String, ClutchModuleEntry>,
) -> Result<BTreeMap<String, String>, String> {
    let table = value
        .as_table()
        .ok_or_else(|| "`programs` must be a table".to_string())?;
    table
        .iter()
        .map(|(program, module)| {
            if !valid_program_name(program) {
                return Err(format!(
                    "program name `{program}` must start with a letter and hold only letters, digits, `-`, and `_`"
                ));
            }
            let module = module
                .as_str()
                .ok_or_else(|| format!("program `{program}` must name a module"))?;
            if !modules.contains_key(module) {
                return Err(format!(
                    "program `{program}` runs `{module}`, which `modules` does not list"
                ));
            }
            Ok((program.clone(), module.to_owned()))
        })
        .collect()
}

fn valid_program_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && chars.all(|value| value.is_ascii_alphanumeric() || value == '-' || value == '_')
}

fn parse_tests(value: &toml::Value) -> Result<Vec<String>, String> {
    let table = value
        .as_table()
        .ok_or_else(|| "`tests` must be a table".to_string())?;
    require_keys(table, &["files"], "`tests`")?;
    let files = table_value(table, "files", "`tests`")?
        .as_array()
        .ok_or_else(|| "`files` in `tests` must be an array of paths".to_string())?;
    files
        .iter()
        .map(|file| {
            file.as_str()
                .map(str::to_owned)
                .ok_or_else(|| "`files` in `tests` must be an array of paths".to_string())
        })
        .collect()
}

/// Each test file's import name, with the clutch root and the file's path:
/// the clutch's name, `clutch`, followed by the
/// file's path without `.slug`, with `/` written as `.`, so
/// `tests/string.slug` in `slug-core.clutch` is `slug_core.tests.string`.
/// Only the path's form is checked here; the file is read when the module
/// resolves, as a module's source is.
fn test_modules(
    root: &ClutchRoot,
    clutch: &str,
    files: &[String],
) -> Result<Vec<(String, TestFile)>, String> {
    files
        .iter()
        .map(|file| {
            let relative = Path::new(file);
            if relative.as_os_str().is_empty()
                || relative.is_absolute()
                || !relative
                    .components()
                    .all(|component| matches!(component, Component::Normal(_)))
            {
                return Err(format!("test file `{file}` escapes the clutch root"));
            }
            if relative
                .extension()
                .and_then(|extension| extension.to_str())
                != Some("slug")
            {
                return Err(format!("test file `{file}` must name a `.slug` file"));
            }
            let module = Path::new(file)
                .with_extension("")
                .components()
                .map(|component| component.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join(".");
            // A module name holds no `-`, which a clutch's name may.
            let name = format!("{}.{module}", clutch.replace('-', "_"));
            if !valid_module_name(&name) {
                return Err(format!(
                    "test file `{file}` would be module `{name}`, which is not a valid module name"
                ));
            }
            Ok((name, (root.clone(), file.clone())))
        })
        .collect()
}

fn parse_native(value: &toml::Value) -> Result<NativeClutch, String> {
    let table = value
        .as_table()
        .ok_or_else(|| "`native` must be a table".to_string())?;
    let manifest = NativeManifest::parse(table).map_err(|error| error.to_string())?;
    let libraries = manifest
        .libraries
        .iter()
        .map(|(platform, library)| (platform.clone(), library.clone()))
        .collect::<HashMap<_, _>>();
    let linked = manifest
        .linked
        .iter()
        .map(|(platform, link)| {
            let link = Dependency {
                url: link.url.clone(),
                sha256: link.sha256.clone(),
            };
            (platform.clone(), link)
        })
        .collect::<BTreeMap<_, _>>();
    if libraries.is_empty() && linked.is_empty() {
        return Err("`libraries` in native must provide at least one platform".into());
    }
    if let Some(platform) = libraries
        .keys()
        .chain(linked.keys())
        .find(|platform| !supported_platform(platform))
    {
        return Err(format!("unsupported native platform `{platform}`"));
    }
    Ok(NativeClutch {
        libraries,
        linked,
        manifest: Rc::new(manifest),
    })
}

impl NativeClutch {
    fn info(&self) -> NativeInfo {
        let mut embedded = self.libraries.keys().cloned().collect::<Vec<_>>();
        embedded.sort_unstable();
        NativeInfo {
            embedded,
            linked: self.linked.clone(),
        }
    }
}

/// The host's library, as a file the dynamic linker can open: embedded in
/// the clutch at `root`, or in the clutch it links to for this platform.
fn native_library(
    clutch: &ClutchRoot,
    root: &Path,
    native: &NativeClutch,
) -> Result<PathBuf, String> {
    let platform = current_platform()?;
    if let Some(library) = native.libraries.get(platform) {
        return embedded_library(clutch, root, library);
    }
    let Some(link) = native.linked.get(platform) else {
        return Err(native.info().unsupported(platform));
    };
    let store = Store::new(default_root()?);
    let offline = std::env::var_os("SLUG_OFFLINE").is_some_and(|value| !value.is_empty());
    let path = store.ensure(&format!("native library for {platform}"), link, offline)?;
    let holder = ClutchRoot::open(&path)?;
    let manifest = holder.read_manifest().map_err(|error| error.to_string())?;
    let manifest = parse_manifest(&manifest)?;
    clutch_name(&holder, &manifest)?;
    let library = manifest
        .native
        .as_ref()
        .and_then(|native| native.libraries.get(platform))
        .ok_or_else(|| {
            format!(
                "the clutch linked for `{platform}`, sha256:{}, does not embed its library",
                link.sha256
            )
        })?;
    embedded_library(&holder, holder.path(), library)
}

/// The library `member` of the clutch at `root`: its file in a directory, or
/// a copy of the archive's member in the cache, keyed by the archive's hash.
fn embedded_library(clutch: &ClutchRoot, root: &Path, member: &str) -> Result<PathBuf, String> {
    let ClutchRoot::Archive(archive) = clutch else {
        return file_path(root, member, "native library");
    };
    let name = Path::new(member)
        .file_name()
        .ok_or_else(|| format!("native library `{member}` has no file name"))?;
    // Keyed by what the archive holds, never by what its file is called:
    // the cache is shared, and a library found there is loaded as it is.
    let directory = Store::new(default_root()?).library_cache(archive.sha256())?;
    let library = directory.join(name);
    if library.is_file() {
        return Ok(library);
    }
    let bytes = archive
        .read(member)
        .map_err(|message| format!("native library `{member}`: {message}"))?;
    fs::create_dir_all(&directory)
        .map_err(|error| format!("cannot create {}: {error}", directory.display()))?;
    // Written beside its place and renamed into it, so another process never
    // loads part of a library.
    let partial = directory.join(format!("extract.{}.partial", std::process::id()));
    fs::write(&partial, bytes)
        .map_err(|error| format!("cannot write {}: {error}", partial.display()))?;
    if let Err(error) = fs::rename(&partial, &library) {
        let _ = fs::remove_file(&partial);
        // Another process may have put it there, and hold it open.
        if !library.is_file() {
            return Err(format!("cannot write {}: {error}", library.display()));
        }
    }
    Ok(library)
}

#[doc(hidden)]
pub fn current_platform() -> Result<&'static str, String> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Ok("macos-aarch64"),
        ("macos", "x86_64") => Ok("macos-x86_64"),
        ("linux", "x86_64") => Ok("linux-x86_64"),
        ("linux", "aarch64") => Ok("linux-aarch64"),
        ("windows", "x86_64") => Ok("windows-x86_64"),
        (os, architecture) => Err(format!(
            "native clutch is unsupported on platform `{os}-{architecture}`"
        )),
    }
}

pub(crate) fn supported_platform(platform: &str) -> bool {
    matches!(
        platform,
        "macos-aarch64" | "macos-x86_64" | "linux-aarch64" | "linux-x86_64" | "windows-x86_64"
    )
}

/// The largest asset a clutch may ship, in bytes.
const MAX_ASSET_BYTES: u64 = 16 * 1024 * 1024;

/// Reads the asset `name`, a valid asset name, from the `assets` folder of
/// the clutch at `root`. Each segment must name a directory entry exactly,
/// case included, even on a file system that ignores case, so a program
/// that builds on one host builds on every other; and the file must stay in
/// the folder once links resolve. The folder is the clutch's own `assets`
/// directory, not wherever a link of that name points.
#[doc(hidden)]
pub fn read_asset(root: &Path, name: &str) -> Result<Vec<u8>, String> {
    let clutch = root.file_name().map_or_else(
        || root.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let folder = root.join("assets");
    let mut path = folder.clone();
    for segment in name.split('/') {
        let entries = fs::read_dir(&path)
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if !entries.iter().any(|entry| entry == segment) {
            let lower = segment.to_lowercase();
            return Err(
                match entries.iter().find(|entry| entry.to_lowercase() == lower) {
                    Some(entry) => format!(
                        "no asset `{name}` in {clutch}: `{entry}` differs from `{segment}` only in case"
                    ),
                    None => format!("no asset `{name}` in {clutch}'s assets folder"),
                },
            );
        }
        path.push(segment);
    }
    let read_error =
        |error: std::io::Error| format!("cannot read asset `{name}` in {clutch}: {error}");
    // The clutch's resolved root, then `assets` as written: were `assets`
    // itself a link, its target would pass for the folder.
    let folder = fs::canonicalize(root).map_err(read_error)?.join("assets");
    let path = fs::canonicalize(&path).map_err(read_error)?;
    if !path.starts_with(&folder) {
        return Err(format!(
            "asset `{name}` in {clutch} links outside its assets folder"
        ));
    }
    let metadata = fs::metadata(&path).map_err(read_error)?;
    if !metadata.is_file() {
        return Err(format!("asset `{name}` in {clutch} is not a file"));
    }
    if metadata.len() > MAX_ASSET_BYTES {
        return Err(format!(
            "asset `{name}` in {clutch} is {} bytes, more than the {MAX_ASSET_BYTES}-byte limit",
            metadata.len()
        ));
    }
    fs::read(&path).map_err(read_error)
}

fn source_path(root: &Path, source: &str) -> Result<PathBuf, String> {
    let relative = Path::new(source);
    if relative.as_os_str().is_empty()
        || relative.is_absolute()
        || relative.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(format!(
            "module source path `{source}` escapes the clutch root"
        ));
    }
    if relative
        .extension()
        .and_then(|extension| extension.to_str())
        != Some("slug")
    {
        return Err(format!(
            "module source path `{source}` must name a `.slug` file"
        ));
    }
    let path = root.join(relative);
    let canonical = fs::canonicalize(&path)
        .map_err(|error| format!("cannot access module source {}: {error}", path.display()))?;
    if !canonical.starts_with(root) {
        return Err(format!(
            "module source path `{source}` escapes the clutch root"
        ));
    }
    if !canonical.is_file() {
        return Err(format!("module source path `{source}` is not a file"));
    }
    Ok(canonical)
}

fn file_path(root: &Path, source: &str, kind: &str) -> Result<PathBuf, String> {
    let relative = contained_relative_path(source, kind)?;
    let path = root.join(relative);
    let canonical = fs::canonicalize(&path)
        .map_err(|error| format!("cannot access {kind} {}: {error}", path.display()))?;
    if !canonical.starts_with(root) {
        return Err(format!("{kind} path `{source}` escapes the clutch root"));
    }
    if !canonical.is_file() {
        return Err(format!("{kind} path `{source}` is not a file"));
    }
    Ok(canonical)
}

fn contained_relative_path<'a>(source: &'a str, kind: &str) -> Result<&'a Path, String> {
    let relative = Path::new(source);
    if relative.as_os_str().is_empty()
        || relative.is_absolute()
        || relative.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(format!("{kind} path `{source}` escapes the clutch root"));
    }
    Ok(relative)
}

fn require_keys(
    table: &toml::map::Map<String, toml::Value>,
    allowed: &[&str],
    context: &str,
) -> Result<(), String> {
    let allowed = allowed.iter().copied().collect::<HashSet<_>>();
    if let Some(key) = table.keys().find(|key| !allowed.contains(key.as_str())) {
        return Err(format!("unknown key `{key}` in {context}"));
    }
    Ok(())
}

fn table_value<'a>(
    table: &'a toml::map::Map<String, toml::Value>,
    key: &str,
    context: &str,
) -> Result<&'a toml::Value, String> {
    table
        .get(key)
        .ok_or_else(|| format!("missing `{key}` in {context}"))
}

fn string<'a>(
    table: &'a toml::map::Map<String, toml::Value>,
    key: &str,
    context: &str,
) -> Result<&'a str, String> {
    table_value(table, key, context)?
        .as_str()
        .ok_or_else(|| format!("`{key}` in {context} must be a string"))
}

/// Whether `name` can name a clutch or project: a module name whose parts
/// may also hold `-` after their first character.
#[must_use]
pub fn valid_clutch_name(name: &str) -> bool {
    name.split('.')
        .all(|part| !part.starts_with('-') && valid_module_name(&part.replace('-', "_")))
}

/// Whether `name` is a dotted module name.
#[must_use]
pub fn valid_module_name(name: &str) -> bool {
    name.split('.').all(|part| {
        !part.is_empty()
            && part
                .chars()
                .all(|value| value == '_' || value.is_ascii_alphanumeric())
    })
}
