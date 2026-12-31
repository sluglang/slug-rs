//! The `slug` blocks of a project's or a clutch's Markdown pages, which
//! `slug test` runs, compiles, or looks for in the source they quote. The
//! design is in `docs/planning/test-snippets.md`.

use std::{
    env,
    fs::{self, File},
    path::{Component, Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

/// The hidden option that has a child `slug` run or compile one block:
/// `--snippet project|clutch directory page source seconds`.
pub const OPTION: &str = "--snippet";

/// The exit status of a child that could not set the block up, which is not
/// a refusal to compile it.
pub const CANNOT_EXIT: u8 = 2;

/// How long a block may run.
pub const LIMIT: Duration = Duration::from_secs(30);

/// The most of a block's output that is printed.
const SHOWN: usize = 8 * 1024;

/// What a block's fence asks for.
#[derive(Debug, Default, Eq, PartialEq)]
pub enum Action {
    /// Nothing: `slug ignore`.
    Ignore,
    /// Run it: `slug`, or `slug run`.
    #[default]
    Run,
    /// Compile it only.
    Compile,
    /// Pass if compiling is refused, with this text in the error if given.
    CompileFail(Option<String>),
    /// Pass if it compiles and then fails, with this text if given.
    Throws(Option<String>),
    /// Only compare it with the file it quotes.
    Quote,
}

/// One `slug` block of a page.
#[derive(Debug, Default)]
pub struct Block {
    /// The line of its opening fence, from 1.
    pub line: usize,
    pub action: Action,
    /// The file that `from=` names.
    pub from: Option<String>,
    /// Why the fence cannot be done as written.
    pub problem: Option<String>,
    /// Words that mean nothing, which are warned of.
    pub unknown: Vec<String>,
    pub lines: Vec<String>,
}

impl Block {
    /// The block with a line before it for each line of the page, so that an
    /// error in it names the line of the page.
    fn program(&self) -> String {
        let mut source = "\n".repeat(self.line);
        for line in &self.lines {
            source.push_str(line);
            source.push('\n');
        }
        source
    }
}

/// The `slug` blocks of a Markdown page.
#[must_use]
pub fn parse(page: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    // The open fence: its mark, length, indent, and block when it is `slug`.
    let mut open: Option<(char, usize, usize, Option<Block>)> = None;
    let mut comment = false;
    // A fence may be indented further in a list than in a paragraph, where
    // four spaces make it text.
    let mut list = false;
    for (number, line) in page.lines().enumerate() {
        let text = line.trim_start();
        let indent = line.len() - text.len();
        if let Some((mark, length, margin, block)) = &mut open {
            let run = text.chars().take_while(|c| c == mark).count();
            if run >= *length && text[run..].trim().is_empty() {
                blocks.extend(block.take());
                open = None;
            } else if let Some(block) = block {
                let strip = line.len() - line.trim_start_matches(' ').len();
                block.lines.push(line[strip.min(*margin)..].to_owned());
            }
            continue;
        }
        if comment {
            comment = !line.contains("-->");
            continue;
        }
        if text.starts_with("<!--") {
            comment = !text.contains("-->");
            continue;
        }
        let mark = text.chars().next().unwrap_or(' ');
        let length = text.chars().take_while(|c| *c == mark).count();
        if matches!(mark, '`' | '~') && length >= 3 && (indent < 4 || list) {
            let info = &text[length..];
            if mark == '`' && info.contains('`') {
                continue;
            }
            open = Some((mark, length, indent, fence(info, number + 1)));
        } else if is_list_item(text) {
            list = true;
        } else if indent == 0 && !text.is_empty() {
            list = false;
        }
    }
    // A fence left open runs to the end of the page.
    blocks.extend(open.and_then(|(.., block)| block));
    blocks
}

fn is_list_item(text: &str) -> bool {
    let after = text.strip_prefix(['-', '*', '+']).or_else(|| {
        let digits = text.trim_start_matches(|c: char| c.is_ascii_digit());
        (digits.len() < text.len())
            .then(|| digits.strip_prefix(['.', ')']))
            .flatten()
    });
    after.is_some_and(|rest| rest.starts_with(' '))
}

/// The words of a fence's info, where a quoted value may hold spaces.
fn words(info: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    for character in info.chars() {
        if character == '"' {
            quoted = !quoted;
        } else if character.is_whitespace() && !quoted {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
        } else {
            word.push(character);
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

/// The block that a fence with `info` opens, if it is a `slug` one.
fn fence(info: &str, line: usize) -> Option<Block> {
    let mut words = words(info).into_iter();
    if words.next()? != "slug" {
        return None;
    }
    let mut block = Block {
        line,
        ..Block::default()
    };
    let mut modes = Vec::new();
    for word in words {
        let (name, value) = match word.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (word.as_str(), None),
        };
        let action = match (name, &value) {
            ("run", None) => Action::Run,
            ("check", None) => Action::Compile,
            ("ignore", None) => Action::Ignore,
            ("compile_fail", _) => Action::CompileFail(value),
            ("throws", _) => Action::Throws(value),
            ("from", Some(_)) => {
                if block.from.is_some() {
                    block.problem = Some("`from=` is given twice".into());
                }
                block.from = value;
                continue;
            }
            _ => {
                block.unknown.push(word);
                continue;
            }
        };
        modes.push(action);
    }
    if modes.len() > 1 {
        block.problem =
            Some("a block takes one of run, check, ignore, compile_fail and throws".into());
    }
    block.action = match modes.pop() {
        Some(action) => {
            if block.from.is_some() && action == Action::Ignore {
                block.problem = Some("`from=` cannot be ignored: drop `ignore`".into());
            }
            action
        }
        None if block.from.is_some() => Action::Quote,
        None => Action::Run,
    };
    Some(block)
}

/// The line that marks a gap in an excerpt.
const GAP: &str = "// ...";

/// Looks for the lines of an excerpt, in order, in the file it quotes.
/// Indentation is not compared.
///
/// # Errors
///
/// Returns why the file cannot be read, or the first part not found in it.
pub fn quoted(root: &Path, from: &str, lines: &[String]) -> Result<(), String> {
    let inside = Path::new(from)
        .components()
        .all(|part| matches!(part, Component::Normal(_) | Component::CurDir));
    if !inside {
        return Err(format!("from={from} must be a path inside the project"));
    }
    let root = fs::canonicalize(root).map_err(|error| format!("cannot read the root: {error}"))?;
    let path = fs::canonicalize(root.join(from))
        .map_err(|error| format!("cannot read {from}: {error}"))?;
    if !path.starts_with(&root) {
        return Err(format!("from={from} leads out of the project"));
    }
    let source =
        fs::read_to_string(&path).map_err(|error| format!("cannot read {from}: {error}"))?;
    let source = source.lines().map(str::trim).collect::<Vec<_>>();

    let mut lines = lines.iter().map(|line| line.trim()).collect::<Vec<_>>();
    // A first line naming the file is for the reader.
    if lines
        .first()
        .and_then(|line| line.strip_prefix("//"))
        .map(str::trim)
        == Some(from)
    {
        lines.remove(0);
    }
    let parts = lines
        .split(|line| *line == GAP)
        .filter_map(|part| {
            let first = part.iter().position(|line| !line.is_empty())?;
            let last = part.iter().rposition(|line| !line.is_empty())?;
            Some(&part[first..=last])
        })
        .collect::<Vec<_>>();
    if parts.is_empty() {
        return Err("the block holds nothing to look for".into());
    }
    let mut rest = source.as_slice();
    for part in parts {
        let Some(at) = rest.windows(part.len()).position(|window| window == part) else {
            return Err(format!("{from} no longer has:\n{}", part.join("\n")));
        };
        rest = &rest[at + part.len()..];
    }
    Ok(())
}

/// The pages of one project or clutch.
#[derive(Debug)]
pub struct Pages {
    /// What `from=` is relative to.
    pub root: PathBuf,
    pub clutch: bool,
    pub files: Vec<PathBuf>,
}

/// The pages under `root`: its README and what `docs/` holds, and in a
/// project what `website/content/` does.
///
/// # Errors
///
/// Returns why a folder cannot be read.
pub fn pages(root: &Path, clutch: bool) -> Result<Pages, String> {
    let root = fs::canonicalize(root)
        .map_err(|error| format!("cannot read {}: {error}", root.display()))?;
    let mut files = Vec::new();
    let readme = root.join("README.md");
    if readme.is_file() {
        files.push(readme);
    }
    markdown(&root.join("docs"), &mut files)?;
    if !clutch {
        markdown(&root.join("website/content"), &mut files)?;
    }
    Ok(Pages {
        root,
        clutch,
        files,
    })
}

fn markdown(folder: &Path, files: &mut Vec<PathBuf>) -> Result<(), String> {
    let mut found = Vec::new();
    let mut pending = vec![folder.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries {
            let entry =
                entry.map_err(|error| format!("cannot read {}: {error}", directory.display()))?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            // `slug init` copies Slug's own guide into `slug-lang/`.
            if name.starts_with('.') || name == "slug-lang" {
                continue;
            }
            let path = entry.path();
            // A linked directory is not followed, so a link cannot loop.
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                pending.push(path);
            } else if path.extension().is_some_and(|ext| ext == "md") && path.is_file() {
                found.push(path);
            }
        }
    }
    found.sort();
    files.extend(found);
    Ok(())
}

/// The files that the pages' blocks quote.
#[must_use]
pub fn sources(pages: &Pages) -> Vec<PathBuf> {
    pages
        .files
        .iter()
        .filter_map(|file| fs::read_to_string(file).ok())
        .flat_map(|text| parse(&text))
        .filter_map(|block| block.from)
        .map(|from| pages.root.join(from))
        .collect()
}

/// A block to do, and the page it is on.
pub struct Snippet {
    /// What `from=` is relative to.
    pub root: PathBuf,
    pub clutch: bool,
    pub page: PathBuf,
    /// The page as a reader here would name it.
    pub shown: String,
    pub block: Block,
}

impl Snippet {
    fn label(&self) -> String {
        format!("{}:{}", self.shown, self.block.line)
    }
}

/// Whether `pages` have a block that would be done.
#[must_use]
pub fn any(pages: &[Pages], filter: &str) -> bool {
    pages.iter().flat_map(|set| &set.files).any(|page| {
        let shown = shown(page);
        fs::read_to_string(page).is_ok_and(|text| {
            parse(&text).iter().any(|block| {
                block.action != Action::Ignore && format!("{shown}:{}", block.line).contains(filter)
            })
        })
    })
}

/// `page` as a reader in the current directory would name it.
fn shown(page: &Path) -> String {
    let here = env::current_dir().and_then(fs::canonicalize).ok();
    here.as_deref()
        .and_then(|here| page.strip_prefix(here).ok())
        .unwrap_or(page)
        .display()
        .to_string()
        .replace('\\', "/")
}

/// The blocks of `pages` whose label holds `filter`, warning of the words on
/// their fences that mean nothing.
///
/// # Errors
///
/// Returns why a page cannot be read.
pub fn select(pages: &[Pages], filter: &str) -> Result<Vec<Snippet>, String> {
    let mut snippets = Vec::new();
    for set in pages {
        for page in &set.files {
            let text = fs::read_to_string(page)
                .map_err(|error| format!("cannot read {}: {error}", page.display()))?;
            let shown = shown(page);
            for block in parse(&text) {
                let snippet = Snippet {
                    root: set.root.clone(),
                    clutch: set.clutch,
                    page: page.clone(),
                    shown: shown.clone(),
                    block,
                };
                if !snippet.label().contains(filter) {
                    continue;
                }
                for word in &snippet.block.unknown {
                    eprintln!(
                        "slug: warning: {}: `{word}` means nothing on a slug block",
                        snippet.label()
                    );
                }
                snippets.push(snippet);
            }
        }
    }
    Ok(snippets)
}

/// How to start the child that does a block.
pub struct Runner {
    pub program: PathBuf,
    /// The options that go before [`OPTION`], with paths made absolute.
    pub options: Vec<String>,
    /// `SLUG_HOME`, made absolute, when it is set.
    pub home: Option<PathBuf>,
    /// The library root, which a clutch's blocks import from.
    pub library: Option<PathBuf>,
    /// The option that makes a child compile and not run.
    pub check: &'static str,
    pub limit: Duration,
}

/// How a child ended.
struct Ran {
    /// `None` when it was stopped for taking too long.
    status: Option<ExitStatus>,
    out: String,
    err: String,
}

impl Ran {
    fn code(&self) -> Option<i32> {
        self.status.and_then(|status| status.code())
    }

    fn output(&self) -> String {
        let mut text = format!("{}{}", self.out, self.err);
        if text.len() > SHOWN {
            let mut from = text.len() - SHOWN;
            while !text.is_char_boundary(from) {
                from += 1;
            }
            text = format!("...\n{}", &text[from..]);
        }
        text
    }

    /// Why a child that should have ended with `expected` did not.
    fn failed(&self, what: &str) -> String {
        let how = match self.status {
            None => "the block took too long and was stopped".to_owned(),
            Some(status) if status.code().is_none() => format!("{what}: {status}"),
            Some(_) => what.to_owned(),
        };
        format!("{how}\n{}", self.output())
    }

    fn holds(&self, text: Option<&str>) -> Result<(), String> {
        match text {
            Some(text) if !self.err.contains(text) => Err(format!(
                "the error does not hold `{text}`\n{}",
                self.output()
            )),
            _ => Ok(()),
        }
    }
}

impl Runner {
    fn child(&self, snippet: &Snippet, check: bool, scratch: &Path) -> Result<Ran, String> {
        let failed = |error: std::io::Error| format!("cannot run the block: {error}");
        // The block's own directory starts empty, and what the run keeps is
        // beside it.
        let work = scratch.join("work");
        let _ = fs::remove_dir_all(&work);
        fs::create_dir_all(&work).map_err(failed)?;
        let source = scratch.join("source");
        fs::write(&source, snippet.block.program()).map_err(failed)?;
        let out = scratch.join("out");
        let err = scratch.join("err");

        let (kind, directory) = if snippet.clutch {
            let library = self
                .library
                .as_deref()
                .ok_or("a clutch's blocks need SLUG_HOME, where it is installed")?;
            ("clutch", library)
        } else {
            ("project", snippet.root.as_path())
        };
        let mut command = Command::new(&self.program);
        if check {
            command.arg(self.check);
        }
        command
            .args(&self.options)
            .arg(OPTION)
            .arg(kind)
            .arg(directory)
            .arg(&snippet.page)
            .arg(&source)
            // Past the parent's limit, in case the parent is gone by then.
            .arg((self.limit.as_secs() + 5).to_string())
            .current_dir(&work)
            .stdin(Stdio::null())
            .stdout(File::create(&out).map_err(failed)?)
            .stderr(File::create(&err).map_err(failed)?);
        if let Some(home) = &self.home {
            command.env("SLUG_HOME", home);
        }
        let mut child = command.spawn().map_err(failed)?;
        let started = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().map_err(failed)? {
                break Some(status);
            }
            if started.elapsed() >= self.limit {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            thread::sleep(Duration::from_millis(5));
        };
        let read =
            |path: &Path| String::from_utf8_lossy(&fs::read(path).unwrap_or_default()).into_owned();
        Ok(Ran {
            status,
            out: read(&out),
            err: read(&err),
        })
    }

    /// Does one block, returning what it printed.
    fn one(&self, snippet: &Snippet, scratch: &Path) -> Result<String, String> {
        let block = &snippet.block;
        if let Some(problem) = &block.problem {
            return Err(problem.clone());
        }
        if let Some(from) = &block.from {
            let gap = block.lines.iter().any(|line| line.trim() == GAP);
            if gap && block.action != Action::Quote {
                return Err(format!(
                    "a block with a `{GAP}` gap is not a whole program: drop the mode or the gap"
                ));
            }
            quoted(&snippet.root, from, &block.lines)?;
        }
        match &block.action {
            Action::Ignore | Action::Quote => Ok(String::new()),
            Action::Run => {
                let ran = self.child(snippet, false, scratch)?;
                if ran.code() == Some(0) {
                    Ok(ran.output())
                } else {
                    Err(ran.failed("the block failed"))
                }
            }
            Action::Compile => {
                let ran = self.child(snippet, true, scratch)?;
                if ran.code() == Some(0) {
                    Ok(ran.output())
                } else {
                    Err(ran.failed("the block does not compile"))
                }
            }
            Action::CompileFail(text) => {
                let ran = self.child(snippet, true, scratch)?;
                match ran.code() {
                    Some(0) => Err("the block compiles, and should not".into()),
                    Some(1) => ran.holds(text.as_deref()).map(|()| ran.output()),
                    _ => Err(ran.failed("the block could not be compiled")),
                }
            }
            Action::Throws(text) => {
                let checked = self.child(snippet, true, scratch)?;
                if checked.code() != Some(0) {
                    return Err(checked.failed("the block does not compile"));
                }
                let ran = self.child(snippet, false, scratch)?;
                match ran.code() {
                    Some(0) => Err("the block ran, and should have failed".into()),
                    // 101 is a panic of `slug` itself.
                    Some(code) if code != 101 => ran.holds(text.as_deref()).map(|()| ran.output()),
                    _ => Err(ran.failed("the block did not fail as a program does")),
                }
            }
        }
    }
}

/// Does the blocks, printing those that fail and a count, and with `verbose`
/// those that pass. Returns whether none failed.
///
/// # Errors
///
/// Returns why no block can be run.
pub fn check(snippets: &[Snippet], runner: &Runner, verbose: bool) -> Result<bool, String> {
    let scratch = env::temp_dir().join(format!("slug-snippets-{}", std::process::id()));
    fs::create_dir_all(&scratch)
        .map_err(|error| format!("cannot create {}: {error}", scratch.display()))?;
    let (mut passed, mut failed, mut ignored) = (0, 0, 0);
    for snippet in snippets {
        if snippet.block.action == Action::Ignore && snippet.block.problem.is_none() {
            ignored += 1;
            continue;
        }
        match runner.one(snippet, &scratch) {
            Ok(output) => {
                passed += 1;
                if verbose {
                    println!("PASS {}", snippet.label());
                    print!("{}", indented(&output));
                }
            }
            Err(why) => {
                failed += 1;
                println!("FAIL {}", snippet.label());
                print!("{}", indented(&why));
            }
        }
    }
    let _ = fs::remove_dir_all(&scratch);
    println!(
        "Snippets: {}, Passed: {passed}, Failures: {failed}, Ignored: {ignored}",
        snippets.len()
    );
    Ok(failed == 0)
}

fn indented(text: &str) -> String {
    let mut indented = String::new();
    for line in text.lines() {
        indented.extend(["  ", line, "\n"]);
    }
    indented
}

#[cfg(test)]
mod tests {
    use super::{Action, parse};

    fn actions(page: &str) -> Vec<(usize, Action)> {
        parse(page)
            .into_iter()
            .map(|block| (block.line, block.action))
            .collect()
    }

    #[test]
    fn fences_say_what_to_do() {
        let page = "```slug\n```\n~~~slug check\n~~~\n```slug ignore\n```\n\
                    ```slug compile_fail=\"not found\"\n```\n```slug throws\n```\n\
                    ```slug from=a.slug\n```\n```slug from=a.slug run\n```\n```sh\n```\n";
        assert_eq!(
            actions(page),
            [
                (1, Action::Run),
                (3, Action::Compile),
                (5, Action::Ignore),
                (7, Action::CompileFail(Some("not found".into()))),
                (9, Action::Throws(None)),
                (11, Action::Quote),
                (13, Action::Run),
            ]
        );
    }

    #[test]
    fn a_fence_inside_another_or_a_comment_is_not_a_block() {
        let page =
            "````markdown\n```slug\n```\n````\n<!--\n```slug\n```\n-->\n\n    ```slug\n    ```\n";
        assert!(parse(page).is_empty());
    }

    #[test]
    fn a_list_fence_loses_its_indent_and_an_open_one_runs_to_the_end() {
        let blocks = parse(
            "1. one\r\n\r\n    ```slug\r\n    val a = {\r\n        b: 1\r\n    }\r\n    ```\r\n```slug\r\nx\r\n",
        );
        assert_eq!(blocks[0].lines, ["val a = {", "    b: 1", "}"]);
        assert_eq!(blocks[1].lines, ["x"]);
    }

    #[test]
    fn unknown_words_warn_and_the_block_runs_and_two_modes_are_refused() {
        let blocks =
            parse("```slug ignroe\n```\n```slug check throws\n```\n```slug from=a ignore\n```\n");
        assert_eq!(blocks[0].action, Action::Run);
        assert_eq!(blocks[0].unknown, ["ignroe"]);
        assert!(blocks[1].problem.is_some() && blocks[2].problem.is_some());
    }
}
