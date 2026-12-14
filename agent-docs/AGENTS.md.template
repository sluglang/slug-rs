# Application instructions

This project is written in Slug. Before writing Slug, read
`slug-lang/README.md`, `slug-lang/getting-started.md`, and
`slug-lang/language.md`. Find the clutch for what you need in
`slug-lang/clutches.md`, and read the documentation of each one the project
pins under `.slug/docs/`; if that folder is missing, run `slug deps fetch`.
Look unfamiliar APIs up there rather than guessing.
Use `slug-lang/troubleshooting.md` to diagnose setup, source, runtime, and test
failures before changing the environment.

## Project details

Fill in these details when adopting this template:

- Purpose and expected behavior:
- Supported Slug revision and runner path (`<home>/bin/slug` for a release
  installation, `$SLUG_HOME/target/release/slug` for a source checkout):
- Required clutches and platform dependencies:
- Source modules and their responsibilities:
- Run command:
- Test command:
- Required configuration and sample values:

For the conventional layout, start with `slug src/main.slug` and
`slug tests/all.slug`, writing the runner's path for `slug`; replace these if
this application uses other entries.

## Working rules

- Use the runner recorded above for all Slug commands; `slug` in
  `slug-lang/` means that runner. Do not download,
  clone, install, build, rebuild, or substitute a Slug runtime or stage native
  clutches without explicit user confirmation. If the configured installation
  is missing or unusable, report the issue and ask how to proceed; do not fall
  back to a different `slug` on `PATH` or a debug build.
- Inspect existing modules and tests before making changes.
- Use supported Slug syntax and verified library signatures. Check the
  implementation support matrix linked from `slug-lang/README.md` before
  depending on an unfamiliar language feature.
- Keep application logic in importable modules under `src/`. Export the
  intended public surface and keep entrypoint input/output small.
- Prefer `val`; use `var` for deliberate reassignment. Collection operations
  produce new values, so retain their results.
- Use `each`, collection transformations, or tail-position `recur` for
  repetition. Use `defer` for resource cleanup and rethrow errors that a
  handler only observes.
- Give public functions useful type annotations; narrow nilable or union
  values before using them. An annotation does not convert a value.
- Add focused tests for changed behavior and run the project's documented
  checks. Use `@test` for ordinary zero-argument test functions and
  `@testWith(...)` for input/result examples beside functions; ensure the
  test entry uses the installed `slug.test.runner` and returns its status.
  Report the exact commands and any checks
  you could not run.
- If a required capability is unavailable, explain the gap and choose an
  explicit alternative within the task's scope. Do not invent APIs.
- Keep project-specific guidance here or in project docs outside `slug-lang/`.
  Update `slug-lang/` as an upstream package.
