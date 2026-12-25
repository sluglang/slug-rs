use super::*;

#[test]
fn requires_an_installed_filesystem_clutch() {
    let root = std::env::temp_dir().join(format!(
        "slug-cli-filesystem-unavailable-{}",
        std::process::id()
    ));
    let home = root.join("home");
    let program = root.join("program.slug");
    fs::create_dir_all(&home).expect("create empty SLUG_HOME");
    fs::write(&program, "val fs = import(\"slug.io.fs\")\n")
        .expect("write filesystem-importing source");

    let output = slug()
        .arg(&program)
        .env("SLUG_HOME", &home)
        .env_remove("SLUG_FIXTURE_LIBRARY_ROOT")
        .output()
        .expect("run source without filesystem clutch");
    fs::remove_dir_all(root).expect("remove unavailable filesystem fixture root");

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("module `slug.io.fs` was not found")
    );
}

#[test]
fn reads_writes_appends_and_explicitly_closes_opaque_file_resources() {
    let root = std::env::temp_dir().join(format!("slug-cli-filesystem-{}", std::process::id()));
    fs::create_dir_all(&root).expect("create filesystem fixture root");
    let input = root.join("input.txt");
    let output = root.join("output.txt");
    let program = root.join("program.slug");
    fs::write(&input, "first\r\n\nlast").expect("write input fixture");
    fs::write(
        &program,
        format!(
            "val fs = import(\"slug.io.fs\")\n\
             val input:fs.File = fs.openRead(\"{}\")\n\
             defer fs.close(input)\n\
             println(\"resource\")\n\
             println(fs.readLine(input))\n\
             println(fs.readLine(input))\n\
             println(fs.readLine(input))\n\
             println(fs.readLine(input))\n\
             val output = fs.openWrite(\"{}\")\n\
             defer fs.close(output)\n\
             println(fs.write(output, \"one\"))\n\
             fs.close(output)\n\
             val appended = fs.openAppend(\"{}\")\n\
             defer fs.close(appended)\n\
             println(fs.write(appended, \" two\"))\n",
            slug_path(&input),
            slug_path(&output),
            slug_path(&output),
        ),
    )
    .expect("write filesystem source");
    let process = slug()
        .arg(&program)
        .output()
        .expect("run filesystem source");
    let output_contents = fs::read_to_string(&output).expect("read output fixture");
    fs::remove_dir_all(root).expect("remove filesystem fixture root");

    assert!(
        process.status.success(),
        "{}",
        String::from_utf8_lossy(&process.stderr)
    );
    assert_eq!(
        String::from_utf8(process.stdout).unwrap(),
        "resource\nfirst\n\nlast\nnil\n3\n4\n"
    );
    assert_eq!(output_contents, "one two");
    assert!(process.stderr.is_empty());
}

#[test]
fn resource_annotations_check_foreign_results_and_arguments() {
    let root = std::env::temp_dir().join(format!("slug-cli-resource-type-{}", std::process::id()));
    fs::create_dir_all(&root).expect("create resource-type fixture root");
    let input = root.join("input.txt");
    let program = root.join("program.slug");
    fs::write(&input, "line\n").expect("write input fixture");
    fs::write(
        &program,
        format!(
            "val fs = import(\"slug.io.fs\")\nval file = fs.openRead(\"{}\")\nfs.readLine(\"not a file\")\n",
            slug_path(&input)
        ),
    )
    .expect("write resource-type source");
    let output = slug()
        .arg(&program)
        .output()
        .expect("type-check resource source");
    fs::remove_dir_all(root).expect("remove resource-type fixture root");

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("expected File, got str")
    );
}

#[test]
fn preserves_nominal_file_types_from_foreign_results() {
    let root = std::env::temp_dir().join(format!("slug-cli-file-inference-{}", std::process::id()));
    fs::create_dir_all(&root).expect("create file-inference fixture root");
    let input = root.join("input.txt");
    let program = root.join("program.slug");
    fs::write(&input, "line\n").expect("write file-inference input");
    fs::write(
        &program,
        format!(
            "val fs = import(\"slug.io.fs\")\n\
             val file:fs.File = fs.openRead(\"{}\")\n\
             defer fs.close(file)\n\
             val files:list<fs.File> = [file, file]\n\
             println(len(files))\n",
            slug_path(&input)
        ),
    )
    .expect("write file-inference source");
    let output = slug()
        .arg(&program)
        .output()
        .expect("run file-inference source");
    fs::remove_dir_all(root).expect("remove file-inference fixture root");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "2\n");
}

#[test]
fn infers_conditional_file_results_inside_lists() {
    let root = std::env::temp_dir().join(format!(
        "slug-cli-conditional-file-inference-{}",
        std::process::id()
    ));
    fs::create_dir_all(&root).expect("create conditional file fixture root");
    let input = root.join("input.txt");
    let program = root.join("program.slug");
    fs::write(&input, "line\n").expect("write conditional file input");
    fs::write(
        &program,
        format!(
            "val fs = import(\"slug.io.fs\")\n\
             val files:list<fs.File> = [if (true) {{ fs.openRead(\"{}\") }} else {{ fs.openRead(\"{}\") }}]\n\
             defer fs.close(files[0])\n\
             println(len(files))\n",
            slug_path(&input),
            slug_path(&input),
        ),
    )
    .expect("write conditional file inference source");
    let output = slug()
        .arg(&program)
        .output()
        .expect("run conditional file inference source");
    fs::remove_dir_all(root).expect("remove conditional file fixture root");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "1\n");
}

#[test]
fn match_constraints_check_exact_nominal_file_handles() {
    let root = std::env::temp_dir().join(format!("slug-cli-resource-match-{}", std::process::id()));
    fs::create_dir_all(&root).expect("create resource-match fixture root");
    let input = root.join("input.txt");
    let program = root.join("program.slug");
    fs::write(&input, "line\n").expect("write resource-match input");
    fs::write(
        &program,
        format!(
            "val fs = import(\"slug.io.fs\")\n\
             val file = fs.openRead(\"{}\")\n\
             defer fs.close(file)\n\
             val classify = fn(value) match {{ _:fs.File => \"file\"; _ => \"other\" }}\n\
             println(classify(file), classify(\"not a file\"))\n",
            slug_path(&input),
        ),
    )
    .expect("write resource-match source");
    let output = slug()
        .arg(&program)
        .output()
        .expect("run resource-match source");
    fs::remove_dir_all(root).expect("remove resource-match fixture root");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "file other\n");
}

#[test]
fn rejects_unknown_imported_resource_match_constraints() {
    let path = fixture_path("unknown-resource-match-type");
    fs::write(
        &path,
        "val fs = import(\"slug.io.fs\")\nmatch nil { _:fs.Missing => true }\n",
    )
    .expect("write unknown resource-match source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run unknown resource-match source");
    fs::remove_file(path).expect("remove unknown resource-match source");

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("unknown type `fs.Missing`")
    );
}

#[test]
fn rejects_file_operations_after_explicit_close() {
    let root = std::env::temp_dir().join(format!("slug-cli-closed-file-{}", std::process::id()));
    fs::create_dir_all(&root).expect("create closed-file fixture root");
    let input = root.join("input.txt");
    let program = root.join("program.slug");
    fs::write(&input, "line\n").expect("write input fixture");
    fs::write(
        &program,
        format!(
            "val fs = import(\"slug.io.fs\")\nval file = fs.openRead(\"{}\")\nfs.close(file)\nfs.readLine(file)\n",
            slug_path(&input)
        ),
    )
    .expect("write closed-file source");
    let output = slug()
        .arg(&program)
        .output()
        .expect("run closed-file source");
    fs::remove_dir_all(root).expect("remove closed-file fixture root");

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("native resource is closed")
    );
}

fn run_filesystem_program(
    name: &str,
    setup: impl FnOnce(&std::path::Path),
    body: &str,
) -> std::process::Output {
    let root = std::env::temp_dir().join(format!("slug-cli-fs-{name}-{}", std::process::id()));
    fs::create_dir_all(&root).expect("create filesystem error fixture root");
    setup(&root);
    let program = root.join("program.slug");
    fs::write(
        &program,
        format!(
            "val fs = import(\"slug.io.fs\")\n{}\n",
            body.replace("ROOT", &root.to_string_lossy().replace('\\', "/"))
        ),
    )
    .expect("write filesystem error program");
    let output = slug()
        .arg(&program)
        .output()
        .expect("run filesystem error program");
    fs::remove_dir_all(root).expect("remove filesystem error fixture root");
    output
}

/// `path` as text for a Slug string literal: with `/` separators, which
/// Windows accepts too, since `\` begins an escape in Slug text.
fn slug_path(path: &std::path::Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Prepares files in a fixture root before its program runs.
type Setup = fn(&std::path::Path);

#[test]
fn filesystem_failures_throw_error_values_with_native_types() {
    let report = "val report = fn(action:fn():any|nil) {\n\
                  defer onerror(err) { val e = err as {type: str, msg: str}\n println(e.type + \": \" + e.msg) }\n\
                  action()\n\
                  }\n";
    let cases: [(&str, Setup, &str, &str); 5] = [
        (
            "missing",
            |_| {},
            "report(fn() { fs.openRead(\"ROOT/missing.txt\") })",
            "native.io: cannot open ROOT/missing.txt: no such file or directory\n",
        ),
        (
            "long-line",
            |root| {
                fs::write(root.join("long.txt"), vec![b'x'; 16 * 1024 * 1024 + 1])
                    .expect("write oversized line");
            },
            "val file = fs.openRead(\"ROOT/long.txt\")\n\
             defer fs.close(file)\n\
             report(fn() { fs.readLine(file) })",
            "native.io: file line exceeds 16 MiB limit\n",
        ),
        (
            "nul-line",
            |root| fs::write(root.join("nul.txt"), b"a\0b\n").expect("write NUL line"),
            "val file = fs.openRead(\"ROOT/nul.txt\")\n\
             defer fs.close(file)\n\
             report(fn() { fs.readLine(file) })",
            "native.io: file line contains a NUL byte\n",
        ),
        (
            "write-readable",
            |root| fs::write(root.join("in.txt"), "line\n").expect("write input"),
            "val file = fs.openRead(\"ROOT/in.txt\")\n\
             defer fs.close(file)\n\
             report(fn() { fs.write(file, \"text\") })",
            "native.io: cannot write file: the file is not open for that\n",
        ),
        (
            "read-writable",
            |_| {},
            "val file = fs.openWrite(\"ROOT/out.txt\")\n\
             defer fs.close(file)\n\
             report(fn() { fs.readLine(file) })",
            "native.io: cannot read file: the file is not open for that\n",
        ),
    ];
    for (name, setup, body, expected) in cases {
        let output = run_filesystem_program(name, setup, &format!("{report}{body}"));
        assert!(
            output.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let root = std::env::temp_dir().join(format!("slug-cli-fs-{name}-{}", std::process::id()));
        let expected = expected.replace("ROOT", &root.to_string_lossy().replace('\\', "/"));
        assert_eq!(String::from_utf8_lossy(&output.stdout), expected, "{name}");
    }
}

#[test]
fn uncaught_filesystem_failures_report_the_thrown_error() {
    let output = run_filesystem_program("uncaught", |_| {}, "fs.openRead(\"ROOT/missing.txt\")");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("uncaught throw"), "{stderr}");
    assert!(stderr.contains("native.io"), "{stderr}");
    assert!(stderr.contains("cannot open"), "{stderr}");
    assert!(stderr.contains("no such file or directory"), "{stderr}");
}

#[test]
fn closing_a_file_twice_is_idempotent() {
    let output = run_filesystem_program(
        "double-close",
        |_| {},
        "val file = fs.openWrite(\"ROOT/out.txt\")\n\
         println(fs.close(file))\n\
         println(fs.close(file))",
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "nil\nnil\n");
}

#[cfg(target_os = "macos")]
#[test]
fn filesystem_watch_native_overflow_cancellation_and_scope() {
    let checkout = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let root = std::env::temp_dir().join(format!("slug-watch-native-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("slug_producer.h"),
        slug_native_manifest::PRODUCER_HEADER,
    )
    .unwrap();
    let executable = root.join("watch-test");
    let compiled = std::process::Command::new("cc")
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-I"])
        .arg(&root)
        .arg("-I")
        .arg(checkout.join("clutch/slug-io-fs.clutch/native/source"))
        .arg(checkout.join("crates/slug/tests/native/filesystem_watch.c"))
        .args([
            "-framework",
            "CoreServices",
            "-framework",
            "CoreFoundation",
            "-o",
        ])
        .arg(&executable)
        .output()
        .expect("compile filesystem watcher invariants");
    assert!(
        compiled.status.success(),
        "{}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    let output = std::process::Command::new(&executable).output().unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"watch invariants passed\n");
}

#[cfg(target_os = "macos")]
#[test]
fn filesystem_watch_reports_checked_startup_errors() {
    let output = run_filesystem_program(
        "watch-startup",
        |root| {
            fs::write(root.join("file"), "data").unwrap();
            fs::create_dir(root.join("directory")).unwrap();
            std::os::unix::fs::symlink(root.join("directory"), root.join("link")).unwrap();
        },
        r#"
val report = fn(path:str) {
    defer onerror(err) { val e = err as {type: str, data: {code: str}}; println(e.type, e.data.code) }
    fs.close(fs.watch(path))
}

report("ROOT/missing")
report("ROOT/file")
report("ROOT/link")
report("ROOT/link/")
"#,
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "native.io not_found\nnative.io not_directory\nnative.io link_loop\nnative.io link_loop\n"
    );
}

#[cfg(not(target_os = "macos"))]
#[test]
fn filesystem_watch_reports_unsupported_without_disabling_file_io() {
    let output = run_filesystem_program(
        "watch-unsupported",
        |_| {},
        r#"
val subscribe = fn() {
    defer onerror(err) { val e = err as {type: str, data: {code: str}}; println(e.type, e.data.code) }
    fs.close(fs.watch("ROOT"))
}
subscribe()
fs.close(fs.openWrite("ROOT/file"))
println((fs.stat("ROOT/file") ?? {}).kind)
"#,
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "native.io unsupported\nfile\n"
    );
}

// Here rather than in the clutch's suite: Slug cannot make a link.
#[cfg(unix)]
#[test]
fn remove_all_removes_a_link_and_leaves_what_it_points_at() {
    let root = std::env::temp_dir().join(format!("slug-cli-remove-link-{}", std::process::id()));
    let target = root.join("target");
    let link = root.join("link");
    let program = root.join("program.slug");
    fs::create_dir_all(target.join("sub")).expect("create link target");
    fs::write(target.join("sub/kept"), "kept").expect("write link target's file");
    std::os::unix::fs::symlink(&target, &link).expect("link to the target");
    fs::write(
        &program,
        format!(
            "val fs = import(\"slug.io.fs\")\nfs.removeAll(\"{}\")\n",
            slug_path(&link)
        ),
    )
    .expect("write removing source");
    let output = slug().arg(&program).output().expect("run removing source");
    let link_remains = fs::symlink_metadata(&link).is_ok();
    let kept = fs::read_to_string(target.join("sub/kept"));
    fs::remove_dir_all(root).expect("remove link fixture root");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!link_remains);
    assert_eq!(kept.expect("the target's file remains"), "kept");
}
