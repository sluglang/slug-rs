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
fn scratch(name: &str) -> PathBuf {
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
fn a_clutch_cannot_replace_an_installed_module_but_may_be_installed_itself() {
    let root = scratch("layers");
    let work = root.join("work");
    let replacing = MANIFEST.replace(
        "\"demo.greet\" =",
        "\"slug.std\" = { source = \"modules/greet.slug\" }\n\"demo.greet\" =",
    );
    write_archive(&root.join("demo-0.1.0.clutch"), &demo_files(&replacing));
    let (status, _, stderr) = run_in(&work, &["../demo-0.1.0.clutch"]);
    assert_eq!(status, Some(1));
    assert!(
        stderr.contains("module `slug.std` is provided by both"),
        "{stderr}"
    );

    // A clutch the installed repository indexes runs from there.
    let home = root.join("home");
    write_directory(&home.join("clutch/demo.clutch"), &demo_files(MANIFEST));
    fs::write(
        home.join("clutch/manifest.toml"),
        "[modules]\n\"demo.hello\" = \"demo.clutch\"\n\"demo.greet\" = \"demo.clutch\"\n\"demo.fail\" = \"demo.clutch\"\n",
    )
    .expect("write home repository");
    let output = slug()
        .current_dir(&work)
        .env("SLUG_HOME", &home)
        .arg(home.join("clutch/demo.clutch"))
        .output()
        .expect("run an installed clutch");
    assert_eq!(
        output.status.code(),
        Some(7),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "hello, clutch\n[]\n"
    );
    fs::remove_dir_all(root).expect("remove scratch directory");
}
