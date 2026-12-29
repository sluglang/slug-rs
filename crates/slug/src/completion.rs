//! Shell completion. `slug completions <shell>` prints a script that, on Tab,
//! asks `slug __complete <words...>` for the candidates.
//!
//! The answer is one candidate to a line. A line that starts with a tab asks
//! the shell to complete paths, which it does better than this could:
//! `\tfiles` with any suffixes to keep (and folders), or `\tdirs`.
//!
//! Completing only reads manifests and the catalogue. It never runs a
//! program or fetches, and says nothing when anything is wrong.

use std::path::{Path, PathBuf};

use slug_desktop_loader::{catalogue::Catalogue, clutch};

use crate::commands::Command;

/// The script for `shell`, or `None` for one there is none for.
#[must_use]
pub fn script(shell: &str) -> Option<String> {
    let script = match shell {
        "bash" => include_str!("completion/slug.bash"),
        "zsh" => include_str!("completion/slug.zsh"),
        "fish" => include_str!("completion/slug.fish"),
        _ => return None,
    };
    // A checkout on Windows may end lines with `\r\n`, which shells refuse.
    Some(script.replace('\r', ""))
}

const TARGETS: &str = "\tfiles .slug .cslug .clutch";
const FILES: &str = "\tfiles";
const FOLDERS: &str = "\tdirs";

const OPTIONS: [&str; 8] = [
    "--allow-unexported",
    "--diagnostic-format=json",
    "--fork",
    "--fork-native",
    "--help",
    "--version",
    "--watch",
    "run",
];

/// The candidates for the last of `words`, which are those after `slug`.
#[must_use]
pub fn complete(words: &[String]) -> Vec<String> {
    let Some((current, before)) = words.split_last() else {
        return Vec::new();
    };
    let mut answer = answer(current, before);
    // A name from a manifest is someone else's text.
    answer.retain(|line| {
        line.starts_with('\t') || (line.starts_with(current) && !line.contains(char::is_control))
    });
    answer
}

fn words(words: &[&str]) -> Vec<String> {
    words.iter().map(|&word| word.to_owned()).collect()
}

fn answer(current: &str, before: &[String]) -> Vec<String> {
    let mut before = before.iter().map(String::as_str);
    let mut run = false;
    let first = loop {
        match before.next() {
            Some("run") => run = true,
            Some("--fork" | "--fork-native") => {
                if before.next().is_none() {
                    return words(&[FILES]);
                }
            }
            Some("--diagnostic-format=json" | "--watch" | "--allow-unexported") => {}
            Some(word) if word.starts_with("--fork=") || word.starts_with("--fork-native=") => {}
            other => break other,
        }
    };
    let rest = before.collect::<Vec<_>>();
    let Some(first) = first else {
        if current.starts_with('-') {
            return words(&OPTIONS);
        }
        let mut answer = targets(current);
        if !run && !current.contains(['/', '\\', ':', '.']) {
            answer.extend(Command::ALL.map(|command| command.name().to_owned()));
            answer.push("run".to_owned());
        }
        return answer;
    };
    match Command::named(first).filter(|_| !run) {
        Some(command) => arguments(command, current, &rest),
        // After a program or `--help`, the arguments are not slug's to know.
        None => words(&[FILES]),
    }
}

/// A program to run, or one of the programs of the clutch or project before a
/// `:`.
fn targets(current: &str) -> Vec<String> {
    let programs = current.rsplit_once(':').and_then(|(path, _)| {
        let names = programs(path)?;
        Some(
            names
                .into_iter()
                .map(|name| format!("{path}:{name}"))
                .collect::<Vec<_>>(),
        )
    });
    programs.unwrap_or_else(|| words(&[TARGETS]))
}

/// The programs of the clutch or project at `path`, as it was typed.
fn programs(path: &str) -> Option<Vec<String>> {
    // The shell has not expanded `~` in a word it is still completing.
    let path = match path.strip_prefix("~/") {
        Some(rest) => PathBuf::from(std::env::var_os("HOME")?).join(rest),
        None => PathBuf::from(path),
    };
    let named = path.to_str()?.trim_end_matches(['/', '\\']);
    let programs = if named.ends_with(".clutch") {
        clutch::read_clutch_info(&path).ok()?.programs
    } else if path.join(crate::PROJECT_MARKER).is_file() {
        clutch::read_project_info(&path).ok()?.programs
    } else {
        return None;
    };
    Some(programs.into_keys().collect())
}

fn arguments(command: Command, current: &str, before: &[&str]) -> Vec<String> {
    match (command, before) {
        (Command::Pack | Command::Stage, _) => words(&[FOLDERS]),
        (Command::Init, []) => words(&["--sync", FOLDERS]),
        (Command::Add, _) => {
            let mut answer = catalogue_names();
            answer.push("\tfiles .clutch".to_owned());
            answer
        }
        (Command::Remove, []) => dependency_labels(),
        (Command::Deps, []) => words(&["tree", "fetch"]),
        (Command::Docs, []) => words(&["mcp", "--port"]),
        (Command::Deps, ["fetch"]) => words(&["--all-platforms"]),
        (Command::Repo, []) => words(&["install", "list", "find", "purge"]),
        (Command::Repo, ["install"]) => words(&["\tfiles .clutch"]),
        (Command::Repo, ["purge"]) => words(&["--all"]),
        (Command::Compile, []) => words(&["\tfiles .slug"]),
        (Command::Compile, [_]) => words(&[FILES]),
        (Command::Report, []) => words(&["\tfiles .slug .cslug"]),
        (Command::Test, before) if before.last() != Some(&"--filter") => test(current),
        (Command::Profile, before) => profile(current, before),
        (Command::Completions, []) => words(&["bash", "fish", "zsh"]),
        _ => Vec::new(),
    }
}

fn test(current: &str) -> Vec<String> {
    if current.starts_with('-') {
        words(&["--filter", "--verbose"])
    } else {
        words(&[FILES])
    }
}

fn profile(current: &str, mut before: &[&str]) -> Vec<String> {
    loop {
        match before {
            [] if current.starts_with('-') => return words(&["-o", "--output", "--period-us"]),
            [] => return targets(current),
            ["--period-us"] => return Vec::new(),
            ["-o" | "--output" | "--period-us", _, rest @ ..] => before = rest,
            _ => return words(&[FILES]),
        }
    }
}

fn catalogue_names() -> Vec<String> {
    crate::slug_home()
        .and_then(|home| Catalogue::read(&home).ok().flatten())
        .map(|catalogue| catalogue.names().map(str::to_owned).collect())
        .unwrap_or_default()
}

fn dependency_labels() -> Vec<String> {
    crate::deps::project_root()
        .and_then(|root: PathBuf| clutch::read_project_dependencies(Path::new(&root)))
        .map(|dependencies| dependencies.into_keys().collect())
        .unwrap_or_default()
}
