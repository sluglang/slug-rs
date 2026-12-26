//! `slug docs`: the project's `website/`, Slug's documentation and the
//! dependencies' as one site, to browse or for an agent to search. SSG builds
//! and serves it; this works out what goes in and writes that to
//! `.slug/docs-site/`.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

use slug_desktop_loader::{
    Declared, catalogue::Catalogue, clutch::documentation_folder, read_project_dependencies,
    resolve::resolve,
};
use toml_edit::{Array, DocumentMut, InlineTable, value};

use crate::{
    deps,
    documentation::{self, DOCUMENTATION},
    host::{self, ProgramLayout},
};

/// The catalogue's entry for SSG, which builds and serves the site.
const GENERATOR: &str = "ssg";
/// Names another SSG, for trying one before the catalogue pins it.
const GENERATOR_OVERRIDE: &str = "SLUG_SSG";

/// The folder of a project's own documentation.
const WEBSITE: &str = "website";
/// What `slug docs` writes, from the project root.
const GENERATED: &str = ".slug/docs-site";
/// Where the documentation that is not the project's own goes in the site: a
/// name a website is unlikely to use.
const PREFIX: &str = "slug-docs";

/// What to run SSG with.
pub struct Site {
    /// Which SSG to run.
    pub generator: Generator,
    /// SSG's arguments.
    pub arguments: Vec<String>,
    /// What to tell the user, on standard error: `mcp` owns standard output.
    pub notes: Vec<String>,
}

/// The SSG to run.
#[derive(Debug, Eq, PartialEq)]
pub enum Generator {
    /// What `$SLUG_SSG` names.
    Named(String),
    /// The catalogue's: an address with the hash that is run.
    Pinned(String),
}

/// What `slug docs` was asked to do.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Browse { port: Option<u16> },
    Mcp,
}

/// Reads the arguments of `slug docs`.
///
/// # Errors
///
/// Returns a message for an argument it does not take.
pub fn parse(arguments: &[String]) -> Result<Mode, String> {
    match arguments {
        [] => Ok(Mode::Browse { port: None }),
        [mcp] if mcp == "mcp" => Ok(Mode::Mcp),
        [option, port] if option == "--port" => port
            .parse()
            .map(|port| Mode::Browse { port: Some(port) })
            .map_err(|_| format!("--port expects a number from 0 to 65535, not {port}")),
        _ => Err("usage: slug docs [--port n] | slug docs mcp".to_owned()),
    }
}

fn generator(named: Option<String>, home: Option<&Path>) -> Result<Generator, String> {
    if let Some(named) = named.filter(|named| !named.is_empty()) {
        return Ok(Generator::Named(named));
    }
    let instead = format!("set {GENERATOR_OVERRIDE} to an SSG archive, or use a Slug release");
    let catalogue = match home {
        Some(home) => Catalogue::read(home)?,
        None => None,
    }
    .ok_or_else(|| format!("there is no catalogue to name the site generator; {instead}"))?;
    let entry = catalogue.entry(GENERATOR).ok_or_else(|| {
        format!("this installation's catalogue has no `{GENERATOR}` entry; {instead}")
    })?;
    Ok(Generator::Pinned(format!(
        "{}#sha256={}",
        entry.dependency.url, entry.dependency.sha256
    )))
}

/// The project the working directory is in, or else the one an agent says it
/// is working in, as it may start a server from elsewhere.
fn project_root() -> Result<PathBuf, String> {
    deps::project_root().or_else(|message| {
        env::var_os("CLAUDE_PROJECT_DIR")
            .and_then(|directory| {
                ProgramLayout::discover(Path::new(&directory))
                    .project()
                    .map(Path::to_path_buf)
            })
            .ok_or(message)
    })
}

/// Writes what SSG needs to build the site of the project here.
///
/// # Errors
///
/// Returns a message outside a project, when nothing names a site generator, or
/// when a file cannot be written.
pub fn prepare(mode: Mode) -> Result<Site, String> {
    if cfg!(windows) {
        return Err(
            "slug docs does not run on Windows yet: its site generator needs a POSIX filesystem"
                .to_owned(),
        );
    }
    let root = project_root()?;
    // Before anything is written.
    let generator = generator(
        env::var(GENERATOR_OVERRIDE).ok(),
        host::slug_home().as_deref(),
    )?;
    write_site(&root, mode, generator)
}

struct Mount {
    path: String,
    prefix: String,
    exclude: Vec<String>,
}

/// The file `--mounts` reads. SSG's TOML has inline tables but no `[[mounts]]`.
fn listing(mounts: &[Mount]) -> String {
    let mut list = Array::new();
    for mount in mounts {
        let mut entry = InlineTable::new();
        entry.insert("path", mount.path.as_str().into());
        entry.insert("prefix", mount.prefix.as_str().into());
        if !mount.exclude.is_empty() {
            entry.insert("exclude", mount.exclude.iter().collect::<Array>().into());
        }
        list.push(entry);
    }
    let mut document = DocumentMut::new();
    document["mounts"] = value(list);
    document.to_string()
}

fn write_site(root: &Path, mode: Mode, generator: Generator) -> Result<Site, String> {
    let failed = |path: &Path, error: io::Error| format!("cannot use {}: {error}", path.display());
    // SSG refuses a path through a link.
    let root = fs::canonicalize(root).map_err(|error| failed(root, error))?;
    let mut notes = Vec::new();
    // Only when missing, as in a fresh clone: `deps fetch` and the like keep it
    // up to date, and a browser and an agent may start at once.
    if !root.join(DOCUMENTATION).is_dir() {
        notes.extend(documentation::write(&root));
    }
    for folder in [".slug", DOCUMENTATION, GENERATED] {
        let path = root.join(folder);
        if path.symlink_metadata().is_ok_and(|found| !found.is_dir()) {
            return Err(format!("{} is not a directory", path.display()));
        }
    }
    let text = |path: PathBuf| {
        path.into_os_string()
            .into_string()
            .map_err(|path| format!("{} is not UTF-8", path.display()))
    };

    // A dependency kept in the project is read where it is edited.
    let mut local = Vec::new();
    for (label, declared) in read_project_dependencies(&root)? {
        if declared != Declared::Local {
            continue;
        }
        match local_documentation(&root, &label) {
            Ok(Some(folder)) => local.push((label, folder)),
            Ok(None) => {}
            Err(message) => notes.push(format!("`{label}` is shown as last fetched: {message}")),
        }
    }
    let mut mounts = vec![Mount {
        path: text(root.join(DOCUMENTATION))?,
        prefix: PREFIX.to_owned(),
        exclude: local.iter().map(|(label, _)| label.clone()).collect(),
    }];
    for (label, folder) in local {
        mounts.push(Mount {
            path: text(folder)?,
            prefix: format!("{PREFIX}/{label}"),
            exclude: Vec::new(),
        });
    }
    let generated = root.join(GENERATED);
    let mounts_file = generated.join("mounts.toml");
    write_if_changed(&mounts_file, &listing(&mounts))?;

    let website = root.join(WEBSITE);
    let project = if website.is_dir() {
        website
    } else {
        stub(&root, &generated.join("site"))?
    };
    let mounts_file = text(mounts_file)?;
    let mut arguments: Vec<String> = vec![
        if mode == Mode::Mcp { "mcp" } else { "serve" }.to_owned(),
        "--project".to_owned(),
        text(project)?,
        "--mounts".to_owned(),
        mounts_file,
    ];
    if let Mode::Browse { port } = mode {
        arguments.push("--no-write".to_owned());
        // SSG watches for edits on macOS only.
        if cfg!(target_os = "macos") {
            arguments.push("--watch".to_owned());
        }
        if let Some(port) = port {
            arguments.extend(["--port".to_owned(), port.to_string()]);
        }
    }
    Ok(Site {
        generator,
        arguments,
        notes,
    })
}

/// The documentation folder of the local dependency `label`, if it is a
/// directory inside the project. SSG watches what all the folders share, so
/// one outside would have it watch far more than the project.
fn local_documentation(root: &Path, label: &str) -> Result<Option<PathBuf>, String> {
    let direct = [(label.to_owned(), Declared::Local)].into_iter().collect();
    let resolved = resolve(&direct, &deps::store_for(Some(root))?, true)?;
    let id = Declared::Local.id(label);
    let id = resolved.aliases.get(&id).unwrap_or(&id);
    let clutch = resolved
        .clutches
        .iter()
        .find(|clutch| clutch.id == *id)
        .ok_or("it was not resolved")?;
    if !clutch.path.is_dir() {
        return Ok(None);
    }
    let folder = documentation_folder(&clutch.path);
    Ok(fs::canonicalize(folder)
        .ok()
        .filter(|folder| folder.is_dir() && folder.starts_with(root)))
}

/// A site for a project without a `website/`, holding only the dependencies'
/// documentation and Slug's.
fn stub(root: &Path, site: &Path) -> Result<PathBuf, String> {
    let name: String = root
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
        .chars()
        .filter(|character| character.is_alphanumeric() || " -_.".contains(*character))
        .collect();
    write_if_changed(
        &site.join("site.toml"),
        &format!("[site]\ntitle = \"{name} documentation\"\n\n[features]\nsearch = true\n"),
    )?;
    write_if_changed(
        &site.join("content/index.md"),
        &format!(
            "# {name} documentation\n\n\
             [Slug and the dependencies]({PREFIX}/README.md).\n\n\
             This project has no `website/` folder. Add one to put its own\n\
             documentation here.\n"
        ),
    )?;
    Ok(site.to_path_buf())
}

/// Leaves an unchanged file alone, so that nothing watching rebuilds for it,
/// and replaces a changed one whole.
fn write_if_changed(path: &Path, contents: &str) -> Result<(), String> {
    if fs::read_to_string(path).is_ok_and(|found| found == contents) {
        return Ok(());
    }
    let failed = |error: io::Error| format!("cannot write {}: {error}", path.display());
    let folder = path.parent().ok_or("a file without a folder")?;
    fs::create_dir_all(folder).map_err(failed)?;
    let staged = path.with_extension(format!("new.{}", std::process::id()));
    fs::write(&staged, contents).map_err(failed)?;
    fs::rename(&staged, path).map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalogue_names_the_generator_unless_another_is_given() {
        let home = env::temp_dir().join(format!("slug-docs-generator-{}", std::process::id()));
        fs::create_dir_all(&home).expect("create home");
        let sha256 = "a".repeat(64);
        fs::write(
            home.join("catalogue.toml"),
            format!(
                "[dependencies.ssg]\nurl = \"https://example.test/ssg.clutch\"\n\
                 sha256 = \"{sha256}\"\nmodules = []\n"
            ),
        )
        .expect("write catalogue");

        assert_eq!(
            generator(None, Some(&home)),
            Ok(Generator::Pinned(format!(
                "https://example.test/ssg.clutch#sha256={sha256}"
            ))),
        );
        let named = Some("mine.clutch".to_owned());
        assert_eq!(
            generator(named, None),
            Ok(Generator::Named("mine.clutch".to_owned())),
        );
        fs::remove_dir_all(home).expect("remove home");
    }
}
