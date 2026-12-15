//! Where a clutch's files come from. Everything the loader reads from a
//! clutch, its manifest, module sources, test files, and assets, goes
//! through a [`ClutchRoot`].

use std::{
    fs, io,
    path::{Path, PathBuf},
    rc::Rc,
};

use super::{ClutchVersion, archive::ClutchArchive, supported_platform};

/// An indexed clutch: its exploded directory or its archive.
#[derive(Clone, Debug)]
pub(crate) enum ClutchRoot {
    /// An exploded clutch directory, as given or as the repository resolved
    /// it.
    Directory(PathBuf),
    /// A clutch archive, read and checked once.
    Archive(Rc<ClutchArchive>),
}

impl PartialEq for ClutchRoot {
    fn eq(&self, other: &Self) -> bool {
        self.path() == other.path()
    }
}

impl Eq for ClutchRoot {}

impl ClutchRoot {
    /// The clutch at `path`: an archive when it is a file, else a directory,
    /// which is checked when it is read.
    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        if path.is_file() {
            ClutchArchive::open(path).map(|archive| Self::Archive(Rc::new(archive)))
        } else {
            Ok(Self::Directory(path.to_path_buf()))
        }
    }

    /// The clutch's directory or archive file.
    pub(crate) fn path(&self) -> &Path {
        match self {
            Self::Directory(path) => path,
            Self::Archive(archive) => archive.path(),
        }
    }

    /// The clutch's name as its path spells it: a directory's name without
    /// `.clutch`, or an archive's without any version. Indexing checks that the
    /// manifest agrees.
    pub(crate) fn clutch_name(&self) -> Option<String> {
        let stem = self.path().file_name()?.to_str()?.strip_suffix(".clutch")?;
        Some(match self {
            Self::Directory(_) => stem.to_owned(),
            Self::Archive(_) => name_before_version(stem).to_owned(),
        })
    }

    /// Where the clutch's manifest is, for diagnostics.
    pub(crate) fn manifest_location(&self) -> PathBuf {
        match self {
            Self::Directory(path) => path.join("clutch.toml"),
            Self::Archive(archive) => member_location(archive, "clutch.toml").into(),
        }
    }

    /// The text of the clutch's `clutch.toml`.
    pub(crate) fn read_manifest(&self) -> io::Result<String> {
        match self {
            Self::Directory(path) => fs::read_to_string(path.join("clutch.toml")),
            Self::Archive(archive) => read_member_text(archive, "clutch.toml"),
        }
    }

    /// The text of file `name` at the clutch's root, such as `slug.toml`,
    /// or `None` when it has none or it cannot be read.
    pub(crate) fn read_root_file(&self, name: &str) -> Option<String> {
        match self {
            Self::Directory(path) => fs::read_to_string(path.join(name)).ok(),
            Self::Archive(archive) => archive
                .is_file(name)
                .then(|| read_member_text(archive, name).ok())
                .flatten(),
        }
    }

    /// Checks that `relative`, a module source or test file the manifest
    /// names, is a file in the clutch, and returns its location: the key
    /// and diagnostic name of the module it holds.
    pub(crate) fn locate_source(&self, relative: &str) -> Result<String, String> {
        match self {
            Self::Directory(root) => {
                let root = fs::canonicalize(root).map_err(|error| {
                    format!("cannot access clutch root {}: {error}", root.display())
                })?;
                super::source_path(&root, relative).map(|path| path.to_string_lossy().into_owned())
            }
            Self::Archive(archive) => {
                super::contained_relative_path(relative, "module source")?;
                if Path::new(relative)
                    .extension()
                    .and_then(|extension| extension.to_str())
                    != Some("slug")
                {
                    return Err(format!(
                        "module source path `{relative}` must name a `.slug` file"
                    ));
                }
                if !archive.is_file(relative) {
                    return Err(format!(
                        "module source path `{relative}` is not a file in {}",
                        archive.path().display()
                    ));
                }
                Ok(member_location(archive, relative))
            }
        }
    }

    /// The text of the file at `location`, as [`Self::locate_source`] gave it.
    pub(crate) fn read_text(&self, location: &str) -> io::Result<String> {
        match self {
            Self::Directory(_) => fs::read_to_string(location),
            Self::Archive(archive) => {
                let member = archive_member(archive, location).ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("{location} is not in {}", archive.path().display()),
                    )
                })?;
                read_member_text(archive, member)
            }
        }
    }

    /// The bytes of asset `name`, under the clutch asset rules.
    pub(crate) fn read_asset(&self, name: &str) -> Result<Vec<u8>, String> {
        match self {
            Self::Directory(root) => super::read_asset(root, name),
            Self::Archive(archive) => read_archive_asset(archive, name),
        }
    }

    /// Whether `location`, a module's key, is a file in this clutch.
    pub(crate) fn contains(&self, location: &Path) -> bool {
        match self {
            Self::Directory(root) => {
                fs::canonicalize(root).is_ok_and(|root| location.starts_with(root))
            }
            Self::Archive(archive) => location
                .to_str()
                .is_some_and(|location| archive_member(archive, location).is_some()),
        }
    }

    /// Whether `location` names a file in a clutch archive, whatever
    /// archive: `<archive>!/<member>`.
    pub(crate) fn is_archive_location(location: &str) -> bool {
        location.contains(".clutch!/")
    }
}

/// The location of member `name` of `archive`: `<archive>!/<name>`.
fn member_location(archive: &ClutchArchive, name: &str) -> String {
    format!("{}!/{name}", archive.path().display())
}

/// The member of `archive` that `location` names, if it is one of its own.
fn archive_member<'a>(archive: &ClutchArchive, location: &'a str) -> Option<&'a str> {
    location.strip_prefix(&format!("{}!/", archive.path().display()))
}

fn read_member_text(archive: &ClutchArchive, name: &str) -> io::Result<String> {
    let bytes = archive
        .read(name)
        .map_err(|message| io::Error::new(io::ErrorKind::InvalidData, message))?;
    String::from_utf8(bytes).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("`{name}` in {} is not UTF-8", archive.path().display()),
        )
    })
}

/// An archive's asset, under the rules a directory's follow: each segment
/// spelled exactly, case included, naming a file under `assets/`. An
/// archive holds no links, and its members are within the size limit.
fn read_archive_asset(archive: &ClutchArchive, name: &str) -> Result<Vec<u8>, String> {
    let clutch = archive.path().file_name().map_or_else(
        || archive.path().display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let mut path = String::from("assets");
    for segment in name.split('/') {
        let entries = archive.entries(&path);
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
        path.push('/');
        path.push_str(segment);
    }
    if archive.is_directory(&path) {
        return Err(format!("asset `{name}` in {clutch} is not a file"));
    }
    archive
        .read(&path)
        .map_err(|message| format!("cannot read asset `{name}` in {clutch}: {message}"))
}

/// The name in an archive's file name, `<name>[-<version>[-<platform>]]`:
/// all of `stem` when it has no version. A name may hold `-` and a version
/// has none, so it is read from the right.
fn name_before_version(stem: &str) -> &str {
    let unplatformed = ["macos", "linux", "windows"]
        .iter()
        .filter_map(|system| stem.rfind(&format!("-{system}-")))
        .find(|&start| supported_platform(&stem[start + 1..]))
        .map_or(stem, |start| &stem[..start]);
    match unplatformed.rsplit_once('-') {
        Some((name, version)) if ClutchVersion::parse(version, false).is_some() => name,
        _ => stem,
    }
}

#[cfg(test)]
mod tests {
    use super::name_before_version;

    #[test]
    fn a_hyphenated_name_ends_at_the_version() {
        for stem in [
            "my-lib-1.0.0",
            "my-lib-1.0.0-linux-x86_64",
            "my-lib-1.0.0-macos-aarch64",
        ] {
            assert_eq!(name_before_version(stem), "my-lib", "{stem}");
        }
        let hash = "ab".repeat(32);
        assert_eq!(name_before_version(&hash), hash);
        for stem in ["my-lib", "lib-2", "my-lib-macos-aarch64"] {
            assert_eq!(name_before_version(stem), stem);
        }
    }
}
