//! `slug __complete`, which the shell scripts ask on each Tab, and those
//! scripts.

use super::clutch_programs::scratch;
use super::*;

use std::path::Path;

/// A directory holding a clutch and a project with programs, an installation
/// with a catalogue, and a broken clutch.
fn workspace(name: &str) -> std::path::PathBuf {
    let root = scratch(name);
    let manifest = "name = \"demo\"\nversion = \"0.1.0\"\n\n\
                    [modules]\n\"demo.hello\" = { source = \"modules/hello.slug\" }\n\n\
                    [programs]\nhello = \"demo.hello\"\nhelp = \"demo.hello\"\n";
    let project = format!(
        "name = \"app\"\n\n[programs]\nserve = \"app.serve\"\n\n\
         [dependencies.slug-core]\nurl = 'a.clutch'\nsha256 = \"{}\"\n",
        "0".repeat(64)
    );
    let catalogue = format!(
        "[dependencies.slug-net-tcp]\nurl = 'a.clutch'\nsha256 = \"{}\"\nmodules = [\"slug.net.tcp\"]\n",
        "0".repeat(64)
    );
    for (file, contents) in [
        ("demo.clutch/clutch.toml", manifest),
        (
            "demo.clutch/modules/hello.slug",
            "val main = fn() { println(1) }\n",
        ),
        ("broken.clutch/clutch.toml", "not toml ["),
        ("app/project.toml", project.as_str()),
        ("app/src/app/serve.slug", "val main = fn() { println(1) }\n"),
        ("home/catalogue.toml", catalogue.as_str()),
    ] {
        let file = root.join(file);
        fs::create_dir_all(file.parent().unwrap()).expect("create folder");
        fs::write(file, contents).expect("write file");
    }
    root
}

/// The lines `slug __complete words...` prints in `directory`.
fn complete(root: &Path, directory: &str, words: &[&str]) -> Vec<String> {
    let output = slug()
        .current_dir(root.join(directory))
        .env("SLUG_HOME", root.join("home"))
        .arg("__complete")
        .args(words)
        .output()
        .expect("run slug");
    assert!(output.status.success(), "{words:?}");
    assert_eq!(String::from_utf8_lossy(&output.stderr), "", "{words:?}");
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn completes_commands_arguments_and_programs() {
    let root = workspace("completion");
    let targets = "\tfiles .slug .cslug .clutch";
    for (directory, words, expected) in [
        ("", &["sta"][..], &[targets, "stage"][..]),
        ("", &["run", "sta"], &[targets]),
        ("", &["--watch", "de"], &[targets, "deps"]),
        ("", &["--fork", ""], &["\tfiles"]),
        ("", &["--al"], &["--allow-unexported"]),
        (
            "",
            &["demo.clutch:hel"],
            &["demo.clutch:hello", "demo.clutch:help"],
        ),
        ("", &["run", "app:"], &["app:serve"]),
        ("", &["profile", "app:s"], &["app:serve"]),
        ("", &["broken.clutch:"], &[targets]),
        ("", &["add", "slug-n"], &["slug-net-tcp", "\tfiles .clutch"]),
        ("app", &["remove", ""], &["slug-core"]),
        ("", &["remove", ""], &[]),
        ("", &["stage", ""], &["\tdirs"]),
        ("", &["deps", ""], &["tree", "fetch"]),
        ("", &["docs", ""], &["mcp", "--port"]),
        ("", &["repo", "p"], &["purge"]),
        ("", &["completions", "z"], &["zsh"]),
        ("", &["compile", "a.slug", ""], &["\tfiles"]),
        ("", &["demo.clutch", "x"], &["\tfiles"]),
    ] {
        assert_eq!(complete(&root, directory, words), expected, "{words:?}");
    }
    assert!(complete(&root, "", &[""]).contains(&"completions".to_owned()));
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn prints_a_script_for_each_shell() {
    for shell in ["bash", "zsh", "fish"] {
        let output = slug()
            .args(["completions", shell])
            .output()
            .expect("run slug");
        assert!(output.status.success(), "{shell}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("__complete"));
    }
    let output = slug().args(["completions", "csh"]).output().expect("run");
    assert_eq!(output.status.code(), Some(1));
}

/// The bash script, as macOS's bash 3.2 or a later one runs it.
#[cfg(unix)]
#[test]
fn bash_completes_across_colons_and_expands_nothing() {
    let root = workspace("completion-bash");
    fs::write(root.join("x$(touch pwned).slug"), "").expect("write file");
    fs::create_dir(root.join("bin")).expect("create bin");
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_slug"), root.join("bin/slug")).expect("link");
    let script = r#"
eval "$(slug completions bash)"
try() {
    COMP_WORDS=("$@"); COMP_CWORD=$((${#COMP_WORDS[@]} - 1)); _slug
    printf '[%s]' "${COMPREPLY[@]}"; echo
}
try slug demo.clutch : hel
try slug x
try slug stage de
try slug "~/demo.cl"
"#;
    let path = format!(
        "{}:{}",
        root.join("bin").display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let output = std::process::Command::new("bash")
        .args(["--norc", "-c", script])
        .current_dir(&root)
        .env("PATH", path)
        .env("HOME", &root)
        .output()
        .expect("run bash");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "[hello][help]\n[x$(touch pwned).slug]\n[demo.clutch]\n[~/demo.clutch]\n",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!root.join("pwned").exists());
    fs::remove_dir_all(root).expect("remove scratch directory");
}
