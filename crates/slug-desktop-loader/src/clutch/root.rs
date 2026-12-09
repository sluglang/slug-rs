//! Where a clutch's files come from. Everything the loader reads from a
//! clutch, its manifest, module sources, test files, and assets, goes
//! through a [`ClutchRoot`].

use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// An indexed clutch: its exploded directory.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ClutchRoot {
    /// An exploded clutch directory, as given or as the repository resolved
    /// it.
    Directory(PathBuf),
}

impl ClutchRoot {
    /// The clutch's directory.
    pub(crate) fn path(&self) -> &Path {
        match self {
            Self::Directory(path) => path,
        }
    }

    /// Where the clutch's manifest is, for diagnostics.
    pub(crate) fn manifest_location(&self) -> PathBuf {
        self.path().join("clutch.toml")
    }

    /// The text of the clutch's `clutch.toml`.
    pub(crate) fn read_manifest(&self) -> io::Result<String> {
        fs::read_to_string(self.manifest_location())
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
        }
    }

    /// The text of the file at `location`, as [`Self::locate_source`] gave it.
    pub(crate) fn read_text(&self, location: &str) -> io::Result<String> {
        match self {
            Self::Directory(_) => fs::read_to_string(location),
        }
    }

    /// The bytes of asset `name`, under the clutch asset rules.
    pub(crate) fn read_asset(&self, name: &str) -> Result<Vec<u8>, String> {
        match self {
            Self::Directory(root) => super::read_asset(root, name),
        }
    }

    /// Whether `location`, a module's key, is a file in this clutch.
    pub(crate) fn contains(&self, location: &Path) -> bool {
        match self {
            Self::Directory(root) => {
                fs::canonicalize(root).is_ok_and(|root| location.starts_with(root))
            }
        }
    }
}
