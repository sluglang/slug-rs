//! `slug test`: finds the tests of a project or of clutches by parsing their
//! source, and writes the entry program that runs them with
//! `slug.test.runner`. The design is in `docs/planning/slug-test.md`.

use std::{
    collections::BTreeMap,
    env,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

use slug_frontend::{TaggedTest, tagged_tests};

use crate::{PROJECT_MARKER, ProgramLayout, snippets};

const USAGE: &str = "usage: slug test [--filter text] [--verbose] [project | module.slug | page.md | name.clutch ...]";

/// The file name of the generated entry, which is not written anywhere.
const ENTRY: &str = "__slug_test__.slug";

/// What `slug test` is to do.
#[derive(Debug)]
pub enum Plan {
    /// Run `source` as the program at `path`, under `layout`.
    Run {
        layout: ProgramLayout,
        path: PathBuf,
        source: String,
        /// For clutches, the first module of each, which must resolve inside
        /// its directory for the clutch to be the one tested.
        installed: Vec<Installed>,
    },
    /// Nothing is tagged as a test: print the message and fail.
    Empty(String),
}

/// What a run's arguments have it test.
#[derive(Debug)]
pub enum Tested {
    /// The project at this root.
    Project(PathBuf),
    /// This clutch directory.
    Clutch(PathBuf),
}

/// What `slug test arguments...` tests, without looking for the tests, so
/// that `--watch` knows what to watch whatever state the sources are in.
///
/// # Errors
///
/// Returns why the run cannot start: bad arguments or no project.
pub fn tested(arguments: &[String]) -> Result<Vec<Tested>, String> {
    let arguments = parse_arguments(arguments)?;
    if arguments.targets.iter().any(|target| is_clutch(target)) {
        return Ok(arguments
            .targets
            .iter()
            .map(|target| Tested::Clutch(PathBuf::from(target)))
            .collect());
    }
    let (_, root) = project(arguments.targets.first().map(Path::new))?;
    Ok(vec![Tested::Project(root)])
}

/// The snippets a run has to do, and how it was asked to report them.
pub struct Documented {
    pub snippets: Vec<snippets::Snippet>,
    pub verbose: bool,
}

/// The Markdown blocks that `slug test arguments...` checks: a project's or
/// each clutch's, one page of a project when that is named, and none when a
/// module is.
///
/// # Errors
///
/// Returns why the run cannot start: bad arguments, no project, or a page
/// that cannot be read.
pub fn documented(arguments: &[String]) -> Result<Documented, String> {
    let arguments = parse_arguments(arguments)?;
    let mut pages = Vec::new();
    if arguments.targets.iter().any(|target| is_clutch(target)) {
        for target in arguments.targets.iter().filter(|target| is_clutch(target)) {
            pages.push(snippets::pages(Path::new(target), true)?);
        }
    } else {
        let target = arguments.targets.first().map(Path::new);
        let (_, root) = project(target)?;
        match target.filter(|path| path.is_file()) {
            None => pages.push(snippets::pages(&root, false)?),
            Some(page) if page.extension().is_some_and(|ext| ext == "md") => {
                let page = fs::canonicalize(page)
                    .map_err(|error| format!("cannot read {}: {error}", page.display()))?;
                pages.push(snippets::Pages {
                    root,
                    clutch: false,
                    files: vec![page],
                });
            }
            Some(_) => {}
        }
    }
    Ok(Documented {
        snippets: snippets::select(&pages, &arguments.filter)?,
        verbose: arguments.verbose,
    })
}

/// A module of a clutch that is to be tested, and the clutch's directory.
#[derive(Debug)]
pub struct Installed {
    pub clutch: String,
    pub module: String,
    pub directory: PathBuf,
}

#[derive(Default)]
struct Arguments {
    filter: String,
    verbose: bool,
    targets: Vec<String>,
}

/// One module to run, and what parsing it found.
struct Module {
    name: String,
    /// The place of each tagged declaration that the filter keeps.
    places: Vec<(String, String)>,
    /// Any declaration is tagged, whatever the filter keeps.
    tagged: bool,
    /// The source does not parse, so the run must report it.
    broken: bool,
}

impl Module {
    fn selected(&self) -> bool {
        self.broken || !self.places.is_empty()
    }
}

/// One project or clutch: its modules, and the name its summary leads with.
struct Suite {
    heading: String,
    modules: Vec<Module>,
}

/// Reads the arguments after `test` and finds the tests they name.
///
/// # Errors
///
/// Returns why the run cannot start: bad arguments, no project, a clutch that
/// cannot be read, or two modules of one name.
pub fn plan(arguments: &[String], library: Option<&Path>) -> Result<Plan, String> {
    let arguments = parse_arguments(arguments)?;
    let clutches = arguments
        .targets
        .iter()
        .filter(|target| is_clutch(target))
        .count();
    if clutches == 0 {
        if arguments.targets.len() > 1 {
            return Err(format!("name one project or module\n{USAGE}"));
        }
        return plan_project(&arguments);
    }
    if clutches != arguments.targets.len() {
        return Err(format!("name clutches or a project, not both\n{USAGE}"));
    }
    let library = library.ok_or("testing a clutch needs SLUG_HOME, where it is installed")?;
    plan_clutches(&arguments, library)
}

fn parse_arguments(arguments: &[String]) -> Result<Arguments, String> {
    let mut parsed = Arguments::default();
    let mut rest = arguments.iter();
    while let Some(argument) = rest.next() {
        if argument == "--verbose" {
            parsed.verbose = true;
        } else if argument == "--filter" {
            let text = rest
                .next()
                .ok_or_else(|| format!("--filter takes text\n{USAGE}"))?;
            parsed.filter.clone_from(text);
        } else if let Some(filter) = argument.strip_prefix("--filter=") {
            filter.clone_into(&mut parsed.filter);
        } else if ["--watch", "--fork", "--fork-native"]
            .iter()
            .any(|option| argument.split('=').next() == Some(option))
        {
            // A fork given alone takes the next word as its value.
            let value = if argument.starts_with("--fork") && !argument.contains('=') {
                " name=path"
            } else {
                ""
            };
            return Err(format!(
                "{argument} goes before the command: slug {argument}{value} test"
            ));
        } else if argument.starts_with('-') {
            return Err(format!("unknown option {argument}\n{USAGE}"));
        } else {
            parsed.targets.push(argument.clone());
        }
    }
    Ok(parsed)
}

fn is_clutch(target: &str) -> bool {
    target.trim_end_matches(['/', '\\']).ends_with(".clutch")
}

/// The project that `target`, or else the current directory, is in: its
/// layout and root.
fn project(target: Option<&Path>) -> Result<(ProgramLayout, PathBuf), String> {
    let start = match target {
        Some(path) if path.is_file() => path.parent().unwrap_or(path),
        Some(path) if path.is_dir() => path,
        Some(path) => {
            return Err(format!(
                "{} is not a file or a directory\n{USAGE}",
                path.display()
            ));
        }
        None => Path::new("."),
    };
    let layout = ProgramLayout::discover(start);
    let Some(root) = layout.project().map(Path::to_path_buf) else {
        return Err(format!(
            "there is no project here: a project's root holds {PROJECT_MARKER}\n{USAGE}"
        ));
    };
    Ok((layout, root))
}

fn plan_project(arguments: &Arguments) -> Result<Plan, String> {
    let target = arguments.targets.first().map(Path::new);
    let (layout, root) = project(target)?;

    let mut source_modules = discover(&root.join("src"), &arguments.filter)?;
    let mut test_modules = discover(&root.join("tests"), &arguments.filter)?;
    // The entry runs from tests/, where a module hides one of the same name
    // under src/, whose tests would then be passed over in silence.
    for (name, (path, module)) in &source_modules {
        if (module.tagged || module.broken)
            && let Some((hiding, _)) = test_modules.get(name)
        {
            return Err(format!(
                "{} hides {}, which has tests: both are module `{name}`; rename one",
                shown(hiding),
                shown(path)
            ));
        }
    }

    if let Some(file) = target.filter(|path| path.is_file()) {
        let wanted = fs::canonicalize(file)
            .map_err(|error| format!("cannot read {}: {error}", file.display()))?;
        let keep = |(path, _): &mut (PathBuf, Module)| {
            fs::canonicalize(path).is_ok_and(|path| path == wanted)
        };
        source_modules.retain(|_, entry| keep(entry));
        test_modules.retain(|_, entry| keep(entry));
    }

    let modules = source_modules
        .into_values()
        .chain(test_modules.into_values())
        .map(|(_, module)| module)
        .filter(Module::selected)
        .collect::<Vec<_>>();
    if modules.is_empty() {
        return Ok(Plan::Empty(nothing(arguments, &root)));
    }
    let tests = root.join("tests");
    let directory = if tests.is_dir() {
        tests
    } else {
        root.join("src")
    };
    let suites = [Suite {
        heading: String::new(),
        modules,
    }];
    Ok(Plan::Run {
        source: entry(&suites, arguments),
        path: directory.join(ENTRY),
        layout,
        installed: Vec::new(),
    })
}

/// Why a project has nothing to run.
fn nothing(arguments: &Arguments, root: &Path) -> String {
    if !arguments.filter.is_empty() {
        return format!("no test matches `{}`", arguments.filter);
    }
    if let Some(target) = arguments
        .targets
        .first()
        .filter(|path| Path::new(path).is_file())
    {
        if Path::new(target).extension().is_some_and(|ext| ext == "md") {
            return format!("no tests: {target} has no `slug` block to check");
        }
        return format!(
            "no tests: {target} has no function tagged @test or @testWith under src/ or tests/"
        );
    }
    let mut message =
        "no tests: no function under src/ or tests/ is tagged @test or @testWith".to_owned();
    if root.join("tests/all.slug").is_file() {
        message.push_str("\ntests/all.slug is run by itself: slug tests/all.slug");
    }
    message
}

/// The modules under `root`, by name, in name order, with their files.
fn discover(root: &Path, filter: &str) -> Result<BTreeMap<String, (PathBuf, Module)>, String> {
    let mut found = BTreeMap::new();
    let mut pending = vec![(root.to_path_buf(), String::new())];
    while let Some((directory, prefix)) = pending.pop() {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries {
            let entry =
                entry.map_err(|error| format!("cannot read {}: {error}", directory.display()))?;
            let file_name = entry.file_name();
            let Some(file_name) = file_name.to_str() else {
                continue;
            };
            if file_name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            // A linked directory is not followed, so a link cannot loop.
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                pending.push((path, format!("{prefix}{file_name}.")));
            } else if let Some(stem) = file_name.strip_suffix(".slug")
                && path.is_file()
            {
                let name = format!("{prefix}{stem}");
                let module = read_module(&name, &path, filter)?;
                found.insert(name, (path, module));
            }
        }
    }
    Ok(found)
}

fn read_module(name: &str, path: &Path, filter: &str) -> Result<Module, String> {
    let source = fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let place = full(path);
    let mut module = Module {
        name: name.to_owned(),
        places: Vec::new(),
        tagged: false,
        broken: false,
    };
    match tagged_tests(&place, &source) {
        Ok(tests) => {
            module.tagged = !tests.is_empty();
            for test in tests {
                let label = format!("{name}.{}", test.name);
                if matches(&label, &test, filter) {
                    module
                        .places
                        .push((label, format!("{place}:{}", test.line)));
                }
            }
        }
        Err(_) => module.broken = true,
    }
    Ok(module)
}

/// Whether `filter` keeps any of the labels the runner gives `test`: its own,
/// and one for each example. A tag that gives no example is kept by its own,
/// so that the runner can say it is malformed.
fn matches(label: &str, test: &TaggedTest, filter: &str) -> bool {
    (test.test || test.examples.contains(&0)) && label.contains(filter)
        || test.examples.iter().any(|&count| {
            (1..=count).any(|number| format!("{label}, example {number}").contains(filter))
        })
}

/// `path` as the runtime names a module's file in an error.
fn full(path: &Path) -> String {
    fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .display()
        .to_string()
}

/// The current directory, with a separator, as it begins a full path.
fn base() -> String {
    env::current_dir()
        .and_then(fs::canonicalize)
        .map(|current| format!("{}{}", current.display(), std::path::MAIN_SEPARATOR))
        .unwrap_or_default()
}

/// `path` as a reader in the current directory would name it.
fn shown(path: &Path) -> String {
    let current = env::current_dir().and_then(fs::canonicalize);
    match (current, fs::canonicalize(path)) {
        (Ok(current), Ok(full)) => full.strip_prefix(&current).map_or_else(
            |_| path.display().to_string(),
            |rest| rest.display().to_string(),
        ),
        _ => path.display().to_string(),
    }
}

fn plan_clutches(arguments: &Arguments, library: &Path) -> Result<Plan, String> {
    let mut suites = Vec::new();
    let mut installed = Vec::new();
    for target in &arguments.targets {
        let (suite, first) = read_suite(Path::new(target), &arguments.filter)?;
        if let Some(first) = first {
            installed.push(Installed {
                clutch: suite.heading.clone(),
                module: first,
                directory: fs::canonicalize(target)
                    .map_err(|error| format!("cannot read {target}: {error}"))?,
            });
        }
        suites.push(suite);
    }
    let any = suites
        .iter()
        .flat_map(|suite| &suite.modules)
        .any(Module::selected);
    // With only pages to check, the run is still made: it refuses a clutch
    // that is not the installed one, whose pages would be checked against it.
    if !any && !has_blocks(arguments)? {
        let message = if arguments.filter.is_empty() {
            "no tests: nothing in these clutches is tagged @test or @testWith".to_owned()
        } else {
            format!("no test matches `{}`", arguments.filter)
        };
        return Ok(Plan::Empty(message));
    }
    Ok(Plan::Run {
        layout: ProgramLayout::module_root(library),
        path: library.join(ENTRY),
        source: entry(&suites, arguments),
        installed,
    })
}

/// Whether the clutches named have a block of documentation to do.
fn has_blocks(arguments: &Arguments) -> Result<bool, String> {
    let pages = arguments
        .targets
        .iter()
        .map(|target| snippets::pages(Path::new(target), true))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(snippets::any(&pages, &arguments.filter))
}

/// The suite of the clutch directory at `root`: the modules it provides and
/// the test files its manifest lists, and the first of them.
fn read_suite(root: &Path, filter: &str) -> Result<(Suite, Option<String>), String> {
    let manifest_path = root.join("clutch.toml");
    let manifest = fs::read_to_string(&manifest_path)
        .map_err(|error| format!("cannot read {}: {error}", manifest_path.display()))?
        .parse::<toml::Table>()
        .map_err(|error| format!("invalid {}: {error}", manifest_path.display()))?;
    let directory = fs::canonicalize(root)
        .map_err(|error| format!("cannot read {}: {error}", root.display()))?;
    let name = directory
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(".clutch"))
        .ok_or_else(|| format!("{} is not a clutch directory", root.display()))?
        .to_owned();

    let mut files = Vec::new();
    if let Some(modules) = manifest.get("modules").and_then(toml::Value::as_table) {
        for (module, entry) in modules {
            let source = entry.get("source").and_then(toml::Value::as_str);
            files.push((module.clone(), source.map(|source| root.join(source))));
        }
    }
    let tests = manifest
        .get("tests")
        .and_then(|tests| tests.get("files"))
        .and_then(toml::Value::as_array);
    for file in tests.into_iter().flatten().filter_map(toml::Value::as_str) {
        let stem = file.strip_suffix(".slug").unwrap_or(file);
        let module = format!("{}.{}", name.replace('-', "_"), stem.replace('/', "."));
        files.push((module, Some(root.join(file))));
    }

    let mut modules = Vec::new();
    let mut first = None;
    for (module, path) in files {
        let read = match &path {
            Some(path) if path.is_file() => read_module(&module, path, filter)?,
            _ => Module {
                name: module,
                places: Vec::new(),
                tagged: false,
                broken: true,
            },
        };
        // `main` is private to its clutch, so only its tags would have it
        // described. Without a filter every other module is, so that one
        // that does not compile is reported.
        let private = read.name == "main" && !read.tagged;
        if !private && (filter.is_empty() || read.selected()) {
            if first.is_none() && read.name != "main" {
                first = Some(read.name.clone());
            }
            modules.push(read);
        }
    }
    Ok((
        Suite {
            heading: name,
            modules,
        },
        first,
    ))
}

/// `text` as a Slug string literal.
fn literal(text: &str) -> String {
    let mut quoted = String::from("\"");
    for character in text.chars() {
        match character {
            '\\' | '"' | '$' => {
                quoted.push('\\');
                quoted.push(character);
            }
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            _ => quoted.push(character),
        }
    }
    quoted.push('"');
    quoted
}

/// The program that runs `suites`: what a hand-written test entry holds.
fn entry(suites: &[Suite], arguments: &Arguments) -> String {
    let mut source = String::from(
        "val runner = import(\"slug.test.runner\")\n\
         val discover = fn(name:str):list { describe(name, unexported = true) }\n\
         val main = fn():num {\n",
    );
    let mut statuses = Vec::new();
    for (index, suite) in suites.iter().enumerate() {
        let selected = suite
            .modules
            .iter()
            .any(|module| module.selected() || arguments.filter.is_empty() && module.tagged);
        if !selected {
            let heading = literal(&format!("{}: no tests", suite.heading));
            let _ = writeln!(source, "    println({heading})");
            continue;
        }
        let names = suite
            .modules
            .iter()
            .map(|module| literal(&module.name))
            .collect::<Vec<_>>()
            .join(", ");
        // Overloads of one name share a label, so which one failed is not
        // known, and they are given no place.
        let mut known = BTreeMap::new();
        for (label, at) in suite.modules.iter().flat_map(|module| &module.places) {
            known
                .entry(label)
                .and_modify(|place| *place = None)
                .or_insert(Some(at));
        }
        let places = known
            .into_iter()
            .filter_map(|(label, at)| Some((label, at?)))
            .map(|(label, at)| format!("{}: {}", literal(label), literal(at)))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(
            source,
            "    val places{index}:map<str, str> = {{{places}}}\n    \
             val status{index} = runner.run([{names}], discover, verbose = {}, filter = {}, \
             places = places{index}, heading = {}, base = {})",
            arguments.verbose,
            literal(&arguments.filter),
            literal(&suite.heading),
            literal(&base()),
        );
        statuses.push(format!("status{index} > 0"));
    }
    let failed = if statuses.is_empty() {
        "false".to_owned()
    } else {
        statuses.join(" || ")
    };
    let _ = writeln!(source, "    if ({failed}) {{ 1 }} else {{ 0 }}\n}}");
    source
}
