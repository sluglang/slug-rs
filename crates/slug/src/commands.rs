//! The commands of the `slug` command line: what dispatch, `--help`, `--watch`
//! and shell completion read, so that none has its own list.

/// A command: the word after `slug` and its options.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Command {
    Pack,
    Stage,
    Test,
    Init,
    Add,
    Remove,
    Deps,
    Docs,
    Repo,
    Compile,
    Report,
    Profile,
    Completions,
}

impl Command {
    /// Every command, in the order `--help` lists them.
    pub const ALL: [Self; 13] = [
        Self::Pack,
        Self::Stage,
        Self::Test,
        Self::Init,
        Self::Add,
        Self::Remove,
        Self::Deps,
        Self::Docs,
        Self::Repo,
        Self::Compile,
        Self::Report,
        Self::Profile,
        Self::Completions,
    ];

    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Pack => "pack",
            Self::Stage => "stage",
            Self::Test => "test",
            Self::Init => "init",
            Self::Add => "add",
            Self::Remove => "remove",
            Self::Deps => "deps",
            Self::Docs => "docs",
            Self::Repo => "repo",
            Self::Compile => "compile",
            Self::Report => "report",
            Self::Profile => "profile",
            Self::Completions => "completions",
        }
    }

    #[must_use]
    pub fn named(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|command| command.name() == word)
    }

    /// Its lines in `--help`, each what follows the executable's name.
    #[must_use]
    pub fn usage(self) -> &'static [&'static str] {
        match self {
            Self::Pack => {
                &["[--diagnostic-format=json] pack app.clutch|project [output-directory]"]
            }
            Self::Stage => &["[--diagnostic-format=json] stage directory..."],
            Self::Test => &[
                "test [--filter text] [--verbose] [project | module.slug | page.md]",
                "test [--filter text] [--verbose] name.clutch...",
                "--watch test [--filter text] [--verbose] [project | module.slug | page.md | name.clutch...]",
            ],
            Self::Init => &["init [directory] | --sync"],
            Self::Add => &[
                "add name|archive [label]",
                "add name|archive name|archive...",
            ],
            Self::Remove => &["remove label"],
            Self::Deps => &["deps tree | fetch [--all-platforms]"],
            Self::Docs => &["docs [--port n] | docs mcp"],
            Self::Repo => &["repo install archive | list | find name | purge --all|hash..."],
            Self::Compile => &["[--diagnostic-format=json] compile program.slug output.cslug"],
            Self::Report => &["[--diagnostic-format=json] report program.slug|program.cslug"],
            Self::Profile => &["profile [-o file.pprof] [--period-us n] program [arguments...]"],
            Self::Completions => &["completions zsh|bash|fish"],
        }
    }
}
