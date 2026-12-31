# Testing documentation snippets with `slug test`

Status: proposed 2026-12-31. Nothing is implemented.

## Problem

Snippets in a README or a website go stale without anyone noticing. Three
home-made checkers exist:

- Shardfield's `tests/page_test.slug`: quoted code is still in the file it
  names;
- `scripts/check-website-samples.py`: website and README examples run;
- `crates/slug/tests/cli/agent_docs.rs`: the language guide's examples run.

A project that wants either kind of check has to write its own.

## Other tools

| Tool | What it does |
|---|---|
| Rust: rustdoc, `mdbook test` | Runs fenced blocks by default; `ignore`, `no_run`, `compile_fail` and `should_panic` on the fence change that. Lines starting `#` are compiled and not shown. |
| Deno: `deno test --doc` | Type-checks or runs blocks in doc comments and Markdown; `ignore` opts out. |
| Python `doctest`, Elixir `doctest` | Run interactive-style examples and compare what they print. |
| Go examples | The example is a function in a test file, with its expected output in a comment, and the documentation shows it from there. |
| mdBook `{{#include}}`, Sphinx `literalinclude` | Put source into the page when it is built, by line range or named marker, so it cannot go stale. |

So marking a fence is the usual approach to running snippets. As in Rust and
Deno, this design checks every block unless told not to, so none goes
unchecked by being forgotten.

For code taken from source, inclusion at build time is the more common answer
than `from=`, which quotes and verifies. Inclusion needs no upkeep, but the
page no longer holds the code: GitHub and an agent reading the Markdown see
only a directive, and SSG would have to expand it.

## Proposal

`slug test` checks every `slug` block in a project's documentation. A word
after `slug` on the code fence changes how:

| Fence | `slug test` does |
|---|---|
| `slug` | runs the block as a program |
| `slug check` | compiles and type-checks it, without running it |
| `slug ignore` | nothing |
| `slug compile_fail` | compiles it, and passes if that is refused |
| `slug throws` | compiles and runs it, and passes if it compiles and then fails |
| `slug run` | runs it, the same as `slug`; for use with `from=` |
| `slug from=path` | finds the block's lines in that file, and does not run it |

A block has at most one of `run`, `check`, `ignore`, `compile_fail` and
`throws`. `from=` can be added to any of them but `ignore`, and both checks
must pass: `slug from=examples/bad.slug throws` quotes a file and expects it
to fail. With `from=` alone nothing is run, as an excerpt is seldom a whole
program. A block with a `// ...` gap is not a whole program either, so it may
not be combined: it would fail to compile, and `compile_fail` would pass for
the wrong reason. The Markdown clutch and SSG both take the first word
of a fence as its language, so highlighting does not change, and GitHub does
the same.

`compile_fail` and `throws` may name text that the error must hold, as in
`slug compile_fail="not found"`. Without it, any error passes, a typing mistake
among them.

This changes what `slug test` does in an existing project: a page with
fragments or excerpts fails until they are marked. Of the 218 blocks under
`docs/` in this repository, only 90 compile on their own. It is a breaking
change for the changelog.

## Which files

For a project: `README.md`, and every `.md` under `docs/` and
`website/content/`. Hidden directories and `slug-lang/`, which `slug init`
copies in, are left out. For a clutch: its `README.md` and `docs/`.

`slug test page.md` checks one file. A `.slug` target checks no snippets.

Fences are read as CommonMark has them, so a block that shows a fence inside a
longer one is not picked up. An indented fence, as in a list, has that
indentation removed from its block.

## How a block runs

Each block is a whole program. Blocks share nothing, so a page that builds up
over several blocks marks the ones that do not stand alone `ignore`.

- It imports as a module under `tests/` would: the project's modules, its
  dependencies and `slug.*`. It sees only what they export, as a reader would.
- It runs in its own process, in an empty temporary directory, with no
  arguments and no input. A block that reads the project's files is one to
  mark `check`.
- It passes when it exits 0. It is stopped, and fails, after 30 seconds.
- Its output is shown only when it fails, or with `--verbose`.
- An error names the Markdown file and the line in it, not a temporary file.

Running executes code from the project's documentation with the user's authority,
as `slug test` already does for its tests. `--fork` and `--fork-native` apply.
A server or a game window belongs under `check`.

## `from=`

The path is relative to the project's root and may not leave it.

- Lines are compared without their indentation, and must be found whole, one
  after another.
- A line holding only `// ...` marks a gap. The parts must be found in order.
- A first line of `// path`, the same path as on the fence, is for the reader
  and is not looked for.

````markdown
```slug from=src/boss.slug
// src/boss.slug
val hit = fn(boss, damage) {
// ...
}
```
````

The failure names the page and line of the block, the file, and the first part
not found.

## Reporting

Snippets are checked after the tagged tests, with their own summary line. A
snippet is labelled `path.md:line`, so `--filter how-it-works` selects a page's.
The exit status is 1 if a test or a snippet fails. A project with checked
snippets and no tagged tests passes when they do; today it fails for having no
tests.

`slug --watch test` also watches the Markdown files and the files that `from=`
names.

A word after `slug` that is none of these, such as `slug ignroe`, is a warning
naming the file and line, and the block runs.

## Not included

- **Expected output.** Only the website's home page needs it, and it is HTML,
  so `check-website-samples.py` keeps that part.
- **Hidden setup lines**, as rustdoc has. Every renderer would need to hide
  them.
- **`from=` for other languages**, such as `toml from=project.toml`. Easy to
  add later if wanted.
- **Updating a stale snippet** from its source.

## Stages

1. Find the blocks; run them, with `check`, `ignore` and `from=`.
2. `compile_fail` and `throws`. With stage 1, enough to replace Shardfield's
   test, the `agent_docs` test and the fence part of the website script.
3. `--watch`, clutch targets, and the CLI reference and testing pages.

Stages 1 and 2 ship in one release, so projects mark their pages once.

## To decide

1. Should a running block see the project's files? The proposal says no, so a
   snippet cannot change them.
2. Does a project need to leave some pages out, such as design notes under
   `docs/` that show syntax not yet built? Marking each block `ignore` works
   without a new setting.
