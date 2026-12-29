# `slug test` for projects and clutches

Status: agreed 2026-12-28. Stage 1 is implemented.

## Problem

There are two test runners. `slug test` (`lib/test.slug`) runs clutch tests
only. Applications import `slug.test.runner` from a hand-written
`tests/all.slug`. In a project, `slug test` asks for `--allow-unexported` and a
`.clutch` path. With the application runner:

- a failure or a crash names no file or line;
- a tagged function that is not exported is skipped without a word;
- so is a test module left out of the list;
- one test cannot be run on its own.

## Proposal

`slug test` is the one command. `slug.test.runner` is the one engine: it runs
and reports the tests for both projects and clutches, and `lib/test.slug` goes.

```text
slug test                          the project holding the current directory
slug test tests/moves.slug         one module of it
slug test --filter walls           tests whose label contains "walls"
slug test --verbose                print passing tests too
slug test ./path/name.clutch ...   clutches, as now
```

`slug --allow-unexported test ./name.clutch` keeps working. `slug test
tests/all.slug` is a module path like any other and finds no tags there; run
`slug tests/all.slug` for a hand-written entry.

A failure prints the call chain under the values:

```text
FAIL checks.moves: values differ
  expected:  2
  actual:    3
  at tests/checks.slug:9:31 in moves
ERROR checks.crashes: test threw
  error:     {"type": "out_of_bounds", ...}
  at tests/checks.slug:2:37 in deep
  at tests/checks.slug:14:9 in crashes
Tests run: 2, Passed: 0, Failures: 1, Errors: 1
```

## Decisions

### Discovery is static

The CLI finds tests by parsing source, not by loading it. In a project it reads
every `.slug` file under `src/` and `tests/` and selects those with a `@test` or
`@testWith` tag. `describe` runs a module's top-level code, so a module with no
tags is never loaded. A file that does not parse is selected, so the run reports
it rather than skipping it.

Modules run in sorted order, `src/` first, then `tests/`. Declarations run in
source order.

In a clutch, the manifest stays authoritative: the modules it provides and its
`[tests] files`.

### The tool runs as a test entry

An installed program resolves module names from the library directory, not the
project, which is why `runner.run` takes a `discover` callback. So the CLI
builds in memory the entry that `tests/all.slug` is today, with the module list
it discovered, and runs it as if it were in `tests/`. Resolution is then what
projects already get, with no new rules. The `runner.run(modules, discover,
verbose)` signature stays; anything new is an optional parameter.

The CLI finds the project from the current directory, or the given path, and
builds the layout from that root, not from the entry's path: a project may have
no `tests/` directory. A clutch's entry runs outside any project, against the
installed clutches, as `lib/test.slug` does now, even when the command is run
inside a project. Each clutch keeps its own summary line.

### A name in both roots is an error

From `tests/`, `tests/a.slug` hides `src/a.slug`, so discovery by name would
miss the tags in `src/a.slug`. When both exist and the `src` one has tags,
`slug test` names the two files and exits with status 2.

### State is shared

One run is one VM. Modules are initialized once and tests see each other's
changes, as today. A filtered test can therefore behave differently from the
same test in a full run. Isolation is out of scope for now.

### Running `slug test` grants unexported inspection

Tagged functions run whether or not they are exported, and the user does not
type a flag. The grant covers the whole process, including the code under test
and its dependencies; the permission only reads declarations of modules in that
process. `language-specification.md` and `runtime-requirements.md` must say
that this command grants it.

### Locations

`stacktrace(error)`, inside `defer onerror`, already gives file, line and call
chain for failed assertions and runtime faults. No VM change is needed. The
runner captures it itself: `slug.test` is the project's pinned `slug-core`, so
an older pin would not supply anything new through `test.attempt`.

In the rendered trace, `in NAME at LOCATION` gives the place `NAME` was called
from, so the runner pairs each location with the function that contains it. It
then drops the frames in `slug.test`, and stops at the first frame of its own,
which also removes the generated entry. If nothing is left, as when testing
`slug.test`, it prints the whole trace. The message comes first and can contain
newlines, so frames are read from the end. If reading text proves fragile,
structured frames are a later addition.

A wrong `@testWith` result and a returned `false` throw nothing. For these the
CLI passes each tagged declaration's position, taken from the parse, to the
runner. `slug-frontend` needs a small public function that lists tagged
declarations and their positions.

### Results and exit status

| Status | Meaning |
|---|---|
| 0 | every test passed |
| 1 | a test failed or raised an error, a module could not be loaded, or no test ran |
| 2 | the run could not start: bad arguments, a name collision, an uninstalled clutch |

"No test ran" is judged over the whole command, so one clutch without tests
beside others with them passes. Today the clutch runner passes an empty run.
Failures and errors stay separate counts.

A project with no tags gets a message saying so, and that names
`tests/all.slug` when it exists, so a hand-written runner is not mistaken for
tested code.

### `test` becomes a command

It then appears in `--help` and completion, and `slug test` no longer resolves
to a user's own `test.slug` (`slug run test` still does). `--watch` rejects
commands, so it needs an exception for this one.

## Effect on existing projects

`ssg`, `crawl`, `engineering-adventure` and `shardfield` were compared on
2026-12-28: the files with tags are exactly the modules their `tests/all.slug`
lists, and none has an unexported tagged function. `orble` has a hand-written
runner over lists of cases and no tags; `slug test` would find nothing there.

`slug init`, its README text, `testing.md` and `agent-docs/` move to
`slug test`. New projects need no `tests/all.slug`.

## Stages

1. **Traces** in `slug.test.runner`, for failures that throw. Existing
   `all.slug` projects get them without doing anything.
2. **The command:** discovery, the generated entry, the filter, clutches moved
   onto the runner, documentation. Positions for a wrong `@testWith` result or
   a returned `false` arrive here, and only under `slug test`: they need the
   CLI's parse.
3. **`--watch`.**

## Known gap

A module whose top-level code fails while loading is named, with the message,
but not the line. `stacktrace` gives only the `describe` call, so showing the
line needs the runtime to expose an import failure's own location.

## Out of scope

Test isolation, hiding the output of passing tests, timings, and running in
parallel.

## To verify during stage 2

- The loader accepts an entry path with no file behind it.
