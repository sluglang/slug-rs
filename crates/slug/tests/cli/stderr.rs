use super::*;

/// Runs `program` from source and as a compiled artifact, and requires of
/// both that they write `stdout` and `stderr`.
fn writes(name: &str, program: &str, stdout: &str, stderr: &str) {
    let path = fixture_path(name);
    let compiled = path.with_extension("cslug");
    fs::write(&path, program).expect("write stderr source");
    let source = slug().arg(&path).output().expect("run stderr source");
    let compile = slug()
        .arg("compile")
        .arg(&path)
        .arg(&compiled)
        .output()
        .expect("compile stderr source");
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let artifact = slug()
        .arg("run")
        .arg(&compiled)
        .output()
        .expect("run stderr artifact");
    fs::remove_file(path).expect("remove stderr source");
    fs::remove_file(compiled).expect("remove stderr artifact");

    for output in [source, artifact] {
        assert_eq!(String::from_utf8_lossy(&output.stderr), stderr);
        assert_eq!(String::from_utf8_lossy(&output.stdout), stdout);
        assert!(output.status.success());
    }
}

#[test]
fn writes_to_standard_error_and_not_to_standard_output() {
    writes(
        "stderr",
        "val err = import(\"slug.io.stderr\")\n\
         println(\"out\")\n\
         err.print(\"a\", 1, [\"b\"])\n\
         err.println(\" é\", nil)\n\
         err.println()\n",
        "out\n",
        "a 1 [\"b\"] é nil\n\n",
    );
}

// A fork calls the builtins, and `join` among them `len`, from a compiled
// artifact as from source.
#[cfg(feature = "threads")]
#[test]
fn a_fork_writes_to_standard_error_and_calls_builtins() {
    writes(
        "stderr-fork",
        "val err = import(\"slug.io.stderr\")\n\
         val {await} = import(\"slug.channel\")\n\
         val f = fn():num {\n\
         err.println(\"forked\")\n\
         println(len([1, 2]))\n\
         1\n\
         }\n\
         val main = fn(args:list):num {\n\
         println(await(fork { f() }))\n\
         0\n\
         }\n",
        "2\n1\n",
        "forked\n",
    );
}
