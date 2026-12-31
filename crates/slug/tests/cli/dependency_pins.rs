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

/// A block of a project's documentation runs in a child, in a directory of its
/// own, and must still find what the project pins and what is forked.
#[test]
fn a_documentation_snippet_imports_a_dependency_or_its_fork() {
    let root = scratch("pin-snippet");
    let (archive, hash) = dependency(&root);
    let app = root.join("app");
    project(&app, &pin("base", &archive.display().to_string(), &hash));
    write(&app.join("README.md"), &format!("```slug\n{MAIN}```\n"));
    let store = root.join("store");
    let output = run(&app, &store, &["test", "--verbose"]);
    let output = succeeds(&output);
    assert!(output.contains("  base\n"), "{output}");

    write(
        &root.join("forks/base.clutch/base.slug"),
        "export val word = \"local\"\n",
    );
    write(
        &root.join("forks/base.clutch/clutch.toml"),
        "name = \"base\"\nversion = \"1.0.0\"\n[modules]\n\"lib.base\" = { source = \"base.slug\" }\n",
    );
    let output = succeeds(&run(
        &app,
        &store,
        &["--fork", "base=../forks/base.clutch", "test", "--verbose"],
    ));
    assert!(output.contains("  local\n"), "{output}");
    fs::remove_dir_all(root).expect("remove scratch directory");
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

fn write(path: &Path, contents: &str) {
    fs::create_dir_all(path.parent().expect("a folder")).expect("create folder");
    fs::write(path, contents).expect("write file");
}

fn pin(label: &str, url: &str, hash: &str) -> String {
    format!("[dependencies.{label}]\nurl = '{url}'\nsha256 = \"{hash}\"\n")
}

/// A checkout at the state that was pinned packs to the pinned bytes.
#[test]
fn an_unchanged_fork_is_still_a_dependency() {
    let root = scratch("fork-unchanged");
    let (base, base_hash) = dependency(&root);
    let (mid, mid_hash) = pack_dependency(
        &root,
        "mid",
        &format!(
            "[modules]\n\"lib.mid\" = {{ source = \"mid.slug\" }}\n{}",
            pin("base", &base.display().to_string(), &base_hash)
        ),
        &[(
            "mid.slug",
            "val {word} = import(\"lib.base\")\nexport val word = word\n",
        )],
    );
    let direct = root.join("direct");
    project(
        &direct,
        &pin("base", &base.display().to_string(), &base_hash),
    );
    let transitive = root.join("transitive");
    project(
        &transitive,
        &pin("mid", &mid.display().to_string(), &mid_hash),
    );
    write(
        &transitive.join("src/main.slug"),
        &MAIN.replace("lib.base", "lib.mid"),
    );
    let fork = format!("base={}", root.join("base.clutch").display());

    for app in [&direct, &transitive] {
        let store = root.join("store");
        let output = run(app, &store, &["--fork", &fork, "."]);
        assert_eq!(succeeds(&output), "base\n");
        let notice = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(notice.contains("using the local fork"), "{notice}");
        let tree = succeeds(&run(app, &store, &["--fork", &fork, "deps", "tree"]));
        assert!(tree.contains("(fork of "), "{tree}");
    }
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn a_forks_relative_address_starts_at_the_fork() {
    let root = scratch("fork-relative");
    let (base, base_hash) = dependency(&root);
    let (lib, lib_hash) = pack_dependency(
        &root,
        "lib",
        &format!(
            "[modules]\n\"lib.shout\" = {{ source = \"shout.slug\" }}\n{}",
            pin("base", &base.display().to_string(), &base_hash)
        ),
        &[(
            "shout.slug",
            "val {word} = import(\"lib.base\")\nexport val word = word\n",
        )],
    );
    // The checkout being worked on pins beside itself.
    let checkout = root.join("lib.clutch/clutch.toml");
    let manifest = fs::read_to_string(&checkout).expect("read manifest");
    let relative = manifest.replace(&base.display().to_string(), "../out/base-1.0.0.clutch");
    assert_ne!(relative, manifest);
    fs::write(&checkout, relative).expect("write manifest");
    let app = root.join("work/deep/app");
    project(&app, &pin("lib", &lib.display().to_string(), &lib_hash));
    write(
        &app.join("src/main.slug"),
        &MAIN.replace("lib.base", "lib.shout"),
    );

    let fork = format!("lib={}", root.join("lib.clutch").display());
    let output = run(&app, &root.join("store"), &["--fork", &fork, "."]);
    assert_eq!(succeeds(&output), "base\n");
    fs::remove_dir_all(root).expect("remove scratch directory");
}

/// A clutch directory can pin beside itself; an archive cannot.
#[test]
fn a_relative_pin_runs_from_its_directory_and_is_not_packed() {
    let root = scratch("pack-relative");
    let (_, hash) = dependency(&root);
    let app = root.join("app.clutch");
    write(&app.join("main.slug"), MAIN);
    write(
        &app.join("clutch.toml"),
        &format!(
            "name = \"app\"\nversion = \"1.0.0\"\n[modules]\n\"main\" = {{ source = \"main.slug\" }}\n\
             [programs]\nmain = \"main\"\n{}",
            pin("base", "../out/base-1.0.0.clutch", &hash)
        ),
    );
    let other = root.join("work");
    let output = run(&other, &root.join("store"), &["../app.clutch"]);
    assert_eq!(succeeds(&output), "base\n");

    let pinned = root.join("pinned");
    project(
        &pinned,
        &format!(
            "name = \"pinned\"\nversion = \"1.0.0\"\n{}",
            pin("base", "../out/base-1.0.0.clutch", &hash)
        ),
    );
    for packed in ["app.clutch", "pinned"] {
        // Even with the archive stored, where packing would succeed.
        let error = fails(&run(&root, &root.join("store"), &["pack", packed, "work"]));
        assert!(error.contains("pinned by a relative path"), "{error}");
    }
    assert_eq!(fs::read_dir(&other).expect("list").count(), 0);
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn a_file_url_takes_an_absolute_path() {
    let root = scratch("pin-file-url");
    let (_, hash) = dependency(&root);
    let app = root.join("app");
    let url = "file://../out/base-1.0.0.clutch";
    project(&app, &pin("base", url, &hash));
    let error = fails(&run(&app, &root.join("store"), &["."]));
    assert!(error.contains("takes an absolute path"), "{error}");

    let manifest = "name = \"app\"\n";
    project(&app, manifest);
    let error = fails(&run(&app, &root.join("store"), &["add", url]));
    assert!(error.contains("takes an absolute path"), "{error}");
    let written = fs::read_to_string(app.join("project.toml")).expect("read project.toml");
    assert_eq!(written, manifest);
    fs::remove_dir_all(root).expect("remove scratch directory");
}

/// A cached library that cannot be removed, as one in use on Windows, does
/// not keep the archives.
#[cfg(unix)]
#[test]
fn purge_removes_the_archives_when_the_cache_will_not_go() {
    use std::os::unix::fs::PermissionsExt;

    let root = scratch("purge-blocked");
    let (archive, hash) = dependency(&root);
    let store = root.join("store");
    succeeds(&run(
        &root,
        &store,
        &["repo", "install", &archive.display().to_string()],
    ));
    let cache = store.join("cache/sha256");
    write(&cache.join(&hash).join("library"), "library");
    let mode = |mode| {
        fs::set_permissions(&cache, fs::Permissions::from_mode(mode)).expect("chmod");
    };
    mode(0o555);
    let output = run(&root, &store, &["repo", "purge", "--all"]);
    mode(0o755);

    let error = fails(&output);
    assert!(error.contains("removed 1 archives, but"), "{error}");
    assert!(
        !store
            .join("repo/sha256")
            .join(format!("{hash}.clutch"))
            .exists()
    );
    fs::remove_dir_all(root).expect("remove scratch directory");
}
