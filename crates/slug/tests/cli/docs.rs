//! `slug docs`: what it hands the site generator, here a program that prints
//! its arguments.

use super::clutch_programs::scratch;
use super::*;

use std::path::Path;

fn write(path: &Path, contents: &str) {
    fs::create_dir_all(path.parent().expect("a parent")).expect("create folder");
    fs::write(path, contents).expect("write file");
}

/// A project with a dependency of its own, and the stand-in generator.
fn project(name: &str) -> std::path::PathBuf {
    let root = fs::canonicalize(scratch(name)).expect("resolve scratch");
    write(
        &root.join("generator.slug"),
        "val {each} = import(\"slug.std\")\n\
         val main = fn(args:list<str>) { each(args, fn(a:str) { println(a) }) }\n",
    );
    let app = root.join("app");
    write(&app.join("project.toml"), "[dependencies.greet]\n");
    let greet = app.join("clutch/greet.clutch");
    write(
        &greet.join("clutch.toml"),
        "name = \"greet\"\nversion = \"0.1.0\"\n\n[modules]\n\"greet\" = { source = \"greet.slug\" }\n",
    );
    write(&greet.join("greet.slug"), "export val hi = 1\n");
    write(&greet.join("docs/README.md"), "# Greet\n");
    root
}

fn docs(root: &Path, directory: &Path, arguments: &[&str]) -> (bool, String, String) {
    let library = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../clutch/slug-core.clutch");
    let output = slug()
        .current_dir(directory)
        .env("SLUG_SSG", root.join("generator.slug"))
        .env("SLUG_ROOT", root.join("store"))
        .env("SLUG_FIXTURE_CLUTCH", library)
        .env_remove("CLAUDE_PROJECT_DIR")
        .arg("docs")
        .args(arguments)
        .output()
        .expect("run slug");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn a_local_dependency_is_read_where_it_is_edited() {
    let root = project("docs-local");
    let app = root.join("app");
    write(&app.join("website/index.md"), "# Home\n");

    let (ok, stdout, stderr) = docs(&root, &app, &["mcp"]);
    assert!(ok, "{stderr}");
    let mounts = app.join(".slug/docs-site/mounts.toml");
    assert_eq!(
        stdout.lines().collect::<Vec<_>>(),
        [
            "mcp",
            "--project",
            &app.join("website").to_string_lossy(),
            "--mounts",
            &mounts.to_string_lossy(),
        ],
    );
    let mounts = fs::read_to_string(mounts).expect("read mounts");
    assert!(mounts.contains("exclude = [\"greet\"]"), "{mounts}");
    assert!(mounts.contains("prefix = \"slug-docs/greet\""), "{mounts}");
    assert!(!mounts.contains("[[mounts]]"), "{mounts}");
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn without_a_website_the_dependencies_and_slug_are_the_site() {
    let root = project("docs-stub");
    let app = root.join("app");

    let (ok, stdout, stderr) = docs(&root, &app, &["--port", "0"]);
    assert!(ok, "{stderr}");
    let arguments = stdout.lines().collect::<Vec<_>>();
    assert_eq!(arguments[0], "serve");
    assert!(arguments.contains(&"--no-write"), "{stdout}");
    assert_eq!(
        arguments.contains(&"--watch"),
        cfg!(target_os = "macos"),
        "{stdout}"
    );
    let site = app.join(".slug/docs-site/site");
    assert_eq!(arguments[2], site.to_string_lossy());
    assert!(site.join("content/index.md").is_file());
    assert!(app.join(".slug/docs/README.md").is_file());
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn docs_needs_a_project() {
    let root = scratch("docs-nowhere");
    let (ok, _, stderr) = docs(&root, &root, &[]);
    assert!(!ok);
    assert!(stderr.contains("not in a project"), "{stderr}");
    let (ok, _, stderr) = docs(&root, &root, &["build"]);
    assert!(!ok);
    assert!(stderr.contains("usage: slug docs"), "{stderr}");
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn a_generator_nothing_names_is_an_error_before_anything_is_written() {
    let root = project("docs-generator");
    let app = root.join("app");
    let home = root.join("home");
    let run = || {
        let output = slug()
            .current_dir(&app)
            .env("SLUG_HOME", &home)
            .env_remove("SLUG_SSG")
            .args(["docs", "mcp"])
            .output()
            .expect("run slug");
        assert!(!output.status.success());
        String::from_utf8_lossy(&output.stderr).into_owned()
    };

    let stderr = run();
    assert!(stderr.contains("no catalogue"), "{stderr}");
    assert!(stderr.contains("SLUG_SSG"), "{stderr}");

    write(&home.join("catalogue.toml"), "");
    let stderr = run();
    assert!(stderr.contains("no `ssg` entry"), "{stderr}");
    assert!(!app.join(".slug/docs-site").exists());
    fs::remove_dir_all(root).expect("remove scratch directory");
}
