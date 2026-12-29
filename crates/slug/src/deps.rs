//! The dependency commands: `add`, `remove`, `deps`, and `repo`.
//!
//! Each returns the text to print, or the message to report. Dependencies
//! are edited in `project.toml` in place, keeping its comments and order.

use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    sync::OnceLock,
};

/// One `--fork`, as [`parse_fork`] reads it.
pub use slug_desktop_loader::resolve::Fork;
use slug_desktop_loader::{
    ClutchRepository, ClutchVersion, Declared, Dependency, NativeInfo, PROJECT_FILE,
    catalogue::CATALOGUE_FILE,
    catalogue::Catalogue,
    clutch::{check_label, check_project_dependencies, current_platform},
    read_clutch_info, read_project_dependencies,
    resolve::{Resolved, fetch_linked, resolve, resolve_with},
    store::{Store, default_root, fetch, fetch_https, sha256_hex},
};
use slug_loader::suggest_module_names;
use toml_edit::{DocumentMut, Item, Table, value};

use crate::{ProgramLayout, documentation, host::slug_home};

static FORKS: OnceLock<Vec<Fork>> = OnceLock::new();

/// Sets the forks for this run, from `--fork`. Set once, before anything
/// resolves; later calls are ignored.
pub fn set_forks(forks: Vec<Fork>) {
    let _ = FORKS.set(forks);
}

/// The forks for this run: none unless `--fork` was given.
#[must_use]
pub fn forks() -> &'static [Fork] {
    FORKS.get().map_or(&[], Vec::as_slice)
}

/// Parses `--fork name=path`: the clutch `name` is replaced by the clutch
/// directory or project at `path`.
///
/// # Errors
///
/// Returns a message when it is not `name=path` or `path` is not a directory.
pub fn parse_fork(text: &str) -> Result<Fork, String> {
    let (name, path) = text
        .split_once('=')
        .filter(|(name, path)| !name.is_empty() && !path.is_empty())
        .ok_or_else(|| format!("--fork takes name=path, not `{text}`"))?;
    let path = fs::canonicalize(path)
        .ok()
        .filter(|path| path.is_dir())
        .ok_or_else(|| format!("--fork {name}: `{path}` is not a directory"))?;
    Ok(Fork {
        name: name.to_owned(),
        path,
    })
}

/// Resolves `direct` against the store, with this run's forks packed into
/// the fork cache under the store root.
///
/// # Errors
///
/// Returns a message as [`resolve_with`] does.
pub fn resolve_closure(
    direct: &BTreeMap<String, Declared>,
    project: Option<&Path>,
) -> Result<Resolved, String> {
    let fork_store = Store::new(default_root()?.join("cache").join("forks"));
    resolve_with(
        direct,
        &store_for(project)?,
        offline(),
        forks(),
        &fork_store,
    )
}

/// The shared store, taking what it lacks from the `clutch/` folder of the
/// working directory's project, then of the installation.
fn store() -> Result<Store, String> {
    store_for(project_root().ok().as_deref())
}

pub(crate) fn store_for(project: Option<&Path>) -> Result<Store, String> {
    let home = slug_home();
    default_root().map(|root| Store::new(root).with_vendored(vendored(project, home.as_deref())))
}

/// The `clutch/` folders that may hold a project's archives, in the order
/// they are searched.
pub(crate) fn vendored(project: Option<&Path>, home: Option<&Path>) -> Vec<PathBuf> {
    [project, home]
        .into_iter()
        .flatten()
        .map(|root| root.join("clutch"))
        .collect()
}

pub(crate) fn offline() -> bool {
    env::var_os("SLUG_OFFLINE").is_some_and(|value| !value.is_empty())
}

/// The root of the project the working directory is in.
pub(crate) fn project_root() -> Result<PathBuf, String> {
    ProgramLayout::discover(Path::new("."))
        .project()
        .map(Path::to_path_buf)
        .ok_or_else(|| format!("not in a project: no {PROJECT_FILE} here or above"))
}

fn read_document(root: &Path) -> Result<DocumentMut, String> {
    let path = root.join(PROJECT_FILE);
    fs::read_to_string(&path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?
        .parse::<DocumentMut>()
        .map_err(|error| format!("invalid TOML in {}: {error}", path.display()))
}

fn write_document(root: &Path, document: &DocumentMut) -> Result<(), String> {
    let path = root.join(PROJECT_FILE);
    fs::write(&path, document.to_string())
        .map_err(|error| format!("cannot write {}: {error}", path.display()))
}

/// Fetches `source`, a path or `file:` URL, into the store; its hash and
/// the stored archive.
fn install(source: &str) -> Result<(String, PathBuf), String> {
    let bytes = fetch(source)?;
    let sha256 = sha256_hex(&bytes);
    let path = store()?.insert(&bytes, &sha256)?;
    Ok((sha256, path))
}

/// The stored archive for `slug run url`, and its hash. With `expected`, a
/// stored archive of that hash is used without fetching, and a fetched one
/// must have it; without it the address is fetched every time, over `https:`
/// all the way.
///
/// # Errors
///
/// Returns a message when `expected` is not a hash, the archive is needed
/// offline, cannot be fetched, has another hash, or cannot be stored.
pub fn fetch_remote(url: &str, expected: Option<&str>) -> Result<(PathBuf, String), String> {
    let store = store()?;
    if let Some(sha256) = expected {
        store.path_of(sha256)?;
        if store.holds(sha256) {
            let dependency = Dependency {
                url: url.to_owned(),
                sha256: sha256.to_owned(),
            };
            let path = store.ensure(url, &dependency, offline())?;
            return Ok((path, dependency.sha256));
        }
    }
    if offline() {
        let why = if expected.is_some() {
            "the store lacks it"
        } else {
            "without `#sha256=<hash>` the address is always fetched"
        };
        return Err(format!("cannot fetch {url}: offline mode is on, and {why}"));
    }
    let bytes = if expected.is_some() {
        fetch(url)?
    } else {
        fetch_https(url)?
    };
    let sha256 = expected.map_or_else(|| sha256_hex(&bytes), str::to_owned);
    let path = store
        .insert(&bytes, &sha256)
        .map_err(|message| format!("{url}: {message}"))?;
    Ok((path, sha256))
}

/// The address to record for `source`: a local path made absolute, so it
/// means the same from anywhere.
fn recorded_address(source: &str) -> String {
    if source.contains("://") {
        return source.to_owned();
    }
    fs::canonicalize(source).map_or_else(|_| source.to_owned(), |path| path.display().to_string())
}

/// `slug add` with its arguments: several clutches, each pinned in turn under
/// its own name, or one with a label. Of two arguments the second is a label
/// unless it names a clutch or is an archive's address.
///
/// # Errors
///
/// Returns the first failure of [`add`], after the report of those already
/// pinned, which stay.
pub fn add_each(arguments: &[&str]) -> Result<String, String> {
    let mut used = BTreeMap::new();
    if let [source, label] = arguments
        && !names_another(label)?
    {
        let report = add(source, Some(label), &mut used)?;
        return Ok(report + &undeclared(&used)?);
    }
    let mut added = Vec::new();
    for source in arguments {
        match add(source, None, &mut used) {
            Ok(report) => added.push(report),
            Err(message) if added.is_empty() => return Err(message),
            Err(message) => return Err(format!("{message}\nbefore that:\n{}", added.join("\n"))),
        }
    }
    Ok(added.join("\n") + &undeclared(&used)?)
}

/// What the clutches just added import: each label, with its identity and the
/// clutch that imports it.
type Used = BTreeMap<String, (String, String)>;

/// A line for each clutch in `used` that the project does not declare, under
/// that label or another: its own sources cannot import it.
fn undeclared(used: &Used) -> Result<String, String> {
    let dependencies = read_project_dependencies(&project_root()?)?;
    let ids = dependencies
        .iter()
        .map(|(label, declared)| declared.id(label))
        .collect::<BTreeSet<_>>();
    let mut out = String::new();
    for (name, (id, user)) in used {
        if !dependencies.contains_key(name) && !ids.contains(id) {
            let _ = write!(
                out,
                "\n`{user}` uses `{name}`; to import its modules too, run `slug add {name}`"
            );
        }
    }
    Ok(out)
}

/// Whether `argument`, in a label's place, is a second clutch to add.
fn names_another(argument: &str) -> Result<bool, String> {
    if argument.contains(['/', '\\']) || argument.ends_with(".clutch") {
        return Ok(true);
    }
    let catalogued = match slug_home() {
        Some(home) => Catalogue::read(&home)?.is_some_and(|c| c.entry(argument).is_some()),
        None => false,
    };
    Ok(catalogued
        || store_for(Some(&project_root()?))?
            .local_clutch(argument)
            .is_some())
}

/// `slug add <name|archive> [label]`: pins a clutch of the catalogue, or an
/// archive, as a dependency of the project. The label defaults to the
/// clutch's name.
///
/// # Errors
///
/// A clutch the project already pins, under any label, is reported and left as
/// it is.
///
/// # Errors
///
/// Returns a message when not in a project, the name is not in the catalogue,
/// the archive cannot be read or is not a clutch, the label already names
/// another dependency, or the closure would conflict; `project.toml` is left
/// alone then.
fn add(source: &str, label: Option<&str>, used: &mut Used) -> Result<String, String> {
    let root = project_root()?;
    if let Some(label) = label {
        check_label(label)?;
    }
    let (declared, path) = if names_a_clutch(source) {
        declare_by_name(&root, source)?
    } else {
        let (sha256, path) = install(source)?;
        let url = recorded_address(source);
        (Declared::Pinned(Dependency { url, sha256 }), path)
    };
    let info = read_clutch_info(&path).map_err(|message| format!("{source}: {message}"))?;
    let label = label.map_or_else(|| info.name.clone(), str::to_owned);
    let mut dependencies = read_project_dependencies(&root)?;
    if let Some((existing, _)) = dependencies.iter().find(|(existing, other)| {
        declared
            .pinned()
            .is_some_and(|_| other.id(existing) == declared.id(&label))
    }) {
        return Ok(format!(
            "{} is already a dependency, as `{existing}`; not added",
            info.name
        ));
    }
    if declared == Declared::Local && label != info.name {
        return Err(format!(
            "{} has no hash, so it is declared under its own name",
            info.name
        ));
    }
    if dependencies.contains_key(&label) {
        return Err(format!(
            "`{label}` is already a dependency; pass another label to add {} beside it",
            info.name
        ));
    }
    dependencies.insert(label.clone(), declared.clone());
    resolve(&dependencies, &store()?, offline())?;

    write_pin(&root, &label, &declared)?;
    for (other, pin) in &info.dependencies {
        used.insert(other.clone(), (pin.id(other), info.name.clone()));
    }
    let version = info.version.map_or_else(String::new, |v| format!(" {v}"));
    let source = match &declared {
        Declared::Pinned(dependency) => format!("sha256:{}", dependency.sha256),
        Declared::Local => format!("the source in {}", path.display()),
    };
    let mut out = format!("added `{label}`: {}{version} {source}", info.name);
    if let Some(native) = &info.native {
        let _ = write!(
            out,
            "\n{}\n`{}` runs native code with your full authority",
            native_summary(native),
            info.name
        );
    }
    note_documentation(&mut out, &root);
    Ok(out)
}

/// Rewrites the project's documentation, adding to `out` what it could not.
pub(crate) fn note_documentation(out: &mut String, root: &Path) {
    for note in documentation::write(root) {
        let _ = write!(out, "\n{note}");
    }
}

/// Writes `dependency` into the `[dependencies]` of the project at `root`.
fn write_pin(root: &Path, label: &str, declared: &Declared) -> Result<(), String> {
    let mut document = read_document(root)?;
    let table = document
        .entry("dependencies")
        .or_insert_with(|| {
            let mut table = Table::new();
            table.set_implicit(true);
            Item::Table(table)
        })
        .as_table_mut()
        .ok_or_else(|| format!("`dependencies` in {PROJECT_FILE} must be a table"))?;
    let mut entry = Table::new();
    if let Some(dependency) = declared.pinned() {
        entry["url"] = value(&dependency.url);
        entry["sha256"] = value(&dependency.sha256);
    }
    table.insert(label, Item::Table(entry));
    // Never write what running the project would refuse.
    check_project_dependencies(&document.to_string())
        .map_err(|message| format!("cannot add `{label}`: {message}"))?;
    write_document(root, &document)
}

/// Declares `name` in the project at `root`, which has no dependencies yet.
pub(crate) fn declare_standard(root: &Path, name: &str) -> Result<(), String> {
    let (declared, _) = declare_by_name(root, name)?;
    write_pin(root, name, &declared)
}

/// How the project at `root` declares the clutch named `name`, and where it
/// is: its own `clutch/` directory, else the catalogue's pin, else, in a
/// checkout, which has no catalogue, the installation's directory.
fn declare_by_name(root: &Path, name: &str) -> Result<(Declared, PathBuf), String> {
    let own = store_for(Some(root))?.local_clutch(name);
    let released = slug_home().is_some_and(|home| home.join(CATALOGUE_FILE).is_file());
    let in_project = own
        .as_deref()
        .is_some_and(|path| path.starts_with(root.join("clutch")));
    match own {
        Some(path) if in_project || !released => Ok((Declared::Local, path)),
        _ => {
            let (dependency, path) = from_catalogue(name)?;
            Ok((Declared::Pinned(dependency), path))
        }
    }
}

/// Whether `source` is a catalogue name, rather than an address or a path.
fn names_a_clutch(source: &str) -> bool {
    !source.contains("://")
        && !source.contains(['/', '\\'])
        && !source.ends_with(".clutch")
        && !Path::new(source).exists()
}

/// The catalogue's pin of `name`, and the archive fetched and checked.
fn from_catalogue(name: &str) -> Result<(Dependency, PathBuf), String> {
    let by_path = "pass an archive's path or URL instead";
    let catalogue = match slug_home() {
        Some(home) => Catalogue::read(&home)?,
        None => None,
    }
    .ok_or_else(|| format!("there is no catalogue to find `{name}` in; {by_path}"))?;
    let Some(entry) = catalogue.entry(name) else {
        let close = suggest_module_names(name, catalogue.names())
            .into_iter()
            .map(|name| format!("`{name}`"))
            .collect::<Vec<_>>();
        let hint = if close.is_empty() {
            by_path.to_owned()
        } else {
            format!("did you mean {}?", close.join(" or "))
        };
        return Err(format!("`{name}` is not in the catalogue; {hint}"));
    };
    let path = catalogue.fetch(name, &store()?, offline())?;
    Ok((entry.dependency.clone(), path))
}

/// `slug remove <label>`: drops a dependency from the project.
///
/// # Errors
///
/// Returns a message when not in a project or `label` is not a dependency.
pub fn remove(label: &str) -> Result<String, String> {
    let root = project_root()?;
    let mut document = read_document(&root)?;
    let removed = document
        .get_mut("dependencies")
        .and_then(Item::as_table_mut)
        .and_then(|table| table.remove(label));
    if removed.is_none() {
        let known = read_project_dependencies(&root)?
            .into_keys()
            .map(|label| format!("`{label}`"))
            .collect::<Vec<_>>();
        return Err(if known.is_empty() {
            format!("`{label}` is not a dependency: the project has none")
        } else {
            format!(
                "`{label}` is not a dependency; this project's are {}",
                known.join(", ")
            )
        });
    }
    if document
        .get("dependencies")
        .and_then(Item::as_table)
        .is_some_and(Table::is_empty)
    {
        document.remove("dependencies");
    }
    write_document(&root, &document)?;
    let mut out = format!("removed `{label}`");
    note_documentation(&mut out, &root);
    Ok(out)
}

fn resolve_project() -> Result<Resolved, String> {
    let root = project_root()?;
    resolve_closure(&read_project_dependencies(&root)?, Some(&root))
}

/// `slug deps fetch`: brings the whole closure into the store, so a later
/// run needs no network; with `all_platforms`, the libraries other
/// platforms link too.
///
/// # Errors
///
/// Returns a message when resolution or a fetch fails.
pub fn deps_fetch(all_platforms: bool) -> Result<String, String> {
    let root = project_root()?;
    let resolved = resolve_project()?;
    let store = store()?;
    let host = current_platform().ok();
    let mut libraries = BTreeSet::new();
    for clutch in &resolved.clutches {
        let Some(native) = &clutch.native else {
            continue;
        };
        for (platform, link) in &native.linked {
            if all_platforms {
                fetch_linked(link, platform, &clutch.name, &store, offline())?;
            }
            if all_platforms || host == Some(platform.as_str()) {
                libraries.insert(link.sha256.as_str());
            }
        }
    }
    // A local clutch is used in place, not stored.
    let stored = resolved
        .clutches
        .iter()
        .filter(|clutch| !clutch.id.starts_with("local:"));
    let count = stored.count() + libraries.len();
    let mut out = format!("{count} clutches in the store");
    // After the fetch: the documentation is made from what is here.
    note_documentation(&mut out, &root);
    Ok(out)
}

/// What to say of a native clutch: its platforms, and the one used here.
fn native_summary(native: &NativeInfo) -> String {
    let host = current_platform().unwrap_or("unsupported");
    let used = if native.linked.contains_key(host) {
        "linked"
    } else {
        "embedded"
    };
    format!(
        "native: {}; this platform is {host}, {used}",
        native.platforms().join(", ")
    )
}

/// `slug deps tree`: the closure, each clutch with the modules it provides.
///
/// # Errors
///
/// Returns a message when resolution fails.
pub fn deps_tree() -> Result<String, String> {
    let root = project_root()?;
    let direct = read_project_dependencies(&root)?;
    if direct.is_empty() {
        return Ok("no dependencies".into());
    }
    let resolved = resolve_closure(&direct, project_root().ok().as_deref())?;
    let by_hash = resolved
        .clutches
        .iter()
        .map(|clutch| (clutch.id.as_str(), clutch))
        .collect::<BTreeMap<_, _>>();
    let mut out = String::new();
    let mut shown = BTreeSet::new();
    for (label, declared) in &direct {
        let id = declared.id(label);
        let id = resolved.aliases.get(&id).unwrap_or(&id);
        tree_line(&mut out, 0, label, id, &by_hash, &mut shown);
    }
    for replaced in &resolved.replaced {
        let version = |v: Option<_>| v.map_or_else(String::new, |v: ClutchVersion| format!(" {v}"));
        let _ = writeln!(
            out,
            "`{}` pins {}{}; this project's{} is used",
            replaced.via,
            replaced.name,
            version(replaced.pinned),
            version(replaced.used)
        );
    }
    Ok(out.trim_end().to_owned())
}

/// ` (packed with Slug 0.10.0)`, or nothing for a directory or an archive
/// that does not say.
fn packed_with(version: Option<ClutchVersion>) -> String {
    version.map_or_else(String::new, |v| format!(" (packed with Slug {v})"))
}

fn tree_line(
    out: &mut String,
    depth: usize,
    label: &str,
    sha256: &str,
    by_hash: &BTreeMap<&str, &slug_desktop_loader::resolve::ResolvedClutch>,
    shown: &mut BTreeSet<String>,
) {
    let Some(clutch) = by_hash.get(sha256) else {
        return;
    };
    let version = clutch.version.map_or_else(String::new, |v| format!(" {v}"));
    let version = format!("{version}{}", packed_with(clutch.packed_with));
    let indent = "  ".repeat(depth);
    let first = shown.insert(sha256.to_owned());
    let repeat = if first { "" } else { " (shown above)" };
    let fork = clutch
        .forked_from
        .as_ref()
        .map_or_else(String::new, |path| format!(" (fork of {})", path.display()));
    let source = if sha256.starts_with("local:") {
        "local".to_owned()
    } else {
        format!("sha256:{}", &sha256[..12])
    };
    let _ = writeln!(
        out,
        "{indent}{label}: {}{version} {source}{fork}{repeat}",
        clutch.name
    );
    if !first {
        return;
    }
    if let Some(native) = &clutch.native {
        let _ = writeln!(out, "{indent}  {}", native_summary(native));
    }
    if let Ok(modules) = ClutchRepository::from_clutch(&clutch.path) {
        let mut names = modules.module_names().collect::<Vec<_>>();
        names.sort_unstable();
        // A clutch with only a program provides nothing to import.
        if !names.is_empty() {
            let _ = writeln!(out, "{indent}  provides {}", names.join(", "));
        }
    }
    for (nested, hash) in &clutch.dependencies {
        tree_line(out, depth + 1, nested, hash, by_hash, shown);
    }
}

/// `slug repo install <archive>`: puts an archive in the store.
///
/// # Errors
///
/// Returns a message when the archive cannot be read or is not a clutch.
pub fn repo_install(source: &str) -> Result<String, String> {
    let (sha256, path) = install(source)?;
    let info = read_clutch_info(&path).map_err(|message| {
        let _ = fs::remove_file(&path);
        format!("{source}: {message}")
    })?;
    let version = info.version.map_or_else(String::new, |v| format!(" {v}"));
    let version = format!("{version}{}", packed_with(info.packed_with));
    Ok(format!("{}{version} sha256:{sha256}", info.name))
}

/// `slug repo list`, or `slug repo find <name>` with `name`: the stored
/// archives, each with its name and version.
///
/// # Errors
///
/// Returns a message when the store cannot be read.
pub fn repo_list(name: Option<&str>) -> Result<String, String> {
    let store = store()?;
    let mut lines = Vec::new();
    for sha256 in store.list()? {
        let path = store.path_of(&sha256)?;
        let (clutch, version) = read_clutch_info(&path).map_or_else(
            |_| ("(unreadable)".to_owned(), String::new()),
            |info| {
                (
                    info.name,
                    format!(
                        "{}{}",
                        info.version.map_or_else(String::new, |v| format!(" {v}")),
                        packed_with(info.packed_with)
                    ),
                )
            },
        );
        if name.is_none_or(|name| clutch.contains(name)) {
            lines.push(format!("{clutch}{version} sha256:{sha256}"));
        }
    }
    lines.sort();
    Ok(if lines.is_empty() {
        "no archives".into()
    } else {
        lines.join("\n")
    })
}

/// `slug repo purge --all|<hash>...`: removes archives from the store. They
/// are fetched again when a project needs them.
///
/// # Errors
///
/// Returns a message when asked for nothing, or an archive cannot be removed.
pub fn repo_purge(arguments: &[String]) -> Result<String, String> {
    let store = store()?;
    let hashes = match arguments {
        [] => return Err("purge needs `--all` or the hashes to remove".into()),
        [all] if all == "--all" => store.list()?,
        hashes => hashes
            .iter()
            .map(|hash| hash.strip_prefix("sha256:").unwrap_or(hash).to_owned())
            .collect(),
    };
    for hash in &hashes {
        store.path_of(hash)?;
    }
    // A failure, such as a library in use, does not stop the rest.
    let mut removed = 0;
    let mut failure = None;
    for hash in &hashes {
        let held = store.contains(hash);
        if let Err(message) = store.remove(hash) {
            failure.get_or_insert(message);
        }
        if held && !store.contains(hash) {
            removed += 1;
        }
    }
    if arguments == ["--all"]
        && let Err(message) = store.clear_library_cache()
    {
        failure.get_or_insert(message);
    }
    match failure {
        None => Ok(format!("removed {removed} archives")),
        Some(message) => Err(format!("removed {removed} archives, but {message}")),
    }
}
