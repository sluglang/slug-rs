//! `slug test`, the Slug test runner in `lib/test.slug`, run against clutches
//! installed in a temporary `SLUG_HOME`.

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
        fs::copy(
            workspace_root().join("lib/test.slug"),
            home.join("lib/test.slug"),
        )
        .expect("copy test runner");
        Self(home)
    }

    fn run(&self, flag: bool, clutches: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_slug"));
        command.env("SLUG_HOME", &self.0).current_dir(&self.0);
        if flag {
            command.arg("--allow-unexported");
        }
        command.arg("test");
        for clutch in clutches {
            command.arg(self.0.join("clutch").join(clutch));
        }
        command.output().expect("run slug test")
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
    let output = home.run(true, &["demo.clutch"]);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        "FAIL demo.lib.add, example 2: wrong result\n  \
         arguments: [2, 2]\n  \
         expected:  5\n  \
         actual:    4\n\
         FAIL demo.tests.lib.failsOnPurpose: one plus one\n  \
         expected:  3\n  \
         actual:    2\n\
         FAIL demo.tests.lib.throwsOnPurpose: threw divide_by_zero: division by zero\n  \
         error:     {\"type\": \"divide_by_zero\", \"msg\": \"division by zero\", \"data\": nil}\n\
         demo: 3 passed, 3 failed\n"
    );
    assert!(output.stderr.is_empty(), "{}", text(&output.stderr));
}

#[test]
fn passes_the_core_clutch_and_needs_the_permission() {
    let home = Home::new("export val one = 1\n", "@test\nval ok = fn() { true }\n");
    let output = home.run(true, &["demo.clutch", "slug-core.clutch"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert!(
        stdout.starts_with("demo: 1 passed, 0 failed\nslug-core: "),
        "{stdout}"
    );
    assert!(stdout.ends_with(" passed, 0 failed\n"), "{stdout}");

    // Without the flag, no module can be described with its unexported
    // declarations, and the runner says so once.
    let usage = "usage: slug --allow-unexported test ./path/to/name.clutch ...\n";
    let output = home.run(false, &["demo.clutch"]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        text(&output.stdout),
        format!(
            "cannot run tests: `describe` with `unexported = true` requires running slug with --allow-unexported\n{usage}"
        )
    );

    let output = home.run(true, &[]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(text(&output.stdout), usage);
}

#[test]
fn slug_test_runner_leads_with_why_a_module_cannot_be_discovered() {
    let home = Home::new("export val x = 1\n", "");
    let library = home.0.join("lib/slug/test");
    fs::create_dir_all(&library).expect("create test library");
    fs::copy(
        workspace_root().join("lib/slug/test/runner.slug"),
        library.join("runner.slug"),
    )
    .expect("copy application test runner");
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
    let library = home.0.join("lib/slug/test");
    fs::create_dir_all(&library).expect("create test library");
    fs::copy(
        workspace_root().join("lib/slug/test/runner.slug"),
        library.join("runner.slug"),
    )
    .expect("copy application test runner");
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
