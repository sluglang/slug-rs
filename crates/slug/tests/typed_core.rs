//! `slug.io.stdin`, `slug.os.signal`, `slug.math`, and `slug.string` on typed native bindings, built from the
//! `slug.core` clutch as clutch staging builds it. Each native binding is exercised here against
//! a freshly built library; the modules' behaviour is tested in Slug, by the clutch's own tests,
//! which `make test-clutches` runs.

use std::{
    env,
    fmt::Write as _,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
};

use slug_native_manifest::{NativeManifest, build_dynamic};

static NEXT_DIRECTORY: AtomicUsize = AtomicUsize::new(0);

struct TemporaryDirectory(PathBuf);

impl TemporaryDirectory {
    fn new() -> Self {
        let path = env::temp_dir().join(format!(
            "slug-typed-core-{}-{}",
            std::process::id(),
            NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).expect("create temporary directory");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TemporaryDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn platform() -> &'static str {
    match (env::consts::OS, env::consts::ARCH) {
        ("macos", "aarch64") => "macos-aarch64",
        ("macos", "x86_64") => "macos-x86_64",
        ("linux", "x86_64") => "linux-x86_64",
        ("windows", "x86_64") => "windows-x86_64",
        (os, architecture) => panic!("unsupported native test platform {os}-{architecture}"),
    }
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Makes `directory` a `SLUG_HOME` with the current core clutch, built into
/// it, and the repository's `slug.builtin`, which the clutch's wrappers rely
/// on.
fn slug_home(directory: &TemporaryDirectory) {
    let source = workspace_root().join("clutch/slug.core.clutch");
    let repository = directory.path().join("clutch");
    let root = repository.join("slug.core.clutch");
    for file in [
        "clutch.toml",
        "modules/std.slug",
        "modules/stdin.slug",
        "modules/signal.slug",
        "modules/math.slug",
        "modules/string.slug",
        "modules/bytes.slug",
        "modules/toml.slug",
        "modules/test.slug",
        "native/source/core.c",
        "native/source/slug_core.h",
    ] {
        let target = root.join(file);
        fs::create_dir_all(target.parent().expect("clutch file has a parent"))
            .expect("create clutch directory");
        fs::copy(source.join(file), target).expect("copy core clutch file");
    }
    fs::write(
        repository.join("manifest.toml"),
        "[modules]\n\
         \"slug.std\" = \"slug.core.clutch\"\n\
         \"slug.io.stdin\" = \"slug.core.clutch\"\n\
         \"slug.os.signal\" = \"slug.core.clutch\"\n\
         \"slug.math\" = \"slug.core.clutch\"\n\
         \"slug.string\" = \"slug.core.clutch\"\n\
         \"slug.bytes\" = \"slug.core.clutch\"\n\
         \"slug.fmt.toml\" = \"slug.core.clutch\"\n\
         \"slug.test\" = \"slug.core.clutch\"\n",
    )
    .expect("write repository manifest");
    let manifest = NativeManifest::from_clutch_source(
        &fs::read_to_string(root.join("clutch.toml")).expect("read core manifest"),
    )
    .expect("valid core manifest");
    build_dynamic(&root, &manifest, "slug_core", platform())
        .unwrap_or_else(|error| panic!("build core clutch: {error}"));

    let library = directory.path().join("lib/slug");
    fs::create_dir_all(&library).expect("create SLUG_HOME library");
    fs::copy(
        workspace_root().join("lib/slug/builtin.slug"),
        library.join("builtin.slug"),
    )
    .expect("copy builtin module");
}

/// Starts `source` in the CLI, with every standard stream piped.
fn start_cli(directory: &TemporaryDirectory, source: &str) -> Child {
    slug_home(directory);
    let program = directory.path().join("cli.slug");
    fs::write(&program, source).expect("write CLI program");
    Command::new(env!("CARGO_BIN_EXE_slug"))
        .env("SLUG_HOME", directory.path())
        .arg(&program)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run slug CLI")
}

/// Runs `source` through the CLI with `input` on standard input.
fn run_cli(source: &str, input: &[u8]) -> Output {
    let directory = TemporaryDirectory::new();
    let mut child = start_cli(&directory, source);
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(input)
        .expect("write standard input");
    child.wait_with_output().expect("collect CLI output")
}

fn stdout(output: &Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

#[test]
fn reads_standard_input_lines_through_a_producer() {
    let output = run_cli(
        "val { readLine, readLines } = import(\"slug.io.stdin\")\n\
         println(readLine())\n\
         println(readLine())\n\
         println(readLines() == readLines())\n\
         println(readLine())\n\
         println(readLine())\n",
        b"first\r\n\nlast",
    );
    assert_eq!(stdout(&output), "first\n\ntrue\nlast\nnil\n");
}

#[test]
fn streams_more_lines_than_the_channel_buffers() {
    let mut input = String::new();
    for n in 1..=500 {
        let _ = writeln!(input, "{n}");
    }
    let output = run_cli(
        "val { readLines } = import(\"slug.io.stdin\")\n\
         val count = fn(lines:source<str>, total:num, last:str|nil):[num, str|nil] {\n\
             match select { recv lines } {\n\
                 nil => [total, last]\n\
                 line => recur(lines, total + 1, line)\n\
             }\n\
         }\n\
         println(count(readLines(), 0, nil))\n",
        input.as_bytes(),
    );
    assert_eq!(stdout(&output), "[500, \"500\"]\n");
}

#[test]
fn adds_and_takes_square_roots() {
    let output = run_cli(
        "val math = import(\"slug.math\")\n\
         println(math.add(20, 22), math.add(-5, 2), math.sqrt(9.0), math.sqrt(16), math.sqrt(0))\n",
        b"",
    );
    assert_eq!(stdout(&output), "42 -3 3 4 0\n");
}

#[test]
fn a_compiled_artifact_calls_installed_native_bindings() {
    let directory = TemporaryDirectory::new();
    slug_home(&directory);
    let program = directory.path().join("sums.slug");
    let artifact = directory.path().join("sums.cslug");
    fs::write(
        &program,
        "val math = import(\"slug.math\")\n\
         val main = fn() { println(math.add(20, 22), math.sqrt(16)) }\n",
    )
    .expect("write program");
    let slug = |arguments: &[&Path]| {
        Command::new(env!("CARGO_BIN_EXE_slug"))
            .env("SLUG_HOME", directory.path())
            .args(arguments)
            .output()
            .expect("run slug CLI")
    };
    let compile = slug(&[Path::new("compile"), &program, &artifact]);
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );

    let run = slug(&[Path::new("run"), &artifact]);
    assert_eq!(stdout(&run), "42 4\n");
}

#[test]
fn converts_characters_and_unicode_scalar_values() {
    let output = run_cli(
        "val {ord, chr} = import(\"slug.string\")\n\
         println(ord(\"A\"), ord(\"\u{e9}\"), ord(\"\u{20ac}\"), ord(\"\u{1f600}\"), ord(chr(1114111)))\n\
         println(chr(65), chr(233), chr(8364), chr(128512), chr(0) == \"\\0\")\n",
        b"",
    );
    assert_eq!(
        stdout(&output),
        "65 233 8364 128512 1114111\nA \u{e9} \u{20ac} \u{1f600} true\n"
    );
}

/// Forks on several threads call the same typed native bindings at once;
/// the adapter's per-call state must not be shared unsafely between them.
#[cfg(feature = "threads")]
#[test]
fn forks_call_typed_natives_at_once() {
    let output = run_cli(
        "val {ord, chr} = import(\"slug.string\")\n\
         val {map, range, reduce} = import(\"slug.std\")\n\
         val spin = fn(n:num):num { reduce(range(n), 0, fn(total, i) { total + ord(chr(65 + i % 26)) }) }\n\
         val main = fn() {\n\
             val forks = map(range(8), fn(_) { fork { spin(20000) } })\n\
             println(reduce(forks, 0, fn(total, t) { total + select { await t } }))\n\
         }\n",
        b"",
    );
    assert_eq!(stdout(&output), "12399520\n");
}

/// Starts `source`, waits until it prints `ready`, sends it `signal` once
/// for each of `waits` (pausing that long first), and returns its output.
#[cfg(unix)]
fn signalled(source: &str, signal: &str, waits: &[u64]) -> Output {
    use std::io::{BufRead, BufReader};
    let directory = TemporaryDirectory::new();
    let mut child = start_cli(&directory, source);
    let mut lines = BufReader::new(child.stdout.take().expect("piped stdout"));
    let mut first = String::new();
    lines.read_line(&mut first).expect("read the ready line");
    assert_eq!(first, "ready\n");
    for wait in waits {
        std::thread::sleep(std::time::Duration::from_millis(*wait));
        let sent = Command::new("kill")
            .args([format!("-{signal}"), child.id().to_string()])
            .status()
            .expect("run kill");
        assert!(sent.success());
    }
    let mut output = child.wait_with_output().expect("collect CLI output");
    let mut rest = String::new();
    std::io::Read::read_to_string(&mut lines, &mut rest).expect("read the rest");
    output.stdout = rest.into_bytes();
    output
}

#[cfg(unix)]
/// Waits for a signal on the channel; with `hang`, keeps running after it
/// until the next signal ends it. The loop needs no timers, which builds
/// without `concurrency` lack, so the tests run there too.
const WAITS_FOR_A_SIGNAL: &str = "val signal = import(\"slug.os.signal\")\n\
    val stop = signal.notify([\"int\", \"term\"])\n\
    val hang = fn(i:num):num { recur(i + 1) }\n\
    val main = fn() {\n\
        defer println(\"stopped\")\n\
        println(\"ready\")\n\
        println(select { recv stop })\n\
        if (cfg(\"hang\", false)) { hang(0) }\n\
    }\n";

#[cfg(unix)]
#[test]
fn a_signal_arrives_on_the_channel_and_the_program_ends_as_it_chooses() {
    for (signal, name) in [("INT", "int"), ("TERM", "term")] {
        let output = signalled(WAITS_FOR_A_SIGNAL, signal, &[100]);
        assert_eq!(stdout(&output), format!("{name}\nstopped\n"));
    }
}

#[cfg(unix)]
#[test]
fn a_second_signal_ends_a_program_that_does_not_stop() {
    use std::os::unix::process::ExitStatusExt;
    let source = WAITS_FOR_A_SIGNAL.replace("cfg(\"hang\", false)", "true");
    let output = signalled(&source, "INT", &[100, 300]);
    assert_eq!(output.status.signal(), Some(2));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "int\n");
}

#[cfg(unix)]
#[test]
fn a_program_that_does_not_ask_ends_on_a_signal_as_before() {
    use std::os::unix::process::ExitStatusExt;
    let source = "val hang = fn(i:num):num { recur(i + 1) }\n\
        val main = fn() {\n\
        println(\"ready\")\n\
        hang(0)\n\
    }\n";
    let output = signalled(source, "TERM", &[100]);
    assert_eq!(output.status.signal(), Some(15));
}

#[test]
fn unknown_signal_names_are_refused() {
    let output = run_cli(
        "val signal = import(\"slug.os.signal\")\n\
         val main = fn() {\n\
             defer onerror(error) { println((error as {type: str}).type) }\n\
             signal.notify([\"int\", \"hup\"])\n\
         }\n",
        b"",
    );
    assert_eq!(stdout(&output), "signal.name\n");
}
