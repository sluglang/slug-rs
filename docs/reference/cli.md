# Developer Commands

What the `slug` and `slug-repl` executables do, for someone writing Slug
programs. The language is in [language/](../language/README.md), and the
rules for clutches and dependencies are in [clutches.md](clutches.md).

## A first project

```sh
slug init greeter     # a new project, pinning slug-core
cd greeter
slug .                # run it
slug test             # run its tests
```

`init` takes the `slug-core` pin and the agent documentation from the
installation. From a build in a checkout's `target/`, set `SLUG_HOME`; a
checkout has no catalogue, so `init` says `slug-core` is not pinned.

| Command | Effect |
|---|---|
| `slug init [directory]` | Make `directory`, or the current one, a project. Files already there are kept. |
| `slug init --sync` | Replace the project's `slug-lang/` with the installation's, rewrite its `.slug/docs/`, and write `.mcp.json` and `.codex/config.toml` where they are missing. |

### A project's documentation

`init`, `init --sync`, `add`, `remove`, and `deps fetch` write `.slug/docs/`:
Slug's own documentation as `slug/`, and the
[documentation](clutches.md#documentation) of each direct dependency in a folder
named by its label, with a `README.md` listing them. It is made from what is
already on the machine, and replaced whole, so do not edit it; `.slug/` is not
committed, so run `slug deps fetch` in a fresh clone. Running a program does
not touch it. A dependency that is not fetched, or has no documentation, is
left out.

## Running programs

```text
slug [options] program.slug [arguments...]
slug [options] project-directory[:program] [arguments...]
slug [options] app.clutch[:program] [arguments...]
slug [options] program.cslug [arguments...]
slug run [options] any-of-the-above [arguments...]
slug run [options] https://host/app.clutch[:program][#sha256=hash] [arguments...]
```

`slug run` runs everything the short forms do, and only it fetches. Use it for
a file or directory named like a command, as `slug run deps`.

A directory must be a project: it holds `project.toml`, and its modules are
under `src/`. `:program` picks one of the programs `project.toml` or
`clutch.toml` lists. A `.clutch` may be a directory or an archive.

Options for `slug` come before the path, on either side of `run`, or before a
command such as `deps tree` or `deps fetch`. Everything after the path or
address belongs to the program.

| Option | Effect |
|---|---|
| `--watch` | [Restart](#restarting-on-changes) the program when its sources change. |
| `--fork name=path` | Use the local clutch or project at `path` in place of the dependency `name`. Not hash-verified. Repeatable. |
| `--fork-native name=path` | As `--fork`, first [building its native code](clutches.md#working-on-a-dependency) if it has changed. Repeatable. |
| `--diagnostic-format=json` | Report errors as [JSON](diagnostics.md). |
| `--allow-unexported` | Let the program inspect unexported declarations, as `slug test` does. |

A numeric result from `main` is the exit code, from 0 to 255. An error that
ends the program exits 1.

### Restarting on changes

```sh
slug --watch .
slug run --watch --fork markdown=../markdown .
```

`--watch` runs the program, and restarts it when its sources change: the
project's, a local clutch's, or a fork's. It first compiles the new code
without running it, and while that fails, the old program keeps running. A
program that ends is run again at the next change. C and Rust sources are
watched only for a `--fork-native`, which is then built before the restart.

Of the commands, only [`test`](#testing) takes `--watch`, as `slug --watch test`.

The program is stopped with `SIGTERM`, and killed after 5 seconds, so one
that saves on `SIGTERM` keeps its data; on Windows it is killed at once. A
`--watch` after the target belongs to the program.
[The decision](../decisions/2026-12-13-watch-restarts-on-change.md) lists
what is watched.

### Running from an address

```sh
slug run https://example.org/demo-1.0.0.clutch
```

fetches a [clutch archive](clutches.md#running-a-clutch-from-an-address) and
runs it. It has your permissions, as any program does, so run only what you
would download and run yourself.

Without a hash the address is fetched on every run, so one that stays the same
across releases, with the archive named `demo.clutch`, runs the newest:

```sh
slug run https://github.com/owner/demo/releases/latest/download/demo.clutch
```

With `#sha256=<hash>`, the stored copy runs without fetching.

### Program arguments and configuration

`cfg("app.greeting", "Hello")` reads a setting. Each source below replaces
the ones before it:

1. the installation's `lib/slug.toml`;
2. the project's `slug.toml`, or outside a project the one beside the program;
3. environment variables named `SLUG__`, with `__` for each dot, as
   `SLUG__app__greeting=Hi`;
4. arguments, as `--app.greeting=Hi` or `--app.greeting Hi`.

A name without a dot belongs to the entry module: `slug serve.slug --port 80`
sets `serve.port`. `--` ends the options. A clutch's own `slug.toml` takes the
place of the second source, with the working directory's applied over it.

## Testing

`slug test` runs the functions tagged `@test` or `@testWith`, and checks the
[`slug` blocks in the documentation](#documentation-snippets):

```text
slug test [--filter text] [--verbose] [project | module.slug | page.md]
slug test [--filter text] [--verbose] name.clutch...
```

With no target it takes the project holding the current directory and finds the
tests under its `src/` and `tests/`, by parsing them: a module with no tags is
not loaded. `--filter` runs the tests whose label, as `app.greet, example 2`,
holds the text, and `--verbose` prints passing tests too. A clutch must be the
installed one; its modules and listed test files are run.

Running it lets the program [inspect unexported declarations](../language/testing.md),
so a test need not be exported. It exits 0 when every test passes, 1 when a
test or a snippet fails, a module cannot be loaded, or there is nothing to
test, and 2 when it cannot
run: bad arguments, no project, a clutch that is not installed, or a module
name that `src/` and `tests/` both use when the `src/` one has tests.

`--fork` and `--fork-native` go before the command, as for a run, to test a
project against a local dependency:

```sh
slug --fork markdown=../markdown.clutch test
```

`slug --watch test` runs the tests again after each change to what is tested: a
project's sources, `tests/` among them, or the clutch directories named, any
fork's, and the Markdown pages with the files they quote when the watching
starts. It takes the same arguments, and waits where there are no tests yet.

A file or directory named `test` is run with `slug run test`.

### Documentation snippets

Every `slug` block in a project's `README.md`, `docs/` and `website/content/`,
or a clutch's `README.md` and `docs/`, is checked after the tests. `slug-lang/`
and hidden directories are left out. A word after `slug` on the fence changes
what is done:

| Fence | `slug test` does |
|---|---|
| `slug` or `slug run` | runs the block as a program |
| `slug check` | compiles and type-checks it, without running it |
| `slug ignore` | nothing |
| `slug compile_fail` | passes if compiling is refused |
| `slug throws` | passes if it compiles and then fails |
| `slug from=path` | looks for the block's lines in that file |

`compile_fail` and `throws` may name text that the error must hold, as in
`slug compile_fail="not found"`. Without it any error passes.

Each block is a whole program; blocks share nothing. It imports as a file in
its page's folder would: the project's modules and its dependencies, `slug-core`
among them only when the project declares it. It runs with no arguments or
input, in an empty temporary directory, for at most 30 seconds. It runs with
your authority, so mark `check` a block that reaches the network, starts
another program, or opens a window.

`from=` takes a path from the project's root. Lines are compared without their
indentation and must be found whole, one after another. A line holding only
`// ...` marks a gap, and a first line naming the file, `// path`, is left for
the reader:

````markdown
```slug from=src/boss.slug
// src/boss.slug
val hit = fn(boss, damage) {
// ...
}
```
````

With `from=` alone nothing is run. Add a mode to do both, as in
`slug from=examples/bad.slug throws`; a block with a gap takes no mode.

`slug test page.md` checks one page, `--filter` picks by `page.md:line`, and a
module given as the target checks no pages.

## Dependencies

These edit or read the project you are in, found from the working directory
upwards.

| Command | Effect |
|---|---|
| `slug add name [label]` | Pin a clutch from the release's catalogue. |
| `slug add name name...` | Pin several, each under its own name. A second argument that is not a clutch or an archive is a label. |
| `slug add archive [label]` | Pin an archive by path or URL. |
| `slug remove label` | Drop a dependency. |
| `slug deps tree` | Show what the project depends on, with each clutch's modules. |
| `slug deps fetch [--all-platforms]` | Fetch everything, so later runs need no network. |

`add` writes the hash into `project.toml`; do not edit hashes by hand. A
project imports only from the clutches it pins itself. An import that fails
for that reason names the `slug add` to run. A script outside any project
needs no pins: it fetches the catalogue's clutch for a module that is not
installed, as it loads.

Native clutches run native code with your full authority. `add` says when a
clutch is one.

## Documentation

`slug docs` serves one site holding the project's `website/`, Slug's own
documentation, and each dependency's, the last two under `slug-docs/`. It
prints the address to open. Without a `website/` it holds the other two.

```sh
slug docs              # browse, on 127.0.0.1:8000
slug docs --port 0     # on any free port
slug docs mcp          # for a coding agent, over MCP
```

- Edits show without a restart: a browser after a refresh, on macOS only, and
  an agent on every platform that runs `slug docs`.
- A dependency kept in the project's `clutch/` is read from there. The others
  are read from `.slug/docs/`, which `add` and `deps fetch` rewrite.
- A broken link in a dependency's documentation is a warning; in `website/` it
  is an error, as when building it.
- Nothing is written outside `.slug/`.

The site is built by [SSG](https://github.com/sluglang/ssg): the `ssg` entry of
the release's [catalogue](clutches.md#the-catalogue), which `slug` fetches and
checks against its hash the first time, along with what SSG depends on. A build
in a checkout has no catalogue, so set `SLUG_SSG` to an SSG archive. It does
not run on Windows yet.

`init` writes two files that start `slug docs mcp`: `.mcp.json`, read by Claude
Code and Copilot in VS Code among others, and `.codex/config.toml`, read by
Codex in a project you have marked as trusted. `slug` must be on the agent's
`PATH`, and an agent usually asks before it starts a project's server.

A large site can take some seconds to be ready. The Codex file allows 60, in
place of its default of 10.

## The store

```text
slug repo install archive      store an archive without pinning it
slug repo list                 the stored archives
slug repo find name            those whose name contains `name`
slug repo purge --all|hash...  remove archives and their cached libraries
```

The store is shared by every project. Purged archives are fetched again when
needed.

## Shell completion

Add the line for your shell to its startup file:

```sh
eval "$(slug completions zsh)"       # in ~/.zshrc
eval "$(slug completions bash)"      # in ~/.bashrc
slug completions fish | source       # in ~/.config/fish/config.fish
```

Tab then completes commands, their arguments, the programs of a clutch or
project after `:`, catalogue names for `add`, and dependency labels for
`remove`. Completing reads manifests and the catalogue; it never runs a
program or fetches anything.

## Staging native code

```sh
slug stage directory...
```

Builds the native library of each clutch directory or project for this
platform, running its own build script and Rust crate if it has them, so name only clutches
you trust. It needs a C compiler, and `cargo` for Rust. See
[Staging a clutch](clutches.md#staging-a-clutch).

## Packing

```sh
slug pack directory [output-directory]
```

Packs a `.clutch` directory or a project into one archive, after checking that
every module compiles from it, using only the archive, its `[dependencies]`,
and the library. An archive with programs runs as
`slug name-1.0.0.clutch`, or on Unix as `./name-1.0.0.clutch`. `pack` needs a `name` and `version`, takes no
`--fork`, and refuses a dependency pinned by a relative path. See
[Packing a clutch](clutches.md#packing-a-clutch).

## Compiling and inspecting

| Command | Effect |
|---|---|
| `slug compile program.slug output.cslug` | Compile to one [artifact](compiled-artifacts.md). |
| `slug program.cslug [arguments...]` | Run an artifact, without the sources. |
| `slug report program.slug` | Print what the program can touch outside its own code, without running it. See [the report](capability-report.md). |
| `slug profile [-o file.pprof] [--period-us n] program [arguments...]` | Run a program and write where its time went: a [pprof](https://github.com/google/pprof) file, `profile.pprof` by default, and a short summary on standard error. The program's own output and exit status are unchanged. See [Profiling](profiling.md). |
| `slug --version`, `slug -v` | The version and build. |
| `slug --help`, `slug -h` | A usage summary. |
| `slug <command> --help`, `-h` | The usage of one command. |

## The REPL

```sh
slug-repl [session.slug]
```

Evaluates what you type in one session, after running `session.slug` if
given. `:quit` or `:exit` leaves. It talks to `slug --server` over pipes,
using the `slug` beside it, or the one `SLUG_SERVER` names.

## Environment variables

| Variable | Effect |
|---|---|
| `SLUG_SSG` | The site generator `slug docs` runs, in place of the catalogue's. |
| `SLUG_HOME` | The installation: library, catalogue, and a checkout's clutches. Defaults to the directory above an installed `slug`'s `bin/`. |
| `SLUG_ROOT` | Where the store and caches are. Defaults to `~/.slug`. |
| `SLUG_OFFLINE` | Set to any non-empty value to fetch nothing. |
| `SLUG_CURL` | The `curl` to fetch `http:` and `https:` addresses with. |
| `SLUG__...` | Configuration, as above. |
| `SLUG_MAX_FORKS` | How many forks may run at once. |
| `SLUG_NATIVE` | The native tier: `on` (the default), `off`, or `all`. |
| `SLUG_NATIVE_THRESHOLD` | Entries before code is compiled to native. |
| `SLUG_NATIVE_TRACE`, `SLUG_NATIVE_DUMP` | Report what the native tier compiles. |
| `SLUG_SERVER` | The `slug` that `slug-repl` starts. |

## Where things are

```text
project/
  project.toml     name, programs, and pinned dependencies
  slug.toml        configuration
  src/             modules; src/main.slug is the program
  tests/           test programs
  assets/          files embedded with `asset("name")`
  clutch/          clutches of the project's own

$SLUG_ROOT/
  repo/sha256/     the store
  cache/sha256/    native libraries taken from archives
  cache/forks/     what `--fork` packed
```
