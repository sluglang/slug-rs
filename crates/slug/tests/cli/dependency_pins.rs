//! What `slug add` writes and a project pins: addresses, labels, and the
//! native library cache.

use super::clutch_programs::{pack_dependency, scratch};
use super::*;

use std::{collections::BTreeMap, path::Path, path::PathBuf, process::Output};

const MAIN: &str = "val {word} = import(\"lib.base\")\nval main = fn() { println(word) }\n";

/// A project at `path` that prints what `lib.base` exports.
fn project(path: &Path, manifest: &str) {
    fs::create_dir_all(path.join("src")).expect("create project");
    fs::write(path.join("project.toml"), manifest).expect("write project.toml");
    fs::write(path.join("src/main.slug"), MAIN).expect("write main");
}

/// The dependency the project imports, packed under `root`.
fn dependency(root: &Path) -> (PathBuf, String) {
    pack_dependency(
        root,
        "base",
        "[modules]\n\"lib.base\" = { source = \"base.slug\" }\n",
        &[("base.slug", "export val word = \"base\"\n")],
    )
}

fn run(directory: &Path, store: &Path, arguments: &[&str]) -> Output {
    slug()
        .current_dir(directory)
        .env("SLUG_ROOT", store)
        .args(arguments)
        .output()
        .expect("run slug")
}

fn succeeds(output: &Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn fails(output: &Output) -> String {
    assert_eq!(output.status.code(), Some(1));
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn an_added_archive_may_be_at_a_path_with_spaces() {
    let root = scratch("pin-spaces");
    let (archive, _) = dependency(&root);
    let libraries = root.join("my libs");
    fs::create_dir_all(&libraries).expect("create folder");
    fs::copy(&archive, libraries.join("base.clutch")).expect("copy archive");
    let app = root.join("app");
    project(&app, "name = \"app\"\n");

    succeeds(&run(
        &app,
        &root.join("store"),
        &["add", "../my libs/base.clutch"],
    ));
    // A second store, so the run has to fetch from the address written.
    let output = succeeds(&run(&app, &root.join("empty"), &["."]));
    assert_eq!(output, "base\n");
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn add_writes_nothing_that_running_would_refuse() {
    let root = scratch("pin-refused");
    let (archive, _) = dependency(&root);
    let app = root.join("app");
    let manifest = "name = \"app\"\n";
    project(&app, manifest);
    let archive = archive.display().to_string();
    let spaced = format!("file://{}/my libs/base.clutch", root.display());
    fs::create_dir_all(root.join("my libs")).expect("create folder");
    fs::copy(&archive, root.join("my libs/base.clutch")).expect("copy archive");

    for (arguments, expected) in [
        (["add", &archive, "my label"], "invalid dependency label"),
        (["add", &spaced, "base"], "a URL with no spaces"),
    ] {
        let error = fails(&run(&app, &root.join("store"), &arguments));
        assert!(error.contains(expected), "{error}");
        let written = fs::read_to_string(app.join("project.toml")).expect("read project.toml");
        assert_eq!(written, manifest);
    }
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn a_relative_address_starts_at_the_project_root() {
    let root = scratch("pin-relative");
    let (_, hash) = dependency(&root);
    let app = root.join("work/app");
    project(
        &app,
        &format!(
            "name = \"app\"\n[dependencies.base]\n\
             url = \"../../out/base-1.0.0.clutch\"\nsha256 = \"{hash}\"\n"
        ),
    );
    for (directory, argument) in [(root.as_path(), "work/app"), (app.as_path(), ".")] {
        // Each with an empty store, so each fetches.
        let store = root.join(format!("store-{}", argument.len()));
        let output = succeeds(&run(directory, &store, &[argument]));
        assert_eq!(output, "base\n", "{argument}");
    }
    fs::remove_dir_all(root).expect("remove scratch directory");
}

/// An archive's name must not choose where its library is cached: another
/// program would load what was put there as the archive of that hash.
#[test]
fn a_native_library_is_cached_under_the_hash_of_its_archive() {
    let root = scratch("pin-cache");
    let platform = slug_desktop_loader::clutch::current_platform().expect("a supported platform");
    let manifest = format!(
        "name = \"demo\"\nversion = \"1.0.0\"\n\
         [modules]\n\"main\" = {{ source = \"main.slug\" }}\n\
         \"demo.native\" = {{ source = \"native.slug\" }}\n\
         [programs]\nmain = \"main\"\n\
         [native]\nprofile = \"core\"\nheaders = [\"native/library.h\"]\n\
         [native.libraries]\n\"{platform}\" = \"native/library\"\n\
         [native.functions.\"demo.native\"]\n\
         ping = {{ symbol = \"demo_ping\", signature = \"() -> i32\" }}\n"
    );
    let files: BTreeMap<String, Vec<u8>> = [
        ("clutch.toml", manifest.as_str()),
        (
            "main.slug",
            "val {ping} = import(\"demo.native\")\nval main = fn() { ping() }\n",
        ),
        ("native.slug", "export foreign ping = fn():nil\n"),
        ("native/library.h", "int demo_ping(void);\n"),
        // Extracted before the loader finds that it is no library.
        ("native/library", "not a library"),
    ]
    .into_iter()
    .map(|(name, text)| (name.to_owned(), text.as_bytes().to_vec()))
    .collect();
    let bytes = slug_desktop_loader::clutch::write_archive(b"", &files);
    let claimed = "f".repeat(64);
    let archive = root.join(format!("{claimed}.clutch"));
    fs::write(&archive, &bytes).expect("write archive");
    let store = root.join("store");
    let cache = store.join("cache/sha256");

    let error = fails(&run(&root, &store, &[&archive.display().to_string()]));
    assert!(error.contains("native library"), "{error}");
    let hash = slug_desktop_loader::store::sha256_hex(&bytes);
    assert!(cache.join(&hash).join("library").is_file(), "{error}");
    assert!(!cache.join(&claimed).exists());

    // Never stored, so only purging everything reaches it.
    succeeds(&run(&root, &store, &["repo", "purge", "--all"]));
    assert!(!cache.exists());
    fs::remove_dir_all(root).expect("remove scratch directory");
}

/// Opening a named pipe waits for a writer, which never comes.
#[cfg(unix)]
#[test]
fn an_address_that_is_not_a_file_is_refused_not_waited_on() {
    use std::{process::Stdio, thread, time::Duration, time::Instant};

    let root = scratch("pin-pipe");
    let pipe = root.join("pipe");
    let made = std::process::Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .expect("run mkfifo");
    assert!(made.success());
    let app = root.join("app");
    project(
        &app,
        &format!(
            "name = \"app\"\n[dependencies.base]\nurl = \"{}\"\nsha256 = \"{}\"\n",
            pipe.display(),
            "a".repeat(64)
        ),
    );
    let mut child = slug()
        .current_dir(&app)
        .env("SLUG_ROOT", root.join("store"))
        .arg(".")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run slug");
    let started = Instant::now();
    while child.try_wait().expect("wait for slug").is_none() {
        if started.elapsed() > Duration::from_mins(1) {
            child.kill().expect("kill slug");
            panic!("slug waited on a named pipe");
        }
        thread::sleep(Duration::from_millis(20));
    }
    let error = fails(&child.wait_with_output().expect("read slug"));
    assert!(error.contains("not a regular file"), "{error}");
    fs::remove_dir_all(root).expect("remove scratch directory");
}
