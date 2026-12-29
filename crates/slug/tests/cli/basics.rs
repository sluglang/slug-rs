use super::*;

#[test]
fn help_describes_the_current_public_capability() {
    let output = slug().arg("--help").output().expect("run slug --help");
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("help is UTF-8");
    assert!(stdout.contains(&format!("slug-vm {}", env!("CARGO_PKG_VERSION"))));
    let build = if cfg!(feature = "concurrency") {
        "full build"
    } else {
        "slim build"
    };
    assert!(stdout.contains(build));
    assert!(stdout.contains("Usage:"));
    assert!(stdout.contains("compile"));
    assert!(stdout.contains("run"));
    assert!(stdout.contains(
        "bindings, functions, blocks, conditionals, match, return, throw, defer, recur, collections, arithmetic and logic, calls, print, println, and len"
    ));
    assert!(output.stderr.is_empty());
}

#[test]
fn compiles_and_runs_a_closed_artifact_with_builtins() {
    let source_path = fixture_path("compiled-artifact");
    let artifact_path = source_path.with_extension("cslug");
    let child_name = format!("slug_cli_artifact_child_{}", std::process::id());
    let child_path = std::env::temp_dir().join(format!("{child_name}.slug"));
    fs::write(&child_path, "export val message = \"closed\"\n").expect("write artifact child");
    fs::write(
        &source_path,
        format!(
            "val child = import(\"{child_name}\")\nval main = fn(args:list) {{ println(len(args), child.message, args[0]) }}\n"
        ),
    )
    .expect("write artifact source");

    let compile = slug()
        .args([
            "compile",
            source_path.to_str().unwrap(),
            artifact_path.to_str().unwrap(),
        ])
        .output()
        .expect("compile artifact");
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    assert!(compile.stdout.is_empty());
    assert!(compile.stderr.is_empty());

    fs::remove_file(&source_path).expect("remove artifact source");
    fs::remove_file(&child_path).expect("remove artifact child");
    let run = slug()
        .args(["run", artifact_path.to_str().unwrap(), "persisted"])
        .output()
        .expect("run artifact");
    fs::remove_file(&artifact_path).expect("remove artifact");

    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        String::from_utf8(run.stdout).unwrap(),
        "1 closed persisted\n"
    );
    assert!(run.stderr.is_empty());
}

#[test]
fn rejects_malformed_artifacts_cleanly() {
    let path = fixture_path("malformed-artifact").with_extension("cslug");
    fs::write(&path, b"not a compiled artifact").expect("write malformed artifact");
    let output = slug()
        .args(["run", path.to_str().unwrap()])
        .output()
        .expect("run artifact");
    fs::remove_file(path).expect("remove malformed artifact");

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("invalid .cslug"));
}

#[test]
fn compiles_with_semantic_type_checking_by_default() {
    let path = fixture_path("default-semantic-checking");
    fs::write(&path, "1 + true\n").expect("write invalid typed source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run invalid typed source");
    fs::remove_file(path).expect("remove invalid typed source");

    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .starts_with("slug: semantic error: operator `+` does not accept num and bool")
    );
}

#[test]
fn does_not_recognize_the_removed_type_check_mode() {
    let output = slug()
        .arg("-type-check")
        .output()
        .expect("run removed type-check mode");

    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .starts_with("slug: unknown option -type-check")
    );
}

#[test]
fn version_is_available_without_loading_source() {
    let output = slug()
        .arg("--version")
        .output()
        .expect("run slug --version");
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).expect("version is UTF-8"),
        format!("slug-vm {}\n", env!("CARGO_PKG_VERSION"))
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn executes_a_minimal_calculation_through_the_public_cli() {
    let path = fixture_path("minimal-calculation");
    fs::write(&path, "println(1 + 1)\n").expect("write minimal Slug source");
    let output = slug().arg(&path).output().expect("run minimal Slug source");
    fs::remove_file(path).expect("remove minimal Slug source");

    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        "2\n"
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn treats_diagnostic_format_after_the_program_path_as_a_program_argument() {
    let path = fixture_path("post-program-diagnostic-format-argument");
    fs::write(
        &path,
        "val main = fn(args:list) { println(args[0] == \"--diagnostic-format=json\") }\n",
    )
    .expect("write argument source");
    let output = slug()
        .arg(&path)
        .arg("--diagnostic-format=json")
        .output()
        .expect("run program with JSON-named argument");
    fs::remove_file(path).expect("remove argument source");

    assert!(output.status.success());
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "true\n");
    assert!(output.stderr.is_empty());
}

#[test]
fn executes_a_bare_program_name_from_the_library_directory() {
    let root = std::env::temp_dir().join(format!(
        "slug-cli-library-entrypoint-{}",
        std::process::id()
    ));
    let home = root.join("home");
    let working_directory = root.join("project");
    fs::create_dir_all(home.join("lib")).expect("create library directory");
    fs::create_dir_all(&working_directory).expect("create working directory");
    fs::write(home.join("lib/hello.slug"), "println(\"Hello Slug!\")\n")
        .expect("write installed Slug program");

    let output = slug()
        .current_dir(&working_directory)
        .arg("hello")
        .env("SLUG_HOME", &home)
        .env_remove("SLUG_FIXTURE_LIBRARY_ROOT")
        .output()
        .expect("run installed Slug program");

    fs::remove_dir_all(root).expect("remove entrypoint fixture directory");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "Hello Slug!\n");
    assert!(output.stderr.is_empty());
}

#[test]
fn writes_with_print_without_a_newline_and_returns_nil() {
    let path = fixture_path("print");
    fs::write(
        &path,
        "val result = print(\"first\", 2)\nprint()\nprintln(result, \"last\")\n",
    )
    .expect("write print source");
    let output = slug().arg(&path).output().expect("run print source");
    fs::remove_file(path).expect("remove print source");

    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "first 2nil last\n"
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn returns_lengths_for_supported_values_and_rejects_other_values() {
    let path = fixture_path("len");
    fs::write(
        &path,
        "println(len(\"aé😀\"), len(0x\"414243\"), len([1, 2]), len({name: 1, active: true}))\n",
    )
    .expect("write len source");
    let output = slug().arg(&path).output().expect("run len source");

    assert!(output.status.success());
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "3 3 2 2\n");
    assert!(output.stderr.is_empty());

    fs::write(&path, "len(nil)\n").expect("write invalid len source");
    let output = slug().arg(&path).output().expect("run invalid len source");
    fs::remove_file(path).expect("remove len source");

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    // `len` has its builtin signature, so the checker rejects `nil`.
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("expected bytes|list<any|nil>|map<any, any|nil>|str, got nil")
    );
}

#[test]
fn does_not_expose_the_internal_channel_constructor_as_a_global() {
    let path = fixture_path("no-global-channel");
    fs::write(&path, "println(channel)\n").expect("write channel lookup source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run channel lookup source");
    fs::remove_file(path).expect("remove channel lookup source");

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unknown name `channel`"));
}

#[test]
fn exposes_channel_close_as_a_builtin() {
    let path = fixture_path("builtin-channel-close");
    fs::write(
        &path,
        "val [sink, source] = chan<num>()\nclose(sink)\nprintln(sink, source)\n",
    )
    .expect("write close source");
    let output = slug().arg(&path).output().expect("run close lookup source");
    fs::remove_file(path).expect("remove close lookup source");

    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "<sink> <source>\n"
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn does_not_expose_task_await_as_a_global() {
    let path = fixture_path("no-global-await");
    fs::write(&path, "println(await)\n").expect("write await lookup source");
    let output = slug().arg(&path).output().expect("run await lookup source");
    fs::remove_file(path).expect("remove await lookup source");

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unknown name `await`"));
}

#[test]
fn does_not_expose_channel_operations_as_globals() {
    for name in ["send", "recv"] {
        let path = fixture_path(&format!("no-global-{name}"));
        fs::write(&path, format!("println({name})\n"))
            .expect("write channel operation lookup source");
        let output = slug()
            .arg(&path)
            .output()
            .expect("run channel operation lookup source");
        fs::remove_file(path).expect("remove channel operation lookup source");

        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(&format!("unknown name `{name}`"))
        );
    }
}

#[test]
fn builtins_are_predeclared_and_not_importable() {
    let path = fixture_path("builtin-module");
    fs::write(
        &path,
        "val [implicit, _] = chan<num>(1)\nclose(implicit)\nprint(len([1, 2]))\nprintln(Error(msg = \"ready\").type)\nprintln(implicit == chan<num>(1)[0])\n",
    )
    .expect("write builtin source");
    let output = slug().arg(&path).output().expect("run builtin source");
    assert!(output.status.success());
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "2Error\nfalse\n");
    assert!(output.stderr.is_empty());

    fs::write(
        &path,
        "val builtin = import(\"slug.builtin\")\nbuiltin.println(\"unreachable\")\n",
    )
    .expect("write builtin import source");
    let output = slug()
        .args(["--diagnostic-format=json"])
        .arg(&path)
        .output()
        .expect("run builtin import source");
    fs::remove_file(path).expect("remove builtin import source");

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let diagnostic: serde_json::Value =
        serde_json::from_slice(&output.stderr).expect("diagnostic JSON");
    assert_eq!(diagnostic["code"], "invalid_import");
    assert_eq!(
        diagnostic["message"],
        "`slug.builtin` is not a module: its names, such as `Error` and `println`, are available in every module without an import"
    );
}

#[test]
fn imports_library_modules_from_slug_home() {
    let path = fixture_path("slug-home-library");
    let home = std::env::temp_dir().join(format!("slug-home-library-{}", std::process::id()));
    fs::create_dir_all(home.join("lib/slug")).expect("create SLUG_HOME library directory");
    fs::write(
        home.join("lib/slug/example.slug"),
        "export val answer = 42\n",
    )
    .expect("write SLUG_HOME library module");
    fs::write(
        &path,
        "val example = import(\"slug.example\")\nprintln(example.answer)\n",
    )
    .expect("write library-importing source");

    let output = slug()
        .arg(&path)
        .env("SLUG_HOME", &home)
        .env_remove("SLUG_FIXTURE_LIBRARY_ROOT")
        .output()
        .expect("run source with SLUG_HOME");
    fs::remove_file(&path).expect("remove library-importing source");
    fs::remove_dir_all(&home).expect("remove SLUG_HOME library directory");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "42\n");
    assert!(output.stderr.is_empty());
}

#[test]
fn slug_answers_for_the_options_before_a_program_and_leaves_the_rest_to_it() {
    let run = |arguments: &[&str]| {
        let output = slug().args(arguments).output().expect("run slug");
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };
    let version = run(&["--version"]);
    assert_eq!(run(&["-v"]), version);
    assert!(version.1.starts_with("slug-vm "), "{}", version.1);
    assert_eq!(run(&["-h"]), run(&["--help"]));
    for arguments in [
        &["test", "-h"][..],
        &["pack", "--help"],
        &["--watch", "test", "--help"],
        &["profile", "-o", "out.pprof", "--help"],
        &["test", "--filter", "name", "-h"],
    ] {
        let (status, stdout, stderr) = run(arguments);
        assert_eq!(status, Some(0), "{arguments:?}: {stderr}");
        let command = arguments.iter().find(|word| !word.starts_with('-'));
        assert!(
            stdout.starts_with("Usage:") && stdout.contains(command.expect("a command")),
            "{arguments:?}: {stdout}"
        );
    }
    for arguments in [&["-V"][..], &["--typo", "app.slug"], &["run", "-x"]] {
        let (status, _, stderr) = run(arguments);
        assert_eq!(status, Some(1), "{arguments:?}");
        assert!(stderr.contains("unknown option"), "{arguments:?}: {stderr}");
    }

    // What follows a program is the program's, profiled or not.
    let program = fixture_path("own-options");
    fs::write(
        &program,
        "val main = fn(args:list<str>) { println(args) }\n",
    )
    .expect("write program");
    let path = program.to_string_lossy().into_owned();
    let profile = format!("{path}.pprof");
    let profiled = ["profile", "-o", &profile, &path, "-h", "-v"];
    let mut programs = vec![
        vec![path.as_str(), "-h", "-v"],
        vec!["run", &path, "-h", "-v"],
    ];
    // The slim build has no profiler.
    if cfg!(feature = "threads") {
        programs.push(profiled.to_vec());
    }
    for arguments in &programs {
        let (status, stdout, stderr) = run(arguments);
        assert_eq!(status, Some(0), "{arguments:?}: {stderr}");
        assert_eq!(stdout, "[\"-h\", \"-v\"]\n", "{arguments:?}: {stderr}");
    }
    fs::remove_file(program).expect("remove program");
    let _ = fs::remove_file(&profile);
}
