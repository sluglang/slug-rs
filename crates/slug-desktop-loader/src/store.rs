//! The shared, content-addressed store of clutch archives.
//!
//! An archive is stored by the SHA-256 of its bytes, which is its identity;
//! a dependency's `url` only says where to get it. Nothing enters the store
//! without its hash having been checked, so a stored name can be trusted
//! without hashing the file again.

use std::{
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

use sha2::{Digest, Sha256};

use crate::clutch::Dependency;

/// The environment variable that sets the root of the store and its cache.
pub const ROOT_VARIABLE: &str = "SLUG_ROOT";

/// The lowercase hexadecimal SHA-256 of `bytes`.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        write!(text, "{byte:02x}").expect("writing to a string cannot fail");
    }
    text
}

/// The directory holding the store and the cache: `SLUG_ROOT` when set and
/// not empty, otherwise `.slug` in the user's home directory.
///
/// # Errors
///
/// Returns a message when `SLUG_ROOT` is unset and there is no home directory.
pub fn default_root() -> Result<PathBuf, String> {
    match std::env::var_os(ROOT_VARIABLE) {
        Some(root) if !root.is_empty() => Ok(PathBuf::from(root)),
        _ => std::env::home_dir()
            .map(|home| home.join(".slug"))
            .ok_or_else(|| format!("no home directory; set {ROOT_VARIABLE}")),
    }
}

/// The archives under `<root>/repo/sha256/`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    /// A store under `root`, which need not exist yet.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The root this store lives under.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn archives(&self) -> PathBuf {
        self.root.join("repo").join("sha256")
    }

    /// Where the archive with `sha256` is, or would be, stored.
    ///
    /// # Errors
    ///
    /// Returns a message when `sha256` is not 64 lowercase hexadecimal
    /// digits, which also keeps any other text out of a path.
    pub fn path_of(&self, sha256: &str) -> Result<PathBuf, String> {
        if !is_sha256(sha256) {
            return Err(format!(
                "`{sha256}` is not a SHA-256 of 64 lowercase hex digits"
            ));
        }
        Ok(self.archives().join(format!("{sha256}.clutch")))
    }

    /// Whether the archive with `sha256` is stored.
    #[must_use]
    pub fn contains(&self, sha256: &str) -> bool {
        self.path_of(sha256).is_ok_and(|path| path.is_file())
    }

    /// Stores `bytes` when their hash is `expected`, and returns the path.
    /// The archive is written beside its place and renamed into it, so a
    /// reader never sees a partial file.
    ///
    /// # Errors
    ///
    /// Returns a message, storing nothing, when the hash differs or the
    /// store cannot be written.
    pub fn insert(&self, bytes: &[u8], expected: &str) -> Result<PathBuf, String> {
        let path = self.path_of(expected)?;
        let actual = sha256_hex(bytes);
        if actual != expected {
            return Err(format!(
                "expected sha256 {expected}, but the archive is {actual}"
            ));
        }
        if path.is_file() {
            return Ok(path);
        }
        let directory = self.archives();
        fs::create_dir_all(&directory)
            .map_err(|error| format!("cannot create {}: {error}", directory.display()))?;
        let partial = directory.join(format!("{expected}.{}.partial", std::process::id()));
        fs::write(&partial, bytes)
            .map_err(|error| format!("cannot write {}: {error}", partial.display()))?;
        fs::rename(&partial, &path).map_err(|error| {
            let _ = fs::remove_file(&partial);
            format!("cannot store {}: {error}", path.display())
        })?;
        Ok(path)
    }

    /// The stored path of `dependency`, fetching and verifying it first when
    /// it is not stored, unless `offline`.
    ///
    /// # Errors
    ///
    /// Returns a message naming the dependency when it is missing offline,
    /// cannot be fetched, or fails its hash.
    pub fn ensure(
        &self,
        label: &str,
        dependency: &Dependency,
        offline: bool,
    ) -> Result<PathBuf, String> {
        if self.contains(&dependency.sha256) {
            return self.path_of(&dependency.sha256);
        }
        if offline {
            return Err(format!(
                "dependency `{label}` ({}) is not in the store, and offline mode is on",
                dependency.sha256
            ));
        }
        let bytes =
            fetch(&dependency.url).map_err(|message| format!("dependency `{label}`: {message}"))?;
        self.insert(&bytes, &dependency.sha256)
            .map_err(|message| format!("dependency `{label}` from {}: {message}", dependency.url))
    }

    /// The hashes of the stored archives, sorted.
    ///
    /// # Errors
    ///
    /// Returns a message when the store directory exists but cannot be read.
    pub fn list(&self) -> Result<Vec<String>, String> {
        let directory = self.archives();
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(format!("cannot read {}: {error}", directory.display())),
        };
        let mut hashes = entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let hash = name.strip_suffix(".clutch")?;
                is_sha256(hash).then(|| hash.to_owned())
            })
            .collect::<Vec<_>>();
        hashes.sort();
        Ok(hashes)
    }

    /// Removes the archive with `sha256`; whether one was there.
    ///
    /// # Errors
    ///
    /// Returns a message when `sha256` is malformed or the file cannot be
    /// removed.
    pub fn remove(&self, sha256: &str) -> Result<bool, String> {
        let path = self.path_of(sha256)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(format!("cannot remove {}: {error}", path.display())),
        }
    }
}

pub(crate) fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The bytes at `url`: a `file:` URL or a filesystem path. Network schemes
/// are not fetched yet.
///
/// # Errors
///
/// Returns a message when the address is not supported or cannot be read.
pub fn fetch(url: &str) -> Result<Vec<u8>, String> {
    if let Some((scheme, _)) = url.split_once("://")
        && scheme != "file"
    {
        return Err(format!(
            "cannot fetch {url}: `{scheme}` addresses are not supported yet"
        ));
    }
    let path = url.strip_prefix("file://").unwrap_or(url);
    fs::read(path).map_err(|error| format!("cannot read {path}: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("slug-store-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create scratch directory");
        path
    }

    #[test]
    fn hashes_known_input() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn stores_only_what_matches_its_hash() {
        let root = scratch("insert");
        let store = Store::new(&root);
        let hash = sha256_hex(b"archive");
        assert!(!store.contains(&hash));
        let error = store.insert(b"tampered", &hash).expect_err("hash differs");
        assert!(error.contains("expected sha256"), "{error}");
        assert!(store.list().expect("list").is_empty());
        let path = store.insert(b"archive", &hash).expect("insert");
        assert_eq!(fs::read(path).expect("read"), b"archive");
        assert_eq!(store.list().expect("list"), std::slice::from_ref(&hash));
        assert!(store.remove(&hash).expect("remove"));
        assert!(!store.remove(&hash).expect("remove again"));
        fs::remove_dir_all(root).expect("clean up");
    }

    #[test]
    fn refuses_names_that_are_not_hashes() {
        let store = Store::new("unused");
        for name in ["../x", "ABC", &"A".repeat(64), ""] {
            assert!(store.path_of(name).is_err(), "{name}");
        }
    }

    #[test]
    fn ensure_fetches_once_verifies_and_honours_offline() {
        let root = scratch("ensure");
        let source = root.join("dep.clutch");
        fs::write(&source, b"bytes").expect("write source");
        let store = Store::new(root.join("root"));
        let good = Dependency {
            url: source.display().to_string(),
            sha256: sha256_hex(b"bytes"),
        };
        let error = store.ensure("dep", &good, true).expect_err("offline");
        assert!(error.contains("offline"), "{error}");
        let path = store.ensure("dep", &good, false).expect("fetch");
        assert!(path.is_file());
        fs::remove_file(&source).expect("remove source");
        store
            .ensure("dep", &good, true)
            .expect("stored, so offline works");

        let bad = Dependency {
            url: format!("file://{}", root.join("missing").display()),
            sha256: sha256_hex(b"other"),
        };
        let error = store.ensure("bad", &bad, false).expect_err("missing");
        assert!(error.contains("dependency `bad`"), "{error}");
        let web = Dependency {
            url: "https://example.org/x.clutch".into(),
            sha256: sha256_hex(b"web"),
        };
        let error = store.ensure("web", &web, false).expect_err("network");
        assert!(error.contains("not supported yet"), "{error}");
        fs::remove_dir_all(root).expect("clean up");
    }
}
