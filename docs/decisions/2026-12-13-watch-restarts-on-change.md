# `--watch` restarts a program when its sources change

## Status

Accepted (2026-12-13).

## Context

Working on a program that stays up, such as a web server, means stopping and
starting it after each edit, and doing the same for a change in a local
clutch or a `--fork`. The only watcher Slug has is `slug.io.fs`'s, a library
for programs, and only on macOS.

## Decision

`slug --watch <target>` and `slug run --watch <target>` run the target as a
child process and restart it when its sources change. The option comes before
the target; after it, `--watch` is the program's own.

- **Restart, not reload.** Memory is lost. The child is sent `SIGTERM` and
  killed after 5 seconds. An interrupt from the terminal reaches the child
  by itself, so it is not passed on at once; a child still running 5 seconds
  later is sent `SIGTERM`, as the interrupt may have reached only the
  parent. On Windows a restart kills it.
- **Check first.** A second child resolves the target as a run does and
  compiles it with every module it imports by name, without running it. When
  that fails, the errors are printed and the running program is left alone.
  A module imported by a computed name is compiled when the program loads it.
- **A program that ends** is not restarted until a change.
- **What is watched** is sources alone, so that what a program writes does not
  restart it: a project's `src/`, `assets/`, `project.toml`, `slug.toml`, and
  local clutches; a clutch directory's sources, manifest, settings, assets,
  and native libraries, for the target and each fork; a script's folder's
  `.slug` files; and the working directory's `slug.toml`. Hidden folders,
  `target/`, and `node_modules/` are skipped.
- **Polling**, a few times a second, finds changes. It works on every
  platform and on folders mounted into containers, and adds no dependency.
  One look visits at most 10,000 directory entries.
- A target with nothing to watch, an archive, an artifact, or an address
  without a `--fork`, is a usage error.

## Consequences

- Native C sources are not rebuilt; staging a library restarts the program.
- A change to a catalogue or an installed clutch is not seen.
- Code that compiles and then fails at start does replace the running
  program.

## Migration

None.
