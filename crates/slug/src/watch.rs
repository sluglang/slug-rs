//! `slug --watch`: runs the program as a child process, and restarts it when
//! its sources change.
//!
//! Before a restart, a second child compiles the program without running it,
//! so that a change that does not compile leaves the running one alone. The
//! sources are polled, which works on every platform and on folders mounted
//! into containers, where change events often do not arrive.

use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, Read as _},
    path::{Path, PathBuf},
    process::{Child, Command, ExitCode, Stdio},
    thread,
    time::{Duration, Instant, SystemTime},
};

/// How often the sources are looked at, and how long they must be still
/// before a change is acted on.
const POLL: Duration = Duration::from_millis(200);
/// How long a program has to stop before it is killed.
const GRACE: Duration = Duration::from_secs(5);
/// The most directory entries one look may visit.
const MAX_ENTRIES: usize = 10_000;
/// The deepest directory looked into, which also ends a link cycle.
const MAX_DEPTH: usize = 32;

/// A place to look for sources.
#[derive(Debug, Eq, PartialEq)]
pub enum Source {
    /// A project: `src/`, `assets/`, its local clutches, and its settings.
    Project(PathBuf),
    /// A clutch directory: its manifest, modules, assets, and settings.
    Clutch(PathBuf),
    /// The folder of a script: its `.slug` files and settings.
    Script(PathBuf),
    /// The Markdown pages that `slug test` checks: a project's, or a
    /// clutch's.
    Pages { root: PathBuf, clutch: bool },
    /// One file, which need not exist.
    File(PathBuf),
    /// What a clutch directory or project builds its native code from.
    Inputs(PathBuf),
    /// A file not to watch, though another source holds it.
    Ignored(PathBuf),
}

/// Which files under a directory count.
#[derive(Clone, Copy)]
enum Matching {
    /// Slug sources, manifests, settings, and native libraries.
    Clutch,
    /// Slug sources and settings.
    Script,
    /// Markdown pages.
    Pages,
    /// Every file, as of an `assets/` folder.
    All,
}

impl Matching {
    fn takes(self, path: &Path) -> bool {
        let name = path.file_name().and_then(|name| name.to_str());
        let extension = path.extension().and_then(|extension| extension.to_str());
        match self {
            Self::All => true,
            Self::Pages => extension == Some("md"),
            Self::Script => extension == Some("slug") || name == Some("slug.toml"),
            Self::Clutch => {
                matches!(extension, Some("slug" | "so" | "dylib" | "dll"))
                    || matches!(name, Some("clutch.toml" | "project.toml" | "slug.toml"))
            }
        }
    }
}

/// What each watched file looked like.
type Snapshot = BTreeMap<PathBuf, (Option<SystemTime>, u64)>;

#[derive(Default)]
struct Scan {
    files: Snapshot,
    entries: usize,
}

impl Scan {
    fn file(&mut self, path: PathBuf) {
        if let Ok(metadata) = fs::metadata(&path)
            && metadata.is_file()
        {
            self.files
                .insert(path, (metadata.modified().ok(), metadata.len()));
        }
    }

    fn walk(&mut self, directory: &Path, matching: Matching, depth: usize) -> Result<(), String> {
        // A directory that is missing or unreadable holds nothing: it may be
        // in the middle of being replaced.
        let Ok(entries) = fs::read_dir(directory) else {
            return Ok(());
        };
        for entry in entries.filter_map(Result::ok) {
            self.entries += 1;
            if self.entries > MAX_ENTRIES {
                return Err(format!(
                    "too many files to watch: more than {MAX_ENTRIES} under {}; move the program \
                     into a folder of its own",
                    directory.display()
                ));
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') || name == "target" || name == "node_modules" {
                continue;
            }
            let path = entry.path();
            if path.is_dir() {
                if depth < MAX_DEPTH {
                    // What is under `assets/` counts whatever it is called.
                    let inside = if name == "assets" && matches!(matching, Matching::Clutch) {
                        Matching::All
                    } else {
                        matching
                    };
                    self.walk(&path, inside, depth + 1)?;
                }
            } else if matching.takes(&path) {
                self.file(path);
            }
        }
        Ok(())
    }

    fn source(&mut self, source: &Source) -> Result<(), String> {
        match source {
            Source::File(path) => self.file(path.clone()),
            Source::Pages { root, clutch } => {
                self.file(root.join("README.md"));
                self.walk(&root.join("docs"), Matching::Pages, 0)?;
                if !clutch {
                    self.walk(&root.join("website/content"), Matching::Pages, 0)?;
                }
            }
            Source::Inputs(root) => {
                for path in slug_native_manifest::inputs(root) {
                    self.file(path);
                }
            }
            Source::Ignored(_) => {}
            Source::Script(folder) => self.walk(folder, Matching::Script, 0)?,
            Source::Clutch(root) => self.walk(root, Matching::Clutch, 0)?,
            Source::Project(root) => {
                self.file(root.join("project.toml"));
                self.file(root.join("slug.toml"));
                self.walk(&root.join("src"), Matching::Clutch, 0)?;
                self.walk(&root.join("assets"), Matching::All, 0)?;
                self.walk(&root.join("native"), Matching::Clutch, 0)?;
                let clutches = fs::read_dir(root.join("clutch"));
                for entry in clutches.into_iter().flatten().filter_map(Result::ok) {
                    let path = entry.path();
                    if path.extension().is_some_and(|ext| ext == "clutch") {
                        if path.is_dir() {
                            self.walk(&path, Matching::Clutch, 0)?;
                        } else {
                            self.file(path);
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

fn scan(sources: &[Source]) -> Result<Snapshot, String> {
    let mut scan = Scan::default();
    for source in sources {
        scan.source(source)?;
    }
    for source in sources {
        if let Source::Ignored(path) = source {
            scan.files.remove(path);
        }
    }
    Ok(scan.files)
}

/// Runs slug with `arguments` as a child, restarting it when a file among
/// `sources` changes, until interrupted or terminated. `check` is the option
/// that makes a child compile the program and stop; `checking` is called before
/// each of those, to say what it will do that takes time.
pub fn supervise(
    sources: &[Source],
    arguments: &[String],
    check: &str,
    checking: &dyn Fn(),
) -> Result<ExitCode, String> {
    let program = env::current_exe().map_err(|error| format!("cannot find slug: {error}"))?;
    signals::listen();
    let mut running = None;
    let ended = watch(&program, sources, arguments, check, checking, &mut running);
    // However the watching ended, the program does not outlive it.
    if let Some(mut child) = running {
        // An interrupt from the terminal reaches the child too, and a second
        // signal would stop it before it has saved, so it is left to stop. One
        // that is still running was sent to this process alone, as `docker
        // run` and `kill` do, or is slow: it is asked before it is killed. A
        // termination, and an error here, are passed on at once.
        if signals::received() != Some(signals::INTERRUPT) || !exits_within(&mut child, GRACE) {
            signals::terminate(&mut child);
        }
        wait_or_kill(&mut child);
    }
    ended.map(|()| ExitCode::SUCCESS)
}

/// Starts and restarts the program as `running`, until a signal arrives.
fn watch(
    program: &Path,
    sources: &[Source],
    arguments: &[String],
    check: &str,
    checking: &dyn Fn(),
    running: &mut Option<Child>,
) -> Result<(), String> {
    let mut seen = scan(sources)?;
    let mut first = true;
    loop {
        // `seen` was taken before the check, so a change made during it is
        // seen after.
        checking();
        let Some((compiles, errors)) = compile_check(program, arguments, check)? else {
            return Ok(());
        };
        if compiles {
            if let Some(child) = running {
                eprintln!("slug: restarting");
                signals::terminate(child);
                wait_or_kill(child);
                *running = None;
            } else if !first {
                eprintln!("slug: starting");
            }
            // One that arrived while the old program stopped.
            if signals::received().is_some() {
                return Ok(());
            }
            *running = Some(
                Command::new(program)
                    .args(arguments)
                    .spawn()
                    .map_err(|error| format!("cannot run slug: {error}"))?,
            );
        } else {
            let _ = io::Write::write_all(&mut io::stderr(), &errors);
            if running.is_some() {
                eprintln!("slug: still running the previous version; fix the error to restart");
            } else {
                eprintln!("slug: not started; waiting for a change");
            }
        }
        first = false;

        let Some(changed) = wait_for_change(sources, &seen, running)? else {
            return Ok(());
        };
        seen = changed;
    }
}

/// Compiles the program in a child of its own: whether it compiled, and what
/// it said; `None` when a signal arrives first, which ends the child. Killing
/// it loses nothing: it only compiles, and a `--fork-native` build it stops
/// is done again next time.
fn compile_check(
    program: &Path,
    arguments: &[String],
    check: &str,
) -> Result<Option<(bool, Vec<u8>)>, String> {
    let failed = |error: io::Error| format!("cannot run slug: {error}");
    let mut child = Command::new(program)
        .arg(check)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(failed)?;
    // Read as it comes: a child with much to say would otherwise wait for a
    // reader, and never end.
    let stderr = child.stderr.take();
    let reader = thread::spawn(move || {
        let mut said = Vec::new();
        if let Some(mut stderr) = stderr {
            let _ = stderr.read_to_end(&mut said);
        }
        said
    });
    let status = loop {
        if signals::received().is_some() {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        if let Some(status) = child.try_wait().map_err(failed)? {
            break status;
        }
        thread::sleep(Duration::from_millis(20));
    };
    Ok(Some((status.success(), reader.join().unwrap_or_default())))
}

/// Waits until the sources differ from `seen` and have then been still for a
/// moment; `None` when a signal arrives first.
fn wait_for_change(
    sources: &[Source],
    seen: &Snapshot,
    running: &mut Option<Child>,
) -> Result<Option<Snapshot>, String> {
    loop {
        thread::sleep(POLL);
        if signals::received().is_some() {
            return Ok(None);
        }
        if let Some(child) = running
            && let Ok(Some(status)) = child.try_wait()
        {
            eprintln!("slug: the program ended ({status}); waiting for a change");
            *running = None;
        }
        let mut now = scan(sources)?;
        if now == *seen {
            continue;
        }
        // Files that never stop changing must not stop this from ending.
        loop {
            thread::sleep(POLL);
            if signals::received().is_some() {
                return Ok(None);
            }
            let next = scan(sources)?;
            if next == now {
                return Ok(Some(now));
            }
            now = next;
        }
    }
}

/// Whether `child` ends before `patience` runs out.
fn exits_within(child: &mut Child, patience: Duration) -> bool {
    let deadline = Instant::now() + patience;
    while matches!(child.try_wait(), Ok(None)) {
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(20));
    }
    true
}

fn wait_or_kill(child: &mut Child) {
    if exits_within(child, GRACE) {
        return;
    }
    eprintln!("slug: the program did not stop in {GRACE:?}; killing it");
    let _ = child.kill();
    let _ = child.wait();
}

/// Noticing `SIGINT` and `SIGTERM`, and sending `SIGTERM`.
#[cfg(unix)]
#[allow(unsafe_code)]
pub(crate) mod signals {
    use std::{
        process::Child,
        sync::atomic::{AtomicI32, Ordering},
    };

    pub const INTERRUPT: i32 = 2;
    pub const TERMINATE: i32 = 15;

    static RECEIVED: AtomicI32 = AtomicI32::new(0);

    /// The default action of a signal.
    #[cfg(feature = "threads")]
    const DEFAULT: usize = 0;

    unsafe extern "C" {
        fn signal(number: i32, handler: usize) -> usize;
        fn kill(process: i32, number: i32) -> i32;
        #[cfg(feature = "threads")]
        fn raise(number: i32) -> i32;
    }

    extern "C" fn note(number: i32) {
        RECEIVED.store(number, Ordering::SeqCst);
    }

    pub fn listen() {
        // SAFETY: the handler only stores to an atomic, which is allowed in
        // a signal handler.
        unsafe {
            signal(INTERRUPT, note as extern "C" fn(i32) as usize);
            signal(TERMINATE, note as extern "C" fn(i32) as usize);
        }
    }

    /// Ends this process as `number` would have, had it not been noticed.
    #[cfg(feature = "threads")]
    pub fn die_by(number: i32) {
        // SAFETY: restoring a signal's default action and raising it take no
        // pointers.
        unsafe {
            signal(number, DEFAULT);
            raise(number);
        }
    }

    /// The last of the two signals received, if either was.
    pub fn received() -> Option<i32> {
        Some(RECEIVED.load(Ordering::SeqCst)).filter(|number| *number != 0)
    }

    /// Asks `child` to stop.
    pub fn terminate(child: &mut Child) {
        if matches!(child.try_wait(), Ok(None))
            && let Ok(process) = i32::try_from(child.id())
        {
            // SAFETY: `kill` takes no pointers, and the child has not been
            // waited for, so its id is still its own.
            unsafe {
                kill(process, TERMINATE);
            }
        }
    }
}

/// Without signals, an interrupt ends this process and the child alike, and a
/// restart can only kill.
#[cfg(not(unix))]
pub(crate) mod signals {
    use std::process::Child;

    pub const INTERRUPT: i32 = 2;

    pub fn listen() {}

    #[cfg(feature = "threads")]
    pub fn die_by(_number: i32) {}

    pub fn received() -> Option<i32> {
        None
    }

    pub fn terminate(child: &mut Child) {
        let _ = child.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_sources_are_watched() {
        let root = env::temp_dir().join(format!("slug-watch-scan-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for file in [
            "project.toml",
            "slug.toml",
            "src/main.slug",
            "assets/page.html",
            "clutch/lib.clutch/clutch.toml",
            "clutch/lib.clutch/modules/a.slug",
            "clutch/lib.clutch/assets/b.txt",
            "clutch/lib.clutch/native/x/libx.so",
            "native/x/libx.so",
            "native/x/x.c",
            // Not sources: what a program writes, and what is built.
            "crawl.db",
            "dist/index.html",
            "src/notes.txt",
            "src/.main.slug.swp",
            "clutch/lib.clutch/native/x/x.c",
            "clutch/lib.clutch/target/y.slug",
        ] {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        let watched = scan(&[Source::Project(root.clone())]).unwrap();
        let mut names = watched
            .keys()
            .map(|path| {
                path.strip_prefix(&root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(
            names,
            [
                "assets/page.html",
                "clutch/lib.clutch/assets/b.txt",
                "clutch/lib.clutch/clutch.toml",
                "clutch/lib.clutch/modules/a.slug",
                "clutch/lib.clutch/native/x/libx.so",
                "native/x/libx.so",
                "project.toml",
                "slug.toml",
                "src/main.slug",
            ]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn native_code_is_watched_by_what_it_is_built_from() {
        let root = env::temp_dir().join(format!("slug-watch-native-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for file in [
            "project.toml",
            "src/main.slug",
            "native/source/x.c",
            "native/source/x.h",
            // What staging writes.
            "native/here/libx.so",
            "native/here/libx.shim.c",
        ] {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        fs::write(
            root.join("project.toml"),
            "name = \"x\"\n[native]\nprofile = \"core\"\n\
             [native.libraries]\n\"linux-x86_64\" = \"native/here/libx.so\"\n",
        )
        .unwrap();
        let sources = [
            Source::Project(root.clone()),
            Source::Inputs(root.clone()),
            Source::Ignored(root.join("native/here/libx.so")),
        ];
        let mut names = scan(&sources)
            .unwrap()
            .keys()
            .map(|path| {
                path.strip_prefix(&root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(
            names,
            [
                "native/source/x.c",
                "native/source/x.h",
                "project.toml",
                "src/main.slug",
            ]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_folder_too_large_to_watch_is_refused() {
        let root = env::temp_dir().join(format!("slug-watch-large-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        for index in 0..=MAX_ENTRIES {
            fs::write(root.join(format!("{index}.txt")), "").unwrap();
        }
        let error = scan(&[Source::Script(root.clone())]).unwrap_err();
        assert!(error.contains("too many files"), "{error}");
        fs::remove_dir_all(root).unwrap();
    }
}
