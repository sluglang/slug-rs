# Runnable examples

Each directory is a separate project with its own `project.toml`. Run these
commands from this `examples/` directory with the existing runner, written
`slug` here. See [setup](../getting-started.md#runner-and-library) first for
its path; do not download or build a replacement
without explicit user confirmation.
The module example uses the core clutch and the file example the filesystem
clutch. A release's copy of each example pins what it imports, so its first
run fetches that clutch; a checkout's declares it by name. All successful commands below exit with status 0.

## A first program

```sh
slug hello/src/main.slug
```

Expected output: `Hello, Slug!`.

## Logic in a module, tested in one process

```sh
slug modules/src/main.slug
slug modules/tests/all.slug
```

Expected output: `Hello, Slug!`, then
`Tests run: 3, Passed: 3, Failures: 0, Errors: 0` from the test program.
The greeting function carries `@testWith` input/result pairs, and
`modules/tests/checks.slug` contains an ordinary `@test` function with
assertions. The test entry imports the installed `slug.test.runner` and supplies
a discovery callback using `describe`. It runs all tests even after failures,
prints totals, and returns a failing exit status for failures, errors, malformed
tags, or an empty suite. Both tags need runner wiring; imports alone do not
execute them. The installation must contain `lib/slug/test/runner.slug`.

## Configuration and file cleanup

```sh
cd files
slug src/main.slug
slug src/main.slug --example.lines.path=assets/lines.txt
```

Both print `2`. The path is relative to the shell's working directory, so
these commands run from the file project itself. This example opens the file
at runtime; it does not embed it with `asset`. From `files/`, check failure
propagation too:

```sh
slug src/main.slug --example.lines.path=assets/missing.txt
```

Expect a runtime error and exit status 1. No handler suppresses the open failure.
