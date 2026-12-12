//! Resolving a project's pinned dependencies to the clutches that provide
//! its modules.
//!
//! Each dependency is an archive named by its hash. Its own `[dependencies]`
//! pin its further dependencies, so the closure is the walk from the
//! project's entries and needs no second record. Every module has one
//! provider in the whole closure, and two archives of one name and version
//! with different hashes are an error.

use std::{
    collections::{BTreeMap, HashSet},
    path::PathBuf,
};

use crate::{
    clutch::{ClutchRepository, ClutchRepositoryError, ClutchVersion, Dependency},
    read_clutch_info,
    store::Store,
};

/// One archive in a resolved closure.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedClutch {
    /// The labels from the project to this archive, `markdown` or
    /// `markdown > json`: the first way it was reached.
    pub via: String,
    pub name: String,
    pub version: Option<ClutchVersion>,
    pub sha256: String,
    /// The archive in the store.
    pub path: PathBuf,
    /// The labels and hashes of the dependencies it declares.
    pub dependencies: BTreeMap<String, String>,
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

/// A project's dependency closure, indexed.
#[derive(Debug)]
pub struct Resolved {
    /// The modules of every archive in the closure.
    pub repository: ClutchRepository,
    /// The archives, the project's own dependencies first, each once.
    pub clutches: Vec<ResolvedClutch>,
    /// Who may import from which archive.
    pub scopes: DependencyScopes,
}

/// Fetches into `store` what the closure of `direct` needs, unless
/// `offline`, verifies every archive's hash, and indexes the modules.
///
/// # Errors
///
/// Returns a message when an archive is missing offline, cannot be fetched,
/// fails its hash, or is not a usable clutch; when two archives of one name
/// and version differ; or when two archives provide one module.
pub fn resolve(
    direct: &BTreeMap<String, Dependency>,
    store: &Store,
    offline: bool,
) -> Result<Resolved, String> {
    let mut clutches: Vec<ResolvedClutch> = Vec::new();
    let mut seen = HashSet::new();
    let mut named: BTreeMap<(String, Option<ClutchVersion>), String> = BTreeMap::new();
    let mut queue = direct
        .iter()
        .map(|(label, dependency)| (label.clone(), dependency.clone()))
        .collect::<std::collections::VecDeque<_>>();
    let mut repository = ClutchRepository::default();
    while let Some((via, dependency)) = queue.pop_front() {
        if !seen.insert(dependency.sha256.clone()) {
            continue;
        }
        let label = via.rsplit(" > ").next().unwrap_or(&via);
        let path = store.ensure(label, &dependency, offline)?;
        let info =
            read_clutch_info(&path).map_err(|message| format!("dependency `{via}`: {message}"))?;
        if let Some(first) =
            named.insert((info.name.clone(), info.version), dependency.sha256.clone())
        {
            return Err(format!(
                "dependency `{via}` is {} {}, which is also pinned with a different hash: \
                 {first} and {}",
                info.name,
                info.version.map_or_else(String::new, |v| v.to_string()),
                dependency.sha256,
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
            sha256: dependency.sha256,
            path,
            dependencies: info
                .dependencies
                .iter()
                .map(|(label, nested)| (label.clone(), nested.sha256.clone()))
                .collect(),
        });
    }
    let scopes = scopes_of(direct, &clutches);
    Ok(Resolved {
        repository,
        clutches,
        scopes,
    })
}

fn scopes_of(
    direct: &BTreeMap<String, Dependency>,
    clutches: &[ResolvedClutch],
) -> DependencyScopes {
    let by_hash = clutches
        .iter()
        .map(|clutch| {
            let path = std::fs::canonicalize(&clutch.path).unwrap_or_else(|_| clutch.path.clone());
            (clutch.sha256.as_str(), path)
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
            let path = by_hash.get(clutch.sha256.as_str())?.clone();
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
                .values()
                .map(|dependency| dependency.sha256.as_str())
                .collect(),
        ),
        archives,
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
        std::fs::canonicalize(&clutch.path).is_ok_and(|canonical| canonical == first.clutch)
    });
    let first = earlier.map_or_else(
        || first.clutch.display().to_string(),
        |clutch| format!("`{}` ({})", clutch.via, clutch.name),
    );
    format!("module `{module}` is provided by both {first} and `{via}` ({name})")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::sha256_hex;
    use std::{fs, path::Path};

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
}
