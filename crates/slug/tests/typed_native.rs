//! Typed native clutches through the production desktop path: a manifest-bound
//! shim built by clutch staging, loaded by the desktop loader, and called
//! through the shared adapter.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        LazyLock,
        atomic::{AtomicUsize, Ordering},
    },
};

use slug::DesktopLoader as ModuleLoader;
use slug_desktop_loader::ClutchRepository;
use slug_native_manifest::{NativeManifest, build_dynamic};
use slug_vm::{
    NativeArity, NativeCall, NativeError, NativeModule, NativeOwnedValue, NativeStatus,
    RuntimeErrorKind, Value, Vm,
};

static NEXT_DIRECTORY: AtomicUsize = AtomicUsize::new(0);

// Normalized because Git may check fixtures out with CRLF line endings, and
// the tests edit them by `\n`-terminated lines.
static MODULE: LazyLock<String> =
    LazyLock::new(|| include_str!("typed_native/files.slug").replace("\r\n", "\n"));
static MANIFEST: LazyLock<String> =
    LazyLock::new(|| include_str!("typed_native/clutch.toml").replace("\r\n", "\n"));

struct TemporaryDirectory(PathBuf);

impl TemporaryDirectory {
    fn new() -> Self {
        let path = env::temp_dir().join(format!(
            "slug-typed-native-{}-{}",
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
        ("linux", "aarch64") => "linux-aarch64",
        ("linux", "x86_64") => "linux-x86_64",
        ("windows", "x86_64") => "windows-x86_64",
        (os, architecture) => panic!("unsupported native test platform {os}-{architecture}"),
    }
}

fn manifest_for_platform(manifest: &str) -> String {
    let library = format!(
        "{}fixture_files{}",
        env::consts::DLL_PREFIX,
        env::consts::DLL_SUFFIX
    );
    manifest
        .replace("PLATFORM", platform())
        .replace("LIBRARY", &library)
}

/// Writes a typed clutch repository and stages its library from
/// `staged_manifest`, then installs `manifest` as the clutch's manifest.
fn typed_clutch(
    directory: &TemporaryDirectory,
    module: &str,
    staged_manifest: &str,
    manifest: &str,
) -> ClutchRepository {
    typed_clutch_with_modules(
        directory,
        &[("fixture.files", "files.slug", module)],
        staged_manifest,
        manifest,
    )
}

/// Like [`typed_clutch`], with each `(module, file, source)` in `modules/`.
fn typed_clutch_with_modules(
    directory: &TemporaryDirectory,
    modules: &[(&str, &str, &str)],
    staged_manifest: &str,
    manifest: &str,
) -> ClutchRepository {
    let repository = directory.path().join("clutch");
    let root = repository.join("fixture.clutch");
    fs::create_dir_all(root.join("modules")).expect("create clutch modules");
    fs::create_dir_all(root.join("native/source")).expect("create clutch native source");
    for (_, file, source) in modules {
        fs::write(root.join("modules").join(file), source).expect("write module source");
    }
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/typed_native");
    for file in ["fixture.h", "fixture.c"] {
        fs::copy(fixture.join(file), root.join("native/source").join(file))
            .expect("copy native fixture");
    }
    let staged = NativeManifest::from_clutch_source(&manifest_for_platform(staged_manifest))
        .expect("valid typed manifest");
    build_dynamic(&root, &staged, "fixture_files", platform())
        .unwrap_or_else(|error| panic!("stage typed clutch: {error}"));
    fs::write(root.join("clutch.toml"), manifest_for_platform(manifest))
        .expect("write clutch manifest");
    ClutchRepository::from_folder(&repository).expect("load clutch repository")
}

fn run(
    directory: &TemporaryDirectory,
    repository: ClutchRepository,
    body: &str,
) -> Result<Value, String> {
    let loader = ModuleLoader::with_clutch_repository(directory.path(), None, repository);
    let source = format!("val files = import(\"fixture.files\")\n{body}\n");
    let program = loader
        .compile_source(
            &directory.path().join("main.slug").to_string_lossy(),
            &source,
        )
        .map_err(|error| error.to_string())?;
    Vm::with_host(slug_vm::Shared::new(loader))
        .run_named(&program, "main")
        .map_err(|error| match &error.native {
            Some(native) => format!("{}: {error}", native.code),
            None if error.kind == RuntimeErrorKind::NativeContract => {
                format!("native_contract: {error}")
            }
            None => error.to_string(),
        })
}

fn slug_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[test]
fn typed_clutch_reads_writes_and_closes_files() {
    let directory = TemporaryDirectory::new();
    let repository = typed_clutch(&directory, &MODULE, &MANIFEST, &MANIFEST);
    let file = slug_path(&directory.path().join("lines.txt"));
    let value = run(
        &directory,
        repository,
        &format!(
            "val output = files.openWrite(\"{file}\")\n\
             if (output != nil) {{\n\
               val written = files.write(output, \"first\\nsecond\\n\")\n\
               files.close(output)\n\
               val input = files.openRead(\"{file}\")\n\
               if (input != nil) {{\n\
                 val lines = [files.readLine(input), files.readLine(input), files.readLine(input)]\n\
                 [written, lines, files.close(input), files.close(input), \
                  files.openRead(\"{file}.missing\"), files.add(40, 2), files.describe(7)]\n\
               }}\n\
             }}"
        ),
    )
    .expect("run typed clutch program");
    assert_eq!(
        value.to_string(),
        "[13, [[0, \"first\"], [0, \"second\"], [1, nil]], nil, nil, nil, 42, \"<7>\"]"
    );
}

#[test]
fn typed_clutch_reports_checked_boundary_failures() {
    let directory = TemporaryDirectory::new();
    let file = slug_path(&directory.path().join("closed.txt"));
    for (body, expected) in [
        (
            format!(
                "val output = files.openWrite(\"{file}\")\n\
                 if (output != nil) {{ files.close(output)\nfiles.write(output, \"late\") }}"
            ),
            "native.resource_closed",
        ),
        ("files.negate(200)".into(), "native.range"),
        (
            "files.openRead(\"bad\\0path\")".into(),
            "native.interior_nul",
        ),
    ] {
        // A fresh directory each time: the last run's library stays loaded
        // (see `typed_clutch_rejects_null_text_for_a_str_result`).
        let staging = TemporaryDirectory::new();
        let repository = typed_clutch(&staging, &MODULE, &MANIFEST, &MANIFEST);
        let error = run(&staging, repository, &body).expect_err(&body);
        assert!(error.starts_with(expected), "{body}: {error}");
        if expected == "native.resource_closed" {
            assert!(error.contains("native resource is closed"), "{error}");
        }
    }
}

#[test]
fn typed_clutch_rejects_a_stale_shim() {
    let directory = TemporaryDirectory::new();
    let edited = MANIFEST.replace(
        "(i64 left, i64 right) -> i64",
        "(i64 left, i32 right) -> i64",
    );
    let repository = typed_clutch(&directory, &MODULE, &MANIFEST, &edited);
    let error = run(&directory, repository, "files.add(1, 2)").expect_err("stale shim");
    assert!(
        error.contains("cannot load typed native library"),
        "{error}"
    );
    assert!(error.contains("`fixture.files.add` is stale"), "{error}");
    assert!(error.contains("(i64,i32)->i64"), "{error}");
}

#[test]
fn typed_clutch_loads_after_a_rejected_library_in_the_same_process() {
    let rejected = TemporaryDirectory::new();
    let edited = MANIFEST.replace(
        "(i64 left, i64 right) -> i64",
        "(i64 left, i32 right) -> i64",
    );
    let repository = typed_clutch(&rejected, &MODULE, &MANIFEST, &edited);
    run(&rejected, repository, "files.add(1, 2)").expect_err("stale shim");

    let directory = TemporaryDirectory::new();
    let repository = typed_clutch(&directory, &MODULE, &MANIFEST, &MANIFEST);
    let value = run(&directory, repository, "files.add(40, 2)").expect("load a current shim");
    assert_eq!(value.to_string(), "42");
}

#[test]
fn typed_clutch_checks_foreign_declarations_against_bindings() {
    for (module, expected) in [
        (
            MODULE.replace("fn(left:num, right:num):num", "fn(left:str, right:num):num"),
            "foreign `fixture.files.add` parameter `left` is annotated `str`, but its native binding needs `num`",
        ),
        (
            MODULE.replace(
                "openRead = fn(path:str):File|nil",
                "openRead = fn(path:str):File",
            ),
            "foreign `fixture.files.openRead` result is annotated `File`, but its native binding needs `File|nil`",
        ),
        (
            MODULE.replace("fn(file:File):list", "fn(file:File):str|nil"),
            "foreign `fixture.files.readLine` result is annotated `nil|str`, but its native binding needs `list`",
        ),
        (
            MODULE.replace("fn(value:num):str", "fn(value:num, extra:num):str"),
            "foreign `fixture.files.describe` declares 2 parameters, but its native binding takes 1",
        ),
        (
            MODULE.replace("export foreign negate = fn(value:num):num\n", ""),
            "native binding `fixture.files.negate` has no foreign declaration",
        ),
        (
            format!("{}export foreign extra = fn():nil\n", *MODULE),
            "foreign `fixture.files.extra` has no native binding in the clutch manifest",
        ),
    ] {
        // A directory each: a loaded library cannot be rewritten on Windows.
        let directory = TemporaryDirectory::new();
        let repository = typed_clutch(&directory, &module, &MANIFEST, &MANIFEST);
        let error = run(&directory, repository, "nil").expect_err(expected);
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn typed_clutch_runs_through_the_cli() {
    let directory = TemporaryDirectory::new();
    typed_clutch(&directory, &MODULE, &MANIFEST, &MANIFEST);
    let program = directory.path().join("cli.slug");
    fs::write(
        &program,
        "val files = import(\"fixture.files\")\nprint(files.describe(files.add(40, 2)))\n",
    )
    .expect("write CLI program");
    let output = Command::new(env!("CARGO_BIN_EXE_slug"))
        .env("SLUG_HOME", directory.path())
        .arg(&program)
        .output()
        .expect("run slug CLI");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "<42>");
}

#[test]
fn typed_clutch_checks_every_module_it_provides() {
    let directory = TemporaryDirectory::new();
    let manifest = MANIFEST.replace(
        "\"fixture.files\" = { source = \"modules/files.slug\" }\n",
        "\"fixture.files\" = { source = \"modules/files.slug\" }\n\
             \"fixture.more\" = { source = \"modules/more.slug\" }\n",
    ) + "\n[native.functions.\"fixture.more\"]\n\
           sum = { symbol = \"fx_add\", signature = \"(i64 left, i64 right) -> i64\" }\n";
    let repository = typed_clutch_with_modules(
        &directory,
        &[
            ("fixture.files", "files.slug", &MODULE),
            (
                "fixture.more",
                "more.slug",
                "export foreign sum = fn(left:num, right:str):num\n",
            ),
        ],
        &manifest,
        &manifest,
    );
    // `fixture.files` activates the clutch; `fixture.more` reuses that
    // activation and must still be checked.
    let error = run(
        &directory,
        repository,
        "val first = files.add(1, 2)\nval more = import(\"fixture.more\")\nmore.sum(1, \"2\")",
    )
    .expect_err("mismatched second module");
    assert!(
        error.contains("foreign `fixture.more.sum` parameter `right` is annotated `str`"),
        "{error}"
    );
}

#[test]
fn typed_clutch_rejects_null_text_for_a_str_result() {
    let directory = TemporaryDirectory::new();
    let repository = typed_clutch(&directory, &MODULE, &MANIFEST, &MANIFEST);
    let value = run(
        &directory,
        repository,
        "[files.label(1), files.labelOrNil(1), files.labelOrNil(-1)]",
    )
    .expect("labels");
    assert_eq!(value.to_string(), "[\"positive\", \"positive\", nil]");

    // A native library stays loaded once its module has initialized (see
    // docs/decisions/2026-11-08-immortal-code-objects.md), and Windows cannot
    // replace a loaded library, so the second clutch is staged elsewhere.
    let staging = TemporaryDirectory::new();
    let repository = typed_clutch(&staging, &MODULE, &MANIFEST, &MANIFEST);
    let error = run(&staging, repository, "files.label(-1)").expect_err("NULL for `str`");
    assert!(error.starts_with("native.type"), "{error}");
    assert!(
        error.contains("`fixture.files.label` returned NULL for a `str` result"),
        "{error}"
    );
}

/// Compiles `body` after importing `fixture.files`, for a VM that runs
/// several programs on one loader.
fn compile_files_program(
    directory: &TemporaryDirectory,
    loader: &ModuleLoader,
    body: &str,
) -> slug_vm::Program {
    loader
        .compile_source(
            &directory.path().join("main.slug").to_string_lossy(),
            &format!("val files = import(\"fixture.files\")\n{body}\n"),
        )
        .unwrap_or_else(|error| panic!("compile {body}: {error}"))
}

#[test]
fn typed_resources_are_released_by_unwinding_and_vm_teardown() {
    let directory = TemporaryDirectory::new();
    let repository = typed_clutch(&directory, &MODULE, &MANIFEST, &MANIFEST);
    let loader = ModuleLoader::with_clutch_repository(directory.path(), None, repository.clone());
    let mut vm = Vm::with_host(slug_vm::Shared::new(loader.clone()));
    let first = slug_path(&directory.path().join("first.txt"));
    let unwinding = compile_files_program(
        &directory,
        &loader,
        &format!(
            "val attempt = fn() {{ val file = files.openWrite(\"{first}\"); throw \"stop\" }}\n\
             attempt()"
        ),
    );
    vm.run_named(&unwinding, "main")
        .expect_err("the throw unwinds the open file");
    let count = compile_files_program(&directory, &loader, "files.closedCount()");
    assert_eq!(vm.run_named(&count, "main").unwrap().to_string(), "1");

    let second = slug_path(&directory.path().join("second.txt"));
    let escaping = compile_files_program(
        &directory,
        &loader,
        &format!("files.openWrite(\"{second}\")"),
    );
    let escaped = vm
        .run_named(&escaping, "main")
        .expect("open a file that outlives the VM");
    drop(vm);
    drop(loader);

    // The library stays loaded, so a new loader shares its release count.
    let loader = ModuleLoader::with_clutch_repository(directory.path(), None, repository);
    let mut replacement = Vm::with_host(slug_vm::Shared::new(loader.clone()));
    let count = compile_files_program(&directory, &loader, "files.closedCount()");
    assert_eq!(
        replacement.run_named(&count, "main").unwrap().to_string(),
        "2"
    );
    drop(escaped);
}

#[test]
fn typed_functions_are_inactive_after_shutdown() {
    let directory = TemporaryDirectory::new();
    let repository = typed_clutch(&directory, &MODULE, &MANIFEST, &MANIFEST);
    let loader = ModuleLoader::with_clutch_repository(directory.path(), None, repository);
    let program = compile_files_program(&directory, &loader, "files.add(1, 2)");
    let mut first = Vm::with_host(slug_vm::Shared::new(loader.clone()));
    let mut second = Vm::with_host(slug_vm::Shared::new(loader.clone()));
    assert_eq!(first.run_named(&program, "main").unwrap().to_string(), "3");
    assert_eq!(second.run_named(&program, "main").unwrap().to_string(), "3");

    // Shutting one VM down finalizes the shared loader's clutches; a VM that
    // still holds their functions must not call into the library.
    first.shutdown();
    let error = second
        .run_named(&program, "main")
        .expect_err("a stale typed function must not run");
    assert_eq!(error.kind, RuntimeErrorKind::Native);
    assert_eq!(
        error.native.as_ref().map(|error| error.code.as_str()),
        Some("native.plugin_inactive")
    );
}

#[test]
fn typed_resources_of_the_same_name_stay_distinct_between_modules() {
    let directory = TemporaryDirectory::new();
    let manifest = MANIFEST.replace(
        "\"fixture.files\" = { source = \"modules/files.slug\" }\n",
        "\"fixture.files\" = { source = \"modules/files.slug\" }\n\
         \"fixture.more\" = { source = \"modules/more.slug\" }\n",
    ) + "\n[native.resources.\"fixture.more\".File]\n\
         type = \"fx_file\"\n\
         release = { symbol = \"fx_close\", signature = \"(handle<File> file) -> void\" }\n\n\
         [native.functions.\"fixture.more\"]\n\
         openWrite = { symbol = \"fx_open_write\", signature = \"(cstr path) -> handle<File>\" }\n\
         write = { symbol = \"fx_write\", signature = \"(handle<File> file, str text) -> i64\" }\n";
    let more = "export resource File\n\
                export foreign openWrite = fn(path:str):File|nil\n\
                export foreign write = fn(file:File, text:str):num\n";
    // One build serves both programs: relinking a DLL that Windows may still
    // hold open fails.
    let repository = typed_clutch_with_modules(
        &directory,
        &[
            ("fixture.files", "files.slug", &MODULE),
            ("fixture.more", "more.slug", more),
        ],
        &manifest,
        &manifest,
    );
    let file = slug_path(&directory.path().join("lines.txt"));
    for (body, expected) in [
        (
            format!(
                "val more = import(\"fixture.more\")\n\
                 val invoke = fn(write:fn, handle:any|nil, text:str):any|nil {{ write(handle, text) }}\n\
                 [invoke(files.write, files.openWrite(\"{file}\"), \"a\"), \
                  invoke(more.write, more.openWrite(\"{file}\"), \"bc\")]"
            ),
            Ok("[1, 2]"),
        ),
        (
            format!(
                "val more = import(\"fixture.more\")\n\
                 val invoke = fn(write:fn, handle:any|nil):any|nil {{ write(handle, \"x\") }}\n\
                 invoke(files.write, more.openWrite(\"{file}\"))"
            ),
            Err("native_contract"),
        ),
    ] {
        match (run(&directory, repository.clone(), &body), expected) {
            (Ok(value), Ok(expected)) => assert_eq!(value.to_string(), expected),
            (Err(error), Err(expected)) => {
                assert!(error.starts_with(expected), "{body}: {error}");
                assert!(
                    error.contains(
                        "wrong resource type for its argument; expected `fixture.files.File`"
                    ),
                    "{error}"
                );
            }
            (result, expected) => panic!("{body}: got {result:?}, expected {expected:?}"),
        }
    }
}

#[test]
fn typed_dynamic_calls_check_resource_arguments() {
    let directory = TemporaryDirectory::new();
    let repository = typed_clutch(&directory, &MODULE, &MANIFEST, &MANIFEST);
    let error = run(
        &directory,
        repository,
        "val invoke = fn(callback:fn, value:any|nil):any|nil { callback(value) }\ninvoke(files.close, 1)",
    )
    .expect_err("a dynamic call passes a number where a handle is declared");
    assert!(error.starts_with("native_contract"), "{error}");
    assert!(
        error.contains("non-resource argument where `fixture.files.File` is declared"),
        "{error}"
    );
}

const BENCH_WARMUP_CALLS: usize = 10_000;
const BENCH_CALLS_PER_SAMPLE: usize = 100_000;
const BENCH_SAMPLE_COUNT: usize = 11;

/// A program that evaluates `call` once per iteration of a counting loop,
/// after `prelude`. An empty `call` measures the loop alone.
fn scalar_loop(prelude: &str, call: &str, calls: usize) -> String {
    format!(
        "{prelude}\
         val repeat = fn(remaining:num) {{\n\
           if (remaining == 0) {{ 0 }} else {{\n\
             {call}\n\
             recur(remaining - 1)\n\
           }}\n\
         }}\n\
         repeat({calls})\n"
    )
}

/// Compiles the warmup and sample programs for `call`, runs the warmup, and
/// prints one timing line per sample.
fn report_scalar_samples(
    label: &str,
    directory: &TemporaryDirectory,
    loader: &ModuleLoader,
    vm: &mut Vm,
    prelude: &str,
    call: &str,
) {
    let compile = |calls: usize| {
        loader
            .compile_source(
                &directory.path().join("bench.slug").to_string_lossy(),
                &scalar_loop(prelude, call, calls),
            )
            .unwrap_or_else(|error| panic!("compile {label} benchmark: {error}"))
    };
    let warmup = compile(BENCH_WARMUP_CALLS);
    let sample = compile(BENCH_CALLS_PER_SAMPLE);
    assert_eq!(vm.run_named(&warmup, "main").unwrap().to_string(), "0");
    for sample_index in 1..=BENCH_SAMPLE_COUNT {
        let started = std::time::Instant::now();
        assert_eq!(vm.run_named(&sample, "main").unwrap().to_string(), "0");
        let elapsed = started.elapsed();
        #[allow(clippy::cast_precision_loss)]
        let per_call = elapsed.as_secs_f64() * 1_000_000_000.0 / BENCH_CALLS_PER_SAMPLE as f64;
        println!(
            "{label} sample {sample_index}: total_ns={} ns_per_call={per_call:.2}",
            elapsed.as_nanos()
        );
    }
}

fn print_bench_configuration(label: &str) {
    println!(
        "{label} configuration: profile=release samples={BENCH_SAMPLE_COUNT} warmup_calls={BENCH_WARMUP_CALLS} calls_per_sample={BENCH_CALLS_PER_SAMPLE} target={}-{}",
        env::consts::ARCH,
        env::consts::OS,
    );
}

/// Raw timing samples for one scalar call through the production typed path:
/// a staged clutch library, the desktop loader, and the shared adapter. The
/// loop matches [`scalar_call_controls`].
#[test]
#[ignore = "run with make bench-native-scalar; records local timing evidence"]
fn typed_scalar_add_benchmark() {
    let directory = TemporaryDirectory::new();
    let repository = typed_clutch(&directory, &MODULE, &MANIFEST, &MANIFEST);
    let loader = ModuleLoader::with_clutch_repository(directory.path(), None, repository);
    let mut vm = Vm::with_host(slug_vm::Shared::new(loader.clone()));
    print_bench_configuration("typed");
    report_scalar_samples(
        "typed-production",
        &directory,
        &loader,
        &mut vm,
        "val files = import(\"fixture.files\")\n",
        "files.add(remaining, 1)",
    );
}

fn native_scalar_add(call: &mut NativeCall<'_>) -> NativeStatus {
    let result = (|| {
        let left = call.argument(0)?.as_i64()?;
        let right = call.argument(1)?.as_i64()?;
        let value = left
            .checked_add(right)
            .ok_or_else(|| NativeError::new("native.range", "integer addition overflow"))?;
        Ok(NativeOwnedValue::integer(value))
    })();
    match result {
        Ok(value) => call.return_value(value),
        Err(error) => call.raise(error),
    }
}

/// VM controls for the scalar call benchmark: the loop alone, whose cost is
/// subtracted from every other line's ns/call, an ordinary Slug function,
/// and a statically registered Rust native.
#[test]
#[ignore = "run with make bench-native-scalar; records local timing evidence"]
fn scalar_call_controls() {
    print_bench_configuration("controls");
    let directory = TemporaryDirectory::new();
    fs::create_dir_all(directory.path().join("slug")).expect("create control module directory");
    fs::write(
        directory.path().join("slug/scalar.slug"),
        "export foreign add = fn(left:num, right:num):num\n",
    )
    .expect("write control module source");
    let loader = ModuleLoader::new(directory.path(), None);
    let mut vm = Vm::with_host(slug_vm::Shared::new(loader.clone()));
    vm.define_foreign(
        NativeModule::new("slug.scalar", ())
            .expect("static scalar module is valid")
            .function("add", NativeArity::Exact(2), native_scalar_add)
            .expect("static scalar function is valid"),
    )
    .expect("register static Rust control");
    for (label, prelude, call) in [
        ("empty-loop-control", "", ""),
        (
            "slug-function-control",
            "val add = fn(left, right) { left + right }\n",
            "add(remaining, 1)",
        ),
        (
            "static-rust-native-control",
            "val scalar = import(\"slug.scalar\")\n",
            "scalar.add(remaining, 1)",
        ),
    ] {
        report_scalar_samples(label, &directory, &loader, &mut vm, prelude, call);
    }
}

#[test]
fn a_module_importing_its_sibling_during_initialization_shares_the_activation() {
    let directory = TemporaryDirectory::new();
    let manifest = MANIFEST.replace(
        "\"fixture.files\" = { source = \"modules/files.slug\" }\n",
        "\"fixture.files\" = { source = \"modules/files.slug\" }\n\
             \"fixture.more\" = { source = \"modules/more.slug\" }\n",
    ) + "\n[native.functions.\"fixture.more\"]\n\
           sum = { symbol = \"fx_add\", signature = \"(i64 left, i64 right) -> i64\" }\n";
    let repository = typed_clutch_with_modules(
        &directory,
        &[
            ("fixture.files", "files.slug", &MODULE),
            (
                "fixture.more",
                "more.slug",
                "val files = import(\"fixture.files\")\n\
                 export foreign sum = fn(left:num, right:num):num\n\
                 export val both = fn() { [sum(1, 2), files.add(3, 4)] }\n",
            ),
        ],
        &manifest,
        &manifest,
    );
    // `fixture.more` activates the clutch, then imports `fixture.files` while
    // it initializes; the clutch must not be staged a second time.
    let loader = ModuleLoader::with_clutch_repository(directory.path(), None, repository);
    let program = loader
        .compile_source(
            &directory.path().join("main.slug").to_string_lossy(),
            "val more = import(\"fixture.more\")\nmore.both()\n",
        )
        .expect("compile sibling-import program");
    let value = Vm::with_host(slug_vm::Shared::new(loader))
        .run_named(&program, "main")
        .expect("run sibling-import program");
    assert_eq!(value.to_string(), "[3, 7]");
}

const STREAM_HEADER: &str = r#"
#ifndef FIXTURE_STREAM_H
#define FIXTURE_STREAM_H
#include <stdint.h>
#include "slug_producer.h"
/* Starts a worker thread that sends 1..count, then closes and releases. */
int32_t stream_start(slug_producer *producer, int64_t count);
/* Sends one list of every item kind, then closes and releases. */
int32_t stream_pair(slug_producer *producer);
#endif
"#;

const STREAM_SOURCE: &str = r#"
#if !defined(_WIN32)
/* nanosleep is POSIX; shims build with -std=c11. */
#define _POSIX_C_SOURCE 200809L
#endif

#include "native/stream.h"

#include <stdlib.h>
#if defined(_WIN32)
#include <windows.h>
#else
#include <pthread.h>
#include <time.h>
#endif

typedef struct {
  slug_producer *producer;
  int64_t count;
} stream_job;

static void pause_briefly(void) {
#if defined(_WIN32)
  Sleep(1);
#else
  const struct timespec delay = {0, 1000000};
  nanosleep(&delay, NULL);
#endif
}

static void run(stream_job *job) {
  int64_t value;
  for (value = 1; value <= job->count; value++) {
    int32_t status;
    while ((status = slug_producer_send_i64(job->producer, value)) == SLUG_PRODUCER_FULL) {
      pause_briefly();
    }
    if (status != SLUG_PRODUCER_SENT) break;
  }
  slug_producer_close(job->producer);
  slug_producer_release(job->producer);
  free(job);
}

#if defined(_WIN32)
static DWORD WINAPI worker(void *job) {
  run(job);
  return 0;
}
#else
static void *worker(void *job) {
  run(job);
  return NULL;
}
#endif

int32_t stream_pair(slug_producer *producer) {
  static const uint8_t data[] = {0xca, 0xfe};
  slug_producer_item items[6];
  int32_t status;
  items[0] = slug_producer_item_i64(42);
  items[1] = slug_producer_item_text("ok", 2);
  items[2] = slug_producer_item_bytes(data, sizeof data);
  items[3] = slug_producer_item_nil();
  items[4] = slug_producer_item_bool(true);
  items[5] = slug_producer_item_f64(0.5);
  status = slug_producer_send_list(producer, items, 6);
  slug_producer_close(producer);
  slug_producer_release(producer);
  return status;
}

int32_t stream_start(slug_producer *producer, int64_t count) {
  stream_job *job = malloc(sizeof *job);
  if (job == NULL) {
    slug_producer_release(producer);
    return -1;
  }
  job->producer = producer;
  job->count = count;
#if defined(_WIN32)
  {
    HANDLE thread = CreateThread(NULL, 0, worker, job, 0, NULL);
    if (thread == NULL) {
      run(job);
      return -1;
    }
    CloseHandle(thread);
  }
#else
  {
    pthread_t thread;
    if (pthread_create(&thread, NULL, worker, job) != 0) {
      run(job);
      return -1;
    }
    pthread_detach(thread);
  }
#endif
  return 0;
}
"#;

#[test]
fn a_typed_producer_streams_from_a_c_worker_thread() {
    let directory = TemporaryDirectory::new();
    let repository = directory.path().join("clutch");
    let root = repository.join("stream.clutch");
    fs::create_dir_all(root.join("modules")).expect("create modules");
    fs::create_dir_all(root.join("native")).expect("create native");
    fs::write(
        root.join("modules/stream.slug"),
        "export foreign start = fn(numbers:sink<num>, count:num):num\n\
         export foreign pair = fn(items:sink<list<any|nil>>):num\n",
    )
    .expect("write module");
    fs::write(root.join("native/stream.h"), STREAM_HEADER).expect("write header");
    fs::write(root.join("native/stream.c"), STREAM_SOURCE).expect("write source");
    let library = format!(
        "{}fixture_stream{}",
        env::consts::DLL_PREFIX,
        env::consts::DLL_SUFFIX
    );
    let manifest = format!(
        "[modules]\n\"fixture.stream\" = {{ source = \"modules/stream.slug\" }}\n\n\
         [native]\nprofile = \"events\"\nheaders = [\"native/stream.h\"]\n\
         sources = [\"native/stream.c\"]\n{}\n\
         [native.libraries]\n\"{platform}\" = \"native/{platform}/{library}\"\n\n\
         [native.functions.\"fixture.stream\"]\n\
         start = {{ symbol = \"stream_start\", signature = \"(producer numbers, i64 count) -> i32\" }}\n\
         pair = {{ symbol = \"stream_pair\", signature = \"(producer items) -> i32\" }}\n",
        if cfg!(unix) && !cfg!(target_os = "macos") {
            "link = [\"pthread\"]"
        } else {
            ""
        },
        platform = platform(),
    );
    fs::write(root.join("clutch.toml"), &manifest).expect("write clutch manifest");
    build_dynamic(
        &root,
        &NativeManifest::from_clutch_source(&manifest).expect("valid stream manifest"),
        "fixture_stream",
        platform(),
    )
    .unwrap_or_else(|error| panic!("build stream clutch: {error}"));
    let lib = directory.path().join("lib/slug");
    fs::create_dir_all(&lib).expect("create SLUG_HOME library");
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../lib/slug/builtin.slug"),
        lib.join("builtin.slug"),
    )
    .expect("copy builtin module");
    let program = directory.path().join("stream.slug");
    fs::write(
        &program,
        "val stream = import(\"fixture.stream\")\n\
         val [numbers, arrived] = chan<num>(4)\n\
         println(stream.start(numbers, 200))\n\
         val total = fn(sum:num):num {\n\
           match select { recv arrived } {\n\
             nil => sum\n\
             value => recur(sum + value)\n\
           }\n\
         }\n\
         println(total(0))\n\
         val [items, listed] = chan<list<any|nil>>(1)\n\
         println(stream.pair(items), select { recv listed }, select { recv listed })\n",
    )
    .expect("write stream program");
    let output = Command::new(env!("CARGO_BIN_EXE_slug"))
        .env("SLUG_HOME", directory.path())
        .arg(&program)
        .output()
        .expect("run slug CLI");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // 1 + 2 + ... + 200 through a channel of capacity 4: the worker retries
    // while the channel is full, then closes it.
    // A list from C arrives as one message, then the channel closes.
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "0\n20100\n0 [42, \"ok\", 0x\"cafe\", nil, true, 0.5] nil\n"
    );
}

#[test]
fn a_foreign_result_is_checked_in_full_not_by_kind() {
    let directory = TemporaryDirectory::new();
    fs::create_dir_all(directory.path().join("slug")).expect("create module directory");
    // The host gives `[1, "two"]` for each; one is declared a list of strings.
    fs::write(
        directory.path().join("slug/listed.slug"),
        "export foreign mixed = fn():list<num|str>\n\
         export foreign names = fn():list<str>\n\
         export foreign pair = fn():[num, str]\n",
    )
    .expect("write module source");
    let loader = ModuleLoader::new(directory.path(), None);
    let mut vm = Vm::with_host(slug_vm::Shared::new(loader.clone()));
    let module = NativeModule::new("slug.listed", ()).expect("static module is valid");
    vm.define_foreign_batch(
        ["mixed", "names", "pair"]
            .into_iter()
            .map(|name| {
                module
                    .function(name, NativeArity::Exact(0), |call| {
                        call.return_value(NativeOwnedValue::list(vec![
                            NativeOwnedValue::integer(1),
                            NativeOwnedValue::string("two"),
                        ]))
                    })
                    .expect("static function is valid")
            })
            .collect(),
    )
    .expect("register static natives");
    let run = |vm: &mut Vm, call: &str| {
        let program = loader
            .compile_source(
                &directory.path().join("main.slug").to_string_lossy(),
                &format!("val listed = import(\"slug.listed\")\n{call}\n"),
            )
            .expect("compile foreign call");
        vm.run_named(&program, "main")
            .map(|value| value.to_string())
            .map_err(|error| error.to_string())
    };
    assert_eq!(run(&mut vm, "listed.mixed()"), Ok("[1, \"two\"]".into()));
    assert_eq!(run(&mut vm, "listed.pair()"), Ok("[1, \"two\"]".into()));
    let error = run(&mut vm, "listed.names()").expect_err("1 is not a str");
    assert!(
        error.contains(
            "expected list<str>, got list: the result of foreign `slug.listed.names`: the part `[0]` is num, but must be str"
        ),
        "{error}"
    );
}

#[test]
fn a_foreign_result_is_checked_against_its_annotation() {
    let directory = TemporaryDirectory::new();
    fs::create_dir_all(directory.path().join("slug")).expect("create module directory");
    // The host gives a number for each; one is declared to give a string.
    fs::write(
        directory.path().join("slug/scalar.slug"),
        "export foreign add = fn(left:num, right:num):num\n\
         export foreign label = fn(left:num, right:num):str\n",
    )
    .expect("write module source");
    let loader = ModuleLoader::new(directory.path(), None);
    let mut vm = Vm::with_host(slug_vm::Shared::new(loader.clone()));
    let module = NativeModule::new("slug.scalar", ()).expect("static module is valid");
    vm.define_foreign_batch(
        ["add", "label"]
            .into_iter()
            .map(|name| {
                module
                    .function(name, NativeArity::Exact(2), native_scalar_add)
                    .expect("static function is valid")
            })
            .collect(),
    )
    .expect("register static natives");
    let run = |vm: &mut Vm, call: &str| {
        let program = loader
            .compile_source(
                &directory.path().join("main.slug").to_string_lossy(),
                &format!("val scalar = import(\"slug.scalar\")\n{call}\n"),
            )
            .expect("compile foreign call");
        vm.run_named(&program, "main")
            .map(|value| value.to_string())
            .map_err(|error| error.to_string())
    };
    assert_eq!(run(&mut vm, "scalar.add(40, 2)"), Ok("42".into()));
    let error = run(&mut vm, "scalar.label(40, 2)").expect_err("a number is not a str");
    assert!(
        error.contains("expected str, got num: the result of foreign `slug.scalar.label`"),
        "{error}"
    );
}

/// Runs slug in `directory` with its store under `store`, and returns its
/// output, failing unless it succeeds as `success` says.
fn run_stored(directory: &Path, store: &Path, arguments: &[&str], success: bool) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_slug"))
        .current_dir(directory)
        .env("SLUG_ROOT", store)
        .args(arguments)
        .output()
        .expect("run slug CLI");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(
        output.status.success(),
        success,
        "{arguments:?}: {stdout}{stderr}"
    );
    if success { stdout } else { stderr }
}

/// Packs `clutch` into `out`; the archive and its hash.
fn pack_native_clutch(clutch: &Path, out: &Path) -> (PathBuf, String) {
    let printed = run_stored(
        out,
        out,
        &["pack", &clutch.to_string_lossy(), &out.to_string_lossy()],
        true,
    );
    let archive = PathBuf::from(printed.trim());
    let hash = slug_desktop_loader::store::sha256_hex(&fs::read(&archive).expect("read archive"));
    (archive, hash)
}

/// The manifest of the `answer` clutch with `libraries` as its native
/// libraries table.
fn answer_manifest(libraries: &str) -> String {
    format!(
        "name = \"answer\"\nversion = \"1.0.0\"\n\
         [modules]\n\"lib.answer\" = {{ source = \"modules/answer.slug\" }}\n\
         [native]\nprofile = \"core\"\nheaders = [\"native/answer.h\"]\n\
         sources = [\"native/answer.c\"]\n{libraries}\n\
         [native.functions.\"lib.answer\"]\n\
         double = {{ symbol = \"answer_double\", signature = \"(i64 count) -> i32\" }}\n"
    )
}

/// A built `answer` clutch embedding the host's library, a project that
/// imports it, and the library's path in the clutch.
struct Answer {
    directory: TemporaryDirectory,
    clutch: PathBuf,
    project: PathBuf,
    store: PathBuf,
    out: PathBuf,
    library: String,
}

impl Answer {
    fn new() -> Self {
        let directory = TemporaryDirectory::new();
        let out = directory.path().join("out");
        let store = directory.path().join("store");
        fs::create_dir_all(&out).expect("create out");
        let clutch = directory.path().join("answer.clutch");
        fs::create_dir_all(clutch.join("modules")).expect("create modules");
        fs::create_dir_all(clutch.join("native")).expect("create native");
        for (file, text) in [
            (
                "modules/answer.slug",
                "export foreign double = fn(count:num):num\n",
            ),
            (
                "native/answer.h",
                "#include <stdint.h>\nint32_t answer_double(int64_t count);\n",
            ),
            (
                "native/answer.c",
                "#include <stdint.h>\nint32_t answer_double(int64_t count) { return (int32_t)(count * 2); }\n",
            ),
        ] {
            fs::write(clutch.join(file), text).expect("write clutch file");
        }
        let library = format!(
            "native/{}/{}answer{}",
            platform(),
            env::consts::DLL_PREFIX,
            env::consts::DLL_SUFFIX
        );
        let manifest = answer_manifest(&format!(
            "[native.libraries]\n\"{}\" = \"{library}\"",
            platform()
        ));
        fs::write(clutch.join("clutch.toml"), &manifest).expect("write manifest");
        build_dynamic(
            &clutch,
            &NativeManifest::from_clutch_source(&manifest).expect("valid manifest"),
            "answer",
            platform(),
        )
        .unwrap_or_else(|error| panic!("build clutch: {error}"));
        let project = directory.path().join("app");
        fs::create_dir_all(project.join("src")).expect("create project");
        fs::write(
            project.join("src/main.slug"),
            "val answer = import(\"lib.answer\")\nval main = fn(args:list) { println(answer.double(21)) }\n",
        )
        .expect("write main");
        Self {
            directory,
            clutch,
            project,
            store,
            out,
            library,
        }
    }

    /// Packs `clutch.toml` as it now is, and pins the archive in the
    /// project; the archive and its hash.
    fn depend(&self) -> (PathBuf, String) {
        let (archive, hash) = pack_native_clutch(&self.clutch, &self.out);
        fs::write(
            self.project.join("project.toml"),
            format!(
                "name = \"app\"\n[dependencies.answer]\nurl = '{}'\nsha256 = \"{hash}\"\n",
                archive.display()
            ),
        )
        .expect("write project.toml");
        (archive, hash)
    }

    fn run(&self, arguments: &[&str], success: bool) -> String {
        run_stored(&self.project, &self.store, arguments, success)
    }

    /// Packs a clutch of the built library alone, and links `platform` to it.
    fn link(&self, platform_name: &str) -> PathBuf {
        let holder = self.directory.path().join("answerlib.clutch");
        let held = holder.join(&self.library);
        fs::create_dir_all(held.parent().unwrap()).expect("create library folder");
        fs::copy(self.clutch.join(&self.library), &held).expect("copy library");
        fs::write(
            holder.join("clutch.toml"),
            format!(
                "name = \"answerlib\"\nversion = \"1.0.0\"\n\
                 [native.libraries]\n\"{}\" = \"{}\"\n",
                platform(),
                self.library
            ),
        )
        .expect("write library manifest");
        let (archive, hash) = pack_native_clutch(&holder, &self.out);
        fs::write(
            self.clutch.join("clutch.toml"),
            answer_manifest(&format!(
                "[native.libraries.{platform_name}]\nurl = '{}'\nsha256 = \"{hash}\"",
                archive.display()
            )),
        )
        .expect("write linked manifest");
        archive
    }
}

#[test]
fn a_dependency_loads_its_embedded_library_from_the_cache() {
    let answer = Answer::new();
    let (archive, hash) = answer.depend();
    assert_eq!(answer.run(&["."], true), "42\n");
    let cached = answer
        .store
        .join("cache/sha256")
        .join(&hash)
        .join(Path::new(&answer.library).file_name().unwrap());
    assert!(cached.is_file(), "{}", cached.display());
    fs::remove_file(&archive).expect("remove archive");
    assert_eq!(answer.run(&["."], true), "42\n");
}

#[test]
fn a_dependency_loads_a_linked_library_clutch() {
    let answer = Answer::new();
    let holder = answer.link(platform());
    assert!(
        holder.ends_with(format!("answerlib-1.0.0-{}.clutch", platform())),
        "{}",
        holder.display()
    );
    answer.depend();
    assert_eq!(answer.run(&["."], true), "42\n");
    let tree = answer.run(&["deps", "tree"], true);
    assert!(
        tree.contains("native: ") && tree.contains(", linked"),
        "{tree}"
    );
    let fetched = answer.run(&["deps", "fetch", "--all-platforms"], true);
    assert_eq!(fetched, "2 clutches in the store\n");

    // A publisher packs for platforms it is not on; running there says which
    // platforms there are.
    let other = if platform() == "linux-x86_64" {
        "windows-x86_64"
    } else {
        "linux-x86_64"
    };
    answer.link(other);
    answer.depend();
    let error = answer.run(&["."], false);
    assert!(
        error.contains(&format!(
            "no library for platform `{}`; it has {other}",
            platform()
        )),
        "{error}"
    );
}
