//! `catalogue.toml`: `slug add <name>`, and scripts that fetch what they
//! import.

use super::clutch_programs::{pack_dependency, scratch};
use super::*;

use std::{path::Path, path::PathBuf, process::Command};

/// An installation whose catalogue lists `lib.base`, `lib.word`, which
/// imports it, and `lib.other`; the archives' paths and hashes.
struct Fixture {
    root: PathBuf,
    base: (PathBuf, String),
    word: (PathBuf, String),
}

impl Fixture {
    fn new(name: &str) -> Self {
        let root = scratch(name);
        let base = pack_dependency(
            &root,
            "lib.base",
            "[modules]\n\"lib.base\" = { source = \"base.slug\" }\n",
            &[("base.slug", "export val base = \"base\"\n")],
        );
        let word = pack_dependency(
            &root,
            "lib.word",
            &format!(
                "[modules]\n\"lib.word\" = {{ source = \"word.slug\" }}\n\
                 [dependencies.\"lib.base\"]\nurl = '{}'\nsha256 = \"{}\"\n",
                base.0.display(),
                base.1
            ),
            &[(
                "word.slug",
                "val {base} = import(\"lib.base\")\nexport val word = \"word on \" + base\n",
            )],
        );
        fs::create_dir_all(root.join("home/lib")).expect("create home");
        let fixture = Self { root, base, word };
        fixture.catalogue(&[
            ("lib.base", &fixture.base, "lib.base"),
            ("lib.word", &fixture.word, "lib.word"),
        ]);
        fixture
    }

    fn catalogue(&self, entries: &[(&str, &(PathBuf, String), &str)]) {
        let text = entries
            .iter()
            .map(|(name, (archive, hash), module)| {
                format!(
                    "[dependencies.\"{name}\"]\nurl = '{}'\nsha256 = \"{hash}\"\n\
                     modules = [\"{module}\"]\n",
                    archive.display()
                )
            })
            .collect::<Vec<_>>()
            .concat();
        fs::write(self.root.join("home/catalogue.toml"), text).expect("write catalogue");
    }

    fn slug(&self, directory: &Path) -> Command {
        let mut command = slug();
        command
            .current_dir(directory)
            .env("SLUG_HOME", self.root.join("home"))
            .env("SLUG_ROOT", self.root.join("store"));
        command
    }

    /// A project importing `lib.word` and `lib.base`.
    fn project(&self) -> PathBuf {
        let project = self.root.join("app");
        fs::create_dir_all(project.join("src")).expect("create project");
        fs::write(project.join("project.toml"), "name = \"app\"\n").expect("write project");
        fs::write(
            project.join("src/main.slug"),
            "val {word} = import(\"lib.word\")\nval {base} = import(\"lib.base\")\n\
             val main = fn(args:list) { println(word, base) }\n",
        )
        .expect("write main");
        project
    }

    fn script(&self) -> PathBuf {
        let script = self.root.join("work/script.slug");
        fs::write(
            &script,
            "val {word} = import(\"lib.word\")\nprintln(word)\n",
        )
        .expect("write script");
        script
    }
}

fn run(command: &mut Command) -> (bool, String, String) {
    let output = command.output().expect("run slug");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn a_script_fetches_what_it_imports_from_the_catalogue() {
    let fixture = Fixture::new("catalogue-script");
    let script = fixture.script();
    let work = fixture.root.join("work");

    let (ok, _, stderr) = run(fixture.slug(&work).env("SLUG_OFFLINE", "1").arg(&script));
    assert!(!ok);
    assert!(
        stderr.contains("`lib.word`") && stderr.contains("offline"),
        "{stderr}"
    );

    let (ok, stdout, stderr) = run(fixture.slug(&work).arg(&script));
    assert!(ok, "{stderr}");
    assert_eq!(stdout, "word on base\n");
    assert!(stderr.contains("fetching `lib.word`"), "{stderr}");
    assert!(stderr.contains("fetching `lib.base`"), "{stderr}");

    // Both are in the store now, so nothing is fetched or said.
    let (ok, _, stderr) = run(fixture.slug(&work).env("SLUG_OFFLINE", "1").arg(&script));
    assert!(ok, "{stderr}");
    assert_eq!(stderr, "");
    fs::remove_dir_all(&fixture.root).expect("remove scratch directory");
}

#[test]
fn a_script_with_a_catalogue_ignores_the_clutch_directories() {
    let fixture = Fixture::new("catalogue-installed");
    let installed = fixture.root.join("home/clutch/lib.base.clutch");
    fs::create_dir_all(&installed).expect("create installed clutch");
    fs::write(
        installed.join("clutch.toml"),
        "name = \"lib.base\"\nversion = \"0.9.0\"\n[modules]\n\"lib.base\" = { source = \"base.slug\" }\n",
    )
    .expect("write manifest");
    fs::write(
        installed.join("base.slug"),
        "export val base = \"installed\"\n",
    )
    .expect("write module");

    let script = fixture.script();
    let (ok, stdout, stderr) = run(fixture.slug(&fixture.root.join("work")).arg(&script));
    assert!(ok, "{stderr}");
    assert_eq!(stdout, "word on base\n");
    fs::remove_dir_all(&fixture.root).expect("remove scratch directory");
}

#[test]
fn a_project_adds_catalogue_clutches_by_name() {
    let fixture = Fixture::new("catalogue-add");
    let project = fixture.project();

    // A project is told what to add, and nothing is fetched for it.
    let (ok, _, stderr) = run(fixture.slug(&project).arg("."));
    assert!(!ok);
    assert!(stderr.contains("`slug add lib.word`"), "{stderr}");
    assert!(!fixture.root.join("store/repo").exists());

    let (ok, _, stderr) = run(fixture.slug(&project).args(["add", "lib.wrod"]));
    assert!(!ok);
    assert!(stderr.contains("did you mean `lib.word`"), "{stderr}");

    let (ok, stdout, stderr) = run(fixture.slug(&project).args(["add", "lib.word"]));
    assert!(ok, "{stderr}");
    assert!(stdout.contains(&fixture.word.1), "{stdout}");

    // What it pins for itself is not the project's to import.
    let (ok, _, stderr) = run(fixture.slug(&project).arg("."));
    assert!(!ok);
    assert!(stderr.contains("`slug add lib.base`"), "{stderr}");

    let (ok, _, stderr) = run(fixture.slug(&project).args(["add", "lib.base"]));
    assert!(ok, "{stderr}");
    let (ok, stdout, stderr) = run(fixture.slug(&project).arg("."));
    assert!(ok, "{stderr}");
    assert_eq!(stdout, "word on base base\n");
    fs::remove_dir_all(&fixture.root).expect("remove scratch directory");
}

#[test]
fn an_archive_that_is_not_what_the_catalogue_says_is_refused() {
    let fixture = Fixture::new("catalogue-wrong");
    let project = fixture.project();
    let script = fixture.script();
    let work = fixture.root.join("work");

    fixture.catalogue(&[("lib.word", &fixture.word, "lib.other")]);
    let (ok, _, stderr) = run(fixture.slug(&project).args(["add", "lib.word"]));
    assert!(!ok);
    assert!(stderr.contains("lists the modules lib.other"), "{stderr}");
    let refused = format!("store/repo/sha256/{}.clutch", fixture.word.1);
    assert!(!fixture.root.join(refused).exists(), "kept what it refused");

    let wrong = (fixture.word.0.clone(), fixture.base.1.clone());
    fixture.catalogue(&[("lib.word", &wrong, "lib.word")]);
    let (ok, _, stderr) = run(fixture.slug(&work).arg(&script));
    assert!(!ok);
    assert!(stderr.contains(&fixture.base.1), "{stderr}");
    assert!(
        !fs::read_to_string(project.join("project.toml"))
            .unwrap()
            .contains("dependencies")
    );
    fs::remove_dir_all(&fixture.root).expect("remove scratch directory");
}

#[test]
fn a_clutch_is_told_what_to_pin() {
    let fixture = Fixture::new("catalogue-clutch");
    let clutch = fixture.root.join("work/app.clutch");
    fs::create_dir_all(&clutch).expect("create clutch");
    fs::write(
        clutch.join("clutch.toml"),
        "[modules]\n\"app.main\" = { source = \"main.slug\" }\n\
         [programs]\nrun = \"app.main\"\n",
    )
    .expect("write manifest");
    fs::write(
        clutch.join("main.slug"),
        "val {word} = import(\"lib.word\")\nexport val main = fn() { println(word) }\n",
    )
    .expect("write module");

    let (ok, _, stderr) = run(fixture.slug(&fixture.root.join("work")).arg(&clutch));
    assert!(!ok);
    assert!(stderr.contains("`lib.word`"), "{stderr}");
    assert!(
        stderr.contains("`[dependencies]` of clutch.toml"),
        "{stderr}"
    );
    fs::remove_dir_all(&fixture.root).expect("remove scratch directory");
}

/// A download stalls every task, so only loading a program fetches.
#[test]
fn a_running_program_fetches_nothing() {
    let fixture = Fixture::new("catalogue-running");
    let work = fixture.root.join("work");
    let script = work.join("computed.slug");
    fs::write(
        &script,
        "val load = fn(name:str) { import<{base: str}>(name) }\nprintln(\"running\")\n\
         val module = load(\"lib.\" + \"base\")\nprintln(module.base)\n",
    )
    .expect("write script");

    let (ok, stdout, stderr) = run(fixture.slug(&work).arg(&script));
    assert!(!ok);
    assert_eq!(stdout, "running\n");
    assert!(
        stderr.contains("catalogue clutch `lib.base`") && !stderr.contains("fetching"),
        "{stderr}"
    );
    assert!(!fixture.root.join("store/repo").exists());

    // A literal import fetches as the program loads, here one a local module
    // makes; a computed one then finds it in the store.
    fs::write(
        work.join("local.slug"),
        "val {base} = import(\"lib.base\")\nexport val local = base\n",
    )
    .expect("write module");
    fs::write(
        work.join("literal.slug"),
        "val {local} = import(\"local\")\nprintln(local)\n",
    )
    .expect("write script");
    let (ok, stdout, stderr) = run(fixture.slug(&work).arg("literal.slug"));
    assert!(ok, "{stderr}");
    assert_eq!(stdout, "base\n");
    assert!(stderr.contains("fetching `lib.base`"), "{stderr}");

    let (ok, stdout, stderr) = run(fixture.slug(&work).arg(&script));
    assert!(ok, "{stderr}");
    assert_eq!(stdout, "running\nbase\n");
    fs::remove_dir_all(&fixture.root).expect("remove scratch directory");
}

#[test]
fn add_takes_several_clutches_or_one_with_a_label() {
    let fixture = Fixture::new("catalogue-add-several");
    let project = fixture.project();
    let manifest = project.join("project.toml");

    let (ok, stdout, stderr) = run(fixture.slug(&project).args(["add", "lib.word", "lib.base"]));
    assert!(ok, "{stderr}");
    assert!(stdout.contains("added `lib.word`"), "{stdout}");
    assert!(stdout.contains("added `lib.base`"), "{stdout}");

    fs::write(&manifest, "name = \"app\"\n").expect("reset project");
    let (ok, stdout, stderr) = run(fixture.slug(&project).args(["add", "lib.base", "other"]));
    assert!(ok, "{stderr}");
    assert!(stdout.contains("added `other`: lib.base"), "{stdout}");

    // What was pinned before a failure stays, and is reported.
    fs::write(&manifest, "name = \"app\"\n").expect("reset project");
    let (ok, _, stderr) = run(fixture
        .slug(&project)
        .args(["add", "lib.base", "lib.word", "nothing"]));
    assert!(!ok);
    assert!(
        stderr.contains("`nothing` is not in the catalogue"),
        "{stderr}"
    );
    assert!(stderr.contains("added `lib.word`"), "{stderr}");
    fs::remove_dir_all(&fixture.root).expect("remove scratch directory");
}

#[test]
fn add_says_what_else_to_pin_to_import_what_a_clutch_uses() {
    let fixture = Fixture::new("catalogue-add-uses");
    let project = fixture.project();

    let (ok, stdout, stderr) = run(fixture.slug(&project).args(["add", "lib.word"]));
    assert!(ok, "{stderr}");
    assert!(
        stdout.contains("`lib.word` uses `lib.base`") && stdout.contains("slug add lib.base"),
        "{stdout}"
    );

    // Nothing is left to say once it is declared.
    let (ok, stdout, stderr) = run(fixture.slug(&project).args(["add", "lib.base"]));
    assert!(ok, "{stderr}");
    assert!(!stdout.contains("uses"), "{stdout}");
    fs::remove_dir_all(&fixture.root).expect("remove scratch directory");
}
