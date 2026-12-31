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

So marking a fence is the usual approach to running snippets. Rust and Deno
check every block unless told not to; this design is opt-in because Slug's
existing pages were not written for that. Expected failure (`compile_fail`) is
common elsewhere and is left for later here.

For code taken from source, inclusion at build time is the more common answer
than `from=`, which quotes and verifies. Inclusion needs no upkeep, but the
page no longer holds the code: GitHub and an agent reading the Markdown see
only a directive, and SSG would have to expand it.

## Proposal

`slug test` checks the snippets that ask for it, by a word after `slug` on the
code fence:

| Fence | `slug test` does |
|---|---|
| `slug` | nothing |
| `slug run` | runs the block as a program |
| `slug check` | compiles and type-checks it, without running it |
| `slug from=path` | finds the block's lines in that file |

A block has one of these. The Markdown clutch and SSG both take the first word
of a fence as its language, so highlighting does not change, and GitHub does
the same.

Checking is opt-in because many snippets are fragments on purpose. Of the 218
blocks under `docs/` in this repository, 90 compile on their own.

## Which files

For a project: `README.md`, and every `.md` under `docs/` and
`website/content/`. Hidden directories and `slug-lang/`, which `slug init`
copies in, are left out. For a clutch: its `README.md` and `docs/`.

`slug test page.md` checks one file. A `.slug` target checks no snippets.

Fences are read as CommonMark has them, so a block that shows a fence inside a
longer one is not picked up. An indented fence, as in a list, has that
indentation removed from its block.

## `run` and `check`

Each block is a whole program. Blocks share nothing, so a page that builds up
over several blocks marks only those that stand alone.

- It imports as a module under `tests/` would: the project's modules, its
  dependencies and `slug.*`. It sees only what they export, as a reader would.
- It runs in its own process, in an empty temporary directory, with no
  arguments and no input. A block that reads the project's files is not one to
  mark `run`.
- It passes when it exits 0. It is stopped, and fails, after 30 seconds.
- Its output is shown only when it fails, or with `--verbose`.
- An error names the Markdown file and the line in it, not a temporary file.

`run` executes code from the project's documentation with the user's authority,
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

A word after `slug` that is none of these, such as `slug rnu`, is a warning
naming the file and line, so a typing mistake does not skip a check in silence.

## Not included

- **Expected output and expected errors.** Only the website's home page needs
  them, and it is HTML, so `check-website-samples.py` keeps that part.
- **`from=` for other languages**, such as `toml from=project.toml`. Easy to
  add later if wanted.
- **Updating a stale snippet** from its source.

## Stages

1. Find the marked blocks, and `from=`. Enough to replace Shardfield's test.
2. `run` and `check`. Enough to replace the `agent_docs` test and the fence
   part of the website script.
3. `--watch`, clutch targets, and the CLI reference and testing pages.

## To decide

1. Should `run` blocks see the project's files? The proposal says no, so a
   snippet cannot change them.
2. Is warning on an unknown word right, or should it fail?
