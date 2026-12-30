//! Running a clutch's programs: `slug path.clutch[:program]`, from a clutch
//! directory or archive.

use super::*;

use std::{collections::BTreeMap, path::Path, path::PathBuf};

const MANIFEST: &str = "name = \"demo\"\nversion = \"0.1.0\"\ndefault-program = \"hello\"\n\n\
    [modules]\n\
    \"demo.hello\" = { source = \"modules/hello.slug\" }\n\
    \"demo.greet\" = { source = \"modules/greet.slug\" }\n\
    \"demo.fail\" = { source = \"modules/fail.slug\" }\n\n\
    [programs]\nhello = \"demo.hello\"\nfail = \"demo.fail\"\n";

/// The demo clutch's files, with `manifest` as its `clutch.toml`.
fn demo_files(manifest: &str) -> BTreeMap<String, Vec<u8>> {
    [
        ("clutch.toml", manifest),
        (
            "modules/greet.slug",
            "export val greet = fn(name:str) { \"hello, \" + name }\n",
        ),
        (
            "modules/hello.slug",
            "val {greet} = import(\"demo.greet\")\n\
             val main = fn(args:list) {\n    println(greet(cfg(\"name\", \"world\")))\n    println(args)\n    7\n}\n",
        ),
        ("modules/fail.slug", "val main = fn() {\n    val x:num = \"oops\"\n}\n"),
        ("slug.toml", "[demo.hello]\nname = \"clutch\"\n"),
    ]
    .into_iter()
    .map(|(name, text)| (name.to_owned(), text.as_bytes().to_vec()))
    .collect()
}

/// A fresh directory for one test, holding `work/`, a working directory.
pub(crate) fn scratch(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("slug-cli-clutch-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("work")).expect("create scratch directory");
    root
}

fn write_directory(path: &Path, files: &BTreeMap<String, Vec<u8>>) {
    for (name, contents) in files {
        let file = path.join(name);
        fs::create_dir_all(file.parent().unwrap()).expect("create clutch folder");
        fs::write(file, contents).expect("write clutch file");
    }
}

fn write_archive(path: &Path, files: &BTreeMap<String, Vec<u8>>) {
    fs::write(path, slug_desktop_loader::clutch::write_archive(b"", files))
        .expect("write clutch archive");
}

/// Runs slug in `directory` with `arguments`: (status, stdout, stderr).
fn run_in(directory: &Path, arguments: &[&str]) -> (Option<i32>, String, String) {
    let output = slug()
        .current_dir(directory)
        .args(arguments)
        .output()
        .expect("run slug");
    (
        output.status.code(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

#[test]
fn runs_default_and_named_programs_from_clutch_directories_and_archives() {
    let root = scratch("programs");
    let files = demo_files(MANIFEST);
    write_directory(&root.join("demo.clutch"), &files);
    write_archive(&root.join("demo-0.1.0.clutch"), &files);
    let work = root.join("work");

    for clutch in ["../demo.clutch", "../demo.clutch/", "../demo-0.1.0.clutch"] {
        let (status, stdout, stderr) = run_in(&work, &[clutch, "a", "b"]);
        assert_eq!(status, Some(7), "{clutch}: {stderr}");
        assert_eq!(stdout, "hello, clutch\n[\"a\", \"b\"]\n", "{clutch}");

        let named = format!("{clutch}:hello");
        let (status, stdout, _) = run_in(&work, &[&named]);
        assert_eq!(status, Some(7), "{named}");
        assert_eq!(stdout, "hello, clutch\n[]\n", "{named}");
    }

    // An archive may be named without its version, as a download is from an
    // address that stays the same across releases.
    let download = root.join("download");
    fs::create_dir_all(&download).expect("create download folder");
    write_archive(&download.join("demo.clutch"), &files);
    let (status, stdout, stderr) = run_in(&work, &["../download/demo.clutch", "a"]);
    assert_eq!(status, Some(7), "{stderr}");
    assert_eq!(stdout, "hello, clutch\n[\"a\"]\n");

    // An error in an archive's program shows its source under the archive.
    let (status, _, stderr) = run_in(&work, &["../demo-0.1.0.clutch:fail"]);
    assert_eq!(status, Some(1));
    assert!(
        stderr.contains("demo-0.1.0.clutch!/modules/fail.slug:2:17"),
        "{stderr}"
    );
    assert!(
        stderr.contains("> 2 |     val x:num = \"oops\""),
        "{stderr}"
    );
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn clutch_programs_take_configuration_from_the_clutch_and_the_working_project() {
    let root = scratch("configuration");
    write_archive(&root.join("demo-0.1.0.clutch"), &demo_files(MANIFEST));
    let work = root.join("work");
    let clutch = "../demo-0.1.0.clutch";
    let name = |output: (Option<i32>, String, String)| {
        output.1.lines().next().unwrap_or_default().to_owned()
    };

    assert_eq!(name(run_in(&work, &[clutch])), "hello, clutch");
    fs::write(work.join("slug.toml"), "[demo.hello]\nname = \"project\"\n")
        .expect("write project configuration");
    assert_eq!(name(run_in(&work, &[clutch])), "hello, project");
    let output = slug()
        .current_dir(&work)
        .env("SLUG__demo__hello__name", "environment")
        .arg(clutch)
        .output()
        .expect("run with environment");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().lines().next(),
        Some("hello, environment")
    );
    assert_eq!(
        name(run_in(&work, &[clutch, "--name=argument"])),
        "hello, argument"
    );

    // The working project's modules are not the program's.
    fs::create_dir_all(work.join("demo")).expect("create project module folder");
    fs::write(work.join("demo/greet.slug"), "export val greet = 1\n")
        .expect("write project module");
    assert_eq!(name(run_in(&work, &[clutch])), "hello, project");
    write_directory(&root.join("demo.clutch"), &demo_files(MANIFEST));
    assert_eq!(name(run_in(&work, &["../demo.clutch"])), "hello, project");
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn reports_clutches_without_the_program_asked_for() {
    let root = scratch("usage");
    let work = root.join("work");
    write_directory(&root.join("demo.clutch"), &demo_files(MANIFEST));
    let (status, _, stderr) = run_in(&work, &["../demo.clutch:missing"]);
    assert_eq!(status, Some(1));
    assert!(
        stderr
            .contains("../demo.clutch has no program `missing`; its programs are `fail`, `hello`"),
        "{stderr}"
    );

    write_directory(
        &root.join("demo.clutch"),
        &demo_files(&MANIFEST.replace("default-program = \"hello\"\n", "")),
    );
    let (status, _, stderr) = run_in(&work, &["../demo.clutch"]);
    assert_eq!(status, Some(1));
    assert!(
        stderr.contains("has several programs and no default-program; name one, as ../demo.clutch:<program>: `fail`, `hello`"),
        "{stderr}"
    );

    let without = MANIFEST
        .replace("default-program = \"hello\"\n", "")
        .replace(
            "[programs]\nhello = \"demo.hello\"\nfail = \"demo.fail\"\n",
            "",
        );
    write_directory(&root.join("demo.clutch"), &demo_files(&without));
    let (status, _, stderr) = run_in(&work, &["../demo.clutch"]);
    assert_eq!(status, Some(1));
    assert!(stderr.contains("has no programs to run"), "{stderr}");

    let (status, _, stderr) = run_in(&work, &["../absent.clutch"]);
    assert_eq!(status, Some(1));
    assert!(stderr.contains("absent.clutch"), "{stderr}");
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn a_running_clutch_replaces_only_an_installed_clutch_of_its_name() {
    let root = scratch("layers");
    let work = root.join("work");
    let home = root.join("home");
    // A hyphenated name, which an archive's file name must not split.
    let manifest = MANIFEST.replace("name = \"demo\"", "name = \"my-demo\"");
    let mut installed = demo_files(&manifest);
    installed.insert(
        "slug.toml".into(),
        b"[demo.hello]\nname = \"installed\"\n".to_vec(),
    );
    installed.insert(
        "tests/hello.slug".into(),
        b"export val ok = true\n".to_vec(),
    );
    installed.insert(
        "clutch.toml".into(),
        format!("{manifest}\n[tests]\nfiles = [\"tests/hello.slug\"]\n").into_bytes(),
    );
    write_directory(&home.join("clutch/my-demo.clutch"), &installed);
    let run = |clutch: &Path| {
        let output = slug()
            .current_dir(&work)
            .env("SLUG_HOME", &home)
            .arg(clutch)
            .output()
            .expect("run a clutch");
        (
            output.status.code(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };

    // The installed clutch runs from where it is installed.
    let (status, stdout, stderr) = run(&home.join("clutch/my-demo.clutch"));
    assert_eq!(status, Some(7), "{stderr}");
    assert_eq!(stdout, "hello, installed\n[]\n");

    // An archive of the same name runs in its place, modules and all.
    let mut newer = demo_files(&manifest);
    newer.insert(
        "modules/greet.slug".into(),
        b"export val greet = fn(name:str) { \"hi again, \" + name }\n".to_vec(),
    );
    write_archive(&root.join("my-demo-0.1.0.clutch"), &newer);
    let (status, stdout, stderr) = run(&root.join("my-demo-0.1.0.clutch"));
    assert_eq!(status, Some(7), "{stderr}");
    assert_eq!(stdout, "hi again, clutch\n[]\n");

    // A clutch of another name cannot take over a module the installed
    // clutch provides.
    let other = manifest.replace("name = \"my-demo\"", "name = \"other\"");
    write_archive(&root.join("other-0.1.0.clutch"), &demo_files(&other));
    let (status, _, stderr) = run(&root.join("other-0.1.0.clutch"));
    assert_eq!(status, Some(1));
    assert!(stderr.contains("is provided by both"), "{stderr}");

    // Nor can it take over a standard module.
    let replacing = manifest.replace(
        "\"demo.greet\" =",
        "\"slug.std\" = { source = \"modules/greet.slug\" }\n\"demo.greet\" =",
    );
    write_archive(&root.join("my-demo-0.1.0.clutch"), &demo_files(&replacing));
    let (status, _, stderr) = run_in(&work, &["../my-demo-0.1.0.clutch"]);
    assert_eq!(status, Some(1));
    assert!(
        stderr.contains("module `slug.std` is provided by both"),
        "{stderr}"
    );
    fs::remove_dir_all(root).expect("remove scratch directory");
}

/// What a listing says of the Slug that packed an archive here.
fn packed() -> String {
    format!(
        " (packed with Slug {})",
        slug_desktop_loader::clutch::ClutchVersion::slug()
    )
}

/// The demo manifest without its module that does not compile.
fn packable() -> String {
    MANIFEST
        .replace("\"demo.fail\" = { source = \"modules/fail.slug\" }\n", "")
        .replace("fail = \"demo.fail\"\n", "")
}

/// Whether an archive names `member`: names are stored as they are written.
fn holds_member(archive: &[u8], member: &str) -> bool {
    archive
        .windows(member.len())
        .any(|window| window == member.as_bytes())
}

/// Packs `directory` into `output`: (status, stdout, stderr).
fn pack(directory: &Path, output: &Path) -> (Option<i32>, String, String) {
    let output = slug()
        // Never the network: an `https` dependency finds no `curl`.
        .env("SLUG_CURL", "slug-no-such-curl")
        .arg("pack")
        .arg(directory)
        .arg(output)
        .output()
        .expect("run slug pack");
    (
        output.status.code(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

#[test]
fn pack_creates_the_output_directory_only_when_it_has_an_archive() {
    let root = scratch("pack-output");
    let clutch = root.join("demo.clutch");
    write_directory(&clutch, &demo_files(&packable()));
    let out = root.join("dist").join("release");
    let (status, _, stderr) = pack(&clutch, &out);
    assert_eq!(status, Some(0), "{stderr}");
    assert_eq!(fs::read_dir(&out).expect("output directory").count(), 1);

    let unused = root.join("unused");
    let (status, _, _) = pack(&root.join("missing.clutch"), &unused);
    assert_ne!(status, Some(0));
    assert!(!unused.exists());
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn a_manifest_that_sets_packed_with_is_refused() {
    let root = scratch("pack-packed-with");
    let clutch = root.join("demo.clutch");
    let out = root.join("out");
    fs::create_dir_all(&out).expect("create output directory");
    let mut files = demo_files(&packable());
    let manifest = format!("packed-with = \"0.1.0\"\n{}", packable());
    files.insert("clutch.toml".into(), manifest.into_bytes());
    write_directory(&clutch, &files);
    let (status, _, stderr) = pack(&clutch, &out);
    assert_ne!(status, Some(0));
    assert!(
        stderr.contains("`packed-with` is written by `slug pack`"),
        "{stderr}"
    );
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn packs_a_clutch_directory_reproducibly_with_only_its_files() {
    let root = scratch("pack");
    let clutch = root.join("demo.clutch");
    let out = root.join("out");
    fs::create_dir_all(&out).expect("create output directory");
    let mut files = demo_files(&packable());
    files.insert("assets/images/dot.png".into(), vec![0x89, 0x50]);
    files.insert("docs/README.md".into(), b"# Demo\n".to_vec());
    files.insert("docs/more/topic.md".into(), b"# Topic\n".to_vec());
    files.insert("docs/.hidden".into(), b"left out".to_vec());
    files.insert(
        "tests/hello.slug".into(),
        b"export val ok = true\n".to_vec(),
    );
    let manifest = format!("{}\n[tests]\nfiles = [\"tests/hello.slug\"]\n", packable());
    files.insert("clutch.toml".into(), manifest.into_bytes());
    write_directory(&clutch, &files);

    let (status, stdout, stderr) = pack(&clutch, &out);
    assert_eq!(status, Some(0), "{stderr}");
    let archive = out.join("demo-0.1.0.clutch");
    assert_eq!(stdout.trim(), archive.display().to_string());
    let first = fs::read(&archive).expect("read packed archive");
    assert!(first.starts_with(b"#!/usr/bin/env slug\n"));
    for member in ["docs/README.md", "docs/more/topic.md"] {
        assert!(holds_member(&first, member), "{member} is packed");
    }
    assert!(!holds_member(&first, "docs/.hidden"));

    // Files the clutch does not ship are left out, so they change nothing.
    fs::write(clutch.join("notes.txt"), "not shipped").expect("write stray file");
    fs::write(clutch.join("modules/unlisted.slug"), "val x = 1\n").expect("write stray module");
    let (status, _, stderr) = pack(&clutch, &out);
    assert_eq!(status, Some(0), "{stderr}");
    assert_eq!(fs::read(&archive).expect("read repacked archive"), first);

    // The archive runs from anywhere, with its assets and configuration.
    let (status, stdout, stderr) = run_in(&root.join("work"), &[&archive.to_string_lossy()]);
    assert_eq!(status, Some(7), "{stderr}");
    assert_eq!(stdout, "hello, clutch\n[]\n");
    let info = slug_desktop_loader::read_clutch_info(&archive).expect("read packed clutch");
    assert_eq!(
        info.configuration.as_deref(),
        Some("[demo.hello]\nname = \"clutch\"\n")
    );
    // The archive says which Slug packed it, in its manifest and to readers.
    assert_eq!(
        info.packed_with,
        Some(slug_desktop_loader::clutch::ClutchVersion::slug())
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&archive).unwrap().permissions().mode();
        assert_eq!(mode & 0o111, 0o111, "a packed program is executable");
        let bin = Path::new(env!("CARGO_BIN_EXE_slug")).parent().unwrap();
        let path = format!(
            "{}:{}",
            bin.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let output = Command::new(&archive)
            .current_dir(root.join("work"))
            .env("PATH", path)
            .env("SLUG_HOME", workspace_root())
            .arg("direct")
            .output()
            .expect("run the archive directly");
        assert_eq!(
            output.status.code(),
            Some(7),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            "hello, clutch\n[\"direct\"]\n"
        );
    }
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn pack_refuses_clutches_an_archive_cannot_hold() {
    let root = scratch("pack-refused");
    let clutch = root.join("demo.clutch");
    let out = root.join("out");
    fs::create_dir_all(&out).expect("create output directory");
    let cases = [
        (
            packable().replace("version = \"0.1.0\"\n", ""),
            "a packed clutch needs a `version`",
        ),
        (
            packable().replace("name = \"demo\"\n", ""),
            "a packed clutch needs a `name`",
        ),
        (
            format!(
                "{}\n[native]\nprofile = \"core\"\n\
                 [native.libraries]\n\"macos-aarch64\" = \"native/lib.dylib\"\n",
                packable()
            ),
            "build the libraries",
        ),
    ];
    for (manifest, expected) in cases {
        let _ = fs::remove_dir_all(&clutch);
        write_directory(&clutch, &demo_files(&manifest));
        let (status, _, stderr) = pack(&clutch, &out);
        assert_eq!(status, Some(1), "{expected}");
        assert!(stderr.contains(expected), "{expected}: {stderr}");
    }

    // A module that imports by a relative name fails the archive's check,
    // and no archive is left behind.
    let _ = fs::remove_dir_all(&clutch);
    let mut files = demo_files(&packable());
    files.insert(
        "modules/hello.slug".into(),
        b"val {greet} = import(\"greet\")\nval main = fn() { greet(\"x\") }\n".to_vec(),
    );
    write_directory(&clutch, &files);
    let (status, _, stderr) = pack(&clutch, &out);
    assert_eq!(status, Some(1));
    assert!(
        stderr.contains("module `demo.hello` does not compile from the archive"),
        "{stderr}"
    );
    assert!(!out.join("demo-0.1.0.clutch").exists());

    // A library clutch, with no programs, packs with no `#!` line.
    let _ = fs::remove_dir_all(&clutch);
    let library = MANIFEST
        .replace("default-program = \"hello\"\n", "")
        .replace(
            "[programs]\nhello = \"demo.hello\"\nfail = \"demo.fail\"\n",
            "",
        )
        .replace("\"demo.fail\" = { source = \"modules/fail.slug\" }\n", "");
    write_directory(&clutch, &demo_files(&library));
    let (status, _, stderr) = pack(&clutch, &out);
    assert_eq!(status, Some(0), "{stderr}");
    let bytes = fs::read(out.join("demo-0.1.0.clutch")).expect("read library archive");
    assert!(bytes.starts_with(b"PK\x03\x04"));
    let (status, _, stderr) = run_in(&root, &["pack"]);
    assert_eq!(status, Some(1));
    assert!(
        stderr.contains("pack requires a clutch directory"),
        "{stderr}"
    );
    fs::remove_dir_all(root).expect("remove scratch directory");
}

/// A project in the standard layout, with `project` as its `project.toml`:
/// an entry `src/main.slug`, a module, an asset, its configuration, and a
/// test program.
fn write_project(root: &Path, project: &str) {
    let files: BTreeMap<String, Vec<u8>> = [
        ("slug.toml", "[main]\nname = \"project\"\n"),
        ("project.toml", project),
        (
            "src/main.slug",
            "val {greet} = import(\"demo.greet\")\n\
             val main = fn(args:list) {\n    println(greet(cfg(\"name\", \"world\")))\n    \
             println(asset(\"note.txt\"))\n    println(args)\n}\n",
        ),
        (
            "src/demo/greet.slug",
            "export val greet = fn(name:str) { \"hello, \" + name }\n",
        ),
        ("src/demo/notes.md", "not a module\n"),
        ("assets/note.txt", "note"),
        ("docs/clutch/README.md", "# Using demo\n"),
        ("docs/plan.md", "# Plan\n"),
        ("tests/support.slug", "export val ok = true\n"),
        (
            "tests/all.slug",
            "val {ok} = import(\"support\")\nprintln(ok)\n",
        ),
    ]
    .into_iter()
    .map(|(name, text)| (name.to_owned(), text.as_bytes().to_vec()))
    .collect();
    write_directory(root, &files);
}

#[test]
fn packs_a_project_with_main_as_its_program() {
    let root = scratch("pack-project");
    let project = root.join("demo");
    let out = root.join("out");
    fs::create_dir_all(&out).expect("create output directory");
    write_project(&project, "name = \"demo\"\nversion = \"1.0.0\"\n");

    // The project runs as it is, and packed.
    let (status, stdout, stderr) = run_in(&project, &["src/main.slug", "x"]);
    assert_eq!(status, Some(0), "{stderr}");
    let (status, _, stderr) = pack(&project, &out);
    assert_eq!(status, Some(0), "{stderr}");
    let archive = out.join("demo-1.0.0.clutch");
    let (status, packed, stderr) = run_in(&root.join("work"), &[&archive.to_string_lossy(), "x"]);
    assert_eq!(status, Some(0), "{stderr}");
    assert_eq!(packed, stdout);
    assert_eq!(packed, "hello, project\n0x\"6e6f7465\"\n[\"x\"]\n");
    let bytes = fs::read(&archive).expect("read packed project");
    assert!(holds_member(&bytes, "docs/README.md"));
    assert!(!holds_member(&bytes, "docs/clutch/README.md"));
    assert!(!holds_member(&bytes, "docs/plan.md"));

    let info = slug_desktop_loader::read_clutch_info(&archive).expect("read packed project");
    assert_eq!(info.programs.get("demo").map(String::as_str), Some("main"));
    assert_eq!(info.default_program.as_deref(), Some("demo"));
    let repository =
        slug_desktop_loader::ClutchRepository::from_clutch(&archive).expect("index packed project");
    let mut modules = repository.module_names().collect::<Vec<_>>();
    modules.sort_unstable();
    assert_eq!(modules, ["demo.greet"], "tests and other files stay out");
    assert!(repository.has_main(), "`main` is the clutch's own");

    // Named programs in the project's clutch.toml are kept as written.
    write_project(
        &project,
        "name = \"demo\"\nversion = \"1.0.0\"\n[programs]\ngreet = \"main\"\n",
    );
    let (status, _, stderr) = pack(&project, &out);
    assert_eq!(status, Some(0), "{stderr}");
    let info = slug_desktop_loader::read_clutch_info(&archive).expect("read packed project");
    assert_eq!(info.programs.keys().collect::<Vec<_>>(), ["greet"]);
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn pack_refuses_projects_an_archive_cannot_hold() {
    let root = scratch("pack-project-refused");
    let project = root.join("demo");
    let out = root.join("out");
    fs::create_dir_all(&out).expect("create output directory");
    for (clutch, expected) in [
        (
            "name = \"demo\"\nversion = \"1.0.0\"\n[modules]\n\"x\" = { source = \"src/main.slug\" }\n",
            "`modules` is not a project key",
        ),
        (
            "name = \"demo\"\nversion = \"1.0.0\"\n[tests]\nfiles = []\n",
            "`tests` is not a project key",
        ),
        (
            "name = \"demo\"\n",
            "a packed clutch needs a `version` in project.toml",
        ),
    ] {
        let _ = fs::remove_dir_all(&project);
        write_project(&project, clutch);
        let (status, _, stderr) = pack(&project, &out);
        assert_eq!(status, Some(1), "{expected}");
        assert!(stderr.contains(expected), "{expected}: {stderr}");
    }

    let _ = fs::remove_dir_all(&project);
    write_project(&project, "name = \"demo\"\nversion = \"1.0.0\"\n");
    fs::remove_file(project.join("project.toml")).expect("remove project.toml");
    let (status, _, stderr) = pack(&project, &out);
    assert_eq!(status, Some(1));
    assert!(
        stderr.contains("or a project, with a project.toml"),
        "{stderr}"
    );

    write_project(&project, "name = \"demo\"\nversion = \"1.0.0\"\n");

    let (status, _, stderr) = pack(&root.join("work"), &out);
    assert_eq!(status, Some(1));
    assert!(stderr.contains("is not a clutch directory"), "{stderr}");
    assert!(!out.join("demo-1.0.0.clutch").exists());
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn a_project_declares_dependencies_by_url_and_hash() {
    let root = scratch("project-dependencies");
    let project = root.join("demo");
    let out = root.join("out");
    fs::create_dir_all(&out).expect("create output directory");
    let hash = "a".repeat(64);
    for (dependencies, expected) in [
        (
            format!(
                "[dependencies.md]\nurl = \"https://example.org/md.clutch\"\nsha256 = \"{hash}\"\n"
            ),
            Some("`slug-no-such-curl` was not found"),
        ),
        (
            "[dependencies.md]\nurl = \"https://example.org/md.clutch\"\n".to_string(),
            Some("missing `sha256`"),
        ),
        (
            "[dependencies.md]\nurl = \"https://example.org/md.clutch\"\nsha256 = \"ABC\"\n"
                .to_string(),
            Some("`sha256` in dependency `md` must be 64 lowercase hexadecimal digits"),
        ),
        (
            format!("[dependencies.md]\nurl = \"x\"\nsha256 = \"{hash}\"\nversion = \"1\"\n"),
            Some("unknown key `version` in dependency `md`"),
        ),
    ] {
        let _ = fs::remove_dir_all(&project);
        write_project(
            &project,
            &format!("name = \"demo\"\nversion = \"1.0.0\"\n{dependencies}"),
        );
        let (status, _, stderr) = pack(&project, &out);
        match expected {
            None => assert_eq!(status, Some(0), "{stderr}"),
            Some(message) => {
                assert_eq!(status, Some(1), "{message}");
                assert!(stderr.contains(message), "{message}: {stderr}");
            }
        }
    }
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn a_project_imports_modules_from_its_pinned_dependencies() {
    let root = scratch("project-dependency-run");
    let out = root.join("out");
    let store = root.join("store");
    fs::create_dir_all(&out).expect("create output directory");
    let greeter = root.join("greeter.clutch");
    write_directory(
        &greeter,
        &[
            (
                "clutch.toml",
                "name = \"greeter\"\nversion = \"1.0.0\"\n[modules]\n\
                 \"lib.greeter\" = { source = \"greet.slug\" }\n",
            ),
            (
                "greet.slug",
                "export val greet = fn(name:str) { \"hello, \" + name }\n",
            ),
        ]
        .into_iter()
        .map(|(name, text)| (name.to_owned(), text.as_bytes().to_vec()))
        .collect(),
    );
    let (status, _, stderr) = pack(&greeter, &out);
    assert_eq!(status, Some(0), "{stderr}");
    let archive = out.join("greeter-1.0.0.clutch");
    let hash = slug_desktop_loader::store::sha256_hex(&fs::read(&archive).expect("read archive"));

    let project = root.join("app");
    fs::create_dir_all(project.join("src")).expect("create project");
    fs::write(
        project.join("src/main.slug"),
        "val {greet} = import(\"lib.greeter\")\nval main = fn(args:list) { println(greet(\"deps\")) }\n",
    )
    .expect("write main");
    let write_manifest = |hash: &str| {
        fs::write(
            project.join("project.toml"),
            format!(
                "name = \"app\"\n[dependencies.greeter]\nurl = '{}'\nsha256 = \"{hash}\"\n",
                archive.display()
            ),
        )
        .expect("write project.toml");
    };
    let run = |offline: bool| {
        let mut command = slug();
        command
            .current_dir(&project)
            .env("SLUG_ROOT", &store)
            .arg(".");
        if offline {
            command.env("SLUG_OFFLINE", "1");
        }
        let output = command.output().expect("run slug");
        (
            output.status.code(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };

    write_manifest(&hash);
    let (status, stdout, stderr) = run(true);
    assert_eq!(status, Some(1), "offline before fetching");
    assert!(stderr.contains("offline mode is on"), "{stderr}");
    let (status, stdout_online, stderr) = run(false);
    assert_eq!(status, Some(0), "{stderr}");
    assert_eq!(stdout_online, "hello, deps\n");
    assert!(stdout.is_empty());
    assert!(
        store
            .join("repo/sha256")
            .join(format!("{hash}.clutch"))
            .is_file()
    );

    // Stored, so neither the source file nor the network is needed again.
    fs::remove_file(&archive).expect("remove source archive");
    let (status, stdout, stderr) = run(true);
    assert_eq!(status, Some(0), "{stderr}");
    assert_eq!(stdout, "hello, deps\n");

    // A hash that is not the archive's is refused, and nothing is stored.
    let wrong = "0".repeat(64);
    write_manifest(&wrong);
    let (status, _, stderr) = run(false);
    assert_eq!(status, Some(1));
    assert!(stderr.contains("dependency `greeter`"), "{stderr}");
    assert!(
        !store
            .join("repo/sha256")
            .join(format!("{wrong}.clutch"))
            .exists()
    );
    fs::remove_dir_all(root).expect("remove scratch directory");
}

/// Packs a clutch `name` with `manifest_tail` after its identity and the
/// given module files, and returns the archive and its SHA-256.
pub(crate) fn pack_dependency(
    root: &Path,
    name: &str,
    manifest_tail: &str,
    modules: &[(&str, &str)],
) -> (PathBuf, String) {
    let out = root.join("out");
    fs::create_dir_all(&out).expect("create output directory");
    let directory = root.join(format!("{name}.clutch"));
    let mut files: BTreeMap<String, Vec<u8>> = modules
        .iter()
        .map(|(file, text)| ((*file).to_owned(), text.as_bytes().to_vec()))
        .collect();
    files.insert(
        "clutch.toml".into(),
        format!("name = \"{name}\"\nversion = \"1.0.0\"\n{manifest_tail}").into_bytes(),
    );
    write_directory(&directory, &files);
    let (status, _, stderr) = pack(&directory, &out);
    assert_eq!(status, Some(0), "{stderr}");
    let archive = out.join(format!("{name}-1.0.0.clutch"));
    let hash = slug_desktop_loader::store::sha256_hex(&fs::read(&archive).expect("read archive"));
    (archive, hash)
}

#[test]
fn a_dependency_keeps_its_main_to_itself() {
    let root = scratch("dependency-main");
    let store = root.join("store");
    // Two libraries, each with a program that is its own `main`, which one
    // of its modules imports.
    let library = |name: &str| {
        pack_dependency(
            &root,
            name,
            &format!(
                "[modules.main]\nsource = \"main.slug\"\n\
                 [modules.\"lib.{name}\"]\nsource = \"part.slug\"\n\
                 [programs]\n{name} = \"main\"\n"
            ),
            &[
                (
                    "main.slug",
                    &format!("export val who = \"{name}\"\nprintln(who)\n"),
                ),
                (
                    "part.slug",
                    "export val own = fn():str { import(\"main\").who }\n",
                ),
            ],
        )
        .0
    };
    let (one, two) = (library("one"), library("two"));

    let app = root.join("app");
    fs::create_dir_all(app.join("src")).expect("create project");
    fs::write(
        app.join("project.toml"),
        "name = \"app\"\nversion = \"1.0.0\"\n",
    )
    .expect("write project");
    fs::write(
        app.join("src/main.slug"),
        "val {own: one} = import(\"lib.one\")\nval {own: two} = import(\"lib.two\")\n\
         println(one(), two())\n",
    )
    .expect("write main");
    for archive in [&one, &two] {
        let (status, _, stderr) =
            run_with_store(&app, &store, &["add", &archive.to_string_lossy()]);
        assert_eq!(status, Some(0), "{stderr}");
    }
    let (status, run, stderr) = run_with_store(&app, &store, &["."]);
    assert_eq!(status, Some(0), "{stderr}");
    // Each library's `main` runs when its own module first imports it.
    assert_eq!(run, "one\ntwo\none two\n");

    let out = root.join("packed");
    fs::create_dir_all(&out).expect("create output directory");
    let (status, _, stderr) = run_with_store(&app, &store, &["pack", ".", &out.to_string_lossy()]);
    assert_eq!(status, Some(0), "{stderr}");
    let archive = out.join("app-1.0.0.clutch");
    let (status, packed, stderr) = run_with_store(&root, &store, &[&archive.to_string_lossy()]);
    assert_eq!(status, Some(0), "{stderr}");
    assert_eq!(packed, run);
    let compiled = out.join("app.cslug").display().to_string();
    let (status, _, stderr) =
        run_with_store(&app, &store, &["compile", "src/main.slug", &compiled]);
    assert_eq!(status, Some(0), "{stderr}");
    let (status, artifact, stderr) = run_with_store(&root, &store, &[&compiled]);
    assert_eq!(status, Some(0), "{stderr}");
    assert_eq!(artifact, run);
    fs::remove_dir_all(root).expect("remove scratch directory");
}

/// What a checkout has installed is not there where an archive is used.
#[test]
fn pack_refuses_an_import_that_only_an_installed_clutch_provides() {
    let root = scratch("pack-undeclared");
    let home = root.join("home");
    let word = BTreeMap::from([
        (
            "clutch.toml".into(),
            b"[modules]\n\"lib.word\" = { source = \"word.slug\" }\n".to_vec(),
        ),
        ("word.slug".into(), b"export val word = \"w\"\n".to_vec()),
    ]);
    write_directory(&home.join("clutch/word.clutch"), &word);
    let app = root.join("app.clutch");
    write_directory(
        &app,
        &BTreeMap::from([
            (
                "clutch.toml".into(),
                b"name = \"app\"\nversion = \"1.0.0\"\n[modules]\n\
                  \"app.main\" = { source = \"main.slug\" }\n"
                    .to_vec(),
            ),
            (
                "main.slug".into(),
                b"val {word} = import(\"lib.word\")\nexport val shout = word\n".to_vec(),
            ),
        ]),
    );
    let output = slug()
        .env("SLUG_HOME", &home)
        .arg("pack")
        .arg(&app)
        .arg(&root)
        .output()
        .expect("run slug pack");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("`lib.word` was not found"), "{stderr}");
    assert!(
        stderr.contains("`[dependencies]` of clutch.toml"),
        "{stderr}"
    );
    assert!(!root.join("app-1.0.0.clutch").exists());
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[cfg(unix)]
#[test]
fn a_dependency_is_fetched_over_http_by_curl() {
    use std::os::unix::fs::PermissionsExt;
    let root = scratch("project-dependency-http");
    let store = root.join("store");
    let (archive, hash) = pack_dependency(
        &root,
        "greeter",
        "[modules]\n\"lib.greeter\" = { source = \"greet.slug\" }\n",
        &[(
            "greet.slug",
            "export val greet = fn(name:str) { \"hello, \" + name }\n",
        )],
    );
    // A `curl` that serves the archive for one address and fails for others.
    let curl = root.join("curl");
    fs::write(
        &curl,
        format!(
            "#!/bin/sh\nfor argument in \"$@\"; do last=$argument; done\n\
             if [ \"$last\" = \"https://example.org/greeter.clutch\" ]; then cat '{}'; else \
             echo 'curl: (22) The requested URL returned error: 404' >&2; exit 22; fi\n",
            archive.display()
        ),
    )
    .expect("write curl");
    fs::set_permissions(&curl, fs::Permissions::from_mode(0o755)).expect("chmod curl");

    let project = root.join("app");
    fs::create_dir_all(project.join("src")).expect("create project");
    fs::write(
        project.join("src/main.slug"),
        "val {greet} = import(\"lib.greeter\")\nval main = fn(args:list) { println(greet(\"web\")) }\n",
    )
    .expect("write main");
    let run = |url: &str| {
        fs::write(
            project.join("project.toml"),
            format!(
                "name = \"app\"\n[dependencies.greeter]\nurl = \"{url}\"\nsha256 = \"{hash}\"\n"
            ),
        )
        .expect("write project.toml");
        let output = slug()
            .current_dir(&project)
            .env("SLUG_ROOT", &store)
            .env("SLUG_CURL", &curl)
            .arg(".")
            .output()
            .expect("run slug");
        (
            output.status.code(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    let (status, _, stderr) = run("https://example.org/missing.clutch");
    assert_eq!(status, Some(1));
    assert!(stderr.contains("404"), "{stderr}");
    let (status, stdout, stderr) = run("https://example.org/greeter.clutch");
    assert_eq!(status, Some(0), "{stderr}");
    assert_eq!(stdout, "hello, web\n");
    fs::remove_dir_all(root).expect("remove scratch directory");
}

/// Runs slug in `directory` with `SLUG_ROOT` set to `store`.
fn run_with_store(
    directory: &Path,
    store: &Path,
    arguments: &[&str],
) -> (Option<i32>, String, String) {
    let output = slug()
        .current_dir(directory)
        .env("SLUG_ROOT", store)
        .args(arguments)
        .output()
        .expect("run slug");
    (
        output.status.code(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

/// A project depending on `mid`, which depends on `base`, and a checkout of
/// `base` to fork: the scratch root, store, project, and the `--fork` value.
fn fork_fixture(name: &str) -> (PathBuf, PathBuf, PathBuf, String) {
    let root = scratch(name);
    let store = root.join("store");
    let (base, base_hash) = pack_dependency(
        &root,
        "base",
        "[modules]\n\"lib.base\" = { source = \"base.slug\" }\n",
        &[("base.slug", "export val word = \"base\"\n")],
    );
    let (mid, mid_hash) = pack_dependency(
        &root,
        "mid",
        &format!(
            "[modules]\n\"lib.mid\" = {{ source = \"mid.slug\" }}\n\
             [dependencies.base]\nurl = '{}'\nsha256 = \"{base_hash}\"\n",
            base.display()
        ),
        &[(
            "mid.slug",
            "val {word} = import(\"lib.base\")\nexport val greeting = \"mid+\" + word\n",
        )],
    );
    // A checkout of `base` being worked on, and `mid` too.
    let dev = root.join("dev");
    let base_fork = dev.join("base.clutch");
    write_directory(
        &base_fork,
        &[
            (
                "clutch.toml",
                "name = \"base\"\nversion = \"1.1.0\"\n[modules]\n\
                 \"lib.base\" = { source = \"base.slug\" }\n",
            ),
            ("base.slug", "export val word = \"forked\"\n"),
        ]
        .into_iter()
        .map(|(name, text)| (name.to_owned(), text.as_bytes().to_vec()))
        .collect(),
    );
    let project = root.join("app");
    fs::create_dir_all(project.join("src")).expect("create project");
    fs::write(
        project.join("project.toml"),
        format!(
            "name = \"app\"\n[dependencies.mid]\nurl = '{}'\nsha256 = \"{mid_hash}\"\n",
            mid.display()
        ),
    )
    .expect("write project.toml");
    fs::write(
        project.join("src/main.slug"),
        "val {greeting} = import(\"lib.mid\")\nval main = fn(args:list) { println(greeting) }\n",
    )
    .expect("write main");
    let fork = format!("base={}", base_fork.display());
    (root, store, project, fork)
}

#[test]
fn a_fork_replaces_a_dependency_for_one_run() {
    let (root, store, project, fork) = fork_fixture("fork");

    // As pinned, then with the transitive dependency replaced.
    let (status, stdout, stderr) = run_with_store(&project, &store, &["."]);
    assert_eq!(status, Some(0), "{stderr}");
    assert_eq!((stdout.as_str(), stderr.as_str()), ("mid+base\n", ""));
    let (status, stdout, stderr) = run_with_store(&project, &store, &["--fork", &fork, "."]);
    assert_eq!(status, Some(0), "{stderr}");
    assert_eq!(stdout, "mid+forked\n");
    assert!(
        stderr.contains("using the local fork of `base`") && stderr.contains("not hash-verified"),
        "{stderr}"
    );
    let (status, stdout, _) = run_with_store(&project, &store, &[&format!("--fork={fork}"), "."]);
    assert_eq!((status, stdout.as_str()), (Some(0), "mid+forked\n"));

    // The tree shows it. The pinned archive is untouched in the store.
    let (status, stdout, stderr) =
        run_with_store(&project, &store, &["--fork", &fork, "deps", "tree"]);
    assert_eq!(status, Some(0), "{stderr}");
    assert!(
        stdout.contains(&format!("base: base 1.1.0{} sha256:", packed()))
            && stdout.contains("(fork of "),
        "{stdout}"
    );
    let (_, stdout, _) = run_with_store(&project, &store, &["deps", "tree"]);
    assert!(
        stdout.contains("base: base 1.0.0") && !stdout.contains("fork"),
        "{stdout}"
    );

    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn bad_forks_are_refused() {
    let (root, store, project, fork) = fork_fixture("fork-refused");
    // A fork that replaces nothing, a fork of another clutch, and bad forms.
    let other = root.join("other.clutch");
    fs::create_dir_all(&other).expect("create other");
    fs::write(
        other.join("clutch.toml"),
        "name = \"other\"\nversion = \"1.0.0\"\n[modules]\n\"lib.other\" = { source = \"o.slug\" }\n",
    )
    .expect("write other");
    fs::write(other.join("o.slug"), "export val x = 1\n").expect("write other module");
    for (arguments, expected) in [
        (
            vec![format!("other={}", other.display())],
            "--fork other matches no dependency of this project",
        ),
        (
            vec![format!("base={}", other.display())],
            "is the clutch `other`, not `base`",
        ),
        (vec!["base".to_owned()], "--fork takes name=path"),
        (vec!["base=/no/such/dir".to_owned()], "is not a directory"),
    ] {
        let (status, _, stderr) = run_with_store(&project, &store, &["--fork", &arguments[0], "."]);
        assert_eq!(status, Some(1), "{expected}");
        assert!(stderr.contains(expected), "{expected}: {stderr}");
    }

    // Not for archives, and not for a lone program.
    let (status, _, stderr) = run_with_store(&project, &store, &["--fork", &fork, "pack", "."]);
    assert_eq!(status, Some(1));
    assert!(stderr.contains("pack does not take --fork"), "{stderr}");
    fs::write(root.join("work/solo.slug"), "println(1)\n").expect("write solo");
    let (status, _, stderr) =
        run_with_store(&root.join("work"), &store, &["--fork", &fork, "solo.slug"]);
    assert_eq!(status, Some(1));
    assert!(
        stderr.contains("applies to a project or a clutch"),
        "{stderr}"
    );

    // The importer's view is unchanged: the project still cannot import `base`.
    fs::write(
        project.join("src/main.slug"),
        "val {word} = import(\"lib.base\")\nval main = fn(args:list) { println(word) }\n",
    )
    .expect("write main");
    let (status, _, stderr) = run_with_store(&project, &store, &["--fork", &fork, "."]);
    assert_eq!(status, Some(1));
    assert!(
        stderr.contains("which this project does not depend on directly"),
        "{stderr}"
    );
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn a_project_directory_can_be_the_fork() {
    let root = scratch("fork-project");
    let store = root.join("store");
    let (greeter, hash) = pack_dependency(
        &root,
        "greeter",
        "[modules]\n\"lib.greeter\" = { source = \"greet.slug\" }\n",
        &[(
            "greet.slug",
            "export val greet = fn(name:str) { \"hello, \" + name }\n",
        )],
    );
    // The same clutch as a project, under development.
    let dev = root.join("greeter-dev");
    write_directory(
        &dev,
        &[
            ("project.toml", "name = \"greeter\"\nversion = \"2.0.0\"\n"),
            (
                "src/lib/greeter.slug",
                "export val greet = fn(name:str) { \"hi, \" + name }\n",
            ),
        ]
        .into_iter()
        .map(|(name, text)| (name.to_owned(), text.as_bytes().to_vec()))
        .collect(),
    );
    let project = root.join("app");
    fs::create_dir_all(project.join("src")).expect("create project");
    fs::write(
        project.join("project.toml"),
        format!(
            "name = \"app\"\n[dependencies.greeter]\nurl = '{}'\nsha256 = \"{hash}\"\n",
            greeter.display()
        ),
    )
    .expect("write project.toml");
    fs::write(
        project.join("src/main.slug"),
        "val {greet} = import(\"lib.greeter\")\nval main = fn(args:list) { println(greet(\"x\")) }\n",
    )
    .expect("write main");
    let fork = format!("greeter={}", dev.display());
    let (_, stdout, stderr) = run_with_store(&project, &store, &["."]);
    assert_eq!(stdout, "hello, x\n", "{stderr}");
    let (status, stdout, stderr) = run_with_store(&project, &store, &["--fork", &fork, "."]);
    assert_eq!(status, Some(0), "{stderr}");
    assert_eq!(stdout, "hi, x\n");
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn a_project_takes_a_pin_over_an_installed_directory() {
    let root = scratch("dependency-over-installed");
    let installed = root.join("home/clutch/base.clutch");
    let manifest = "[modules]\n\"lib.base\" = { source = \"base.slug\" }\n";
    write_directory(
        &installed,
        &[
            (
                "clutch.toml",
                format!("name = \"base\"\nversion = \"0.9.0\"\n{manifest}"),
            ),
            ("base.slug", "export val word = \"installed\"\n".to_owned()),
        ]
        .into_iter()
        .map(|(name, text)| (name.to_owned(), text.into_bytes()))
        .collect(),
    );
    let (archive, hash) = pack_dependency(
        &root,
        "base",
        manifest,
        &[("base.slug", "export val word = \"pinned\"\n")],
    );
    let project = root.join("app");
    fs::create_dir_all(project.join("src")).expect("create project");
    fs::write(
        project.join("src/main.slug"),
        "val {word} = import(\"lib.base\")\nval main = fn(args:list) { println(word) }\n",
    )
    .expect("write main");
    let run = |dependencies: &str| {
        fs::write(
            project.join("project.toml"),
            format!("name = \"app\"\n{dependencies}"),
        )
        .expect("write project.toml");
        let output = slug()
            .current_dir(&project)
            .env("SLUG_HOME", root.join("home"))
            .env("SLUG_ROOT", root.join("store"))
            .arg(".")
            .output()
            .expect("run slug");
        (
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    // Undeclared, the installed directory is not the project's to import.
    let (stdout, stderr) = run("");
    assert!(
        stderr.contains("`lib.base` was not found"),
        "{stdout}{stderr}"
    );
    assert!(stderr.contains("`slug add base`"), "{stderr}");
    let pinned = format!(
        "[dependencies.base]\nurl = '{}'\nsha256 = \"{hash}\"\n",
        archive.display()
    );
    assert_eq!(run(&pinned).0, "pinned\n");
    assert_eq!(run("[dependencies.base]\n").0, "installed\n");
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn a_dependency_with_only_a_name_is_the_directory_in_clutch() {
    let root = scratch("local-dependency");
    let project = root.join("app");
    let clutch = |name: &str, extra: &str, source: &str| {
        let manifest = format!(
            "name = \"{name}\"\nversion = \"1.0.0\"\n[modules]\n\"lib.{name}\" = {{ source = \"{name}.slug\" }}\n{extra}"
        );
        write_directory(
            &project.join(format!("clutch/{name}.clutch")),
            &[
                ("clutch.toml".to_owned(), manifest),
                (format!("{name}.slug"), source.to_owned()),
            ]
            .into_iter()
            .map(|(name, text)| (name, text.into_bytes()))
            .collect(),
        );
    };
    // `top` depends on `base`, also by name.
    clutch("base", "", "export val word = \"base\"\n");
    clutch(
        "top",
        "[dependencies.base]\n",
        "val {word} = import(\"lib.base\")\nexport val both = word\n",
    );
    fs::create_dir_all(project.join("src")).expect("create src");
    write_project(
        &project,
        "name = \"app\"\nversion = \"1.0.0\"\n[dependencies.top]\n",
    );
    fs::write(
        project.join("src/main.slug"),
        "val {both} = import(\"lib.top\")\nval main = fn(args:list) { println(both) }\n",
    )
    .expect("write main");
    let run = |args: &[&str]| {
        let output = slug()
            .current_dir(&project)
            .env("SLUG_ROOT", root.join("store"))
            .args(args)
            .output()
            .expect("run slug");
        (
            output.status.success(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    let (ok, stdout, stderr) = run(&["."]);
    assert!(ok, "{stderr}");
    assert_eq!(stdout, "base\n");

    let (ok, stdout, stderr) = run(&["deps", "tree"]);
    assert!(ok, "{stderr}");
    assert!(stdout.contains("top: top 1.0.0 local\n"), "{stdout}");
    let (ok, stdout, stderr) = run(&["deps", "fetch"]);
    assert!(ok, "{stderr}");
    assert_eq!(stdout, "0 clutches in the store\n");

    let (ok, _, stderr) = run(&["pack", ".", "out"]);
    assert!(!ok);
    assert!(stderr.contains("dependency `top`"), "{stderr}");

    // A fork takes its place, with or without the directory.
    let fork = root.join("fork/top.clutch");
    write_directory(
        &fork,
        &[
            (
                "clutch.toml",
                "name = \"top\"\nversion = \"2.0.0\"\n[modules]\n\"lib.top\" = { source = \"top.slug\" }\n",
            ),
            ("top.slug", "export val both = \"forked\"\n"),
        ]
        .into_iter()
        .map(|(name, text)| (name.to_owned(), text.as_bytes().to_vec()))
        .collect(),
    );
    fs::remove_dir_all(project.join("clutch/top.clutch")).expect("remove top");
    let flag = format!("top={}", fork.display());
    let (ok, stdout, stderr) = run(&["--fork", &flag, "."]);
    assert!(ok, "{stderr}");
    assert_eq!(stdout, "forked\n");

    let (ok, _, stderr) = run(&["."]);
    assert!(!ok);
    assert!(
        stderr.contains("there is no clutch/top.clutch directory"),
        "{stderr}"
    );
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn a_forked_project_brings_its_own_local_clutches() {
    let root = scratch("fork-local");
    let (lib, hash) = pack_dependency(
        &root,
        "lib",
        "[modules]\n\"lib.word\" = { source = \"word.slug\" }\n",
        &[("word.slug", "export val word = \"pinned\"\n")],
    );
    let checkout = root.join("elsewhere/checkout");
    fs::create_dir_all(checkout.join("src/lib")).expect("create checkout");
    write_project(
        &checkout,
        "name = \"lib\"\nversion = \"2.0.0\"\n[dependencies.helper]\n",
    );
    fs::write(
        checkout.join("src/lib/word.slug"),
        "val {help} = import(\"helper.help\")\nexport val word = help\n",
    )
    .expect("write module");
    write_directory(
        &checkout.join("clutch/helper.clutch"),
        &[
            (
                "clutch.toml",
                "name = \"helper\"\nversion = \"1.0.0\"\n[modules]\n\"helper.help\" = { source = \"help.slug\" }\n",
            ),
            ("help.slug", "export val help = \"helped\"\n"),
        ]
        .into_iter()
        .map(|(name, text)| (name.to_owned(), text.as_bytes().to_vec()))
        .collect(),
    );
    let project = root.join("app");
    fs::create_dir_all(project.join("src")).expect("create project");
    write_project(
        &project,
        &format!(
            "name = \"app\"\n[dependencies.lib]\nurl = '{}'\nsha256 = \"{hash}\"\n",
            lib.display()
        ),
    );
    fs::write(
        project.join("src/main.slug"),
        "val {word} = import(\"lib.word\")\nval main = fn(args:list) { println(word) }\n",
    )
    .expect("write main");
    let output = slug()
        .current_dir(&project)
        .env("SLUG_ROOT", root.join("store"))
        .args(["--fork", &format!("lib={}", checkout.display()), "."])
        .output()
        .expect("run slug");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert_eq!(output.stdout, b"helped\n");
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn a_checkout_project_declares_standard_clutches_by_name() {
    let root = scratch("checkout-standard");
    fs::create_dir_all(root.join("src")).expect("create project");
    write_project(
        &root,
        "name = \"app\"\n[dependencies.slug-core]\n[dependencies.slug-text-mustache]\n",
    );
    fs::write(
        root.join("src/main.slug"),
        "val m = import(\"slug.text.mustache\")\nval main = fn(args:list) { println(\"ok\") }\n",
    )
    .expect("write main");
    let fork = format!(
        "slug-text-mustache={}",
        crate::workspace_root()
            .join("clutch/slug-text-mustache.clutch")
            .display()
    );
    for args in [vec!["."], vec!["--fork", &fork, "."]] {
        let output = slug()
            .current_dir(&root)
            .env("SLUG_ROOT", root.join("store"))
            .args(&args)
            .output()
            .expect("run slug");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{args:?}: {stderr}");
        assert_eq!(output.stdout, b"ok\n");
    }
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn a_project_imports_only_from_its_direct_dependencies() {
    let root = scratch("project-direct-only");
    let store = root.join("store");
    let (base, base_hash) = pack_dependency(
        &root,
        "base",
        "[modules]\n\"lib.base\" = { source = \"base.slug\" }\n",
        &[("base.slug", "export val word = \"base\"\n")],
    );
    let (mid, mid_hash) = pack_dependency(
        &root,
        "mid",
        &format!(
            "[modules]\n\"lib.mid\" = {{ source = \"mid.slug\" }}\n\
             [dependencies.base]\nurl = '{}'\nsha256 = \"{base_hash}\"\n",
            base.display()
        ),
        &[(
            "mid.slug",
            "val {word} = import(\"lib.base\")\nexport val greeting = \"mid+\" + word\n",
        )],
    );
    let project = root.join("app");
    fs::create_dir_all(project.join("src")).expect("create project");
    let manifest = |extra: &str| {
        fs::write(
            project.join("project.toml"),
            format!(
                "name = \"app\"\n[dependencies.mid]\nurl = '{}'\nsha256 = \"{mid_hash}\"\n{extra}",
                mid.display()
            ),
        )
        .expect("write project.toml");
    };
    let run = || {
        let output = slug()
            .current_dir(&project)
            .env("SLUG_ROOT", &store)
            .arg(".")
            .output()
            .expect("run slug");
        (
            output.status.code(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };

    // The dependency may use what it declares; the project uses the dependency.
    manifest("");
    fs::write(
        project.join("src/main.slug"),
        "val {greeting} = import(\"lib.mid\")\nval main = fn(args:list) { println(greeting) }\n",
    )
    .expect("write main");
    let (status, stdout, stderr) = run();
    assert_eq!(status, Some(0), "{stderr}");
    assert_eq!(stdout, "mid+base\n");

    // The project does not declare `base`, so it cannot import it.
    fs::write(
        project.join("src/main.slug"),
        "val {word} = import(\"lib.base\")\nval main = fn(args:list) { println(word) }\n",
    )
    .expect("write main");
    let (status, _, stderr) = run();
    assert_eq!(status, Some(1));
    assert!(
        stderr.contains("module `lib.base` comes from `mid > base` (base), which this project does not depend on directly"),
        "{stderr}"
    );

    // A module another importer already loaded is still checked for this
    // importer, and so is a computed import.
    for main in [
        "val {greeting} = import(\"lib.mid\")\nval {word} = import(\"lib.base\")\n\
         val main = fn(args:list) { println(greeting + word) }\n",
        "val {greeting} = import(\"lib.mid\")\nval name = \"lib.\" + \"base\"\n\
         val {word} = import<{word: str}>(name)\nval main = fn(args:list) { println(greeting + word) }\n",
    ] {
        fs::write(project.join("src/main.slug"), main).expect("write main");
        let (status, stdout, stderr) = run();
        assert_eq!(status, Some(1), "{main}: {stdout}");
        assert!(
            stderr.contains("which this project does not depend on directly"),
            "{main}: {stderr}"
        );
    }
    fs::write(
        project.join("src/main.slug"),
        "val {word} = import(\"lib.base\")\nval main = fn(args:list) { println(word) }\n",
    )
    .expect("write main");

    // Declaring it makes it importable.
    manifest(&format!(
        "[dependencies.base]\nurl = '{}'\nsha256 = \"{base_hash}\"\n",
        base.display()
    ));
    let (status, stdout, stderr) = run();
    assert_eq!(status, Some(0), "{stderr}");
    assert_eq!(stdout, "base\n");
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
#[allow(clippy::too_many_lines)]
fn dependency_commands_edit_the_project_and_inspect_the_store() {
    let root = scratch("dependency-commands");
    let store = root.join("store");
    let (base, base_hash) = pack_dependency(
        &root,
        "base",
        "[modules]\n\"lib.base\" = { source = \"base.slug\" }\n",
        &[("base.slug", "export val word = \"base\"\n")],
    );
    let (mid, _) = pack_dependency(
        &root,
        "mid",
        &format!(
            "[modules]\n\"lib.mid\" = {{ source = \"mid.slug\" }}\n\
             [dependencies.base]\nurl = '{}'\nsha256 = \"{base_hash}\"\n",
            base.display()
        ),
        &[(
            "mid.slug",
            "val {word} = import(\"lib.base\")\nexport val x = word\n",
        )],
    );
    let project = root.join("app");
    fs::create_dir_all(project.join("src")).expect("create project");
    fs::write(project.join("project.toml"), "# my app\nname = \"app\"\n").expect("project.toml");
    let run = |arguments: &[&str]| {
        let output = slug()
            .current_dir(&project)
            .env("SLUG_ROOT", &store)
            .args(arguments)
            .output()
            .expect("run slug");
        (
            output.status.code(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    let mid_path = mid.to_string_lossy().into_owned();

    let (status, stdout, stderr) = run(&["add", &mid_path]);
    assert_eq!(status, Some(0), "{stderr}");
    assert!(
        stdout.starts_with("added `mid`: mid 1.0.0 sha256:"),
        "{stdout}"
    );
    let manifest = fs::read_to_string(project.join("project.toml")).expect("read project.toml");
    assert!(
        manifest.starts_with("# my app\nname = \"app\"\n"),
        "{manifest}"
    );
    assert!(manifest.contains("[dependencies.mid]"), "{manifest}");

    // A clutch already pinned is reported and left alone.
    let before = fs::read_to_string(project.join("project.toml")).expect("read project.toml");
    let (status, stdout, stderr) = run(&["add", &mid_path]);
    assert_eq!(status, Some(0), "{stderr}");
    assert!(
        stdout.contains("mid is already a dependency, as `mid`; not added"),
        "{stdout}"
    );
    assert_eq!(
        fs::read_to_string(project.join("project.toml")).expect("read project.toml"),
        before
    );
    // A label another dependency holds is still refused.
    let base_path = base.to_string_lossy().into_owned();
    let (status, _, stderr) = run(&["add", &base_path, "mid"]);
    assert_eq!(status, Some(1));
    assert!(stderr.contains("already a dependency"), "{stderr}");

    let (status, stdout, stderr) = run(&["deps", "tree"]);
    assert_eq!(status, Some(0), "{stderr}");
    let lines = stdout.lines().collect::<Vec<_>>();
    assert!(
        lines[0].starts_with(&format!("mid: mid 1.0.0{} sha256:", packed())),
        "{stdout}"
    );
    assert_eq!(lines[1], "  provides lib.mid");
    assert!(
        lines[2].starts_with(&format!("  base: base 1.0.0{} sha256:", packed())),
        "{stdout}"
    );
    assert_eq!(lines[3], "    provides lib.base");

    let (status, stdout, _) = run(&["repo", "list"]);
    assert_eq!(status, Some(0));
    assert_eq!(stdout.lines().count(), 2, "{stdout}");
    let (status, stdout, stderr) = run(&["deps", "fetch"]);
    assert_eq!(status, Some(0), "{stderr}");
    assert_eq!(stdout, "2 clutches in the store\n");

    let (status, stdout, stderr) = run(&["remove", "mid"]);
    assert_eq!(status, Some(0), "{stderr}");
    assert_eq!(stdout, "removed `mid`\n");
    assert_eq!(
        fs::read_to_string(project.join("project.toml")).expect("read project.toml"),
        "# my app\nname = \"app\"\n"
    );
    let (status, _, stderr) = run(&["remove", "mid"]);
    assert_eq!(status, Some(1));
    assert!(
        stderr.contains("`mid` is not a dependency: the project has none"),
        "{stderr}"
    );

    // Several at once: the ones already pinned are skipped, the rest added.
    let (status, stdout, stderr) = run(&["add", &mid_path, &mid_path, &base_path]);
    assert_eq!(status, Some(0), "{stderr}");
    assert_eq!(
        stdout.matches("already a dependency").count(),
        1,
        "{stdout}"
    );
    assert!(stdout.contains("added `mid`"), "{stdout}");
    assert!(stdout.contains("added `base`"), "{stdout}");
    let (status, stdout, stderr) = run(&["add", &mid_path, &base_path]);
    assert_eq!(status, Some(0), "{stderr}");
    assert_eq!(stdout.matches("not added").count(), 2, "{stdout}");

    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn repo_commands_install_find_and_purge_archives() {
    let root = scratch("repo-commands");
    let store = root.join("store");
    let (base, base_hash) = pack_dependency(
        &root,
        "base",
        "[modules]\n\"lib.base\" = { source = \"base.slug\" }\n",
        &[("base.slug", "export val word = \"base\"\n")],
    );
    let run = |arguments: &[&str]| {
        let output = slug()
            .current_dir(root.join("work"))
            .env("SLUG_ROOT", &store)
            .args(arguments)
            .output()
            .expect("run slug");
        (
            output.status.code(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    let (_, stdout, _) = run(&["repo", "list"]);
    assert_eq!(stdout, "no archives\n");
    let (status, stdout, stderr) = run(&["repo", "install", &base.to_string_lossy()]);
    assert_eq!(status, Some(0), "{stderr}");
    assert_eq!(
        stdout,
        format!("base 1.0.0{} sha256:{base_hash}\n", packed())
    );
    let (_, stdout, _) = run(&["repo", "find", "ba"]);
    assert_eq!(
        stdout,
        format!("base 1.0.0{} sha256:{base_hash}\n", packed())
    );
    let (_, stdout, _) = run(&["repo", "find", "zzz"]);
    assert_eq!(stdout, "no archives\n");
    let (status, _, stderr) = run(&["repo", "purge"]);
    assert_eq!(status, Some(1));
    assert!(stderr.contains("needs `--all`"), "{stderr}");
    let (_, stdout, _) = run(&["repo", "purge", &format!("sha256:{base_hash}")]);
    assert_eq!(stdout, "removed 1 archives\n");
    let (_, stdout, _) = run(&["repo", "list"]);
    assert_eq!(stdout, "no archives\n");
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn runs_a_project_directory_as_its_archive_runs() {
    let root = scratch("run-project");
    let project = root.join("demo");
    let out = root.join("out");
    fs::create_dir_all(&out).expect("create output directory");
    write_project(&project, "name = \"demo\"\nversion = \"1.0.0\"\n");
    fs::write(
        project.join("src/demo/seed.slug"),
        "val main = fn(args:list) { println(\"seed \" + cfg(\"count\", \"0\")) }\n",
    )
    .expect("write second program");
    let expected = "hello, project\n0x\"6e6f7465\"\n[\"x\"]\n";

    // From the project's root, by its path, and from elsewhere.
    let (status, stdout, stderr) = run_in(&project, &[".", "x"]);
    assert_eq!(status, Some(0), "{stderr}");
    assert_eq!(stdout, expected);
    let (status, stdout, stderr) = run_in(&root.join("work"), &[&project.to_string_lossy(), "x"]);
    assert_eq!(status, Some(0), "{stderr}");
    assert_eq!(stdout, expected);
    let (status, _, stderr) = pack(&project, &out);
    assert_eq!(status, Some(0), "{stderr}");
    let archive = out.join("demo-1.0.0.clutch");
    let (status, stdout, stderr) = run_in(&project, &[&archive.to_string_lossy(), "x"]);
    assert_eq!(status, Some(0), "{stderr}");
    assert_eq!(stdout, expected);

    // A named program runs its module, which names its options, as packed.
    write_project(
        &project,
        "name = \"demo\"\nversion = \"1.0.0\"\ndefault-program = \"demo\"\n\
         [programs]\ndemo = \"main\"\nseed = \"demo.seed\"\n",
    );
    let (status, _, stderr) = pack(&project, &out);
    assert_eq!(status, Some(0), "{stderr}");
    for target in [
        format!("{}:seed", project.display()),
        format!("{}:seed", archive.display()),
    ] {
        let (status, stdout, stderr) = run_in(&root.join("work"), &[&target, "--count=3"]);
        assert_eq!(status, Some(0), "{target}: {stderr}");
        assert_eq!(stdout, "seed 3\n", "{target}");
    }
    let (status, stdout, stderr) = run_in(&project, &[".", "x"]);
    assert_eq!(status, Some(0), "{stderr}");
    assert_eq!(stdout, expected);

    let (status, _, stderr) = run_in(&project, &[".:other"]);
    assert_eq!(status, Some(1));
    assert!(
        stderr.contains("has no program `other`; its programs are `demo`, `seed`"),
        "{stderr}"
    );
    write_project(&project, "[programs]\nbroken = \"demo.missing\"\n");
    let (status, _, stderr) = run_in(&project, &["."]);
    assert_eq!(status, Some(1));
    assert!(stderr.contains("is not a module under src/"), "{stderr}");
    write_project(&project, "");
    fs::remove_file(project.join("src/main.slug")).expect("remove main");
    let (status, _, stderr) = run_in(&project, &["."]);
    assert_eq!(status, Some(1));
    assert!(stderr.contains("has no programs to run"), "{stderr}");
    let (status, _, stderr) = run_in(&root, &["out"]);
    assert_eq!(status, Some(1));
    assert!(
        stderr.contains("is a directory but not a project"),
        "{stderr}"
    );
    fs::remove_dir_all(root).expect("remove scratch directory");
}

/// A stand-in for `curl` that answers every address with `archive`, and
/// notes its arguments in `log`.
#[cfg(unix)]
fn serving_curl(root: &Path, archive: &Path, log: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let curl = root.join("curl");
    fs::write(
        &curl,
        format!(
            "#!/bin/sh\necho \"$@\" >> '{}'\ncat '{}'\n",
            log.display(),
            archive.display()
        ),
    )
    .expect("write curl");
    fs::set_permissions(&curl, fs::Permissions::from_mode(0o755)).expect("make executable");
    curl
}

#[test]
fn run_takes_everything_bare_slug_takes_and_bare_slug_never_fetches() {
    let root = scratch("run-forms");
    let work = root.join("work");
    write_archive(&work.join("demo-0.1.0.clutch"), &demo_files(MANIFEST));
    // A directory named like a command.
    fs::create_dir_all(work.join("deps/src")).expect("create project");
    fs::write(work.join("deps/project.toml"), "name = \"deps\"\n").expect("write project");
    fs::write(
        work.join("deps/src/main.slug"),
        "val main = fn(args:list) { println(\"project\", args) }\n",
    )
    .expect("write program");
    fs::write(
        work.join("one.slug"),
        "val main = fn(args:list) { println(\"source\", args) }\n",
    )
    .expect("write program");
    let (status, _, stderr) = run_in(&work, &["compile", "one.slug", "one.cslug"]);
    assert_eq!(status, Some(0), "{stderr}");

    for (target, first_line) in [
        ("one.slug", "source [\"run\"]"),
        ("one.cslug", "source [\"run\"]"),
        ("deps", "project [\"run\"]"),
        ("demo-0.1.0.clutch:hello", "hello, clutch"),
    ] {
        // Everything after the target, `run` too, is the program's.
        let (status, stdout, stderr) = run_in(&work, &["run", target, "run"]);
        assert_eq!(
            stdout.lines().next(),
            Some(first_line),
            "{target}: {stderr}"
        );
        // `slug deps` is the command, not the directory.
        if target != "deps" {
            assert_eq!(run_in(&work, &[target, "run"]), (status, stdout, stderr));
        }
    }
    // `run` names a target even where a command has that name.
    let (_, stdout, _) = run_in(&work, &["run", "deps"]);
    assert_eq!(stdout, "project []\n");

    for arguments in [
        &["run", "--allow-unexported", "one.slug"][..],
        &["--diagnostic-format=json", "run", "one.slug"],
    ] {
        let (status, _, stderr) = run_in(&work, arguments);
        assert_eq!(status, Some(0), "{arguments:?}: {stderr}");
    }
    let (status, _, stderr) = run_in(&work, &["run"]);
    assert_eq!(status, Some(1));
    assert!(stderr.contains("run requires a target"), "{stderr}");

    let (status, _, stderr) = run_in(&work, &["https://example.org/demo.clutch"]);
    assert_eq!(status, Some(1));
    assert!(
        stderr.contains("slug run https://example.org/demo.clutch"),
        "{stderr}"
    );
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn run_refuses_addresses_it_should_not_fetch() {
    let root = scratch("run-refusals");
    let work = root.join("work");
    for (target, message) in [
        ("http://example.org/a.clutch", "give the hash"),
        ("file:///tmp/a.clutch", "`http:` and `https:`"),
        ("https://example.org/a.zip", "ending in `.clutch`"),
        (
            "https://example.org/a.clutch#md5=1",
            "only give `sha256=<hash>`",
        ),
        ("https://example.org/a.clutch#sha256=12", "is not a SHA-256"),
    ] {
        let output = slug()
            .current_dir(&work)
            .env("SLUG_ROOT", root.join("store"))
            .env("SLUG_CURL", "slug-no-such-curl")
            .args(["run", target])
            .output()
            .expect("run slug");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(1), "{target}");
        assert!(stderr.contains(message), "{target}: {stderr}");
    }
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[cfg(unix)]
#[test]
fn run_fetches_a_clutch_and_checks_the_hash_it_is_given() {
    let root = scratch("run-remote");
    let work = root.join("work");
    let archive = root.join("demo-0.1.0.clutch");
    write_archive(&archive, &demo_files(MANIFEST));
    let hash = slug_desktop_loader::store::sha256_hex(&fs::read(&archive).expect("read"));
    let log = root.join("curl.log");
    let curl = serving_curl(&root, &archive, &log);
    let store = root.join("store");
    let run = |offline: bool, arguments: &[&str]| {
        let mut command = slug();
        command
            .current_dir(&work)
            .env("SLUG_ROOT", &store)
            .env("SLUG_CURL", &curl)
            .arg("run")
            .args(arguments);
        if offline {
            command.env("SLUG_OFFLINE", "1");
        }
        let output = command.output().expect("run slug");
        (
            output.status.code(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    let fetches = || fs::read_to_string(&log).unwrap_or_default().lines().count();
    let url = "https://example.org/demo.clutch";

    let (status, _, stderr) = run(true, &[url]);
    assert_eq!(status, Some(1));
    assert!(stderr.contains("offline"), "{stderr}");

    // A wrong hash runs and stores nothing.
    let wrong = format!("{url}#sha256={}", "0".repeat(64));
    let (status, stdout, stderr) = run(false, &[&wrong]);
    assert_eq!((status, stdout.as_str()), (Some(1), ""));
    assert!(stderr.contains(&hash), "{stderr}");
    assert!(!store.join("repo").exists());

    // Without a hash: fetched each time, over https all the way, and named.
    let before = fetches();
    for _ in 0..2 {
        let (status, stdout, stderr) = run(false, &[url, "a"]);
        assert_eq!(status, Some(7), "{stderr}");
        assert_eq!(stdout, "hello, clutch\n[\"a\"]\n");
        assert!(
            stderr.contains(&format!("running {url} (sha256 {hash})")),
            "{stderr}"
        );
    }
    assert_eq!(fetches(), before + 2);
    let arguments = fs::read_to_string(&log).expect("read log");
    assert!(arguments.contains("--proto-redir =https "), "{arguments}");

    // With it, the stored copy serves, offline and over plain http too.
    for address in [url, "http://example.org/demo.clutch"] {
        let pinned = format!("{address}:hello#sha256={hash}");
        let (status, _, stderr) = run(true, &[&pinned]);
        assert_eq!(status, Some(7), "{stderr}");
    }
    assert_eq!(fetches(), before + 2);

    // Messages name the address, not the stored file.
    let (status, _, stderr) = run(false, &[&format!("{url}:missing")]);
    assert_eq!(status, Some(1));
    assert!(
        stderr.contains(&format!("{url} has no program `missing`")),
        "{stderr}"
    );

    // An address without a version, such as a GitHub release's
    // `latest/download/`, runs whatever it serves now.
    let mut next = demo_files(&MANIFEST.replace("0.1.0", "0.2.0"));
    for text in next.values_mut() {
        *text = String::from_utf8_lossy(text)
            .replace("\"hello, \"", "\"next release, \"")
            .into_bytes();
    }
    write_archive(&archive, &next);
    let (status, stdout, stderr) = run(false, &[url]);
    assert_eq!(status, Some(7), "{stderr}");
    assert_eq!(stdout, "next release, clutch\n[]\n");
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn watch_refuses_what_it_cannot_run_or_watch() {
    let root = scratch("watch-refusals");
    let work = root.join("work");
    write_archive(&work.join("demo-0.1.0.clutch"), &demo_files(MANIFEST));
    for (arguments, message) in [
        (&["--watch"][..], "requires a target"),
        (&["--watch", "deps"], "is a command"),
        (
            &["--watch", "https://example.org/a.clutch"],
            "slug run --watch",
        ),
        (&["--watch", "demo-0.1.0.clutch"], "no sources to watch"),
        (
            &["run", "--watch", "https://example.org/a.clutch"],
            "no sources to watch",
        ),
    ] {
        let (status, _, stderr) = run_in(&work, arguments);
        assert_eq!(status, Some(1), "{arguments:?}");
        assert!(stderr.contains(message), "{arguments:?}: {stderr}");
    }
    fs::remove_dir_all(root).expect("remove scratch directory");
}
