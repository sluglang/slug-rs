//! The catalogue: the clutches recommended for a Slug release, each pinned by
//! hash, with the modules it provides.
//!
//! `catalogue.toml`, at the root of an installation, is what `slug add <name>`
//! pins from, and what a script outside any project fetches from when it
//! imports a module nothing installed provides.

use std::{
    cell::{Cell, OnceCell},
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
};

use crate::{
    ClutchRepository,
    clutch::{self, ClutchInfo, ClutchRoot, Dependency, PRIVATE_MAIN, read_clutch_info},
    resolve::fetch_library,
    store::Store,
};

/// The catalogue's file name, at the root of an installation.
pub const CATALOGUE_FILE: &str = "catalogue.toml";

#[derive(Clone, Debug)]
pub struct CatalogueEntry {
    pub dependency: Dependency,
    pub modules: Vec<String>,
}

/// The entries of a `catalogue.toml`, by clutch name.
#[derive(Clone, Debug, Default)]
pub struct Catalogue {
    entries: BTreeMap<String, CatalogueEntry>,
}

impl Catalogue {
    /// The catalogue of the installation at `home`, or `None` when it has
    /// none, as a checkout does not.
    ///
    /// # Errors
    ///
    /// Returns a message when the file cannot be read or is invalid.
    pub fn read(home: &Path) -> Result<Option<Self>, String> {
        let path = home.join(CATALOGUE_FILE);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
        };
        Self::parse(&text)
            .map(Some)
            .map_err(|message| format!("{}: {message}", path.display()))
    }

    fn parse(text: &str) -> Result<Self, String> {
        let document = text
            .parse::<toml::Table>()
            .map_err(|error| format!("invalid TOML: {error}"))?;
        let mut pins = toml::Table::new();
        let mut modules = BTreeMap::new();
        let mut providers = BTreeMap::new();
        for (key, value) in document {
            let (true, toml::Value::Table(table)) = (key == "dependencies", value) else {
                return Err(format!(
                    "only `[dependencies]` tables belong here, not `{key}`"
                ));
            };
            for (name, entry) in table {
                let toml::Value::Table(mut entry) = entry else {
                    return Err(format!("`{name}` must be a table"));
                };
                let listed = entry
                    .remove("modules")
                    .and_then(|value| value.try_into::<Vec<String>>().ok())
                    .ok_or_else(|| format!("`{name}` needs `modules`, a list of names"))?;
                for module in &listed {
                    if let Some(first) = providers.insert(module.clone(), name.clone()) {
                        return Err(format!("`{module}` is listed by both {first} and {name}"));
                    }
                }
                modules.insert(name.clone(), listed);
                pins.insert(name, toml::Value::Table(entry));
            }
        }
        let entries = clutch::parse_dependencies(&toml::Value::Table(pins))?
            .into_iter()
            .map(|(name, declared)| {
                let modules = modules.remove(&name).unwrap_or_default();
                let dependency = declared
                    .pinned()
                    .ok_or_else(|| format!("`{name}` has no `url` or `sha256`"))?
                    .clone();
                Ok((
                    name,
                    CatalogueEntry {
                        dependency,
                        modules,
                    },
                ))
            })
            .collect::<Result<_, String>>()?;
        Ok(Self { entries })
    }

    #[must_use]
    pub fn entry(&self, name: &str) -> Option<&CatalogueEntry> {
        self.entries.get(name)
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    pub fn modules(&self) -> impl Iterator<Item = &str> {
        self.entries
            .values()
            .flat_map(|entry| entry.modules.iter().map(String::as_str))
    }

    /// The name of the clutch that provides `module`.
    #[must_use]
    pub fn provider_of(&self, module: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(_, entry)| entry.modules.iter().any(|listed| listed == module))
            .map(|(name, _)| name.as_str())
    }

    /// Brings the clutch `name` into the store, with this platform's library,
    /// and checks that it is what the catalogue says: the stored archive.
    ///
    /// # Errors
    ///
    /// Returns a message when `name` is not listed, it cannot be fetched or
    /// fails its hash, or its name or modules differ from the entry's. An
    /// archive fetched here that differs is not left in the store.
    pub fn fetch(&self, name: &str, store: &Store, offline: bool) -> Result<PathBuf, String> {
        let entry = self
            .entry(name)
            .ok_or_else(|| format!("`{name}` is not in the catalogue"))?;
        let stored = store.contains(&entry.dependency.sha256);
        let path = store.ensure(name, &entry.dependency, offline)?;
        let context = |message| format!("catalogue clutch `{name}`: {message}");
        let info = match check_entry(&path, name, entry) {
            Ok(info) => info,
            Err(message) => {
                if !stored {
                    store.remove(&entry.dependency.sha256)?;
                }
                return Err(context(message));
            }
        };
        if let Some(native) = &info.native {
            fetch_library(native, name, store, offline).map_err(context)?;
        }
        Ok(path)
    }
}

/// What the archive at `path` says it is, when that is what `entry` lists
/// under `name`.
fn check_entry(path: &Path, name: &str, entry: &CatalogueEntry) -> Result<ClutchInfo, String> {
    let info = read_clutch_info(path)?;
    if info.name != name {
        return Err(format!("the archive is `{}`", info.name));
    }
    let repository = ClutchRepository::from_clutch(path).map_err(|error| error.to_string())?;
    let mut provided = repository
        .module_names()
        .filter(|module| *module != PRIVATE_MAIN)
        .collect::<Vec<_>>();
    provided.sort_unstable();
    let mut listed = entry.modules.iter().map(String::as_str).collect::<Vec<_>>();
    listed.sort_unstable();
    if provided != listed {
        return Err(format!(
            "the catalogue lists the modules {}, but the archive provides {}",
            listed.join(", "),
            provided.join(", ")
        ));
    }
    Ok(info)
}

/// What a resolver does with a catalogue.
#[derive(Debug)]
pub struct CatalogueUse {
    pub(crate) catalogue: Catalogue,
    /// Where to fetch into, for a script; `None` in a project, which pins its
    /// own dependencies and is only told what it could add.
    store: Option<(Store, bool)>,
    /// Each clutch fetched so far, indexed, or why it could not be.
    fetched: BTreeMap<String, OnceCell<Result<ClutchRepository, String>>>,
    /// How many imports of a running program are being served.
    running: Cell<u32>,
}

/// An import made by a running program, during which nothing is fetched.
#[must_use = "the program counts as running only while this is held"]
pub struct RunningImport(Rc<CatalogueUse>);

impl RunningImport {
    pub(crate) fn new(used: &Rc<CatalogueUse>) -> Self {
        used.running.set(used.running.get() + 1);
        Self(Rc::clone(used))
    }
}

impl Drop for RunningImport {
    fn drop(&mut self) {
        self.0.running.set(self.0.running.get() - 1);
    }
}

impl CatalogueUse {
    /// Names what a project could add, and fetches nothing.
    #[must_use]
    pub fn hints(catalogue: Catalogue) -> Self {
        Self {
            catalogue,
            store: None,
            fetched: BTreeMap::new(),
            running: Cell::new(0),
        }
    }

    /// Fetches the clutch providing a module into `store` when a program
    /// being loaded first imports it.
    #[must_use]
    pub fn on_demand(catalogue: Catalogue, store: Store, offline: bool) -> Self {
        let fetched = catalogue
            .names()
            .map(|name| (name.to_owned(), OnceCell::new()))
            .collect();
        Self {
            catalogue,
            store: Some((store, offline)),
            fetched,
            running: Cell::new(0),
        }
    }

    pub(crate) fn fetches(&self) -> bool {
        self.store.is_some()
    }

    /// The clutch providing `module`, fetched if need be; `None` when this
    /// does not fetch or the catalogue does not list the module. A running
    /// program gets only what the store already holds, since a download
    /// would stall every task.
    pub(crate) fn provider(&self, module: &str) -> Result<Option<&ClutchRoot>, String> {
        let Some((store, offline)) = &self.store else {
            return Ok(None);
        };
        let Some(name) = self.catalogue.provider_of(module) else {
            return Ok(None);
        };
        let Some(cell) = self.fetched.get(name) else {
            return Ok(None);
        };
        let held = self
            .catalogue
            .entry(name)
            .is_some_and(|entry| store.holds(&entry.dependency.sha256));
        let running = self.running.get() > 0;
        // Not remembered: a later program being loaded may still fetch it.
        if running && !held && cell.get().is_none() {
            return Err(format!(
                "`{module}` comes from the catalogue clutch `{name}`, which is not in the store, \
                 and nothing is fetched while a program runs: import it by a literal name, which \
                 fetches it as the program loads, or install it first with `slug repo install`"
            ));
        }
        let repository = cell.get_or_init(|| {
            if !held && !offline {
                eprintln!("slug: fetching `{name}` from the catalogue");
            }
            let path = self.catalogue.fetch(name, store, *offline || running)?;
            ClutchRepository::from_clutch(path).map_err(|error| error.to_string())
        });
        match repository {
            Ok(repository) => Ok(repository.provider(module)),
            Err(message) => Err(message.clone()),
        }
    }

    pub(crate) fn root_containing(&self, path: &Path) -> Option<&ClutchRoot> {
        self.fetched
            .values()
            .filter_map(|cell| cell.get()?.as_ref().ok())
            .find_map(|repository| repository.root_containing(path))
    }
}

#[cfg(test)]
mod tests {
    use super::Catalogue;

    #[test]
    fn a_catalogue_lists_each_module_once_and_pins_by_hash() {
        let hash = "a".repeat(64);
        let entry = |name: &str, hash: &str, modules: &str| {
            format!(
                "[dependencies.\"{name}\"]\nurl = 'x'\nsha256 = \"{hash}\"\nmodules = [{modules}]\n"
            )
        };
        let catalogue =
            Catalogue::parse(&entry("lib.a", &hash, "\"lib.a\", \"lib.b\"")).expect("valid");
        assert_eq!(catalogue.provider_of("lib.b"), Some("lib.a"));
        assert_eq!(catalogue.provider_of("lib.c"), None);

        let twice = entry("one", &hash, "\"m\"") + &entry("two", &hash, "\"m\"");
        let error = Catalogue::parse(&twice).expect_err("listed twice");
        assert!(error.contains("listed by both one and two"), "{error}");
        let error = Catalogue::parse(&entry("one", "abc", "\"m\"")).expect_err("short hash");
        assert!(error.contains("64 lowercase hexadecimal"), "{error}");
        let error = Catalogue::parse("name = \"x\"\n").expect_err("not a catalogue");
        assert!(error.contains("`name`"), "{error}");
    }
}
