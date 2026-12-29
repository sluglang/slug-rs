//! `slug --watch`: restarting a program when its sources change.

use super::*;

use std::{
    io::{BufRead as _, BufReader, Read},
    path::{Path, PathBuf},
    process::{Child, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, channel},
    },
    thread,
    time::{Duration, Instant},
};

const PATIENCE: Duration = Duration::from_mins(1);

fn project(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("slug-cli-watch-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("src")).expect("create project");
    fs::write(root.join("project.toml"), "name = \"app\"\n").expect("write project");
    root
}

/// A watching slug, and the lines it and its program have printed.
struct Watching {
    child: Child,
    lines: Receiver<String>,
    seen: Vec<String>,
}

impl Watching {
    fn start(directory: &Path, arguments: &[&str]) -> Self {
        Self::start_with(directory, arguments, &[])
    }

    fn start_with(directory: &Path, arguments: &[&str], environment: &[(&str, &Path)]) -> Self {
        let mut child = slug()
            .envs(environment.iter().copied())
            .current_dir(directory)
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("run slug");
        let (sender, lines) = channel();
        let forward = |stream: Box<dyn Read + Send>| {
            let sender = sender.clone();
            thread::spawn(move || {
                for line in BufReader::new(stream).lines().map_while(Result::ok) {
                    let _ = sender.send(line);
                }
            });
        };
        forward(Box::new(child.stdout.take().expect("stdout")));
        forward(Box::new(child.stderr.take().expect("stderr")));
        Self {
            child,
            lines,
            seen: Vec::new(),
        }
    }

    /// Waits for a line holding `text`, and returns the lines up to it that
    /// no earlier call did.
    fn wait_for(&mut self, text: &str) -> Vec<String> {
        let deadline = Instant::now() + PATIENCE;
        let from = self.seen.len();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = self
                .lines
                .recv_timeout(left)
                .unwrap_or_else(|_| panic!("no `{text}` in {:#?}", self.seen));
            let found = line.contains(text);
            self.seen.push(line);
            if found {
                return self.seen[from..].to_vec();
            }
        }
    }

    /// Terminates it, and waits for it and its program to have gone: their
    /// output closes only then.
    fn stop(mut self) {
        terminate(&self.child);
        let deadline = Instant::now() + PATIENCE;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) => self.seen.push(line),
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(error) => panic!("still running: {error}: {:#?}", self.seen),
            }
        }
        assert!(self.child.wait().expect("wait").success());
    }
}

impl Drop for Watching {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            terminate(&self.child);
            // One that does not stop must not hang the tests.
            let deadline = Instant::now() + Duration::from_secs(20);
            while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(50));
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn terminate(child: &Child) {
    let status = std::process::Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .expect("run kill");
    assert!(status.success());
}

// The program waits, which needs timers.
#[cfg(feature = "concurrency")]
#[test]
fn restarts_on_a_change_and_keeps_running_over_one_that_does_not_compile() {
    let root = project("restart");
    fs::remove_file(root.join("project.toml")).expect("a plain script");
    // The program stays up, but not for ever, should a test leave it behind.
    fs::write(
        root.join("main.slug"),
        "val {sleepMs} = import(\"slug.time\")\n\
         val main = fn(args:list) {\n    val {word} = import(\"words\")\n    println(word, args)\n    sleepMs(120000)\n}\n",
    )
    .expect("write main");
    let words = root.join("words.slug");
    fs::write(&words, "export val word = \"one\"\n").expect("write words");
    let mut watching = Watching::start(&root, &["--watch", "main.slug", "--watch"]);
    // A `--watch` after the target is the program's.
    watching.wait_for("one [\"--watch\"]");

    // An error in a module that a run would only reach as it went.
    fs::write(&words, "export val word:num = \"two\"\n").expect("break words");
    let lines = watching.wait_for("still running the previous version");
    assert!(
        lines
            .iter()
            .any(|line| line.contains("expected num, got str")),
        "{lines:#?}"
    );
    assert!(
        !lines.iter().any(|line| line.contains("restarting")),
        "{lines:#?}"
    );

    fs::write(&words, "export val word = \"three\"\n").expect("fix words");
    watching.wait_for("slug: restarting");
    watching.wait_for("three");
    watching.stop();
    fs::remove_dir_all(root).expect("remove project");
}

#[test]
fn waits_for_a_change_when_there_is_nothing_running() {
    let root = project("idle");
    let main = root.join("src/main.slug");
    fs::write(&main, "val main = fn() { 1 + true }\n").expect("write broken main");
    let mut watching = Watching::start(&root, &["--watch", "run", "--watch", "."]);
    watching.wait_for("not started; waiting for a change");

    fs::write(&main, "val main = fn() { println(\"first\") }\n").expect("write main");
    watching.wait_for("first");
    watching.wait_for("the program ended");
    fs::write(&main, "val main = fn() { println(\"second\") }\n").expect("edit main");
    watching.wait_for("second");
    watching.stop();
    fs::remove_dir_all(root).expect("remove project");
}

#[test]
fn a_change_in_a_fork_restarts_the_program_that_uses_it() {
    let root = project("fork");
    let fork = root.join("lib.clutch");
    fs::create_dir_all(&fork).expect("create clutch");
    fs::write(
        fork.join("clutch.toml"),
        "name = \"lib\"\nversion = \"0.1.0\"\n[modules]\n\"lib.words\" = { source = \"words.slug\" }\n",
    )
    .expect("write manifest");
    let words = fork.join("words.slug");
    fs::write(&words, "export val word = \"packed\"\n").expect("write words");
    let out = root.join("packed");
    fs::create_dir_all(&out).expect("create out");
    let status = slug()
        .args(["pack", fork.to_str().unwrap(), out.to_str().unwrap()])
        .output()
        .expect("pack");
    assert!(status.status.success(), "{status:?}");
    let archive = out.join("lib-0.1.0.clutch");
    let hash = slug_desktop_loader::store::sha256_hex(&fs::read(&archive).expect("read"));
    let app = root.join("app");
    fs::create_dir_all(app.join("src")).expect("create app");
    fs::write(
        app.join("project.toml"),
        format!(
            "name = \"app\"\n[dependencies.lib]\nurl = \"{}\"\nsha256 = \"{hash}\"\n",
            archive.display()
        ),
    )
    .expect("write project");
    fs::write(
        app.join("src/main.slug"),
        "val main = fn() { println(import(\"lib.words\").word) }\n",
    )
    .expect("write main");

    let mut watching = Watching::start(&app, &["--watch", "--fork", "lib=../lib.clutch", "."]);
    watching.wait_for("packed");
    watching.wait_for("the program ended");
    fs::write(&words, "export val word = \"forked\"\n").expect("edit fork");
    watching.wait_for("forked");
    watching.stop();
    fs::remove_dir_all(root).expect("remove project");
}

// Testing a project needs the runner and `slug.test`, which the checkout has.
#[test]
fn runs_the_tests_again_when_one_or_the_code_changes() {
    let root = project("tests");
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    fs::write(
        root.join("project.toml"),
        "name = \"app\"\n[dependencies.slug-core]\n",
    )
    .expect("write project");
    fs::write(root.join("src/word.slug"), "export val word = \"one\"\n").expect("write module");

    // With no tests yet, it says so and waits.
    let mut watching =
        Watching::start_with(&root, &["--watch", "test"], &[("SLUG_HOME", &checkout)]);
    watching.wait_for("no tests");
    watching.wait_for("the program ended");

    fs::create_dir_all(root.join("tests")).expect("create tests");
    fs::write(
        root.join("tests/words.slug"),
        "val {word} = import(\"word\")\n@test\nval isTwo = fn() { word == \"two\" }\n",
    )
    .expect("write test");
    watching.wait_for("Failures: 1");

    fs::write(root.join("src/word.slug"), "export val word = \"two\"\n").expect("fix module");
    watching.wait_for("Passed: 1,");
    watching.stop();
    fs::remove_dir_all(root).expect("remove project");
}

#[test]
fn stops_while_files_keep_changing() {
    let root = project("churn");
    fs::write(
        root.join("src/main.slug"),
        "val main = fn() { println(\"ran\") }\n",
    )
    .expect("write main");
    let mut watching = Watching::start(&root, &["--watch", "."]);
    watching.wait_for("ran");
    watching.wait_for("the program ended");

    let churning = Arc::new(AtomicBool::new(true));
    let changes = {
        let churning = Arc::clone(&churning);
        let other = root.join("src/other.slug");
        thread::spawn(move || {
            let mut lines = 0;
            while churning.load(Ordering::Relaxed) {
                lines = (lines + 1) % 50;
                let _ = fs::write(&other, "\n".repeat(lines));
                thread::sleep(Duration::from_millis(20));
            }
        })
    };
    // Long enough for slug to be waiting for the files to be still.
    thread::sleep(Duration::from_secs(1));
    watching.stop();
    churning.store(false, Ordering::Relaxed);
    changes.join().expect("changes");
    fs::remove_dir_all(root).expect("remove project");
}

#[test]
fn stops_during_a_compile_check_that_does_not_end() {
    let root = project("hung-check");
    fs::write(
        root.join("src/main.slug"),
        "val main = fn() { println(import(\"words\").word) }\n",
    )
    .expect("write main");
    // Reading a pipe that nothing writes to waits for ever.
    let made = std::process::Command::new("mkfifo")
        .arg(root.join("src/words.slug"))
        .status()
        .expect("run mkfifo");
    assert!(made.success());
    let watching = Watching::start(&root, &["--watch", "."]);
    thread::sleep(Duration::from_secs(1));
    assert!(watching.seen.is_empty());
    watching.stop();
    fs::remove_dir_all(root).expect("remove project");
}
