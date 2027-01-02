//! `slug test` and `slug.test.runner`, run against projects and against
//! clutches installed in a temporary `SLUG_HOME`.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

static NEXT_HOME: AtomicUsize = AtomicUsize::new(0);

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn copy_directory(source: &Path, target: &Path) {
    fs::create_dir_all(target).expect("create copied directory");
    for entry in fs::read_dir(source).expect("read directory to copy") {
        let entry = entry.expect("read directory entry");
        let destination = target.join(entry.file_name());
        if entry.file_type().expect("read entry type").is_dir() {
            copy_directory(&entry.path(), &destination);
        } else {
            fs::copy(entry.path(), destination).expect("copy file");
        }
    }
}

/// A `SLUG_HOME` with the runner, `slug.builtin`, the core and filesystem
/// clutches as the repository has them, and a `demo` clutch whose module and
/// test file are given.
struct Home(PathBuf);

impl Home {
    fn new(module: &str, tests: &str) -> Self {
        let home = env::temp_dir().join(format!(
            "slug-test-runner-{}-{}",
            std::process::id(),
            NEXT_HOME.fetch_add(1, Ordering::Relaxed)
        ));
        let repository = home.join("clutch");
        for clutch in ["slug-core.clutch", "slug-io-fs.clutch"] {
            copy_directory(
                &workspace_root().join("clutch").join(clutch),
                &repository.join(clutch),
            );
        }
        let demo = repository.join("demo.clutch");
        fs::create_dir_all(demo.join("modules")).expect("create demo modules");
        fs::create_dir_all(demo.join("tests")).expect("create demo tests");
        fs::write(
            demo.join("clutch.toml"),
            "[modules]\n\"demo.lib\" = { source = \"modules/lib.slug\" }\n\n[tests]\nfiles = [\"tests/lib.slug\"]\n",
        )
        .expect("write demo manifest");
        fs::write(demo.join("modules/lib.slug"), module).expect("write demo module");
        fs::write(demo.join("tests/lib.slug"), tests).expect("write demo tests");
        let library = home.join("lib/slug");
        fs::create_dir_all(&library).expect("create library");
        fs::copy(
            workspace_root().join("lib/slug/builtin.slug"),
            library.join("builtin.slug"),
        )
        .expect("copy builtin module");
        fs::create_dir_all(library.join("test")).expect("create test library");
        fs::copy(
            workspace_root().join("lib/slug/test/runner.slug"),
            library.join("test/runner.slug"),
        )
        .expect("copy test runner");
        Self(home)
    }

    fn run(&self, clutches: &[&str]) -> Output {
        let paths = clutches
            .iter()
            .map(|clutch| self.0.join("clutch").join(clutch).display().to_string())
            .collect::<Vec<_>>();
        self.slug(".", &paths.iter().map(String::as_str).collect::<Vec<_>>())
    }

    /// `slug test arguments...`, run in `directory` of the home.
    fn slug(&self, directory: &str, arguments: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_slug"))
            .env("SLUG_HOME", &self.0)
            .env("SLUG_ROOT", self.0.join("store"))
            .current_dir(self.0.join(directory))
            .arg("test")
            .args(arguments)
            .output()
            .expect("run slug test")
    }

    fn write(&self, path: &str, contents: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().expect("a file has a folder")).expect("create folder");
        fs::write(path, contents).expect("write file");
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn runs_test_and_test_with_declarations_and_reports_failures() {
    let home = Home::new(
        "@testWith([1, 2], 3, [2, 2], 5)\n\
         export val add = fn(a:num, b:num):num { a + b }\n\
         \n\
         @test\n\
         val helper = fn() { add(2, 2) == 4 }\n",
        "val lib = import(\"demo.lib\")\n\
         val {assertEqual} = import(\"slug.test\")\n\
         \n\
         @test\n\
         export val adds = fn() { assertEqual(lib.add(1, 2), 3) }\n\
         \n\
         @test\n\
         val failsOnPurpose = fn() { assertEqual(lib.add(1, 1), 3, \"one plus one\") }\n\
         \n\
         @test\n\
         val throwsOnPurpose = fn() { 1 / 0 }\n",
    );
    let output = home.run(&["demo.clutch"]);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    // Unexported tests run, and each failure says where it came from.
    for part in [
        "FAIL demo.lib.add, example 2: wrong result\n  arguments: [2, 2]\n  expected:  5\n  actual:    4\n  at clutch/demo.clutch/modules/lib.slug:2\n",
        "FAIL demo.tests.lib.failsOnPurpose: one plus one\n  expected:  3\n  actual:    2\n  at clutch/demo.clutch/tests/lib.slug:8:",
        "ERROR demo.tests.lib.throwsOnPurpose: test threw\n",
    ] {
        let part = part.replace('/', std::path::MAIN_SEPARATOR_STR);
        assert!(cfg!(windows) || stdout.contains(&part), "{part}\n{stdout}");
    }
    assert!(
        stdout.ends_with("demo: Tests run: 6, Passed: 3, Failures: 2, Errors: 1\n"),
        "{stdout}"
    );
    assert!(output.stderr.is_empty(), "{}", text(&output.stderr));
}

#[test]
fn passes_the_core_clutch_beside_one_without_tests() {
    let home = Home::new("export val one = 1\n", "val helper = fn() { true }\n");
    let output = home.run(&["demo.clutch", "slug-core.clutch"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stdout));
    let stdout = text(&output.stdout);
    assert!(
        stdout.starts_with("demo: no tests\nslug-core: Tests run: "),
        "{stdout}"
    );
    assert!(stdout.contains(", Failures: 0, Errors: 0\n"), "{stdout}");
    // The core clutch's documentation is checked after its tests.
    assert!(
        stdout.contains("\nSnippets: ") && stdout.contains(", Failures: 0, Ignored: "),
        "{stdout}"
    );

    // With nothing to run at all, the command fails.
    let output = home.run(&["demo.clutch"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        text(&output.stdout),
        "no tests: nothing in these clutches is tagged @test or @testWith\n"
    );
}

const JOIN_AND_SPLIT: &str = r#"
export val join = fn(strings:list<str>, separator:str = ""):str {
    val go = fn(i:num, out:str):str {
        if (i == len(strings)) { return out }
        recur(i + 1, out + (if (i == 0) { "" } else { separator }) + strings[i])
    }
    go(0, "")
}

export val split = fn(text:str, separator:str):list<str> {
    val go = fn(i:num, start:num, out:list<str>):list<str> {
        if (i + len(separator) > len(text)) { return out :+ text[start:] }
        if (text[i:i + len(separator)] == separator) {
            recur(i + len(separator), i + len(separator), out :+ text[start:i])
        } else {
            recur(i + 1, start, out)
        }
    }
    go(0, 0, [])
}
"#;

/// A project with tests beside its code and under `tests/`.
fn project() -> Home {
    let home = Home::new("export val one = 1\n", "");
    // The runner imports the core modules, which a project declares.
    home.write("app/project.toml", "name = \"app\"\nversion = \"0.1.0\"\n");
    // They are packed alone, as slug-core's native libraries are not built
    // for every platform here.
    let mut manifest = "name = \"testing\"\nversion = \"0.1.0\"\n".to_owned();
    for module in ["test", "std", "string"] {
        manifest = format!(
            "{manifest}\n[modules.\"slug.{module}\"]\nsource = \"modules/{module}.slug\"\n"
        );
        let source =
            workspace_root().join(format!("clutch/slug-core.clutch/modules/{module}.slug"));
        // `slug.string` is native in part, and the runner needs two of its
        // functions.
        let source = if module == "string" {
            JOIN_AND_SPLIT.to_owned()
        } else {
            fs::read_to_string(source).expect("read core module")
        };
        home.write(&format!("testing.clutch/modules/{module}.slug"), &source);
    }
    home.write("testing.clutch/clutch.toml", &manifest);
    let slug = |directory: &str, arguments: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_slug"))
            .env("SLUG_HOME", &home.0)
            .env("SLUG_ROOT", home.0.join("store"))
            .current_dir(home.0.join(directory))
            .args(arguments)
            .output()
            .expect("run slug");
        assert!(output.status.success(), "{}", text(&output.stderr));
        text(&output.stdout)
    };
    let archive = slug(".", &["pack", "testing.clutch"]);
    slug(
        "app",
        &["add", &home.0.join(archive.trim()).display().to_string()],
    );
    home.write(
        "app/src/add.slug",
        "@testWith([1, 2], 3)\nval add = fn(a:num, b:num):num { a + b }\n",
    );
    // A module with no tags is never loaded.
    home.write("app/src/main.slug", "println(\"LOADED\")\n");
    home.write(
        "app/tests/deep/sums.slug",
        "@test\nval holds = fn() { 1 + 1 == 2 }\n@test\nval fails = fn() { false }\n",
    );
    home
}

#[test]
fn a_test_or_a_snippet_that_fails_fails_the_run() {
    let home = project();
    home.write("app/README.md", "```slug\nval a = 1\n```\n");
    let output = home.slug("app", &[]);
    let stdout = text(&output.stdout);
    assert_eq!(output.status.code(), Some(1), "{stdout}");
    assert!(stdout.contains("Failures: 1, Errors: 0\n"), "{stdout}");
    assert!(
        stdout.ends_with("Snippets: 1, Passed: 1, Failures: 0, Ignored: 0\n"),
        "{stdout}"
    );

    home.write(
        "app/tests/deep/sums.slug",
        "@test\nval holds = fn() { true }\n",
    );
    let output = home.slug("app", &[]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stdout));

    home.write("app/README.md", "```slug throws\nval a = 1\n```\n");
    let output = home.slug("app", &[]);
    let stdout = text(&output.stdout);
    assert_eq!(output.status.code(), Some(1), "{stdout}");
    assert!(stdout.contains("Failures: 0, Errors: 0\n"), "{stdout}");
    assert!(
        stdout.ends_with("Snippets: 1, Passed: 0, Failures: 1, Ignored: 0\n"),
        "{stdout}"
    );
}

#[test]
fn finds_a_projects_tests_without_a_list_of_them() {
    let home = project();
    let output = home.slug("app/src", &["--verbose"]);
    assert_eq!(
        output.status.code(),
        Some(1),
        "{}{}",
        text(&output.stdout),
        text(&output.stderr)
    );
    let stdout = text(&output.stdout);
    assert!(
        stdout.starts_with(
            "PASS add.add, example 1\nPASS deep.sums.holds\nFAIL deep.sums.fails: returned false\n"
        ),
        "{stdout}{}",
        text(&output.stderr)
    );
    assert!(
        stdout.ends_with("Tests run: 3, Passed: 2, Failures: 1, Errors: 0\n"),
        "{stdout}"
    );

    // A filter may name one example, and one file may be named.
    let output = home.slug("app", &["--filter", "add, example 1"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stdout));
    assert_eq!(
        text(&output.stdout),
        "Tests run: 1, Passed: 1, Failures: 0, Errors: 0\n"
    );
    let output = home.slug("app", &["src/add.slug"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stdout));
    let output = home.slug("app", &["--filter=nothing"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(text(&output.stdout), "no test matches `nothing`\n");
}

#[test]
fn refuses_to_pass_over_tests_it_cannot_run() {
    let home = project();
    home.write("app/tests/add.slug", "val helper = 1\n");
    let output = home.slug("app", &[]);
    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stdout));
    let stderr = text(&output.stderr);
    assert!(stderr.contains("both are module `add`"), "{stderr}");

    // A file that does not parse is reported, whatever the filter.
    fs::remove_file(home.0.join("app/tests/add.slug")).expect("remove helper");
    home.write("app/tests/broken.slug", "val = (\n");
    let output = home.slug("app", &["--filter", "add"]);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert!(
        stdout.starts_with("ERROR broken: cannot discover module"),
        "{stdout}"
    );

    let output = home.slug(".", &[]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = text(&output.stderr);
    assert!(stderr.contains("there is no project here"), "{stderr}");
}

#[test]
fn slug_test_runner_leads_with_why_a_module_cannot_be_discovered() {
    let home = Home::new("export val x = 1\n", "");
    fs::write(home.0.join("bad.slug"), "export val x:num = \"one\"\n").expect("write module");
    fs::write(
        home.0.join("all.slug"),
        "val runner = import(\"slug.test.runner\")\n\
         val main = fn():num { runner.run([\"bad\"], fn(name:str):list { describe(name) }) }\n",
    )
    .expect("write entry");

    let output = Command::new(env!("CARGO_BIN_EXE_slug"))
        .env("SLUG_HOME", &home.0)
        .current_dir(&home.0)
        .arg("all.slug")
        .output()
        .expect("run the tests");

    let stdout = text(&output.stdout);
    let first = stdout.lines().next().unwrap_or_default();
    assert!(
        first.starts_with("ERROR bad: cannot discover module: cannot compile")
            && first.contains("expected num"),
        "{stdout}{}",
        text(&output.stderr)
    );
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn slug_test_runner_says_where_a_failure_was_raised() {
    let home = Home::new("export val x = 1\n", "");
    fs::write(
        home.0.join("checks.slug"),
        "val test = import(\"slug.test\")\n\
         val deep = fn(xs:list<num>):num { xs[9] }\n\
         @test\n\
         export val fails = fn() {\n\
         \x20   test.assertEqual(3, 2)\n\
         }\n\
         @test\n\
         export val crashes = fn() {\n\
         \x20   deep([1])\n\
         }\n\
         @testWith([1], 2)\n\
         export val wrong = fn(n:num):num { n }\n\
         val down = fn(n:num):num { if (n == 0) { deep([]) } else { 1 + down(n - 1) } }\n\
         @test\n\
         export val long = fn() {\n\
         \x20   down(30)\n\
         }\n",
    )
    .expect("write module");
    fs::write(
        home.0.join("all.slug"),
        "val runner = import(\"slug.test.runner\")\n\
         val main = fn():num { runner.run([\"checks\"], fn(name:str):list { describe(name) }) }\n",
    )
    .expect("write entry");

    let output = Command::new(env!("CARGO_BIN_EXE_slug"))
        .env("SLUG_HOME", &home.0)
        .arg(home.0.join("all.slug"))
        .current_dir(&home.0)
        .output()
        .expect("run slug");

    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    // Each place is in the test's own file: neither the assertion's frames
    // nor the runner's are listed, and a wrong result has none.
    let (short, long) = stdout
        .split_once("ERROR checks.long")
        .unwrap_or_else(|| panic!("no long trace: {stdout}"));
    // A long trace keeps the test's own call below the ones left out.
    let cut = long.lines().collect::<Vec<_>>();
    assert!(
        cut.iter().any(|line| line.ends_with(" more calls")),
        "{stdout}"
    );
    assert!(
        cut[cut.len() - 2].ends_with("checks.slug:16:5 in long"),
        "{stdout}"
    );
    let places = short
        .lines()
        .filter_map(|line| line.strip_prefix("  at "))
        .map(|place| {
            place
                .rsplit_once("checks.slug:")
                .unwrap_or_else(|| panic!("a frame outside the test: {stdout}"))
                .1
        })
        .collect::<Vec<_>>();
    assert_eq!(
        places,
        ["5:9 in fails", "2:37 in deep", "9:5 in crashes"],
        "{stdout}"
    );
    assert!(
        stdout.ends_with("Tests run: 4, Passed: 0, Failures: 2, Errors: 2\n"),
        "{stdout}"
    );
}

#[test]
fn tests_a_project_against_a_fork_of_a_dependency() {
    let home = project();
    home.write(
        "app/tests/deep/sums.slug",
        "val test = import(\"slug.test\")\n@test\nval fails = fn() { test.assertEqual(1, 2) }\n",
    );
    // The fork is the clutch the project pins, changed after it was packed.
    let source = home.0.join("testing.clutch/modules/test.slug");
    let changed = fs::read_to_string(&source)
        .expect("read the testing module")
        .replace("values differ", "forked values differ");
    fs::write(&source, changed).expect("change the fork");

    let run = |options: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_slug"))
            .env("SLUG_HOME", &home.0)
            .env("SLUG_ROOT", home.0.join("store"))
            .current_dir(home.0.join("app"))
            .args(options)
            .arg("test")
            .output()
            .expect("run slug test")
    };
    let pinned = text(&run(&[]).stdout);
    assert!(
        pinned.contains("FAIL deep.sums.fails: values differ"),
        "{pinned}"
    );
    let output = run(&["--fork", "testing=../testing.clutch"]);
    let forked = text(&output.stdout);
    assert!(
        forked.contains("FAIL deep.sums.fails: forked values differ"),
        "{forked}{}",
        text(&output.stderr)
    );

    // A directory that is not the installed clutch is not tested in its
    // name: its modules would be the installed ones.
    let output = home.slug(".", &["testing.clutch"]);
    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stdout));
    let stderr = text(&output.stderr);
    assert!(stderr.contains("is not the installed one"), "{stderr}");

    // After the command, the hint is a command that works.
    let output = home.slug("app", &["--fork", "testing=../testing.clutch"]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = text(&output.stderr);
    assert!(stderr.contains("slug --fork name=path test"), "{stderr}");

    // A clutch has no dependency a fork could replace, so none is ignored.
    let output = Command::new(env!("CARGO_BIN_EXE_slug"))
        .env("SLUG_HOME", &home.0)
        .current_dir(&home.0)
        .args(["--fork", "testing=testing.clutch", "test", "testing.clutch"])
        .output()
        .expect("run slug test");
    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stdout));
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("applies when testing a project"),
        "{stderr}"
    );
}

#[test]
fn a_project_without_slug_core_is_told_to_add_it() {
    // `slug-core` is installed, and still not this project's to import.
    let home = Home::new("export val one = 1\n", "");
    home.write("app/project.toml", "name = \"app\"\nversion = \"0.1.0\"\n");
    home.write(
        "app/src/add.slug",
        "@testWith([1, 2], 3)\nval add = fn(a:num, b:num):num { a + b }\n",
    );
    let output = home.slug("app", &[]);
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("add it with `slug add slug-core`"),
        "{stderr}"
    );
    assert!(!stderr.contains("runner.slug"), "{stderr}");
}
