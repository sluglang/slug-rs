use std::{
    env, fs,
    io::{self, Read as _, Write as IoWrite},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::atomic::{AtomicBool, Ordering},
};

use slug::commands::Command;
use slug::{
    DesktopLoader, ProgramLayout, build_default_host_vm, capability_report_json,
    default_library_root,
    diagnostic::{Diagnostic, DiagnosticCategory},
};
use slug_frontend::{ArtifactHost, SourceError};
use slug_vm::{
    NativeArity, NativeCall, NativeModule, NativeOwnedValue, NativeStatus, RuntimeError, Value, Vm,
};

mod watch;

// See docs/decisions/2026-10-25-desktop-allocator.md. ThreadSanitizer builds
// (`--cfg slug_sanitized`, set by scripts/tsan-forks.py) keep the system
// allocator: TSan sees only the `malloc` and `free` it intercepts, not
// mimalloc's own handoff of freed memory between threads, so memory freed on
// one thread and reused on another would read as a race.
#[cfg(not(slug_sanitized))]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn native_print(call: &mut NativeCall<'_>) -> NativeStatus {
    native_write(call, false)
}

/// 128 and `SIGPIPE`'s number.
const BROKEN_PIPE_STATUS: i32 = 141;

fn native_println(call: &mut NativeCall<'_>) -> NativeStatus {
    native_write(call, true)
}

fn native_write(call: &mut NativeCall<'_>, newline: bool) -> NativeStatus {
    let output = (0..call.argument_count())
        .map(|index| {
            call.argument(index)
                .expect("index comes from the argument count")
                .to_display_string()
        })
        .collect::<Vec<_>>()
        .join(" ");
    let stdout = std::io::stdout();
    let mut stdout = stdout.lock();
    let result = if newline {
        writeln!(stdout, "{output}")
    } else {
        write!(stdout, "{output}")
    }
    .and_then(|()| stdout.flush());
    if let Err(error) = result {
        // Whoever was reading has gone, as `head` does: end quietly, with the
        // status a shell gives a program that a closed pipe stops.
        if error.kind() == std::io::ErrorKind::BrokenPipe {
            std::process::exit(BROKEN_PIPE_STATUS);
        }
        return call.raise(slug_vm::NativeError::new(
            "native.io",
            format!("cannot write standard output: {error}"),
        ));
    }
    call.return_value(NativeOwnedValue::nil())
}

fn native_len(call: &mut NativeCall<'_>) -> NativeStatus {
    let value = match call.argument(0) {
        Ok(value) => value,
        Err(error) => return call.raise(error),
    };
    let length = match value.kind() {
        slug_vm::NativeValueKind::Bytes => match value.as_bytes() {
            Ok(value) => value.len(),
            Err(error) => return call.raise(error),
        },
        slug_vm::NativeValueKind::String
        | slug_vm::NativeValueKind::List
        | slug_vm::NativeValueKind::Map => value.len().expect("text and collections have a length"),
        kind => {
            return call.raise(slug_vm::NativeError::new(
                "native.type",
                format!("`len` expects str, bytes, list, or map, got {kind:?}"),
            ));
        }
    };
    let Ok(length) = i64::try_from(length) else {
        return call.raise(slug_vm::NativeError::new(
            "native.range",
            "`len` result exceeds the supported integer range",
        ));
    };
    call.return_value(NativeOwnedValue::integer(length))
}

fn native_channel(call: &mut NativeCall<'_>) -> NativeStatus {
    let capacity = match call.argument_count() {
        0 => 0,
        1 => match call.argument(0).and_then(slug_vm::NativeValueRef::as_i64) {
            Ok(value) => match usize::try_from(value) {
                Ok(value) => value,
                Err(_) => {
                    return call.raise(slug_vm::NativeError::new(
                        "native.type",
                        "channel capacity must not be negative or too large",
                    ));
                }
            },
            Err(error) => {
                return call.raise(error);
            }
        },
        count => {
            return call.raise(slug_vm::NativeError::new(
                "native.arity",
                format!("`chan` expects at most 1 argument, got {count}"),
            ));
        }
    };
    let channel = call.plain_channel(capacity);
    call.return_value(channel)
}

fn native_close(call: &mut NativeCall<'_>) -> NativeStatus {
    if let Err(error) = call.close_channel(0) {
        return call.raise(error);
    }
    call.return_value(NativeOwnedValue::nil())
}

/// The `keys` builtin: a map's keys, in its enumeration order.
fn native_keys(call: &mut NativeCall<'_>) -> NativeStatus {
    let result = (|| {
        let map = call.argument(0)?;
        if map.kind() != slug_vm::NativeValueKind::Map {
            return Err(slug_vm::NativeError::new(
                "native.type",
                format!("`keys` expects map, got {:?}", map.kind()),
            ));
        }
        let mut keys = Vec::new();
        let mut index = 0;
        while let Some((key, _)) = map.map_get(index)? {
            keys.push(key.to_owned());
            index += 1;
        }
        Ok(NativeOwnedValue::list(keys))
    })();
    match result {
        Ok(keys) => call.return_value(keys),
        Err(error) => call.raise(error),
    }
}

fn builtin_functions() -> Vec<slug_vm::NativeFunction> {
    let builtins =
        NativeModule::new_thread_safe("slug.builtin", ()).expect("static native module is valid");
    vec![
        builtins
            .function("print", NativeArity::Variadic { minimum: 0 }, native_print)
            .expect("static builtin function is valid"),
        builtins
            .function(
                "println",
                NativeArity::Variadic { minimum: 0 },
                native_println,
            )
            .expect("static builtin function is valid"),
        {
            let len = builtins
                .function("len", NativeArity::Exact(1), native_len)
                .expect("static builtin function is valid");
            len.declare_measures_length();
            len
        },
        builtins
            .function("keys", NativeArity::Exact(1), native_keys)
            .expect("static builtin function is valid"),
        builtins
            .function(
                "chan",
                NativeArity::Range {
                    minimum: 0,
                    maximum: 1,
                },
                native_channel,
            )
            .expect("static builtin function is valid"),
        builtins
            .function("close", NativeArity::Exact(1), native_close)
            .expect("static builtin function is valid"),
    ]
}

/// The builtins, which forks may call: printing, lengths, keys, and channels
/// are safe from any thread.
fn forkable_builtin_functions() -> impl Iterator<Item = slug_vm::NativeFunction> {
    builtin_functions().into_iter().inspect(|function| {
        function
            .declare_thread_safe()
            .expect("builtins have no state to share");
    })
}

fn register_native_modules(vm: &mut Vm) {
    for function in forkable_builtin_functions() {
        vm.define_builtin(function)
            .expect("static builtin binding is unique");
    }
}

/// Applies `SLUG_MAX_FORKS`, how many forks may run at once, when set.
fn configure_fork_limit() -> Result<(), String> {
    let Some(value) = env::var_os("SLUG_MAX_FORKS") else {
        return Ok(());
    };
    let limit = value
        .to_str()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|limit| *limit > 0)
        .ok_or_else(|| {
            format!(
                "SLUG_MAX_FORKS must be a positive whole number, got `{}`",
                value.to_string_lossy()
            )
        })?;
    #[cfg(feature = "threads")]
    slug_vm::set_fork_limit(limit);
    // Forks run as tasks on one thread here, so there is nothing to bound.
    #[cfg(not(feature = "threads"))]
    let _ = limit;
    Ok(())
}

/// Installs the native tier as `SLUG_NATIVE` asks: `on` (the default),
/// `all` (every chunk is hot at its first entry), or `off`.
/// `SLUG_NATIVE_THRESHOLD` sets the entries before a chunk is hot;
/// `SLUG_NATIVE_TRACE` reports hot chunks, and any the tier cannot lift, on
/// standard error, with a summary at the end; and `SLUG_NATIVE_DUMP` prints their IR there. A build
/// without the `native` feature ignores them all.
#[cfg(feature = "native")]
fn configure_native_tier() -> Result<NativeSummary, String> {
    let mode = env::var("SLUG_NATIVE").unwrap_or_default();
    let mut config = slug_native_tier::Config::default();
    match mode.trim() {
        // Chunks compile in the background; `all` compiles each at its
        // first entry and runs it natively from there, for testing.
        "" | "on" => config.background = true,
        "all" => config.threshold = 1,
        "off" => return Ok(NativeSummary),
        other => {
            return Err(format!(
                "SLUG_NATIVE must be on, all, or off, got `{other}`"
            ));
        }
    }
    if let Some(value) = env::var_os("SLUG_NATIVE_THRESHOLD") {
        config.threshold = value
            .to_str()
            .and_then(|value| value.trim().parse::<u32>().ok())
            .filter(|threshold| *threshold > 0)
            .ok_or_else(|| {
                format!(
                    "SLUG_NATIVE_THRESHOLD must be a positive whole number, got `{}`",
                    value.to_string_lossy()
                )
            })?;
    }
    let set = |name| env::var_os(name).is_some_and(|value| !value.is_empty());
    config.trace = set("SLUG_NATIVE_TRACE");
    config.dump = set("SLUG_NATIVE_DUMP");
    let _ = slug_native_tier::install(config);
    Ok(NativeSummary)
}

/// Prints the native tier's summary when `main` returns, if it traces.
#[cfg(feature = "native")]
struct NativeSummary;

#[cfg(feature = "native")]
impl Drop for NativeSummary {
    fn drop(&mut self) {
        if let Some(summary) = slug_native_tier::trace_summary() {
            eprintln!("{summary}");
        }
    }
}

/// What comes before the command or target.
#[derive(Default)]
struct Options {
    json: bool,
    allow_unexported: bool,
    /// `run` was given, so the next argument is a target, never a command.
    run: bool,
    /// Where each `--watch` is among the arguments.
    watch: Vec<usize>,
    /// The forks given as `--fork-native`, whose native code is built first.
    native_forks: Vec<slug::deps::Fork>,
}

/// Set by [`CHECK_OPTION`]: the program is compiled and not run.
static CHECK_ONLY: AtomicBool = AtomicBool::new(false);

/// The option `slug --watch` gives the child that compiles a program before
/// it restarts.
const CHECK_OPTION: &str = "--watch-check";

/// Reads `run` and the options before the command or target, in any order,
/// and sets this run's forks. An error carries whether to print it as JSON.
fn leading_options(
    remaining: &mut std::iter::Peekable<std::vec::IntoIter<String>>,
) -> Result<Options, (String, bool)> {
    let mut options = Options::default();
    let mut forks = Vec::new();
    let arguments = remaining.len();
    loop {
        let index = arguments - remaining.len();
        let Some(option) = remaining.peek() else {
            break;
        };
        let mut native = false;
        let fork =
            match option.as_str() {
                "run" if !options.run => {
                    options.run = true;
                    None
                }
                "--diagnostic-format=json" => {
                    options.json = true;
                    None
                }
                "--watch" => {
                    options.watch.push(index);
                    None
                }
                CHECK_OPTION => {
                    CHECK_ONLY.store(true, Ordering::Relaxed);
                    None
                }
                "--allow-unexported" => {
                    options.allow_unexported = true;
                    None
                }
                text if text.starts_with("--fork=") => Some(text["--fork=".len()..].to_owned()),
                "--fork" => {
                    remaining.next();
                    Some(
                        remaining
                            .peek()
                            .cloned()
                            .ok_or_else(|| ("--fork takes name=path".to_owned(), options.json))?,
                    )
                }
                text if text.starts_with("--fork-native=") => {
                    native = true;
                    Some(text["--fork-native=".len()..].to_owned())
                }
                "--fork-native" => {
                    native = true;
                    remaining.next();
                    Some(remaining.peek().cloned().ok_or_else(|| {
                        ("--fork-native takes name=path".to_owned(), options.json)
                    })?)
                }
                _ => break,
            };
        if let Some(text) = fork {
            let parsed = slug::deps::parse_fork(&text).map_err(|message| {
                let message = if native {
                    message.replacen("--fork", "--fork-native", 1)
                } else {
                    message
                };
                (message, options.json)
            })?;
            if native {
                options.native_forks.push(parsed.clone());
            }
            forks.push(parsed);
        }
        remaining.next();
    }
    slug::deps::set_forks(forks);
    Ok(options)
}

fn main() -> ExitCode {
    if env::args_os()
        .nth(1)
        .is_some_and(|argument| argument == "--server")
    {
        return slug::run_server();
    }
    // Before any option or setting is read: these words are half typed.
    if env::args_os()
        .nth(1)
        .is_some_and(|argument| argument == "__complete")
    {
        let words = env::args_os()
            .skip(2)
            .map(|word| word.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        for line in slug::completion::complete(&words) {
            println!("{line}");
        }
        return ExitCode::SUCCESS;
    }
    let mut args = env::args();
    let executable = args.next().unwrap_or_else(|| "slug".into());
    let mut remaining = args.collect::<Vec<_>>().into_iter().peekable();
    let Options {
        json,
        allow_unexported,
        run,
        watch,
        native_forks,
    } = match leading_options(&mut remaining) {
        Ok(options) => options,
        Err((message, json)) => {
            eprint_startup_error("usage", "fork", message, json);
            return ExitCode::from(1);
        }
    };
    if let Err(message) = configure_fork_limit() {
        eprint_startup_error("usage", "environment", message, json);
        return ExitCode::from(1);
    }
    #[cfg(feature = "native")]
    let Ok(_summary) = configure_native_tier().inspect_err(|message| {
        eprint_startup_error("usage", "environment", message.clone(), json);
    }) else {
        return ExitCode::from(1);
    };
    if remaining
        .next_if(|word| word == slug::snippets::OPTION)
        .is_some()
    {
        return snippet_command(&remaining.collect::<Vec<_>>(), json);
    }
    let words = remaining.clone().collect::<Vec<_>>();
    if let Some(code) = answer_without_running(&executable, &words, run, json) {
        return code;
    }
    if !watch.is_empty() {
        let target = words.first().map(String::as_str);
        let rest = words.get(1..).unwrap_or_default();
        return watch_command(target, rest, &watch, &native_forks, run, json);
    }
    // Under `--watch` it is each child that builds, the one that checks first,
    // so that a build that fails leaves the running program alone.
    let packing = !run && remaining.peek().is_some_and(|word| word == "pack");
    if !packing && let Err(message) = build_forks(&native_forks) {
        eprint_startup_error("usage", "fork", message, json);
        return ExitCode::from(1);
    }
    if run {
        return run_command(&mut remaining, json, allow_unexported);
    }
    let word = remaining.next();
    if let Some(command) = word.as_deref().and_then(Command::named) {
        return match command {
            Command::Compile => compile_command(&mut remaining, json),
            Command::Pack => pack_command(&mut remaining, json),
            Command::Stage => stage_command(&remaining.collect::<Vec<_>>(), json),
            Command::Test => test_command(&remaining.collect::<Vec<_>>(), json),
            Command::Init | Command::Add | Command::Remove | Command::Deps | Command::Repo => {
                dependency_command(command.name(), &remaining.collect::<Vec<_>>(), json)
            }
            Command::Docs => docs_command(&remaining.collect::<Vec<_>>(), json, allow_unexported),
            Command::Profile => profile_command(&mut remaining, json, allow_unexported),
            Command::Report => report_command(&mut remaining, json),
            Command::Completions => completions_command(&mut remaining, json),
        };
    }
    match word.as_deref() {
        None => print_usage(&executable),
        Some(url) if url.contains("://") => {
            eprint_startup_error(
                "usage",
                "run",
                format!("only `slug run` fetches: slug run {url}"),
                json,
            );
            ExitCode::from(1)
        }
        Some(path) => run_entry(path, &remaining.collect::<Vec<_>>(), json, allow_unexported),
    }
}

/// Builds the native code of each `--fork-native` whose library is missing or
/// older than its sources.
fn build_forks(forks: &[slug::deps::Fork]) -> Result<(), String> {
    if forks.is_empty() {
        return Ok(());
    }
    let platform = slug_desktop_loader::clutch::current_platform()?;
    for fork in forks {
        // The child that checks for `--watch` is silent: the supervisor says it.
        let building = || {
            if !CHECK_ONLY.load(Ordering::Relaxed) {
                announce_build(&fork.name);
            }
        };
        slug_desktop_loader::check_root_requires_slug(&fork.path)
            .map_err(|error| format!("--fork-native {}: {error}", fork.name))?;
        slug_native_manifest::stage_if_stale(&unprefixed(&fork.path), platform, building)
            .map_err(|error| format!("--fork-native {}: {error}", fork.name))?;
    }
    Ok(())
}

fn announce_build(name: &str) {
    eprintln!("slug: building native code for `{name}`");
}

/// `path` without the `\\?\` that canonicalizing a drive's path puts before it
/// on Windows, which a build script's shell and compiler may not take.
fn unprefixed(path: &Path) -> PathBuf {
    path.to_str()
        .and_then(|text| text.strip_prefix(r"\\?\"))
        .filter(|rest| rest.as_bytes().get(1) == Some(&b':'))
        .map_or_else(|| path.to_path_buf(), PathBuf::from)
}

/// `slug pack directory [output-directory]`.
fn pack_command(remaining: &mut impl Iterator<Item = String>, json: bool) -> ExitCode {
    let fail = |message: &str| {
        eprint_startup_error("usage", "pack", message.into(), json);
        ExitCode::from(1)
    };
    if !slug::deps::forks().is_empty() {
        return fail("pack does not take --fork: an archive must depend on pinned hashes");
    }
    let (Some(directory), output, None) = (remaining.next(), remaining.next(), remaining.next())
    else {
        return fail("pack requires a clutch directory and accepts an output directory");
    };
    pack(&directory, output.as_deref(), json)
}

/// `slug report path`.
fn report_command(remaining: &mut impl Iterator<Item = String>, json: bool) -> ExitCode {
    let (Some(path), None) = (remaining.next(), remaining.next()) else {
        eprint_startup_error(
            "usage",
            "report",
            "report requires exactly one .slug or .cslug path".into(),
            json,
        );
        return ExitCode::from(1);
    };
    report(&path, json)
}

/// `slug completions shell`: prints the script that completes `slug` there.
fn completions_command(remaining: &mut impl Iterator<Item = String>, json: bool) -> ExitCode {
    let shell = (remaining.next(), remaining.next());
    let script = match &shell {
        (Some(shell), None) => slug::completion::script(shell),
        _ => None,
    };
    let Some(script) = script else {
        eprint_startup_error(
            "usage",
            "completions",
            "usage: completions zsh|bash|fish".into(),
            json,
        );
        return ExitCode::from(1);
    };
    print!("{script}");
    ExitCode::SUCCESS
}

/// `slug --watch target [arguments...]`: runs the target as `slug` or `slug
/// run` would, without the `--watch` options, and restarts it when its
/// sources change. The target `test` is the command, run again after each
/// change to what it tests.
fn watch_command(
    target: Option<&str>,
    rest: &[String],
    options: &[usize],
    native_forks: &[slug::deps::Fork],
    run: bool,
    json: bool,
) -> ExitCode {
    let fail = |message: String| {
        eprint_startup_error("usage", "watch", message, json);
        ExitCode::from(1)
    };
    let Some(target) = target else {
        return fail("--watch requires a target".into());
    };
    let testing = !run && Command::named(target) == Some(Command::Test);
    if !run && !testing && Command::named(target).is_some() {
        return fail(format!(
            "--watch runs a program, and `{target}` is a command"
        ));
    }
    if !run && target.contains("://") {
        return fail(format!(
            "only `slug run` fetches: slug run --watch {target}"
        ));
    }
    let tests = testing.then_some(rest);
    let sources = match watched(target, tests, native_forks) {
        Ok(sources) => sources,
        Err(message) => return fail(message),
    };
    let mut arguments = env::args().skip(1).collect::<Vec<_>>();
    for &index in options.iter().rev() {
        arguments.remove(index);
    }
    let checking = || {
        let Ok(platform) = slug_desktop_loader::clutch::current_platform() else {
            return;
        };
        for fork in native_forks {
            if slug_native_manifest::is_stale(&fork.path, platform).unwrap_or(false) {
                announce_build(&fork.name);
            }
        }
    };
    watch::supervise(&sources, &arguments, CHECK_OPTION, &checking).unwrap_or_else(fail)
}

/// Where the sources of `target`, and of this run's forks, are.
fn watched(
    target: &str,
    tests: Option<&[String]>,
    native_forks: &[slug::deps::Fork],
) -> Result<Vec<watch::Source>, String> {
    use watch::Source;
    let mut sources = slug::deps::forks()
        .iter()
        .map(|fork| {
            if fork.path.join(slug::PROJECT_MARKER).is_file() {
                Source::Project(fork.path.clone())
            } else {
                Source::Clutch(fork.path.clone())
            }
        })
        .collect::<Vec<_>>();
    if let Some(arguments) = tests {
        for tested in slug::testing::tested(arguments)? {
            match tested {
                slug::testing::Tested::Project(root) => {
                    // Only sources, as a test may write a file beside itself.
                    sources.push(Source::Script(root.join("tests")));
                    watch_pages(&mut sources, &root, false);
                    watch_named_pages(&mut sources, arguments);
                    sources.push(Source::Project(root));
                }
                slug::testing::Tested::Clutch(path) => {
                    watch_pages(&mut sources, &path, true);
                    sources.push(Source::Clutch(path));
                }
            }
        }
    } else if let Some((clutch, _)) = clutch_target(target) {
        let path = Path::new(clutch);
        if !target.contains("://") && path.is_dir() {
            sources.push(Source::Clutch(path.to_path_buf()));
        }
    } else if let Some((project, _)) = project_target(target) {
        sources.push(Source::Project(PathBuf::from(project)));
    } else if !target.contains("://") && !is_artifact(target) {
        let folder = program_directory(Path::new(target));
        if let Some(project) = ProgramLayout::discover(folder).project() {
            sources.push(Source::Project(project.to_path_buf()));
        }
        sources.push(Source::Script(folder.to_path_buf()));
    }
    if sources.is_empty() {
        return Err(format!(
            "--watch has no sources to watch: {target} is an archive or an artifact, and no \
             --fork is given"
        ));
    }
    // The configuration of the working directory applies to every run.
    if let Some(project) = ProgramLayout::discover(Path::new(".")).project() {
        sources.push(Source::File(project.join("slug.toml")));
    }
    sources.push(Source::File(PathBuf::from("slug.toml")));
    // A `--fork-native` is restarted by what its library is built from. The
    // library is not watched, as building it would restart the program again.
    for fork in native_forks {
        sources.push(Source::Inputs(fork.path.clone()));
        let built = slug_native_manifest::libraries(&fork.path);
        sources.extend(built.into_iter().map(Source::Ignored));
    }
    Ok(sources)
}

/// Adds a page named as the target, which may be outside the folders that are
/// watched, and what it quotes.
fn watch_named_pages(sources: &mut Vec<watch::Source>, arguments: &[String]) {
    for page in arguments.iter().filter(|argument| {
        Path::new(argument)
            .extension()
            .is_some_and(|ext| ext == "md")
    }) {
        if let Ok(documented) = slug::testing::documented(std::slice::from_ref(page)) {
            sources.push(watch::Source::File(PathBuf::from(page)));
            sources.extend(documented.snippets.iter().filter_map(|snippet| {
                let from = snippet.block.from.as_ref()?;
                Some(watch::Source::File(snippet.root.join(from)))
            }));
        }
    }
}

/// Adds what a test run checks a project's or a clutch's Markdown pages
/// against: the pages, and the files they quote when the watching starts.
fn watch_pages(sources: &mut Vec<watch::Source>, root: &Path, clutch: bool) {
    if let Ok(pages) = slug::snippets::pages(root, clutch) {
        sources.extend(
            slug::snippets::sources(&pages)
                .into_iter()
                .map(watch::Source::File),
        );
    }
    sources.push(watch::Source::Pages {
        root: root.to_path_buf(),
        clutch,
    });
}

/// `slug run target [arguments...]`: what `slug target` runs, or a clutch
/// fetched from an `http:` or `https:` address.
fn run_command(
    remaining: &mut impl Iterator<Item = String>,
    json: bool,
    allow_unexported: bool,
) -> ExitCode {
    let Some(target) = remaining.next() else {
        eprint_startup_error("usage", "run", "run requires a target".into(), json);
        return ExitCode::from(1);
    };
    let arguments = remaining.collect::<Vec<_>>();
    if target.contains("://") {
        run_remote(&target, &arguments, json, allow_unexported)
    } else {
        run_entry(&target, &arguments, json, allow_unexported)
    }
}

/// Runs a program of the clutch archive at `target`, an address ending in
/// `.clutch` or `.clutch:program`, then `#sha256=hash` to check what is
/// fetched. Plain `http:` needs the hash.
fn run_remote(
    target: &str,
    program_arguments: &[String],
    json: bool,
    allow_unexported: bool,
) -> ExitCode {
    let usage = |message: String| {
        eprint_startup_error("usage", "run", message, json);
        ExitCode::from(1)
    };
    let (address, sha256) = match target.split_once('#') {
        Some((address, fragment)) => match fragment.strip_prefix("sha256=") {
            Some(sha256) => (address, Some(sha256)),
            None => {
                return usage(format!("after `#`, {target} may only give `sha256=<hash>`"));
            }
        },
        None => (target, None),
    };
    let scheme = address.split_once("://").map_or("", |(scheme, _)| scheme);
    if !matches!(scheme, "http" | "https") {
        return usage(format!(
            "slug run fetches `http:` and `https:` addresses; pass a path for a local file, not {address}"
        ));
    }
    let Some((url, program)) = clutch_target(address) else {
        return usage(format!(
            "slug run fetches a clutch archive, an address ending in `.clutch`, not {address}"
        ));
    };
    if scheme == "http" && sha256.is_none() {
        return usage(format!(
            "plain http can be changed on the way, so give the hash: {target}#sha256=<hash>"
        ));
    }
    let (archive, sha256) = match slug::deps::fetch_remote(url, sha256) {
        Ok(fetched) => fetched,
        Err(message) => {
            eprint_startup_error("host", "clutch", message, json);
            return ExitCode::from(1);
        }
    };
    eprintln!("slug: running {url} (sha256 {sha256})");
    run_clutch(
        &archive.to_string_lossy(),
        url,
        program,
        program_arguments,
        json,
        allow_unexported,
    )
}

/// Runs `docs`: writes what the site holds, then has SSG serve it.
fn docs_command(arguments: &[String], json: bool, allow_unexported: bool) -> ExitCode {
    let site = slug::docs::parse(arguments)
        .map_err(|message| ("usage", message))
        .and_then(|mode| slug::docs::prepare(mode).map_err(|message| ("host", message)));
    let site = match site {
        Ok(site) => site,
        Err((kind, message)) => {
            eprint_startup_error(kind, "docs", message, json);
            return ExitCode::from(1);
        }
    };
    for note in site.notes {
        eprintln!("slug: {note}");
    }
    match site.generator {
        slug::docs::Generator::Named(ssg) => {
            run_entry(&ssg, &site.arguments, json, allow_unexported)
        }
        slug::docs::Generator::Pinned(address) => {
            run_remote(&address, &site.arguments, json, allow_unexported)
        }
    }
}

/// `slug test`: finds the tests and runs them as one program. Running it
/// grants `describe.unexported`, so that tests need not be exported. Exits
/// with 2 when the run cannot start.
fn test_command(arguments: &[String], json: bool) -> ExitCode {
    let cannot = |message: String| {
        eprint_startup_error("usage", "test", message, json);
        ExitCode::from(2)
    };
    let slug_home = slug::slug_home();
    let library = default_library_root(slug_home.as_deref());
    let plan = match slug::testing::plan(arguments, library.as_deref()) {
        Ok(plan) => plan,
        Err(message) => return cannot(message),
    };
    // The check before a `--watch` restart: a test run reports what does not
    // compile itself, and a project with no tests yet must get to say so.
    if CHECK_ONLY.load(Ordering::Relaxed) {
        return ExitCode::SUCCESS;
    }
    let documented = match slug::testing::documented(arguments) {
        Ok(documented) => documented,
        Err(message) => return cannot(message),
    };
    // A project may have nothing to test but its pages.
    let pages_only = documented
        .snippets
        .iter()
        .any(|snippet| snippet.block.action != slug::snippets::Action::Ignore);
    let (layout, path, source, installed) = match plan {
        slug::testing::Plan::Run {
            layout,
            path,
            source,
            installed,
        } => (layout, path, source, installed),
        slug::testing::Plan::Empty(message) => {
            if !pages_only {
                println!("{message}");
                return ExitCode::from(1);
            }
            return match check_snippets(&documented, library.as_deref(), json) {
                Ok(true) => ExitCode::SUCCESS,
                Ok(false) => ExitCode::from(1),
                Err(message) => cannot(message),
            };
        }
    };
    if check_project(&layout, json).is_err() {
        return ExitCode::from(2);
    }
    // A clutch run has no project whose dependency a fork could replace.
    if layout.project().is_none()
        && let Some(fork) = slug::deps::forks().first()
    {
        return cannot(format!(
            "--fork {} applies when testing a project, not a clutch",
            fork.name
        ));
    }
    let entry_module = "slug-test";
    let (vm, loader) = match build_default_host_vm(&layout, slug_home.as_deref(), &[], entry_module)
    {
        Ok(host) => host,
        Err(error) => return cannot(error.to_string()),
    };
    if let Err(message) = runner_modules(&loader, layout.project().is_some()) {
        return cannot(message);
    }
    for slug::testing::Installed {
        clutch,
        module,
        directory,
    } in installed
    {
        // Modules are described by name, so a copy installed elsewhere would
        // be the one tested.
        match loader.resolve_module(&module) {
            Ok(source)
                if fs::canonicalize(source.key.as_str())
                    .is_ok_and(|path| path.starts_with(&directory)) => {}
            Ok(source) => {
                return cannot(format!(
                    "clutch `{clutch}` at {} is not the installed one: `{module}` is {}",
                    directory.display(),
                    source.key.as_str()
                ));
            }
            Err(error) => return cannot(format!("clutch `{clutch}` is not installed: {error}")),
        }
    }
    let tests = execute(
        vm,
        &loader,
        &path.to_string_lossy(),
        &source,
        entry_module,
        json,
        true,
    );
    if documented.snippets.is_empty() {
        return tests;
    }
    match check_snippets(&documented, library.as_deref(), json) {
        Ok(true) => tests,
        Ok(false) => ExitCode::from(1),
        Err(message) => cannot(message),
    }
}

/// Checks that the modules the test runner imports from `slug-core` are there,
/// which is clearer than the runner failing to compile without them.
fn runner_modules(loader: &DesktopLoader, project: bool) -> Result<(), String> {
    for module in ["slug.test", "slug.std", "slug.string"] {
        match loader.resolve_module(module) {
            Ok(_) => {}
            Err(slug_loader::ModuleLoadError::NotFound { .. }) => {
                let remedy = if project {
                    "which this project does not depend on: add it with `slug add slug-core`"
                } else {
                    "which is not installed"
                };
                return Err(format!(
                    "`slug test` runs tests with `{module}` from slug-core, {remedy}"
                ));
            }
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(())
}

/// Does the Markdown blocks of a test run, each in a child of its own.
fn check_snippets(
    documented: &slug::testing::Documented,
    library: Option<&Path>,
    json: bool,
) -> Result<bool, String> {
    let absolute = |path: &Path| std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut options = slug::deps::forks()
        .iter()
        .map(|fork| format!("--fork={}={}", fork.name, fork.path.display()))
        .collect::<Vec<_>>();
    if json {
        options.push("--diagnostic-format=json".into());
    }
    let runner = slug::snippets::Runner {
        program: env::current_exe().map_err(|error| format!("cannot find slug: {error}"))?,
        options,
        home: env::var_os("SLUG_HOME")
            .filter(|home| !home.is_empty())
            .map(|home| absolute(Path::new(&home))),
        library: library.map(absolute),
        check: CHECK_OPTION,
        limit: slug::snippets::LIMIT,
    };
    // What the tests printed goes before what this does.
    io::stdout().flush().ok();
    slug::snippets::check(&documented.snippets, &runner, documented.verbose)
}

/// The child of `slug test` that runs or compiles one Markdown block. The
/// block imports as a file beside its page would.
fn snippet_command(arguments: &[String], json: bool) -> ExitCode {
    let cannot = |message: String| {
        eprint_startup_error("host", "snippet", message, json);
        ExitCode::from(slug::snippets::CANNOT_EXIT)
    };
    let [kind, directory, page, source, seconds] = arguments else {
        return cannot(format!("{} is for `slug test`", slug::snippets::OPTION));
    };
    let Ok(seconds) = seconds.parse() else {
        return cannot(format!("not a number of seconds: {seconds}"));
    };
    // A block that never ends must not outlive a `slug test` that was killed.
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(seconds));
        std::process::exit(124);
    });
    let source = match fs::read_to_string(source) {
        Ok(source) => source,
        Err(error) => return cannot(format!("cannot read the block: {error}")),
    };
    let layout = match kind.as_str() {
        "clutch" => ProgramLayout::module_root(directory),
        _ => ProgramLayout::discover(Path::new(directory)),
    };
    if check_project(&layout, json).is_err() {
        return ExitCode::from(slug::snippets::CANNOT_EXIT);
    }
    let slug_home = slug::slug_home();
    let entry_module = "snippet";
    match build_default_host_vm(&layout, slug_home.as_deref(), &[], entry_module) {
        Ok((vm, loader)) => execute(vm, &loader, page, &source, entry_module, json, false),
        Err(error) => cannot(error.to_string()),
    }
}

/// Runs `compile source output`, checking its arguments.
fn compile_command(remaining: &mut impl Iterator<Item = String>, json: bool) -> ExitCode {
    let Some(source_path) = remaining.next() else {
        eprint_startup_error(
            "usage",
            "compile",
            "compile requires a source path and output path".into(),
            json,
        );
        return ExitCode::from(1);
    };
    let Some(output_path) = remaining.next() else {
        eprint_startup_error(
            "usage",
            "compile",
            "compile requires a source path and output path".into(),
            json,
        );
        return ExitCode::from(1);
    };
    if remaining.next().is_some() {
        eprint_startup_error(
            "usage",
            "compile",
            "compile accepts only a source path and output path".into(),
            json,
        );
        return ExitCode::from(1);
    }
    compile(&source_path, &output_path, json)
}

/// `slug stage directory...`: builds the native library of each named clutch
/// directory or project for this platform.
fn stage_command(directories: &[String], json: bool) -> ExitCode {
    let fail = |kind, message: String| {
        eprint_startup_error(kind, "stage", message, json);
        ExitCode::from(1)
    };
    if directories.is_empty() {
        return fail(
            "usage",
            "stage requires one or more clutch directories or projects".into(),
        );
    }
    let platform = match slug_desktop_loader::clutch::current_platform() {
        Ok(platform) => platform,
        Err(message) => return fail("artifact", message),
    };
    for directory in directories {
        let path = Path::new(directory);
        let clutch = directory.trim_end_matches(['/', '\\']).ends_with(".clutch")
            || path.join(slug_desktop_loader::PROJECT_FILE).is_file();
        if !clutch || !path.is_dir() {
            return fail(
                "usage",
                format!("{directory} is not a clutch directory or a project"),
            );
        }
        if let Err(error) = slug_desktop_loader::check_root_requires_slug(path) {
            return fail("artifact", format!("{directory}: {error}"));
        }
        match slug_native_manifest::stage(path, platform) {
            Ok(library) => {
                for warning in slug_native_manifest::warnings(path).unwrap_or_default() {
                    eprintln!("slug: warning: {directory}: {warning}");
                }
                println!("staged {}", library.display());
            }
            Err(error) => return fail("artifact", format!("{directory}: {error}")),
        }
    }
    ExitCode::SUCCESS
}

/// Runs `init`, `add`, `remove`, `deps`, or `repo`, and prints what it returns.
fn dependency_command(command: &str, arguments: &[String], json: bool) -> ExitCode {
    let arguments = arguments.iter().map(String::as_str).collect::<Vec<_>>();
    let result = match (command, arguments.as_slice()) {
        ("init", []) => slug::init::init(None),
        ("init", ["--sync"]) => slug::init::sync(),
        ("init", [directory]) if !directory.starts_with('-') => slug::init::init(Some(directory)),
        ("add", sources @ [_, ..]) => slug::deps::add_each(sources),
        ("remove", [label]) => slug::deps::remove(label),
        ("deps", ["tree"]) => slug::deps::deps_tree(),
        ("deps", ["fetch"]) => slug::deps::deps_fetch(false),
        ("deps", ["fetch", "--all-platforms"]) => slug::deps::deps_fetch(true),
        ("repo", ["install", source]) => slug::deps::repo_install(source),
        ("repo", ["list"]) => slug::deps::repo_list(None),
        ("repo", ["find", name]) => slug::deps::repo_list(Some(name)),
        ("repo", ["purge", rest @ ..]) => {
            slug::deps::repo_purge(&rest.iter().map(|&a| a.to_owned()).collect::<Vec<_>>())
        }
        _ => {
            eprint_startup_error(
                "usage",
                command,
                format!(
                    "usage: {}",
                    match command {
                        "init" => "init [directory] | --sync",
                        "add" => "add name|archive [label] | add name|archive...",
                        "remove" => "remove label",
                        "deps" => "deps tree | fetch [--all-platforms]",
                        _ => "repo install archive | list | find name | purge --all|hash...",
                    }
                ),
                json,
            );
            return ExitCode::from(1);
        }
    };
    match result {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprint_startup_error("artifact", command, message, json);
            ExitCode::from(1)
        }
    }
}

/// Answers a command line that only asks about `slug` itself, or gives it an
/// option it does not have. `words` are those after the leading options: the
/// first is the command or the program, and all after a program are its own.
fn answer_without_running(
    executable: &str,
    words: &[String],
    run: bool,
    json: bool,
) -> Option<ExitCode> {
    let (first, rest) = words.split_first()?;
    match first.as_str() {
        "-h" | "--help" => Some(print_usage(executable)),
        "-v" | "--version" => {
            println!("slug-vm {}{}", env!("CARGO_PKG_VERSION"), build_details());
            Some(ExitCode::SUCCESS)
        }
        option if option.len() > 1 && option.starts_with('-') => {
            eprint_startup_error(
                "usage",
                "option",
                format!("unknown option {option}; `slug --help` lists them"),
                json,
            );
            Some(ExitCode::from(1))
        }
        // After `run`, the first word is a program whatever it is called.
        word => {
            let command = Command::named(word).filter(|_| !run)?;
            asks_for_help(command, rest).then(|| print_command_usage(executable, command))
        }
    }
}

/// Whether `-h` or `--help` among the words after `command` is one of its
/// options, not an option's value or a profiled program's argument.
fn asks_for_help(command: Command, words: &[String]) -> bool {
    let mut words = words.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "-h" | "--help" => return true,
            "--filter" | "--port" | "-o" | "--period-us" => {
                words.next();
            }
            word if command == Command::Profile && !word.starts_with('-') => return false,
            _ => {}
        }
    }
    false
}

fn print_command_usage(executable: &str, command: Command) -> ExitCode {
    println!("Usage:");
    for line in command.usage() {
        println!("  {executable} {line}");
    }
    ExitCode::SUCCESS
}

/// Prints the command-line usage.
fn print_usage(executable: &str) -> ExitCode {
    let build = if cfg!(feature = "concurrency") {
        "full build"
    } else {
        "slim build"
    };
    println!(
        "slug-vm {} ({build})\n\nUsage:\n  {executable} [--diagnostic-format=json] [--allow-unexported] program.slug [arguments...]\n  {executable} [--diagnostic-format=json] [--allow-unexported] app.clutch[:program] [arguments...]\n  {executable} [--diagnostic-format=json] [--allow-unexported] project-directory[:program] [arguments...]\n  {executable} [--diagnostic-format=json] [--allow-unexported] program.cslug [arguments...]\n  {executable} run [options] any-of-the-above [arguments...]\n  {executable} [run] --watch [options] any-of-the-above [arguments...]\n  {executable} run [options] https://host/app.clutch[:program][#sha256=hash] [arguments...]",
        env!("CARGO_PKG_VERSION"),
    );
    for line in Command::ALL.into_iter().flat_map(Command::usage) {
        println!("  {executable} {line}");
    }
    println!(
        "  {executable} command -h|--help\n  {executable} -h|--help\n  {executable} -v|--version"
    );
    println!(
        "\nSupports the Slug core: bindings, functions, blocks, conditionals, match, return, throw, defer, recur, collections, arithmetic and logic, calls, print, println, and len. Compiled .cslug artifacts are closed programs and run without source resolution."
    );
    ExitCode::SUCCESS
}

/// Whether `path` is a compiled artifact: named `.cslug`, or a file under any
/// name that starts with an artifact's header.
fn is_artifact(path: &str) -> bool {
    if Path::new(path)
        .extension()
        .is_some_and(|ext| ext == "cslug")
    {
        return true;
    }
    // Only a regular file: reading a pipe would take its source away.
    if !fs::metadata(path).is_ok_and(|metadata| metadata.is_file()) {
        return false;
    }
    let mut header = [0; 8];
    fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut header))
        .is_ok_and(|()| header.starts_with(b"CSLG") && header[4..].contains(&0))
}

/// Runs the entry program `path` names: a clutch's program, a project's
/// program, or a source file.
fn run_entry(
    path: &str,
    program_arguments: &[String],
    json: bool,
    allow_unexported: bool,
) -> ExitCode {
    if let Some((clutch, program)) = clutch_target(path) {
        return run_clutch(
            clutch,
            clutch,
            program,
            program_arguments,
            json,
            allow_unexported,
        );
    }
    if let Some((project, program)) = project_target(path) {
        return run_project(project, program, program_arguments, json, allow_unexported);
    }
    if let Some(fork) = slug::deps::forks().first() {
        eprint_startup_error(
            "usage",
            "fork",
            format!(
                "--fork {} applies to a project or a clutch, and {path} is neither",
                fork.name
            ),
            json,
        );
        return ExitCode::from(1);
    }
    if is_artifact(path) {
        return run_artifact(path, program_arguments, json);
    }
    run(path, None, program_arguments, json, allow_unexported)
}

/// Reads an entry source and builds the desktop loader that resolves its imports.
/// The release build's commit and CI build number, as ` (a1b2c3d, build 57)`;
/// empty for builds made outside the release workflow.
fn build_details() -> String {
    let commit = option_env!("SLUG_BUILD_COMMIT").filter(|commit| !commit.is_empty());
    let number = option_env!("SLUG_BUILD_NUMBER").filter(|number| !number.is_empty());
    match (commit, number) {
        (Some(commit), Some(number)) => {
            format!(" ({}, build {number})", &commit[..commit.len().min(7)])
        }
        (Some(commit), None) => format!(" ({})", &commit[..commit.len().min(7)]),
        (None, Some(number)) => format!(" (build {number})"),
        (None, None) => String::new(),
    }
}

fn load_entry_source(path: &str, json: bool) -> Result<(String, String, DesktopLoader), ExitCode> {
    let configured_source_root = env::var_os("SLUG_FIXTURE_MODULE_ROOT").map(PathBuf::from);
    let slug_home = slug::slug_home();
    let library_root = default_library_root(slug_home.as_deref());
    let (resolved_path, source) = match DesktopLoader::load_entry(
        path,
        configured_source_root.as_deref(),
        library_root.as_deref(),
    ) {
        Ok(source) => source,
        Err((path, error)) => {
            eprint_startup_error(
                "io",
                "entry_read",
                format!("cannot read {}: {error}", path.display()),
                json,
            );
            return Err(ExitCode::from(1));
        }
    };
    let layout = configured_source_root.map_or_else(
        || entry_layout(&resolved_path, path),
        ProgramLayout::module_root,
    );
    check_project(&layout, json)?;
    let entry_module = resolved_path
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let (_, loader) = match build_default_host_vm(&layout, slug_home.as_deref(), &[], entry_module)
    {
        Ok(host) => host,
        Err(error) => {
            eprint_startup_error("host", "clutch", error.to_string(), json);
            return Err(ExitCode::from(1));
        }
    };
    Ok((resolved_path.to_string_lossy().into_owned(), source, loader))
}

/// The layout of an entry program requested as `requested` and read from
/// `resolved`. An entry found through the library fallback is in no project,
/// so the library's `slug.toml` never marks one.
fn entry_layout(resolved: &Path, requested: &str) -> ProgramLayout {
    let directory = program_directory(resolved);
    if resolved == Path::new(requested) {
        ProgramLayout::discover(directory)
    } else {
        ProgramLayout::module_root(directory)
    }
}

/// The directory holding a program file. A bare file name's parent is the
/// empty path, which names no directory, so it means the current directory.
fn program_directory(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn compile(path: &str, output_path: &str, json: bool) -> ExitCode {
    let (resolved_path, source, loader) = match load_entry_source(path, json) {
        Ok(entry) => entry,
        Err(code) => return code,
    };
    let artifact = match loader.compile_artifact(&resolved_path, &source) {
        Ok(artifact) => artifact,
        Err(error) => {
            eprint_startup_error("artifact", "compile", error.to_string(), json);
            return ExitCode::from(1);
        }
    };
    let bytes = match slug_vm::cslug::encode(&artifact) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprint_startup_error("artifact", "encode", error.to_string(), json);
            return ExitCode::from(1);
        }
    };
    if let Err(error) = fs::write(output_path, bytes) {
        eprint_startup_error(
            "io",
            "artifact_write",
            format!("cannot write {output_path}: {error}"),
            json,
        );
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}

fn report(path: &str, json: bool) -> ExitCode {
    let report = if Path::new(path)
        .extension()
        .is_some_and(|extension| extension == "cslug")
    {
        let bytes = match read_artifact(path) {
            Ok(bytes) => bytes,
            Err(error) => {
                eprint_startup_error(
                    "io",
                    "artifact_read",
                    format!("cannot read {path}: {error}"),
                    json,
                );
                return ExitCode::from(1);
            }
        };
        match slug_vm::cslug::decode(&bytes, slug_vm::cslug::Limits::default()) {
            Ok(artifact) => slug_frontend::capability_report(&artifact),
            Err(error) => {
                eprint_startup_error("artifact", "decode", error.to_string(), json);
                return ExitCode::from(1);
            }
        }
    } else {
        let (resolved_path, source, loader) = match load_entry_source(path, json) {
            Ok(entry) => entry,
            Err(code) => return code,
        };
        match loader.capability_report(&resolved_path, &source) {
            Ok(report) => report,
            Err(error) => {
                eprint_startup_error("artifact", "compile", error.to_string(), json);
                return ExitCode::from(1);
            }
        }
    };
    // Name the entry as given, not by its resolved absolute path, so reports
    // of the same program agree across machines.
    let mut report = report;
    report.entry = path.into();
    report.modules[0].name = path.into();
    println!(
        "{}",
        serde_json::to_string_pretty(&capability_report_json(&report))
            .expect("report JSON is serializable")
    );
    ExitCode::SUCCESS
}

/// The bytes of the artifact at `path`: a regular file, as a pipe or a
/// device may never end, and no longer than the decoder takes.
fn read_artifact(path: &str) -> io::Result<Vec<u8>> {
    let refused = |message: String| io::Error::new(io::ErrorKind::InvalidInput, message);
    if !fs::metadata(path)?.is_file() {
        return Err(refused("not a regular file".into()));
    }
    let limit = slug_vm::cslug::Limits::default().artifact_bytes as u64;
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(refused(format!("larger than {limit} bytes")));
    }
    Ok(bytes)
}

fn run_artifact(path: &str, program_arguments: &[String], json: bool) -> ExitCode {
    let bytes = match read_artifact(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprint_startup_error(
                "io",
                "artifact_read",
                format!("cannot read {path}: {error}"),
                json,
            );
            return ExitCode::from(1);
        }
    };
    let artifact = match slug_vm::cslug::decode(&bytes, slug_vm::cslug::Limits::default()) {
        Ok(artifact) => artifact,
        Err(error) => {
            eprint_startup_error("artifact", "decode", error.to_string(), json);
            return ExitCode::from(1);
        }
    };
    let artifact_path = Path::new(path);
    let layout = ProgramLayout::discover(program_directory(artifact_path));
    if let Err(code) = check_project(&layout, json) {
        return code;
    }
    let entry_module = artifact_path
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let slug_home = slug::slug_home();
    // The artifact carries no native code: its foreign bindings come from
    // the installed clutches, which stay active while `loader` lives, so it
    // is declared before the host that calls them.
    let loader = match build_default_host_vm(
        &layout,
        slug_home.as_deref(),
        program_arguments,
        entry_module,
    ) {
        Ok((_, loader)) => loader,
        Err(error) => {
            eprint_startup_error("host", "clutch", error.to_string(), json);
            return ExitCode::from(1);
        }
    };
    let foreign = match loader.artifact_foreign_functions(&artifact) {
        Ok(functions) => functions,
        Err(error) => {
            eprint_startup_error("host", "clutch", error.to_string(), json);
            return ExitCode::from(1);
        }
    };
    let configuration = slug::Configuration::load(
        layout.configuration_root(),
        slug_home.as_deref(),
        env::vars(),
        program_arguments,
        entry_module,
    );
    let host = match ArtifactHost::new(artifact, slug_vm::Shared::new(configuration)) {
        Ok(host) => host,
        Err(error) => {
            eprint_startup_error("artifact", "load", error.to_string(), json);
            return ExitCode::from(1);
        }
    };
    for function in forkable_builtin_functions() {
        if let Err(error) = host.register_builtin(function) {
            eprint_startup_error("host", "builtin", error.to_string(), json);
            return ExitCode::from(1);
        }
    }
    if let Err(error) = host.register_foreign_batch(foreign) {
        eprint_startup_error("host", "clutch", error.to_string(), json);
        return ExitCode::from(1);
    }
    match host.run() {
        Ok(result) => exit_status(host.has_entrypoint(), &result, json),
        Err(error) => {
            eprint_runtime_error(&error, path, "", json);
            ExitCode::from(1)
        }
    }
}

/// Runs the source program at `path`, as module `entry_module`, or as the
/// module its file name names.
fn run(
    path: &str,
    entry_module: Option<&str>,
    program_arguments: &[String],
    json: bool,
    allow_unexported: bool,
) -> ExitCode {
    let configured_source_root = env::var_os("SLUG_FIXTURE_MODULE_ROOT").map(PathBuf::from);
    let slug_home = slug::slug_home();
    let library_root = default_library_root(slug_home.as_deref());
    let (resolved_path, source) = match DesktopLoader::load_entry(
        path,
        configured_source_root.as_deref(),
        library_root.as_deref(),
    ) {
        Ok(source) => source,
        Err((path, error)) => {
            eprint_startup_error(
                "io",
                "entry_read",
                format!("cannot read {}: {error}", path.display()),
                json,
            );
            return ExitCode::from(1);
        }
    };
    let layout = configured_source_root.map_or_else(
        || entry_layout(&resolved_path, path),
        ProgramLayout::module_root,
    );
    if let Err(code) = check_project(&layout, json) {
        return code;
    }
    let entry_module = entry_module.unwrap_or_else(|| {
        resolved_path
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
    });
    let (vm, loader) = match build_default_host_vm(
        &layout,
        slug_home.as_deref(),
        program_arguments,
        entry_module,
    ) {
        Ok(host) => host,
        Err(error) => {
            eprint_startup_error("host", "clutch", error.to_string(), json);
            return ExitCode::from(1);
        }
    };
    execute(
        vm,
        &loader,
        &resolved_path.to_string_lossy(),
        &source,
        entry_module,
        json,
        allow_unexported,
    )
}

/// Checks the `project.toml` of the layout's project, if it is in one: its
/// keys, and that this Slug meets its `requires-slug`.
fn check_project(layout: &ProgramLayout, json: bool) -> Result<(), ExitCode> {
    match layout
        .project()
        .map(slug_desktop_loader::read_project_identity)
    {
        Some(Err(message)) => {
            eprint_startup_error("host", "project", message, json);
            Err(ExitCode::from(1))
        }
        _ => Ok(()),
    }
}

/// The project directory an entry argument names, `path` or
/// `path:program`, with the program when it names one; `None` when the
/// argument names no directory.
fn project_target(argument: &str) -> Option<(&str, Option<&str>)> {
    if Path::new(argument).is_dir() {
        return Some((argument, None));
    }
    let (path, program) = argument.rsplit_once(':')?;
    (!path.is_empty() && Path::new(path).is_dir()).then_some((path, Some(program)))
}

/// Runs `program`, or the default program, of the project whose root is
/// `path`, from its source under `src/`.
fn run_project(
    path: &str,
    program: Option<&str>,
    program_arguments: &[String],
    json: bool,
    allow_unexported: bool,
) -> ExitCode {
    let root = Path::new(path);
    if !root.join(slug::PROJECT_MARKER).is_file() {
        eprint_startup_error(
            "usage",
            "run",
            format!(
                "{path} is a directory but not a project: a project's root holds {}",
                slug::PROJECT_MARKER
            ),
            json,
        );
        return ExitCode::from(1);
    }
    let info = match slug_desktop_loader::read_project_info(root) {
        Ok(info) => info,
        Err(message) => {
            eprint_startup_error("host", "project", message, json);
            return ExitCode::from(1);
        }
    };
    let module = match choose_program(
        path,
        &info.programs,
        info.default_program.as_deref(),
        program,
        "its project.toml lists none in [programs], and it has no src/main.slug",
    ) {
        Ok(module) => module,
        Err(message) => {
            eprint_startup_error("usage", "run", message, json);
            return ExitCode::from(1);
        }
    };
    let source = root
        .join("src")
        .join(format!("{}.slug", module.replace('.', "/")));
    run(
        &source.to_string_lossy(),
        Some(module),
        program_arguments,
        json,
        allow_unexported,
    )
}

/// The module of `program`, or of the default program, among `programs` of
/// the clutch or project at `path`; `none` says why it has none.
fn choose_program<'a>(
    path: &str,
    programs: &'a std::collections::BTreeMap<String, String>,
    default_program: Option<&'a str>,
    program: Option<&'a str>,
    none: &str,
) -> Result<&'a str, String> {
    let listed = || {
        programs
            .keys()
            .map(|name| format!("`{name}`"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    if programs.is_empty() {
        return Err(format!("{path} has no programs to run: {none}"));
    }
    let Some(name) = program.or(default_program) else {
        return Err(format!(
            "{path} has several programs and no default-program; name one, as {path}:<program>: {}",
            listed()
        ));
    };
    programs.get(name).map(String::as_str).ok_or_else(|| {
        format!(
            "{path} has no program `{name}`; its programs are {}",
            listed()
        )
    })
}

/// The clutch an entry argument names, `path` or `path:program`, with the
/// program when it names one; `None` when the argument is not a clutch.
fn clutch_target(argument: &str) -> Option<(&str, Option<&str>)> {
    let is_clutch = |path: &str| path.trim_end_matches(['/', '\\']).ends_with(".clutch");
    if is_clutch(argument) {
        return Some((argument, None));
    }
    let (path, program) = argument.rsplit_once(':')?;
    is_clutch(path).then_some((path, Some(program)))
}

/// Runs `program`, or the default program, of the clutch directory or
/// archive at `path`, which messages about its programs call `shown`.
fn run_clutch(
    path: &str,
    shown: &str,
    program: Option<&str>,
    program_arguments: &[String],
    json: bool,
    allow_unexported: bool,
) -> ExitCode {
    let info = match slug_desktop_loader::read_clutch_info(Path::new(path)) {
        Ok(info) => info,
        Err(message) => {
            eprint_startup_error("host", "clutch", message, json);
            return ExitCode::from(1);
        }
    };
    let module = match choose_program(
        shown,
        &info.programs,
        info.default_program.as_deref(),
        program,
        "its clutch.toml lists none in [programs]",
    ) {
        Ok(module) => module,
        Err(message) => {
            eprint_startup_error("usage", "run", message, json);
            return ExitCode::from(1);
        }
    };
    let slug_home = slug::slug_home();
    let (vm, loader) = match slug::build_clutch_host_vm(
        Path::new(path),
        &info,
        slug_home.as_deref(),
        program_arguments,
        module,
    ) {
        Ok(host) => host,
        Err(error) => {
            eprint_startup_error("host", "clutch", error.to_string(), json);
            return ExitCode::from(1);
        }
    };
    let source = match loader.resolve_module(module) {
        Ok(source) => source,
        Err(error) => {
            eprint_startup_error("io", "entry_read", error.to_string(), json);
            return ExitCode::from(1);
        }
    };
    execute(
        vm,
        &loader,
        source.key.as_str(),
        &source.text,
        module,
        json,
        allow_unexported,
    )
}

/// Packs the clutch directory at `directory` as an archive in `output`, or
/// the working directory, checks the archive by compiling each of its
/// modules from it, and prints its path.
fn pack(directory: &str, output: Option<&str>, json: bool) -> ExitCode {
    let packed = match slug_desktop_loader::pack_clutch(Path::new(directory)) {
        Ok(packed) => packed,
        Err(message) => {
            eprint_startup_error(
                "artifact",
                "pack",
                format!("cannot pack {directory}: {message}"),
                json,
            );
            return ExitCode::from(1);
        }
    };
    if let Some(url) = relative_pin(&packed.info) {
        eprint_startup_error(
            "artifact",
            "pack",
            format!(
                "cannot pack {directory}: the dependency at `{url}` is pinned by a relative \
                 path, and an archive is used from anywhere; pin it by a URL or an absolute path"
            ),
            json,
        );
        return ExitCode::from(1);
    }
    // Made only now, so that a pack that fails leaves nothing behind.
    let output = Path::new(output.unwrap_or("."));
    let path = output.join(&packed.file_name);
    if let Err(error) = fs::create_dir_all(output).and_then(|()| fs::write(&path, &packed.bytes)) {
        eprint_startup_error(
            "io",
            "pack",
            format!("cannot write {}: {error}", path.display()),
            json,
        );
        return ExitCode::from(1);
    }
    if let Err(mut message) = check_packed(&path, &packed.info) {
        // The installed clutches a checkout runs with are not in the check.
        if message.contains("was not found") {
            let manifest = if Path::new(directory)
                .join(slug_desktop_loader::PROJECT_FILE)
                .is_file()
            {
                slug_desktop_loader::PROJECT_FILE
            } else {
                "clutch.toml"
            };
            message = format!(
                "{message}\n  an archive imports only what it holds and what the `[dependencies]` of {manifest} provide"
            );
        }
        let _ = fs::remove_file(&path);
        eprint_startup_error(
            "artifact",
            "pack",
            format!("cannot pack {directory}: {message}"),
            json,
        );
        return ExitCode::from(1);
    }
    #[cfg(unix)]
    if !packed.info.programs.is_empty() {
        use std::os::unix::fs::PermissionsExt;
        if let Err(error) = fs::set_permissions(&path, fs::Permissions::from_mode(0o755)) {
            eprint_startup_error(
                "io",
                "pack",
                format!("cannot make {} executable: {error}", path.display()),
                json,
            );
            return ExitCode::from(1);
        }
    }
    println!("{}", path.display());
    ExitCode::SUCCESS
}

/// An address in `info`'s pins that would mean another file elsewhere.
fn relative_pin(info: &slug_desktop_loader::ClutchInfo) -> Option<&str> {
    let linked = info.native.iter().flat_map(|native| native.linked.values());
    info.dependencies
        .values()
        .filter_map(slug_desktop_loader::clutch::Declared::pinned)
        .chain(linked)
        .map(|dependency| dependency.url.as_str())
        .find(|url| slug_desktop_loader::clutch::is_relative_path(url))
}

/// Loads the packed archive at `path` as `slug path` would, and compiles
/// each of its modules, with its static imports, from the archive.
fn check_packed(path: &Path, info: &slug_desktop_loader::ClutchInfo) -> Result<(), String> {
    let slug_home = slug::slug_home();
    let modules = slug_desktop_loader::ClutchRepository::from_clutch(path)
        .map_err(|error| error.to_string())?;
    let (_, loader) = slug::build_archive_host_vm(path, info, slug_home.as_deref())
        .map_err(|error| error.to_string())?;
    let mut names = modules
        .module_names()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if modules.has_main() {
        names.push("main".into());
    }
    names.sort();
    for name in names {
        let source = loader
            .resolve_module(&name)
            .map_err(|error| error.to_string())?;
        loader
            .compile_artifact(source.key.as_str(), &source.text)
            .map_err(|error| {
                format!("module `{name}` does not compile from the archive: {error}")
            })?;
    }
    Ok(())
}

/// Compiles the entry program `source`, read from `resolved_path`, as the
/// module `entry_module`, and runs it.
fn execute(
    mut vm: Vm,
    loader: &DesktopLoader,
    resolved_path: &str,
    source: &str,
    entry_module: &str,
    json: bool,
    allow_unexported: bool,
) -> ExitCode {
    if allow_unexported {
        loader.grant(slug_vm::DESCRIBE_UNEXPORTED);
    }
    let mut program = match loader.compile_source(resolved_path, source) {
        Ok(program) => program,
        Err(error) => {
            eprint_source_error(&error, resolved_path, source, json);
            return ExitCode::from(1);
        }
    };
    if CHECK_ONLY.load(Ordering::Relaxed) {
        // As an artifact compiles it: with every module it imports by name,
        // which a run only reaches as it goes.
        return match loader.compile_artifact(resolved_path, source) {
            Ok(_) => ExitCode::SUCCESS,
            Err(error) => {
                eprint_startup_error("source", "compile", error.to_string(), json);
                ExitCode::from(1)
            }
        };
    }
    program.set_module_name(entry_module);
    register_native_modules(&mut vm);
    #[cfg(feature = "threads")]
    let profile = profile_request();
    #[cfg(feature = "threads")]
    if let Some(request) = &profile {
        let mut config = slug_vm::ProfileConfig::default();
        if let Some(period) = request.period {
            config.period = period;
        }
        vm.enable_profile(config);
        // The summary says what the tier did.
        #[cfg(feature = "native")]
        slug_native_tier::count_statistics();
    }
    #[cfg(feature = "threads")]
    let signalled = profile
        .clone()
        .zip(vm.profile_snapshot())
        .map(|(request, snapshot)| write_profile_on_signal(request, snapshot));
    let outcome = vm.run_program(&program);
    // Counting builds report the VM's internal counters, documented in
    // docs/reference/profiling.md.
    #[cfg(feature = "metrics")]
    if std::env::var_os("SLUG_DUMP_METRICS").is_some() {
        eprintln!("{:#?}", vm.metrics());
    }
    #[cfg(feature = "threads")]
    if let Some(done) = signalled {
        done.store(true, Ordering::Release);
    }
    #[cfg(feature = "threads")]
    if let (Some(request), Some(report)) = (profile, vm.take_profile()) {
        write_profile(&request, &report);
    }
    match outcome {
        Ok(result) => {
            for warning in loader.take_warnings() {
                eprintln!("slug: warning: {warning}");
            }
            exit_status(program.has_entrypoint(), &result, json)
        }
        Err(error) => {
            eprint_runtime_error(&error, resolved_path, source, json);
            ExitCode::from(1)
        }
    }
}

/// Without threads there is no timer, and so no profiler.
#[cfg(not(feature = "threads"))]
fn profile_command(
    _remaining: &mut std::iter::Peekable<std::vec::IntoIter<String>>,
    json: bool,
    _allow_unexported: bool,
) -> ExitCode {
    eprint_startup_error(
        "usage",
        "profile",
        "this build has no profiler: it needs threads".into(),
        json,
    );
    ExitCode::from(1)
}

/// What a run is asked to write of its profile.
#[cfg(feature = "threads")]
#[derive(Default, Clone)]
struct ProfileRequest {
    /// Folded stacks, for flame-graph tools (`SLUG_PROFILE`).
    folded: Option<std::ffi::OsString>,
    /// A pprof file (`slug profile`).
    pprof: Option<std::ffi::OsString>,
    /// Whether to print the short summary to standard error.
    summary: bool,
    period: Option<std::time::Duration>,
}

/// Set by `slug profile`, before the program is run.
#[cfg(feature = "threads")]
static PROFILE_COMMAND: std::sync::OnceLock<ProfileRequest> = std::sync::OnceLock::new();

/// The profile a run is asked for: by `slug profile`, else by the
/// `SLUG_PROFILE` environment variable.
#[cfg(feature = "threads")]
fn profile_request() -> Option<ProfileRequest> {
    if let Some(command) = PROFILE_COMMAND.get() {
        return Some(ProfileRequest {
            folded: command.folded.clone(),
            pprof: command.pprof.clone(),
            summary: command.summary,
            period: command.period,
        });
    }
    let folded = std::env::var_os("SLUG_PROFILE")?;
    Some(ProfileRequest {
        folded: Some(folded),
        pprof: None,
        summary: false,
        period: std::env::var("SLUG_PROFILE_PERIOD_US")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|micros| *micros > 0)
            .map(std::time::Duration::from_micros),
    })
}

/// Writes the profile when the process is signalled to stop, as a server is,
/// and then ends it as the signal would have: the program is not asked to
/// stop, so what it does when it is killed is unchanged. Not available where
/// there are no signals. The returned flag is set when the run has ended and
/// wrote its own.
#[cfg(feature = "threads")]
fn write_profile_on_signal(
    request: ProfileRequest,
    snapshot: slug_vm::ProfileSnapshot,
) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    watch::signals::listen();
    let finished = done.clone();
    std::thread::spawn(move || {
        while !finished.load(Ordering::Acquire) {
            if let Some(number) = watch::signals::received() {
                write_profile(&request, &snapshot.report());
                watch::signals::die_by(number);
                // Where nothing can end it, the run is left to.
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    });
    done
}

/// Writes the files a profile was asked for, and prints its summary.
#[cfg(feature = "threads")]
fn write_profile(request: &ProfileRequest, report: &slug_vm::ProfileReport) {
    let write = |path: &std::ffi::OsStr, bytes: Vec<u8>| {
        if let Err(error) = std::fs::write(path, bytes) {
            eprintln!(
                "slug: cannot write the profile {}: {error}",
                path.to_string_lossy()
            );
        }
    };
    if let Some(path) = &request.folded {
        write(path, slug::profile::folded(report).into_bytes());
    }
    if let Some(path) = &request.pprof {
        write(path, slug::profile::pprof(report));
    }
    if request.summary {
        eprint!(
            "{}",
            slug::profile::summary_with_native(report, native_facts().as_ref())
        );
        if let Some(path) = &request.pprof {
            eprintln!("wrote {}", path.to_string_lossy());
        }
    }
}

/// What the native tier did, for a profile's summary, if there is a tier.
#[cfg(all(feature = "threads", feature = "native"))]
fn native_facts() -> Option<slug::profile::NativeFacts> {
    let statistics = slug_native_tier::statistics()?;
    Some(slug::profile::NativeFacts {
        hot: statistics.hot,
        compiled: statistics.compiled,
        entries: statistics.entries,
        left_early: statistics.left_early,
        uncompiled_calls: statistics.uncompiled_calls,
        interpreted: statistics
            .interpreted
            .into_iter()
            .map(|function| slug::profile::InterpretedFunction {
                module: function.module,
                function: function.function,
                reason: function.reason,
            })
            .collect(),
    })
}

#[cfg(all(feature = "threads", not(feature = "native")))]
fn native_facts() -> Option<slug::profile::NativeFacts> {
    None
}

/// `slug profile [-o file] [--period-us n] program [arguments...]`: runs
/// the program as `slug` would, and writes where its time went: a pprof file
/// and a short summary on standard error.
#[cfg(feature = "threads")]
fn profile_command(
    remaining: &mut std::iter::Peekable<std::vec::IntoIter<String>>,
    json: bool,
    allow_unexported: bool,
) -> ExitCode {
    let fail = |message: String| {
        eprint_startup_error("usage", "profile", message, json);
        ExitCode::from(1)
    };
    let mut request = ProfileRequest {
        pprof: Some("profile.pprof".into()),
        summary: true,
        ..ProfileRequest::default()
    };
    while let Some(option) = remaining.peek().cloned() {
        match option.as_str() {
            "-o" | "--output" => {
                remaining.next();
                let Some(path) = remaining.next() else {
                    return fail(format!("{option} requires a file"));
                };
                request.pprof = Some(path.into());
            }
            "--period-us" => {
                remaining.next();
                let Some(micros) = remaining
                    .next()
                    .and_then(|value| value.parse::<u64>().ok())
                    .filter(|micros| *micros > 0)
                else {
                    return fail("--period-us requires a number of microseconds".into());
                };
                request.period = Some(std::time::Duration::from_micros(micros));
            }
            _ => break,
        }
    }
    let Some(target) = remaining.next() else {
        return fail("profile requires a program to run".into());
    };
    if target.contains("://") {
        return fail("profile runs a local program: fetch it first".into());
    }
    let _ = PROFILE_COMMAND.set(request);
    run_entry(
        &target,
        &remaining.collect::<Vec<_>>(),
        json,
        allow_unexported,
    )
}

/// The process's exit status: the number `main` returned, when it returned
/// one, and otherwise success. A number that is not an integer from 0 to 255
/// is reported and fails.
fn exit_status(entrypoint: bool, result: &Value, json: bool) -> ExitCode {
    let number = match result {
        _ if !entrypoint => return ExitCode::SUCCESS,
        Value::Int(number) => u8::try_from(*number).ok(),
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Value::Float(number) if number.fract() == 0.0 && (0.0..=255.0).contains(number) => {
            Some(*number as u8)
        }
        Value::Float(_) => None,
        _ => return ExitCode::SUCCESS,
    };
    if let Some(status) = number {
        ExitCode::from(status)
    } else {
        eprint_startup_error(
            "host",
            "exit_status",
            format!("main returned {result}; an exit status is an integer from 0 to 255"),
            json,
        );
        ExitCode::from(1)
    }
}

fn eprint_startup_error(category: &str, kind: &str, message: String, json: bool) {
    let category = match category {
        "usage" => DiagnosticCategory::Usage,
        "io" => DiagnosticCategory::Io,
        "host" => DiagnosticCategory::Host,
        _ => DiagnosticCategory::Artifact,
    };
    // A usage kind names the subcommand, so it is not a unique code.
    let code = if category == DiagnosticCategory::Usage {
        "usage"
    } else {
        kind
    };
    eprint_diagnostic(&Diagnostic::new(category, code, message), "", "", json);
}

fn eprint_source_error(error: &SourceError, input_path: &str, input: &str, json: bool) {
    eprint_diagnostic(&Diagnostic::from_source(error), input_path, input, json);
}

fn eprint_runtime_error(error: &RuntimeError, input_path: &str, input: &str, json: bool) {
    let sources = source_reader(input_path, input);
    eprint_diagnostic(
        &Diagnostic::from_runtime_in(error, &sources),
        input_path,
        input,
        json,
    );
}

/// Prints `diagnostic` as one JSON line, or as text rendering the same
/// members.
fn eprint_diagnostic(diagnostic: &Diagnostic, input_path: &str, input: &str, json: bool) {
    if json {
        eprintln!(
            "{}",
            serde_json::to_string(diagnostic).expect("diagnostic JSON is serializable")
        );
    } else {
        eprintln!(
            "{}",
            diagnostic.render_text(&source_reader(input_path, input))
        );
    }
}

/// Reads diagnostic source text by path, using the entry's text for the
/// entry so that an unsaved or since-changed file is not reread.
fn source_reader<'a>(input_path: &'a str, input: &'a str) -> impl Fn(&str) -> Option<String> + 'a {
    move |path| {
        if path == input_path {
            Some(input.to_owned())
        } else {
            fs::read_to_string(path)
                .ok()
                .or_else(|| slug_desktop_loader::read_archive_location(path))
        }
    }
}

#[cfg(test)]
mod tests {
    use slug::diagnostic::Diagnostic;
    use slug_frontend::{SourceError, SourceErrorCode, SourceErrorKind};
    use slug_vm::SourceSpan;

    use super::source_reader;

    #[test]
    fn the_cli_builtins_are_the_ones_its_contract_declares() {
        let mismatches = slug_frontend::builtin_contract_mismatches(
            "lib/slug/builtin.slug",
            slug_desktop_loader::BUILTIN_CONTRACT_SOURCE,
            &super::builtin_functions(),
        )
        .expect("the contract parses");
        assert!(mismatches.is_empty(), "{mismatches:?}");
    }

    #[test]
    fn falls_back_when_diagnostic_source_is_unavailable() {
        let error = SourceError {
            kind: SourceErrorKind::Parse,
            code: SourceErrorCode::ExpectedSyntax,
            message: "expected expression".into(),
            span: Some(SourceSpan::new("missing.slug", 4, 2)),
            range: None,
            expected: None,
            actual: None,
            corrections: None,
        };

        assert_eq!(
            Diagnostic::from_source(&error).render_text(&source_reader("input.slug", "val = 1\n")),
            "slug: parse error: expected expression\n    --> missing.slug:4:2\n  = code: expected_syntax"
        );
    }
}
