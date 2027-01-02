//! `slug test` over the `slug` blocks of a project's Markdown pages.

use std::{
    path::{Path, PathBuf},
    process::Output,
    time::{Duration, Instant},
};

use super::*;

/// A new project holding `files`.
fn project(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let root =
        std::env::temp_dir().join(format!("slug-snippets-test-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    write(
        &root,
        "project.toml",
        "name = \"pages\"\nversion = \"0.1.0\"\n",
    );
    for (path, contents) in files {
        write(&root, path, contents);
    }
    root
}

fn write(root: &Path, path: &str, contents: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().expect("a folder")).expect("create a folder");
    fs::write(path, contents).expect("write a file");
}

fn test(root: &Path, arguments: &[&str]) -> (i32, String) {
    let output: Output = slug()
        .current_dir(root)
        .arg("test")
        .args(arguments)
        .output()
        .expect("run slug test");
    let mut said = String::from_utf8_lossy(&output.stdout).into_owned();
    said.push_str(&String::from_utf8_lossy(&output.stderr));
    (output.status.code().expect("an exit status"), said)
}

const LOGIC: &str = "export val twice = fn(n:num):num {\n    n * 2\n}\n";

#[test]
fn blocks_that_do_as_their_fences_say_pass_a_project_with_no_tests() {
    let page = "\
```slug
val logic = import(\"logic\")
val main = fn() { println(logic.twice(2)) }
```
```slug check
val main = fn() { throw \"not run\" }
```
```slug ignore
this is not Slug
```
```slug compile_fail=\"expected num\"
val a:num = \"x\"
```
```slug throws=\"boom\"
val main = fn() { throw \"boom\" }
```
```slug from=src/logic.slug
// src/logic.slug
export val twice = fn(n:num):num {
// ...
}
```
```slug
val main = fn() { println(\"chatty\" * 100000) }
```
";
    let root = project("pass", &[("src/logic.slug", LOGIC), ("docs/page.md", page)]);
    let (code, said) = test(&root, &[]);
    assert_eq!(code, 0, "{said}");
    assert!(
        said.contains("Snippets: 7, Passed: 6, Failures: 0, Ignored: 1"),
        "{said}"
    );
    fs::remove_dir_all(root).expect("remove the project");
}

#[test]
fn a_failure_names_its_line_and_nothing_passes_for_the_wrong_reason() {
    let page = "\
# Page

```slug
val main = fn() {
    val xs = [1]
    println(xs[5])
}
```
```slug compile_fail
val main = fn() { println(1) }
```
```slug compile_fail=\"boom\"
val a:num = \"x\"
```
```slug throws
val missing = import(\"not.there\")
```
```slug throws
val main = fn() { println(1) }
```
```slug check
val missing = import(\"not.there\")
```
```slug from=src/logic.slug
export val twice = fn(n:num):num {
    n * 3
}
```
```slug from=../logic.slug
x
```
```slug from=src/logic.slug
// src/logic.slug
```
";
    let root = project("fail", &[("src/logic.slug", LOGIC), ("README.md", page)]);
    let (code, said) = test(&root, &[]);
    assert_eq!(code, 1, "{said}");
    assert!(
        said.contains("Snippets: 9, Passed: 0, Failures: 9, Ignored: 0"),
        "{said}"
    );
    assert!(
        said.contains("README.md:6:"),
        "the line of the page: {said}"
    );
    fs::remove_dir_all(root).expect("remove the project");
}

#[test]
fn a_page_or_a_filter_picks_the_blocks_and_a_module_has_none() {
    let tests = "@test\nval holds = fn() { false }\n";
    let root = project(
        "pick",
        &[
            ("tests/checks.slug", tests),
            ("docs/a.md", "```slug\nval a = 1\n```\n"),
            ("docs/slug-lang/copied.md", "```slug\nnot checked\n```\n"),
            ("website/content/b.md", "```slug\nnot slug at all\n```\n"),
        ],
    );
    // Running a `@test` takes the core modules.
    write(
        &root,
        "project.toml",
        "name = \"pages\"\nversion = \"0.1.0\"\n[dependencies.slug-core]\n",
    );
    let (code, said) = test(&root, &["docs/a.md"]);
    assert_eq!(code, 0, "{said}");
    assert!(said.contains("Snippets: 1, Passed: 1"), "{said}");
    let (code, said) = test(&root, &["--filter", "b.md"]);
    assert_eq!(code, 1, "{said}");
    assert!(
        said.contains("Snippets: 1, Passed: 0, Failures: 1"),
        "{said}"
    );
    let (code, said) = test(&root, &["tests/checks.slug"]);
    assert!(!said.contains("Snippets"), "{said}");
    assert!(said.contains("Failures: 1, Errors: 0"), "{said}");
    assert_eq!(code, 1, "{said}");
    fs::remove_dir_all(root).expect("remove the project");
}

#[test]
fn a_block_that_does_not_end_is_stopped() {
    let page = "```slug\nval wait = fn(n:num):num { recur(n) }\nwait(0)\n```\n";
    let root = project("limit", &[("README.md", page)]);
    let pages = slug::snippets::pages(&root, false).expect("find the page");
    let snippets = slug::snippets::select(&[pages], "").expect("read the page");
    let runner = slug::snippets::Runner {
        program: env!("CARGO_BIN_EXE_slug").into(),
        options: Vec::new(),
        home: Some(workspace_root()),
        library: None,
        check: "--watch-check",
        limit: Duration::from_millis(500),
    };
    let started = Instant::now();
    assert!(!slug::snippets::check(&snippets, &runner, false).expect("run the block"));
    assert!(started.elapsed() < Duration::from_secs(5));
    fs::remove_dir_all(root).expect("remove the project");
}
