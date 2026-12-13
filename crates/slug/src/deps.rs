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

use slug_desktop_loader::{
    ClutchRepository, ClutchVersion, Dependency, NativeInfo, PROJECT_FILE,
    catalogue::Catalogue,
    clutch::{check_label, check_project_dependencies, current_platform},
    read_clutch_info, read_project_dependencies,
    resolve::{Fork, Resolved, fetch_linked, resolve, resolve_with},
    store::{Store, default_root, fetch, sha256_hex},
};
use slug_loader::suggest_module_names;
use toml_edit::{DocumentMut, Item, Table, value};

use crate::{ProgramLayout, host::slug_home};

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
    direct: &BTreeMap<String, Dependency>,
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

fn store_for(project: Option<&Path>) -> Result<Store, String> {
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

/// The address to record for `source`: a local path made absolute, so it
/// means the same from anywhere.
fn recorded_address(source: &str) -> String {
    if source.contains("://") {
        return source.to_owned();
    }
    fs::canonicalize(source).map_or_else(|_| source.to_owned(), |path| path.display().to_string())
}

/// `slug add <name|archive> [label]`: pins a clutch of the catalogue, or an
/// archive, as a dependency of the project. The label defaults to the
/// clutch's name.
///
/// # Errors
///
/// Returns a message when not in a project, the name is not in the catalogue,
/// the archive cannot be read or is not a clutch, the label or archive is
/// already a dependency, or the closure would conflict; `project.toml` is left
/// alone then.
pub fn add(source: &str, label: Option<&str>) -> Result<String, String> {
    let root = project_root()?;
    if let Some(label) = label {
        check_label(label)?;
    }
    let (dependency, path) = if names_a_clutch(source) {
        from_catalogue(source)?
    } else {
        let (sha256, path) = install(source)?;
        let url = recorded_address(source);
        (Dependency { url, sha256 }, path)
    };
    let sha256 = dependency.sha256.clone();
    let info = read_clutch_info(&path).map_err(|message| format!("{source}: {message}"))?;
    let label = label.map_or_else(|| info.name.clone(), str::to_owned);
    let mut dependencies = read_project_dependencies(&root)?;
    if let Some((existing, _)) = dependencies.iter().find(|(_, d)| d.sha256 == sha256) {
        return Err(format!(
            "{} is already a dependency, as `{existing}`",
            info.name
        ));
    }
    if dependencies.contains_key(&label) {
        return Err(format!(
            "`{label}` is already a dependency; pass another label to add {} beside it",
            info.name
        ));
    }
    dependencies.insert(label.clone(), dependency.clone());
    resolve(&dependencies, &store()?, offline())?;

    write_pin(&root, &label, &dependency)?;
    let version = info.version.map_or_else(String::new, |v| format!(" {v}"));
    let mut out = format!("added `{label}`: {}{version} sha256:{sha256}", info.name);
    if let Some(native) = &info.native {
        let _ = write!(
            out,
            "\n{}\n`{}` runs native code with your full authority",
            native_summary(native),
            info.name
        );
    }
    Ok(out)
}

/// Writes `dependency` into the `[dependencies]` of the project at `root`.
fn write_pin(root: &Path, label: &str, dependency: &Dependency) -> Result<(), String> {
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
    entry["url"] = value(&dependency.url);
    entry["sha256"] = value(&dependency.sha256);
    table.insert(label, Item::Table(entry));
    // Never write what running the project would refuse.
    check_project_dependencies(&document.to_string())
        .map_err(|message| format!("cannot add `{label}`: {message}"))?;
    write_document(root, &document)
}

/// Pins the catalogue's `name`, fetched and checked, in the project at
/// `root`, which has no dependencies yet.
pub(crate) fn pin_from_catalogue(root: &Path, name: &str) -> Result<(), String> {
    let (dependency, _) = from_catalogue(name)?;
    write_pin(root, name, &dependency)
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
    Ok(format!("removed `{label}`"))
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
    let count = resolved.clutches.len() + libraries.len();
    Ok(format!("{count} clutches in the store"))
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
        .map(|clutch| (clutch.sha256.as_str(), clutch))
        .collect::<BTreeMap<_, _>>();
    let mut out = String::new();
    let mut shown = BTreeSet::new();
    for (label, dependency) in &direct {
        let sha256 = resolved
            .aliases
            .get(&dependency.sha256)
            .unwrap_or(&dependency.sha256);
        tree_line(&mut out, 0, label, sha256, &by_hash, &mut shown);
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
    let indent = "  ".repeat(depth);
    let first = shown.insert(sha256.to_owned());
    let repeat = if first { "" } else { " (shown above)" };
    let fork = clutch
        .forked_from
        .as_ref()
        .map_or_else(String::new, |path| format!(" (fork of {})", path.display()));
    let _ = writeln!(
        out,
        "{indent}{label}: {}{version} sha256:{}{fork}{repeat}",
        clutch.name,
        &sha256[..12]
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
        let _ = writeln!(out, "{indent}  provides {}", names.join(", "));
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
                    info.version.map_or_else(String::new, |v| format!(" {v}")),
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
