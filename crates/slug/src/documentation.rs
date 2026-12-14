//! A project's `.slug/docs/`: Slug's own documentation as `slug/`, and each
//! direct dependency's documentation as a folder named by its label. It is
//! generated, and replaced whole.

use std::{
    fmt::Write as _,
    fs,
    io::{self, Write as _},
    path::Path,
};

use slug_desktop_loader::{
    Declared, clutch_documentation, read_project_dependencies, resolve::resolve,
};

use crate::{deps, host::slug_home};

/// Where the documentation goes, from the project root.
pub(crate) const DOCUMENTATION: &str = ".slug/docs";
/// The folder of Slug's own documentation.
const SLUG: &str = "slug";
/// The folders of an installation that document Slug.
const SHIPPED: [&str; 3] = ["language", "reference", "generated"];

/// Writes the documentation of the project at `root`, from what is already on
/// this machine: nothing is fetched. Returns what it could not write, for the
/// command to report; a command that changed the project has still done so.
pub(crate) fn write(root: &Path) -> Vec<String> {
    let mut notes = Vec::new();
    if let Err(message) = replace(root, &mut notes) {
        notes.push(format!("{DOCUMENTATION}/ is not written: {message}"));
    }
    notes
}

fn replace(root: &Path, notes: &mut Vec<String>) -> Result<(), String> {
    let failed = |error: io::Error| error.to_string();
    let hidden = root.join(".slug");
    let destination = root.join(DOCUMENTATION);
    // A checkout may make `.slug` a link to anywhere, and what is under it
    // is deleted.
    match hidden.symlink_metadata() {
        Ok(metadata) if !metadata.is_dir() => {
            return Err(".slug is a link or a file, not a directory".into());
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(failed(error)),
    }
    // Written in full before the old one goes, so a failure leaves it.
    let staged = hidden.join("docs.new");
    if staged.exists() {
        fs::remove_dir_all(&staged).map_err(failed)?;
    }
    fs::create_dir_all(&staged).map_err(failed)?;
    // A project that `init` did not make may not ignore `.slug/`.
    // `create_new` also refuses a link to a file that does not exist, which
    // `fs::write` would create.
    match fs::File::create_new(hidden.join(".gitignore")) {
        Ok(mut ignore) => ignore.write_all(b"*\n").map_err(failed)?,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(failed(error)),
    }

    let mut index = String::from(
        "# Documentation\n\nWritten by `slug`, which replaces it: do not edit it.\n\n",
    );
    if let Some(docs) = slug_home().map(|home| home.join("docs")) {
        let mut shipped = false;
        for folder in SHIPPED {
            let source = docs.join(folder);
            if source.is_dir() {
                crate::init::copy_directory(&source, &staged.join(SLUG).join(folder))?;
                shipped = true;
            }
        }
        if shipped {
            index.push_str("- [Slug](slug/language/README.md): the language and the runtime.\n");
        }
    }

    for (label, declared) in read_project_dependencies(root)? {
        // A label that is not a folder of its own here.
        if [SLUG, ".", "..", "README.md"].contains(&label.as_str()) {
            notes.push(format!(
                "the documentation of `{label}` is not written: give it another label"
            ));
            continue;
        }
        match dependency(root, &label, declared) {
            Ok(files) if files.is_empty() => {}
            Ok(files) => {
                for (name, contents) in files {
                    let path = staged.join(&label).join(name);
                    path.parent()
                        .map_or(Ok(()), fs::create_dir_all)
                        .and_then(|()| fs::write(&path, contents))
                        .map_err(failed)?;
                }
                let _ = writeln!(index, "- [{label}]({label}/README.md)");
            }
            Err(message) => notes.push(format!(
                "the documentation of `{label}` is not written: {message}"
            )),
        }
    }
    fs::write(staged.join("README.md"), index).map_err(failed)?;
    if destination.exists() {
        fs::remove_dir_all(&destination).map_err(failed)?;
    }
    fs::rename(&staged, &destination).map_err(failed)
}

/// The documentation of the dependency `label`.
fn dependency(
    root: &Path,
    label: &str,
    declared: Declared,
) -> Result<std::collections::BTreeMap<String, Vec<u8>>, String> {
    let id = declared.id(label);
    let direct = [(label.to_owned(), declared)].into_iter().collect();
    let resolved = resolve(&direct, &deps::store_for(Some(root))?, true)?;
    let id = resolved.aliases.get(&id).unwrap_or(&id);
    let clutch = resolved
        .clutches
        .iter()
        .find(|clutch| clutch.id == *id)
        .ok_or("it was not resolved")?;
    clutch_documentation(&clutch.path)
}
