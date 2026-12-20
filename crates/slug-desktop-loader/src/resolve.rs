//! Resolving a project's pinned dependencies to the clutches that provide
//! its modules.
//!
//! Each dependency is an archive named by its hash. Its own `[dependencies]`
//! pin its further dependencies, so the closure is the walk from the
//! project's entries and needs no second record. Every module has one
//! provider in the whole closure, and two archives of one name and version
//! with different hashes are an error.

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    path::{Path, PathBuf},
};

use crate::{
    clutch::{
        ClutchInfo, ClutchRepository, ClutchRepositoryError, ClutchVersion, Declared, Dependency,
        NativeInfo, current_platform, pack_fork, rebase_dependencies,
    },
    read_clutch_info,
    store::{Store, sha256_hex},
};

/// One archive in a resolved closure.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedClutch {
    /// The labels from the project to this archive, `markdown` or
    /// `markdown > json`: the first way it was reached.
    pub via: String,
    pub name: String,
    pub version: Option<ClutchVersion>,
    /// The version of Slug that packed the archive.
    pub packed_with: Option<ClutchVersion>,
    /// The archive's hash, or `local:<name>` for a directory, which has
    /// none.
    pub id: String,
    /// The archive in the store, or a local clutch's directory.
    pub path: PathBuf,
    /// The labels and ids of the dependencies it declares.
    pub dependencies: BTreeMap<String, String>,
    /// The directory this archive was packed from, for a local fork, whose
    /// hash was not pinned or verified.
    pub forked_from: Option<PathBuf>,
    /// The platforms it has libraries for, if it has native code.
    pub native: Option<NativeInfo>,
}

/// A local checkout that replaces the dependency of its name for one run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Fork {
    /// The `name` of the clutch it replaces, wherever it is in the closure.
    pub name: String,
    /// A clutch directory, or a project.
    pub path: PathBuf,
}

/// A fork packed into the fork store.
struct PackedFork {
    sha256: String,
    path: PathBuf,
    info: ClutchInfo,
    source: PathBuf,
}

/// Packs each fork as `slug pack` would, into `store`, so a fork is an
/// archive named by its hash like any dependency.
fn pack_forks(forks: &[Fork], store: &Store) -> Result<BTreeMap<String, PackedFork>, String> {
    let mut packed = BTreeMap::new();
    for fork in forks {
        let archive =
            pack_fork(&fork.path).map_err(|message| format!("--fork {}: {message}", fork.name))?;
        if archive.info.name != fork.name {
            return Err(format!(
                "--fork {}: {} is the clutch `{}`, not `{}`",
                fork.name,
                fork.path.display(),
                archive.info.name,
                fork.name
            ));
        }
        let sha256 = sha256_hex(&archive.bytes);
        let path = store.insert(&archive.bytes, &sha256)?;
        // What the fork pins by a relative path is relative to the fork.
        let mut info = archive.info;
        rebase_dependencies(&mut info.dependencies, &fork.path);
        if packed
            .insert(
                fork.name.clone(),
                PackedFork {
                    sha256,
                    path,
                    info,
                    source: fork.path.clone(),
                },
            )
            .is_some()
        {
            return Err(format!("--fork {} is given twice", fork.name));
        }
    }
    Ok(packed)
}

/// Which dependency archives each importer may import from: a project sees
/// the modules of its direct dependencies only, and a dependency those of
/// the dependencies it declares.
#[derive(Clone, Debug, Default)]
pub struct DependencyScopes {
    /// What the project, or any importer outside the closure, may import.
    project: Vec<PathBuf>,
    /// Each archive of the closure, by path: how it was reached, its name,
    /// and what it may import besides itself.
    archives: BTreeMap<PathBuf, Scope>,
}

#[derive(Clone, Debug)]
struct Scope {
    via: String,
    name: String,
    imports: Vec<PathBuf>,
}

impl DependencyScopes {
    /// The name of the dependency whose archive is at `provider`.
    #[must_use]
    pub fn name_of(&self, provider: &std::path::Path) -> Option<&str> {
        self.archives.get(provider).map(|scope| scope.name.as_str())
    }

    /// Whether code in the archive at `importer`, or outside the closure
    /// when `None` or not one of its archives, may import a module that
    /// `provider` provides. A provider outside the closure is always
    /// allowed: this governs dependencies only.
    ///
    /// # Errors
    ///
    /// Returns a message naming the provider and who has not declared it.
    pub fn check(
        &self,
        importer: Option<&std::path::Path>,
        provider: &std::path::Path,
        module: &str,
    ) -> Result<(), String> {
        let Some(target) = self.archives.get(provider) else {
            return Ok(());
        };
        let scope = importer.and_then(|importer| self.archives.get(importer));
        let (allowed, who, declared_in) = match (importer, scope) {
            (Some(importer), Some(scope)) => {
                if importer == provider {
                    return Ok(());
                }
                (
                    &scope.imports,
                    format!("`{}` ({})", scope.via, scope.name),
                    format!("the `[dependencies]` of `{}`", scope.name),
                )
            }
            _ => (
                &self.project,
                "this project".to_owned(),
                "`[dependencies]` in project.toml".to_owned(),
            ),
        };
        if allowed.iter().any(|path| path == provider) {
            return Ok(());
        }
        Err(format!(
            "module `{module}` comes from `{}` ({}), which {who} does not depend on directly; \
             add it to {declared_in}",
            target.via, target.name
        ))
    }
}

/// A transitive pin the project's own pin of the same clutch replaced.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Replaced {
    /// The labels from the project to the pin.
    pub via: String,
    pub name: String,
    /// The version pinned there, and the project's, used instead.
    pub pinned: Option<ClutchVersion>,
    pub used: Option<ClutchVersion>,
}

/// A project's dependency closure, indexed.
#[derive(Debug)]
pub struct Resolved {
    /// The modules of every archive in the closure.
    pub repository: ClutchRepository,
    /// The archives, the project's own dependencies first, each once.
    pub clutches: Vec<ResolvedClutch>,
    /// Who may import from which archive.
    pub scopes: DependencyScopes,
    /// The transitive pins the project's own dependencies replaced.
    pub replaced: Vec<Replaced>,
    /// For each pinned hash that was replaced, the hash used in its place.
    pub aliases: BTreeMap<String, String>,
}

/// As [`resolve_with`], without forks.
///
/// # Errors
///
/// As [`resolve_with`].
pub fn resolve(
    direct: &BTreeMap<String, Declared>,
    store: &Store,
    offline: bool,
) -> Result<Resolved, String> {
    resolve_with(direct, store, offline, &[], store)
}

/// `store`, which also looks beside each fork for what it declares by name.
fn beside_forks(store: &Store, forks: &BTreeMap<String, PackedFork>) -> Store {
    // A clutch directory's neighbours, or a project's own `clutch/`.
    let beside = forks.values().filter_map(|fork| {
        if fork.source.extension().is_some_and(|ext| ext == "clutch") {
            fork.source.parent().map(Path::to_path_buf)
        } else {
            Some(fork.source.join("clutch"))
        }
    });
    store.clone().with_vendored(beside)
}

/// Where the clutch declared by the last label of `via` is, and what it
/// declares: a pinned archive in `store`, or a local directory. A fork of a
/// local one needs no directory to replace.
fn locate(
    via: &str,
    declared: &Declared,
    store: &Store,
    offline: bool,
    forks: &BTreeMap<String, PackedFork>,
) -> Result<(PathBuf, ClutchInfo), String> {
    let label = via.rsplit(" > ").next().unwrap_or(via);
    let read = |path: &Path| {
        read_clutch_info(path).map_err(|message| format!("dependency `{via}`: {message}"))
    };
    match declared {
        Declared::Pinned(dependency) => {
            let path = store.ensure(label, dependency, offline)?;
            let info = read(&path)?;
            // An archive's bytes must not come to mean another directory's.
            if let Some((label, _)) = info
                .dependencies
                .iter()
                .find(|(_, nested)| nested.pinned().is_none())
            {
                return Err(format!(
                    "dependency `{via}` is an archive, whose dependency `{label}` has no `sha256`"
                ));
            }
            Ok((path, info))
        }
        Declared::Local => {
            if let Some(fork) = forks.get(label) {
                return Ok((fork.path.clone(), fork.info.clone()));
            }
            let path = store.local_clutch(label).ok_or_else(|| {
                format!("dependency `{via}`: there is no clutch/{label}.clutch directory")
            })?;
            let info = read(&path)?;
            if info.name != label {
                return Err(format!(
                    "dependency `{via}`: {} is the clutch `{}`, not `{label}`",
                    path.display(),
                    info.name
                ));
            }
            Ok((path, info))
        }
    }
}

/// Fetches into `store` what the closure of `direct` needs, unless
/// `offline`, verifies every archive's hash, and indexes the modules.
///
/// # Errors
///
/// Returns a message when an archive is missing offline, cannot be fetched,
/// fails its hash, or is not a usable clutch; when two archives of one name
/// and version differ; or when two archives provide one module.
pub fn resolve_with(
    direct: &BTreeMap<String, Declared>,
    store: &Store,
    offline: bool,
    forks: &[Fork],
    fork_store: &Store,
) -> Result<Resolved, String> {
    let forks = pack_forks(forks, fork_store)?;
    let store = &beside_forks(store, &forks);
    let mut used = BTreeSet::new();
    let mut aliases = BTreeMap::new();
    // What the project itself pins, by clutch name: it decides for all.
    let mut project: BTreeMap<String, (String, Option<ClutchVersion>)> = BTreeMap::new();
    let mut replaced = Vec::new();
    let mut clutches: Vec<ResolvedClutch> = Vec::new();
    let mut seen = HashSet::new();
    let mut named: BTreeMap<(String, Option<ClutchVersion>), String> = BTreeMap::new();
    let mut queue = direct
        .iter()
        .map(|(label, dependency)| (label.clone(), dependency.clone()))
        .collect::<std::collections::VecDeque<_>>();
    let mut repository = ClutchRepository::default();
    while let Some((via, declared)) = queue.pop_front() {
        let label = via.rsplit(" > ").next().unwrap_or(&via);
        let mut id = declared.id(label);
        if !seen.insert(id.clone()) {
            continue;
        }
        // By name, a clutch the project declares is the project's.
        if declared == Declared::Local
            && via.contains(" > ")
            && let Some((chosen, _)) = project.get(label)
        {
            aliases.insert(id, chosen.clone());
            continue;
        }
        let (mut path, mut info) = locate(&via, &declared, store, offline, &forks)?;
        let mut forked_from = None;
        if let Some(fork) = forks.get(&info.name) {
            used.insert(info.name.clone());
            aliases.insert(id.clone(), fork.sha256.clone());
            // A fork that packs to the pinned bytes is already in `seen`,
            // as this dependency.
            if fork.sha256 != id && !seen.insert(fork.sha256.clone()) {
                continue;
            }
            path.clone_from(&fork.path);
            info = fork.info.clone();
            id.clone_from(&fork.sha256);
            forked_from = Some(fork.source.clone());
        }
        if !via.contains(" > ") {
            project.insert(info.name.clone(), (id.clone(), info.version));
        } else if let Some((chosen, used)) = project.get(&info.name)
            && *chosen != id
        {
            aliases.insert(id, chosen.clone());
            replaced.push(Replaced {
                via,
                name: info.name,
                pinned: info.version,
                used: *used,
            });
            continue;
        }
        if let Some(native) = &info.native {
            fetch_library(native, &info.name, store, offline)
                .map_err(|message| format!("dependency `{via}`: {message}"))?;
        }
        if let Some(first) = named.insert((info.name.clone(), info.version), id.clone()) {
            return Err(format!(
                "dependency `{via}` is {} {}, which is also pinned with a different hash: \
                 {first} and {id}",
                info.name,
                info.version.map_or_else(String::new, |v| v.to_string()),
            ));
        }
        let provided = ClutchRepository::from_clutch(&path)
            .map_err(|error| format!("dependency `{via}`: {error}"))?;
        repository = repository
            .layer(provided)
            .map_err(|error| explain(&error, &clutches, &via, &info.name))?;
        for (label, nested) in &info.dependencies {
            queue.push_back((format!("{via} > {label}"), nested.clone()));
        }
        clutches.push(ResolvedClutch {
            via,
            name: info.name,
            version: info.version,
            packed_with: info.packed_with,
            id,
            path,
            dependencies: info
                .dependencies
                .iter()
                .map(|(label, nested)| (label.clone(), nested.id(label)))
                .collect(),
            forked_from,
            native: info.native,
        });
    }
    check_forks_used(&forks, &used)?;
    apply_aliases(&mut clutches, &aliases);
    let scopes = scopes_of(direct, &aliases, &clutches);
    Ok(Resolved {
        repository,
        clutches,
        scopes,
        replaced,
        aliases,
    })
}

/// Every `--fork` must have replaced something.
fn check_forks_used(
    forks: &BTreeMap<String, PackedFork>,
    used: &BTreeSet<String>,
) -> Result<(), String> {
    match forks.keys().find(|name| !used.contains(*name)) {
        Some(unused) => Err(format!(
            "--fork {unused} matches no dependency of this project"
        )),
        None => Ok(()),
    }
}

/// What pinned a replaced clutch now means its replacement.
fn apply_aliases(clutches: &mut [ResolvedClutch], aliases: &BTreeMap<String, String>) {
    for clutch in clutches {
        for hash in clutch.dependencies.values_mut() {
            if let Some(used) = aliases.get(hash) {
                hash.clone_from(used);
            }
        }
    }
}

fn scopes_of(
    direct: &BTreeMap<String, Declared>,
    aliases: &BTreeMap<String, String>,
    clutches: &[ResolvedClutch],
) -> DependencyScopes {
    let by_hash = clutches
        .iter()
        .map(|clutch| {
            let path = std::fs::canonicalize(&clutch.path).unwrap_or_else(|_| clutch.path.clone());
            (clutch.id.as_str(), path)
        })
        .collect::<BTreeMap<_, _>>();
    let paths = |hashes: Vec<&str>| {
        hashes
            .into_iter()
            .filter_map(|hash| by_hash.get(hash).cloned())
            .collect::<Vec<_>>()
    };
    let archives = clutches
        .iter()
        .filter_map(|clutch| {
            let path = by_hash.get(clutch.id.as_str())?.clone();
            let imports = paths(clutch.dependencies.values().map(String::as_str).collect());
            Some((
                path,
                Scope {
                    via: clutch.via.clone(),
                    name: clutch.name.clone(),
                    imports,
                },
            ))
        })
        .collect();
    DependencyScopes {
        project: paths(
            direct
                .iter()
                .map(|(label, declared)| {
                    let id = declared.id(label);
                    aliases.get(&id).cloned().unwrap_or(id)
                })
                .collect::<Vec<_>>()
                .iter()
                .map(String::as_str)
                .collect(),
        ),
        archives,
    }
}

/// Brings the host's linked library into the store, so that a run finds it
/// there, and checks that there is a library for the host at all.
pub(crate) fn fetch_library(
    native: &NativeInfo,
    name: &str,
    store: &Store,
    offline: bool,
) -> Result<(), String> {
    let platform = current_platform()?;
    if let Some(link) = native.linked.get(platform) {
        fetch_linked(link, platform, name, store, offline)
    } else if native.embedded.iter().any(|embedded| embedded == platform) {
        Ok(())
    } else {
        Err(native.unsupported(platform))
    }
}

/// Fetches the library clutch `link` names for `platform` and checks that it
/// embeds that platform's library.
///
/// # Errors
///
/// Returns a message when it cannot be fetched, fails its hash, or has no
/// library of its own for `platform`.
pub fn fetch_linked(
    link: &Dependency,
    platform: &str,
    name: &str,
    store: &Store,
    offline: bool,
) -> Result<(), String> {
    let label = format!("{name} library for {platform}");
    let path = store.ensure(&label, link, offline)?;
    let embeds = read_clutch_info(&path)
        .map_err(|message| format!("{label}: {message}"))?
        .native
        .is_some_and(|native| native.embedded.iter().any(|e| e == platform));
    if embeds {
        Ok(())
    } else {
        Err(format!(
            "{label}: the clutch it links, sha256:{}, does not embed a library for that platform",
            link.sha256
        ))
    }
}

/// A layering conflict in terms of the dependencies, not store paths.
fn explain(
    error: &ClutchRepositoryError,
    clutches: &[ResolvedClutch],
    via: &str,
    name: &str,
) -> String {
    let ClutchRepositoryError::LayerConflict {
        name: module,
        first,
        ..
    } = error
    else {
        return format!("dependency `{via}`: {error}");
    };
    let earlier = clutches.iter().find(|clutch| {
        std::fs::canonicalize(&clutch.path).is_ok_and(|canonical| canonical == *first)
    });
    let first = earlier.map_or_else(
        || first.display().to_string(),
        |clutch| format!("`{}` ({})", clutch.via, clutch.name),
    );
    format!("module `{module}` is provided by both {first} and `{via}` ({name})")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::sha256_hex;
    use std::fs;

    /// [`super::resolve`] over pins alone.
    fn resolve(
        direct: &BTreeMap<String, Dependency>,
        store: &Store,
        offline: bool,
    ) -> Result<Resolved, String> {
        let declared = direct
            .iter()
            .map(|(label, pin)| (label.clone(), Declared::Pinned(pin.clone())))
            .collect();
        super::resolve(&declared, store, offline)
    }

    fn scratch(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("slug-resolve-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create scratch directory");
        path
    }

    /// Packs a clutch directory with `manifest` and one module `source`
    /// per provided module, into `out`, and returns its dependency entry.
    fn pack(out: &Path, name: &str, modules: &[&str], dependencies: &str) -> Dependency {
        let directory = out.join(format!("{name}.clutch"));
        fs::create_dir_all(&directory).expect("create clutch");
        let mut manifest =
            format!("name = \"{name}\"\nversion = \"1.0.0\"\n{dependencies}\n[modules]\n");
        for module in modules {
            manifest += &["\"", module, "\" = { source = \"", module, ".slug\" }\n"].concat();
            fs::write(
                directory.join(format!("{module}.slug")),
                "export val x = 1\n",
            )
            .expect("write module");
        }
        fs::write(directory.join("clutch.toml"), manifest).expect("write manifest");
        let packed = crate::pack_clutch(&directory).expect("pack");
        let sha256 = sha256_hex(&packed.bytes);
        let archive = out.join(format!("{name}-{sha256}.archive"));
        fs::write(&archive, &packed.bytes).expect("write archive");
        Dependency {
            url: archive.display().to_string(),
            sha256,
        }
    }

    fn entry(dependency: &Dependency) -> String {
        format!(
            "{{ url = \"{}\", sha256 = \"{}\" }}",
            dependency.url, dependency.sha256
        )
    }

    #[test]
    fn walks_the_closure_and_indexes_every_module() {
        let root = scratch("closure");
        let json = pack(&root, "json", &["lib.json"], "");
        let markdown = pack(
            &root,
            "markdown",
            &["lib.markdown"],
            &format!("[dependencies]\njson = {}\n", entry(&json)),
        );
        let store = Store::new(root.join("store"));
        let direct = BTreeMap::from([("md".to_owned(), markdown.clone())]);
        let resolved = resolve(&direct, &store, false).expect("resolve");
        let names = resolved
            .clutches
            .iter()
            .map(|clutch| (clutch.via.as_str(), clutch.name.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(names, [("md", "markdown"), ("md > json", "json")]);
        assert!(store.contains(&json.sha256) && store.contains(&markdown.sha256));
        fs::remove_dir_all(root).expect("clean up");
    }

    #[test]
    fn two_archives_providing_one_module_conflict() {
        let root = scratch("conflict");
        let first = pack(&root, "first", &["lib.same"], "");
        let second = pack(&root, "second", &["lib.same"], "");
        let store = Store::new(root.join("store"));
        let direct = BTreeMap::from([("a".to_owned(), first), ("b".to_owned(), second)]);
        let error = resolve(&direct, &store, false).expect_err("conflict");
        assert!(
            error.contains("module `lib.same` is provided by both `a` (first) and `b` (second)"),
            "{error}"
        );
        fs::remove_dir_all(root).expect("clean up");
    }

    #[test]
    fn a_wrong_hash_and_an_offline_miss_are_errors() {
        let root = scratch("verify");
        let good = pack(&root, "good", &["lib.good"], "");
        let store = Store::new(root.join("store"));
        let wrong = Dependency {
            sha256: sha256_hex(b"other"),
            ..good.clone()
        };
        let error = resolve(&BTreeMap::from([("g".to_owned(), wrong)]), &store, false)
            .expect_err("wrong hash");
        assert!(error.contains("expected sha256"), "{error}");
        let error = resolve(
            &BTreeMap::from([("g".to_owned(), good.clone())]),
            &store,
            true,
        )
        .expect_err("offline");
        assert!(error.contains("offline"), "{error}");
        resolve(&BTreeMap::from([("g".to_owned(), good)]), &store, false).expect("online");
        fs::remove_dir_all(root).expect("clean up");
    }

    #[test]
    fn the_projects_own_pin_decides_for_every_dependency() {
        let root = scratch("project-decides");
        let old = pack(&root.join("old"), "base", &["lib.base"], "");
        let new = pack(&root.join("new"), "base", &["lib.base", "lib.extra"], "");
        let uses_old = pack(
            &root,
            "mid",
            &["lib.mid"],
            &format!("[dependencies]\nbase = {}\n", entry(&old)),
        );
        let uses_new = pack(
            &root,
            "other",
            &["lib.other"],
            &format!("[dependencies]\nbase = {}\n", entry(&new)),
        );
        let store = Store::new(root.join("store"));

        // Two transitive pins disagree, and the project says nothing.
        let mut direct = BTreeMap::from([
            ("mid".to_owned(), uses_old.clone()),
            ("other".to_owned(), uses_new),
        ]);
        let error = resolve(&direct, &store, false).expect_err("undecided");
        assert!(
            error.contains("different hash") || error.contains("provided by both"),
            "{error}"
        );

        // The project pins one: every clutch uses it.
        direct.insert("base".to_owned(), new.clone());
        let resolved = resolve(&direct, &store, false).expect("decided");
        let hashes = resolved
            .clutches
            .iter()
            .filter(|clutch| clutch.name == "base")
            .map(|clutch| clutch.id.clone())
            .collect::<Vec<_>>();
        assert_eq!(hashes, std::slice::from_ref(&new.sha256));
        assert_eq!(resolved.replaced.len(), 1, "{:?}", resolved.replaced);
        assert_eq!(resolved.replaced[0].via, "mid > base");
        let mid = resolved
            .clutches
            .iter()
            .find(|clutch| clutch.name == "mid")
            .expect("mid");
        assert_eq!(mid.dependencies["base"], new.sha256);
        fs::remove_dir_all(root).expect("clean up");
    }
}
