//! The shared, content-addressed store of clutch archives.
//!
//! An archive is stored by the SHA-256 of its bytes, which is its identity;
//! a dependency's `url` only says where to get it. Nothing enters the store
//! without its hash having been checked, so a stored name can be trusted
//! without hashing the file again.

use std::{
    fmt::Write as _,
    fs,
    io::Read as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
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
    /// `clutch/` folders whose archives are taken before anything is fetched.
    vendored: Vec<PathBuf>,
}

impl Store {
    /// A store under `root`, which need not exist yet.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            vendored: Vec::new(),
        }
    }

    /// Takes a missing archive from one of `folders`, in order, before
    /// fetching it. An archive there is known by its hash, whatever its name.
    #[must_use]
    pub fn with_vendored(mut self, folders: impl IntoIterator<Item = PathBuf>) -> Self {
        self.vendored.extend(folders);
        self
    }

    /// The clutch directory `<name>.clutch` in the first vendored folder
    /// that has one.
    #[must_use]
    pub fn local_clutch(&self, name: &str) -> Option<PathBuf> {
        self.vendored
            .iter()
            .map(|folder| folder.join(format!("{name}.clutch")))
            .find(|path| path.join("clutch.toml").is_file())
    }

    /// Whether the archive with `sha256` can be had without fetching it.
    #[must_use]
    pub fn holds(&self, sha256: &str) -> bool {
        self.contains(sha256) || self.vendored_bytes(sha256).is_some()
    }

    /// The archive with `sha256` among the vendored folders. A file that
    /// cannot be read, or holds something else, is not it.
    fn vendored_bytes(&self, sha256: &str) -> Option<Vec<u8>> {
        self.vendored.iter().find_map(|folder| {
            let entries = fs::read_dir(folder).ok()?;
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| {
                    path.extension().is_some_and(|ext| ext == "clutch") && path.is_file()
                })
                .filter_map(|path| read_local(path.to_str()?, MAX_DOWNLOAD).ok())
                .find(|bytes| sha256_hex(bytes) == sha256)
        })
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

    fn library_caches(&self) -> PathBuf {
        self.root.join("cache").join("sha256")
    }

    /// Where the native libraries taken from the archive with `sha256` are
    /// cached.
    ///
    /// # Errors
    ///
    /// Returns a message when `sha256` is malformed.
    pub fn library_cache(&self, sha256: &str) -> Result<PathBuf, String> {
        self.path_of(sha256)?;
        Ok(self.library_caches().join(sha256))
    }

    /// Removes every cached native library, including those of archives
    /// that were run without being stored.
    ///
    /// # Errors
    ///
    /// Returns a message when the cache cannot be removed.
    pub fn clear_library_cache(&self) -> Result<(), String> {
        remove_directory(&self.library_caches())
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

    /// The stored path of `dependency`. When it is not stored, it is taken
    /// from a vendored folder, or else fetched and verified, unless
    /// `offline`.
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
        if let Some(bytes) = self.vendored_bytes(&dependency.sha256) {
            return self.insert(&bytes, &dependency.sha256);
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

    /// Removes the archive with `sha256`, and the libraries cached from it;
    /// whether the archive was there.
    ///
    /// # Errors
    ///
    /// Returns a message when `sha256` is malformed or the file cannot be
    /// removed.
    pub fn remove(&self, sha256: &str) -> Result<bool, String> {
        let path = self.path_of(sha256)?;
        let removed = match fs::remove_file(&path) {
            Ok(()) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(format!("cannot remove {}: {error}", path.display())),
        };
        // Second, so a library another process holds does not keep the
        // archive.
        remove_directory(&self.library_cache(sha256)?)?;
        Ok(removed)
    }
}

fn remove_directory(path: &Path) -> Result<(), String> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("cannot remove {}: {error}", path.display())),
    }
}

pub(crate) fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The most an archive fetched or read may be: 256 MiB.
const MAX_DOWNLOAD: u64 = 256 * 1024 * 1024;

/// A download slower than this many bytes a second, for [`STALL_SECONDS`],
/// is taken to have stalled. A limit on the whole transfer would fail a large
/// archive on a slow link.
const STALL_BYTES: &str = "1024";
const STALL_SECONDS: &str = "30";

/// The environment variable that names the `curl` to run, instead of the
/// one on the path.
pub const CURL_VARIABLE: &str = "SLUG_CURL";

/// The bytes at `url`: an `http:` or `https:` address, fetched by running
/// `curl`; or a `file:` URL or a filesystem path.
///
/// The bytes are untrusted until their hash is checked, so the transport
/// needs no more care than getting them: `curl` brings the platform's
/// certificate store and proxy settings with it.
///
/// # Errors
///
/// Returns a message when the address is not supported, cannot be read, or
/// `curl` is missing or fails.
pub fn fetch(url: &str) -> Result<Vec<u8>, String> {
    if let Some((scheme, _)) = url.split_once("://") {
        return match scheme {
            "http" | "https" => fetch_with(&curl(), url, MAX_DOWNLOAD, "=http,https"),
            "file" => read_local(url.strip_prefix("file://").unwrap_or(url), MAX_DOWNLOAD),
            _ => Err(format!(
                "cannot fetch {url}: `{scheme}` addresses are not supported"
            )),
        };
    }
    read_local(url, MAX_DOWNLOAD)
}

/// The bytes at an `https:` address, for when no hash will check them: a
/// redirect to plain `http:` fails.
///
/// # Errors
///
/// Returns a message when the address cannot be fetched.
pub fn fetch_https(url: &str) -> Result<Vec<u8>, String> {
    fetch_with(&curl(), url, MAX_DOWNLOAD, "=https")
}

fn curl() -> String {
    std::env::var(CURL_VARIABLE).unwrap_or_else(|_| "curl".to_owned())
}

/// Reads the regular file at `path`, of at most `limit` bytes. Anything
/// else is refused before it is opened: opening a named pipe waits for a
/// writer, and a device such as `/dev/zero` never ends.
fn read_local(path: &str, limit: u64) -> Result<Vec<u8>, String> {
    let cannot = |error| format!("cannot read {path}: {error}");
    if !fs::metadata(path).map_err(cannot)?.is_file() {
        return Err(format!("cannot read {path}: it is not a regular file"));
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .map_err(cannot)?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(cannot)?;
    if bytes.len() as u64 > limit {
        return Err(format!(
            "cannot read {path}: larger than {} MiB",
            limit / (1024 * 1024)
        ));
    }
    Ok(bytes)
}

/// Runs `curl` to fetch `url` over `protocols`, reading at most `limit`
/// bytes.
fn fetch_with(curl: &str, url: &str, limit: u64, protocols: &str) -> Result<Vec<u8>, String> {
    let mut child = Command::new(curl)
        .args(["--silent", "--show-error", "--fail", "--location"])
        .args(["--max-redirs", "10", "--connect-timeout", "30"])
        .args(["--speed-limit", STALL_BYTES, "--speed-time", STALL_SECONDS])
        // A redirect must not leave HTTP, as to a local file.
        .args(["--proto", protocols, "--proto-redir", protocols])
        .args(["--output", "-", "--url", url])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                format!(
                    "cannot fetch {url}: `{curl}` was not found; install curl, or set {CURL_VARIABLE}"
                )
            } else {
                format!("cannot fetch {url}: cannot run `{curl}`: {error}")
            }
        })?;
    let mut bytes = Vec::new();
    let read = child.stdout.take().map_or(Ok(0), |stdout| {
        stdout.take(limit + 1).read_to_end(&mut bytes)
    });
    if bytes.len() as u64 > limit {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!(
            "cannot fetch {url}: larger than {} MiB",
            limit / (1024 * 1024)
        ));
    }
    let mut diagnostics = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let _ = stderr.read_to_string(&mut diagnostics);
    }
    let status = child
        .wait()
        .map_err(|error| format!("cannot fetch {url}: {error}"))?;
    if !status.success() {
        let reason = diagnostics.trim();
        return Err(if reason.is_empty() {
            format!("cannot fetch {url}: curl {status}")
        } else {
            format!("cannot fetch {url}: {reason}")
        });
    }
    read.map_err(|error| format!("cannot fetch {url}: {error}"))?;
    Ok(bytes)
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
    fn a_vendored_archive_is_taken_by_hash_before_fetching() {
        let root = scratch("vendored");
        let folder = root.join("clutch");
        fs::create_dir_all(folder.join("source.clutch")).expect("create folder");
        fs::write(folder.join("renamed.clutch"), b"wanted").expect("write archive");
        fs::write(folder.join("other.clutch"), b"other").expect("write archive");
        let store = Store::new(root.join("root")).with_vendored([root.join("absent"), folder]);
        let hash = sha256_hex(b"wanted");
        assert!(!store.contains(&hash) && store.holds(&hash));
        // Offline, and with an address that could not be fetched.
        let dependency = Dependency {
            url: "slug-no-such-file".to_owned(),
            sha256: hash.clone(),
        };
        let path = store.ensure("dep", &dependency, true).expect("vendored");
        assert_eq!(fs::read(path).expect("stored"), b"wanted");
        assert!(!store.holds(&sha256_hex(b"absent")));
        fs::remove_dir_all(root).expect("remove scratch directory");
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
        let ftp = Dependency {
            url: "ftp://example.org/x.clutch".into(),
            sha256: sha256_hex(b"web"),
        };
        let error = store.ensure("ftp", &ftp, false).expect_err("scheme");
        assert!(error.contains("not supported"), "{error}");
        fs::remove_dir_all(root).expect("clean up");
    }

    /// A stand-in for `curl`: a script that prints `body`, or fails.
    #[cfg(unix)]
    fn fake_curl(root: &Path, script: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let path = root.join("curl");
        fs::write(&path, format!("#!/bin/sh\n{script}\n")).expect("write script");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
        path.display().to_string()
    }

    #[cfg(unix)]
    #[test]
    fn fetches_http_by_running_curl() {
        let root = scratch("curl");
        let curl = fake_curl(&root, "printf 'archive bytes'");
        let bytes =
            fetch_with(&curl, "https://example.org/a.clutch", 1024, "=http,https").expect("fetch");
        assert_eq!(bytes, b"archive bytes");
        // Too large: stopped, not buffered.
        let error =
            fetch_with(&curl, "https://example.org/a.clutch", 4, "=http,https").expect_err("limit");
        assert!(error.contains("larger than"), "{error}");
        // curl's own message is reported, with the address.
        let failing = fake_curl(
            &root,
            "echo 'curl: (22) The requested URL returned error: 404' >&2; exit 22",
        );
        let error = fetch_with(
            &failing,
            "https://example.org/a.clutch",
            1024,
            "=http,https",
        )
        .expect_err("404");
        assert!(
            error.contains("https://example.org/a.clutch") && error.contains("404"),
            "{error}"
        );
        // The address is passed as a value, never as an option.
        let echo = fake_curl(
            &root,
            "for argument in \"$@\"; do printf '%s\\n' \"$argument\"; done",
        );
        let bytes = fetch_with(&echo, "-oevil", 4096, "=http,https").expect("fetch");
        let text = String::from_utf8(bytes).expect("text");
        assert!(text.contains("--url\n-oevil\n"), "{text}");
        // A stalled transfer is given up on.
        assert!(
            text.contains("--speed-limit\n1024\n--speed-time\n30\n"),
            "{text}"
        );
        fs::remove_dir_all(root).expect("clean up");
    }

    #[test]
    fn reads_only_regular_files_within_the_limit() {
        let root = scratch("local");
        let file = root.join("a.clutch");
        fs::write(&file, b"archive").expect("write");
        let file = file.display().to_string();
        assert_eq!(read_local(&file, 7).expect("read"), b"archive");
        let error = read_local(&file, 6).expect_err("limit");
        assert!(error.contains("larger than"), "{error}");
        let error = read_local(&root.display().to_string(), 7).expect_err("a directory");
        assert!(error.contains("not a regular file"), "{error}");
        fs::remove_dir_all(root).expect("clean up");
    }

    #[test]
    fn removing_an_archive_removes_its_cached_libraries() {
        let root = scratch("library-cache");
        let store = Store::new(&root);
        let (kept, removed) = (sha256_hex(b"kept"), sha256_hex(b"removed"));
        store.insert(b"removed", &removed).expect("insert");
        for hash in [&kept, &removed] {
            let cache = store.library_cache(hash).expect("path");
            fs::create_dir_all(&cache).expect("create cache");
        }
        assert!(store.remove(&removed).expect("remove"));
        assert!(!store.library_cache(&removed).expect("path").exists());
        assert!(store.library_cache(&kept).expect("path").exists());
        store.clear_library_cache().expect("clear");
        assert!(!store.library_cache(&kept).expect("path").exists());
        fs::remove_dir_all(root).expect("clean up");
    }

    #[test]
    fn a_missing_curl_is_reported() {
        let error = fetch_with(
            "slug-no-such-curl",
            "https://example.org/a",
            1024,
            "=http,https",
        )
        .expect_err("not installed");
        assert!(
            error.contains("was not found") && error.contains(CURL_VARIABLE),
            "{error}"
        );
    }
}
