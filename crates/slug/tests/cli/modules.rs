use super::*;

#[test]
fn imports_body_derived_parameter_signatures_without_reinferring_them() {
    let root = std::env::temp_dir().join(format!(
        "slug-cli-imported-inferred-parameters-{}",
        std::process::id()
    ));
    fs::create_dir_all(&root).expect("create inferred parameter fixture directory");
    fs::write(
        root.join("numeric.slug"),
        "export val divide = fn(value) { value / 2 }\n",
    )
    .expect("write inferred export module");
    let path = root.join("main.slug");
    fs::write(
        &path,
        "val numeric = import(\"numeric\")\nprintln(numeric.divide(8))\n",
    )
    .expect("write compatible importing source");
    let output = slug().arg(&path).output().expect("run compatible import");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "4\n");

    fs::write(
        &path,
        "val numeric = import(\"numeric\")\nnumeric.divide(\"x\")\n",
    )
    .expect("write incompatible importing source");
    let output = slug().arg(&path).output().expect("run incompatible import");
    fs::remove_dir_all(root).expect("remove inferred parameter fixture directory");

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .starts_with("slug: semantic error: expected num, got str")
    );
}

#[test]
fn invokes_a_local_zero_argument_main_after_top_level_evaluation() {
    let path = fixture_path("program-entrypoint");
    fs::write(
        &path,
        "println(\"top level\")\nval main = fn() { println(\"entrypoint\") }\n",
    )
    .expect("write entrypoint source");

    let output = slug().arg(&path).output().expect("run entrypoint source");
    fs::remove_file(path).expect("remove entrypoint source");

    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "top level\nentrypoint\n"
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn a_number_main_returns_is_the_exit_status() {
    let path = fixture_path("program-entrypoint-status");
    let artifact = fixture_path("program-entrypoint-status.cslug");
    let cases = [
        ("3", Some(3), ""),
        ("2.0", Some(2), ""),
        ("\"done\"", Some(0), ""),
        (
            "256",
            Some(1),
            "slug: main returned 256; an exit status is an integer from 0 to 255\n",
        ),
        (
            "1.5",
            Some(1),
            "slug: main returned 1.5; an exit status is an integer from 0 to 255\n",
        ),
    ];
    for (result, status, error) in cases {
        fs::write(&path, format!("val main = fn() {{ {result} }}\n")).expect("write source");
        let output = slug().arg(&path).output().expect("run source");
        assert_eq!(output.status.code(), status, "{result}");
        assert!(
            String::from_utf8(output.stderr).unwrap().starts_with(error),
            "{result}"
        );

        let compile = slug()
            .args([
                "compile",
                path.to_str().unwrap(),
                artifact.to_str().unwrap(),
            ])
            .output()
            .expect("compile source");
        assert!(compile.status.success(), "{compile:?}");
        let output = slug()
            .args(["run", artifact.to_str().unwrap()])
            .output()
            .expect("run artifact");
        assert_eq!(output.status.code(), status, "{result} artifact");
    }

    // A program without `main` succeeds whatever its last value is.
    fs::write(&path, "7\n").expect("write top-level source");
    let output = slug().arg(&path).output().expect("run top-level source");
    fs::remove_file(path).expect("remove source");
    fs::remove_file(artifact).expect("remove artifact");
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn passes_raw_program_arguments_to_a_list_main() {
    let path = fixture_path("program-entrypoint-list");
    fs::write(
        &path,
        "val main = fn(value:str) { println(\"wrong\") }\n\
         val main = fn(args:list) { println(args[0], args[1]) }\n",
    )
    .expect("write list entrypoint source");

    let output = slug()
        .arg(&path)
        .arg("--feature.enabled")
        .arg("first")
        .output()
        .expect("run list entrypoint source");
    fs::remove_file(path).expect("remove list entrypoint source");

    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "--feature.enabled first\n"
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn passes_parsed_program_arguments_to_a_map_main() {
    let path = fixture_path("program-entrypoint-map");
    fs::write(
        &path,
        "val main = fn(args:map) { println((args.options as map<str, any|nil>)[\"feature.enabled\"], (args.positional as list<str>)[0]) }\n",
    )
    .expect("write map entrypoint source");

    let output = slug()
        .arg(&path)
        .arg("--feature.enabled=true")
        .arg("first")
        .output()
        .expect("run map entrypoint source");
    fs::remove_file(path).expect("remove map entrypoint source");

    assert!(output.status.success());
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "true first\n");
    assert!(output.stderr.is_empty());
}

#[test]
fn rejects_multiple_eligible_main_entrypoints() {
    let path = fixture_path("duplicate-program-entrypoint");
    fs::write(
        &path,
        "val main = fn() { println(\"zero\") }\nval main = fn(args:list) { println(args) }\n",
    )
    .expect("write duplicate entrypoint source");

    let output = slug()
        .arg(&path)
        .output()
        .expect("run duplicate entrypoint source");
    fs::remove_file(path).expect("remove duplicate entrypoint source");

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8(output.stderr).unwrap().starts_with(
            "slug: semantic error: program has more than one eligible `main` entrypoint"
        )
    );
}

#[test]
fn does_not_expose_retired_argument_builtins() {
    let path = fixture_path("retired-argument-builtins");
    fs::write(&path, "println(argv())\n").expect("write retired builtin source");

    let output = slug()
        .arg(&path)
        .output()
        .expect("run retired builtin source");
    fs::remove_file(path).expect("remove retired builtin source");

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("unknown name `argv`"), "{stderr}");
}

#[test]
fn skips_imported_main_functions() {
    let root = std::env::temp_dir().join(format!("slug-cli-main-selection-{}", std::process::id()));
    fs::create_dir_all(&root).expect("create entrypoint fixture directory");
    fs::write(
        root.join("library.slug"),
        "export val main = fn() { println(\"imported\") }\n",
    )
    .expect("write imported main module");
    let path = root.join("main.slug");
    fs::write(
        &path,
        "val library = import(\"library\")\n\
         println(\"top level\")\n",
    )
    .expect("write non-entrypoint source");

    let output = slug()
        .arg(&path)
        .output()
        .expect("run non-entrypoint source");
    fs::remove_dir_all(root).expect("remove entrypoint fixture directory");

    assert!(output.status.success());
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "top level\n");
    assert!(output.stderr.is_empty());
}

#[test]
fn a_top_level_main_that_cannot_be_an_entrypoint_is_an_error() {
    // Each would otherwise be skipped, so the program would silently not
    // run its `main`.
    let cases = [
        (
            "unannotated",
            "val main = fn(args) { 1 }\n",
            "write `args:list`",
        ),
        (
            "annotated",
            "val main = fn(args:str) { 1 }\n",
            "annotated `str`",
        ),
        (
            "defaulted",
            "val main = fn(value = \"x\") { 1 }\n",
            "must be required",
        ),
        (
            "two",
            "val main = fn(a:list, b:list) { 1 }\n",
            "takes 2 parameters",
        ),
    ];
    for (name, source, reason) in cases {
        let path = fixture_path(&format!("ineligible-main-{name}"));
        fs::write(&path, source).expect("write ineligible main source");
        let output = slug()
            .arg(&path)
            .output()
            .expect("run ineligible main source");
        fs::remove_file(&path).expect("remove ineligible main source");
        assert_eq!(output.status.code(), Some(1), "{name}");
        let stderr = String::from_utf8(output.stderr).expect("stderr is UTF-8");
        assert!(
            stderr.contains("code: invalid_entrypoint"),
            "{name}: {stderr}"
        );
        assert!(stderr.contains(reason), "{name}: {stderr}");
    }
}

#[test]
fn does_not_invoke_main_when_top_level_evaluation_fails() {
    let path = fixture_path("entrypoint-top-level-failure");
    fs::write(&path, "val main = fn() { println(\"entrypoint\") }\n???\n")
        .expect("write failing entrypoint source");

    let output = slug().arg(&path).output().expect("run failing source");
    fs::remove_file(&path).expect("remove failing entrypoint source");

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).expect("stderr is UTF-8");
    assert!(stderr.starts_with("slug: runtime error: not implemented\n"));
    assert!(stderr.contains(&format!("    --> {}:2:1\n", path.display())));
}

#[test]
fn imports_exported_values_through_the_public_cli() {
    let root =
        std::env::temp_dir().join(format!("slug-cli-imported-values-{}", std::process::id()));
    fs::create_dir_all(&root).expect("create import fixture directory");
    fs::write(
        root.join("math.slug"),
        "export val answer = 42\nexport val hidden = \"visible\"\n",
    )
    .expect("write imported module");
    let path = root.join("main.slug");
    fs::write(
        &path,
        "val math = import(\"math\")\nprintln(math.answer, math.hidden)\n",
    )
    .expect("write importing source");

    let output = slug().arg(&path).output().expect("run importing source");

    fs::remove_dir_all(root).expect("remove import fixture directory");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "42 visible\n");
    assert!(output.stderr.is_empty());
}

#[test]
fn imported_collection_exports_remain_immutable_after_updates() {
    let root = std::env::temp_dir().join(format!(
        "slug-cli-imported-collection-aliases-{}",
        std::process::id()
    ));
    fs::create_dir_all(&root).expect("create import fixture directory");
    fs::write(
        root.join("library.slug"),
        "export enum UserKind { User { name, active = true } }\n\
         export val list = [1, 2]\n\
         export val bytes = 0x\"0203\"\n\
         export val map = {name: \"Slug\", version: 1}\n\
         export val user = UserKind.User {name: \"Slug\"}\n",
    )
    .expect("write collection export module");
    let path = root.join("main.slug");
    fs::write(
        &path,
        "val library = import(\"library\")\n\
         val list = library.list :+ 3\n\
         val bytes = library.bytes :+ 4\n\
         val map = library.map + {version: 2}\n\
         val user = library.user + {active: false}\n\
         println(library.list, list, library.bytes, bytes, library.map.version, map.version, library.user.active, user.active)\n",
    )
    .expect("write collection import source");

    let output = slug().arg(&path).output().expect("run importing source");
    fs::remove_dir_all(root).expect("remove import fixture directory");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        "[1, 2] [1, 2, 3] 0x\"0203\" 0x\"020304\" 1 2 true false\n"
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn makes_native_println_available_during_imported_module_initialization() {
    let root =
        std::env::temp_dir().join(format!("slug-cli-imported-native-{}", std::process::id()));
    fs::create_dir_all(&root).expect("create import fixture directory");
    fs::write(
        root.join("library.slug"),
        "println(\"from module\")\nexport val answer = 42\n",
    )
    .expect("write imported module");
    let path = root.join("main.slug");
    fs::write(
        &path,
        "val library = import(\"library\")\nprintln(library.answer)\n",
    )
    .expect("write importing source");

    let output = slug().arg(&path).output().expect("run importing source");
    fs::remove_dir_all(root).expect("remove import fixture directory");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "from module\n42\n"
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn selects_all_imported_module_exports_into_the_top_level_scope() {
    let root =
        std::env::temp_dir().join(format!("slug-cli-import-all-values-{}", std::process::id()));
    fs::create_dir_all(&root).expect("create import fixture directory");
    fs::write(
        root.join("math.slug"),
        "export val answer = 42\nexport val label = \"Slug\"\n",
    )
    .expect("write imported module");
    let path = root.join("main.slug");
    fs::write(
        &path,
        "val {*} = import(\"math\")\nprintln(answer, label)\n",
    )
    .expect("write importing source");

    let output = slug().arg(&path).output().expect("run importing source");

    fs::remove_dir_all(root).expect("remove import fixture directory");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "42 Slug\n");
    assert!(output.stderr.is_empty());
}

#[test]
fn reports_module_import_conflict_warnings() {
    let root = std::env::temp_dir().join(format!(
        "slug-cli-import-conflict-warning-{}",
        std::process::id()
    ));
    fs::create_dir_all(&root).expect("create import fixture directory");
    fs::write(root.join("first.slug"), "export val value = 1\n")
        .expect("write first imported module");
    fs::write(root.join("second.slug"), "export val value = 2\n")
        .expect("write second imported module");
    let path = root.join("main.slug");
    fs::write(
        &path,
        "val values = import(\"first\", \"second\")\nprintln(values.value)\n",
    )
    .expect("write importing source");

    let output = slug().arg(&path).output().expect("run importing source");

    fs::remove_dir_all(root).expect("remove import fixture directory");
    assert!(output.status.success());
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "1\n");
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        "slug: warning: imported binding `value` was ignored because an earlier module provided it\n"
    );
}

#[test]
fn evaluates_source_modulo_with_checked_zero_division() {
    let path = fixture_path("modulo");
    fs::write(&path, "println(17 % 5, 5.5 % 2)\n").expect("write modulo source");
    let output = slug().arg(&path).output().expect("run modulo source");
    fs::remove_file(&path).expect("remove modulo source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "2 1.5\n");

    fs::write(&path, "1 % 0\n").expect("write zero modulo source");
    let output = slug().arg(&path).output().expect("run zero modulo source");
    fs::remove_file(path).expect("remove zero modulo source");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .starts_with("slug: runtime error: division by zero")
    );
}

#[test]
fn reports_not_implemented_placeholders_as_checked_runtime_errors() {
    let path = fixture_path("not-implemented");
    fs::write(&path, "???\n").expect("write placeholder source");
    let output = slug().arg(&path).output().expect("run placeholder source");
    fs::remove_file(path).expect("remove placeholder source");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .expect("stderr is UTF-8")
            .starts_with("slug: runtime error: not implemented")
    );
}

#[test]
fn repeats_strings_with_non_negative_integer_counts() {
    let path = fixture_path("string-repetition");
    fs::write(&path, "println(\"-\" * 2, \"x\" * 0)\n").expect("write string repetition source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run string repetition source");
    fs::remove_file(&path).expect("remove string repetition source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "-- \n");

    fs::write(&path, "\"x\" * -1\n").expect("write invalid string repetition source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run invalid string repetition source");
    fs::remove_file(path).expect("remove invalid string repetition source");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .starts_with("slug: runtime error: string repetition count must be non-negative")
    );
}

#[test]
fn a_bare_program_name_imports_sibling_modules() {
    let directory =
        std::env::temp_dir().join(format!("slug-cli-bare-entry-{}", std::process::id()));
    fs::create_dir_all(&directory).expect("create bare entry directory");
    fs::write(directory.join("helper.slug"), "export val answer = 42\n").expect("write helper");
    fs::write(
        directory.join("app.slug"),
        "val helper = import(\"helper\")\nprintln(helper.answer)\n",
    )
    .expect("write entry");
    let output = slug()
        .current_dir(&directory)
        .arg("app.slug")
        .output()
        .expect("run bare entry");
    fs::remove_dir_all(&directory).expect("remove bare entry directory");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "42\n");
}

/// A fresh directory for a project-root fixture.
fn project_fixture(kind: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("slug-cli-project-{kind}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("create project fixture");
    root
}

fn output_text(output: &std::process::Output) -> (Option<i32>, String, String) {
    (
        output.status.code(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn a_program_in_a_project_imports_from_its_src_and_reads_its_slug_toml() {
    let root = project_fixture("marker");
    fs::create_dir_all(root.join("tests")).expect("create tests directory");
    fs::create_dir_all(root.join("src/app")).expect("create source directory");
    fs::write(root.join("project.toml"), "").expect("write marker");
    fs::write(root.join("slug.toml"), "[app]\nname = \"root\"\n").expect("write configuration");
    fs::write(root.join("src/app/jobs.slug"), "export val one = 1\n").expect("write module");
    // A test program's helper beside it resolves relative to it.
    fs::write(
        root.join("tests/helper.slug"),
        "export val name = cfg(\"app.name\", \"none\")\n",
    )
    .expect("write test helper");
    let program = root.join("tests/basic.slug");
    fs::write(
        &program,
        "val jobs = import(\"app.jobs\")\nval helper = import(\"helper\")\nprintln(jobs.one, helper.name)\n",
    )
    .expect("write program in a subdirectory");

    for output in run_as_source_and_artifact(&program) {
        let (code, stdout, stderr) = output_text(&output);
        assert_eq!(code, Some(0), "{stderr}");
        assert_eq!(stdout, "1 root\n");
    }

    // Named relative to the working directory, the program finds the same
    // project, and so does one in `src/`.
    fs::copy(&program, root.join("src/main.slug")).expect("copy program into src");
    fs::copy(root.join("tests/helper.slug"), root.join("src/helper.slug"))
        .expect("copy helper into src");
    for (directory, relative) in [
        (root.clone(), "tests/basic.slug"),
        (root.join("tests"), "basic.slug"),
        (root.clone(), "src/main.slug"),
    ] {
        let output = slug()
            .current_dir(&directory)
            .arg(relative)
            .output()
            .expect("run relative program");
        let (code, stdout, stderr) = output_text(&output);
        assert_eq!(code, Some(0), "{stderr}");
        assert_eq!(stdout, "1 root\n");
    }
    fs::remove_dir_all(root).expect("remove project fixture");
}

#[test]
fn a_slug_toml_alone_configures_but_does_not_mark_a_project() {
    let root = project_fixture("slug-toml-alone");
    fs::create_dir_all(root.join("src")).expect("create source directory");
    fs::create_dir_all(root.join("tests")).expect("create tests directory");
    fs::write(root.join("slug.toml"), "[check]\nname = \"beside\"\n").expect("write configuration");
    fs::write(root.join("src/jobs.slug"), "export val one = 1\n").expect("write module");
    // Beside the program, slug.toml configures it, as it always has.
    fs::write(
        root.join("check.slug"),
        "println(cfg(\"name\", \"none\"))\n",
    )
    .expect("write program");
    let (code, stdout, stderr) = output_text(
        &slug()
            .arg(root.join("check.slug"))
            .output()
            .expect("run program"),
    );
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(stdout, "beside\n");
    // It does not make a project: src/ is not searched from tests/.
    let program = root.join("tests/check.slug");
    fs::write(&program, "println(import(\"jobs\").one)\n").expect("write test program");
    let (code, _, stderr) = output_text(&slug().arg(&program).output().expect("run test program"));
    assert_eq!(code, Some(1));
    assert!(stderr.contains("module `jobs` was not found"), "{stderr}");
    fs::write(root.join("project.toml"), "").expect("write marker");
    let (code, stdout, stderr) =
        output_text(&slug().arg(&program).output().expect("run in the project"));
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(stdout, "1\n");
    fs::remove_dir_all(root).expect("remove project fixture");
}

#[test]
fn a_project_toml_is_checked_on_every_run() {
    let root = project_fixture("project-toml-checked");
    fs::create_dir_all(root.join("src")).expect("create source directory");
    let program = root.join("src/main.slug");
    fs::write(&program, "println(1)\n").expect("write program");
    for (manifest, expected) in [
        (
            "requires-slug = \"999.0\"\n",
            "requires Slug 999.0.0 or later",
        ),
        (
            "requires-slug = \"999.0\"\ncolour = \"red\"\n",
            "requires Slug 999.0.0 or later",
        ),
        (
            "requires-slug = \"999.0\"\n[native]\nfrobnicate = 1\n",
            "requires Slug 999.0.0 or later",
        ),
        ("[modules]\n", "`modules` is not a project key"),
        ("colour = \"red\"\n", "unknown key `colour` in project"),
        (
            "version = \"1\"\n",
            "`version` `1` must be MAJOR.MINOR.PATCH",
        ),
    ] {
        fs::write(root.join("project.toml"), manifest).expect("write project.toml");
        let (code, _, stderr) = output_text(&slug().arg(&program).output().expect("run program"));
        assert_eq!(code, Some(1), "{manifest}");
        assert!(stderr.contains(expected), "{expected}: {stderr}");
        assert!(
            stderr.contains("project.toml") || expected.starts_with("requires"),
            "{stderr}"
        );
    }
    fs::write(root.join("project.toml"), "requires-slug = \"0.1\"\n").expect("write project.toml");
    let (code, stdout, stderr) = output_text(&slug().arg(&program).output().expect("run program"));
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(stdout, "1\n");
    fs::remove_dir_all(root).expect("remove project fixture");
}

#[test]
fn the_nearest_project_toml_marks_the_project_root() {
    let root = project_fixture("nested");
    fs::create_dir_all(root.join("inner/tests")).expect("create nested project");
    fs::write(root.join("project.toml"), "").expect("write outer marker");
    fs::create_dir_all(root.join("src")).expect("create outer sources");
    fs::create_dir_all(root.join("inner/src")).expect("create inner sources");
    fs::write(root.join("src/outer.slug"), "export val name = \"outer\"\n")
        .expect("write outer module");
    fs::write(root.join("inner/project.toml"), "").expect("write inner marker");
    fs::write(
        root.join("inner/src/inner.slug"),
        "export val name = \"inner\"\n",
    )
    .expect("write inner module");
    let program = root.join("inner/tests/check.slug");
    fs::write(&program, "println(import(\"inner\").name)\n").expect("write inner program");
    let (code, stdout, stderr) = output_text(&slug().arg(&program).output().expect("run inner"));
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(stdout, "inner\n");

    fs::write(&program, "println(import(\"outer\").name)\n").expect("write outer import");
    let (code, _, stderr) = output_text(&slug().arg(&program).output().expect("run outer"));
    assert_eq!(code, Some(1));
    assert!(stderr.contains("module `outer` was not found"), "{stderr}");
    fs::remove_dir_all(root).expect("remove project fixture");
}

#[test]
fn a_project_searches_only_its_src_for_modules() {
    let root = project_fixture("src-only");
    fs::write(root.join("project.toml"), "").expect("write marker");
    fs::write(root.join("jobs.slug"), "export val one = 1\n").expect("write root module");
    fs::create_dir_all(root.join("tests")).expect("create tests directory");
    let program = root.join("tests/basic.slug");
    fs::write(&program, "println(import(\"jobs\").one)\n").expect("write program");
    let output = slug()
        .arg("--diagnostic-format=json")
        .arg(&program)
        .output()
        .expect("run without src");
    let (code, _, stderr) = output_text(&output);
    assert_eq!(code, Some(1));
    let diagnostic: serde_json::Value = serde_json::from_str(stderr.trim()).expect("JSON");
    assert_eq!(diagnostic["code"], "module_not_found");
    let canonical = fs::canonicalize(&root).unwrap();
    let messages = diagnostic["suggestions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|suggestion| suggestion["message"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert!(
        messages.contains(&format!(
            "the project at {} has no `src` directory: its modules go in {}",
            canonical.display(),
            canonical.join("src").display()
        )),
        "{messages:?}"
    );

    // With `src/`, the module at the project root is still not found.
    fs::create_dir_all(root.join("src")).expect("create source directory");
    let (code, _, stderr) = output_text(&slug().arg(&program).output().expect("run with src"));
    assert_eq!(code, Some(1));
    assert!(stderr.contains("module `jobs` was not found"), "{stderr}");
    assert!(!stderr.contains("has no `src` directory"), "{stderr}");
    fs::remove_dir_all(root).expect("remove project fixture");
}

#[test]
fn a_project_embeds_assets_from_its_assets_folder() {
    let root = project_fixture("assets");
    fs::write(root.join("project.toml"), "").expect("write marker");
    fs::create_dir_all(root.join("src")).expect("create source directory");
    fs::create_dir_all(root.join("tests")).expect("create tests directory");
    fs::write(
        root.join("src/page.slug"),
        "export val page = asset(\"page.html\")\n",
    )
    .expect("write module embedding an asset");
    let program = root.join("tests/check.slug");
    fs::write(
        &program,
        "println(import(\"page\").page, asset(\"page.html\"))\n",
    )
    .expect("write test embedding an asset");
    let canonical = fs::canonicalize(&root).unwrap();

    let (code, _, stderr) = output_text(&slug().arg(&program).output().expect("run"));
    assert_eq!(code, Some(1));
    assert!(
        stderr.contains(&format!(
            "no asset `page.html`: the project at {} has no assets folder; create {}",
            canonical.display(),
            canonical.join("assets").display()
        )),
        "{stderr}"
    );

    fs::create_dir_all(root.join("assets")).expect("create assets folder");
    fs::write(root.join("assets/page.html"), "hi").expect("write asset");
    // The artifact carries the asset, so it runs after the file is gone.
    let [source, _] = run_as_source_and_artifact(&program);
    let (code, stdout, stderr) = output_text(&source);
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(stdout, "0x\"6869\" 0x\"6869\"\n");
    fs::remove_file(root.join("assets/page.html")).expect("remove asset");
    let compiled = slug()
        .args(["run", program.with_extension("cslug").to_str().unwrap()])
        .output()
        .expect("run artifact");
    let (code, stdout, stderr) = output_text(&compiled);
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(stdout, "0x\"6869\" 0x\"6869\"\n");

    // A project clutch's module uses its clutch's assets, not the project's.
    fs::write(root.join("assets/name.txt"), "project").expect("write project asset");
    fs::write(root.join("project.toml"), "[dependencies.app]\n").expect("declare the clutch");
    write_clutch_repository(&root.join("clutch"), "app.clutch", "app.greeting");
    fs::write(
        &program,
        "println(import(\"app.greeting\").name, asset(\"name.txt\"))\n",
    )
    .expect("write clutch asset program");
    let (code, stdout, stderr) = output_text(&slug().arg(&program).output().expect("run"));
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(stdout, "0x\"6170702e636c75746368\" 0x\"70726f6a656374\"\n");
    fs::remove_dir_all(root).expect("remove project fixture");
}

#[test]
fn a_configured_root_or_a_library_entry_does_not_search_for_project_toml() {
    let root = project_fixture("no-search");
    fs::create_dir_all(root.join("tests")).expect("create tests directory");
    fs::write(root.join("project.toml"), "").expect("write marker");
    fs::write(root.join("slug.toml"), "[app]\nname = \"root\"\n").expect("write configuration");
    let program = root.join("tests/basic.slug");
    fs::write(&program, "println(cfg(\"app.name\", \"none\"))\n").expect("write program");
    let output = slug()
        .env("SLUG_FIXTURE_MODULE_ROOT", root.join("tests"))
        .arg(&program)
        .output()
        .expect("run with a configured root");
    let (code, stdout, stderr) = output_text(&output);
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(stdout, "none\n");

    // `slug tools/hello` reads `$SLUG_HOME/lib/tools/hello.slug`; the
    // marker above the library does not make a project of it.
    fs::create_dir_all(root.join("home/lib/tools")).expect("create library");
    fs::write(root.join("home/project.toml"), "").expect("write home marker");
    fs::write(root.join("home/slug.toml"), "[app]\nname = \"home\"\n")
        .expect("write home configuration");
    fs::write(
        root.join("home/lib/tools/hello.slug"),
        "println(cfg(\"app.name\", \"none\"))\n",
    )
    .expect("write library program");
    let output = slug()
        .env("SLUG_HOME", root.join("home"))
        .current_dir(&root)
        .arg("tools/hello")
        .output()
        .expect("run library program");
    let (code, stdout, stderr) = output_text(&output);
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(stdout, "none\n");
    fs::remove_dir_all(root).expect("remove project fixture");
}

/// Writes a clutch repository at `repository` with one clutch, `directory`,
/// providing `module` from a source that exports its asset `name.txt`.
fn write_clutch_repository(repository: &std::path::Path, directory: &str, module: &str) {
    let clutch = repository.join(directory);
    fs::create_dir_all(clutch.join("modules")).expect("create clutch modules");
    fs::create_dir_all(clutch.join("assets")).expect("create clutch assets");
    fs::write(clutch.join("assets/name.txt"), directory).expect("write asset");
    fs::write(
        clutch.join("modules/main.slug"),
        "export val name = asset(\"name.txt\")\n",
    )
    .expect("write clutch module");
    fs::write(
        clutch.join("clutch.toml"),
        format!("[modules]\n\"{module}\" = {{ source = \"modules/main.slug\" }}\n"),
    )
    .expect("write clutch manifest");
}

#[test]
fn a_project_imports_the_clutches_it_declares() {
    let root = project_fixture("clutch");
    fs::create_dir_all(root.join("tests")).expect("create tests directory");
    fs::write(
        root.join("project.toml"),
        "[dependencies.app]\n[dependencies.slug-core]\n",
    )
    .expect("write marker");
    write_clutch_repository(&root.join("clutch"), "app.clutch", "app.greeting");
    // `slug.string` comes from the installation's directory, `app.greeting`
    // from the project's.
    let source = "val {name} = import(\"app.greeting\")\nval {fromBytes, upper} = import(\"slug.string\")\nprintln(upper(fromBytes(name)))\n";
    fs::write(root.join("main.slug"), source).expect("write program");
    fs::write(root.join("tests/check.slug"), source).expect("write test program");
    for program in [root.join("main.slug"), root.join("tests/check.slug")] {
        let (code, stdout, stderr) = output_text(
            &slug()
                .arg(&program)
                .output()
                .expect("run project clutch program"),
        );
        assert_eq!(code, Some(0), "{stderr}");
        assert_eq!(stdout, "APP.CLUTCH\n");
    }
    fs::remove_dir_all(root).expect("remove project fixture");
}

#[test]
fn a_module_two_directories_provide_is_a_startup_error() {
    let root = project_fixture("clutch-conflict");
    write_clutch_repository(&root.join("home/clutch"), "base.clutch", "app.greeting");
    write_clutch_repository(&root.join("home/clutch"), "app.clutch", "app.greeting");
    fs::create_dir_all(root.join("project")).expect("create script directory");
    fs::write(root.join("project/main.slug"), "println(1)\n").expect("write program");
    let output = slug()
        .env("SLUG_HOME", root.join("home"))
        .arg(root.join("project/main.slug"))
        .output()
        .expect("run conflicting program");
    let (code, stdout, stderr) = output_text(&output);
    assert_eq!(code, Some(1));
    assert!(stdout.is_empty(), "{stdout}");
    let canonical = fs::canonicalize(&root).unwrap();
    assert!(
        stderr.contains(&format!(
            "module `app.greeting` is provided by both {} and {}",
            canonical.join("home/clutch/app.clutch").display(),
            canonical.join("home/clutch/base.clutch").display()
        )),
        "{stderr}"
    );

    fs::remove_dir_all(root).expect("remove project fixture");
}

#[test]
fn a_script_ignores_a_clutch_folder_beside_it() {
    let root = project_fixture("clutch-beside-script");
    write_clutch_repository(&root.join("clutch"), "app.clutch", "app.greeting");
    fs::write(root.join("main.slug"), "import(\"app.greeting\")\n").expect("write program");
    let (code, _, stderr) = output_text(
        &slug()
            .arg(root.join("main.slug"))
            .output()
            .expect("run script"),
    );
    assert_eq!(code, Some(1));
    assert!(stderr.contains("`app.greeting` was not found"), "{stderr}");
    fs::remove_dir_all(root).expect("remove project fixture");
}

#[test]
fn describes_a_modules_declarations_and_gates_unexported_ones() {
    let root = std::env::temp_dir().join(format!("slug-cli-describe-{}", std::process::id()));
    fs::create_dir_all(&root).expect("create describe fixture directory");
    fs::write(
        root.join("lib.slug"),
        "/**\n * Adds two numbers.\n */\n\
         @testWith([1, 2], 3)\n\
         @testWith([0, 0], 0)\n\
         export val add = fn(a:num, b:num):num { a + b }\n\
         \n\
         @test\n\
         val helper = fn() { add(2, 2) == 4 }\n\
         \n\
         export var count = 7\n",
    )
    .expect("write described module");
    let path = root.join("main.slug");
    let run = |source: &str, allow: bool| {
        fs::write(&path, source).expect("write describing source");
        let mut command = slug();
        if allow {
            command.arg("--allow-unexported");
        }
        let output = command.arg(&path).output().expect("run describing source");
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };

    // Exported declarations, in source order, with their documentation,
    // evaluated tags, and values.
    let exported = "val all = describe(\"lib\")\n\
         println(len(all), all[0].name, all[0].exported, all[0].mutable, all[0].documentation)\n\
         println(all[0].tags, (all[0].value as fn)(20, 22))\n\
         println(all[1].name, all[1].mutable, all[1].documentation, all[1].value)\n";
    for allow in [false, true] {
        let (code, stdout, stderr) = run(exported, allow);
        assert_eq!(code, Some(0), "{stderr}");
        assert_eq!(
            stdout,
            "2 add true false Adds two numbers.\n\
             [{\"name\": \"testWith\", \"arguments\": [[1, 2], 3]}, {\"name\": \"testWith\", \"arguments\": [[0, 0], 0]}] 42\n\
             count true nil 7\n"
        );
    }

    // Unexported declarations need the user's permission.
    let unexported = "val all = describe(\"lib\", unexported = true)\n\
         println(len(all), all[1].name, all[1].exported, all[1].tags, (all[1].value as fn)())\n";
    let (code, stdout, stderr) = run(unexported, true);
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(
        stdout,
        "3 helper false [{\"name\": \"test\", \"arguments\": []}] true\n"
    );
    for source in [unexported, "describe(\"lib\", true)\n"] {
        let (code, _, stderr) = run(source, false);
        assert_eq!(code, Some(1), "{source}");
        assert!(
            stderr.contains(
                "runtime error: `describe` with `unexported = true` requires running slug with --allow-unexported"
            ),
            "{source}: {stderr}"
        );
        assert!(stderr.contains("code: permission"), "{stderr}");
    }

    // A module that does not exist fails as an import does.
    let (code, _, stderr) = run("describe(\"missing\")\n", false);
    assert_eq!(code, Some(1));
    assert!(
        stderr.contains("module `missing` was not found"),
        "{stderr}"
    );
    fs::remove_dir_all(root).expect("remove describe fixture directory");
}

#[test]
fn clutch_assets_embed_at_compile_time() {
    let root = std::env::temp_dir().join(format!("slug-cli-assets-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let clutch = root.join("home/clutch/example.clutch");
    fs::create_dir_all(clutch.join("modules")).expect("create clutch modules");
    fs::create_dir_all(clutch.join("assets")).expect("create clutch assets");
    fs::write(
        clutch.join("clutch.toml"),
        "[modules]\n\"example.assets\" = { source = \"modules/assets.slug\" }\n",
    )
    .expect("write clutch manifest");
    fs::write(
        clutch.join("modules/assets.slug"),
        "export val greeting = asset(\"greeting.txt\")\n",
    )
    .expect("write clutch module");
    fs::write(clutch.join("assets/greeting.txt"), "hello\n").expect("write asset");
    fs::write(
        clutch.join("play.slug"),
        "println(len(asset(\"greeting.txt\")))\n",
    )
    .expect("write program in clutch");
    fs::write(
        root.join("main.slug"),
        "val {greeting} = import(\"example.assets\")\nprintln(greeting)\n",
    )
    .expect("write importer");
    fs::write(
        root.join("outside.slug"),
        "println(asset(\"greeting.txt\"))\n",
    )
    .expect("write program outside clutch");
    let run = |program: &std::path::Path, json: bool| {
        let mut command = slug();
        if json {
            command.arg("--diagnostic-format=json");
        }
        let output = command
            .env("SLUG_HOME", root.join("home"))
            .arg(program)
            .output()
            .expect("run asset program");
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };

    let (code, stdout, stderr) = run(&root.join("main.slug"), false);
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(stdout, "0x\"68656c6c6f0a\"\n");
    let (code, stdout, stderr) = run(&clutch.join("play.slug"), false);
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(stdout, "6\n");

    let (code, stdout, stderr) = run(&root.join("outside.slug"), false);
    assert_eq!(code, Some(1));
    assert!(stdout.is_empty(), "{stdout}");
    assert!(
        stderr.contains("semantic error: no asset `greeting.txt`:")
            && stderr.contains("is not in a clutch"),
        "{stderr}"
    );
    let (_, _, stderr) = run(&root.join("outside.slug"), true);
    let diagnostic: serde_json::Value =
        serde_json::from_str(stderr.trim()).expect("JSON diagnostic");
    assert_eq!(diagnostic["code"], "invalid_asset");
    fs::remove_dir_all(root).expect("remove asset fixture");
}

/// Runs the program at `path` from source, and compiled into an artifact,
/// returning both outputs.
fn run_as_source_and_artifact(path: &std::path::Path) -> [std::process::Output; 2] {
    let artifact = path.with_extension("cslug");
    let source = slug().arg(path).output().expect("run source");
    let compile = slug()
        .args([
            "compile",
            path.to_str().unwrap(),
            artifact.to_str().unwrap(),
        ])
        .output()
        .expect("compile artifact");
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let compiled = slug()
        .args(["run", artifact.to_str().unwrap()])
        .output()
        .expect("run artifact");
    [source, compiled]
}

#[test]
fn a_compiled_program_throws_and_catches_error() {
    let root = std::env::temp_dir().join(format!("slug-artifact-builtin-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("create fixture");
    let path = root.join("main.slug");
    fs::write(
        &path,
        "val recover = fn() {\n    \
             defer onerror(err) { return match err { {msg: m} => m; _ => throw err } }\n    \
             throw Error(type = \"probe\", msg = \"caught\")\n\
         }\n\
         val main = fn() {\n    \
             println(recover())\n    \
             throw Error(type = \"probe\", msg = \"uncaught\")\n\
         }\n",
    )
    .expect("write program");

    for output in run_as_source_and_artifact(&path) {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "caught\n",
            "{stderr}"
        );
        assert!(stderr.contains("\"msg\": \"uncaught\""), "{stderr}");
        assert!(!stderr.contains("unknown name"), "{stderr}");
    }
    fs::remove_dir_all(root).expect("remove fixture");
}

#[test]
fn error_is_defined_by_the_runtime_without_a_library() {
    let root = std::env::temp_dir().join(format!("slug-runtime-error-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let home = root.join("home");
    fs::create_dir_all(&home).expect("create empty home");
    fs::write(
        root.join("maker.slug"),
        "export val make = fn(m:str):Error { Error(msg = m) }\n",
    )
    .expect("write maker");
    let path = root.join("main.slug");
    fs::write(
        &path,
        "val maker = import(\"maker\")\n\
         val recover = fn() {\n    \
             defer onerror(err) { return err }\n    \
             throw Error(msg = \"caught\")\n\
         }\n\
         val main = fn() {\n    \
             val e = recover() as Error\n    \
             println(e.type, e.msg, e.code, e.data, e.cause)\n    \
             println(e == maker.make(\"caught\"))\n\
         }\n",
    )
    .expect("write program");
    let artifact = path.with_extension("cslug");
    let run = |arguments: &[&std::ffi::OsStr]| {
        slug()
            .env("SLUG_HOME", &home)
            .args(arguments)
            .output()
            .expect("run slug")
    };
    let source = run(&[path.as_os_str()]);
    let compile = run(&["compile".as_ref(), path.as_os_str(), artifact.as_os_str()]);
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let compiled = run(&["run".as_ref(), artifact.as_os_str()]);
    fs::remove_dir_all(&root).expect("remove fixture");

    for output in [source, compiled] {
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "Error caught nil nil nil\ntrue\n",
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn a_retried_module_updates_live_exports_in_an_import_cycle() {
    let root = fixture_path("cycle-retry");
    fs::create_dir_all(&root).expect("create cycle fixture");
    fs::write(
        root.join("cycle_a.slug"),
        r#"export val early:num = 3
val b = import("cycle_b")
if (b.shouldFail()) { throw "first attempt" }
export val result = fn():num { early + 4 }
"#,
    )
    .expect("write first module");
    fs::write(
        root.join("cycle_b.slug"),
        r#"val a = import("cycle_a")
var fail:bool = true
export val shouldFail = fn():bool { fail }
export val allowRetry = fn() { fail = false }
export val readEarly = fn():num { a.early }
export val readResult = fn():num { a.result() }
"#,
    )
    .expect("write second module");
    let entry = root.join("main.slug");
    fs::write(
        &entry,
        r#"val attempt = fn() {
    defer onerror(err) { println("caught") }
    import("cycle_a")
    nil
}
attempt()
val b = import("cycle_b")
val readBeforeRetry = fn() {
    defer onerror(err) { println("uninitialized") }
    println(b.readEarly())
}
readBeforeRetry()
attempt()
readBeforeRetry()
b.allowRetry()
val a = import("cycle_a")
println(a.result(), b.readResult())
"#,
    )
    .expect("write entry");
    let artifact = entry.with_extension("cslug");
    let source = slug().arg(&entry).output().expect("run source");
    let compile = slug()
        .arg("compile")
        .arg(&entry)
        .arg(&artifact)
        .output()
        .expect("compile cycle fixture");
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let compiled = slug()
        .arg("run")
        .arg(&artifact)
        .output()
        .expect("run artifact");
    fs::remove_dir_all(root).expect("remove cycle fixture");
    for output in [source, compiled] {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            output.stdout,
            b"caught\nuninitialized\ncaught\nuninitialized\n7 7\n"
        );
    }
}

#[test]
fn a_case_constrains_its_subject_to_the_error_type() {
    let root = std::env::temp_dir().join(format!("slug-error-constraint-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("create fixture");
    fs::write(
        root.join("maker.slug"),
        "export val make = fn(m:str):Error { Error(msg = m) }\n",
    )
    .expect("write maker");
    fs::write(
        root.join("mine.slug"),
        "type Error = {| msg: str |}\nexport val own = fn(m:str):Error { {msg: m} }\n",
    )
    .expect("write mine");
    let path = root.join("main.slug");
    fs::write(
        &path,
        "val maker = import(\"maker\")\n\
         val mine = import(\"mine\")\n\
         val kind = fn(v:any|nil):str {\n    \
             match v {\n        \
                 x: Error => \"error ${x.msg}\"\n        \
                 _ => \"other\"\n    \
             }\n\
         }\n\
         val caught = fn() {\n    \
             defer onerror(err) { return kind(err) }\n    \
             throw Error(msg = \"thrown\")\n\
         }\n\
         println(kind(Error(msg = \"here\")), kind(maker.make(\"there\")), caught())\n\
         println(kind(mine.own(\"mine\")), kind(1))\n\
         println(kind(Error(msg = \"m\", data = 1)))\n",
    )
    .expect("write program");
    let artifact = path.with_extension("cslug");
    let source = slug().arg(&path).output().expect("run source");
    let compile = slug()
        .arg("compile")
        .arg(&path)
        .arg(&artifact)
        .output()
        .expect("compile");
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let compiled = slug()
        .arg("run")
        .arg(&artifact)
        .output()
        .expect("run artifact");
    fs::remove_dir_all(&root).expect("remove fixture");

    for output in [source, compiled] {
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "error here error there error thrown\nother other\nerror m\n",
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn a_slug_builtin_file_does_not_replace_the_builtins() {
    let replacement = "export type Error = {| type: str, msg: str |}\n\
                       export foreign println = fn(...values):nil\n";
    let program = "print(\"a \")\nprintln(Error(msg = \"x\").type)\n";
    let root = project_fixture("builtin-file");
    fs::create_dir_all(root.join("loose/slug")).expect("create loose program");
    fs::write(root.join("loose/slug/builtin.slug"), replacement).expect("write replacement");
    fs::write(root.join("loose/main.slug"), program).expect("write loose program");
    fs::create_dir_all(root.join("project/src/slug")).expect("create project");
    fs::write(root.join("project/project.toml"), "").expect("write marker");
    fs::write(root.join("project/src/slug/builtin.slug"), replacement)
        .expect("write project replacement");
    fs::write(root.join("project/src/main.slug"), program).expect("write project program");

    for path in ["loose/main.slug", "project/src/main.slug"] {
        let output = slug().arg(root.join(path)).output().expect("run program");
        assert_eq!(
            output_text(&output),
            (Some(0), "a Error\n".into(), String::new()),
            "{path}"
        );
    }
    fs::remove_dir_all(root).expect("remove fixture");
}

#[test]
fn the_compiler_knows_the_builtins_without_a_library() {
    let root = project_fixture("builtin-contract");
    let home = root.join("home");
    fs::create_dir_all(&home).expect("create empty home");
    let path = root.join("main.slug");
    fs::write(&path, "val main = fn() { pirntln(\"x\") }\n").expect("write program");
    let output = slug()
        .env("SLUG_HOME", &home)
        .args(["--diagnostic-format=json"])
        .arg(&path)
        .output()
        .expect("run program");
    fs::remove_dir_all(root).expect("remove fixture");

    assert_eq!(output.status.code(), Some(1));
    let diagnostic: serde_json::Value =
        serde_json::from_slice(&output.stderr).expect("diagnostic JSON");
    assert_eq!(diagnostic["code"], "unknown_name");
    assert_eq!(
        diagnostic["message"],
        "unknown name `pirntln`; did you mean `println`?"
    );
}

#[test]
fn a_dynamic_import_of_slug_builtin_explains_the_builtins() {
    let root = project_fixture("builtin-dynamic");
    let path = root.join("main.slug");
    fs::write(
        &path,
        "val name = \"slug.\" + \"builtin\"\nval main = fn() { import<{println: fn(str):nil}>(name) }\n",
    )
    .expect("write program");
    let output = slug().arg(&path).output().expect("run program");
    fs::remove_dir_all(root).expect("remove fixture");

    let (code, stdout, stderr) = output_text(&output);
    assert_eq!((code, stdout.as_str()), (Some(1), ""));
    assert!(
        stderr.contains("module `slug.builtin` was not found"),
        "{stderr}"
    );
    assert!(
        stderr.contains("`slug.builtin` is not a module: its names, such as `Error` and `println`, are available in every module without an import"),
        "{stderr}"
    );
}

#[test]
fn bytes_variables_updated_in_place_keep_value_semantics() {
    let root = std::env::temp_dir().join(format!(
        "slug-cli-bytes-variable-updates-{}",
        std::process::id()
    ));
    fs::create_dir_all(&root).expect("create update fixture directory");
    let program = root.join("main.slug");
    // A module-level and a captured bytes variable, appended to and
    // concatenated in place: values read before keep what they were, and
    // an append that fails (a number that is not a byte) leaves the
    // variable as it was.
    fs::write(
        &program,
        "var g = 0x\"01\"\n\
         val main = fn() {\n\
             var c = 0x\"0a\"\n\
             val before = [g, c]\n\
             val grow = fn(i:num) { if (i < 3) { g = g :+ i; c = c :+ (i + 16); recur(i + 1) } }\n\
             grow(0)\n\
             val join = fn() { g = g + 0x\"ff\"; c = c + 0x\"ee\" }\n\
             join()\n\
             println(before)\n\
             println([g, c])\n\
             val fail = fn(change:fn():nil) {\n\
                 defer onerror(e) { match e { {msg: m:str} => println(m); _ => throw e } }\n\
                 change()\n\
             }\n\
             val big = fn(n:num):nil { g = g :+ n; nil }\n\
             val half = fn(n:num):nil { c = c :+ n; nil }\n\
             fail(fn() { big(300) })\n\
             fail(fn() { half(1.5) })\n\
             println([g, c])\n\
         }\n",
    )
    .expect("write update program");
    for output in run_as_source_and_artifact(&program) {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "[0x\"01\", 0x\"0a\"]\n[0x\"01000102ff\", 0x\"0a101112ee\"]\nvalue for :+ on bytes must be an integer from 0 through 255\nvalue for :+ on bytes must be an integer from 0 through 255 or one byte\n[0x\"01000102ff\", 0x\"0a101112ee\"]\n"
        );
    }
    fs::remove_dir_all(root).expect("remove update fixture");
}

#[test]
fn a_captured_variable_updated_in_place_keeps_value_semantics() {
    let root = std::env::temp_dir().join(format!(
        "slug-cli-captured-variable-updates-{}",
        std::process::id()
    ));
    fs::create_dir_all(&root).expect("create update fixture directory");
    let program = root.join("main.slug");
    // Closures update `var`s they capture from `main`. A value read before
    // keeps what it was, another closure sharing the variable sees each
    // update, a call in the right operand that assigns the variable is
    // overwritten as before, and an update whose operand throws leaves it
    // as it was.
    fs::write(
        &program,
        "val boom = fn():never { throw Error(type = \"boom\", msg = \"boom\") }\n\
         val main = fn() {\n\
             var m:map<str, num|bool> = {a: 1}\n\
             var l:list<num> = [1]\n\
             var s = \"x\"\n\
             val before = [m, l]\n\
             val bump = fn():map<str, num> { m = m + {bumped: true}; {c: 3} }\n\
             val read = fn() { [m, l, s] }\n\
             val update = fn() {\n\
                 val go = fn(i:num) { if (i < 3) { m = m + {[\"k\" + i]: i}; l = l :+ i; recur(i + 1) } }\n\
                 go(0)\n\
                 val calls = [bump]\n\
                 m = m + calls[0]()\n\
                 m = m - \"a\"\n\
                 l = l + [9]\n\
                 s = s + \"y\" + 5\n\
             }\n\
             update()\n\
             println(before)\n\
             println(read())\n\
             val fail = fn(change:fn():nil) {\n\
                 defer onerror(e) { match e { {msg: m:str} => println(m); _ => throw e } }\n\
                 change()\n\
             }\n\
             fail(fn() { l = l + [boom()]; nil })\n\
             fail(fn() { m = m + {late: boom()}; nil })\n\
             println(read())\n\
         }\n",
    )
    .expect("write update program");
    for output in run_as_source_and_artifact(&program) {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "[{\"a\": 1}, [1]]\n[{\"c\": 3, \"k0\": 0, \"k1\": 1, \"k2\": 2}, [1, 0, 1, 2, 9], \"xy5\"]\nboom\nboom\n[{\"c\": 3, \"k0\": 0, \"k1\": 1, \"k2\": 2}, [1, 0, 1, 2, 9], \"xy5\"]\n"
        );
    }
    fs::remove_dir_all(root).expect("remove update fixture");
}

#[test]
fn a_module_variable_updated_in_place_keeps_value_semantics() {
    let root = std::env::temp_dir().join(format!(
        "slug-cli-module-variable-updates-{}",
        std::process::id()
    ));
    fs::create_dir_all(&root).expect("create update fixture directory");
    let program = root.join("main.slug");
    // Each assignment updates the collection its module-level variable
    // holds. A value read from it before keeps what it was, a call in the
    // right operand that assigns the variable is overwritten as before, and
    // an update that fails, by a key the struct lacks or an operand that
    // throws, leaves the variable as it was.
    fs::write(
        &program,
        "var m:map<str, num|bool> = {a: 1}\n\
         var l:list<num> = [1]\n\
         var s = \"x\"\n\
         enum SKind { S { x:num, y:num } }\n\
         var r = SKind.S { x: 1, y: 2 }\n\
         var c = {hp: 3}\n\
         val boom = fn():never { throw Error(type = \"boom\", msg = \"boom\") }\n\
         val bump = fn():map<str, num> { m = m + {bumped: true}; {c: 3} }\n\
         val main = fn() {\n\
             val before = [m, l, r, c]\n\
             m = m + {b: 2}\n\
             val calls = [bump]\n\
             m = m + calls[0]()\n\
             m = m - \"a\"\n\
             l = l :+ 2\n\
             l = l + [3]\n\
             s = s + \"y\" + 5\n\
             r = r + {y: 9}\n\
             c = c + {hp: c.hp - 1}\n\
             println(before)\n\
             println(m, l, s, r, c)\n\
             val fail = fn(update:fn():nil) {\n\
                 defer onerror(e) { match e { {msg: m:str} => println(m); _ => throw e } }\n\
                 update()\n\
             }\n\
             val field = fn(name:str) { r = r + {[name]: 1}; nil }\n\
             fail(fn() { field(\"z\") })\n\
             fail(fn() { l = l :+ boom(); nil })\n\
             fail(fn() { c = c + {hp: boom()}; nil })\n\
             println(m, l, r, c)\n\
         }\n",
    )
    .expect("write update program");
    for output in run_as_source_and_artifact(&program) {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "[{\"a\": 1}, [1], SKind.S {\"x\": 1, \"y\": 2}, {\"hp\": 3}]\n{\"c\": 3, \"b\": 2} [1, 2, 3] xy5 SKind.S {\"x\": 1, \"y\": 9} {\"hp\": 2}\nstruct has no field 'z'\nboom\nboom\n{\"c\": 3, \"b\": 2} [1, 2, 3] SKind.S {\"x\": 1, \"y\": 9} {\"hp\": 2}\n"
        );
    }
    fs::remove_dir_all(root).expect("remove update fixture");
}

#[test]
fn a_module_variable_field_updated_in_place_keeps_value_semantics() {
    let root = std::env::temp_dir().join(format!(
        "slug-cli-module-field-updates-{}",
        std::process::id()
    ));
    fs::create_dir_all(&root).expect("create update fixture directory");
    let program = root.join("main.slug");
    // Each copy's last field updates that field of the variable, which the
    // copy then holds alone. Values read before keep what they were, an
    // update that throws in its last field or an earlier one leaves the
    // variable as it was, and a copy of another value reads the variable's
    // field without changing it.
    fs::write(
        &program,
        "enum PKind { P { name:str, memory:map<str, num>, log:list<str> } }\n\
         var p = PKind.P { name: \"a\", memory: {}, log: [] }\n\
         var d:{players: map<str, bool>, levels: map<str, num>, n: num} = {players: {}, levels: {\"zz\": 0}, n: 0}\n\
         val boom = fn():never { throw Error(type = \"boom\", msg = \"boom\") }\n\
         val main = fn() {\n\
             p = p + {memory: p.memory + {k1: 1}}\n\
             val keepP = p\n\
             val keepMemory = p.memory\n\
             p = p + {memory: p.memory + {k2: 2}}\n\
             p = p + {name: \"b\", log: p.log :+ \"x\"}\n\
             p = p + {log: p.log + [\"y\"]}\n\
             println(keepP, keepMemory, p)\n\
             d = d + {players: d.players + {a: true}}\n\
             d = d + {n: d.n + 1, levels: d.levels - \"zz\"}\n\
             val keepD = d\n\
             d = d + {levels: d.levels + {\"0,0\": 1}}\n\
             println(keepD, d)\n\
             val fail = fn(update:fn():nil) {\n\
                 defer onerror(e) { match e { {msg: m:str} => println(m); _ => throw e } }\n\
                 update()\n\
             }\n\
             fail(fn() { p = p + {memory: p.memory + {k3: boom()}}; nil })\n\
             fail(fn() { p = p + {name: boom(), memory: p.memory + {k3: 3}}; nil })\n\
             fail(fn() { d = d + {players: d.players + {b: boom()}}; nil })\n\
             fail(fn() { p = PKind.P { name: \"c\", memory: {}, log: [] } + {memory: p.memory + {k4: 4}}; nil })\n\
             println(p, d)\n\
         }\n",
    )
    .expect("write update program");
    for output in run_as_source_and_artifact(&program) {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "PKind.P {\"name\": \"a\", \"memory\": {\"k1\": 1}, \"log\": []} {\"k1\": 1} PKind.P {\"name\": \"b\", \"memory\": {\"k1\": 1, \"k2\": 2}, \"log\": [\"x\", \"y\"]}\n{\"players\": {\"a\": true}, \"levels\": {}, \"n\": 1} {\"players\": {\"a\": true}, \"levels\": {\"0,0\": 1}, \"n\": 1}\nboom\nboom\nboom\nPKind.P {\"name\": \"c\", \"memory\": {\"k1\": 1, \"k2\": 2, \"k4\": 4}, \"log\": []} {\"players\": {\"a\": true}, \"levels\": {\"0,0\": 1}, \"n\": 1}\n"
        );
    }
    fs::remove_dir_all(root).expect("remove update fixture");
}

#[test]
fn an_import_in_a_function_resolves_from_the_module_that_made_it() {
    let root = std::env::temp_dir().join(format!(
        "slug-cli-import-in-function-{}",
        std::process::id()
    ));
    fs::create_dir_all(root.join("sub")).expect("create import fixture directory");
    // `helper` is beside `lib`, not beside `main`, so it resolves only from
    // `lib`, whose function `main` calls.
    fs::write(
        root.join("sub/lib.slug"),
        "export val hello = fn() { import(\"helper\").message }\n",
    )
    .expect("write importing module");
    fs::write(
        root.join("sub/helper.slug"),
        "export val message = \"from helper\"\n",
    )
    .expect("write imported module");
    let path = root.join("main.slug");
    fs::write(
        &path,
        "val lib = import(\"sub.lib\")\nval main = fn() { println(lib.hello()) }\n",
    )
    .expect("write program");

    let outputs = run_as_source_and_artifact(&path);
    fs::remove_dir_all(root).expect("remove import fixture directory");
    for output in outputs {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(String::from_utf8(output.stdout).unwrap(), "from helper\n");
    }
}

#[test]
fn a_module_that_fails_to_initialize_is_the_cause_of_its_import() {
    let root = std::env::temp_dir().join(format!(
        "slug-cli-initialization-failure-{}",
        std::process::id()
    ));
    fs::create_dir_all(&root).expect("create import fixture directory");
    fs::write(root.join("c.slug"), "export val x = [1][5]\n").expect("write failing module");
    fs::write(
        root.join("b.slug"),
        "val c = import(\"c\")\nexport val y = 1\n",
    )
    .expect("write middle module");
    fs::write(
        root.join("a.slug"),
        "val b = import(\"b\")\nexport val z = 1\n",
    )
    .expect("write outer module");
    let path = root.join("main.slug");
    fs::write(
        &path,
        "val a = import(\"a\")\nval main = fn() { println(a.z) }\n",
    )
    .expect("write program");

    let outputs = run_as_source_and_artifact(&path);
    let c = root
        .join("c.slug")
        .canonicalize()
        .expect("canonical module path");
    let b = root
        .join("b.slug")
        .canonicalize()
        .expect("canonical module path");
    fs::remove_dir_all(&root).expect("remove import fixture directory");
    for output in outputs {
        assert_eq!(output.status.code(), Some(1));
        let stderr = String::from_utf8(output.stderr).unwrap();
        let (import, cause) = stderr
            .split_once("\n\ncaused by: ")
            .unwrap_or_else(|| panic!("the failure is the cause: {stderr}"));
        assert!(
            import.starts_with("slug: runtime error: cannot initialize ")
                && import.contains(": list index is out of bounds\n")
                && import.ends_with("= code: module"),
            "{stderr}"
        );
        assert!(
            cause.starts_with(&format!(
                "runtime error: list index is out of bounds\n    --> {}:1:19\n",
                c.display()
            )),
            "{stderr}"
        );
        assert!(
            cause.contains(&format!("\n  in main at {}:1:9\n", b.display())),
            "{stderr}"
        );
        assert!(cause.ends_with("= code: out_of_bounds\n"), "{stderr}");
        assert_eq!(stderr.matches("runtime error:").count(), 2, "{stderr}");
    }
}

#[test]
fn an_annotation_checks_a_schema_private_to_another_module_by_its_declaration() {
    let root =
        std::env::temp_dir().join(format!("slug-private-schema-check-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("create fixture");
    fs::write(
        root.join("pets.slug"),
        "enum PetSchemaKind { PetSchema { name: str }, Other { name: str } }\n\
         export type Pet = PetSchemaKind.PetSchema\n\
         export val make = fn(name:str):Pet { PetSchemaKind.PetSchema { name: name } }\n\
         export val sibling = fn(name:str):any|nil { PetSchemaKind.Other { name: name } }\n",
    )
    .expect("write pets");
    let path = root.join("main.slug");
    fs::write(
        &path,
        "val pets = import(\"pets\")\n\
         val dynamic = fn(x:any|nil):any|nil { x }\n\
         enum OtherKind { Other { name: str } }\n\
         val named = fn(p:pets.Pet):str { p.name }\n\
         val failed = fn(v:any|nil):bool {\n\
           defer onerror(e) { return true }\n\
           named(v as pets.Pet)\n\
           false\n\
         }\n\
         println(named(dynamic(pets.make(\"Rex\")) as pets.Pet))\n\
         println(failed(pets.sibling(\"x\")))\n\
         named(dynamic(OtherKind.Other { name: \"fake\" }) as pets.Pet)\n",
    )
    .expect("write program");
    let artifact = path.with_extension("cslug");
    let source = slug().arg(&path).output().expect("run source");
    let compile = slug()
        .arg("compile")
        .arg(&path)
        .arg(&artifact)
        .output()
        .expect("compile");
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let compiled = slug()
        .arg("run")
        .arg(&artifact)
        .output()
        .expect("run artifact");
    fs::remove_dir_all(&root).expect("remove fixture");
    for output in [source, compiled] {
        assert_eq!(String::from_utf8_lossy(&output.stdout), "Rex\ntrue\n");
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains("expected PetSchemaKind.PetSchema, got struct"),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// Runs `main` beside the plugins `upper`, whose exports fit `Plugin`, and
/// `bad`, whose `transform` does not; each says when it initializes.
fn run_with_plugins(kind: &str, main: &str) -> (Option<i32>, String, String) {
    let root = project_fixture(kind);
    fs::write(
        root.join("upper.slug"),
        "println(\"upper initialized\")\nexport val transform = fn(xs:list<num>):list<num> { xs }\nexport val name = \"upper\"\nexport val secret = 42\n",
    )
    .expect("write upper");
    fs::write(
        root.join("bad.slug"),
        "println(\"bad initialized\")\nexport val transform = fn(s:str):str { s }\nexport val name = \"bad\"\n",
    )
    .expect("write bad");
    let path = root.join("main.slug");
    fs::write(&path, main).expect("write program");
    let output = slug().arg(&path).output().expect("run program");
    fs::remove_dir_all(root).expect("remove fixture");
    output_text(&output)
}

const PLUGIN: &str = "type Plugin = {transform: fn(list<num>):list<num>, name: str}\n";

#[test]
fn a_computed_interface_import_holds_the_exports_it_names() {
    let (code, stdout, stderr) = run_with_plugins(
        "interface-import",
        &format!(
            "{PLUGIN}val which = \"up\" + \"per\"\nval plugin = import<Plugin>(which)\n\
             println(plugin.name, plugin.transform([1, 2]))\nprintln(keys(plugin as map<str, any|nil>))\n"
        ),
    );
    assert_eq!(
        (code, stdout.as_str(), stderr.as_str()),
        (
            Some(0),
            "upper initialized\nupper [1, 2]\n[\"name\", \"transform\"]\n",
            ""
        )
    );
}

#[test]
fn a_computed_interface_import_is_checked_before_its_modules_run() {
    let (code, stdout, stderr) = run_with_plugins(
        "interface-mismatch",
        &format!("{PLUGIN}val which = \"b\" + \"ad\"\nval plugin = import<Plugin>(which)\n"),
    );
    assert_eq!((code, stdout.as_str()), (Some(1), ""));
    assert!(
        stderr.contains(
            "expected fn(list<num>):list<num>, got fn(str):str: the export `transform` of `bad`"
        ),
        "{stderr}"
    );
    assert!(stderr.contains("annotation_mismatch"), "{stderr}");
}

#[test]
fn an_interface_import_with_its_names_written_out_is_checked_when_it_compiles() {
    let (code, stdout, stderr) = run_with_plugins(
        "interface-static",
        &format!("{PLUGIN}val plugin = import<Plugin>(\"bad\")\n"),
    );
    assert_eq!((code, stdout.as_str()), (Some(1), ""));
    assert!(stderr.contains("semantic error"), "{stderr}");
    assert!(
        stderr.contains("the export `transform` of `bad`"),
        "{stderr}"
    );
}
